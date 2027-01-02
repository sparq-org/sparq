use sparq_vectors_wasm::VectorDataset;

#[test]
fn label_embeddings_answer_queries() {
    let mut data = VectorDataset::new(
        r#"@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
           <urn:a> rdfs:label "Oak" .
           <urn:b> rdfs:label "Oak Park" ."#,
        "turtle",
    )
    .unwrap();
    assert_eq!(data.embed_labels(64.0).unwrap(), 2);
    let answer = data
        .query("ASK { ?n <http://sparq.dev/vec#nearest> (<urn:a> 1) }")
        .unwrap();
    assert_eq!(answer, r#"{"head":{},"boolean":true}"#);
}
