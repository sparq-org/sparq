//! `V("phrase")` in `POST /terse/transpile`: labels, the vectors that a client sends, and what the
//! server refuses.
#![cfg(feature = "terse-vectors")]

use std::path::{Path, PathBuf};

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use oxrdf::{NamedNode, Term};
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use sparq_vectors::store::VectorStore;
use tower::ServiceExt;

const DATA: &str = r#"
    @prefix ex: <http://example.org/> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    ex:cat rdfs:label "Cat" . ex:dog rdfs:label "Dog" .
    ex:planet rdfs:label "Mercury" . ex:metal rdfs:label "mercury" .
    ex:post ex:about ex:cat , ex:metal .
"#;

fn data() -> Graph {
    Graph::load_str(DATA, "turtle").unwrap()
}

fn server(config: ServerConfig) -> AppState {
    let config = ServerConfig {
        terse: true,
        ..config
    };
    AppState::try_with_config(data(), config).unwrap()
}

async fn send(state: &AppState, content_type: &str, body: String) -> (StatusCode, Value) {
    let request = Request::post("/terse/transpile")
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

fn query(phrase: &str) -> String {
    format!("SELECT ?s WHERE {{ ?s <http://example.org/about> V(\"{phrase}\") }}")
}

async fn text(state: &AppState, phrase: &str) -> (StatusCode, Value) {
    send(state, "text/plain", query(phrase)).await
}

async fn with_vector(state: &AppState, phrase: &str, vector: Value) -> (StatusCode, Value) {
    let body = json!({ "query": query(phrase), "vectors": { phrase: vector } });
    send(state, "application/json; charset=utf-8", body.to_string()).await
}

/// A stored database and the vectors of two of its entities, both removed on drop.
struct Stored(PathBuf);

impl Stored {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-terse-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stored = Stored(dir);
        let graph = Graph::open_or_create(&stored.db(), &data()).unwrap();
        let mut store = VectorStore::create(stored.vectors(), 2)
            .unwrap()
            .with_fingerprint(&graph);
        for (name, vector) in [("cat", [1.0, 0.1]), ("dog", [0.1, 1.0])] {
            let term = NamedNode::new(format!("http://example.org/{name}")).unwrap();
            let id = graph.id_of(&Term::from(term)).unwrap();
            store.put(id, &vector).unwrap();
        }
        store.finalize().unwrap();
        stored
    }

    fn db(&self) -> PathBuf {
        self.0.join("db")
    }

    fn vectors(&self) -> PathBuf {
        self.0.join("terms.spqv")
    }

    fn config(&self) -> ServerConfig {
        ServerConfig {
            persist_dir: Some(self.db()),
            terse_vectors: Some(self.vectors()),
            ..ServerConfig::default()
        }
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn message(body: &Value) -> &str {
    body["error"].as_str().unwrap()
}

#[tokio::test]
async fn a_label_becomes_its_entity() {
    let state = server(ServerConfig::default());
    for sent in [
        text(&state, "cat").await,
        send(
            &state,
            "application/json",
            json!({ "query": query("cat") }).to_string(),
        )
        .await,
    ] {
        let (status, body) = sent;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["canonical_sparql"],
            "SELECT ?s WHERE { ?s <http://example.org/about> <http://example.org/cat> }"
        );
        assert_eq!(
            body["resolutions"],
            json!([{
                "phrase": "cat", "iri": "http://example.org/cat", "score": 1.0,
                "runnerUp": null, "runnerUpScore": null, "confidence": 1.0, "method": "lexical"
            }])
        );
    }
}

#[tokio::test]
async fn a_shared_label_names_both_entities() {
    let (status, body) = text(&server(ServerConfig::default()), "Mercury").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["phrase"], "Mercury");
    let mut iris: Vec<_> = (body["candidates"].as_array().unwrap().iter())
        .map(|candidate| candidate["iri"].as_str().unwrap())
        .collect();
    iris.sort_unstable();
    assert_eq!(
        iris,
        ["http://example.org/metal", "http://example.org/planet"]
    );
    assert!(message(&body).contains("ambiguous"), "{body}");
}

#[tokio::test]
async fn a_write_changes_the_labels_and_retires_the_vectors() {
    let stored = Stored::new("write");
    let state = server(stored.config());
    let kitten = json!([0.9, 0.2]);
    for _ in 0..2 {
        let (status, body) = with_vector(&state, "kitten", kitten.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["resolutions"][0]["iri"], "http://example.org/cat");
        assert_eq!(body["resolutions"][0]["method"], "vector");
        assert_eq!(body["resolutions"][0]["runnerUp"], "http://example.org/dog");
    }
    // A label comes first, whatever the vector says.
    let (_, body) = with_vector(&state, "dog", kitten.clone()).await;
    assert_eq!(body["resolutions"][0]["iri"], "http://example.org/dog");

    let label = "<http://www.w3.org/2000/01/rdf-schema#label>";
    let insert = format!("INSERT DATA {{ <http://example.org/new> {label} \"Zebra\" }}");
    let request = Request::post("/sparql")
        .header("content-type", "application/sparql-update")
        .body(Body::from(insert))
        .unwrap();
    let written = router(state.clone()).oneshot(request).await.unwrap();
    assert!(written.status().is_success());

    let (_, body) = text(&state, "zebra").await;
    assert_eq!(body["resolutions"][0]["iri"], "http://example.org/new");
    let (status, body) = with_vector(&state, "kitten", kitten).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!message(&body).contains("terms.spqv"), "{body}");
}

#[tokio::test]
async fn unusable_vectors_are_refused() {
    let stored = Stored::new("vectors");
    let state = server(stored.config());
    let missing = text(&state, "kitten").await;
    assert_eq!(missing.0, StatusCode::BAD_REQUEST);
    assert!(
        message(&missing.1).contains("without a vector"),
        "{missing:?}"
    );
    for vector in [
        json!([1.0]),
        json!([1.0, 0.0, 0.0]),
        json!([0.0, 0.0]),
        json!([1e30, 1e30]),
        json!([1e300, 1.0]),
        json!(["1", 2]),
        json!([0.5, 0.5]),
    ] {
        let (status, body) = with_vector(&state, "kitten", vector.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{vector}: {body}");
    }

    let (status, body) =
        with_vector(&server(ServerConfig::default()), "kitten", json!([1, 0])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message(&body).contains("no vector store"), "{body}");
}

#[tokio::test]
async fn requests_have_limits() {
    let state = server(ServerConfig {
        max_body_bytes: 4 << 20,
        ..ServerConfig::default()
    });
    let phrases = |n: usize| {
        let triples = "?s ?p V(\"cat\") . ".repeat(n);
        format!("ASK {{ {triples} }}")
    };
    let cat = json!({ "query": query("cat") });
    let extra = |name: &str, value: Value| {
        let mut body = cat.clone();
        body[name] = value;
        body.to_string()
    };
    for (content_type, body, expected) in [
        ("text/plain", phrases(8), StatusCode::OK),
        ("text/plain", phrases(9), StatusCode::BAD_REQUEST),
        ("application/json", cat.to_string(), StatusCode::OK),
        ("Application/JSON", cat.to_string(), StatusCode::OK),
        ("text/plain", cat.to_string(), StatusCode::BAD_REQUEST),
        ("application/json", query("cat"), StatusCode::BAD_REQUEST),
        ("application/json", "{}".into(), StatusCode::BAD_REQUEST),
        (
            "application/json",
            extra("vector", json!({})),
            StatusCode::BAD_REQUEST,
        ),
        (
            "application/json",
            extra("vectors", json!({ "dog": [1] })),
            StatusCode::BAD_REQUEST,
        ),
        (
            "application/json",
            cat.to_string() + &" ".repeat(1 << 20),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = send(&state, content_type, body.clone()).await;
        let start: String = body.chars().take(80).collect();
        assert_eq!(status, expected, "{content_type}: {start}: {answer}");
    }
    for (length, refused) in [(256, false), (257, true)] {
        let (_, answer) = text(&state, &"x".repeat(length)).await;
        assert_eq!(message(&answer).contains("256 bytes"), refused, "{answer}");
    }
}

#[test]
fn vectors_need_the_stored_database_they_belong_to() {
    let stored = Stored::new("start");
    let start = |config: ServerConfig| {
        AppState::try_with_config(data(), config)
            .map(|_| ())
            .unwrap_err()
    };
    let config = ServerConfig {
        terse: true,
        ..stored.config()
    };
    let with_dir = |dir: Option<&Path>| ServerConfig {
        persist_dir: dir.map(Path::to_owned),
        ..config.clone()
    };
    // The ids of a graph that was parsed, or stored just now, are not those of the vectors.
    let fresh = stored.0.join("fresh");
    for config in [
        with_dir(None),
        with_dir(Some(&fresh)),
        ServerConfig {
            terse: false,
            ..config.clone()
        },
    ] {
        assert!(start(config).contains("--persist"));
    }
    assert!(!fresh.exists());
    let missing = ServerConfig {
        terse_vectors: Some(stored.0.join("missing.spqv")),
        ..config.clone()
    };
    assert!(start(missing).contains("cannot open"));
    #[cfg(feature = "backup")]
    {
        let restored = ServerConfig {
            restore: Some(stored.0.join("backup")),
            ..config
        };
        assert!(start(restored).contains("--restore"));
    }
}

#[cfg(feature = "backup")]
#[tokio::test]
async fn a_restore_drops_the_vectors() {
    let stored = Stored::new("restore");
    let state = server(stored.config());
    let kitten = json!([0.9, 0.2]);
    assert_eq!(
        with_vector(&state, "kitten", kitten.clone()).await.0,
        StatusCode::OK
    );
    let mut backup = Vec::new();
    state.export_backup(&mut backup).unwrap();
    state.restore_from(backup.as_slice(), true).unwrap();
    let (status, body) = with_vector(&state, "kitten", kitten).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message(&body).contains("no vector store"), "{body}");
    assert_eq!(text(&state, "cat").await.0, StatusCode::OK);
}

#[cfg(feature = "solid-authz")]
#[tokio::test]
async fn per_user_permissions_refuse_phrases() {
    let state = server(ServerConfig {
        solid_authz: true,
        ..ServerConfig::default()
    });
    assert_eq!(text(&state, "cat").await.0, StatusCode::FORBIDDEN);
    let keyword = send(&state, "text/plain", "ASK { ?s K:type ?o }".into()).await;
    assert_eq!(keyword.0, StatusCode::OK);
}
