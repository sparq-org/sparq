//! Headless wasm tests (`wasm-pack test --node`) of the exported `FederationPlanner`. The
//! native suite (tests/api.rs) covers the JSON API; this one covers the JavaScript boundary,
//! including the thrown `Error`, which cannot be built off wasm.

#![cfg(target_arch = "wasm32")]

use sparq_fedplan_wasm::{explain_json, FederationPlanner};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

#[wasm_bindgen_test]
fn explain_returns_the_native_answer() {
    let sample: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/surface-federation.json")).unwrap();
    let request = sample["request"].to_string();
    let got = FederationPlanner::explain(&request).ok().unwrap();
    assert_eq!(got, explain_json(&request).unwrap());
    let got: serde_json::Value = serde_json::from_str(&got).unwrap();
    assert_eq!(got["plan"]["joinOrder"], serde_json::json!([1, 0, 2]));
}

#[wasm_bindgen_test]
fn a_bad_request_throws_an_error_with_the_message() {
    let error: JsValue = FederationPlanner::explain("{}").err().unwrap().into();
    let text = format!("{error:?}");
    assert!(
        text.contains("invalid request: missing field `sources`"),
        "{text}"
    );
}
