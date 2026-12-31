//! A SHACL-AF rule that can't be read does not run. It is listed, and the others still run.
#![cfg(feature = "shacl-af")]

use sparq_core::Graph;
use sparq_shacl::{apply_rules, validate_with_domain, FactDomain};

fn graph(text: &str) -> Graph {
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
        @prefix ex: <http://example.org/> .\n";
    Graph::load_str(&format!("{prefixes}{text}"), "turtle").unwrap()
}

/// The objects of `ex:good` that the rules infer for `ex:a`, and the messages about `ex:bad`.
/// Two shapes have both rules.
fn infer(bad: &str) -> (Vec<String>, Vec<String>) {
    let shapes = graph(&format!(
        "ex:S sh:targetNode ex:a ; sh:rule ex:bad, ex:good .
         ex:T sh:targetNode ex:a ; sh:rule ex:bad, ex:good .
         ex:good a sh:TripleRule ; sh:subject sh:this ; sh:predicate ex:good ; sh:object 1 .
         ex:bad {bad} ."
    ));
    let data = graph("");
    let inferred = apply_rules(&data, &shapes);
    let messages: Vec<_> = inferred
        .failures
        .iter()
        .inspect(|f| assert_eq!(f.node.to_string(), "<http://example.org/bad>"))
        .map(|f| f.message.clone())
        .collect();
    let report = validate_with_domain(&data, &shapes, FactDomain::AssertedPlusInferred);
    let shown: Vec<_> = report.diagnostics.into_iter().map(|d| d.message).collect();
    assert_eq!(shown, messages, "{bad}");
    let objects = inferred.triples.iter().map(|t| match &t.object {
        oxrdf::Term::Literal(l) => l.value().to_owned(),
        other => other.to_string(),
    });
    (objects.collect(), messages)
}

#[test]
fn a_rule_that_cannot_be_read_is_listed_once() {
    let query = "the sh:construct of a rule must parse as a SPARQL CONSTRUCT query";
    let one = "a rule has one literal as its sh:construct";
    let construct = "'CONSTRUCT { $this <http://example.org/good> 2 } { }'";
    for (bad, message) in [
        ("sh:construct 'CONSTRUCT { $this'", query),
        ("sh:construct 'SELECT $this { }'", query),
        ("sh:construct 'CONSTRUCT { $this ex:good 2 } { }'", query),
        ("sh:construct ex:query", one),
        (
            &format!("sh:construct {construct}, 'CONSTRUCT {{ }} {{ }}'"),
            one,
        ),
        ("a sh:JSRule", "a rule needs sh:construct or sh:subject"),
        (
            "sh:subject sh:this ; sh:object 2",
            "a rule needs sh:construct or sh:predicate",
        ),
        (
            "sh:subject sh:this ; sh:predicate ex:good",
            "a rule needs sh:construct or sh:object",
        ),
        (
            "sh:subject sh:this ; sh:predicate ex:good ; sh:object [ ex:unknown ( 1 ) ]",
            "the sh:object of a rule is unsupported or ill-formed",
        ),
    ] {
        let expected = (vec!["1".to_owned()], vec![message.to_owned()]);
        assert_eq!(infer(bad), expected, "{bad}");
    }
    let (mut objects, messages) = infer(&format!("sh:construct {construct}"));
    objects.sort();
    assert_eq!((objects.len(), messages.len()), (2, 0));
}

/// A deactivated rule is ignored, whatever is wrong with it.
#[test]
fn a_deactivated_rule_is_not_listed() {
    for bad in ["sh:construct 'CONSTRUCT {'", "a sh:JSRule"] {
        let deactivated = format!("{bad} ; sh:deactivated true");
        assert_eq!(infer(&deactivated), (vec!["1".to_owned()], vec![]));
    }
}
