//! Research grade and not externally audited. Live package contracts.
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;
#[test]
fn node_split_prover_and_operator_agreement() {
    let Some(gate) = support::gate(
        "node_split_prover_and_operator_agreement",
        &["nargo", "bb", "node"],
    ) else {
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../js/zk-query/scripts/live-tests.mjs");
    let directory = std::env::var_os("SPARQ_QUERY_TEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sparq-query-live-evidence"));
    let output = support::live_tool(&gate, "node")
        .arg("--test")
        .arg(script)
        .env("SPARQ_QUERY_TEST_DIR", directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    support::complete(gate);
}

#[path = "../../sparq-zk-query/tests/support/corpus_sources.rs"]
mod corpus_sources;
#[path = "../../sparq-zk-query/tests/support/corpus.rs"]
mod descriptors;

#[test]
fn native_and_js_corpus_programs_match() {
    use sha2::{Digest, Sha256};
    let Some(gate) = support::gate("native_and_js_corpus_programs_match", &["node"]) else {
        return;
    };
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../js/zk-query/scripts/fixture-identities.mjs");
    let output = support::live_tool(&gate, "node")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let corpus = corpus_sources::corpus();
    let manifest = corpus_sources::merged_manifest();
    let passing = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "passing")
        .map(|c| c["id"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    let mut expected = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["id"].as_str().unwrap(), f))
        .filter(|(id, _)| passing.contains(id))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(passing.len(), expected.len());
    assert!(!expected.is_empty());
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        let id = record["descriptor"]["id"].as_str().unwrap();
        let fixture = expected
            .remove(id)
            .unwrap_or_else(|| panic!("unexpected compiler fixture {id}"));
        for field in ["query", "rows", "quads", "rows_per_table", "signed_profile"] {
            assert_eq!(record["descriptor"][field], fixture[field], "{id} {field}");
        }
        let (plan, mode) = descriptors::corpus_plan(fixture).unwrap();
        let program = descriptors::package(&plan, mode).unwrap();
        let digest = Sha256::digest(serde_json::to_vec(&program.files).unwrap());
        assert_eq!(
            record["planHash"],
            descriptors::plan_hash(&plan, mode),
            "{id}"
        );
        assert_eq!(record["name"], program.name, "{id}");
        assert_eq!(record["digest"], format!("{digest:x}"), "{id}");
    }
    assert!(
        expected.is_empty(),
        "missing fixtures: {:?}",
        expected.keys()
    );
    support::complete(gate);
}
