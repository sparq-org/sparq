//! A rule that reads the store outside its joins (list cells, scoped clauses, facts that a
//! `<=` rule proves) is evaluated against all facts, and skipped in a round that added
//! nothing it reads. Each document here derives what such a rule waits for only after
//! several rounds that change nothing for it.

use sparq_reason::n3::Term;
use sparq_reason::reason_n3_terms;

const PRE: &str = "@prefix : <http://ex/> .\n\
    @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
    @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n\
    @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
    :s0 :next :s1 . :s1 :next :s2 . :s2 :next :s3 . :s3 :next :s4 . :s4 :next :s5 .\n\
    :walker :at :s0 . :x :kind :Waiting . :x a :Thing .\n";

/// The rule `body => :x :got ?v`, with `late` derived when the walker reaches its end.
fn got(facts: &str, body: &str, late: &str) -> Vec<Term> {
    let walk = "{ ?w :at ?s . ?s :next ?t } => { ?w :at ?t } .";
    let end = format!("{{ :walker :at :s5 }} => {{ {late} }} .");
    let rule = format!("{{ {body} }} => {{ :x :got ?v }} .");
    let mut seen: Option<Vec<Term>> = None;
    for rules in [
        [&rule, walk, &end],
        [walk, &end, &rule],
        [&end, &rule, walk],
    ] {
        let src = format!("{PRE}{facts}\n{}", rules.join("\n"));
        let closure = reason_n3_terms(&src, None).unwrap_or_else(|e| panic!("{e}: {src}"));
        let got = Term::Iri("http://ex/got".into());
        let mut values: Vec<Term> = closure
            .facts
            .into_iter()
            .filter(|t| t[1] == got)
            .map(|[_, _, v]| v)
            .collect();
        values.sort_by_key(|v| format!("{v:?}"));
        if let Some(seen) = &seen {
            assert_eq!(
                *seen, values,
                "the order of the rules changed the answer: {src}"
            );
        }
        seen = Some(values);
    }
    seen.unwrap()
}

fn ex(names: &[&str]) -> Vec<Term> {
    names
        .iter()
        .map(|n| Term::Iri(format!("http://ex/{n}")))
        .collect()
}

#[test]
fn a_rule_waits_for_list_cells() {
    let cells = ":x :items :c1 . :c1 rdf:first :a ; rdf:rest :c2 . :c2 rdf:first :b .";
    let late = ":c2 rdf:rest rdf:nil";
    assert_eq!(
        got(cells, ":x :items ?l . ?l list:member ?v", late),
        ex(&["a", "b"])
    );
    assert_eq!(
        got(cells, ":x :items ?l . ?v list:in ?l", late),
        ex(&["a", "b"])
    );
    assert_eq!(
        got(cells, ":x :items ?l . ?l list:last ?v", late),
        ex(&["b"])
    );
    let first = ":x :items :c1 . :c1 rdf:rest rdf:nil .";
    assert_eq!(
        got(first, ":x :items ?l . ?l list:first ?v", ":c1 rdf:first :a"),
        ex(&["a"])
    );
    assert_eq!(
        got(first, ":x :items ?l . ?l rdf:first ?v", ":c1 rdf:first :a"),
        ex(&["a"])
    );
    // The list term itself arrives late, and has no cells.
    let body = ":x :items ?l . ?l rdf:rest ?r . ?r rdf:first ?v";
    assert_eq!(got("", body, ":x :items ( :a :b )"), ex(&["b"]));
}

#[test]
fn a_rule_waits_for_what_a_backward_rule_proves() {
    let rules = "{ ?a :p ?b } <= { ?a :q ?b } . { ?a :q ?b } <= { ?a :r ?b . ?b a :Real } .\n";
    let facts = |f: &str| format!("{rules}{f}");
    let body = ":x a :Thing . :x :p ?v";
    assert_eq!(got(&facts(":y a :Real ."), body, ":x :r :y"), ex(&["y"]));
    assert_eq!(got(&facts(":x :r :y ."), body, ":y a :Real"), ex(&["y"]));
    // A head with a variable predicate proves any goal.
    let any = "{ ?a ?p ?b } <= { ?p :sameAs ?q . ?a ?q ?b } .\n:p :sameAs :q .";
    assert_eq!(got(any, body, ":x :q :y"), ex(&["y"]));
    // The clause is known only when the goal is proved.
    let clause = "{ ?f :holds ?v } <= { ?s log:includes ?f . ?f :means ?v } .\n\
                  { :y :late true } :means :y .";
    let body = "?f :means ?m . ?f :holds ?v";
    assert_eq!(got(clause, body, ":y :late true"), ex(&["y"]));
}

#[test]
fn a_rule_waits_for_the_facts_of_a_scoped_clause() {
    let body = ":x :kind ?k . ?s log:includes { :y :late ?v }";
    assert_eq!(got("", body, ":y :late :a"), ex(&["a"]));
    let body = ":x :kind ?k . ?s log:includes { :x :kind ?j . ?t log:includes { :y :late ?v } }";
    assert_eq!(got("", body, ":y :late :a"), ex(&["a"]));
    // One class, and every class.
    let body = ":x :kind ?k . ?s log:includes { ?v a :Late }";
    assert_eq!(got("", body, ":y a :Late"), ex(&["y"]));
    assert_eq!(
        got(
            "{ ?a :becomes ?c } => { ?a a ?c } .",
            body,
            ":y :becomes :Late"
        ),
        ex(&["y"])
    );
    let body = ":x :kind ?k . ?s log:includes { :y a ?v }";
    assert_eq!(got("", body, ":y a :Late"), ex(&["Late"]));
    // Any predicate.
    let body = ":x :kind ?k . ?s log:includes { :y ?v :late }";
    assert_eq!(got("", body, ":y :p :late"), ex(&["p"]));
}

#[test]
fn a_rule_waits_for_its_own_joins() {
    let body = "?s log:notIncludes { :x :blocked true } . :x :late ?v";
    assert_eq!(got("", body, ":x :late :a"), ex(&["a"]));
    assert_eq!(
        got("", &format!("{body} . :x a :Gone"), ":x :late :a"),
        ex(&[])
    );
    let body = "( ?k { :x :kind ?k } ?l ) log:collectAllIn ?s . ?l list:length 1 . :x :late ?v";
    assert_eq!(got("", body, ":x :late :a"), ex(&["a"]));
}

/// A search that is cut short may miss a fact, so a negation is refused from then on, also
/// when nothing that it reads has changed. Debug builds evaluate every rule once more at
/// the end, so only a release build can miss the refusal.
#[test]
fn a_negation_is_refused_after_a_cut() {
    let src = format!(
        "{PRE}{{ ?w :at ?s . ?s :next ?t }} => {{ ?w :at ?t }} .\n\
         {{ ?a :p ?b }} <= {{ ?a :p ?b }} .\n\
         {{ :walker :at :s1 . :x :p ?b }} => {{ :x :is ?b }} .\n\
         {{ :x :kind ?k . ?s log:notIncludes {{ :x :blocked true }} }} => {{ :x :got ?k }} ."
    );
    let e = reason_n3_terms(&src, None).err().expect("a refusal");
    assert!(e.contains("refused a negation"), "{e}");
}
