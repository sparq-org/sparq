//! Shared admission overrides, fixture inventory and public compilation bounds.
use serde_json::Value;
use sparq_zk_query::{capacity::Bounds, lower::lower, plan::GenerationMode};

pub fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../")
}
pub fn corpus() -> Value {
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
    let manifest = base_manifest();
    let compiler_fixtures = manifest["evidence"]["compiler_fixtures"].as_str().unwrap();
    let source = root().join("zk/noir-query").join(compiler_fixtures);
    let local: Vec<Value> = serde_json::from_slice(&std::fs::read(source).unwrap()).unwrap();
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
    let mut seen = std::collections::BTreeSet::new();
    for case in corpus["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        assert!(seen.insert(id), "duplicate fixture: {id}");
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

fn base_manifest() -> Value {
    let source = root().join("zk/noir-query/coverage.json");
    serde_json::from_slice(&std::fs::read(source).unwrap()).unwrap()
}

pub fn merged_manifest() -> Value {
    let mut m = base_manifest();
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
pub const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 16,
    rows_per_table: 4,
};

pub fn bounds(fixture: &Value) -> Bounds {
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

/// Emit exactly the passing operator programs, in manifest order. Compare
/// the native plan hash to the generated WebAssembly program before cache use.
pub fn compiler_cases() -> Vec<Value> {
    let fixtures = corpus();
    let cases = fixtures["cases"].as_array().unwrap();
    let manifest = merged_manifest();
    let mut seen = std::collections::BTreeSet::new();
    let mut programs = Vec::new();
    for claim in manifest["cases"].as_array().unwrap() {
        let id = claim["id"].as_str().unwrap();
        assert!(seen.insert(id), "duplicate claim: {id}");
        if claim["status"] != "passing" {
            continue;
        }
        let fixture = cases
            .iter()
            .find(|f| f["id"] == id)
            .unwrap_or_else(|| panic!("manifest fixture absent: {id}"));
        assert_eq!(
            fixture["expected"]["kind"], "result",
            "admission negative: {id}"
        );
        let query = fixture["query"].as_str().unwrap();
        let b = bounds(fixture);
        let plan = lower(query, b).unwrap_or_else(|e| panic!("{id}: {e}"));
        let hash = blake3::Hash::from_bytes(plan.hash_for(GenerationMode::Operator));
        programs.push(serde_json::json!({
            "id": id, "query": query, "planHash": hash.to_hex().as_str(),
            "bounds": {
                "credentials": b.credentials,
                "quadsPerCredential": b.quads_per_credential,
                "rowsPerTable": b.rows_per_table,
            }
        }));
    }
    programs
}
