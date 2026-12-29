//! (sq-6glcr) Manifest-driven runner for the **SHACL 1.2 SPARQL** test
//! suite — `shacl12-test-suite/tests/sparql/manifest.ttl` (the `component/`,
//! `node/`, `property/`, `pre-binding/`, `targets/` sub-trees).
//!
//! `w3c_sparql.rs` / `w3c_sparql_component.rs` walk the *older*
//! `data-shapes-test-suite/tests/sparql` tree. This harness gates the SHACL-1.2
//! revision of the `sh:sparql` suite, which was previously ungated (the gap
//! sq-6glcr closes; see `research/shacl12-conformance-gap.md`).
//!
//! Expected `sht:Failure` entries use strict validation. Other entries compare
//! reports, including messages, paths, values, source shapes and components.
//! The pass floor and failure ceiling are measured at the pin in both feature
//! states; unsupported forms remain visible as skips or failures.
//!
//! Every stated property of the expected report is compared, including
//! `sh:sourceConstraint`.

mod support;

use sparq_shacl::validate;
use support::manifest::{suite_root, Entry, Scoreboard, MF};
use support::report::compare_report;
use support::Outcome;

/// Measured at the SHACL suite pin in both feature states.
const BASELINE_PASS: usize = 100;
const BASELINE_GAP: usize = 0;

#[test]
fn w3c_shacl12_sparql_suite() {
    let Some(root) = suite_root("shacl12-test-suite/tests/sparql") else {
        return;
    };
    let mut score = Scoreboard::new(&root);
    score.walk(&root.join("manifest.ttl"), run_entry);
    let [pass, fail, skip] = score.report("W3C SHACL 1.2 SPARQL suite");
    // Two-sided ratchet: pass must not drop, the gap (fail) must not grow. The
    // zero ceiling is equivalently asserted as equality.
    assert!(
        pass >= BASELINE_PASS,
        "SHACL 1.2 SPARQL pass count regressed: {pass} < floor {BASELINE_PASS} (fail {fail}, skip {skip})"
    );
    assert_eq!(
        fail, BASELINE_GAP,
        "SHACL 1.2 SPARQL gap grew: {fail} > ceiling {BASELINE_GAP} — a previously-correct entry broke (pass {pass}, skip {skip})"
    );
}

fn run_entry(entry: &Entry) -> Result<Outcome, String> {
    if !entry.is_a("Validate") {
        return Ok(Outcome::Skip("not sht:Validate".into()));
    }
    let expected = entry.object(MF, "result")?;
    let [data, shapes] = entry.action_graphs()?;
    let data = data.as_ref().unwrap_or(entry.graph);
    let shapes = shapes.as_ref().unwrap_or(entry.graph);
    // `mf:result sht:Failure`: a conformant processor must REJECT the query (an
    // unsound SHACL-SPARQL pre-binding), so strict validation has to return `Err`.
    if let Some(rejected) = support::expected_failure(&expected, data, shapes) {
        return Ok(if rejected {
            Outcome::Pass
        } else {
            Outcome::Fail(support::NOT_REJECTED.into())
        });
    }
    compare_report(entry, &validate(data, shapes), true)
}
