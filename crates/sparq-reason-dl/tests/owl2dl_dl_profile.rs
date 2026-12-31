//! The OWL 2 DL profile check (`owl2dl::check_dl`): what each violation says, which triples it
//! names, and that no place of an axiom is left out.

use sparq_core::Graph;
use sparq_reason_dl::owl2dl::{check_dl, extract, DlProfileReport, ViolationKind};

const PRE: &str = "
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
";

const DECLS: &str = "
    :A a owl:Class . :B a owl:Class .
    :p a owl:ObjectProperty . :q a owl:ObjectProperty .
    :t a owl:ObjectProperty , owl:TransitiveProperty .
    :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
";

/// The report on exactly these triples. Triple `n` of the text is triple `n` of the report.
fn plain(body: &str) -> DlProfileReport {
    let text = format!("{PRE}{body}");
    let (dict, triples) = Graph::parse_to_triples(&text, "turtle").unwrap();
    let onto = extract(&dict, &triples).unwrap_or_else(|e| panic!("{body}: {e}"));
    check_dl(&dict, &onto)
}

/// The report on `body` with the declarations of `DECLS`.
fn report(body: &str) -> DlProfileReport {
    plain(&format!("{DECLS}{body}"))
}

fn kinds(r: &DlProfileReport) -> Vec<ViolationKind> {
    r.violations.iter().map(|v| v.kind).collect()
}

/// Everything about the violations: kind, message, triples, and whether only annotations are
/// concerned.
fn full(body: &str) -> Vec<(ViolationKind, String, Vec<usize>, bool)> {
    plain(body)
        .violations
        .into_iter()
        .map(|v| (v.kind, v.message, v.source, v.annotation_only))
        .collect()
}

// ============================== entities ==============================

#[test]
fn undeclared_annotation_properties() {
    // A guess from an assertion stays open, a use as an annotation property doesn't.
    let found = full(":a :u \"v\" .");
    let what: Vec<_> = found.iter().map(|v| (v.0, &v.2[..], v.3)).collect();
    let expected = [
        (ViolationKind::Undeclared, &[0][..], false),
        (ViolationKind::ExtractionNote, &[0][..], false),
    ];
    assert_eq!(what, expected);
    let found = full(":n a owl:AnnotationProperty . :n rdfs:subPropertyOf :m .");
    assert_eq!(
        found,
        [(
            ViolationKind::Undeclared,
            "http://ex/m is used as a annotation property but not declared".into(),
            vec![1],
            true
        )]
    );
    let found = full(":o a owl:Ontology . :o :u \"v\" .");
    assert!(found.iter().all(|v| v.3), "{found:?}");
    assert_eq!(found[0].2, [1]);
}

#[test]
fn reserved_names_can_not_be_declared() {
    for name in ["owl:foo", "rdf:foo", "rdfs:foo", "xsd:foo"] {
        for (class, annotation) in [
            ("owl:Class", false),
            ("owl:ObjectProperty", false),
            ("owl:AnnotationProperty", true),
            ("owl:NamedIndividual", false),
        ] {
            let found = full(&format!(":A a owl:Class . {name} a {class} ."));
            let what: Vec<_> = found.iter().map(|v| (v.0, &v.2[..], v.3)).collect();
            let expected = (ViolationKind::ReservedVocabulary, &[1][..], annotation);
            assert_eq!(what, [expected], "{name} {class}");
        }
        let header = plain(&format!("{name} a owl:Ontology ."));
        assert_eq!(kinds(&header), [ViolationKind::ReservedVocabulary]);
    }
    assert!(plain(":foo a owl:Class .").is_dl());
}

/// The message about two uses of a name points to both of them and to nothing else.
#[test]
fn punning_names_the_two_uses() {
    let found = full(
        ":C a owl:NamedIndividual . :C a owl:Class . :C a rdfs:Datatype . :a a :A .
         :C owl:equivalentClass xsd:string .",
    );
    let punning: Vec<_> = found
        .iter()
        .filter(|v| v.0 == ViolationKind::IllegalPunning)
        .collect();
    assert_eq!(punning.len(), 1, "{found:?}");
    assert_eq!(punning[0].1, "http://ex/C is both a class and a datatype");
    assert_eq!(punning[0].2, [1, 2, 4]);
}

#[test]
fn the_top_data_property_is_only_a_superproperty() {
    let top = "owl:topDataProperty";
    assert!(report(&format!(
        ":d rdfs:subPropertyOf {top} . :a :d 1 . :d rdfs:domain :A . :d a owl:FunctionalProperty ."
    ))
    .is_dl());
    let some = |p: &str| {
        format!("[ a owl:Restriction ; owl:onProperty {p} ; owl:someValuesFrom xsd:integer ]")
    };
    for body in [
        format!("{top} rdfs:subPropertyOf :d ."),
        format!("{top} rdfs:subPropertyOf {top} ."),
        format!("{top} rdfs:domain :A ."),
        format!("{top} rdfs:range xsd:integer ."),
        format!("{top} a owl:FunctionalProperty ."),
        format!("{top} owl:equivalentProperty :d ."),
        format!(":d owl:equivalentProperty {top} ."),
        format!("{top} owl:propertyDisjointWith :d ."),
        format!(":A rdfs:subClassOf {} .", some(top)),
        format!("{} rdfs:subClassOf {} .", some(top), some(top)),
        format!("{} rdfs:subClassOf {} .", some(top), some(":d")),
        format!(":A owl:hasKey ( {top} :d ) ."),
    ] {
        let found = kinds(&report(&body));
        assert_eq!(found, [ViolationKind::TopDataPropertyMisuse], "{body}");
    }
}

// ============================== operands ==============================

#[test]
fn axioms_over_sets_need_two_different_operands() {
    let all = |class: &str, list: &str, a: &str, b: &str| {
        format!("[ a owl:{class} ; owl:{list} ( {a} {b} ) ] .")
    };
    type Case<'a> = (&'a dyn Fn(&str, &str) -> String, &'a str, &'a str);
    let cases: [Case; 14] = [
        (&|a, b| format!("{a} owl:equivalentClass {b} ."), ":A", ":B"),
        (&|a, b| format!("{a} owl:disjointWith {b} ."), ":A", ":B"),
        (
            &|a, b| all("AllDisjointClasses", "members", a, b),
            ":A",
            ":B",
        ),
        (
            &|a, b| format!(":A owl:disjointUnionOf ( {a} {b} ) ."),
            ":B",
            "[ a owl:Class ; owl:complementOf :B ]",
        ),
        (
            &|a, b| format!("{a} owl:equivalentProperty {b} ."),
            ":p",
            ":q",
        ),
        (
            &|a, b| format!("{a} owl:propertyDisjointWith {b} ."),
            ":p",
            ":q",
        ),
        (
            &|a, b| all("AllDisjointProperties", "members", a, b),
            ":p",
            ":q",
        ),
        (
            &|a, b| format!("{a} owl:equivalentProperty {b} ."),
            ":d",
            ":e",
        ),
        (
            &|a, b| format!("{a} owl:propertyDisjointWith {b} ."),
            ":d",
            ":e",
        ),
        (
            &|a, b| all("AllDisjointProperties", "members", a, b),
            ":d",
            ":e",
        ),
        (&|a, b| format!("{a} owl:sameAs {b} ."), ":a", ":b"),
        (&|a, b| format!("{a} owl:differentFrom {b} ."), ":a", ":b"),
        (&|a, b| all("AllDifferent", "members", a, b), ":a", ":b"),
        (
            &|a, b| all("AllDifferent", "distinctMembers", a, b),
            ":a",
            ":b",
        ),
    ];
    for (axiom, a, b) in cases {
        let two = axiom(a, b);
        assert!(report(&two).is_dl(), "{two}: {:?}", report(&two));
        for x in [a, b] {
            let one = axiom(x, x);
            let found = kinds(&report(&one));
            assert_eq!(found, [ViolationKind::InsufficientOperands], "{one}");
        }
    }
}

/// `1 p` and `1 p owl:Thing` look alike after reading, so equal operands with a cardinality
/// anywhere in them are left open.
#[test]
fn equal_operands_with_a_cardinality_are_left_open() {
    let on = |p: &str, rest: &str| format!("[ a owl:Restriction ; owl:onProperty {p} ; {rest} ]");
    let leaf = [
        (":B".to_owned(), false),
        (on(":p", "owl:hasSelf true"), false),
        (on(":p", "owl:maxCardinality 1"), true),
        (on(":p", "owl:minCardinality 1"), true),
        (on(":p", "owl:cardinality 1"), true),
        (on(":d", "owl:maxCardinality 1"), true),
        (on(":d", "owl:minCardinality 1"), true),
        (on(":d", "owl:cardinality 1"), true),
    ];
    let around: [&dyn Fn(&str) -> String; 6] = [
        &|c| c.to_owned(),
        &|c| format!("[ a owl:Class ; owl:unionOf ( :A {c} ) ]"),
        &|c| format!("[ a owl:Class ; owl:intersectionOf ( {c} :A ) ]"),
        &|c| format!("[ a owl:Class ; owl:complementOf {c} ]"),
        &|c| on(":p", &format!("owl:someValuesFrom {c}")),
        &|c| on(":p", &format!("owl:allValuesFrom {c}")),
    ];
    for (class, open) in &leaf {
        for wrap in around {
            let c = wrap(class);
            for axiom in [
                format!("{c} owl:equivalentClass {c} ."),
                format!("{c} owl:disjointWith {c} ."),
                format!(":A owl:disjointUnionOf ( {c} {c} ) ."),
            ] {
                let r = report(&axiom);
                if *open {
                    assert_eq!(r.verdict(), None, "{axiom}: {r:?}");
                    assert_eq!(r.unchecked.len(), 1);
                    assert!(r.unchecked[0].rule.contains("cardinality operands"));
                } else {
                    let found = kinds(&r);
                    assert_eq!(found, [ViolationKind::InsufficientOperands], "{axiom}");
                }
            }
        }
    }
}

// ============================== properties ==============================

#[test]
fn a_property_that_is_not_simple_is_named() {
    let most = |p: &str| {
        format!(
            ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty {p} ; owl:maxCardinality 1 ] ."
        )
    };
    let message = |body: &str| {
        let r = report(body);
        assert_eq!(kinds(&r), [ViolationKind::NonSimpleProperty], "{body}");
        r.violations[0].message.clone()
    };
    let m = message(&most(":t"));
    assert!(m.starts_with("http://ex/t is not simple"), "{m}");
    let m = message(&most("[ owl:inverseOf :t ]"));
    assert!(
        m.starts_with("ObjectInverseOf(http://ex/t) is not simple"),
        "{m}"
    );
    // The inverse of a transitive property is transitive, by whatever axiom it is one.
    for axiom in [":t owl:inverseOf :q .", ":q owl:inverseOf :t ."] {
        let m = message(&format!("{axiom} {}", most(":q")));
        assert!(m.starts_with("http://ex/q is not simple"), "{m}");
    }
    let r = report(&format!(":p owl:inverseOf :q . {}", most(":q")));
    assert!(r.is_dl());
}

// ============================== individuals ==============================

#[test]
fn blank_nodes_in_classes_are_left_open() {
    let one_of = |i: &str| format!("[ a owl:Class ; owl:oneOf ( :a {i} ) ]");
    let value = |i: &str| format!("[ a owl:Restriction ; owl:onProperty :p ; owl:hasValue {i} ]");
    for (x, y, open) in [
        (":a", ":b", false),
        ("_:x", ":b", true),
        (":a", "_:y", true),
        ("_:x", "_:y", true),
    ] {
        for (sub, sup) in [
            (one_of(x), one_of(y)),
            (value(x), value(y)),
            (one_of(x), value(y)),
            (value(x), one_of(y)),
        ] {
            let r = report(&format!("{sub} rdfs:subClassOf {sup} ."));
            assert!(r.violations.is_empty());
            assert_eq!(r.unchecked.len(), usize::from(open), "{sub} {sup}: {r:?}");
        }
    }
}

// ============================== datatypes ==============================

#[test]
fn a_repeated_definition_counts_once() {
    let def = "[ a rdfs:Datatype ; owl:datatypeComplementOf xsd:string ]";
    let twice = format!(":dt a rdfs:Datatype . :dt owl:equivalentClass {def} , {def} .");
    let r = plain(&twice);
    assert!(r.is_dl(), "{r:?}");
}

#[test]
fn a_datatype_without_a_definition_names_its_declaration() {
    let found = full(":A a owl:Class . :dt a rdfs:Datatype . :d a owl:DatatypeProperty .");
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].0, &found[0].2[..]),
        (ViolationKind::UnknownDatatype, &[1][..])
    );
}

/// A wrong literal in an annotation is a smaller fault than one in an axiom.
#[test]
fn wrong_literals_in_annotations_are_marked() {
    let bad = "\"x\"^^xsd:integer";
    for (body, at, annotation) in [
        (":a rdfs:label {} .", 0, true),
        (":n a owl:AnnotationProperty . :a :n {} .", 1, true),
        (":o a owl:Ontology . :o rdfs:label {} .", 1, true),
        (":o a owl:Ontology . :o :u {} .", 1, true),
        (":a :u {} .", 0, false),
        (":d a owl:DatatypeProperty . :a :d {} .", 1, false),
    ] {
        let found = full(&body.replace("{}", bad));
        let literal: Vec<_> = found
            .iter()
            .filter(|v| v.0 == ViolationKind::IllTypedLiteral)
            .map(|v| (&v.2[..], v.3))
            .collect();
        assert_eq!(literal, [(&[at][..], annotation)], "{body}: {found:?}");
    }
}

fn facet(datatype: &str, facet: &str, value: &str) -> Option<bool> {
    let r = report(&format!(
        ":d rdfs:range [ a rdfs:Datatype ; owl:onDatatype {datatype} ;
             owl:withRestrictions ( [ {facet} {value} ] ) ] ."
    ));
    assert!(kinds(&r).iter().all(|&k| k == ViolationKind::InvalidFacet));
    r.verdict()
}

/// The value of a facet: right, wrong, or (`None`) not decided.
#[test]
fn facet_values_are_checked_against_the_datatype() {
    for f in ["xsd:length", "xsd:minLength", "xsd:maxLength"] {
        for (value, verdict) in [
            ("0", true),
            ("12", true),
            ("\"3\"^^xsd:byte", true),
            ("4.0", true),
            ("-1", false),
            ("1.5", false),
            ("\"1\"", false),
            ("1e0", false),
        ] {
            assert_eq!(facet("xsd:string", f, value), Some(verdict), "{f} {value}");
        }
    }
    let day = "\"2020-01-01T00:00:00Z\"^^xsd:dateTime";
    let local = "\"2020-01-01T00:00:00\"^^xsd:dateTime";
    let third = "\"1/3\"^^owl:rational";
    for f in ["min", "max"].map(|m| [format!("xsd:{m}Inclusive"), format!("xsd:{m}Exclusive")]) {
        for f in f {
            for (datatype, value, verdict) in [
                ("xsd:integer", "5", Some(true)),
                ("xsd:integer", "5.0", Some(true)),
                ("xsd:integer", "0.5", None),
                ("xsd:integer", "\"5\"", Some(false)),
                ("xsd:integer", "5e0", Some(false)),
                ("xsd:byte", "127", Some(true)),
                ("xsd:byte", "128", None),
                ("xsd:decimal", "0.5", Some(true)),
                ("xsd:decimal", third, None),
                ("owl:rational", third, Some(true)),
                ("owl:rational", "5e0", Some(false)),
                ("owl:real", third, Some(true)),
                ("owl:real", "\"5\"", Some(false)),
                ("owl:real", day, Some(false)),
                ("xsd:double", "5e0", Some(true)),
                ("xsd:double", "5", Some(false)),
                ("xsd:double", "\"5\"^^xsd:float", Some(false)),
                ("xsd:dateTime", day, Some(true)),
                ("xsd:dateTime", local, Some(true)),
                ("xsd:dateTime", "5", Some(false)),
                ("xsd:dateTimeStamp", day, Some(true)),
                ("xsd:dateTimeStamp", local, None),
            ] {
                assert_eq!(
                    facet(datatype, &f, value),
                    verdict,
                    "{datatype} {f} {value}"
                );
            }
        }
    }
}

/// RFC 4647 §2.1: letters first, then letters or digits, one to eight in each part.
#[test]
fn language_ranges_are_basic_ranges() {
    for (range, valid) in [
        ("*", true),
        ("a", true),
        ("en", true),
        ("abcdefgh", true),
        ("abcdefghi", false),
        ("", false),
        ("e1", false),
        ("1", false),
        ("é", false),
        ("en-1", true),
        ("en-12345678", true),
        ("en-123456789", false),
        ("en-latn-gb", true),
        ("en-", false),
        ("-en", false),
        ("en--gb", false),
        ("en-é", false),
        ("en-*", false),
        ("**", false),
    ] {
        let found = facet("rdf:PlainLiteral", "rdf:langRange", &format!("\"{range}\""));
        assert_eq!(found, Some(valid), "{range}");
    }
}

// ============================== every place of an axiom ==============================

/// Axioms with a class in the place of `{}`.
const CLASS_AXIOMS: [&str; 12] = [
    "{} rdfs:subClassOf :A .",
    ":A rdfs:subClassOf {} .",
    ":A owl:equivalentClass {} .",
    ":A owl:disjointWith {} .",
    "[ a owl:AllDisjointClasses ; owl:members ( :A :B {} ) ] .",
    ":A owl:disjointUnionOf ( :B {} ) .",
    ":p rdfs:domain {} .",
    ":p rdfs:range {} .",
    ":d rdfs:domain {} .",
    "{} owl:hasKey ( :p :d ) .",
    ":a a {} .",
    "{} owl:equivalentClass :A .",
];

/// Classes with a class in them.
const CLASS_PARTS: [&str; 9] = [
    "{}",
    "[ a owl:Class ; owl:intersectionOf ( :A {} ) ]",
    "[ a owl:Class ; owl:unionOf ( {} :A ) ]",
    "[ a owl:Class ; owl:complementOf {} ]",
    "[ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom {} ]",
    "[ a owl:Restriction ; owl:onProperty :p ; owl:allValuesFrom {} ]",
    "[ a owl:Restriction ; owl:onProperty :p ; owl:minQualifiedCardinality 2 ; owl:onClass {} ]",
    "[ a owl:Restriction ; owl:onProperty :p ; owl:maxQualifiedCardinality 2 ; owl:onClass {} ]",
    "[ a owl:Restriction ; owl:onProperty :p ; owl:qualifiedCardinality 2 ; owl:onClass {} ]",
];

/// Classes with a data range in them.
const RANGE_PLACES: [&str; 5] = [
    "[ a owl:Restriction ; owl:onProperty :d ; owl:someValuesFrom {} ]",
    "[ a owl:Restriction ; owl:onProperty :d ; owl:allValuesFrom {} ]",
    "[ a owl:Restriction ; owl:onProperty :d ; owl:minQualifiedCardinality 2 ; owl:onDataRange {} ]",
    "[ a owl:Restriction ; owl:onProperty :d ; owl:maxQualifiedCardinality 2 ; owl:onDataRange {} ]",
    "[ a owl:Restriction ; owl:onProperty :d ; owl:qualifiedCardinality 2 ; owl:onDataRange {} ]",
];

/// Data ranges with a data range in them.
const RANGE_PARTS: [&str; 4] = [
    "{}",
    "[ a rdfs:Datatype ; owl:intersectionOf ( xsd:string {} ) ]",
    "[ a rdfs:Datatype ; owl:unionOf ( {} xsd:string ) ]",
    "[ a rdfs:Datatype ; owl:datatypeComplementOf {} ]",
];

#[test]
fn a_fault_is_found_in_every_class_of_an_axiom() {
    let faults = [
        (
            "[ a owl:Restriction ; owl:onProperty :t ; owl:maxCardinality 1 ]",
            ViolationKind::NonSimpleProperty,
        ),
        (
            "[ a owl:Restriction ; owl:onProperty :t ; owl:hasSelf true ]",
            ViolationKind::NonSimpleProperty,
        ),
        (
            "[ a owl:Restriction ; owl:onProperty :d ; owl:hasValue \"x\"^^xsd:integer ]",
            ViolationKind::IllTypedLiteral,
        ),
    ];
    for axiom in CLASS_AXIOMS {
        for part in CLASS_PARTS {
            for (fault, kind) in faults {
                let body = axiom.replace("{}", &part.replace("{}", fault));
                assert_eq!(kinds(&report(&body)), [kind], "{body}");
            }
        }
        let body = axiom.replace("{}", CLASS_PARTS[4]).replace("{}", ":B");
        assert!(report(&body).is_dl(), "{body}");
    }
}

#[test]
fn a_fault_is_found_in_every_data_range_of_an_axiom() {
    let faults = [
        (
            "[ a rdfs:Datatype ; owl:oneOf ( 1 \"x\"^^xsd:integer ) ]",
            &[ViolationKind::IllTypedLiteral][..],
        ),
        (
            "[ a rdfs:Datatype ; owl:onDatatype xsd:integer ;
               owl:withRestrictions ( [ xsd:minInclusive 1 ] [ xsd:maxInclusive \"x\"^^xsd:integer ] ) ]",
            &[ViolationKind::IllTypedLiteral, ViolationKind::InvalidFacet][..],
        ),
        ("xsd:date", &[ViolationKind::UnknownDatatype][..]),
    ];
    let mut axioms = vec![
        ":d rdfs:range {} .".to_owned(),
        ":dt a rdfs:Datatype ; owl:equivalentClass {} .".to_owned(),
    ];
    for place in RANGE_PLACES {
        axioms.push(CLASS_AXIOMS[1].replace("{}", place));
        axioms.push(CLASS_AXIOMS[6].replace("{}", &CLASS_PARTS[3].replace("{}", place)));
    }
    for axiom in &axioms {
        for part in RANGE_PARTS {
            for (fault, expected) in faults {
                let body = axiom.replace("{}", &part.replace("{}", fault));
                let mut found = kinds(&report(&body));
                found.sort_unstable();
                let mut expected = expected.to_vec();
                expected.sort_unstable();
                assert_eq!(found, expected, "{body}");
            }
        }
        assert!(
            report(&axiom.replace("{}", "xsd:integer")).is_dl(),
            "{axiom}"
        );
    }
}
