//! One query over two private Solid pods, each a real `sparq-lws-core` server in this process.
//! Each pod has a document that the reader may read and one that only its owner may read.
#![cfg(feature = "federate")]

use sparq_fedclient::{
    parse_srj, Answer, EgressGuard, FedError, FederatedSource, Federation, Member, PatternProbeConfig,
    Relation, SignedHttp, Storage, SubQuery, UNION_DEFAULT_GRAPH,
};
use sparq_lws_core::lws::{self, tokens, LwsConfig, LWS_CONTEXT};
use sparq_lws_core::store::{BodyCache, CompositeStore, InMemoryBlobStore, InMemorySparqClient};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

const OWNER: &str = "https://id.example/owner";
const READER: &str = "https://id.example/reader";
const STRANGER: &str = "https://id.example/stranger";

struct Pod {
    cfg: LwsConfig,
    /// Stops the server when it is dropped.
    _runtime: tokio::runtime::Runtime,
}

impl Pod {
    /// A pod with `shared` in a document for [`READER`] and `private` in one for its owner.
    fn start(shared: &str, private: &str) -> Pod {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let cfg = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let mut cfg = LwsConfig::new(&base);
            cfg.owner = Some(OWNER.to_owned());
            let store = CompositeStore::with_body_cache(
                InMemorySparqClient::new(),
                InMemoryBlobStore::new(),
                BodyCache::new(0),
            );
            let app = lws::router(store, cfg.clone()).await.unwrap();
            tokio::spawn(sparq_server::serve(
                listener,
                app,
                None,
                None,
                std::future::pending::<()>(),
            ));
            cfg
        });
        let pod = Pod {
            cfg,
            _runtime: runtime,
        };
        pod.create("/", "shared", "text/turtle", shared);
        pod.create("/", "private", "text/turtle", private);
        let base = pod.base();
        let grant = format!(
            r#"{{"@context": "{LWS_CONTEXT}", "type": "AccessGrant", "storage": "{base}/",
            "access": [{{"type": "AccessPolicy", "assignee": "{READER}", "action": ["read"],
            "target": {{"type": "StorageResource", "value": ["{base}/shared"]}}, "constraint": []}}]}}"#
        );
        pod.create("/.lws/grants/", "g", "application/ld+json", &grant);
        pod
    }

    fn base(&self) -> &str {
        &self.cfg.base_url
    }

    fn endpoint(&self) -> String {
        format!("{}/.lws/sparql", self.base())
    }

    fn token(&self, who: &str) -> String {
        tokens::mint(&self.cfg, who, "https://app.example/", &self.cfg.realm())
    }

    /// The owner creates a document.
    fn create(&self, container: &str, slug: &str, content_type: &str, body: &str) {
        let host = self.base().strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        write!(
            stream,
            "POST {container} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\
             Slug: {slug}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            self.token(OWNER),
            body.len(),
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 201 "), "{answer}");
    }

    fn storage(&self, who: &str) -> Storage {
        Storage::new(self.base())
            .unwrap()
            .bearer(&self.token(who))
            .default_graph(UNION_DEFAULT_GRAPH)
    }
}

fn client() -> SignedHttp {
    SignedHttp::from_guard(&EgressGuard::deny_private().allow_host("127.0.0.1"))
}

/// The values of all solutions, sorted.
fn values(solutions: Relation) -> Vec<String> {
    let mut rows: Vec<_> = solutions
        .rows
        .iter()
        .map(|row| {
            let terms = row.iter().map(|t| t.as_ref().unwrap().to_string());
            terms.collect::<Vec<_>>().join(" ")
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn a_query_over_two_private_pods_gives_what_the_reader_may_read() {
    let alice = Pod::start(
        "<urn:trip> <urn:to> <urn:lisbon>, <urn:porto> .",
        "<urn:trip> <urn:to> <urn:secret> . <urn:lisbon> <urn:hotel> \"private\" .",
    );
    let bob = Pod::start(
        "<urn:lisbon> <urn:hotel> \"Rio\" . <urn:secret> <urn:hotel> \"never\" .",
        "<urn:porto> <urn:hotel> \"private\" .",
    );
    let query =
        "SELECT ?city ?hotel WHERE { <urn:trip> <urn:to> ?city . ?city <urn:hotel> ?hotel }";
    let ask = |who: &str| {
        let http = client()
            .with_storage(alice.storage(who))
            .with_storage(bob.storage(who));
        let members: Vec<_> = [&alice, &bob]
            .map(|pod| {
                let url = pod.endpoint();
                Member::discover(&url, Arc::new(http.endpoint(url.as_str())), &http).unwrap()
            })
            .into();
        let federation = Federation::new(&members).probing(&http, PatternProbeConfig::default());
        match federation.query(query).unwrap() {
            Answer::Solutions(solutions) => values(solutions),
            other => panic!("{other:?}"),
        }
    };

    assert_eq!(ask(READER), ["<urn:lisbon> \"Rio\""]);
    assert_eq!(ask(STRANGER), [""; 0]);
    assert_eq!(
        ask(OWNER),
        [
            "<urn:lisbon> \"Rio\"",
            "<urn:lisbon> \"private\"",
            "<urn:porto> \"private\"",
            "<urn:secret> \"never\"",
        ]
    );
}

#[test]
fn a_pod_takes_no_token_of_another_pod() {
    let shared = "<urn:s> <urn:p> <urn:o> .";
    let (alice, bob) = (Pod::start(shared, ""), Pod::start(shared, ""));
    let query = SubQuery::new("SELECT ?s { ?s ?p ?o }");
    let ask = |http: &SignedHttp, pod: &Pod| {
        let answer = http.endpoint(pod.endpoint()).execute(&query)?;
        Ok::<_, FedError>(parse_srj(&answer).unwrap())
    };
    let http = client().with_storage(alice.storage(READER));
    assert_eq!(values(ask(&http, &alice).unwrap()), ["<urn:s>"]);
    // Without a token the answer holds what everybody may read: nothing, and no error.
    assert_eq!(values(ask(&http, &bob).unwrap()), [""; 0]);
    let wrong = Storage::new(bob.base()).unwrap();
    let http = http.with_storage(wrong.bearer(&alice.token(READER)));
    let error = ask(&http, &bob).unwrap_err().to_string();
    assert!(error.contains("HTTP 401"), "{error}");
}
