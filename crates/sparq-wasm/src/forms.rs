//! Stateless SHACL form derivation over serialized data and shapes.
//! The separate `sparq-forms-wasm` workspace handles validation and editing.

use sparq_forms::host::{self, HostOptions};
use wasm_bindgen::prelude::*;

use crate::Store;

// Use the browser's JSON reader for the few scalar options. This keeps a
// second JSON deserializer out of the engine bundle.
#[cfg(target_arch = "wasm32")]
fn read_options(text: &str) -> Result<HostOptions, String> {
    use js_sys::{Array, Object, Reflect, JSON};
    let value = JSON::parse(text).map_err(|_| "Invalid deriveForm options JSON")?;
    if !value.is_object() || Array::is_array(&value) {
        return Err("Form options must be a JSON object.".into());
    }
    let object: &Object = value.unchecked_ref();
    let member = |name: &str| -> Result<Option<JsValue>, String> {
        let key = JsValue::from_str(name);
        if !Object::has_own(object, &key) {
            return Ok(None);
        }
        let field = Reflect::get(object, &key).map_err(|_| format!("Invalid {name} option"))?;
        Ok((!field.is_null()).then_some(field))
    };
    let string = |name| {
        member(name)?
            .map(|v| {
                v.as_string()
                    .ok_or_else(|| format!("Invalid {name} option; expected a string."))
            })
            .transpose()
    };
    let validate = member("validate")?
        .map(|v| {
            v.as_bool()
                .ok_or("Invalid validate option; expected a boolean.")
        })
        .transpose()?
        .unwrap_or(false);
    HostOptions::from_fields(
        string("mode")?.as_deref(),
        string("shape")?.as_deref(),
        string("blank_nodes")?.as_deref(),
        validate,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn read_options(text: &str) -> Result<HostOptions, String> {
    let options = serde_json::from_str(text)
        .map_err(|error| format!("Invalid deriveForm options JSON: {error}"))?;
    HostOptions::from_json(&options)
}

pub(crate) fn derive_form_json(
    data: &str,
    shapes: &str,
    focus: &str,
    format: &str,
    options_json: &str,
) -> Result<String, String> {
    let options = read_options(options_json)?;
    // Other workspace members can enable review through Cargo feature unification.
    if options.validate {
        return Err("Form validation requires FormWorkspace from sparq-forms-wasm.".into());
    }
    host::derive(data, shapes, focus, format, &options)
}

#[wasm_bindgen]
impl Store {
    /// Derives a `FormDescription` from serialized data and shapes.
    /// Validation requires the separate forms workspace.
    ///
    /// `data` / `shapes` are RDF documents in `format` (the syntaxes
    /// [`Store::load`] accepts; named graphs are preserved dataset-style).
    /// `focus` is an absolute IRI or a `_:`-prefixed blank-node label.
    /// `options_json` accepts `mode` (`"edit"` by default or `"view"`), `shape` and
    /// `blank_nodes` (`"renamed"` by default or `"source"`). Setting `validate` to
    /// `true` throws. The receiver's stored triples are not consulted.
    ///
    /// Returns the derived `FormDescription` as its serde JSON string, verbatim
    /// (`JSON.parse` it on the JS side; the frontend must not reconstruct keys,
    /// groups, or widgets). Errors — an unparseable graph, focus, shape, or
    /// options document — throw a `JsError`; there is no demo-data fallback.
    ///
    /// Available with the `forms` feature.
    #[wasm_bindgen(js_name = deriveForm)]
    pub fn derive_form(
        &self,
        data: &str,
        shapes: &str,
        focus: &str,
        format: &str,
        options_json: &str,
    ) -> Result<String, JsError> {
        derive_form_json(data, shapes, focus, format, options_json).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests {
    // The `#[wasm_bindgen]` export's `JsError` mapping cannot run off-wasm, so —
    // exactly as the shacl/policy/explain modules do — these native tests exercise
    // the `derive_form_json` function the export is one `.map_err` away from.

    use super::derive_form_json;
    use sparq_forms::host::HostOptions;

    // The same workspace fixtures the desktop Tauri bridge tests use
    // (gui/src-tauri/src/forms.rs), so the two hosts are pinned to one contract.
    const DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        ex:alice a ex:Person ; ex:name "Alice" ; ex:audit "reviewed" .
    "#;

    const SHAPES: &str = r#"
        @prefix ex: <http://example.org/> .
        @prefix sh: <http://www.w3.org/ns/shacl#> .

        ex:PersonShape a sh:NodeShape ;
            sh:targetClass ex:Person ;
            sh:name "Person" ;
            sh:property [ sh:path ex:name ; sh:name "Name" ; sh:minCount 1 ] .

        ex:AuditShape a sh:NodeShape ;
            sh:name "Audit" ;
            sh:property [ sh:path ex:audit ; sh:name "Audit status" ] .
    "#;

    /// The FormDescription JSON serialised straight from the sparq-forms API —
    /// the bridge must return exactly this document, never a reconstruction.
    fn direct_description(mode: sparq_forms::Mode, shape: Option<&str>) -> String {
        let data =
            sparq_core::Graph::load_dataset(DATA, "turtle").expect("data fixture parses");
        let shapes =
            sparq_core::Graph::load_dataset(SHAPES, "turtle").expect("shapes fixture parses");
        let focus =
            oxrdf::Term::from(oxrdf::NamedNode::new_unchecked("http://example.org/alice"));
        let options = sparq_forms::FormOptions {
            mode,
            shape: shape.map(|iri| oxrdf::Term::from(oxrdf::NamedNode::new_unchecked(iri))),
            ..sparq_forms::FormOptions::default()
        };
        serde_json::to_string(&sparq_forms::derive_form(&data, &shapes, &focus, &options))
            .expect("direct FormDescription serializes")
    }

    /// Edit and view modes both return the direct serde serialization verbatim,
    /// with the mode-dependent editability reflected in the document.
    #[test]
    fn applicable_shape_edit_and_view_match_direct_serialization() {
        for (mode_text, mode) in [
            ("edit", sparq_forms::Mode::Edit),
            ("view", sparq_forms::Mode::View),
        ] {
            let options = format!("{{\"mode\":\"{}\"}}", mode_text);
            let actual = derive_form_json(
                DATA,
                SHAPES,
                "http://example.org/alice",
                "turtle",
                &options,
            )
            .expect("applicable shape derives");
            assert_eq!(actual, direct_description(mode, None));

            let json: serde_json::Value =
                serde_json::from_str(&actual).expect("bridge returns JSON");
            assert_eq!(json["mode"], mode_text);
            assert_eq!(json["shape"]["value"], "http://example.org/PersonShape");
            assert_eq!(json["groups"][0]["fields"][0]["label"], "Name");
            assert_eq!(
                json["groups"][0]["fields"][0]["editable"],
                mode_text == "edit"
            );
        }
    }

    /// An explicit `shape` option pins the derivation to that shape (it need not
    /// target the focus node), matching the direct API call.
    #[test]
    fn explicit_shape_request_matches_direct_serialization() {
        const AUDIT_SHAPE: &str = "http://example.org/AuditShape";
        let options = format!("{{\"mode\":\"edit\",\"shape\":\"{}\"}}", AUDIT_SHAPE);
        let actual = derive_form_json(
            DATA,
            SHAPES,
            "http://example.org/alice",
            "turtle",
            &options,
        )
        .expect("explicit shape derives");
        assert_eq!(
            actual,
            direct_description(sparq_forms::Mode::Edit, Some(AUDIT_SHAPE))
        );

        let json: serde_json::Value = serde_json::from_str(&actual).expect("bridge returns JSON");
        assert_eq!(json["shape"]["value"], AUDIT_SHAPE);
        assert_eq!(json["shapes"][0]["via"], "explicit");
        assert_eq!(json["groups"][0]["fields"][0]["label"], "Audit status");
    }

    /// An absent mode defaults to edit ([`sparq_forms::FormOptions::default`]);
    /// null shape is treated as absent.
    #[test]
    fn absent_mode_defaults_to_edit() {
        let actual = derive_form_json(
            DATA,
            SHAPES,
            "http://example.org/alice",
            "turtle",
            "{\"shape\":null}",
        )
        .expect("optionless request derives");
        assert_eq!(actual, direct_description(sparq_forms::Mode::Edit, None));
    }

    /// Malformed inputs fail closed with a named error — never a silent default
    /// or a fabricated description.
    #[test]
    fn malformed_inputs_are_errors() {
        let derive = |data: &str, shapes: &str, focus: &str, options: &str| {
            derive_form_json(data, shapes, focus, "turtle", options)
        };
        // Unparseable options document / non-object options / bad mode / bad shape.
        assert!(derive(DATA, SHAPES, "http://example.org/alice", "not json")
            .unwrap_err()
            .contains("options JSON"));
        assert!(derive(DATA, SHAPES, "http://example.org/alice", "[]")
            .unwrap_err()
            .contains("JSON object"));
        assert!(
            derive(DATA, SHAPES, "http://example.org/alice", "{\"mode\":\"delete\"}")
                .unwrap_err()
                .contains("Unsupported form mode")
        );
        assert!(derive(DATA, SHAPES, "http://example.org/alice", "{\"mode\":3}")
            .unwrap_err()
            .contains("Unsupported form mode"));
        assert!(
            derive(DATA, SHAPES, "http://example.org/alice", "{\"shape\":3}")
                .unwrap_err()
                .contains("shape option")
        );
        assert!(
            derive(DATA, SHAPES, "http://example.org/alice", "{\"shape\":\"not an iri\"}")
                .unwrap_err()
                .contains("Invalid shape IRI")
        );
        // Bad focus node / unparseable graphs.
        assert!(derive(DATA, SHAPES, "not an iri", "{}")
            .unwrap_err()
            .contains("Invalid focus IRI"));
        assert!(derive("@prefix broken", SHAPES, "http://example.org/alice", "{}")
            .unwrap_err()
            .contains("data graph"));
        assert!(derive(DATA, "@prefix broken", "http://example.org/alice", "{}")
            .unwrap_err()
            .contains("shapes graph"));
    }

    fn parse_options(json: &str) -> Result<HostOptions, String> {
        HostOptions::from_json(&serde_json::from_str(json).expect("options fixture"))
    }

    /// A `_:`-prefixed shape option parses as a blank node (the desktop bridge's
    /// structured-node contract), and unknown option keys are ignored.
    #[test]
    fn blank_node_shape_and_unknown_keys_accepted() {
        let options = parse_options("{\"mode\":\"view\",\"shape\":\"_:b0\",\"role\":\"x\"}")
            .expect("blank-node shape parses");
        assert_eq!(options.form.mode, sparq_forms::Mode::View);
        assert!(matches!(options.form.shape, Some(oxrdf::Term::BlankNode(_))));
    }

    /// `parse_options` on the exact document `formOptionsJson` emits.
    #[test]
    fn parses_bridge_emitted_options() {
        let options = parse_options("{\"mode\":\"edit\"}").expect("bridge options parse");
        assert_eq!(options.form.mode, sparq_forms::Mode::Edit);
        assert!(options.form.shape.is_none());
        assert_eq!(options.form.max_depth, sparq_forms::FormOptions::default().max_depth);
    }

    #[test]
    fn validation_requires_the_forms_workspace() {
        let error = derive_form_json(
            DATA,
            SHAPES,
            "http://example.org/alice",
            "turtle",
            r#"{"validate":true}"#,
        )
        .unwrap_err();
        assert!(error.contains("FormWorkspace"), "{error}");
    }
}
