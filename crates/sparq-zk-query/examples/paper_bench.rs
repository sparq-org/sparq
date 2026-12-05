#[path = "paper_bench/cases.rs"]
mod cases;
#[path = "paper_bench/measure.rs"]
mod measure;
#[path = "paper_bench/report.rs"]
mod report;

use cases::{answer_json, AnswerCheck, Case, Fixture};
use measure::Tools;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_query_protocol::*;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen,
    credential::SuiteEncoder,
    method::{Compiler, Prepared},
    plan::{Plan, ResultForm},
    request::{Request, DIALECT, PROFILE, SUITE},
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

const SCHEMA: &str = "sparq.noir-paper-bench.v1";
const NOW: u64 = 1_794_576_000;
const AUDIENCE: &str = "urn:sparq:paper-bench:verifier";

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
    issuer_graph: Option<String>,
    prove_log2: Option<u32>,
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
            issuer_graph: std::env::var("SPARQ_BENCH_ISSUER_GRAPH")
                .ok()
                .filter(|g| !g.is_empty()),
            prove_log2: None,
            creds: vec![1, 2, 4],
            quads: vec![16, 64],
            rows: vec![4, 16, 32],
        };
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
                "--issuer-graph" => options.issuer_graph = Some(value()?),
                "--prove-scaling" => options.prove_log2 = options.prove_log2.or(Some(22)),
                "--prove-upto-log2" => options.prove_log2 = Some(value()?.parse()?),
                "--creds" => options.creds = axis(&value()?)?,
                "--quads" => options.quads = axis(&value()?)?,
                "--rows" => options.rows = axis(&value()?)?,
                _ => return Err(format!("unknown option {flag}").into()),
            }
        }
        if options.out.as_os_str().is_empty() || options.reps == 0 {
            return Err("--out and a positive repetition count are required".into());
        }
        if options.prove_log2.is_some_and(|k| k >= u64::BITS) {
            return Err("--prove-upto-log2 must fit the dyadic circuit size".into());
        }
        if options.smoke {
            options.suite = "running-example".into();
            options.case = Some("q1-false-n1".into());
        }
        if options.smoke || options.suite == "scaling" {
            options.reps = 1;
        }
        Ok(options)
    }
}

fn axis(input: &str) -> AnyResult<Vec<u32>> {
    let values: Vec<u32> = input.split(',').map(str::parse).collect::<Result<_, _>>()?;
    if values.contains(&0) || values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err("scaling axes require unique positive integers".into());
    }
    Ok(values)
}

fn main() -> AnyResult<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let args: Vec<_> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("__extend-crs") => return measure::extend_crs(&root),
        Some("summarize") => return report::summarize(&root, &args[1..]),
        None | Some("--help" | "-h") => {
            println!("paper_bench --out FILE [--suite running-example|solid-targets|catalogue-n0|catalogue-consumer|scaling|issuer-scoped|issuer-scoped-capacity] [--case ID] [--reps N] [--smoke] [--resume] [--compile-once] [--node-verify] [--host-only] [--issuer-graph IRI] [--run-id ID] [--crs DIR] [--zk DIR]\nScaling options: --creds LIST --quads LIST --rows LIST --prove-scaling or --prove-upto-log2 K\npaper_bench summarize FILE [--out FILE] [--md FILE]");
            return Ok(());
        }
        _ => {}
    }
    let options = Options::parse(&root, args)?;
    let mut cases = match options.suite.as_str() {
        "running-example" => cases::running(&root)?,
        suite @ ("solid-targets" | "catalogue-n0" | "catalogue-consumer") => {
            cases::catalogue(&root, suite)?
        }
        "scaling" => cases::scaling(&options.creds, &options.quads, &options.rows),
        "issuer-scoped" => cases::scoped(false, options.issuer_graph.as_deref()),
        "issuer-scoped-capacity" => cases::scoped(true, options.issuer_graph.as_deref()),
        _ => return Err(format!("unknown Rust suite {}", options.suite).into()),
    };
    // A comma-separated list of exact case IDs or `<case>` prefixes of `<case>-n<k>`.
    if let Some(filters) = &options.case {
        let filters: Vec<&str> = filters.split(',').collect();
        cases.retain(|case| {
            filters.iter().any(|filter| {
                case.id == *filter
                    || case
                        .id
                        .strip_prefix(filter)
                        .is_some_and(|s| s.starts_with("-n"))
            })
        });
    }
    if cases.is_empty() {
        return Err("no cases match the selection".into());
    }
    let mut output = report::Output::open(&options.out, options.resume)?;
    let tools = Tools::install()?;
    env::set_var("SPARQ_BENCH_CRS", &options.crs);
    let environment = measure::environment(&root, &tools);
    let mut run = Run {
        root,
        options,
        tools,
        environment,
        crs_ready: false,
    };
    let mut failed = false;
    // With --compile-once a prepared program is reused across repetitions and
    // across consecutive cases whose admitted plan hash is equal.
    let mut cached = None;
    for case in cases {
        if !run.options.compile_once {
            cached = None;
        }
        for rep in 0..run.options.reps {
            if output.contains(&run.options.suite, &case.id, rep) {
                continue;
            }
            let mut record = run.record(&case, rep, cached.is_some());
            let outcome = run.repetition(&case, rep, &mut record, &mut cached);
            match outcome {
                Ok(status) => record["status"] = json!(status),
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

struct Run {
    root: PathBuf,
    options: Options,
    tools: Tools,
    environment: Value,
    crs_ready: bool,
}

struct PreparedRun {
    compiler: Compiler,
    prepared: Prepared,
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
            "schema": SCHEMA, "run_id": self.options.run_id, "suite": self.options.suite,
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
        let start = Instant::now();
        let fixture = case.issue();
        record["issuance_s"] = json!(start.elapsed().as_secs_f64());
        let mut fixture = fixture?;
        record["credential_count"] = json!(fixture.credentials.len());
        record["credential_quad_counts"] = json!(fixture
            .credentials
            .iter()
            .map(|credential| credential.credential.count)
            .collect::<Vec<_>>());
        fixture.check_engine(case)?;
        record["expected_answer"] = fixture.expected.as_ref().map_or(Value::Null, answer_json);
        let (plan, interpreted) = match case.admit(&fixture, record) {
            Ok(result) => result,
            // A record signed by one trusted issuer that claims another issuer is
            // rejected at admission; that rejection is the control's outcome.
            Err(error @ Error::Invalid(_)) if case.id.contains("-forged-issuer-claim-") => {
                record["refusal"] = json!(error.to_string());
                return Ok("refused");
            }
            Err(error @ (Error::Excluded(_) | Error::Unsupported(_) | Error::Capacity(_))) => {
                let expected = match case.query_id.as_str() {
                    "q3" => Some("CONSTRUCT"),
                    "q5" => Some("STRSTARTS"),
                    _ => None,
                };
                if let Some(expected) = expected {
                    if !matches!(&error, Error::Unsupported(reason) if reason == expected) {
                        return Err(format!("expected refusal for {expected}: {error}").into());
                    }
                }
                record["refusal"] = json!(error.to_string());
                return Ok("refused");
            }
            Err(error) => return Err(error.into()),
        };
        if fixture.expected.is_none() {
            return Err("expected lowering refusal but the query was admitted".into());
        }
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
        record["intermediate_rows"] = json!(fixture.intermediate_rows(&plan)?);
        let answer_check = case.answer_check(&fixture)?;
        check_answer(&answer_check, &fixture, &interpreted, record)?;
        if self.options.host_only {
            record["skip_reason"] = json!("host-only fixture validation");
            return Ok("skipped");
        }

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
            let artifact = self
                .tools
                .phase(record, "gates_compile", || driver.compile())?;
            let dyadic = self.tools.gates(record, &artifact)?;
            if !self.options.prove_log2.is_some_and(|k| dyadic <= 1u64 << k) {
                if self.options.prove_log2.is_some() {
                    record["proof_skip_reason"] =
                        json!("dyadic circuit exceeds selected proof threshold");
                }
                return Ok("ok");
            }
        }
        if !self.crs_ready {
            measure::ensure_crs(&self.root, &self.options.crs)?;
            self.crs_ready = true;
        }
        record["measurement_scope"] = json!("proof");
        let owned;
        let prepared_run = if let Some(existing) = cached {
            existing
        } else {
            owned = self.prepare(case, &plan, record)?;
            if self.options.compile_once {
                cached.insert(owned)
            } else {
                &owned
            }
        };
        let prepared = &prepared_run.prepared;
        record["vk_bytes"] = json!(prepared.verification_key.len());
        if !scaling && record["gates_circuit_size"].is_null() {
            let workspace = scratch()?;
            let artifact = workspace.path().join("acir.json");
            fs::write(&artifact, serde_json::to_vec(&prepared.artifact)?)?;
            self.tools.gates(record, &artifact)?;
        }
        self.prove(case, &fixture, prepared_run, record, rep, &answer_check)?;
        Ok("ok")
    }

    fn prepare(&self, case: &Case, plan: &Plan, record: &mut Value) -> AnyResult<PreparedRun> {
        let workspace = scratch()?;
        let compiler =
            Compiler::new(workspace.path(), &self.options.zk)?.with_crs_path(&self.options.crs);
        let prepared = self.tools.phase(record, "prepare", || {
            compiler.prepare_with_table_rows(
                &case.query,
                plan.bounds(),
                case.slots.as_deref(),
                plan.opening_profile(),
                plan.envelope_features(),
                case.table_rows.as_deref(),
            )
        });
        let gates = self.tools.prepare_gates(record);
        let prepared = prepared?;
        gates?;
        if prepared.plan.hash() != plan.hash() {
            return Err("prepare changed the admitted plan".into());
        }
        Ok(PreparedRun {
            compiler,
            prepared,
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
        let request = make_request(case, fixture, prepared, rep)?;
        record["request_digest"] = json!(hex(&request.digest()));
        let evidence = fixture.evidence(&request.digest());
        let presentation = self.tools.phase(record, "prove", || {
            run.compiler.prove_with_envelope(
                &request,
                &fixture.credentials,
                &[],
                [3; 32],
                &evidence,
                || NOW,
            )
        })?;
        record["proof_bytes"] = json!(presentation.proof.len());
        record["presentation_bytes"] = json!(presentation.encoded()?.len());
        let statement = Statement {
            request_digest: presentation.request_digest,
            input_commitment: presentation.input_commitment,
            signature_mode: presentation.signature_mode,
            result: presentation.result.encode(&SuiteEncoder)?,
        };
        let words = Layout::new(&prepared.plan).reconstruct_authenticated_with_envelope(
            &prepared.plan,
            &statement,
            &request.envelope_inputs()?,
        )?;
        let inputs = public_input_bytes(&words);
        record["public_inputs"] = json!(words.len());
        record["public_input_bytes"] = json!(inputs.len());
        let audience = Identifier::new(AUDIENCE)?;
        let store = Challenge::default();
        let answer = self.tools.phase(record, "verify", || {
            run.compiler.verify(
                &request,
                &presentation,
                &SuiteEncoder,
                &audience,
                &store,
                || NOW,
            )
        })?;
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
                return Err(error);
            }
            if record["node_status"].is_null() {
                record["node_status"] = json!("ok");
            }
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
    if let Some(engine) = &fixture.engine_answer {
        record["engine_answer"] = answer_json(engine);
        let matches = check.matches(answer, engine);
        record["engine_answer_matches"] = json!(matches);
        if !matches {
            return Err("answer differs from sparq-engine".into());
        }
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
    let plan = &prepared.plan;
    let features = plan.envelope_features();
    let ask = plan.form() == ResultForm::Ask;
    let id = |s: &str| Identifier::new(s);
    let challenge =
        Sha256::digest(format!("sparq-paper-bench:{}:{rep}", case.id).as_bytes()).into();
    let stored = StoredRequest::new(StoredRequestSpec {
        requirements: QueryRequirements::new(RequirementsSpec {
            contract: if ask {
                ResultContract::AskBoolean
            } else {
                ResultContract::SelectSequence
            },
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
        form: if ask {
            QueryForm::Ask
        } else {
            QueryForm::Select
        },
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
    for dir in ["noir-query/core", "compose/compose_core", "dual-leaf-v2"] {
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
    fn unordered_slice_checks_both_oracles() -> AnyResult<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut case = cases::catalogue(&root, "catalogue-n0")?
            .into_iter()
            .find(|case| case.id == "slice")
            .expect("catalogue slice case");
        let mut fixture = case.issue()?;
        fixture.check_engine(&case)?;
        let expected = fixture.expected.clone().expect("sliced engine answer");
        fixture.engine_answer = Some(expected.clone());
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
        let expected = fixture.expected.as_ref().expect("two-row engine answer");
        assert!(check.matches(expected, expected));
        assert!(!check.matches(&select("s", &["urn:a", "urn:a"]), expected));

        case.query = "SELECT DISTINCT ?s WHERE {?s <urn:p> ?x} ORDER\nBY ?s LIMIT 2".into();
        fixture.check_engine(&case)?;
        let check = case.answer_check(&fixture)?;
        let expected = fixture.expected.as_ref().expect("ordered engine answer");
        assert_eq!(check.name(), "exact");
        assert!(check.matches(&select("s", &["urn:a", "urn:b"]), expected));
        assert!(!check.matches(&select("s", &["urn:b", "urn:a"]), expected));
        Ok(())
    }
}
