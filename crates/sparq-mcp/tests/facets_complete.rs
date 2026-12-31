//! The dataset-discovery tools through the real dispatch: `facets` (default build) and
//! `complete` (feature `text`).

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_mcp::McpServer;

const DATA: &str = r#"
    @prefix ex: <http://ex/> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    ex:alice a ex:Person ; rdfs:label "Alice" ; ex:status ex:active ; ex:tag "red", "blue" ; ex:age 30 .
    ex:bob   a ex:Person ; rdfs:label "Alina" ; ex:status ex:active ; ex:tag "red" .
    ex:carol a ex:Person ; ex:status ex:inactive ; ex:tag "blue" .
    ex:robot a ex:Robot  ; ex:status ex:active .
"#;

fn server() -> McpServer {
    McpServer::new(Graph::load_str(DATA, "turtle").unwrap())
}

/// The tool's JSON payload, or its error text.
fn tool(server: &mut McpServer, name: &str, arguments: Value) -> Result<Value, String> {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let reply: Value =
        serde_json::from_str(&server.handle_message(&request.to_string()).unwrap()).unwrap();
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text result");
    if result["isError"] == true {
        Err(text.to_string())
    } else {
        Ok(serde_json::from_str(text).unwrap())
    }
}

fn values<'a>(facets: &'a Value, predicate: &str) -> Option<&'a Value> {
    let all = facets["values"].as_array().unwrap();
    all.iter().find(|v| v["predicate"] == predicate)
}

#[test]
fn facets_count_the_subjects_that_match_every_filter() {
    let mut server = server();
    let all = tool(&mut server, "facets", json!({})).unwrap();
    assert_eq!(all["candidates"], 4);
    assert_eq!(
        all["types"],
        json!([{"iri": "http://ex/Person", "count": 3}, {"iri": "http://ex/Robot", "count": 1}])
    );

    let some = json!({
        "class": "http://ex/Person",
        "constraints": [{"predicate": "http://ex/status", "object": "<http://ex/active>"}],
        "predicates": ["http://ex/tag"],
        "top_k": 1
    });
    let some = tool(&mut server, "facets", some).unwrap();
    assert_eq!(some["candidates"], 2);
    assert_eq!(
        some["values"],
        json!([{
            "predicate": "http://ex/tag",
            "values": [{"iri": "\"red\"", "count": 2}],
            "elided": 1
        }])
    );
    // A returned value works as the next constraint; so does a bare number.
    for (predicate, object, n) in [("tag", "\"blue\"", 2), ("age", "30", 1)] {
        let step = json!({
            "constraints": [{"predicate": format!("http://ex/{predicate}"), "object": object}]
        });
        assert_eq!(
            tool(&mut server, "facets", step).unwrap()["candidates"],
            n,
            "{object}"
        );
    }
}

#[test]
fn null_means_that_an_optional_argument_is_left_out() {
    let mut server = server();
    let nulls = json!({"class": null, "constraints": null, "predicates": null, "top_k": null});
    assert_eq!(
        tool(&mut server, "facets", nulls),
        tool(&mut server, "facets", json!({}))
    );
}

#[test]
fn facets_default_to_the_values_of_the_top_predicates() {
    let mut server = server();
    let facets = tool(&mut server, "facets", json!({"top_k": 2})).unwrap();
    // rdf:type, status and tag occur four times each; the tie is broken by IRI.
    let shown = facets["predicates"].as_array().unwrap();
    assert_eq!(shown.len(), 2);
    assert_eq!(facets["values"].as_array().unwrap().len(), 2);
    for predicate in shown {
        assert!(values(&facets, predicate["iri"].as_str().unwrap()).is_some());
    }
    assert!(values(&facets, "http://ex/age").is_none());
}

#[test]
fn facets_reject_arguments_that_would_silently_match_nothing() {
    let mut server = server();
    let constraint = |predicate: &str, object: &str| json!({"constraints": [{"predicate": predicate, "object": object}]});
    let too_many: Vec<String> = (0..51).map(|i| format!("http://ex/p{i}")).collect();
    for (arguments, message) in [
        (json!({"class": "ex Person"}), "`class` is not an IRI"),
        (json!({"class": 1}), "`class` must be a string"),
        (
            constraint("http://ex/status", "http://ex/active"),
            "must be an N-Triples term",
        ),
        (
            constraint("<http://ex/status>", "<http://ex/active>"),
            "`predicate` is not an IRI",
        ),
        (
            json!({"constraints": [{"predicate": "http://ex/p"}]}),
            "`object`",
        ),
        (json!({"constraints": {}}), "`constraints` must be an array"),
        (json!({"predicates": too_many}), "at most 50"),
        (json!({"top_k": 0}), "from 1 to 50"),
        (json!({"top_k": 51}), "from 1 to 50"),
    ] {
        let error = tool(&mut server, "facets", arguments.clone()).unwrap_err();
        assert!(error.contains(message), "{arguments}: {error}");
    }
    let most = json!({"predicates": &too_many[..50], "top_k": 50});
    let facets = tool(&mut server, "facets", most).unwrap();
    assert_eq!(facets["values"].as_array().unwrap().len(), 50);
}

#[cfg(feature = "text")]
mod complete {
    use super::*;
    use sparq_mcp::ServerConfig;

    fn found(out: &Value) -> Vec<(&str, &str)> {
        let candidates = out["candidates"].as_array().unwrap();
        candidates
            .iter()
            .map(|c| (c["iri"].as_str().unwrap(), c["kind"].as_str().unwrap()))
            .collect()
    }

    #[test]
    fn finds_iris_by_label_local_name_and_full_iri() {
        let mut server = server();
        let out = tool(&mut server, "complete", json!({"prefix": "ALI"})).unwrap();
        assert_eq!(out["truncated"], false);
        assert_eq!(
            found(&out),
            [
                ("http://ex/alice", "localName"),
                ("http://ex/alice", "label"),
                ("http://ex/bob", "label"),
            ]
        );
        let out = tool(&mut server, "complete", json!({"prefix": "http://ex/ca"})).unwrap();
        assert_eq!(found(&out), [("http://ex/carol", "iri")]);

        let out = tool(
            &mut server,
            "complete",
            json!({"prefix": "ali", "limit": 2}),
        )
        .unwrap();
        assert_eq!((found(&out).len(), &out["truncated"]), (2, &json!(true)));
    }

    fn writable_server() -> McpServer {
        let config = ServerConfig {
            allow_update: true,
            ..ServerConfig::default()
        };
        McpServer::with_config(Graph::load_str(DATA, "turtle").unwrap(), config)
    }

    fn update(server: &mut McpServer, sparql: &str) {
        let request = json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "update", "arguments": {"sparql": sparql}}
        });
        let reply = server.handle_message(&request.to_string()).unwrap();
        assert!(reply.contains("\"isError\":false"), "{reply}");
    }

    #[test]
    fn a_new_label_between_known_terms_is_found() {
        let mut server = writable_server();
        let by_red = json!({"prefix": "red"});
        let before = tool(&mut server, "complete", by_red.clone()).unwrap();
        assert!(found(&before).is_empty());
        // Both terms exist already, so the dictionary does not grow.
        let insert = "INSERT DATA { <http://ex/robot> \
                      <http://www.w3.org/2000/01/rdf-schema#label> \"red\" }";
        update(&mut server, insert);
        let after = tool(&mut server, "complete", by_red).unwrap();
        assert_eq!(found(&after), [("http://ex/robot", "label")]);
    }

    #[test]
    fn deleting_the_last_triple_removes_the_iri() {
        let mut server = writable_server();
        let args = json!({"prefix": "robot"});
        let before = tool(&mut server, "complete", args.clone()).unwrap();
        assert!(found(&before).contains(&("http://ex/robot", "localName")));
        update(&mut server, "DELETE WHERE { <http://ex/robot> ?p ?o }");
        let after = tool(&mut server, "complete", args).unwrap();
        assert!(found(&after).is_empty());
    }

    #[test]
    fn labelled_blank_nodes_are_left_out() {
        let data = r#"
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            [] rdfs:label "Zed A" . <http://ex/z> rdfs:label "Zed B" .
        "#;
        let mut server = McpServer::new(Graph::load_str(data, "turtle").unwrap());
        let out = tool(
            &mut server,
            "complete",
            json!({"prefix": "zed", "limit": 1}),
        )
        .unwrap();
        assert_eq!(found(&out), [("http://ex/z", "label")]);
        assert_eq!(out["truncated"], false);
    }

    #[test]
    fn rejects_an_empty_prefix_and_an_out_of_range_limit() {
        let mut server = server();
        for (arguments, message) in [
            (json!({}), "`prefix`"),
            (json!({"prefix": ""}), "must not be empty"),
            (json!({"prefix": "a", "limit": 101}), "from 1 to 100"),
        ] {
            let error = tool(&mut server, "complete", arguments).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
