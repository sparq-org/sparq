//! End-to-end tests for the double-opt-in `GET /complete` endpoint.
#![cfg(feature = "complete")]

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use tokio::net::TcpListener;

const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";

const DATA: &str = r#"
    @prefix ex: <http://ex/> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    ex:alice rdfs:label "Alice" ; ex:knows ex:bob .
    ex:bob rdfs:label "Robert" .
"#;

async fn spawn_with(complete_on: bool, config: ServerConfig) -> String {
    let graph = Graph::load_str(DATA, "turtle").unwrap();
    let config = ServerConfig {
        complete: complete_on,
        ..config
    };
    let app = router(AppState::with_config(graph, config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn spawn(complete_on: bool) -> String {
    spawn_with(complete_on, ServerConfig::default()).await
}

async fn get(base: &str, params: &[(&str, &str)]) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{base}/complete"))
        .query(params)
        .send()
        .await
        .unwrap()
}

async fn rows(base: &str, params: &[(&str, &str)]) -> Value {
    let response = get(base, params).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "application/json; charset=utf-8"
    );
    response.json().await.unwrap()
}

async fn iris(base: &str, params: &[(&str, &str)]) -> Vec<String> {
    let rows = rows(base, params).await;
    (rows.as_array().unwrap().iter())
        .map(|row| row["iri"].as_str().unwrap().to_owned())
        .collect()
}

async fn update(base: &str, update: &str) {
    let response = reqwest::Client::new()
        .post(format!("{base}/sparql"))
        .header("content-type", "application/sparql-update")
        .body(update.to_owned())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
}

#[tokio::test]
async fn complete_404_when_runtime_flag_is_off() {
    let base = spawn(false).await;
    assert_eq!(get(&base, &[("q", "al")]).await.status(), 404);
}

#[tokio::test]
async fn prefix_returns_exact_local_name_and_label_candidates() {
    let base = spawn(true).await;
    assert_eq!(
        rows(&base, &[("q", "al")]).await,
        json!([
            {
                "iri": "http://ex/alice",
                "key": "alice",
                "kind": "localName",
                "label": "Alice",
                "score": 0.0,
                "edits": 0
            },
            {
                "iri": "http://ex/alice",
                "key": "alice",
                "kind": "label",
                "label": "Alice",
                "score": 0.0,
                "edits": 0
            }
        ])
    );
}

#[tokio::test]
async fn optional_parameters_change_the_answer() {
    let base = spawn(true).await;
    update(
        &base,
        &format!(
            "INSERT DATA {{ <http://ex/x1> <{RDFS_LABEL}> \"Gift\"@de . \
             <http://ex/x2> <{RDFS_LABEL}> \"Gift\"@en-GB }}"
        ),
    )
    .await;
    assert_eq!(
        rows(&base, &[("q", "gift"), ("lang", "fr, en")]).await,
        json!([{
            "iri": "http://ex/x2",
            "key": "gift",
            "kind": "label",
            "label": "Gift",
            "lang": "en-gb",
            "score": 0.0,
            "edits": 0
        }])
    );
    assert_eq!(
        iris(&base, &[("q", "gift"), ("limit", "1")]).await,
        ["http://ex/x1"]
    );
    assert_eq!(iris(&base, &[("q", "alcie")]).await, [""; 0]);
    let typo = [("q", "alxce"), ("fuzzy", "1"), ("distinct", "true")];
    assert_eq!(iris(&base, &typo).await, ["http://ex/alice"]);
    assert_eq!(rows(&base, &typo).await[0]["edits"], 1);
}

#[tokio::test]
async fn a_named_graph_is_completed_by_itself() {
    let base = spawn(true).await;
    update(
        &base,
        &format!(
            "INSERT DATA {{ GRAPH <http://ex/g> {{ <http://ex/alfred> <{RDFS_LABEL}> \"Fred\" }} \
             GRAPH <http://ex/h> {{ <http://ex/alma> <{RDFS_LABEL}> \"Alma\" }} }}"
        ),
    )
    .await;
    let distinct = ("distinct", "true");
    for (graph, expected) in [
        ("http://ex/g", vec!["http://ex/alfred"]),
        ("http://ex/h", vec!["http://ex/alma"]),
        ("http://ex/missing", vec![]),
    ] {
        let params = [("q", "al"), ("graph", graph), distinct];
        assert_eq!(iris(&base, &params).await, expected, "{graph}");
    }
    assert_eq!(
        iris(&base, &[("q", "al"), distinct]).await,
        ["http://ex/alice"]
    );
    let label = rows(&base, &[("q", "fred"), ("graph", "http://ex/g")]).await;
    assert_eq!(label[0]["label"], "Fred");

    update(&base, "DELETE WHERE { GRAPH <http://ex/g> { ?s ?p ?o } }").await;
    assert_eq!(
        iris(&base, &[("q", "al"), ("graph", "http://ex/g")]).await,
        [""; 0]
    );
}

#[tokio::test]
async fn answers_follow_updates_including_deletions() {
    let base = spawn(true).await;
    // Fill the cache first, so that a stale one would show.
    assert_eq!(iris(&base, &[("q", "zel")]).await, [""; 0]);
    update(
        &base,
        &format!("INSERT DATA {{ <http://ex/new-entity> <{RDFS_LABEL}> \"Zelda\" }}"),
    )
    .await;
    assert_eq!(iris(&base, &[("q", "zel")]).await, ["http://ex/new-entity"]);

    update(&base, "DELETE WHERE { <http://ex/new-entity> ?p ?o }").await;
    assert_eq!(iris(&base, &[("q", "zel")]).await, [""; 0]);
    assert_eq!(iris(&base, &[("q", "new-ent")]).await, [""; 0]);
}

#[tokio::test]
async fn without_a_graph_only_the_default_graph_is_covered() {
    let base = spawn(true).await;
    update(
        &base,
        "INSERT DATA { GRAPH <http://ex/private-graph> { <http://ex/private-s> <http://ex/private-p> 1 } }",
    )
    .await;
    assert_eq!(iris(&base, &[("q", "private")]).await, [""; 0]);
}

#[tokio::test]
async fn malformed_parameters_are_400() {
    let base = spawn(true).await;
    let long = "x".repeat(1025);
    let ranges = ["en"; 17].join(",");
    for (params, message) in [
        (&[][..], "missing 'q' parameter"),
        (&[("q", long.as_str())], "completion text too long"),
        (&[("q", "a"), ("limit", "-1")], "malformed completion limit"),
        (
            &[("q", "a"), ("lang", ranges.as_str())],
            "too many language ranges",
        ),
        (
            &[("q", "a"), ("fuzzy", "3")],
            "malformed 'fuzzy' parameter: expected 0, 1 or 2",
        ),
        (
            &[("q", "a"), ("distinct", "maybe")],
            "malformed 'distinct' parameter: expected true or false",
        ),
        (
            &[("q", "a"), ("graph", "")],
            "malformed 'graph' parameter: expected an IRI",
        ),
    ] {
        let response = get(&base, params).await;
        assert_eq!(response.status(), 400, "{message}");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body, json!({ "error": message }));
    }
    let allowed = ["en"; 16].join(",");
    let response = get(&base, &[("q", "a"), ("lang", allowed.as_str())]).await;
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn a_gated_read_needs_the_token() {
    let base = spawn_with(
        true,
        ServerConfig {
            auth_token: Some("secret".into()),
            auth_token_read: true,
            ..ServerConfig::default()
        },
    )
    .await;
    assert_eq!(get(&base, &[("q", "al")]).await.status(), 401);
    let response = reqwest::Client::new()
        .get(format!("{base}/complete?q=al"))
        .bearer_auth("secret")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

/// Completion cannot tell users apart, so it must not answer where graphs are per user.
#[cfg(feature = "solid-authz")]
#[tokio::test]
async fn refused_where_permissions_are_per_user() {
    let config = ServerConfig {
        solid_authz: true,
        ..ServerConfig::default()
    };
    let base = spawn_with(true, config).await;
    let response = get(&base, &[("q", "al")]).await;
    assert_eq!(response.status(), 403);
    assert!(!response.text().await.unwrap().contains("alice"));
}

/// Links into `hub` make it the top-ranked entity, although it sorts last by name.
#[cfg(feature = "complete-rank")]
#[tokio::test]
async fn pagerank_orders_candidates_when_enabled() {
    let links = "INSERT DATA { <http://ex/n-a> <http://ex/p> <http://ex/n-hub> .
        <http://ex/n-b> <http://ex/p> <http://ex/n-hub> . <http://ex/n-c> <http://ex/p> <http://ex/n-hub> }";
    let base = spawn(true).await;
    update(&base, links).await;
    let plain = [("q", "n-"), ("limit", "2")];
    let ranked = [("q", "n-"), ("limit", "2"), ("rank", "importance")];
    for (query, expected, scored) in [
        (&ranked[..], ["http://ex/n-hub", "http://ex/n-a"], true),
        (&plain[..], ["http://ex/n-a", "http://ex/n-b"], false),
    ] {
        assert_eq!(iris(&base, query).await, expected);
        let score = rows(&base, query).await[0]["score"].as_f64().unwrap();
        assert_eq!(score > 0.0, scored);
    }
}

/// A restore starts again at generation zero, which the cached index also describes.
#[cfg(feature = "backup")]
#[tokio::test]
async fn a_restored_dataset_replaces_the_cached_index() {
    let source = spawn(true).await;
    update(&source, "DELETE WHERE { ?s ?p ?o }").await;
    update(
        &source,
        "INSERT DATA { <http://ex/s> <http://ex/p> <http://ex/restored> }",
    )
    .await;
    let base = spawn(true).await;
    assert_eq!(
        iris(&base, &[("q", "ali"), ("distinct", "1")]).await,
        ["http://ex/alice"]
    );

    let client = reqwest::Client::new();
    let backup = client
        .post(format!("{source}/admin/backup"))
        .send()
        .await
        .unwrap();
    assert_eq!(backup.status(), 200);
    let restored = client
        .post(format!("{base}/admin/restore"))
        .body(backup.bytes().await.unwrap())
        .send()
        .await
        .unwrap();
    assert!(restored.status().is_success());
    assert_eq!(iris(&base, &[("q", "ali")]).await, [""; 0]);
    assert_eq!(
        iris(&base, &[("q", "restored")]).await,
        ["http://ex/restored"]
    );
}

#[tokio::test]
async fn labelled_blank_nodes_are_not_offered_as_iris() {
    let base = spawn(true).await;
    update(
        &base,
        &format!(
            r#"INSERT DATA {{ [] <{RDFS_LABEL}> "Zed A" . <http://ex/z> <{RDFS_LABEL}> "Zed B" }}"#
        ),
    )
    .await;
    let rows = rows(&base, &[("q", "zed"), ("limit", "1")]).await;
    // The blank node sorts first and must not use up the limit.
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["iri"], "http://ex/z");
}

#[tokio::test]
async fn unsupported_rank_is_400() {
    let base = spawn(true).await;
    assert_eq!(
        get(&base, &[("q", "al"), ("rank", "random")])
            .await
            .status(),
        400
    );
    #[cfg(not(feature = "complete-rank"))]
    assert_eq!(
        get(&base, &[("q", "al"), ("rank", "importance")])
            .await
            .status(),
        400
    );
}

#[cfg(feature = "complete-rank")]
#[tokio::test]
async fn importance_rank_orders_candidates_and_follows_updates() {
    let base = spawn(true).await;
    let ranked = [("q", "team-"), ("rank", "importance")];
    let order = |rows: Value| -> Vec<String> {
        rows.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "localName")
            .map(|row| row["iri"].as_str().unwrap().to_string())
            .collect()
    };
    update(
        &base,
        "PREFIX ex: <http://ex/> INSERT DATA { ex:x ex:p ex:team-b . ex:y ex:p ex:team-b , ex:team-a }",
    )
    .await;
    // Warm the cache unranked first: ranking must not depend on the entry being cold.
    let plain = rows(&base, &[("q", "team-")]).await;
    assert_eq!(order(plain), ["http://ex/team-a", "http://ex/team-b"]);
    let first = rows(&base, &ranked).await;
    assert!(first[0]["score"].as_f64().unwrap() > first[1]["score"].as_f64().unwrap());
    assert_eq!(order(first), ["http://ex/team-b", "http://ex/team-a"]);

    update(
        &base,
        "PREFIX ex: <http://ex/> INSERT DATA { ex:u ex:p ex:team-a . ex:v ex:p ex:team-a . ex:w ex:p ex:team-a }",
    )
    .await;
    assert_eq!(
        order(rows(&base, &ranked).await),
        ["http://ex/team-a", "http://ex/team-b"]
    );
}
