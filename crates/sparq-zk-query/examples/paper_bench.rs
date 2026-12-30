#[path = "paper_bench/cases.rs"]
mod cases;
#[path = "paper_bench/corpus.rs"]
mod corpus;
#[path = "paper_bench/measure.rs"]
mod measure;
#[path = "paper_bench/negative.rs"]
mod negative;
#[path = "paper_bench/report.rs"]
mod report;
#[path = "paper_bench/roles.rs"]
mod roles;
#[path = "paper_bench/scaling.rs"]
mod scaling;

use cases::{answer_json, AnswerCheck, Case, Fixture};
use measure::Tools;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_query_protocol::*;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy},
    codegen,
    credential::{SuiteEncoder, VERIFIED_ISSUERS},
    method::{Compiler, Prepared},
    plan::{Plan, ResultForm},
    request::{Request, SignatureMode, DIALECT, PROFILE, SUITE},
    statement::{public_input_bytes, Layout, Statement},
    Error,
};
use std::{
    collections::BTreeSet,
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Instant,
};

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

const SCHEMA_REVISION: u32 = 3;
const SCHEMA: &str = "sparq.noir-paper-bench.v1";
const NOW: u64 = 1_794_576_000;
const AUDIENCE: &str = "urn:sparq:paper-bench:verifier";

const BUILD_COMMIT: Option<&str> = option_env!("SPARQ_BENCH_BUILD_COMMIT");

fn build_dirty() -> Option<bool> {
    match option_env!("SPARQ_BENCH_BUILD_DIRTY") {
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02x}").expect("write to string");
    }
    text
}

struct Options {
    suite: String,
    case: Option<String>,
    reps: usize,
    out: PathBuf,
    crs: PathBuf,
    zk: PathBuf,
    run_id: Value,
    compile_once: bool,
    node_verify: bool,
    resume: bool,
    smoke: bool,
    host_only: bool,
    signature_mode: Option<SignatureMode>,
    prove_log2: Option<u32>,
    pinned_crs_only: bool,
    creds: Vec<u32>,
    quads: Vec<u32>,
    rows: Vec<u32>,
}

impl Options {
    fn parse(root: &Path, args: Vec<String>) -> AnyResult<Self> {
        let mut options = Self {
            suite: "running-example".into(),
            case: None,
            reps: 5,
            out: PathBuf::new(),
            crs: "/tmp/sparq-bench-crs".into(),
            zk: root.join("zk"),
            run_id: measure::timestamp(root),
            compile_once: false,
            node_verify: false,
            resume: false,
            smoke: false,
            host_only: false,
            signature_mode: None,
            prove_log2: None,
            pinned_crs_only: false,
            creds: vec![1, 2, 4],
            quads: vec![16, 64],
            rows: vec![4, 16, 32],
        };
        let mut issuer_graph = env::var("SPARQ_BENCH_ISSUER_GRAPH").ok();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{flag} requires a value"))
            };
            match flag.as_str() {
                "--suite" => options.suite = value()?,
                "--case" => options.case = Some(value()?),
                "--reps" => options.reps = value()?.parse()?,
                "--out" => options.out = measure::external_path(root, Path::new(&value()?))?,
                "--crs" => options.crs = measure::external_path(root, Path::new(&value()?))?,
                "--zk" => options.zk = PathBuf::from(value()?).canonicalize()?,
                "--run-id" => options.run_id = json!(value()?),
                "--compile-once" => options.compile_once = true,
                "--node-verify" => options.node_verify = true,
                "--resume" => options.resume = true,
                "--smoke" => options.smoke = true,
                "--host-only" => options.host_only = true,
                "--issuer-graph" => issuer_graph = Some(value()?),
                "--signature-mode" => {
                    options.signature_mode = Some(match value()?.as_str() {
                        "hidden" => SignatureMode::Hidden,
                        "revealed" => SignatureMode::Revealed,
                        mode => {
                            return Err(format!(
                                "invalid --signature-mode {mode}: expected hidden or revealed"
                            )
                            .into());
                        }
                    });
                }
                "--prove-scaling" => options.prove_log2 = options.prove_log2.or(Some(22)),
                "--prove-upto-log2" => options.prove_log2 = Some(value()?.parse()?),
                "--pinned-crs-only" => options.pinned_crs_only = true,
                "--creds" => options.creds = axis(&value()?)?,
                "--quads" => options.quads = axis(&value()?)?,
                "--rows" => options.rows = axis(&value()?)?,
                _ => return Err(format!("unknown option {flag}").into()),
            }
        }
        if issuer_graph
            .as_deref()
            .is_some_and(|graph| graph != VERIFIED_ISSUERS)
        {
            return Err(format!("the issuer graph must be {VERIFIED_ISSUERS}").into());
        }
        if options.out.as_os_str().is_empty() || options.reps == 0 {
            return Err("--out and a positive repetition count are required".into());
        }
        if options.prove_log2.is_some_and(|k| k >= u64::BITS) {
            return Err("--prove-upto-log2 must fit the dyadic circuit size".into());
        }
        if options.smoke {
            if options.suite != "running-example" {
                return Err("--smoke requires the running-example suite".into());
            }
            options.case.get_or_insert_with(|| "q1-false-n1".into());
        }
        if options.suite == "scaling" && options.prove_log2.is_none() && options.node_verify {
            return Err(
                "--node-verify requires a proof, but this scaling run is gates-only".into(),
            );
        }
        if options.smoke || options.suite == "scaling" {
            options.reps = 1;
        }
        if options.pinned_crs_only && options.suite != "scaling" {
            return Err("--pinned-crs-only requires --suite scaling".into());
        }
        if options.signature_mode.is_some()
            && (options.host_only || options.scoped_signature_mode_name().is_none())
        {
            return Err(
                "--signature-mode requires the authenticated proof lane of issuer-scoped or issuer-scoped-universal"
                    .into(),
            );
        }
        Ok(options)
    }

    fn scoped_signature_mode_name(&self) -> Option<&'static str> {
        matches!(
            self.suite.as_str(),
            "issuer-scoped" | "issuer-scoped-universal"
        )
        .then_some(match self.signature_mode.unwrap_or_default() {
            SignatureMode::Hidden => "hidden",
            SignatureMode::Revealed => "revealed",
        })
    }
}

fn axis(input: &str) -> AnyResult<Vec<u32>> {
    let values: Vec<u32> = input.split(',').map(str::parse).collect::<Result<_, _>>()?;
    if values.contains(&0) || values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err("scaling axes require unique positive integers".into());
    }
    Ok(values)
}

// The Node catalogue runner supplies just the query, signed claims and
// issuer IRIs resolved through its trust policy, outside its proof timers.
fn catalogue_engine_answer() -> AnyResult<()> {
    let input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let query = input["query"].as_str().ok_or("missing catalogue query")?;
    let documents = input["documents"]
        .as_array()
        .ok_or("missing credentials")?
        .iter()
        .map(|doc| -> AnyResult<_> {
            Ok((
                doc["claims"].as_str().ok_or("missing claims")?,
                doc["issuer"].as_str().ok_or("missing issuer")?,
            ))
        })
        .collect::<AnyResult<Vec<_>>>()?;
    let graph = cases::engine_graph(documents)?;
    println!("{}", answer_json(&cases::engine_answer(query, &graph)?));
    Ok(())
}

fn main() -> AnyResult<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let args: Vec<_> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("__engine-answer") => return catalogue_engine_answer(),
        Some("__extend-crs") => return measure::extend_crs(&root),
        Some("corpus") => return corpus::run(&root, &args[1..]),
        Some("manifest") => return manifest(&root, &args[1..]),
        Some("summarize") => return report::summarize(&root, &args[1..]),
        None | Some("--help" | "-h") => {
            println!("paper_bench --out FILE [--suite running-example|solid-targets|catalogue-n0|catalogue-consumer|scaling|issuer-scoped|issuer-scoped-capacity|issuer-scoped-negative|issuer-scoped-universal|issuer-signing] [--case ID] [--reps N] [--smoke] [--resume] [--compile-once] [--node-verify] [--host-only] [--issuer-graph IRI] [--signature-mode hidden|revealed] [--run-id ID] [--crs DIR] [--zk DIR]\nScaling options: --creds LIST --quads LIST --rows LIST --prove-scaling or --prove-upto-log2 K [--pinned-crs-only]\npaper_bench corpus --out FILE [--resume] [--limit N] [--case-timeout SECONDS] [--host-only] [--zk DIR]\npaper_bench manifest --suite issuer-scoped|issuer-scoped-capacity --out FILE [--issuer-graph IRI]\npaper_bench summarize FILE [--out FILE] [--md FILE]");
            return Ok(());
        }
        _ => {}
    }
    let options = Options::parse(&root, args)?;
    if options.suite == "issuer-signing" {
        return roles::signing(&root, &options);
    }
    let mut cases = match options.suite.as_str() {
        "running-example" => cases::running(&root)?,
        suite @ ("solid-targets" | "catalogue-n0" | "catalogue-consumer") => {
            cases::catalogue(&root, suite)?
        }
        "scaling" => cases::scaling(&options.creds, &options.quads, &options.rows),
        "issuer-scoped" => cases::scoped(false),
        "issuer-scoped-capacity" => cases::scoped(true),
        "issuer-scoped-negative" => negative::cases()?,
        "issuer-scoped-universal" => cases::universal(),
        _ => return Err(format!("unknown Rust suite {}", options.suite).into()),
    };
    // A comma-separated list of exact case IDs or `<case>` prefixes of `<case>-n<k>`.
    if let Some(filters) = &options.case {
        let selectors: Vec<&str> = filters.split(',').collect();
        let matches = |case: &Case, selector: &str| {
            case.id == selector
                || case
                    .id
                    .strip_prefix(selector)
                    .is_some_and(|suffix| suffix.starts_with("-n"))
        };
        for selector in &selectors {
            if !cases.iter().any(|case| matches(case, selector)) {
                return Err(format!("unknown case {selector} in {}", options.suite).into());
            }
        }
        cases.retain(|case| selectors.iter().any(|selector| matches(case, selector)));
    }
    let run_probes = options.suite == "scaling" && options.case.is_none();
    if cases.is_empty() {
        return Err("no cases match the selection".into());
    }
    if options.suite == "issuer-scoped-negative" && options.host_only {
        return Err("issuer-scoped-negative requires circuit execution".into());
    }
    let mut output = report::Output::open(&options)?;
    let tools = (!options.host_only).then(Tools::install).transpose()?;
    env::set_var("SPARQ_BENCH_CRS", &options.crs);
    let environment = measure::environment(&root, tools.as_ref());
    let circuit_library = measure::circuit_library(&options.zk)?;
    let mut run = Run {
        root,
        options,
        tools,
        environment,
        circuit_library,
        crs_ready: false,
        negative_driver: None,
    };
    if run_probes {
        scaling::probes(&run, &mut output)?;
    }
    let mut failed = false;
    // With --compile-once a prepared program is reused across repetitions and
    // across consecutive cases whose admitted plan hash is equal.
    let mut cached = None;
    for case in cases {
        if !run.options.compile_once && run.options.suite != "issuer-scoped-negative" {
            cached = None;
        }
        for rep in 0..run.options.reps {
            if output.contains(&run.options.suite, &case.id, rep) {
                continue;
            }
            let mut record = run.record(&case, rep, cached.is_some());
            let outcome = run.repetition(&case, rep, &mut record, &mut cached);
            match outcome {
                Ok(status) => {
                    record["status"] = json!(status);
                    record["failure_stage"] = Value::Null;
                    if status == "accepted" {
                        failed = true;
                        eprintln!(
                            "UNEXPECTED ACCEPTANCE of {}: {}",
                            case.id,
                            record["error"].as_str().unwrap_or("alteration verified")
                        );
                    }
                }
                Err(error) => {
                    record["status"] = json!("failed");
                    record["error"] = json!(error.to_string());
                    failed = true;
                }
            }
            measure::aggregate(&mut record);
            record["environment"]["load_1m_end"] = json!(measure::load());
            output.append(&record)?;
            eprintln!(
                "{} rep {} {}",
                case.id,
                rep,
                record["status"].as_str().unwrap()
            );
        }
    }
    if failed {
        return Err("one or more benchmark records failed; see the JSONL output".into());
    }
    Ok(())
}

fn manifest(root: &Path, args: &[String]) -> AnyResult<()> {
    let options = Options::parse(root, args.to_vec())?;
    let probes = match options.suite.as_str() {
        "issuer-scoped" => false,
        "issuer-scoped-capacity" => true,
        _ => {
            return Err("manifest requires --suite issuer-scoped or issuer-scoped-capacity".into())
        }
    };
    let mut entries = Vec::new();
    let mut failed = false;
    for case in cases::scoped(probes) {
        let mut fixture = case.issue()?;
        let mut entry = json!({
            "schema": SCHEMA, "schema_revision": SCHEMA_REVISION,
            "id": case.id, "query_id": case.query_id,
            "description": case.scoped_description()?,
            "credentials": fixture.credential_details(&case, None)?,
        });
        if probes {
            fixture.check_engine(&case)?;
            entry["capacity_resource"] = json!(case.scoped_probe_resource());
            match case.admit(&fixture, &mut json!({})) {
                Ok((_, answer)) => {
                    let check = case.answer_check(&fixture)?;
                    match check_answer(&check, &fixture, &answer, &mut entry) {
                        Ok(()) => entry["status"] = json!("admitted"),
                        Err(error) => {
                            failed = true;
                            entry["status"] = json!("failed");
                            entry["failure_stage"] = json!("answer check");
                            entry["error"] = json!(error.to_string());
                        }
                    }
                }
                Err(error @ Error::Capacity(_)) => {
                    entry["status"] = json!("refused");
                    entry["refusal_stage"] = json!("admission");
                    entry["refusal"] = json!(error.to_string());
                }
                Err(error) => {
                    failed = true;
                    entry["status"] = json!("failed");
                    entry["failure_stage"] = json!("admission");
                    entry["error"] = json!(error.to_string());
                }
            }
        }
        entries.push(entry);
    }
    if probes {
        for query in ["e2-q1", "e2-q1-select"] {
            for resource in ["credentials", "quads", "rows"] {
                if let Some(entry) = entries.iter_mut().find(|entry| {
                    entry["query_id"] == query
                        && entry["capacity_resource"] == resource
                        && entry["status"] == "refused"
                }) {
                    entry["first_refusal"] = json!(true);
                }
            }
        }
    }
    report::write_json(
        &options.out,
        &json!({
            "schema": SCHEMA, "schema_revision": SCHEMA_REVISION, "suite": options.suite,
            "issuer_graph_switch": "reserved",
            "issuer_graph_iri": VERIFIED_ISSUERS, "cases": entries,
        }),
    )?;
    if failed {
        return Err("one or more capacity manifest cases failed; see the JSON output".into());
    }
    Ok(())
}

struct Run {
    root: PathBuf,
    options: Options,
    tools: Option<Tools>,
    environment: Value,
    circuit_library: Value,
    crs_ready: bool,
    negative_driver: Option<negative::Driver>,
}

struct PreparedRun {
    compiler: Compiler,
    prepared: Prepared,
    program_sha256: Value,
    _workspace: tempfile::TempDir,
}

impl Run {
    fn record(&self, case: &Case, rep: usize, reused: bool) -> Value {
        let mut environment = self.environment.clone();
        environment["timestamp_utc"] = measure::timestamp(&self.root);
        environment["load_1m_start"] = json!(measure::load());
        let Bounds {
            credentials,
            quads_per_credential,
            rows_per_table,
        } = case.bounds;
        let features = case.features;
        let mut record = json!({
            "schema": SCHEMA, "schema_revision": SCHEMA_REVISION,
            "run_id": self.options.run_id, "suite": self.options.suite,
            "case_id": case.id, "query_id": case.query_id, "query": case.query,
            "query_sha256": hex(&Sha256::digest(case.query.as_bytes())), "variant": case.variant,
            "credentials": credentials, "quads_per_credential": quads_per_credential,
            "credential_quad_bounds": case.slots.clone().unwrap_or_else(|| vec![quads_per_credential; credentials as usize]),
            "rows_per_table": rows_per_table, "table_row_bounds": case.table_rows,
            "opening_profile": case.profile.name(), "envelope": {
                "issuer_trust": true, "holder": features.holder, "status": features.status,
                "validity": features.validity, "freshness": features.freshness,
            },
            "plan_hash": null, "rep": rep, "compile_cache": if reused { "reused" } else { "cold" },
            "status": null, "refusal": null, "error": null, "expected_answer": null,
            "answer": null, "answer_check": null, "answer_matches": null,
            "node_status": null, "node_reason": null,
            "node_verify_scope": null, "node_verified": null,
            "tool_calls": [], "environment": environment,
        });
        record.as_object_mut().expect("benchmark record").append(
            json!({
            "build_commit": BUILD_COMMIT,
            "build_dirty": build_dirty(),
            "circuit_library": self.circuit_library,
            "issuer_graph_switch": "reserved",
            "issuer_graph_iri": VERIFIED_ISSUERS,
            "driver": if self.options.host_only { "native host admission and plan interpreter" } else { "native nargo+bb via sparq-zk-compose ProgramProver" },
            "verifiers": measure::verifiers(self.options.node_verify),
            "verify_scope": null,
            "peak_rss_scope": measure::PEAK_RSS_SCOPE,
            "program_sha256": null, "vk_sha256": null,
            "credential_details": [],
            "failure_stage": "admission", "refusal_stage": null,
            }).as_object_mut().expect("provenance fields"),
        );
        if let Some(mode) = self.options.scoped_signature_mode_name() {
            record["signature_mode"] = json!(mode);
            if mode == "revealed" {
                record["revealed_signatures"] = json!(0);
            }
        }
        for field in measure::METRICS {
            record[*field] = Value::Null;
        }
        record
    }

    fn repetition(
        &mut self,
        case: &Case,
        rep: usize,
        record: &mut Value,
        cached: &mut Option<PreparedRun>,
    ) -> AnyResult<&'static str> {
        let alteration = negative::alteration(case);
        if let Some(alteration) = alteration {
            record["alteration"] = json!(alteration);
        }
        let start = Instant::now();
        let fixture = case.issue();
        record["issuance_s"] = json!(start.elapsed().as_secs_f64());
        let mut fixture = match fixture {
            Err(error) if matches!(error.downcast_ref::<Error>(), Some(Error::Capacity(_))) => {
                record["refusal_stage"] = json!("admission");
                record["refusal"] = json!(error.to_string());
                return Ok("refused");
            }
            other => other?,
        };
        let count = fixture.credentials.len();
        record["credential_count"] = json!(count);
        if self.options.suite == "running-example" {
            let query = match case.query_id.as_str() {
                "q1" => "q1-ask-payment-returned",
                "q2" => "q2-select-bag-amounts",
                "q3" => "q3-construct-amounts",
                "q4" => "q4-numeric-filter",
                "q5" => "q5-string-filter",
                other => other,
            };
            record["matched_configuration"] = json!(format!("{query}-n{count}"));
            record["matched_claims"] = json!(case.variant == "settled" && !case.features.status);
        }
        record["disclosed_baseline"] = json!({
            "available": false, "reason": "no disclosed baseline measured for this cryptosuite"
        });
        record["credential_quad_counts"] = json!(fixture
            .credentials
            .iter()
            .map(|credential| credential.credential.count)
            .collect::<Vec<_>>());
        record["credential_details"] = json!(fixture.credential_details(case, None)?);
        fixture.check_engine(case)?;
        record["engine_answer"] = fixture
            .engine_answer
            .as_ref()
            .map_or(Value::Null, answer_json);
        record["expected_answer"] = fixture.expected.as_ref().map_or(Value::Null, answer_json);
        let (plan, interpreted) = match case.admit(&fixture, record) {
            Ok(result) => result,
            // A record signed by one trusted issuer that claims another issuer is
            // rejected at admission; that rejection is the control's outcome.
            Err(error @ Error::Invalid(_)) if case.id.contains("-forged-issuer-claim-") => {
                record["refusal_stage"] = json!("admission");
                record["refusal"] = json!(error.to_string());
                return Ok("refused");
            }
            Err(error @ (Error::Excluded(_) | Error::Unsupported(_) | Error::Capacity(_)))
                if alteration.is_none() =>
            {
                record["refusal_stage"] = json!("admission");
                record["refusal"] = json!(error.to_string());
                return Ok("refused");
            }
            Err(error) => return Err(error.into()),
        };
        cases::check_catalogue(case, &plan)?;
        if cached
            .as_ref()
            .is_some_and(|run| run.prepared.plan.hash() != plan.hash())
        {
            *cached = None;
        }
        record["compile_cache"] = json!(if cached.is_some() { "reused" } else { "cold" });
        record["plan_hash"] = json!(hex(&plan.hash()));
        record["rows_per_table"] = json!(plan.bounds().rows_per_table);
        record["credential_quad_bounds"] = json!(plan.credential_quad_bounds());
        record["credential_details"] = json!(fixture.credential_details(case, Some(&plan))?);
        record["answer_source"] = json!("host-interpreted");
        record["occupied_quads"] = json!(fixture
            .credentials
            .iter()
            .map(|credential| u64::from(credential.credential.count))
            .sum::<u64>());
        record["table_capacities"] = json!(plan
            .nodes()
            .iter()
            .map(|node| node.output.capacity)
            .collect::<Vec<_>>());
        let answer_check = case.answer_check(&fixture)?;
        check_answer(&answer_check, &fixture, &interpreted, record)?;
        if self.options.host_only {
            record["skip_reason"] = json!("host-only fixture validation");
            return Ok("skipped");
        }

        record["failure_stage"] = json!("proof generation");
        let tools = self.tools.as_ref().expect("proof lane needs tools");
        let scaling = self.options.suite == "scaling";
        if scaling {
            record["measurement_scope"] = json!("gates-only");
            let workspace = scratch()?;
            let package = codegen::generate(&plan)?;
            stage_libraries(&self.options.zk, workspace.path())?;
            for (name, source) in package.files {
                write_source(&workspace.path().join(name), source)?;
            }
            let driver = ProgramProver::new(workspace.path(), &package.name)?;
            let artifact = tools.phase(record, "gates_compile", || driver.compile())?;
            record["program_sha256"] = json!(hex(&Sha256::digest(fs::read(&artifact)?)));
            let dyadic = tools.gates(record, &artifact)?;
            let required = measure::required_crs_g1_bytes(dyadic)?;
            record["crs_required_g1_bytes"] = json!(required);
            if self.options.pinned_crs_only {
                let available = measure::pinned_crs_g1_bytes(&self.root)?;
                record["crs_available_g1_bytes"] = json!(available);
                if let Err(reason) = measure::check_pinned_crs_g1(available, required) {
                    record["refusal_stage"] = json!("admission");
                    record["refusal"] = json!(reason);
                    return Ok("refused");
                }
            }
            let Some(limit) = self.options.prove_log2 else {
                return Ok("ok");
            };
            if dyadic > 1u64 << limit {
                record["skip_reason"] = json!("dyadic circuit exceeds selected proof threshold");
                return Ok("skipped");
            }
        }
        if !self.crs_ready {
            measure::ensure_crs(&self.root, &self.options.crs)?;
            self.crs_ready = true;
        }
        record["measurement_scope"] = json!("proof");
        record["signature_mode"] = json!(match self.options.signature_mode.unwrap_or_default() {
            SignatureMode::Hidden => "hidden",
            SignatureMode::Revealed => "revealed",
        });
        let owned;
        let prepared_run = if let Some(existing) = cached {
            existing
        } else {
            owned = self.prepare(tools, case, &plan, record)?;
            if self.options.compile_once || alteration.is_some() {
                cached.insert(owned)
            } else {
                &owned
            }
        };
        let prepared = &prepared_run.prepared;
        record["vk_bytes"] = json!(prepared.verification_key.len());
        record["vk_sha256"] = json!(hex(&Sha256::digest(&prepared.verification_key)));
        record["program_sha256"] = prepared_run.program_sha256.clone();
        if !scaling && record["gates_circuit_size"].is_null() {
            let workspace = scratch()?;
            let artifact = workspace.path().join("acir.json");
            fs::write(&artifact, serde_json::to_vec(&prepared.artifact)?)?;
            tools.gates(record, &artifact)?;
        }
        if let Some(alteration) = alteration {
            return self.run_negative(case, &fixture, prepared_run, record, rep, alteration);
        }
        self.prove(case, &fixture, prepared_run, record, rep, &answer_check)?;
        if record["node_status"] == "skipped" {
            record["skip_reason"] = record["node_reason"].clone();
            return Ok("skipped");
        }
        record["crs_cached_g1_bytes"] = json!(fs::metadata(self.options.crs.join("bn254_g1.dat"))
            .ok()
            .map(|m| m.len()));
        Ok("ok")
    }

    fn prepare(
        &self,
        tools: &Tools,
        case: &Case,
        plan: &Plan,
        record: &mut Value,
    ) -> AnyResult<PreparedRun> {
        let workspace = scratch()?;
        // The holder approves only this fixture's independently selected plan.
        let mut buckets = BucketPolicy::default();
        buckets.allow_plan(plan);
        let compiler = Compiler::new(workspace.path(), &self.options.zk)?
            .with_bucket_policy(buckets)
            .with_crs_path(&self.options.crs);
        let prepared = tools.phase(record, "prepare", || {
            compiler.prepare_with_table_rows(
                &case.query,
                plan.bounds(),
                case.slots.as_deref(),
                plan.opening_profile(),
                plan.envelope_features(),
                case.table_rows.as_deref(),
            )
        });
        let gates = tools.prepare_gates(record);
        let prepared = prepared?;
        gates?;
        if prepared.plan.hash() != plan.hash() {
            return Err("prepare changed the admitted plan".into());
        }
        Ok(PreparedRun {
            compiler,
            prepared,
            program_sha256: record["program_sha256"].clone(),
            _workspace: workspace,
        })
    }

    fn prove(
        &self,
        case: &Case,
        fixture: &Fixture,
        run: &PreparedRun,
        record: &mut Value,
        rep: usize,
        answer_check: &AnswerCheck,
    ) -> AnyResult<()> {
        let prepared = &run.prepared;
        let tools = self.tools.as_ref().expect("proof lane needs tools");
        record["failure_stage"] = json!("admission");
        let request = make_request(case, fixture, prepared, rep)?
            .with_signature_mode(self.options.signature_mode.unwrap_or_default())?;
        record["request_digest"] = json!(hex(&request.digest()));
        let evidence = fixture.evidence(&request.digest());
        record["failure_stage"] = json!("witness generation");
        let presentation = tools.phase(record, "prove", || {
            run.compiler.prove_with_envelope(
                &request,
                &fixture.credentials,
                &fixture.computed_terms(),
                [3; 32],
                &evidence,
                || NOW,
            )
        })?;
        if request.signature_mode() == SignatureMode::Revealed {
            record["revealed_signatures"] = json!(presentation.revealed_signatures.len());
        }
        record["failure_stage"] = json!("proof generation");
        measure::check_program_digest(record, &run.program_sha256)?;
        record["proof_bytes"] = json!(presentation.proof.len());
        record["presentation_bytes"] = json!(presentation.encoded()?.len());
        record["failure_stage"] = json!("verification");
        let statement = Statement::for_answer(
            &prepared.plan,
            request.digest(),
            presentation.input_commitment,
            request.signature_mode().word(),
            &presentation.result,
        )?;
        let revealed = request.revealed_inputs(&presentation)?;
        let words = Layout::new(&prepared.plan).reconstruct_authenticated_mode(
            &prepared.plan,
            &statement,
            &request.envelope_inputs()?,
            revealed.as_ref(),
        )?;
        let inputs = public_input_bytes(&words);
        record["public_inputs"] = json!(words.len());
        record["public_input_bytes"] = json!(inputs.len());
        let audience = Identifier::new(AUDIENCE)?;
        let store = Challenge::default();
        record["verify_scope"] = measure::verify_scope(self.options.node_verify);
        let answer = tools.phase(record, "verify", || {
            run.compiler.verify(
                &request,
                &presentation,
                &SuiteEncoder,
                &audience,
                &store,
                || NOW,
            )
        });
        record["verifiers"][0]["outcome"] = json!(if answer.is_ok() { "ok" } else { "failed" });
        let answer = answer?;
        record["proved_answer"] = answer_json(&answer);
        record["answer_source"] = json!("native-verified");
        check_answer(answer_check, fixture, &answer, record)?;
        if self.options.node_verify {
            let workspace = scratch()?;
            if let Err(error) = measure::verify_node(
                record,
                &self.root,
                workspace.path(),
                &prepared.verification_key,
                &presentation.proof,
                &inputs,
            ) {
                record["node_status"] = json!("failed");
                record["node_reason"] = json!(error.to_string());
                record["verifiers"][1]["outcome"] = json!("failed");
                return Err(error);
            }
            if record["node_status"].is_null() {
                record["node_status"] = json!("ok");
            }
            record["verifiers"][1]["outcome"] = record["node_status"].clone();
        }
        Ok(())
    }
}

fn check_answer(
    check: &AnswerCheck,
    fixture: &Fixture,
    answer: &sparq_zk_query::answer::Answer,
    record: &mut Value,
) -> AnyResult<()> {
    let expected = fixture.expected.as_ref().ok_or("expected answer missing")?;
    record["answer"] = answer_json(answer);
    record["answer_check"] = json!(check.name());
    let expected_matches = check.matches(answer, expected);
    record["answer_matches"] = json!(expected_matches);
    let engine = fixture
        .engine_answer
        .as_ref()
        .ok_or("sparq-engine answer missing")?;
    record["engine_answer"] = answer_json(engine);
    let matches = check.matches(answer, engine);
    record["engine_answer_matches"] = json!(matches);
    if !matches {
        return Err("answer differs from sparq-engine".into());
    }
    if !expected_matches {
        return Err("answer differs from the expected answer".into());
    }
    Ok(())
}

fn make_request(
    case: &Case,
    fixture: &Fixture,
    prepared: &Prepared,
    rep: usize,
) -> AnyResult<Request> {
    let challenge =
        Sha256::digest(format!("sparq-paper-bench:{}:{rep}", case.id).as_bytes()).into();
    make_request_with_challenge(case, fixture, prepared, challenge)
}

fn make_request_with_challenge(
    case: &Case,
    fixture: &Fixture,
    prepared: &Prepared,
    challenge: [u8; 32],
) -> AnyResult<Request> {
    let plan = &prepared.plan;
    let features = plan.envelope_features();
    let (form, contract) = match plan.form() {
        ResultForm::Ask => (QueryForm::Ask, ResultContract::AskBoolean),
        ResultForm::Select => (QueryForm::Select, ResultContract::SelectSequence),
        ResultForm::Construct => (QueryForm::Construct, ResultContract::GraphRdfc10),
    };
    let id = |s: &str| Identifier::new(s);
    let stored = StoredRequest::new(StoredRequestSpec {
        requirements: QueryRequirements::new(RequirementsSpec {
            contract,
            mode: EvaluationMode::ExactBounded,
            authority: ScopeAuthority::HolderDeclared,
            anchor: None,
            source_evidence: Some(SourceEvidence::IssuerAuthenticated),
            status: Some(if features.status {
                StatusPolicy::Required
            } else {
                StatusPolicy::NotRequested
            }),
            holder: Some(if features.holder {
                HolderPolicy::Required
            } else {
                HolderPolicy::BearerAccepted
            }),
            assembly: DatasetAssembly::UnionDefaultGraph,
            query_profile: QueryProfile {
                dialect: id(DIALECT)?,
                fragment: id(PROFILE)?,
            },
            accepted_suites: vec![id(SUITE)?],
            accepted_mappings: vec![id(PROFILE)?],
            accepted_linking: vec![id(PROFILE)?],
            resources: ResourceBounds::new(plan.bounds().rows_per_table, 1 << 24)?,
            methods: vec![prepared.descriptor.clone()],
        })?,
        query: case.query.clone(),
        challenge: Challenge32::new(challenge)?,
        audience: id(AUDIENCE)?,
        not_before: NOW - 60,
        not_after: NOW + 3_600,
        form,
        base_iri: None,
        describe_policy: None,
    })?;
    Ok(
        Request::new_authenticated_with_envelope_profile_and_table_rows(
            stored,
            plan.bounds(),
            prepared.verification_key.clone(),
            fixture.policy.clone(),
            case.slots.as_deref(),
            plan.opening_profile(),
            case.table_rows.as_deref(),
        )?,
    )
}

#[derive(Default)]
struct Challenge(std::sync::Mutex<Option<[u8; 32]>>);
impl ChallengeStore for Challenge {
    fn consume(&self, challenge: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        let mut state = self.0.lock().expect("challenge lock");
        Ok(if state.as_ref() == Some(challenge.as_bytes()) {
            ChallengeOutcome::AlreadyConsumed
        } else {
            *state = Some(*challenge.as_bytes());
            ChallengeOutcome::Fresh
        })
    }
}

fn scratch() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("sparq-paper-bench-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
}

fn write_source(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().expect("source parent"))?;
    fs::write(path, bytes)
}

// The gates-only lane uses the same local libraries as Compiler, with a fresh
// workspace and target. Dependency source downloads can be reused within a run.
fn stage_libraries(zk: &Path, workspace: &Path) -> std::io::Result<()> {
    fn copy(src: &Path, dst: &Path) -> std::io::Result<()> {
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let name = entry.file_name();
            if ty.is_dir() && name != "target" {
                copy(&entry.path(), &dst.join(name))?;
            } else if ty.is_file()
                && (name == "Nargo.toml" || entry.path().extension().is_some_and(|ext| ext == "nr"))
            {
                write_source(&dst.join(name), fs::read(entry.path())?)?;
            }
        }
        Ok(())
    }
    for dir in measure::LIBRARY_DIRS {
        copy(&zk.join(dir), &workspace.join("zk").join(dir))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::NamedNode;
    use sparq_zk_query::answer::Answer;

    #[test]
    fn running_graph_is_measured_and_string_filter_retains_its_refusal() -> AnyResult<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cases = cases::running(&root)?;
        let case = cases
            .iter()
            .find(|case| case.id == "q3-refusal-n1")
            .unwrap();
        let mut fixture = case.issue()?;
        fixture.check_engine(case)?;
        let mut record = json!({});
        let (plan, answer) = case.admit(&fixture, &mut record)?;
        assert_eq!(plan.form(), ResultForm::Construct);
        check_answer(
            &case.answer_check(&fixture)?,
            &fixture,
            &answer,
            &mut record,
        )?;
        assert_eq!(
            record["answer"]["ntriples"]
                .as_str()
                .unwrap()
                .lines()
                .count(),
            3
        );

        let case = cases
            .iter()
            .find(|case| case.id == "q5-refusal-n1")
            .unwrap();
        let error = case.admit(&case.issue()?, &mut json!({})).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)));
        assert!(error.to_string().contains("STRSTARTS"));
        Ok(())
    }

    #[test]
    fn scaling_interleaves_templates_in_ascending_bound_product() {
        let cases = cases::scaling(&[4, 2], &[6, 3], &[10, 5]);
        let ids: Vec<_> = cases.into_iter().map(|case| case.id).collect();
        let expected: Vec<_> = [
            "c2-q3-r5",
            "c2-q3-r10",
            "c2-q6-r5",
            "c4-q3-r5",
            "c2-q6-r10",
            "c4-q3-r10",
            "c4-q6-r5",
            "c4-q6-r10",
        ]
        .into_iter()
        .flat_map(|bounds| {
            ["join-filter", "not-exists", "sum"].map(|template| format!("{template}-{bounds}"))
        })
        .collect();
        assert_eq!(ids, expected);
    }

    #[test]
    fn unordered_slice_checks_both_oracles() -> AnyResult<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut case = cases::catalogue(&root, "catalogue-n0")?
            .into_iter()
            .find(|case| case.id == "slice")
            .expect("catalogue slice case");
        let mut fixture = case.issue()?;
        fixture.check_engine(&case)?;
        let expected = fixture.expected.clone().expect("sliced engine answer");

        let check = case.answer_check(&fixture)?;

        let select = |variable: &str, iris: &[&str]| Answer::Select {
            variables: vec![variable.into()],
            rows: iris
                .iter()
                .map(|iri| vec![Some(NamedNode::new_unchecked(*iri).into())])
                .collect(),
        };
        let a = select("s", &["urn:a"]);
        let b = select("s", &["urn:b"]);
        assert!(expected == a || expected == b);
        let alternative = if expected == a { b } else { a };

        for (answer, matches) in [
            (expected, true),
            (alternative, true),
            (select("s", &["urn:unknown"]), false),
            (select("s", &[]), false),
            (select("x", &["urn:a"]), false),
        ] {
            let mut record = json!({});
            assert_eq!(
                check_answer(&check, &fixture, &answer, &mut record).is_ok(),
                matches
            );
            assert_eq!(record["answer_check"], "unordered-slice-subset");
            assert_eq!(record["answer_matches"], matches);
            assert_eq!(record["engine_answer_matches"], matches);
        }

        case.query = "SELECT ?s WHERE {?s <urn:p> ?x} LIMIT 2".into();
        fixture.check_engine(&case)?;
        let check = case.answer_check(&fixture)?;
        let expected = fixture
            .engine_answer
            .as_ref()
            .expect("two-row engine answer");
        assert!(check.matches(expected, expected));
        assert!(!check.matches(&select("s", &["urn:a", "urn:a"]), expected));

        case.query = "SELECT DISTINCT ?s WHERE {?s <urn:p> ?x} ORDER\nBY ?s LIMIT 2".into();
        fixture.check_engine(&case)?;
        let check = case.answer_check(&fixture)?;
        let expected = fixture
            .engine_answer
            .as_ref()
            .expect("ordered engine answer");
        assert_eq!(check.name(), "exact");
        assert!(check.matches(&select("s", &["urn:a", "urn:b"]), expected));
        assert!(!check.matches(&select("s", &["urn:b", "urn:a"]), expected));
        Ok(())
    }
}
