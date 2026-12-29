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
    assert!(plan(&request("ASK {}")).is_err());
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
    for query in [
        "SELECT * { ?s ^<urn:p> ?o }",
        "SELECT * { ?s ?p ?o } LIMIT 1 OFFSET 0",
        "SELECT * { ?s ?p ?o } LIMIT 10OFFSET 0",
        "SELECT * { ?s ?p ?o FILTER(?o > ?x) } VALUES ?x { 2 }",
    ] {
        assert!(plan(&request(query)).unwrap_err().contains("not supported"));
    }
    let json = plan(&request(
        "SELECT ?s WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER (?x > 0) }",
    ))
    .ok()
    .unwrap();
    let out: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(out["selection"][0]["pruned"], json!([1]));
    assert_eq!(out["selection"][1]["pruned"], json!([0]));
    assert_eq!(out["requests"][0]["pushedFilters"], json!([0]));
    assert_eq!(out["requests"][1]["fragment"], true);
    assert!(out["plan"]["estimatedCost"].is_number());
}

#[wasm_bindgen_test]
fn unknown_rows_are_not_reported_as_one() {
    let json = plan(
        &json!({
            "query":"SELECT * { ?s ?p ?o }",
            "sources":[{"url":"https://example.org/a", "interface":"sparql"}]
        })
        .to_string(),
    )
    .unwrap();
    let out: Value = serde_json::from_str(&json).unwrap();
    assert!(out["plan"]["estimatedCost"].is_null());
    assert!(out["plan"]["root"]["estimatedRows"].is_null());
}
