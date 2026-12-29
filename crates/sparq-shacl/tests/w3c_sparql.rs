//! Manifest-driven runner for the W3C SHACL-SPARQL test suite
//! (`data-shapes-test-suite/tests/sparql/...`) — the `node/` and `property/`
//! sections that exercise `sh:sparql` constraints.
//!
//! The suite is fetched by `./fetch-shacl-tests.sh` (gitignored); when absent
//! this test SKIPS itself so `cargo test --workspace` stays green on a fresh
//! checkout. The comparison policy is `w3c_core.rs`'s, plus `sht:Failure` entries.
//! (Kept separate: the core runner pins a calibrated core-only baseline.)
//!
//! Scope: the `node/` and `property/` sub-suites (plain `sh:sparql`). The
//! `component/` sub-suite (custom SPARQL-based constraint components, i.e. the
//! `sh:parameter` / `sh:validator` declaration machinery) is walked by the
//! sibling `w3c_sparql_component.rs` runner (sq-wys: it resolves the
//! `owl:imports <http://datashapes.org/dash>` via a vendored excerpt and
//! pre-binds `$PATH`). `pre-binding/` (which probes the FULL pre-binding
//! algebra-rewrite semantics, including rejection of queries that re-bind a
//! pre-bound variable) is walked on its own two-sided ratchet
//! ([`PRE_BINDING_PASS_FLOOR`] / [`PRE_BINDING_FAIL_CEILING`]).

mod support;

use sparq_shacl::validate;
use support::manifest::{suite_root, Entry, Scoreboard, MF};
use support::report::compare_report;
use support::Outcome;

/// Pass-count floor for the `sh:sparql` node+property sub-suites at
/// the pinned suite commit (`sq-qap0`). A ratchet: it may only RISE. Mirrors
/// `w3c_core.rs`'s `BASELINE_PASS`. The CI `shacl-conformance` job re-checks it.
/// sq-z1xv8 — the VALUE now lives once in the zero-dependency
/// `sparq-conformance-floors` crate, which `sparq-conformance`'s central
/// `scoreboard::SUITES` reads too, so the enforced floor and the reported floor are
/// ONE `const` and cannot drift (replacing the old textual re-read of this file).
/// Raise it THERE; the measurement narrative stays here.
const SHACL_SPARQL_FLOOR: usize = sparq_conformance_floors::shacl::SPARQL_FLOOR;

/// pre-binding/ ratchet at the pinned suite commit: the pass count may only rise
/// and the fail count only fall. Includes `$shapesGraph` pre-binding.
const PRE_BINDING_PASS_FLOOR: usize = 14;
const PRE_BINDING_FAIL_CEILING: usize = 0;

#[test]
fn w3c_shacl_sparql_node_and_property() {
    let Some(root) = suite_root("data-shapes-test-suite/tests/sparql") else {
        return;
    };
    // The pre-binding ratchet includes `$shapesGraph` and the six
    // `unsupported-sparql-*` entries that expect `sht:Failure`.
    let mut pre = Scoreboard::new(&root);
    pre.walk(&root.join("pre-binding/manifest.ttl"), run_entry);
    let [pass, fail, _] = pre.report("W3C SHACL-SPARQL (pre-binding)");
    assert!(
        pass >= PRE_BINDING_PASS_FLOOR && fail == PRE_BINDING_FAIL_CEILING,
        "SHACL-SPARQL pre-binding regressed: pass {pass} (floor {PRE_BINDING_PASS_FLOOR}), fail {fail} (ceiling {PRE_BINDING_FAIL_CEILING})"
    );

    // The node/ and property/ sub-suites (plain sh:sparql).
    let mut score = Scoreboard::new(&root);
    for section in ["node", "property"] {
        score.walk(&root.join(section).join("manifest.ttl"), run_entry);
    }
    let [pass, fail, skip] = score.report("W3C SHACL-SPARQL (node + property)");
    // ci.yml's ratchet step reads the first line of this shape.
    println!("pass {pass} / fail {fail} / skip {skip}");
    // Every node + property entry must pass (these are the sh:sparql cases this
    // milestone implements). A new suite revision adding cases here should be
    // triaged deliberately.
    assert_eq!(
        fail, 0,
        "SHACL-SPARQL node/property regressions: {fail} failing"
    );
    assert!(
        pass >= SHACL_SPARQL_FLOOR,
        "SHACL-SPARQL pass count regressed: {pass} < floor {SHACL_SPARQL_FLOOR}"
    );
}

fn run_entry(entry: &Entry) -> Result<Outcome, String> {
    if !entry.is_a("Validate") {
        return Ok(Outcome::Skip("not sht:Validate".into()));
    }
    let [data, shapes] = entry.action_graphs()?;
    let data = data.as_ref().unwrap_or(entry.graph);
    let shapes = shapes.as_ref().unwrap_or(entry.graph);
    let expected = entry.object(MF, "result")?;
    if let Some(rejected) = support::expected_failure_shacl10(&expected, data, shapes) {
        return Ok(if rejected {
            Outcome::Pass
        } else {
            Outcome::Fail(support::NOT_REJECTED.into())
        });
    }
    compare_report(entry, &validate(data, shapes), false)
}
