//! The rules of SHACL 1.2 on how many values of a property a shape can have, and on the
//! properties that only property shapes can have.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict};

const PREFIXES: &str = "
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    @prefix ex: <http://example.org/> .
";

fn graph(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{turtle}"), "turtle").unwrap()
}

/// What `validate_strict` refuses in the shapes graph, as "node property", and that the
/// diagnostics of `validate` name the same.
fn refused(shapes: &str) -> Vec<String> {
    let (data, shapes) = (graph("ex:a ex:p 1 ."), graph(shapes));
    let refused: Vec<(String, String)> = match validate_strict(&data, &shapes) {
        Ok(_) => Vec::new(),
        Err(failure) => {
            let ill_formed = failure.ill_formed.iter();
            ill_formed
                .map(|i| (i.node.to_string(), i.predicate.clone()))
                .collect()
        }
    };
    let report = validate(&data, &shapes);
    assert_eq!(report.diagnostics.len(), refused.len());
    refused
        .iter()
        .map(|(node, predicate)| {
            let node = node.rsplit(['/', '<']).next().unwrap().trim_matches('>');
            let node = if node.starts_with("_:") { "_:" } else { node };
            format!("{node} {}", predicate.rsplit('#').next().unwrap())
        })
        .collect()
}

#[test]
fn a_shape_has_at_most_one_value_for_these_properties() {
    for (other_statements, property, one, another) in [
        ("", "severity", "sh:Info", "sh:Warning"),
        ("", "deactivated", "true", "false"),
        ("sh:path ex:p ;", "values", "1", "2"),
        ("sh:path ex:p ;", "defaultValue", "1", "2"),
        ("", "datatype", "xsd:string", "xsd:integer"),
        ("", "nodeKind", "sh:IRI", "sh:Literal"),
        ("sh:path ex:p ;", "minCount", "0", "1"),
        ("sh:path ex:p ;", "maxCount", "0", "1"),
        ("", "minExclusive", "0", "1"),
        ("", "minInclusive", "0", "1"),
        ("", "maxExclusive", "0", "1"),
        ("", "maxInclusive", "0", "1"),
        ("", "minLength", "0", "1"),
        ("", "maxLength", "0", "1"),
        ("", "singleLine", "true", "false"),
        ("", "languageIn", "('en')", "('de')"),
        ("sh:path ex:p ;", "uniqueLang", "true", "false"),
        ("", "minListLength", "0", "1"),
        ("", "maxListLength", "0", "1"),
        ("", "uniqueMembers", "true", "false"),
        ("", "in", "(1)", "(2)"),
        ("", "pattern", "'a'", "'b'"),
        ("sh:pattern 'a' ;", "flags", "'i'", "'s'"),
        ("", "closed", "true", "false"),
        ("sh:closed true ;", "ignoredProperties", "(ex:p)", "(ex:q)"),
        ("sh:path ex:p ;", "reifierShape", "ex:T", "ex:U"),
        (
            "sh:path ex:p ; sh:reifierShape ex:T ;",
            "reificationRequired",
            "true",
            "false",
        ),
        (
            "sh:path ex:p ; sh:qualifiedMinCount 1 ;",
            "qualifiedValueShape",
            "ex:T",
            "ex:U",
        ),
        (
            "sh:path ex:p ; sh:qualifiedValueShape ex:T ;",
            "qualifiedMinCount",
            "0",
            "1",
        ),
        (
            "sh:path ex:p ; sh:qualifiedValueShape ex:T ;",
            "qualifiedMaxCount",
            "0",
            "1",
        ),
        (
            "sh:path ex:p ; sh:qualifiedValueShape ex:T ; sh:qualifiedMinCount 1 ;",
            "qualifiedValueShapesDisjoint",
            "true",
            "false",
        ),
    ] {
        let start = format!("ex:S sh:targetNode ex:a ; {other_statements} sh:{property} {one}");
        assert_eq!(refused(&format!("{start} .")), [""; 0], "{start}");
        let property = format!("S {property}");
        assert_eq!(refused(&format!("{start}, {another} .")), [property]);
    }
}

#[test]
fn other_properties_can_have_several_values() {
    let several = "ex:S sh:targetNode ex:a, ex:b ; sh:path ex:p ; sh:class ex:C, ex:D ;
        sh:hasValue 1, 2 ; sh:node ex:T, ex:U ; sh:equals ex:p, ex:q ; sh:message 'a'@en, 'b'@de .";
    assert_eq!(refused(several), [""; 0]);
}

#[test]
fn only_shapes_are_checked() {
    let other_node = "ex:S sh:targetNode ex:a . ex:x sh:severity sh:Info, sh:Warning .";
    assert_eq!(refused(other_node), [""; 0]);
}

#[test]
fn a_sparql_constraint_has_at_most_one_severity_and_one_deactivated() {
    let constraint = |more: &str| {
        refused(&format!(
            "ex:S sh:targetNode ex:a ; sh:sparql ex:C .
             ex:C sh:select 'SELECT $this WHERE {{ $this ?p ?o }}' ; {more} ."
        ))
    };
    assert_eq!(
        constraint("sh:severity sh:Info ; sh:deactivated true"),
        [""; 0]
    );
    assert_eq!(
        constraint("sh:severity sh:Info, sh:Warning"),
        ["C severity"]
    );
    assert_eq!(constraint("sh:deactivated true, false"), ["C deactivated"]);
}

#[test]
fn node_shapes_cannot_count_or_compare_values() {
    for statements in [
        "sh:minCount 1",
        "sh:maxCount 1",
        "sh:uniqueLang true",
        "sh:lessThan ex:q",
        "sh:lessThanOrEquals ex:q",
        "sh:qualifiedValueShape ex:T ; sh:qualifiedMinCount 1",
    ] {
        let property = statements[3..].split(' ').next().unwrap();
        let shape = format!("ex:S sh:targetNode ex:a ; {statements}");
        assert_eq!(refused(&format!("{shape} .")), [format!("S {property}")]);
        assert_eq!(refused(&format!("{shape} ; sh:path ex:p .")), [""; 0]);
    }
}

#[test]
fn a_property_shape_without_a_usable_path_is_refused_for_that_alone() {
    for shape in [
        "ex:S sh:targetNode ex:a ; sh:property [ sh:minCount 1 ] .",
        "[] a sh:PropertyShape ; sh:targetNode ex:a ; sh:minCount 1 .",
        "[] sh:targetNode ex:a ; sh:path 'p' ; sh:minCount 1 .",
    ] {
        assert_eq!(refused(shape), ["_: path"], "{shape}");
    }
}

#[test]
fn computed_values_and_reifier_shapes_need_a_predicate_path() {
    for property in ["values", "defaultValue", "reifierShape"] {
        for (path, well_formed) in [
            ("ex:p", true),
            ("(ex:p ex:q)", false),
            ("[ sh:inversePath ex:p ]", false),
        ] {
            let shape = format!("ex:S sh:targetNode ex:a ; sh:path {path} ; sh:{property} ex:b .");
            let expected = [format!("S {property}")];
            let expected = if well_formed { &[][..] } else { &expected };
            assert_eq!(refused(&shape), expected, "{shape}");
        }
    }
}

#[test]
fn the_annotations_of_a_constraint_have_at_most_one_severity() {
    let two = "ex:S sh:targetNode ex:a ;
        sh:pattern 'a' {| sh:severity sh:Info |} ; sh:flags 'i' {| sh:severity sh:Warning |} .";
    assert_eq!(refused(two), ["S severity"]);
    assert_eq!(refused(&two.replace("Info", "Warning")), [""; 0]);
    let two =
        "ex:S sh:targetNode ex:a ; sh:nodeKind sh:IRI {| sh:severity sh:Info, sh:Warning |} .";
    assert_eq!(refused(two), ["S severity"]);
    // Those of two constraints can differ.
    let separate = "ex:S sh:targetNode ex:a ; sh:nodeKind sh:IRI {| sh:severity sh:Info |} ;
        sh:minLength 1 {| sh:severity sh:Warning |} .";
    assert_eq!(refused(separate), [""; 0]);
}

#[test]
fn the_severity_of_an_annotation_is_an_iri() {
    let literal = "ex:S sh:targetNode ex:a ; sh:nodeKind sh:IRI ~ ex:r {| sh:severity 'Info' |} .";
    assert_eq!(refused(literal), ["r severity"]);
}

#[test]
fn one_annotation_of_a_statement_can_deactivate_it() {
    let shape = "ex:S sh:targetNode ex:a ; sh:nodeKind sh:IRI
        ~ ex:q {| sh:deactivated true |} ~ ex:r {| sh:message 'IRI' |} .";
    assert_eq!(refused(shape), [""; 0]);
    let both = shape.replace("sh:message 'IRI'", "sh:deactivated false");
    assert_eq!(refused(&both), ["S deactivated"]);
}

/// `validate` still applies each value of a repeated parameter.
#[test]
fn every_value_is_a_constraint_when_validation_goes_on() {
    let shapes = graph("ex:S sh:targetNode 'ab', 'bc', 'cd' ; sh:pattern 'a', 'b' .");
    let report = validate(&graph(""), &shapes);
    let results = |value: &str| {
        let of_value = |focus: &&oxrdf::Term| focus.to_string() == format!("\"{value}\"");
        report
            .results
            .iter()
            .map(|r| &r.focus_node)
            .filter(of_value)
            .count()
    };
    assert_eq!([results("ab"), results("bc"), results("cd")], [0, 1, 2]);
}

/// Another shape with two values must not make the answers of node expressions fail.
#[cfg(feature = "shacl-af")]
#[test]
fn node_expressions_still_use_the_other_shapes() {
    let shapes = graph(
        "@prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
         ex:S sh:targetNode ex:a ; sh:expression [ shnex:exists [
            shnex:filterShape ex:Number ; shnex:nodes [ shnex:pathValues ex:p ] ] ] .
         ex:Number sh:datatype xsd:integer .
         ex:Other sh:minLength 1, 2 .",
    );
    let holds = |value: &str| validate(&graph(&format!("ex:a ex:p {value} .")), &shapes).conforms;
    assert!(holds("1"));
    assert!(!holds("'one'"));
}
