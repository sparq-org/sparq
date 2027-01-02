//! Ontologies that say more than one thing about a name, or something about the names of
//! RDFS and OWL themselves. `owl_rl_tables.rs` compares many such documents with the W3C
//! rule tables; each case here is one that once lacked a conclusion or a clash.

use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason::{inconsistencies, materialize_owl_rl, MaterializedOwlGraph, OwlMode};
use std::collections::BTreeSet;

fn parse(turtle: &str) -> (Dict, Vec<[Id; 3]>) {
    let document = format!(
        "@prefix : <http://ex/> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         {turtle}"
    );
    Graph::parse_to_triples(&document, "turtle").expect("the case is Turtle")
}

/// Asserts that `document` has the conclusions `expected`, in a batch and where every triple
/// is added alone.
#[track_caller]
fn entails(document: &str, expected: &str) {
    let (mut dict, facts) = parse(document);
    let (more, wanted) = parse(expected);
    let mut closure = facts.clone();
    materialize_owl_rl(&mut dict, &mut closure);
    for t in wanted {
        let t = t.map(|id| dict.intern(&more.term(id)));
        assert!(closure.contains(&t), "missing: {}", t.map(|id| dict.term(id).to_string()).join(" "));
    }
    let mut graph = MaterializedOwlGraph::new(&mut dict, &[]);
    for t in facts {
        graph.insert(&mut dict, &[t]);
    }
    let set = |triples: Vec<[Id; 3]>| BTreeSet::from_iter(triples);
    assert_eq!(set(graph.closure()), set(closure));
}

fn reports(document: &str) -> Vec<String> {
    let (mut dict, mut triples) = parse(document);
    materialize_owl_rl(&mut dict, &mut triples);
    inconsistencies(&dict, &triples)
}

fn clashes(document: &str) -> usize {
    reports(document).len()
}

#[test]
fn a_class_can_have_several_definitions() {
    entails(
        ":Parent owl:unionOf (:Mother :Father), (:Guardian) . :a a :Mother . :b a :Guardian .",
        ":a a :Parent . :b a :Parent .",
    );
    entails(
        ":Mother owl:intersectionOf (:Woman :Parent), (:Female :Parent) . :a a :Mother .
         :b a :Woman, :Parent . :c a :Female, :Parent .",
        ":a a :Woman, :Female . :b a :Mother . :c a :Mother .",
    );
    entails(
        ":Primary owl:oneOf (:red :green), (:blue) .",
        ":red a :Primary . :green a :Primary . :blue a :Primary .",
    );
}

#[test]
fn a_restriction_can_have_several_properties_and_values() {
    entails(
        ":R owl:onProperty :p, :q ; owl:someValuesFrom :C, :D .
         :a :p :x . :b :q :x . :x a :C . :c :p :y . :d :q :y . :y a :D .",
        ":a a :R . :b a :R . :c a :R . :d a :R .",
    );
    entails(
        ":R owl:onProperty :p, :q ; owl:allValuesFrom :C, :D . :a a :R ; :p :x ; :q :y .",
        ":x a :C, :D . :y a :C, :D .",
    );
    entails(
        ":R owl:onProperty :p, :q ; owl:hasValue :x, :y . :a a :R . :b :q :y .",
        ":a :p :x, :y ; :q :x, :y . :b a :R ; :p :x .",
    );
    entails(
        ":R owl:onProperty :p, :q ; owl:maxCardinality 1 . :a a :R ; :p :x, :y ; :q :v, :w .",
        ":x owl:sameAs :y . :v owl:sameAs :w .",
    );
    entails(
        ":R owl:onProperty :p, :q ; owl:maxQualifiedCardinality 1 ; owl:onClass :C, :D .
         :a a :R ; :p :x, :y ; :q :v, :w . :x a :C . :y a :C . :v a :D . :w a :D .",
        ":x owl:sameAs :y . :v owl:sameAs :w .",
    );
}

/// The subsumption of two restrictions, by each of their values.
#[test]
fn restrictions_with_several_values_include_each_other() {
    entails(
        ":R owl:onProperty :p ; owl:someValuesFrom :A, :C . :S owl:onProperty :p ; owl:someValuesFrom :B, :D .
         :C rdfs:subClassOf :D .",
        ":R rdfs:subClassOf :S .",
    );
    entails(
        ":R owl:onProperty :o, :p ; owl:hasValue :x, :y . :S owl:onProperty :q ; owl:hasValue :y .
         :p rdfs:subPropertyOf :q .",
        ":R rdfs:subClassOf :S .",
    );
}

#[test]
fn a_property_can_have_several_chains() {
    entails(
        ":uncle owl:propertyChainAxiom (:mother :brother), (:father :brother) .
         :a :mother :m . :m :brother :u . :b :father :f . :f :brother :v .",
        ":a :uncle :u . :b :uncle :v .",
    );
}

/// Two individuals are the same if they share one value of every key property.
#[test]
fn a_key_property_can_have_several_values() {
    entails(
        ":Person owl:hasKey (:mail :born) .
         :a a :Person ; :mail :m1, :m2 ; :born :d1 . :b a :Person ; :mail :m3, :m2 ; :born :d2, :d1 .",
        ":a owl:sameAs :b .",
    );
    entails(
        ":Person owl:hasKey (:mail), (:phone) .
         :a a :Person ; :mail :m . :b a :Person ; :mail :m ; :phone :t . :c a :Person ; :phone :t .",
        ":a owl:sameAs :c .",
    );
    let (mut dict, mut triples) = parse(
        ":Person owl:hasKey (:mail :born) .
         :a a :Person ; :mail :m1, :m2 ; :born :d1 . :b a :Person ; :mail :m3, :m2 ; :born :d2 .",
    );
    let before = triples.len();
    materialize_owl_rl(&mut dict, &mut triples);
    assert_eq!(triples.len(), before, "they share no birthday");
}

/// With many values the individuals are compared in pairs instead of by combinations.
#[test]
fn a_key_property_can_have_very_many_values() {
    let values = |from: usize| (from..from + 40).map(|i| format!(":v{i}")).collect::<Vec<_>>().join(", ");
    let person = |name: &str, p: usize, q: usize| {
        format!(":{name} a :Person ; :p {} ; :q {} .\n", values(p), values(q))
    };
    let key = ":Person owl:hasKey (:p :q) .\n";
    let few = ":few a :Person ; :p :v39 ; :q :v0 . :other a :Person ; :p :v39 .\n";
    let same = [key, few, &person("a", 0, 0), &person("b", 39, 39)].concat();
    entails(&same, ":a owl:sameAs :b, :few .");

    let (mut dict, mut triples) = parse(&[key, &person("a", 0, 0), &person("b", 39, 40)].concat());
    let before = triples.len();
    materialize_owl_rl(&mut dict, &mut triples);
    assert_eq!(triples.len(), before, "they share no value of :q");
}

#[test]
fn the_rules_apply_to_equality_itself() {
    entails(
        "owl:sameAs rdfs:subPropertyOf :related ; rdfs:domain :Thing . :a owl:sameAs :b .",
        ":a :related :b, :a . :b :related :a ; a :Thing .",
    );
    entails(
        ":p a owl:FunctionalProperty . owl:sameAs rdfs:range :Thing . :a :p :x, :y .",
        ":x a :Thing . :y a :Thing .",
    );
    // A property that is the same as `owl:sameAs`.
    entails(
        ":equals owl:sameAs owl:sameAs . :a :equals :b ; :p :c .",
        ":a owl:sameAs :b . :b :p :c ; :equals :a .",
    );
}

/// `:Everything` and `owl:Thing` are one class, whichever of the two stands for both.
#[test]
fn a_name_of_owl_can_have_a_second_name() {
    for same in [":Everything owl:sameAs owl:Thing", "owl:Thing owl:sameAs :Everything"] {
        entails(
            &format!("{same} . :R owl:onProperty :p ; owl:someValuesFrom :Everything . :a :p :b ."),
            ":a a :R .",
        );
    }
    entails(":isA owl:sameAs rdf:type . :C rdfs:subClassOf :D . :a :isA :C .", ":a a :D ; :isA :D .");
    entails(
        ":p a :Transitive . :Transitive owl:sameAs owl:TransitiveProperty . :a :p :b . :b :p :c .",
        ":a :p :c .",
    );
}

#[test]
fn an_axiom_can_be_a_conclusion() {
    // With a transitive property the closure is computed in rounds from the start.
    fn entails(document: &str, expected: &str) {
        self::entails(document, expected);
        self::entails(&format!("{document} :t a owl:TransitiveProperty ."), expected);
    }
    let chain = ":a :p :b . :b :p :c .";
    for axiom in [
        ":p :kind :x . :kind rdfs:domain owl:TransitiveProperty .",
        ":x :kind :p . :kind rdfs:range owl:TransitiveProperty .",
        ":p a :Kind . :Kind rdfs:subClassOf owl:TransitiveProperty .",
        ":p a :Kind . :Kind owl:equivalentClass owl:TransitiveProperty .",
    ] {
        entails(&format!("{axiom} {chain}"), ":a :p :c .");
    }
    entails(":means rdfs:subPropertyOf owl:sameAs . :a :means :b ; :p :c .", ":b :p :c .");
    entails(":means owl:inverseOf owl:inverseOf . :p :means :q . :a :p :b .", ":b :q :a .");
    // The restriction has its value only after the first round.
    entails(
        ":value rdfs:subPropertyOf owl:hasValue . :R owl:onProperty :p ; :value :x . :a a :R .",
        ":a :p :x .",
    );
    entails(
        ":value rdfs:subPropertyOf owl:hasValue . :on rdfs:subPropertyOf owl:onProperty .
         :R :on :p ; :value :x . :a a :R .",
        ":a :p :x .",
    );
    entails(":unlike rdfs:subPropertyOf owl:differentFrom . :a :unlike :b .", ":b owl:differentFrom :a .");
}

#[test]
fn an_equivalence_can_have_consequences() {
    entails(
        "owl:equivalentClass rdfs:subPropertyOf :aligned .
         :A rdfs:subClassOf :B . :B rdfs:subClassOf :A .",
        ":A owl:equivalentClass :B ; :aligned :B . :B :aligned :A .",
    );
    entails(
        "owl:equivalentProperty rdfs:domain :Aligned .
         :p rdfs:subPropertyOf :q . :q rdfs:subPropertyOf :p .",
        ":p a :Aligned . :q a :Aligned .",
    );
    // `:A` and `:B` are equivalent, so both are in `:C`, and that makes them and `:C` equivalent.
    entails(
        "owl:equivalentClass rdfs:domain :Within . :Within rdfs:subClassOf :R .
         :R owl:onProperty rdfs:subClassOf ; owl:hasValue :C .
         :A rdfs:subClassOf :B . :B rdfs:subClassOf :A . :C rdfs:subClassOf :A .",
        ":A owl:equivalentClass :C . :C owl:equivalentClass :B .",
    );
}

/// What `owl:inverseOf` says about domains and ranges doesn't depend on the other axioms.
#[test]
fn an_inverse_property_has_the_domain_as_its_range() {
    let schema = ":p owl:inverseOf :q ; rdfs:domain :C . :q rdfs:domain :D . :r rdfs:subPropertyOf :q .";
    for other in ["", ":t a owl:TransitiveProperty ."] {
        entails(
            &format!("{schema} {other}"),
            ":q rdfs:range :C . :p rdfs:range :D . :r rdfs:range :C .",
        );
    }
    // `:p` gives `:q` a range, `:r` inherits it, and gives it to `:s` as a domain.
    entails(&format!("{schema} :r owl:inverseOf :s . :s rdfs:domain :E ."), ":s rdfs:domain :C . :r rdfs:range :E .");
}

/// The graph starts again where counting can't follow the axioms.
#[test]
fn axioms_about_the_names_of_owl_are_not_counted() {
    for (schema, counted) in [
        (":p rdfs:subPropertyOf :q ; rdfs:range :C .", true),
        ("owl:sameAs rdfs:subPropertyOf :q .", false),
        (":q rdfs:subPropertyOf owl:hasKey .", false),
        (":q rdfs:domain owl:TransitiveProperty .", false),
        (":q rdfs:range owl:SymmetricProperty .", false),
    ] {
        let (mut dict, triples) = parse(schema);
        let graph = MaterializedOwlGraph::new(&mut dict, &triples);
        assert_eq!(graph.mode() != OwlMode::Fallback, counted, "{schema}");
    }
}

#[test]
fn nothing_is_different_from_itself() {
    assert_eq!(clashes(":a owl:differentFrom :b ."), 0);
    assert_eq!(clashes(":a owl:differentFrom :a ."), 1);
}

#[test]
fn every_description_of_an_axiom_can_clash() {
    for (axiom, data) in [
        ("[] a owl:AllDisjointClasses ; owl:members (:A :B), (:C :D) .", ":x a :C, :D ."),
        ("[] a owl:AllDisjointProperties ; owl:members (:p :q), (:r :s) .", ":x :r :y ; :s :y ."),
        ("[] a owl:AllDifferent ; owl:members (:a :b), (:c :d) .", ":c owl:sameAs :d ."),
        ("[] a owl:AllDifferent ; owl:distinctMembers (:a :b), (:c :d) .", ":c owl:sameAs :d ."),
        (
            "[] owl:sourceIndividual :x ; owl:assertionProperty :p, :q ; owl:targetIndividual :y, :z .",
            ":x :q :z .",
        ),
        (":R owl:maxCardinality 0 ; owl:onProperty :p, :q .", ":x a :R ; :q :y ."),
        (
            ":R owl:maxQualifiedCardinality 0 ; owl:onProperty :p, :q ; owl:onClass :A, :B .",
            ":x a :R ; :q :y . :y a :B .",
        ),
    ] {
        assert_eq!(clashes(axiom), 0, "{axiom}");
        assert_eq!(clashes(&format!("{axiom} {data}")), 1, "{axiom} {data}");
    }
}

/// The report of a qualified cardinality names the class of the value, if there is one.
#[test]
fn a_report_names_the_class_that_counts() {
    let data = "owl:maxQualifiedCardinality 0 ; owl:onProperty :p . :x a :R ; :p :y . :y a :A .";
    for (class, value) in [(":A", "value typed <http://ex/A> but"), ("owl:Thing", "<http://ex/p> value but")] {
        let report = reports(&format!(":R owl:onClass {class} ; {data}"));
        assert!(matches!(&report[..], [one] if one.contains(value)), "{report:?}");
    }
}

/// Two literals that have to be the same clash where their values are known to differ.
#[test]
fn only_different_values_clash() {
    let clash = |a: &str, b: &str| {
        let xsd = |l: &str| l.replace("xsd:", "http://www.w3.org/2001/XMLSchema#");
        clashes(&format!(":p a owl:FunctionalProperty . :a :p {}, {} .", xsd(a), xsd(b))) > 0
    };
    for (a, b) in [
        ("1", "2"),
        ("1", "\"1\""),
        ("\"x\"", "\"x\"@en"),
        ("\"x\"@en", "\"x\"@fr"),
        ("\"x\"@en", "\"y\"@en"),
        ("9007199254740993", "9007199254740992"),
        ("0.1", "0.10000000000000000001"),
    ] {
        assert!(clash(a, b), "{a} {b}");
    }
    for (a, b) in [
        ("1", "1.0"),
        ("1", "\"+01\"^^<xsd:byte>"),
        ("\"x\"@en", "\"x\"@EN"),
        ("1", "1e0"),
        ("1", "\"one\"^^<xsd:integer>"),
        ("\"one\"^^<xsd:integer>", "\"two\"^^<xsd:integer>"),
        ("\"x\"", "\"x\"^^<http://ex/type>"),
    ] {
        assert!(!clash(a, b), "{a} {b}");
    }
}

#[test]
fn chains_consume_inferred_equivalences_on_the_first_pass() {
    for (sub, equivalent) in [
        ("subClassOf", "equivalentClass"),
        ("subPropertyOf", "equivalentProperty"),
    ] {
        let (mut dict, mut triples) = parse(&format!(
            ":A rdfs:{sub} :B . :B rdfs:{sub} :A . :B :p :x .
             :linked owl:propertyChainAxiom (owl:{equivalent} :p) ."
        ));
        materialize_owl_rl(&mut dict, &mut triples);
        let linked = ["A", "linked", "x"].map(|name| dict.intern_iri(&format!("http://ex/{name}")));
        assert!(triples.contains(&linked), "missing :A :linked :x via {equivalent}");
        let first = BTreeSet::from_iter(triples.iter().copied());
        assert_eq!(materialize_owl_rl(&mut dict, &mut triples), 0);
        assert_eq!(first, BTreeSet::from_iter(triples), "{equivalent}");
    }
}
