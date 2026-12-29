//! Strict report comparisons for the SHACL 1.2 Core node subset.
//! At the current pin all 55 entries pass in both feature states. The harness
//! retains structural skips for feature-dependent forms and skips itself when
//! the suite checkout is absent. The full Core runner covers the other groups.

mod support;

use sparq_core::Graph;
use sparq_shacl::validate;
use sparq_shacl::view::GraphView;
use support::manifest::{suite_root, Entry, Scoreboard, SH};
use support::report::compare_report;
use support::Outcome;

/// Constraint-component *predicates* (relative to `sh:`) this crate does NOT
/// implement. An entry whose shapes use any of these is recorded as SKIP rather
/// than FAIL.
///
/// (sq-vg3y) The SHACL-1.2-only core/node constraints
/// (`sh:memberShape`, `sh:uniqueMembers`, `sh:{max,min}ListLength`,
/// `sh:uniqueValuesFor`) are now implemented on the Core path, so this set is
/// EMPTY. The only feature-dependent absence left is `sh:nodeByExpression`
/// (implemented under `shacl-af` only) — added to the per-build set in
/// [`unimplemented`] when that feature is off.
const UNIMPLEMENTED_CORE: &[&str] = &[];

/// The unimplemented-constraint predicate set for the current build, as full
/// `sh:`-prefixed IRIs. Feature-dependent: `sh:nodeByExpression` is implemented
/// only with `shacl-af`.
fn unimplemented() -> Vec<String> {
    let mut v: Vec<String> = UNIMPLEMENTED_CORE
        .iter()
        .map(|local| format!("{SH}{local}"))
        .collect();
    if cfg!(not(feature = "shacl-af")) {
        v.push(format!("{SH}nodeByExpression"));
    }
    v
}

/// Measured at the pinned revision, in both feature states.
const BASELINE_PASS_CORE: usize = 55;
const BASELINE_PASS_AF: usize = 55;

fn baseline_pass() -> usize {
    if cfg!(feature = "shacl-af") {
        BASELINE_PASS_AF
    } else {
        BASELINE_PASS_CORE
    }
}

#[test]
fn w3c_shacl12_core_node_suite() {
    let Some(root) = suite_root("shacl12-test-suite/tests/core/node") else {
        return;
    };
    let unimpl = unimplemented();
    // w3c_core_full_shacl12 reports these entries.
    let mut score = Scoreboard::new(&root).without_earl();
    score.walk(&root.join("manifest.ttl"), |entry| {
        run_entry(entry, &unimpl)
    });
    let [pass, fail, skip] = score.report(&format!(
        "W3C SHACL 1.2 core/node suite (shacl-af = {})",
        cfg!(feature = "shacl-af")
    ));
    assert_eq!(
        fail, 0,
        "SHACL 1.2 core/node: {fail} entries using only IMPLEMENTED constraints produced the wrong report"
    );
    assert!(
        pass >= baseline_pass(),
        "SHACL 1.2 core/node pass count regressed: {pass} < baseline {} (skipped {skip})",
        baseline_pass()
    );
}

fn run_entry(entry: &Entry, unimpl: &[String]) -> Result<Outcome, String> {
    if !entry.is_a("Validate") {
        return Ok(Outcome::Skip("not sht:Validate".into()));
    }
    let [data, shapes] = entry.action_graphs()?;
    let shapes = shapes.as_ref().unwrap_or(entry.graph);
    // SKIP up front when the shapes use a constraint FORM this build does not
    // implement: the report would necessarily mismatch, but that is an absence of
    // a feature, not a regression. Structural (not outcome-driven) so a wrong
    // report on an IMPLEMENTED constraint form can never be laundered into a SKIP.
    if let Some(why) = unimplemented_form(shapes, unimpl) {
        return Ok(Outcome::Skip(why));
    }
    let report = validate(data.as_ref().unwrap_or(entry.graph), shapes);
    compare_report(entry, &report, false)
}

/// The reason (if any) the shapes graph uses a constraint **form** this build
/// does not implement — identifying an entry to SKIP.
///
/// (sq-vg3y) This now reduces to a single case: an
/// unimplemented-constraint *predicate* (the [`unimplemented`] set), which after
/// sq-vg3y contains ONLY `sh:nodeByExpression` and ONLY when `shacl-af` is off.
/// The previously-SKIPed *forms* of implemented predicates — `sh:closed
/// sh:ByTypes`, and the disjunctive list spellings of `sh:datatype` /
/// `sh:nodeKind` — are now implemented on the Core path and so compared strictly.
///
/// Returns `None` when every constraint the shapes use is in a form the crate
/// implements (so the entry is compared strictly).
fn unimplemented_form(shapes: &Graph, unimpl: &[String]) -> Option<String> {
    let view = GraphView::new(shapes);
    if let Some(p) = unimpl.iter().find(|p| !view.subjects_of(p).is_empty()) {
        return Some(format!("shapes use unimplemented constraint <{p}>"));
    }
    None
}
