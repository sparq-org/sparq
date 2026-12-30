#![cfg(target_arch = "wasm32")]

use serde_json::{json, Value};
use sparq_mpc_wasm::answer_in_turns;
use wasm_bindgen_test::*;

const TOTAL: &str = "SELECT (SUM(?pay) AS ?total) WHERE { \
    GRAPH ?a { ?p <urn:pays> ?pay } GRAPH ?b { ?p <urn:rents> <urn:flat> } }";

/// Three employers and a landlord. Every second person rents the flat.
fn holders(people: usize) -> Vec<String> {
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    let mut holders = vec![String::new(); 4];
    for i in 0..people {
        let a = i % 3;
        holders[a] += &format!("<urn:{i}> <urn:pays> \"{i}\"^^<{integer}> <urn:employer{a}> .\n");
        if i % 2 == 0 {
            holders[3] += &format!("<urn:{i}> <urn:rents> <urn:flat> <urn:homes> .\n");
        }
    }
    holders
}

fn ask(query: &str, people: usize) -> Result<Value, String> {
    let request = json!({ "query": query, "holders": holders(people) }).to_string();
    answer_in_turns(&request).map(|text| serde_json::from_str(&text).unwrap())
}

#[wasm_bindgen_test]
fn a_run_needs_no_threads() {
    // An error does not break the next call.
    assert!(ask("SELECT", 9).is_err());
    let answer = ask(TOTAL, 9).unwrap();
    assert_eq!(
        answer["answer"]["results"]["bindings"][0]["total"]["value"],
        "20"
    );
    assert_eq!(answer["sameAsPlain"], true);
    for party in answer["parties"].as_array().unwrap() {
        assert!(party["milliseconds"].as_f64().unwrap() >= 0.0);
        assert_eq!(party["seen"].as_array().unwrap().len(), 4);
    }
}
