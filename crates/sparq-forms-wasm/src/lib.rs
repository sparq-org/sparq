//! Form derivation and edit review over a reusable workspace snapshot.
#![forbid(unsafe_code)]

use sparq_forms::host::{HostOptions, Workspace};
use wasm_bindgen::prelude::*;

/// A parsed workspace. Free it when the snapshot changes.
#[wasm_bindgen]
pub struct FormWorkspace(Workspace);

#[wasm_bindgen]
impl FormWorkspace {
    /// Load a dataset in the supplied RDF syntax.
    #[wasm_bindgen(constructor)]
    pub fn new(data: &str, format: &str) -> Result<FormWorkspace, JsError> {
        Workspace::new(data, format).map(Self).map_err(js_error)
    }

    /// Derive a form as JSON. Omitted shapes use the workspace itself.
    #[wasm_bindgen(js_name = deriveForm)]
    pub fn derive_form(
        &self,
        focus: &str,
        options_json: &str,
        shapes: Option<String>,
    ) -> Result<String, JsError> {
        self.derive(focus, options_json, shapes.as_deref())
            .map_err(js_error)
    }

    /// Review an edit without changing the workspace. Explicit data overrides the snapshot.
    #[wasm_bindgen(js_name = reviewForm)]
    pub fn review_form(&self, request_json: &str) -> Result<String, JsError> {
        self.0.review(request_json).map_err(js_error)
    }
}

fn js_error(message: String) -> JsError {
    JsError::new(&message)
}

impl FormWorkspace {
    fn derive(
        &self,
        focus: &str,
        options_json: &str,
        shapes: Option<&str>,
    ) -> Result<String, String> {
        let options = serde_json::from_str(options_json)
            .map_err(|error| format!("Invalid deriveForm options JSON: {error}"))?;
        self.0
            .derive(focus, &HostOptions::from_json(&options)?, shapes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const DATA: &str = r#"<urn:alice> <urn:name> "Alice" ."#;
    const SHAPES: &str = r#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        <urn:S> a sh:NodeShape ; sh:targetNode <urn:alice> ;
            sh:property [ sh:path <urn:name> ; sh:minCount 1 ] ."#;

    #[test]
    fn review_reads_the_store_and_returns_the_commit() {
        let workspace = FormWorkspace::new(&format!("{DATA}\n{SHAPES}"), "turtle").unwrap();
        let derive = || {
            workspace
                .derive_form("urn:alice", r#"{"validate":true}"#, None)
                .unwrap()
        };
        let before = derive();
        for name in ["Alicia", "Ally"] {
            let mut edited: Value = serde_json::from_str(&before).unwrap();
            edited["groups"][0]["fields"][0]["values"][0]["term"]["value"] = name.into();
            let request = json!({
                "focus": "urn:alice", "edit": { "edited": edited }, "options": { "guard": true }
            });
            let result = workspace.review_form(&request.to_string()).unwrap();
            let review: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(review["guard"]["passes"], true);
            let update = review["update"].as_str().unwrap();
            assert!(
                update.contains(name) && update.contains("\"Alice\""),
                "{update}"
            );
            assert_eq!(derive(), before);
        }
    }

    #[test]
    fn separate_shapes_and_request_data_are_local_to_each_call() {
        let workspace = FormWorkspace::new(DATA, "turtle").unwrap();
        let form = workspace
            .derive_form("urn:alice", "{}", Some(SHAPES.into()))
            .unwrap();
        let form: Value = serde_json::from_str(&form).unwrap();
        assert_eq!(form["shape"]["value"], "urn:S");
        let request = json!({
            "focus": "urn:alice", "format": "turtle", "shapes": SHAPES,
            "data": DATA.replace("Alice", "Beatrice")
        });
        let result = workspace.review_form(&request.to_string()).unwrap();
        assert!(result.contains("Beatrice") && !result.contains("Alice"));
        let held = workspace.review_form(r#"{"focus":"urn:alice"}"#).unwrap();
        assert!(held.contains("Alice") && !held.contains("Beatrice"));
    }

    #[test]
    fn reports_invalid_inputs_before_mapping_to_js_errors() {
        let ws = FormWorkspace::new(DATA, "turtle").unwrap();
        assert!(ws
            .derive("urn:alice", "[", None)
            .unwrap_err()
            .contains("options JSON"));
        assert!(ws
            .derive("urn:alice", "{}", Some("bad"))
            .unwrap_err()
            .contains("shapes graph"));
        assert!(ws
            .0
            .review("{}")
            .unwrap_err()
            .contains("Invalid form review request"));
        assert!(Workspace::new("bad", "turtle")
            .err()
            .unwrap()
            .contains("data graph"));
    }
}
