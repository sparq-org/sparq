//! `partial=true`: a SELECT that reaches a limit ends in a complete document with a token for the
//! next part. The parts joined are the complete answer.

#![cfg(feature = "server")]

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body::Body as _;
use serde_json::Value;
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use std::fmt::Write;
use std::time::Duration;
use tower::ServiceExt;

const JSON: &str = "application/sparql-results+json";
const SCAN: &str = "SELECT ?s ?t WHERE { ?s <urn:p> ?t }";
const JOIN: &str = "SELECT ?s ?name WHERE { ?s <urn:p> ?t . ?t <urn:name> ?name }";

fn graph(rows: usize) -> Graph {
    let mut nt = String::new();
    for i in 0..rows {
        let _ = writeln!(nt, "<urn:s{i}> <urn:p> <urn:t{}> .", i * 7 % 500);
    }
    for t in 0..500 {
        let _ = writeln!(
            nt,
            "<urn:t{t}> <urn:name> \"a \\\"name\\\" with some more text, number {t}\" ."
        );
    }
    Graph::load_str(&nt, "ntriples").unwrap()
}

fn app(rows: usize, config: ServerConfig) -> Router {
    router(AppState::with_config(graph(rows), config))
}

fn part_size(rows: usize) -> ServerConfig {
    ServerConfig {
        max_results: Some(rows),
        max_query_rows: Some(1_000_000),
        ..ServerConfig::default()
    }
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
    trailers: HeaderMap,
    failed: bool,
}

impl Answer {
    fn json(&self) -> Value {
        assert_eq!(self.status, StatusCode::OK, "{}", self.text());
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.text()))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn trailer(&self, name: &str) -> Option<&str> {
        self.trailers.get(name).map(|v| v.to_str().unwrap())
    }
}

fn encoded(params: &[(&str, &str)]) -> String {
    let url = reqwest::Url::parse_with_params("http://e/", params).unwrap();
    url.query().unwrap_or("").to_string()
}

fn get(params: &[(&str, &str)]) -> axum::http::request::Builder {
    Request::builder()
        .uri(format!("/sparql?{}", encoded(params)))
        .header(header::ACCEPT, JSON)
}

async fn send(
    app: &Router,
    request: axum::http::request::Builder,
    body: String,
    pause: Duration,
) -> Answer {
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let mut answer = Answer {
        status: parts.status,
        headers: parts.headers,
        body: vec![],
        trailers: HeaderMap::new(),
        failed: false,
    };
    let mut body = Box::pin(body);
    while let Some(frame) = std::future::poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        let Ok(frame) = frame else {
            answer.failed = true;
            break;
        };
        match frame.into_data() {
            Ok(data) => {
                if answer.body.is_empty() {
                    tokio::time::sleep(pause).await;
                }
                answer.body.extend_from_slice(&data);
            }
            Err(frame) => answer.trailers = frame.into_trailers().ok().unwrap(),
        }
    }
    answer
}

async fn ask(app: &Router, params: &[(&str, &str)]) -> Answer {
    send(app, get(params), String::new(), Duration::ZERO).await
}

fn bindings(doc: &Value) -> Vec<Value> {
    doc["results"]["bindings"].as_array().unwrap().clone()
}

#[tokio::test]
async fn joined_parts_are_the_complete_answer() {
    let rows = 5_000;
    let whole = app(rows, ServerConfig::default());
    for query in [
        SCAN,
        JOIN,
        "SELECT DISTINCT ?t ?name WHERE { ?s <urn:p> ?t . ?t <urn:name> ?name }",
        "SELECT ?s ?name WHERE { ?s <urn:p> ?t . ?t <urn:name> ?name } ORDER BY ?name LIMIT 4000 OFFSET 700",
        "SELECT ?t (COUNT(*) AS ?n) WHERE { ?s <urn:p> ?t } GROUP BY ?t",
    ] {
        let all = ask(&whole, &[("query", query)]).await;
        let all = bindings(&all.json());
        // One chunk with a length, and several chunks with trailers.
        for size in [all.len() / 5 + 1, all.len() / 2 + 1] {
            let app = app(rows, part_size(size));
            let (mut got, mut token, mut parts) = (vec![], "true".to_string(), 0);
            loop {
                // Each protocol form in turn.
                let te = |r: axum::http::request::Builder| r.header(header::TE, "trailers");
                let post = |uri: String| te(Request::builder().method(Method::POST).uri(uri).header(header::ACCEPT, JSON));
                let (request, body) = match parts % 3 {
                    0 => (te(get(&[("query", query), ("partial", &token)])), String::new()),
                    1 => (
                        post("/sparql".into()).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
                        encoded(&[("query", query), ("partial", &token)]),
                    ),
                    _ => (
                        post(format!("/sparql?{}", encoded(&[("partial", &token)])))
                            .header(header::CONTENT_TYPE, "application/sparql-query"),
                        query.to_string(),
                    ),
                };
                let answer = send(&app, request, body, Duration::ZERO).await;
                let doc = answer.json();
                let part = bindings(&doc);
                got.extend_from_slice(&part);
                parts += 1;
                // The verdict comes last, also in the header or trailer.
                assert_eq!(doc.as_object().unwrap().keys().filter(|k| *k == "partial").count(), 1);
                let buffered = answer.headers.contains_key(header::CONTENT_LENGTH);
                let cut = answer.headers.get("x-sparq-truncated").map(|v| v.to_str().unwrap());
                if doc["partial"] == Value::Bool(false) {
                    assert!(answer.text().ends_with("]},\"partial\":false}"));
                    assert_eq!(cut, None);
                    assert_eq!(answer.trailer("x-sparq-truncated"), None);
                    assert_eq!(answer.trailer("x-sparq-complete"), (!buffered).then_some("true"));
                    break;
                }
                assert_eq!(part.len(), size);
                assert_eq!(doc["partial"]["rows"], size);
                assert_eq!(doc["partial"]["reason"], "max-rows");
                assert_eq!(cut, buffered.then_some("max-rows"));
                assert_eq!(answer.trailer("x-sparq-truncated"), (!buffered).then_some("max-rows"));
                assert_eq!(answer.trailer("x-sparq-complete"), None);
                token = doc["partial"]["next"].as_str().unwrap().to_string();
            }
            assert_eq!(parts, all.len().div_ceil(size));
            assert!(got == all, "{query} in parts of {size}");
        }
    }
}

#[tokio::test]
async fn other_requests_do_not_change() {
    let app = app(5_000, ServerConfig::default());
    for query in [SCAN, JOIN, "SELECT * WHERE { <urn:t1> <urn:name> ?n }"] {
        let plain = ask(&app, &[("query", query)]).await;
        let engine = sparq_engine::query_json(&graph(5_000), query).unwrap();
        assert_eq!(plain.text(), engine);
        let off = ask(&app, &[("query", query), ("partial", "false")]).await;
        assert_eq!((off.body, off.headers), (plain.body, plain.headers));
        let on = ask(&app, &[("query", query), ("partial", "true")]).await;
        assert_eq!(
            on.text(),
            engine.strip_suffix('}').unwrap().to_string() + ",\"partial\":false}"
        );
    }
    // A limit still cuts off or refuses an answer that is not asked for in parts.
    let small = self::app(5_000, part_size(4_500));
    let cut = ask(&small, &[("query", JOIN)]).await;
    assert!(
        cut.status == StatusCode::PAYLOAD_TOO_LARGE || cut.failed,
        "{}",
        cut.status
    );
}

#[tokio::test]
async fn requests_that_do_not_fit() {
    let app = app(1_000, part_size(300));
    let first = ask(&app, &[("query", SCAN), ("partial", "true")])
        .await
        .json();
    let token = first["partial"]["next"].as_str().unwrap();
    let bad = |params: Vec<(&'static str, String)>| {
        let app = app.clone();
        async move {
            let params: Vec<_> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let answer = ask(&app, &params).await;
            assert_eq!(
                answer.status,
                StatusCode::BAD_REQUEST,
                "{params:?}: {}",
                answer.text()
            );
            answer.text()
        }
    };
    let q = |query: &str, partial: &str| {
        vec![
            ("query", query.to_string()),
            ("partial", partial.to_string()),
        ]
    };
    let flipped = token.replace(['a', 'b', '7'], "g");
    for malformed in [
        "",
        "yes",
        "1-",
        &token[1..],
        &token[..81],
        &format!("{token}0"),
        &format!("2{}", &token[1..]),
        &flipped,
    ] {
        assert!(
            bad(q(SCAN, malformed)).await.contains("invalid 'partial'"),
            "{malformed}"
        );
    }
    assert!(bad(q(JOIN, token)).await.contains("another query"));
    assert!(bad(q(&format!("{SCAN} LIMIT 9"), token))
        .await
        .contains("another query"));
    let mut other = q(SCAN, token);
    other.push(("default-graph-uri", "urn:g".into()));
    assert!(bad(other).await.contains("another query"));
    let mut other = q(SCAN, token);
    other.push(("generation", "7".into()));
    assert!(bad(other)
        .await
        .contains("continues an answer on generation"));
    for (query, extra) in [
        ("ASK { ?s ?p ?o }", None),
        ("CONSTRUCT WHERE { ?s ?p ?o }", None),
        ("DESCRIBE <urn:s1>", None),
        (SCAN, Some(("explain", "true"))),
        (SCAN, Some(("explain", "analyze"))),
    ] {
        let mut params = q(query, "true");
        params.extend(extra.map(|(k, v)| (k, v.to_string())));
        assert!(
            bad(params)
                .await
                .contains("only for SELECT with JSON results"),
            "{query}"
        );
    }
    for accept in [
        "text/csv",
        "application/sparql-results+xml",
        "text/tab-separated-values",
    ] {
        let request = Request::builder()
            .uri(format!(
                "/sparql?{}",
                encoded(&[("query", SCAN), ("partial", "true")])
            ))
            .header(header::ACCEPT, accept);
        let answer = send(&app, request, String::new(), Duration::ZERO).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{accept}");
    }
}

async fn update(app: &Router, text: &str) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/sparql")
        .header(header::CONTENT_TYPE, "application/sparql-update");
    let answer = send(app, request, text.into(), Duration::ZERO).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_token_keeps_to_its_store_version() {
    let app = app(1_000, part_size(600));
    let all = bindings(
        &ask(
            &self::app(1_000, ServerConfig::default()),
            &[("query", SCAN)],
        )
        .await
        .json(),
    );
    let first = ask(&app, &[("query", SCAN), ("partial", "true")])
        .await
        .json();
    let token = first["partial"]["next"].as_str().unwrap();

    // While the server still has the version, the rest comes from it.
    update(
        &app,
        "DELETE WHERE { <urn:s3> ?p ?o } ; INSERT DATA { <urn:new> <urn:p> <urn:t1> }",
    )
    .await;
    let rest = ask(&app, &[("query", SCAN), ("partial", token)]).await;
    assert_eq!(rest.headers["sparq-generation"], "0");
    assert_eq!([bindings(&first), bindings(&rest.json())].concat(), all);

    // More than the 16 versions that `time-travel` keeps by itself.
    for i in 0..20 {
        update(
            &app,
            &format!("INSERT DATA {{ <urn:new{i}> <urn:p> <urn:t1> }}"),
        )
        .await;
    }
    let gone = ask(&app, &[("query", SCAN), ("partial", token)]).await;
    assert_eq!(gone.status, StatusCode::GONE);
    assert!(gone.text().contains("start again"));

    // Another store with the same data and the same generation number.
    let other = self::app(1_000, part_size(600));
    assert_eq!(
        ask(&other, &[("query", SCAN), ("partial", token)])
            .await
            .status,
        StatusCode::GONE
    );
    // A place that is not in the answer.
    let fresh = ask(&other, &[("query", SCAN), ("partial", "true")])
        .await
        .json();
    let fresh = fresh["partial"]["next"].as_str().unwrap();
    assert_eq!(
        ask(&other, &[("query", SCAN), ("partial", fresh)])
            .await
            .status,
        StatusCode::OK
    );
    let end = if fresh.ends_with('0') { "1" } else { "0" };
    let moved = format!("{}{end}", &fresh[..fresh.len() - 1]);
    let gone = ask(&other, &[("query", SCAN), ("partial", &moved)]).await;
    assert_eq!(gone.status, StatusCode::GONE);
    assert!(gone.text().contains("start again"));
}

#[cfg(feature = "backup")]
#[tokio::test]
async fn a_restore_ends_the_token() {
    let app = app(1_000, part_size(600));
    let first = ask(&app, &[("query", SCAN), ("partial", "true")])
        .await
        .json();
    let token = first["partial"]["next"].as_str().unwrap();
    let post = |uri: &str| Request::builder().method(Method::POST).uri(uri.to_string());
    let backup = send(&app, post("/admin/backup"), String::new(), Duration::ZERO).await;
    assert_eq!(backup.status, StatusCode::OK);
    let response = app
        .clone()
        .oneshot(
            post("/admin/restore")
                .body(Body::from(backup.body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let again = ask(&app, &[("query", SCAN)]).await;
    assert_eq!(
        again.headers["sparq-generation"], "0",
        "the restored store numbers from the start"
    );
    assert_eq!(
        ask(&app, &[("query", SCAN), ("partial", token)])
            .await
            .status,
        StatusCode::GONE
    );
}

#[tokio::test]
async fn a_part_without_rows_is_an_error() {
    let sorted = format!("{SCAN} ORDER BY ?t");
    let params = [("query", sorted.as_str()), ("partial", "true")];
    let answer = ask(
        &app(
            1_000,
            ServerConfig {
                max_query_rows: Some(100),
                ..ServerConfig::default()
            },
        ),
        &params,
    )
    .await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(answer.text().contains("--max-query-rows"));
    let answer = ask(
        &app(
            1_000,
            ServerConfig {
                max_results: Some(100),
                ..ServerConfig::default()
            },
        ),
        &params,
    )
    .await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(answer.text().contains("--max-results"));
    let config = ServerConfig {
        query_timeout: Some(Duration::ZERO),
        ..ServerConfig::default()
    };
    assert_eq!(
        ask(&app(1_000, config), &params).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // The larger limit does not take the blame.
    let config = ServerConfig {
        max_results: Some(50),
        max_query_rows: Some(100),
        ..ServerConfig::default()
    };
    let answer = ask(&app(1_000, config), &params).await;
    assert!(
        answer.text().contains("100 rows, --max-query-rows"),
        "{}",
        answer.text()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_ends_the_part() {
    let rows = 40_000;
    let timeout = Duration::from_millis(1_500);
    let config = ServerConfig {
        query_timeout: Some(timeout),
        ..ServerConfig::default()
    };
    let app = app(rows, config);
    for (query, trailers) in [(SCAN, true), (JOIN, false)] {
        let all = sparq_engine::query_json(&graph(rows), query).unwrap();
        let all = bindings(&serde_json::from_str(&all).unwrap());
        let mut got = vec![];
        let (mut token, mut pause) = ("true".to_string(), timeout);
        loop {
            let mut request = get(&[("query", query), ("partial", &token)]);
            if trailers {
                request = request.header(header::TE, "trailers");
            }
            // The first reader is too slow to take the answer before the deadline.
            let answer = send(&app, request, String::new(), pause).await;
            assert!(!answer.failed);
            let doc = answer.json();
            got.extend(bindings(&doc));
            if doc["partial"] == Value::Bool(false) {
                assert_eq!(
                    answer.trailer("x-sparq-complete"),
                    trailers.then_some("true")
                );
                break;
            }
            assert_eq!(doc["partial"]["reason"], "deadline");
            assert_eq!(
                answer.trailer("x-sparq-truncated"),
                trailers.then_some("deadline")
            );
            assert_eq!(answer.trailer("x-sparq-complete"), None);
            token = doc["partial"]["next"].as_str().unwrap().to_string();
            pause = Duration::ZERO;
        }
        assert_eq!(pause, Duration::ZERO, "the deadline must have ended a part");
        assert!(got == all, "{query}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_leaves_frees_the_worker() {
    let app = app(
        40_000,
        ServerConfig {
            max_concurrent: 1,
            ..ServerConfig::default()
        },
    );
    let params = [("query", SCAN), ("partial", "true")];
    let response = app
        .clone()
        .oneshot(get(&params).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        ask(&app, &params).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    drop(response);
    for _ in 0..200 {
        let answer = ask(&app, &params).await;
        if answer.status == StatusCode::OK {
            return assert_eq!(bindings(&answer.json()).len(), 40_000);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the worker still runs");
}

#[tokio::test]
async fn head_has_no_body() {
    for size in [300, 4_000] {
        let app = app(5_000, part_size(size));
        let request = get(&[("query", SCAN), ("partial", "true")]).method(Method::HEAD);
        let answer = send(&app, request, String::new(), Duration::ZERO).await;
        assert_eq!((answer.status, answer.body.len()), (StatusCode::OK, 0));
    }
}
