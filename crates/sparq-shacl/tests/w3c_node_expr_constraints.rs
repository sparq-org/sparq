//! SHACL 1.2 node-expression constraint validation entries at the suite pin.
//! With shacl-af enabled, all eight entries compare conforms and result
//! multisets against full validation. Node-expression evaluation has its own
//! runner. This runner does not compare sourceConstraint expression structure.
//! A missing suite checkout skips the runner.

#![cfg(feature = "shacl-af")]

mod support;

use sparq_shacl::validate;
use support::manifest::{suite_root, Entry, Scoreboard};
use support::report::compare_report;
use support::Outcome;

/// Measured at the pinned revision, with shacl-af enabled.
const BASELINE_PASS: usize = 8;

#[test]
fn w3c_shacl_node_expr_constraints_suite() {
    let Some(root) = suite_root("shacl12-test-suite/tests/node-expr/constraints") else {
        return;
    };
    let mut score = Scoreboard::new(&root);
    score.walk(&root.join("manifest.ttl"), run_entry);
    let [pass, fail, skip] = score.report("W3C SHACL node-expr constraints suite");
    assert_eq!(
        fail, 0,
        "SHACL node-expr constraints: {fail} entries produced the wrong report"
    );
    assert!(
        pass >= BASELINE_PASS,
        "SHACL node-expr constraints pass count regressed: {pass} < baseline {BASELINE_PASS} (skipped {skip})"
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
