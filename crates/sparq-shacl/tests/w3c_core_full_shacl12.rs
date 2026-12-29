//! Manifest-driven runner for the full SHACL 1.2 Core tree at the suite pin.
//! Both feature states compare conforms and result multisets, including stated
//! focus, path, value, severity, component, shape and messages. Constraints that
//! the build does not implement are structural skips, rather than weakened
//! comparisons. Measured pass floors and failure ceilings gate both states.
//! A missing suite checkout skips the runner; fetch-shacl-tests.sh supplies it.

mod support;

use sparq_core::Graph;
use sparq_shacl::validate;
use sparq_shacl::view::GraphView;
use support::manifest::{suite_root, Entry, Scoreboard, SH};
use support::report::compare_report;
use support::Outcome;

/// Constraint-component *predicates* (full IRIs) this crate's Core path does NOT
/// implement; an entry whose shapes use any of these is a SKIP rather than a
/// FAIL. `sh:sparql` (SPARQL-based constraints) and `sh:js` (JavaScript
/// constraints) are out of scope for the Core validator; `sh:nodeByExpression` /
/// `sh:expression` are implemented only under `shacl-af` and added per-build in
/// [`unimplemented`].
const UNIMPLEMENTED_CORE: &[&str] = &[
    "http://www.w3.org/ns/shacl#sparql",
    "http://www.w3.org/ns/shacl#js",
    "http://www.w3.org/ns/shacl#jsLibrary",
];

/// The unimplemented-constraint predicate set for the current build. Feature
/// dependent: `sh:nodeByExpression` / `sh:expression` are implemented only with
/// `shacl-af`.
fn unimplemented() -> Vec<String> {
    let mut v: Vec<String> = UNIMPLEMENTED_CORE.iter().map(|s| s.to_string()).collect();
    if cfg!(not(feature = "shacl-af")) {
        v.push(format!("{SH}nodeByExpression"));
        v.push(format!("{SH}expression"));
    }
    v
}

/// Measured at the SHACL suite pin in both feature states.
const BASELINE_PASS_CORE: usize = 173;
const BASELINE_PASS_AF: usize = 173;
const BASELINE_FAIL_CORE: usize = 0;
const BASELINE_FAIL_AF: usize = 0;

fn baseline_pass() -> usize {
    if cfg!(feature = "shacl-af") {
        BASELINE_PASS_AF
    } else {
        BASELINE_PASS_CORE
    }
}

fn baseline_fail() -> usize {
    if cfg!(feature = "shacl-af") {
        BASELINE_FAIL_AF
    } else {
        BASELINE_FAIL_CORE
    }
}

#[test]
fn w3c_shacl12_core_full_suite() {
    let Some(root) = suite_root("shacl12-test-suite/tests/core") else {
        return;
    };
    let unimpl = unimplemented();
    let mut score = Scoreboard::new(&root);
    score.walk(&root.join("manifest.ttl"), |entry| {
        run_entry(entry, &unimpl)
    });
    let [pass, fail, skip] = score.report(&format!(
        "W3C SHACL 1.2 FULL core suite (shacl-af = {})",
        cfg!(feature = "shacl-af")
    ));
    // Two-sided ratchet: pass must not drop, fail must not grow. Together they
    // detect a regression in either direction while staying green at the current
    // (partial) SHACL-1.2 coverage. This is NOT an all-pass assertion — the
    // failing entries are the live gap map (research/shacl12-conformance-gap.md).
    assert!(
        pass >= baseline_pass(),
        "SHACL 1.2 full-core pass count regressed: {pass} < floor {} (fail {fail}, skip {skip})",
        baseline_pass()
    );
    assert!(
        fail <= baseline_fail(),
        "SHACL 1.2 full-core fail count grew: {fail} > ceiling {} — a previously-correct entry broke (pass {pass}, skip {skip})",
        baseline_fail()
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
    // report on an IMPLEMENTED constraint can never be laundered into a SKIP.
    if let Some(why) = unimplemented_form(shapes, unimpl) {
        return Ok(Outcome::Skip(why));
    }
    let report = validate(data.as_ref().unwrap_or(entry.graph), shapes);
    compare_report(entry, &report, false)
}

/// The reason (if any) the shapes graph uses a constraint **predicate** this
/// build does not implement — identifying an entry to SKIP. Returns `None` when
/// every constraint the shapes use is implemented (so the entry is compared
/// strictly).
fn unimplemented_form(shapes: &Graph, unimpl: &[String]) -> Option<String> {
    let view = GraphView::new(shapes);
    if let Some(p) = unimpl.iter().find(|p| !view.subjects_of(p).is_empty()) {
        return Some(format!("shapes use unimplemented constraint <{p}>"));
    }
    None
}
