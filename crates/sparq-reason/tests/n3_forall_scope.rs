//! GH #6754: a formula-level `@forAll` binds only in the formula that declares it.
//!
//! The parser names such a universal by its declared IRI plus its de Bruijn distance to
//! the declaring formula (`?__uf.<n>.<iri>`), so the name is unforgeable (a `.` cannot
//! occur in a source quickvar) and canonical (alpha-equivalent copies of a formula are the
//! same term). A rule premise's own universal is proved only by an independent universal
//! of the store (GH #6882), and refused where it cannot be matched soundly; every other
//! formula-level universal belongs to its quoted formula, matches only itself and is never
//! substituted. Document-level `@forAll` is unchanged.

use sparq_reason::n3::{parser, Term};
use sparq_reason::{reason_n3_pass_all, reason_n3_terms, RuleVars};

const EX: &str = "http://ex/";

fn iri(local: &str) -> Term {
    Term::Iri(format!("{EX}{local}"))
}

fn closure(src: &str) -> Vec<[Term; 3]> {
    reason_n3_terms(&format!("@prefix : <{EX}>.\n{src}"), None).expect("reasons").facts
}

fn has(facts: &[[Term; 3]], s: &str, p: &str, o: &str) -> bool {
    facts.contains(&[iri(s), iri(p), iri(o)])
}

/// Every variable name in `t`, at any depth.
fn vars(t: &Term, out: &mut Vec<String>) {
    match t {
        Term::Var(v) => out.push(v.clone()),
        Term::List(ms) => ms.iter().for_each(|m| vars(m, out)),
        Term::Triple(tr) => tr.iter().for_each(|m| vars(m, out)),
        Term::Formula(ts) => ts.iter().flatten().for_each(|m| vars(m, out)),
        _ => {}
    }
}

// These entry-point tests exercise validate_rule_quantifiers in every engine.
const QUANTIFIER_ERROR: &str = "N3: universally quantified antecedents are unsupported (@forAll in a rule premise or scoped body pattern)";

/// Rules whose premise declares its own universal where no engine matches it soundly: a
/// builtin operand, a quoted value, a list term walked as a list relation's subject, a
/// backward rule, or a premise that backward rules can prove (GH #6882 supports the rest).
fn premise_cases() -> Vec<String> {
    [
        "{ @forAll :x. ( 1 2 ) math:sum :x } => { :hit :by :rule }.",
        "@forAll :z. :z :p :b. { @forAll :x. :x :p :b. :x log:notEqualTo :c } => { :hit :by :rule }.",
        // In a quoted formula of a stored-predicate atom.
        "@forAll :z. :a :says { :z :p :b }. { @forAll :x. :a :says { :x :p :b } } => { :hit :by :rule }.",
        // The same mention under a list and a triple term.
        "@forAll :z. :a :says ( { :z :p :b } ). { @forAll :x. :a :says ( { :x :p :b } ) } => { :hit :by :rule }.",
        "@forAll :z. :a :says <<( :c :is { :z :p :b } )>>. { @forAll :x. :a :says <<( :c :is { :x :p :b } )>> } => { :hit :by :rule }.",
        // A written list is computed over by these predicates, not matched.
        "{ @forAll :x. ( :x ) rdf:first :x } => { :hit :by :rule }.",
        "@forAll :z. ( :z ) :p :b. { @forAll :x. ( :x ) ?p :b } => { :hit :by :rule }.",
        // Backward rules have the same unsupported antecedent.
        "{ :hit :by :rule } <= { @forAll :x. :x :p :b }.",
        // A backward proof would read a store universal in a goal as a variable.
        "@forAll :z. :z :p :b. { @forAll :x. :x :p :b } => { :hit :by :rule }. { :c :p :d } <= { :c :q :b }.",
        // The goal can also be the atom that binds an ordinary variable.
        "@forAll :z. :z :p :b. { @forAll :x. :x :p ?y. ?y :q :d } => { :hit :by :rule }. { :c :q :d } <= { :c :r :b }.",
        // A variable predicate on either side can meet any goal.
        "@forAll :z. :z :p :b. { @forAll :x. :x :p :b } => { :hit :by :rule }. { :c ?q :d } <= { :c :r ?q }.",
        "@forAll :z. :z :p :b. { @forAll :x. :x ?p :b } => { :hit :by :rule }. { :c :q :d } <= { :c :r :b }.",
        // A clause over the store resolves its own atoms as goals.
        "@forAll :z. :z :p :b. { @forAll :x. :x :p :b. ?g log:notIncludes { :c :q :d } } => { :hit :by :rule }. { :c :q :d } <= { :c :r :b }.",
    ].iter().map(|src| format!("@prefix : <{EX}>. {src}")).collect()
}

fn aggregation_cases() -> Vec<String> {
    [
        // A containment's own binder is rigid, but it cannot discharge a
        // universal declared by the surrounding aggregation clause.
        "{ ( :t { @forAll :x. ?s log:includes { :x :p :b } } ?l ) log:collectAllIn ?scope } => { :hit :by :rule }.",
        "{ ( ?x { @forAll :x. :x :p :b } ?list ) log:collectAllIn ?scope } => { :hit :by :rule }.",
        "{ ( { @forAll :x. :x :p :b } { :a :p :b } ) log:forAllIn ?scope } => { :hit :by :rule }.",
        "{ ( { :a :p :b } { @forAll :x. :x :p :b } ) log:forAllIn ?scope } => { :hit :by :rule }.",
        // A quantified CLAUSE of an aggregation nested in another aggregation's clause.
        "{ ( ?inner { ( :t { @forAll :x. :x :p :b } ?inner ) log:collectAllIn ?scope } ?outer ) \
           log:collectAllIn ?scope } => { :hit :by :rule }.",
        "{ ( { ( { @forAll :x. :x :p :b } { :a :p :b } ) log:forAllIn ?scope } { :a :p :b } ) \
           log:forAllIn ?scope } => { :hit :by :rule }.",
        // A clause's own universal mentioned in a template nested in it: the clause binds it.
        "{ ( ?inner { @forAll :x. :x :p :b. ( { :x :q :b } { :a :p :b } ?inner ) log:collectAllIn ?scope } ?outer ) \
           log:collectAllIn ?scope } => { :hit :by :rule }.",
    ].map(|src| format!("@prefix : <{EX}>. {src}")).into()
}

#[test]
fn naive_rejects_unsupported_premise_universals() {
    for src in premise_cases() {
        assert_eq!(reason_n3_terms(&src, None).err().expect("rejected"), QUANTIFIER_ERROR, "{src}");
    }
}

#[test]
fn naive_rejects_forall_in_aggregation_clauses() {
    for src in aggregation_cases() {
        assert_eq!(reason_n3_terms(&src, None).err().expect("rejected"), QUANTIFIER_ERROR, "{src}");
    }
}

#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_rejects_unsupported_premise_universals() {
    for src in premise_cases() {
        assert_eq!(sparq_reason::n3::compiled::compile(&src).unwrap_err(), QUANTIFIER_ERROR, "{src}");
    }
}

#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_rejects_forall_in_aggregation_clauses() {
    for src in aggregation_cases() {
        assert_eq!(sparq_reason::n3::compiled::compile(&src).unwrap_err(), QUANTIFIER_ERROR, "{src}");
    }
}

#[test]
fn incremental_rejects_unsupported_premise_universals() {
    for src in premise_cases() {
        let err = sparq_reason::MaterializedN3Graph::new(&src, &[]).err().expect("rejected");
        assert_eq!(err, QUANTIFIER_ERROR, "{src}");
    }
}

#[test]
fn incremental_rejects_forall_in_aggregation_clauses() {
    for src in aggregation_cases() {
        let err = sparq_reason::MaterializedN3Graph::new(&src, &[]).err().expect("rejected");
        assert_eq!(err, QUANTIFIER_ERROR, "{src}");
    }
}

// A query and the same rule appended to the data must project the same marker.
// Compare complete answer terms, and check the query first so a query-only mutant
// cannot be killed merely by the forward oracle.
fn query_parity(data: &str, premise: &str, expected: bool) {
    query_rule_parity(
        data,
        &format!("{{ {premise} }} => {{ :hit :by :rule }}."),
        expected,
    );
}

fn query_rule_parity(data: &str, rule: &str, expected: bool) {
    let data = format!("@prefix : <{EX}>. {data}");
    let query = format!("@prefix : <{EX}>. {rule}");
    let result = sparq_reason::reason_n3_query_terms(&data, &query);
    assert!(result.is_ok(), "{result:?}");
    let answers = result.unwrap();
    let want = if expected {
        vec![[iri("hit"), iri("by"), iri("rule")]]
    } else {
        vec![]
    };
    assert_eq!(answers, want, "data: {data}; query: {query}");
    let src = format!("{data}\n{query}");
    let forward = reason_n3_terms(&src, None).expect("forward reasons");
    let projected: Vec<_> = forward
        .facts
        .into_iter()
        .filter(|f| f[0] == iri("hit"))
        .collect();
    assert_eq!(answers, projected, "query/forward parity");
    let graph = sparq_reason::MaterializedN3Graph::new(&src, &[]).expect("incremental reasons");
    assert_eq!(
        graph.contains(&[iri("hit"), iri("by"), iri("rule")]),
        expected,
        "{src}"
    );
}

#[test]
fn query_ground_fact_does_not_prove_a_universal() {
    // EYE agrees with this forward-rule case: one instance proves no universal.
    query_parity(":c :p :b.", "@forAll :x. :x :p :b", false);
}

#[test]
fn query_stored_universal_proves_a_universal() {
    for (data, premise) in [
        ("@forAll :z. :z :p :b.", "@forAll :x. :x :p :b"),
        ("?z :p :b.", "@forAll :x. :x :p :b"),
        ("@forAll :z. :a :p :z.", "@forAll :x. :a :p :x"),
        (
            "@forAll :z. :z :p :b. :z :q :r.",
            "@forAll :x. :x :p :b. :x :q :r",
        ),
        (
            "@forAll :z. :a :p ( :z :b ).",
            "@forAll :x. :a :p ( :x :b )",
        ),
        (
            "@forAll :z. :a :p <<( :z :q :b )>>.",
            "@forAll :x. :a :p <<( :x :q :b )>>",
        ),
    ] {
        query_parity(data, premise, true);
    }
    // The dictionary-returning public query entry point shares the term-level path.
    let mut dict = sparq_core::dict::Dict::new();
    let result = sparq_reason::reason_n3_query(
        &mut dict,
        &format!("@prefix : <{EX}>. @forAll :z. :z :p :b."),
        &format!("@prefix : <{EX}>. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}."),
    );
    assert!(result.is_ok(), "{result:?}");
    let terms: Vec<_> = result
        .unwrap()
        .into_iter()
        .map(|f| f.map(|id| dict.term(id).to_string()))
        .collect();
    assert_eq!(
        terms,
        vec![[
            "<http://ex/hit>".to_string(),
            "<http://ex/by>".to_string(),
            "<http://ex/rule>".to_string()
        ]]
    );
}

#[test]
fn query_alias_does_not_prove_an_independent_universal() {
    // Same conservative result as the forward test; EYE fires on this case.
    query_parity("@forAll :z. :z :p :z.", "@forAll :x. :x :p ?y", false);
    query_parity("@forAll :z, :w. :z :p :w.", "@forAll :x. :x :p ?y", true);
}

#[test]
fn query_binding_must_not_hold_the_universal_at_any_depth() {
    for value in ["( ( :z ) )", "{ :a :q ( :z ) }", "<<( :a :q ( :z ) )>>"] {
        for (facts, premise, holds) in [
            (format!(":z :p {value}."), ":x :p ?v", false),
            // The other statement has its own binder.
            (format!(":z :p :b. :a :q {value}."), ":x :p :b. :a :q ?v", true),
            (format!(":z :p :b. :a :q {value}."), ":a :q ?v. :x :p :b", true),
        ] {
            let premise = format!("@forAll :x. {premise}");
            query_parity(&format!("@forAll :z. {facts}"), &premise, holds);
            query_parity(&facts.replace(":z", "?z"), &premise, holds);
        }
    }
}

#[test]
fn query_binding_must_not_hold_a_blank_node() {
    for value in ["_:b", "( _:b )", "{ _:b :q :r }", "<<( _:b :q :r )>>"] {
        query_parity(
            &format!("@forAll :z. :z :p {value}."),
            "@forAll :x. :x :p ?y",
            false,
        );
    }
    query_parity("@forAll :z. :z :p _:b.", "@forAll :x. :x :p _:y", false);
}

#[test]
fn query_universals_require_an_injective_binding() {
    // EYE agrees with the forward test: the diagonal is not the full relation.
    query_parity("@forAll :z. :z :p :z.", "@forAll :x, :y. :x :p :y", false);
    query_parity("@forAll :z. :z :p :z.", "@forAll :x. :x :p :x", true);
    query_parity(
        "@forAll :z, :w. :z :p :w.",
        "@forAll :x, :y. :x :p :y",
        true,
    );
}

#[test]
fn query_nested_closure_requires_its_own_universal() {
    let premise = ":k :is ?f. ?f log:conclusion ?g. ?g log:includes { :inner :fired :yes }";
    for (binder, expected) in [("@forAll :z.", false), ("", true)] {
        let inner_binder = if expected { "@forAll :z." } else { "" };
        let data = format!(
            ":k :is {{ {binder} :z :p :b. :k2 :is {{ {inner_binder} :z :p :b. \
            {{ @forAll :y. :y :p :b }} => {{ :inner :hit :yes }} }}. \
            {{ :k2 :is ?f. ?f log:conclusion ?g. ?g log:includes {{ :inner :hit :yes }} }} \
            => {{ :inner :fired :yes }} }}."
        );
        query_parity(&data, premise, expected);
    }
}

#[test]
fn query_refuses_unsupported_quantifier_placements() {
    for query in premise_cases().into_iter().chain(aggregation_cases()) {
        let result = sparq_reason::reason_n3_query_terms("", &query);
        assert_eq!(result.err().as_deref(), Some(QUANTIFIER_ERROR), "{query}");
    }
}

#[test]
fn query_refuses_a_premise_the_data_s_backward_rules_can_prove() {
    let data = format!("@prefix : <{EX}>. @forAll :z. :z :p :b. {{ :a :p :b }} <= {{ :a :r :b }}.");
    let query = format!("@prefix : <{EX}>. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}.");
    let result = sparq_reason::reason_n3_query_terms(&data, &query);
    assert_eq!(result.err().as_deref(), Some(QUANTIFIER_ERROR));
    assert_eq!(
        reason_n3_terms(&format!("{data} {query}"), None)
            .err()
            .as_deref(),
        Some(QUANTIFIER_ERROR)
    );
    // Unquantified queries keep their existing backward-rule support.
    let plain = format!("@prefix : <{EX}>. {{ :a :p :b }} => {{ :hit :by :rule }}.");
    let result = sparq_reason::reason_n3_query_terms(
        &format!("{data} <http://ex/a> <http://ex/r> <http://ex/b>."),
        &plain,
    );
    assert_eq!(result.unwrap(), vec![[iri("hit"), iri("by"), iri("rule")]]);
}

#[test]
fn query_refuses_a_premise_its_own_backward_rules_can_prove() {
    let data = format!("@prefix : <{EX}>. @forAll :z. :z :p :b.");
    let query = format!("@prefix : <{EX}>. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}. {{ :a :p :b }} <= {{ :a :r :b }}.");
    let result = sparq_reason::reason_n3_query_terms(&data, &query);
    assert_eq!(result.err().as_deref(), Some(QUANTIFIER_ERROR));
}

// EYE (eyereasoner npm) agrees with the cases of the next three tests, except those marked
// `EYE fires` or `EYE does not`.
#[test]
fn backward_rules_on_other_predicates_leave_a_quantified_premise_alone() {
    let backward = "{ :c :q :d } <= { :c :r :b }.";
    for (fact, expected) in [("@forAll :z. :z :p :b.", true), (":c :p :b.", false)] {
        // The backward rule still answers the ordinary rule beside the quantified one.
        let data = format!("{fact} :c :r :b. {backward} {{ :c :q :d }} => {{ :plain :rule :fires }}.");
        query_parity(&data, "@forAll :x. :x :p :b", expected);
        query_parity(&data, "@forAll :x. :x :p :b. :plain :rule :fires", expected);
    }
    // The query's own backward rule.
    query_rule_parity(
        "@forAll :z. :z :p :b.",
        &format!("{{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}. {backward}"),
        true,
    );
    // The implication lookup reads the asserted rules and no goals.
    let data = format!("{{ ?z :p :b }} => {{ ?z :s :b }}. {backward}");
    query_parity(&data, "@forAll :x. { :x :p :b } => { :x :s :b }", true);
}

#[test]
fn atoms_can_be_proved_by_separately_quantified_statements() {
    // A statement's universal is its own, whatever name the document gave it.
    for (data, premise, expected) in [
        ("@forAll :z, :w. :z :p :b. :w :q :r.", "@forAll :x. :x :p :b. :x :q :r", true),
        ("?z :p :b. ?w :q :r.", "@forAll :x. :x :p :b. :x :q :r", true),
        ("@forAll :z. :z :p :b. :c :q :r.", "@forAll :x. :x :p :b. :x :q :r", false),
        ("@forAll :z. :z :p :b. :z :q :b.", "@forAll :x, :y. :x :p :b. :y :q :b", true),
        // Within one statement the universals stay apart and ordinary variables free of them.
        ("@forAll :z, :w. :w :q :b. :z :p :z.", "@forAll :x, :y. :x :p :y. :x :q :b", false),
        // EYE fires.
        ("@forAll :z, :w. :z :p :c. :w :q :w.", "@forAll :x. :x :p :c. :x :q ?y", false),
        ("@forAll :z, :w. :z :p :c. :w :q :c.", "@forAll :x. :x :p ?y. :x :q ?y", true),
    ] {
        query_parity(data, premise, expected);
    }
    // The document's quickvars name each asserted rule's own universals too.
    let rules = |last: &str| format!("{{ ?z :p :b }} => {{ ?z :q :b }}. {{ {last} :r :b }} => {{ {last} :s :b }}.");
    let premise = "@forAll :x. { :x :p :b } => { :x :q :b }. { :x :r :b } => { :x :s :b }";
    query_parity(&rules("?w"), premise, true);
    // EYE fires.
    query_parity(&rules(":c"), premise, false);
}

#[test]
fn a_variable_predicate_or_list_relation_matches_stored_universals() {
    for (data, premise, expected) in [
        ("@forAll :z. :z :p :b.", "@forAll :x. :x ?p :b", true),
        (":c :p :b.", "@forAll :x. :x ?p :b", false),
        // EYE fires.
        ("@forAll :z. :z :p :z.", "@forAll :x. :x ?p ?o", false),
        ("@forAll :z. :l rdf:first :z.", "@forAll :x. :l rdf:first :x", true),
        // A bound list supplies its member, which the list itself mentions. EYE fires.
        ("@forAll :z. :a :q ( :z :c ).", "@forAll :x. :a :q ?l. ?l rdf:first :x", false),
        // The universal can be the predicate. EYE does not fire.
        ("@forAll :z. :a :z :b.", "@forAll :x. :a :x :b", true),
        (":a :c :b.", "@forAll :x. :a :x :b", false),
        // A builtin reached through the predicate variable is not evaluated. EYE fires.
        ("@forAll :z. :z :p :b. :a :q log:notEqualTo.", "@forAll :x. :x :p :b. :a :q ?p. :x ?p :c", false),
    ] {
        query_parity(data, premise, expected);
    }
}

#[test]
fn ground_rows_of_a_quantified_atom_are_not_joined_further() {
    let ground: String = (0..20).map(|i| format!(":g{i} :p :b. :g{i} :q :r. ")).collect();
    let src = format!(
        "@prefix : <{EX}>. {ground} @forAll :z, :w. :z :p :b. :w :q :r.
         {{ @forAll :x. :x :p :b. :x :q :r }} => {{ :hit :by :rule }}."
    );
    // Each atom reads its predicate once. Their product would not fit.
    let closed = with_join_limit(&src, 60).expect("within the allowance");
    assert!(has(&closed.facts, "hit", "by", "rule"));
}

// These verbatim W3C inputs at 23ccf3d56b25cb60a68878a04aae0d52493080f0
// have no manifest entry. Run their final rule separately as a query too.
fn w3c_query(src: &str, want: &[[Term; 3]]) {
    let (data, query) = src.rsplit_once("\n\n").unwrap();
    let query = format!("@prefix : <http://example.org#>. {query}");
    assert_eq!(
        sparq_reason::reason_n3_query_terms(data, &query).unwrap(),
        want
    );
    assert!(sparq_reason::reason_n3_query_terms("", &query)
        .unwrap()
        .is_empty());
    // Keep the candidate rule in the query. It cannot supply its own evidence.
    assert!(sparq_reason::reason_n3_query_terms("", src)
        .unwrap()
        .is_empty());
}

fn w3c_success() -> [Term; 3] {
    ["test", "was", "successful"].map(|s| Term::Iri(format!("http://example.org#{s}")))
}

#[test]
fn w3c_simple_for_all_premise() {
    let src = include_str!("fixtures/quantification/simple_forAll_premise.n3");
    let want = [w3c_success()];
    w3c_query(src, &want);
    assert_eq!(reason_n3_terms(src, None).unwrap().derived, want);
    let graph = sparq_reason::MaterializedN3Graph::new(src, &[]).unwrap();
    assert!(graph.contains(&want[0]));
}

#[cfg(feature = "compiled-rules")]
fn check_compiled_implication(
    src: &str,
    ns: &str,
    marker: [&str; 3],
    expected: bool,
    rule_count: usize,
) {
    use sparq_reason::n3::compiled::{compile, eval};
    let rules = compile(src).unwrap();
    assert_eq!(rules.n_facts(), 0);
    assert_eq!(rules.n_rules(), rule_count);
    let mut dict = sparq_core::dict::Dict::new();
    let got = eval(&mut dict, &[], &rules).unwrap();
    let ids = marker.map(|v| dict.intern_iri(&format!("{ns}{v}")));
    assert_eq!(got, if expected { vec![ids] } else { vec![] }, "{src}");
}

#[test]
fn w3c_nested_universals() {
    for (src, want) in [
        (
            include_str!("fixtures/quantification/nested_universal.n3"),
            vec![w3c_success()],
        ),
        (
            include_str!("fixtures/quantification/nested_universal_with_existential.n3"),
            vec![],
        ),
    ] {
        // EYE v11.23.2 fires both rules. A shared existential cannot
        // establish the universal implication required by the second input.
        w3c_query(src, &want);
        let result = reason_n3_terms(src, None).unwrap();
        assert_eq!(result.facts, want, "{src}");
        assert_eq!(result.derived, want, "{src}");
        let graph = sparq_reason::MaterializedN3Graph::new(src, &[]).unwrap();
        assert_eq!(graph.closure(), want, "{src}");
        #[cfg(feature = "compiled-rules")]
        check_compiled_implication(
            src,
            "http://example.org#",
            ["test", "was", "successful"],
            !want.is_empty(),
            2,
        );
        let echoed = reason_n3_pass_all(src, RuleVars::N3).unwrap();
        assert_eq!(
            reason_n3_terms(&echoed, None).unwrap().facts,
            want,
            "{echoed}"
        );
    }
}

// GH #6882: a rule premise's own `@forAll` (`{ @forAll :x. :x :p :b } => …`) reads
// `∀x. x :p :b`. Only a universal of the store proves it, and only when nothing else the
// firing binds depends on that universal. Each case records what EYE (eyereasoner npm
// 21.1.25) derives where it differs.

/// Does the premise-universal rule of `src` (concluding `:hit :by :rule`) fire?
fn hits(src: &str) -> bool {
    has(&closure(src), "hit", "by", "rule")
}

#[test]
fn a_ground_fact_does_not_prove_a_premise_universal() {
    // `:c :p :b` is one instance, not `∀x. x :p :b` (EYE agrees).
    assert!(!hits(":c :p :b. { @forAll :x. :x :p :b } => { :hit :by :rule }."));
    assert!(!hits(":c :p :b. { @forAll :x. :x :p :b } => { @forAll :x. :x :q :b. :hit :by :rule }."));
}

#[test]
fn a_stored_universal_proves_a_premise_universal() {
    assert!(hits("@forAll :y. :y :p :b. { @forAll :x. :x :p :b } => { :hit :by :rule }."));
    // Through two atoms on the same store universal.
    assert!(hits("@forAll :z. :z :p :b. :z :q :r. { @forAll :x. :x :p :b. :x :q :r } => { :hit :by :rule }."));
    // Inside a list and a quoted triple of the stored term.
    assert!(hits("@forAll :z. :a :q ( :z :c ). { @forAll :x. :a :q ( :x :c ) } => { :hit :by :rule }."));
    assert!(hits("@forAll :z. :a :q <<( :z :r :s )>>. { @forAll :x. :a :q <<( :x :r :s )>> } => { :hit :by :rule }."));
    // The universal never reaches the conclusion: a quickvar spelled like it is unbound.
    let facts = closure("@forAll :z. :z :p :b. { @forAll :x. :x :p :b } => { ?__up_x :q :b. ?__uf0_x :q :b. :hit :by :rule }.");
    assert!(has(&facts, "hit", "by", "rule"), "{facts:?}");
    assert!(!facts.iter().any(|f| f[1] == iri("q")), "{facts:?}");
}

#[test]
fn an_ordinary_variable_must_not_alias_the_store_universal() {
    // `∀z. z :p z` does not give `∃y ∀x. x :p y`. (EYE fires on both.)
    assert!(!hits("@forAll :z. :z :p :z. { @forAll :x. :x :p ?y } => { :hit :by :rule }."));
    // The same with the ordinary variable matched first.
    assert!(!hits("@forAll :z. :z :p :z. :z :q :z. { @forAll :x. ?y :q ?y. :x :p ?y } => { :hit :by :rule }."));
    // A different store universal is independent: `∀z ∀w. z :p w` gives `∀x. x :p w`.
    let facts = closure("@forAll :z, :w. :z :p :w. { @forAll :x. :x :p ?v } => { :hit :by :rule. :hit :with { :v :is ?v } }.");
    assert!(has(&facts, "hit", "by", "rule"), "{facts:?}");
}

/// A quoted formula's own universal does not leave the formula, on its own or inside a value.
#[test]
fn an_ordinary_variable_must_not_take_a_quoted_universal_out_of_its_formula() {
    for (value, taken) in [
        (":u", false),
        ("( :u )", false),
        ("( :c ( :u ) )", false),
        ("<<( :c :r :u )>>", false),
        ("{ :u :r :c }", false),
        ("( :c )", true),
        ("{ @forAll :v . :v :r :c }", true),
        ("( { @forAll :v . :v :r :c } )", true),
    ] {
        let src = format!(
            ":s :says {{ @forAll :u . :a :q {value} }} . \
             {{ :s :says ?f . ?f log:includes {{ :a :q ?l }} }} => {{ :hit :by :rule }}."
        );
        assert_eq!(hits(&src), taken, "{src}");
    }
}

#[test]
fn an_ordinary_variable_must_not_carry_the_store_universal_in_a_value() {
    // ?l binds a list, a quoted formula or a quoted triple that mentions `:z`.
    for value in ["( :z )", "{ :z :r :s }", "<<( :z :r :s )>>"] {
        let src = format!("@forAll :z. :z :p {value}. {{ @forAll :x. :x :p ?l }} => {{ :hit :by :rule }}.");
        assert!(!hits(&src), "{src}");
        // In another statement `:z` has its own binder: `∀z. :a :q ( :z )` gives a ?l
        // that does not depend on `:x`. In either order of the atoms.
        let facts = format!("@forAll :z. :z :p :b. :a :q {value}.");
        for premise in [":x :p :b. :a :q ?l", ":a :q ?l. :x :p :b"] {
            let src = format!("{facts} {{ @forAll :x. {premise} }} => {{ :hit :by :rule }}.");
            assert!(hits(&src), "{src}");
        }
    }
    // A value with no store universal in it is fine.
    assert!(hits("@forAll :z. :z :p :b. :a :q ( :c ). { @forAll :x. :x :p :b. :a :q ?l } => { :hit :by :rule }."));
}

/// The matches of one atom are not paired with those of the next.
#[test]
fn atoms_with_separate_variables_do_not_multiply_the_rows() {
    let names: Vec<String> = (0..300).map(|i| format!(":z{i}")).collect();
    let facts: String = (0..300)
        .map(|i| format!(":z{i} :p0 :c{i}. :z{i} :p1 :c{i}. :z{i} :p2 :c{i}. "))
        .collect();
    let src = format!(
        "@forAll {}. {facts} {{ @forAll :x. :x :p0 ?a. :x :p1 ?b. :x :p2 ?c }} => {{ :hit :by ?c }}.",
        names.join(", ")
    );
    let derived = closure(&src);
    assert_eq!(derived.iter().filter(|f| f[0] == iri("hit")).count(), 300);
}

/// The rule is seeded from the derived `:r` fact, whose ?o the later atom needs.
#[test]
fn a_derived_fact_keeps_the_variables_that_later_atoms_read() {
    let facts = closure(
        "@forAll :z. :z :p :b. :c :r0 :d. :d :s :e. :other :s :wrong. \
         { ?s :r0 ?o } => { ?s :r ?o }. \
         { @forAll :x. ?s :r ?o. :x :p :b. ?o :s ?t } => { :hit ?s ?t }.",
    );
    let hit: Vec<_> = facts.iter().filter(|f| f[0] == iri("hit")).collect();
    assert_eq!(hit, [&[iri("hit"), iri("c"), iri("e")]]);
}

/// A derived ground fact seeds the rule and is an instance only, whether or not another atom
/// follows.
#[test]
fn a_derived_ground_fact_does_not_prove_a_premise_universal() {
    for premise in [":x :p :b", ":x :p :b. :c :m :d"] {
        let src = format!(
            ":c :m :d. {{ :c :m ?y }} => {{ :c :p :b }}. \
             {{ @forAll :x. {premise} }} => {{ :hit :by :rule }}."
        );
        assert!(!hits(&src), "{src}");
        assert!(hits(&format!("@forAll :z. :z :p :b. {src}")), "{src}");
    }
}

/// A blank node is fine where the premise claims nothing for all values.
#[test]
fn a_blank_node_may_be_held_by_an_atom_without_universals() {
    assert!(hits("@forAll :z. :z :p :b. :a :q _:n. { @forAll :x. :x :p :b. :a :q ?y } => { :hit :by :rule }."));
    assert!(!hits("@forAll :z. :z :p _:n. :a :q _:n. { @forAll :x. :x :p ?y. :a :q ?y } => { :hit :by :rule }."));
}

/// A clause held by a variable reads the row's `?v` by name, as in a rule without a universal.
#[test]
fn a_clause_held_by_a_variable_sees_the_whole_row() {
    let hit = |universal: &str| {
        let facts = closure(&format!(
            "@prefix log: <http://www.w3.org/2000/10/swap/log#>. @forAll :z. :z :p :b. \
             :a :k :c. :cfg :clause {{ ?v :q ?w }}. \
             {{ {universal} :a :k ?v. :cfg :clause ?f. \
                ( :t ?f ?l ) log:collectAllIn {{ :c :q :one. :d :q :two }} }} => {{ :hit :l ?l }}."
        ));
        facts.into_iter().find(|f| f[0] == iri("hit"))
    };
    let one = [iri("hit"), iri("l"), Term::List(vec![iri("t")])];
    assert_eq!(hit("").as_ref(), Some(&one));
    assert_eq!(hit("@forAll :x. :x :p :b."), Some(one));
}

/// The join of a predicate held by a variable has the same check.
#[test]
fn a_predicate_variable_join_needs_a_stored_universal() {
    let rule = "{ @forAll :x. ?p :maps ?q. :x ?p ?o } => { :hit ?q ?o }.";
    let hit = |facts: &str| {
        has(&closure(&format!("{facts} {rule}")), "hit", "q", "b")
    };
    assert!(!hit(":p :maps :q. :c :p :b."));
    assert!(hit(":p :maps :q. @forAll :z. :z :p :b."));
}

#[test]
fn an_ordinary_variable_must_not_bind_an_existential_witness() {
    // `∀z ∃b. z :p b` does not give `∃y ∀x. x :p y`: the witness may depend on `:z`.
    assert!(!hits("@forAll :z. :z :p _:b. { @forAll :x. :x :p ?y } => { :hit :by :rule }."));
    assert!(!hits("@forAll :z. :z :p [ :q :r ]. { @forAll :x. :x :p ?y } => { :hit :by :rule }."));
    // A blank anywhere in the value, matched in either order.
    for value in ["( _:b )", "{ _:b :r :s }", "<<( _:b :r :s )>>"] {
        let src = format!("@forAll :z. :z :p {value}. {{ @forAll :x. :x :p ?y }} => {{ :hit :by :rule }}.");
        assert!(!hits(&src), "{src}");
        let src = format!("@forAll :z. :z :p {value}. :z :q :c. {{ @forAll :x. :x :p ?y. :x :q :c }} => {{ :hit :by :rule }}.");
        assert!(!hits(&src), "{src}");
    }
    // A premise blank is a variable too: it may not bind the witness either.
    assert!(!hits("@forAll :z. :z :p _:b. { @forAll :x. :x :p _:y } => { :hit :by :rule }."));
}

#[test]
fn distinct_premise_universals_need_distinct_store_universals() {
    // `∀z. z :p z` does not give `∀x ∀y. x :p y` (EYE agrees)...
    assert!(!hits("@forAll :z. :z :p :z. { @forAll :x, :y. :x :p :y } => { :hit :by :rule }."));
    // ...but does give `∀x. x :p x`, and `∀z ∀w. z :p w` gives `∀x ∀y. x :p y`.
    assert!(hits("@forAll :z. :z :p :z. { @forAll :x. :x :p :x } => { :hit :by :rule }."));
    assert!(hits("@forAll :z, :w. :z :p :w. { @forAll :x, :y. :x :p :y } => { :hit :by :rule }."));
}

#[test]
fn a_transitivity_shaped_rule_still_checks_its_premise_universal() {
    // `{ ?x :P ?y. ?y :P ?z } => { ?x :P ?z }` has a fast path; with `?y` the premise's own
    // universal the rule is `∀x ∀z. (∀y. x :P y ∧ y :P z) → x :P z`.
    let rule = "{ @forAll :y. ?x :P :y. :y :P ?z } => { ?x :P ?z }.";
    let facts = closure(&format!(":a :P :b. :b :P :c. {rule}"));
    assert!(!has(&facts, "a", "P", "c"), "{facts:?}");
    let facts = closure(&format!("@forAll :u. :a :P :u. :u :P :c. {rule}"));
    assert!(has(&facts, "a", "P", "c"), "{facts:?}");
}

#[test]
fn an_ordinary_variable_still_binds_no_universal_fact_into_a_conclusion() {
    // Unchanged: `?s` binds the universal, and a conclusion left with a variable at the
    // triple level is not asserted.
    let facts = closure("@forAll :x. :x :p :o. { ?s :p :o } => { :hit :by ?s }.");
    assert!(!facts.iter().any(|f| f[0] == iri("hit")), "{facts:?}");
}

/// The closure-run cases: `:k`'s formula is closed by `log:conclusion`, and the outer
/// rule reports whether the inner premise-universal rule fired there.
fn fires_in_closure(formula: &str) -> bool {
    let src = format!(
        ":k :is {formula}.\n\
         {{ :k :is ?f. ?f log:conclusion ?g. ?g log:includes {{ :hit :by :rule }} }} => {{ :closure :fired :yes }}.\n"
    );
    has(&closure(&src), "closure", "fired", "yes")
}

#[test]
fn a_closure_run_s_own_universal_proves_a_premise_universal() {
    assert!(fires_in_closure("{ @forAll :x. :x :p :b. { @forAll :y. :y :p :b } => { :hit :by :rule } }"));
    assert!(!fires_in_closure("{ :c :p :b. { @forAll :y. :y :p :b } => { :hit :by :rule } }"));
    assert!(!fires_in_closure("{ @forAll :x. :x :p :x. { @forAll :y. :y :p ?v } => { :hit :by :rule } }"));
}

#[test]
fn a_closure_rule_s_premise_blank_does_not_match_a_dependent_witness() {
    // In a closed formula a rule's premise blank is a constant naming the formula's own
    // existential, whose witness depends on the universal (`∀y ∃w. y :p w`).
    for formula in [
        "{ @forAll :y. @forSome :w. :y :p :w. { @forAll :x. :x :p :w } => { :hit :by :rule } }",
        "{ @forAll :y. :y :p _:b. { @forAll :x. :x :p _:b } => { :hit :by :rule } }",
        "{ @forAll :y. :y :p ( _:b ). { @forAll :x. :x :p ( _:b ) } => { :hit :by :rule } }",
    ] {
        let src = format!(
            ":k :is {formula}.\n\
             {{ :k :is ?f. ?f log:conclusion ?g. ?g log:includes {{ :hit :by :rule }} }} => {{ :closure :fired :yes }}.\n"
        );
        match reason_n3_terms(&format!("@prefix : <{EX}>.\n{src}"), None) {
            Ok(r) => assert!(!has(&r.facts, "closure", "fired", "yes"), "{src}"),
            Err(e) => assert!(e.contains("universally quantified antecedents"), "{e}"),
        }
    }
}

#[test]
fn an_outer_universal_does_not_prove_a_closure_s_premise_universal() {
    // The document's `:z` is a free parameter of the closed formula.
    let src = "@forAll :z. :k :is { :z :p :b. { @forAll :y. :y :p :b } => { :hit :by :rule } }.\n\
               { :k :is ?f. ?f log:conclusion ?g. ?g log:includes { :hit :by :rule } } => { :closure :fired :yes }.\n";
    assert!(!has(&closure(src), "closure", "fired", "yes"));
    // An enclosing formula's universal, in a closure nested in another closure's run.
    let src = ":k :is { @forAll :x. :x :p :b.\n\
                 :k2 :is { :x :p :b. { @forAll :y. :y :p :b } => { :hit :by :rule } }.\n\
                 { :k2 :is ?f. ?f log:conclusion ?g. ?g log:includes { :hit :by :rule } } => { :inner :fired :yes } }.\n\
               { :k :is ?f. ?f log:conclusion ?g. ?g log:includes { :inner :fired :yes } } => { :closure :fired :yes }.\n";
    assert!(!has(&closure(src), "closure", "fired", "yes"));
    // The same nesting with the inner formula's own universal does fire.
    let src = ":k :is { :c :p :b.\n\
                 :k2 :is { @forAll :x. :x :p :b. { @forAll :y. :y :p :b } => { :hit :by :rule } }.\n\
                 { :k2 :is ?f. ?f log:conclusion ?g. ?g log:includes { :hit :by :rule } } => { :inner :fired :yes } }.\n\
               { :k :is ?f. ?f log:conclusion ?g. ?g log:includes { :inner :fired :yes } } => { :closure :fired :yes }.\n";
    assert!(has(&closure(src), "closure", "fired", "yes"));
}

#[test]
fn closure_patterns_keep_enclosing_declarations_rigid() {
    for (evidence, pattern) in [
        (
            "{ :z :p VALUE } => { :z :q :b }",
            "{ :x :p :a } => { :x :q :b }",
        ),
        (
            "{ :z :p :b } => { :z :q VALUE }",
            "{ :x :p :b } => { :x :q :a }",
        ),
        (":z :p VALUE", ":x :p :a"),
    ] {
        let body = format!(
            "@forAll :z. {}. {}. {{ @forAll :x. {pattern} }} => {{ :a :match :yes }}",
            evidence.replace("VALUE", ":c"),
            evidence.replace("VALUE", ":d"),
        );
        for op in ["log:supports", "log:conclusion ?r. ?r log:includes"] {
            let query = format!(":k :is ?g. ?g {op} {{ :c :match :yes. :d :match :yes }}");
            query_parity(&format!("@forAll :a. :k :is {{ {body} }}."), &query, false);
            query_parity(&format!(":k :is {{ @forAll :a. {body} }}."), &query, true);
            // The enclosing declaration can itself belong to an active closure.
            let nested = format!(
                ":outer :is {{ @forAll :a. :k :is {{ {body} }}. \
                 {{ {query} }} => {{ :inner :matched :both }} }}."
            );
            query_parity(
                &nested,
                ":outer :is ?f. ?f log:supports { :inner :matched :both }",
                false,
            );
        }
    }
}

#[test]
fn inline_closures_use_the_outer_join_before_freezing_parameters() {
    let formula = "{ @forAll :z. :z :p :c. { @forAll :x. :x :p :a } => { :inner :ok :yes } }";
    for (input, matched) in [(":c", true), (":d", false)] {
        let data = format!(":outer :is {input}.");
        for (op, expected) in [
            ("log:conclusion ?r. ?r log:notIncludes", !matched),
            ("log:conclusion ?r. ?r log:includes", matched),
            ("log:supports", matched),
        ] {
            let rule = format!(
                "@forAll :a. {{ :outer :is :a. {formula} {op} {{ :inner :ok :yes }} }} => {{ :hit :by :rule }}."
            );
            query_rule_parity(&data, &rule, expected);
            // Reading a stored formula with the same name must not capture :a.
            let stored = format!("{data} @forAll :a. :k :is {formula}.");
            query_rule_parity(
                &stored,
                &rule.replace(formula, ":k :is ?f. ?f"),
                op.ends_with("notIncludes"),
            );
        }
    }
}

#[test]
fn inline_closures_keep_supplied_quickvars_rigid_and_inner_variables_free() {
    let formula = "{ @forAll :z.
        { :z :p :c } => { :z :q :b }.
        { :z :p :d } => { :z :q :b }.
        { @forAll :x. { :x :p ?v } => { :x :q :b } } => { ?v :match :yes } }";
    for op in ["log:supports", "log:conclusion ?r. ?r log:includes"] {
        for (data, single) in [
            (":outer :is ?a.", None),
            ("@forAll :a. :outer :is :a.", None),
            (":outer :is :c.", Some(":c")),
            (":outer :is :d.", Some(":d")),
        ] {
            let premise = format!(":outer :is ?v. {formula} {op}");
            query_parity(
                data,
                &format!("{premise} {{ :c :match :yes. :d :match :yes }}"),
                false,
            );
            for value in [":c", ":d"] {
                query_parity(
                    data,
                    &format!("{premise} {{ {value} :match :yes }}"),
                    single == Some(value),
                );
            }
        }
        // An unrelated inner rule variable can still take both values.
        let local = formula.replace("?v", "?a");
        query_parity(
            ":outer :is ?a.",
            &format!(":outer :is ?v. {local} {op} {{ :c :match :yes. :d :match :yes }}"),
            true,
        );
    }
}

#[test]
fn closures_restore_supplied_quickvars_inside_structured_values() {
    for value in ["?a", "(?a)", "<<( :s :p ?a )>>"] {
        for op in ["log:supports", "log:conclusion ?r. ?r log:includes"] {
            let data = format!(":outer :is {value}.");
            let formula = "{ :s :p ?v. { :s :p ?v } => { :s :q ?v } }";
            query_parity(
                &data,
                &format!(":outer :is ?v. {formula} {op} {{ :s :q ?v }}"),
                true,
            );
            let other = formula.replacen(
                ":s :p ?v",
                &format!(":s :p {}", value.replace("?a", ":c")),
                1,
            );
            query_parity(
                &data,
                &format!(":outer :is ?v. {other} {op} {{ :s :q _:any }}"),
                false,
            );
        }
    }
}

#[test]
fn a_closure_can_match_and_return_the_same_enclosing_parameter() {
    let data = "@forAll :a. :k :is { :a :p :b. { :a :p :b } => { :a :q :b } }.";
    query_parity(data, ":k :is ?g. ?g log:supports { _:v :q :b }", true);
    let closed = closure(&format!(
        "{data} {{ :k :is ?g. ?g log:conclusion ?r }} => {{ :out :is ?r }}."
    ));
    let result = closed.iter().find(|r| r[0] == iri("out")).unwrap();
    let Term::Formula(rows) = &result[2] else {
        panic!("{result:?}")
    };
    assert!(rows.contains(&[Term::Var(format!("__ua.{EX}a")), iri("q"), iri("b")]));
    // An ordinary join without a premise binder must still respect scope.
    let other = data.replace(":a :p :b.", ":c :p :b.");
    query_parity(&other, ":k :is ?g. ?g log:supports { _:v :q :b }", false);
}

#[test]
fn a_transitive_join_cannot_rebind_an_enclosing_parameter() {
    let body = ":c :p :d. :d :p :e. { ?s :p :a. :a :p ?o } => { ?s :p ?o }";
    let query = ":k :is ?g. ?g log:supports { :c :p :e }";
    query_parity(&format!("@forAll :a. :k :is {{ {body} }}."), query, false);
    query_parity(&format!(":k :is {{ @forAll :a. {body} }}."), query, true);
}

#[test]
fn quantified_implication_accepts_an_empty_premise() {
    let premise = "@forAll :x. {} => { :x :p :b }";
    for (candidate, expected) in [
        ("{} => { :z :p :b }", true),
        ("{} => { :c :p :b }", false),
        ("{ :flag :is :on } => { :z :p :b }", false),
    ] {
        query_parity(&format!("@forAll :z. {candidate}."), premise, expected);
        let body =
            format!(":k :is {{ @forAll :z. {candidate}. {{ {premise} }} => {{ :ok :is :yes }} }}.");
        query_parity(
            &body,
            ":k :is ?g. ?g log:supports { :ok :is :yes }",
            expected,
        );
    }
}

#[test]
fn fixed_rule_lookups_do_not_depend_on_fallback_facts() {
    let rule = "{ ?z :p :b } => { ?z :q :b }.";
    let lookup = "@forAll :x. { :x :p :b } => { :x :q :b }";
    for head in [":u log:implies :v", "{ ?w :p :b } => { ?w :q :b }"] {
        let doc = |join: &str| {
            format!(
                "@prefix : <{EX}>. {rule}
             {{ {join} }} => {{ :hit :by :rule }}.
             {{ ?g log:notIncludes {{ :hit :by :rule }} }} => {{ {head} }}."
            )
        };
        let src = doc(lookup);
        let want = [[iri("hit"), iri("by"), iri("rule")]];
        assert_eq!(reason_n3_terms(&src, None).unwrap().facts, want);
        assert_eq!(
            sparq_reason::MaterializedN3Graph::new(&src, &[])
                .unwrap()
                .closure(),
            want
        );
        let cycle = doc("?s log:implies ?o");
        let reason = "cycle through negation";
        assert!(reason_n3_terms(&cycle, None)
            .err()
            .unwrap()
            .contains(reason));
        assert!(sparq_reason::MaterializedN3Graph::new(&cycle, &[])
            .err()
            .unwrap()
            .contains(reason));
        #[cfg(feature = "compiled-rules")]
        if head.starts_with(":u") {
            check_compiled_implication(&src, EX, ["hit", "by", "rule"], true, 3);
            assert!(sparq_reason::n3::compiled::compile(&cycle)
                .unwrap_err()
                .contains(reason));
        }
    }
}

#[test]
fn ordinary_formula_join_can_supply_a_later_implication_in_either_order() {
    for choices in [":s :p :a. :s :p :b", ":s :p :b. :s :p :a"] {
        let data = format!(":choices :contains {{ {choices} }}. {{ ?z :p :b }} => {{ ?z :q :c }}.");
        let join = ":choices :contains { :s :p ?v. :s :p ?w }";
        let rule = "{ :x :p ?v } => { :x :q :c }";
        for premise in [format!("{join}. {rule}"), format!("{rule}. {join}")] {
            query_parity(&data, &format!("@forAll :x. {premise}"), true);
        }
        let delayed = format!(
            ":go :is :on. {{ :go :is :on }} => {{ :choices :contains {{ {choices} }} }}. \
             {{ ?z :p :b }} => {{ ?z :q :c }}."
        );
        query_parity(&delayed, &format!("@forAll :x. {join}. {rule}"), true);
    }
}

#[test]
fn nested_ground_formula_order_does_not_hide_a_match_or_cut_negation() {
    let objects = |order: &[u8]| {
        order
            .iter()
            .map(|i| format!("{{ :k :v {i} }}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let values = objects(&[1, 2, 3, 4, 5, 6, 7, 8]);
    for pattern in [&values, &objects(&[8, 7, 6, 5, 4, 3, 2, 1])] {
        for (data, premise) in [
            (
                format!(":b :has {{ :s :says {values} }}."),
                format!(":b :has {{ :s :says {pattern} }}"),
            ),
            (
                format!("{{ ?z :says {values} }} => {{ ?z :q :b }}."),
                format!("@forAll :x. {{ :x :says {pattern} }} => {{ :x :q :b }}"),
            ),
        ] {
            query_parity(&data, &premise, true);
            let rules = format!("{data} {{ {premise} }} => {{ :found :in :store }}.");
            query_parity(&rules, "?g log:notIncludes { :found :in :store }", false);
        }
    }
}

#[test]
fn containment_resumes_nested_pairings_after_a_later_constraint() {
    for values in [":a, :b", ":b, :a"] {
        let data =
            format!(":k :is {{ @forAll :x. :x :says {{ :s :p {values} }}. :x :chosen :b }}.");
        let pattern = "{ @forAll :x. :x :says { :s :p ?v. :s :p ?w }. :x :chosen ?v }";
        for op in ["log:notIncludes", "log:includes", "log:supports"] {
            query_parity(
                &data,
                &format!(":k :is ?g. ?g {op} {pattern}"),
                op != "log:notIncludes",
            );
        }
    }
}

fn with_join_limit(src: &str, rows: usize) -> Result<sparq_reason::N3Closure, String> {
    use sparq_reason::{reason_n3_terms_with_limits, ClosureLimits, NegationCycles};

    let mut limits = ClosureLimits::default();
    limits.max_join_rows = rows;
    reason_n3_terms_with_limits(src, None, None, NegationCycles::Reject, limits)
}

#[test]
fn containment_charges_and_projects_each_nested_binding() {
    let src = format!(
        "@prefix : <{EX}>.
         :k :is {{ :s :says {{ :a :p :b, :c }} }}.
         {{ :k :is ?g. ?g log:includes {{ :s :says {{ :a :p ?v, ?w }} }} }} => {{ ?v :pairs ?w }}."
    );
    let run = |rows| with_join_limit(&src, rows);
    // One fact join, two containment matches and two firings.
    assert!(run(4).err().unwrap().contains("max_join_rows"));
    let rows = run(5).unwrap().derived;
    assert_eq!(rows.len(), 2);
    assert!(has(&rows, "b", "pairs", "c"));
    assert!(has(&rows, "c", "pairs", "b"));
}

#[test]
fn nested_formula_choices_respect_multiplicity_and_row_limits() {
    let src = format!(
        "@prefix : <{EX}>. :k :is ( {{ :s :says {{ :a :p :b, :c, :b }} }} ).
         {{ :k :is ( {{ :s :says {{ :a :p ?v, ?w, ?t }} }} ) }} => {{ ?v :pairs ?w }}."
    );
    let run = |rows| with_join_limit(&src, rows);
    // Three distinct assignments of the single :c and two copies of :b.
    assert!(run(2).err().unwrap().contains("max_join_rows"));
    assert!(run(5).err().unwrap().contains("max_join_rows"));
    let rows = run(6).unwrap().derived;
    assert_eq!(rows.len(), 3);
    for (v, w) in [("b", "b"), ("b", "c"), ("c", "b")] {
        assert!(has(&rows, v, "pairs", w));
    }
}

#[cfg(feature = "explain")]
#[test]
fn existential_proof_breaks_equal_binding_ties_by_stored_evidence() {
    use sparq_reason::n3::serialize::statement_keys;
    use sparq_reason::{why_n3_document, MaterializedN3Graph};

    let marker = [iri("hit"), iri("by"), iri("rule")];
    let expected = statement_keys(&[
        iri("r"),
        iri("holds"),
        Term::Formula(vec![
            [iri("a"), iri("p"), iri("b")],
            [iri("a"), iri("p"), iri("c")],
        ]),
    ]);
    for padding in [0, 6] {
        let extra: String = (0..padding)
            .map(|i| format!(":u{i} :kind :thing. "))
            .collect();
        let src = format!(
            "@prefix : <{EX}>.
             :r :holds {{ :a :p :b. :a :p :c }}.
             :r :holds {{ :a :p :c. :a :p :b }}.
             {{ :r ?pred {{ :a :p ?v. :a :p ?w }} }} => {{ :hit :by :rule. :hit :also _:b }}.
             {extra}"
        );
        for tree in [
            why_n3_document(&src, &marker, Default::default())
                .unwrap()
                .unwrap(),
            MaterializedN3Graph::new(&src, &[])
                .unwrap()
                .why(&marker)
                .unwrap(),
        ] {
            let [leaf, root] = tree.nodes() else {
                panic!("{tree:?}")
            };
            assert_eq!(root.premises, [0]);
            assert_eq!(leaf.key, expected, "{src}");
        }
    }
}

#[cfg(feature = "explain")]
#[test]
fn reordered_formula_join_keeps_the_stored_fact_in_the_proof() {
    use sparq_reason::n3::serialize::statement_keys;
    use sparq_reason::{why_n3_document, MaterializedN3Graph};

    let src = format!(
        "@prefix : <{EX}>.
         :choices :contains {{ :s :p :a. :s :p :b }}.
         {{ ?z :p :b }} => {{ ?z :q :c }}.
         {{ @forAll :x. :choices :contains {{ :s :p ?v. :s :p ?w }}.
            {{ :x :p ?v }} => {{ :x :q :c }} }} => {{ :hit :by :rule }}."
    );
    let marker = [iri("hit"), iri("by"), iri("rule")];
    let support = statement_keys(&parser::parse(&src).unwrap().facts[0]);
    for tree in [
        why_n3_document(&src, &marker, Default::default())
            .unwrap()
            .unwrap(),
        MaterializedN3Graph::new(&src, &[])
            .unwrap()
            .why(&marker)
            .unwrap(),
    ] {
        let [fact, rule, root] = tree.nodes() else {
            panic!("{tree:?}")
        };
        assert_eq!(fact.key, support);
        assert_eq!(fact.rule, "asserted");
        assert_eq!(rule.rule, "asserted");
        assert_eq!(root.premises, [0, 1]);
    }
}

#[test]
fn quantified_implications_require_independent_variables_across_both_sides() {
    let data = "{ ?z :p :b } => { ?z :q :b }.";
    for (premise, expected) in [
        ("@forAll :x. { :x :p :b } => { :x :q :b }", true),
        ("@forAll :x. { ?v :p :b } => { :x :q :b }", false),
        ("@forAll :x. { :x :p :b } => { ?v :q :b }", false),
        ("@forAll :x, :y. { :x :p :b } => { :y :q :b }", false),
        ("@forAll :x. { :x :p :b } => { :x :q :c }", false),
    ] {
        query_parity(data, premise, expected);
        #[cfg(feature = "compiled-rules")]
        {
            let src = format!("@prefix : <{EX}>. {data} {{ {premise} }} => {{ :hit :by :rule }}.");
            check_compiled_implication(&src, EX, ["hit", "by", "rule"], expected, 2);
        }
    }
    for (data, expected) in [
        ("@forAll :z. { :z :p :b } => { :z :q :b }.", true),
        ("{ :a :p :b } => { :a :q :b }.", false),
        (
            "{ @forAll :z. :z :p :b } => { @forAll :z. :z :q :b }.",
            false,
        ),
        ("{ ?z :p :b } => { ?w :q :b }.", false),
    ] {
        query_parity(data, "@forAll :x. { :x :p :b } => { :x :q :b }", expected);
    }
}

#[test]
fn implication_pairings_survive_later_constraints_in_either_order() {
    for left in ["?z :p :b. ?w :p :b", "?w :p :b. ?z :p :b"] {
        for (right, premise) in [
            // The right side requires :x to match ?w.
            (
                "?w",
                "@forAll :x, :y. { :x :p :b. :y :p :b } => { :x :q :b }",
            ),
            // Both pairings match the right side, but ?v aliases :x in one.
            ("?z", "@forAll :x. { :x :p :b. ?u :p :b } => { ?v :q :b }"),
        ] {
            let data = format!("{{ {left} }} => {{ {right} :q :b }}.");
            let src = format!("@prefix : <{EX}>. {data} {{ {premise} }} => {{ :hit :by :rule }}.");
            query_parity(&data, premise, true);
            // A missed match would make negation derive a false positive.
            let negation = "{ ?g log:notIncludes { :hit :by :rule } } => { :bad :is :true }.";
            let query = format!("@prefix : <{EX}>. {negation}");
            assert!(sparq_reason::reason_n3_query_terms(&src, &query)
                .unwrap()
                .is_empty());
            let doc = format!("{src} {negation}");
            let want = [[iri("hit"), iri("by"), iri("rule")]];
            assert_eq!(reason_n3_terms(&doc, None).unwrap().facts, want);
            assert_eq!(
                sparq_reason::MaterializedN3Graph::new(&doc, &[])
                    .unwrap()
                    .closure(),
                want
            );
            #[cfg(feature = "compiled-rules")]
            check_compiled_implication(&doc, EX, ["hit", "by", "rule"], true, 3);
        }
    }
}

#[test]
fn implication_projects_every_binding_and_joins_on_each() {
    for (rule, pattern) in [
        (
            "{ ?z :p :a. ?z :p :c } => { ?z :q :b }",
            "{ :x :p ?u. :x :p ?v } => { :x :q :b }",
        ),
        (
            "{ ?z :q :b } => { ?z :p :a. ?z :p :c }",
            "{ :x :q :b } => { :x :p ?u. :x :p ?v }",
        ),
        (
            "{ :s :says { ?z :p :a. ?z :p :c } } => { ?z :q :b }",
            "{ :s :says { :x :p ?u. :x :p ?v } } => { :x :q :b }",
        ),
    ] {
        let data = format!("@prefix : <{EX}>. {rule}.");
        let premise = format!("@forAll :x. {pattern}");
        let query = format!("@prefix : <{EX}>. {{ {premise} }} => {{ ?u :pairs ?v }}.");
        let src = format!("{data} {query}");
        for rows in [
            sparq_reason::reason_n3_query_terms(&data, &query).unwrap(),
            reason_n3_terms(&src, None).unwrap().derived,
            sparq_reason::MaterializedN3Graph::new(&src, &[])
                .unwrap()
                .closure(),
        ] {
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert!(has(&rows, "a", "pairs", "c") && has(&rows, "c", "pairs", "a"));
        }
        // A later join first sees :c in a delta. It must still be eligible to seed.
        let more = format!("{data} :start :is :on. {{ :start :is :on }} => {{ :c :is :chosen }}.");
        query_parity(&more, &format!("{premise}. ?u :is :chosen"), true);
    }
}

#[test]
fn implication_search_charges_each_match_and_shares_one_step_budget() {
    let src = format!(
        "@prefix : <{EX}>.
         {{ ?z :p :a. ?z :p :b }} => {{ ?z :q :b }}.
         {{ @forAll :x. {{ :x :p ?u. :x :p ?v }} => {{ :x :q :b }} }} => {{ :s :saw ?u }}."
    );
    let run = |rows| with_join_limit(&src, rows);
    // Two matches and two firings.
    assert!(run(3).err().unwrap().contains("max_join_rows"));
    assert_eq!(run(4).unwrap().derived.len(), 2);

    // Every left-side permutation is consistent, but none can match the right.
    // Exhaustion must not allow a negation to infer absence.
    let left: String = (0..10).map(|i| format!("?z :p :a{i}. ")).collect();
    let pattern: String = (0..10).map(|i| format!(":x :p ?v{i}. ")).collect();
    let doc = format!(
        "@prefix : <{EX}>.
         {{ {left} }} => {{ ?z :q :b }}.
         {{ @forAll :x. {{ {pattern} }} => {{ :x :q :c }} }} => {{ :test :has :match }}.
         {{ ?g log:notIncludes {{ :test :has :match }} }} => {{ :hit :by :rule }}."
    );
    let cut = "formula unification exhausted its step budget";
    assert!(reason_n3_terms(&doc, None).err().unwrap().contains(cut));
    #[cfg(feature = "compiled-rules")]
    assert!(sparq_reason::n3::compiled::compile(&doc)
        .unwrap_err()
        .contains(cut));
}

#[test]
fn derived_implication_is_a_fact_but_cannot_prove_a_quantified_implication() {
    let rule = "{ ?z :p :b } => { ?z :q :b }";
    let data = format!(":flag :is :on. {{ :flag :is :on }} => {{ {rule} }}.");
    let premise = "@forAll :x. { :x :p :b } => { :x :q :b }";
    query_parity(&data, "?s log:implies ?o", true);
    query_parity(&data, premise, false);
    query_parity(&format!("{rule}."), premise, true);
}

#[cfg(feature = "explain")]
#[test]
fn an_inserted_rule_cannot_supply_the_proof_of_an_equal_derived_fact() {
    use sparq_reason::MaterializedN3Graph;

    let src = format!(
        "@prefix : <{EX}>. :flag :is :on.
         {{ :flag :is :on }} => {{ {{ :a :p :b }} => {{ :a :q :b }} }}."
    );
    let fact = parser::parse(&src)
        .unwrap()
        .rules
        .remove(0)
        .conclusion
        .remove(0);
    let mut graph = MaterializedN3Graph::new(&src, std::slice::from_ref(&fact)).unwrap();
    let proof = graph.why(&fact).unwrap();
    let [flag, derived] = proof.nodes() else {
        panic!("{proof:?}")
    };
    assert_eq!(flag.rule, "asserted");
    assert_eq!(derived.rule, "n3-rule-0");
    assert_eq!(derived.premises, [0]);
    graph.delete(&[[iri("flag"), iri("is"), iri("on")]]);
    assert!(graph.why(&fact).is_none());
}

#[cfg(feature = "explain")]
#[test]
fn a_derived_implication_keeps_its_fact_proof_even_when_also_asserted_as_a_rule() {
    use sparq_reason::n3::serialize::statement_keys;
    use sparq_reason::{why_n3_document, MaterializedN3Graph, ProofTree};

    let marker = [iri("hit"), iri("by"), iri("rule")];
    let flag = [iri("flag"), iri("is"), iri("on")];
    let lookup = "{ :x :m :b } => { :x :n :b }";
    // The second case proves the ordinary join in a separate firing so
    // its ?s and ?o can mention ?z without aliasing the premise binder.
    for (derived, join, extra) in [
        ("{ :a :p :b } => { :a :q :b }", "?s log:implies ?o", ""),
        (
            "{ ?z :m :b } => { ?z :n :b }",
            ":seen :as :fact",
            "{ ?s log:implies ?o } => { :seen :as :fact }.",
        ),
    ] {
        for (first, second) in [(lookup, join), (join, lookup)] {
            let rules = format!(
                "@prefix : <{EX}>.
                 {{ :a :p :b }} => {{ :a :q :b }}.
                 {{ :flag :is :on }} => {{ {derived} }}.
                 {{ ?z :m :b }} => {{ ?z :n :b }}.
                 {{ @forAll :x. {first}. {second} }} => {{ :hit :by :rule }}. {extra}"
            );
            let src = format!("{rules} :flag :is :on.");
            let check = |tree: ProofTree| {
                let nodes = tree.nodes();
                assert_eq!(
                    nodes.len(),
                    if extra.is_empty() { 4 } else { 5 },
                    "{tree:?}"
                );
                let root = nodes.last().unwrap();
                assert_eq!(root.rule, "n3-rule-3");
                let [left, right] = root.premises[..] else {
                    panic!("{tree:?}")
                };
                let (rule, fact) = if first == lookup {
                    (left, right)
                } else {
                    (right, left)
                };
                assert_eq!(nodes[rule as usize].rule, "asserted");
                let mut step = &nodes[fact as usize];
                if !extra.is_empty() {
                    assert_eq!(step.rule, "n3-rule-4");
                    let [ix] = step.premises[..] else {
                        panic!("{tree:?}")
                    };
                    step = &nodes[ix as usize];
                }
                assert_eq!(step.rule, "n3-rule-1");
                let [leaf] = step.premises[..] else {
                    panic!("{tree:?}")
                };
                assert_eq!(nodes[leaf as usize].rule, "asserted");
                assert_eq!(nodes[leaf as usize].key, statement_keys(&flag));
                assert_eq!(nodes[rule as usize].key == step.key, !extra.is_empty());
            };
            check(
                why_n3_document(&src, &marker, Default::default())
                    .unwrap()
                    .unwrap(),
            );
            let mut graph = MaterializedN3Graph::new(&src, &[]).unwrap();
            check(graph.why(&marker).unwrap());
            graph.delete(std::slice::from_ref(&flag));
            assert!(!graph.contains(&marker));
            assert!(graph.why(&marker).is_none());
            assert!(why_n3_document(&rules, &marker, Default::default())
                .unwrap()
                .is_none());
        }
    }
}

#[cfg(feature = "explain")]
#[test]
fn implication_proof_names_the_asserted_statement_until_retracted() {
    use sparq_reason::n3::serialize::statement_keys;
    use sparq_reason::{why_n3_document, MaterializedN3Graph, ProofTree};

    let check = |tree: ProofTree, support: &[Term; 3], rule: &str| {
        let [leaf, root] = tree.nodes() else {
            panic!("{tree:?}")
        };
        assert_eq!(leaf.rule, "asserted");
        assert_eq!(leaf.key, statement_keys(support));
        assert!(leaf.premises.is_empty());
        assert_eq!(root.rule, rule);
        assert_eq!(root.premises, [0]);
    };
    let src = include_str!("fixtures/quantification/nested_universal.n3");
    let candidate = parser::parse(src).unwrap().rules.remove(0);
    let support = [
        Term::Formula(candidate.premise),
        Term::Iri(parser::LOG_IMPLIES.into()),
        Term::Formula(candidate.conclusion),
    ];
    let marker = w3c_success();
    check(
        why_n3_document(src, &marker, Default::default())
            .unwrap()
            .unwrap(),
        &support,
        "n3-rule-1",
    );

    // The matching pattern lists the statements in the opposite order.
    let rules = format!(
        "@prefix : <{EX}>. {{ @forAll :x. {{ :x :p :b. :a :is :on }} => {{ :x :q :b }} }} => {{ :hit :by :rule }}."
    );
    let z = Term::Var("z".into());
    let support = [
        Term::Formula(vec![
            [iri("a"), iri("is"), iri("on")],
            [z.clone(), iri("p"), iri("b")],
        ]),
        Term::Iri(parser::LOG_IMPLIES.into()),
        Term::Formula(vec![[z, iri("q"), iri("b")]]),
    ];
    let marker = [iri("hit"), iri("by"), iri("rule")];
    let mut graph = MaterializedN3Graph::new(&rules, &[]).unwrap();
    assert!(graph.why(&marker).is_none());
    graph.insert(std::slice::from_ref(&support));
    assert!(graph.contains(&marker));
    check(graph.why(&marker).unwrap(), &support, "n3-rule-0");
    graph.delete(&[support]);
    assert!(!graph.contains(&marker));
    assert!(graph.why(&marker).is_none());
}

#[test]
fn an_implication_witness_cannot_escape_its_scope() {
    query_parity(
        "@forSome :w. { ?z :p :w } => { ?z :q :w }.",
        "@forAll :x. { :x :p ?v } => { :x :q ?v }",
        false,
    );
}

#[test]
fn a_quoted_rule_keeps_its_conclusion_binder_in_a_closure() {
    for (object, expected) in [(":x :q ?v", false), ("@forAll :inner. :x :q :inner", true)] {
        let body = format!(
            "{{ @forAll :z. {{ :z :p :b }} => {{ @forAll :inner. :z :q :inner }}. \
             {{ @forAll :x. {{ :x :p :b }} => {{ {object} }} }} => {{ :hit :by :rule }} }}"
        );
        assert_eq!(fires_in_closure(&body), expected, "{body}");
    }
}

#[test]
fn a_closure_requires_its_own_universal_for_facts_and_implications() {
    // EYE v11.23.2 misses even the formula-local fact here. Our closure
    // treats a declaration on that formula as local evidence.
    for statement in [":z :p :b", "{ :z :p :b } => { :z :q :b }"] {
        let premise = statement.replace(":z", ":x");
        let body = format!("{statement}. {{ @forAll :x. {premise} }} => {{ :hit :by :rule }}");
        for (data, expected) in [
            (format!("@forAll :z. :k :is {{ {body} }}."), false),
            (format!(":k :is {{ {} }}.", body.replace(":z", "?z")), false),
            (format!(":k :is {{ @forAll :z. {body} }}."), true),
        ] {
            for query in [
                ":k :is ?f. ?f log:supports { :hit :by :rule }",
                ":k :is ?f. ?f log:conclusion ?g. ?g log:includes { :hit :by :rule }",
            ] {
                query_parity(&data, query, expected);
            }
        }
    }
}

#[test]
fn rule_evidence_does_not_enter_ordinary_joins() {
    let data = "{ ?z :p :b } => { ?z :q :b }. \
                { @forAll :x. { :x :p :b } => { :x :q :b } } => { :test :was :successful }.";
    query_parity(data, "?s log:implies ?o", false);
    let src = format!("@prefix : <{EX}>. {data} {{ ?s ?p ?o }} => {{ :saw :predicate ?p }}.");
    let facts = reason_n3_terms(&src, None).unwrap().facts;
    assert!(has(&facts, "saw", "predicate", "was"));
    assert!(!facts.contains(&[
        iri("saw"),
        iri("predicate"),
        Term::Iri(parser::LOG_IMPLIES.into())
    ]));
}

#[test]
fn inline_containment_universals_match_only_the_same_binder() {
    for (scope, identical) in [
        ("{ :c :p :b }", false),
        ("{ @forAll :z. :z :p :b }", false),
        ("{ @forAll :x. :x :p :b }", true),
    ] {
        for op in ["includes", "notIncludes", "supports"] {
            let premise = format!("{scope} log:{op} {{ @forAll :x. :x :p :b }}");
            query_parity("", &premise, identical != (op == "notIncludes"));
        }
    }
    query_parity(
        "",
        "{ @forAll :x. :a :says { :x :p :b } } log:includes { @forAll :x. :a :says { :x :p :b } }",
        true,
    );
}

const RIGID_GUARD: &str =
    "{ ?s :kind :item. ?scope log:notIncludes { @forAll :x. :x :p ?s } } => { ?s :ok :yes }.";

#[test]
fn incremental_rigid_guard_survives_insert_and_delete() {
    use sparq_reason::{MaterializedN3Graph, N3Mode};
    let src = format!("@prefix : <{EX}>. :a :kind :item. {RIGID_GUARD}");
    let mut g = MaterializedN3Graph::new(&src, &[]).unwrap();
    let marker = [iri("a"), iri("ok"), iri("yes")];
    let instance = [iri("c"), iri("p"), iri("a")];
    assert_eq!(g.mode(), N3Mode::Counting);
    assert!(g.contains(&marker));
    g.insert(std::slice::from_ref(&instance));
    assert!(g.contains(&marker));
    assert_eq!(g.mode(), N3Mode::Counting);
    g.delete(&[instance]);
    assert!(g.contains(&marker));
    for op in ["includes", "notIncludes"] {
        let premise = format!("?scope log:{op} {{ @forAll :x. :x :p :a }}");
        query_parity(":c :p :a.", &premise, op == "notIncludes");
    }
}

#[cfg(feature = "compiled-rules")]
#[test]
fn rigid_triple_component_preserves_ordinary_head_bindings() {
    use sparq_reason::n3::compiled::{compile, eval};
    for (binder, subject, expected) in [("@forAll :x.", ":x", false), ("", "?x", true)] {
        let src = format!(
            "@prefix : <{EX}>. :a :p <<( :b :knows :c )>>.
             {{ ?g log:includes {{ {binder} :a :p <<( {subject} :knows ?v )>> }} }} => {{ :a :saw ?v }}."
        );
        let marker = [iri("a"), iri("saw"), iri("c")];
        assert_eq!(
            reason_n3_terms(&src, None).unwrap().facts.contains(&marker),
            expected
        );
        assert_eq!(
            sparq_reason::MaterializedN3Graph::new(&src, &[])
                .unwrap()
                .contains(&marker),
            expected
        );
        let mut dict = sparq_core::dict::Dict::new();
        let got = eval(&mut dict, &[], &compile(&src).unwrap()).unwrap();
        let ids = ["a", "saw", "c"].map(|v| dict.intern_iri(&format!("{EX}{v}")));
        assert_eq!(got.contains(&ids), expected);
        assert_eq!(got.len(), 1 + usize::from(expected));
    }
    // A rigid component must not mask an invalid sibling.
    let bad = format!(
        "@prefix : <{EX}>.
         {{ ?g log:includes {{ @forAll :x. :a :p <<( :x 42 ?v )>> }} }} => {{ :a :saw ?v }}."
    );
    assert!(compile(&bad).unwrap_err().contains("predicate"));
}

#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_containment_keeps_formula_universals_rigid() {
    use sparq_reason::n3::compiled::{compile, eval, intern_facts};
    let src = format!(
        "@prefix : <{EX}>. {RIGID_GUARD}
         {{ ?s :kind :item. ?scope log:includes {{ @forAll :x. :x :p ?s }} }} => {{ ?s :bad :yes }}.
         {{ ?s :kind :item. ?scope log:includes {{ ?v :p ?s }} }} => {{ ?s :saw ?v }}."
    );
    let rules = compile(&src).unwrap();
    let mut dict = sparq_core::dict::Dict::new();
    let data = format!("@prefix : <{EX}>. :a :kind :item. :c :p :a.");
    let facts = intern_facts(&mut dict, &data).unwrap();
    let got = eval(&mut dict, &facts, &rules).unwrap();
    let mut ids = |t: [&str; 3]| t.map(|v| dict.intern_iri(&format!("{EX}{v}")));
    assert!(got.contains(&ids(["a", "ok", "yes"])));
    assert!(got.contains(&ids(["a", "saw", "c"])));
    assert!(!got.contains(&ids(["a", "bad", "yes"])));
    assert_eq!(got.len(), 4);
}

#[cfg(feature = "compiled-rules")]
#[test]
fn compiled_premise_universals_never_fire_on_ground_ids() {
    // A compiled store holds ground ids only, so the rule compiles and never fires, as the
    // text engine never fires it over ground facts. A document universal is refused.
    use sparq_reason::n3::compiled::{compile, eval, intern_facts};
    let rules = format!("@prefix : <{EX}>. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}. {{ :c :p :b }} => {{ :plain :rule :fires }}.");
    let compiled = compile(&rules).expect("compiles");
    let mut dict = sparq_core::dict::Dict::new();
    let facts = intern_facts(&mut dict, &format!("@prefix : <{EX}>. :c :p :b.")).expect("facts");
    let closure = eval(&mut dict, &facts, &compiled).expect("closure");
    assert_eq!(closure.len(), 2, "the fact and the plain rule's derivation only");
    let text = reason_n3_terms(&format!("{rules} :c :p :b."), None).expect("reasons").facts;
    assert!(!has(&text, "hit", "by", "rule") && has(&text, "plain", "rule", "fires"), "{text:?}");
    let stored = format!("@prefix : <{EX}>. @forAll :y. :y :p :b. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}.");
    assert!(compile(&stored).is_err());
}

#[cfg(feature = "explain")]
#[test]
fn a_premise_universal_firing_is_explained_by_the_stored_universal() {
    let src = format!("@prefix : <{EX}>. @forAll :y. :y :p :b. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}.");
    let proof = sparq_reason::why_n3_document(&src, &[iri("hit"), iri("by"), iri("rule")], sparq_reason::ExplainOpts::default())
        .expect("parses")
        .expect("derived");
    let nodes = proof.nodes();
    let root = nodes.last().expect("root");
    assert_eq!(root.premises.len(), 1, "{nodes:?}");
    let premise = &nodes[root.premises[0] as usize];
    assert_eq!(premise.rule, "asserted");
    assert!(premise.conclusion[1].contains("http://ex/p"), "{premise:?}");
}

#[test]
fn incremental_premise_universals_match_the_batch_engine() {
    // The counting path leaves such a rule to the batch engine, which fires it.
    let src = format!("@prefix : <{EX}>. @forAll :y. :y :p :b. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}.");
    let g = sparq_reason::MaterializedN3Graph::new(&src, &[]).expect("supported");
    assert!(g.fallback_reason().is_some_and(|r| r.contains("premise-local @forAll")), "{:?}", g.fallback_reason());
    assert!(g.contains(&[iri("hit"), iri("by"), iri("rule")]));
    // A ground fact inserted later does not prove it.
    let src = format!("@prefix : <{EX}>. {{ @forAll :x. :x :p :b }} => {{ :hit :by :rule }}.");
    let mut g = sparq_reason::MaterializedN3Graph::new(&src, &[]).expect("supported");
    assert_eq!(g.insert(&[[iri("c"), iri("p"), iri("b")]]), 1);
    assert!(g.contains(&[iri("c"), iri("p"), iri("b")]));
    assert!(!g.contains(&[iri("hit"), iri("by"), iri("rule")]));
}

#[test]
fn a_quoted_conclusion_keeps_its_own_binder() {
    // The quoted conclusion's binder is independent of the ordinary premise variable.
    let src = "{ ?x :p :b } => { :log :says { @forAll :x. :x :p :b } }.\n:c :p :b.\n\
               :want :is { @forAll :x. :x :p :b }.\n";
    let facts = closure(src);
    let want = facts.iter().find(|f| f[0] == iri("want")).expect("source fact")[2].clone();
    let said: Vec<&Term> = facts.iter().filter(|f| f[0] == iri("log")).map(|f| &f[2]).collect();
    assert_eq!(said, vec![&want], "one firing, quoting the formula unchanged: {facts:?}");
}

#[test]
fn copies_of_one_closed_formula_are_equal() {
    let src = ":a :p { @forAll :x. :x :q :z }.\n:b :p { @forAll :x. :x :q :z }.\n\
               { :a :p ?f. :b :p ?g. ?f log:equalTo ?g } => { :same :is :yes }.\n\
               { :a :p ?f. :b :p ?g. ?f log:notEqualTo ?g } => { :differ :is :yes }.\n";
    let facts = closure(src);
    assert!(has(&facts, "same", "is", "yes"), "{facts:?}");
    assert!(!has(&facts, "differ", "is", "yes"), "{facts:?}");
    // Nested: an inner mention of the outer binder is the same term in both copies.
    let src = ":a :p { @forAll :x. :x :q { :x :r :z } }.\n:b :p { @forAll :x. :x :q { :x :r :z } }.\n\
               { :a :p ?f. :b :p ?g. ?f log:equalTo ?g } => { :same :is :yes }.\n";
    assert!(has(&closure(src), "same", "is", "yes"));
    // And a quoted copy written as a rule pattern matches the fact.
    let src = ":a :p { @forAll :x. :x :q :z }.\n{ :a :p { @forAll :x. :x :q :z } } => { :quoted :match :yes }.\n";
    assert!(has(&closure(src), "quoted", "match", "yes"));
}

#[test]
fn a_nested_declaration_shadows_the_outer_one() {
    // `{ :x :r :z }` mentions the OUTER `:x` in the first formula and its OWN `:x` in the
    // second, so the two formulae differ (main read both as one variable: equal).
    let src = ":a :p { @forAll :x. :x :q { :x :r :z } }.\n\
               :b :p { @forAll :x. :x :q { @forAll :x. :x :r :z } }.\n\
               { :a :p ?f. :b :p ?g. ?f log:notEqualTo ?g } => { :shadow :distinct :yes }.\n";
    assert!(has(&closure(src), "shadow", "distinct", "yes"));
    let p = parser::parse(&format!("@prefix : <{EX}>.\n{}", src.lines().take(2).collect::<String>())).unwrap();
    let mut a = Vec::new();
    vars(&p.facts[0][2], &mut a);
    let mut b = Vec::new();
    vars(&p.facts[1][2], &mut b);
    assert_eq!(a[0], b[0], "the outer binder at the outer formula's top level");
    assert_ne!(a[1], b[1], "outer binder vs the inner formula's own binder: {a:?} {b:?}");
}

#[test]
fn a_quoted_universal_in_a_premise_matches_only_itself() {
    // `{ @forAll :x. :x :q :z }` in a premise is a closed quoted formula: it is not the
    // ground `{ :k :q :z }`, and a rule variable cannot bind to its bound `:x`.
    let src = ":a :says { :k :q :z }.\n{ :a :says { @forAll :x. :x :q :z } } => { :matched :ground :yes }.\n";
    assert!(!has(&closure(src), "matched", "ground", "yes"));
    let src = ":a :says { @forAll :x. :x :q :z }.\n{ :a :says { ?s :q :z } } => { :w :saw { ?s :r :z } }.\n";
    let facts = closure(src);
    assert!(!facts.iter().any(|f| f[0] == iri("w")), "a bound universal does not escape: {facts:?}");
}

#[test]
fn a_formula_s_own_universals_quantify_its_rules_under_log_conclusion() {
    let src = ":k :is { @forAll :x. :c :p :b. { :x :p :b } => { :x :q :b } }.\n\
               { :k :is ?f. ?f log:conclusion ?g. ?g log:includes { :c :q :b } } => { :closure :fires :yes }.\n";
    assert!(has(&closure(src), "closure", "fires", "yes"));
}

#[test]
fn a_nested_closure_keeps_the_enclosing_formula_s_universals() {
    // The inner closure mentions the OUTER formula's :x; it must not claim that binder.
    let src = ":k :is { @forAll :x. :a :says { :x :q :z }. { :a :says ?g. ?g log:conclusion ?h } => { :a :closed ?h } }.\n\
               { :k :is ?f. ?f log:conclusion ?c } => { :result :is ?c }.\n";
    let facts = closure(src);
    let result = facts.iter().find(|f| f[0] == iri("result")).expect("closed result");
    let Term::Formula(rows) = &result[2] else { panic!("formula result: {result:?}") };
    assert!(rows.contains(&[iri("a"), iri("closed"), Term::Formula(vec![
        [Term::Var(format!("__uf.1.{EX}x")), iri("q"), iri("z")]
    ])]), "{rows:?}");
}

#[test]
fn a_closure_keeps_universals_its_rules_assert_in_the_result_formula() {
    let src = ":k :is { :c :p :b. { :c :p :b } => { @forAll :x. :a :says { :x :q :z } } }.\n\
               { :k :is ?f. ?f log:conclusion ?c } => { :result :is ?c }.\n\
               { :k :is ?f. ?f log:supports { :a :says _:formula } } => { :supports :scoped :ok }.\n";
    let facts = closure(src);
    let result = facts.iter().find(|f| f[0] == iri("result")).expect("closed result");
    let Term::Formula(rows) = &result[2] else { panic!("formula result: {result:?}") };
    assert!(rows.contains(&[iri("a"), iri("says"), Term::Formula(vec![
        [Term::Var(format!("__uf.1.{EX}x")), iri("q"), iri("z")]
    ])]), "{rows:?}");
    assert!(has(&facts, "supports", "scoped", "ok"), "{facts:?}");
}

#[test]
fn document_level_for_all_is_unchanged() {
    let facts = closure("@forAll :x. { :x :p :b } => { :x :q :b }.\n:c :p :b.\n");
    assert!(has(&facts, "c", "q", "b"), "{facts:?}");
    let p = parser::parse(&format!("@prefix : <{EX}>. @forAll :x. :a :p {{ :x :q :z }}. {{ :x :p :b }} => {{ :x :q :b }}.")).unwrap();
    let want = Term::Var(format!("__ua.{EX}x"));
    let mut v = Vec::new();
    vars(&p.facts[0][2], &mut v);
    assert_eq!(v, vec![format!("__ua.{EX}x")]);
    assert_eq!(p.rules[0].premise[0][0], want);
    assert_eq!(p.rules[0].conclusion[0][0], want);
}

#[test]
fn no_generated_binder_reaches_a_derived_fact() {
    let src = "{ ?x :p :b } => { @forAll :z. :z :q :b. :r :s { @forAll :y. :y :t ?x } }.\n:c :p :b.\n";
    let facts = closure(src);
    assert!(facts.iter().any(|f| f[0] == iri("r")), "the rule fired: {facts:?}");
    for f in &facts {
        let mut v = Vec::new();
        f.iter().for_each(|t| vars(t, &mut v));
        assert!(v.iter().all(|n| !n.starts_with("__up.") && !n.starts_with("__uc.")), "{f:?}");
    }
}

#[test]
fn formula_level_universals_round_trip_through_pass_all() {
    let src = format!(
        "@prefix : <{EX}>.\n:a :p {{ @forAll :x. :x :q {{ @forAll :x. :x :r :z }} }}.\n\
         {{ ?x :p :b }} => {{ @forAll :x. :x :q :b. :log :says {{ @forAll :x. :x :p :b }} }}.\n:c :p :b.\n"
    );
    let doc = reason_n3_pass_all(&src, RuleVars::N3).expect("pass-all writes formula-level universals");
    assert!(!doc.contains("__u"), "no engine-internal name: {doc}");
    assert!(doc.contains("{ @forAll <http://ex/x> ."), "declared inside its formula: {doc}");
    let (a, b) = (parser::parse(&src).unwrap(), parser::parse(&doc).unwrap());
    assert_eq!(a.rules.len(), b.rules.len());
    assert_eq!(a.rules[0].premise, b.rules[0].premise, "{doc}");
    assert_eq!(a.rules[0].conclusion, b.rules[0].conclusion, "{doc}");
    assert_eq!(doc, reason_n3_pass_all(&doc, RuleVars::N3).expect("round two"));
}

/// Aggregation clauses reached through a variable: [`validate_rule_quantifiers`] cannot see
/// them in the rule text, so `log:forAllIn` / `log:collectAllIn` check the bound clause
/// before evaluating it and fail the run with the same error (a quantified clause would
/// otherwise have no solutions and `log:forAllIn` would hold vacuously).
fn bound_clause_cases() -> Vec<String> {
    [
        // A formula scope: a store scope over a variable clause is already refused by
        // stratification (it cannot pin the clause's predicates).
        // The whole clause list is a variable's value.
        ":cfg :clauses ( { @forAll :x. :x :p :b } { :a :p :b } ). \
         { :cfg :clauses ?cs. ?cs log:forAllIn { :a :p :b } } => { :hit :by :rule }.",
        ":cfg :clauses ( { :a :p :b } { @forAll :x. :x :p :b } ). \
         { :cfg :clauses ?cs. ?cs log:forAllIn { :a :p :b } } => { :hit :by :rule }.",
        // A variable clause inside a written list.
        ":cfg :clause { @forAll :x. :x :p :b }. \
         { :cfg :clause ?c. ( ?c { :a :p :b } ) log:forAllIn { :a :p :b } } => { :hit :by :rule }.",
        ":cfg :clause { @forAll :x. :x :p :b }. \
         { :cfg :clause ?c. ( :t ?c ?l ) log:collectAllIn { :a :p :b } } => { :got :list ?l }.",
        // A variable subject.
        ":cfg :query ( :t { @forAll :x. :x :p :b } :out ). \
         { :cfg :query ?q. ?q log:collectAllIn { :a :p :b } } => { :hit :by :rule }.",
    ]
    .iter()
    .map(|src| format!("@prefix : <{EX}>. :a :p :b. {src}"))
    .collect()
}

#[test]
fn a_bound_quantified_aggregation_clause_is_rejected() {
    for src in bound_clause_cases() {
        assert_eq!(reason_n3_terms(&src, None).err().expect("rejected"), QUANTIFIER_ERROR, "{src}");
    }
}

#[test]
fn a_bound_quantified_aggregation_clause_fails_the_incremental_graph() {
    for src in bound_clause_cases() {
        // The graph reasons over base facts given as terms; the document's facts go there.
        let base = parser::parse(&src).expect("parses").facts;
        // Its first materialization reaches the clause and refuses the document.
        let err = sparq_reason::MaterializedN3Graph::new(&src, &base).err().expect("rejected");
        assert!(err.starts_with(QUANTIFIER_ERROR), "{src}: {err}");
    }
}

/// The `log:collectAllIn` template and a value bound into a written clause are values, not
/// matching clauses: a closed quantified formula there keeps identity matching.
#[test]
fn a_quantified_template_or_bound_value_is_collected() {
    let quoted = |facts: &[[Term; 3]], s: &str, p: &str| {
        facts.iter().any(|f| {
            f[0] == iri(s)
                && f[1] == iri(p)
                && matches!(&f[2], Term::List(ms) if matches!(&ms[..], [Term::Formula(ts)] if ts.len() == 1))
        })
    };
    let facts = closure(
        ":a :p :b. { ( { @forAll :x. :x :q :b } { :a :p :b } ?l ) log:collectAllIn ?scope } => { :got :list ?l }.",
    );
    assert!(quoted(&facts, "got", "list"), "{facts:?}");
    let facts = closure(
        ":a :says { @forAll :x. :x :q :z }. { ( ?f { :a :says ?f } ?l ) log:collectAllIn ?scope } => { :got :saw ?l }.",
    );
    assert!(quoted(&facts, "got", "saw"), "{facts:?}");
}

/// A `log:includes` / `log:notIncludes` pattern reached through a variable: a quantified
/// formula arriving this way is still refused when the builtin is evaluated.
fn bound_pattern_cases(pattern: &str) -> Vec<String> {
    ["includes", "notIncludes"]
        .iter()
        .flat_map(|op| {
            [
                format!("{{ :cfg :pat ?f. {{ :a :p :b }} log:{op} ?f }} => {{ :hit :by :rule }}."),
                // The store as the scope.
                format!("{{ :cfg :pat ?f. ?scope log:{op} ?f }} => {{ :hit :by :rule }}."),
            ]
        })
        .map(|rule| format!("@prefix : <{EX}>. :a :p :b. :cfg :pat {pattern}. {rule}"))
        .collect()
}

#[test]
fn a_bound_quantified_containment_pattern_is_rejected() {
    for src in bound_pattern_cases("{ @forAll :x. :x :p :b }") {
        assert_eq!(reason_n3_terms(&src, None).err().expect("rejected"), QUANTIFIER_ERROR, "{src}");
        let base = parser::parse(&src).expect("parses").facts;
        let err = sparq_reason::MaterializedN3Graph::new(&src, &base).err().expect("rejected");
        assert!(err.starts_with(QUANTIFIER_ERROR), "{src}: {err}");
    }
}

/// A bound pattern without a formula-level universal is not refused.
#[test]
fn a_bound_unquantified_containment_pattern_is_not_refused() {
    for src in bound_pattern_cases("{ :c :p :b }") {
        assert!(reason_n3_terms(&src, None).is_ok(), "{src}");
        let base = parser::parse(&src).expect("parses").facts;
        let g = sparq_reason::MaterializedN3Graph::new(&src, &base).expect("accepted");
        assert_eq!(g.stratification_warning(), None, "{src}");
    }
}

/// GH #6851 review: a template stays a value however deep its aggregation sits — here
/// inside another aggregation's clause — so its own universal is allowed there too.
#[test]
fn a_quantified_template_nested_in_a_clause_is_collected() {
    let src = ":a :p :b.
        {
          ( ?inner {
              ( { @forAll :x. :x :q :b } { :a :p :b } ?inner ) log:collectAllIn ?scope
            } ?outer ) log:collectAllIn ?scope
        } => { :got :list ?outer }.";
    let facts = closure(src);
    let template = parser::parse(&format!("@prefix : <{EX}>. :t :is {{ @forAll :x. :x :q :b }}."))
        .expect("parses")
        .facts[0][2]
        .clone();
    let want = [iri("got"), iri("list"), Term::List(vec![Term::List(vec![template])])];
    assert!(facts.contains(&want), "{facts:?}");
    let base = parser::parse(&format!("@prefix : <{EX}>. {src}")).expect("parses").facts;
    assert!(sparq_reason::MaterializedN3Graph::new(&format!("@prefix : <{EX}>. {src}"), &base).is_ok());
}

/// A containment pattern is a clause, but a formula quoted INSIDE it is a value, matched
/// by identity like a quoted formula anywhere in a premise: its own universal is allowed.
#[test]
fn a_quoted_formula_inside_a_containment_pattern_matches_by_identity() {
    let facts = closure(
        ":k :is { :a :says { @forAll :x. :x :p :b } }.
         { :k :is ?f. ?f log:includes { :a :says { @forAll :x. :x :p :b } } } => { :hit :by :identity }.
         { :k :is ?f. ?f log:includes { :a :says { :c :p :b } } } => { :hit :by :instance }.",
    );
    assert!(has(&facts, "hit", "by", "identity"), "{facts:?}");
    assert!(!has(&facts, "hit", "by", "instance"), "{facts:?}");
}

/// GH #6851 review: a document parsed at run time becomes a quoted formula, so its
/// top-level `@forAll` binds in that formula — the same term as the inline spelling.
#[test]
fn a_parsed_document_s_universal_is_its_formula_s_own() {
    let src = ":f :is { @forAll :x. :x :p :b }.
        { :f :is ?f. \"@prefix : <http://ex/>. @forAll :x. :x :p :b.\" log:parsedAsN3 ?g.
          ?f log:equalTo ?g } => { :parsed :equals :inline }.
        { :f :is ?f. \"@prefix : <http://ex/>. @forAll :x. { :x :p :b } => { :x :q :b }.\" log:parsedAsN3 ?g.
          { @forAll :x. { :x :p :b } => { :x :q :b } } log:equalTo ?g } => { :parsed :equals :inlineRule }.";
    let facts = closure(src);
    assert!(has(&facts, "parsed", "equals", "inline"), "{facts:?}");
    assert!(has(&facts, "parsed", "equals", "inlineRule"), "{facts:?}");
    // A formula fact under a DOCUMENT-level `@forAll` is a different term: its `:x` is
    // bound outside the formula.
    let facts = closure(
        "@forAll :x. :f :is { :x :p :b }.
         { :f :is ?f. \"@prefix : <http://ex/>. @forAll :x. :x :p :b.\" log:parsedAsN3 ?g.
           ?f log:notEqualTo ?g } => { :parsed :differs :fromDocumentLevel }.",
    );
    assert!(has(&facts, "parsed", "differs", "fromDocumentLevel"), "{facts:?}");
    // log:semantics parses the same way.
    let sem = format!(
        "@prefix : <{EX}>. :f :is {{ @forAll :x. :x :p :b }}.
         {{ :f :is ?f. <http://doc/d> log:semantics ?g. ?f log:equalTo ?g }} => {{ :sem :equals :inline }}."
    );
    let resolver = |iri: &str| (iri == "http://doc/d").then(|| format!("@prefix : <{EX}>. @forAll :x. :x :p :b."));
    let facts = sparq_reason::n3::reason_n3_terms_with_resolver(&sem, None, Some(&resolver as &sparq_reason::n3::Resolver))
        .expect("reasons")
        .facts;
    assert!(has(&facts, "sem", "equals", "inline"), "{facts:?}");
}

/// GH #6851 review: a parsed document bound as an aggregation clause is a quantified clause,
/// refused like the inline one.
#[test]
fn a_parsed_quantified_clause_is_rejected() {
    for rule in [
        "( :t ?c ?l ) log:collectAllIn { :a :p :b }",
        "( ?c { :a :p :b } ) log:forAllIn { :a :p :b }",
        "{ :a :p :b } log:includes ?c",
    ] {
        let src = format!(
            "@prefix : <{EX}>. :a :p :b.
             {{ \"@prefix : <http://ex/>. @forAll :x. :x :p :b.\" log:parsedAsN3 ?c. {rule} }} => {{ :hit :by :rule }}."
        );
        assert_eq!(reason_n3_terms(&src, None).err().expect("rejected"), QUANTIFIER_ERROR, "{src}");
    }
}

/// Whether `premise`, with `?y` bound to what `subject` states and `?f` to its value,
/// lets the rule conclude `:c :says ?f`, in the text engine and the incremental one.
fn says(data: &str, premise: &str) -> bool {
    let src = format!(
        "@prefix : <{EX}>.\n@prefix log: <http://www.w3.org/2000/10/swap/log#>.\n\
         @prefix list: <http://www.w3.org/2000/10/swap/list#>.\n\
         @prefix math: <http://www.w3.org/2000/10/swap/math#>.\n\
         @prefix string: <http://www.w3.org/2000/10/swap/string#>.\n\
         {data}\n{{ ?y :k ?f. {premise} }} => {{ :c :says ?f }}.\n"
    );
    let said = |facts: &[[Term; 3]]| facts.iter().any(|f| f[0] == iri("c") && f[1] == iri("says"));
    let naive = said(&closure(&src));
    let graph = sparq_reason::MaterializedN3Graph::new(&src, &[]).expect("incremental reasons");
    let incremental: Vec<_> = graph.closure();
    assert_eq!(said(&incremental), naive, "the engines disagree: {src}");
    naive
}

/// GH #7733: `∀z. z :k { z :p :b }` and a filter that some values of `z` pass and others do
/// not. The conclusion would still be quantified over all of them.
#[test]
fn a_filter_on_an_uninstantiated_universal_is_undecided() {
    let universal = "@forAll :z. :z :k { :z :p :b }.";
    assert!(says(universal, ""), "without a filter the conclusion holds for every value");
    for filter in [
        "?y log:notEqualTo :m.",
        ":m log:notEqualTo ?y.",
        "?y log:equalTo :m.",
        "( ?y :a ) log:notEqualTo ( :m :a ).",
        "<<( ?y :p :b )>> log:notEqualTo <<( :m :p :b )>>.",
        "?f log:notEqualTo { :m :p :b }.",
        // Both statements are the one statement of the other formula for one value.
        "?f log:notEqualTo { :m :p :b. :m :p :b }.",
        "?y math:notEqualTo 3.",
        "?y math:lessThan 3.",
        "?y string:notEqualIgnoringCase \"m\".",
        "?y string:notMatches \"m\".",
        // The negation of an undecided filter is undecided, and so is its negation.
        "?SCOPE log:notIncludes { ?y log:equalTo :m }.",
        "?SCOPE log:notIncludes { ?y log:notEqualTo :m }.",
        "?SCOPE log:notIncludes { ?y math:lessThan 3 }.",
        "?SCOPE log:notIncludes { ?SCOPE log:notIncludes { ?y log:equalTo :m } }.",
        "( { ?y log:equalTo :m } { :c :never :c } ) log:forAllIn ?SCOPE.",
        "( :t { ?y log:equalTo :m } () ) log:collectAllIn ?SCOPE.",
        // The value of `?new` doesn't settle the rest.
        "?SCOPE log:notIncludes { ( ?new ?y ) log:equalTo ( 1 :m ) }.",
        "?SCOPE log:notIncludes { ( 1 :m ) log:equalTo ( ?new ?y ) }.",
        // The item to remove, and the list that is cut.
        "( ( ?y 2 ) :m ) list:remove ?l.",
        "( ( 1 2 ) ?y ) list:remove ?l.",
        "( ( ?y 2 ) 2 ) list:remove ( ?y ).",
        "?SCOPE log:notIncludes { ( ( ?y 2 ) :m ) list:remove ( 2 ) }.",
        "?SCOPE log:notIncludes { ( ( :m ) ?new ) list:append ( ?y 2 ) }.",
        "?SCOPE log:notIncludes { ( ( ?y ) ?new ) list:append ( :m 2 ) }.",
        "?SCOPE log:notIncludes { ( ( 1 2 ) ?new ) list:remove ( 2 ) }.",
        "?SCOPE log:notIncludes { ( ?new ) list:append ( ?new ) }.",
    ] {
        assert!(!says(universal, filter), "{filter}");
        // A document's own quickvar is a universal of it too.
        assert!(!says("?z :k { ?z :p :b }.", filter), "quickvar: {filter}");
    }
}

/// Every value gives one answer, so the filter is decided.
#[test]
fn a_filter_no_value_can_change_is_decided() {
    let universal = "@forAll :z. :z :k { :z :p :b }.";
    for filter in [
        "?y log:equalTo ?y.",
        "( ?y :a ) log:notEqualTo ( :m :b ).",
        "( ?y ) log:notEqualTo ( ?y ?y ).",
        "( ?y ) log:notEqualTo :m.",
        "<<( ?y :p :b )>> log:notEqualTo <<( :m :p :c )>>.",
        "?f log:notEqualTo { :m :p :c }.",
        "?f log:notEqualTo { :m :p :b. :m :p :c }.",
        "?f log:notEqualTo :m.",
        // No value given from outside the formula is its own bound variable.
        "?f log:notEqualTo { @forAll :w. :w :p :b }.",
        "?SCOPE log:notIncludes { ( ?y :a ) log:equalTo ( :m :b ) }.",
        "( { ?y :k ?f } { ?y log:equalTo ?y } ) log:forAllIn ?SCOPE.",
        "?SCOPE log:notIncludes { ( ?new ?new ) log:equalTo ( 1 2 ) }.",
        "( ( ( ?y ) 2 ) :m ) list:remove ?l.",
        "( ?new ( 2 ) ) list:append ( ?y 2 ).",
        "?SCOPE log:notIncludes { ( ( 1 ) ?new ) list:append ( ( ?y ) 2 ) }.",
    ] {
        assert!(says(universal, filter), "{filter}");
    }
    // A formula's own universal is not open: no value turns the formula into `:m`.
    assert!(says(
        ":n :k :v ; :holds { @forAll :w. :w :p :b }.",
        "?y :holds ?g. ?SCOPE log:notIncludes { ( ?new ?g ) log:equalTo ( 1 :m ) }."
    ));
    for filter in [
        "?y log:notEqualTo ?y.",
        "( ?y :a ) log:equalTo ( :m :b ).",
        "?SCOPE log:notIncludes { ?y log:equalTo ?y }.",
        // One solution settles the clause, whatever another row leaves undecided.
        "?SCOPE log:notIncludes { ?a :q ?b. ?b log:notEqualTo :m }.",
    ] {
        assert!(!says(&format!("{universal} @forAll :v. :a :q :v. :a :q :n."), filter), "{filter}");
    }
    // Ground operands, and one ground row next to a universal one.
    assert!(says(":n :k { :n :p :b }.", "?y log:notEqualTo :m."));
    assert!(!says(":m :k { :m :p :b }.", "?y log:notEqualTo :m."));
    assert!(says(&format!("{universal} :n :k :v."), "?y log:notEqualTo :m."));
}
