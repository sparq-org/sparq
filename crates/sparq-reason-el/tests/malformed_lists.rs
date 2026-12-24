//! A malformed RDF list is never read as a shorter one: that would strengthen the axiom that owns
//! it (a key on fewer properties, a premise with fewer conjuncts). The axiom is dropped and counted.

use oxrdf::{NamedNode, Term};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_el::{ClassHierarchy, Classifier};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
"#;

/// The list `_:l` of `:x` and `:y`.
const INTACT: &str = "_:l rdf:first :x ; rdf:rest _:m . _:m rdf:first :y ; rdf:rest rdf:nil .";

const MALFORMED: &[(&str, &str)] = &[
    ("no cell", "_:other rdf:first :x ; rdf:rest rdf:nil ."),
    ("no rest", "_:l rdf:first :x ."),
    (
        "no rest on the last cell",
        "_:l rdf:first :x ; rdf:rest _:m . _:m rdf:first :y .",
    ),
    ("dangling rest", "_:l rdf:first :x ; rdf:rest _:m ."),
    ("literal rest", r#"_:l rdf:first :x ; rdf:rest "nil" ."#),
    (
        "no first",
        "_:l rdf:first :x ; rdf:rest _:m . _:m rdf:rest rdf:nil .",
    ),
    (
        "cycle",
        "_:l rdf:first :x ; rdf:rest _:m . _:m rdf:first :y ; rdf:rest _:l .",
    ),
    (
        "two firsts",
        "_:l rdf:first :x , :z ; rdf:rest _:m . _:m rdf:first :y ; rdf:rest rdf:nil .",
    ),
    (
        "two rests",
        "_:l rdf:first :x ; rdf:rest rdf:nil , _:m . _:m rdf:first :y ; rdf:rest rdf:nil .",
    ),
];

fn parse(ttl: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(&format!("{PRE}{ttl}"), "turtle").expect("parse")
}

fn iri(dict: &Dict, name: &str) -> Id {
    dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
        "http://ex/{name}"
    ))))
}

/// Checks `axioms` over `_:l`: with the intact list `holds`, also if every triple is repeated;
/// with a malformed one it does not, in either order of the triples, and `axioms` is a skip.
fn check(
    axioms: &str,
    holds: impl Fn(&Dict, &[[Id; 3]]) -> bool,
    skips: impl Fn(&Dict, &[[Id; 3]]) -> usize,
) {
    let (dict, triples) = parse(&format!("{axioms} {INTACT}"));
    for graph in [triples.clone(), triples.repeat(2)] {
        assert!(holds(&dict, &graph), "intact");
        assert_eq!(skips(&dict, &graph), 0, "intact");
    }
    for (shape, list) in MALFORMED {
        let (dict, mut triples) = parse(&format!("{axioms} {list}"));
        for order in ["", " reversed"] {
            assert!(!holds(&dict, &triples), "{shape}{order}");
            assert_eq!(skips(&dict, &triples), 1, "{shape}{order}");
            triples.reverse();
        }
    }
}

fn tbox_skips(dict: &Dict, triples: &[[Id; 3]]) -> usize {
    Classifier::classify(dict, triples).report().skipped_axioms
}

fn any_below(dict: &Dict, h: &ClassHierarchy, subs: &[&str], sup: &str) -> bool {
    subs.iter()
        .any(|sub| h.is_subclass_of(iri(dict, sub), iri(dict, sup)))
}

#[test]
fn an_intersection_over_a_malformed_list_is_not_a_class_expression() {
    // Any shorter reading puts :x, :y or :z itself below :D.
    check(
        "[ owl:intersectionOf _:l ] rdfs:subClassOf :D .
         :C rdfs:subClassOf :x , :y , :z .",
        |dict, triples| {
            let h = Classifier::classify(dict, triples);
            any_below(dict, &h, &["C", "x", "y", "z"], "D")
        },
        tbox_skips,
    );
}

#[test]
fn an_enumeration_over_a_malformed_list_is_not_a_nominal() {
    // {x, y} is outside EL, but {x} is not: a list cut after :x must not become it.
    for (shape, list) in MALFORMED {
        let (dict, triples) = parse(&format!(
            "[ owl:oneOf _:l ] rdfs:subClassOf :D . :C rdfs:subClassOf [ owl:oneOf ( :x ) ] . {list}"
        ));
        let h = Classifier::classify(&dict, &triples);
        assert!(!any_below(&dict, &h, &["C"], "D"), "{shape}");
        assert_eq!(h.report().skipped_axioms, 1, "{shape}");
    }
}

#[test]
fn two_axioms_can_share_a_list() {
    let (dict, triples) = parse(&format!(
        "_:e owl:intersectionOf _:l . _:e rdfs:subClassOf :D .
         _:f owl:intersectionOf _:l . _:f rdfs:subClassOf :E .
         :C rdfs:subClassOf :x , :y . {INTACT}"
    ));
    let h = Classifier::classify(&dict, &triples);
    assert!(any_below(&dict, &h, &["C"], "D") && any_below(&dict, &h, &["C"], "E"));
    assert_eq!(h.report().skipped_axioms, 0);
}

#[cfg(feature = "rbox")]
#[test]
fn a_property_chain_over_a_malformed_list_is_dropped() {
    // x ∘ y ⊑ t puts :A below :D; a chain of :x, :y or :z alone would do so for :A or :B.
    check(
        ":t owl:propertyChainAxiom _:l .
         :A rdfs:subClassOf [ owl:onProperty :x ; owl:someValuesFrom :B ] ,
                            [ owl:onProperty :z ; owl:someValuesFrom :B ] .
         :B rdfs:subClassOf [ owl:onProperty :y ; owl:someValuesFrom :C ] .
         [ owl:onProperty :t ; owl:someValuesFrom owl:Thing ] rdfs:subClassOf :D .",
        |dict, triples| {
            let h = Classifier::classify(dict, triples);
            any_below(dict, &h, &["A", "B"], "D")
        },
        tbox_skips,
    );
}

#[cfg(feature = "abox")]
#[test]
fn a_key_over_a_malformed_list_merges_nothing() {
    use sparq_reason_el::realize;
    let individuals = ":a a :K ; :x 1 ; :y 2 ; :z 3 . :b a :K ; :x 1 ; :y 2 ; :z 3 .";
    let skips = |dict: &Dict, triples: &[[Id; 3]]| {
        // The data assertions are skips of their own without `cdomain`.
        let rest: Vec<_> = triples
            .iter()
            .copied()
            .filter(|t| t[0] != iri(dict, "K"))
            .collect();
        let count = |ts: &[[Id; 3]]| realize(dict, ts).report().skipped_assertions;
        count(triples) - count(&rest)
    };
    check(
        &format!(":K owl:hasKey _:l . {individuals}"),
        |dict, triples| !realize(dict, triples).same_as().is_empty(),
        skips,
    );

    // The members differ on the second property, which a cut list would forget.
    let (dict, triples) = parse(
        ":K owl:hasKey _:l . _:l rdf:first :x . :a a :K ; :x 1 ; :y 2 . :b a :K ; :x 1 ; :y 3 .",
    );
    assert!(realize(&dict, &triples).same_as().is_empty());
}
