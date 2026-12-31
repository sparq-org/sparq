//! OWL 2 Profiles §§2–4. Every example goes through the RDF mapping.

use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_dl::owl2dl::{
    check_dl, check_profiles, extract, ProfileReport, ProfileViolationKind as Kind,
};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    :A a owl:Class . :B a owl:Class . :C a owl:Class . :Z a owl:Class .
    :p a owl:ObjectProperty . :q a owl:ObjectProperty . :r a owl:ObjectProperty .
    :s a owl:ObjectProperty . :t a owl:ObjectProperty .
"#;
const DECLS: &str = "
    :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
    :i a owl:NamedIndividual . :j a owl:NamedIndividual .
    :note a owl:AnnotationProperty . :about a owl:AnnotationProperty .
";

fn parse(body: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(&format!("{PRE}{DECLS}{body}"), "turtle")
        .unwrap_or_else(|e| panic!("{body}: {e}"))
}

// E/Q/R = confirmed member, - = definite violation, ? = unknown.
fn check(body: &str, dl_expected: Option<bool>, expected: &str) -> ProfileReport {
    let (dict, triples) = parse(body);
    let onto = extract(&dict, &triples).unwrap_or_else(|e| panic!("{body}: {e}"));
    let dl = check_dl(&dict, &onto);
    assert_eq!(dl.verdict(), dl_expected, "{body}: {dl:?}");
    let result = check_profiles(&dict, &onto, &dl);
    let mut actual = String::new();
    for (name, p) in [('E', &result.el), ('Q', &result.ql), ('R', &result.rl)] {
        actual.push(match p.verdict() {
            Some(true) => name,
            Some(false) => '-',
            None => '?',
        });
        assert_eq!(p.unchecked, dl.unchecked, "{body}");
        for v in &p.violations {
            assert!(!v.message.is_empty(), "{body}: {v:?}");
            assert!(!v.source.is_empty(), "{body}: {v:?}");
            assert!(v.source.iter().all(|&i| i < triples.len()), "{body}: {v:?}");
        }
    }
    assert_eq!(actual, expected, "{body}: {result:?}");
    result
}

// A grammar rejection needs a well-formed DL ontology to be a useful test.
fn grammar(body: &str, expected: &str) -> ProfileReport {
    check(body, Some(true), expected)
}

fn positions(expr: &str, sub: &str, sup: &str, equiv: &str, assertion: &str) {
    grammar(&format!("{expr} rdfs:subClassOf :Z ."), sub);
    grammar(&format!(":Z rdfs:subClassOf {expr} ."), sup);
    grammar(&format!(":Z owl:equivalentClass {expr} ."), equiv);
    grammar(&format!(":Z owl:disjointWith {expr} ."), sub);
    grammar(&format!(":i a {expr} ."), assertion);
    for place in [":p rdfs:domain", ":p rdfs:range", ":d rdfs:domain"] {
        grammar(&format!("{place} {expr} ."), sup);
    }
    // Keys use subClassExpression in RL. QL excludes the whole axiom.
    grammar(
        &format!("{expr} owl:hasKey ( :q :d ) ."),
        &sub.replace('Q', "-"),
    );
}

#[test]
fn boolean_classes_and_nominals() {
    // Expression, subclass, superclass, equivalent, assertion.
    for (c, sub, sup, eq, a) in [
        (":A", "EQR", "EQR", "EQR", "EQR"),
        ("owl:Nothing", "EQR", "EQR", "EQR", "EQR"),
        ("owl:Thing", "EQ-", "EQ-", "EQ-", "EQ-"),
        ("[ owl:intersectionOf (:A :B) ]", "E-R", "EQR", "E-R", "E-R"),
        ("[ owl:unionOf (:A :B) ]", "--R", "---", "---", "---"),
        ("[ owl:complementOf :A ]", "---", "-QR", "---", "--R"),
        ("[ owl:oneOf (:i) ]", "E-R", "E--", "E--", "E--"),
        ("[ owl:oneOf (:i :i) ]", "E-R", "E--", "E--", "E--"),
        ("[ owl:oneOf (:i :j) ]", "--R", "---", "---", "---"),
    ] {
        positions(c, sub, sup, eq, a);
    }
}

#[test]
fn quantifiers_and_values() {
    for (restriction, sub, sup, eq, a) in [
        (
            ":p ; owl:someValuesFrom owl:Thing",
            "EQR",
            "EQ-",
            "EQ-",
            "E--",
        ),
        (":p ; owl:someValuesFrom :A", "E-R", "EQ-", "E--", "E--"),
        (
            ":p ; owl:someValuesFrom owl:Nothing",
            "E-R",
            "EQ-",
            "E--",
            "E--",
        ),
        (":p ; owl:allValuesFrom :A", "---", "--R", "---", "--R"),
        (":p ; owl:hasValue :i", "E-R", "E-R", "E-R", "E-R"),
        (":p ; owl:hasSelf true", "E--", "E--", "E--", "E--"),
        (
            ":d ; owl:someValuesFrom xsd:string",
            "EQR",
            "EQ-",
            "EQ-",
            "E--",
        ),
        (
            ":d ; owl:allValuesFrom xsd:string",
            "---",
            "--R",
            "---",
            "--R",
        ),
        (":d ; owl:hasValue 1", "E-R", "E-R", "E-R", "E-R"),
    ] {
        positions(
            &format!("[ a owl:Restriction ; owl:onProperty {restriction} ]"),
            sub,
            sup,
            eq,
            a,
        );
    }
}

#[test]
fn qualified_and_unqualified_cardinalities() {
    for (role, qualifier) in [
        (":p", ""),
        (":p", "; owl:onClass owl:Thing"),
        (":p", "; owl:onClass :A"),
        (":d", ""),
        (":d", "; owl:onDataRange xsd:string"),
    ] {
        for (unqualified, qualified) in [
            ("cardinality", "qualifiedCardinality"),
            ("minCardinality", "minQualifiedCardinality"),
            ("maxCardinality", "maxQualifiedCardinality"),
        ] {
            let op = if qualifier.is_empty() {
                unqualified
            } else {
                qualified
            };
            for n in 0..=2 {
                let expr = format!(
                    r#"[ a owl:Restriction ; owl:onProperty {role} ; owl:{op} "{n}"^^xsd:nonNegativeInteger {qualifier} ]"#
                );
                let sup = if unqualified == "maxCardinality" && n <= 1 {
                    "--R"
                } else {
                    "---"
                };
                positions(&expr, "---", sup, "---", sup);
            }
        }
    }
}

#[test]
fn cardinality_diagnostics_do_not_blame_an_implicit_filler() {
    for (op, name) in [
        ("minCardinality", "ObjectMinCardinality"),
        ("cardinality", "ObjectExactCardinality"),
        ("maxCardinality", "ObjectMaxCardinality"),
    ] {
        let body = format!(
            r#":A rdfs:subClassOf [ a owl:Restriction ;
            owl:onProperty :p ; owl:{op} "2"^^xsd:nonNegativeInteger ] ."#
        );
        let report = grammar(&body, "---");
        for p in [report.el, report.ql, report.rl] {
            assert_eq!(p.violations.len(), 1, "{body}: {p:?}");
            assert!(p.violations[0].message.contains(name));
        }
    }
}

#[test]
fn nested_positions() {
    let union = "[ owl:unionOf (:A :B) ]";
    let and = "[ owl:intersectionOf (:A :B) ]";
    let neg = "[ owl:complementOf :A ]";
    let some =
        |c: &str| format!("[ a owl:Restriction ; owl:onProperty :q ; owl:someValuesFrom {c} ]");
    let all =
        |c: &str| format!("[ a owl:Restriction ; owl:onProperty :q ; owl:allValuesFrom {c} ]");
    let max = |c: &str| {
        format!(
            r#"[ a owl:Restriction ; owl:onProperty :q ; owl:maxQualifiedCardinality "1"^^xsd:nonNegativeInteger ; owl:onClass {c} ]"#
        )
    };
    let complement = |c: &str| format!("[ owl:complementOf {c} ]");
    let intersection = |c: &str| format!("[ owl:intersectionOf (:C {c}) ]");
    let disjunction = |c: &str| format!("[ owl:unionOf (:C {c}) ]");
    for (c, sub, sup, eq, a) in [
        (some(and), "E-R", "E--", "E--", "E--"),
        (some(union), "--R", "---", "---", "---"),
        (some(neg), "---", "---", "---", "---"),
        (all(union), "---", "---", "---", "---"),
        (all(neg), "---", "--R", "---", "--R"),
        (all("owl:Thing"), "---", "---", "---", "---"),
        (max(union), "---", "--R", "---", "--R"),
        (max(neg), "---", "---", "---", "---"),
        (complement(&some("owl:Thing")), "---", "-QR", "---", "--R"),
        (complement(&some(":A")), "---", "--R", "---", "--R"),
        (complement(neg), "---", "---", "---", "---"),
        (complement("owl:Thing"), "---", "-Q-", "---", "---"),
        (intersection(&some(":A")), "E-R", "EQ-", "E--", "E--"),
        (intersection(neg), "---", "-QR", "---", "--R"),
        (intersection("owl:Thing"), "E--", "EQ-", "E--", "E--"),
        (
            intersection("[ a owl:Restriction ; owl:onProperty :d ; owl:hasValue 1 ]"),
            "E-R",
            "E-R",
            "E-R",
            "E-R",
        ),
        (disjunction(neg), "---", "---", "---", "---"),
        (disjunction(&some(":A")), "--R", "---", "---", "---"),
    ] {
        positions(&c, sub, sup, eq, a);
    }
}

#[test]
fn axiom_kinds() {
    for (body, allowed) in [
        (":A owl:disjointUnionOf (:B :C) .", "---"),
        ("[] a owl:AllDisjointClasses ; owl:members (:A :B :C) .", "EQR"),
        (":p rdfs:subPropertyOf :q .", "EQR"),
        (":r owl:propertyChainAxiom (:p :q) .", "E-R"),
        (":p owl:equivalentProperty :q .", "EQR"),
        (":p owl:propertyDisjointWith :q .", "-QR"),
        (":p owl:inverseOf :q .", "-QR"),
        (":p a owl:FunctionalProperty .", "--R"),
        (":p a owl:InverseFunctionalProperty .", "--R"),
        (":p a owl:ReflexiveProperty .", "EQ-"),
        (":p a owl:IrreflexiveProperty .", "--R"),
        (":p a owl:SymmetricProperty .", "-QR"),
        (":p a owl:AsymmetricProperty .", "-QR"),
        (":p a owl:TransitiveProperty .", "E-R"),
        (":d rdfs:subPropertyOf :e .", "EQR"),
        (":d owl:equivalentProperty :e .", "EQR"),
        (":d owl:propertyDisjointWith :e .", "-QR"),
        (":d a owl:FunctionalProperty .", "E-R"),
        (":A owl:hasKey (:p :d) .", "E-R"),
        (":i owl:sameAs :j .", "E-R"),
        (":i owl:differentFrom :j .", "EQR"),
        (":i :p :j .", "EQR"),
        (":i :d 1 .", "EQR"),
        ("[] a owl:NegativePropertyAssertion ; owl:sourceIndividual :i ; owl:assertionProperty :p ; owl:targetIndividual :j .", "E-R"),
        ("[] a owl:NegativePropertyAssertion ; owl:sourceIndividual :i ; owl:assertionProperty :d ; owl:targetValue 1 .", "E-R"),
        (":A :note :B . :i rdfs:label \"name\"@en .", "EQR"),
        (":note rdfs:subPropertyOf :about .", "EQR"),
        (":note rdfs:domain :A ; rdfs:range :B .", "EQR"),
        (":o a owl:Ontology ; :note :i .", "EQR"),
        ("owl:Thing a owl:Class . owl:Nothing a owl:Class .", "EQR"),
        ("owl:Thing owl:intersectionOf (:A :B) .", "E--"),
    ] {
        grammar(body, allowed);
    }
}

#[test]
fn property_expressions() {
    for (body, expected) in [
        ("[ owl:inverseOf :p ] rdfs:subPropertyOf :q .", "-QR"),
        (":p rdfs:subPropertyOf [ owl:inverseOf :q ] .", "-QR"),
        (":r owl:propertyChainAxiom (:p [ owl:inverseOf :q ]) .", "--R"),
        ("[ owl:inverseOf :p ] rdfs:range :A .", "-QR"),
        (":A owl:hasKey ( [ owl:inverseOf :p ] ) .", "--R"),
        ("[ a owl:Restriction ; owl:onProperty [ owl:inverseOf :p ] ; owl:someValuesFrom owl:Thing ] rdfs:subClassOf :A .", "-QR"),
    ] {
        let report = grammar(body, expected);
        assert!(report.el.violations.iter().any(|v| v.kind == Kind::InverseProperty));
    }
    for body in [
        ":i owl:topObjectProperty :j .",
        ":i owl:bottomObjectProperty :j .",
        ":d rdfs:subPropertyOf owl:topDataProperty .",
        ":i owl:bottomDataProperty 1 .",
        "owl:topObjectProperty a owl:ObjectProperty .",
        "owl:bottomDataProperty a owl:DatatypeProperty .",
        "[ owl:inverseOf owl:topObjectProperty ] rdfs:domain :A .",
        "[ a owl:Restriction ; owl:onProperty owl:bottomObjectProperty ; owl:someValuesFrom owl:Thing ] rdfs:subClassOf :B .",
    ] {
        let expected = if body.starts_with("[ owl:inverseOf") { "-Q-" } else { "EQ-" };
        let report = grammar(body, expected);
        assert_eq!(report.rl.violations[0].kind, Kind::BuiltinProperty);
    }
    // A mention as an annotation value is just an IRI.
    grammar(":A :note owl:topObjectProperty .", "EQR");
}

#[test]
fn anonymous_individuals_are_distinct_from_structural_blank_nodes() {
    for body in ["_:x a :A .", "_:x :d 1 .", "_:x :p _:y ."] {
        grammar(body, "--R");
    }
    for body in [
        ":i :p _:x .", "_:x :p :j .",
        ":i owl:sameAs _:x .", "_:x owl:differentFrom :j .",
        "_:x :note :i .", ":i :note _:x .", ":o a owl:Ontology ; :note _:x .",
        "[ owl:oneOf (_:x) ] rdfs:subClassOf :A .",
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:hasValue _:x ] .",
        "[] a owl:NegativePropertyAssertion ; owl:sourceIndividual _:x ; owl:assertionProperty :p ; owl:targetIndividual :i .",
        "[] a owl:NegativePropertyAssertion ; owl:sourceIndividual :i ; owl:assertionProperty :p ; owl:targetIndividual _:x .",
        "[] a owl:NegativePropertyAssertion ; owl:sourceIndividual _:x ; owl:assertionProperty :d ; owl:targetValue 1 .",
    ] {
        let report = check(body, None, "--?");
        for p in [report.el, report.ql] {
            assert!(p.violations.iter().any(|v| v.kind == Kind::AnonymousIndividual), "{body}");
        }
    }
}

#[test]
fn datatype_map_in_ranges_declarations_and_literals() {
    // §§2.2.1, 3.2.1, 4.2.1. rdfs:Literal and owl:real have no lexical forms.
    for (datatype, lexical, allowed) in [
        ("rdf:PlainLiteral", "word@en", "EQR"),
        ("rdf:XMLLiteral", "", "EQR"),
        ("rdfs:Literal", "", "EQR"),
        ("owl:real", "", "EQ-"),
        ("owl:rational", "1/3", "EQ-"),
        ("xsd:decimal", "1.2", "EQR"),
        ("xsd:integer", "1", "EQR"),
        ("xsd:nonNegativeInteger", "0", "EQR"),
        ("xsd:nonPositiveInteger", "0", "--R"),
        ("xsd:positiveInteger", "1", "--R"),
        ("xsd:negativeInteger", "-1", "--R"),
        ("xsd:long", "1", "--R"),
        ("xsd:int", "1", "--R"),
        ("xsd:short", "1", "--R"),
        ("xsd:byte", "1", "--R"),
        ("xsd:unsignedLong", "1", "--R"),
        ("xsd:unsignedInt", "1", "--R"),
        ("xsd:unsignedShort", "1", "--R"),
        ("xsd:unsignedByte", "1", "--R"),
        ("xsd:float", "1.5", "--R"),
        ("xsd:double", "1.5", "--R"),
        ("xsd:string", "x", "EQR"),
        ("xsd:normalizedString", "x", "EQR"),
        ("xsd:token", "x", "EQR"),
        ("xsd:language", "en", "--R"),
        ("xsd:Name", "nm", "EQR"),
        ("xsd:NCName", "nm", "EQR"),
        ("xsd:NMTOKEN", "nm", "EQR"),
        ("xsd:boolean", "true", "--R"),
        ("xsd:hexBinary", "FF", "EQR"),
        ("xsd:base64Binary", "WA==", "EQR"),
        ("xsd:anyURI", "http://ex/", "EQR"),
        ("xsd:dateTime", "2020-01-01T00:00:00", "EQR"),
        ("xsd:dateTimeStamp", "2020-01-01T00:00:00Z", "EQR"),
        ("rdf:langString", "", "---"),
    ] {
        grammar(&format!(":d rdfs:range {datatype} ."), allowed);
        grammar(&format!("{datatype} a rdfs:Datatype ."), allowed);
        if !lexical.is_empty() {
            grammar(&format!(r#":i :d "{lexical}"^^{datatype} ."#), allowed);
        }
    }
    // Language-tagged strings have a production of their own. XML content
    // verification is left open by the underlying OWL 2 DL checker.
    grammar(r#":i :d "word"@en ."#, "EQR");
    check(r#":i :d "<a/>"^^rdf:XMLLiteral ."#, None, "???");
}

#[test]
fn ranges_in_definitions_axioms_and_restrictions() {
    for (range, expected, rl_super) in [
        ("xsd:string", "EQR", "--R"),
        ("[ a rdfs:Datatype ; owl:intersectionOf (xsd:integer xsd:decimal) ]", "EQR", "--R"),
        ("[ a rdfs:Datatype ; owl:unionOf (xsd:integer xsd:string) ]", "---", "---"),
        ("[ a rdfs:Datatype ; owl:datatypeComplementOf xsd:integer ]", "---", "---"),
        ("[ a rdfs:Datatype ; owl:oneOf (1) ]", "E--", "---"),
        ("[ a rdfs:Datatype ; owl:oneOf (1 1) ]", "E--", "---"),
        ("[ a rdfs:Datatype ; owl:oneOf (1 2) ]", "---", "---"),
        ("[ a rdfs:Datatype ; owl:oneOf (true) ]", "---", "---"),
        ("[ a rdfs:Datatype ; owl:intersectionOf (xsd:string xsd:boolean) ]", "--R", "--R"),
        ("[ a rdfs:Datatype ; owl:intersectionOf (xsd:integer [ a rdfs:Datatype ; owl:oneOf (1) ]) ]", "E--", "---"),
        ("[ a rdfs:Datatype ; owl:onDatatype xsd:integer ; owl:withRestrictions ( [ xsd:minInclusive 0 ] ) ]", "---", "---"),
    ] {
        grammar(&format!(":d rdfs:range {range} ."), expected);
        grammar(&format!(":dt a rdfs:Datatype ; owl:equivalentClass {range} ."), expected);
        grammar(&format!("[ a owl:Restriction ; owl:onProperty :d ; owl:someValuesFrom {range} ] rdfs:subClassOf :A ."), expected);
        grammar(&format!(":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ; owl:allValuesFrom {range} ] ."), rl_super);
        grammar(&format!(r#":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ; owl:maxQualifiedCardinality "1"^^xsd:nonNegativeInteger ; owl:onDataRange {range} ] ."#), rl_super);
    }
    // A definition is allowed, but only predefined datatypes can fill DataRange.
    grammar(
        ":dt a rdfs:Datatype ; owl:equivalentClass xsd:string . :d rdfs:range :dt .",
        "---",
    );
}

#[test]
fn facets() {
    for (base, facet, value) in [
        ("xsd:integer", "xsd:minInclusive", "1"),
        ("xsd:integer", "xsd:maxInclusive", "1"),
        ("xsd:integer", "xsd:minExclusive", "1"),
        ("xsd:integer", "xsd:maxExclusive", "1"),
        ("xsd:string", "xsd:length", "1"),
        ("xsd:string", "xsd:minLength", "1"),
        ("xsd:string", "xsd:maxLength", "1"),
        ("xsd:string", "xsd:pattern", "\"[a-z]\""),
        ("rdf:PlainLiteral", "rdf:langRange", "\"en\""),
    ] {
        let body = format!(":d rdfs:range [ a rdfs:Datatype ; owl:onDatatype {base} ; owl:withRestrictions ( [ {facet} {value} ] ) ] .");
        let dl = (facet != "xsd:pattern").then_some(true);
        let report = check(&body, dl, "---");
        for p in [report.el, report.ql, report.rl] {
            assert_eq!(p.violations[0].kind, Kind::DataRange);
            assert!(p.violations[0].message.contains("DatatypeRestriction"));
            assert!(p.violations[0]
                .message
                .contains(facet.split_once(':').unwrap().1));
        }
    }
}

#[test]
fn literals_in_assertions_annotations_and_nested_expressions() {
    for template in [
        ":i :d VALUE .",
        "[] a owl:NegativePropertyAssertion ; owl:sourceIndividual :i ; owl:assertionProperty :d ; owl:targetValue VALUE .",
        ":A rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :d ; owl:hasValue VALUE ] .",
        ":d rdfs:range [ a rdfs:Datatype ; owl:oneOf (VALUE) ] .",
        ":i :note VALUE .",
        ":o a owl:Ontology ; :note VALUE .",
        ":A rdfs:subClassOf :B . [] a owl:Axiom ; owl:annotatedSource :A ; owl:annotatedProperty rdfs:subClassOf ; owl:annotatedTarget :B ; :note VALUE .",
        ":o a owl:Ontology ; :note :j . [] a owl:Annotation ; owl:annotatedSource :o ; owl:annotatedProperty :note ; owl:annotatedTarget :j ; :about VALUE .",
    ] {
        for (value, bad, forbidden) in [
            ("true", "boolean", [true, true, false]),
            (r#""1/2"^^owl:rational"#, "rational", [false, false, true]),
        ] {
            let (dict, triples) = parse(&template.replace("VALUE", value));
            let onto = extract(&dict, &triples).unwrap();
            let dl = check_dl(&dict, &onto);
            assert!(dl.is_dl(), "{template}: {dl:?}");
            let report = check_profiles(&dict, &onto, &dl);
            for (p, expected) in [report.el, report.ql, report.rl].iter().zip(forbidden) {
                let rejected = p.violations.iter().any(|v| v.kind == Kind::Datatype && v.message.contains(bad));
                assert_eq!(rejected, expected, "{template}: {value}: {p:?}");
            }
        }
    }
}

#[test]
fn dl_is_a_prerequisite_and_diagnostics_accumulate() {
    use sparq_reason_dl::owl2dl::ViolationKind::*;
    for (body, kind) in [
        (":A rdfs:subClassOf :unknown .", Undeclared),
        (
            ":p a owl:TransitiveProperty, owl:FunctionalProperty .",
            NonSimpleProperty,
        ),
        (
            "owl:topDataProperty rdfs:subPropertyOf :d .",
            TopDataPropertyMisuse,
        ),
        (":i :note \"bad\"^^xsd:integer .", IllTypedLiteral),
        ("_:x :p _:x .", AnonymousIndividualCycle),
        (
            ":r owl:propertyChainAxiom (:p :q) . :q owl:propertyChainAxiom (:r :p) .",
            IrregularPropertyHierarchy,
        ),
    ] {
        let report = check(body, Some(false), "---");
        for p in [report.el, report.ql, report.rl] {
            assert!(
                p.violations.iter().any(|v| v.kind == Kind::Dl(kind)),
                "{body}: {p:?}"
            );
        }
    }

    // The source of each nested violation includes the restriction's list and
    // blank nodes. A DL rejection must not short-circuit the syntax walk.
    let body = ":M rdfs:subClassOf :N .
        :A rdfs:subClassOf [ owl:unionOf (:B [ a owl:Restriction ;
            owl:onProperty [ owl:inverseOf :p ] ; owl:allValuesFrom :C ]) ] .
        :d a owl:FunctionalProperty . :i :d true .";
    let (dict, triples) = parse(body);
    let onto = extract(&dict, &triples).unwrap();
    let dl = check_dl(&dict, &onto);
    assert_eq!(dl.violations.len(), 2);
    let report = check_profiles(&dict, &onto, &dl);
    for p in [&report.el, &report.ql, &report.rl] {
        for v in &dl.violations {
            assert!(p.violations.iter().any(|d| d.kind == Kind::Dl(v.kind)
                && d.message.as_ref() == v.message
                && *d.source == v.source));
        }
    }
    let el = &report.el.violations;
    let src = &onto.logical_axioms().nth(1).unwrap().source;
    for construct in ["ObjectUnionOf", "ObjectInverseOf", "ObjectAllValuesFrom"] {
        let v = el.iter().find(|v| v.message.contains(construct)).unwrap();
        assert_eq!(v.source.as_ref(), src);
    }
    assert_eq!(el.len(), 6);
    assert_eq!(report.ql.violations.len(), 6);
    // RL rejects the union on the right and the universal in a union operand.
    let names: Vec<_> = report
        .rl
        .violations
        .iter()
        .filter(|v| v.kind == Kind::ClassExpression)
        .map(|v| v.message.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(names, ["ObjectAllValuesFrom", "ObjectUnionOf"]);
    assert_eq!(report.rl.violations.len(), 4);
}

#[test]
fn imports_make_only_undecided_checks_unknown() {
    const HEADER: &str = ":o a owl:Ontology ; owl:imports :missing .";
    for (body, expected) in [
        ("", "???"),
        (":A rdfs:subClassOf :notDeclaredHere .", "???"),
        (":i owl:sameAs :j .", "?-?"),
        (":p a owl:ReflexiveProperty .", "??-"),
        (":p a owl:SymmetricProperty .", "-??"),
        (":r owl:propertyChainAxiom (:p :q) ; rdfs:range :A .", "?-?"),
    ] {
        check(&format!("{HEADER} {body}"), None, expected);
    }
    check(
        &format!("{HEADER} :i :d \"bad\"^^xsd:integer ."),
        Some(false),
        "---",
    );
}

#[test]
fn el_range_restrictions_follow_only_simple_inclusions() {
    let chain = ":r owl:propertyChainAxiom (:p :q) .";
    for (other, expected) in [
        (":r rdfs:range :A .", "--R"),
        (":r rdfs:range :A . :p rdfs:range :A .", "--R"),
        (":r owl:propertyChainAxiom (:p :s) ; rdfs:range :A . :s rdfs:range :A .", "--R"),
        (":r owl:propertyChainAxiom (:p :s) ; rdfs:range :A . :q rdfs:range :A .", "--R"),
        (":r rdfs:range :A . :q rdfs:range :B .", "--R"),
        (":r rdfs:range :A . :q rdfs:range :A .", "E-R"),
        (":r rdfs:range :A, :B . :q rdfs:range :A .", "--R"),
        (":r rdfs:range :A . :q rdfs:subPropertyOf :s . :s rdfs:range :A .", "E-R"),
        (":r rdfs:range :A . :s rdfs:subPropertyOf :q ; rdfs:range :A .", "--R"),
        (":r rdfs:subPropertyOf :s . :s rdfs:subPropertyOf :t . :t rdfs:range :A .", "--R"),
        (":r rdfs:subPropertyOf :s . :s rdfs:subPropertyOf :r ; rdfs:range :A . :q rdfs:range :A .", "E-R"),
        (":r rdfs:subPropertyOf :s . :s rdfs:subPropertyOf :r ; rdfs:range :A .", "--R"),
        (":s rdfs:subPropertyOf :r ; rdfs:range :A .", "E-R"),
        (":r owl:equivalentProperty :s . :s rdfs:range :A .", "E-R"),
        (":r rdfs:range :A . :q owl:equivalentProperty :s . :s rdfs:range :A .", "--R"),
        (":s owl:propertyChainAxiom (:r :p) ; rdfs:range :A . :p rdfs:range :A .", "E-R"),
        (":r rdfs:domain :A .", "E-R"),
    ] {
        grammar(&format!("{chain} {other}"), expected);
    }
    grammar(
        ":r owl:propertyChainAxiom (:p :q :s) ; rdfs:range :A . :q rdfs:range :A .",
        "--R",
    );
    grammar(
        ":r owl:propertyChainAxiom (:p :q :s) ; rdfs:range :A . :s rdfs:range :A .",
        "E-R",
    );
    grammar(":r a owl:TransitiveProperty ; rdfs:range :A .", "E-R");
    grammar(":r a owl:ReflexiveProperty ; rdfs:range :A .", "EQ-");
    grammar(":r owl:propertyChainAxiom (:p :r) ; rdfs:range :A .", "E-R");
    grammar(":p rdfs:subPropertyOf :r . :r rdfs:range :A .", "EQR");
}

#[test]
fn el_range_equality_is_structural() {
    let chain = ":r owl:propertyChainAxiom (:p :q) .";
    let range = |classes: &str, types: &str| {
        format!(
            "[ owl:intersectionOf ( {classes} [ a owl:Restriction ; owl:onProperty :d ;
           owl:someValuesFrom [ a rdfs:Datatype ; owl:intersectionOf ( {types} ) ] ] ) ]"
        )
    };
    let required = range(":A :B", "xsd:decimal xsd:integer");
    let reordered = range(":B :A", "xsd:integer xsd:decimal");
    let different = range(":B :C", "xsd:integer xsd:decimal");
    let body = format!("{chain} :r rdfs:range {required} .");
    grammar(&format!("{body} :q rdfs:range {reordered} ."), "E--");
    grammar(
        &format!("{body} :q rdfs:range {different} . :C owl:equivalentClass :A ."),
        "---",
    );
}

#[test]
fn el_reports_first_missing_range_without_the_hierarchy_path() {
    let chain = ":r owl:propertyChainAxiom (:p :q) .";
    let path = ":r rdfs:subPropertyOf :s . :s rdfs:subPropertyOf :t .";
    // :A occurs first on an unrelated property. The first applicable range
    // is inherited from :t even though :r also has a direct range.
    let body = format!("{chain} {path} :p rdfs:range :A . :t rdfs:range :B . :r rdfs:range :A .");
    let base = parse("").1.len();
    let end = parse(chain).1.len();
    for (extra, offset, carrier, class) in [("", 0, "t", "B"), (":q rdfs:range :B .", 1, "r", "A")]
    {
        let report = grammar(&format!("{body} {extra}"), "--R");
        let [v] = report.el.violations.as_slice() else {
            panic!("expected one missing range: {:?}", report.el);
        };
        assert_eq!(v.kind, Kind::ChainRange);
        assert!(v.message.contains("ObjectPropertyChain"));
        let expected: Vec<_> = (base..end).chain([end + 3 + offset]).collect();
        assert_eq!(v.source.as_ref(), expected);
        for name in ["q", "r", carrier, class] {
            assert!(
                v.message.contains(&format!("<http://ex/{name}>")),
                "{}",
                v.message
            );
        }
    }
}

#[test]
fn el_many_ranges_and_chains_have_linear_diagnostics() {
    use std::fmt::Write;
    // Cross two full batches and a partial one. Each chain has its own last property.
    const N: usize = 130;
    let mut body = String::from(":h0 a owl:ObjectProperty .");
    for i in 0..N {
        writeln!(
            body,
            ":h{i} rdfs:subPropertyOf :h{j} . :h{j} a owl:ObjectProperty .
            :R{i} a owl:Class . :l{i} a owl:ObjectProperty .",
            j = i + 1
        )
        .unwrap();
    }
    let first_range = parse(&body).1.len();
    for i in 0..N {
        writeln!(body, ":h{N} rdfs:range :R{i} .").unwrap();
    }
    for i in 0..N {
        writeln!(body, ":h0 owl:propertyChainAxiom (:p :l{i}) .").unwrap();
    }
    let report = grammar(&body, "--R");
    let violations = &report.el.violations;
    assert_eq!(violations.len(), N);
    // One chain triple, two list cells of two triples each and one range triple.
    assert_eq!(
        violations.iter().map(|v| v.source.len()).sum::<usize>(),
        6 * N
    );
    for (i, v) in violations.iter().enumerate() {
        assert_eq!(v.kind, Kind::ChainRange);
        assert_eq!(v.source[0], first_range);
        assert!(v.message.contains(&format!("<http://ex/l{i}>")));
    }
}

#[test]
fn el_each_chain_selects_its_own_range() {
    let chains = ":r owl:propertyChainAxiom (:p :q), (:p :s), (:p :t) .";
    let body = format!(
        "{chains}
         :r rdfs:range owl:Thing, owl:Nothing, [ owl:intersectionOf (:A :B :C) ] .
         :s rdfs:range owl:Thing . :t rdfs:range owl:Thing, owl:Nothing ."
    );
    let report = grammar(&body, "---");
    let first_range = parse(chains).1.len();
    let violations = &report.el.violations;
    assert_eq!(violations.len(), 3);
    for (i, name) in ["owl:Thing", "owl:Nothing", "class expression in axiom"]
        .iter()
        .enumerate()
    {
        let v = &violations[i];
        assert_eq!(v.source.len(), 6);
        assert_eq!(v.source.last(), Some(&(first_range + i)));
        assert!(v.message.contains(name), "{}", v.message);
    }
}

#[test]
fn repeated_violations_share_the_source_of_a_long_axiom() {
    let names = (0..64)
        .map(|i| format!(":C{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(":A rdfs:subClassOf [ owl:unionOf ({names}) ] .");
    let report = check(&body, Some(false), "---");
    for p in [&report.el, &report.ql, &report.rl] {
        let dl: Vec<_> = p
            .violations
            .iter()
            .filter(|v| matches!(v.kind, Kind::Dl(_)))
            .collect();
        assert_eq!(dl.len(), 64);
        assert!(dl
            .iter()
            .all(|v| std::sync::Arc::ptr_eq(&v.source, &dl[0].source)));
    }
}

#[test]
fn el_long_property_hierarchy() {
    use std::fmt::Write;
    let mut body = String::from(":r owl:propertyChainAxiom (:p :q) ; rdfs:subPropertyOf :h0 .");
    for n in 0..2048 {
        writeln!(
            body,
            ":h{n} a owl:ObjectProperty ; rdfs:subPropertyOf :h{} .",
            n + 1
        )
        .unwrap();
    }
    body.push_str(":h2048 a owl:ObjectProperty ; rdfs:range :A .");
    grammar(&body, "--R");
    body.push_str(":q rdfs:subPropertyOf :h0 .");
    grammar(&body, "E-R");
}

#[test]
fn seeded_comparison_with_alch_routing() {
    use sparq_reason_dl::profile::profiles;

    fn expr(pick: &mut impl FnMut(usize) -> usize, depth: usize) -> String {
        let atoms = [":A", ":B", ":C", "owl:Thing", "owl:Nothing"];
        if depth == 0 || pick(3) == 0 {
            return atoms[pick(atoms.len())].into();
        }
        let inner = expr(pick, depth - 1);
        match pick(5) {
            op @ (0 | 1) => {
                let kind = ["intersectionOf", "unionOf"][op];
                // Keep the two operands distinct under structural equivalence.
                let other = if inner == ":B" { ":C" } else { ":B" };
                format!("[ owl:{kind} ({inner} {other}) ]")
            }
            2 => format!("[ owl:complementOf {inner} ]"),
            op => {
                let kind = ["someValuesFrom", "allValuesFrom"][op - 3];
                let role = [":p", ":q"][pick(2)];
                format!("[ a owl:Restriction ; owl:onProperty {role} ; owl:{kind} {inner} ]")
            }
        }
    }

    let mut seed = 0x739c_17d4_f249_6521_u64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut accepted = [0; 3];
    let mut differences = [0; 3];
    for _ in 0..512 {
        let mut ttl = PRE.to_string();
        for _ in 0..=pick(2) {
            let c = expr(&mut pick, 4);
            ttl += &match pick(9) {
                0 => format!("{c} rdfs:subClassOf :Z ."),
                1 => format!(":Z rdfs:subClassOf {c} ."),
                2 => format!(":Z owl:equivalentClass {c} ."),
                3 => format!(":Z owl:disjointWith {c} ."),
                4 => format!(":p rdfs:domain {c} ."),
                5 => format!(":p rdfs:range {c} ."),
                6 => format!(":i a {c} ."),
                7 => ":p rdfs:subPropertyOf :q .".into(),
                _ => ":i :p :j .".into(),
            };
            ttl.push('\n');
        }
        let anonymous = pick(5) == 0;
        if anonymous {
            ttl += "_:x a :A .";
        }
        let (dict, triples) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
        let small =
            sparq_reason_dl::extract(&dict, &triples).unwrap_or_else(|e| panic!("{ttl}: {e}"));
        let full = extract(&dict, &triples).unwrap_or_else(|e| panic!("{ttl}: {e}"));
        let dl = check_dl(&dict, &full);
        assert!(dl.is_dl(), "{ttl}: {dl:?}");
        let old = profiles(&small);
        let new = check_profiles(&dict, &full, &dl);
        for (i, (routing, profile)) in [(old.el, new.el), (old.ql, new.ql), (old.rl, new.rl)]
            .into_iter()
            .enumerate()
        {
            // ALCH stores an individual as an opaque ID. Only EL and QL require it to be named.
            let named_only = anonymous && i < 2;
            assert_eq!(
                profile.verdict(),
                Some(routing.is_in() && !named_only),
                "{ttl}: {routing:?} vs {profile:?}"
            );
            if named_only && routing.is_in() {
                assert_eq!(profile.violations.len(), 1);
                assert_eq!(profile.violations[0].kind, Kind::AnonymousIndividual);
                differences[i] += 1;
            }
            if profile.verdict() == Some(true) {
                accepted[i] += 1;
            }
        }
    }
    assert!(accepted.iter().all(|&n| n > 0 && n < 512));
    assert!(differences[0] > 0 && differences[1] > 0);
}

#[test]
fn a_shared_union_reports_each_construct_once_and_shares_messages() {
    use std::fmt::Write;
    use std::sync::Arc;
    let mut body = format!(
        "@prefix long: <http://ex/{}> . long: a owl:ObjectProperty .
        _:n0 a owl:Restriction ; owl:onProperty [ owl:inverseOf long: ] ; owl:minCardinality 2 .",
        "漢".repeat(2048)
    );
    for i in 0..10 {
        writeln!(
            body,
            "_:n{} a owl:Class ; owl:unionOf (_:n{i} _:n{i}) .",
            i + 1
        )
        .unwrap();
    }
    body.push_str(":A rdfs:subClassOf _:n10 .");
    let r = grammar(&body, "---");
    assert_eq!(r.el.violations.len(), 3);
    assert_eq!(r.ql.violations.len(), 2);
    assert_eq!(r.rl.violations.len(), 2);
    for v in &r.ql.violations {
        assert!(r
            .el
            .violations
            .iter()
            .any(|w| Arc::ptr_eq(&w.message, &v.message)));
    }
    // RL permits the nested unions in subclass position. Only the outer
    // union fails, so its diagnostic identifies a different position.
    assert!(r.ql.violations[1].message.contains("ObjectUnionOf"));
    assert!(r.ql.violations[1].message.contains("subclass expression"));
    assert!(r.rl.violations[1].message.contains("superclass expression"));
    assert!(r.rl.violations[0].message.contains("ObjectMinCardinality"));
    assert!(Arc::ptr_eq(
        &r.rl.violations[0].message,
        &r.ql.violations[0].message
    ));
    let inv =
        r.el.violations
            .iter()
            .find(|v| v.kind == Kind::InverseProperty)
            .unwrap();
    assert!(inv.message.contains("漢…>"));
    assert!(inv.message.len() < 200);
}

#[test]
fn many_axioms_bound_term_text_without_merging_distinct_entities() {
    use std::fmt::Write;
    let mut body = format!(
        "@prefix long: <http://ex/{}> . long:p a owl:ObjectProperty . long:q a owl:ObjectProperty .",
        "x".repeat(8192)
    );
    for i in 0..128 {
        writeln!(
            body,
            ":h{i} a owl:ObjectProperty ; owl:propertyChainAxiom
            ([ owl:inverseOf long:p ] [ owl:inverseOf long:p ] [ owl:inverseOf long:q ]) ."
        )
        .unwrap();
    }
    let r = grammar(&body, "--R");
    assert_eq!(r.el.violations.len(), 256);
    for vs in r.el.violations.chunks_exact(2) {
        assert_eq!(vs[0].source, vs[1].source);
        for v in vs {
            assert_eq!(v.kind, Kind::InverseProperty);
            assert!(v.message.contains('…'));
            assert!(v.message.len() < 200);
        }
    }
}

#[test]
fn inherited_messages_are_shared_and_bounded() {
    use std::sync::Arc;
    let body = format!(":A rdfs:subClassOf <http://ex/{}> .", "é".repeat(4096));
    let (dict, triples) = parse(&body);
    let onto = extract(&dict, &triples).unwrap();
    let dl = check_dl(&dict, &onto);
    assert_eq!(dl.violations.len(), 1);
    assert!(dl.violations[0].message.len() > 4096);
    let r = check_profiles(&dict, &onto, &dl);
    for check in [&r.el, &r.ql, &r.rl] {
        assert_eq!(check.violations.len(), 1);
        let v = &check.violations[0];
        assert!(v.message.contains('…'));
        assert!(v.message.ends_with("but not declared"));
        assert!(v.message.len() <= 256);
        assert!(Arc::ptr_eq(&r.el.violations[0].message, &v.message));
        assert_eq!(*v.source, dl.violations[0].source);
    }
}

#[test]
fn inherited_repeated_uses_are_grouped_per_axiom() {
    let body = ":p a owl:TransitiveProperty .
        _:r a owl:Restriction ; owl:onProperty :p ; owl:minCardinality 2 .
        _:u a owl:Class ; owl:unionOf (_:r _:r _:r) .
        :A rdfs:subClassOf _:u . :B rdfs:subClassOf _:u .";
    let (dict, triples) = parse(body);
    let onto = extract(&dict, &triples).unwrap();
    let dl = check_dl(&dict, &onto);
    assert_eq!(dl.violations.len(), 6);
    let r = check_profiles(&dict, &onto, &dl);
    for p in [&r.el, &r.ql, &r.rl] {
        let inherited: Vec<_> = p
            .violations
            .iter()
            .filter(|v| matches!(v.kind, Kind::Dl(_)))
            .collect();
        assert_eq!(inherited.len(), 2);
        assert_ne!(inherited[0].source, inherited[1].source);
    }
}

/// The same constructor can be forbidden on one side of an axiom and allowed on the other.
#[test]
fn a_construct_allowed_after_a_violation_is_not_reported_again() {
    let some = "[ a owl:Restriction ; owl:onProperty :p ; owl:someValuesFrom :A ]";
    let r = grammar(&format!("{some} rdfs:subClassOf {some} ."), "E--");
    // QL allows it as a superclass, RL as a subclass.
    for (check, side) in [(&r.ql, "a subclass"), (&r.rl, "a superclass")] {
        assert_eq!(check.violations.len(), 1, "{check:?}");
        assert!(check.violations[0].message.contains(side), "{check:?}");
    }
}

#[test]
fn a_facet_is_one_violation_and_its_restriction_no_second_one() {
    let r = grammar(
        ":d rdfs:range [ a rdfs:Datatype ; owl:onDatatype xsd:integer ;
             owl:withRestrictions ( [ xsd:minInclusive 1 ] [ xsd:maxInclusive 9 ] ) ] .",
        "---",
    );
    for check in [&r.el, &r.ql, &r.rl] {
        let mut messages: Vec<_> = check.violations.iter().map(|v| &*v.message).collect();
        messages.sort_unstable();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(messages[0].contains("facet") && messages[0].contains("maxInclusive"));
        assert!(messages[1].contains("facet") && messages[1].contains("minInclusive"));
    }
}

/// A property that is below another in two ways is below it once.
#[test]
fn el_ranges_follow_every_path_of_a_diamond() {
    let chain = ":r owl:propertyChainAxiom ( :p :q ) .";
    let diamond = |bottom: &str| {
        format!(
            "{bottom} rdfs:subPropertyOf :s , :t . :s rdfs:subPropertyOf :u . :t rdfs:subPropertyOf :u .
             :u a owl:ObjectProperty ; rdfs:range :A ."
        )
    };
    // The range of :u reaches :r, and nothing gives it to :q.
    grammar(&format!("{chain} {}", diamond(":r")), "--R");
    // Here :q has it from :u.
    grammar(
        &format!("{chain} :r rdfs:range :A . {}", diamond(":q")),
        "E-R",
    );
    // Two superproperties with the same range.
    let twice = ":q rdfs:subPropertyOf :s , :t . :s rdfs:range :A . :t rdfs:range :A .";
    grammar(&format!("{chain} :r rdfs:range :A . {twice}"), "E-R");
    grammar(&format!("{chain} :r rdfs:range :B . {twice}"), "--R");
}
