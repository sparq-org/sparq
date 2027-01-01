// sq-pbz04.4.4 (epic sq-pbz04.4) — integration tests for the L4 fragment-dispatch
// Direct-Semantics checker + entailment-by-refutation (design record
// research/owl2-direct-semantics-scoping.md §4).
//
// 🤖 SPARQ agent. Every test goes end-to-end through the REAL pipeline: Turtle → Dict →
// fail-closed L1 extraction → L2 profile dispatch → the RL/EL/QL/ALCH branch under test.
// The bead's three named acceptance cases are here: the divergence-guarded RL case
// (`rl_divergence_guard_*`), the EL skipped-axioms case (`el_skipped_axioms_*`), and the
// fresh-class refutation case (`entailment_role_assertion_*`). Verdicts are asserted as
// exact enum variants (mutation-robust), and each public API item has a direct test.

#![cfg(feature = "dispatch")]

use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_dl::check::{
    Branch, ConsistencyVerdict, DirectChecker, EntailmentVerdict, UnknownReason,
};
use sparq_reason_dl::tableau::{Budget, ExhaustedBudget};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
"#;

/// Parse one Turtle document.
fn parse(body: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(&format!("{}{}", PRE, body), "turtle").expect("parse")
}

/// Parse a premise and a conclusion document into ONE shared dict (the conclusion's ids are
/// re-interned into the premise dict term-by-term). Re-interning shares the blank-node label
/// space across both documents: each distinct label (`_:foo`) maps to one dict id regardless
/// of which document introduced it. Tests that use blank nodes in BOTH the premise and the
/// conclusion must therefore use disjoint blank-node labels to avoid aliasing distinct
/// anonymous individuals. sq-pbz04.4.6 — stale "blank-node-free" claim removed.
fn parse_two(premise: &str, conclusion: &str) -> (Dict, Vec<[Id; 3]>, Vec<[Id; 3]>) {
    let (mut dict, prem) = parse(premise);
    let (cdict, ctriples) = parse(conclusion);
    let concl = ctriples
        .iter()
        .map(|t| t.map(|id| dict.intern(&cdict.term(id))))
        .collect();
    (dict, prem, concl)
}

fn check(body: &str) -> (ConsistencyVerdict, Branch) {
    let (mut dict, triples) = parse(body);
    let out = DirectChecker::new().consistency(&mut dict, &triples);
    (out.verdict, out.branch)
}

// Exercise root and rule exhaustion independently.
const NO_ROOTS: Budget = Budget {
    max_nodes: 0,
    max_rule_applications: 0,
};
const NO_RULES: Budget = Budget {
    max_nodes: 1,
    max_rule_applications: 0,
};

/// Same dispatch, but with a tableau budget so starved that the sq-pbz04.4.8 fall-through
/// can never supply a verdict — so what comes back is exactly the OWNING profile branch's
/// own outcome. This is how the guard tests below keep asserting the guard itself (rule 2
/// of the fall-through: an abstaining tableau returns the owner's outcome UNCHANGED).
fn check_starved(body: &str) -> (ConsistencyVerdict, Branch) {
    let (mut dict, triples) = parse(body);
    let starved = DirectChecker::with_budget(NO_ROOTS);
    let out = starved.consistency(&mut dict, &triples);
    (out.verdict, out.branch)
}

fn entail(premise: &str, conclusion: &str) -> (EntailmentVerdict, Branch) {
    let (mut dict, prem, concl) = parse_two(premise, conclusion);
    let out = DirectChecker::new().entailment(&mut dict, &prem, &concl);
    (out.verdict, out.branch)
}

// -------------------------------------------------------------------------------------------
// Constructor / helper API (direct coverage of every public item)
// -------------------------------------------------------------------------------------------

#[test]
fn checker_constructors() {
    assert_eq!(DirectChecker::new(), DirectChecker::default());
    let pinned = Budget {
        max_nodes: 7,
        max_rule_applications: 9,
    };
    // with_budget produces a distinct checker (the budget is load-bearing state).
    assert_ne!(DirectChecker::with_budget(pinned), DirectChecker::new());
    assert_eq!(
        DirectChecker::with_budget(Budget::default()),
        DirectChecker::new()
    );
}

#[test]
fn consistency_verdict_helpers() {
    assert!(ConsistencyVerdict::Consistent.is_consistent());
    assert!(!ConsistencyVerdict::Consistent.is_inconsistent());
    assert!(ConsistencyVerdict::Inconsistent.is_inconsistent());
    assert!(!ConsistencyVerdict::Inconsistent.is_unknown());
    let unknown = ConsistencyVerdict::Unknown(UnknownReason::QlConsistencyPending);
    assert!(unknown.is_unknown());
    assert!(!unknown.is_consistent());
}

#[test]
fn entailment_verdict_helpers() {
    assert!(EntailmentVerdict::Entailed.is_entailed());
    assert!(!EntailmentVerdict::Entailed.is_not_entailed());
    assert!(EntailmentVerdict::NotEntailed.is_not_entailed());
    assert!(!EntailmentVerdict::NotEntailed.is_unknown());
    let unknown = EntailmentVerdict::Unknown(UnknownReason::ElTopGuard);
    assert!(unknown.is_unknown());
    assert!(!unknown.is_entailed());
}

// -------------------------------------------------------------------------------------------
// RL branch
// -------------------------------------------------------------------------------------------

#[test]
fn rl_consistent_past_clean_guard() {
    // Plain Horn subclass + assertion: in RL, no divergence-implicated construct, no
    // punning, no clash — the ONE shape where the RL branch may say Consistent.
    let (verdict, branch) = check(":A rdfs:subClassOf :B . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::RlMaterialization);
}

#[test]
fn rl_inconsistent_via_materialized_clash() {
    // x ∈ A ⊑ ⊥: the RL closure types x into owl:Nothing (cax-sco + cls-nothing) — an
    // Inconsistent verdict sound via checked-PR1.
    let (verdict, branch) = check(":A rdfs:subClassOf owl:Nothing . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
    assert_eq!(branch, Branch::RlMaterialization);
}

#[test]
fn rl_divergence_guard_disjointness_blocks_consistent() {
    // BEAD ACCEPTANCE CASE: in-RL, clash-free, but touching owl:disjointWith — a construct
    // implicated in DOCUMENTED_DIVERGENCES — so "no clash" must NOT read as Consistent.
    // Observed under a starved budget, where the sq-pbz04.4.8 fall-through cannot mask the
    // guard: the RL branch still owns the dispatch and still abstains.
    let (verdict, branch) = check_starved(":A owl:disjointWith :B . :x a :A .");
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::RlDivergenceGuard(_))
        ),
        "expected RlDivergenceGuard, got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::RlMaterialization);
}

#[test]
fn rl_divergence_guard_complement_and_union() {
    // complementOf (RL super-CE position) and unionOf (RL sub-CE position) each trip the
    // guard on a clash-free in-RL ontology (starved budget — see above).
    let (v1, b1) = check_starved(":A rdfs:subClassOf [ owl:complementOf :B ] . :x a :A .");
    assert!(
        matches!(
            v1,
            ConsistencyVerdict::Unknown(UnknownReason::RlDivergenceGuard(_))
        ),
        "complementOf: expected RlDivergenceGuard, got {:?}",
        v1
    );
    assert_eq!(b1, Branch::RlMaterialization);
    let (v2, _) = check_starved("[ owl:unionOf (:A :B) ] rdfs:subClassOf :C .");
    assert!(
        matches!(
            v2,
            ConsistencyVerdict::Unknown(UnknownReason::RlDivergenceGuard(_))
        ),
        "unionOf: expected RlDivergenceGuard, got {:?}",
        v2
    );
}

#[test]
fn rl_divergence_guard_does_not_mask_inconsistency() {
    // Inconsistent stays sound EVEN with a guarded construct present: the guard narrows
    // Consistent only.
    let (verdict, branch) = check(":A owl:disjointWith :B . :x a :A . :x a :B .");
    assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
    assert_eq!(branch, Branch::RlMaterialization);
}

#[test]
fn rl_pr1_punning_abstains() {
    // :A is used both as a class (:x a :A) and as an individual (:A a :B): Theorem PR1 does
    // not cover the input, so the RL branch withholds BOTH verdicts.
    let (verdict, branch) = check_starved(":x a :A . :A a :B .");
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::RlPr1Preconditions(_))
        ),
        "expected RlPr1Preconditions, got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::RlMaterialization);
}

// -------------------------------------------------------------------------------------------
// EL branch
// -------------------------------------------------------------------------------------------

/// An EL ontology (∃-chain on the super side keeps it OUT of RL) nested deeper than the EL
/// classifier's decode depth, so the classifier reports a skipped axiom.
fn deep_el_body(depth: usize) -> String {
    let mut body = String::from(":A rdfs:subClassOf ");
    for _ in 0..depth {
        body.push_str("[ owl:onProperty :r ; owl:someValuesFrom ");
    }
    body.push_str(":B ");
    for _ in 0..depth {
        body.push_str("] ");
    }
    body.push('.');
    body
}

#[test]
fn el_skipped_axioms_abstains() {
    // BEAD ACCEPTANCE CASE: in-EL (L1 extracts it — nesting is under L1's 512 cap), but
    // the EL classifier skips the axiom (over its 256 decode depth): a skipped axiom could
    // BE the inconsistency, so the branch abstains rather than trusting the lattice.
    // Starved budget so the sq-pbz04.4.8 fall-through cannot mask the guard.
    let (verdict, branch) = check_starved(&deep_el_body(300));
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::ElSkippedAxioms(n)) if n >= 1
        ),
        "expected ElSkippedAxioms(>=1), got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::ElClassification);
}

#[test]
fn el_unapplied_abox_abstains() {
    // In-EL with an ABox: the TBox classifier neither applies nor counts assertions, so a
    // Consistent verdict would be unfounded — abstain with the unapplied-kind reason
    // (starved budget — see above).
    let (verdict, branch) = check_starved(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . :x a :A .",
    );
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::ElUnappliedAxioms(_))
        ),
        "expected ElUnappliedAxioms, got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::ElClassification);
}

#[test]
fn el_top_guard_never_calls_thing_bottom_consistent() {
    // SOUNDNESS PIN: `owl:Thing ⊑ owl:Nothing` is INCONSISTENT under the Direct Semantics
    // (domains are non-empty), but the EL classifier does not track ⊤'s satisfiability
    // (its unsatisfiable-class list stays empty here). The ⊤ guard must abstain — a
    // Consistent verdict would be UNSOUND. Starved budget so the sq-pbz04.4.8 fall-through
    // cannot supply the verdict; `el_top_guard_falls_through_to_tableau` covers the
    // graduated case.
    let (verdict, branch) = check_starved("owl:Thing rdfs:subClassOf owl:Nothing .");
    assert_eq!(
        verdict,
        ConsistencyVerdict::Unknown(UnknownReason::ElTopGuard)
    );
    assert_eq!(branch, Branch::ElClassification);
}

#[test]
fn el_consistent_for_top_free_tbox() {
    // Pure ⊤-free EL+⊥ TBox (super-∃ keeps it out of RL): Consistent by the
    // empty-interpretation model construction — the one shape the EL branch certifies.
    let (verdict, branch) = check(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :B rdfs:subClassOf :C .",
    );
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::ElClassification);
}

#[test]
fn el_consistent_with_a_domain_and_a_range() {
    // The empty role satisfies both. A sub-property axiom is still not applied.
    let tbox = ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
                :r rdfs:domain :C ; rdfs:range :D .";
    let (verdict, branch) = check_starved(tbox);
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::ElClassification);
    let (verdict, _) = check_starved(&format!("{tbox} :r rdfs:subPropertyOf :s ."));
    assert_eq!(
        verdict,
        ConsistencyVerdict::Unknown(UnknownReason::ElUnappliedAxioms(
            "SubObjectPropertyOf".to_string()
        ))
    );
}

// -------------------------------------------------------------------------------------------
// QL + ALCH branches, extraction, budget
// -------------------------------------------------------------------------------------------

#[test]
#[cfg(not(feature = "dispatch_ql"))]
fn ql_always_pending() {
    // In QL (super-∃ with a named filler kills RL; the complement kills EL), so the QL
    // branch owns it — and without `dispatch_ql` QL consistency is wholly deferred
    // (engaged opt-in via sparq-reason-ql, sq-fj8lj), never decided here. Starved budget so
    // the sq-pbz04.4.8 fall-through cannot mask the deferral.
    let (verdict, branch) = check_starved(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :C rdfs:subClassOf [ owl:complementOf :D ] .",
    );
    assert_eq!(
        verdict,
        ConsistencyVerdict::Unknown(UnknownReason::QlConsistencyPending)
    );
    assert_eq!(branch, Branch::QlDeferred);
}

// sq-fj8lj acceptance: with `dispatch_ql` the QL branch delegates to the
// sparq-reason-ql DL-Lite_R checker (its OWN capture accounting owns the verdict) instead of
// abstaining `QlConsistencyPending`. Every graph below is in-QL but NOT in-RL/EL, so the QL
// branch owns it (the complement kills EL; the super-∃ kills RL).
#[cfg(feature = "dispatch_ql")]
mod dispatch_ql {
    use super::*;

    // The complement + super-∃ shape (the routing witness) is NOT fully captured by the QL
    // crate's DL-Lite_R extraction — the QUALIFIED `someValuesFrom :B` on the RHS is outside
    // DL-Lite_R and lands in `skipped` (the subClassOf-complement half IS captured since #2513,
    // as a negative inclusion) — so with no violation found the branch abstains fail-closed with
    // the QL crate's own gap accounting, never a guessed Consistent.
    // Starved budget so the sq-pbz04.4.8 fall-through cannot mask the QL crate's own gap
    // accounting; `ql_capture_gap_falls_through_to_tableau` covers the graduated case.
    #[test]
    fn ql_capture_gap_abstains_fail_closed() {
        let (verdict, branch) = check_starved(
            ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
             :C rdfs:subClassOf [ owl:complementOf :D ] .",
        );
        assert_eq!(branch, Branch::QlConsistency);
        let ConsistencyVerdict::Unknown(UnknownReason::QlCaptureGap(_)) = verdict else {
            panic!("expected Unknown(QlCaptureGap(_)), got {:?}", verdict);
        };
    }

    // A violated captured disjointness graduates to a DEFINITIVE Inconsistent: sound at any
    // capture level (monotonicity). This was Unknown(QlConsistencyPending) before sq-fj8lj.
    #[test]
    fn ql_disjointness_violation_is_inconsistent() {
        let (verdict, branch) = check(
            ":C rdfs:subClassOf [ owl:complementOf :D ] . \
             :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom owl:Thing ] . \
             :E owl:disjointWith :F . \
             :i rdf:type :E . \
             :i rdf:type :F .",
        );
        assert_eq!(branch, Branch::QlConsistency);
        assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
        // MUTATION WITNESS: drop the second :i typing and the violation disappears. Since #2513
        // the QL crate captures `:C ⊑ ¬:D` (the subClassOf-complement RHS is a DL-Lite_R negative
        // inclusion), so every axiom of this graph is captured and the branch graduates a
        // DEFINITIVE Consistent — the model interpreting only `:E` as `{:i}` satisfies all three
        // axioms. Two graphs one triple apart, decided opposite ways: the Inconsistent above is
        // carried by the violation query, not by the fixture. (Before #2513 the same graph could
        // only reach Unknown(QlCaptureGap), the branch's documented Consistent-side blind spot.)
        let (verdict, branch) = check(
            ":C rdfs:subClassOf [ owl:complementOf :D ] . \
             :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom owl:Thing ] . \
             :E owl:disjointWith :F . \
             :i rdf:type :E .",
        );
        assert_eq!(branch, Branch::QlConsistency);
        assert_eq!(verdict, ConsistencyVerdict::Consistent);
    }
}

// -------------------------------------------------------------------------------------------
// Guard-abstention tableau fall-through (sq-pbz04.4.8) — the bead's acceptance set.
// Each case: the OWNING profile branch abstains (pinned by its `*_abstains` test above under a
// starved budget), and with a real budget the ALCH tableau — complete for the whole L1
// fragment — supplies a DEFINITIVE verdict attributed to `Branch::AlchTableau`.
// -------------------------------------------------------------------------------------------

#[test]
fn rl_divergence_guard_falls_through_to_tableau() {
    // BEAD ACCEPTANCE CASE. `:A ⊓ :B ⊑ ⊥` with `:x ∈ :A` is plainly CONSISTENT (interpret
    // :B as empty), but the RL branch may not say so — owl:disjointWith is implicated in
    // DOCUMENTED_DIVERGENCES. The tableau decides it. Was Unknown(RlDivergenceGuard).
    let (verdict, branch) = check(":A owl:disjointWith :B . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
    // The complementOf shape likewise: `:A ⊑ ¬:B` with `:x ∈ :A` is consistent.
    let (verdict, branch) = check(":A rdfs:subClassOf [ owl:complementOf :B ] . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
}

#[test]
fn el_top_guard_falls_through_to_tableau() {
    // BEAD ACCEPTANCE CASE, and the one that upgrades an abstention to the verdict the EL
    // branch could NEVER have given: `⊤ ⊑ ⊥` is INCONSISTENT under the Direct Semantics
    // (non-empty domains), the EL branch abstains via the ⊤ guard, and the tableau — which
    // seeds a fresh root exactly for this — says Inconsistent. Was Unknown(ElTopGuard).
    let (verdict, branch) = check("owl:Thing rdfs:subClassOf owl:Nothing .");
    assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
    assert_eq!(branch, Branch::AlchTableau);
}

#[test]
fn el_unapplied_and_skipped_fall_through_to_tableau() {
    // The EL classifier applies no ABox axiom (ElUnappliedAxioms); the tableau does.
    let (verdict, branch) =
        check(":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
    // ...and the ABox case where the answer is INCONSISTENT — the fall-through recovers
    // both directions, not just the easy one. `:A ⊑ ∃r.:B`, `:B ⊑ ⊥`, `:x ∈ :A` has no
    // model: the ∃-rule must build the r-successor and clash it against ⊥.
    let (verdict, branch) = check(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :B rdfs:subClassOf owl:Nothing . :x a :A .",
    );
    assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
    assert_eq!(branch, Branch::AlchTableau);
    // An axiom the EL classifier SKIPS (over its decode depth) is still fully present in
    // the L1 model, so the tableau sees all 300 nesting levels and decides.
    let (verdict, branch) = check(&deep_el_body(300));
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
}

// The QL do-not-duplicate rule (sq-pbz04.3.4), re-examined explicitly: the fall-through
// writes no DL-Lite_R reasoning and makes no QL claim — it re-uses the ALCH tableau already
// argued complete for the fragment. With `dispatch_ql` the QL crate is still asked FIRST and
// still owns every verdict it gives (`ql_disjointness_violation_is_inconsistent` above is
// unchanged); the fall-through fires only where the QL crate itself declined.
#[test]
#[cfg(not(feature = "dispatch_ql"))]
fn ql_pending_falls_through_to_tableau() {
    // `:A ⊑ ∃r.:B` + `:C ⊑ ¬:D` is consistent (everything empty). Was
    // Unknown(QlConsistencyPending) — a deferral of the QL PROCEDURE, never a claim that
    // this crate cannot decide the ontology.
    let (verdict, branch) = check(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :C rdfs:subClassOf [ owl:complementOf :D ] .",
    );
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
}

#[test]
#[cfg(feature = "dispatch_ql")]
fn ql_capture_gap_falls_through_to_tableau() {
    // Same graph, feature ON: the QL crate cannot certify capture of the qualified super-∃
    // and abstains (`ql_capture_gap_abstains_fail_closed`), so the tableau decides.
    let (verdict, branch) = check(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :C rdfs:subClassOf [ owl:complementOf :D ] .",
    );
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
}

#[test]
fn fall_through_never_pre_empts_a_deciding_branch() {
    // Rule 1: a profile branch that DECIDED keeps the verdict AND the attribution — the
    // fall-through must not re-route it to the tableau. Both RL directions, pinned.
    let (verdict, branch) = check(":A rdfs:subClassOf :B . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::RlMaterialization);
    let (verdict, branch) = check(":A owl:disjointWith :B . :x a :A . :x a :B .");
    assert_eq!(verdict, ConsistencyVerdict::Inconsistent);
    assert_eq!(branch, Branch::RlMaterialization);
    // The EL branch's one certifiable shape likewise stays EL-attributed.
    let (verdict, branch) = check(
        ":A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] . \
         :B rdfs:subClassOf :C .",
    );
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::ElClassification);
}

#[test]
fn fall_through_keeps_the_owner_abstention_when_the_tableau_abstains() {
    // Rule 2: the fall-through is strictly abstention-REDUCING. When the tableau also
    // abstains, the owner's outcome comes back verbatim — the guard's diagnosis is never
    // overwritten by a `ResourceBudget` the tableau earned second. (This is what
    // `check_starved` relies on, asserted here directly rather than only implied.)
    let (verdict, branch) = check_starved(":A owl:disjointWith :B . :x a :A .");
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::RlDivergenceGuard(_))
        ),
        "expected the OWNER's RlDivergenceGuard, got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::RlMaterialization);
    // Same input, real budget: the SAME graph now gets a verdict. Two runs one budget
    // apart, decided differently — the fall-through is what carries the verdict, not the
    // fixture.
    let (verdict, branch) = check(":A owl:disjointWith :B . :x a :A .");
    assert_eq!(verdict, ConsistencyVerdict::Consistent);
    assert_eq!(branch, Branch::AlchTableau);
}

#[test]
fn punned_input_is_decided_with_each_use_on_its_own() {
    // #4588: OWL 2 DL lets an IRI be a class, an object property and an individual at once
    // (Structural Specification 5.8.1), and the Direct Semantics gives each use its own
    // extension. Theorem PR1 does not cover such input, the tableau does.
    for (body, expected) in [
        (":x a :A . :A a :B .", ConsistencyVerdict::Consistent),
        // The class :A and the individual :A have nothing to do with each other.
        (
            ":A rdfs:subClassOf owl:Nothing . :A a :B .",
            ConsistencyVerdict::Consistent,
        ),
        (
            ":x a :A . :A a :B . :B rdfs:subClassOf owl:Nothing .",
            ConsistencyVerdict::Inconsistent,
        ),
        // A class that is also an object property.
        (
            ":P a owl:Class , owl:ObjectProperty . :x a :P . :x :P :y .",
            ConsistencyVerdict::Consistent,
        ),
        (
            ":P a owl:Class , owl:ObjectProperty . :P rdfs:subClassOf owl:Nothing . \
             :x :P :y .",
            ConsistencyVerdict::Consistent,
        ),
        (
            ":P a owl:Class , owl:ObjectProperty . :P rdfs:domain owl:Nothing . \
             :x a :P . :x :P :y .",
            ConsistencyVerdict::Inconsistent,
        ),
    ] {
        assert_eq!(check(body), (expected, Branch::AlchTableau), "{}", body);
    }
    // Sameness of the individuals says nothing about the classes of the same names, unlike
    // under the RDF-Based Semantics.
    assert_eq!(
        entail(
            ":A a owl:Class , owl:NamedIndividual . :B a owl:Class , owl:NamedIndividual . \
             :x a :A . :A owl:sameAs :B .",
            ":x a :B .",
        ),
        (EntailmentVerdict::NotEntailed, Branch::OwlDlHypertableau)
    );
}

#[test]
fn alch_branch_consistent_and_inconsistent() {
    // ¬A ⊑ B is in NO profile (complement in sub position) — the tableau owns it and is
    // complete for the fragment, so BOTH definitive verdicts flow through.
    let (v1, b1) = check("[ owl:complementOf :A ] rdfs:subClassOf :B .");
    assert_eq!(v1, ConsistencyVerdict::Consistent);
    assert_eq!(b1, Branch::AlchTableau);
    // A ≡ ¬A has no model (also profile-free: complement as an equivalence operand).
    let (v2, b2) = check(":A owl:equivalentClass [ owl:complementOf :A ] .");
    assert_eq!(v2, ConsistencyVerdict::Inconsistent);
    assert_eq!(b2, Branch::AlchTableau);
}

#[test]
fn alch_backjumps_across_independent_successors() {
    // #4725, in the reported axiom order.
    let premise = r#"
        [ owl:onProperty :r ; owl:someValuesFrom owl:Thing ] rdfs:subClassOf
            [ owl:complementOf [ owl:onProperty :r ; owl:allValuesFrom :C2 ] ] .
        [ owl:onProperty :r ; owl:allValuesFrom :C1 ] rdfs:subClassOf
            [ owl:onProperty :r ; owl:someValuesFrom owl:Thing ] .
        [ owl:unionOf ( [ owl:onProperty :r ; owl:allValuesFrom owl:Thing ] :C1 ) ]
            rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :C2 ] .
    "#;
    assert_eq!(
        check(premise),
        (ConsistencyVerdict::Consistent, Branch::AlchTableau)
    );
}

#[test]
fn alch_negative_superclass_and_disjointness_allow_an_edgeless_model() {
    let premise = r#"
        [ owl:onProperty :r ; owl:someValuesFrom :B ]
            rdfs:subClassOf [ owl:complementOf :B ] .
        :B owl:disjointWith :A .
        [ owl:onProperty :s ; owl:someValuesFrom :C ]
            owl:equivalentClass [ owl:onProperty :r ; owl:someValuesFrom :B ] .
        [ owl:complementOf :B ] rdfs:subClassOf [ owl:intersectionOf (
            :C [ owl:onProperty :s ; owl:someValuesFrom
                [ owl:onProperty :s ; owl:someValuesFrom :A ] ]
        ) ] .
        [ owl:onProperty :s ; owl:someValuesFrom :C ] rdfs:subClassOf
            [ owl:onProperty :s ; owl:someValuesFrom
                [ owl:onProperty :s ; owl:allValuesFrom :A ] ] .
    "#;
    assert_eq!(
        check(premise),
        (ConsistencyVerdict::Consistent, Branch::AlchTableau)
    );
    let forced = format!("{premise} :a a :B, [ owl:onProperty :r ; owl:someValuesFrom :B ] .");
    assert_eq!(
        check(&forced),
        (ConsistencyVerdict::Inconsistent, Branch::AlchTableau)
    );
}

#[test]
fn alch_domain_allows_the_witness_free_arm() {
    let successors = (1..=4)
        .map(|i| {
            format!(
                "[ owl:onProperty :s ; owl:someValuesFrom [ owl:intersectionOf ( :X :P{i} ) ] ]"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let premise = format!(
        ":X rdfs:subClassOf [ owl:unionOf ( {successors} ) ] .\n\
         :s a owl:ObjectProperty ; rdfs:domain [ owl:complementOf :Y ] .\n\
         :Z rdfs:subClassOf [ owl:unionOf ( :X :Y ) ] . :a a :Z ."
    );
    let bounded = |depth: usize| {
        let bound = (0..depth).fold("owl:Nothing".to_owned(), |inner, _| {
            format!("[ owl:onProperty :s ; owl:allValuesFrom {inner} ]")
        });
        format!("{premise} :a a {bound} .")
    };
    assert_eq!(
        check(&bounded(7)),
        (ConsistencyVerdict::Consistent, Branch::AlchTableau)
    );
    let forced = format!("{} :a a [ owl:complementOf :Y ] .", bounded(3));
    assert_eq!(
        check(&forced),
        (ConsistencyVerdict::Inconsistent, Branch::AlchTableau)
    );
}

#[test]
fn alch_negated_superclass_applies_only_to_members() {
    let premise = r#"
        :Y rdfs:subClassOf [ owl:intersectionOf (
            [ owl:onProperty :s ; owl:allValuesFrom :Y ]
            [ owl:onProperty :r ; owl:someValuesFrom :X ]
        ) ] .
        [ owl:onProperty :s ; owl:someValuesFrom [ owl:complementOf :X ] ]
            rdfs:subClassOf [ owl:complementOf :Y ] .
        [ owl:onProperty :s ; owl:allValuesFrom :Z ]
            rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :Y ] .
        [ owl:onProperty :s ; owl:someValuesFrom :X ]
            owl:equivalentClass [ owl:onProperty :s ; owl:someValuesFrom
                [ owl:onProperty :r ; owl:someValuesFrom :Y ] ] .
    "#;
    assert_eq!(
        check(premise),
        (ConsistencyVerdict::Consistent, Branch::AlchTableau)
    );
    let forced = format!(
        "{premise} :s a owl:ObjectProperty . :a a :Y ; :s :b . :b a [ owl:complementOf :X ] ."
    );
    assert_eq!(
        check(&forced),
        (ConsistencyVerdict::Inconsistent, Branch::AlchTableau)
    );
}

fn assert_alch_witness_only_when_forced(premise: &str, assertion: &str) {
    let checker = DirectChecker::with_budget(Budget {
        max_nodes: 1,
        ..Budget::default()
    });
    let one_root = |body| {
        let (mut dict, triples) = parse(body);
        let out = checker.consistency(&mut dict, &triples);
        assert_eq!(out.branch, Branch::AlchTableau);
        out.verdict
    };
    assert_eq!(one_root(premise), ConsistencyVerdict::Consistent);
    let forced = format!("{premise} {assertion}");
    assert_eq!(
        one_root(&forced),
        ConsistencyVerdict::Unknown(UnknownReason::ResourceBudget(ExhaustedBudget::Nodes))
    );
    assert_eq!(check(&forced).0, ConsistencyVerdict::Consistent);
}

#[test]
fn alch_covering_equivalence_can_be_satisfied_at_the_root() {
    let premise = r#"
        :X rdfs:subClassOf [ owl:intersectionOf (
            [ owl:onProperty :s ; owl:someValuesFrom :P ]
            [ owl:onProperty :s ; owl:someValuesFrom :Q ]
        ) ] .
        :Z owl:equivalentClass [ owl:unionOf ( :X :Y ) ] .
        :a a :Z .
    "#;
    assert_alch_witness_only_when_forced(premise, ":a a [ owl:complementOf :Y ] .");
}

#[test]
fn alch_intersection_only_requires_witnesses_when_forced() {
    let premise = r#"
        :T rdfs:subClassOf [ owl:unionOf ( :A :B ) ] .
        :A rdfs:subClassOf :T .
        [ owl:intersectionOf ( :B :T ) ] rdfs:subClassOf [ owl:intersectionOf (
            [ a owl:Restriction ; owl:onProperty :r ; owl:someValuesFrom :C ]
            [ a owl:Restriction ; owl:onProperty :s ; owl:someValuesFrom :D ]
        ) ] .
        :a a :T .
    "#;
    assert_alch_witness_only_when_forced(premise, ":a a :B .");
}

#[test]
fn alch_budget_exhaustion_abstains() {
    let (mut dict, triples) = parse("[ owl:complementOf :A ] rdfs:subClassOf :B .");
    let starved = DirectChecker::with_budget(NO_RULES);
    let out = starved.consistency(&mut dict, &triples);
    assert_eq!(
        out.verdict,
        ConsistencyVerdict::Unknown(UnknownReason::ResourceBudget(
            ExhaustedBudget::RuleApplications
        ))
    );
    assert_eq!(out.branch, Branch::AlchTableau);
}

#[test]
fn extraction_failure_fails_closed() {
    // A predicate of unknown kind has no reading in either model.
    let (verdict, branch) = check(":a :p _:b . :a :p \"x\" .");
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))
        ),
        "expected OutOfFragment, got {:?}",
        verdict
    );
    assert_eq!(branch, Branch::Extraction);
}

#[test]
fn what_alch_cannot_express_is_asked_of_the_owl_dl_reasoner() {
    let prefix = ":p a owl:ObjectProperty . :q a owl:ObjectProperty . :p owl:inverseOf :q . ";
    assert_eq!(
        check(prefix),
        (ConsistencyVerdict::Consistent, Branch::OwlDlHypertableau)
    );
    let clash = format!("{prefix} :q rdfs:range owl:Nothing . :a :q :b .");
    assert_eq!(
        check(&clash),
        (ConsistencyVerdict::Inconsistent, Branch::OwlDlHypertableau)
    );
    // The caller's budget bounds that reasoner too, and the first abstention is kept.
    let (verdict, branch) = check_starved(&clash);
    assert!(
        matches!(
            verdict,
            ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))
        ),
        "{:?}",
        verdict
    );
    assert_eq!(branch, Branch::Extraction);
    // An undeclared property is read as an annotation: a clash without the triple is a clash
    // with it, but a model without it may not be one.
    let partial = ":A a owl:Class . :A :note \"x\" . :a a [ a owl:Class ; owl:oneOf ( :b ) ] . ";
    assert!(check(partial).0.is_unknown());
    assert_eq!(
        check(&format!("{partial} :a owl:differentFrom :b .")).0,
        ConsistencyVerdict::Inconsistent
    );
}

// -------------------------------------------------------------------------------------------
// Entailment by refutation
// -------------------------------------------------------------------------------------------

#[test]
fn entailment_subclass_transitivity() {
    let premise = ":A rdfs:subClassOf :B . :B rdfs:subClassOf :C .";
    let (v, b) = entail(premise, ":A rdfs:subClassOf :C .");
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // The converse is NOT entailed — certified by the complete tableau (a definitive
    // NegativeEntailment-style verdict, sound per the record's complete-branch rule).
    let (v, b) = entail(premise, ":C rdfs:subClassOf :A .");
    assert_eq!(v, EntailmentVerdict::NotEntailed);
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_through_unions_with_a_shared_superclass() {
    // Both arms imply Gᵢ₊₁ directly or through an intermediate Hᵢ.
    let check_chain = |inclusion: fn(usize, usize) -> String| {
        let mut premise = String::new();
        for i in (0..16).rev() {
            let next = i + 1;
            let x = inclusion(i, next);
            premise.push_str(&format!(
                "{x}\n:Y{i} rdfs:subClassOf :G{next} .\n\
                 :G{i} rdfs:subClassOf [ owl:unionOf ( :X{i} :Y{i} ) ] .\n"
            ));
        }
        let query = ":G0 rdfs:subClassOf :G16 .";
        assert_eq!(
            entail(&premise, query),
            (EntailmentVerdict::Entailed, Branch::AlchTableau)
        );
        assert_eq!(
            entail(&premise, ":G0 rdfs:subClassOf :G17 .").0,
            EntailmentVerdict::NotEntailed
        );
        // Y8 can now witness G8 without forcing G9.
        let gap = premise.replace(":Y8 rdfs:subClassOf :G9 .", "");
        assert_eq!(
            entail(&gap, query),
            (EntailmentVerdict::NotEntailed, Branch::AlchTableau)
        );
    };
    check_chain(|i, next| format!(":X{i} rdfs:subClassOf :G{next} ."));
    check_chain(|i, next| {
        format!(":H{i} rdfs:subClassOf :G{next} . :X{i} rdfs:subClassOf :H{i} .")
    });
    check_chain(|i, next| {
        format!(
            "[ owl:complementOf :G{next} ] rdfs:subClassOf [ owl:complementOf :H{i} ] .\n\
             :X{i} rdfs:subClassOf :H{i} ."
        )
    });
}

#[test]
fn entailment_class_assertion() {
    let premise = ":x a :A . :A rdfs:subClassOf :B .";
    let (v, _) = entail(premise, ":x a :B .");
    assert_eq!(v, EntailmentVerdict::Entailed);
    let (v, _) = entail(premise, ":y a :B .");
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_role_assertion_fresh_class_trick() {
    // BEAD ACCEPTANCE CASE: ObjectPropertyAssertion via the fresh-class encoding
    // {B(b), (∀R.¬B)(a)} — r ⊑ s and r(x,y) entail s(x,y); the ∀ on the SUPER-role must
    // reach the sub-role edge (the L3 hierarchy machinery) to close the refutation.
    let premise = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . \
                   :r rdfs:subPropertyOf :s . :x :r :y .";
    let conclusion = ":s a owl:ObjectProperty . :x :s :y .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // Completeness half: the REVERSED assertion is not entailed, and the fresh-class
    // encoding must certify that (a model interpreting the fresh class as {target} exists).
    let (v, _) = entail(premise, ":s a owl:ObjectProperty . :y :s :x .");
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_equivalence_needs_both_inclusions() {
    let (v, _) = entail(
        ":A rdfs:subClassOf :B . :B rdfs:subClassOf :A .",
        ":A owl:equivalentClass :B .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
    // One inclusion alone does not entail the equivalence: the second refutation
    // component is satisfiable.
    let (v, _) = entail(":A rdfs:subClassOf :B .", ":A owl:equivalentClass :B .");
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_disjointness_domain_range_desugarings() {
    // DisjointClasses via A ⊑ ¬B.
    let (v, _) = entail(
        ":A rdfs:subClassOf [ owl:complementOf :B ] .",
        ":A owl:disjointWith :B .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
    // Domain widens along subclassing (∃r.⊤ ⊑ A ⊑ B).
    let (v, _) = entail(
        ":r a owl:ObjectProperty . :r rdfs:domain :A . :A rdfs:subClassOf :B .",
        ":r a owl:ObjectProperty . :r rdfs:domain :B .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
    // Range widens along subclassing (⊤ ⊑ ∀r.A, A ⊑ B).
    let (v, _) = entail(
        ":r a owl:ObjectProperty . :r rdfs:range :A . :A rdfs:subClassOf :B .",
        ":r a owl:ObjectProperty . :r rdfs:range :B .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
}

// -------------------------------------------------------------------------------------------
// SubObjectPropertyOf conclusions — the fresh-individual-pair encoding (sq-pbz04.4.9)
// -------------------------------------------------------------------------------------------

#[test]
fn entailment_subproperty_direct_and_converse() {
    // BEAD ACCEPTANCE CASE (sq-pbz04.4.9): a SubObjectPropertyOf CONCLUSION now gets a
    // definitive verdict via {R(a,b), B(b), (∀S.¬B)(a)} with fresh a/b/B — previously an
    // UnencodedConclusion abstention. r ⊑ s entails r ⊑ s...
    let premise = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . :r rdfs:subPropertyOf :s .";
    let conclusion = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . :r rdfs:subPropertyOf :s .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // ...and the CONVERSE s ⊑ r is definitively NOT entailed (completeness half: the model
    // interpreting B = {b} with an s-edge outside r certifies satisfiability). A mutation
    // that quantifies ∀ over the SUB role instead of the SUPER role makes this refutation
    // unsatisfiable and flips it to a WRONG Entailed — this assertion is the witness.
    let (v, b) = entail(
        premise,
        ":r a owl:ObjectProperty . :s a owl:ObjectProperty . :s rdfs:subPropertyOf :r .",
    );
    assert_eq!(v, EntailmentVerdict::NotEntailed);
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_subproperty_transitivity() {
    // Role-hierarchy transitivity flows through the tableau's reflexive-transitive
    // `is_subrole` closure: r ⊑ s ⊑ t entails r ⊑ t.
    let premise = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . :t a owl:ObjectProperty . \
                   :r rdfs:subPropertyOf :s . :s rdfs:subPropertyOf :t .";
    let (v, b) = entail(
        premise,
        ":r a owl:ObjectProperty . :t a owl:ObjectProperty . :r rdfs:subPropertyOf :t .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // t ⊑ r is not entailed by the chain.
    let (v, _) = entail(
        premise,
        ":r a owl:ObjectProperty . :t a owl:ObjectProperty . :t rdfs:subPropertyOf :r .",
    );
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_subproperty_reflexivity_from_empty_premise() {
    // R ⊑ R holds in EVERY interpretation, so even an (axiom-)empty premise entails it —
    // the refutation {r(a,b), B(b), (∀r.¬B)(a)} clashes on the r-edge itself (the
    // reflexive base of `is_subrole`). A mutation that drops B(b) or the role assertion
    // from the encoding leaves the refutation satisfiable and flips this to NotEntailed.
    let (v, b) = entail(
        ":x a :A .",
        ":r a owl:ObjectProperty . :r rdfs:subPropertyOf :r .",
    );
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // Two UNRELATED roles from the same premise: definitively not entailed (freshness: the
    // fresh B/a/b must not capture anything in the premise).
    let (v, _) = entail(
        ":x a :A .",
        ":r a owl:ObjectProperty . :s a owl:ObjectProperty . :r rdfs:subPropertyOf :s .",
    );
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_subproperty_mixed_conclusion_aggregates() {
    // A conclusion mixing the NEW RBox encoding with an ABox one: r ⊑ s AND s(x,y) both
    // follow from {r ⊑ s, r(x,y)} — the per-axiom conjunction aggregates to Entailed.
    let premise = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . \
                   :r rdfs:subPropertyOf :s . :x :r :y .";
    let conclusion = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . \
                      :r rdfs:subPropertyOf :s . :x :s :y .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
    // Flip ONE conjunct (t ⊑ r not entailed): the whole conclusion set fails definitively.
    let conclusion = ":r a owl:ObjectProperty . :s a owl:ObjectProperty . \
                      :t a owl:ObjectProperty . :t rdfs:subPropertyOf :r . :x :s :y .";
    let (v, _) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::NotEntailed);
}

#[test]
fn entailment_out_of_fragment_inputs_fail_closed() {
    let undeclared = ":a :p _:b . :a :p \"x\" .";
    for (premise, conclusion) in [
        (undeclared, ":A rdfs:subClassOf :B ."),
        (":A rdfs:subClassOf :B .", undeclared),
    ] {
        let (v, b) = entail(premise, conclusion);
        assert!(
            matches!(
                v,
                EntailmentVerdict::Unknown(UnknownReason::OutOfFragment(_))
            ),
            "{} |= {}: expected OutOfFragment, got {:?}",
            premise,
            conclusion,
            v
        );
        assert_eq!(b, Branch::Extraction);
    }
}

/// #7691: Structural Specification 5.8.1 (puns) and 2.4 (reserved vocabulary), and graphs the
/// RDF mapping does not read.
const NOT_OWL_2_DL: &[&str] = &[
    ":A a owl:Class , rdfs:Datatype .",
    ":A a owl:Class , rdfs:Datatype . :A rdfs:subClassOf :B .",
    ":A a owl:Class , rdfs:Datatype . :x a :A . :A a :B .",
    ":A a rdfs:Datatype . :A rdfs:subClassOf :B .",
    ":p a owl:ObjectProperty , owl:DatatypeProperty . :a a :A .",
    ":p a owl:ObjectProperty , owl:AnnotationProperty . :a a :A .",
    ":p a owl:DatatypeProperty , owl:AnnotationProperty . :a a :A .",
    ":d a owl:DatatypeProperty . :A rdfs:subClassOf \
     [ a owl:Restriction ; owl:onProperty :d ; owl:someValuesFrom :B ] . :B a owl:Class .",
    "owl:Thing a :A .",
    ":a a rdf:Statement .",
    ":A rdfs:subClassOf rdfs:Resource .",
    "rdf:type rdfs:domain :A .",
    "rdf:type a :A . :A a :B . :x a :A .",
    "owl:imports a owl:ObjectProperty . :a owl:imports :b .",
    ":p a owl:ObjectProperty . :a :p rdf:nil .",
    "xsd:date a rdfs:Datatype .",
    "rdfs:Class owl:equivalentClass owl:Class .",
    ":a a rdf:List ; rdf:first :b .",
    ":a a rdf:List ; rdf:rest rdf:nil .",
    ":l rdf:first :b ; rdf:rest rdf:nil .",
    "_:x a owl:Class .",
    ":l rdf:first :b .",
    ":r owl:onProperty :p .",
    "_:x a rdfs:Class .",
    "_:x a owl:ObjectProperty .",
    // Not OWL 2 at all, whatever else the graph says.
    ":a rdfs:label <<( :a :b :c )>> . :x a :A .",
    ":a rdfs:label <<( :a :b :c )>> . :A a owl:Class , rdfs:Datatype . :x a :A .",
];

#[test]
fn what_owl_2_dl_forbids_is_not_decided() {
    for body in NOT_OWL_2_DL {
        let (v, b) = check(body);
        assert!(v.is_unknown(), "{body}: {v:?}");
        assert_eq!(b, Branch::Extraction, "{body}");
        for (premise, conclusion) in [
            (*body, ":a a :Z ."),
            (*body, ":a a owl:Thing ."),
            (*body, ""),
            (":a a :A .", *body),
            (":a a owl:Nothing .", *body),
        ] {
            let (v, b) = entail(premise, conclusion);
            assert!(v.is_unknown(), "{premise} |= {conclusion}: {v:?}");
            assert_eq!(b, Branch::Extraction, "{premise} |= {conclusion}");
        }
    }
    // Nor by the OWL 2 DL reasoner, for input outside ALCH.
    let (v, _) = check(
        ":p a owl:ObjectProperty . :q a owl:ObjectProperty . :p owl:inverseOf :q . \
         owl:Thing a :A . :a :p :b .",
    );
    assert!(v.is_unknown(), "{v:?}");
}

#[test]
fn an_illegal_pun_may_be_split_between_premise_and_conclusion() {
    for (premise, conclusion) in [
        (":A a rdfs:Datatype .", ":A a owl:Class ."),
        (":x a :A .", ":A a rdfs:Datatype ."),
        (":A a owl:Class .", ":A a rdfs:Datatype ."),
        (":p a owl:ObjectProperty .", ":p a owl:DatatypeProperty ."),
        (":p a owl:AnnotationProperty .", ":p a owl:ObjectProperty ."),
        (":p a owl:AnnotationProperty . :a :p :b .", ":p a owl:ObjectProperty . :a :p :b ."),
        (":p a owl:ObjectProperty . :a a :A .", ":p a owl:AnnotationProperty . :a :p :b ."),
        // The premise makes `:p` an object property only by using it as one.
        (
            ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :B ] .",
            ":p a owl:DatatypeProperty .",
        ),
    ] {
        let (v, _) = entail(premise, conclusion);
        assert!(v.is_unknown(), "{premise} |= {conclusion}: {v:?}");
    }
}

/// The W3C case `WebOnt-miscellaneous-301`: no declaration makes `:n` an annotation property.
#[test]
fn an_undeclared_property_is_not_taken_for_an_annotation() {
    let (v, _) = entail(":a a owl:Thing ; :n \"foo\" .", ":a a owl:Thing ; :n \"bar\" .");
    assert_ne!(v, EntailmentVerdict::Entailed);
}

/// Structural Specification 9.6 and 10.2: axioms about annotation properties say nothing.
#[test]
fn an_annotation_property_is_not_taken_for_a_role() {
    for body in [
        "rdfs:label rdfs:domain :A . :A rdfs:subClassOf owl:Nothing . :a rdfs:label \"x\" .",
        ":n a owl:AnnotationProperty ; rdfs:domain :A . :A rdfs:subClassOf owl:Nothing . \
         :a :n :b .",
        ":n a owl:AnnotationProperty ; rdfs:range :A . :A rdfs:subClassOf owl:Nothing . \
         :a :n :b .",
    ] {
        let (v, _) = check(body);
        assert_eq!(v, ConsistencyVerdict::Consistent, "{body}");
    }
    for conclusion in [
        ":n rdfs:domain :A .",
        ":n rdfs:range :A .",
        ":n rdfs:subPropertyOf rdfs:label .",
        ":n rdfs:subPropertyOf :n2 .",
        "rdfs:label rdfs:domain :A .",
    ] {
        let premise = ":n a owl:AnnotationProperty . :n2 a owl:AnnotationProperty . :a a :A .";
        let (v, _) = entail(premise, conclusion);
        assert_eq!(v, EntailmentVerdict::Entailed, "{conclusion}");
    }
}

#[test]
fn what_owl_2_dl_allows_is_still_decided_by_the_alch_layers() {
    for body in [
        // A class or a property may be an individual, and a class a property.
        ":x a :A . :A a :B .",
        ":p a owl:ObjectProperty , :B . :a :p :b .",
        ":p a owl:ObjectProperty . :a :p :b . :x a :p .",
        // Annotations go on anything.
        ":n a owl:AnnotationProperty . \
         :D a rdfs:Datatype ; :n :D ; rdfs:label \"a\" . :x a :B .",
        "owl:Thing rdfs:label \"thing\" . rdf:type rdfs:comment \"type\" . :x a :B .",
        // Built-in entities may be declared as what they are.
        "owl:Thing a owl:Class . owl:Nothing a owl:Class . xsd:integer a rdfs:Datatype . \
         rdfs:label a owl:AnnotationProperty . owl:topObjectProperty a owl:ObjectProperty . \
         :x a owl:Thing .",
        // The older typings beside the OWL ones.
        ":A a rdfs:Class , owl:Class . :D a rdfs:Class , rdfs:Datatype . \
         :p a rdf:Property , owl:ObjectProperty . :a :p :b ; a :A .",
        "<http://o> a owl:Ontology ; owl:versionInfo \"1\" ; owl:versionIRI <http://o/1> . \
         :x a owl:NamedIndividual , :A .",
        // Undeclared names, where only the ALCH mapping settles what they are.
        ":p rdfs:domain :A .",
        ":p rdfs:subPropertyOf :q .",
        ":A a rdfs:Class .",
        ":A a rdfs:Class . :A rdfs:subClassOf :B .",
        ":A a rdfs:Class , owl:Class . \
         :x a [ a rdfs:Class , owl:Class ; owl:unionOf ( :A [ a owl:Class ; owl:complementOf :A ] ) ] .",
        ":A a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :B . :x a :A .",
        ":A owl:onProperty :p ; owl:someValuesFrom :B .",
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :B ] .",
        ":p a owl:ObjectProperty . :A rdfs:subClassOf [ owl:onProperty :p ; owl:allValuesFrom :B ] .",
        ":p a owl:ObjectProperty . :x a :p .",
        // Two ontologies in one graph.
        "<http://o> a owl:Ontology . <http://o2> a owl:Ontology . :x a :A .",
        "<http://o> a owl:Ontology . <http://o2> a owl:Ontology ; owl:versionIRI <http://o2/1> . \
         :x a :A .",
        // Annotations on parts of an axiom.
        ":p a owl:ObjectProperty . :x a [ a owl:Restriction ; rdfs:label \"r\" ; \
         owl:onProperty :p ; owl:someValuesFrom [ owl:unionOf ( :A :B ) ; rdfs:comment \"u\" ] ] .",
    ] {
        let (v, b) = check(body);
        assert_eq!(v, ConsistencyVerdict::Consistent, "{body}");
        assert_ne!(b, Branch::OwlDlHypertableau, "{body}");
        for (premise, conclusion) in [(body, body), ("", body)] {
            let (v, b) = entail(premise, conclusion);
            assert!(!v.is_unknown(), "{premise} |= {conclusion}");
            assert_ne!(b, Branch::OwlDlHypertableau, "{premise} |= {conclusion}");
        }
        let (v, b) = entail(body, ":a a :Z .");
        assert_eq!((v, b), (EntailmentVerdict::NotEntailed, Branch::AlchTableau), "{body}");
    }
    // The approved W3C case `owl2-rl-anonymous-individual`.
    let (v, b) = check("_:x a owl:NamedIndividual , :A .");
    assert_eq!(v, ConsistencyVerdict::Consistent);
    assert_ne!(b, Branch::OwlDlHypertableau);
}

/// Nesting past the limit of the full OWL 2 mapping, not of the ALCH one.
#[test]
fn a_graph_too_deep_for_the_owl_dl_mapping_is_still_checked() {
    let nested = |inner: &str| {
        let mut class = inner.to_string();
        for _ in 0..40 {
            class = format!(
                "[ a owl:Class ; owl:unionOf ( :C [ a owl:Restriction ; owl:onProperty :p ;
                   owl:someValuesFrom [ a owl:Class ; owl:complementOf {class} ] ] ) ]"
            );
        }
        format!(":p a owl:ObjectProperty . :A rdfs:subClassOf {class} . :x a :A .")
    };
    let (v, b) = check(&nested(":B"));
    assert_eq!(v, ConsistencyVerdict::Consistent);
    assert_ne!(b, Branch::Extraction);
    let unions = "[ a owl:Class ; owl:unionOf ( :C ".repeat(80) + ":B" + &" ) ]".repeat(80);
    let (v, _) = check(&format!(":A rdfs:subClassOf {unions} . :x a :A ."));
    assert_eq!(v, ConsistencyVerdict::Consistent);
    for (body, more) in [
        (nested(":B"), ":A a owl:Class , rdfs:Datatype ."),
        (nested(":B"), ":B a rdfs:Datatype ."),
        (nested(":B"), ":p a owl:DatatypeProperty ."),
        (nested(":B"), ":l rdf:first :b ."),
        (nested("rdfs:Resource"), ""),
        (nested("[ a owl:Restriction ; owl:onProperty rdf:type ; owl:allValuesFrom :B ]"), ""),
    ] {
        let (v, b) = check(&format!("{body} {more}"));
        assert!(v.is_unknown(), "{more}: {v:?}");
        assert_eq!(b, Branch::Extraction, "{more}");
        let (v, _) = entail(&body, more);
        assert!(v.is_unknown(), "|= {more}: {v:?}");
    }
}

#[test]
fn the_node_budget_reaches_the_owl_dl_reasoner() {
    let body = ":p a owl:ObjectProperty . \
                :a a [ a owl:Restriction ; owl:onProperty :p ; owl:minCardinality 60 ] .";
    assert!(check(body).0.is_consistent());
    let starved = DirectChecker::with_budget(Budget {
        max_nodes: 1,
        ..Budget::default()
    });
    let (mut dict, triples) = parse(body);
    assert!(starved.consistency(&mut dict, &triples).verdict.is_unknown());
}

#[test]
fn an_unloaded_import_limits_the_verdicts() {
    let import = "<http://o> a owl:Ontology ; owl:imports <http://other> . ";
    let missing = ConsistencyVerdict::Unknown(UnknownReason::ImportsNotLoaded);
    for body in [":a a :A . :A rdfs:subClassOf :B .", ":a a :A . :A a :B ."] {
        assert!(check(body).0.is_consistent());
        assert_eq!(check(&format!("{import}{body}")).0, missing, "{body}");
    }
    let clash = format!("{import} :a a :A . :A rdfs:subClassOf owl:Nothing .");
    assert!(check(&clash).0.is_inconsistent());

    let premise = ":a a :A . :A rdfs:subClassOf :B .";
    let importing = format!("{import}{premise}");
    let missing = EntailmentVerdict::Unknown(UnknownReason::ImportsNotLoaded);
    assert!(entail(&importing, ":a a :B .").0.is_entailed());
    assert_eq!(entail(&importing, ":a a :C .").0, missing);
    assert_eq!(entail(premise, &format!("{import} :a a :B .")).0, missing);
    assert!(entail(premise, &format!("{import} :a a :C .")).0.is_not_entailed());
}

#[test]
fn entailment_outside_alch_is_asked_of_the_owl_dl_reasoner() {
    let premise = ":p a owl:ObjectProperty . :q a owl:ObjectProperty . \
                   :p owl:inverseOf :q . :a :p :b .";
    assert_eq!(
        entail(premise, ":b :q :a ."),
        (EntailmentVerdict::Entailed, Branch::OwlDlHypertableau)
    );
    assert_eq!(
        entail(premise, ":a :q :b ."),
        (EntailmentVerdict::NotEntailed, Branch::OwlDlHypertableau)
    );
}

#[test]
fn entailment_empty_conclusion_is_trivially_entailed() {
    let (v, b) = entail(":A rdfs:subClassOf :B .", "");
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
}

// -------------------------------------------------------------------------------------------
// Opt-in transitive roles (sq-zfwzq, features `dispatch` + `dl_transitive`)
// -------------------------------------------------------------------------------------------

#[cfg(feature = "dl_transitive")]
mod transitive {
    use super::*;

    /// Dispatch: a transitive ontology routes to the ALCH+S tableau — the only branch whose
    /// soundness/completeness argument covers transitivity — even though its axioms are
    /// syntactically in-RL/in-EL, and gets a DEFINITIVE verdict there.
    #[test]
    fn transitive_ontology_routes_to_tableau_with_definitive_verdict() {
        let (mut d, t) = parse(
            ":r a owl:TransitiveProperty .\n\
             :a :r :b . :b :r :c .",
        );
        let out = DirectChecker::new().consistency(&mut d, &t);
        assert_eq!(out.branch, Branch::AlchTableau);
        assert_eq!(out.verdict, ConsistencyVerdict::Consistent);
    }

    /// LOAD-BEARING entailment (hand-derived): `{Trans(r), r(a,b), r(b,c)} ⊨ r(a,c)` — the
    /// classic transitive-chain composition, decided through the fresh-class refutation on
    /// the ∀₊-extended tableau. The control (same premise minus `Trans(r)`) is definitively
    /// NotEntailed: the pair is the mutation witness (knocking out the ∀₊-propagation, or
    /// the transitivity extraction, flips the Entailed verdict).
    #[test]
    fn transitive_chain_role_assertion_entailed_and_control_not_entailed() {
        let premise_trans = ":r a owl:TransitiveProperty .\n:a :r :b . :b :r :c .";
        let premise_plain = ":r a owl:ObjectProperty .\n:a :r :b . :b :r :c .";
        // Deliberately omit the semantically-inert declaration from the conclusion, as the
        // W3C DIRECT transitive-chain cases do. Entailment reuses only the premise-confirmed
        // role kind for fail-closed conclusion extraction.
        let conclusion = ":a :r :c .";

        let (mut d, prem, concl) = parse_two(premise_trans, conclusion);
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl);
        assert_eq!(out.verdict, EntailmentVerdict::Entailed);
        assert_eq!(out.branch, Branch::AlchTableau);

        let (mut d, prem, concl) = parse_two(
            premise_plain,
            ":r a owl:ObjectProperty .\n:a :r :c .",
        );
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl);
        assert_eq!(
            out.verdict,
            EntailmentVerdict::NotEntailed,
            "without Trans(r) the composed edge is not entailed — the load-bearing control"
        );
    }

    /// A TRANSITIVITY conclusion is decided by the two-step-chain refutation encoding
    /// (`O ⊨ Trans(r)` iff `O ∪ {r(a,b), r(b,c), B(c), (∀r.¬B)(a)}` is unsatisfiable —
    /// check.rs module docs, sq-zfwzq): a declared `Trans(r)` premise entails it, a plain
    /// object property does NOT (definitive NotEntailed — the mutation witness for the
    /// encoding: dropping the ∀₊-rule or the encoding itself flips the Entailed side).
    #[test]
    fn transitivity_conclusion_entailed_and_control_not_entailed() {
        let concl = ":r a owl:TransitiveProperty .";
        let (mut d, prem, concl_t) = parse_two(":r a owl:TransitiveProperty .", concl);
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl_t);
        assert_eq!(out.verdict, EntailmentVerdict::Entailed);
        assert_eq!(out.branch, Branch::AlchTableau);

        let (mut d, prem, concl_p) = parse_two(":r a owl:ObjectProperty .", concl);
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl_p);
        assert_eq!(
            out.verdict,
            EntailmentVerdict::NotEntailed,
            "a plain object property is not entailed transitive — the load-bearing control"
        );
    }

    /// The transitivity-conclusion encoding is SEMANTIC, not a syntactic premise match:
    /// `{⊤ ⊑ ∀r.⊥}` forces `r` empty in every model, so `r` is (vacuously) transitive —
    /// Entailed even though the premise never mentions `owl:TransitiveProperty`.
    #[test]
    fn transitivity_conclusion_entailed_semantically_for_empty_role() {
        let (mut d, prem, concl) = parse_two(
            ":r a owl:ObjectProperty .\n\
             owl:Thing rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ; \
             owl:allValuesFrom owl:Nothing ] .",
            ":r a owl:TransitiveProperty .",
        );
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl);
        assert_eq!(out.verdict, EntailmentVerdict::Entailed);
    }

    /// Transitive SUBROLE through the hierarchy, end-to-end: `{Trans(s), s ⊑ r, s(a,b),
    /// s(b,c)} ⊨ r(a,c)` (the composed s-edge is also an r-edge via the hierarchy).
    #[test]
    fn transitive_subrole_composition_entailed_through_hierarchy() {
        let (mut d, prem, concl) = parse_two(
            ":s a owl:TransitiveProperty .\n:s rdfs:subPropertyOf :r .\n\
             :r a owl:ObjectProperty .\n:a :s :b . :b :s :c .",
            ":r a owl:ObjectProperty .\n:a :r :c .",
        );
        let out = DirectChecker::new().entailment(&mut d, &prem, &concl);
        assert_eq!(out.verdict, EntailmentVerdict::Entailed);
    }
}

// -------------------------------------------------------------------------------------------
// Conclusion anonymous individuals — existential reading + rolling-up (sq-pbz04.4.13)
// -------------------------------------------------------------------------------------------

#[test]
fn entailment_conclusion_bnode_somevaluesfrom2bnode() {
    // Faithful reconstruction of the W3C DIRECT PositiveEntailmentTest `somevaluesfrom2bnode`
    // ("Shows that a BNode is an existential variable"): the premise types `a` into ∃p.⊤, the
    // conclusion asserts `a p _:x`. Under the official existential reading this IS entailed;
    // rolling `a p _:x` into `a : ∃p.owl:Thing` lets the complete tableau certify it. Before
    // the fix, `_:x` was read as a skolem CONSTANT and the refutation stayed satisfiable → a
    // WRONG NotEntailed (the pinned M2 divergence).
    let premise = ":p a owl:ObjectProperty . \
                   :a rdf:type [ owl:onProperty :p ; owl:someValuesFrom owl:Thing ] .";
    let conclusion = ":p a owl:ObjectProperty . :a :p _:x .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed, "somevaluesfrom2bnode must be Entailed");
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_conclusion_bnode_webont_somevaluesfrom_003() {
    // Faithful reconstruction of W3C DIRECT PositiveEntailmentTest `WebOnt-someValuesFrom-003`
    // ("A simple infinite loop for implementors to avoid"): premise `person ≡ ∃parent.person`
    // with `fred : person`; conclusion an anonymous parent-CHAIN `fred parent _:b1 parent _:b2`
    // (each an owl:Thing). The chain rolls into `fred : ∃parent.(⊤ ⊓ ∃parent.⊤)`, decided by
    // the tableau (termination via blocking) — genuinely Entailed, not the M2 skolem NotEntailed.
    let premise = ":parent a owl:ObjectProperty . \
                   :person owl:equivalentClass [ owl:onProperty :parent ; owl:someValuesFrom :person ] . \
                   :fred a :person .";
    let conclusion = ":parent a owl:ObjectProperty . \
                      :fred a owl:Thing . \
                      :fred :parent _:b1 . _:b1 a owl:Thing . \
                      _:b1 :parent _:b2 . _:b2 a owl:Thing .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed, "WebOnt-someValuesFrom-003 must be Entailed");
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_conclusion_bnode_rollable_notentailed_is_sound() {
    // A rollable conclusion bnode whose existential is genuinely NOT entailed: premise only
    // says `a : A` (a need not have any p-successor), conclusion asserts `a p _:x`. Rolling to
    // `a : ∃p.⊤` and refuting on the COMPLETE tableau yields a SOUND NotEntailed — rolling is
    // sound in BOTH directions, so a definitive negative verdict here is legitimate (it is NOT
    // the unsound skolem-constant NotEntailed, which the non-rollable shapes below abstain on).
    let premise = ":p a owl:ObjectProperty . :a a :A .";
    let conclusion = ":p a owl:ObjectProperty . :a :p _:x .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::NotEntailed);
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_conclusion_bnode_shared_is_decided_with_a_nominal() {
    // `_:x` is SHARED between two property assertions: ALCH has no class expression for it,
    // the OWL 2 DL reasoner has one with a nominal. Some common successor has to exist, not a
    // particular one.
    let decl = ":p a owl:ObjectProperty . :a a :A . :b a :A .";
    let conclusion = ":p a owl:ObjectProperty . :a :p _:x . :b :p _:x .";
    assert_eq!(
        entail(decl, conclusion),
        (EntailmentVerdict::NotEntailed, Branch::OwlDlHypertableau)
    );
    assert_eq!(
        entail(&format!("{decl} :a :p :c . :b :p :c ."), conclusion),
        (EntailmentVerdict::Entailed, Branch::OwlDlHypertableau)
    );
}

#[test]
fn entailment_conclusion_bnode_cyclic_abstains_never_notentailed() {
    // NEGATIVE PROBE: a cyclic anonymous shape `_:x p _:y . _:y p _:x .` with no named anchor —
    // not tree-shaped, so abstain fail-closed, never a skolem NotEntailed.
    let premise = ":p a owl:ObjectProperty . :a a :A .";
    let conclusion = ":p a owl:ObjectProperty . _:x :p _:y . _:y :p _:x .";
    let (v, b) = entail(premise, conclusion);
    assert!(
        matches!(
            v,
            EntailmentVerdict::Unknown(UnknownReason::ConclusionAnonymousIndividual(_))
        ),
        "cyclic conclusion bnode must abstain (ConclusionAnonymousIndividual), got {:?}",
        v
    );
    assert!(!v.is_not_entailed());
    assert_eq!(b, Branch::AlchTableau);
}

#[test]
fn entailment_conclusion_bnode_named_successor_is_decided_with_a_nominal() {
    // An anonymous individual with a NAMED successor (`a p _:x . _:x q :c .`).
    let decl = ":p a owl:ObjectProperty . :q a owl:ObjectProperty . :a a :A .";
    let conclusion = ":p a owl:ObjectProperty . :q a owl:ObjectProperty . \
                      :a :p _:x . _:x :q :c .";
    assert_eq!(
        entail(decl, conclusion),
        (EntailmentVerdict::NotEntailed, Branch::OwlDlHypertableau)
    );
    assert_eq!(
        entail(&format!("{decl} :a :p :b . :b :q :c ."), conclusion),
        (EntailmentVerdict::Entailed, Branch::OwlDlHypertableau)
    );
}

#[test]
fn entailment_premise_side_bnode_unaffected_skolemisation_stays() {
    // Premise-side blank nodes are UNAFFECTED — skolemisation is entailment-preserving on the
    // premise. The premise `a p _:pb`, `_:pb : C`, `C ⊑ D` (a has an anonymous p-successor that
    // is a C, hence a D) entails the bnode-FREE conclusion `a : ∃p.D` — a definitive verdict,
    // proving the abstention is CONCLUSION-triggered only and premise bnodes still reason.
    let premise = ":p a owl:ObjectProperty . :a :p _:pb . _:pb a :C . :C rdfs:subClassOf :D .";
    let conclusion = ":a rdf:type [ owl:onProperty :p ; owl:someValuesFrom :D ] .";
    let (v, b) = entail(premise, conclusion);
    assert_eq!(v, EntailmentVerdict::Entailed);
    assert_eq!(b, Branch::AlchTableau);
}

// -------------------------------------------------------------------------------------------
// Refutation budget fallback (sq-pbz04.4.10)
//
// The tableau owns every refutation, but its budget is a deterministic COUNT — a big in-RL
// premise can exhaust it where the RL materializer decides in one pass. These tests pin BOTH
// halves of the contract: the fallback RECOVERS a verdict the tableau abandoned, and it stays
// fail-closed (keeping the honest `ResourceBudget` reason) whenever no profile branch can own
// the question or a branch guard abstains. Each refutation needs one root and at least one
// rule application, so we can exhaust each budget independently.
// -------------------------------------------------------------------------------------------

fn entail_starved(
    premise: &str,
    conclusion: &str,
) -> [(ExhaustedBudget, EntailmentVerdict, Branch); 2] {
    [
        (NO_ROOTS, ExhaustedBudget::Nodes),
        (NO_RULES, ExhaustedBudget::RuleApplications),
    ]
    .map(|(budget, reason)| {
        let (mut dict, prem, concl) = parse_two(premise, conclusion);
        let out = DirectChecker::with_budget(budget).entailment(&mut dict, &prem, &concl);
        (reason, out.verdict, out.branch)
    })
}

#[test]
fn entailment_budget_fallback_rl_recovers_entailed() {
    // `A ⊑ B, a : A ⊨ a : B`. The refutation is the premise plus `(¬B)(a)`, which is IN RL
    // (ClassAssertion of a superClassExpression `¬B`). Starved, the tableau abstains; the RL
    // materializer derives `a : B` by cax-sco and `inconsistencies()` sees the cls-com clash
    // against `a : ¬B`, so the refutation is UNSATISFIABLE ⇒ the axiom IS entailed. The verdict
    // is attributed to the branch that broke the tie, not to the tableau that gave up.
    let premise = ":A rdfs:subClassOf :B . :a rdf:type :A .";
    let conclusion = ":a rdf:type :B .";
    for (reason, v, b) in entail_starved(premise, conclusion) {
        assert_eq!(
            v,
            EntailmentVerdict::Entailed,
            "RL recovery after {reason:?}"
        );
        assert_eq!(
            b,
            Branch::RlMaterialization,
            "traceability: the fallback branch owns it"
        );
    }
    // Control: with the DEFAULT budget the tableau decides it itself and nothing is attributed
    // to a profile branch — the fallback is reached only through budget exhaustion.
    let (v_default, b_default) = entail(premise, conclusion);
    assert_eq!(v_default, EntailmentVerdict::Entailed);
    assert_eq!(b_default, Branch::AlchTableau);
}

#[test]
fn entailment_budget_fallback_rl_recovers_not_entailed() {
    // `A ⊑ C ⊭ A disjointWith B`. The DisjointClasses refutation adds `(A ⊓ B)(x)` — the ONLY
    // encoding that introduces no `owl:complementOf`, so the augmented model clears the RL
    // divergence guard and the branch's `Consistent` is sound. Refutation SATISFIABLE ⇒ NOT
    // entailed, recovered from a starved tableau.
    let premise = ":A rdfs:subClassOf :C .";
    let conclusion = ":A owl:disjointWith :B .";
    for (reason, v, b) in entail_starved(premise, conclusion) {
        assert_eq!(
            v,
            EntailmentVerdict::NotEntailed,
            "RL recovery after {reason:?}"
        );
        assert_eq!(b, Branch::RlMaterialization);
    }
    // Same answer as the complete tableau at the default budget — the fallback agrees with the
    // branch it is standing in for, it does not invent a different verdict.
    assert_eq!(
        entail(premise, conclusion).0,
        EntailmentVerdict::NotEntailed
    );
}

#[test]
fn entailment_budget_fallback_keeps_resource_budget_when_out_of_profile() {
    // NEGATIVE PROBE: the premise puts `owl:complementOf` in a SUBCLASS position, which is in
    // neither RL nor EL (nor QL), so no profile branch may own the refutation. The fallback
    // must decline and the checker must keep the tableau's honest `ResourceBudget` abstention
    // — a starved tableau is never rescued by a guess.
    let premise = "[ owl:complementOf :B ] rdfs:subClassOf :C . :a rdf:type :A .";
    let conclusion = ":a rdf:type :B .";
    for (reason, v, b) in entail_starved(premise, conclusion) {
        assert_eq!(
            v,
            EntailmentVerdict::Unknown(UnknownReason::ResourceBudget(reason))
        );
        assert_eq!(
            b,
            Branch::AlchTableau,
            "the abstention is still the tableau's"
        );
    }
}

#[test]
fn entailment_budget_fallback_respects_the_rl_divergence_guard() {
    // NEGATIVE PROBE: the `ClassAssertion` refutation introduces `¬B`, so when RL finds NO
    // clash the divergence guard (owl:complementOf, DisjointClasses-001/-003 /
    // New-Feature-ObjectQCR-002) refuses to read "no clash" as consistent. The fallback must
    // therefore NOT produce a `NotEntailed` here — it keeps the `ResourceBudget` abstention.
    // This is the guard discipline of the consistency branches applying unchanged.
    let premise = ":A rdfs:subClassOf :C . :a rdf:type :A .";
    let conclusion = ":a rdf:type :B .";
    for (reason, v, b) in entail_starved(premise, conclusion) {
        assert_eq!(
            v,
            EntailmentVerdict::Unknown(UnknownReason::ResourceBudget(reason))
        );
        assert!(!v.is_not_entailed());
        assert_eq!(b, Branch::AlchTableau);
    }
    // The COMPLETE tableau does decide it (negatively) at the default budget — proof that the
    // abstention above is the guard being conservative, not the answer being unknowable.
    assert_eq!(entail(premise, conclusion).0, EntailmentVerdict::NotEntailed);
}

// -------------------------------------------------------------------------------------------
// #4762 — the EMPTY built-in roles `owl:bottomObjectProperty` / `owl:bottomDataProperty`
// -------------------------------------------------------------------------------------------

/// W3C `New-Feature-BottomObjectProperty-001` in shape: `∃⊥ᵣ.⊤(i)` is unsatisfiable because
/// the bottom object property's extension is empty. Formerly an OutOfFragment abstention.
#[test]
fn bottom_object_property_existential_is_unsatisfiable() {
    let (v, b) = check(
        ":i a owl:NamedIndividual . \
         :i a [ a owl:Restriction ; owl:onProperty owl:bottomObjectProperty ; \
                owl:someValuesFrom owl:Thing ] .",
    );
    assert_eq!(v, ConsistencyVerdict::Inconsistent);
    assert_eq!(b, Branch::AlchTableau, "a rewritten ontology is owned by the tableau");
    // Nested under a disjunction it is just a dead branch: `(A ⊔ ∃⊥ᵣ.C)(i)` is satisfiable.
    let (v, _) = check(
        ":i a [ owl:unionOf ( :A [ owl:onProperty owl:bottomObjectProperty ; \
                                   owl:someValuesFrom :C ] ) ] .",
    );
    assert_eq!(v, ConsistencyVerdict::Consistent);
    // ... and forced to the dead branch it clashes: `(¬A ⊓ (A ⊔ ∃⊥ᵣ.C))(i)`.
    let (v, _) = check(
        ":i a [ owl:complementOf :A ] . \
         :i a [ owl:unionOf ( :A [ owl:onProperty owl:bottomObjectProperty ; \
                                   owl:someValuesFrom :C ] ) ] .",
    );
    assert_eq!(v, ConsistencyVerdict::Inconsistent);
}

/// `∀⊥ᵣ.C` holds everywhere: `¬∀⊥ᵣ.C(i)` is unsatisfiable, `∀⊥ᵣ.⊥(i)` is satisfiable.
#[test]
fn bottom_object_property_universal_is_top() {
    let (v, _) = check(
        ":i a [ owl:onProperty owl:bottomObjectProperty ; owl:allValuesFrom owl:Nothing ] .",
    );
    assert_eq!(v, ConsistencyVerdict::Consistent);
    let (v, _) = check(
        ":i a [ owl:complementOf [ owl:onProperty owl:bottomObjectProperty ; \
                                   owl:allValuesFrom :C ] ] .",
    );
    assert_eq!(v, ConsistencyVerdict::Inconsistent);
}

/// A ground assertion over an empty property can never hold.
#[test]
fn bottom_property_assertions_are_inconsistent() {
    assert_eq!(check(":a owl:bottomObjectProperty :b .").0, ConsistencyVerdict::Inconsistent);
    assert_eq!(
        check("owl:bottomObjectProperty a owl:ObjectProperty . :a owl:bottomObjectProperty :b .").0,
        ConsistencyVerdict::Inconsistent
    );
    assert_eq!(check(":a owl:bottomDataProperty \"v\" .").0, ConsistencyVerdict::Inconsistent);
}

/// `owl:bottomDataProperty` restrictions over a datatype filler: `∃` is `⊥`, `∀` is `⊤`.
#[test]
fn bottom_data_property_restrictions() {
    let pre = "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";
    assert_eq!(
        check(&format!(
            "{}:i a [ owl:onProperty owl:bottomDataProperty ; owl:someValuesFrom xsd:integer ] .",
            pre
        ))
        .0,
        ConsistencyVerdict::Inconsistent
    );
    assert_eq!(
        check(&format!(
            "{}:i a [ owl:onProperty owl:bottomDataProperty ; owl:allValuesFrom xsd:integer ] .",
            pre
        ))
        .0,
        ConsistencyVerdict::Consistent
    );
}

/// `⊥ᵣ ⊑ r` is a tautology (dropped); the rest of the ontology is still decided.
#[test]
fn bottom_as_sub_property_is_trivially_true() {
    assert_eq!(
        check("owl:bottomObjectProperty rdfs:subPropertyOf :r . :a :r :b .").0,
        ConsistencyVerdict::Consistent
    );
    assert_eq!(
        check("owl:bottomObjectProperty rdfs:subPropertyOf :r . :a a owl:Nothing .").0,
        ConsistencyVerdict::Inconsistent
    );
    // Entailed as a conclusion from the empty premise.
    assert_eq!(
        entail(":a a :A .", "owl:bottomObjectProperty rdfs:subPropertyOf :r .").0,
        EntailmentVerdict::Entailed
    );
}

/// Entailment with bottom-property conclusions: `∃⊥ᵣ.C(a)` is entailed only by an
/// inconsistent premise; `∀⊥ᵣ.C(a)` by every premise.
#[test]
fn bottom_property_entailment() {
    let some = ":a a [ owl:onProperty owl:bottomObjectProperty ; owl:someValuesFrom :C ] .";
    let all = ":a a [ owl:onProperty owl:bottomObjectProperty ; owl:allValuesFrom :C ] .";
    assert_eq!(entail(":a a :A .", some).0, EntailmentVerdict::NotEntailed);
    assert_eq!(entail(":a a :A .", all).0, EntailmentVerdict::Entailed);
    assert_eq!(
        entail(":a a :A , [ owl:complementOf :A ] .", some).0,
        EntailmentVerdict::Entailed
    );
}

/// The top properties, and the uses of the bottom ones with no ALCH rewrite: read as ordinary
/// names nowhere, decided by the OWL 2 DL reasoner where it has an encoding.
#[test]
fn top_properties_and_other_bottom_property_uses_are_decided() {
    let r = ":r a owl:ObjectProperty . :C a owl:Class .";
    let on = |p: &str, rest: &str| format!("[ a owl:Restriction ; owl:onProperty {p} ; {rest} ]");
    let top_some = on("owl:topObjectProperty", "owl:someValuesFrom owl:Thing");
    let top_all = on("owl:topObjectProperty", "owl:allValuesFrom :C");
    let not_c = "[ a owl:Class ; owl:complementOf :C ]";
    for (body, consistent) in [
        // New-Feature-TopObjectProperty-001: every element is related to every element.
        (
            format!(":i a [ a owl:Class ; owl:complementOf {top_some} ] ."),
            false,
        ),
        (format!(":i a {top_all} . :j a :C ."), true),
        (format!(":i a {top_all} . :j a {not_c} ."), false),
        (":x owl:topObjectProperty :y .".into(), true),
        (":r rdfs:subPropertyOf owl:topObjectProperty .".into(), true),
        (
            "owl:bottomObjectProperty rdfs:subPropertyOf owl:topObjectProperty .".into(),
            true,
        ),
        // A property below the bottom one is empty.
        (
            ":r rdfs:subPropertyOf owl:bottomObjectProperty .".into(),
            true,
        ),
        (
            ":r rdfs:subPropertyOf owl:bottomObjectProperty . :a :r :b .".into(),
            false,
        ),
        ("owl:bottomObjectProperty rdfs:domain :C .".into(), true),
        ("owl:bottomObjectProperty rdfs:range :C .".into(), true),
    ] {
        let expected = if consistent {
            ConsistencyVerdict::Consistent
        } else {
            ConsistencyVerdict::Inconsistent
        };
        let (v, b) = check(&format!("{r} {body}"));
        assert_eq!(v, expected, "{}", body);
        assert_eq!(b, Branch::OwlDlHypertableau, "{}", body);
    }
    // Every element's relation to every other is entailed; nothing else is.
    let premise = format!("{r} :a a :C .");
    assert_eq!(
        entail(&premise, ":a owl:topObjectProperty :b .").0,
        EntailmentVerdict::Entailed
    );
    assert_eq!(
        entail(&premise, ":a :r :b .").0,
        EntailmentVerdict::NotEntailed
    );
}

/// What neither layer reads or encodes still gets no verdict.
#[test]
fn unsupported_built_in_property_uses_stay_refused() {
    for body in [
        // An ill-typed data filler.
        ":i a [ owl:onProperty owl:bottomDataProperty ; owl:someValuesFrom :C ] .",
        ":x owl:topDataProperty \"v\" .",
        // OWL 2 DL allows a cardinality restriction on simple properties only, which the top
        // and bottom ones are not (Structural Specification 11.1).
        ":i a [ a owl:Restriction ; owl:onProperty owl:bottomObjectProperty ; \
                owl:minCardinality 1 ] .",
    ] {
        let (v, b) = check(body);
        assert!(
            matches!(
                v,
                ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))
            ),
            "expected an OutOfFragment abstention for {:?}, got {:?}",
            body,
            v
        );
        assert_eq!(b, Branch::Extraction);
    }
}

/// #4762 review: a `owl:bottomDataProperty` restriction filler must be a datatype in the
/// OWL 2 datatype map — a facet IRI such as `xsd:minInclusive` (in the XSD namespace, but not
/// a datatype) is refused.
#[test]
fn bottom_data_property_filler_must_be_a_datatype_map_entry() {
    let pre = "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";
    for filler in ["xsd:minInclusive", "xsd:maxLength", "xsd:notADatatype"] {
        for q in ["owl:allValuesFrom", "owl:someValuesFrom"] {
            let body = format!(
                "{}:i a [ owl:onProperty owl:bottomDataProperty ; {} {} ] .",
                pre, q, filler
            );
            let (v, b) = check(&body);
            assert!(
                matches!(v, ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))),
                "expected a refusal for {:?}, got {:?}",
                body,
                v
            );
            assert_eq!(b, Branch::Extraction);
        }
    }
    // Datatype-map entries outside the XSD namespace are accepted.
    assert_eq!(
        check(":i a [ owl:onProperty owl:bottomDataProperty ; owl:someValuesFrom rdfs:Literal ] .")
            .0,
        ConsistencyVerdict::Inconsistent
    );
}

/// #4762 review: an explicit `owl:bottomDataProperty a owl:DatatypeProperty` declaration is
/// consistent with its use in a restriction (in either triple order), while an incompatible
/// `owl:ObjectProperty` declaration is still refused.
#[test]
fn declared_bottom_data_property_restrictions() {
    let pre = "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";
    let decl = "owl:bottomDataProperty a owl:DatatypeProperty .";
    let some = ":i a [ owl:onProperty owl:bottomDataProperty ; owl:someValuesFrom xsd:integer ] .";
    let all = ":i a [ owl:onProperty owl:bottomDataProperty ; owl:allValuesFrom xsd:integer ] .";
    for (restriction, expected) in [
        (some, ConsistencyVerdict::Inconsistent),
        (all, ConsistencyVerdict::Consistent),
    ] {
        for body in [
            format!("{}{} {}", pre, decl, restriction),
            format!("{}{} {}", pre, restriction, decl),
        ] {
            assert_eq!(check(&body).0, expected, "{:?}", body);
        }
        for body in [
            format!("{}owl:bottomDataProperty a owl:ObjectProperty . {}", pre, restriction),
            format!("{}{} owl:bottomDataProperty a owl:ObjectProperty .", pre, restriction),
        ] {
            assert!(
                matches!(
                    check(&body).0,
                    ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))
                ),
                "an ObjectProperty declaration of owl:bottomDataProperty must stay refused: {:?}",
                body
            );
        }
    }
    // A declared data assertion is inconsistent too.
    assert_eq!(
        check(&format!("{}{} :a owl:bottomDataProperty \"v\" .", pre, decl)).0,
        ConsistencyVerdict::Inconsistent
    );
}

/// #4762 review: the bottom properties carry their INTRINSIC kind (⊥ object = object
/// property, ⊥ data = data property) whether they are used in a restriction or an assertion,
/// so an incompatible declaration is a refused pun in either triple order — never an
/// annotation that silently swallows the assertion, never a definitive verdict.
#[test]
fn bottom_property_assertions_with_incompatible_declarations_are_refused() {
    let cases = [
        ("owl:bottomDataProperty a owl:ObjectProperty .", ":a owl:bottomDataProperty \"v\" ."),
        ("owl:bottomDataProperty a owl:AnnotationProperty .", ":a owl:bottomDataProperty \"v\" ."),
        ("owl:bottomObjectProperty a owl:DatatypeProperty .", ":a owl:bottomObjectProperty :b ."),
        ("owl:bottomObjectProperty a owl:AnnotationProperty .", ":a owl:bottomObjectProperty :b ."),
    ];
    for (decl, assertion) in cases {
        for body in [format!("{} {}", decl, assertion), format!("{} {}", assertion, decl)] {
            let (v, b) = check(&body);
            assert!(
                matches!(v, ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))),
                "expected an OutOfFragment refusal for {:?}, got {:?}",
                body,
                v
            );
            assert_eq!(b, Branch::Extraction);
        }
    }
    // Compatible declarations, in either order, still decide the assertion.
    for (decl, assertion) in [
        ("owl:bottomDataProperty a owl:DatatypeProperty .", ":a owl:bottomDataProperty \"v\" ."),
        ("owl:bottomObjectProperty a owl:ObjectProperty .", ":a owl:bottomObjectProperty :b ."),
    ] {
        for body in [format!("{} {}", decl, assertion), format!("{} {}", assertion, decl)] {
            assert_eq!(check(&body).0, ConsistencyVerdict::Inconsistent, "{:?}", body);
        }
    }
    // Inputs without the bottom properties are untouched by the seeding: an ordinary
    // declared annotation property is still ignored, an ordinary role still asserted.
    assert_eq!(
        check(":p a owl:AnnotationProperty . :a :p :b . :a a :A .").0,
        ConsistencyVerdict::Consistent
    );
    assert_eq!(
        check(":r a owl:ObjectProperty . :a :r :b . :a a owl:Nothing .").0,
        ConsistencyVerdict::Inconsistent
    );
}

/// #7686: a structural typing nothing else in the graph describes is not an empty conclusion.
#[test]
fn a_structural_typing_on_its_own_is_not_entailed() {
    let verdict = |premise: &str, conclusion: &str| {
        let (mut dict, premise, conclusion) = parse_two(premise, conclusion);
        DirectChecker::new()
            .entailment(&mut dict, &premise, &conclusion)
            .verdict
    };
    let premise = ":A a owl:Class . :a a :A .";
    for conclusion in [
        ":a a rdf:List .",
        ":a a rdf:Property .",
        ":a a :A , rdf:List .",
    ] {
        assert!(
            matches!(
                verdict(premise, conclusion),
                EntailmentVerdict::Unknown(_)
            ),
            "{conclusion}"
        );
    }
    // Beside what it describes, the typing adds nothing.
    let conclusion = ":p a rdf:Property , owl:ObjectProperty . \
         :d a rdf:Property , owl:DatatypeProperty . \
         :n a rdf:Property , owl:AnnotationProperty . \
         :A rdfs:subClassOf [ a owl:Class ; owl:unionOf _:l ] . \
         _:l a rdf:List ; rdf:first :A ; rdf:rest rdf:nil . rdf:nil a rdf:List .";
    assert_eq!(verdict(premise, conclusion), EntailmentVerdict::Entailed);
}

/// Union lists that name the next node twice double the expression at every level. Neither
/// layer expands them: the check abstains.
#[test]
fn shared_operands_that_expand_without_limit_abstain() {
    let mut body = String::from(":a a _:n0 .");
    for i in 0..60 {
        let next = i + 1;
        body.push_str(&format!("_:n{i} owl:unionOf ( _:n{next} _:n{next} ) ."));
    }
    body.push_str("_:n60 owl:complementOf :B .");
    let (verdict, _) = check(&body);
    assert!(
        matches!(verdict, ConsistencyVerdict::Unknown(UnknownReason::OutOfFragment(_))),
        "{verdict:?}"
    );
}

/// `:a` in a chain of restrictions over union lists that name the next node twice.
fn deep_chain_over_shared_unions(restrictions: usize, unions: usize) -> String {
    let mut body = String::from(":r a owl:ObjectProperty . :a a _:n0 .");
    let last = restrictions + unions;
    for i in 0..last {
        let next = i + 1;
        body.push_str(&if i < restrictions {
            format!("_:n{i} a owl:Restriction ; owl:onProperty :r ; owl:allValuesFrom _:n{next} .")
        } else {
            format!("_:n{i} a owl:Class ; owl:unionOf ( _:n{next} _:n{next} ) .")
        });
    }
    body.push_str(&format!("_:n{last} a owl:Class ; owl:complementOf :B . :B a owl:Class ."));
    body
}

/// Neither reasoner may hold a copy of a large nested expression for every level above it.
#[test]
fn large_expressions_under_deep_chains_are_decided() {
    let (verdict, _) = check(&deep_chain_over_shared_unions(480, 16));
    assert!(verdict.is_consistent(), "{verdict:?}");
}

/// Anonymous individuals in a conclusion roll up into one nested class expression, which
/// obeys the same depth cap as a written one.
#[test]
fn long_anonymous_chains_in_a_conclusion_abstain() {
    let chain = |links: usize| {
        let mut body = String::from(":a :p _:b0 .");
        for i in 0..links {
            body.push_str(&format!("_:b{i} :p _:b{} .", i + 1));
        }
        body
    };
    let premise = ":p a owl:ObjectProperty . :a :p :a .";
    let with = |links| entail(premise, &format!("{premise} {}", chain(links))).0;
    assert!(with(100).is_entailed(), "{:?}", with(100));
    assert!(matches!(
        with(20_000),
        EntailmentVerdict::Unknown(UnknownReason::ConclusionAnonymousIndividual(_))
    ));
}

/// The conclusions of the OWL 2 RL conformance cases that the RL rules cannot reach (the
/// documented divergences of `owl_suite.rs`). The structural reasoner answers all of them
/// except the one that states nothing: a class expression used in no axiom. Each premise is
/// split into the facts and the axiom that carries the entailment, and without that axiom
/// the conclusion must not follow.
#[test]
fn conclusions_beyond_the_rl_rules_are_entailed() {
    const FAMILY: &str = ":Boy a owl:Class . :Girl a owl:Class . :Dog a owl:Class . \
         :stewie a owl:NamedIndividual , :Boy .";
    const PARENTS: &str = ":hasFather a owl:ObjectProperty . :hasMother a owl:ObjectProperty . \
         :hasChild a owl:ObjectProperty . :peter a owl:NamedIndividual . \
         :lois a owl:NamedIndividual . :junior a owl:NamedIndividual . \
         :stewie a owl:NamedIndividual ; :hasFather :peter ; :hasMother :lois ; :hasChild :junior .";
    const PAIRS: &str = ":p a owl:ObjectProperty . :x1 a owl:NamedIndividual ; :p :y1 . \
         :x2 a owl:NamedIndividual ; :p :y2 . :y1 a owl:NamedIndividual . \
         :y2 a owl:NamedIndividual .";
    // (case, facts, the axiom that matters, conclusion)
    let cases: [(&str, String, &str, &str); 12] = [
        (
            "chain2trans1",
            ":p a owl:ObjectProperty .".into(),
            ":p owl:propertyChainAxiom (:p :p) .",
            ":p a owl:TransitiveProperty .",
        ),
        (
            "DisjointClasses-001",
            FAMILY.into(),
            ":Boy owl:disjointWith :Girl .",
            ":Girl a owl:Class . :stewie a [ a owl:Class ; owl:complementOf :Girl ] .",
        ),
        (
            "DisjointClasses-003",
            FAMILY.into(),
            "[] a owl:AllDisjointClasses ; owl:members (:Boy :Girl :Dog) .",
            ":Girl a owl:Class . :Dog a owl:Class . \
             :stewie a [ a owl:Class ; owl:complementOf :Girl ] , \
                       [ a owl:Class ; owl:complementOf :Dog ] .",
        ),
        (
            "New-Feature-ObjectQCR-002",
            ":fatherOf a owl:ObjectProperty . :Woman a owl:Class . \
             :peter a owl:NamedIndividual ; :fatherOf :stewie , :meg . \
             :meg a owl:NamedIndividual , :Woman . \
             :stewie a owl:NamedIndividual ; owl:differentFrom :meg ."
                .into(),
            ":peter a [ a owl:Restriction ; owl:onProperty :fatherOf ; owl:onClass :Woman ; \
             owl:maxQualifiedCardinality \"1\"^^xsd:nonNegativeInteger ] .",
            ":Woman a owl:Class . :stewie a [ a owl:Class ; owl:complementOf :Woman ] .",
        ),
        (
            "New-Feature-DisjointDataProperties-002",
            ":hasName a owl:DatatypeProperty . :hasAddress a owl:DatatypeProperty . \
             :hasZip a owl:DatatypeProperty . \
             :a a owl:NamedIndividual ; :hasName \"Peter Griffin\" . \
             :b a owl:NamedIndividual ; :hasAddress \"Peter Griffin\" . \
             :c a owl:NamedIndividual ; :hasZip \"Peter Griffin\" ."
                .into(),
            "[] a owl:AllDisjointProperties ; owl:members (:hasName :hasAddress :hasZip) .",
            "[] a owl:AllDifferent ; owl:distinctMembers (:a :b :c) .",
        ),
        (
            "New-Feature-DisjointObjectProperties-001",
            PARENTS.into(),
            ":hasFather owl:propertyDisjointWith :hasMother .",
            ":peter owl:differentFrom :lois .",
        ),
        (
            "New-Feature-DisjointObjectProperties-002",
            PARENTS.into(),
            "[] a owl:AllDisjointProperties ; owl:members (:hasFather :hasMother :hasChild) .",
            "[] a owl:AllDifferent ; owl:distinctMembers (:peter :lois :junior) .",
        ),
        (
            "owl2-rl-rules-fp-differentFrom",
            format!("{PAIRS} :y1 owl:differentFrom :y2 ."),
            ":p a owl:FunctionalProperty .",
            ":x1 owl:differentFrom :x2 .",
        ),
        (
            "owl2-rl-rules-ifp-differentFrom",
            format!("{PAIRS} :x1 owl:differentFrom :x2 ."),
            ":p a owl:InverseFunctionalProperty .",
            ":y1 owl:differentFrom :y2 .",
        ),
        (
            "New-Feature-ReflexiveProperty-001",
            ":knows a owl:ObjectProperty . :peter a owl:NamedIndividual .".into(),
            ":knows a owl:ReflexiveProperty .",
            ":peter :knows :peter .",
        ),
        (
            "WebOnt-I5.8-008",
            ":p a owl:DatatypeProperty ; rdfs:range xsd:short .".into(),
            ":p rdfs:range xsd:unsignedInt .",
            ":p a owl:DatatypeProperty ; rdfs:range xsd:unsignedShort .",
        ),
        (
            "WebOnt-I5.8-009",
            ":p a owl:DatatypeProperty ; rdfs:range xsd:nonNegativeInteger .".into(),
            ":p rdfs:range xsd:nonPositiveInteger .",
            ":p a owl:DatatypeProperty ; rdfs:range xsd:short .",
        ),
    ];
    for (case, facts, axiom, conclusion) in &cases {
        let premise = format!("{facts} {axiom}");
        assert_eq!(check(&premise).0, ConsistencyVerdict::Consistent, "{case}");
        assert_eq!(
            entail(&premise, conclusion).0,
            EntailmentVerdict::Entailed,
            "{case}"
        );
        assert_eq!(
            entail(facts, conclusion).0,
            EntailmentVerdict::NotEntailed,
            "{case} without its axiom"
        );
    }

    // WebOnt-I5.5-005 only says that an anonymous union exists, which is no axiom.
    let (verdict, _) = entail(
        ":a a owl:Class .",
        ":a a owl:Class . [] a owl:Class ; owl:unionOf (:a) .",
    );
    assert!(verdict.is_unknown(), "{verdict:?}");
}
