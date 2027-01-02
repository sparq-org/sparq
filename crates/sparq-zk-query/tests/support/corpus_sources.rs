//! Common native inputs for execution and package compiler agreement.
use serde_json::Value;
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) fn root() -> std::path::PathBuf {
    // Named through `zk`, the directory ci/path-ownership.toml lists for these tests.
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    zk.parent().unwrap().to_owned()
}

pub(crate) fn fragments() -> &'static BTreeMap<String, Value> {
    static FRAGMENTS: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
    FRAGMENTS.get_or_init(|| {
        std::fs::read_dir(root().join("zk/noir-query/coverage.d"))
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                let bytes = std::fs::read(entry.path()).unwrap();
                (name, serde_json::from_slice(&bytes).unwrap())
            })
            .collect()
    })
}

pub(crate) fn corpus() -> Value {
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
    let source = include_str!("../../../../zk/sparql-evaluator/fixtures/conformance/core.nt");
    let mut lines: Vec<_> = source.lines().collect();
    lines.sort_unstable();
    identity["expected"] = serde_json::json!({
        "kind": "result", "result": {"Graph": {"ntriples": lines.join("\n") + "\n"}}
    });
    let local: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../zk/noir-query/fixtures/conformance.json"
    ))
    .unwrap();
    let cases = corpus["cases"].as_array_mut().unwrap();
    cases.extend(local);
    for fragment in fragments().values() {
        for row in fragment["cases"].as_array().into_iter().flatten() {
            if let Some(fixture) = row.get("fixture") {
                if let Some(existing) = cases.iter_mut().find(|c| c["id"] == row["id"]) {
                    // The engine's rows then stand beside the specified ones.
                    let named = &fixture["expected"]["result"]["Select"]["engine_rows"];
                    assert!(existing["expected"]["kind"] == "rejection" || named.is_array());
                    assert_eq!(fixture["query"], Value::Null);
                    existing["expected"] = fixture["expected"].clone();
                } else {
                    let mut fixture = fixture.clone();
                    fixture["id"] = row["id"].clone();
                    cases.push(fixture);
                }
            }
        }
        if let Some(fixtures) = fragment.get("fixtures") {
            cases.extend(fixtures.as_array().unwrap().iter().cloned());
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    for fixture in cases.iter() {
        let id = fixture["id"].as_str().unwrap();
        assert!(ids.insert(id), "duplicate coverage fixture: {id}");
    }
    corpus
}
pub(crate) fn merged_manifest() -> Value {
    let mut m: Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("zk/noir-query/coverage.json")).unwrap(),
    )
    .unwrap();
    let mut replaced = std::collections::BTreeSet::new();
    for fragment in fragments().values() {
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
                    // Isolated controls supplement the central runner. Keep
                    // its corpus identifiers under the passing-case check.
                    if group != "cases" {
                        for field in ["positive_cases", "rejection_cases"] {
                            for id in slot[field].as_array().into_iter().flatten() {
                                let ids = row[field].as_array_mut().unwrap();
                                if !ids.contains(id) {
                                    ids.push(id.clone());
                                }
                            }
                        }
                    }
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
