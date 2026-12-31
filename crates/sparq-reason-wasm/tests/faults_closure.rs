use sparq_reason_wasm::Reasoner;

#[test]
fn counts_match_distinct_closure_and_delta() {
    let data = r#"<urn:p> <http://www.w3.org/2000/01/rdf-schema#domain> <urn:C> .
                  <urn:s> <urn:p> "a \"quote\""@en--ltr .
                  <urn:s> <urn:p> "a \"quote\""@en--ltr ."#;
    let closure = Reasoner::materialize(data, "turtle", "rdfs").unwrap();
    let added = Reasoner::entailed(data, "turtle", "rdfs").unwrap();
    assert!(closure.contains(r#""a \"quote\""@en--ltr"#), "{closure}");
    assert_eq!(closure.lines().count(), 3, "{closure}");
    assert_eq!(added.lines().count(), 1, "{added}");
    assert!(added.contains("<urn:C> ."));
    assert_eq!(
        Reasoner::materialize_stats(data, "turtle", "rdfs").unwrap(),
        r#"{"profile":"rdfs","baseTriples":2,"closureTriples":3,"entailed":1}"#
    );
}

#[test]
fn n3_closure_delta_and_query_are_distinct() {
    let data = "<urn:a> <urn:p> <urn:b> . { ?s <urn:p> ?o } => { ?o <urn:q> ?s } .";
    let query = "{ ?s <urn:q> ?o } => { ?s <urn:found> ?o } .";
    let closure = Reasoner::reason_n3(data).unwrap();
    assert!(closure.contains("<urn:a> <urn:p> <urn:b> ."));
    assert!(closure.contains("<urn:b> <urn:q> <urn:a> ."));
    assert_eq!(
        Reasoner::reason_n3_new(data).unwrap().trim(),
        "<urn:b> <urn:q> <urn:a> ."
    );
    assert_eq!(
        Reasoner::reason_n3_query(data, query).unwrap().trim(),
        "<urn:b> <urn:found> <urn:a> ."
    );
}
