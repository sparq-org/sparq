//! Native compiler inventory uses the same descriptors as the live corpus.
#[path = "corpus.rs"]
mod descriptors;
#[path = "corpus_sources.rs"]
mod sources;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sources::{corpus, merged_manifest};

/// Emit exactly the passing programs, in manifest order. Compare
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
        let b = descriptors::bounds(fixture).unwrap();
        let (plan, mode) =
            descriptors::corpus_plan(fixture).unwrap_or_else(|e| panic!("{id}: {e}"));
        let package = descriptors::package(&plan, mode).unwrap();
        programs.push(serde_json::json!({
            "id": id, "query": query, "planHash": &package.name["query_".len()..],
            "digest": format!("{:x}", Sha256::digest(serde_json::to_vec(&package.files).unwrap())),
            "bounds": {
                "credentials": b.credentials,
                "quadsPerCredential": b.quads_per_credential,
                "rowsPerTable": b.rows_per_table,
            }
        }));
    }
    programs
}
