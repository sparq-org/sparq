//! The JSON surface the desktop and wasm hosts share.
#![cfg(feature = "host")]

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_forms::host::{derive, review, HostOptions};

/// Alice's address is a blank node, and so is the shape's only property.
const WORKSPACE: &str = r#"
<http://e.org/alice> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://e.org/Person> .
<http://e.org/alice> <http://e.org/address> _:home .
_:home <http://e.org/city> "Oslo" .
<http://e.org/S> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/shacl#NodeShape> .
<http://e.org/S> <http://www.w3.org/ns/shacl#targetClass> <http://e.org/Person> .
<http://e.org/S> <http://www.w3.org/ns/shacl#property> _:prop .
_:prop <http://www.w3.org/ns/shacl#path> <http://e.org/address> .
_:prop <http://www.w3.org/ns/shacl#minCount> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
_:prop <http://www.w3.org/ns/shacl#node> _:address .
_:address <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/shacl#NodeShape> .
_:address <http://www.w3.org/ns/shacl#property> _:city .
_:city <http://www.w3.org/ns/shacl#path> <http://e.org/city> .
"#;

fn form() -> Value {
    let options = HostOptions::from_json(&json!({
        "mode": "edit", "validate": true, "blank_nodes": "source"
    }))
    .unwrap();
    let text = derive(
        WORKSPACE,
        WORKSPACE,
        "http://e.org/alice",
        "nquads",
        &options,
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn run(request: Value, store: Option<&Graph>) -> Result<Value, String> {
    review(&request.to_string(), store).map(|text| serde_json::from_str(&text).unwrap())
}

#[test]
fn a_form_from_one_call_can_be_edited_in_the_next() {
    let before = form();
    let mut edited = before.clone();
    let city = &mut edited["groups"][0]["fields"][0]["values"][0]["nested"]["groups"][0]["fields"]
        [0]["values"][0]["term"]["value"];
    assert_eq!(*city, "Oslo");
    *city = "Bergen".into();
    let request = |data: Option<&str>| {
        json!({
            "data": data,
            "focus": "http://e.org/alice",
            "edit": { "before": before, "edited": edited },
            "options": { "guard": true },
        })
    };
    // The desktop host sends the graph; the wasm host has it already.
    let sent = run(request(Some(WORKSPACE)), None).unwrap();
    let store = Graph::load_dataset(WORKSPACE, "nquads").unwrap();
    assert_eq!(run(request(None), Some(&store)).unwrap(), sent);

    assert_eq!(sent["refusals"], Value::Null, "{sent:#}");
    assert_eq!(sent["guard"]["passes"], true);
    let after = sparq_engine::update(&store, sent["update"].as_str().unwrap()).unwrap();
    assert!(sparq_engine::ask(&after, "ASK { ?a <http://e.org/city> \"Bergen\" }").unwrap());
    assert!(!sparq_engine::ask(&after, "ASK { ?a <http://e.org/city> \"Oslo\" }").unwrap());
}

#[test]
fn malformed_requests_are_errors() {
    assert!(review("[", None).unwrap_err().contains("review request"));
    let no_data = json!({ "focus": "http://e.org/alice" });
    assert!(run(no_data, None).unwrap_err().contains("data graph"));
    for (form, message) in [
        (json!([]), "JSON object"),
        (json!({ "mode": "delete" }), "form mode"),
        (json!({ "shape": 3 }), "shape option"),
        (json!({ "validate": "yes" }), "validate option"),
        (json!({ "blank_nodes": 1 }), "blank_nodes option"),
    ] {
        let request = json!({ "data": "", "focus": "http://e.org/alice", "form": form });
        assert!(run(request, None).unwrap_err().contains(message));
    }
    let focus = json!({ "data": "", "focus": "not an iri" });
    assert!(run(focus, None).unwrap_err().contains("Invalid focus IRI"));
}

#[test]
fn derive_and_review_check_both_documents_before_loading() {
    let expanded = format!(
        "@prefix p: <urn:{}> . {}",
        "a".repeat(10_000),
        "p:s p:p p:o . ".repeat(700)
    );
    let focus = "urn:s";
    for (data, shapes, what) in [(&expanded[..], "", "data"), ("", &expanded[..], "shapes")] {
        let request = json!({ "focus": focus, "data": data, "shapes": shapes, "format": "turtle" });
        for error in [
            derive(data, shapes, focus, "turtle", &HostOptions::default()).unwrap_err(),
            run(request, None).unwrap_err(),
        ] {
            assert!(error.contains(what) && error.contains("expand"), "{error}");
        }
    }
}
