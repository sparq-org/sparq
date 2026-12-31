//! Access rules (`--access`): keys, roles and the graphs that a role reaches, over HTTP.
#![cfg(feature = "access")]

use std::sync::Arc;

use reqwest::{Method, RequestBuilder, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_core::Graph;
use sparq_server::access::AccessRules;
use sparq_server::{router, AppState, AuthPosture, ServerConfig};

const DATA: &str = r#"
<http://ex/a> <http://ex/p> "default" .
<http://ex/a> <http://ex/p> "open" <http://ex/open> .
<http://ex/a> <http://ex/knows> <http://ex/b> <http://ex/open> .
<http://ex/a> <http://ex/p> "own" <http://ex/own> .
<http://ex/a> <http://ex/p> "secret" <http://ex/secret> .
<http://ex/b> <http://ex/knows> <http://ex/c> <http://ex/secret> .
"#;

/// The graphs of [`DATA`] that `limited` reads.
const VISIBLE: &str = r#"
<http://ex/a> <http://ex/p> "open" <http://ex/open> .
<http://ex/a> <http://ex/knows> <http://ex/b> <http://ex/open> .
<http://ex/a> <http://ex/p> "own" <http://ex/own> .
"#;

/// The key of the caller called `name`.
fn key(name: &str) -> String {
    format!("sparq_{name:0>40}")
}

fn hash(key: &str) -> String {
    Sha256::digest(key)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn entry(name: &str, roles: &[&str]) -> Value {
    json!({"name": name, "sha256": hash(&key(name)), "roles": roles})
}

fn rules_with(everyone: &[&str]) -> Value {
    json!({
        "roles": [
            {"name": "reader", "may": "read"},
            {"name": "writer", "may": "write"},
            {"name": "admin", "may": "admin"},
            {"name": "sees-open", "may": "read", "graphs": ["http://ex/open"]},
            {"name": "keeps-own", "may": "write", "graphs": ["http://ex/own"]},
            {"name": "keeps-default", "may": "write", "graphs": ["default"]},
        ],
        "everyone": everyone,
        "keys": [
            entry("reader", &["reader"]),
            entry("writer", &["writer"]),
            entry("admin", &["admin"]),
            entry("limited", &["sees-open", "keeps-own"]),
            entry("mixed", &["reader", "keeps-own"]),
            entry("default-only", &["keeps-default"]),
            entry("nobody", &[]),
        ],
    })
}

fn load(rules: &Value) -> Result<AccessRules, String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("access.json");
    std::fs::write(&file, rules.to_string()).unwrap();
    AccessRules::load(&file)
}

fn config(rules: &Value) -> ServerConfig {
    ServerConfig {
        access: Some(Arc::new(load(rules).unwrap())),
        ..ServerConfig::default()
    }
}

struct Server {
    base: String,
    http: reqwest::Client,
}

impl Server {
    async fn start(data: &str, config: ServerConfig) -> Self {
        let graph = Graph::load_dataset(data, "nquads").unwrap();
        Self::serve(AppState::with_config(graph, config)).await
    }

    async fn serve(state: AppState) -> Self {
        let app = router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        Self { base, http }
    }

    /// A request of the caller called `who`, or of nobody for an empty name.
    fn request(&self, who: &str, method: &str, path: &str) -> RequestBuilder {
        let method = Method::from_bytes(method.as_bytes()).unwrap();
        let request = self.http.request(method, format!("{}{path}", self.base));
        match who {
            "" => request,
            who => request.bearer_auth(key(who)),
        }
    }

    async fn status(&self, who: &str, method: &str, path: &str) -> StatusCode {
        self.request(who, method, path)
            .send()
            .await
            .unwrap()
            .status()
    }

    async fn update(&self, who: &str, update: &str) -> StatusCode {
        let request = self.request(who, "POST", "/sparql");
        let request = request.header("content-type", "application/sparql-update");
        request
            .body(update.to_string())
            .send()
            .await
            .unwrap()
            .status()
    }

    /// The sorted lines of the answer in `accept`, or its status.
    async fn answer(&self, who: &str, query: &str, accept: &str) -> Vec<String> {
        let request = self
            .request(who, "GET", "/sparql")
            .query(&[("query", query)]);
        let response = request.header("accept", accept).send().await.unwrap();
        if response.status() != 200 {
            return vec![response.status().to_string()];
        }
        let body = response.text().await.unwrap();
        let mut lines: Vec<String> = match serde_json::from_str::<Value>(&body) {
            Ok(json) if json["results"]["bindings"].is_array() => {
                let rows = json["results"]["bindings"].as_array().unwrap();
                rows.iter().map(Value::to_string).collect()
            }
            _ => body.lines().map(str::to_string).collect(),
        };
        lines.sort();
        lines
    }

    /// Every quad of the store, as an administrator sees it.
    async fn quads(&self) -> Vec<String> {
        let query = "SELECT * { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
        self.answer("admin", query, "text/csv").await
    }
}

const SELECT: &str = "/sparql?query=SELECT%20*%20%7B%3Fs%20%3Fp%20%3Fo%7D";

#[tokio::test]
async fn a_credential_is_needed_and_checked() {
    let mut rules = rules_with(&[]);
    let short = "a-short-key";
    let keys = rules["keys"].as_array_mut().unwrap();
    keys.push(json!({"name": "short", "sha256": hash(short), "roles": ["reader"]}));
    for (name, day) in [("old", "2020-02-29"), ("fresh", "2999-12-31")] {
        let mut key = entry(name, &["reader"]);
        key["expires"] = json!(day);
        keys.push(key);
    }
    let server = Server::start(DATA, config(&rules)).await;

    assert_eq!(server.status("", "GET", "/health").await, 200);
    for (who, status) in [
        ("", 401),
        ("reader", 200),
        ("unknown", 401),
        ("old", 401),
        ("fresh", 200),
    ] {
        assert_eq!(server.status(who, "GET", SELECT).await, status, "{who:?}");
    }
    let refused = server.request("", "GET", SELECT).send().await.unwrap();
    assert_eq!(refused.headers()["www-authenticate"], "Bearer");
    assert_eq!(refused.headers()["cache-control"], "no-store");
    let answer = server
        .request("reader", "GET", SELECT)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.headers()["vary"], "Authorization");

    let get = || server.request("", "GET", SELECT);
    let good = format!("Bearer {}", key("reader"));
    let cases = [
        ("a short key", get().bearer_auth(short)),
        (
            "another scheme",
            get().basic_auth("reader", Some(key("reader"))),
        ),
        (
            "two headers",
            get()
                .header("authorization", &good)
                .header("authorization", "Bearer x"),
        ),
        // Only a WebSocket handshake may carry the key like this.
        (
            "a subprotocol",
            get().header(
                "sec-websocket-protocol",
                format!("bearer.{}", key("reader")),
            ),
        ),
    ];
    for (what, request) in cases {
        assert_eq!(request.send().await.unwrap().status(), 401, "{what}");
    }
    assert_eq!(
        get()
            .header("authorization", &good)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
}

#[tokio::test]
async fn a_refused_credential_does_not_count_as_none() {
    let server = Server::start(DATA, config(&rules_with(&["reader"]))).await;
    for (who, status) in [("", 200), ("nobody", 200), ("unknown", 401)] {
        assert_eq!(server.status(who, "GET", SELECT).await, status, "{who:?}");
    }
    // Whoever signs in keeps what everyone may do, so a key for one graph still reads all.
    assert_eq!(
        server
            .answer("limited", "SELECT * { ?s ?p ?o }", "text/csv")
            .await
            .len(),
        2
    );
}

#[tokio::test]
async fn a_role_reads_writes_or_administers() {
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let insert = "INSERT DATA { <http://ex/n> <http://ex/p> 1 }";
    for (who, read, write, admin) in [
        ("", 401, 401, 401),
        ("nobody", 403, 403, 403),
        ("reader", 200, 403, 403),
        ("writer", 200, 204, 403),
        // Compaction needs a store on disk.
        ("admin", 200, 204, 409),
    ] {
        assert_eq!(
            server.status(who, "GET", SELECT).await,
            read,
            "{who:?} reads"
        );
        assert_eq!(
            server.status(who, "GET", "/metrics").await,
            read,
            "{who:?} reads metrics"
        );
        assert_eq!(server.update(who, insert).await, write, "{who:?} writes");
        let compact = server.status(who, "POST", "/admin/compact").await;
        assert_eq!(compact, admin, "{who:?} administers");
    }
    let refused = server
        .request("reader", "PUT", "/sparql/graph?default")
        .body("");
    let refused = refused.send().await.unwrap();
    assert_eq!(refused.status(), 403);
    let challenge = &refused.headers()["www-authenticate"];
    assert_eq!(challenge, "Bearer error=\"insufficient_scope\"");
}

/// What a caller sees is what a server with only the caller's graphs answers.
#[tokio::test]
async fn other_graphs_look_absent_to_a_query() {
    let full = Server::start(DATA, config(&rules_with(&[]))).await;
    let part = Server::start(VISIBLE, config(&rules_with(&[]))).await;
    let selects = [
        "SELECT * { ?s ?p ?o }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } }",
        "SELECT ?g { GRAPH ?g { } }",
        "SELECT DISTINCT ?g { GRAPH ?g { ?s ?p ?o } }",
        "SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } }",
        "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }",
        "SELECT * { GRAPH <http://ex/secret> { ?s ?p ?o } }",
        "SELECT * { GRAPH <http://ex/open> { ?s ?p ?o } }",
        "SELECT * { GRAPH ?g { <http://ex/a> <http://ex/knows>+ ?o } }",
        "SELECT * FROM <http://ex/secret> { ?s ?p ?o }",
        "SELECT * FROM <http://ex/open> FROM <http://ex/secret> { ?s ?p ?o }",
        "SELECT * FROM <http://ex/open> FROM <http://ex/secret> { <http://ex/a> <http://ex/knows>+ ?o }",
        "SELECT * FROM NAMED <http://ex/secret> { GRAPH ?g { ?s ?p ?o } }",
        "SELECT * FROM NAMED <http://ex/own> FROM NAMED <http://ex/secret> { GRAPH ?g { ?s ?p ?o } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER EXISTS { GRAPH <http://ex/secret> { ?s ?p ?x } } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } MINUS { GRAPH ?h { ?s ?p ?o } FILTER(?h != ?g) } }",
        "SELECT * { GRAPH ?g { ?s ?p ?o } OPTIONAL { ?s ?p ?d } }",
        "SELECT ?o { GRAPH ?g { ?s ?p ?o } } ORDER BY ?o LIMIT 9",
    ];
    for query in selects {
        for accept in [
            "application/sparql-results+json",
            "text/csv",
            "application/sparql-results+xml",
        ] {
            let got = full.answer("limited", query, accept).await;
            assert_eq!(
                got,
                part.answer("reader", query, accept).await,
                "{query} as {accept}"
            );
        }
    }
    let graphs = [
        "CONSTRUCT { ?s ?p ?o } { GRAPH ?g { ?s ?p ?o } }",
        "CONSTRUCT { ?s ?p ?o } { ?s ?p ?o }",
        "CONSTRUCT FROM <http://ex/secret> { ?s ?p ?o } WHERE { ?s ?p ?o }",
        "DESCRIBE <http://ex/a>",
        "DESCRIBE <http://ex/b>",
        "DESCRIBE ?s { GRAPH ?g { ?s ?p ?o } }",
        "DESCRIBE <http://ex/b> FROM <http://ex/secret>",
    ];
    for query in graphs {
        let got = full.answer("limited", query, "application/n-triples").await;
        assert_eq!(
            got,
            part.answer("reader", query, "application/n-triples").await,
            "{query}"
        );
    }
    let asks = [
        "ASK { <http://ex/a> <http://ex/p> \"default\" }",
        "ASK { ?s ?p ?o }",
        "ASK { <http://ex/b> <http://ex/knows> <http://ex/c> }",
        "ASK { GRAPH <http://ex/secret> { <http://ex/b> <http://ex/knows> <http://ex/c> } }",
        "ASK { GRAPH <http://ex/open> { <http://ex/a> <http://ex/knows> <http://ex/b> } }",
        "ASK FROM <http://ex/secret> { <http://ex/b> <http://ex/knows> <http://ex/c> }",
    ];
    for query in asks {
        let got = full
            .answer("limited", query, "application/sparql-results+json")
            .await;
        let want = part
            .answer("reader", query, "application/sparql-results+json")
            .await;
        assert_eq!(got, want, "{query}");
    }
    // Without these the comparisons could agree on nothing.
    let all = "SELECT * { GRAPH ?g { ?s ?p ?o } }";
    assert_eq!(full.answer("limited", all, "text/csv").await.len(), 4);
    assert_eq!(full.answer("reader", all, "text/csv").await.len(), 6);
    let default = "SELECT * { ?s ?p ?o }";
    assert_eq!(full.answer("limited", default, "text/csv").await.len(), 1);
    assert_eq!(
        full.answer("default-only", default, "text/csv").await.len(),
        2
    );
    assert_eq!(full.answer("default-only", all, "text/csv").await.len(), 1);
}

#[tokio::test]
async fn the_protocol_cannot_widen_the_dataset() {
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let query = "SELECT ?o { ?s <http://ex/p> ?o }";
    let secret = ("default-graph-uri", "http://ex/secret");
    let open = ("default-graph-uri", "http://ex/open");
    let get = server
        .request("limited", "GET", "/sparql")
        .query(&[("query", query), secret, open]);
    let form = server
        .request("limited", "POST", "/sparql")
        .form(&[("query", query), secret, open]);
    let direct = server
        .request("limited", "POST", "/sparql")
        .query(&[secret, open])
        .header("content-type", "application/sparql-query")
        .body(query);
    for request in [get, form, direct] {
        let body = request
            .header("accept", "text/csv")
            .send()
            .await
            .unwrap()
            .text()
            .await;
        assert_eq!(body.unwrap(), "o\r\nopen\r\n");
    }
}

/// A plan counts rows of the whole store, and the other routes work on it.
#[tokio::test]
async fn routes_for_the_whole_store_need_every_graph() {
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let plan = format!("{SELECT}&explain=plan");
    let subscribe = "/subscriptions/sse?query=SELECT%20*%20%7B%3Fs%20%3Fp%20%3Fo%7D";
    for path in [plan.as_str(), "/metrics", subscribe] {
        assert_eq!(server.status("limited", "GET", path).await, 403, "{path}");
        assert_eq!(server.status("reader", "GET", path).await, 200, "{path}");
        assert_eq!(server.status("", "GET", path).await, 401, "{path}");
    }
    let analyze = format!("{SELECT}&explain=analyze");
    for path in [&plan, &analyze] {
        let refused = server.request("limited", "GET", path).send().await.unwrap();
        assert_eq!(refused.status(), 403);
        let challenge = &refused.headers()["www-authenticate"];
        assert_eq!(challenge, "Bearer error=\"insufficient_scope\"");
        assert_eq!(refused.headers()["cache-control"], "no-store");
        assert!(refused.text().await.unwrap().contains("every graph"));
    }
    // No route: nothing to protect, and nothing to learn.
    assert_eq!(server.status("", "GET", "/nothing-here").await, 404);
}

/// The description of the service names its graphs.
#[cfg(feature = "federation-descriptors")]
#[tokio::test]
async fn the_service_description_needs_every_graph() {
    let config = ServerConfig {
        federation_descriptors: true,
        ..config(&rules_with(&[]))
    };
    let server = Server::start(DATA, config).await;
    for (who, described, void) in [("reader", 200, 200), ("limited", 400, 403), ("", 401, 401)] {
        assert_eq!(
            server.status(who, "GET", "/sparql").await,
            described,
            "{who:?}"
        );
        assert_eq!(
            server.status(who, "GET", "/.well-known/void").await,
            void,
            "{who:?}"
        );
    }
}

/// A template is there for every caller, so storing one needs the right to write every graph.
#[cfg(feature = "templates")]
#[tokio::test]
async fn templates_need_every_graph() {
    let config = ServerConfig {
        templates: true,
        ..config(&rules_with(&[]))
    };
    let server = Server::start(DATA, config).await;
    let add = json!({"text": "INSERT DATA { GRAPH <http://ex/own> { <http://ex/n> <http://ex/p> 1 } }", "parameters": {}});
    let ask = json!({"text": "ASK { ?s ?p ?o }", "parameters": {}});
    // Who, and what storing a template, listing them, and running a query and an update answer.
    for (who, store, list, query, update) in [
        ("writer", 201, 200, 200, 204),
        ("reader", 403, 200, 200, 403),
        ("mixed", 403, 200, 200, 403),
        ("limited", 403, 403, 403, 403),
        ("", 401, 401, 401, 401),
    ] {
        for (name, template) in [("add", &add), ("ask", &ask)] {
            let put = server
                .request(who, "PUT", &format!("/templates/{name}"))
                .json(template);
            assert_eq!(
                put.send().await.unwrap().status(),
                store,
                "{who:?} stores {name}"
            );
        }
        assert_eq!(
            server.status(who, "GET", "/templates").await,
            list,
            "{who:?} lists"
        );
        for (name, status) in [("ask", query), ("add", update)] {
            let run = server
                .request(who, "POST", &format!("/templates/{name}"))
                .json(&json!({}));
            assert_eq!(
                run.send().await.unwrap().status(),
                status,
                "{who:?} runs {name}"
            );
        }
    }
}

#[tokio::test]
async fn a_websocket_takes_the_key_from_its_subprotocol() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let url = format!("{}/subscriptions", server.base.replace("http", "ws"));
    for (who, connects) in [("reader", true), ("limited", false), ("unknown", false)] {
        let mut request = url.as_str().into_client_request().unwrap();
        let protocol = format!("bearer.{}", key(who));
        request
            .headers_mut()
            .insert("sec-websocket-protocol", protocol.parse().unwrap());
        let connected = tokio_tungstenite::connect_async(request).await.is_ok();
        assert_eq!(connected, connects, "{who}");
    }
    assert!(tokio_tungstenite::connect_async(url).await.is_err());
}

#[tokio::test]
async fn the_graph_store_checks_the_graph() {
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let graph = |name: &str| match name {
        "default" => "/sparql/graph?default".to_string(),
        name => format!("/sparql/graph?graph=http://ex/{name}"),
    };
    let turtle = "<http://ex/n> <http://ex/p> 1 .";
    // Who, the graph, and what reading and writing it answers.
    let cases = [
        ("limited", "open", 200, 403),
        ("limited", "own", 200, 204),
        ("limited", "secret", 403, 403),
        ("limited", "absent", 403, 403),
        ("limited", "default", 403, 403),
        ("mixed", "secret", 200, 403),
        ("mixed", "own", 200, 204),
        ("default-only", "default", 200, 204),
        ("default-only", "open", 403, 403),
        ("nobody", "open", 403, 403),
        ("", "open", 401, 401),
    ];
    for (who, name, read, write) in cases {
        for method in ["GET", "HEAD"] {
            let status = server.status(who, method, &graph(name)).await;
            assert_eq!(status, read, "{who:?} {method} {name}");
        }
        for method in ["POST", "PUT"] {
            let request = server.request(who, method, &graph(name));
            let request = request.header("content-type", "text/turtle").body(turtle);
            let status = request.send().await.unwrap().status();
            assert_eq!(status, write, "{who:?} {method} {name}");
        }
        let patch = server.request(who, "PATCH", &graph(name));
        let patch = patch.header("content-type", "application/sparql-update");
        let patch = patch.body(if name == "default" {
            "INSERT DATA { <http://ex/m> <http://ex/p> 2 }".to_string()
        } else {
            format!(
                "INSERT DATA {{ GRAPH <http://ex/{name}> {{ <http://ex/m> <http://ex/p> 2 }} }}"
            )
        });
        assert_eq!(
            patch.send().await.unwrap().status(),
            write,
            "{who:?} PATCH {name}"
        );
    }
    assert_eq!(
        server.status("limited", "DELETE", &graph("secret")).await,
        403
    );
    assert_eq!(
        server.status("limited", "DELETE", &graph("absent")).await,
        403
    );
    // The server names a new graph, which is in nobody's list.
    let new = server
        .request("limited", "POST", "/sparql/graph")
        .body(turtle);
    assert_eq!(new.send().await.unwrap().status(), 403);
    // The path names a graph too.
    assert_eq!(server.status("limited", "GET", "/graphs/own").await, 403);
    // A patch of the own graph that reaches for another one.
    let patch = server
        .request("limited", "PATCH", &graph("own"))
        .header("content-type", "application/sparql-update")
        .body("INSERT DATA { GRAPH <http://ex/open> { <http://ex/n> <http://ex/p> 1 } }");
    assert_eq!(patch.send().await.unwrap().status(), 403);
    assert_eq!(server.status("limited", "DELETE", &graph("own")).await, 204);
}

const P: &str = "PREFIX : <http://ex/> ";

#[tokio::test]
async fn an_update_changes_only_graphs_in_reach() {
    let refused = [
        "INSERT DATA { :n :p 1 }",
        "INSERT DATA { GRAPH :open { :n :p 1 } }",
        "INSERT DATA { GRAPH :own { :n :p 1 } GRAPH :new { :n :p 1 } }",
        "DELETE DATA { GRAPH :secret { :a :p \"secret\" } }",
        "DELETE WHERE { GRAPH :open { ?s ?p ?o } }",
        "INSERT { GRAPH :secret { ?s ?p ?o } } WHERE { GRAPH :open { ?s ?p ?o } }",
        "INSERT { ?s ?p ?o } WHERE { GRAPH :open { ?s ?p ?o } }",
        "INSERT { GRAPH ?g { :n :p 1 } } WHERE { GRAPH ?g { ?s ?p ?o } }",
        "WITH :open DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }",
        "CLEAR GRAPH :open",
        "CLEAR DEFAULT",
        "CLEAR NAMED",
        "CLEAR ALL",
        "DROP SILENT GRAPH :secret",
        "DROP ALL",
        "CREATE GRAPH :new",
        "CREATE SILENT GRAPH :secret",
        "COPY :own TO :open",
        "MOVE :open TO :own",
        "ADD :own TO DEFAULT",
        "LOAD SILENT <http://ex/doc> INTO GRAPH :open",
        "LOAD SILENT <http://ex/doc>",
        // The first operation is allowed, and must not stay.
        "INSERT DATA { GRAPH :own { :n :p 1 } } ; CLEAR GRAPH :open",
        "INSERT DATA { GRAPH :own { :n :p 1 } } ; DELETE { GRAPH :open { ?s ?p ?o } } WHERE { GRAPH :open { ?s ?p ?o } }",
    ];
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let before = server.quads().await;
    for update in refused {
        let status = server.update("limited", &format!("{P}{update}")).await;
        assert_eq!(status, 403, "{update}");
        assert_eq!(server.quads().await, before, "{update}");
    }
    let form = [("update", "CLEAR ALL")];
    let form = server
        .request("limited", "POST", "/sparql")
        .form(&form)
        .send()
        .await
        .unwrap();
    assert_eq!(form.status(), 403);
    assert_eq!(server.update("limited", "INSERT nonsense").await, 400);
    assert_eq!(server.quads().await, before);
}

/// An update reads, like a query, only the graphs of its caller.
#[tokio::test]
async fn an_update_in_reach_does_what_it_does_without_the_other_graphs() {
    let allowed = [
        "INSERT DATA { GRAPH :own { :n :p 1 } }",
        "DELETE DATA { GRAPH :own { :a :p \"own\" } }",
        "INSERT { GRAPH :own { ?s ?p ?o } } WHERE { GRAPH ?g { ?s ?p ?o } }",
        "INSERT { GRAPH :own { ?s ?p ?o } } WHERE { GRAPH :secret { ?s ?p ?o } }",
        "INSERT { GRAPH :own { ?s ?p ?o } } WHERE { ?s ?p ?o }",
        "INSERT { GRAPH :own { ?s ?p ?o } } USING :secret USING :open WHERE { ?s ?p ?o }",
        "INSERT { GRAPH :own { ?s ?p ?o } } USING NAMED :secret WHERE { GRAPH ?g { ?s ?p ?o } }",
        "WITH :own DELETE { ?s ?p ?o } INSERT { ?s :q ?o } WHERE { ?s ?p ?o }",
        "DELETE WHERE { GRAPH :own { ?s ?p ?o } }",
        "DELETE { GRAPH ?g { ?s ?p ?o } } WHERE { GRAPH ?g { ?s ?p ?o } FILTER(?o = \"secret\") }",
        "CLEAR GRAPH :own",
        "DROP GRAPH :own",
        "COPY :open TO :own",
        "ADD :open TO :own",
        "ADD SILENT :secret TO :own",
    ];
    for update in allowed {
        let update = format!("{P}{update}");
        let full = Server::start(DATA, config(&rules_with(&[]))).await;
        let part = Server::start(VISIBLE, config(&rules_with(&[]))).await;
        assert_eq!(full.update("limited", &update).await, 204, "{update}");
        assert_eq!(part.update("writer", &update).await, 204, "{update}");
        let own = "SELECT * { GRAPH <http://ex/own> { ?s ?p ?o } }";
        let got = full.answer("admin", own, "text/csv").await;
        assert_eq!(got, part.answer("admin", own, "text/csv").await, "{update}");
        for graph in ["open", "secret"] {
            let query = format!("SELECT * {{ GRAPH <http://ex/{graph}> {{ ?s ?p ?o }} }}");
            assert_eq!(
                full.answer("admin", &query, "text/csv").await.len(),
                3,
                "{update}"
            );
        }
    }
}

/// `mixed` reads everything, but still writes only its own graph.
#[tokio::test]
async fn reading_and_writing_have_their_own_graphs() {
    let server = Server::start(DATA, config(&rules_with(&[]))).await;
    let copy = "INSERT { GRAPH :own { ?s ?p ?o } } WHERE { GRAPH :secret { ?s ?p ?o } }";
    assert_eq!(server.update("mixed", &format!("{P}{copy}")).await, 204);
    let own = "SELECT * { GRAPH <http://ex/own> { ?s ?p ?o } }";
    assert_eq!(server.answer("mixed", own, "text/csv").await.len(), 4);
    assert_eq!(
        server
            .update("mixed", &format!("{P}CLEAR GRAPH :secret"))
            .await,
        403
    );
}

#[tokio::test]
async fn limited_updates_are_durable() {
    let dir = tempfile::tempdir().unwrap();
    let durable = || ServerConfig {
        persist_dir: Some(dir.path().join("store")),
        ..config(&rules_with(&[]))
    };
    let state = AppState::with_config(Graph::load_dataset(DATA, "nquads").unwrap(), durable());
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let server = Server {
        base,
        http: reqwest::Client::new(),
    };
    let update = "WITH :own DELETE { ?s ?p ?o } INSERT { ?s :q ?o } WHERE { ?s ?p ?o }";
    assert_eq!(server.update("limited", &format!("{P}{update}")).await, 204);
    let quads = server.quads().await;
    task.abort();
    let _ = task.await;
    drop((server, state));
    let mut opened = Graph::open(&dir.path().join("store"));
    for _ in 0..100 {
        if opened.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        opened = Graph::open(&dir.path().join("store"));
    }
    drop(opened.unwrap());
    let again = Server::start("", durable()).await;
    assert_eq!(again.quads().await, quads);
    assert!(
        quads.iter().any(|row| row.contains("http://ex/q")),
        "{quads:?}"
    );
}

/// The records in the audit file that `wanted` picks, once there are `count`, or after ten
/// seconds those that came.
#[cfg(feature = "access-audit")]
async fn audit_records(
    file: &std::path::Path,
    count: usize,
    wanted: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut records = Vec::new();
    for _ in 0..500 {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let lines = text.lines().map(|l| serde_json::from_str(l).unwrap());
        records = lines.filter(&wanted).collect();
        if records.len() >= count {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    records
}

/// The audit trail names the caller, and a refusal is one.
#[cfg(feature = "access-audit")]
#[tokio::test]
async fn the_audit_trail_names_the_caller() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("audit.jsonl");
    let audited = ServerConfig {
        access_audit: Some(sparq_server::access_audit::SinkTarget::File(file.clone())),
        ..config(&rules_with(&[]))
    };
    let server = Server::start(DATA, audited).await;
    let secret = "/sparql/graph?graph=http://ex/secret";
    server.status("reader", "GET", secret).await;
    server.status("limited", "GET", secret).await;
    server.update("limited", "CLEAR ALL").await;
    server.status("", "GET", secret).await;
    let records = audit_records(&file, 4, |_| true).await;
    let field = |r: &Value, name: &str| r[name].as_str().unwrap().to_owned();
    let records: Vec<_> = records
        .iter()
        .map(|r| {
            (
                field(r, "actor"),
                field(r, "decision"),
                field(r, "policy_basis"),
            )
        })
        .collect();
    let limited = (
        "token:key:limited",
        "deny",
        "access-rules: no role allows it",
    );
    let expected = [
        ("token:key:reader", "allow", "bearer-auth: allowed"),
        limited,
        limited,
        ("anonymous", "deny", "bearer-auth: missing or invalid token"),
    ]
    .map(|(actor, decision, basis)| (actor.into(), decision.into(), basis.into()));
    assert_eq!(records, expected);
}

/// The record of the graphs that a query read names the caller too, and only graphs that it may read.
#[cfg(feature = "access-audit")]
#[tokio::test]
async fn the_record_of_graphs_names_the_caller() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("audit.jsonl");
    let audited = ServerConfig {
        access_audit: Some(sparq_server::access_audit::SinkTarget::File(file.clone())),
        ..config(&rules_with(&[]))
    };
    let graph = Graph::load_dataset(DATA, "nquads").unwrap();
    let state = AppState::with_config(graph, audited).with_graph_read_audit();
    let server = Server::serve(state).await;
    let every = "SELECT * { GRAPH ?g { <http://ex/a> <http://ex/p> ?o } }";
    let json = "application/sparql-results+json";
    let mut records = Vec::new();
    for (who, rows) in [("reader", 3), ("limited", 2)] {
        assert_eq!(server.answer(who, every, json).await.len(), rows);
        let known = records.len() + 1;
        records = audit_records(&file, known, |r| r["event"] == "graph_reads").await;
    }
    let records: Vec<_> = records.iter().map(|r| (&r["actor"], &r["graphs"])).collect();
    let (open, own, secret) = ("http://ex/open", "http://ex/own", "http://ex/secret");
    assert_eq!(
        records,
        [
            (&json!("token:key:reader"), &json!([open, own, secret])),
            (&json!("token:key:limited"), &json!([open, own])),
        ]
    );
}

#[test]
fn the_posture_is_what_everyone_may_do() {
    for (everyone, posture) in [
        (vec![], AuthPosture::ReadAndWrite),
        (vec!["reader"], AuthPosture::WriteOnly),
        (vec!["sees-open"], AuthPosture::WriteOnly),
        (vec!["keeps-own"], AuthPosture::None),
        (vec!["writer"], AuthPosture::None),
    ] {
        let config = config(&rules_with(&everyone));
        assert_eq!(AuthPosture::from_config(&config), posture, "{everyone:?}");
    }
}

#[test]
fn a_mistake_in_the_file_is_an_error() {
    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 17] = [
        ("unknown field", |r| r["role"] = json!([])),
        ("unknown field", |r| {
            r["roles"][0]["graph"] = json!(["http://ex/open"])
        }),
        ("unknown field", |r| {
            r["keys"][0]["expire"] = json!("2020-01-01")
        }),
        ("missing field", |r| {
            r["keys"][0] = json!({"name": "x", "roles": []})
        }),
        ("unknown variant", |r| r["roles"][0]["may"] = json!("all")),
        ("is there twice", |r| {
            r["roles"][1]["name"] = json!("reader")
        }),
        ("admin covers", |r| {
            r["roles"][2]["graphs"] = json!(["default"])
        }),
        ("list of graphs is empty", |r| {
            r["roles"][3]["graphs"] = json!([])
        }),
        ("neither \"default\" nor", |r| {
            r["roles"][3]["graphs"] = json!(["open"])
        }),
        ("neither \"default\" nor", |r| {
            r["roles"][3]["graphs"] = json!(["http://ex/a b"])
        }),
        ("no role is called", |r| r["everyone"] = json!(["guest"])),
        ("no role is called", |r| {
            r["keys"][0]["roles"] = json!(["Reader"])
        }),
        ("can't be an admin", |r| r["everyone"] = json!(["admin"])),
        ("64 hexadecimal digits", |r| {
            r["keys"][0]["sha256"] = json!("+f".repeat(32))
        }),
        ("same name or hash", |r| {
            r["keys"][1]["sha256"] = r["keys"][0]["sha256"].clone()
        }),
        ("same name or hash", |r| {
            r["keys"][1]["name"] = r["keys"][0]["name"].clone()
        }),
        ("must be a day", |r| {
            r["keys"][0]["expires"] = json!("2026-02-29")
        }),
    ];
    assert!(load(&rules_with(&["reader"])).is_ok());
    for (message, edit) in cases {
        let mut rules = rules_with(&[]);
        edit(&mut rules);
        let error = load(&rules).unwrap_err();
        assert!(
            error.contains(message) && error.contains("access.json"),
            "{message}: {error}"
        );
    }
}

#[tokio::test]
async fn a_new_key_works() {
    let (key, sha256) = sparq_server::access::new_key().unwrap();
    assert_eq!(sha256, hash(&key));
    let mut rules = rules_with(&[]);
    rules["keys"] = json!([{"name": "new", "sha256": sha256.to_uppercase(), "roles": ["reader"]}]);
    let server = Server::start(DATA, config(&rules)).await;
    let request = server.request("", "GET", SELECT).bearer_auth(&key);
    assert_eq!(request.send().await.unwrap().status(), 200);
    assert_ne!(sparq_server::access::new_key().unwrap().0, key);
}
