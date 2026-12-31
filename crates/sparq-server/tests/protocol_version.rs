//! A request names its version of SPARQL in the parameter `version` or in the media type
//! (SPARQL 1.2 Protocol, "Version Announcement").
#![cfg(feature = "server")]

use reqwest::{Method, RequestBuilder, StatusCode};
use sparq_core::Graph;
use sparq_server::{router, AppState};

const DATA: &str = "<http://e/s> <http://e/p> 1 . <http://e/g> { <http://e/s> <http://e/p> 1 }";
const UPDATE: &str = "application/sparql-update";
/// What the parameter can say, and whether that is SPARQL 1.2.
const VERSIONS: [(&str, bool); 3] = [("1.1", false), ("1.2-basic", true), ("1.2", true)];
/// What the text can say. The parameter comes first, whatever it is.
const LABELS: [&str; 5] = [
    "",
    "VERSION '1.1' ",
    "VERSION '1.2' ",
    "VERSION '9' ",
    "VERSION '1.1' VERSION '1.2' ",
];

struct Server {
    url: String,
    client: reqwest::Client,
}

impl Server {
    async fn start() -> Self {
        let app = router(AppState::new(Graph::load_dataset(DATA, "trig").unwrap()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            client: reqwest::Client::new(),
        }
    }

    fn request(&self, method: &str, parameters: &[(&str, &str)]) -> RequestBuilder {
        let method: Method = method.parse().unwrap();
        self.client
            .request(method, format!("{}/sparql", self.url))
            .query(parameters)
    }

    /// `text` as `kind` (`query` or `update`) with the version in each place that takes one.
    fn requests(&self, kind: &str, text: &str, version: &str) -> Vec<RequestBuilder> {
        let media_type = format!("application/sparql-{kind}");
        let direct = |parameters: &[(&str, &str)], media_type: String| {
            self.request("POST", parameters)
                .header("content-type", media_type)
                .body(text.to_owned())
        };
        let both = [(kind, text), ("version", version)];
        let mut out = vec![
            direct(&[], format!("{media_type};version={version}")),
            direct(
                &[],
                format!("{media_type}; charset=UTF-8; Version=\"{version}\""),
            ),
            direct(&[("version", version)], media_type.clone()),
            direct(
                &[("version", version)],
                format!("{media_type};version={version}"),
            ),
            self.request("POST", &[]).form(&both),
            self.request("POST", &[("version", version)])
                .form(&both[..1]),
        ];
        if kind == "query" {
            out.push(self.request("GET", &both));
            out.push(self.request("QUERY", &[]).form(&both));
            out.push(
                self.request("QUERY", &[])
                    .header("content-type", format!("{media_type};version={version}"))
                    .body(text.to_owned()),
            );
        }
        out
    }

    /// The objects of `<http://e/n>` in the default graph.
    async fn written(&self) -> String {
        let query = "SELECT ?o { <http://e/n> ?p ?o } ORDER BY ?o";
        text(
            self.request("GET", &[("query", query)])
                .header("accept", "text/csv"),
        )
        .await
    }
}

async fn send(request: RequestBuilder) -> (StatusCode, String) {
    let response = request.send().await.unwrap();
    (
        response.status(),
        response
            .text()
            .await
            .unwrap()
            .replace("\r\n", " ")
            .trim_end()
            .to_owned(),
    )
}

async fn text(request: RequestBuilder) -> String {
    let (status, body) = send(request).await;
    assert!(status.is_success(), "{status}: {body}");
    body
}

#[tokio::test]
async fn a_query_follows_the_version_of_its_request() {
    let server = Server::start().await;
    for (version, draft) in VERSIONS {
        for label in LABELS {
            // Relative, so that the test sees the BASE that the server adds.
            let query = format!("{label}SELECT (1 = 'a' AS ?equal) (<x> AS ?iri) {{}}");
            let expected = format!(
                "equal,iri {},{}/x",
                if draft { "false" } else { "" },
                server.url
            );
            for (n, request) in server
                .requests("query", &query, version)
                .into_iter()
                .enumerate()
            {
                let found = text(request.header("accept", "text/csv")).await;
                assert_eq!(found, expected, "{version}, {query}, request {n}");
            }
        }
    }
    // Other parameters and forms of a query keep working beside it.
    let count = "VERSION '1.1' SELECT ?o { ?s ?p ?o FILTER(?o != 'x') }";
    let named = [
        ("query", count),
        ("version", "1.2"),
        ("default-graph-uri", "http://e/g"),
    ];
    assert_eq!(
        text(server.request("GET", &named).header("accept", "text/csv")).await,
        "o 1"
    );
    let named = [
        ("query", count),
        ("version", "1.2"),
        ("default-graph-uri", "http://e/none"),
    ];
    assert_eq!(
        text(server.request("GET", &named).header("accept", "text/csv")).await,
        "o"
    );
    for (form, part) in [
        ("ASK { FILTER(1 != 'a') }", "true"),
        (
            "CONSTRUCT { <http://e/c> ?p ?o } WHERE { ?s ?p ?o FILTER(?o != 'a') }",
            "http://e/c",
        ),
    ] {
        let with = text(server.request("GET", &[("query", form), ("version", "1.2")])).await;
        assert!(with.contains(part), "{form}: {with}");
        let without = text(server.request("GET", &[("query", form)])).await;
        assert!(!without.contains(part), "{form}: {without}");
    }
    let analyze = [("query", count), ("version", "1.2"), ("explain", "analyze")];
    assert!(text(server.request("GET", &analyze))
        .await
        .contains("Filter"));
}

#[tokio::test]
async fn an_update_follows_the_version_of_its_request() {
    for (version, draft) in VERSIONS {
        for label in LABELS {
            let update = format!(
                "{label}DELETE WHERE {{ <http://e/n> ?p ?o }} ; \
                 INSERT {{ <http://e/n> <p> <o> }} WHERE {{ ?s ?p ?o FILTER(?o != 'x') }}"
            );
            let server = Server::start().await;
            let expected = if draft {
                format!("o {}/o", server.url)
            } else {
                "o".to_owned()
            };
            let count = server.requests("update", &update, version).len();
            for n in 0..count {
                let request = server.requests("update", &update, version).remove(n);
                assert_eq!(
                    send(request).await.0,
                    StatusCode::NO_CONTENT,
                    "{version}, {update}"
                );
                assert_eq!(
                    server.written().await,
                    expected,
                    "{version}, {update}, request {n}"
                );
                let clear = [("update", "DELETE WHERE { <http://e/n> ?p ?o }")];
                text(server.request("POST", &[]).form(&clear)).await;
            }
        }
    }
}

#[tokio::test]
async fn the_dataset_of_an_update_and_a_patch_keep_the_version() {
    let server = Server::start().await;
    let insert = "INSERT { <http://e/n> <http://e/p> ?o } WHERE { ?s ?p ?o FILTER(?o != 'x') }";
    let scoped = |version: &str| {
        let parameters = [("using-graph-uri", "http://e/g"), ("version", version)];
        server
            .request("POST", &parameters)
            .header("content-type", UPDATE)
            .body(insert.to_owned())
    };
    text(scoped("1.1")).await;
    assert_eq!(server.written().await, "o");
    text(scoped("1.2")).await;
    assert_eq!(server.written().await, "o 1");

    let patch = |media_type: String, body: String| {
        server
            .client
            .patch(format!("{}/sparql/graph?graph=http://e/g", server.url))
            .header("content-type", media_type)
            .body(body)
    };
    let patched = "ASK { GRAPH <http://e/g> { <http://e/n> ?p ?o } }";
    let ask = || text(server.request("GET", &[("query", patched)]));
    text(patch(UPDATE.into(), insert.into())).await;
    assert!(ask().await.contains("false"));
    text(patch(format!("{UPDATE};version=1.2"), insert.into())).await;
    assert!(ask().await.contains("true"));
    text(patch(
        UPDATE.into(),
        "DELETE WHERE { <http://e/n> ?p ?o }".into(),
    ))
    .await;
    assert!(ask().await.contains("false"));
    text(patch(UPDATE.into(), format!("VERSION '1.2' {insert}"))).await;
    assert!(ask().await.contains("true"));

    // These operations have no text of their own after the parser, only what they do.
    let copy = "VERSION '1.1' COPY <http://e/g> TO <http://e/h>";
    text(
        server
            .request("POST", &[])
            .form(&[("update", copy), ("version", "1.2")]),
    )
    .await;
    let copied = "SELECT (COUNT(*) AS ?n) { GRAPH <http://e/h> { ?s ?p ?o } }";
    let copied = server
        .request("GET", &[("query", copied)])
        .header("accept", "text/csv");
    assert_eq!(text(copied).await, "n 2");
}

#[tokio::test]
async fn an_unknown_version_and_two_versions_are_refused() {
    let server = Server::start().await;
    let insert = "INSERT DATA { <http://e/n> <http://e/p> 1 }";
    for (kind, text) in [("query", "ASK {}"), ("update", insert)] {
        for version in ["1.3", "1.0", "x"] {
            for (n, request) in server.requests(kind, text, version).into_iter().enumerate() {
                let (status, body) = send(request).await;
                assert_eq!(
                    status,
                    StatusCode::BAD_REQUEST,
                    "{version}, request {n}: {body}"
                );
                assert!(body.contains("one of 1.1, 1.2-basic, 1.2"), "{body}");
            }
        }
        let media_type = format!("application/sparql-{kind};version=1.2");
        for request in [
            server
                .request("POST", &[("version", "1.1")])
                .header("content-type", media_type)
                .body(text.to_owned()),
            server
                .request("POST", &[("version", "1.1")])
                .form(&[(kind, text), ("version", "1.2")]),
            server.request("POST", &[]).form(&[
                (kind, text),
                ("version", "1.1"),
                ("version", "1.2"),
            ]),
        ] {
            let (status, body) = send(request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(body.contains("at most one 'version' parameter"), "{body}");
        }
    }
    assert_eq!(server.written().await, "o");
    // A wrong query is reported as before.
    let wrong = server.request("GET", &[("query", "SELECT"), ("version", "1.2")]);
    let (status, body) = send(wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("malformed query"), "{body}");
    let wrong = [("update", "INSERT"), ("version", "1.2")];
    let (status, body) = send(server.request("POST", &[]).form(&wrong)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("malformed update"), "{body}");
}
