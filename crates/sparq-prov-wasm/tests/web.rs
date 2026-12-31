#![cfg(target_arch = "wasm32")]

use serde_json::Value;
use sparq_prov_wasm::{derive, explain_missing};
use wasm_bindgen_test::*;

const DATA: &str = "<urn:s> <urn:p> <urn:o> .";
const QUERY: &str = "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }";

#[wasm_bindgen_test]
fn browser_clock_and_record() {
    let options = r#"{"inputs":["urn:source"],"agent":"urn:agent"}"#;
    for query in [QUERY, "DESCRIBE <urn:s>"] {
        let json = derive(DATA, "ntriples", query, options).ok().unwrap();
        let out: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(out["triples"][0][2], "<urn:o>");
        let nq = out["nquads"].as_str().unwrap();
        for key in ["entity", "activity"] {
            let iri = out[key].as_str().unwrap();
            assert!(nq.contains(iri));
            assert!(out["turtle"].as_str().unwrap().contains(iri));
        }
        let kind = if query == QUERY {
            "CONSTRUCT"
        } else {
            "DESCRIBE"
        };
        assert!(nq.contains(&format!("rdf-schema#label> \"{kind}\"")));
        for predicate in ["qualifiedAssociation", "hadPlan", "value"] {
            assert!(nq.contains(&format!("prov#{predicate}>")));
        }
        assert!(nq.contains("startedAtTime"));
        assert!(!nq.contains("1970-01-01"));
        assert!(nq.contains("<urn:source>"));
        assert!(nq.contains("<urn:agent>"));
    }
}

#[wasm_bindgen_test]
fn bad_input_does_not_break_the_next_call() {
    assert!(derive(DATA, "turtle", QUERY, r#"{"agent":"relative"}"#).is_err());
    assert!(derive(DATA, "turtle", "ASK {}", "{}").is_err());
    assert!(derive(&"[".repeat(5000), "turtle", QUERY, "{}").is_err());
    let nested = format!(
        "CONSTRUCT {{ ?s ?p ?o }} WHERE {{ ?s ?p ?o FILTER({}true{}) }}",
        "(".repeat(160),
        ")".repeat(160)
    );
    assert!(derive(DATA, "turtle", &nested, "{}").is_err());
    assert!(derive(DATA, "turtle", &"(".repeat(70000), "{}").is_err());
    assert!(derive(DATA, "turtle", QUERY, &"[".repeat(5000)).is_err());
    assert!(derive(DATA, "turtle", QUERY, "{}").is_ok());
}

#[wasm_bindgen_test]
fn a_missing_answer_has_a_reason() {
    let ask = |o: &str| {
        explain_missing(DATA, "ntriples", "SELECT * { ?s ?p ?o }", o)
            .ok()
            .unwrap()
    };
    assert_eq!(ask(r#"{"o": "<urn:o>"}"#), None);
    assert!(ask(r#"{"o": "<urn:x>"}"#).unwrap().contains("<urn:x>"));
}
