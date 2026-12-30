//! Exercise the JS boundary in a real wasm runtime.
#![cfg(target_arch = "wasm32")]

use serde_json::{json, Value};
use sparq_vectors_wasm::VectorDataset;
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

fn result(value: JsValue) -> Value {
    let text: String = js_sys::JSON::stringify(&value).unwrap().into();
    serde_json::from_str(&text).unwrap()
}

#[wasm_bindgen_test]
fn labels_and_supplied_vectors() {
    let sample: Value = serde_json::from_str(include_str!("fixtures/surface-vector.json")).unwrap();
    let mut data = VectorDataset::new(sample["labels"].as_str().unwrap(), "turtle")
        .ok()
        .unwrap();
    assert_eq!(data.embed_labels(64.0).ok(), Some(5));
    let first = result(data.nearest("http://example.org/bolt", 1.0).unwrap());
    assert_eq!(first[0]["label"], "Usain Bolt Junior");
    let stats = result(data.load_vectors(r#"{"http://example.org/blake":[1,0],"http://example.org/bolt":[1,1],"urn:other":[2,0]}"#).unwrap());
    assert_eq!(stats, json!({"dimension":2,"loaded":2,"notInData":1}));
    let hits = result(data.nearest("http://example.org/bolt", 4.0).unwrap());
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["iri"], "http://example.org/blake");
    let q = r#"SELECT ?n ?s { (?n ?s) <http://sparq.dev/vec#search> ("1,0" 1) }"#;
    assert!(data
        .query(q)
        .ok()
        .unwrap()
        .contains("http://example.org/blake"));
}

#[wasm_bindgen_test]
fn rejects_bad_inputs_and_recovers() {
    assert!(VectorDataset::new("!", "turtle").is_err());
    let mut data = VectorDataset::new("<urn:a> <urn:p> <urn:b> .", "ntriples")
        .ok()
        .unwrap();
    for dimension in [0.0, -1.0, f64::NAN, f64::MAX] {
        assert!(data.embed_labels(dimension).is_err());
    }
    for value in [
        r#"{"urn:a":[1],"urn:a":[2]}"#,
        r#"{"urn:a":[1e99]}"#,
        r#"{"urn:a":[0]}"#,
    ] {
        assert!(format!("{:?}", data.load_vectors(value).unwrap_err()).contains("urn:a"));
    }
    data.load_vectors(r#"{"urn:a":[1],"urn:b":[2]}"#).unwrap();
    assert!(data.nearest("bad", 1.0).is_err());
    assert!(data.nearest("urn:a", -1.0).is_err());
    let hits = result(data.nearest("urn:a", u32::MAX as f64).unwrap());
    assert_eq!(hits, json!([{"iri":"urn:b","label":null,"score":1}]));
    assert!(data
        .query("ASK { ?n <http://sparq.dev/vec#nearest> (<urn:b> -2) }")
        .is_err());
    assert!(data
        .query(r#"SELECT ?s { ?s <http://sparq.dev/vec#nearest> ("1,2" 1) }"#)
        .is_err());
    assert!(data.query("CONSTRUCT WHERE { ?s ?p ?o }").is_err());
    let q = "ASK { ?s <http://sparq.dev/vec#nearest> (<urn:a> 1) }";
    let answer: Value = serde_json::from_str(&data.query(q).ok().unwrap()).unwrap();
    assert_eq!(answer["boolean"], true);
}
