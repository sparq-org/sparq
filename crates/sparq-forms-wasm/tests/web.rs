//! Exercise the exported methods and their JavaScript errors under Node.
#![cfg(target_arch = "wasm32")]

use sparq_forms_wasm::FormWorkspace;
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

#[wasm_bindgen_test]
fn derive_and_review_one_snapshot() {
    let data = r#"<urn:a> <urn:name> "Ana" ."#;
    let workspace = FormWorkspace::new(data, "nquads").unwrap();
    let form = workspace.derive_form("urn:a", "{}", None).unwrap();
    assert!(form.contains("Ana"));
    let review = workspace.review_form(r#"{"focus":"urn:a"}"#).unwrap();
    assert!(review.contains("Ana"));
    let error: JsValue = workspace.review_form("{}").unwrap_err().into();
    assert!(format!("{error:?}").contains("Invalid form review request"));
}
