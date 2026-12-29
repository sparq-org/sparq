// [GPT-5.6] sq-1cnox — feature-gated native workspace FormDescription derivation.
//
// The webview sends serialized snapshots of the active workspace's data and shapes graphs,
// plus an RDF focus node and options. Feature-on builds hand them to `sparq_forms::host`,
// which the hosted-web bridge uses too, and return its serde JSON verbatim. Feature-off
// builds keep the same registered Tauri command but fail loudly with a rebuild hint; they
// never substitute a demo or fabricated description.

/// Derive one complete `sparq_forms::FormDescription` from the active workspace snapshots.
///
/// `dataset` and `shapes` use `format` (the operational GUI sends N-Quads). `focus` is a
/// structured RDF-node string: an absolute IRI or a `_:`-prefixed blank-node label.
/// `options` is the JSON object `sparq_forms::host::HostOptions` reads (`mode`, `shape`,
/// `validate`, `blank_nodes`), the same one the hosted-web bridge takes. The returned
/// string is the direct serde JSON for the native description; the frontend must not
/// reconstruct keys, groups, or widgets.
#[tauri::command(async)]
pub fn derive_form(
    dataset: String,
    shapes: String,
    format: String,
    focus: String,
    options: serde_json::Value,
) -> Result<String, String> {
    run_derive_form(&dataset, &shapes, &format, &focus, &options)
}

/// Review an edited form: validate it on an overlay, run guard mode, and return the SPARQL
/// update that commits it, as `sparq_forms::Review` serde JSON. `request` is a JSON
/// `sparq_forms::host::ReviewRequest`, which carries the workspace snapshot. Nothing is
/// written here: the webview runs the returned update through its ordinary update path.
#[tauri::command(async)]
pub fn review_form(request: String) -> Result<String, String> {
    run_review_form(&request)
}

#[cfg(feature = "forms")]
fn run_derive_form(
    dataset: &str,
    shapes: &str,
    format: &str,
    focus: &str,
    options: &serde_json::Value,
) -> Result<String, String> {
    use sparq_forms::host;
    host::derive(
        dataset,
        shapes,
        focus,
        format,
        &host::HostOptions::from_json(options)?,
    )
}

#[cfg(feature = "forms")]
fn run_review_form(request: &str) -> Result<String, String> {
    sparq_forms::host::review(request, None)
}

/// Lean-build stubs: the forms stack is absent, so report an actionable unavailable state
/// instead of returning a no-op or demo FormDescription.
#[cfg(not(feature = "forms"))]
fn run_derive_form(
    _dataset: &str,
    _shapes: &str,
    _format: &str,
    _focus: &str,
    _options: &serde_json::Value,
) -> Result<String, String> {
    Err(UNAVAILABLE.to_string())
}

#[cfg(not(feature = "forms"))]
fn run_review_form(_request: &str) -> Result<String, String> {
    Err(UNAVAILABLE.to_string())
}

#[cfg(not(feature = "forms"))]
const UNAVAILABLE: &str = "Form derivation is unavailable in this build — rebuild the desktop \
     app with `cargo build --features forms` to enable the native forms bridge.";

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "forms")]
    const DATA: &str = r#"
        @prefix ex: <http://example.org/> .
        ex:alice a ex:Person ; ex:name "Alice" ; ex:audit "reviewed" .
    "#;

    #[cfg(feature = "forms")]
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

    #[cfg(feature = "forms")]
    fn direct_description(mode: sparq_forms::Mode, shape: Option<&str>) -> String {
        let data = sparq_core::Graph::load_dataset(DATA, "turtle").expect("data fixture parses");
        let shapes =
            sparq_core::Graph::load_dataset(SHAPES, "turtle").expect("shapes fixture parses");
        let focus = oxrdf::Term::from(oxrdf::NamedNode::new_unchecked("http://example.org/alice"));
        let options = sparq_forms::FormOptions {
            mode,
            shape: shape.map(|iri| oxrdf::Term::from(oxrdf::NamedNode::new_unchecked(iri))),
            ..sparq_forms::FormOptions::default()
        };
        serde_json::to_string(&sparq_forms::derive_form(&data, &shapes, &focus, &options))
            .expect("direct FormDescription serializes")
    }

    #[test]
    #[cfg(feature = "forms")]
    fn applicable_shape_edit_and_view_match_direct_serialization() {
        for (mode_text, mode) in [
            ("edit", sparq_forms::Mode::Edit),
            ("view", sparq_forms::Mode::View),
        ] {
            let actual = run_derive_form(
                DATA,
                SHAPES,
                "turtle",
                "http://example.org/alice",
                &serde_json::json!({ "mode": mode_text }),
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

    #[test]
    #[cfg(feature = "forms")]
    fn explicit_shape_request_matches_direct_serialization() {
        const AUDIT_SHAPE: &str = "http://example.org/AuditShape";
        let actual = run_derive_form(
            DATA,
            SHAPES,
            "turtle",
            "http://example.org/alice",
            &serde_json::json!({ "mode": "edit", "shape": AUDIT_SHAPE }),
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

    #[test]
    #[cfg(feature = "forms")]
    fn a_review_validates_the_edit_and_returns_the_commit() {
        let workspace = format!("{DATA}{SHAPES}");
        let form = run_derive_form(
            &workspace,
            &workspace,
            "turtle",
            "http://example.org/alice",
            &serde_json::json!({}),
        )
        .expect("form derives");
        let review = |name: Option<&str>| -> serde_json::Value {
            let mut edited: serde_json::Value = serde_json::from_str(&form).expect("form JSON");
            let field = &mut edited["groups"][0]["fields"][0];
            match name {
                Some(name) => field["values"][0]["term"]["value"] = name.into(),
                None => field["values"] = serde_json::json!([]),
            }
            let request = serde_json::json!({
                "data": workspace,
                "format": "turtle",
                "focus": "http://example.org/alice",
                "edit": { "edited": edited },
                "options": { "guard": true },
            });
            let review = run_review_form(&request.to_string()).expect("review runs");
            serde_json::from_str(&review).expect("review JSON")
        };
        let valid = review(Some("Alicia"));
        assert_eq!(valid["guard"]["passes"], true);
        assert!(valid["update"].as_str().unwrap().contains("\"Alicia\""));
        let invalid = review(None);
        assert_eq!(invalid["guard"]["passes"], false);
        let field = &invalid["description"]["groups"][0]["fields"][0];
        assert_eq!(field["validation"].as_array().unwrap().len(), 1);
    }

    #[test]
    #[cfg(not(feature = "forms"))]
    fn lean_build_returns_actionable_unavailable_error() {
        let result = run_derive_form(
            "not parsed by the stub",
            "nor are shapes",
            "nquads",
            "http://example.org/alice",
            &serde_json::json!({ "mode": "edit" }),
        );
        for result in [result, run_review_form("not parsed either")] {
            let error = result.expect_err("lean build must not fabricate a form");
            assert!(
                error.contains("unavailable"),
                "error must name the state: {error}"
            );
            assert!(
                error.contains("--features forms"),
                "error must explain how to enable the bridge: {error}"
            );
        }
    }
}
