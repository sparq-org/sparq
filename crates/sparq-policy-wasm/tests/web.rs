//! The exported API in a real wasm runtime (`wasm-pack test --node`): the native tests cannot reach
//! the `JsError` paths.
#![cfg(target_arch = "wasm32")]

use sparq_policy_wasm::{Policy, Request};
use wasm_bindgen_test::*;

const ODRL: &str = "http://www.w3.org/ns/odrl/2/";
const POLICY: &str = r#"
    @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    <urn:policy> a odrl:Set ; odrl:permission <urn:may> ; odrl:prohibition <urn:not-mallory> .
    <urn:may> odrl:action odrl:read ; odrl:target <urn:x> ; odrl:duty [ odrl:action odrl:anonymize ] ;
        odrl:constraint
            [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:lteq ;
              odrl:rightOperand "2026-12-31T23:59:59Z"^^xsd:dateTime ] ,
            [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ;
              odrl:rightOperand <urn:research> ] .
    <urn:not-mallory> odrl:action odrl:read ; odrl:target <urn:x> ; odrl:assignee <urn:mallory> .
"#;

fn read(purpose: &str, party: &str) -> Request {
    let mut request = Request::new(&format!("{ODRL}read"));
    request.on("urn:x");
    request.by(party);
    request.discharge(&format!("{ODRL}anonymize"));
    let purpose_operand = format!("{ODRL}purpose");
    request.with(&purpose_operand, "iri", purpose).ok().unwrap();
    let time = format!("{ODRL}dateTime");
    request
        .with(&time, "dateTime", "2026-06-16T09:00:00Z")
        .ok()
        .unwrap();
    request
}

#[wasm_bindgen_test]
fn a_permission_grants_and_a_mismatch_or_prohibition_denies() {
    let policy = Policy::new(POLICY, "turtle").ok().unwrap();
    let granted = policy.evaluate(&read("urn:research", "urn:alice"));
    assert!(granted.allow);
    assert_eq!(granted.matched_rules, ["urn:may"]);
    assert!(granted.unmet_constraints.is_empty());

    let mismatch = policy.evaluate(&read("urn:marketing", "urn:alice"));
    assert!(!mismatch.allow);
    assert!(mismatch.unmet_constraints[0].contains("urn:research"));

    let prohibited = policy.evaluate(&read("urn:research", "urn:mallory"));
    assert!(!prohibited.allow);
    assert_eq!(prohibited.matched_rules, ["urn:not-mallory"]);
}

#[wasm_bindgen_test]
fn bad_input_throws() {
    assert!(Policy::new("this is not turtle", "turtle").is_err());
    assert!(Policy::new(POLICY, "docx").is_err());
    let mut request = Request::new("urn:act");
    assert!(request.with("urn:count", "number", "many").is_err());
    assert!(request.with("urn:count", "integer", "1").is_err());
}

#[wasm_bindgen_test]
fn a_document_without_rules_denies() {
    let empty = Policy::new("<urn:a> <urn:b> <urn:c> .", "turtle")
        .ok()
        .unwrap();
    assert!(!empty.evaluate(&Request::new("urn:act")).allow);
}

#[wasm_bindgen_test]
fn policy_analysis_is_three_valued() {
    let policy = Policy::new(POLICY, "turtle").ok().unwrap();
    let empty = Policy::new("", "turtle").ok().unwrap();
    let conflicts: serde_json::Value = serde_json::from_str(&policy.detect_conflicts()).unwrap();
    assert_eq!(conflicts[0]["overlap"], "possible");
    assert_eq!(conflicts[0]["prohibition"], "urn:not-mallory");
    assert_eq!(policy.contains(&empty), "unknown");
    let refused = Policy::new(
        &POLICY.replace("a odrl:Set", "a odrl:Set ; odrl:conflict odrl:perm"),
        "turtle",
    )
    .ok()
    .unwrap();
    assert!(refused.conflict_admissibility().unwrap().contains("perm"));
    assert!(refused.rules().contains("urn:may"));
    assert!(!refused.evaluate(&read("urn:research", "urn:alice")).allow);
}

#[wasm_bindgen_test]
fn uses_the_solid_rewrite_and_reports_errors() {
    use sparq_policy_wasm::wrap_for_view;
    let opted =
        "SELECT ?s FROM <http://www.w3.org/ns/solid/sparql#union-default-graph> WHERE { ?s ?p ?o }";
    assert!(wrap_for_view(opted).ok().unwrap().contains("GRAPH"));
    assert!(wrap_for_view("SELECT").is_err());
    assert!(wrap_for_view(&" ".repeat(65_537)).is_err());
    assert!(Policy::new(&" ".repeat(262_145), "turtle").is_err());
    assert!(Policy::new(&"[".repeat(5000), "turtle").is_err());
    assert!(Policy::new(POLICY, "turtle").is_ok());
}
