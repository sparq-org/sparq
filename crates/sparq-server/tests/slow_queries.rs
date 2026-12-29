//! The opt-in slow-query log: what it records, what it leaves out of the time, and that query
//! text and constants appear only when the operator turned redaction off.
#![cfg(all(feature = "server", feature = "explain-json"))]

use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use tower::ServiceExt;

const DATA: &str = "@prefix ex: <http://ex/> .
    ex:alice ex:knows ex:bob . ex:bob ex:knows ex:carol . ex:carol ex:knows ex:alice .";
const ROUTE: &str = "/admin/slow-queries";

/// With a log that records everything: any measured time is over the threshold.
fn app_with(graph: Graph, config: ServerConfig) -> Router {
    logging(graph, config, Duration::from_nanos(1), 32)
}

fn logging(graph: Graph, config: ServerConfig, threshold: Duration, capacity: usize) -> Router {
    router(AppState::with_config(graph, config).with_slow_query_log(threshold, capacity))
}

fn data() -> Graph {
    Graph::load_str(DATA, "turtle").unwrap()
}

fn app(config: ServerConfig) -> Router {
    app_with(data(), config)
}

fn encode(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

fn get(query: &str, accept: &str) -> Request<Body> {
    Request::get(format!("/sparql?query={}", encode(query)))
        .header("accept", accept)
        .body(Body::empty())
        .unwrap()
}

fn post(kind: &str, text: &str) -> Request<Body> {
    Request::post("/sparql")
        .header("content-type", format!("application/sparql-{kind}"))
        .body(Body::from(text.to_owned()))
        .unwrap()
}

fn admin(method: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(ROUTE)
        .body(Body::empty())
        .unwrap()
}

/// Sends `request` and reads the whole body.
async fn send(app: &Router, request: Request<Body>) -> (StatusCode, String) {
    let resp = app.clone().oneshot(request).await.unwrap();
    let status = resp.status();
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

async fn log(app: &Router) -> Value {
    let (status, body) = send(app, admin("GET")).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// The entries, once there are `n` (they are made after the response, off its path).
async fn entries(app: &Router, n: usize) -> Vec<Value> {
    let mut seen = Vec::new();
    for _ in 0..1000 {
        seen = log(app).await["queries"].as_array().unwrap().clone();
        if seen.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(seen.len(), n, "{seen:?}");
    seen
}

async fn total(app: &Router) -> Option<u64> {
    let (_, text) = send(app, Request::get("/metrics").body(Body::empty()).unwrap()).await;
    text.lines()
        .find_map(|l| l.strip_prefix("sparq_slow_queries_total "))
        .map(|n| n.parse().unwrap())
}

const JSON: &str = "application/sparql-results+json";
const JOIN: &str =
    "SELECT ?a WHERE { ?a <http://ex/knows> ?b . ?b <http://ex/knows> <http://ex/alice> }";

#[tokio::test]
async fn off_by_default() {
    let app = router(AppState::new(data()));
    assert_eq!(send(&app, get(JOIN, JSON)).await.0, 200);
    for method in ["GET", "DELETE"] {
        assert_eq!(send(&app, admin(method)).await.0, 404);
    }
    assert_eq!(total(&app).await, None);
}

#[tokio::test]
async fn a_fast_query_is_not_recorded() {
    let app = logging(
        data(),
        ServerConfig::default(),
        Duration::from_secs(3600),
        32,
    );
    assert_eq!(send(&app, get(JOIN, JSON)).await.0, 200);
    let log = log(&app).await;
    assert_eq!(log["queries"], serde_json::json!([]));
    assert_eq!(log["thresholdMs"], 3_600_000);
    assert_eq!(log["capacity"], 32);
    assert_eq!(total(&app).await, Some(0));
}

/// Every form and transport is recorded once, whichever path answers it.
#[tokio::test]
async fn every_form_is_recorded_once() {
    let scan = "SELECT * WHERE { ?s ?p ?o }";
    let describe = "DESCRIBE <http://ex/alice>";
    let construct = "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }";
    let update = "INSERT DATA { <http://ex/a> <http://ex/p> 1 }";
    let mut head = get(scan, "text/csv");
    *head.method_mut() = axum::http::Method::HEAD;
    let mut head_graph = get(construct, "text/turtle");
    *head_graph.method_mut() = axum::http::Method::HEAD;
    let requests = [
        (get(scan, JSON), "streamed JSON"),
        (post("query", scan), "POST"),
        (get(scan, "text/csv"), "rendered CSV"),
        (head, "buffered HEAD"),
        // Two that the server can answer without a worker.
        (
            get(
                "SELECT * WHERE { <http://ex/alice> <http://ex/knows> ?b . ?b <http://ex/no> ?c }",
                JSON,
            ),
            "miss",
        ),
        (
            get(
                "ASK { <http://ex/alice> <http://ex/knows> <http://ex/bob> }",
                JSON,
            ),
            "lookup",
        ),
        (get("ASK { ?s ?p ?o FILTER(isIRI(?o)) }", JSON), "ASK"),
        (get(construct, "text/turtle"), "CONSTRUCT"),
        (head_graph, "buffered CONSTRUCT"),
        (get(describe, "text/turtle"), "DESCRIBE"),
        (post("update", update), "update"),
    ];
    let app = app(ServerConfig {
        redact_logs: false,
        ..ServerConfig::default()
    });
    for (request, what) in requests {
        let (status, body) = send(&app, request).await;
        assert!(status.is_success(), "{what}: {status} {body}");
        let new = entries(&app, 1).await.remove(0);
        assert!(new["durationMs"].as_f64().unwrap() > 0.0, "{what}: {new}");
        assert!(
            new["recordedUnixMs"].as_u64().unwrap() > 1_700_000_000_000,
            "{what}: {new}"
        );
        // The estimate-only plan: nothing was executed to make it.
        assert!(
            new["plan"]["actual"].is_null() && new["plan"]["nanos"].is_null(),
            "{what}"
        );
        let operator = new["plan"]["operator"].as_str().unwrap();
        assert_eq!(operator == "Update", what == "update", "{what}: {operator}");
        assert!(!operator.starts_with("Unplanned"), "{what}: {operator}");
        assert_eq!(send(&app, admin("DELETE")).await.0, 204);
    }
    // Not counted: requests that evaluate nothing, and the operator's own EXPLAIN.
    assert_eq!(send(&app, get("SELECT nonsense", JSON)).await.0, 400);
    assert_eq!(send(&app, get(scan, "text/x-sparq-explain")).await.0, 200);
    assert_eq!(total(&app).await, Some(11), "clearing keeps the counter");
}

#[tokio::test]
async fn text_and_constants_need_redaction_off() {
    let query =
        "SELECT ?secret WHERE { ?a <http://ex/knows> ?b BIND(\"hunter2\" AS ?secret) } ORDER BY ?b";
    let update = "INSERT DATA { <http://ex/hunter2> <http://ex/p> 1 }";

    let redacted = app(ServerConfig::default());
    send(&redacted, get(&format!(" {query}\n"), JSON)).await;
    send(&redacted, post("update", update)).await;
    let seen = entries(&redacted, 2).await;
    let text = format!("{seen:?}");
    for leak in ["hunter2", "secret", "http", "knows", "INSERT", "SELECT"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    // The fingerprint of the trimmed text, as the query registry and the logs give it.
    let expected = sparq_server::redact::placeholder(query);
    let entry = seen
        .iter()
        .find(|e| e["query"] == expected.as_str())
        .unwrap_or_else(|| panic!("{text}"));
    // The shape of the plan survives.
    assert!(entry["plan"].to_string().contains("\"BGP\""), "{entry}");

    let full = app(ServerConfig {
        redact_logs: false,
        ..ServerConfig::default()
    });
    send(&full, get(query, JSON)).await;
    let entry = entries(&full, 1).await.remove(0);
    assert_eq!(entry["query"], query);
    assert!(
        entry["plan"].to_string().contains("BIND ?secret"),
        "{entry}"
    );
}

#[tokio::test]
async fn long_text_is_cut() {
    let app = app(ServerConfig {
        redact_logs: false,
        ..ServerConfig::default()
    });
    let query = format!("ASK {{ ?s ?p \"{}\" }}", "x".repeat(100_000));
    assert_eq!(send(&app, post("query", &query)).await.0, 200);
    let entry = entries(&app, 1).await.remove(0);
    let kept = entry["query"].as_str().unwrap();
    assert!(
        kept.len() < 5000 && kept.contains("(cut from 1000"),
        "{}",
        kept.len()
    );
}

/// The same gate as `/admin/compact`: the write token, also while reads are open.
#[tokio::test]
async fn needs_the_write_token() {
    let app = app(ServerConfig {
        auth_token: Some("t0ken".into()),
        ..ServerConfig::default()
    });
    for method in ["GET", "DELETE"] {
        assert_eq!(send(&app, admin(method)).await.0, 401, "{method}");
        let mut wrong = admin(method);
        wrong
            .headers_mut()
            .insert("authorization", "Bearer nope".parse().unwrap());
        assert_eq!(send(&app, wrong).await.0, 401, "{method}");
        let mut right = admin(method);
        right
            .headers_mut()
            .insert("authorization", "Bearer t0ken".parse().unwrap());
        assert!(send(&app, right).await.0.is_success(), "{method}");
    }
    assert_eq!(send(&app, admin("POST")).await.0, 405);
}

#[tokio::test]
async fn keeps_the_slowest_in_order() {
    let app = logging(data(), ServerConfig::default(), Duration::from_nanos(1), 2);
    let slow = "SELECT (COUNT(*) AS ?n) WHERE { VALUES ?a { 1 2 3 4 5 6 7 8 9 10 } \
        VALUES ?b { 1 2 3 4 5 6 7 8 9 10 } VALUES ?c { 1 2 3 4 5 6 7 8 9 10 } \
        VALUES ?d { 1 2 3 4 5 6 7 8 9 10 } FILTER(?a + ?b + ?c < ?d) }";
    // In the middle, so it has to displace a faster entry and then stay.
    for i in 0..21 {
        send(&app, get(if i == 10 { slow } else { JOIN }, JSON)).await;
    }
    let slowest = sparq_server::redact::placeholder(slow);
    let mut seen = Vec::new();
    for _ in 0..1000 {
        seen = entries(&app, 2).await;
        if total(&app).await == Some(21) && seen[0]["query"] == slowest.as_str() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(total(&app).await, Some(21));
    assert_eq!(seen[0]["query"], slowest.as_str());
    assert!(seen[0]["durationMs"].as_f64() >= seen[1]["durationMs"].as_f64());
}

/// Planning such a query would merge its dataset a second time, so the entry says it has no plan.
#[tokio::test]
async fn a_query_with_a_dataset_is_not_planned() {
    let mut graph = Graph::load_str("", "turtle").unwrap();
    sparq_engine::update_in_place(
        &mut graph,
        "INSERT DATA { GRAPH <http://ex/g> { <http://ex/a> <http://ex/p> 1, 2, 3 } }",
    )
    .unwrap();
    let app = app_with(graph, ServerConfig::default());
    let scan = "SELECT * WHERE { ?s <http://ex/p> ?o }";
    let mut protocol = get(scan, JSON);
    *protocol.uri_mut() = format!(
        "{}&default-graph-uri={}",
        protocol.uri(),
        encode("http://ex/g")
    )
    .parse()
    .unwrap();
    let from = "SELECT * FROM <http://ex/g> WHERE { ?s <http://ex/p> ?o }";
    let named = "SELECT * FROM NAMED <http://ex/g> WHERE { GRAPH ?g { ?s <http://ex/p> ?o } }";
    for (request, planned) in [
        (protocol, false),
        (get(from, JSON), false),
        (get(named, JSON), false),
        (get(scan, JSON), true),
    ] {
        let uri = request.uri().clone();
        let (_, body) = send(&app, request).await;
        assert_eq!(body.contains("\"3\""), !planned, "{uri}: {body}");
        let entry = entries(&app, 1).await.remove(0);
        assert_eq!(
            entry["plan"]["operator"] == "Unplanned (dataset clause)",
            !planned,
            "{uri}: {entry}"
        );
        send(&app, admin("DELETE")).await;
    }
}

/// A plan is cut before its nesting passes what JSON parsers accept.
#[tokio::test]
async fn a_deep_plan_still_parses() {
    let app = app(ServerConfig::default());
    let branches: Vec<_> = (0..100).map(|i| format!("{{ ?s ?p {i} }}")).collect();
    let query = format!("ASK {{ {} }}", branches.join(" UNION "));
    assert_eq!(send(&app, post("query", &query)).await.0, 200);
    let entry = entries(&app, 1).await.remove(0);
    assert!(
        entry["plan"]
            .to_string()
            .contains("(more operators not kept)"),
        "{entry}"
    );
}

/// A query stopped at its deadline is the one an operator most needs to see.
#[tokio::test]
async fn a_timed_out_query_is_recorded() {
    let config = ServerConfig {
        query_timeout: Some(Duration::from_millis(50)),
        ..ServerConfig::default()
    };
    let app = app(config);
    let hundred: String = (0..100).map(|i| format!("{i} ")).collect();
    let blowup = format!(
        "SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {hundred} }} VALUES ?b {{ {hundred} }} \
         VALUES ?c {{ {hundred} }} VALUES ?d {{ {hundred} }} FILTER(?a + ?b + ?c < ?d) }}"
    );
    assert_eq!(send(&app, get(&blowup, JSON)).await.0, 503);
    entries(&app, 1).await;
}

/// A client that reads slowly does not make its query slow.
#[tokio::test(flavor = "multi_thread")]
async fn time_blocked_on_the_client_is_left_out() {
    const STALL: Duration = Duration::from_secs(3);
    let data: String = (0..20_000)
        .map(|i| {
            format!("<http://ex/subject/{i}> <http://ex/predicate> <http://ex/object/{i}> .\n")
        })
        .collect();
    let app = app_with(
        Graph::load_str(&data, "nt").unwrap(),
        ServerConfig::default(),
    );
    let requests = [
        get("SELECT * WHERE { ?s ?p ?o }", JSON),
        get("SELECT * WHERE { ?s ?p ?o }", "text/csv"),
        get("CONSTRUCT WHERE { ?s ?p ?o }", "application/n-triples"),
    ];
    for request in requests {
        // The body is far larger than the server buffers, so its worker waits here.
        let resp = app.clone().oneshot(request).await.unwrap();
        assert_eq!(resp.status(), 200);
        tokio::time::sleep(STALL).await;
        assert_eq!(
            log(&app).await["queries"],
            serde_json::json!([]),
            "still streaming"
        );
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(body.len() > 1_000_000);
        let entry = entries(&app, 1).await.remove(0);
        let took = entry["durationMs"].as_f64().unwrap();
        assert!(took > 0.0 && took < STALL.as_millis() as f64, "{entry}");
        send(&app, admin("DELETE")).await;
    }
}

/// The writer that a restore installs keeps recording.
#[cfg(feature = "backup")]
#[tokio::test]
async fn updates_are_recorded_after_a_restore() {
    let state = AppState::new(data()).with_slow_query_log(Duration::from_nanos(1), 32);
    let mut artifact = Vec::new();
    state.export_backup(&mut artifact).unwrap();
    state.restore_from(artifact.as_slice(), false).unwrap();
    let app = router(state);
    let update = "INSERT DATA { <http://ex/a> <http://ex/p> 1 }";
    assert_eq!(send(&app, post("update", update)).await.0, 204);
    assert_eq!(entries(&app, 1).await[0]["plan"]["operator"], "Update");
}

/// The binary's options: the environment sets both, a flag wins, and 0 is off.
#[test]
fn the_binary_reads_flags_and_environment() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    // The start-up lines up to one that is always printed after the log's.
    let startup = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
            .args(["--addr", "127.0.0.1:0"])
            .args(args)
            .env("SPARQ_SLOW_QUERY_MS", "250")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines: Vec<String> = BufReader::new(child.stderr.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .take_while(|l| !l.starts_with("CORS "))
            .collect();
        child.kill().unwrap();
        child.wait().unwrap();
        lines.join("\n")
    };
    assert!(startup(&[]).contains("threshold=250ms"));
    assert!(startup(&["--slow-query-ms", "7"]).contains("threshold=7ms"));
    let off = startup(&["--slow-query-ms", "0"]);
    assert!(
        off.contains("write path:") && !off.contains("slow-query log"),
        "{off}"
    );
}
