//! `LOAD <http://…>` through the server: which hosts it reaches, and what clients get.
#![cfg(feature = "load-http")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Response;
use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};

#[path = "support/released.rs"]
mod released;

const DOCUMENT: &str =
    "<http://e/alice> <http://e/name> 'Alice' . <http://e/bob> <http://e/name> 'Bob' .";
const INSERT: &str = "INSERT DATA { <http://e/s> <http://e/p> 1 }";

/// Another web server, on this machine.
struct Remote {
    host: String,
    requests: Arc<AtomicUsize>,
}

impl Remote {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                seen.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut first = String::new();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    reader.read_line(&mut first).unwrap();
                    let _ = reader
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|line| !line.is_empty())
                        .count();
                    let (status, content_type, body) = match first.split(' ').nth(1).unwrap() {
                        "/none" => ("404 Not Found", "text/plain", "secret"),
                        "/html" => ("200 OK", "text/html", "secret"),
                        "/bad" => ("200 OK", "text/turtle", "<secret> <"),
                        "/rdfxml" => (
                            "200 OK",
                            "application/rdf+xml",
                            "<r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:e='http://e/'>\
                             <r:Description r:about='x'><e:p r:resource='y'/></r:Description></r:RDF>",
                        ),
                        "/jsonld" => ("200 OK", "application/ld+json", r#"{"@id": "x", "http://e/p": {"@id": "y"}}"#),
                        "/context" => ("200 OK", "application/ld+json", r#"{"@context": "/c", "@id": "x", "p": 1}"#),
                        "/graphs" => (
                            "200 OK",
                            "application/trig",
                            "<x> <http://e/p> <y> . <a> { <x> <http://e/p> <y> } <b> { <x> <http://e/p> <y> }",
                        ),
                        "/graph.jsonld" => (
                            "200 OK",
                            "application/ld+json",
                            r#"{"@id": "a", "@graph": [{"@id": "x", "http://e/p": {"@id": "y"}}]}"#,
                        ),
                        "/slow" => {
                            std::thread::sleep(Duration::from_millis(1500));
                            ("200 OK", "text/turtle", DOCUMENT)
                        }
                        _ => ("200 OK", "text/turtle", DOCUMENT),
                    };
                    let length = body.len();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\
                         Connection: close\r\n\r\n{body}"
                    );
                });
            }
        });
        Self { host, requests }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.host)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    /// A configuration that lets `LOAD` read from this server only.
    fn allowed(&self) -> ServerConfig {
        let mut config = ServerConfig::default();
        config.load_allow.add(&self.host).unwrap();
        config
    }
}

struct Sparq {
    base: String,
    client: reqwest::Client,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Sparq {
    async fn new(config: ServerConfig) -> Self {
        let app = router(
            AppState::try_with_config(Graph::load_str("", "turtle").unwrap(), config).unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/sparql", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let stopped = async { drop(stopped.await) };
            axum::serve(listener, app)
                .with_graceful_shutdown(stopped)
                .await
                .unwrap();
        });
        Self {
            base,
            client: reqwest::Client::new(),
            stop,
            task,
        }
    }

    async fn update(&self, update: &str) -> Response {
        let request = self
            .client
            .post(&self.base)
            .header("Content-Type", "application/sparql-update");
        request.body(update.to_owned()).send().await.unwrap()
    }

    /// The number of triples in the default graph and all named ones.
    async fn triples(&self) -> usize {
        let query = "SELECT * { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
        let request = self
            .client
            .get(&self.base)
            .query(&[("query", query)])
            .header("Accept", "text/csv");
        request
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .lines()
            .count()
            - 1
    }
}

#[tokio::test]
async fn loads_from_an_allowed_host() {
    let remote = Remote::new();
    let sparq = Sparq::new(remote.allowed()).await;
    let url = remote.url("/d");
    let update = format!("{INSERT} ; LOAD <{url}> ; LOAD <{url}> INTO GRAPH <http://e/g>");
    assert_eq!(sparq.update(&update).await.status(), 204);
    assert_eq!(sparq.triples().await, 5);
    assert_eq!(remote.requests(), 1);
}

#[tokio::test]
async fn a_dataset_keeps_its_graphs() {
    let remote = Remote::new();
    let mut documents = vec![("/graphs", 3)];
    if cfg!(feature = "jsonld") {
        documents.push(("/graph.jsonld", 1));
    }
    for (path, triples) in documents {
        let sparq = Sparq::new(remote.allowed()).await;
        let url = remote.url(path);
        // A document with named graphs doesn't fit into one graph.
        let into = format!("{INSERT} ; LOAD <{url}> INTO GRAPH <http://e/g>");
        assert_eq!(sparq.update(&into).await.status(), 400, "{path}");
        assert_eq!(sparq.triples().await, 0, "{path}");
        // The second operation sees the graph that the document names.
        let copy = format!("COPY <{}> TO <http://e/copy>", remote.url("/a"));
        let update = format!("LOAD <{url}> ; {copy}");
        assert_eq!(sparq.update(&update).await.status(), 204, "{path}");
        assert_eq!(sparq.triples().await, triples + 1, "{path}");
    }
}

#[cfg(all(feature = "rdfxml", feature = "jsonld"))]
#[tokio::test]
async fn loads_rdf_xml_and_json_ld() {
    let remote = Remote::new();
    for path in ["/rdfxml", "/jsonld"] {
        let sparq = Sparq::new(remote.allowed()).await;
        assert_eq!(
            sparq
                .update(&format!("LOAD <{}>", remote.url(path)))
                .await
                .status(),
            204,
            "{path}"
        );
        let delete = format!(
            "DELETE DATA {{ <{}> <http://e/p> <{}> }}",
            remote.url("/x"),
            remote.url("/y")
        );
        assert_eq!(sparq.triples().await, 1, "{path}");
        assert_eq!(sparq.update(&delete).await.status(), 204);
        assert_eq!(sparq.triples().await, 0, "{path}: relative IRIs");
    }
    // The context of a JSON-LD document is not fetched.
    let (before, sparq) = (remote.requests(), Sparq::new(remote.allowed()).await);
    assert_eq!(
        sparq
            .update(&format!("LOAD <{}>", remote.url("/context")))
            .await
            .status(),
        400
    );
    assert_eq!(remote.requests() - before, 1);
}

#[tokio::test]
async fn refuses_every_other_host_without_asking_it() {
    let (remote, other) = (Remote::new(), Remote::new());
    // Permission for SERVICE is none for LOAD.
    let mut service = ServerConfig::default();
    service.service_allow.add(&remote.host).unwrap();
    for config in [ServerConfig::default(), service, other.allowed()] {
        let sparq = Sparq::new(config).await;
        let response = sparq
            .update(&format!("{INSERT} ; LOAD <{}>", remote.url("/d")))
            .await;
        assert_eq!(response.status(), 403);
        let body = response.text().await.unwrap();
        assert!(
            body.contains("LOAD refused") && !body.contains(&remote.host),
            "{body}"
        );
        assert_eq!(sparq.triples().await, 0);
        let silent = sparq
            .update(&format!("{INSERT} ; LOAD SILENT <{}>", remote.url("/d")))
            .await;
        assert_eq!((silent.status().as_u16(), sparq.triples().await), (204, 1));
    }
    assert_eq!(remote.requests() + other.requests(), 0);
}

#[tokio::test]
async fn says_why_a_document_is_not_loaded() {
    let remote = Remote::new();
    let small = ServerConfig {
        load_max_bytes: DOCUMENT.len() as u64 - 1,
        ..remote.allowed()
    };
    let short = ServerConfig {
        query_timeout: Some(Duration::from_millis(300)),
        ..remote.allowed()
    };
    for (config, path, status, reason) in [
        (remote.allowed(), "/none", 400, "could not be read"),
        (remote.allowed(), "/html", 400, "not RDF"),
        (remote.allowed(), "/bad", 400, "not RDF"),
        (small, "/d", 413, "--load-max-bytes"),
        (short, "/slow", 503, "reading the documents timed out"),
    ] {
        let sparq = Sparq::new(config).await;
        let response = sparq
            .update(&format!("{INSERT} ; LOAD <{}>", remote.url(path)))
            .await;
        assert_eq!(response.status(), status, "{path}");
        let body = response.text().await.unwrap();
        assert!(body.contains(reason), "{path}: {body}");
        // What the other server is and says is for the operator only.
        assert!(
            !body.contains(&remote.host) && !body.contains("secret") && !body.contains("404"),
            "{path}: {body}"
        );
        assert_eq!(sparq.triples().await, 0, "{path}");
    }
    let sparq = Sparq::new(remote.allowed()).await;
    let response = sparq.update(&format!("LOAD <{}", remote.url("/d"))).await;
    assert_eq!(response.status(), 400);
    assert!(!response.text().await.unwrap().contains("LOAD failed"));
}

#[tokio::test]
async fn other_updates_do_not_wait_for_the_network() {
    let remote = Remote::new();
    let sparq = Sparq::new(remote.allowed()).await;
    let start = Instant::now();
    let slow = format!("LOAD <{}>", remote.url("/slow"));
    let (loaded, inserted) = tokio::join!(
        async { (sparq.update(&slow).await.status(), start.elapsed()) },
        async {
            while remote.requests() == 0 && start.elapsed() < Duration::from_secs(20) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            (sparq.update(INSERT).await.status(), start.elapsed())
        }
    );
    assert_eq!((loaded.0.as_u16(), inserted.0.as_u16()), (204, 204));
    assert!(
        inserted.1 < Duration::from_millis(1500) && inserted.1 < loaded.1,
        "{inserted:?} {loaded:?}"
    );
    assert_eq!(sparq.triples().await, 3);
}

#[tokio::test]
async fn loaded_triples_survive_a_restart() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "sparq-load-http-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let directory = std::env::temp_dir().join(name);
    let remote = Remote::new();
    let config = ServerConfig {
        persist_dir: Some(directory.clone()),
        ..remote.allowed()
    };
    let sparq = Sparq::new(config.clone()).await;
    let update = format!("LOAD <{}> INTO GRAPH <http://e/g>", remote.url("/d"));
    assert_eq!(sparq.update(&update).await.status(), 204);
    drop(sparq.client);
    sparq.stop.send(()).unwrap();
    sparq.task.await.unwrap();

    released::released(&directory).await;
    let sparq = Sparq::new(config).await;
    assert_eq!(sparq.triples().await, 2);
    assert_eq!(remote.requests(), 1);
    drop(sparq);
    let _ = std::fs::remove_dir_all(&directory);
}
