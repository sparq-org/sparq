//! The pods of a [`World`] as LWS servers on this machine, with faults and a record of all
//! requests.

use crate::world::{person, Document, Pod, Readers, World};
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use spargebra::SparqlParser;
use sparq_core::percent;
use sparq_fedclient::{EgressGuard, SignedHttp, Storage, UNION_DEFAULT_GRAPH};
use sparq_lws_core::lws::{self, tokens, LwsConfig, LWS_CONTEXT};
use sparq_lws_core::store::{BodyCache, CompositeStore, InMemoryBlobStore, InMemorySparqClient};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

const EVERYONE: &str = "http://xmlns.com/foaf/0.1/Agent";

/// What a pod does wrong with every request.
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// Answers later.
    Late(Duration),
    /// Answers with this status only.
    Status(u16),
    /// Ends the connection in the middle of the body.
    CutOff,
}

/// One request to a pod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// The path, the query string and the body, percent-decoded.
    pub request: String,
    pub status: u16,
    pub answer: Bytes,
}

#[derive(Default)]
struct Wire {
    fault: Mutex<Option<Fault>>,
    exchanges: Mutex<Vec<Exchange>>,
}

struct Server {
    cfg: LwsConfig,
    /// The path of the access grant.
    grant: Mutex<Option<String>>,
    /// Without the faults and the record.
    app: Router,
    wire: Arc<Wire>,
}

/// Running pods. They stop when this is dropped.
pub struct Testbed {
    world: World,
    servers: Vec<Server>,
    runtime: tokio::runtime::Runtime,
}

impl Testbed {
    /// Starts one server for each pod of `world` and stores its documents and rights there.
    pub fn start(world: World) -> Testbed {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let started: Vec<_> = (0..world.pods.len())
            .map(|i| {
                let pod = world.pods[i].clone();
                runtime.spawn(async move {
                    let server = Server::start(i).await;
                    for document in &pod.documents {
                        server.create(document).await;
                    }
                    server.grant(&pod.contacts, &pod.documents).await;
                    server
                })
            })
            .collect();
        let servers = started
            .into_iter()
            .map(|server| runtime.block_on(server).expect("the pod starts"))
            .collect();
        Testbed {
            world,
            servers,
            runtime,
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// The URL of pod `pod`. That of a document is its name behind it.
    pub fn storage(&self, pod: usize) -> String {
        format!("{}/", self.servers[pod].cfg.base_url)
    }

    /// The SPARQL endpoint of pod `pod`.
    pub fn endpoint(&self, pod: usize) -> String {
        format!("{}/.lws/sparql", self.servers[pod].cfg.base_url)
    }

    /// The SPARQL endpoints of all pods, in order.
    pub fn endpoints(&self) -> Vec<String> {
        (0..self.servers.len()).map(|i| self.endpoint(i)).collect()
    }

    /// A client that signs in to every pod as `reader`, a WebID, and asks for the union of
    /// all graphs.
    pub fn client(&self, reader: &str) -> SignedHttp {
        let guard = EgressGuard::deny_private().allow_host("127.0.0.1");
        self.servers
            .iter()
            .fold(SignedHttp::from_guard(&guard), |client, server| {
                let storage = Storage::new(&server.cfg.base_url).expect("a URL on this machine");
                client.with_storage(
                    storage
                        .bearer(&server.token(reader))
                        .default_graph(UNION_DEFAULT_GRAPH),
                )
            })
    }

    /// Adds a document for its owner alone to a running pod.
    pub fn add_unreadable(&mut self, pod: usize, name: &str, triples: &str) {
        let document = Document {
            name: name.to_owned(),
            triples: triples.to_owned(),
            readers: Readers::Nobody,
        };
        self.runtime.block_on(self.servers[pod].create(&document));
        self.world.pods[pod].documents.push(document);
    }

    /// Lets others read a document from now on. Its owner always can.
    pub fn set_readers(&mut self, pod: usize, name: &str, readers: Readers) {
        self.document(pod, name).readers = readers;
        let Pod {
            contacts,
            documents,
        } = &self.world.pods[pod];
        self.runtime
            .block_on(self.servers[pod].grant(contacts, documents));
    }

    /// Replaces the content of a document.
    pub fn write(&mut self, pod: usize, name: &str, triples: &str) {
        self.document(pod, name).triples = triples.to_owned();
        let headers = [("content-type", "text/turtle"), ("if-match", "*")];
        let path = format!("/{name}");
        let request = self.servers[pod].send("PUT", &path, &headers, triples.to_owned());
        self.runtime.block_on(request);
    }

    /// Deletes a document.
    pub fn delete(&mut self, pod: usize, name: &str) {
        self.document(pod, name);
        self.world.pods[pod].documents.retain(|d| d.name != name);
        let path = format!("/{name}");
        let request = self.servers[pod].send("DELETE", &path, &[], String::new());
        self.runtime.block_on(request);
    }

    fn document(&mut self, pod: usize, name: &str) -> &mut Document {
        let mut documents = self.world.pods[pod].documents.iter_mut();
        documents
            .find(|d| d.name == name)
            .expect("the pod has the document")
    }

    /// Lets a pod fail from now on, or work again.
    pub fn set_fault(&self, pod: usize, fault: Option<Fault>) {
        *self.servers[pod].wire.fault.lock().unwrap() = fault;
    }

    /// The requests to each pod since the last call.
    pub fn take_exchanges(&self) -> Vec<Vec<Exchange>> {
        self.servers
            .iter()
            .map(|server| std::mem::take(&mut *server.wire.exchanges.lock().unwrap()))
            .collect()
    }

    /// The IRIs and strings that a pod was sent in `exchanges` and that are neither in the
    /// query `question` nor in a document of that pod, each with the index of the pod. The
    /// pod learned them from this client.
    pub fn disclosed(
        &self,
        question: &str,
        exchanges: &[Vec<Exchange>],
    ) -> BTreeSet<(usize, String)> {
        // Written out by the parser, because the question can use prefixes.
        let question = SparqlParser::new()
            .parse_query(question)
            .expect("the question is SPARQL")
            .to_string();
        let mut disclosed = BTreeSet::new();
        for (i, exchanges) in exchanges.iter().enumerate() {
            let documents = &self.world.pods[i].documents;
            for term in exchanges.iter().flat_map(|e| terms(&e.request)) {
                let own = || documents.iter().any(|d| d.triples.contains(term));
                if !question.contains(term) && !own() {
                    disclosed.insert((i, term.to_owned()));
                }
            }
        }
        disclosed
    }
}

/// The IRIs and strings in a query, with their brackets and quotes.
fn terms(query: &str) -> impl Iterator<Item = &str> {
    let mut rest = query;
    std::iter::from_fn(move || loop {
        rest = &rest[rest.find(['<', '"'])?..];
        let close = if rest.starts_with('<') { '>' } else { '"' };
        let end = 1 + rest[1..].find(close)?;
        let term = &rest[..=end];
        // `<` can also compare two values.
        let iri = close == '"' || !term.contains(char::is_whitespace);
        rest = &rest[if iri { end + 1 } else { 1 }..];
        if iri {
            return Some(term);
        }
    })
}

impl Server {
    async fn start(pod: usize) -> Server {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port");
        let address = listener.local_addr().expect("the address of the listener");
        let mut cfg = LwsConfig::new(&format!("http://{address}"));
        cfg.owner = Some(person(pod));
        let store = CompositeStore::with_body_cache(
            InMemorySparqClient::new(),
            InMemoryBlobStore::new(),
            BodyCache::new(0),
        );
        let app = lws::router(store, cfg.clone()).await.expect("a pod");
        let wire = Arc::<Wire>::default();
        let served = app.clone().layer(from_fn_with_state(wire.clone(), record));
        let never = std::future::pending();
        tokio::spawn(sparq_server::serve(listener, served, None, None, never));
        Server {
            cfg,
            grant: Mutex::default(),
            app,
            wire,
        }
    }

    fn token(&self, who: &str) -> String {
        tokens::mint(&self.cfg, who, "https://app.example/", &self.cfg.realm())
    }

    /// The owner creates a document.
    async fn create(&self, document: &Document) {
        let headers = [("content-type", "text/turtle"), ("slug", &document.name)];
        self.send("POST", "/", &headers, document.triples.clone())
            .await;
    }

    /// The owner lets the others read what [`Document::readers`] says, and nothing else.
    async fn grant(&self, contacts: &BTreeSet<usize>, documents: &[Document]) {
        let base = &self.cfg.base_url;
        let mut policies = Vec::new();
        for (readers, assignees) in [
            (Readers::Everyone, vec![EVERYONE.to_owned()]),
            (
                Readers::Contacts,
                contacts.iter().map(|&c| person(c)).collect(),
            ),
        ] {
            let documents = documents.iter().filter(|d| d.readers == readers);
            let targets: Vec<_> = documents
                .map(|d| format!("\"{base}/{}\"", d.name))
                .collect();
            for assignee in assignees {
                policies.push(format!(
                    r#"{{"type": "AccessPolicy", "assignee": "{assignee}", "action": ["read"],
                    "target": {{"type": "StorageResource", "value": [{}]}}, "constraint": []}}"#,
                    targets.join(", ")
                ));
            }
        }
        let grant = format!(
            r#"{{"@context": "{LWS_CONTEXT}", "type": "AccessGrant", "storage": "{base}/",
            "access": [{}]}}"#,
            policies.join(", ")
        );
        let old = self.grant.lock().unwrap().take();
        if let Some(old) = old {
            self.send("DELETE", &old, &[], String::new()).await;
        }
        let headers = [("content-type", "application/ld+json")];
        let answer = self.send("POST", "/.lws/grants/", &headers, grant).await;
        let url = answer.headers()[header::LOCATION].to_str().expect("a URL");
        *self.grant.lock().unwrap() = Some(url.trim_start_matches(base.as_str()).to_owned());
    }

    /// Sends a request of the owner, which has to succeed.
    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: String,
    ) -> Response {
        let owner = self.cfg.owner.as_deref().expect("every pod has an owner");
        let token = format!("Bearer {}", self.token(owner));
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in [("authorization", &token[..])].iter().chain(headers) {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body)).expect("a valid request");
        let answer = self.app.clone().oneshot(request).await;
        let answer = answer.unwrap_or_else(|never| match never {});
        assert!(answer.status().is_success(), "{method} {path}: {answer:?}");
        answer
    }
}

/// Keeps every request with its answer, and applies the fault of the pod.
async fn record(State(wire): State<Arc<Wire>>, request: Request, next: Next) -> Response {
    let (head, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let text = format!(
        "{} {} {}",
        head.method,
        head.uri,
        String::from_utf8_lossy(&body)
    );
    let fault = *wire.fault.lock().unwrap();
    let answer = match fault {
        Some(Fault::Status(status)) => StatusCode::from_u16(status)
            .expect("a status")
            .into_response(),
        Some(Fault::Late(time)) => {
            tokio::time::sleep(time).await;
            next.run(Request::from_parts(head, body.into())).await
        }
        Some(Fault::CutOff) | None => next.run(Request::from_parts(head, body.into())).await,
    };
    let (head, body) = answer.into_parts();
    let answer = to_bytes(body, usize::MAX).await.unwrap_or_default();
    wire.exchanges.lock().unwrap().push(Exchange {
        request: percent::decode(&text, true),
        status: head.status.as_u16(),
        answer: answer.clone(),
    });
    let body = if let Some(Fault::CutOff) = fault {
        let half = answer.slice(..answer.len() / 2);
        let end = std::io::Error::other("cut off");
        Body::from_stream(futures_util::stream::iter([Ok(half), Err(end)]))
    } else {
        answer.into()
    };
    Response::from_parts(head, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_are_iris_and_strings() {
        let query = "SELECT * { <urn:a> ?p \"b c\"@en FILTER(?x < 3 && ?y > 4 || ?z = <urn:d>) }";
        let found: Vec<_> = terms(query).collect();
        assert_eq!(found, ["<urn:a>", "\"b c\"", "<urn:d>"]);
        assert_eq!(terms("no terms < 3").count(), 0);
    }

    #[test]
    fn a_term_is_disclosed_if_neither_the_question_nor_the_pod_has_it() {
        let pods = Testbed::start(World::generate(1, 2));
        let sent = |request: &str| Exchange {
            request: request.to_owned(),
            status: 200,
            answer: Bytes::new(),
        };
        let question = "PREFIX : <urn:> SELECT * { ?s :q \"word\" }";
        let own = format!("<urn:q> \"word\" <{}> <urn:other>", person(1));
        let exchanges = [vec![], vec![sent(&own), sent("\"x\"")]];
        let disclosed: Vec<_> = pods.disclosed(question, &exchanges).into_iter().collect();
        let expected = [(1, "\"x\"".to_owned()), (1, "<urn:other>".to_owned())];
        assert_eq!(disclosed, expected);
    }
}
