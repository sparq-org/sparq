//! The data file of the command line keeps its named graphs.
#![cfg(feature = "server")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Server {
    process: Child,
    base: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    async fn start(args: &[&Path]) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = port.local_addr().unwrap().to_string();
        drop(port);
        let process = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
            .args(["--addr", &addr])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Self {
            process,
            base: format!("http://{addr}"),
        };
        for _ in 0..200 {
            let exited = server.process.try_wait().unwrap();
            assert!(exited.is_none(), "the server exited at startup");
            let health = reqwest::get(format!("{}/health", server.base)).await;
            if health.is_ok() {
                return server;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the server did not answer");
    }

    /// The rows of the default graph, and of the named ones.
    async fn rows(&self) -> [String; 2] {
        let mut rows = [String::new(), String::new()];
        for (rows, query) in rows.iter_mut().zip([
            "SELECT ?o { ?s ?p ?o }",
            "SELECT ?g ?o { GRAPH ?g { ?s ?p ?o } } ORDER BY ?g",
        ]) {
            let request = reqwest::Client::new().get(format!("{}/sparql", self.base));
            let request = request
                .query(&[("query", query)])
                .header("accept", "text/csv");
            let body = request.send().await.unwrap().text().await.unwrap();
            *rows = body.lines().skip(1).collect::<Vec<_>>().join(" ");
        }
        rows
    }
}

fn file(name: &str, text: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, text).unwrap();
    path
}

const NQUADS: &str = r#"
<http://ex/s> <http://ex/p> "default" .
<http://ex/s> <http://ex/p> "a" <http://ex/a> .
<http://ex/s> <http://ex/p> "b" <http://ex/b> .
"#;

const ROWS: [&str; 2] = ["default", "http://ex/a,a http://ex/b,b"];

#[tokio::test]
async fn named_graphs_of_the_data_file_stay_apart() {
    let trig = r#"@prefix : <http://ex/> . :s :p "default" . :a { :s :p "a" } :b { :s :p "b" }"#;
    let files = [
        ("nquads", file("data-file.nq", NQUADS)),
        ("trig", file("data-file.trig", trig)),
        #[cfg(feature = "jsonld")]
        (
            "jsonld",
            file(
                "data-file.jsonld",
                r#"{"@context": {"@vocab": "http://ex/"}, "@graph": [
                    {"@id": "http://ex/s", "p": "default"},
                    {"@id": "http://ex/a", "@graph": [{"@id": "http://ex/s", "p": "a"}]},
                    {"@id": "http://ex/b", "@graph": [{"@id": "http://ex/s", "p": "b"}]}
                ]}"#,
            ),
        ),
    ];
    for (format, path) in &files {
        let server = Server::start(&["--format".as_ref(), format.as_ref(), path]).await;
        assert_eq!(server.rows().await, ROWS, "{format}");
    }
}

#[tokio::test]
async fn a_durable_store_starts_with_the_named_graphs() {
    let path = file("data-file-seed.nq", NQUADS);
    let store = format!("data-file-store-{}", std::process::id());
    let store = Path::new(env!("CARGO_TARGET_TMPDIR")).join(store);
    let persist = ["--persist".as_ref(), store.as_path()];
    let seeded = [
        persist[0],
        persist[1],
        "--format".as_ref(),
        "nq".as_ref(),
        &path,
    ];
    assert_eq!(Server::start(&seeded).await.rows().await, ROWS);
    assert_eq!(Server::start(&persist).await.rows().await, ROWS);
    std::fs::remove_dir_all(store).unwrap();
}
