//! JSON-LD from an untrusted source, through the loaders: the parser must not panic, take gigabytes
//! or run for long, and ordinary documents must load.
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

/// A list or value that is no node says nothing in a graph, so only the graph's name is linked.
#[test]
fn a_list_in_a_graph_container_does_not_panic() {
    let link_only = |document: &str| {
        let graph = Graph::load_dataset(document, "jsonld").expect(document);
        assert_eq!((graph.len(), graph.named().len()), (1, 0), "{document}");
        assert_eq!(
            Graph::load_str(document, "jsonld").expect(document).len(),
            1
        );
    };
    link_only(r#"{"@context":{"q":{"@id":"u:q","@container":"@graph"}},"q":{"@list":[1]}}"#);
    link_only(r#"{"@context":{"q":{"@id":"u:q","@container":"@graph"}},"q":{"@set":[1]}}"#);
    link_only(
        r#"{"@context":{"l":"@list","q":{"@id":"u:q","@container":"@graph"}},"q":{"l":[1]}}"#,
    );
    for map in ["@id", "@index"] {
        link_only(&format!(
            r#"{{"@context":{{"q":{{"@id":"u:q","@container":["@graph","{map}"]}}}},"q":{{"u:p":{{"@list":[1]}}}}}}"#
        ));
    }
    let error = Graph::load_str(
        r#"{"@context":[{"i":"u:i","q":{"@id":"u:q","@container":["@graph","@index"],"@index":"i"}},{"i":"@value"}],"q":{"k":{"u:p":1}}}"#,
        "jsonld",
    )
    .err();
    assert_eq!(
        error.as_deref(),
        Some("invalid JSON-LD: invalid value object")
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
    // Nesting by itself does not multiply anything. An unoptimised build takes a deep stack for it.
    let nested = format!("{}[{ones}]{}", r#"{"u:p":"#.repeat(125), "}".repeat(125));
    let load = move || Graph::load_str(&nested, "jsonld").unwrap().len();
    let deep = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(load)
        .unwrap();
    assert_eq!(deep.join().unwrap(), 125);
    let keys = listed(50_000, |i| format!(r#""/:{i}":1"#));
    refused(&format!(r#"{{"@context":{{"@vocab":"{long}"}},{keys}}}"#));
    let terms = listed(4_000, |i| format!(r#""{i}":null"#));
    let nulls = listed(50_000, |_| r#"{"@context":null}"#.to_owned());
    let error = Graph::load_str(
        &format!(
            r#"{{"@context":{{"@protected":true,"@vocab":"u:",{terms}}},"@graph":[{nulls}]}}"#
        ),
        "jsonld",
    )
    .err();
    assert_eq!(
        error.as_deref(),
        Some("invalid JSON-LD: invalid context nullification")
    );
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
