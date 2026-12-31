//! `--text-search`: the `text:` predicates in queries over HTTP, in subscriptions and in
//! templates.
#![cfg(feature = "text")]

use axum::body::{to_bytes, Body, BodyDataStream};
use axum::http::Request;
use axum::Router;
use futures_util::StreamExt;
use serde_json::Value;
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use tower::ServiceExt;

const DATA: &str = "<urn:a> <urn:p> \"red fox\" .
<urn:b> <urn:p> \"blue whale\" .
<urn:c> <urn:p> \"red panda\" <urn:g1> .
<urn:d> <urn:p> \"grey fox\" <urn:g1> .
<urn:e> <urn:p> \"arctic fox\" <urn:g2> .";

fn state(config: ServerConfig) -> AppState {
    let config = ServerConfig {
        text_search: true,
        ..config
    };
    AppState::with_config(Graph::load_dataset(DATA, "nquads").unwrap(), config)
}

fn server() -> Router {
    router(state(ServerConfig::default()))
}

/// The value of a query parameter or form field.
fn encoded(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

fn get(path: &str, query: &str, accept: &str) -> Request<Body> {
    let query = format!("PREFIX text: <http://sparq.dev/text#> {query}");
    let separator = if path.contains('?') { '&' } else { '?' };
    Request::get(format!("{path}{separator}query={}", encoded(&query)))
        .header("accept", accept)
        .body(Body::empty())
        .unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (u16, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

const JSON: &str = "application/sparql-results+json";

/// The rows of a query, each with its values in the order of the variables, sorted.
async fn rows(app: &Router, path: &str, query: &str) -> Vec<String> {
    let (status, body) = send(app, get(path, query, JSON)).await;
    assert_eq!(status, 200, "{query}: {body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    rows_of(&result)
}

fn rows_of(result: &Value) -> Vec<String> {
    let variables = result["head"]["vars"].as_array().unwrap();
    let value = |row: &Value, variable: &Value| {
        let value = &row[variable.as_str().unwrap()]["value"];
        value.as_str().unwrap_or("-").to_owned()
    };
    let mut rows: Vec<String> = (result["results"]["bindings"].as_array().unwrap().iter())
        .map(|row| {
            let values: Vec<String> = variables.iter().map(|v| value(row, v)).collect();
            values.join(" ")
        })
        .collect();
    rows.sort_unstable();
    rows
}

async fn update(app: &Router, update: &str) -> (u16, String) {
    let request = Request::post("/sparql")
        .header("content-type", "application/sparql-update")
        .body(Body::from(update.to_owned()))
        .unwrap();
    send(app, request).await
}

#[tokio::test]
async fn a_search_finds_literals_in_the_graphs_of_the_query() {
    let app = server();
    let fox = "?s ?p ?t . ?t text:matches \"fox\"";
    for (path, query, expected) in [
        ("/sparql", format!("SELECT ?s {{ {fox} }}"), vec!["urn:a"]),
        (
            "/sparql",
            format!("SELECT ?g ?s {{ GRAPH ?g {{ {fox} }} }}"),
            vec!["urn:g1 urn:d", "urn:g2 urn:e"],
        ),
        (
            "/sparql",
            format!("SELECT ?s FROM <urn:g2> {{ {fox} }}"),
            vec!["urn:e"],
        ),
        // The dataset of the protocol.
        (
            "/sparql?default-graph-uri=urn:g1&default-graph-uri=urn:g2",
            format!("SELECT ?s {{ {fox} }}"),
            vec!["urn:d", "urn:e"],
        ),
        (
            "/sparql?named-graph-uri=urn:g1",
            format!("SELECT ?s {{ GRAPH ?g {{ {fox} }} }}"),
            vec!["urn:d"],
        ),
        (
            "/sparql",
            "SELECT ?s { ?s ?p ?t . ?t text:phrase \"red fox\" }".to_owned(),
            vec!["urn:a"],
        ),
        (
            "/sparql",
            "SELECT ?s { ?s ?p ?t . ?t text:near \"fox red\" }".to_owned(),
            vec![],
        ),
        (
            "/sparql",
            "SELECT ?t { ?t text:matchesAny \"wh* red\" ; text:score ?score FILTER(?score > 0) }"
                .to_owned(),
            vec!["blue whale", "red fox"],
        ),
    ] {
        assert_eq!(rows(&app, path, &query).await, expected, "{path} {query}");
    }
}

/// The other result formats and forms of a query take other ways through the server.
#[tokio::test]
async fn every_form_and_format_searches() {
    let app = server();
    let select = "SELECT ?s { ?s ?p ?t . ?t text:matches \"fox\" }";
    let none = "ASK { ?t text:matches \"panda\" }";
    let ask = "ASK { ?t text:matches \"whale\" }";
    let construct = "CONSTRUCT { ?s <urn:found> ?t } { ?s ?p ?t . ?t text:matches \"whale\" }";
    let describe = "DESCRIBE ?s { ?s ?p ?t . ?t text:matches \"whale\" }";
    for (query, accept, expected) in [
        (select, "text/csv", "s\r\nurn:a\r\n"),
        (select, "text/tab-separated-values", "?s\n<urn:a>\n"),
        (ask, JSON, "{\"head\":{},\"boolean\":true}"),
        (none, JSON, "{\"head\":{},\"boolean\":false}"),
        (
            construct,
            "application/n-triples",
            "<urn:b> <urn:found> \"blue whale\" .\n",
        ),
        (
            describe,
            "application/n-triples",
            "<urn:b> <urn:p> \"blue whale\" .\n",
        ),
    ] {
        let (status, body) = send(&app, get("/sparql", query, accept)).await;
        assert_eq!((status, body.as_str()), (200, expected), "{query} {accept}");
    }
    let xml = "application/sparql-results+xml";
    let (_, body) = send(&app, get("/sparql", select, xml)).await;
    assert!(body.contains("<uri>urn:a</uri>"), "{body}");
    assert_eq!(body.matches("<result>").count(), 1, "{body}");

    let mut head = get("/sparql", construct, "application/n-triples");
    *head.method_mut() = "HEAD".parse().unwrap();
    let response = app.clone().oneshot(head).await.unwrap();
    let expected = "<urn:b> <urn:found> \"blue whale\" .\n";
    assert_eq!(
        response.headers()["content-length"],
        expected.len().to_string()
    );
}

/// The plan is that of the query which is evaluated.
#[tokio::test]
async fn explain_shows_the_matches() {
    let app = server();
    let query = "SELECT ?s { ?s ?p ?t . ?t text:matches \"fox\" }";
    for mode in ["plan", "analyze"] {
        let path = format!("/sparql?explain={mode}");
        let (status, plan) = send(&app, get(&path, query, "*/*")).await;
        assert_eq!(status, 200, "{plan}");
        assert!(
            plan.to_lowercase().contains("values") && !plan.contains("text#matches"),
            "{plan}"
        );
    }
}

#[tokio::test]
async fn the_index_follows_updates_and_a_pinned_query_keeps_its_own() {
    let app = server();
    let fox = "SELECT ?s { ?s ?p ?t . ?t text:matches \"fox\" }";
    assert_eq!(rows(&app, "/sparql", fox).await, ["urn:a"]);
    let insert = "INSERT DATA { <urn:f> <urn:p> \"fennec fox\" }";
    assert_eq!(update(&app, insert).await.0, 204);
    assert_eq!(rows(&app, "/sparql", fox).await, ["urn:a", "urn:f"]);
    assert_eq!(update(&app, "DELETE WHERE { <urn:a> ?p ?t }").await.0, 204);
    assert_eq!(rows(&app, "/sparql", fox).await, ["urn:f"]);
    for (generation, expected) in [
        (0, vec!["urn:a"]),
        (1, vec!["urn:a", "urn:f"]),
        (2, vec!["urn:f"]),
        (0, vec!["urn:a"]),
    ] {
        let path = format!("/sparql?generation={generation}");
        assert_eq!(rows(&app, &path, fox).await, expected, "{path}");
    }
}

/// Without the flag, `text:matches` is a predicate like any other.
#[tokio::test]
async fn it_is_off_by_default() {
    assert!(!ServerConfig::default().text_search);
    let data = "<urn:a> <http://sparq.dev/text#matches> \"fox\" .";
    let state = AppState::new(Graph::load_str(data, "turtle").unwrap());
    let app = router(state);
    let query = "SELECT ?s { ?s text:matches \"fox\" }";
    assert_eq!(rows(&app, "/sparql", query).await, ["urn:a"]);
    let subscribe = get("/subscriptions/sse", query, "text/event-stream");
    let mut events = (app.clone().oneshot(subscribe).await.unwrap())
        .into_body()
        .into_data_stream();
    event(&mut events).await;
    let (_, first) = event(&mut events).await;
    assert!(first.to_string().contains("urn:a"), "{first}");
    let operation = "PREFIX text: <http://sparq.dev/text#>
        DELETE WHERE { ?s text:matches \"fox\" }";
    assert_eq!(update(&app, operation).await.0, 204);
    assert!(rows(&app, "/sparql", query).await.is_empty());
}

/// A refusal does not repeat what the client sent, as for a query that does not parse.
#[tokio::test]
async fn a_malformed_search_is_refused() {
    let app = server();
    for query in [
        "SELECT * { <urn:secret> text:matches \"fox\" }",
        "SELECT * { ?t text:matches ?secret }",
        "SELECT * { ?t text:secret \"fox\" }",
        "SELECT * { ?s text:matches/<urn:secret> ?t }",
    ] {
        for path in ["/sparql", "/sparql?explain=plan"] {
            let (status, body) = send(&app, get(path, query, "*/*")).await;
            assert_eq!(status, 400, "{query}: {body}");
            assert!(body.contains("malformed full-text search"), "{body}");
            assert!(!body.contains("secret"), "{body}");
        }
    }
}

#[tokio::test]
async fn an_update_can_not_search() {
    let app = server();
    let prefix = "PREFIX text: <http://sparq.dev/text#>";
    for operation in [
        "DELETE { ?s ?p ?t } WHERE { ?s ?p ?t . ?t text:matches \"fox\" }",
        "INSERT DATA { <urn:x> <urn:p> 1 } ; \
         INSERT { ?s <urn:q> 1 } WHERE { GRAPH ?g { ?s ?p ?t . ?t text:matches \"fox\" } }",
    ] {
        let (status, body) = update(&app, &format!("{prefix} {operation}")).await;
        assert_eq!(status, 400, "{body}");
        assert!(body.contains("in queries only"), "{body}");
    }
    let all = "SELECT ?s { ?s ?p ?t }";
    assert_eq!(rows(&app, "/sparql", all).await, ["urn:a", "urn:b"]);
    // Data about the vocabulary is data.
    let insert = "INSERT DATA { text:matches <urn:p> \"http://sparq.dev/text#\" }";
    assert_eq!(update(&app, &format!("{prefix} {insert}")).await.0, 204);
    // What does not parse gets its usual answer.
    let (status, body) = update(&app, &format!("{prefix} INSERT {{")).await;
    assert_eq!(status, 400);
    assert!(!body.contains("in queries only"), "{body}");
}

#[tokio::test]
async fn the_limits_of_a_query_cover_the_search() {
    let query = "ASK { ?t text:matchesAny \"red blue\" }";
    let run = |config: ServerConfig| async {
        send(&router(state(config)), get("/sparql", query, JSON)).await
    };
    let rows = |max| ServerConfig {
        max_query_rows: Some(max),
        ..ServerConfig::default()
    };
    assert_eq!(run(rows(2)).await.0, 200);
    let (status, body) = run(rows(1)).await;
    assert_eq!(status, 413, "{body}");
    assert!(body.contains("--max-query-rows"), "{body}");
    let (status, body) = run(ServerConfig {
        query_timeout: Some(std::time::Duration::ZERO),
        ..ServerConfig::default()
    })
    .await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("timed out"), "{body}");
}

/// The search can't apply the permissions of a user, so it does not run at all.
#[cfg(feature = "solid-authz")]
#[tokio::test]
async fn it_is_refused_with_permissions_per_user() {
    let app = router(state(ServerConfig {
        solid_authz: true,
        ..ServerConfig::default()
    }));
    let search = "SELECT ?t { ?t text:matches \"fox\" }";
    let (status, body) = send(&app, get("/sparql", search, JSON)).await;
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("permissions"), "{body}");
}

/// Nor can it record the graphs that it reads.
#[cfg(feature = "access-audit")]
#[tokio::test]
async fn it_is_refused_where_reads_are_recorded() {
    let file = std::env::temp_dir().join(format!("sparq-text-{}.jsonl", std::process::id()));
    let config = ServerConfig {
        access_audit: Some(sparq_server::access_audit::SinkTarget::File(file.clone())),
        ..ServerConfig::default()
    };
    let app = router(state(config).with_graph_read_audit());
    let search = "SELECT ?t { ?t text:matches \"fox\" }";
    for path in ["/sparql", "/sparql?explain=analyze"] {
        assert_eq!(send(&app, get(path, search, "*/*")).await.0, 403);
    }
    let plain = "SELECT ?t { ?s ?p ?t }";
    assert_eq!(rows(&app, "/sparql", plain).await.len(), 2);
    std::fs::remove_file(file).unwrap();
}

/// The next event of a stream, as its name and data.
async fn event(stream: &mut BodyDataStream) -> (String, Value) {
    let mut text = String::new();
    while !text.contains("\n\n") {
        let next = tokio::time::timeout(std::time::Duration::from_secs(20), stream.next());
        text += std::str::from_utf8(&next.await.unwrap().unwrap().unwrap()).unwrap();
    }
    let field = |name: &str| {
        let line = text.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_default().trim().to_owned()
    };
    let data = serde_json::from_str(&field("data:")).unwrap();
    (field("event:"), data)
}

/// A subscription searches again after each update.
#[tokio::test]
async fn a_subscription_reports_new_matches() {
    let app = server();
    let search = "SELECT ?s { ?s ?p ?t . ?t text:matches \"fox\" }";
    let subscribe = |query| get("/subscriptions/sse", query, "text/event-stream");
    let response = app.clone().oneshot(subscribe(search)).await.unwrap();
    assert_eq!(response.status(), 200);
    let mut events = response.into_body().into_data_stream();
    event(&mut events).await;
    let (_, first) = event(&mut events).await;
    assert!(first.to_string().contains("urn:a"), "{first}");
    let insert = "INSERT DATA { <urn:f> <urn:p> \"fennec fox\" , \"no match\" }";
    assert_eq!(update(&app, insert).await.0, 204);
    let (_, next) = event(&mut events).await;
    let next = next.to_string();
    assert!(next.contains("urn:f") && !next.contains("urn:a"), "{next}");

    let (status, body) = send(&app, subscribe("SELECT * { ?t text:matches ?u }")).await;
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("malformed full-text search"), "{body}");
    let small = router(state(ServerConfig {
        max_query_rows: Some(0),
        ..ServerConfig::default()
    }));
    assert_eq!(send(&small, subscribe(search)).await.0, 413);
}

#[cfg(feature = "templates")]
#[tokio::test]
async fn a_template_searches_for_its_parameter() {
    let app = router(state(ServerConfig {
        templates: true,
        ..ServerConfig::default()
    }));
    let json = |method: &str, path: &str, body: String| {
        Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    };
    let text = "PREFIX text: <http://sparq.dev/text#> \
                SELECT ?s { ?s <urn:p> ?t . ?t text:matches \"fox\" FILTER(?s != ?not) }";
    let template = serde_json::json!({
        "name": "search", "text": text, "parameters": { "not": "iri" }
    });
    let (status, body) = send(&app, json("PUT", "/templates/search", template.to_string())).await;
    assert_eq!(status, 201, "{body}");
    for (not, expected) in [("urn:b", vec!["urn:a"]), ("urn:a", vec![])] {
        let arguments = serde_json::json!({ "not": not }).to_string();
        let (status, body) = send(&app, json("POST", "/templates/search", arguments)).await;
        assert_eq!(status, 200, "{body}");
        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(rows_of(&result), expected);
    }
}
