//! Research grade and not externally audited. Live package contracts.
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

/// The proof contracts. Each file proves on one thread, so files run side by side.
const PROOFS: [&str; 9] = [
    "scripts/live-tests.mjs",
    "scripts/targets-live.mjs",
    "scripts/consumer-live.mjs",
    "test/binary.live.js",
    "test/disclosure.live.js",
    "test/revealed.live.js",
    "test/scan.live.js",
    "test/indexed.live.js",
    "test/layout.live.js",
];
/// Compiler agreement runs after them, because its largest programs need most of the memory.
const AGREEMENT: [&str; 1] = ["scripts/agreement-live.mjs"];
const PROOF_JOBS: &str = "3";
/// Two of the largest agreement programs at once do not fit in a hosted runner's memory.
const AGREEMENT_JOBS: &str = "1";

fn package() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../js/zk-query")
}

/// Runs both groups even if the first one fails; each failure prints its own log.
/// Node skips a listed file that does not exist, so check them all first.
fn run_live_files(package: &Path, mut run: impl FnMut(Vec<PathBuf>)) {
    let groups = [&PROOFS[..], &AGREEMENT[..]].map(|files| {
        files
            .iter()
            .map(|file| package.join(file))
            .collect::<Vec<_>>()
    });
    for file in groups.iter().flatten() {
        assert!(file.is_file(), "missing live contract {}", file.display());
    }
    let results = groups.map(|files| catch_unwind(AssertUnwindSafe(|| run(files))));
    if let Some(failure) = results.into_iter().find_map(Result::err) {
        resume_unwind(failure);
    }
}

#[test]
fn node_split_prover_and_operator_agreement() {
    let Some(gate) = support::gate(
        "node_split_prover_and_operator_agreement",
        &["nargo", "bb", "node"],
    ) else {
        return;
    };
    let directory = std::env::var_os("SPARQ_QUERY_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sparq-query-live-evidence"));
    run_live_files(&package(), |files| {
        let output = support::live_tool(&gate, "node")
            .arg("--test")
            .arg(format!("--test-concurrency={PROOF_JOBS}"))
            .args(files)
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
    });
    support::complete(gate);
}

#[test]
#[should_panic(expected = "missing live contract")]
fn a_missing_live_file_fails_before_anything_runs() {
    run_live_files(Path::new("/nonexistent"), |_| panic!("started node"));
}

#[test]
fn agreement_runs_after_a_failed_proof_file_and_the_failure_is_kept() {
    let mut started = Vec::new();
    let result = catch_unwind(AssertUnwindSafe(|| {
        run_live_files(&package(), |files| {
            started.push(files.len());
            assert_eq!(files.len(), AGREEMENT.len(), "a proof file failed");
        });
    }));
    assert_eq!(started, [PROOFS.len(), AGREEMENT.len()]);
    assert!(result.is_err());
}
