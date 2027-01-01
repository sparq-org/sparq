#![cfg(target_arch = "wasm32")]

use serde_json::{json, Value};
use sparq_fedclient_wasm::plan;
use wasm_bindgen_test::*;

fn request(query: &str) -> String {
    json!({
        "sources": [
            {"url":"https://example.org/a", "interface":"sparql",
             "void":"[] <http://rdfs.org/ns/void#triples> 1 ; <http://rdfs.org/ns/void#property> <urn:p> ."},
            {"url":"https://example.org/b", "interface":"brtpf", "maxBindings":4,
             "void":"[] <http://rdfs.org/ns/void#triples> 1 ; <http://rdfs.org/ns/void#property> <urn:q> ."}
        ],
        "query":query
    })
    .to_string()
}

#[wasm_bindgen_test]
fn explains_locally_and_survives_bad_inputs() {
    assert!(plan("[").is_err());
    assert!(plan(&" ".repeat(524_289)).is_err());
    let nested = format!(
        "SELECT * {{ {} ?s ?p ?o {} }}",
        "{".repeat(160),
        "}".repeat(160)
    );
    assert!(plan(&request(&nested)).is_err());
    assert!(plan(&request(
        "SELECT * { SERVICE <https://example.org> { ?s ?p ?o } }"
    ))
    .is_err());
    assert!(plan(&request(&format!(
        "SELECT * {{ {} }}",
        "?s ?p ?o .".repeat(50)
    )))
    .is_err());
    // As deep as a query can be.
    let deep = format!("SELECT * {{ ?s ?p ?o {} }}", "OPTIONAL { } ".repeat(60));
    assert!(plan(&request(&deep)).is_ok());
    let deep = format!("SELECT * {{ ?s ?p ?o FILTER(1{}) }}", " - 1".repeat(60));
    assert!(plan(&request(&deep)).is_ok());
    let long = format!("SELECT * {{ ?s ?p ?o FILTER(?o{}) }}", " && ?o".repeat(2_000));
    assert!(plan(&request(&long)).is_ok());
    for query in [
        "SELECT * { ?s ^<urn:p> ?o }",
        "SELECT * { ?s <urn:p>+/<urn:q> ?o } ORDER BY ?o LIMIT 1 OFFSET 2",
        "SELECT * { ?s <urn:p> ?o FILTER(?o > NOW() || EXISTS { ?s <urn:q> ?x }) }",
        "SELECT ?s (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o MINUS { ?s <urn:p> ?x } } } GROUP BY ?s",
        "ASK { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?x } }",
        "DESCRIBE ?s { ?s <urn:p> ?o }",
        "CONSTRUCT { ?s <urn:x> ?o } { { ?s <urn:p> ?o } UNION { ?s <urn:q> ?o } }",
    ] {
        let out: Value = serde_json::from_str(&plan(&request(query)).unwrap()).unwrap();
        assert!(!out["steps"].as_array().unwrap().is_empty());
    }
    let json = plan(&request(
        "SELECT ?s WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER (?x > 0) }",
    ))
    .ok()
    .unwrap();
    let out: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(out["steps"][0]["selection"][0]["pruned"], json!([1]));
    assert_eq!(out["steps"][0]["selection"][1]["pruned"], json!([0]));
    assert_eq!(out["steps"][0]["requests"][0]["pushedFilters"], json!([0]));
    assert_eq!(out["steps"][0]["requests"][1]["fragment"], true);
    assert!(out["steps"][0]["plan"]["estimatedCost"].is_number());
}

#[wasm_bindgen_test]
fn unknown_rows_are_not_reported_as_one() {
    let json = plan(
        &json!({
            "query":"SELECT * { ?s ?p ?o }",
            "sources":[{"url":"https://example.org/a", "interface":"tpf"}]
        })
        .to_string(),
    )
    .unwrap();
    let out: Value = serde_json::from_str(&json).unwrap();
    assert!(out["steps"][0]["plan"]["estimatedCost"].is_null());
    assert!(out["steps"][0]["plan"]["root"]["estimatedRows"].is_null());
}
