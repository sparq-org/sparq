//! JSON-LD document forms chosen by the `profile` of an `Accept: application/ld+json` range, over
//! HTTP: CONSTRUCT / DESCRIBE and Graph Store reads (#2911).
#![cfg(feature = "jsonld")]

use std::collections::BTreeSet;
use std::process::Command;

use reqwest::{Client, Response, StatusCode};
use sparq_core::Graph;
use sparq_server::http::ServerConfig;
use sparq_server::{router, AppState, JsonLdDocuments};

const DATA: &str = r#"
    @prefix foaf: <http://xmlns.com/foaf/0.1/> .
    <http://ex/alice> foaf:name "Alice" ; foaf:knows <http://ex/bob> .
    <http://ex/bob> foaf:name "Bob"@en .
"#;
const CONTEXT: &str = r#"{"@context": {"name": "http://xmlns.com/foaf/0.1/name",
    "knows": {"@id": "http://xmlns.com/foaf/0.1/knows", "@type": "@id"}}}"#;
const FRAME: &str = r#"{"@context": {"foaf": "http://xmlns.com/foaf/0.1/"},
    "@id": "http://ex/alice", "foaf:knows": {"foaf:name": {}}}"#;
const READS: [&str; 2] = [
    "/sparql?query=CONSTRUCT+WHERE+%7B?s+?p+?o%7D",
    "/sparql/graph?default",
];

async fn serve(data: &str) -> String {
    let mut documents = JsonLdDocuments::default();
    for (iri, text) in [
        ("http://ex/context", CONTEXT),
        ("http://ex/frame", FRAME),
        ("http://ex/array", "[]"),
        ("http://ex/bad-context", r#"{"@context": {"@vocab": 1}}"#),
        ("http://ex/bad-frame", r#"{"@embed": "@sometimes"}"#),
        ("http://ex/nested", r#"{"@context": "http://ex/unknown"}"#),
        ("http://ex/any", "{}"),
    ] {
        documents.add(iri, text.to_string()).unwrap();
    }
    let config = ServerConfig {
        jsonld_documents: documents,
        ..Default::default()
    };
    let state = AppState::with_config(Graph::load_str(data, "turtle").unwrap(), config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    format!("http://{addr}")
}

fn ns(name: &str) -> String {
    format!("http://www.w3.org/ns/json-ld#{name}")
}

async fn get(url: &str, profile: &str, links: &[(&str, &str)]) -> Response {
    let accept = match profile {
        "" => "application/ld+json".to_string(),
        _ => format!("application/ld+json;profile=\"{}\"", ns(profile)),
    };
    let mut request = Client::new().get(url).header("Accept", accept);
    for (iri, rel) in links {
        request = request.header("Link", format!("<{iri}>; rel=\"{}\"", ns(rel)));
    }
    request.send().await.unwrap()
}

fn content_type(response: &Response) -> String {
    response.headers()["content-type"]
        .to_str()
        .unwrap()
        .to_string()
}

/// The body of a successful answer in the form `profile` names.
async fn document(url: &str, profile: &str, links: &[(&str, &str)]) -> String {
    let response = get(url, profile, links).await;
    assert_eq!(
        content_type(&response),
        format!(
            "application/ld+json; charset=utf-8; profile=\"{}\"",
            ns(profile)
        )
    );
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn triples(document: &str) -> BTreeSet<String> {
    let graph = Graph::load_str(document, "jsonld").unwrap();
    sparq_engine::construct_or_describe(&graph, "CONSTRUCT WHERE { ?s ?p ?o }")
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[tokio::test]
async fn each_profile_selects_its_form() {
    let base = serve(DATA).await;
    for path in READS {
        let url = format!("{base}{path}");
        let plain = get(&url, "", &[]).await;
        assert_eq!(content_type(&plain), "application/ld+json; charset=utf-8");
        let plain = plain.text().await.unwrap();
        assert_eq!(triples(&plain).len(), 3, "{plain}");

        // The default document is the flattened one.
        assert_eq!(document(&url, "flattened", &[]).await, plain);

        let expanded = document(&url, "expanded", &[]).await;
        let json: serde_json::Value = serde_json::from_str(&expanded).unwrap();
        assert!(json.is_array(), "{expanded}");
        assert!(
            expanded.contains("\"http://xmlns.com/foaf/0.1/name\""),
            "{expanded}"
        );

        let compacted = document(&url, "compacted", &[]).await;
        assert!(compacted.contains("\"foaf:name\""), "{compacted}");
        for document in [&expanded, &compacted] {
            assert_eq!(triples(document), triples(&plain), "{document}");
        }

        let context = [("http://ex/context", "context")];
        let compacted = document(&url, "compacted", &context).await;
        let json: serde_json::Value = serde_json::from_str(&compacted).unwrap();
        assert_eq!(json["@context"], "http://ex/context", "{compacted}");
        let nodes = json["@graph"].as_array().unwrap();
        let alice = nodes
            .iter()
            .find(|n| n["@id"] == "http://ex/alice")
            .unwrap();
        assert_eq!(alice["name"], "Alice", "{compacted}");
        assert_eq!(alice["knows"], "http://ex/bob", "{compacted}");

        let framed = document(&url, "framed", &[("http://ex/frame", "frame")]).await;
        let json: serde_json::Value = serde_json::from_str(&framed).unwrap();
        assert_eq!(json["@id"], "http://ex/alice", "{framed}");
        assert_eq!(json["foaf:knows"]["foaf:name"]["@value"], "Bob", "{framed}");
    }
}

#[tokio::test]
async fn an_unusable_context_or_frame_is_a_400_with_its_code() {
    let base = serve(DATA).await;
    let context = |iri| vec![(iri, "context")];
    let frame = |iri| vec![(iri, "frame")];
    for (profile, links, code) in [
        (
            "compacted",
            context("http://ex/unknown"),
            "loading remote context failed",
        ),
        (
            "compacted",
            context("http://ex/nested"),
            "loading remote context failed",
        ),
        (
            "compacted",
            context("http://ex/array"),
            "invalid remote context",
        ),
        (
            "compacted",
            context("http://ex/bad-context"),
            "invalid vocab mapping",
        ),
        (
            "compacted",
            [context("http://ex/context"), context("http://ex/any")].concat(),
            "multiple context link headers",
        ),
        ("framed", vec![], "invalid frame"),
        ("framed", context("http://ex/context"), "invalid frame"),
        (
            "framed",
            frame("http://ex/unknown"),
            "loading document failed",
        ),
        ("framed", frame("http://ex/array"), "invalid frame"),
        (
            "framed",
            frame("http://ex/bad-frame"),
            "invalid @embed value",
        ),
    ] {
        for path in READS {
            let response = get(&format!("{base}{path}"), profile, &links).await;
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::BAD_REQUEST, "{links:?}: {body}");
            assert!(body.contains(code), "{links:?}: {body}");
        }
    }
}

#[tokio::test]
async fn other_requests_ignore_the_links_and_unknown_profiles() {
    let base = serve(DATA).await;
    let unknown = [
        ("http://ex/unknown", "context"),
        ("http://ex/unknown", "frame"),
    ];
    for path in READS {
        let url = format!("{base}{path}");
        let plain = get(&url, "", &[]).await.text().await.unwrap();
        for profile in ["", "context", "flattened"] {
            let response = get(&url, profile, &unknown).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.text().await.unwrap(), plain, "{profile}");
        }
        let turtle = Client::new()
            .get(&url)
            .header(
                "Accept",
                format!(
                    "text/turtle, application/ld+json;q=0.5;profile=\"{}\"",
                    ns("framed")
                ),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(content_type(&turtle), "text/turtle; charset=utf-8");
    }
}

#[tokio::test]
async fn head_answers_as_get_does() {
    let base = serve(DATA).await;
    let link = format!("<http://ex/frame>; rel=\"{}\"", ns("frame"));
    for path in READS {
        let head = Client::new().head(format!("{base}{path}")).header(
            "Accept",
            format!("application/ld+json;profile=\"{}\"", ns("framed")),
        );
        let bare = head.try_clone().unwrap().send().await.unwrap();
        assert_eq!(bare.status(), StatusCode::BAD_REQUEST);
        let framed = head.header("Link", &link).send().await.unwrap();
        assert_eq!(framed.status(), StatusCode::OK);
        assert!(content_type(&framed).ends_with("#framed\""));
        assert_eq!(framed.headers()["vary"], "Accept, Link");
        let read = get(
            &format!("{base}{path}"),
            "framed",
            &[("http://ex/frame", "frame")],
        )
        .await;
        assert_eq!(read.headers()["vary"], "Accept, Link");
    }
}

/// Every form the server writes without a context by reference is one it reads back.
#[tokio::test]
async fn written_forms_are_accepted_as_graph_store_bodies() {
    let base = serve(DATA).await;
    let frame = [("http://ex/any", "frame")];
    let stored = triples(
        &get(&format!("{base}/sparql/graph?default"), "", &[])
            .await
            .text()
            .await
            .unwrap(),
    );
    for (profile, links) in [
        ("expanded", &[][..]),
        ("flattened", &[]),
        ("compacted", &[]),
        ("framed", &frame),
    ] {
        let body = document(&format!("{base}/sparql/graph?default"), profile, links).await;
        let copy = format!("{base}/sparql/graph?graph=http://ex/{profile}");
        let put = Client::new()
            .put(&copy)
            .header(
                "Content-Type",
                format!("application/ld+json;profile=\"{}\"", ns(profile)),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{profile}: {}", put.status());
        let read = get(&copy, "", &[]).await.text().await.unwrap();
        assert_eq!(triples(&read), stored, "{profile}");
    }
}

/// Nodes that each hold the next one in a list nest twice as fast as the plain chain below. Up to
/// the processor's limit the document is written, in a debug build too.
#[tokio::test]
async fn nested_lists_are_framed_up_to_the_limit() {
    let frame = [("http://ex/any", "frame")];
    for (hops, status) in [(120, StatusCode::OK), (200, StatusCode::BAD_REQUEST)] {
        let chain: String = (0..hops)
            .map(|i| {
                format!(
                    "<http://ex/{i}> <http://ex/next> (<http://ex/{}>) .\n",
                    i + 1
                )
            })
            .collect();
        let base = serve(&chain).await;
        for path in READS {
            let response = get(&format!("{base}{path}"), "framed", &frame).await;
            assert_eq!(response.status(), status, "{hops} {path}");
        }
    }
}

/// A frame that embeds a long chain of nodes ends in an error, and the server lives on.
#[tokio::test]
async fn a_long_chain_is_refused() {
    let chain: String = (0..20_000)
        .map(|i| format!("<http://ex/{i}> <http://ex/next> <http://ex/{}> .\n", i + 1))
        .collect();
    let base = serve(&chain).await;
    let frame = [("http://ex/any", "frame")];
    for path in READS {
        let response = get(&format!("{base}{path}"), "framed", &frame).await;
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("nests too deeply"), "{status}: {body}");
    }
    let context = [("http://ex/context", "context")];
    document(
        &format!("{base}/sparql/graph?default"),
        "compacted",
        &context,
    )
    .await;
}

#[test]
fn the_flag_reads_its_document_at_startup() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let bad = dir.join("bad-context.jsonld");
    std::fs::write(&bad, "{").unwrap();
    let missing = dir.join("no-such-context.jsonld");
    for (iri, file) in [
        ("http://ex/c", &bad),
        ("http://ex/c", &missing),
        ("relative", &bad),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
            .args(["--jsonld-document", iri, file.to_str().unwrap(), "--help"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{iri} {file:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("--jsonld-document"), "{stderr}");
    }
    let good = dir.join("good-context.jsonld");
    std::fs::write(&good, CONTEXT).unwrap();
    let help = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
        .args([
            "--jsonld-document",
            "http://ex/c",
            good.to_str().unwrap(),
            "--help",
        ])
        .output()
        .unwrap();
    assert!(
        help.status.success(),
        "{}",
        String::from_utf8_lossy(&help.stderr)
    );
}
