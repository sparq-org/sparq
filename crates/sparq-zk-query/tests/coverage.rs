#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;
use fixture_support::{dataset, FixtureEncoder, Workspace};
use serde_json::Value;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    interp::{evaluate, Cell, CredentialCells, ResultValue, Trace},
    lower::lower,
    witness::prover_toml,
};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../")
}
fn corpus() -> Value {
    let mut corpus: Value = serde_json::from_str(
        &std::fs::read_to_string(
            root().join("zk/sparql-evaluator/fixtures/conformance/cases.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // The shared SELECT/ASK profile uses this identity query as an admission
    // negative. For the graph profile its exact answer is the entire source.
    let identity = corpus["cases"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|case| case["id"] == "reject-construct")
        .unwrap();
    let source = include_str!("../../../zk/sparql-evaluator/fixtures/conformance/core.nt");
    let mut lines: Vec<_> = source.lines().collect();
    lines.sort_unstable();
    identity["expected"] = serde_json::json!({
        "kind": "result", "result": {"Graph": {"ntriples": lines.join("\n") + "\n"}}
    });
    let local: Vec<Value> =
        serde_json::from_str(include_str!("../../../zk/noir-query/fixtures/conformance.json"))
            .unwrap();
    corpus["cases"].as_array_mut().unwrap().extend(local);
    // A lane can supply its own positive fixture, including for an admission
    // negative in the shared evaluator. Keep the original query in that case.
    for fragment in lane_fragments() {
        for row in fragment["cases"].as_array().into_iter().flatten() {
            if let Some(fixture) = row.get("fixture") {
                let cases = corpus["cases"].as_array_mut().unwrap();
                if let Some(existing) = cases.iter_mut().find(|c| c["id"] == row["id"]) {
                    assert_eq!(existing["expected"]["kind"], "rejection");
                    assert_eq!(fixture["query"], Value::Null);
                    existing["expected"] = fixture["expected"].clone();
                } else {
                    let mut fixture = fixture.clone();
                    fixture["id"] = row["id"].clone();
                    cases.push(fixture);
                }
            }
        }
    }
    corpus
}

fn lane_fragments() -> impl Iterator<Item = Value> {
    let mut fragments: Vec<_> = std::fs::read_dir(root().join("zk/noir-query/coverage.d"))
        .unwrap()
        .map(Result::unwrap)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .collect();
    fragments.sort_by_key(|e| e.file_name());
    fragments
        .into_iter()
        .map(|f| serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap())
}

fn merged_manifest() -> Value {
    let mut m: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/noir-query/coverage.json")).unwrap(),
    )
    .unwrap();
    let mut replaced = std::collections::BTreeSet::new();
    for fragment in lane_fragments() {
        for (group, key) in [("cases", "id"), ("features", "id"), ("functions", "name")] {
            for row in fragment[group].as_array().into_iter().flatten() {
                let name = row[key].as_str().unwrap();
                assert!(
                    replaced.insert((group.to_owned(), name.to_owned())),
                    "conflicting lane fragment: {group}/{name}"
                );
                let mut row = row.clone();
                row["evidence"] = fragment["evidence"].clone();
                if let Some(slot) = m[group]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|r| r[key] == name)
                {
                    *slot = row;
                } else if group == "cases" && row["fixture"]["expected"]["kind"] == "result" {
                    assert_eq!(row["status"], "passing");
                    m["cases"].as_array_mut().unwrap().push(row);
                } else {
                    // These reviewed integration probes are outside the standard
                    // inventory and cannot alter its passing floor.
                    assert!(
                        matches!(
                            (group, name),
                            ("features", "target_query_expressions")
                                | ("features", "term_functions_second_group")
                                | ("features", "temporal_functions_second_group")
                                | ("features", "numeric_functions_second_group")
                                | ("features", "literal_dispatch_and_capacity_controls")
                                | ("functions", "to_term(boolean,integer,decimal)")
                        ),
                        "unknown inventory row: {group}/{name}"
                    );
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_eq!(row["guest_proof_evidence"], "not_asserted");
                    assert_eq!(row["status"], "partial_fixture_coverage");
                    if m["isolated_extensions"].is_null() {
                        m["isolated_extensions"] = serde_json::json!([]);
                    }
                    m["isolated_extensions"].as_array_mut().unwrap().push(row);
                }
            }
        }
    }
    m
}
const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 16,
    rows_per_table: 4,
};

fn bounds(fixture: &Value) -> Bounds {
    if let Some(rows) = fixture["rows"].as_u64() {
        Bounds {
            rows_per_table: rows.try_into().unwrap(),
            quads_per_credential: fixture["quads"].as_u64().unwrap_or(4).try_into().unwrap(),
            ..B
        }
    } else if fixture["id"] == "reject-construct" {
        Bounds {
            rows_per_table: 16,
            ..B
        }
    } else {
        B
    }
}

fn package_optional_cases() -> impl Iterator<Item = (Value, sparq_zk_query::plan::Plan)> {
    let bounds = Bounds {
        rows_per_table: 16,
        ..B
    };
    let corpus = corpus();
    [
        "optional-exists-merged-conjunct",
        "optional-not-exists-unbound",
    ]
    .into_iter()
    .map(move |id| {
        let case = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        let plan = lower(case["query"].as_str().unwrap(), bounds).unwrap();
        (case.clone(), plan)
    })
}

#[test]
fn optional_exists_matches_the_engine_at_package_compiler_bounds() {
    for (case, plan) in package_optional_cases() {
        host_fixture(&case, &plan);
        sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn optional_exists_package_witness_controls() {
    let Some(gate) = support::gate("optional_exists_package_witness_controls", &["nargo", "bb"])
    else {
        return;
    };
    for (case, plan) in package_optional_cases() {
        let (data, trace) = host_fixture(&case, &plan);
        let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let render = |t: &Trace, digest| {
            prover_toml(&plan, &data, &FixtureEncoder, t, [digest; 32], [3; 32]).unwrap()
        };
        let honest = render(&trace, 7);
        driver.execute(&honest, "honest").unwrap();
        fixture_support::assert_filter_controls(&driver, &plan, &trace, &honest, render);
    }
    support::complete(gate);
}

#[test]
fn workspaces_for_the_same_plan_can_coexist() {
    let plan = lower("ASK {}", B).unwrap();
    let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
    let first = Workspace::new(&package);
    let second = Workspace::new(&package);
    assert_ne!(first.0, second.0);
    drop(first);
    assert!(second.0.join("Nargo.toml").is_file());
}

#[test]
fn manifest_covers_the_corpus_without_overstating_and_never_lowers_the_floor() {
    let m = merged_manifest();
    let c = corpus();
    let inventory: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/sparql-evaluator/coverage.json")).unwrap(),
    )
    .unwrap();
    for (group, key) in [("cases", "id"), ("features", "id"), ("functions", "name")] {
        let source = if group == "cases" { &c } else { &inventory };
        let expected: std::collections::BTreeSet<_> = source[group]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[key].as_str().unwrap())
            .collect();
        let actual: std::collections::BTreeSet<_> = m[group]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[key].as_str().unwrap())
            .collect();
        assert_eq!(expected, actual, "{group} inventory");
        assert_eq!(
            actual.len(),
            m[group].as_array().unwrap().len(),
            "duplicate {group}"
        );
    }
    assert_eq!(m["evidence"]["negative_cases_are_feature_support"], false);
    let cases = m["cases"].as_array().unwrap();
    for entry in cases {
        let fixture = c["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == entry["id"])
            .unwrap();
        match entry["status"].as_str().unwrap() {
            "passing" => {
                assert_eq!(fixture["expected"]["kind"], "result");
                lower(fixture["query"].as_str().unwrap(), bounds(fixture)).unwrap();
            }
            "refused" => assert_eq!(
                lower(fixture["query"].as_str().unwrap(), bounds(fixture))
                    .unwrap_err()
                    .to_string(),
                entry["refusal"].as_str().unwrap()
            ),
            "not_attempted" => (),
            other => panic!("unknown status {other}"),
        }
    }
    for group in ["features", "functions"] {
        for row in m[group].as_array().unwrap() {
            let positives = row["positive_cases"].as_array().unwrap();
            assert!(matches!(
                row["status"].as_str(),
                Some("not_attempted" | "refused" | "partial_fixture_coverage")
            ));
            if row["status"] == "partial_fixture_coverage" {
                assert!(!positives.is_empty());
            } else {
                assert!(positives.is_empty());
            }
            for id in positives {
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("noir:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_eq!(row["guest_proof_evidence"], "not_asserted");
                    assert_noir_reference(reference, false);
                    continue;
                }
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("rust:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_eq!(row["guest_proof_evidence"], "not_asserted");
                    assert_rust_reference(reference);
                    continue;
                }
                assert!(
                    cases
                        .iter()
                        .any(|c| c["id"] == *id && c["status"] == "passing"),
                    "feature claim lacks executed case: {id}"
                );
            }
            for id in row["rejection_cases"].as_array().into_iter().flatten() {
                if let Some(reference) = id.as_str().and_then(|s| s.strip_prefix("noir:")) {
                    assert_eq!(row["evidence"]["layer"], "isolated_gadget_execution");
                    assert_noir_reference(reference, true);
                }
            }
        }
    }
    for row in m["isolated_extensions"].as_array().into_iter().flatten() {
        assert_isolated_extension(row);
    }
    let floor: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/noir-query/coverage-floor.json")).unwrap(),
    )
    .unwrap();
    for id in floor["passing_cases"].as_array().unwrap() {
        assert!(
            cases
                .iter()
                .any(|c| c["id"] == *id && c["status"] == "passing"),
            "coverage floor: {id}"
        );
    }
}

#[test]
fn isolated_expression_extensions_require_noir_controls() {
    let manifest = merged_manifest();
    for row in manifest["isolated_extensions"].as_array().unwrap() {
        assert_isolated_extension(row);
    }
    let mut host_only = manifest["isolated_extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "literal_dispatch_and_capacity_controls")
        .unwrap()
        .clone();
    host_only["positive_cases"] =
        serde_json::json!(["rust:expr_tests::literal_dispatch_recommendation_table"]);
    assert!(std::panic::catch_unwind(|| assert_isolated_extension(&host_only)).is_err());
}

fn assert_isolated_extension(row: &Value) {
    assert_eq!(row["guest_proof_evidence"], "not_asserted");
    assert!(
        row["positive_cases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id.as_str().is_some_and(|s| s.starts_with("noir:"))),
        "isolated expression coverage needs a native gadget control"
    );
    for (group, rejection) in [("positive_cases", false), ("rejection_cases", true)] {
        for id in row[group].as_array().unwrap() {
            let id = id.as_str().unwrap();
            if let Some(reference) = id.strip_prefix("noir:") {
                assert_noir_reference(reference, rejection);
            } else if let Some(reference) = id.strip_prefix("rust:") {
                assert!(!rejection);
                if matches!(
                    reference,
                    "expr_tests::literal_dispatch_recommendation_table"
                        | "expr_tests::cell_alias_binding_keeps_rdf_identity"
                ) {
                    // These supplemental host controls run in the ordinary Rust legs.
                    // Native gadget controls above remain independently required.
                    let (module, function, _) = rust_test_source(reference);
                    let inventory = std::fs::read_to_string(
                        root().join("crates/sparq-zk-query/tests/live-tests.txt"),
                    )
                    .unwrap();
                    assert!(!inventory
                        .lines()
                        .any(|line| line == format!("live src/lower/{module}.rs::{function}")));
                } else {
                    assert_rust_reference(reference);
                }
            } else {
                panic!("unknown isolated evidence reference: {id}");
            }
        }
    }
}

fn rust_test_source(reference: &str) -> (String, String, String) {
    let (module, function) = reference.split_once("::").expect("Rust test reference");
    for identifier in [module, function] {
        assert!(
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
    }
    let source = std::fs::read_to_string(
        root()
            .join("crates/sparq-zk-query/src/lower")
            .join(format!("{module}.rs")),
    )
    .unwrap();
    let (before, _) = source
        .split_once(&format!("fn {function}("))
        .expect("referenced live Rust test");
    assert_eq!(
        before
            .lines()
            .rev()
            .find(|s| !s.trim().is_empty())
            .unwrap()
            .trim(),
        "#[test]"
    );
    (module.to_owned(), function.to_owned(), source)
}

fn assert_rust_reference(reference: &str) {
    let (module, function, source) = rust_test_source(reference);
    let (_, body) = source
        .split_once(&format!("fn {function}("))
        .expect("referenced live Rust test");
    // The gate checker parses Rust functions, including their embedded Noir tests.
    assert!(body.contains("crate::support::gate("));
    assert!(body.contains("crate::support::complete("));
    let inventory =
        std::fs::read_to_string(root().join("crates/sparq-zk-query/tests/live-tests.txt")).unwrap();
    assert!(inventory
        .lines()
        .any(|line| line == format!("live src/lower/{module}.rs::{function}")));
}

// Isolated gadget references are tracked separately from generated-query cases.
// The workflow runs the committed package's tests; these references cannot raise
// the query corpus floor or claim guest-proof coverage.
fn assert_noir_reference(reference: &str, rejection: bool) {
    let (module, function) = reference.split_once("::").expect("Noir test reference");
    assert!(module
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    assert!(function
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let source = std::fs::read_to_string(
        root()
            .join("zk/noir-query/core/src")
            .join(format!("{module}.nr")),
    )
    .expect("referenced Noir module");
    let declaration = format!("fn {function}(");
    let preceding = source
        .split_once(&declaration)
        .expect("referenced Noir test")
        .0;
    let attribute = preceding
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap()
        .trim();
    if rejection {
        assert!(
            attribute.starts_with("#[test(should_fail"),
            "rejection test: {reference}"
        );
    } else {
        assert_eq!(attribute, "#[test]", "positive test: {reference}");
    }
}

fn assert_expected(trace: &Trace, fixture: &Value) {
    let expected = &fixture["expected"]["result"];
    match &trace.result {
        ResultValue::Construct(_) => unreachable!("graph oracle checks canonical bytes"),
        ResultValue::Ask(value) => assert_eq!(Some(*value), expected["Ask"].as_bool()),
        ResultValue::Select { variables, rows } => {
            let expected = &expected["Select"];
            assert_eq!(
                *variables,
                expected["variables"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            );
            let mut expected_rows = vec![];
            for row in expected["rows"].as_array().unwrap() {
                let mut cells = vec![];
                for term in row.as_array().unwrap() {
                    if term.is_null() {
                        cells.push(None);
                        continue;
                    }
                    let (_, terms) =
                        dataset(&format!("<urn:s> <urn:p> {} .", term.as_str().unwrap()));
                    use sparq_zk_query::interp::EncodeTerm;
                    cells.push(Some(FixtureEncoder.encode(&terms[2]).unwrap().enc));
                }
                expected_rows.push(cells);
            }
            let mut actual: Vec<Vec<_>> = rows
                .iter()
                .map(|r| r.iter().map(|c| c.bound.then_some(c.enc)).collect())
                .collect();
            if expected["order"] == "Bag" {
                actual.sort();
                expected_rows.sort();
            }
            assert_eq!(actual, expected_rows, "{}", fixture["id"]);
        }
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn corpus_cases_execute_with_engine_expected_result_and_altered_witness_controls() {
    let Some(gate) = support::gate(
        "corpus_cases_execute_with_engine_expected_result_and_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(|fixture| !is_property_path_case(fixture) && !is_construct(fixture));
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn property_path_corpus_executes_with_altered_witness_controls() {
    let Some(gate) = support::gate(
        "property_path_corpus_executes_with_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(is_property_path_case);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_sequence_controls() {
    let Some(gate) = support::gate("order_lane_sequence_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "ordered-limit-offset"
                | "subquery-order-does-not-order-outer-bag"
                | "seq-private"
                | "seq-private-distinct"
                | "seq-tie"
                | "seq-slice"
                | "seq-desc-slice"
                | "seq-abs"
                | "seq-constant-lang"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_join_controls() {
    let Some(gate) = support::gate("order_lane_join_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("seq-optional-") || id == "seq-minus"
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_numeric_controls() {
    let Some(gate) = support::gate("order_lane_numeric_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("seq-ieee-") || id.starts_with("seq-time-")
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_term_controls() {
    let Some(gate) = support::gate("order_lane_term_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "seq-mixed"
                | "seq-mixed-errors"
                | "seq-invalid-boolean"
                | "seq-temporal"
                | "seq-precision"
                | "seq-unbound"
                | "seq-language"
                | "seq-nested"
                | "seq-construct-limit"
                | "seq-desc"
                | "seq-asc"
                | "seq-short"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_reduction_controls() {
    let Some(gate) = support::gate("order_lane_reduction_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("reduction-")
            || matches!(
                id,
                "path-sequence-aggregate-bag" | "path-alternative-aggregate-bag"
            )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_fixed_chain_controls() {
    let Some(gate) = support::gate("order_lane_fixed_chain_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| fixture["id"].as_str().unwrap().starts_with("chain-"));
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_concat_controls() {
    let Some(gate) = support::gate("order_lane_concat_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        let id = fixture["id"].as_str().unwrap();
        id.starts_with("concat-") || id == "aggregate-group-concat-unambiguous"
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_structural_controls() {
    let Some(gate) = support::gate("order_lane_structural_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| {
        matches!(
            fixture["id"].as_str().unwrap(),
            "reject-query-blank-node"
                | "reject-nullable-path-nested-quantifier"
                | "construct-bag-fresh"
                | "path-inverse"
                | "path-sequence"
                | "path-alternative-duplicates"
                | "path-negated-set"
                | "path-zero-length"
                | "path-zero-or-one"
                | "path-transitive-deduplicates"
                | "path-negated-both-orientations"
                | "path-negated-private-ask"
        )
    });
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn order_lane_local_structural_controls() {
    let Some(gate) = support::gate("order_lane_local_structural_controls", &["nargo", "bb"]) else {
        return;
    };
    execute_corpus_cases(|fixture| fixture["id"].as_str().unwrap().starts_with("struct-"));
    support::complete(gate);
}

fn is_construct(fixture: &Value) -> bool {
    fixture["expected"]["result"]["Graph"].is_object()
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn construct_corpus_executes_with_altered_witness_controls() {
    let Some(gate) = support::gate(
        "construct_corpus_executes_with_altered_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    execute_corpus_cases(is_construct);
    support::complete(gate);
}

fn is_property_path_case(fixture: &Value) -> bool {
    fixture["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| {
            let name = feature.as_str().unwrap();
            name.starts_with("paths_") || name == "nullable_path_composition"
        })
}

fn execute_corpus_cases(in_scope: impl Fn(&Value) -> bool) {
    let corpus = corpus();
    let manifest = merged_manifest();
    let mut workspaces = std::collections::BTreeMap::new();
    let mut executed = 0;
    for fixture in corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| in_scope(f))
    {
        let entry = manifest["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == fixture["id"])
            .unwrap();
        let query = fixture["query"].as_str().unwrap();
        // In addition to the ratcheted claims, exercise every currently admitted
        // positive fixture so new lowering cannot bypass the differential runner.
        if fixture["expected"]["kind"] != "result" {
            continue;
        }
        let plan = match lower(query, bounds(fixture)) {
            Ok(plan) => plan,
            Err(_) if entry["status"] != "passing" => continue,
            Err(e) => panic!("{}: {e}", fixture["id"]),
        };
        eprintln!("Executing {}", fixture["id"]);
        let (data, trace) = host_fixture(fixture, &plan);
        let package = sparq_zk_query::codegen::generate_operator_fixture(&plan).unwrap();
        let workspace = workspaces
            .entry(plan.hash())
            .or_insert_with(|| Workspace::new(&package));
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        driver
            .execute(&input, "corpus")
            .unwrap_or_else(|e| panic!("{}: {e}", fixture["id"]));
        for (n, table) in trace.tables.iter().enumerate() {
            let mut changed = trace.clone();
            if table.rows.is_empty() {
                changed.tables[n].rows.push(vec![
                    Cell::default();
                    plan.nodes()[n].output.variables.len()
                ]);
            } else if table.rows[0].is_empty() {
                changed.tables[n].rows.pop();
            } else {
                changed.tables[n].rows[0][0].enc[31] ^= 1;
            }
            let input =
                prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
            assert!(
                driver.execute(&input, "altered_table").is_err(),
                "{}, node {n}",
                fixture["id"]
            );
        }
        if plan.result_schema().order == sparq_zk_query::plan::CanonicalOrder::Sequence {
            let mut swapped = trace.clone();
            let ResultValue::Select { rows, .. } = &mut swapped.result else {
                panic!("sequence output requires SELECT");
            };
            if let Some(index) = rows.iter().position(|row| row != &rows[0]) {
                rows.swap(0, index);
                // Keep the bag, rebind the public statement, and leave all private inputs intact.
                let input =
                    prover_toml(&plan, &data, &FixtureEncoder, &swapped, [7; 32], [3; 32]).unwrap();
                fixture_support::assert_execution_refused(
                    &driver,
                    &input,
                    "swapped_rows",
                    "canonical permutation",
                );
            }
        }
        fixture_support::assert_result_refused(&driver, &trace, |changed| {
            let render = |p: &sparq_zk_query::plan::Plan, t: &Trace| {
                prover_toml(p, &data, &FixtureEncoder, t, [7; 32], [3; 32])
            };
            let altered = render(&plan, changed);
            if let Some(body) = query.strip_prefix("CONSTRUCT {}") {
                // The host correctly rejects a nonempty result before rendering it.
                // A one-slot template with an absent variable has the identical ABI
                // and witness. Rebind the extra row and run the ORIGINAL circuit.
                assert!(matches!(altered, Err(sparq_zk_query::Error::Capacity(_))));
                let query = format!("CONSTRUCT {{ ?absent ?absent ?absent }}{body}");
                let slot = lower(&query, bounds(fixture)).unwrap();
                let mut substitute = evaluate(&slot, &data, &FixtureEncoder).unwrap();
                assert_eq!(render(&slot, &substitute).unwrap(), input);
                substitute.result = changed.result.clone();
                return render(&slot, &substitute).unwrap();
            }
            altered.unwrap()
        });
        let alternate = prover_toml(&plan, &data, &FixtureEncoder, &trace, [8; 32], [3; 32]).unwrap();
        fixture_support::assert_digest_refused(&driver, &input, &alternate);
        executed += 1;
        eprintln!("Corpus execution and controls passed for {}", fixture["id"]);
    }
    assert!(executed > 0, "no admitted corpus cases executed");
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn compiler_agreement_for_every_passing_plan() {
    let Some(gate) = support::gate(
        "compiler_agreement_for_every_passing_plan",
        &["nargo", "bb", "node"],
    ) else {
        return;
    };
    let corpus = corpus();
    let manifest = merged_manifest();
    let mut programs = std::collections::BTreeMap::new();
    for entry in manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "passing")
    {
        let fixture = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == entry["id"])
            .unwrap();
        let plan = lower(fixture["query"].as_str().unwrap(), bounds(fixture)).unwrap();
        programs.entry(plan.hash()).or_insert(plan);
    }
    assert!(
        !programs.is_empty(),
        "compiler ratchet has no passing plans"
    );
    let mut compared = std::collections::BTreeMap::new();
    for (hash, plan) in &programs {
        let package = sparq_zk_query::codegen::generate_operator_fixture(plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let artifact = driver.compile().unwrap();
        let cache = workspace.0.join("wasm-cache");
        let check = |key: &std::path::Path| {
            let output = support::live_tool(&gate, "node")
                .arg(root().join("zk/noir-query/compiler-agreement/check.mjs"))
                .arg(workspace.0.join(&package.name))
                .arg(&artifact)
                .arg(key)
                .arg(&cache)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        };
        // Every passing plan, XPath plans included, needs bytecode and key agreement.
        check(std::path::Path::new("--compile-only"));
        let key_file = workspace.0.join("agreement.vk");
        std::fs::write(&key_file, driver.canonical_vk(&workspace.0).unwrap()).unwrap();
        check(&key_file);
        let record: Value =
            serde_json::from_slice(&std::fs::read(cache.join("compiler-agreement.json")).unwrap())
                .unwrap();
        assert_eq!(record["status"], "passing");
        assert_eq!(record["bytecode"], "identical");
        assert_eq!(record["key"], "identical");
        assert_eq!(record["program"], package.name);
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(std::fs::read(&artifact).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(record["native_artifact_digest"], digest);
        eprintln!("Compiler agreement {}: {record}", package.name);
        assert!(compared.insert(*hash, record).is_none());
    }
    assert_eq!(
        compared.keys().collect::<Vec<_>>(),
        programs.keys().collect::<Vec<_>>()
    );
    support::complete(gate);
}

fn host_fixture(
    fixture: &Value,
    plan: &sparq_zk_query::plan::Plan,
) -> (Vec<CredentialCells>, Trace) {
    let query = fixture["query"].as_str().unwrap();
    let rdf = fixture
        .get("dataset")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            std::fs::read_to_string(root().join("zk/sparql-evaluator/fixtures/conformance/core.nt"))
                .unwrap()
        });
    // The operator fixture permits an empty slot. The credential suite
    // requires a nonempty document, so there is nothing to sign in this case.
    let cells = if rdf.is_empty() {
        dataset(&rdf).0
    } else {
        let credential = authenticated::sign(&rdf, 0);
        assert_eq!(
            credential.issuer_root().unwrap(),
            authenticated::issuer_root()
        );
        vec![credential.cells(0).unwrap()]
    };
    let mut trace = evaluate(plan, &cells, &FixtureEncoder)
        .unwrap_or_else(|e| panic!("{}: {e}", fixture["id"]));
    if let Some(expected) = fixture["expected"]["result"]["Graph"]["ntriples"].as_str() {
        let (_, vocabulary) = dataset(&rdf);
        let answer = trace.release(plan, &vocabulary, &FixtureEncoder).unwrap();
        assert_eq!(
            answer,
            sparq_zk_query::answer::Answer::Construct {
                ntriples: expected.into(),
            },
            "{query}"
        );
        assert_eq!(
            answer.encode_for_plan(plan).unwrap(),
            trace.witness_result(plan).unwrap()
        );
        fixture_support::assert_engine_graph(query, &rdf, &answer);
        return (cells, trace);
    }
    let sequence = fixture["expected"]["result"]["Select"]["order"] == "Sequence";
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let grouped = plan.nodes().iter().any(|node| {
        matches!(
            node.operator,
            Operator::Concat { .. } | Operator::Closed(ClosedOperator::Group { .. })
        )
    });
    if sequence || grouped {
        // Include computed terms even when a group feeds an ordered subquery.
        let (_, vocabulary) = dataset(&rdf);
        let answer = trace.release(plan, &vocabulary, &FixtureEncoder).unwrap();
        let encoded = answer.encode_for_plan(plan).unwrap();
        if grouped {
            assert_eq!(encoded, trace.witness_result(plan).unwrap());
        }
        if sequence {
            // The complete RDF release also checks lexical order of IRIs.
            assert_eq!(encoded, trace.result);
            let mut released = trace.clone();
            released.result = answer.encode(&FixtureEncoder).unwrap();
            assert_expected(&released, fixture);
            fixture_support::assert_engine_sequence(query, &rdf, &answer);
        }
    }
    if !sequence {
        assert_expected(&trace, fixture);
    }
    fixture_support::assert_engine(query, &rdf, &trace.result);
    (cells, trace)
}

#[test]
fn admitted_corpus_suite_inputs_match_both_host_oracles() {
    for fixture in corpus()["cases"].as_array().unwrap() {
        if fixture["expected"]["kind"] == "result" {
            if let Ok(plan) = lower(fixture["query"].as_str().unwrap(), bounds(fixture)) {
                let _checked = host_fixture(fixture, &plan);
            }
        }
    }
}
