//! `--access-audit-graphs`: one record per evaluated query on `/sparql`, with the graphs it read.
#![cfg(feature = "access-audit")]

use std::path::PathBuf;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use axum::Router;
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_server::access_audit::{fingerprint, SinkTarget};
use sparq_server::{router, AppState, ServerConfig};
use tower::ServiceExt;

const DATA: &str = "<urn:d> <urn:p> <urn:e> .
<urn:a> <urn:p> <urn:b> <urn:g1> .
<urn:b> <urn:p> <urn:c> <urn:g2> .";

struct Server {
    app: Router,
    file: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// `name` keeps the audit files of parallel tests apart.
fn server(name: &str, graphs: bool, config: ServerConfig) -> Server {
    let file =
        std::env::temp_dir().join(format!("sparq-reads-{}-{name}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let config = ServerConfig {
        access_audit: Some(SinkTarget::File(file.clone())),
        ..config
    };
    let state = AppState::with_config(Graph::load_dataset(DATA, "nquads").unwrap(), config);
    let state = if graphs {
        state.with_graph_read_audit()
    } else {
        state
    };
    Server {
        app: router(state),
        file,
    }
}

impl Server {
    async fn send(&self, request: Request<Body>) -> u16 {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        to_bytes(response.into_body(), usize::MAX).await.unwrap();
        status
    }

    /// The access records and the graph records. A worker writes its record when it is done, which
    /// can be after the response.
    async fn records(&self, graphs: usize) -> (Vec<Value>, Vec<Value>) {
        for _ in 0..200 {
            let (reads, access) = lines(&self.file)
                .into_iter()
                .partition(|r| r["event"] == "graph_reads");
            let (reads, access): (Vec<Value>, Vec<Value>) = (reads, access);
            if reads.len() >= graphs {
                return (access, reads);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("expected {graphs} graph records in {:?}", lines(&self.file));
    }
}

fn lines(file: &std::path::Path) -> Vec<Value> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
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

const JSON: &str = "application/sparql-results+json";

#[tokio::test]
async fn off_unless_asked_for() {
    let s = server("off", false, ServerConfig::default());
    assert_eq!(
        s.send(get("SELECT * { GRAPH ?g { ?s ?p ?o } }", JSON))
            .await,
        200
    );
    let (access, reads) = s.records(0).await;
    assert_eq!((access.len(), reads.len()), (1, 0));
}

#[tokio::test]
async fn every_query_form_has_one_record() {
    let both = json!([true, ["urn:g1"]]);
    let named = json!([false, ["urn:g1", "urn:g2"]]);
    let default = json!([true, []]);
    let mixed = "{ ?s ?p ?o . GRAPH <urn:g1> { ?a ?b ?c } }";
    let every = "SELECT * { GRAPH ?g { ?s ?p ?o } }";
    let post = |ct: &str, body: String| {
        Request::post("/sparql")
            .header("content-type", ct)
            .header("accept", JSON)
            .body(Body::from(body))
            .unwrap()
    };
    let explain = |mode: &str| {
        Request::get(format!("/sparql?explain={mode}&query={}", encode(every)))
            .body(Body::empty())
            .unwrap()
    };
    #[cfg(feature = "explain-json")]
    let explain_json = {
        let mut request = explain("analyze");
        let accept = "application/x-sparq-explain+json".parse().unwrap();
        request.headers_mut().insert("accept", accept);
        request
    };
    let head = Request::head(format!(
        "/sparql?query={}",
        encode(&format!("CONSTRUCT {{ ?s ?p ?o }} {mixed}"))
    ))
    .body(Body::empty())
    .unwrap();
    let cases = [
        (
            "select json",
            get(&format!("SELECT * {mixed}"), JSON),
            &both,
        ),
        (
            "partial",
            Request::get(format!("/sparql?partial=true&query={}", encode(every)))
                .header("accept", JSON)
                .body(Body::empty())
                .unwrap(),
            &named,
        ),
        ("select csv", get(every, "text/csv"), &named),
        (
            "select xml",
            get(every, "application/sparql-results+xml"),
            &named,
        ),
        ("ask", get(&format!("ASK {mixed}"), JSON), &both),
        (
            "construct",
            get(&format!("CONSTRUCT {{ ?s ?p ?o }} {mixed}"), "text/turtle"),
            &both,
        ),
        ("construct head", head, &both),
        ("describe", get("DESCRIBE <urn:d>", "text/turtle"), &default),
        (
            "post",
            post("application/sparql-query", every.to_string()),
            &named,
        ),
        (
            "form",
            post(
                "application/x-www-form-urlencoded",
                format!("query={}", encode(every)),
            ),
            &named,
        ),
        ("analyze", explain("analyze"), &named),
        #[cfg(feature = "explain-json")]
        ("analyze json", explain_json, &named),
        // These two are answered on the request thread when they are not audited.
        (
            "small select",
            get("SELECT ?o { <urn:d> <urn:p> ?o }", JSON),
            &default,
        ),
        (
            "small ask",
            get("ASK { <urn:d> <urn:p> <urn:e> }", JSON),
            &default,
        ),
        (
            "no graph",
            get("SELECT * { VALUES ?x { 1 } }", JSON),
            &json!([false, []]),
        ),
    ];
    for (i, (what, request, want)) in cases.into_iter().enumerate() {
        let s = server(&format!("form{i}"), true, ServerConfig::default());
        assert_eq!(s.send(request).await, 200, "{what}");
        let (access, reads) = s.records(1).await;
        assert_eq!((access.len(), reads.len()), (1, 1), "{what}");
        let read = &reads[0];
        assert_eq!(
            json!([read["default_graph"], read["graphs"]]),
            *want,
            "{what}"
        );
        assert_eq!(read["fingerprint"], access[0]["fingerprint"], "{what}");
        assert_eq!(read["truncated"], false, "{what}");
    }
    // A plan reads no data.
    let s = server("plan", true, ServerConfig::default());
    assert_eq!(s.send(explain("plan")).await, 200);
    assert_eq!(s.records(0).await.1.len(), 0);
}

#[tokio::test]
async fn names_the_actor_and_never_the_query_text() {
    let config = ServerConfig {
        auth_token: Some("s3cret".into()),
        auth_token_read: true,
        audit_webid_header: Some("x-webid".into()),
        ..ServerConfig::default()
    };
    let s = server("actor", true, config);
    let query = "SELECT * { GRAPH <urn:g1> { ?s ?p \"private words\" } }";
    // Refused before evaluation: no graph was read.
    assert_eq!(s.send(get(query, JSON)).await, 401);
    let mut allowed = get(query, JSON);
    allowed
        .headers_mut()
        .insert("authorization", "Bearer s3cret".parse().unwrap());
    let mut user = allowed.headers().clone();
    user.insert("x-webid", "https://id.example/u".parse().unwrap());
    let mut forwarded = get(query, JSON);
    *forwarded.headers_mut() = user;
    assert_eq!(s.send(allowed).await, 200);
    assert_eq!(s.send(forwarded).await, 200);
    let (access, reads) = s.records(2).await;
    assert_eq!((access.len(), reads.len()), (3, 2));
    let mut actors: Vec<&str> = reads.iter().map(|r| r["actor"].as_str().unwrap()).collect();
    actors.sort();
    assert!(actors[0].starts_with("token:"), "{actors:?}");
    assert_eq!(actors[1], "webid:https://id.example/u");
    assert!(reads.iter().all(|r| r["fingerprint"] == fingerprint(query)));
    let text = std::fs::read_to_string(&s.file).unwrap();
    assert!(
        !text.contains("private words") && !text.contains("s3cret"),
        "{text}"
    );
}

#[tokio::test]
async fn records_a_query_that_fails() {
    let config = ServerConfig {
        max_query_rows: Some(1),
        ..ServerConfig::default()
    };
    let s = server("fails", true, config);
    let query = "SELECT * { GRAPH <urn:g1> { ?a ?b ?c } GRAPH ?g { ?s ?p ?o } }";
    assert_eq!(s.send(get(query, JSON)).await, 413);
    // A query that does not parse is not evaluated.
    assert_eq!(s.send(get("SELECT * {", JSON)).await, 400);
    let (access, reads) = s.records(1).await;
    assert_eq!((access.len(), reads.len()), (2, 1));
    assert!(
        reads[0]["graphs"]
            .as_array()
            .unwrap()
            .contains(&json!("urn:g1")),
        "{reads:?}"
    );
}

/// The binary: the flag needs a target, and the environment turns both on.
#[test]
fn the_binary_reads_flag_and_environment() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    // The binary prints the address it was given, so it cannot choose the port.
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let bin = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sparq-server"));
        c.args(["--addr", &addr]).stderr(Stdio::piped());
        c
    };
    // The missing data file ends the process if the flag is accepted.
    let refused = bin()
        .args(["--access-audit-graphs", "missing.nt"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        message.contains("--access-audit-graphs needs a target"),
        "{message}"
    );

    struct Running(std::process::Child, PathBuf);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::remove_file(&self.1);
        }
    }
    let file = std::env::temp_dir().join(format!("sparq-reads-{}-bin.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let child = bin()
        .env("SPARQ_ACCESS_AUDIT", &file)
        .env("SPARQ_ACCESS_AUDIT_GRAPHS", "1")
        .spawn();
    let mut server = Running(child.unwrap(), file);
    let mut started = BufReader::new(server.0.stderr.take().unwrap())
        .lines()
        .map_while(Result::ok);
    assert!(started.any(|line| line.contains("listening on http://")));
    let mut socket = std::net::TcpStream::connect(&addr).unwrap();
    let query = encode("SELECT * { ?s ?p ?o }");
    write!(
        socket,
        "GET /sparql?query={query} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let records = lines(&server.1);
    assert!(
        records
            .iter()
            .any(|r| r["event"] == "graph_reads" && r["default_graph"] == true),
        "{records:?}"
    );
}
