//! `sh:expression` and `sh:nodeByExpression` of SHACL 1.2 Node Expressions: what their
//! results name as `sh:sourceConstraint`, and when the computed shape is a failure.

#![cfg(feature = "shacl-af")]

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_shacl::{validate, validate_strict, ValidationReport};

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        @prefix ex: <http://example.org/> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

fn ex(name: &str) -> Term {
    NamedNode::new_unchecked(format!("http://example.org/{name}")).into()
}

/// A report on `ex:a`, whose value of `ex:p` has to conform to the computed shapes.
fn computed_by(data: &str, expression: &str) -> (ValidationReport, bool) {
    let data = graph(&format!("ex:a ex:p ex:b . {data}"));
    let shapes = graph(&format!(
        "ex:S sh:targetNode ex:a; sh:property [sh:path ex:p; sh:nodeByExpression {expression}] .
         ex:Literal sh:nodeKind sh:Literal . ex:Iri a sh:NodeShape; sh:nodeKind sh:IRI ."
    ));
    let strict = validate_strict(&data, &shapes);
    (validate(&data, &shapes), strict.is_ok())
}

#[test]
fn a_result_names_the_computed_shape() {
    for (data, expression) in [
        ("", "ex:Literal"),
        ("", "(ex:Iri ex:Literal)"),
        (
            "ex:b ex:shape ex:Literal, ex:Iri .",
            "[shnex:pathValues ex:shape]",
        ),
    ] {
        let (report, accepted) = computed_by(data, expression);
        assert!(accepted);
        assert!(report.diagnostics.is_empty());
        let [result] = report.results.as_slice() else {
            panic!("{expression}: {}", report.to_text());
        };
        assert_eq!(result.source_constraint, Some(ex("Literal")));
        assert_eq!(result.value, Some(ex("b")));
        let line = "sh:sourceConstraint <http://example.org/Literal> ;";
        assert!(report.to_turtle().contains(line));
    }
}

/// An output node that is not the IRI of a shape is a failure, and no shape is left out
/// without a word.
#[test]
fn a_computed_node_that_is_no_shape_is_a_failure() {
    for (data, expression) in [
        ("", "ex:Unknown"),
        ("", "5"),
        ("", "(ex:Iri ex:Unknown)"),
        ("ex:b ex:shape 'ex:Iri' .", "[shnex:pathValues ex:shape]"),
        // A blank node of the data graph names no shape.
        ("ex:b ex:shape [] .", "[shnex:pathValues ex:shape]"),
    ] {
        let (report, accepted) = computed_by(data, expression);
        assert!(!accepted, "{expression}");
        let [failure] = report.diagnostics.as_slice() else {
            panic!("{expression}: {:?}", report.diagnostics);
        };
        assert_eq!(failure.source_shape, ex("b"));
        assert!(failure.source_component.ends_with("#failure"));
        assert!(report.results.is_empty());
    }
    // No output node, no condition.
    let (report, accepted) = computed_by("", "[shnex:pathValues ex:shape]");
    assert!(accepted && report.conforms);
}

#[test]
fn a_result_names_the_expression() {
    let shapes = graph(
        "ex:S sh:targetNode ex:a; sh:expression false, [shnex:exists [shnex:pathValues ex:q]] .",
    );
    let report = validate(&graph("ex:a ex:p 1 ."), &shapes);
    let mut constraints = report.results.iter().map(|r| r.source_constraint.as_ref());
    assert_eq!(constraints.len(), 2);
    assert!(constraints.any(|c| matches!(c, Some(Term::Literal(l)) if l.value() == "false")));
    let shapes = sparq_shacl::view::GraphView::new(&shapes);
    let exists = "http://www.w3.org/ns/shacl-node-expr#exists";
    let mut constraints = report
        .results
        .iter()
        .filter_map(|r| r.source_constraint.as_ref());
    assert!(constraints.any(|c| shapes.object(c, exists).is_some()));
}
