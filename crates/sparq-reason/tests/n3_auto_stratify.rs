//! Automatic stratification of store-scoped negation-as-failure in ONE N3 document
//! (GH #6201, #5756).
//!
//! `log:notIncludes`, `log:collectAllIn` and `log:forAllIn` over the current store are
//! non-monotonic. Before stratification, a single fixpoint let a rule negate a predicate
//! that another rule of the same document had not derived yet, and the wrong derivation
//! persisted: an access decision failed OPEN. Each probe below derived the prohibited
//! fact on the pre-fix engine.

use sparq_core::dict::Dict;
use sparq_reason::n3::Term;
use sparq_reason::{
    reason_n3, reason_n3_query_terms, reason_n3_stratified, reason_n3_stratified_with_cycles,
    reason_n3_terms, reason_n3_terms_with_cycles, MaterializedN3Graph, N3Mode, NegationCycles,
};

const PRE: &str = "@prefix : <http://ex/> .\n\
    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
    @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n\
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";

fn ex(l: &str) -> Term {
    Term::Iri(format!("http://ex/{l}"))
}

fn t(s: &str, p: &str, o: &str) -> [Term; 3] {
    [ex(s), ex(p), ex(o)]
}

fn run(body: &str) -> (Vec<[Term; 3]>, Vec<String>) {
    let c = reason_n3_terms(&format!("{PRE}{body}"), None).expect("reason_n3_terms");
    (c.facts, c.warnings)
}

fn run_with(body: &str, cycles: NegationCycles) -> (Vec<[Term; 3]>, Vec<String>) {
    let c = reason_n3_terms_with_cycles(&format!("{PRE}{body}"), None, None, cycles)
        .expect("reason_n3_terms_with_cycles");
    (c.facts, c.warnings)
}

fn rejected(body: &str) -> String {
    match reason_n3_terms(&format!("{PRE}{body}"), None) {
        Ok(c) => panic!("expected a stratification error; got {:?}", c.facts),
        Err(e) => e,
    }
}

/// A request :r against target :g, prohibited by :p; a second request :s on :h that no
/// prohibition covers.
const ACCESS_FACTS: &str = ":r :target :g . :p :prohibits :g . :s :target :h .\n\
    { ?r :target ?g . ?p :prohibits ?g } => { ?r :prohibitedIn ?g } .\n";

/// A formula as the scope is not the store, so the rule may conclude what it finds missing
/// there. The empty formula `{}` is one too.
#[test]
fn a_formula_scope_does_not_depend_on_the_store() {
    for scope in ["{}", "true", "{ :x :y :z }"] {
        for guard in [
            format!("{scope} log:notIncludes {{ ?v :p ?w }}"),
            format!("( ?v {{ ?v :p ?w }} () ) log:collectAllIn {scope}"),
            format!("( {{ ?v :p ?w }} {{ :x :y :z }} ) log:forAllIn {scope}"),
        ] {
            let (facts, warnings) = run(&format!(":a :q :b . {{ {guard} . :a :q ?z }} => {{ :s :p ?z }} ."));
            assert!(facts.contains(&t("s", "p", "b")), "{guard}: {facts:?}");
            assert!(warnings.is_empty(), "{guard}: {warnings:?}");
        }
    }
    // Over the store the same guard needs its own conclusion to be missing.
    rejected(":a :q :b . { ?S log:notIncludes { ?v :p ?w } . :a :q ?z } => { :s :p ?z } .");
}

/// An aggregation needs a list of the right length. Another one has no value, and the rule
/// does not fire.
#[test]
fn an_aggregation_over_a_list_of_another_length_does_not_fire() {
    let all = ["?v", "{ ?v :q ?w }", "?l", "?m"];
    for (op, right) in [("collectAllIn", 3), ("forAllIn", 2)] {
        for n in 0..=4 {
            let mut args = all[..n].join(" ");
            if op == "forAllIn" {
                args = vec!["{ :a :q ?w }"; n].join(" ");
            }
            for scope in ["?S", "{ :a :q :b }"] {
                let rule = format!("{{ :a :q ?z . ( {args} ) log:{op} {scope} }} => {{ :s :p ?z }} .");
                let (facts, _) = run(&format!(":a :q :b . {rule}"));
                let fired = facts.contains(&t("s", "p", "b"));
                assert_eq!(fired, n == right, "{rule}: {facts:?}");
            }
        }
    }
}

#[test]
fn collect_all_in_empty_guard_over_a_derived_predicate_does_not_fail_open() {
    // The lws-spec access-decision.n3 guard shape (#6201 / #5756).
    let (c, w) = run(&format!(
        "{ACCESS_FACTS}\
         {{ ?r :target ?g . ( true {{ ?r :prohibitedIn ?g }} ?LP ) log:collectAllIn _:sdp .\n\
            ?LP list:length 0 . }} => {{ ?r :permittedBy ?g }} ."
    ));
    assert!(
        c.contains(&t("r", "prohibitedIn", "g")),
        "prohibition derived; got {c:?}"
    );
    assert!(
        !c.contains(&t("r", "permittedBy", "g")),
        "prohibited request permitted: {c:?}"
    );
    assert!(
        c.contains(&t("s", "permittedBy", "h")),
        "unprohibited request permitted: {c:?}"
    );
    assert!(w.is_empty(), "stratifiable document must not warn: {w:?}");
}

#[test]
fn not_includes_guard_over_a_derived_predicate_does_not_fail_open() {
    let (c, w) = run(&format!(
        "{ACCESS_FACTS}\
         {{ ?r :target ?g . ?scope log:notIncludes {{ ?r :prohibitedIn ?g }} }}\n\
           => {{ ?r :allowedBy ?g }} ."
    ));
    assert!(c.contains(&t("r", "prohibitedIn", "g")));
    assert!(
        !c.contains(&t("r", "allowedBy", "g")),
        "prohibited request allowed: {c:?}"
    );
    assert!(
        c.contains(&t("s", "allowedBy", "h")),
        "unprohibited request allowed: {c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn for_all_in_over_a_derived_predicate_is_not_vacuously_true() {
    // Every flagged item must be approved; :x gets flagged by a rule and is never
    // approved, so the vacuous round-0 answer ("no flagged items yet") must not stick.
    let (c, _) = run(":x :risk :high .\n\
         { ?i :risk :high } => { ?i a :Flagged } .\n\
         { ( { ?i a :Flagged } { ?i a :Approved } ) log:forAllIn ?s } => { :batch :ok true } .");
    let rdf_type = Term::Iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type".into());
    assert!(c.contains(&[ex("x"), rdf_type, ex("Flagged")]), "{c:?}");
    assert!(
        !c.iter().any(|f| f[0] == ex("batch")),
        "unapproved flagged item passed the forAllIn gate: {c:?}"
    );
}

#[test]
fn multi_stratum_chain() {
    // Three strata: :flagged (positive) < :clean (negates :flagged) < :suspect (negates
    // :clean), plus a positive join in the top stratum over both lower strata.
    let (c, w) = run(":x :item true . :y :item true . :x :flag true .\n\
         { ?i :flag true } => { ?i :flagged true } .\n\
         { ?i :item true . ?s log:notIncludes { ?i :flagged true } } => { ?i :clean true } .\n\
         { ?i :item true . ?s log:notIncludes { ?i :clean true } } => { ?i :suspect true } .\n\
         { ?a :suspect true . ?b :clean true } => { ?a :contrast ?b } .");
    let yes = Term::Lit(
        "true".into(),
        "http://www.w3.org/2001/XMLSchema#boolean".into(),
        None,
    );
    let a = |s: &str, p: &str| [ex(s), ex(p), yes.clone()];
    assert!(c.contains(&a("x", "flagged")), "{c:?}");
    assert!(c.contains(&a("y", "clean")), "{c:?}");
    assert!(
        !c.contains(&a("x", "clean")),
        "x is flagged, never clean: {c:?}"
    );
    assert!(c.contains(&a("x", "suspect")), "{c:?}");
    assert!(
        !c.contains(&a("y", "suspect")),
        "y is clean, never suspect: {c:?}"
    );
    assert!(c.contains(&t("x", "contrast", "y")));
    assert_eq!(
        c.iter().filter(|f| f[1] == ex("contrast")).count(),
        1,
        "{c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn negation_over_one_class_of_rdf_type_is_stratified_by_class() {
    // `rdf:type` with a constant class is keyed by its class: `?i a :Clean` negating
    // `?i a :Flagged` is two strata, not a cycle.
    let (c, w) = run(":x a :Item . :x :flag true . :y a :Item .\n\
         { ?i :flag true } => { ?i a :Flagged } .\n\
         { ?i a :Item . ?s log:notIncludes { ?i a :Flagged } } => { ?i a :Clean } .");
    assert!(w.is_empty(), "{w:?}");
    let rdf_type = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let typed = |s: &str, class: &str| [ex(s), Term::Iri(rdf_type.into()), ex(class)];
    assert!(c.contains(&typed("x", "Flagged")));
    assert!(
        !c.contains(&typed("x", "Clean")),
        "flagged item must not be clean"
    );
    assert!(c.contains(&typed("y", "Clean")));
    // The same rule as the second of two explicit strata (the documented workaround for
    // shapes the per-class analysis cannot separate) is accepted too.
    let s1 = format!(
        "{PRE}:x a :Item . :x :flag true . :y a :Item .\n\
         {{ ?i :flag true }} => {{ ?i a :Flagged }} ."
    );
    let s2 = format!(
        "{PRE}{{ ?i a :Item . ?s log:notIncludes {{ ?i a :Flagged }} }} => {{ ?i a :Clean }} ."
    );
    assert!(reason_n3_stratified(&mut Dict::new(), &[&s1, &s2]).is_ok());
}

#[test]
fn rdf_type_with_a_variable_class_still_conflicts_with_every_class() {
    // A conclusion `?i a ?c` may derive any class, including the negated one: a cycle.
    let e = rejected(
        ":x a :Item . :x :cls :Flagged .\n\
         { ?i a :Item . ?i :cls ?c . ?s log:notIncludes { ?i a :Flagged } } => { ?i a ?c } .",
    );
    assert!(e.contains("cycle"), "{e}");
    // A negation over `?i a ?c` reads every class, including one a rule derives: a cycle.
    let e = rejected(
        ":x a :Item .\n\
         { ?i a :Item . ?s log:notIncludes { ?i a ?c } } => { ?i a :Clean } .",
    );
    assert!(e.contains("cycle"), "{e}");
}

/// :r negates :q, and :q is derived from :r: a cycle through negation.
const CYCLE: &str = ":a :p :b .\n\
    { :a :p :b . ?s log:notIncludes { :a :q :b } } => { :a :r :b } .\n\
    { :a :r :b } => { :a :q :b } .";

#[test]
fn negation_cycle_is_rejected_by_default_everywhere() {
    let e = rejected(CYCLE);
    assert!(e.contains("<http://ex/q>") && e.contains("cycle"), "{e}");
    let src = format!("{PRE}{CYCLE}");
    assert!(reason_n3(&mut Dict::new(), &src).is_err());
    assert!(sparq_reason::reason_n3_proof(&mut Dict::new(), &src).is_err());
    assert!(sparq_reason::reason_n3_pass_all(&src, sparq_reason::RuleVars::N3).is_err());
    assert!(reason_n3_stratified(&mut Dict::new(), &[&src]).is_err());
    let q = format!("{PRE}{{ ?x :r ?y }} => {{ ?x :r ?y }} .");
    assert!(reason_n3_query_terms(&src, &q).is_err());
    let rules = format!(
        "{PRE}{{ :a :p :b . ?s log:notIncludes {{ :a :q :b }} }} => {{ :a :r :b }} .\n\
         {{ :a :r :b }} => {{ :a :q :b }} ."
    );
    assert!(MaterializedN3Graph::new(&rules, &[t("a", "p", "b")]).is_err());
}

#[test]
fn negation_cycle_opt_ins_report_the_cycle() {
    // Legacy single-pass keeps the pre-stratification result.
    let (c, w) = run_with(CYCLE, NegationCycles::SinglePass);
    assert!(
        c.contains(&t("a", "r", "b")) && c.contains(&t("a", "q", "b")),
        "{c:?}"
    );
    assert_eq!(w.len(), 1, "{w:?}");
    // Fail-closed derives nothing from the cyclic rules.
    let (c, w) = run_with(CYCLE, NegationCycles::FailClosed);
    assert!(
        !c.contains(&t("a", "r", "b")) && !c.contains(&t("a", "q", "b")),
        "{c:?}"
    );
    assert_eq!(w.len(), 1, "{w:?}");
}

#[test]
fn an_unrelated_cycle_does_not_unstratify_the_rest() {
    // A self-negating rule elsewhere in the document must not pull the access rules back
    // into one stratum.
    let body = format!(
        "{ACCESS_FACTS}\
         {{ ?r :target ?g . ?scope log:notIncludes {{ ?r :prohibitedIn ?g }} }}\n\
           => {{ ?r :allowedBy ?g }} .\n\
         {{ ?s log:notIncludes {{ :x :cycle true }} }} => {{ :x :cycle true }} ."
    );
    assert!(rejected(&body).contains("cycle"));
    let yes = Term::Lit(
        "true".into(),
        "http://www.w3.org/2001/XMLSchema#boolean".into(),
        None,
    );
    for mode in [NegationCycles::FailClosed, NegationCycles::SinglePass] {
        let (c, w) = run_with(&body, mode);
        assert!(
            !c.contains(&t("r", "allowedBy", "g")),
            "{mode:?}: prohibited request allowed"
        );
        assert!(c.contains(&t("s", "allowedBy", "h")), "{mode:?}: {c:?}");
        assert_eq!(w.len(), 1, "{w:?}");
        let cyc = c.contains(&[ex("x"), ex("cycle"), yes.clone()]);
        assert_eq!(cyc, mode == NegationCycles::SinglePass, "{mode:?}: {c:?}");
    }
}

#[test]
fn aggregation_clause_supplied_through_a_variable_fails_closed() {
    // The clause formula is a rule-produced value the analysis cannot pin to predicates:
    // it counts as negating every predicate, including the rule's own conclusion, so the
    // document is rejected rather than risk a premature permit.
    let body = ":r :target :g .\n\
         { :r :target :g } => { :policy :clause { :r :prohibitedIn :g } . :r :pending :g . } .\n\
         { ?r :pending ?g } => { ?r :prohibitedIn ?g } .\n\
         { :policy :clause ?C . ( true ?C ?L ) log:collectAllIn _:s . ?L list:length 0 . }\n\
           => { :r :permittedBy :g } .";
    assert!(rejected(body).contains("cycle"));
    let (c, w) = run_with(body, NegationCycles::FailClosed);
    assert!(
        !c.contains(&t("r", "permittedBy", "g")),
        "permit despite prohibition: {c:?}"
    );
    assert_eq!(w.len(), 1, "{w:?}");
}

#[test]
fn for_all_in_clause_supplied_through_a_variable_fails_closed() {
    let body = ":x :risk :high . :gate :when { ?i :flagged true } .\n\
         { ?i :risk :high } => { ?i :flagged true } .\n\
         { :gate :when ?A . ( ?A { ?i :approved true } ) log:forAllIn ?s } => { :batch :ok true } .";
    assert!(rejected(body).contains("cycle"));
    let (c, _) = run_with(body, NegationCycles::FailClosed);
    assert!(
        !c.iter().any(|f| f[0] == ex("batch")),
        "vacuous forAllIn: {c:?}"
    );
}

#[test]
fn list_builtin_over_a_derived_list_is_tracked() {
    let (c, w) = run(":seed :p :v .\n\
         { :seed :p :v } => { :h rdf:first :blocked . :h rdf:rest rdf:nil . } .\n\
         { :seed :p :v . ?scope log:notIncludes { :h list:member :blocked } . }\n\
           => { :r :permittedBy :g } .");
    assert!(
        !c.contains(&t("r", "permittedBy", "g")),
        "permit despite membership: {c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn variable_predicate_bound_through_a_virtual_list_is_unknown() {
    // ?p comes from first-class list access, not a stored triple: the conclusion's
    // predicate is unknown, so it may be :blocked and the negating rule waits for it.
    let (c, w) = run(":r :target :g .\n\
         { :r :target :g . (:blocked) rdf:first ?p } => { :r ?p :g } .\n\
         { :r :target :g . ?s log:notIncludes { :r :blocked :g } } => { :r :permittedBy :g } .");
    assert!(c.contains(&t("r", "blocked", "g")), "{c:?}");
    assert!(
        !c.contains(&t("r", "permittedBy", "g")),
        "permit despite :blocked: {c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn variable_predicate_conclusion_on_a_negation_cycle_is_rejected() {
    // A conclusion with a variable predicate may derive anything, including the predicate
    // its own premise negates.
    let body = ":Read :allowPred :read . :pol :allow :Read . :pol :appliesTo :doc .\n\
         { ?pol :allow ?m . ?m :allowPred ?pred . ?pol :appliesTo ?d .\n\
           ?s log:notIncludes { ?pol :noneOf ?x } } => { :alice ?pred ?d } .";
    let e = rejected(body);
    assert!(
        e.contains("cycle") && e.contains("variable predicate"),
        "{e}"
    );
}

#[test]
fn swap_namespace_predicate_that_is_not_a_builtin_is_ordinary() {
    // log:blocked is no builtin: it is a stored predicate like any other.
    let (c, w) = run(":r :target :g .\n\
         { :r :target :g } => { :r log:blocked :g } .\n\
         { :r :target :g . ?s log:notIncludes { :r log:blocked :g } } => { :r :permittedBy :g } .");
    assert!(
        !c.contains(&t("r", "permittedBy", "g")),
        "permit despite log:blocked: {c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn negation_cycle_in_a_nested_closure_fails_the_run() {
    // The nested document's rule negates its own conclusion. Suppressing it would leave
    // ?C without the prohibition and the outer negation would grant; the run must fail.
    let body = ":r :target :g .\n\
         { { { ?s log:notIncludes { :r :blocked :g } } => { :r :blocked :g } . }\n\
             log:conclusion ?C .\n\
           ?C log:notIncludes { :r :blocked :g } } => { :r :permittedBy :g } .";
    let e = rejected(body);
    assert!(e.contains("nested closure") && e.contains("cycle"), "{e}");
    // An explicit fail-closed run cannot fail closed through a nested closure: still an
    // error.
    let src = format!("{PRE}{body}");
    assert!(reason_n3_terms_with_cycles(&src, None, None, NegationCycles::FailClosed).is_err());
}

#[test]
fn negating_only_base_facts_is_one_stratum_and_unchanged() {
    let (c, w) = run(":a :p :b . :c :p :d . :c :blocked true .\n\
         { ?x :p ?y . ?s log:notIncludes { ?x :blocked true } } => { ?x :ok ?y } .");
    assert!(c.contains(&t("a", "ok", "b")));
    assert!(
        !c.iter().any(|f| f[0] == ex("c") && f[1] == ex("ok")),
        "{c:?}"
    );
    assert!(w.is_empty());
}

#[test]
fn formula_literal_scope_adds_no_dependency() {
    // A `{ … }` scope is local: negating :q inside it does not depend on the store, so
    // :q being derived elsewhere (even on a cycle) neither stratifies nor warns.
    let (c, w) = run(":a :p :b .\n\
         { :a :p :b . { :a :z :b } log:notIncludes { :a :q :b } } => { :a :r :b } .\n\
         { :a :r :b } => { :a :q :b } .");
    assert!(
        c.contains(&t("a", "r", "b")) && c.contains(&t("a", "q", "b")),
        "{c:?}"
    );
    assert!(w.is_empty(), "{w:?}");
}

#[test]
fn query_entry_point_sees_the_stratified_closure() {
    let data = format!(
        "{PRE}{ACCESS_FACTS}\
         {{ ?r :target ?g . ?scope log:notIncludes {{ ?r :prohibitedIn ?g }} }}\n\
           => {{ ?r :allowedBy ?g }} ."
    );
    let q = format!("{PRE}{{ ?r :allowedBy ?g }} => {{ ?r :allowedBy ?g }} .");
    let ans = reason_n3_query_terms(&data, &q).expect("query");
    assert_eq!(ans, vec![t("s", "allowedBy", "h")]);
}

#[test]
fn incremental_n3_maintains_a_negation_over_a_derived_predicate() {
    let rules = format!(
        "{PRE}{{ ?r :target ?g . ?p :prohibits ?g }} => {{ ?r :prohibitedIn ?g }} .\n\
         {{ ?r :target ?g . ?scope log:notIncludes {{ ?r :prohibitedIn ?g }} }}\n\
           => {{ ?r :allowedBy ?g }} ."
    );
    let base = [
        t("r", "target", "g"),
        t("p", "prohibits", "g"),
        t("s", "target", "h"),
    ];
    let mut g = MaterializedN3Graph::new(&rules, &base).expect("rules parse");
    assert_eq!(g.mode(), N3Mode::Counting);
    assert!(!g.contains(&t("r", "allowedBy", "g")));
    assert!(g.contains(&t("s", "allowedBy", "h")));
    g.insert(&[t("p", "prohibits", "h")]);
    assert!(!g.contains(&t("s", "allowedBy", "h")));
    assert!(g.contains(&t("s", "prohibitedIn", "h")));
    g.delete(&[t("p", "prohibits", "h")]);
    assert!(g.contains(&t("s", "allowedBy", "h")));
    assert!(!g.contains(&t("s", "prohibitedIn", "h")));
    assert_eq!(g.full_rebuilds(), 0);
}

/// A self-negating backward rule supplied by the QUERY document (not the data document)
/// must be refused like one in the data: the evaluated rule set is data plus query.
#[test]
fn query_supplied_backward_negation_cycle_is_rejected_at_both_query_entry_points() {
    let query = format!(
        "{PRE}{{ :r :blocked :g }} <= {{ ?s log:notIncludes {{ :r :blocked :g }} }} .\n\
         {{ ?s log:notIncludes {{ :r :blocked :g }} }} => {{ :r :permittedBy :g }} ."
    );
    let e = reason_n3_query_terms(PRE, &query).expect_err("query-supplied cycle refused");
    assert!(
        e.contains("cycle") && e.contains("<http://ex/blocked>"),
        "{e}"
    );
    assert!(sparq_reason::reason_n3_query(&mut Dict::new(), PRE, &query).is_err());
    // The same backward rule split across the two documents is refused too.
    let data =
        format!("{PRE}{{ :r :blocked :g }} <= {{ ?s log:notIncludes {{ :r :blocked :g }} }} .");
    let q = format!("{PRE}{{ :r :blocked :g }} => {{ :r :seen :g }} .");
    assert!(reason_n3_query_terms(&data, &q).is_err());
}

/// A query rule's conclusions are projected, never added to the store, so a query that
/// concludes a predicate the data negates is no cycle.
#[test]
fn query_conclusions_do_not_feed_back_into_the_analysis() {
    let data = format!(
        "{PRE}:a :p :b .\n{{ :a :p :b . ?s log:notIncludes {{ :a :q :b }} }} => {{ :a :r :b }} ."
    );
    let q = format!("{PRE}{{ :a :r :b }} => {{ :a :q :b }} .");
    let out = reason_n3_query_terms(&data, &q).expect("no cycle through a projection");
    assert_eq!(out, vec![t("a", "q", "b")]);
}

/// A chain of 65 backward rules `{ :a :pN :b } <= { :a :p(N+1) :b }` over the fact
/// `:a :p65 :b`: proving `:a :p0 :b` needs one more rule application than the backward
/// search depth allows.
fn deep_chain() -> String {
    let mut s = String::from(":a :p65 :b .\n");
    for n in 0..65 {
        s.push_str(&format!("{{ :a :p{n} :b }} <= {{ :a :p{} :b }} .\n", n + 1));
    }
    s
}

/// A negation over the truncated proof must not read the cut as absence.
#[test]
fn truncated_backward_proof_cannot_authorize_through_negation() {
    let body = format!(
        "{}{{ ?s log:notIncludes {{ :a :p0 :b }} }} => {{ :r :permittedBy :g }} .",
        deep_chain()
    );
    let e = rejected(&body);
    assert!(e.contains("depth limit"), "{e}");
    // The query entry points, with the chain in the data and the negation in the query.
    let data = format!("{PRE}{}", deep_chain());
    let q = format!("{PRE}{{ ?s log:notIncludes {{ :a :p0 :b }} }} => {{ :r :permittedBy :g }} .");
    let e = reason_n3_query_terms(&data, &q).expect_err("query refuses");
    assert!(e.contains("depth limit"), "{e}");
    assert!(sparq_reason::reason_n3_query(&mut Dict::new(), &data, &q).is_err());
    // The explicit opt-in keeps the legacy (incomplete) answer.
    let (c, _) = run_with(&body, NegationCycles::SinglePass);
    assert!(c.contains(&t("r", "permittedBy", "g")));
}

/// A valid N3 document nested deeper (4100 lists) than the parser accepts.
fn deep_document() -> String {
    format!(
        "<http://ex/a> <http://ex/b> {}{} .",
        "(".repeat(4100),
        ")".repeat(4100)
    )
}

/// `log:semantics` over a resolved document the parser stops on, and over a document
/// the resolver cannot supply: both cut the run, so the negation is refused.
#[test]
fn log_semantics_cuts_refuse_negation() {
    on_small_stack(log_semantics_cuts_refuse_negation_body);
}

fn log_semantics_cuts_refuse_negation_body() {
    let rules = "{ <http://ex/doc> log:semantics ?f . ?f log:includes { :a :b :c } } => { :a :proved :b } .\n\
                 { ?s log:notIncludes { :a :proved :b } } => { :r :permittedBy :g } .";
    let src = format!("{PRE}{rules}");
    let deep = deep_document();
    let deep_resolver = move |iri: &str| (iri == "http://ex/doc").then(|| deep.clone());
    let none_resolver = |_: &str| None;
    let resolvers: [(&str, &sparq_reason::n3::Resolver); 2] = [
        ("deep document", &deep_resolver),
        ("unresolvable document", &none_resolver),
    ];
    for (what, r) in resolvers {
        for cycles in [NegationCycles::Reject, NegationCycles::FailClosed] {
            match reason_n3_terms_with_cycles(&src, None, Some(r), cycles) {
                Err(e) => assert!(e.contains("incomplete"), "{what}: {e}"),
                Ok(c) => panic!("{what}: accepted: {:?}", c.facts),
            }
        }
        assert!(
            sparq_reason::n3::reason_n3_terms_with_resolver(&src, None, Some(r)).is_err(),
            "{what}"
        );
    }
    // A resolvable, parsable document is no cut.
    let ok = |iri: &str| {
        (iri == "http://ex/doc").then(|| "<http://ex/a> <http://ex/b> <http://ex/c> .".to_string())
    };
    let c =
        sparq_reason::n3::reason_n3_terms_with_resolver(&src, None, Some(&ok)).expect("complete");
    assert!(!c.facts.contains(&t("r", "permittedBy", "g")));
}

/// A regex the regex engine refuses: 251 nested capture groups, past its nesting limit.
fn deep_regex() -> String {
    format!("{}a{}", "(".repeat(251), ")".repeat(251))
}

/// The ways a search can be cut short, each as (what, facts and rules, trigger rule).
/// The trigger rule's premise runs into the cut and would derive `:a :proved :b`.
fn truncation_sources() -> Vec<(&'static str, String, String)> {
    vec![
        (
            "backward depth limit",
            deep_chain(),
            "{ :a :p0 :b } => { :a :proved :b } .\n".to_string(),
        ),
        (
            "parser nesting limit in log:parsedAsN3",
            String::new(),
            format!(
                "{{ \"{}\" log:parsedAsN3 ?f }} => {{ :a :proved :b }} .\n",
                deep_document()
            ),
        ),
        (
            "log:semantics with no resolver",
            String::new(),
            "{ <http://ex/doc> log:semantics ?f } => { :a :proved :b } .\n".to_string(),
        ),
        (
            "exact arithmetic past i128",
            String::new(),
            format!(
                "{{ ({} 1) math:sum ?x }} => {{ :a :proved :b }} .\n",
                i128::MAX
            ),
        ),
        (
            "a numeral past i128 in string:format %f",
            String::new(),
            format!(
                "{{ (\"%f\" {}0) string:format ?v }} => {{ :a :proved :b }} .\n",
                i128::MAX
            ),
        ),
        (
            "a fraction in reverse time:inSeconds",
            String::new(),
            "{ ?d time:inSeconds 1.5 } => { :a :proved :b } .\n".to_string(),
        ),
        (
            "a fractional second dropped by time:inSeconds",
            String::new(),
            "{ \"1970-01-01T00:00:01.5Z\" time:inSeconds ?s } => { :a :proved :b } .\n".to_string(),
        ),
        (
            "regex limit in string:scrape",
            String::new(),
            format!(
                "{{ (\"a\" \"{}\") string:scrape ?v }} => {{ :a :proved :b }} .\n",
                deep_regex()
            ),
        ),
        (
            "regex limit in string:matches",
            String::new(),
            format!(
                "{{ \"a\" string:matches \"{}\" }} => {{ :a :proved :b }} .\n",
                deep_regex()
            ),
        ),
        (
            "regex limit in string:notMatches",
            String::new(),
            format!(
                "{{ \"a\" string:notMatches \"{}\" }} => {{ :a :proved :b }} .\n",
                deep_regex()
            ),
        ),
    ]
}

/// Every negation and aggregation builtin, through every entry point, over an input
/// whose evaluation was cut short by every kind of cut: each is refused (an error,
/// never an answer that read the cut as absence).
/// Run `f` on a 2 MiB thread, the smallest stack the parser supports: a document past
/// its nesting limit is a cut there, not a stack overflow (#6732).
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
}

#[test]
fn every_negation_and_aggregation_refuses_a_truncated_input_at_every_entry_point() {
    on_small_stack(every_negation_and_aggregation_refuses_a_truncated_input);
}

fn every_negation_and_aggregation_refuses_a_truncated_input() {
    let pre = format!(
        "{PRE}@prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
         @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
         @prefix time: <http://www.w3.org/2000/10/swap/time#> .\n"
    );
    let probes: [(&str, &str); 6] = [
        (
            "notIncludes, store scope",
            "?s log:notIncludes { :a :proved :b }",
        ),
        (
            "notIncludes, formula scope",
            "{ :c :d :e } log:notIncludes { :a :p0 :b }",
        ),
        (
            "notIncludes, empty formula scope",
            "{} log:notIncludes { :a :p0 :b }",
        ),
        (
            "collectAllIn, store scope",
            "( ?x { :a :proved ?x } ?l ) log:collectAllIn ?s",
        ),
        (
            "forAllIn, store scope",
            "( { :a :proved ?x } { :a :never ?x } ) log:forAllIn ?s",
        ),
        (
            "collectAllIn, formula scope",
            "( ?x { :c :d ?x } ?l ) log:collectAllIn { :c :d :e }",
        ),
    ];
    let refused = |r: Result<(), String>, what: &str| match r {
        Err(e) => assert!(e.contains("incomplete"), "{what}: {e}"),
        Ok(()) => panic!("{what}: accepted a truncated input"),
    };
    for (cut, base, trigger) in truncation_sources() {
        for (probe_name, probe) in probes {
            let what = |entry: &str| format!("{cut} / {probe_name} / {entry}");
            let body = format!("{base}{trigger}{{ {probe} }} => {{ :r :permittedBy :g }} .");
            let src = format!("{pre}{body}");
            refused(
                reason_n3(&mut Dict::new(), &src).map(drop),
                &what("reason_n3"),
            );
            refused(
                reason_n3_terms(&src, None).map(drop),
                &what("reason_n3_terms"),
            );
            for cycles in [NegationCycles::Reject, NegationCycles::FailClosed] {
                refused(
                    reason_n3_terms_with_cycles(&src, None, None, cycles).map(drop),
                    &what("reason_n3_terms_with_cycles"),
                );
            }
            refused(
                sparq_reason::reason_n3_proof(&mut Dict::new(), &src).map(drop),
                &what("proof"),
            );
            refused(
                sparq_reason::reason_n3_pass_all(&src, sparq_reason::RuleVars::N3).map(drop),
                &what("pass_all"),
            );
            refused(
                reason_n3_stratified(&mut Dict::new(), &[&src]).map(drop),
                &what("stratified"),
            );
            // Explicit strata: the cut happens in the first document (which has no
            // negation and succeeds alone); the second document negates.
            let first = format!("{pre}{base}{trigger}");
            let second = format!("{pre}{{ {probe} }} => {{ :r :permittedBy :g }} .");
            refused(
                reason_n3_stratified(&mut Dict::new(), &[&first, &second]).map(drop),
                &what("stratified across documents"),
            );
            // Query: the cut is in the data closure, the probe in the query premise.
            let q = format!("{pre}{{ {probe} }} => {{ :r :permittedBy :g }} .");
            refused(
                reason_n3_query_terms(&first, &q).map(drop),
                &what("query_terms"),
            );
            refused(
                sparq_reason::reason_n3_query(&mut Dict::new(), &first, &q).map(drop),
                &what("query"),
            );
            // Nested closure: the whole document inside log:conclusion.
            let nested = format!(
                "{pre}{{ {{ {body} }} log:conclusion ?c . ?c log:notIncludes {{ :r :x :y }} }} => {{ :r :ok :g }} ."
            );
            refused(
                reason_n3_terms(&nested, None).map(drop),
                &what("nested log:conclusion"),
            );
            // Incremental: the fallback runs the checked engine; construction refuses.
            refused(
                MaterializedN3Graph::new(&src, &[]).map(drop),
                &what("MaterializedN3Graph"),
            );
            // Compiled: backward rules, regex filters and aggregation are outside the
            // subset, and a scrape regex that cannot be compiled refuses the rule set.
            #[cfg(feature = "compiled-rules")]
            assert!(
                sparq_reason::n3::compiled::compile(&src).is_err(),
                "{}",
                what("compiled")
            );
        }
    }
}

/// Programs whose prohibition is derivable only through a store read the semi-naive
/// schedule could miss, or through arithmetic at the edge of the exact tower. Each derives
/// `:r :blocked :g`, so the next stratum's negation must grant no permit. `(name, data,
/// rule deriving the prohibition)`.
fn completeness_cases() -> Vec<(&'static str, &'static str, String)> {
    vec![
        (
            // A list consumer with no join atom must see a list derived later in its
            // stratum.
            "list derived later in the stratum",
            ":seed :p :v .\n{ :seed :p :v } => { :h rdf:first :blocked ; rdf:rest rdf:nil } .\n",
            "{ :h list:member :blocked } => { :r :blocked :g } .\n".to_string(),
        ),
        (
            // A virtual list join: the first atom computes over a list term, and the
            // variable-subject second atom matches that list term, not a stored triple.
            "virtual list join",
            "",
            "{ ((:blocked)) rdf:first ?l . ?l rdf:first :blocked } => { :r :blocked :g } .\n"
                .to_string(),
        ),
        (
            // An epoch second count past 2^53, both directions: exact, never an f64
            // image (which would read 9467023432780801 as ...800).
            "epoch seconds past 2^53",
            "",
            "{ \"300000000-01-01T00:00:01Z\" time:inSeconds 9467023432780801 .\n\
               ?d time:inSeconds 9467023432780801 .\n\
               ?d string:startsWith \"300000000-01-01T00:00:01\" } => { :r :blocked :g } .\n"
                .to_string(),
        ),
        (
            // i128::MIN % -1 is exactly 0.
            "remainder of i128::MIN by -1",
            "",
            format!(
                "{{ ({} -1) math:remainder 0 }} => {{ :r :blocked :g }} .\n",
                i128::MIN
            ),
        ),
    ]
}

/// Every completeness case, through every entry point: the prohibition is derived and no
/// permit is granted.
#[test]
fn derivable_prohibitions_are_seen_at_every_entry_point() {
    let pre = format!(
        "{PRE}@prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
         @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
         @prefix time: <http://www.w3.org/2000/10/swap/time#> .\n"
    );
    let negation = "{ ?s log:notIncludes { :r :blocked :g } } => { :r :permittedBy :g } .";
    let permit = t("r", "permittedBy", "g");
    let permit_iri = |d: &Dict, id| d.term(id).to_string().contains("permittedBy");
    for (name, data, rule) in completeness_cases() {
        let src = format!("{pre}{data}{rule}{negation}");
        let c = reason_n3_terms(&src, None).expect(name);
        assert!(
            c.facts.contains(&t("r", "blocked", "g")),
            "{name}: {:?}",
            c.facts
        );
        assert!(!c.facts.contains(&permit), "{name}: permit granted");
        let mut d = Dict::new();
        let ids = reason_n3(&mut d, &src).expect(name);
        assert!(
            !ids.iter().any(|t| permit_iri(&d, t[1])),
            "{name}: reason_n3"
        );
        let mut d = Dict::new();
        let ids = sparq_reason::reason_n3_proof(&mut d, &src).expect(name).0;
        assert!(!ids.iter().any(|t| permit_iri(&d, t[1])), "{name}: proof");
        let pass = sparq_reason::reason_n3_pass_all(&src, sparq_reason::RuleVars::N3).expect(name);
        // The closure statements (the echoed rules mention the permit in their conclusion).
        let permit_line = "<http://ex/r> <http://ex/permittedBy> <http://ex/g> .";
        assert!(
            !pass.lines().any(|l| l.trim() == permit_line),
            "{name}: {pass}"
        );
        let mut d = Dict::new();
        let st = reason_n3_stratified(&mut d, &[&src]).expect(name);
        assert!(
            !st.facts.iter().any(|t| permit_iri(&d, t[1])),
            "{name}: stratified"
        );
        // Explicit strata: the prohibition in the first document, the negation in the
        // second.
        let first = format!("{pre}{data}{rule}");
        let second = format!("{pre}{negation}");
        let mut d = Dict::new();
        let st = reason_n3_stratified(&mut d, &[&first, &second]).expect(name);
        assert!(
            !st.facts.iter().any(|t| permit_iri(&d, t[1])),
            "{name}: across documents"
        );
        let q = format!("{pre}{{ ?s log:notIncludes {{ :r :blocked :g }} }} => {{ :r :ok :g }} .");
        assert!(
            reason_n3_query_terms(&first, &q).expect(name).is_empty(),
            "{name}: query"
        );
        let g = MaterializedN3Graph::new(&src, &[]).expect(name);
        assert!(!g.closure().contains(&permit), "{name}: incremental");
        // Compiled: either outside its subset (refused) or the same answer.
        #[cfg(feature = "compiled-rules")]
        if let Ok(rs) = sparq_reason::n3::compiled::compile(&src) {
            let mut d = Dict::new();
            let facts = sparq_reason::n3::compiled::intern_facts(&mut d, &src).expect(name);
            let out = sparq_reason::n3::compiled::eval(&mut d, &facts, &rs).expect(name);
            assert!(
                !out.iter().any(|t| permit_iri(&d, t[1])),
                "{name}: compiled"
            );
        }
    }
}

/// Codex round 9: under `NegationCycles::FailClosed` a document whose self-negating rule
/// is skipped carries an incomplete closure. A later document's negation must not read
/// the skipped prohibition as absent, at any entry point that runs more than one
/// document.
const SKIPPED_PROHIBITION: &str =
    "{ ?s log:notIncludes { :r :blocked :g } } => { :r :blocked :g } .";

#[test]
fn a_fail_closed_skip_taints_every_later_document() {
    let first = format!("{PRE}:r :target :g .\n{SKIPPED_PROHIBITION}");
    let probes = [
        "?s log:notIncludes { :r :blocked :g }",
        "( ?x { :r :blocked ?x } () ) log:collectAllIn ?s",
        "( { :r :target ?x } { :r :blocked ?x } ) log:forAllIn ?s",
    ];
    let incomplete = |r: Result<sparq_reason::StratifiedN3Closure, String>, what: &str| match r {
        Err(e) => assert!(
            e.contains("incomplete") && e.contains("FailClosed"),
            "{what}: {e}"
        ),
        Ok(c) => panic!(
            "{what}: a later negation read the skipped rules as absent: {:?}",
            c.facts
        ),
    };
    for probe in probes {
        let second = format!("{PRE}{{ {probe} }} => {{ :r :allowed :g }} .");
        // Explicit strata, fail closed: the second document's gate refuses.
        incomplete(
            reason_n3_stratified_with_cycles(
                &mut Dict::new(),
                &[&first, &second],
                NegationCycles::FailClosed,
            ),
            probe,
        );
        // The taint survives a negation-free document in between.
        let middle = format!("{PRE}{{ :r :target ?g }} => {{ :r :seen ?g }} .");
        incomplete(
            reason_n3_stratified_with_cycles(
                &mut Dict::new(),
                &[&first, &middle, &second],
                NegationCycles::FailClosed,
            ),
            probe,
        );
        // The default pipeline rejects the first document outright.
        let e = reason_n3_stratified(&mut Dict::new(), &[&first, &second])
            .err()
            .expect("stratified rejects the cycle");
        assert!(e.contains("cycle"), "{e}");
        // Query: the data closure and the query premise are the two documents.
        let q = format!("{PRE}{{ {probe} }} => {{ :r :allowed :g }} .");
        assert!(
            reason_n3_query_terms(&first, &q).is_err(),
            "query_terms: {probe}"
        );
        assert!(
            sparq_reason::reason_n3_query(&mut Dict::new(), &first, &q).is_err(),
            "query: {probe}"
        );
        // Nested closure: the first document inside log:conclusion, fail closed.
        let nested = format!(
            "{PRE}:r :target :g .\n\
             {{ {{ {SKIPPED_PROHIBITION} }} log:conclusion ?c . ?c log:notIncludes {{ :r :blocked :g }} }}\n\
               => {{ :r :allowed :g }} ."
        );
        assert!(
            reason_n3_terms_with_cycles(&nested, None, None, NegationCycles::FailClosed).is_err(),
            "nested"
        );
        // Rules plus base data (incremental), and the compiled engine: one rule set,
        // which refuses the cycle.
        let both = format!("{PRE}{SKIPPED_PROHIBITION}\n{{ {probe} }} => {{ :r :allowed :g }} .");
        assert!(
            MaterializedN3Graph::new(&both, &[t("r", "target", "g")]).is_err(),
            "incremental: {probe}"
        );
        #[cfg(feature = "compiled-rules")]
        assert!(
            sparq_reason::n3::compiled::compile(&both).is_err(),
            "compiled: {probe}"
        );
    }
    // With no later negation the pipeline succeeds and reports the skip.
    let plain = format!("{PRE}{{ :r :target ?g }} => {{ :r :seen ?g }} .");
    let c = reason_n3_stratified_with_cycles(
        &mut Dict::new(),
        &[&first, &plain],
        NegationCycles::FailClosed,
    )
    .expect("no later negation");
    assert!(
        c.warnings.len() == 1 && c.warnings[0].starts_with("stratum 0: "),
        "{:?}",
        c.warnings
    );
}

/// The math: comparisons follow XPath numeric promotion by datatype (GH #6745): two
/// integers past 2^53 compare exactly, while a double operand promotes the integer to
/// `xsd:double`, where the two share an image and compare equal.
#[test]
fn math_comparisons_promote_by_datatype() {
    let (c, _) = run("@prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
         { 9007199254740993 math:equalTo 9007199254740992 } => { :a :int :eq } .\n\
         { \"9007199254740993\"^^xsd:double math:equalTo 9007199254740992 } => { :a :dbl :eq } .\n\
         { 9007199254740993 math:greaterThan 9007199254740992 } => { :a :int :gt } .");
    assert!(!c.contains(&t("a", "int", "eq")), "{c:?}");
    assert!(c.contains(&t("a", "dbl", "eq")), "{c:?}");
    assert!(c.contains(&t("a", "int", "gt")), "{c:?}");
}

/// `string:format`'s `%f` renders an integer or decimal exactly from its digits.
#[test]
fn format_f_is_exact_for_integers_and_decimals() {
    let (c, _) = run(
        "@prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
         { (\"%f|%f|%f|%f|%f\" 9007199254740993 1.5 0.12345650 -0.0000001 1e0) string:format ?s }\n\
           => { :a :fmt ?s } .",
    );
    let got = c
        .iter()
        .find(|f| f[1] == ex("fmt"))
        .map(|f| f[2].clone())
        .expect("formatted");
    let Term::Lit(s, _, _) = got else {
        panic!("{got:?}")
    };
    assert_eq!(
        s,
        "9007199254740993.000000|1.500000|0.123456|-0.000000|1.000000"
    );
}
