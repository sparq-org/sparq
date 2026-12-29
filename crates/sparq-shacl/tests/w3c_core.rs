//! Manifest-driven runner for the W3C SHACL core test suite
//! (w3c/data-shapes, `data-shapes-test-suite/tests/core/...`).
//!
//! The suite is fetched by `./fetch-shacl-tests.sh` into `tests/shacl/`
//! (gitignored); when absent this test SKIPS itself so `cargo test --workspace`
//! stays green on a fresh checkout. The walker, scoreboard and report matching
//! are shared by all runners (`tests/support/`).
//!
//! Comparison policy per `sht:Validate` entry: every stated property of the
//! expected report, except that `sh:sourceConstraint` is not compared.

mod support;

use sparq_shacl::validate;
use support::manifest::{suite_root, Entry, Scoreboard};
use support::report::compare_report;
use support::Outcome;

/// Pass-rate floor: the rate achieved at the pinned suite commit (98/98).
/// Regressions below this fail the build.
/// sq-z1xv8 — the VALUE now lives once in the zero-dependency
/// `sparq-conformance-floors` crate, which `sparq-conformance`'s central
/// `scoreboard::SUITES` reads too, so the enforced floor and the reported floor are
/// ONE `const` and cannot drift (replacing the old textual re-read of this file).
/// Raise it THERE; the measurement narrative stays here.
const BASELINE_PASS: usize = sparq_conformance_floors::shacl::CORE_FLOOR;

#[test]
fn w3c_shacl_core_suite() {
    let Some(root) = suite_root("data-shapes-test-suite/tests/core") else {
        return;
    };
    let mut score = Scoreboard::new(&root);
    score.walk(&root.join("manifest.ttl"), run_entry);
    // ci.yml reads the pass count from the first TOTAL row.
    let [pass, ..] = score.report("W3C SHACL core suite");
    assert!(
        pass >= BASELINE_PASS,
        "SHACL core pass count regressed: {pass} < baseline {BASELINE_PASS}"
    );
}

fn run_entry(entry: &Entry) -> Result<Outcome, String> {
    if !entry.is_a("Validate") {
        return Ok(Outcome::Skip("not sht:Validate".into()));
    }
    let [data, shapes] = entry.action_graphs()?;
    let report = validate(
        data.as_ref().unwrap_or(entry.graph),
        shapes.as_ref().unwrap_or(entry.graph),
    );
    compare_report(entry, &report, false)
}
