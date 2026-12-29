//! Manifest-driven W3C SHACL 1.2 node-expression evaluation in both feature states.
//!
//! Drives the production fallible evaluator. Explicit `sht:Failure` results
//! require an error, distinct from a successful empty output list. Output order
//! and duplicates matter unless the entry requests `sht:ignoreOrder true`, in
//! which case the runner compares multisets. Unsupported expressions count as
//! failures rather than skipped evaluation entries.
//!
//! Validation entries belong to the separate constraint runner. Missing suite
//! checkouts skip the runner; every fetched evaluation entry is attempted.

mod support;

use oxrdf::Term;
use sparq_shacl::eval_node_expression_result;
use sparq_shacl::view::GraphView;
use std::collections::BTreeMap;
use support::manifest::{iri, object, suite_root, Entry, Scoreboard, MF, SHT};
use support::Outcome;

/// Pass-rate floor: the number of `sht:EvalNodeExpr` entries the crate's REAL
/// node-expression evaluation gets right at the pinned suite commit
/// (`fetch-shacl-tests.sh` PIN). PASS = the result matches by sequence, or by
/// multiset when the entry sets `sht:ignoreOrder true`. A regression below this
/// floor fails the build; raising it is a deliberate bump.
const BASELINE_PASS: usize = 272;

/// The only entries allowed to fail: (entry, fixture's decimal, sparq's decimal).
/// The runner requires exactly these failures with exactly these terms, so a new
/// failure, a changed result or a stale row is an error.
///
/// Each pair is one `xsd:decimal` value in two spellings, and the suite compares
/// terms. The node-expression spec defines these functions by the SPARQL functions
/// of the same name. SPARQL Query defines their values, and writes `CEIL(10.5)` as
/// `11.0` in an example, but defines no spelling. Its approved tests (w3c/rdf-tests
/// `sparql11/functions`), which sparq-conformance compares as terms, need sparq's:
/// `CEIL(2.5)` is `"3"` in ceil01.srx, `FLOOR(2.5)` is `"2"` in floor01.srx,
/// `ROUND(2.5)` is `"3"` in round01.srx, and zero seconds are `"0"` in
/// seconds-01.srx. No single spelling satisfies both suites.
const EXPECTED_FAILURES: &[(&str, &str, &str)] = &[
    ("shnex-sparql/ceil-example", "4.0", "4"),
    ("shnex-sparql/floor-example", "3.0", "3"),
    ("shnex-sparql/round-example", "4.0", "4"),
    ("shnex-sparql/seconds-example", "00", "0"),
];

#[test]
fn w3c_shacl_node_expr_suite() {
    let Some(root) = suite_root("shacl12-test-suite/tests/node-expr") else {
        return;
    };
    let mut score = Scoreboard::new(&root);
    score.walk(&root.join("manifest.ttl"), run_entry);
    let [pass, _, skip] = score.report("W3C SHACL node-expr suite");
    let failures: BTreeMap<&str, &str> = score
        .failures
        .iter()
        .map(|(id, why)| (id.as_str(), why.as_str()))
        .collect();
    let decimal = |value: &str| -> Term {
        oxrdf::Literal::new_typed_literal(value, oxrdf::vocab::xsd::DECIMAL).into()
    };
    let expected: BTreeMap<&str, String> = EXPECTED_FAILURES
        .iter()
        .map(|(id, fixture, ours)| (*id, mismatch(&[decimal(fixture)], &[decimal(ours)])))
        .collect();
    assert!(
        failures.iter().map(|(id, why)| (*id, *why)).eq(expected
            .iter()
            .map(|(id, why)| (*id, why.as_str()))),
        "SHACL node-expr failures differ from EXPECTED_FAILURES:\n got {failures:#?}\n expected {expected:#?}"
    );
    assert!(
        pass >= BASELINE_PASS,
        "SHACL node-expr pass count regressed: {pass} < baseline {BASELINE_PASS} (skipped {skip})"
    );
}

fn run_entry(entry: &Entry) -> Result<Outcome, String> {
    if !entry.is_a("EvalNodeExpr") {
        return Ok(Outcome::Skip("not sht:EvalNodeExpr".into()));
    }
    let view = entry.view;
    let action = entry.object(MF, "action")?;
    let expr = object(view, &action, SHT, "nodeExpr")?;
    // The focus node: sht:focusNode on the action, else (when the expression
    // supplies its own focus) a placeholder — these entries set their own focus.
    let focus = view
        .object(&action, &format!("{SHT}focusNode"))
        .unwrap_or_else(|| iri("urn:x-sparq:no-focus"));

    // (sq-u5rxj) Build the caller-supplied node-expression variable
    // scope from the suite's `sht:scope-<name>` action bindings. A `shnex:var
    // "<name>"` (other than `"focusNode"`) now resolves against this scope through
    // the crate's real evaluation, rather than being recorded as a divergence.
    let scope = harness_scope(view, &action);

    // Drive the crate's parse + fallible evaluation. The test graph is both the data
    // and the shapes graph (the suite declares filter shapes inline).
    let actual = eval_node_expression_result(entry.graph, entry.graph, &expr, &focus, &scope);
    let expected_term = entry.object(MF, "result")?;
    if expected_term == iri(&format!("{SHT}Failure")) {
        return Ok(match actual {
            Err(_) => Outcome::Pass,
            Ok(nodes) => Outcome::Fail(format!("expected evaluation failure, got {nodes:?}")),
        });
    }
    let actual = match actual {
        Ok(nodes) => nodes,
        Err(error) => return Ok(Outcome::Fail(format!("evaluation failure: {error}"))),
    };
    let expected = view.list(&expected_term);
    // The suite README: output order must match `mf:result` exactly unless the
    // action sets `sht:ignoreOrder true`, which allows any order with the same
    // cardinalities.
    let ignore_order = matches!(
        view.object(&action, &format!("{SHT}ignoreOrder")),
        Some(Term::Literal(l)) if l.value() == "true"
    );
    Ok(
        if seq_eq(&actual, &expected) || (ignore_order && multiset_eq(&actual, &expected)) {
            Outcome::Pass
        } else if multiset_eq(&actual, &expected) {
            Outcome::Fail(format!(
            "same nodes in a different order, and the entry does not set sht:ignoreOrder: expected {expected:?}, got {actual:?}"
        ))
        } else {
            Outcome::Fail(mismatch(&expected, &actual))
        },
    )
}

fn mismatch(expected: &[Term], actual: &[Term]) -> String {
    format!("expected {expected:?}, got {actual:?}")
}

/// (sq-u5rxj) Builds the caller-supplied node-expression variable scope
/// from the suite's `sht:scope-<name>` action bindings: each
/// `[action] sht:scope-<name> <value>` becomes `name -> { value }`. A `shnex:var
/// "<name>"` resolves against this map (the crate threads it through
/// `eval_node_expression_with_scope`). Empty when the action declares no scope.
fn harness_scope(view: &GraphView, action: &Term) -> sparq_shacl::Scope {
    let mut scope = sparq_shacl::Scope::default();
    let prefix = format!("{SHT}scope-");
    for (p, o) in view.predicate_objects(action) {
        if let Term::NamedNode(pred) = &p {
            if let Some(name) = pred.as_str().strip_prefix(&prefix) {
                scope.entry(name.to_string()).or_default().push(o);
            }
        }
    }
    scope
}

/// Sequence equality: same terms, same order, duplicates significant.
fn seq_eq(a: &[Term], b: &[Term]) -> bool {
    a == b
}

/// Multiset equality: same terms with the same multiplicities, order ignored.
fn multiset_eq(a: &[Term], b: &[Term]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for t in a {
        *counts.entry(key(t)).or_default() += 1;
    }
    for t in b {
        *counts.entry(key(t)).or_default() -= 1;
    }
    counts.values().all(|&c| c == 0)
}

/// A stable string key for multiset bookkeeping (term Debug is stable per kind).
fn key(t: &Term) -> String {
    format!("{:?}", t)
}
