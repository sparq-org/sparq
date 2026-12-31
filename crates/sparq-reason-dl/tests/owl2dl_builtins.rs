//! What the axioms about the built-in classes and properties entail.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_reason_dl::owl2dl::{
    check, check_with_datatype_map, extract, Budget, Consistency, DatatypeMap, DlReport,
    UnknownReason,
};
use std::collections::BTreeSet;

const PRE: &str = "
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    :A a owl:Class . :B a owl:Class .
    :p a owl:ObjectProperty . :q a owl:ObjectProperty .
    :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
";

const TOP: &str = "owl:topObjectProperty";
const BOTTOM: &str = "owl:bottomObjectProperty";
const TOP_DATA: &str = "owl:topDataProperty";
const BOTTOM_DATA: &str = "owl:bottomDataProperty";

fn read(body: &str) -> (sparq_core::dict::Dict, DlReport) {
    let (dict, triples) = Graph::parse_to_triples(&format!("{PRE}{body}"), "turtle").unwrap();
    let onto = extract(&dict, &triples).unwrap_or_else(|e| panic!("{body}: {e}"));
    let report = check(&dict, &onto, Budget::default());
    (dict, report)
}

fn consistency(body: &str) -> Consistency {
    read(body).1.consistency
}

fn on(p: &str, rest: &str) -> String {
    format!("[ a owl:Restriction ; owl:onProperty {p} ; {rest} ]")
}

/// The bottom property and what is equal to it relate nothing, and nothing else follows.
#[test]
fn axioms_about_the_object_properties() {
    // Each says that `:p` is empty.
    for axiom in [
        format!(":p rdfs:subPropertyOf {BOTTOM} ."),
        format!(":p owl:equivalentProperty {BOTTOM} ."),
        format!("{BOTTOM} owl:equivalentProperty :p ."),
        format!(":p owl:inverseOf {BOTTOM} ."),
        format!("{BOTTOM} owl:inverseOf :p ."),
    ] {
        assert_eq!(consistency(&axiom), Consistency::Consistent, "{axiom}");
        let used = format!("{axiom} :a :p :b .");
        assert_eq!(consistency(&used), Consistency::Inconsistent, "{axiom}");
        let other = format!("{axiom} :a :q :b .");
        assert_eq!(consistency(&other), Consistency::Consistent, "{axiom}");
    }
    // Each says nothing.
    for axiom in [
        format!(":p rdfs:subPropertyOf {TOP} ."),
        format!("{BOTTOM} rdfs:subPropertyOf :p ."),
        format!("{TOP} owl:inverseOf {TOP} ."),
        format!("{TOP} owl:equivalentProperty {TOP} ."),
        format!("{BOTTOM} owl:equivalentProperty {BOTTOM} ."),
        format!("{BOTTOM} owl:inverseOf {BOTTOM} ."),
        format!("{TOP} a owl:SymmetricProperty ."),
        format!("{TOP} a owl:TransitiveProperty ."),
        format!("{BOTTOM} a owl:SymmetricProperty ."),
        format!("{BOTTOM} a owl:TransitiveProperty ."),
    ] {
        let used = format!("{axiom} :a :p :b . :b :q :c .");
        assert_eq!(consistency(&used), Consistency::Consistent, "{axiom}");
    }
    // Each says that the two built-in properties are one.
    for axiom in [
        format!("{TOP} owl:equivalentProperty {BOTTOM} ."),
        format!("{TOP} owl:inverseOf {BOTTOM} ."),
        format!("{BOTTOM} owl:inverseOf {TOP} ."),
    ] {
        assert_eq!(consistency(&axiom), Consistency::Inconsistent, "{axiom}");
    }
    // A property that relates everything is not in the fragment, however it is said.
    for axiom in [
        format!("{TOP} owl:inverseOf :p ."),
        format!(":p owl:inverseOf {TOP} ."),
        format!("{TOP} owl:equivalentProperty :p ."),
        format!(":p owl:equivalentProperty {TOP} ."),
        format!("{TOP} rdfs:subPropertyOf :p ."),
    ] {
        let found = consistency(&axiom);
        let refused = matches!(
            found,
            Consistency::Unknown(UnknownReason::OutOfFragment { .. })
        );
        assert!(refused, "{axiom}: {found:?}");
    }
}

#[test]
fn axioms_about_the_data_properties() {
    // Each says that `:d` is empty.
    for axiom in [
        format!(":d rdfs:subPropertyOf {BOTTOM_DATA} ."),
        format!(":d owl:equivalentProperty {BOTTOM_DATA} ."),
        format!("{BOTTOM_DATA} owl:equivalentProperty :d ."),
    ] {
        assert_eq!(consistency(&axiom), Consistency::Consistent, "{axiom}");
        let used = format!("{axiom} :a :d 1 .");
        assert_eq!(consistency(&used), Consistency::Inconsistent, "{axiom}");
        let other = format!("{axiom} :a :e 1 .");
        assert_eq!(consistency(&other), Consistency::Consistent, "{axiom}");
    }
    // Each says nothing.
    for axiom in [
        format!(":d rdfs:subPropertyOf {TOP_DATA} ."),
        format!("{BOTTOM_DATA} rdfs:subPropertyOf :d ."),
        format!("{BOTTOM_DATA} rdfs:subPropertyOf {BOTTOM_DATA} ."),
        format!("{BOTTOM_DATA} rdfs:subPropertyOf {TOP_DATA} ."),
        format!("{BOTTOM_DATA} rdfs:domain owl:Nothing ."),
        format!("{BOTTOM_DATA} rdfs:range xsd:string ."),
        format!("{BOTTOM_DATA} a owl:FunctionalProperty ."),
        format!(
            "[ a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ;
               owl:assertionProperty {BOTTOM_DATA} ; owl:targetValue 1 ] ."
        ),
    ] {
        let used = format!("{axiom} :a :d 1 , 2 .");
        assert_eq!(consistency(&used), Consistency::Consistent, "{axiom}");
    }
    let used = format!(":a {BOTTOM_DATA} 1 .");
    assert_eq!(consistency(&used), Consistency::Inconsistent);
}

/// Restrictions on the bottom data property are `owl:Thing` or `owl:Nothing`.
#[test]
fn restrictions_on_the_bottom_data_property() {
    let int = "owl:onDataRange xsd:integer";
    for (rest, thing) in [
        ("owl:someValuesFrom xsd:integer".to_owned(), false),
        ("owl:hasValue 1".to_owned(), false),
        ("owl:allValuesFrom xsd:integer".to_owned(), true),
        ("owl:minCardinality 0".to_owned(), true),
        ("owl:minCardinality 1".to_owned(), false),
        ("owl:minCardinality 2".to_owned(), false),
        ("owl:maxCardinality 0".to_owned(), true),
        ("owl:maxCardinality 1".to_owned(), true),
        ("owl:cardinality 0".to_owned(), true),
        ("owl:cardinality 1".to_owned(), false),
        (format!("owl:minQualifiedCardinality 0 ; {int}"), true),
        (format!("owl:minQualifiedCardinality 1 ; {int}"), false),
        (format!("owl:maxQualifiedCardinality 0 ; {int}"), true),
        (format!("owl:qualifiedCardinality 0 ; {int}"), true),
        (format!("owl:qualifiedCardinality 3 ; {int}"), false),
    ] {
        let class = on(BOTTOM_DATA, &rest);
        let is = |c: &str, wanted| {
            assert_eq!(consistency(&format!(":a a {c} .")), wanted, "{c}");
        };
        let not = format!("[ a owl:Class ; owl:complementOf {class} ]");
        let (yes, no) = (Consistency::Consistent, Consistency::Inconsistent);
        let (it, other) = if thing { (yes, no) } else { (no, yes) };
        is(&class, it);
        is(&not, other);
    }
}

/// The classes of an expression that says nothing are classified like all others.
#[test]
fn classes_in_dropped_expressions_are_classified() {
    let nested = [
        ":X".to_owned(),
        "[ a owl:Class ; owl:unionOf ( :B :X ) ]".to_owned(),
        "[ a owl:Class ; owl:intersectionOf ( :X :B ) ]".to_owned(),
        "[ a owl:Class ; owl:complementOf :X ]".to_owned(),
        on(":p", "owl:someValuesFrom :X"),
        on(":p", "owl:allValuesFrom :X"),
        on(":p", "owl:minQualifiedCardinality 1 ; owl:onClass :X"),
        on(":p", "owl:maxQualifiedCardinality 1 ; owl:onClass :X"),
        on(":p", "owl:qualifiedCardinality 1 ; owl:onClass :X"),
        "[ a owl:Class ; owl:unionOf ( owl:Thing owl:Nothing :X ) ]".to_owned(),
    ];
    for class in &nested {
        for axiom in [
            format!("{BOTTOM_DATA} rdfs:domain {class} ."),
            format!("{BOTTOM} rdfs:domain {class} ."),
            format!("{BOTTOM} rdfs:range {class} ."),
            format!(
                ":A rdfs:subClassOf {} .",
                on(BOTTOM, &format!("owl:allValuesFrom {class}"))
            ),
        ] {
            // Everything is an :A, so each class that is classified is below it.
            let body = format!("{axiom} :A owl:equivalentClass owl:Thing . :X rdfs:label \"x\" .");
            let (dict, report) = read(&body);
            let id = |n: &str| dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(n)));
            let [a, b, x] = ["A", "B", "X"].map(|n| id(&format!("http://ex/{n}")));
            let c = report.classification.unwrap_or_else(|| panic!("{body}"));
            assert_eq!(c.unsatisfiable, [], "{body}");
            let found: BTreeSet<_> = c.subsumptions.into_iter().collect();
            assert_eq!(found, BTreeSet::from([(b, a), (x, a)]), "{body}");
        }
    }
}

#[test]
fn declaring_the_built_in_classes_changes_nothing() {
    let with = |extra: &str| {
        let (dict, report) = read(&format!(":A rdfs:subClassOf :B . {extra}"));
        let c = report.classification.expect("decided");
        let name = |id| dict.term(id).to_string();
        let pairs: Vec<_> = c
            .subsumptions
            .iter()
            .map(|&(a, b)| (name(a), name(b)))
            .collect();
        (c.unsatisfiable.len(), pairs)
    };
    let plain = with("");
    assert_eq!((plain.0, plain.1.len()), (0, 1));
    assert_eq!(
        with("owl:Thing a owl:Class . owl:Nothing a owl:Class ."),
        plain
    );
}

/// The datatypes that the extended map adds have no facets there.
#[test]
fn facets_of_the_added_datatypes_are_undecided() {
    for (datatype, value, facets) in [
        ("xsd:date", "\"2020-01-01\"^^xsd:date", None),
        (
            "xsd:date",
            "\"2020-01-01\"^^xsd:date",
            Some("xsd:minInclusive"),
        ),
        ("xsd:gYear", "\"2020\"^^xsd:gYear", Some("xsd:maxExclusive")),
    ] {
        let range = match facets {
            None => datatype.to_owned(),
            Some(f) => format!(
                "[ a rdfs:Datatype ; owl:onDatatype {datatype} ; owl:withRestrictions ( [ {f} {value} ] ) ]"
            ),
        };
        let body = format!("{PRE} :d rdfs:range {range} . :a :d {value} .");
        let (dict, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
        let onto = extract(&dict, &triples).unwrap();
        let map = DatatypeMap::Extended;
        let found = check_with_datatype_map(&dict, &onto, Budget::default(), map).consistency;
        if facets.is_none() {
            assert_eq!(found, Consistency::Consistent);
        } else {
            let undecided = matches!(
                found,
                Consistency::Unknown(UnknownReason::DatatypeUnknown { .. })
            );
            assert!(undecided, "{range}: {found:?}");
        }
    }
}
