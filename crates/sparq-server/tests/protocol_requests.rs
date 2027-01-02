//! What the server makes of requests at the edges of the SPARQL 1.1 Protocol and the Graph Store
//! HTTP Protocol. The W3C tests of both run in `sparq-conformance`.
#![cfg(feature = "server")]

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use sparq_core::Graph;
use sparq_server::{router, AppState};

const DATA: &str = "
    <http://ex/s> <http://ex/p> <http://ex/default> .
    <http://ex/s> <http://ex/p> <http://ex/one> <http://ex/g1> .
    <http://ex/s> <http://ex/p> <http://ex/two> <http://ex/g2> .
";
const OBJECTS: &str = "SELECT ?o WHERE { ?s ?p ?o } ORDER BY ?o";

struct Server {
    url: String,
    client: reqwest::Client,
}

impl Server {
    async fn start() -> Self {
        let app = router(AppState::new(Graph::load_dataset(DATA, "nquads").unwrap()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            client: reqwest::Client::new(),
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client.request(method, format!("{}{path}", self.url))
    }

    fn query(&self, query: &str) -> RequestBuilder {
        self.request(Method::GET, "/sparql")
            .query(&[("query", query)])
    }

    async fn csv(&self, query: &str) -> String {
        text(self.query(query).header("accept", "text/csv")).await
    }

    async fn update(&self, update: &str) {
        let sent = self
            .typed("/sparql", "application/sparql-update", update)
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status(), StatusCode::NO_CONTENT, "{update}");
    }

    fn typed(&self, path: &str, content_type: &str, body: &str) -> RequestBuilder {
        self.request(Method::POST, path)
            .header("content-type", content_type)
            .body(body.to_owned())
    }

    fn form(&self, method: &str, path: &str, body: &str) -> RequestBuilder {
        self.request(method.parse().unwrap(), path)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body.to_owned())
    }
}

async fn text(request: RequestBuilder) -> String {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    body.replace("\r\n", " ").trim_end().to_owned()
}

async fn refused(request: RequestBuilder) -> (StatusCode, String) {
    let response: Response = request.send().await.unwrap();
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap();
    (status, body["error"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn relative_iris_resolve_against_the_endpoint() {
    let server = Server::start().await;
    let endpoint = format!("{}/x", server.url);
    server
        .update("INSERT DATA { <x> <http://ex/q> <#y> }")
        .await;
    let select = "SELECT ?o (IRI('x') AS ?i) WHERE { <x> <http://ex/q> ?o }";
    for accept in [
        "application/sparql-results+json",
        "application/sparql-results+xml",
        "text/csv",
        "text/tab-separated-values",
    ] {
        let body = text(server.query(select).header("accept", accept)).await;
        for iri in [format!("{}/sparql#y", server.url), endpoint.clone()] {
            assert!(body.contains(&iri), "{accept}: {body}");
        }
    }
    let ask = "ASK { <x> <http://ex/q> <#y> }";
    for request in [
        server.query(ask),
        server.typed("/sparql", "application/sparql-query", ask),
        server
            .request(Method::POST, "/sparql")
            .form(&[("query", ask)]),
        server
            .request("QUERY".parse().unwrap(), "/sparql")
            .form(&[("query", ask)]),
    ] {
        assert!(text(request).await.contains("true"));
    }
    for form in ["CONSTRUCT WHERE { <x> ?p ?o }", "DESCRIBE <x>"] {
        assert!(text(server.query(form)).await.contains(&endpoint), "{form}");
    }
    assert!(text(server.query(select).query(&[("explain", "plan")]))
        .await
        .contains(&endpoint));

    // The query's own BASE comes first.
    let own = "BASE <http://own/> SELECT (IRI('x') AS ?i) (<#y> AS ?j) {}";
    assert_eq!(server.csv(own).await, "i,j http://own/x,http://own/#y");
}

#[tokio::test]
async fn relative_iris_in_an_update_resolve_in_every_form() {
    let server = Server::start().await;
    let form = "update=INSERT+DATA+%7B+%3Cform%3E+%3Chttp%3A%2F%2Fex%2Fq%3E+1+%7D";
    text(server.form("POST", "/sparql", form)).await;
    let scoped = "INSERT { <scoped> <http://ex/q> ?o } WHERE { ?s ?p ?o }";
    text(server.typed(
        "/sparql?using-graph-uri=http://ex/g1",
        "application/sparql-update",
        scoped,
    ))
    .await;
    let found = server
        .csv("SELECT ?s ?o WHERE { ?s <http://ex/q> ?o } ORDER BY ?s")
        .await;
    let url = &server.url;
    assert_eq!(
        found,
        format!("s,o {url}/form,1 {url}/scoped,http://ex/one")
    );
}

#[tokio::test]
async fn one_request_carries_one_operation() {
    let server = Server::start().await;
    let ask = "query=ASK%7B%7D";
    let clear = "update=CLEAR+ALL";
    for request in [
        server.request(Method::GET, &format!("/sparql?{ask}&{ask}")),
        server.request(Method::GET, &format!("/sparql?{ask}&{clear}")),
        server.form("POST", "/sparql", &format!("{ask}&{ask}")),
        server.form("POST", "/sparql", &format!("{ask}&{clear}")),
        server.form("POST", "/sparql", &format!("{clear}&u%70date=CLEAR+ALL")),
        server.form("QUERY", "/sparql", &format!("{ask}&{ask}")),
        // One in the URL and one in the body.
        server.form("POST", &format!("/sparql?{ask}"), clear),
        server.form("POST", &format!("/sparql?{clear}"), ask),
        server.form("QUERY", &format!("/sparql?{ask}"), ask),
        server.typed(
            &format!("/sparql?{ask}"),
            "application/sparql-update",
            "CLEAR ALL",
        ),
        server.typed(
            &format!("/sparql?{clear}"),
            "application/sparql-query",
            "ASK {}",
        ),
    ] {
        let (status, error) = refused(request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error.contains("exactly one 'query'"), "{error}");
    }
    assert_eq!(server.csv(OBJECTS).await, "o http://ex/default");
}

#[tokio::test]
async fn a_form_and_its_url_name_the_dataset_together() {
    let server = Server::start().await;
    let query = "query=SELECT+%3Fo+WHERE+%7B+%3Fs+%3Fp+%3Fo+%7D+ORDER+BY+%3Fo";
    for method in ["POST", "QUERY"] {
        for (url, body, found) in [
            ("", "", "o http://ex/default"),
            ("?default-graph-uri=http://ex/g1", "", "o http://ex/one"),
            ("", "&default-graph-uri=http://ex/g2", "o http://ex/two"),
            (
                "?default-graph-uri=http://ex/g1",
                "&default-graph-uri=http://ex/g2",
                "o http://ex/one http://ex/two",
            ),
        ] {
            let form = server.form(method, &format!("/sparql{url}"), &format!("{query}{body}"));
            assert_eq!(
                text(form.header("accept", "text/csv")).await,
                found,
                "{method} {url} {body}"
            );
        }
    }
    let update =
        "update=INSERT+%7B+%3Fs+%3Chttp://ex/copy%3E+%3Fo+%7D+WHERE+%7B+%3Fs+%3Fp+%3Fo+%7D";
    let update = format!("{update}&using-graph-uri=http://ex/g2");
    text(server.form("POST", "/sparql?using-graph-uri=http://ex/g1", &update)).await;
    let copied = server
        .csv("SELECT ?o WHERE { ?s <http://ex/copy> ?o } ORDER BY ?o")
        .await;
    assert_eq!(copied, "o http://ex/one http://ex/two");
}

#[tokio::test]
async fn a_compressed_query_is_read_and_an_unknown_encoding_refused() {
    use std::io::Write;
    let server = Server::start().await;
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(OBJECTS.as_bytes()).unwrap();
    let request = |encoding: &str, body: Vec<u8>| {
        server
            .request(Method::POST, "/sparql")
            .header("content-type", "application/sparql-query")
            .header("content-encoding", encoding)
            .header("accept", "text/csv")
            .body(body)
    };
    let found = text(request("gzip", gzip.finish().unwrap())).await;
    assert_eq!(found, "o http://ex/default");
    let (status, _) = refused(request("br", OBJECTS.into())).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn a_graph_is_named_by_one_absolute_iri() {
    let server = Server::start().await;
    for method in [Method::GET, Method::PUT, Method::POST, Method::DELETE] {
        for selector in [
            "graph=",
            "graph=relative",
            "graph=http://ex/g1&graph=http://ex/g2",
            "graph=http://ex/g1&default",
        ] {
            let path = format!("/sparql/graph?{selector}");
            let (status, _) = refused(server.request(method.clone(), &path)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {selector}");
        }
    }
}

#[tokio::test]
async fn relative_iris_in_a_graph_resolve_against_its_name() {
    let server = Server::start().await;
    let named = "/sparql/graph?graph=http://ex/dir/doc";
    let expected = "<http://ex/dir/doc> <http://ex/q> <http://ex/dir/other> .\n";
    for (content_type, body) in [
        ("text/turtle", "<> <http://ex/q> <other> ."),
        ("application/trig", "{ <> <http://ex/q> <other> }"),
        #[cfg(feature = "jsonld")]
        (
            "application/ld+json",
            r#"{"@id":"","http://ex/q":{"@id":"other"}}"#,
        ),
        (
            "application/rdf+xml",
            r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:e="http://ex/"><r:Description r:about=""><e:q r:resource="other"/></r:Description></r:RDF>"#,
        ),
    ] {
        let put = server
            .request(Method::PUT, named)
            .header("content-type", content_type);
        text(put.body(body)).await;
        let read = server.request(Method::GET, named).send().await.unwrap();
        assert_eq!(read.text().await.unwrap(), expected, "{content_type}");
    }
    let patch = server.request(Method::PATCH, named);
    let patch = patch.header("content-type", "application/sparql-update");
    text(patch.body("INSERT { <http://ex/patched> <http://ex/q> <> } WHERE {}")).await;
    let patched = server.csv("SELECT ?o { <http://ex/patched> ?p ?o }").await;
    assert_eq!(patched, "o http://ex/dir/doc");

    // The default graph has no name that would do.
    let before = server.csv(OBJECTS).await;
    for (content_type, body) in [
        ("text/turtle", "<> <http://ex/q> 1 ."),
        #[cfg(feature = "jsonld")]
        ("application/ld+json", r#"{"@id":"other","http://ex/q":1}"#),
        #[cfg(feature = "jsonld")]
        (
            "application/ld+json",
            r#"{"@id":"http://ex/s","http://ex/q":{"@id":""}}"#,
        ),
        #[cfg(feature = "jsonld")]
        (
            "application/ld+json",
            r#"{"http://ex/q":{"@value":"1","@type":"../type"}}"#,
        ),
        #[cfg(feature = "jsonld")]
        ("application/ld+json", r#"{"@id":"//ex/s","http://ex/q":1}"#),
    ] {
        let put = server.request(Method::PUT, "/sparql/graph?default");
        let put = put.header("content-type", content_type).body(body);
        assert_eq!(refused(put).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(server.csv(OBJECTS).await, before);
    #[cfg(feature = "jsonld")]
    {
        let absolute = server.request(Method::PUT, "/sparql/graph?default");
        let absolute = absolute.header("content-type", "application/ld+json");
        text(absolute.body(r#"{"@id":"http://ex/s","http://ex/q":{"@id":"_:b","http://ex/q":"x"}}"#))
            .await;
        assert_eq!(
            server.csv("SELECT (COUNT(*) AS ?n) { ?s ?p ?o }").await,
            "n 2"
        );
    }
}

#[tokio::test]
async fn a_new_graph_is_named_in_the_location() {
    let server = Server::start().await;
    let triple = "<http://ex/new> <http://ex/p> <http://ex/o> .\n";
    let created = server
        .typed("/sparql/graph", "text/turtle", triple)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let location = created.headers()["location"].to_str().unwrap();
    let read = server
        .request(Method::GET, "/sparql/graph")
        .query(&[("graph", location)]);
    assert_eq!(read.send().await.unwrap().text().await.unwrap(), triple);

    let failed = server
        .typed("/sparql/graph", "text/turtle", "broken")
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    assert!(!failed.headers().contains_key("location"));
}

#[tokio::test]
async fn a_multipart_post_merges_its_documents() {
    let server = Server::start().await;
    let post = |body: &str| {
        server.typed(
            "/sparql/graph?graph=http://ex/m",
            "multipart/form-data; boundary=\"Cut\"",
            &body.replace('\n', "\r\n"),
        )
    };
    let documents = "--Cut
Content-Disposition: form-data; name=\"a\"; filename=\"a.ttl\"
Content-Type: text/turtle; charset=utf-8

_:b <http://ex/q> 1 ; <http://ex/r> <rel> .
<http://ex/x> <http://ex/says> <<( _:b <http://ex/q> 1 )>> .
--Cut
Content-Type: application/n-triples

_:b <http://ex/q> \"2\" .
--Cut--
";
    text(post(documents)).await;
    let count = "SELECT (COUNT(DISTINCT ?b) AS ?n) { GRAPH <http://ex/m> { ?b <http://ex/q> ?v } }";
    assert_eq!(
        server.csv(count).await,
        "n 2",
        "a blank node belongs to its document"
    );
    let same = "ASK { GRAPH <http://ex/m> {
        ?b <http://ex/r> <http://ex/rel> . ?x <http://ex/says> <<( ?b <http://ex/q> 1 )>> } }";
    assert!(text(server.query(same)).await.contains("true"));

    let before = server
        .csv("SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } }")
        .await;
    for (body, status) in [
        (
            "--Cut\n\n<http://ex/a> <http://ex/b> 1 .\n--Cut\n\nbroken\n--Cut--\n",
            400,
        ),
        ("--Cut\nContent-Type: image/png\n\nx\n--Cut--\n", 415),
        ("no parts", 400),
    ] {
        assert_eq!(refused(post(body)).await.0, status, "{body}");
    }
    let after = server
        .csv("SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } }")
        .await;
    assert_eq!(before, after, "a refused request stores nothing");
}

#[tokio::test]
async fn a_carriage_return_survives_xml() {
    let server = Server::start().await;
    let query = r#"SELECT ("a\rb\r\nc" AS ?x) {}"#;
    let xml = text(
        server
            .query(query)
            .header("accept", "application/sparql-results+xml"),
    )
    .await;
    assert!(xml.contains("<literal>a&#13;b&#13;\nc</literal>"), "{xml}");
}

#[tokio::test]
async fn an_error_always_says_what_is_wrong() {
    let server = Server::start().await;
    let (status, error) = refused(server.request(Method::POST, "/health")).await;
    assert_eq!(
        (status, error.as_str()),
        (StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
    );
}
