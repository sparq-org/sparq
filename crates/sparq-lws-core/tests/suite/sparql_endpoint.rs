// sq-r1ei8: adversarial WAC-scoped dataset tests.
#![cfg(feature = "sparql-endpoint")]

use crate::common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{Request, Response, StatusCode};
use common::{jwks_provider, mint_access_token, mint_dpop_proof, KeyKit, BASE_URL, ISSUER, WEBID};
use serde_json::Value;
use solid_oidc_verifier::config::VerifierConfig;
use solid_oidc_verifier::replay::InMemoryReplayStore;
use solid_oidc_verifier::verifier::Verifier;
use sparq_lws_core::app::{build_router, build_router_with_overload, AppState, OverloadConfig};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::ldp::handler::LdpState;
use sparq_lws_core::overload::AdmissionControl;
use sparq_lws_core::store::{
    BlobEntry, BlobError, BlobStore, BodyCache, CompositeStore, DeleteOutcome, InMemoryBlobStore,
    InMemorySparqClient, InMemoryStoreLimits, ResourceMeta, SparqClient, SparqError, Store,
};
use sparq_lws_core::SparqlLimits;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tower::ServiceExt;

const ROOT: &str = "https://pod.example/";
const BOB: &str = "https://id.example/bob#me";
const UNION: &str = "http://www.w3.org/ns/solid/sparql#union-default-graph";

type MemoryStore = CompositeStore<InMemorySparqClient, InMemoryBlobStore>;

/// The requests a harness admits at a time.
const ADMITTED: usize = 64;

struct Harness {
    app: axum::Router,
    admission: AdmissionControl,
    issuer_key: KeyKit,
    client_key: KeyKit,
}

impl Harness {
    /// The root, its owner ACL and one readable resource.
    async fn seeded() -> MemoryStore {
        let store = MemoryStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        Self::seed(&store).await;
        store
    }

    async fn seed(store: &impl Store) {
        store
            .write(ROOT, Bytes::new(), "text/turtle")
            .await
            .expect("seed root container");
        seed_acl(
            store,
            "https://pod.example/.acl",
            &format!(
                r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization; acl:agent <{WEBID}>;
  acl:accessTo <{ROOT}>; acl:default <{ROOT}>;
  acl:mode acl:Read, acl:Write, acl:Control."#
            ),
        )
        .await;
        store
            .create_in_container(
                ROOT,
                "https://pod.example/a",
                Bytes::from_static(b"<urn:a> <urn:p> \"visible\" ."),
                "text/turtle",
            )
            .await
            .expect("seed readable resource");
    }

    async fn new(with_secret: bool, with_broken_acl: bool) -> Self {
        let store = Self::seeded().await;

        if with_secret {
            store
                .create_in_container(
                    ROOT,
                    "https://pod.example/b",
                    Bytes::from_static(b"<urn:b> <urn:p> \"secret\" ."),
                    "text/turtle",
                )
                .await
                .expect("seed unreadable resource");
            seed_acl(
                &store,
                "https://pod.example/b.acl",
                &format!(
                    r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#bob> a acl:Authorization; acl:agent <{BOB}>;
  acl:accessTo <https://pod.example/b>; acl:mode acl:Read."#
                ),
            )
            .await;
        }

        if with_broken_acl {
            store
                .create_in_container(
                    ROOT,
                    "https://pod.example/broken",
                    Bytes::from_static(b"<urn:broken> <urn:p> \"must-not-appear\" ."),
                    "text/turtle",
                )
                .await
                .expect("seed resource governed by broken ACL");
            store
                .write(
                    "https://pod.example/broken.acl",
                    Bytes::from_static(b"this is not Turtle"),
                    "text/turtle",
                )
                .await
                .expect("store deliberately malformed ACL fixture");
        }

        Self::over(store)
    }

    fn over(store: impl Store + 'static) -> Self {
        Self::with_limits(store, SparqlLimits::default())
    }

    fn with_limits(store: impl Store + 'static, limits: SparqlLimits) -> Self {
        let issuer_key = KeyKit::generate();
        let client_key = KeyKit::generate();
        let config = VerifierConfig::new(vec![ISSUER.to_owned()], BASE_URL);
        let replay = InMemoryReplayStore::with_window(config.replay_ttl());
        let verifier = Verifier::new(config, jwks_provider(&issuer_key), replay)
            .expect("valid verifier fixture");
        let auth = AuthContext::new(verifier, BASE_URL);
        let mut ldp = LdpState::new(store, BASE_URL);
        ldp.set_sparql_limits(limits).expect("valid query limits");
        let overload = OverloadConfig::new(ADMITTED, None);
        Self {
            admission: overload.admission.clone(),
            app: build_router_with_overload(AppState::new(auth, ldp), overload),
            issuer_key,
            client_key,
        }
    }

    async fn request(
        &self,
        method: &str,
        uri: &str,
        content_type: Option<&str>,
        accept: Option<&str>,
        body: Body,
    ) -> Response<Body> {
        let access = mint_access_token(&self.issuer_key, &self.client_key.thumbprint);
        // The native verifier intentionally binds ordinary DPoP to the request
        // path (query excluded), matching the production auth middleware.
        let path = uri.split('?').next().expect("URI always has a path");
        let proof = mint_dpop_proof(
            &self.client_key,
            method,
            &format!("{BASE_URL}{path}"),
            &access,
        );
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("DPoP {access}"))
            .header("dpop", proof);
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        if let Some(accept) = accept {
            request = request.header("accept", accept);
        }
        self.app
            .clone()
            .oneshot(request.body(body).expect("valid request"))
            .await
            .expect("router is infallible")
    }

    async fn direct_query(&self, query: &str) -> Response<Body> {
        self.request(
            "POST",
            "/sparql",
            Some("application/sparql-query"),
            None,
            Body::from(query.to_owned()),
        )
        .await
    }
}

async fn seed_acl(store: &impl Store, iri: &str, body: &str) {
    store
        .write(iri, Bytes::from(body.to_owned()), "text/turtle")
        .await
        .expect("seed ACL");
}

async fn json(response: Response<Body>) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("buffer response");
    serde_json::from_slice(&bytes).expect("SPARQL results JSON")
}

fn binding_values<'a>(document: &'a Value, variable: &str) -> Vec<&'a str> {
    document["results"]["bindings"]
        .as_array()
        .expect("bindings array")
        .iter()
        .map(|row| row[variable]["value"].as_str().expect("bound string value"))
        .collect()
}

#[tokio::test]
async fn direct_no_leak_matches_ldp_get_authorization() {
    let harness = Harness::new(true, true).await;

    let readable = harness
        .request("GET", "/a", None, None, Body::empty())
        .await;
    let secret = harness
        .request("GET", "/b", None, None, Body::empty())
        .await;
    let broken = harness
        .request("GET", "/broken", None, None, Body::empty())
        .await;
    assert_eq!(readable.status(), StatusCode::OK);
    assert_eq!(secret.status(), StatusCode::FORBIDDEN);
    assert_eq!(broken.status(), StatusCode::FORBIDDEN);

    let rows = json(
        harness
            .direct_query("SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?o } } ORDER BY ?g")
            .await,
    )
    .await;
    assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);

    let named_secret = json(
        harness
            .direct_query("SELECT ?s WHERE { GRAPH <https://pod.example/b> { ?s ?p ?o } }")
            .await,
    )
    .await;
    assert!(binding_values(&named_secret, "s").is_empty());

    let broken_acl = json(
        harness
            .direct_query("ASK { GRAPH <https://pod.example/broken> { <urn:broken> <urn:p> ?o } }")
            .await,
    )
    .await;
    assert_eq!(
        broken_acl["boolean"], false,
        "malformed ACL must exclude data"
    );
}

/// Records of the LWS surface (a linkset record, a service record) that a legacy edge lists are
/// no graphs of the dataset, even when they hold RDF the requester could otherwise read.
#[tokio::test]
async fn lws_records_are_no_graphs() {
    let store = Harness::seeded().await;
    let service = "https://pod.example/.lws/";
    store
        .create_in_container(ROOT, service, Bytes::new(), "text/turtle")
        .await
        .expect("seed the service container");
    for (parent, key) in [
        (ROOT, "https://pod.example/a.meta"),
        (ROOT, "https://pod.example/.META"),
        (service, "https://pod.example/.lws/g1"),
    ] {
        store
            .create_in_container(
                parent,
                key,
                Bytes::from(format!("<urn:r> <urn:p> \"{key}\" .")),
                "text/turtle",
            )
            .await
            .expect("seed a record listed by an edge");
    }
    let harness = Harness::over(store);
    let rows = json(
        harness
            .direct_query("SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?o } } ORDER BY ?g")
            .await,
    )
    .await;
    assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);
}

// Dataset assembly must not erase the request's VERSION contract.
#[tokio::test]
async fn endpoint_preserves_version_ebv_and_rejects_unknown_labels() {
    let harness = Harness::new(false, false).await;
    for (version, expected) in [("1.1", true), ("1.2", false)] {
        let query = format!("VERSION '{version}' ASK {{ FILTER(!\"z\"^^<http://www.w3.org/2001/XMLSchema#boolean>) }}");
        let response = harness.direct_query(&query).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json(response).await["boolean"], expected);
    }
    for prologue in ["VERSION 'bogus'", "VERSION '1.1' VERSION '1.2'"] {
        assert_eq!(
            harness
                .direct_query(&format!("{prologue} ASK {{}}"))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn negation_cannot_distinguish_an_unreadable_resource_from_absence() {
    let with_secret = Harness::new(true, false).await;
    let without_secret = Harness::new(false, false).await;
    let query = "ASK { FILTER NOT EXISTS { GRAPH ?g { <urn:b> ?p ?o } } }";

    let present = json(with_secret.direct_query(query).await).await;
    let absent = json(without_secret.direct_query(query).await).await;
    assert_eq!(present["boolean"], true);
    assert_eq!(
        present, absent,
        "unreadable and absent must be observationally equal"
    );

    // Pin the design record's bare-default probe too: the standing default is
    // empty regardless of what named resources exist.
    let bare = json(
        with_secret
            .direct_query("ASK { FILTER NOT EXISTS { <urn:b> ?p ?o } }")
            .await,
    )
    .await;
    assert_eq!(bare["boolean"], true);
}

async fn assert_bad_request(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.headers()["content-type"],
        "text/plain; charset=utf-8"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(!body.is_empty());
}

#[tokio::test]
async fn solid_refuses_describe_of_a_visible_resource() {
    let harness = Harness::new(false, false).await;
    let response = harness
        .direct_query(&format!("DESCRIBE <urn:a> FROM <{UNION}>"))
        .await;
    assert_bad_request(response).await;
}

#[tokio::test]
async fn form_post_requires_an_absent_or_empty_uri_query() {
    let harness = Harness::new(false, false).await;
    let post = |uri| {
        harness.request(
            "POST",
            uri,
            Some("application/x-www-form-urlencoded"),
            None,
            Body::from("query=ASK+%7B%7D"),
        )
    };
    for uri in ["/sparql", "/sparql?"] {
        let response = post(uri).await;
        assert_eq!(
            response.headers()["content-type"],
            "application/sparql-results+json"
        );
        assert_eq!(json(response).await["boolean"], true, "{uri}");
    }
    assert_bad_request(post("/sparql?ignored=1").await).await;
}

#[tokio::test]
async fn protocol_get_form_post_construct_and_union_default_are_live() {
    let harness = Harness::new(false, false).await;
    let encoded = form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "query",
            "SELECT ?s WHERE { GRAPH <https://pod.example/a> { ?s <urn:p> ?o } }",
        )
        .finish();
    let get = harness
        .request(
            "GET",
            &format!("/sparql?{encoded}"),
            None,
            Some("application/sparql-results+json"),
            Body::empty(),
        )
        .await;
    assert_eq!(binding_values(&json(get).await, "s"), ["urn:a"]);

    let form = form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "query",
            &format!("ASK FROM <{UNION}> {{ <urn:a> <urn:p> \"visible\" }}"),
        )
        .finish();
    let ask = harness
        .request(
            "POST",
            "/sparql",
            Some("application/x-www-form-urlencoded"),
            None,
            Body::from(form),
        )
        .await;
    assert_eq!(json(ask).await["boolean"], true);

    let default_only = form_urlencoded::Serializer::new(String::new())
        .append_pair("query", "ASK { GRAPH ?g { <urn:a> <urn:p> \"visible\" } }")
        .append_pair("default-graph-uri", "https://pod.example/a")
        .finish();
    let default_only = harness
        .request(
            "POST",
            "/sparql",
            Some("application/x-www-form-urlencoded"),
            None,
            Body::from(default_only),
        )
        .await;
    assert_eq!(
        json(default_only).await["boolean"],
        false,
        "a protocol default-graph override must leave the named set empty"
    );

    let construct = harness
        .request(
            "POST",
            "/sparql",
            Some("application/sparql-query"),
            Some("application/n-triples"),
            Body::from(
                "CONSTRUCT { ?s <urn:q> ?o } WHERE { GRAPH <https://pod.example/a> { ?s <urn:p> ?o } }",
            ),
        )
        .await;
    assert_eq!(construct.status(), StatusCode::OK);
    assert_eq!(construct.headers()["content-type"], "application/n-triples");
    let body = to_bytes(construct.into_body(), usize::MAX)
        .await
        .expect("buffer CONSTRUCT result");
    assert_eq!(body.as_ref(), b"<urn:a> <urn:q> \"visible\" .\n");

    let unsupported_graph_format = harness
        .request(
            "POST",
            "/sparql",
            Some("application/sparql-query"),
            Some("text/turtle"),
            Body::from("CONSTRUCT { <urn:a> <urn:p> ?o } WHERE { GRAPH <https://pod.example/a> { <urn:a> <urn:p> ?o } }"),
        )
        .await;
    assert_eq!(
        unsupported_graph_format.status(),
        StatusCode::NOT_ACCEPTABLE
    );
    // A zero weight in any spelling, or one that is not a valid qvalue, refuses the only format
    // the endpoint produces (RFC 9110 section 12.4.2).
    for refused in [
        "application/n-triples;q=0.0",
        "application/n-triples; Q=0.000",
        "*/*;q=2",
    ] {
        let response = harness
            .request(
                "POST",
                "/sparql",
                Some("application/sparql-query"),
                Some(refused),
                Body::from("CONSTRUCT { <urn:a> <urn:p> ?o } WHERE { GRAPH <https://pod.example/a> { <urn:a> <urn:p> ?o } }"),
            )
            .await;
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE, "{refused}");
    }

    let hidden_union_graph = json(
        harness
            .direct_query(&format!("ASK {{ GRAPH <{UNION}> {{ ?s ?p ?o }} }}"))
            .await,
    )
    .await;
    assert_eq!(
        hidden_union_graph["boolean"], false,
        "the union opt-in must not leak into GRAPH ?g enumeration"
    );
}

/// A blob store that records every key `get` is asked for.
struct RecordingBlob {
    inner: InMemoryBlobStore,
    gets: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl BlobStore for RecordingBlob {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.gets.lock().unwrap().push(key.to_owned());
        self.inner.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn delete_if_unchanged(
        &self,
        key: &str,
        expected_generation: u64,
    ) -> Result<bool, BlobError> {
        self.inner
            .delete_if_unchanged(key, expected_generation)
            .await
    }
}

#[tokio::test]
async fn query_never_fetches_readable_non_rdf_bodies() {
    // RDF eligibility is decided from the authorized METADATA before any byte fetch: a readable
    // image must not be pulled from the blob store just to be discarded on every query.
    let gets = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let store = CompositeStore::with_body_cache(
        InMemorySparqClient::new(),
        RecordingBlob {
            inner: InMemoryBlobStore::new(),
            gets: std::sync::Arc::clone(&gets),
        },
        BodyCache::disabled(),
    );
    store
        .write(ROOT, Bytes::new(), "text/turtle")
        .await
        .expect("seed root container");
    store
        .write(
            "https://pod.example/.acl",
            Bytes::from(format!(
                r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization; acl:agent <{WEBID}>;
  acl:accessTo <{ROOT}>; acl:default <{ROOT}>;
  acl:mode acl:Read, acl:Write, acl:Control."#
            )),
            "text/turtle",
        )
        .await
        .expect("seed ACL");
    store
        .create_in_container(
            ROOT,
            "https://pod.example/a",
            Bytes::from_static(b"<urn:a> <urn:p> \"visible\" ."),
            "text/turtle",
        )
        .await
        .expect("seed RDF resource");
    let image = store
        .create_in_container(
            ROOT,
            "https://pod.example/photo.png",
            Bytes::from(vec![0x89u8; 4096]),
            "image/png",
        )
        .await
        .expect("seed non-RDF resource");
    let rdf = store.meta("https://pod.example/a").await.unwrap().unwrap();

    let issuer_key = KeyKit::generate();
    let client_key = KeyKit::generate();
    let config = VerifierConfig::new(vec![ISSUER.to_owned()], BASE_URL);
    let replay = InMemoryReplayStore::with_window(config.replay_ttl());
    let verifier = Verifier::new(config, jwks_provider(&issuer_key), replay).unwrap();
    let app = build_router(AppState::new(
        AuthContext::new(verifier, BASE_URL),
        LdpState::new(store, BASE_URL),
    ));

    gets.lock().unwrap().clear();
    let access = mint_access_token(&issuer_key, &client_key.thumbprint);
    let proof = mint_dpop_proof(&client_key, "POST", &format!("{BASE_URL}/sparql"), &access);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/sparql")
                .header("authorization", format!("DPoP {access}"))
                .header("dpop", proof)
                .header("content-type", "application/sparql-query")
                .body(Body::from(
                    "SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?o } }".to_owned(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let rows = json(response).await;
    assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);

    let gets = gets.lock().unwrap();
    assert!(
        gets.contains(&rdf.blob_key),
        "the readable RDF resource is fetched and loaded"
    );
    assert!(
        !gets.contains(&image.blob_key),
        "a readable non-RDF body must not be fetched by a SPARQL query (gets: {gets:?})"
    );
}

/// A [`SparqClient`] that, once `churn` is set, answers every `get_meta` of `churn_iri` with a
/// brand-new version whose blob does not exist — exactly what a reader observes while that resource
/// is rewritten (and its previous bytes reclaimed) during every one of its byte fetches. The
/// listing of `unlisted` fails meanwhile.
struct ChurningSparq {
    unlisted: &'static str,
    inner: InMemorySparqClient,
    churn_iri: &'static str,
    churn: std::sync::Arc<std::sync::atomic::AtomicBool>,
    version: std::sync::atomic::AtomicU64,
}

#[async_trait::async_trait]
impl SparqClient for ChurningSparq {
    async fn fold_appends(
        &self,
        iri: &str,
        expected: &ResourceMeta,
        blob_key: &str,
    ) -> Result<bool, SparqError> {
        self.inner.fold_appends(iri, expected, blob_key).await
    }

    async fn publish_append(&self, iri: &str, key: &str, blob_key: &str) -> Result<(), SparqError> {
        self.inner.publish_append(iri, key, blob_key).await
    }

    fn lifecycle(&self) -> std::sync::Arc<sparq_lws_core::store::Lifecycle> {
        self.inner.lifecycle()
    }

    fn call_timeout(&self) -> std::time::Duration {
        self.inner.call_timeout()
    }

    fn raises_markers(&self) -> bool {
        self.inner.raises_markers()
    }

    async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
        self.inner.raise_marker(iri, value).await
    }

    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &sparq_lws_core::store::LifecycleGuard,
    ) -> Result<(), SparqError> {
        self.inner.reset_marker(iri, value, lease).await
    }

    async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
        self.inner.begin_reclaim(blob_key).await
    }

    async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
        self.inner.end_reclaim(blob_key).await
    }

    async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
        self.inner.reclaiming().await
    }

    async fn delete_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<Option<String>, SparqError> {
        self.inner.delete_resource(iri, parent).await
    }

    async fn list_children_within(
        &self,
        container: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<String>>, SparqError> {
        self.inner.list_children_within(container, max_bytes).await
    }

    fn exclusive(&self) -> Result<(), SparqError> {
        self.inner.exclusive()
    }
    async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
        let mut meta = self.inner.get_meta(iri).await?;
        if iri == self.churn_iri && self.churn.load(std::sync::atomic::Ordering::SeqCst) {
            let n = self
                .version
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            meta.blob_key = format!("churned-{n}");
            meta.etag = format!("\"churned-{n}\"");
        }
        Ok(meta)
    }
    async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        self.inner.put_meta(iri, meta).await
    }
    async fn replace_meta(
        &self,
        iri: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.inner.replace_meta(iri, meta).await
    }
    async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
        self.inner.exists(iri).await
    }
    async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
        self.inner.delete_meta(iri).await
    }
    async fn delete_meta_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<DeleteOutcome, SparqError> {
        self.inner.delete_meta_if_empty(iri, parent).await
    }
    async fn create_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<(), SparqError> {
        self.inner.create_child(container, child, meta).await
    }
    async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
        self.inner.remove_child(container, child).await
    }
    async fn fence(&self, fence: &sparq_lws_core::store::Fence) -> Result<(), SparqError> {
        self.inner.fence(fence).await
    }
    async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
        if container == self.unlisted && self.churn.load(Ordering::SeqCst) {
            return Err(SparqError::Backend("opaque listing diagnostic".into()));
        }
        self.inner.list_children(container).await
    }
    async fn referenced_blob_keys(&self) -> Result<std::collections::HashSet<String>, SparqError> {
        self.inner.referenced_blob_keys().await
    }
}

#[tokio::test]
async fn a_governing_acl_that_keeps_changing_fails_the_query_instead_of_dropping_graphs() {
    // If the governing ACL is rewritten under every authorization attempt, the walk surfaces
    // `ResourceChanged`. That must never be read as a denial (a readable graph silently missing from
    // a 200 answer — wrong counts, false ASK): the bounded restarts run out and the query is a 503.
    const ROOT_ACL: &str = "https://pod.example/.acl";
    let churn = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let store = CompositeStore::with_body_cache(
        ChurningSparq {
            unlisted: "",
            inner: InMemorySparqClient::new(),
            churn_iri: ROOT_ACL,
            churn: std::sync::Arc::clone(&churn),
            version: std::sync::atomic::AtomicU64::new(0),
        },
        InMemoryBlobStore::new(),
        BodyCache::disabled(),
    );
    store
        .write(ROOT, Bytes::new(), "text/turtle")
        .await
        .expect("seed root container");
    store
        .write(
            ROOT_ACL,
            Bytes::from(format!(
                r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization; acl:agent <{WEBID}>;
  acl:accessTo <{ROOT}>; acl:default <{ROOT}>;
  acl:mode acl:Read, acl:Write, acl:Control."#
            )),
            "text/turtle",
        )
        .await
        .expect("seed ACL");
    store
        .create_in_container(
            ROOT,
            "https://pod.example/a",
            Bytes::from_static(b"<urn:a> <urn:p> \"visible\" ."),
            "text/turtle",
        )
        .await
        .expect("seed RDF resource");

    let issuer_key = KeyKit::generate();
    let client_key = KeyKit::generate();
    let config = VerifierConfig::new(vec![ISSUER.to_owned()], BASE_URL);
    let replay = InMemoryReplayStore::with_window(config.replay_ttl());
    let verifier = Verifier::new(config, jwks_provider(&issuer_key), replay).unwrap();
    let app = build_router(AppState::new(
        AuthContext::new(verifier, BASE_URL),
        LdpState::new(store, BASE_URL),
    ));
    let query = |app: axum::Router| {
        let access = mint_access_token(&issuer_key, &client_key.thumbprint);
        let proof = mint_dpop_proof(&client_key, "POST", &format!("{BASE_URL}/sparql"), &access);
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sparql")
                    .header("authorization", format!("DPoP {access}"))
                    .header("dpop", proof)
                    .header("content-type", "application/sparql-query")
                    .body(Body::from(
                        "SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?o } }".to_owned(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    // Stable ACL: the owner sees the graph.
    let rows = json(query(app.clone()).await).await;
    assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);

    // ACL churning under every attempt: a retryable 503, never a 200 missing the graph.
    churn.store(true, std::sync::atomic::Ordering::SeqCst);
    let response = query(app.clone()).await;
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "an ACL race must fail the query, not silently exclude a readable graph"
    );
    assert!(response.headers().contains_key("retry-after"));

    // LDP GET under the same churn: the error propagates out of authorization (never a 401/403
    // denial), `serve_read`'s bounded restart runs out, and the read is the same retryable 503.
    let access = mint_access_token(&issuer_key, &client_key.thumbprint);
    let proof = mint_dpop_proof(&client_key, "GET", &format!("{BASE_URL}/a"), &access);
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/a")
                .header("authorization", format!("DPoP {access}"))
                .header("dpop", proof)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// Holds each read of a body that names `<urn:held>` until it is released, and counts the reads of
/// `<urn:later>`, which a query reaches next.
struct Holding {
    armed: AtomicBool,
    later: AtomicUsize,
    entered: Semaphore,
    release: Semaphore,
}

impl Holding {
    async fn read_started(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.entered.acquire())
            .await
            .expect("the query reads the held document")
            .unwrap()
            .forget();
    }
}

impl Default for Holding {
    fn default() -> Self {
        Self {
            armed: AtomicBool::new(false),
            later: AtomicUsize::new(0),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}

struct HoldingBlob {
    inner: InMemoryBlobStore,
    holding: Arc<Holding>,
}

#[async_trait::async_trait]
impl BlobStore for HoldingBlob {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        let body = self.inner.get(key).await?;
        if self.holding.armed.load(Ordering::SeqCst) && body.starts_with(b"<urn:held>") {
            self.holding.entered.add_permits(1);
            self.holding.release.acquire().await.unwrap().forget();
        }
        if body.starts_with(b"<urn:later>") {
            self.holding.later.fetch_add(1, Ordering::SeqCst);
        }
        Ok(body)
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.inner.delete_if_unchanged(key, generation).await
    }
}

const GENERATIONS: &str = "SELECT ?n WHERE { GRAPH ?g { ?s <urn:generation> ?n } } ORDER BY ?g";

impl Harness {
    /// `/first` and `/held` at generation 0, the second behind the returned hold.
    async fn holding(limits: SparqlLimits) -> (Arc<Self>, Arc<Holding>) {
        let holding = Arc::<Holding>::default();
        let store = CompositeStore::with_body_cache(
            InMemorySparqClient::new(),
            HoldingBlob {
                inner: InMemoryBlobStore::new(),
                holding: Arc::clone(&holding),
            },
            BodyCache::disabled(),
        );
        Self::seed(&store).await;
        let harness = Arc::new(Self::with_limits(store, limits));
        for name in ["first", "held"] {
            harness.write_generation(name, 0).await;
        }
        holding.armed.store(true, Ordering::SeqCst);
        (harness, holding)
    }

    /// Replace `/{name}`. A write that a query keeps waiting fails the test.
    async fn write_generation(&self, name: &str, generation: u8) {
        let body = format!("<urn:{name}> <urn:generation> {generation} .");
        let path = format!("/{name}");
        let write = self.request("PUT", &path, Some("text/turtle"), None, Body::from(body));
        let response = tokio::time::timeout(Duration::from_secs(5), write)
            .await
            .expect("a query must not keep a write waiting");
        assert!(response.status().is_success(), "{}", response.status());
    }

    fn spawn_query(self: &Arc<Self>, query: &'static str) -> JoinHandle<Response<Body>> {
        let harness = Arc::clone(self);
        tokio::spawn(async move { harness.direct_query(query).await })
    }
}

/// `/many`: a thousand statements to combine.
async fn write_many(harness: &Harness) {
    let mut many = String::new();
    for n in 0..1000 {
        many.push_str(&format!("<urn:s{n}> <urn:p> <urn:o{n}> .\n"));
    }
    let created = harness
        .request("PUT", "/many", Some("text/turtle"), None, Body::from(many))
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_proceed_while_a_query_evaluates() {
    let limits = SparqlLimits {
        timeout: Some(Duration::from_secs(2)),
        ..Default::default()
    };
    let (harness, holding) = Harness::holding(limits).await;
    write_many(&harness).await;
    // Few rows at a time, and long past the deadline in a test build.
    let query = harness.spawn_query(
        "SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?a <urn:p> ?b . ?c <urn:p> ?d \
         FILTER(SHA512(SHA512(SHA512(SHA512(CONCAT(STR(?a), STR(?d)))))) = STR(?b)) } }",
    );
    // `/held` is the last resource but `/many` that the view reads.
    holding.read_started().await;
    holding.release.add_permits(1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    harness.write_generation("first", 1).await;
    assert!(!query.is_finished(), "the write overtook the evaluation");
    assert_eq!(query.await.unwrap().status(), StatusCode::GATEWAY_TIMEOUT);
    // The engine has yet to reach its next check. Until then the request counts as admitted.
    let free = std::iter::from_fn(|| harness.admission.try_admit_for_test());
    assert_eq!(free.collect::<Vec<_>>().len(), ADMITTED - 1);
}

/// With no working limit set, only its deadline ends an evaluation. The engine then grows the
/// output of a cross product step by step instead of reserving all of it.
#[tokio::test]
async fn a_default_query_past_memory_ends_at_its_deadline() {
    let limits = SparqlLimits {
        timeout: Some(Duration::from_secs(3)),
        ..Default::default()
    };
    let harness = Harness::with_limits(Harness::seeded().await, limits);
    write_many(&harness).await;
    let cross = "SELECT ?a WHERE { GRAPH ?g { ?a <urn:p> ?b . ?c <urn:p> ?d . ?e <urn:p> ?f } }";
    let response = harness.direct_query(cross).await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
}

#[tokio::test]
async fn an_evaluation_or_response_past_the_working_limit_is_refused() {
    let limits = SparqlLimits {
        max_working_bytes: Some(400_000),
        ..Default::default()
    };
    let harness = Harness::with_limits(Harness::seeded().await, limits);
    write_many(&harness).await;
    // Every solution of a SELECT response names its variables.
    let subjects =
        |name: &str| format!("SELECT ?{name} WHERE {{ GRAPH ?g {{ ?{name} <urn:p> ?o }} }}");
    let cross = "SELECT ?a WHERE { GRAPH ?g { ?a <urn:p> ?b . ?c <urn:p> ?d } }";
    for past in [cross.to_owned(), subjects(&"s".repeat(500))] {
        let response = harness.direct_query(&past).await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{past}");
        let detail = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(detail.as_ref(), b"query working set limit exceeded");
    }
    let rows = json(harness.direct_query(&subjects("s")).await).await;
    assert_eq!(binding_values(&rows, "s").len(), 1001);
}

#[tokio::test]
async fn narrow_rows_count_against_the_working_limit_at_their_size_in_memory() {
    // One visible urn:p triple joins the thousand from /many. A plain count
    // can fold the product. Comparing subjects requires both sides of each pair.
    let pairs = "?a <urn:p> ?b . ?c <urn:p> ?d";
    let folded = format!("SELECT (COUNT(*) AS ?n) FROM <{UNION}> WHERE {{ {pairs} }}");
    let materialized =
        format!("SELECT (COUNT(*) AS ?n) FROM <{UNION}> WHERE {{ {pairs} FILTER(?a != ?c) }}");
    // A million rows of at most four ids: up to 16 MB of ids, 32 MB of rows.
    for (max_working_bytes, status) in [
        (24 << 20, StatusCode::PAYLOAD_TOO_LARGE),
        (64 << 20, StatusCode::OK),
    ] {
        let limits = SparqlLimits {
            max_working_bytes: Some(max_working_bytes),
            ..Default::default()
        };
        let harness = Harness::with_limits(Harness::seeded().await, limits);
        write_many(&harness).await;
        let rows = json(harness.direct_query(&folded).await).await;
        assert_eq!(binding_values(&rows, "n"), ["1002001"]);

        let response = harness.direct_query(&materialized).await;
        assert_eq!(response.status(), status);
        if status == StatusCode::OK {
            assert_eq!(binding_values(&json(response).await, "n"), ["1001000"]);
        } else {
            let detail = to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(detail.as_ref(), b"query working set limit exceeded");
        }
    }
}

#[tokio::test]
async fn collecting_a_view_counts_the_listed_names_against_the_working_limit() {
    for (length, status) in [(1, StatusCode::OK), (2000, StatusCode::PAYLOAD_TOO_LARGE)] {
        let store = Harness::seeded().await;
        // Not RDF, so no document of the view.
        let image = format!("{ROOT}{}", "n".repeat(length));
        store
            .create_in_container(ROOT, &image, Bytes::from_static(b"\x89"), "image/png")
            .await
            .unwrap();
        let limits = SparqlLimits {
            max_working_bytes: Some(4000),
            ..Default::default()
        };
        let harness = Harness::with_limits(store, limits);
        assert_eq!(harness.direct_query("ASK {}").await.status(), status);
    }
}

/// No count of resources or RDF bytes refuses a query unless the operator sets one.
#[tokio::test]
async fn a_default_query_answers_over_any_number_of_resources_and_bytes() {
    let room = InMemoryStoreLimits::new(256 << 20, 20_000);
    let store = CompositeStore::new(
        InMemorySparqClient::with_limits(room),
        InMemoryBlobStore::with_limits(room),
    );
    Harness::seed(&store).await;
    // More than the LWS defaults admit of either.
    let large = format!("#{}\n<urn:b> <urn:p> 1 .", " ".repeat(64 << 20));
    let documents = std::iter::once(large).chain((0..10_000).map(|_| String::new()));
    for (n, body) in documents.enumerate() {
        store
            .create_in_container(ROOT, &format!("{ROOT}d{n}"), body.into(), "text/turtle")
            .await
            .unwrap();
    }
    let limits = SparqlLimits {
        // The deadline is not what this is about, and a test build is slow.
        timeout: None,
        ..Default::default()
    };
    let harness = Harness::with_limits(store, limits);
    let rows = json(harness.direct_query(VISIBLE).await).await;
    assert_eq!(
        binding_values(&rows, "g"),
        ["https://pod.example/a", "https://pod.example/d0"]
    );
}

#[tokio::test]
async fn a_query_overlapped_by_writes_answers_from_one_generation() {
    let (harness, holding) = Harness::holding(SparqlLimits::default()).await;
    let query = harness.spawn_query(GENERATIONS);
    // The view holds generation 0 of `/first` and has not finished reading `/held`.
    holding.read_started().await;
    harness.write_generation("first", 1).await;
    harness.write_generation("held", 1).await;
    holding.release.add_permits(2);
    let rows = json(query.await.unwrap()).await;
    assert_eq!(binding_values(&rows, "n"), ["1", "1"]);
}

#[tokio::test]
async fn a_repeatedly_overlapped_query_holds_writes_for_its_barrier_budget_only() {
    let shorter = SparqlLimits {
        barrier_budget: Some(Duration::from_millis(200)),
        ..Default::default()
    };
    for limits in [shorter, SparqlLimits::default()] {
        holds_writes_for_its_barrier_budget_only(limits).await;
    }
}

async fn holds_writes_for_its_barrier_budget_only(limits: SparqlLimits) {
    let (harness, holding) = Harness::holding(limits).await;
    let query = harness.spawn_query(GENERATIONS);
    for generation in 1..=2 {
        holding.read_started().await;
        harness.write_generation("first", generation).await;
        holding.release.add_permits(1);
    }
    // The third attempt keeps writes waiting, and its read of `/held` never returns.
    holding.read_started().await;
    harness.write_generation("first", 3).await;
    let refused = tokio::time::timeout(Duration::from_secs(5), query)
        .await
        .expect("a stalled view ends with its barrier budget")
        .unwrap();
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers()["retry-after"], "5");

    holding.armed.store(false, Ordering::SeqCst);
    let rows = json(harness.direct_query(GENERATIONS).await).await;
    assert_eq!(binding_values(&rows, "n"), ["3", "0"]);
}

#[tokio::test]
async fn without_a_barrier_budget_a_query_holds_writes_until_its_view_is_collected() {
    let limits = SparqlLimits {
        barrier_budget: None,
        ..Default::default()
    };
    let (harness, holding) = Harness::holding(limits).await;
    let query = harness.spawn_query(GENERATIONS);
    for generation in 1..=2 {
        holding.read_started().await;
        harness.write_generation("first", generation).await;
        holding.release.add_permits(1);
    }
    holding.read_started().await;
    // Past the default budget.
    tokio::time::sleep(Duration::from_millis(700)).await;
    holding.release.add_permits(1);
    let rows = json(query.await.unwrap()).await;
    assert_eq!(binding_values(&rows, "n"), ["2", "0"]);
}

/// A view of a large storage takes long to collect: an attempt that a write overlapped must not
/// read the rest of it.
#[tokio::test]
async fn an_overlapped_attempt_ends_at_its_next_resource() {
    let (harness, holding) = Harness::holding(SparqlLimits::default()).await;
    holding.armed.store(false, Ordering::SeqCst);
    harness.write_generation("later", 0).await;
    holding.armed.store(true, Ordering::SeqCst);
    let query = harness.spawn_query(GENERATIONS);
    holding.read_started().await;
    harness.write_generation("first", 1).await;
    let before = holding.later.load(Ordering::SeqCst);
    holding.release.add_permits(1);
    // The next attempt has reached the same resource.
    holding.read_started().await;
    assert_eq!(holding.later.load(Ordering::SeqCst), before);
    holding.release.add_permits(1);
    let rows = json(query.await.unwrap()).await;
    assert_eq!(binding_values(&rows, "n"), ["1", "0", "0"]);
}

#[tokio::test]
async fn a_view_past_its_resource_or_byte_limit_is_refused() {
    for (limits, status) in [
        (
            // The root ACL, the root and `/a` are readable documents.
            SparqlLimits {
                max_resources: Some(2),
                ..Default::default()
            },
            StatusCode::INSUFFICIENT_STORAGE,
        ),
        (
            SparqlLimits {
                max_bytes: Some(16),
                ..Default::default()
            },
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let harness = Harness::with_limits(Harness::seeded().await, limits);
        let response = harness.direct_query("ASK { GRAPH ?g { ?s ?p ?o } }").await;
        assert_eq!(response.status(), status);
    }
    let exact = SparqlLimits {
        max_resources: Some(3),
        ..Default::default()
    };
    let harness = Harness::with_limits(Harness::seeded().await, exact);
    let answered = harness.direct_query("ASK { GRAPH ?g { ?s ?p ?o } }").await;
    assert_eq!(json(answered).await["boolean"], true);
}

#[tokio::test]
async fn a_malformed_document_is_no_graph() {
    let store = Harness::seeded().await;
    store
        .create_in_container(
            ROOT,
            "https://pod.example/malformed",
            Bytes::from_static(b"this is not Turtle"),
            "text/turtle",
        )
        .await
        .unwrap();
    let harness = Harness::over(store);
    let graph = "ASK { GRAPH <https://pod.example/malformed> {} }";
    let answered = json(harness.direct_query(graph).await).await;
    assert_eq!(answered["boolean"], false);
}

#[test]
fn an_out_of_range_barrier_budget_is_refused() {
    let store = MemoryStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let mut ldp = LdpState::new(store, BASE_URL);
    for barrier_budget in [Duration::ZERO, Duration::from_secs(2)] {
        let limits = SparqlLimits {
            barrier_budget: Some(barrier_budget),
            ..Default::default()
        };
        assert!(ldp.set_sparql_limits(limits).is_err());
    }
}

/// Fails each read of a body that starts with `failing`, once it is set.
#[derive(Clone, Default)]
struct FailingBlob {
    inner: Arc<InMemoryBlobStore>,
    failing: Arc<std::sync::Mutex<Option<&'static str>>>,
}

#[async_trait::async_trait]
impl BlobStore for FailingBlob {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        let body = self.inner.get(key).await?;
        match *self.failing.lock().unwrap() {
            Some(start) if body.starts_with(start.as_bytes()) => {
                Err(BlobError::Backend("opaque read diagnostic".into()))
            }
            _ => Ok(body),
        }
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.inner.delete_if_unchanged(key, generation).await
    }
}

const VISIBLE: &str = "SELECT ?g WHERE { GRAPH ?g { ?s <urn:p> ?o } }";

async fn assert_refused(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(body.as_ref(), b"internal server error");
}

#[tokio::test]
async fn an_unreadable_body_or_acl_fails_the_query_instead_of_dropping_a_graph() {
    for unreadable in ["<urn:a>", "<#own>"] {
        let blobs = FailingBlob::default();
        let store = CompositeStore::with_body_cache(
            InMemorySparqClient::new(),
            blobs.clone(),
            BodyCache::disabled(),
        );
        Harness::seed(&store).await;
        let own = format!(
            "<#own> a <http://www.w3.org/ns/auth/acl#Authorization>; \
             <http://www.w3.org/ns/auth/acl#agent> <{WEBID}>; \
             <http://www.w3.org/ns/auth/acl#accessTo> <{ROOT}a>; \
             <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> ."
        );
        seed_acl(&store, "https://pod.example/a.acl", &own).await;
        *blobs.failing.lock().unwrap() = Some(unreadable);
        let harness = Harness::over(store);
        assert_refused(harness.direct_query(VISIBLE).await).await;

        *blobs.failing.lock().unwrap() = None;
        let rows = json(harness.direct_query(VISIBLE).await).await;
        assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);
    }
}

#[tokio::test]
async fn a_failed_listing_fails_the_query_instead_of_dropping_its_members() {
    let failing = Arc::new(AtomicBool::new(false));
    let store = CompositeStore::with_body_cache(
        ChurningSparq {
            unlisted: ROOT,
            inner: InMemorySparqClient::new(),
            churn_iri: "",
            churn: Arc::clone(&failing),
            version: Default::default(),
        },
        InMemoryBlobStore::new(),
        BodyCache::disabled(),
    );
    Harness::seed(&store).await;
    let harness = Harness::over(store);
    failing.store(true, Ordering::SeqCst);
    assert_refused(harness.direct_query(VISIBLE).await).await;
    failing.store(false, Ordering::SeqCst);
    let rows = json(harness.direct_query(VISIBLE).await).await;
    assert_eq!(binding_values(&rows, "g"), ["https://pod.example/a"]);
}
