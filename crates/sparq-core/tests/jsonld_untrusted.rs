//! JSON-LD from an untrusted source, through the loaders: the parser must not panic, take gigabytes
//! or run for long, and ordinary documents must load. Test threads have a 2 MiB stack.
#![cfg(feature = "jsonld")]

use sparq_core::Graph;

fn listed(n: usize, item: impl Fn(usize) -> String) -> String {
    (0..n).map(item).collect::<Vec<_>>().join(",")
}

fn refused(document: &str) {
    let result = Graph::load_str(document, "jsonld").map(|graph| graph.len());
    let error = result.expect_err(&document[..document.len().min(200)]);
    assert!(sparq_jsonld::untrusted::is_limit(&error), "{error}");
    let dataset = Graph::load_dataset(document, "jsonld").map(|graph| graph.len());
    assert_eq!(dataset, Err(error));
}

#[test]
fn a_list_in_a_graph_container_does_not_panic() {
    refused(r#"{"@context":{"q":{"@id":"u:q","@container":"@graph"}},"q":{"@list":[1]}}"#);
    refused(r#"{"@context":{"q":{"@id":"u:q","@container":"@graph"}},"q":{"@set":[1]}}"#);
    refused(r#"{"@context":{"l":"@list","q":{"@id":"u:q","@container":"@graph"}},"q":{"l":[1]}}"#);
    for map in ["@id", "@index"] {
        refused(&format!(
            r#"{{"@context":{{"q":{{"@id":"u:q","@container":["@graph","{map}"]}}}},"q":{{"u:p":{{"@list":[1]}}}}}}"#
        ));
    }
    refused(
        r#"{"@context":[{"i":"u:i","q":{"@id":"u:q","@container":["@graph","@index"],"@index":"i"}},{"i":"@value"}],"q":{"k":{"u:p":1}}}"#,
    );
    let graphs = r#"{"@context":{"q":{"@id":"u:q","@container":"@graph"}},"q":[{"u:p":{"@list":[1]}},{"u:p":2}]}"#;
    assert_eq!(Graph::load_dataset(graphs, "jsonld").unwrap().len(), 2);
}

#[test]
fn small_documents_that_expand_to_gigabytes_are_refused() {
    let long = format!("http://x/{}", "a".repeat(20_000));
    let ones = listed(500_000, |_| "1".to_owned());
    refused(&format!(
        r#"{{"@id":"{long}","http://p":{{"@set":[{ones}]}}}}"#
    ));
    refused(&format!(
        "{}[{ones}]{}",
        r#"{"u:p":"#.repeat(125),
        "}".repeat(125)
    ));
    let keys = listed(50_000, |i| format!(r#""/:{i}":1"#));
    refused(&format!(r#"{{"@context":{{"@vocab":"{long}"}},{keys}}}"#));
    let terms = listed(4_000, |i| format!(r#""{i}":null"#));
    let nulls = listed(50_000, |_| r#"{"@context":null}"#.to_owned());
    refused(&format!(
        r#"{{"@context":{{"@protected":true,"@vocab":"u:",{terms}}},"@graph":[{nulls}]}}"#
    ));
}

#[test]
fn ordinary_documents_load() {
    let zeros = listed(100_000, |i| i.to_string());
    let series = format!(
        r#"{{"@context":{{"v":{{"@id":"http://v/v","@container":"@index"}}}},"@id":"http://e.example/s","v":{{"a":[{zeros}]}}}}"#
    );
    assert_eq!(Graph::load_str(&series, "jsonld").unwrap().len(), 100_000);

    let terms = listed(200, |i| format!(r#""t{i}":{{"@id":"http://ex/ns#t{i}"}}"#));
    let nodes = listed(300, |i| {
        format!(r#"{{"id":"urn:{i}","type":"C","own":{{"id":"urn:o{i}","n":"x"}}}}"#)
    });
    let context = format!(
        r#"{{"@protected":true,"id":"@id","type":"@type",{terms},"C":{{"@id":"u:C","@context":{{"own":{{"@id":"u:own","@context":{{"n":"u:n"}}}}}}}}}}"#
    );
    let credentials = format!(r#"{{"@context":{context},"@graph":[{nodes}]}}"#);
    assert_eq!(Graph::load_str(&credentials, "jsonld").unwrap().len(), 900);
}
