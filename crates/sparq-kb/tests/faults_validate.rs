#![cfg(feature = "validate")]

use sparq_kb::validate::{graph_from_turtle_docs, validate_instances};

#[test]
fn blank_nodes_are_local_to_each_document() {
    let doc = "_:same <urn:knows> _:same .";
    let graph = graph_from_turtle_docs(&[doc, doc], "https://example.org/").unwrap();
    assert_eq!(graph.len(), 2);
    assert!(graph
        .iter_ids()
        .all(|[subject, _, object]| subject == object));
}

#[test]
fn a_derived_finding_must_cite_each_rule_it_names() {
    let doc = r#"
        @prefix pkg: <https://sparq.dev/ns/pkg#> .
        @prefix cito: <http://purl.org/spar/cito/> .
        <urn:f> a pkg:Finding ;
            <http://www.w3.org/ns/prov#wasDerivedFrom> <urn:source> ;
            <https://w3id.org/zkp-sparql/sig-impl#justification> "A supporting observation." ;
            pkg:confidence 0.5 ;
            pkg:assurance <https://w3id.org/zkp-sparql/sec-prop#Claimed> ;
            pkg:derivedBy <urn:a>, <urn:b> ;
            cito:citesAsEvidence <urn:a> .
    "#;
    let complete = format!("{doc} <urn:f> cito:citesAsEvidence <urn:b> .");
    assert!(validate_instances(&[&complete]).unwrap().conforms);
    assert!(!validate_instances(&[doc]).unwrap().conforms);
}

#[test]
fn validator_distinguishes_usage_conformance_and_violations() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_validate-pkg"))
            .args(args)
            .output()
            .unwrap()
    };
    let empty = run(&[]);
    assert_eq!(empty.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&empty.stderr).contains("usage:"));
    let valid = run(&["ingest/agents-findings.ttl"]);
    assert!(valid.status.success());
    assert!(String::from_utf8_lossy(&valid.stderr).contains("conforms=true"));
    let invalid = run(&["examples/pkg-example.ttl"]);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("find-INVALID-bare"));
}

#[test]
fn blank_nodes_inside_triple_terms_are_also_document_local() {
    let doc = "<urn:a> <urn:says> <<( _:same <urn:p> <urn:b> )>> .";
    let graph = graph_from_turtle_docs(&[doc, doc], "https://example.org/").unwrap();
    assert_eq!(graph.len(), 2);
}
