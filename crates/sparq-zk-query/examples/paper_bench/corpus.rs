use super::*;
use sparq_core::Graph;
use sparq_zk_query::{
    interp::{self, Cell, CredentialCells, EncodeTerm, ResultValue, Word},
    lower::lower,
    witness::prover_toml,
};
use std::collections::BTreeMap;

const SCOPE: &str =
    "supplied RDF cells and table trace; no credential authentication or proof generation";
const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 16,
    rows_per_table: 4,
};

pub(super) fn run(root: &Path, args: &[String]) -> AnyResult<()> {
    let mut out = None;
    let mut limit = usize::MAX;
    let mut timeout = 120u64;
    let mut resume = false;
    let mut host_only = false;
    let mut zk = root.join("zk");
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag.as_str() {
            "--out" => out = Some(measure::external_path(root, Path::new(value()?))?),
            "--limit" => limit = value()?.parse()?,
            "--case-timeout" => timeout = value()?.parse()?,
            "--zk" => zk = Path::new(value()?).canonicalize()?,
            "--resume" => resume = true,
            "--host-only" => host_only = true,
            _ => return Err(format!("unknown corpus option {flag}").into()),
        }
    }
    let out = out.ok_or("corpus requires --out")?;
    if timeout == 0 {
        return Err("--case-timeout must be positive".into());
    }
    let directory = root.join("zk/sparql-evaluator/fixtures/conformance");
    let raw = fs::read(directory.join("cases.json"))?;
    let core = fs::read_to_string(directory.join("core.nt"))?;
    let corpus: Value = serde_json::from_slice(&raw)?;
    let fixtures = corpus["cases"].as_array().ok_or("missing corpus cases")?;
    let library = measure::circuit_library(&zk)?;
    let tools = if host_only {
        None
    } else {
        Some(Tools::install()?)
    };
    env::set_var("SPARQ_BENCH_CORPUS_TIMEOUT", timeout.to_string());

    let mut report = json!({
        "schema": SCHEMA, "schema_revision": SCHEMA_REVISION, "suite": "corpus", "scope": SCOPE,
        "build_commit": BUILD_COMMIT, "build_dirty": build_dirty(),
        "cases_sha256": hex(&Sha256::digest(raw)), "default_dataset_sha256": hex(&Sha256::digest(core.as_bytes())),
        "circuit_library": library, "environment": measure::environment(root, tools.as_ref()),
        "bounds": {"credentials": BOUNDS.credentials, "quads_per_credential": BOUNDS.quads_per_credential, "rows_per_table": BOUNDS.rows_per_table},
        "case_timeout_s": timeout,
    });
    let mut rows = fixtures.iter().map(|fixture| json!({
        "schema": SCHEMA, "schema_revision": SCHEMA_REVISION, "id": fixture["id"], "scope": SCOPE,
        "fixture_expectation": fixture["expected"]["kind"],
        "status": "not-attempted", "reason": "pending", "refusal_reason": null,
    })).collect::<Vec<_>>();
    if resume && out.exists() {
        let previous: Value = serde_json::from_slice(&fs::read(&out)?)?;
        for key in [
            "schema",
            "schema_revision",
            "suite",
            "cases_sha256",
            "default_dataset_sha256",
            "circuit_library",
            "bounds",
            "build_commit",
            "build_dirty",
        ] {
            if previous[key] != report[key] {
                return Err(format!("corpus resume provenance differs in {key}").into());
            }
        }
        if previous["environment"]["git_commit"] != report["environment"]["git_commit"]
            || previous["environment"]["git_dirty"] != report["environment"]["git_dirty"]
        {
            return Err("corpus resume checkout differs".into());
        }
        let previous = previous["cases"]
            .as_array()
            .ok_or("missing prior corpus cases")?;
        if previous.len() != rows.len() {
            return Err("corpus resume case count differs".into());
        }
        for (row, saved) in rows.iter_mut().zip(previous) {
            if row["id"] != saved["id"] {
                return Err("corpus resume case order differs".into());
            }
            if matches!(saved["status"].as_str(), Some("pass" | "refused")) {
                *row = saved.clone();
            }
        }
    }
    checkpoint(&out, &mut report, &rows)?;
    for (index, fixture) in fixtures.iter().enumerate() {
        let row = &mut rows[index];
        if matches!(row["status"].as_str(), Some("pass" | "refused")) {
            continue;
        }
        let query = fixture["query"].as_str().ok_or("missing corpus query")?;
        match lower(query, BOUNDS) {
            Err(
                error @ (Error::Excluded(_)
                | Error::Unsupported(_)
                | Error::Capacity(_)
                | Error::Parse(_)),
            ) => {
                record_refusal(row, &error);
            }
            Err(error) => fail(row, &error.to_string()),
            Ok(plan) => {
                let data = fixture["dataset"].as_str().unwrap_or(&core);
                let expected = fixture["expected"].get("result");
                match prepare(&plan, query, data, expected) {
                    Ok(input) => {
                        row["host_oracles_match"] = json!(true);
                        if let Some(tools) = tools.as_ref().filter(|_| limit > 0) {
                            limit -= 1;
                            match execute(tools, &zk, &plan, &input, row) {
                                Ok(()) => {
                                    row["status"] = json!("pass");
                                    row["reason"] = Value::Null;
                                }
                                Err(error) => record_error(row, error.as_ref()),
                            }
                        } else {
                            row["reason"] = json!(if host_only {
                                "host-only"
                            } else {
                                "circuit attempt limit reached"
                            });
                        }
                    }
                    Err(error) => record_error(row, error.as_ref()),
                }
            }
        }
        eprintln!("corpus {} {}", row["id"], row["status"]);
        checkpoint(&out, &mut report, &rows)?;
    }
    if rows.iter().any(|r| r["status"] == "fail") {
        return Err("one or more corpus cases failed; see the JSON output".into());
    }
    Ok(())
}

fn checkpoint(path: &Path, report: &mut Value, rows: &[Value]) -> AnyResult<()> {
    let mut totals = BTreeMap::<&str, usize>::new();
    let mut reasons = BTreeMap::<&str, usize>::new();
    for row in rows {
        let status = row["status"].as_str().expect("corpus status");
        *totals.entry(status).or_default() += 1;
        if let Some(reason) = row["refusal_reason"].as_str() {
            *reasons.entry(reason).or_default() += 1;
        }
    }
    let count = |status: &str| totals.get(status).copied().unwrap_or_default();
    report["cases"] = json!(rows);
    report["totals"] = json!({
        "total": rows.len(), "passing": count("pass"), "refused": count("refused"),
        "refused_by_reason": reasons, "not_attempted": count("not-attempted"), "failed": count("fail"),
    });
    crate::report::write_json(path, report)
}

fn record_refusal(row: &mut Value, error: &Error) {
    let reason = match error {
        Error::Excluded(reason) => format!("excluded: {reason}"),
        Error::Unsupported(reason) => format!("unsupported: {reason}"),
        Error::Capacity(reason) => format!("capacity: {reason}"),
        Error::Parse(_) => "SPARQL parse".into(),
        _ => unreachable!("expected an admission refusal"),
    };
    row["status"] = json!("refused");
    row["refusal_reason"] = json!(reason);
    row["reason"] = json!(error.to_string());
    row["refusal_stage"] = json!("admission");
}

fn fail(row: &mut Value, message: &str) {
    row["status"] = json!("fail");
    row["reason"] = json!(message);
}

fn record_error(row: &mut Value, error: &(dyn std::error::Error + 'static)) {
    match error.downcast_ref::<Error>() {
        Some(error @ (Error::Excluded(_) | Error::Unsupported(_) | Error::Capacity(_))) => {
            record_refusal(row, error);
        }
        _ => fail(row, &error.to_string()),
    }
}

fn encode(term: &oxrdf::Term) -> Result<Cell, Error> {
    let mut cell = SuiteEncoder.encode(term)?;
    if cell.kind == 2 {
        cell.scope = 1;
    }
    Ok(cell)
}

fn prepare(plan: &Plan, query: &str, source: &str, expected: Option<&Value>) -> AnyResult<String> {
    let mut vocabulary = Vec::new();
    let mut quads = oxttl::NTriplesParser::new()
        .for_slice(source.as_bytes())
        .map(|triple| -> AnyResult<[Cell; 4]> {
            let triple = triple?;
            vocabulary.extend([
                triple.subject.clone().into(),
                triple.predicate.clone().into(),
                triple.object.clone(),
            ]);
            Ok([
                encode(&triple.subject.into())?,
                encode(&triple.predicate.into())?,
                encode(&triple.object)?,
                Cell::default(),
            ])
        })
        .collect::<AnyResult<Vec<_>>>()?;
    quads.sort_by_key(|quad| quad.map(|cell| cell.enc));
    quads.dedup();
    let data = [CredentialCells::supplied(quads)];
    let mut trace = interp::evaluate(plan, &data, &SuiteEncoder)?;
    let graph = Graph::load_str(source, "ntriples")?;
    match &trace.result {
        ResultValue::Construct(_) => {
            let answer = trace.release(plan, &vocabulary, &SuiteEncoder)?;
            let sparq_zk_query::answer::Answer::Construct { ntriples } = &answer else {
                return Err("CONSTRUCT did not release a graph".into());
            };
            if expected.is_some_and(|e| e["Graph"]["ntriples"] != *ntriples)
                || cases::engine_answer(query, &graph)? != answer
            {
                return Err(
                    "CONSTRUCT graph differs across the engine, fixture and plan interpreter"
                        .into(),
                );
            }
        }
        ResultValue::Ask(actual) => {
            if expected.is_some_and(|e| e["Ask"].as_bool() != Some(*actual))
                || sparq_engine::ask(&graph, query)? != *actual
            {
                return Err(
                    "ASK result differs across the engine, fixture and plan interpreter".into(),
                );
            }
        }
        ResultValue::Select { variables, rows } => {
            let engine = sparq_engine::query(&graph, query)?;
            if engine
                .vars
                .iter()
                .map(|v| v.as_str())
                .ne(variables.iter().map(String::as_str))
            {
                return Err(
                    "SELECT variables differ across the engine, fixture and plan interpreter"
                        .into(),
                );
            }
            let engine_rows = engine
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|term| term.as_ref().map(|t| encode(t).map(|c| c.enc)).transpose())
                        .collect::<Result<Vec<_>, _>>()
                })
                .collect::<Result<Vec<_>, _>>()?;
            let expected = expected.map(|e| &e["Select"]);
            let reference = if let Some(expected) = expected {
                let names: Vec<String> = serde_json::from_value(expected["variables"].clone())?;
                if *variables != names {
                    return Err("SELECT variables differ from the fixture".into());
                }
                Some(
                    expected["rows"]
                        .as_array()
                        .ok_or("missing corpus rows")?
                        .iter()
                        .map(|row| {
                            row.as_array()
                                .ok_or("invalid corpus row")?
                                .iter()
                                .map(expected_cell)
                                .collect::<AnyResult<Vec<_>>>()
                        })
                        .collect::<AnyResult<Vec<_>>>()?,
                )
            } else {
                None
            };
            let actual = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|c| c.bound.then_some(c.enc))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            let order_rows = |mut rows: Vec<_>| {
                if expected.is_none_or(|expected| expected["order"] == "Bag") {
                    rows.sort_unstable();
                }
                rows
            };
            let actual = order_rows(actual);
            if actual != order_rows(engine_rows)
                || reference.is_some_and(|rows| actual != order_rows(rows))
            {
                return Err(
                    "SELECT rows differ across the engine, fixture and plan interpreter".into(),
                );
            }
        }
    }
    Ok(prover_toml(
        plan,
        &data,
        &SuiteEncoder,
        &trace,
        [7; 32],
        [3; 32],
    )?)
}

fn expected_cell(term: &Value) -> AnyResult<Option<Word>> {
    if term.is_null() {
        return Ok(None);
    }
    let line = format!(
        "<urn:s> <urn:p> {} .",
        term.as_str().ok_or("invalid corpus term")?
    );
    let triple = oxttl::NTriplesParser::new()
        .for_slice(line.as_bytes())
        .next()
        .ok_or("missing corpus triple")??;
    Ok(Some(encode(&triple.object)?.enc))
}

fn execute(tools: &Tools, zk: &Path, plan: &Plan, input: &str, row: &mut Value) -> AnyResult<()> {
    let workspace = scratch()?;
    let package = codegen::generate_operator_fixture(plan)?;
    stage_libraries(zk, workspace.path())?;
    for (name, source) in package.files {
        write_source(&workspace.path().join(name), source)?;
    }
    let driver = ProgramProver::new(workspace.path(), &package.name)?;
    row["tool_calls"] = json!([]);
    tools.phase(row, "corpus", || driver.execute(input, "corpus"))
}
