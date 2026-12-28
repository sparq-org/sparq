//! Research grade and not externally audited. Live package contracts.
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

/// The proof contracts. Each file proves on one thread, so files run side by side.
const PROOFS: [&str; 8] = [
    "scripts/live-tests.mjs",
    "scripts/targets-live.mjs",
    "scripts/consumer-live.mjs",
    "test/binary.live.js",
    "test/disclosure.live.js",
    "test/revealed.live.js",
    "test/scan.live.js",
    "test/layout.live.js",
];
/// Compiler agreement runs after them, because its largest programs need most of the memory.
const AGREEMENT: [&str; 1] = ["scripts/agreement-live.mjs"];
const PROOF_JOBS: &str = "3";
/// Two of the largest agreement programs at once do not fit in a hosted runner's memory.
const AGREEMENT_JOBS: &str = "1";

#[test]
fn node_split_prover_and_operator_agreement() {
    let Some(gate) = support::gate(
        "node_split_prover_and_operator_agreement",
        &["nargo", "bb", "node"],
    ) else {
        return;
    };
    let package = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../js/zk-query");
    let directory = std::env::var_os("SPARQ_QUERY_TEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sparq-query-live-evidence"));
    for files in [&PROOFS[..], &AGREEMENT[..]] {
        let output = support::live_tool(&gate, "node")
            .arg("--test")
            .arg(format!("--test-concurrency={PROOF_JOBS}"))
            .args(files.iter().map(|file| package.join(file)))
            .env("SPARQ_QUERY_TEST_DIR", &directory)
            .env("SPARQ_QUERY_AGREEMENT_JOBS", AGREEMENT_JOBS)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    support::complete(gate);
}
