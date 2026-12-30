//! What the endpoint answers, and whom.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::Response;
use common::*;
use futures_util::stream;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_queryd::{Callers, Endpoint, Limits};
use sparq_e2ee_sync::Client;
use std::convert::Infallible;
use tower::ServiceExt;

const ALL: &str = "/sparql?query=SELECT%20*%20%7B%20?s%20?p%20?o%20%7D";

fn open_to_all() -> Endpoint {
    Endpoint::new(Callers::Anyone, Limits::default())
}

async fn send(endpoint: &Endpoint, request: Request<Body>) -> (StatusCode, Response<()>, String) {
    let response = endpoint.router().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    (parts.status, Response::from_parts(parts, ()), text)
}

fn get(uri: &str, accept: &str) -> Request<Body> {
    let request = Request::get(uri).header(header::ACCEPT, accept);
    request.body(Body::empty()).unwrap()
}

fn post(kind: &str, body: &str) -> Request<Body> {
    let request = Request::post("/sparql").header(header::CONTENT_TYPE, kind);
    request.body(body.to_owned().into()).unwrap()
}

/// The number of rows in the answer to [`ALL`].
async fn rows(endpoint: &Endpoint) -> usize {
    let request = get(ALL, "application/sparql-results+json");
    let (status, _, body) = send(endpoint, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
    answer["results"]["bindings"].as_array().unwrap().len()
}

#[tokio::test]
async fn it_speaks_the_sparql_protocol() {
    let mut alice = member(&keys().writer("alice").unwrap());
    let edit = "INSERT DATA { <urn:a> <urn:p> 'x' . GRAPH <urn:g> { <urn:b> <urn:p> 'y' } }";
    update(&mut alice, edit);
    let endpoint = open_to_all();
    endpoint.publish(&alice, Some(7));
    assert_eq!(rows(&endpoint).await, 1);

    let (query, form) = (
        "application/sparql-query",
        "application/x-www-form-urlencoded",
    );
    let named = "query=ASK%20%7B%20%3Curn:b%3E%20?p%20?o%20%7D&default-graph-uri=urn:g";
    let construct = "CONSTRUCT { ?s <urn:q> ?o } { GRAPH ?g { ?s ?p ?o } }";
    for (request, expected) in [
        (get(ALL, "text/csv"), "urn:a"),
        (get(&format!("/sparql?{named}"), "text/csv"), "true"),
        (post(form, named), "true"),
        (post(query, "ASK { <urn:b> ?p ?o }"), "false"),
        (post(query, construct), "<urn:b> <urn:q> \"y\""),
    ] {
        let what = format!("{request:?}");
        let (status, head, body) = send(&endpoint, request).await;
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        assert!(body.contains(expected), "{what}: {body}");
        assert_eq!(head.headers()[header::CACHE_CONTROL], "no-store");
    }
    for request in [
        get("/sparql?query=nonsense", "*/*"),
        get("/sparql", "*/*"),
        post(
            query,
            "SELECT * { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }",
        ),
    ] {
        let what = format!("{request:?}");
        let (status, _, body) = send(&endpoint, request).await;
        assert!(status.is_client_error() || status.is_server_error());
        assert!(body.contains("error"), "{what}: {body}");
    }
    let (status, ..) = send(&endpoint, get("/", "*/*")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_answer_says_which_state_it_comes_from() {
    let keys = keys();
    let mut alice = member(&keys.writer("alice").unwrap());
    let endpoint = open_to_all();
    let state = |head: &Response<()>| {
        let state = head.headers()["sparq-branch-state"].to_str().unwrap();
        state.to_owned()
    };
    endpoint.publish(&alice, Some(7));
    let (_, head, _) = send(&endpoint, get(ALL, "*/*")).await;
    assert_eq!(
        state(&head),
        "epoch=0, synced=7, missing=0, skipped=0, frontier=()"
    );

    update(&mut alice, "INSERT DATA { <urn:a> <urn:p> 1 }");
    assert_eq!(rows(&endpoint).await, 0, "not handed over yet");
    endpoint.publish(&alice, Some(8));
    assert_eq!(rows(&endpoint).await, 1);
    let frontier = alice.frontier().unwrap().frontier.first().unwrap().0;
    let frontier: String = frontier.iter().map(|b| format!("{b:02x}")).collect();
    let expected = format!("epoch=0, synced=8, missing=0, skipped=0, frontier=(\"{frontier}\")");
    let (_, head, _) = send(&endpoint, get(ALL, "*/*")).await;
    assert_eq!(state(&head), expected);

    // Only the time changed.
    endpoint.publish(&alice, Some(9));
    let (_, head, _) = send(&endpoint, get(ALL, "*/*")).await;
    assert_eq!(state(&head), expected.replace("synced=8", "synced=9"));
    assert_eq!(rows(&endpoint).await, 1);
}

#[tokio::test]
async fn nobody_can_write() {
    let mut alice = member(&keys().writer("alice").unwrap());
    update(&mut alice, "INSERT DATA { <urn:a> <urn:p> 1 }");
    let endpoint = open_to_all();
    endpoint.publish(&alice, Some(7));
    let edit = "DELETE WHERE { ?s ?p ?o }";
    let (update, query, form) = (
        "application/sparql-update",
        "application/sparql-query",
        "application/x-www-form-urlencoded",
    );
    let in_form = "=DELETE%20WHERE%20%7B%20?s%20?p%20?o%20%7D";
    let mut with_token = post(update, edit);
    let sent = "Bearer guess".parse().unwrap();
    with_token.headers_mut().insert(header::AUTHORIZATION, sent);
    for request in [
        post(update, edit),
        post(query, edit),
        post(form, &format!("update{in_form}")),
        post(form, &format!("query{in_form}")),
        with_token,
    ] {
        let what = format!("{request:?}");
        let (status, head, body) = send(&endpoint, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {body}");
        assert!(body.contains("only answers queries"), "{what}: {body}");
        assert!(!head.headers().contains_key(header::WWW_AUTHENTICATE));
        assert_eq!(rows(&endpoint).await, 1, "{what}");
    }
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        for uri in [ALL, "/sparql/graph?default", "/graphs/g"] {
            let request = Request::builder().method(method.clone()).uri(uri);
            let (status, ..) = send(&endpoint, request.body("".into()).unwrap()).await;
            assert!(status.is_client_error(), "{method} {uri}: {status}");
        }
    }
    let (status, ..) = send(&endpoint, get("/sparql/graph?default", "*/*")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "only queries are served");
    assert_eq!(rows(&endpoint).await, 1);
}

#[tokio::test]
async fn callers_need_the_token() {
    let alice = member(&keys().writer("alice").unwrap());
    let callers = Callers::Token(TOKEN.to_owned().into());
    let endpoint = Endpoint::new(callers, Limits::default());
    let ask = |sent: Option<String>| {
        let mut request = get(ALL, "*/*");
        if let Some(sent) = sent {
            let sent = sent.parse().unwrap();
            request.headers_mut().insert(header::AUTHORIZATION, sent);
        }
        send(&endpoint, request)
    };
    let wrong = [
        None,
        Some(String::new()),
        Some(TOKEN.to_owned()),
        Some("Bearer".to_owned()),
        Some("Bearer ".to_owned()),
        Some(format!("Basic {TOKEN}")),
        Some(format!("Bearer {}", &TOKEN[1..])),
        Some(format!("Bearer {TOKEN}0")),
        Some(format!("Bearer {}", TOKEN.replace('0', "1"))),
    ];
    // Without the token, nobody learns whether there is something to answer from.
    for synced in [None, Some(7)] {
        endpoint.publish(&alice, synced);
        for sent in &wrong {
            let (status, head, body) = ask(sent.clone()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{sent:?}: {body}");
            assert_eq!(head.headers()[header::WWW_AUTHENTICATE], "Bearer");
            assert_eq!(head.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert!(!head.headers().contains_key("sparq-branch-state"));
        }
    }
    for scheme in ["Bearer", "bearer"] {
        let (status, ..) = ask(Some(format!("{scheme} {TOKEN}"))).await;
        assert_eq!(status, StatusCode::OK);
    }
    // The token opens nothing but reading.
    let mut edit = post("application/sparql-update", "CLEAR ALL");
    let sent = format!("Bearer {TOKEN}").parse().unwrap();
    edit.headers_mut().insert(header::AUTHORIZATION, sent);
    let (status, ..) = send(&endpoint, edit).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn there_are_no_answers_before_a_sync_or_after_the_epoch() {
    let unavailable = |endpoint: &Endpoint, why: &'static str| {
        let endpoint = endpoint.clone();
        async move {
            for uri in [ALL, "/health"] {
                let (status, head, body) = send(&endpoint, get(uri, "*/*")).await;
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
                assert!(body.contains(why), "{uri}: {body}");
                assert!(!head.headers().contains_key("sparq-branch-state"));
            }
        }
    };
    let keys = keys();
    let endpoint = open_to_all();
    unavailable(&endpoint, "not synced").await;
    let mut admin = member(&keys.admin().unwrap());
    update(&mut admin, "INSERT DATA { <urn:a> <urn:p> 1 }");
    endpoint.publish(&admin, None);
    unavailable(&endpoint, "not synced").await;
    endpoint.publish(&admin, Some(7));
    assert_eq!(rows(&endpoint).await, 1);
    let (status, _, body) = send(&endpoint, get("/health", "*/*")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));

    // Somebody who has the next epoch, but no first commit of it.
    let mut reader = member(&keys.reader(Epoch::ZERO).unwrap());
    endpoint.publish(&reader, Some(8));
    assert_eq!(rows(&endpoint).await, 0);
    let next = keys.next_epoch(["alice"], VALIDITY).unwrap();
    for access in &next.reader(Epoch(1)).unwrap().access {
        reader.import(access).unwrap();
    }
    endpoint.publish(&reader, Some(9));
    unavailable(&endpoint, "new epoch").await;

    // The administrator is in the next one.
    let own = next.admin().unwrap();
    let mut admin: Client<_> = member(&own);
    next.begin(&mut admin, HistoryPolicy::ForwardOnly).unwrap();
    endpoint.publish(&admin, Some(10));
    assert_eq!(rows(&endpoint).await, 0);
}

#[tokio::test]
async fn queries_have_limits() {
    let mut alice = member(&keys().writer("alice").unwrap());
    let quads: String = (0..200)
        .map(|i| format!("<urn:s{i}> <urn:p> {i} . "))
        .collect();
    update(&mut alice, &format!("INSERT DATA {{ {quads} }}"));
    let limits = Limits {
        max_query_bytes: 10_000,
        ..Limits::default()
    };
    let endpoint = Endpoint::new(Callers::Anyone, limits);
    endpoint.publish(&alice, Some(7));
    let kind = "application/sparql-query";
    let product = "SELECT (COUNT(*) AS ?n) { ?a ?b ?c . ?d ?e ?f FILTER(?c != ?f) }";
    let (status, _, body) = send(&endpoint, post(kind, product)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    let limits = Limits {
        query_timeout: std::time::Duration::from_millis(1),
        ..Limits::default()
    };
    let endpoint = Endpoint::new(Callers::Anyone, limits);
    endpoint.publish(&alice, Some(7));
    let longer = "SELECT (COUNT(*) AS ?n) { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i \
                  FILTER(?c + ?f + ?i = 3) }";
    let (status, _, body) = send(&endpoint, post(kind, longer)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    // One caller that never sends the rest of its query is enough to reach a limit of one.
    let limits = Limits {
        max_concurrent: 1,
        ..Limits::default()
    };
    let endpoint = Endpoint::new(Callers::Anyone, limits);
    endpoint.publish(&alice, Some(7));
    let app = endpoint.router();
    let mut unfinished = post(kind, "");
    *unfinished.body_mut() = Body::from_stream(stream::pending::<Result<Vec<u8>, Infallible>>());
    let waiting = tokio::spawn(app.clone().oneshot(unfinished));
    tokio::task::yield_now().await;
    let request = || post(kind, "ASK {}");
    let refused = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    let answered = app.oneshot(request()).await.unwrap();
    assert_eq!(answered.status(), StatusCode::OK);
}
