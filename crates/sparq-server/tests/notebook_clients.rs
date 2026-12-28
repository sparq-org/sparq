//! What graph-explorer and graph-notebook send, replayed over real HTTP.
//!
//! `skills/http-server/references/graph-explorer-and-notebook.md` says which parts of these two
//! clients work against the server. The runs behind it are manual; these tests keep the requests
//! they rest on from changing meaning. The queries have the shape the clients generate.
#![cfg(feature = "server")]

use reqwest::StatusCode;
use sparq_core::Graph;
use sparq_server::{router, AppState};

const DATA: &str = r#"
    @prefix ex: <http://ex/> .
    ex:alice a ex:Person ; ex:name "Alice" ; ex:knows ex:bob ; ex:address [ a ex:Address ; ex:city "Oxford" ] .
    ex:bob a ex:Person ; ex:knows ex:alice .
"#;
const SRJ: &str = "application/sparql-results+json";

async fn spawn() -> String {
    let app = router(AppState::new(Graph::load_str(DATA, "turtle").unwrap()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// Both clients POST a form to `/sparql`; returns status, media type and body.
async fn post(base: &str, accept: Option<&str>, form: &[(&str, &str)]) -> (StatusCode, String, String) {
    let mut request = reqwest::Client::new().post(format!("{base}/sparql")).form(form);
    if let Some(accept) = accept {
        request = request.header("accept", accept);
    }
    let response = request.send().await.unwrap();
    let kind = response.headers().get("content-type").map_or("", |v| v.to_str().unwrap()).to_owned();
    (response.status(), kind, response.text().await.unwrap())
}

/// graph-explorer adds a `queryId` field to its searches, and expands a node through nested
/// sub-selects that re-bind the same variables on each side of a UNION.
#[tokio::test]
async fn graph_explorer_expands_a_node() {
    let base = spawn().await;
    let expand = "# Fetch all neighbors and their predicates, values, and classes
        SELECT DISTINCT ?subject ?predicate ?object WHERE {
          { SELECT DISTINCT ?neighbor WHERE {
              BIND(<http://ex/alice> AS ?resource)
              { ?neighbor ?predicate ?resource . OPTIONAL { ?neighbor a ?class } .
                FILTER(!isLiteral(?neighbor)) FILTER(?class IN (<http://ex/Address>)) }
              UNION
              { ?resource ?predicate ?neighbor . OPTIONAL { ?neighbor a ?class } .
                FILTER(!isLiteral(?neighbor)) FILTER(?class IN (<http://ex/Address>)) }
            } LIMIT 10 }
          { SELECT * WHERE {
              { BIND(<http://ex/alice> AS ?resource) ?resource ?pFromSource ?neighbor
                BIND(?neighbor AS ?object) BIND(?pFromSource AS ?predicate) BIND(?resource AS ?subject) }
              UNION
              { ?neighbor ?predicate ?object
                FILTER(isLiteral(?object) || ?predicate = <http://www.w3.org/1999/02/22-rdf-syntax-ns#type>)
                BIND(?neighbor AS ?subject) } } }
        }";
    let (status, kind, body) = post(&base, Some(SRJ), &[("query", expand), ("queryId", "0b5e")]).await;
    assert_eq!((status, kind.as_str()), (StatusCode::OK, SRJ), "{body}");
    let document: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mut found: Vec<_> = document["results"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| ["subject", "predicate", "object"].map(|name| {
            let term = &row[name];
            if term["type"] == "bnode" { "_:address" } else { term["value"].as_str().unwrap() }
        }))
        .collect();
    found.sort();
    assert_eq!(found, [
        ["_:address", "http://ex/city", "Oxford"],
        ["_:address", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", "http://ex/Address"],
        ["http://ex/alice", "http://ex/address", "_:address"],
    ]);

    // It asks for optional statistics first, and goes on without them.
    let summary = reqwest::get(format!("{base}/rdf/statistics/summary?mode=basic")).await.unwrap();
    assert_eq!(summary.status(), StatusCode::NOT_FOUND);
}

/// graph-explorer asks for CONSTRUCT as SPARQL JSON results, which is not a standard answer to
/// a CONSTRUCT, and shows the 406. graph-notebook names no format and gets N-Triples.
#[tokio::test]
async fn construct_has_no_json_results_form() {
    let base = spawn().await;
    let query = [("query", "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }")];
    assert_eq!(post(&base, Some(SRJ), &query).await.0, StatusCode::NOT_ACCEPTABLE);
    for accept in [Some("application/n-triples"), None] {
        let (status, kind, body) = post(&base, accept, &query).await;
        assert_eq!(status, StatusCode::OK);
        assert!(kind.starts_with("application/n-triples"), "{kind}");
        assert_eq!(body.lines().count(), 8);
    }
}

/// `%%sparql` sends an update as an `update` form field, and `%%sparql explain` an `explain` one.
#[tokio::test]
async fn graph_notebook_updates_and_explains() {
    let base = spawn().await;
    let update = [("update", "INSERT DATA { <http://ex/new> <http://ex/p> 1 }")];
    assert!(post(&base, None, &update).await.0.is_success());
    let ask = [("query", "ASK { <http://ex/new> <http://ex/p> 1 }")];
    assert!(post(&base, None, &ask).await.2.contains("true"));

    let explain = [("query", "SELECT * { ?s ?p ?o }"), ("explain", "dynamic")];
    let (status, _, plan) = post(&base, Some("text/html"), &explain).await;
    assert_eq!(status, StatusCode::OK);
    assert!(plan.starts_with("EXPLAIN"), "{plan}");
}
