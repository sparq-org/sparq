//! The rules of SHACL 1.2 on the type of the values that a shape gives to its properties, and
//! on the shapes that it can refer to.

use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, ValidationReport};

const PREFIXES: &str = "
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    @prefix ex: <http://example.org/> .
";

fn graph(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{turtle}"), "turtle").unwrap()
}

fn report(shapes: &str) -> ValidationReport {
    validate(&graph("ex:a ex:p 'x', 'y' ."), &graph(shapes))
}

/// The properties, by their local names, that `validate_strict` refuses for the statements of
/// a shape. The diagnostics of `validate` name as many.
fn refused(statements: &str) -> Vec<String> {
    let shapes = format!("ex:S sh:targetNode ex:a ; {statements} .");
    let refused: Vec<String> =
        match validate_strict(&graph("ex:a ex:p 'x', 'y' ."), &graph(&shapes)) {
            Ok(_) => Vec::new(),
            Err(failure) => {
                let predicates = failure.ill_formed.iter().map(|i| &i.predicate);
                predicates
                    .map(|p| p.rsplit('#').next().unwrap().to_string())
                    .collect()
            }
        };
    assert_eq!(report(&shapes).diagnostics.len(), refused.len(), "{shapes}");
    refused
}

fn check(property: &str, before: &str, well_formed: &[&str], ill_formed: &[&str]) {
    for value in well_formed {
        let statements = format!("{before} sh:{property} {value}");
        assert_eq!(refused(&statements), [""; 0], "{statements}");
    }
    for value in ill_formed {
        let statements = format!("{before} sh:{property} {value}");
        assert_eq!(refused(&statements), [property], "{statements}");
    }
}

#[test]
fn flags_have_the_type_boolean() {
    for (property, before) in [
        ("deactivated", ""),
        ("singleLine", ""),
        ("uniqueLang", "sh:path ex:p ;"),
        ("uniqueMembers", ""),
        ("closed", ""),
        (
            "reificationRequired",
            "sh:path ex:p ; sh:reifierShape ex:T ;",
        ),
        (
            "qualifiedValueShapesDisjoint",
            "sh:path ex:p ; sh:qualifiedMinCount 1 ; sh:qualifiedValueShape ex:T ;",
        ),
    ] {
        check(
            property,
            before,
            &["true", "false", "'1'^^xsd:boolean", "'0'^^xsd:boolean"],
            &[
                "'true'",
                "'false'",
                "1",
                "0",
                "'true'@en",
                "'yes'^^xsd:boolean",
                "'yes'",
            ],
        );
    }
    check("closed", "", &["sh:ByTypes"], &["ex:ByTypes"]);
}

#[test]
fn a_pattern_and_its_flags_are_plain_strings() {
    check(
        "pattern",
        "",
        &["'a'"],
        &["'a'@en", "5", "'a'^^ex:type", "ex:a"],
    );
    let flags = ["'i'", "'smixq'", "''"];
    check(
        "flags",
        "sh:pattern 'a' ;",
        &flags,
        &["'i'@en", "5", "ex:i", "'g'", "'iU'"],
    );
}

#[test]
fn languages_are_plain_strings() {
    let wrong = [
        "( 'en'@en )",
        "( 'de' 5 )",
        "( ex:en )",
        "( 'en'^^ex:type )",
        "'en'",
    ];
    check("languageIn", "", &["( 'en' 'de' )", "()"], &wrong);
}

#[test]
fn a_message_is_a_text() {
    let texts = ["'a'", "'a'@en", "'a'@ar--rtl", "'<b>a</b>'^^rdf:HTML"];
    let wrong = ["5", "ex:a", "'a'^^ex:type", "'<a/>'^^rdf:XMLLiteral"];
    check("message", "", &texts, &wrong);
    for message in texts {
        let annotated = format!("sh:minLength 1 {{| sh:message {message} |}}");
        assert_eq!(refused(&annotated), [""; 0]);
    }
    for message in wrong {
        let annotated = format!("sh:minLength 1 {{| sh:message {message} |}}");
        assert_eq!(refused(&annotated), ["message"]);
        let query = "sh:select 'SELECT $this WHERE { $this ?p ?o }'";
        let constraint = format!("sh:sparql [ {query} ; sh:message {message} ]");
        assert_eq!(refused(&constraint), ["message"]);
    }
}

#[test]
fn a_target_class_is_an_iri() {
    check("targetClass", "", &["ex:C"], &["[]", "'C'"]);
    check(
        "targetWhere",
        "",
        &["ex:T", "[ sh:nodeKind sh:IRI ]"],
        &["5"],
    );
}

#[test]
fn a_root_class_is_an_iri_or_a_list_of_iris() {
    check(
        "rootClass",
        "",
        &["ex:C", "( ex:C ex:D )"],
        &["'C'", "[]", "( ex:C 5 )"],
    );
}

#[test]
fn a_list_of_node_kinds_has_no_unions() {
    let kinds = [
        "sh:BlankNodeOrIRI",
        "( sh:BlankNode sh:IRI )",
        "( sh:Literal sh:TripleTerm )",
    ];
    let wrong = [
        "( sh:Literal sh:BlankNodeOrIRI )",
        "( sh:IRIOrLiteral )",
        "ex:IRIOrLiteral",
    ];
    check("nodeKind", "", &kinds, &wrong);
}

/// A least count below zero holds for every node, and so does a greatest one beyond any size.
/// The opposite can't be applied.
#[test]
fn a_limit_that_cannot_be_applied_is_refused() {
    let huge = "99999999999999999999999999999999999999999999";
    let property = "sh:path ex:p ;";
    let qualified = "sh:path ex:p ; sh:qualifiedValueShape ex:T ;";
    for (least, greatest, before) in [
        ("minCount", "maxCount", property),
        ("minLength", "maxLength", ""),
        ("qualifiedMinCount", "qualifiedMaxCount", qualified),
    ] {
        check(
            least,
            before,
            &["0", "-0", "-1", "+3"],
            &[huge, "18446744073709551616"],
        );
        let accepted = [
            "0",
            "-0",
            "+3",
            "18446744073709551615",
            "18446744073709551616",
            huge,
        ];
        check(greatest, before, &accepted, &["-1", &format!("-{huge}")]);
    }
    check("minListLength", "", &["0", "-0", "3"], &["-1", huge]);
    check("maxListLength", "", &["0", "-0", "3", huge], &["-1"]);
}

/// `-0` is the integer zero.
#[test]
fn a_signed_zero_is_applied() {
    let shapes = "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:maxCount -0 ] ,
        [ sh:path ex:p ; sh:qualifiedValueShape ex:T ; sh:qualifiedMaxCount -0 ] .";
    assert_eq!(report(shapes).results.len(), 2);
}

#[test]
fn a_node_shape_has_no_path() {
    assert_eq!(refused("a sh:NodeShape"), [""; 0]);
    assert_eq!(refused("a sh:PropertyShape ; sh:path ex:p"), [""; 0]);
    for class in [
        "sh:NodeShape",
        "sh:ShapeClass",
        "sh:NodeShape, sh:PropertyShape",
    ] {
        assert_eq!(
            refused(&format!("a {class} ; sh:path ex:p")),
            ["path"],
            "{class}"
        );
    }
}

#[test]
fn some_constraints_refer_to_node_shapes_only() {
    for (property, before) in [
        ("node", ""),
        ("memberShape", ""),
        ("reifierShape", "sh:path ex:p ;"),
    ] {
        check(
            property,
            before,
            &["ex:T", "[ sh:nodeKind sh:IRI ]"],
            &["[ sh:path ex:p ]"],
        );
    }
    check("not", "", &["ex:T", "[ sh:path ex:p ]"], &["5"]);
}

/// What `validate` applied before, it still applies.
#[test]
fn values_of_the_wrong_type_are_still_applied() {
    for (statements, results) in [
        ("sh:closed 'true'", 2),
        ("sh:deactivated 'true' ; sh:closed true", 0),
        (
            "sh:property [ sh:path ex:p ; sh:pattern 'X' ; sh:flags 'i'@en ]",
            1,
        ),
        (
            "sh:property [ sh:path ex:p ; sh:pattern 'X' ; sh:flags 'gi' ]",
            1,
        ),
        ("sh:node [ sh:path ex:p ; sh:maxCount 1 ]", 1),
        ("a sh:NodeShape ; sh:path ex:p ; sh:maxCount 1", 1),
        ("sh:nodeKind ( sh:BlankNodeOrIRI )", 0),
        ("sh:nodeKind ( sh:BlankNodeOrLiteral )", 1),
    ] {
        let shapes = format!("ex:S sh:targetNode ex:a ; {statements} .");
        let report = report(&shapes);
        assert_eq!(report.results.len(), results, "{shapes}");
        assert_eq!(report.diagnostics.len(), 1, "{shapes}");
    }
}

/// So another shape with such a value does not make node expressions fail.
#[cfg(feature = "shacl-af")]
#[test]
fn node_expressions_still_use_the_other_shapes() {
    for other in [
        "sh:closed 'true'",
        "sh:nodeKind ( sh:IRIOrLiteral )",
        "sh:languageIn ( 'en'@en )",
    ] {
        let shapes = format!(
            "@prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
             ex:S sh:targetNode ex:a ; sh:expression [ shnex:exists [
                shnex:filterShape ex:String ; shnex:nodes [ shnex:pathValues ex:p ] ] ] .
             ex:String sh:datatype xsd:string .
             ex:Other {other} ."
        );
        let report = report(&shapes);
        assert!(report.conforms, "{other}: {:?}", report.results);
        assert_eq!(report.diagnostics.len(), 1, "{other}");
    }
}
