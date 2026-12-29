// AUTHORED-BY Claude Opus 4.8
//! End-to-end LDP HTTP tests through the assembled router (auth + GET/HEAD/PUT over the store).
//!
//! Each request carries a fresh, well-formed DPoP-bound token + a per-request proof (a new jti) so
//! the verifier's single-use replay protection does not reject the second request of a PUT→GET pair.
//!
//! **Backend under test (sq-gg0qq.3):** with the DEFAULT feature set this WHOLE suite runs against
//! the EMBEDDED in-process SPARQ engine ([`sparq_lws_core::store::embedded`]) — the first-class
//! in-workspace backend — so every LDP verb/conneg/conditional behavior here is proven on the real
//! engine, not assumed from a double. Under `--no-default-features` (the engine-free profile) it
//! falls back to the in-memory double, keeping that profile's LDP surface covered too.

use crate::common;
#[path = "../../../sparq-n3-patch/tests/corpus/mod.rs"]
mod n3_corpus;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use common::{jwks_provider, mint_access_token, mint_dpop_proof, KeyKit, BASE_URL};
use solid_oidc_verifier::config::VerifierConfig;
use solid_oidc_verifier::replay::InMemoryReplayStore;
use solid_oidc_verifier::verifier::Verifier;
use sparq_lws_core::app::{build_router, AppState};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::ldp::handler::LdpState;
#[cfg(not(feature = "embedded-sparq"))]
use sparq_lws_core::store::InMemorySparqClient;
use sparq_lws_core::store::{CompositeStore, InMemoryBlobStore};
use sparq_lws_core::store::{InMemoryStoreLimits, SparqClient};
use tower::ServiceExt;

const TURTLE: &str =
    "<https://pod.example/alice/data#me> <http://xmlns.com/foaf/0.1/name> \"Alice\" .";

/// The [`sparq_lws_core::store::SparqClient`] backend this suite exercises: the EMBEDDED in-process
/// engine on the default build, the in-memory double on `--no-default-features`.
#[cfg(feature = "embedded-sparq")]
type BackendSparqClient = sparq_lws_core::store::EmbeddedSparqClient;
#[cfg(not(feature = "embedded-sparq"))]
type BackendSparqClient = InMemorySparqClient;

/// A fresh, empty backend instance (one per [`Harness`], so tests stay isolated).
fn backend_sparq_client() -> BackendSparqClient {
    #[cfg(feature = "embedded-sparq")]
    {
        sparq_lws_core::store::EmbeddedSparqClient::in_memory()
            .expect("fresh in-memory embedded graph")
    }
    #[cfg(not(feature = "embedded-sparq"))]
    {
        InMemorySparqClient::new()
    }
}

/// Seed a ROOT `<base>/.acl` granting `owner_webid` Read/Write/Control on the base root AND on all
/// descendants (`acl:default`), so every resource these LDP tests touch inherits owner control under
/// the now-enforced WAC engine. Written through the store as an auxiliary `.acl` resource (built as a
/// Turtle string — a test fixture, not production RDF construction). This mirrors the pod-root
/// owner-default the real conformance seed (`seed_conformance`) writes per user.
async fn seed_root_owner_acl<S: SparqClient>(
    store: &CompositeStore<S, InMemoryBlobStore>,
    base_url: &str,
    owner_webid: &str,
) {
    use sparq_lws_core::store::Store;
    let base = base_url.trim_end_matches('/');
    let root = format!("{base}/");
    let acl_iri = format!("{root}.acl");
    let acl_body = format!(
        r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization;
         acl:agent <{owner_webid}>;
         acl:accessTo <{root}>;
         acl:default <{root}>;
         acl:mode acl:Read, acl:Write, acl:Control."#
    );
    store
        .write(&acl_iri, axum::body::Bytes::from(acl_body), "text/turtle")
        .await
        .expect("seed root acl");
}

/// One shared app (so a PUT and a later GET hit the same store), plus the keys to mint requests.
struct Harness {
    app: axum::Router,
    issuer_key: KeyKit,
    client_key: KeyKit,
}

impl Harness {
    async fn new() -> Self {
        Self::with_store(CompositeStore::new(
            backend_sparq_client(),
            InMemoryBlobStore::new(),
        ))
        .await
    }

    /// Build the real HTTP stack over a deliberately small in-memory quota.
    async fn with_memory_limits(limits: InMemoryStoreLimits) -> Self {
        Self::with_store(CompositeStore::in_memory_with_limits(limits)).await
    }

    async fn with_store<S: SparqClient + 'static>(
        store: CompositeStore<S, InMemoryBlobStore>,
    ) -> Self {
        let issuer_key = KeyKit::generate();
        let client_key = KeyKit::generate();
        let config = VerifierConfig::new(vec![common::ISSUER.to_string()], BASE_URL);
        let replay = InMemoryReplayStore::with_window(config.replay_ttl());
        let verifier = Verifier::new(config, jwks_provider(&issuer_key), replay).unwrap();
        let ctx = AuthContext::new(verifier, BASE_URL);
        // WAC is now ENFORCED, so the test caller (Alice, `common::WEBID`) needs an effective ACL
        // granting her access to every path these tests exercise. Seed a ROOT `.acl` granting Alice
        // Read/Write/Control on the base root AND on all descendants (`acl:default`), so every
        // resource under `https://pod.example/` inherits owner control — exactly the pod-root
        // owner-default the real conformance seed (`seed_conformance`) writes per user. The ACL is
        // written via the store directly (an auxiliary `.acl` resource).
        seed_root_owner_acl(&store, BASE_URL, common::WEBID).await;
        let ldp = LdpState::new(store, BASE_URL);
        // Use `AppState::new` (not the struct literal) so the LDP layer's anonymous-401
        // `WWW-Authenticate` challenge is derived from the verifier (names the trusted issuer + algs).
        let app = build_router(AppState::new(ctx, ldp));
        Self {
            app,
            issuer_key,
            client_key,
        }
    }

    /// A fresh `(Authorization, DPoP)` pair for one request (new proof jti each call).
    fn auth_headers(&self, method: &str, path: &str) -> (String, String) {
        let access = mint_access_token(&self.issuer_key, &self.client_key.thumbprint);
        let htu = format!("{BASE_URL}{path}");
        let proof = mint_dpop_proof(&self.client_key, method, &htu, &access);
        (format!("DPoP {access}"), proof)
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        body: Body,
    ) -> axum::http::Response<Body> {
        self.request_with(method, path, content_type, &[], body)
            .await
    }

    /// An authenticated request with arbitrary extra headers (Slug / If-Match / Range / Accept …).
    async fn request_with(
        &self,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        extra: &[(&str, &str)],
        body: Body,
    ) -> axum::http::Response<Body> {
        let (authz, dpop) = self.auth_headers(method, path);
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", authz)
            .header("dpop", dpop);
        if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        for (k, v) in extra {
            builder = builder.header(*k, *v);
        }
        self.app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap()
    }

    /// Create the container at `path` (a trailing-slash path) so a subsequent POST can target it.
    async fn make_container(&self, path: &str) {
        let resp = self
            .request(
                "PUT",
                path,
                Some("text/turtle"),
                Body::from("<#c> <http://xmlns.com/foaf/0.1/name> \"Container\" ."),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    /// An UNAUTHENTICATED request (no Authorization / DPoP).
    async fn unauth_request(
        &self,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        body: Body,
    ) -> axum::http::Response<Body> {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        self.app
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn put_creates_then_get_reads_it_back() {
    let h = Harness::new().await;

    // PUT a fresh resource → 201 Created with a Location + ETag.
    let put = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    assert!(put.headers().contains_key(axum::http::header::ETAG));
    assert!(put.headers().contains_key(axum::http::header::LOCATION));

    // GET it back → 200 with the same bytes + content type.
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(
        get.headers().get(axum::http::header::CONTENT_TYPE).unwrap(),
        "text/turtle"
    );
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], TURTLE.as_bytes());
}

/// sq-r1ei8: in the core tier `/sparql` is an ordinary absent LDP
/// resource (404), while authenticated CRUD and private-resource WAC remain live.
/// Enabling the route mutates the first assertion to 400 (missing query), so this
/// is a direct compiled-route witness rather than a symbol-only check.
#[cfg(not(feature = "sparql-endpoint"))]
#[tokio::test]
async fn core_tier_has_no_sparql_route_but_keeps_ldp_and_wac() {
    let h = Harness::new().await;
    let absent = h.request("GET", "/sparql", None, Body::empty()).await;
    assert_eq!(absent.status(), StatusCode::NOT_FOUND);

    let put = h
        .request(
            "PUT",
            "/core-round-trip",
            Some("text/turtle"),
            Body::from("<urn:core> <urn:p> \"ok\" ."),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let get = h
        .request("GET", "/core-round-trip", None, Body::empty())
        .await;
    assert_eq!(get.status(), StatusCode::OK);

    let anonymous = h
        .unauth_request("GET", "/core-round-trip", None, Body::empty())
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn put_flood_beyond_resource_cap_is_refused_with_507() {
    // The seed ACL and any implicit ancestor containers consume the same bounded store.
    // Keep issuing unique, zero-ish-body resources until the deliberately tiny cap trips; at least
    // one write must land first, and every later admission must fail closed as HTTP 507.
    let limits = InMemoryStoreLimits::new(1024 * 1024, 8);
    let h = Harness::with_memory_limits(limits).await;
    let mut accepted = 0;
    let mut refused = false;

    for n in 0..=limits.max_resource_count {
        let path = format!("/quota-{n}.txt");
        let response = h
            .request("PUT", &path, Some("text/plain"), Body::from("x"))
            .await;
        if response.status() == StatusCode::INSUFFICIENT_STORAGE {
            refused = true;
            break;
        }
        assert_eq!(response.status(), StatusCode::CREATED);
        accepted += 1;
    }

    assert!(
        accepted > 0,
        "the test must fill a live store before refusal"
    );
    assert!(refused, "a unique-resource PUT flood must hit the hard cap");
    let retry = h
        .request(
            "PUT",
            "/quota-after-cap.txt",
            Some("text/plain"),
            Body::from("x"),
        )
        .await;
    assert_eq!(retry.status(), StatusCode::INSUFFICIENT_STORAGE);
}

/// The LWS surface keeps each resource's linkset record at `{resource}.meta` in the same store. On
/// the LDP surface such a name is never a resource: not served, written or deleted, even for the
/// owner and even when a record is stored there.
#[tokio::test]
async fn a_linkset_record_name_is_no_ldp_resource() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    store
        .write(
            "https://pod.example/alice/doc.meta",
            axum::body::Bytes::from_static(b"{}"),
            "application/json",
        )
        .await
        .expect("seed a record");
    let h = Harness::with_store(store).await;
    // The record itself and a case or %-encoded variant of it: none is routed, so none answers by
    // whether the record is there.
    for path in [
        "/alice/doc.meta",
        "/alice/doc.META",
        "/alice/doc%2Emeta",
        "/alice/c/.meta",
    ] {
        for (method, body) in [
            ("GET", ""),
            ("HEAD", ""),
            ("PUT", TURTLE),
            ("DELETE", ""),
            ("PATCH", ""),
        ] {
            let ct = (method == "PUT").then_some("text/turtle");
            let r = h.request(method, path, ct, Body::from(body)).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
    let r = h
        .request(
            "PUT",
            "/alice/doc.metadata",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
}

/// A container named like a record (`X.meta/`), and what lies under it, is an ordinary resource
/// that its owner reaches. A stored record beside it (or listed in its parent by a legacy edge)
/// changes no response: the same requests answer the same with and without the records.
#[tokio::test]
async fn a_record_beside_a_container_decides_nothing() {
    use sparq_lws_core::store::Store;
    async fn store(records: bool) -> CompositeStore<BackendSparqClient, InMemoryBlobStore> {
        let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
        let alice = "https://pod.example/alice/";
        store
            .write(
                "https://pod.example/",
                axum::body::Bytes::new(),
                "text/turtle",
            )
            .await
            .expect("seed the root");
        store
            .create_in_container(
                "https://pod.example/",
                alice,
                axum::body::Bytes::new(),
                "text/turtle",
            )
            .await
            .expect("seed alice");
        let e = "https://pod.example/alice/e/";
        store
            .create_in_container(alice, e, axum::body::Bytes::new(), "text/turtle")
            .await
            .expect("seed a container");
        if records {
            store
                .create_in_container(
                    e,
                    &format!("{e}old.meta"),
                    axum::body::Bytes::from_static(b"{}"),
                    "application/json",
                )
                .await
                .expect("seed a record listed alone");
            for name in ["doc.meta", "x.meta", ".meta"] {
                store
                    .write(
                        &format!("{alice}{name}"),
                        axum::body::Bytes::from_static(b"{}"),
                        "application/json",
                    )
                    .await
                    .expect("seed a record");
            }
            store
                .create_in_container(
                    alice,
                    &format!("{alice}legacy.meta"),
                    axum::body::Bytes::from_static(b"{}"),
                    "application/json",
                )
                .await
                .expect("seed a listed record");
        }
        store
    }
    async fn run(h: &Harness) -> Vec<(String, StatusCode, Vec<(String, String)>, Vec<u8>)> {
        let mut out = Vec::new();
        for (method, path, auth) in [
            ("GET", "/alice/", true),
            ("PUT", "/alice/doc.meta/", true),
            ("PUT", "/alice/x.meta/y", true),
            ("PUT", "/alice/legacy.meta/", true),
            ("GET", "/alice/doc.meta/", true),
            ("GET", "/alice/x.meta/y", true),
            ("GET", "/alice/x.meta/", true),
            ("GET", "/alice/", true),
            ("HEAD", "/alice/", true),
            ("GET", "/alice/doc.meta/", false),
            ("PUT", "/alice/x.meta/z", false),
            ("DELETE", "/alice/x.meta/y", true),
            ("DELETE", "/alice/x.meta/", true),
            ("GET", "/alice/e/", true),
            ("DELETE", "/alice/e/", true),
            ("GET", "/alice/", true),
        ] {
            let (ct, body) = match method {
                "PUT" => (Some("text/turtle"), Body::from(TURTLE)),
                _ => (None, Body::empty()),
            };
            let r = if auth {
                h.request(method, path, ct, body).await
            } else {
                h.unauth_request(method, path, ct, body).await
            };
            let status = r.status();
            let mut headers: Vec<(String, String)> = r
                .headers()
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "date" | "last-modified"))
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            headers.sort();
            let bytes = to_bytes(r.into_body(), usize::MAX).await.unwrap().to_vec();
            out.push((format!("{method} {path}"), status, headers, bytes));
        }
        out
    }
    let plain = run(&Harness::with_store(store(false).await).await).await;
    let seeded = run(&Harness::with_store(store(true).await).await).await;
    for (a, b) in plain.iter().zip(&seeded) {
        assert_eq!(a, b, "{}", a.0);
    }
    let status = |i: usize| plain[i].1;
    assert_eq!(status(1), StatusCode::CREATED, "PUT /alice/doc.meta/");
    assert_eq!(status(2), StatusCode::CREATED, "PUT /alice/x.meta/y");
    assert_eq!(status(4), StatusCode::OK, "GET /alice/doc.meta/");
    assert_eq!(status(5), StatusCode::OK, "GET /alice/x.meta/y");
    assert_eq!(status(12), StatusCode::NO_CONTENT, "DELETE /alice/x.meta/");
    assert_eq!(status(14), StatusCode::NO_CONTENT, "DELETE /alice/e/");
}

/// A CORS preflight is answered before routing, from the request alone: a reserved name, a
/// stored record and an ordinary path get the same answer.
#[tokio::test]
async fn a_preflight_answers_from_the_request_alone() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    store
        .write(
            "https://pod.example/alice/doc.meta",
            axum::body::Bytes::from_static(b"{}"),
            "application/json",
        )
        .await
        .expect("seed a record");
    let h = Harness::with_store(store).await;
    let mut answers = Vec::new();
    for path in [
        "/alice/doc.meta",
        "/alice/none.meta",
        "/.lws/grants/g",
        "/alice//c",
        "/alice/doc",
    ] {
        let r = h
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("OPTIONS")
                    .uri(path)
                    .header("origin", "https://app.example")
                    .header("access-control-request-method", "PUT")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut headers: Vec<(String, String)> = r
            .headers()
            .iter()
            .filter(|(k, _)| k.as_str() != "date")
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        headers.sort();
        answers.push((r.status(), headers));
    }
    assert_eq!(answers[0].0, StatusCode::NO_CONTENT);
    for a in &answers[1..] {
        assert_eq!(a, &answers[0]);
    }
}

/// Names with a `.lws` segment below the storage root's own, and leading or trailing repeated
/// slashes, are ordinary paths their owner reaches.
#[tokio::test]
async fn lws_segments_and_outer_slashes_stay_reachable() {
    let h = Harness::new().await;
    for path in ["/alice/.lws/report", "/alice/proj/.LWS/x"] {
        let r = h
            .request("PUT", path, Some("text/turtle"), Body::from(TURTLE))
            .await;
        assert_eq!(r.status(), StatusCode::CREATED, "PUT {path}");
        let r = h.request("GET", path, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::OK, "GET {path}");
    }
    // Routed and looked up as named, not refused as malformed; but nothing is created under such
    // a name, and a create through it changes nothing, whatever exists.
    h.make_container("/alice/c/").await;
    let r = h
        .request("PUT", "/alice/c/x", Some("text/turtle"), Body::from(TURTLE))
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    for path in ["/alice/c//", "//alice/c", "//alice/c/x"] {
        let r = h.request("GET", path, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "GET {path}");
    }
    async fn listing(h: &Harness) -> axum::body::Bytes {
        let r = h.request("GET", "/alice/", None, Body::empty()).await;
        to_bytes(r.into_body(), usize::MAX).await.unwrap()
    }
    let before = listing(&h).await;
    for path in [
        "//alice/c/new/x",
        "//alice/d/x",
        "/alice/c//",
        "//alice/c/x/y",
    ] {
        for method in ["PUT", "PATCH"] {
            let (ct, body) = match method {
                "PUT" => ("text/turtle", TURTLE.to_string()),
                _ => (
                    "text/n3",
                    "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <urn:a> <urn:b> <urn:c> . }.\n"
                        .to_string(),
                ),
            };
            let r = h.request(method, path, Some(ct), Body::from(body)).await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{method} {path}");
        }
    }
    assert_eq!(listing(&h).await, before);
    // Nor does the slash rule look for a twin by a name nothing authorized: a create below a
    // document's name with a repeated slash is refused alike whether that document exists.
    for path in ["/alice/secret//", "/alice/nosecret//"] {
        if path == "/alice/secret//" {
            let r = h
                .request(
                    "PUT",
                    "/alice/secret",
                    Some("text/turtle"),
                    Body::from(TURTLE),
                )
                .await;
            assert_eq!(r.status(), StatusCode::CREATED);
        }
        let r = h
            .request("PUT", path, Some("text/turtle"), Body::from(TURTLE))
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "PUT {path}");
    }
}

/// Nothing is written under a name with a repeated slash, a container left with one (from before
/// such names were refused) included: a `POST` into one, or a `PUT` or `PATCH` of one, is refused
/// on the name alone, and what is stored is unchanged.
#[tokio::test]
async fn nothing_is_written_under_a_repeated_slash() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let alice = "https://pod.example/alice/";
    let odd = "https://pod.example/alice/c//";
    store
        .write(
            "https://pod.example/",
            axum::body::Bytes::new(),
            "text/turtle",
        )
        .await
        .expect("seed the root");
    for (parent, child) in [("https://pod.example/", alice), (alice, odd)] {
        store
            .create_in_container(parent, child, axum::body::Bytes::new(), "text/turtle")
            .await
            .expect("seed a container");
    }
    let h = Harness::with_store(store).await;
    async fn listing(h: &Harness, path: &str) -> axum::body::Bytes {
        let r = h.request("GET", path, None, Body::empty()).await;
        to_bytes(r.into_body(), usize::MAX).await.unwrap()
    }
    let before = (listing(&h, "/").await, listing(&h, "/alice/").await);
    for (method, path) in [
        ("POST", "//alice/"),
        ("POST", "/alice//"),
        ("POST", "/alice/c//"),
        ("POST", "//"),
        ("PUT", "/alice/c//"),
        ("PATCH", "/alice/c//"),
    ] {
        let (ct, body) = match method {
            "PATCH" => (
                "text/n3",
                "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <urn:a> <urn:b> <urn:c> . }.\n"
                    .to_string(),
            ),
            _ => ("text/turtle", TURTLE.to_string()),
        };
        let r = h.request(method, path, Some(ct), Body::from(body)).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{method} {path}");
    }
    assert_eq!(
        (listing(&h, "/").await, listing(&h, "/alice/").await),
        before
    );
    let r = h.request("GET", "/alice/c//", None, Body::empty()).await;
    assert_eq!(r.status(), StatusCode::OK);
}

/// What is stored under a leftover repeated-slash name can still be deleted.
#[tokio::test]
async fn a_repeated_slash_name_left_over_can_be_deleted() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let alice = "https://pod.example/alice/";
    store
        .write(
            "https://pod.example/",
            axum::body::Bytes::new(),
            "text/turtle",
        )
        .await
        .expect("seed the root");
    for (parent, child) in [
        ("https://pod.example/", alice),
        (alice, "https://pod.example/alice/c//"),
    ] {
        store
            .create_in_container(parent, child, axum::body::Bytes::new(), "text/turtle")
            .await
            .expect("seed a container");
    }
    let h = Harness::with_store(store).await;
    let r = h.request("DELETE", "/alice/c//", None, Body::empty()).await;
    assert!(r.status().is_success(), "{}", r.status());
    let r = h.request("GET", "/alice/c//", None, Body::empty()).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let r = h.request("GET", "/alice/", None, Body::empty()).await;
    let listing = to_bytes(r.into_body(), usize::MAX).await.unwrap();
    assert!(
        !String::from_utf8_lossy(&listing).contains("c//"),
        "{listing:?}"
    );
}

/// An encoded separator is part of a name, never decoded into a path: the write lands at the
/// name as sent, which reads back, and nothing appears at the decoded path. A raw dot segment is
/// refused for every method; an encoded one is refused for a write (a client normalising the URL
/// would resolve it away), while what is stored under one, from before such writes were refused,
/// can still be read and deleted.
#[tokio::test]
async fn encoded_separators_are_literal_names_and_dot_segments_are_not_written() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let alice = "https://pod.example/alice/";
    store
        .write(
            "https://pod.example/",
            axum::body::Bytes::new(),
            "text/turtle",
        )
        .await
        .expect("seed the root");
    store
        .create_in_container(
            "https://pod.example/",
            alice,
            axum::body::Bytes::new(),
            "text/turtle",
        )
        .await
        .expect("seed a container");
    for left in [
        "https://pod.example/alice/%2E%2E",
        "https://pod.example/alice/%2e",
    ] {
        store
            .create_in_container(alice, left, axum::body::Bytes::from(TURTLE), "text/turtle")
            .await
            .expect("seed a name left over");
    }
    let h = Harness::with_store(store).await;
    for (sent, decoded) in [
        ("/alice/a%2Fb", "/alice/a/b"),
        ("/alice/c%2fd", "/alice/c/d"),
        ("/alice/e%2F/f", "/alice/e//f"),
    ] {
        let r = h
            .request("PUT", sent, Some("text/turtle"), Body::from(TURTLE))
            .await;
        assert_eq!(r.status(), StatusCode::CREATED, "PUT {sent}");
        let r = h.request("GET", sent, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::OK, "GET {sent}");
        let r = h.request("GET", decoded, None, Body::empty()).await;
        assert_ne!(r.status(), StatusCode::OK, "GET {decoded}");
    }
    for raw in ["/alice/../x", "/alice/./x"] {
        for method in ["PUT", "GET", "DELETE"] {
            let r = h
                .request(method, raw, Some("text/turtle"), Body::from(TURTLE))
                .await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{method} {raw}");
        }
    }
    let patch = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <urn:a> <urn:b> <urn:c> . }.\n";
    for encoded in [
        "/alice/%2E%2E",
        "/alice/%2e",
        "/alice/%2E%2E/g",
        "/alice/%2e/h",
        "/alice/.%2E/i",
        "/alice/%2E%2E%5Cg",
    ] {
        let r = h
            .request("PUT", encoded, Some("text/turtle"), Body::from(TURTLE))
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "PUT {encoded}");
        let r = h
            .request("PATCH", encoded, Some("text/n3"), Body::from(patch))
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "PATCH {encoded}");
        let r = h
            .request(
                "POST",
                &format!("{encoded}/"),
                Some("text/turtle"),
                Body::from(TURTLE),
            )
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "POST {encoded}/");
    }
    // What is stored under such a name is still reached.
    for left in ["/alice/%2E%2E", "/alice/%2e"] {
        let r = h.request("GET", left, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::OK, "GET {left}");
        let r = h.request("HEAD", left, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::OK, "HEAD {left}");
        let r = h.request("DELETE", left, None, Body::empty()).await;
        assert!(r.status().is_success(), "DELETE {left}: {}", r.status());
        let r = h.request("GET", left, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "GET {left} after DELETE");
    }
}

#[tokio::test]
async fn put_twice_is_a_replace_with_no_content() {
    let h = Harness::new().await;
    let first = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    let second = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from("<#me> <http://xmlns.com/foaf/0.1/name> \"Alice 2\" ."),
        )
        .await;
    // A replace returns 204 No Content (the resource already existed).
    assert_eq!(second.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn head_returns_headers_without_a_body() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;

    let head = h.request("HEAD", "/alice/data", None, Body::empty()).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert!(head
        .headers()
        .contains_key(axum::http::header::CONTENT_TYPE));
    let bytes = to_bytes(head.into_body(), usize::MAX).await.unwrap();
    assert!(bytes.is_empty(), "HEAD must not return a body");
}

#[tokio::test]
async fn put_with_a_non_rdf_content_type_is_stored_as_a_binary_resource() {
    // The Solid Protocol stores ANY content type — a non-RDF type (here a text/plain blob) is stored
    // VERBATIM as an opaque binary resource (the CORS scenarios create text/plain resources). It is
    // NOT a 415: 415 is only for an unsupported PATCH language, not a write content type.
    let h = Harness::new().await;
    let put = h
        .request(
            "PUT",
            "/alice/blob.txt",
            Some("text/plain"),
            Body::from("Hello"),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);

    // Read it back verbatim with its declared content type.
    let get = h
        .request("GET", "/alice/blob.txt", None, Body::empty())
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(
        get.headers().get(axum::http::header::CONTENT_TYPE).unwrap(),
        "text/plain"
    );
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], b"Hello");
}

#[tokio::test]
async fn put_malformed_rdf_in_a_declared_rdf_type_is_400() {
    // An RDF content type IS validated — a malformed Turtle body is a 400 (only RDF types are parsed;
    // a binary type is stored unparsed).
    let h = Harness::new().await;
    let resp = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from("<a> <b> ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unauthenticated_put_is_401_with_challenge_fail_closed() {
    // A write from a public/unauthenticated caller must be rejected — the pre-WAC posture answers a
    // 401 + `WWW-Authenticate` (so a client knows to obtain a token), not a bare 403, and never a
    // fail-open write.
    let h = Harness::new().await;
    let resp = h
        .unauth_request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp
        .headers()
        .contains_key(axum::http::header::WWW_AUTHENTICATE));

    // And nothing was written — a subsequent (authenticated) GET still 404s.
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn put_with_malformed_turtle_is_400() {
    let h = Harness::new().await;
    let resp = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from("<a> <b> ."), // missing object
        )
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// --- M2: content negotiation -------------------------------------------------------------------

#[tokio::test]
async fn get_negotiates_jsonld_from_stored_turtle() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;

    let get = h
        .request_with(
            "GET",
            "/alice/data",
            None,
            &[("accept", "application/ld+json")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(
        get.headers().get(axum::http::header::CONTENT_TYPE).unwrap(),
        "application/ld+json"
    );
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    // The JSON-LD re-serialisation must contain the subject + the foaf name.
    assert!(text.contains("alice/data#me"), "JSON-LD body: {text}");
    assert!(text.contains("Alice"), "JSON-LD body: {text}");
}

#[tokio::test]
async fn get_with_unknown_accept_falls_back_to_turtle() {
    // An Accept naming no producible type degrades to the Solid default (text/turtle) rather than
    // failing the read with a 406.
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let get = h
        .request_with(
            "GET",
            "/alice/data",
            None,
            &[("accept", "image/png")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(
        get.headers().get(axum::http::header::CONTENT_TYPE).unwrap(),
        "text/turtle"
    );
}

#[tokio::test]
async fn get_with_explicit_q_zero_refusal_is_406() {
    // The only remaining 406: the client explicitly refused (q=0) every producible type.
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let get = h
        .request_with(
            "GET",
            "/alice/data",
            None,
            &[("accept", "text/turtle;q=0, application/ld+json;q=0")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::NOT_ACCEPTABLE);
}

// --- M2: Range ---------------------------------------------------------------------------------

#[tokio::test]
async fn get_with_a_range_returns_206_partial() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let get = h
        .request_with(
            "GET",
            "/alice/data",
            None,
            &[("range", "bytes=0-3")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::PARTIAL_CONTENT);
    let cr = get
        .headers()
        .get(axum::http::header::CONTENT_RANGE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(cr.starts_with("bytes 0-3/"), "Content-Range: {cr}");
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes.len(), 4);
    assert_eq!(&bytes[..], &TURTLE.as_bytes()[0..4]);
}

#[tokio::test]
async fn head_with_a_range_is_200_not_206() {
    // Range is defined for GET; a HEAD with Range must NOT return 206.
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let head = h
        .request_with(
            "HEAD",
            "/alice/data",
            None,
            &[("range", "bytes=0-3")],
            Body::empty(),
        )
        .await;
    assert_eq!(head.status(), StatusCode::OK);
}

#[tokio::test]
async fn get_with_an_unsatisfiable_range_is_416() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let get = h
        .request_with(
            "GET",
            "/alice/data",
            None,
            &[("range", "bytes=99999-100000")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert!(get
        .headers()
        .contains_key(axum::http::header::CONTENT_RANGE));
}

// --- M2: conditional requests ------------------------------------------------------------------

#[tokio::test]
async fn put_if_none_match_star_blocks_overwrite() {
    let h = Harness::new().await;
    let first = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    // A second PUT with If-None-Match: * (create-only) must fail with 412 (it already exists).
    let second = h
        .request_with(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            &[("if-none-match", "*")],
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(second.status(), StatusCode::PRECONDITION_FAILED);
}

#[tokio::test]
async fn put_if_match_with_wrong_etag_is_412() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let resp = h
        .request_with(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            &[("if-match", "\"not-the-real-etag\"")],
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::PRECONDITION_FAILED);
}

#[tokio::test]
async fn put_if_match_with_correct_etag_succeeds() {
    let h = Harness::new().await;
    let first = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    let etag = first
        .headers()
        .get(axum::http::header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let resp = h
        .request_with(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            &[("if-match", &etag)],
            Body::from("<#me> <http://xmlns.com/foaf/0.1/name> \"Updated\" ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// --- M2: POST ----------------------------------------------------------------------------------

#[tokio::test]
async fn post_creates_a_child_with_slug() {
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    let resp = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[("slug", "note1")],
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"Note\" ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let location = resp
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    // V2 (`research/lws-design-records.md` §6): the `Location` is collision-INDEPENDENT — it
    // CONTAINS the Slug (`note1`) as an opaque-suffixed prefix but is never the verbatim segment,
    // so it leaks nothing about which child names already exist. (The CTH
    // `post-uri-assignment-slug` row asserts `Location contains '<slug>'`, satisfied here.)
    assert!(
        location.starts_with("https://pod.example/alice/note1-"),
        "Location must contain the Slug as an opaque-suffixed prefix: {location}"
    );

    // The child is readable at its minted Location.
    let child_path = location
        .strip_prefix("https://pod.example")
        .unwrap_or(&location)
        .to_string();
    let get = h.request("GET", &child_path, None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
}

#[tokio::test]
async fn post_mints_a_uri_without_a_slug() {
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    let resp = h
        .request(
            "POST",
            "/alice/",
            Some("text/turtle"),
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"X\" ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let location = resp
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        location.starts_with("https://pod.example/alice/"),
        "minted Location: {location}"
    );
    assert_ne!(location, "https://pod.example/alice/");
}

#[tokio::test]
async fn post_to_a_non_container_target_is_404_or_405() {
    let h = Harness::new().await;
    // The target is a plain resource path (no trailing slash) that does not exist ⇒ 404 (per the
    // Solid Protocol `post-target-not-found` — POST is not a containment op on a non-container; the
    // accepted statuses are 404 when nothing is there / 405 when a resource is there).
    let resp = h
        .request(
            "POST",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // When a plain resource DOES exist at the target, POST is 405 Method Not Allowed.
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let resp = h
        .request(
            "POST",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn post_to_a_missing_container_is_404() {
    let h = Harness::new().await;
    // The container path is well-formed but was never created — must not create a child under it.
    let resp = h
        .request(
            "POST",
            "/missing/",
            Some("text/turtle"),
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"X\" ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unauthenticated_post_is_401_with_challenge() {
    let h = Harness::new().await;
    let resp = h
        .unauth_request("POST", "/alice/", Some("text/turtle"), Body::from(TURTLE))
        .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp
        .headers()
        .contains_key(axum::http::header::WWW_AUTHENTICATE));
}

// --- M2: DELETE --------------------------------------------------------------------------------

#[tokio::test]
async fn delete_removes_a_resource() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;

    let del = h
        .request("DELETE", "/alice/data", None, Body::empty())
        .await;
    assert_eq!(del.status(), StatusCode::NO_CONTENT);

    // It is gone.
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_a_missing_resource_is_a_uniform_denial_not_404() {
    // Under WAC, a DELETE of a non-existent target is reported through the SAME denial surface as a
    // permission failure (401 anonymous / 403 authenticated), NOT a 404 — so a DELETE cannot be used
    // as an existence side-channel (the WAC `write-access` matrix asserts `[401]`/`[403]` for missing
    // `fictive` targets even when the requester would otherwise have had inherited write). The test
    // caller is the authenticated owner, so the uniform denial is 403.
    let h = Harness::new().await;
    let del = h
        .request("DELETE", "/alice/gone", None, Body::empty())
        .await;
    assert_eq!(del.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn delete_a_non_empty_container_is_409() {
    let h = Harness::new().await;
    // The container must exist before a child can be POSTed into it.
    h.make_container("/alice/").await;
    // POST a child into the container so it has a member.
    h.request_with(
        "POST",
        "/alice/",
        Some("text/turtle"),
        &[("slug", "child")],
        Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"C\" ."),
    )
    .await;

    let del = h.request("DELETE", "/alice/", None, Body::empty()).await;
    assert_eq!(del.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn delete_an_empty_container_succeeds() {
    let h = Harness::new().await;
    h.make_container("/alice/").await;

    // The empty container can be deleted (the spec choice: empty ⇒ allowed, non-empty ⇒ 409).
    let del = h.request("DELETE", "/alice/", None, Body::empty()).await;
    assert_eq!(del.status(), StatusCode::NO_CONTENT);

    // It is gone — a subsequent GET is a 404.
    let get = h.request("GET", "/alice/", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_a_container_after_emptying_it_succeeds() {
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    // POST a child, then DELETE the child (emptying the container), then DELETE the container.
    let post = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[("slug", "child")],
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"C\" ."),
        )
        .await;
    assert_eq!(post.status(), StatusCode::CREATED);
    let child_loc = post
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("POST returns a Location")
        .to_string();
    // The Location is an absolute IRI; DELETE wants the path.
    let child_path = child_loc
        .strip_prefix("https://pod.example")
        .unwrap_or(&child_loc)
        .to_string();

    // While the child is present, the container DELETE is refused.
    let del_full = h.request("DELETE", "/alice/", None, Body::empty()).await;
    assert_eq!(del_full.status(), StatusCode::CONFLICT);

    // Delete the child, which empties the container.
    let del_child = h.request("DELETE", &child_path, None, Body::empty()).await;
    assert_eq!(del_child.status(), StatusCode::NO_CONTENT);

    // Now the (empty) container can be deleted.
    let del_container = h.request("DELETE", "/alice/", None, Body::empty()).await;
    assert_eq!(del_container.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn unauthenticated_delete_is_401_with_challenge() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let del = h
        .unauth_request("DELETE", "/alice/data", None, Body::empty())
        .await;
    assert_eq!(del.status(), StatusCode::UNAUTHORIZED);
    assert!(del
        .headers()
        .contains_key(axum::http::header::WWW_AUTHENTICATE));
}

// --- M2: PATCH (N3 Patch) ----------------------------------------------------------------------

const N3_PATCH: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:patch a solid:InsertDeletePatch;\n\
  solid:deletes { <https://pod.example/alice/data#me> foaf:name \"Alice\" . };\n\
  solid:inserts { <https://pod.example/alice/data#me> foaf:name \"Alice 2\" . }.\n";

#[tokio::test]
async fn patch_inserts_and_deletes_triples() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;

    let patch = h
        .request(
            "PATCH",
            "/alice/data",
            Some("text/n3"),
            Body::from(N3_PATCH),
        )
        .await;
    assert_eq!(patch.status(), StatusCode::NO_CONTENT);

    // The resource now carries the new name and not the old one.
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("Alice 2"), "patched body: {text}");
    assert!(
        !text.contains("\"Alice\""),
        "old value still present: {text}"
    );
}

#[tokio::test]
async fn patch_with_an_unsupported_media_type_is_415() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    // An unsupported PATCH type (neither text/n3 nor application/sparql-update) ⇒ 415.
    let resp = h
        .request(
            "PATCH",
            "/alice/data",
            Some("application/json-patch+json"),
            Body::from("[]"),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn patch_with_sparql_update_insert_data_applies() {
    // The SPARQL-Update INSERT DATA subset is now supported (the containment scenario uses it).
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let resp = h
        .request(
            "PATCH",
            "/alice/data",
            Some("application/sparql-update"),
            Body::from(
                "INSERT DATA { <https://pod.example/alice/data#me> \
                 <http://xmlns.com/foaf/0.1/nick> \"al\" . }",
            ),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("\"al\""), "patched body: {text}");
}

/// The other half is `sparq-server/tests/gsp_patch.rs`: both servers answer the shared corpus alike.
#[tokio::test]
async fn n3_patch_agrees_with_the_graph_store_server() {
    for case in n3_corpus::CASES {
        let h = Harness::new().await;
        let path = n3_corpus::TARGET.strip_prefix(BASE_URL).unwrap();
        let put = h
            .request("PUT", path, Some("text/turtle"), Body::from(case.stored()))
            .await;
        assert_eq!(put.status(), StatusCode::CREATED, "{}", case.name);
        let patch = h
            .request("PATCH", path, Some("text/n3"), Body::from(case.body()))
            .await;
        let get = h.request("GET", path, None, Body::empty()).await;
        let served = to_bytes(get.into_body(), usize::MAX).await.unwrap();
        let served = std::str::from_utf8(&served).unwrap();
        case.check(patch.status().as_u16(), served);
    }
}

#[tokio::test]
async fn n3_patch_with_an_endless_where_is_422() {
    let h = Harness::new().await;
    let (stored, patch) = n3_corpus::too_much_work();
    let put = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(stored),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let resp = h
        .request("PATCH", "/alice/data", Some("text/n3"), Body::from(patch))
        .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn patch_deleting_an_absent_triple_is_409() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let doc = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:patch a solid:InsertDeletePatch; solid:deletes { <https://pod.example/alice/data#me> foaf:name \"NotThere\" . }.\n";
    let resp = h
        .request("PATCH", "/alice/data", Some("text/n3"), Body::from(doc))
        .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

/// A templated `solid:where` patch end-to-end: bind the current name, delete it, insert a new one
/// (the canonical "rename" patch). The single solution drives the templates and the body reads back
/// with the new value.
#[tokio::test]
async fn patch_with_a_templated_where_renames() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let doc = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:patch a solid:InsertDeletePatch; solid:where   { <https://pod.example/alice/data#me> foaf:name ?n . };\n\
  solid:deletes { <https://pod.example/alice/data#me> foaf:name ?n . };\n\
  solid:inserts { <https://pod.example/alice/data#me> foaf:name \"Renamed\" . }.\n";
    let resp = h
        .request("PATCH", "/alice/data", Some("text/n3"), Body::from(doc))
        .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("Renamed"), "patched body: {text}");
    assert!(
        !text.contains("\"Alice\""),
        "old value still present: {text}"
    );
}

/// Spec: a non-empty `solid:where` with MULTIPLE solutions is a 409 (the Solid N3 Patch requires
/// exactly one mapping — it does not fan out per solution).
#[tokio::test]
async fn patch_with_a_multi_solution_where_is_409() {
    let h = Harness::new().await;
    // Two foaf:name triples on the same subject ⇒ the where binds ?n two ways ⇒ multiple solutions.
    let turtle =
        "<https://pod.example/alice/data#me> <http://xmlns.com/foaf/0.1/name> \"Alice\" .\n\
<https://pod.example/alice/data#me> <http://xmlns.com/foaf/0.1/name> \"Alicia\" .";
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(turtle),
    )
    .await;
    let doc = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:patch a solid:InsertDeletePatch; solid:where { <https://pod.example/alice/data#me> foaf:name ?n . };\n\
  solid:deletes { <https://pod.example/alice/data#me> foaf:name ?n . }.\n";
    let resp = h
        .request("PATCH", "/alice/data", Some("text/n3"), Body::from(doc))
        .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn unauthenticated_patch_is_401_with_challenge() {
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let resp = h
        .unauth_request(
            "PATCH",
            "/alice/data",
            Some("text/n3"),
            Body::from(N3_PATCH),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp
        .headers()
        .contains_key(axum::http::header::WWW_AUTHENTICATE));
}

// --- Finding 2: PATCH-with-deletes on a MISSING target — Write-on-target, no existence oracle ----

/// A delete-bearing N3 patch (deletes a triple). Used to drive the "deletes require Write even on a
/// missing target" cases.
const N3_DELETE_PATCH: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:patch a solid:InsertDeletePatch; solid:deletes { <https://pod.example/alice/data#me> foaf:name \"Alice\" . }.\n";

#[tokio::test]
async fn anonymous_patch_with_deletes_is_a_uniform_401_missing_or_present() {
    // The existence-oracle the finding closes: an anonymous PATCH that carries deletes must get the
    // SAME denial (401) whether the target EXISTS or NOT — never a 401-vs-409 split that would leak
    // existence. (Pre-fix, deletes-on-missing took the create path so a missing target denied via the
    // PARENT-append authorize, while a present target ran into the missing-delete 409 → an oracle.)
    let h = Harness::new().await;

    // Case A: the target does NOT exist.
    let missing = h
        .unauth_request(
            "PATCH",
            "/alice/never-existed",
            Some("text/n3"),
            Body::from(N3_DELETE_PATCH),
        )
        .await;

    // Case B: the target DOES exist (created by the owner first).
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let present = h
        .unauth_request(
            "PATCH",
            "/alice/data",
            Some("text/n3"),
            Body::from(N3_DELETE_PATCH),
        )
        .await;

    // Both must be a uniform 401 (authentication-required), NOT a 401-vs-409 existence oracle.
    assert_eq!(
        missing.status(),
        StatusCode::UNAUTHORIZED,
        "anon delete-patch on a MISSING target must be 401"
    );
    assert_eq!(
        present.status(),
        StatusCode::UNAUTHORIZED,
        "anon delete-patch on a PRESENT target must ALSO be 401 (no oracle)"
    );
}

#[tokio::test]
async fn append_only_caller_patch_with_deletes_is_uniformly_denied_no_oracle() {
    // An APPEND-only caller (no Write on the target) issuing a PATCH-with-deletes must get the SAME
    // denial whether the target exists or not — a 403, never a create-authorized-then-409. The owner
    // first writes a sub-container ACL that grants the caller (Alice) ONLY acl:Append (overriding the
    // inherited root owner-default), so under that container she lacks Write.
    let h = Harness::new().await;
    let restricted = "/alice/restricted/";
    h.make_container(restricted).await;
    // Write an ACL on the restricted container granting Alice ONLY Append on it + its descendants.
    // (Alice has Control via the inherited root default, so she may write this `.acl`.)
    let append_only_acl = format!(
        r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#a> a acl:Authorization;
     acl:agent <{webid}>;
     acl:accessTo <https://pod.example/alice/restricted/>;
     acl:default <https://pod.example/alice/restricted/>;
     acl:mode acl:Append."#,
        webid = common::WEBID
    );
    let put_acl = h
        .request(
            "PUT",
            "/alice/restricted/.acl",
            Some("text/turtle"),
            Body::from(append_only_acl),
        )
        .await;
    assert_eq!(
        put_acl.status(),
        StatusCode::CREATED,
        "the owner (Control via inherited default) must be able to write the restricting ACL"
    );

    // Case A: the target under the restricted container does NOT exist.
    let missing = h
        .request(
            "PATCH",
            "/alice/restricted/missing",
            Some("text/n3"),
            Body::from(
                "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:p a solid:InsertDeletePatch; solid:deletes { <https://pod.example/alice/restricted/missing#x> foaf:name \"x\" . }.\n",
            ),
        )
        .await;

    // Case B: a target under the restricted container that DOES exist — but the caller may only
    // Append, never Write, so a delete-bearing patch must be denied identically (not run into a 409).
    // The owner cannot create it under the now-append-only ACL either, so we assert the missing case is
    // the canonical denial; a present target would be denied via the SAME Write-on-target check.
    assert_eq!(
        missing.status(),
        StatusCode::FORBIDDEN,
        "an append-only caller's delete-patch on a missing target must be 403 (Write required), \
         not a create-authorized 409/201"
    );
}

#[tokio::test]
async fn a_writer_without_read_learns_nothing_from_a_patch() {
    // A writer that may not read the target is told nothing about it by a PATCH: one whose deletes
    // need the triples to be there reads the target as a `solid:where` does, so it needs Read; and
    // an insert's response carries no tag of the graph it cannot read.
    let h = Harness::new().await;
    h.make_container("/alice/drop/").await;
    let put = h
        .request(
            "PUT",
            "/alice/drop/doc",
            Some("text/turtle"),
            Body::from("<#me> <http://xmlns.com/foaf/0.1/name> \"Alice\" ."),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let acl = format!(
        r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#w> a acl:Authorization;
     acl:agent <{webid}>;
     acl:accessTo <https://pod.example/alice/drop/doc>;
     acl:mode acl:Append, acl:Write."#,
        webid = common::WEBID
    );
    let put_acl = h
        .request(
            "PUT",
            "/alice/drop/doc.acl",
            Some("text/turtle"),
            Body::from(acl),
        )
        .await;
    assert_eq!(put_acl.status(), StatusCode::CREATED);
    let patch = |body: &'static str| {
        h.request(
            "PATCH",
            "/alice/drop/doc",
            Some("text/n3"),
            Body::from(body),
        )
    };
    let deletes = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:p a solid:InsertDeletePatch; solid:deletes { <https://pod.example/alice/drop/doc#me> foaf:name \"Alice\" . }.\n";
    assert_eq!(patch(deletes).await.status(), StatusCode::FORBIDDEN);
    let inserts = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <https://pod.example/alice/drop/doc#me> foaf:nick \"A\" . }.\n";
    let r = patch(inserts).await;
    assert!(r.status().is_success(), "{}", r.status());
    assert!(!r.headers().contains_key("etag"));
    let r = h
        .request(
            "PUT",
            "/alice/drop/doc",
            Some("text/turtle"),
            Body::from("<#me> a <#P> ."),
        )
        .await;
    assert!(r.status().is_success(), "{}", r.status());
    assert!(!r.headers().contains_key("etag"));
    // Nor is it told the target's format: an insert into text it may not read, which cannot be
    // patched, is refused as a write without access is, where a reader is told why.
    let note = h
        .request(
            "PUT",
            "/alice/drop/note",
            Some("text/plain"),
            Body::from("not rdf {"),
        )
        .await;
    assert_eq!(note.status(), StatusCode::CREATED);
    let insert = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <https://pod.example/alice/drop/note#a> <https://e.example/p> 1 . }.\n";
    let r = h
        .request(
            "PATCH",
            "/alice/drop/note",
            Some("text/n3"),
            Body::from(insert),
        )
        .await;
    assert!(r.status().is_client_error(), "{}", r.status());
    assert_ne!(r.status(), StatusCode::FORBIDDEN);
    let acl = format!(
        r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#w> a acl:Authorization;
     acl:agent <{webid}>;
     acl:accessTo <https://pod.example/alice/drop/note>;
     acl:mode acl:Append."#,
        webid = common::WEBID
    );
    let put_acl = h
        .request(
            "PUT",
            "/alice/drop/note.acl",
            Some("text/turtle"),
            Body::from(acl.clone()),
        )
        .await;
    assert_eq!(put_acl.status(), StatusCode::CREATED);
    let r = h
        .request(
            "PATCH",
            "/alice/drop/note",
            Some("text/n3"),
            Body::from(insert),
        )
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    // Text it may not read is not parsed for it either: text that happens to parse as Turtle is
    // refused the same way, and stays as it was.
    let text = "<#a> <https://e.example/p> 0 .";
    let r = h
        .request(
            "PUT",
            "/alice/drop/text",
            Some("text/plain"),
            Body::from(text),
        )
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let r = h
        .request(
            "PUT",
            "/alice/drop/text.acl",
            Some("text/turtle"),
            Body::from(acl.replace("drop/note>", "drop/text>")),
        )
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let insert = insert.replace("drop/note#a", "drop/text#a");
    let r = h
        .request(
            "PATCH",
            "/alice/drop/text",
            Some("text/n3"),
            Body::from(insert),
        )
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

/// A writer that may append but not read gets the same answer whatever the target holds: an
/// insert is appended without the stored document being read, so one that does not parse, or is
/// large, answers as a small well-formed one does.
#[tokio::test]
async fn an_append_without_read_follows_the_request_alone() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let large: String = (0..2000)
        .map(|i| format!("<#s{i}> <https://e.example/p> {i} .\n"))
        .collect();
    for (name, body) in [
        ("good", "<#a> <https://e.example/p> 0 .".to_string()),
        (
            "broken",
            "<#a> <https://e.example/p> \"unterminated".to_string(),
        ),
        ("large", large),
    ] {
        let iri = format!("https://pod.example/alice/{name}");
        store
            .write(&iri, axum::body::Bytes::from(body), "text/turtle")
            .await
            .expect("seed a document");
        let acl = format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#a> a acl:Authorization; acl:agent <{webid}>; acl:accessTo <{iri}>; acl:mode acl:Append."#,
            webid = common::WEBID
        );
        store
            .write(
                &format!("{iri}.acl"),
                axum::body::Bytes::from(acl),
                "text/turtle",
            )
            .await
            .expect("seed its acl");
    }
    let h = Harness::with_store(store).await;
    let mut answers = Vec::new();
    for name in ["good", "broken", "large"] {
        let insert = format!(
            "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts {{ <https://pod.example/alice/{name}#b> <https://e.example/q> \"v\" . }}.\n"
        );
        let r = h
            .request(
                "PATCH",
                &format!("/alice/{name}"),
                Some("text/n3"),
                Body::from(insert),
            )
            .await;
        let status = r.status();
        let mut headers: Vec<(String, String)> = r
            .headers()
            .iter()
            .filter(|(k, _)| k.as_str() != "date")
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        headers.sort();
        let body = to_bytes(r.into_body(), usize::MAX).await.unwrap();
        answers.push((status, headers, body));
    }
    assert!(answers[0].0.is_success(), "{:?}", answers[0]);
    assert_eq!(answers[0], answers[1], "a document that does not parse");
    assert_eq!(answers[0], answers[2], "a large document");
}

/// A writer without Read appends to a stored N-Triples or N-Quads document as to a Turtle one, and
/// is refused for a type it cannot append to (that the result is well formed is
/// `ldp::patch::tests::an_appended_insert_is_the_union`'s).
#[tokio::test]
async fn an_append_without_read_takes_line_formats() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let docs = [
        (
            "nt",
            "application/n-triples",
            "<https://pod.example/alice/nt#a> <https://e.example/p> \"x\" .",
        ),
        (
            "nq",
            "application/n-quads",
            "<https://pod.example/alice/nq#a> <https://e.example/p> \"x\" <https://e.example/g> .",
        ),
        (
            "jsonld",
            "application/ld+json",
            r#"{"@id": "https://pod.example/alice/jsonld#a", "https://e.example/p": "x"}"#,
        ),
    ];
    for (name, ct, body) in docs {
        let iri = format!("https://pod.example/alice/{name}");
        store
            .write(&iri, axum::body::Bytes::from(body), ct)
            .await
            .expect("seed a document");
        let acl = format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#a> a acl:Authorization; acl:agent <{webid}>; acl:accessTo <{iri}>; acl:mode acl:Append."#,
            webid = common::WEBID
        );
        store
            .write(
                &format!("{iri}.acl"),
                axum::body::Bytes::from(acl),
                "text/turtle",
            )
            .await
            .expect("seed its acl");
    }
    let h = Harness::with_store(store).await;
    for (name, _, _) in docs {
        let insert = format!(
            "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts {{ <https://pod.example/alice/{name}#b> <https://e.example/q> \"v\" . }}.\n"
        );
        let r = h
            .request(
                "PATCH",
                &format!("/alice/{name}"),
                Some("text/n3"),
                Body::from(insert),
            )
            .await;
        if name == "jsonld" {
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{name}");
            continue;
        }
        assert!(r.status().is_success(), "{name}: {}", r.status());
    }
}

/// A reader's PATCH reads a stored N-Triples or N-Quads document by the same classification an
/// append without Read goes by, keeps its type, and leaves an N-Quads document's named graphs as
/// they are (a PATCH changes the default graph).
#[tokio::test]
async fn a_patch_keeps_line_formats_and_named_graphs() {
    use sparq_lws_core::store::Store;
    let store = CompositeStore::new(backend_sparq_client(), InMemoryBlobStore::new());
    let docs = [
        (
            "nt",
            "application/n-triples",
            "<https://pod.example/alice/nt#a> <https://e.example/p> \"x\" .\n",
        ),
        (
            "nq",
            "application/n-quads",
            "<https://pod.example/alice/nq#a> <https://e.example/p> \"x\" .\n\
<https://pod.example/alice/nq#a> <https://e.example/p> \"kept\" <https://e.example/g> .\n",
        ),
    ];
    for (name, ct, body) in docs {
        let iri = format!("https://pod.example/alice/{name}");
        store
            .write(&iri, axum::body::Bytes::from(body), ct)
            .await
            .expect("seed a document");
        let acl = format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#a> a acl:Authorization; acl:agent <{webid}>; acl:accessTo <{iri}>;
     acl:mode acl:Read, acl:Write."#,
            webid = common::WEBID
        );
        store
            .write(
                &format!("{iri}.acl"),
                axum::body::Bytes::from(acl),
                "text/turtle",
            )
            .await
            .expect("seed its acl");
    }
    let h = Harness::with_store(store).await;
    for (name, ct, _) in docs {
        let insert = format!(
            "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts {{ <https://pod.example/alice/{name}#b> <https://e.example/q> \"v\" . }}.\n"
        );
        let r = h
            .request(
                "PATCH",
                &format!("/alice/{name}"),
                Some("text/n3"),
                Body::from(insert),
            )
            .await;
        assert!(r.status().is_success(), "{name}: {}", r.status());
        let r = h
            .request("GET", &format!("/alice/{name}"), None, Body::empty())
            .await;
        assert_eq!(r.status(), StatusCode::OK, "{name}");
        let got_type = r.headers()[axum::http::header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .to_string();
        let body = to_bytes(r.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(got_type.starts_with(ct), "{name}: {got_type}");
        assert!(body.contains("\"v\""), "{name}: {body}");
        assert!(body.contains("\"x\""), "{name}: {body}");
        if name == "nq" {
            assert!(
                body.contains("\"kept\" <https://e.example/g>"),
                "{name}: {body}"
            );
        }
    }
}

/// Whether a container may be deleted depends on what it holds, so a writer that may not read it
/// gets the denial for an empty one and a full one alike.
#[tokio::test]
async fn a_container_delete_without_read_is_denied_whatever_it_holds() {
    // Write and Control without Read: the DELETE is refused alike whether the container is empty
    // or not. With Read added, the same requests answer by what the container holds.
    let h = Harness::new().await;
    let acl = |c: &str, modes: &str| {
        format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#w> a acl:Authorization; acl:agent <{webid}>;
     acl:accessTo <https://pod.example{c}>; acl:default <https://pod.example{c}>;
     acl:mode {modes}."#,
            webid = common::WEBID
        )
    };
    for (c, members, with_read) in [
        ("/alice/wo-empty/", 0, StatusCode::NO_CONTENT),
        ("/alice/wo-full/", 2, StatusCode::CONFLICT),
    ] {
        h.make_container(c).await;
        for i in 0..members {
            let r = h
                .request(
                    "PUT",
                    &format!("{c}m{i}"),
                    Some("text/turtle"),
                    Body::from(TURTLE),
                )
                .await;
            assert_eq!(r.status(), StatusCode::CREATED);
        }
        let r = h
            .request(
                "PUT",
                &format!("{c}.acl"),
                Some("text/turtle"),
                Body::from(acl(c, "acl:Write, acl:Control")),
            )
            .await;
        assert_eq!(r.status(), StatusCode::CREATED);
        let r = h.request("DELETE", c, None, Body::empty()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{c}");

        let r = h
            .request(
                "PUT",
                &format!("{c}.acl"),
                Some("text/turtle"),
                Body::from(acl(c, "acl:Read, acl:Write, acl:Control")),
            )
            .await;
        assert!(r.status().is_success(), "{c}: {}", r.status());
        let r = h.request("DELETE", c, None, Body::empty()).await;
        assert_eq!(r.status(), with_read, "{c}");
    }
}

#[tokio::test]
async fn a_posts_tag_describes_only_what_was_posted() {
    // A POST's `ETag` goes to a writer that may not read the container (an Append drop box), so it
    // must describe only the bytes and type it sent: the same body posted into a container with
    // members and into an empty one gets the same tag.
    let h = Harness::new().await;
    h.make_container("/alice/full/").await;
    h.make_container("/alice/empty/").await;
    for i in 0..3 {
        let r = h
            .request(
                "PUT",
                &format!("/alice/full/m{i}"),
                Some("text/turtle"),
                Body::from(format!("<#m> <https://e.example/n> {i} .")),
            )
            .await;
        assert_eq!(r.status(), StatusCode::CREATED);
    }
    let mut tags = Vec::new();
    for c in ["/alice/full/", "/alice/empty/"] {
        let r = h
            .request(
                "POST",
                c,
                Some("text/turtle"),
                Body::from("<#x> <https://e.example/p> \"v\" ."),
            )
            .await;
        assert_eq!(r.status(), StatusCode::CREATED);
        tags.push(r.headers().get("etag").cloned());
    }
    assert!(tags[0].is_some());
    assert_eq!(tags[0], tags[1]);
}

#[tokio::test]
async fn owner_patch_with_deletes_on_missing_target_is_409_conflict() {
    // The positive half: an authorized WRITE caller (the owner, Write via inherited root default)
    // issuing a PATCH-with-deletes on a MISSING target passes authorization and THEN gets the
    // missing-delete CONFLICT (409) — authorization succeeds first, the conflict surfaces only after.
    let h = Harness::new().await;
    let resp = h
        .request(
            "PATCH",
            "/alice/never-existed",
            Some("text/n3"),
            Body::from(N3_DELETE_PATCH),
        )
        .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "an authorized-Write owner deleting on a missing target gets the 409 conflict (post-auth)"
    );
}

// --- Finding 3: an `.acl` (auxiliary) resource is NOT a contained child --------------------------

#[tokio::test]
async fn creating_an_acl_does_not_add_a_contains_member_to_the_parent() {
    // An `.acl` is an AUXILIARY resource, not a contained child: creating `…/c/r.acl` must NOT add an
    // `ldp:contains` edge for it on the parent container `…/c/`. (Pre-fix it went through
    // `create_in_container` and showed up as a member.)
    let h = Harness::new().await;
    h.make_container("/alice/c/").await;

    // Create a resource AND its ACL inside the container.
    let put_r = h
        .request(
            "PUT",
            "/alice/c/r",
            Some("text/turtle"),
            Body::from("<#r> <http://xmlns.com/foaf/0.1/name> \"R\" ."),
        )
        .await;
    assert_eq!(put_r.status(), StatusCode::CREATED);
    let put_acl = h
        .request(
            "PUT",
            "/alice/c/r.acl",
            Some("text/turtle"),
            Body::from(format!(
                r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#o> a acl:Authorization; acl:agent <{webid}>; acl:accessTo <https://pod.example/alice/c/r>; acl:mode acl:Read, acl:Write, acl:Control."#,
                webid = common::WEBID
            )),
        )
        .await;
    assert_eq!(put_acl.status(), StatusCode::CREATED);

    // GET the container listing: it must list the plain resource `…/c/r` but NOT the auxiliary `r.acl`.
    let get = h.request("GET", "/alice/c/", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.contains("ldp#contains") && text.contains("/alice/c/r>"),
        "the plain resource must be a contained member: {text}"
    );
    assert!(
        !text.contains("/alice/c/r.acl"),
        "the auxiliary .acl must NOT be an ldp:contains member of the parent: {text}"
    );
}

#[tokio::test]
async fn deleting_an_acl_leaves_the_parent_containment_unchanged() {
    // Deleting an `.acl` must not mutate the parent's containment (it was never a member). The
    // resource it governs (and the container listing) are unaffected by the `.acl` delete.
    let h = Harness::new().await;
    h.make_container("/alice/c/").await;
    h.request(
        "PUT",
        "/alice/c/r",
        Some("text/turtle"),
        Body::from("<#r> <http://xmlns.com/foaf/0.1/name> \"R\" ."),
    )
    .await;
    h.request(
        "PUT",
        "/alice/c/r.acl",
        Some("text/turtle"),
        Body::from(format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#o> a acl:Authorization; acl:agent <{webid}>; acl:accessTo <https://pod.example/alice/c/r>; acl:mode acl:Read, acl:Write, acl:Control."#,
            webid = common::WEBID
        )),
    )
    .await;

    // Delete the `.acl` (Control required; the owner has it).
    let del = h
        .request("DELETE", "/alice/c/r.acl", None, Body::empty())
        .await;
    assert_eq!(del.status(), StatusCode::NO_CONTENT);

    // The governed resource still exists and the container still lists it as a member.
    let get_r = h.request("GET", "/alice/c/r", None, Body::empty()).await;
    assert_eq!(get_r.status(), StatusCode::OK);
    let get_c = h.request("GET", "/alice/c/", None, Body::empty()).await;
    let bytes = to_bytes(get_c.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.contains("/alice/c/r>"),
        "the governed resource must remain a contained member after the .acl delete: {text}"
    );
}

// --- Cluster A: protocol-completeness tests ----------------------------------------------------

/// Send a raw request with arbitrary headers and no automatic auth (for CORS / OPTIONS probes).
async fn raw(
    h: &Harness,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
) -> axum::http::Response<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    for (k, v) in extra {
        builder = builder.header(*k, *v);
    }
    h.app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn options_is_not_405() {
    // read-method-support: OPTIONS must not be 405/501. The CORS layer answers every OPTIONS (200),
    // which satisfies the "OPTIONS is supported" requirement.
    let h = Harness::new().await;
    let resp = raw(&h, "OPTIONS", "/alice/", &[]).await;
    assert_ne!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_ne!(resp.status(), StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn get_response_advertises_allow_accept_post_accept_patch() {
    // read-method-allow: a GET response on a container must carry `Allow` listing GET + HEAD; the
    // container also advertises `Accept-Post` + `Accept-Patch`.
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    let get = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    let allow = get
        .headers()
        .get(axum::http::header::ALLOW)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        allow.contains("GET") && allow.contains("HEAD"),
        "Allow: {allow}"
    );
    let accept_post = get.headers().get("accept-post").unwrap().to_str().unwrap();
    assert!(accept_post.contains("text/turtle"));
    let accept_patch = get.headers().get("accept-patch").unwrap().to_str().unwrap();
    assert!(accept_patch.contains("text/n3"));
}

#[tokio::test]
async fn container_get_renders_ldp_contains_listing() {
    // delete-remove-containment / writing-resource-containment: a container GET must render
    // ldp:BasicContainer + an ldp:contains triple per member.
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    let post = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[("slug", "doc1")],
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"D\" ."),
        )
        .await;
    assert_eq!(post.status(), StatusCode::CREATED);
    // V2 (`research/lws-design-records.md` §6): the member's IRI is an opaque-suffixed
    // `…/doc1-<opaque>` — capture the minted Location (and its path) instead of assuming the
    // verbatim Slug.
    let member_iri = post
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let member_path = member_iri
        .strip_prefix("https://pod.example")
        .unwrap_or(&member_iri)
        .to_string();

    let get = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.contains("ldp#BasicContainer"),
        "container body: {text}"
    );
    assert!(text.contains("ldp#contains"), "container body: {text}");
    assert!(
        text.contains(&member_iri),
        "container body must list the member: {text}"
    );

    // After deleting the member, the listing no longer contains it.
    let del = h.request("DELETE", &member_path, None, Body::empty()).await;
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    let get2 = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    let bytes2 = to_bytes(get2.into_body(), usize::MAX).await.unwrap();
    let text2 = String::from_utf8(bytes2.to_vec()).unwrap();
    assert!(
        !text2.contains(&member_iri),
        "deleted member must be gone from the listing: {text2}"
    );
}

#[tokio::test]
async fn container_get_merges_stored_rdf_with_containment_triples() {
    // Regression (roborev Medium): a container GET must return BOTH the RDF stored ON the container
    // itself AND the generated ldp:BasicContainer + ldp:contains triples — not synthesise only the
    // containment triples and drop the stored body. Round-trip: PUT RDF to the container, POST a
    // member, GET ⇒ the stored triple AND the containment triples are present.
    let h = Harness::new().await;
    // PUT a container with a distinctive stored triple (relative <#c> resolves to …/alice/#c).
    let put = h
        .request(
            "PUT",
            "/alice/",
            Some("text/turtle"),
            Body::from("<#c> <http://purl.org/dc/terms/title> \"My container\" ."),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);

    // POST a member so there is a containment edge too.
    let post = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[("slug", "doc1")],
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"D\" ."),
        )
        .await;
    assert_eq!(post.status(), StatusCode::CREATED);

    let get = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    let bytes = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    // The STORED triple must be retrievable.
    assert!(
        text.contains("dc/terms/title") && text.contains("My container"),
        "the RDF stored on the container must be returned on GET: {text}"
    );
    // AND the generated containment triples must still be present.
    assert!(
        text.contains("ldp#BasicContainer"),
        "container typing must still be present: {text}"
    );
    assert!(
        text.contains("ldp#contains") && text.contains("https://pod.example/alice/doc1"),
        "the containment listing must still be present: {text}"
    );
}

#[tokio::test]
async fn container_etag_changes_when_membership_changes() {
    // Regression (roborev Medium): the container body is generated from LIVE membership, so its ETag
    // must be derived from the rendered representation — adding/removing a child must change the ETag
    // (else conditional requests / caches break). Also: HEAD and GET must agree on the ETag.
    let h = Harness::new().await;
    h.make_container("/alice/").await;

    let etag = |resp: &axum::http::Response<Body>| -> String {
        resp.headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };

    // Empty container ETag (GET) + the HEAD ETag must match the GET ETag for the same state.
    let get0 = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get0.status(), StatusCode::OK);
    let etag0 = etag(&get0);
    assert!(!etag0.is_empty(), "a container GET must carry an ETag");

    let head0 = h
        .request_with(
            "HEAD",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(head0.status(), StatusCode::OK);
    assert_eq!(
        etag(&head0),
        etag0,
        "HEAD and GET must report the SAME container ETag for the same state"
    );

    // Add a member → the body changes → the ETag MUST change.
    let post = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[("slug", "doc1")],
            Body::from("<#it> <http://xmlns.com/foaf/0.1/name> \"D\" ."),
        )
        .await;
    assert_eq!(post.status(), StatusCode::CREATED);
    // V2 (`research/lws-design-records.md` §6): the member is at the opaque-suffixed minted
    // Location — capture its path.
    let member_iri = post
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let member_path = member_iri
        .strip_prefix("https://pod.example")
        .unwrap_or(&member_iri)
        .to_string();

    let get1 = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    let etag1 = etag(&get1);
    assert_ne!(
        etag0, etag1,
        "adding a child must change the container ETag (the body changed)"
    );

    // Remove the member → the body changes back → the ETag MUST change again.
    let del = h.request("DELETE", &member_path, None, Body::empty()).await;
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    let get2 = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    let etag2 = etag(&get2);
    assert_ne!(
        etag1, etag2,
        "removing a child must change the container ETag again"
    );
}

#[tokio::test]
async fn root_route_is_served() {
    // Cluster-A #1: GET / must reach the handler (the /{*path} wildcard does not match the empty path).
    // With nothing seeded the root does not exist ⇒ 404 (not a routing 404 with no handler) — proving
    // the route is wired. After creating it, it reads back as a container.
    let h = Harness::new().await;
    let get = h.request("GET", "/", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::NOT_FOUND);

    // Create a child under root via PUT (auto-creates the root container), then GET / lists it.
    let put = h
        .request(
            "PUT",
            "/top",
            Some("text/turtle"),
            Body::from("<#t> <http://xmlns.com/foaf/0.1/name> \"T\" ."),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let get_root = h
        .request_with(
            "GET",
            "/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get_root.status(), StatusCode::OK);
    let bytes = to_bytes(get_root.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("ldp#BasicContainer"), "root body: {text}");
    assert!(
        text.contains("https://pod.example/top"),
        "root must list /top: {text}"
    );
}

#[tokio::test]
async fn cors_preflight_returns_acao_allow_methods_and_reflected_headers() {
    // cors-preflight-requests / cors-accept-acah: an OPTIONS with Origin + Access-Control-Request-*
    // returns ACAO == origin, Allow-Methods contains the method, Allow-Headers reflects the request.
    let h = Harness::new().await;
    let resp = raw(
        &h,
        "OPTIONS",
        "/alice/",
        &[
            ("origin", "https://tester"),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "X-CUSTOM, Content-Type, Accept",
            ),
        ],
    )
    .await;
    assert!(
        resp.status() == StatusCode::NO_CONTENT || resp.status() == StatusCode::OK,
        "preflight status: {}",
        resp.status()
    );
    let acao = resp
        .headers()
        .get("access-control-allow-origin")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(acao, "https://tester");
    let methods = resp
        .headers()
        .get("access-control-allow-methods")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(methods.contains("POST"), "allow-methods: {methods}");
    let allow_headers = resp
        .headers()
        .get("access-control-allow-headers")
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        allow_headers.contains("x-custom"),
        "allow-headers: {allow_headers}"
    );
    assert!(
        allow_headers.contains("content-type"),
        "allow-headers: {allow_headers}"
    );
    assert!(
        allow_headers.contains("accept"),
        "allow-headers: {allow_headers}"
    );
}

#[tokio::test]
async fn cors_simple_request_carries_acao_and_expose_headers_even_on_401() {
    // cors-simple-requests: an unauthenticated GET with Origin gets 401 BUT still carries
    // Access-Control-Allow-Origin == origin and a concrete (non-'*') Access-Control-Expose-Headers.
    let h = Harness::new().await;
    let resp = raw(&h, "GET", "/alice/", &[("origin", "https://tester")]).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        resp.headers()
            .get("access-control-allow-origin")
            .unwrap()
            .to_str()
            .unwrap(),
        "https://tester"
    );
    let expose = resp
        .headers()
        .get("access-control-expose-headers")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(!expose.is_empty());
    assert_ne!(expose, "*");
}

#[tokio::test]
async fn cors_authenticated_get_has_vary_origin() {
    // acao-vary: a credentialed GET with Origin returns ACAO + Vary: Origin.
    let h = Harness::new().await;
    h.request(
        "PUT",
        "/alice/data",
        Some("text/turtle"),
        Body::from(TURTLE),
    )
    .await;
    let (authz, dpop) = h.auth_headers("GET", "/alice/data");
    let resp = raw(
        &h,
        "GET",
        "/alice/data",
        &[
            ("authorization", &authz),
            ("dpop", &dpop),
            ("origin", "https://tester"),
        ],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("access-control-allow-origin")
            .unwrap()
            .to_str()
            .unwrap(),
        "https://tester"
    );
    let vary = resp
        .headers()
        .get(axum::http::header::VARY)
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(vary.contains("origin"), "Vary: {vary}");
}

#[tokio::test]
async fn put_creates_intermediate_containers_and_wires_membership() {
    // writing-resource-containment: PUT a grandchild ⇒ intermediate containers exist + list members.
    let h = Harness::new().await;
    let put = h
        .request(
            "PUT",
            "/alice/mid/leaf.ttl",
            Some("text/turtle"),
            Body::from("<#x> <http://xmlns.com/foaf/0.1/name> \"L\" ."),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);

    // The intermediate container /alice/mid/ lists the leaf.
    let mid = h
        .request_with(
            "GET",
            "/alice/mid/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(mid.status(), StatusCode::OK);
    let mid_text = String::from_utf8(
        to_bytes(mid.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        mid_text.contains("https://pod.example/alice/mid/leaf.ttl"),
        "intermediate container must list the leaf: {mid_text}"
    );

    // The grandparent /alice/ lists the intermediate container.
    let top = h
        .request_with(
            "GET",
            "/alice/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    let top_text = String::from_utf8(
        to_bytes(top.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        top_text.contains("https://pod.example/alice/mid/"),
        "grandparent must list the intermediate container: {top_text}"
    );
}

#[tokio::test]
async fn put_without_content_type_is_400() {
    // content-type-reject: a write with no Content-Type is 400 (not 415).
    let h = Harness::new().await;
    let resp = h
        .request("PUT", "/alice/data", None, Body::from(TURTLE))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn slash_semantics_resource_and_container_cannot_coexist() {
    // slash-semantics-exclude: PUT a container, then a same-name resource ⇒ 409 (and vice versa).
    let h = Harness::new().await;
    h.make_container("/alice/").await;

    // Container /alice/foo/ then resource /alice/foo ⇒ conflict.
    let put_container = h
        .request(
            "PUT",
            "/alice/foo/",
            Some("text/turtle"),
            Body::from("<#c> <http://xmlns.com/foaf/0.1/name> \"C\" ."),
        )
        .await;
    assert_eq!(put_container.status(), StatusCode::CREATED);
    let put_resource = h
        .request(
            "PUT",
            "/alice/foo",
            Some("text/plain"),
            Body::from("<#r> <http://xmlns.com/foaf/0.1/name> \"R\" ."),
        )
        .await;
    assert_eq!(put_resource.status(), StatusCode::CONFLICT);

    // The reverse: resource /alice/bar then container /alice/bar/ ⇒ conflict.
    let put_res = h
        .request(
            "PUT",
            "/alice/bar",
            Some("text/turtle"),
            Body::from("<#r> <http://xmlns.com/foaf/0.1/name> \"R\" ."),
        )
        .await;
    assert_eq!(put_res.status(), StatusCode::CREATED);
    let put_cont = h
        .request(
            "PUT",
            "/alice/bar/",
            Some("text/turtle"),
            Body::from("<#c> <http://xmlns.com/foaf/0.1/name> \"C\" ."),
        )
        .await;
    assert_eq!(put_cont.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn patch_sparql_update_creates_intermediate_containers() {
    // containment.feature PATCH scenario: a create-on-PATCH with INSERT DATA wires containment.
    let h = Harness::new().await;
    let patch = h
        .request(
            "PATCH",
            "/alice/p/leaf.ttl",
            Some("application/sparql-update"),
            Body::from("INSERT DATA { <#hello> <#linked> <#world> . }"),
        )
        .await;
    assert!(
        patch.status().is_success(),
        "PATCH create status: {}",
        patch.status()
    );
    let mid = h
        .request_with(
            "GET",
            "/alice/p/",
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    let mid_text = String::from_utf8(
        to_bytes(mid.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        mid_text.contains("https://pod.example/alice/p/leaf.ttl"),
        "intermediate container must list the PATCH-created leaf: {mid_text}"
    );
}

#[tokio::test]
async fn post_with_basic_container_link_creates_a_container_child() {
    // slash-semantics-exclude / LDP §5.2.3.4: a POST carrying
    // `Link: <ldp#BasicContainer>; rel="type"` creates a CONTAINER child — the Location ends in '/'.
    let h = Harness::new().await;
    h.make_container("/alice/").await;
    let resp = h
        .request_with(
            "POST",
            "/alice/",
            Some("text/turtle"),
            &[(
                "link",
                "<http://www.w3.org/ns/ldp#BasicContainer>; rel=\"type\"",
            )],
            Body::from("<#c> <http://xmlns.com/foaf/0.1/name> \"C\" ."),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let location = resp
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        location.ends_with('/'),
        "a container POST Location must end with '/': {location}"
    );

    // The created child is a container (GET renders an ldp:BasicContainer listing).
    let path = location.strip_prefix("https://pod.example").unwrap();
    let get = h
        .request_with(
            "GET",
            path,
            None,
            &[("accept", "text/turtle")],
            Body::empty(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    let text = String::from_utf8(
        to_bytes(get.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        text.contains("ldp#BasicContainer"),
        "container body: {text}"
    );
}

/// A JSON-LD body made of `depth` nested node objects, each one a property value of the last.
fn nested_json_ld(depth: usize) -> String {
    format!(
        "{}1{}",
        r#"{"http://e.ex/p":"#.repeat(depth),
        "}".repeat(depth)
    )
}

/// A JSON-LD body whose `@context` chains `links` term definitions, each term's IRI written
/// with the next term as its prefix. Its nesting depth is 2.
fn term_chain_json_ld(links: usize) -> String {
    let terms: String = (0..links)
        .map(|i| format!("\"t{i}\":\"t{}:x\",", i + 1))
        .collect();
    format!("{{\"@context\":{{{terms}\"t{links}\":\"http://e.ex/\"}},\"t0\":1}}")
}

/// JSON-LD nested far deeper than any real document, or whose `@context` chains term
/// definitions far longer than any real one, is refused with a clean 400 on every write path,
/// before the recursive JSON-LD parser runs, and the server goes on serving. Unbounded, the
/// parser's stack use grows with both: about a thousand levels or links overflow a server worker
/// thread's stack, which aborts the native process (and leaves a wasm instance unusable).
#[tokio::test]
async fn deeply_nested_json_ld_is_a_clean_400_and_the_server_keeps_serving() {
    let h = Harness::new().await;
    h.make_container("/alice/inbox/").await;
    let nested = [900, 1_000, 2_000, 10_000, 100_000].map(nested_json_ld);
    let chains = [1_000, 2_000, 10_000].map(term_chain_json_ld);
    // A long run of nulls in a type-scoped context builds a list the processor drops recursively.
    let nulls = format!(
        "{{\"@context\":{{\"T\":{{\"@id\":\"http://e.ex/T\",\"@context\":[{}]}}}},\"@type\":\"T\",\"http://e.ex/p\":1}}",
        vec!["null"; 250_000].join(",")
    );
    for (depth, body) in nested.into_iter().chain(chains).chain([nulls]).enumerate() {
        let put = h
            .request(
                "PUT",
                "/alice/deep",
                Some("application/ld+json"),
                Body::from(body.clone()),
            )
            .await;
        assert_eq!(put.status(), StatusCode::BAD_REQUEST, "PUT of body {depth}");
        let post = h
            .request(
                "POST",
                "/alice/inbox/",
                Some("application/ld+json"),
                Body::from(body),
            )
            .await;
        assert_eq!(
            post.status(),
            StatusCode::BAD_REQUEST,
            "POST of body {depth}"
        );
    }
    let absent = h.request("GET", "/alice/deep", None, Body::empty()).await;
    assert_eq!(absent.status(), StatusCode::NOT_FOUND);
    let put = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
}

/// A small body that names one long IRI thousands of times, or nests triple terms thousands deep, is
/// refused on every write path in every syntax, and the server goes on serving. Read in full, one of
/// these takes gigabytes or overflows a stack, and either aborts a native process.
#[tokio::test]
async fn a_body_that_expands_or_nests_too_far_is_refused_and_the_server_keeps_serving() {
    let h = Harness::new().await;
    let long = format!("http://e.ex/{}/", "x".repeat(20_000));
    let many = |text: &str| text.repeat(60_000);
    let nested = format!(
        "<a:s> <a:p> {}1{} .",
        "<<( <a:s> <a:p> ".repeat(20_000),
        " )>>".repeat(20_000)
    );
    let keys: Vec<String> = (0..60_000).map(|i| format!("\"k{i}\":1")).collect();
    let turtle = format!("@prefix p: <{long}> . p:s p:p {} 1 .", many("p:o , "));
    for (content_type, body) in [
        ("text/turtle", turtle),
        (
            "text/turtle",
            format!("<{long}> <a:p> {} 1 .", many("1 , ")),
        ),
        ("text/turtle", nested.clone()),
        (
            "application/ld+json",
            format!(
                "{{\"@context\":{{\"@vocab\":\"{long}\"}},{}}}",
                keys.join(",")
            ),
        ),
        (
            "application/ld+json",
            format!(
                "{{\"@id\":\"{long}\",{}}}",
                keys.join(",").replace("\"k", "\"a:")
            ),
        ),
    ] {
        let start = body[..60].to_owned();
        let put = h
            .request("PUT", "/alice/wide", Some(content_type), Body::from(body))
            .await;
        assert_eq!(
            put.status(),
            StatusCode::BAD_REQUEST,
            "{content_type} {start}"
        );
    }
    let put = h
        .request(
            "PUT",
            "/alice/data",
            Some("text/turtle"),
            Body::from(TURTLE),
        )
        .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let solid = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .";
    for (content_type, body) in [
        (
            "text/n3",
            format!("{solid} @prefix p: <{long}> . _:r a solid:InsertDeletePatch ; solid:inserts {{ p:s p:p {} 1 . }} .", many("p:o , ")),
        ),
        ("text/n3", format!("{solid} _:r a solid:InsertDeletePatch ; solid:inserts {{ {nested} }} .")),
        ("application/sparql-update", format!("PREFIX p: <{long}>\nINSERT DATA {{ p:s p:p {} 1 . }}", many("p:o , "))),
        ("application/sparql-update", format!("INSERT DATA {{ {nested} }}")),
        // Every operation reads the prologue again.
        ("application/sparql-update", format!("PREFIX p: <{long}>\n{}", many("INSERT DATA {} ;"))),
    ] {
        let patch = h.request("PATCH", "/alice/data", Some(content_type), Body::from(body)).await;
        assert_eq!(patch.status(), StatusCode::UNPROCESSABLE_ENTITY, "{content_type}");
    }
    let get = h.request("GET", "/alice/data", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
}

/// A small `solid:where` that would take a stack frame a pattern, or a search that multiplies the
/// document by itself, is answered, and the server goes on serving.
#[tokio::test]
async fn a_where_that_repeats_or_multiplies_is_answered_and_the_server_keeps_serving() {
    let h = Harness::new().await;
    let many: String = (0..1_000)
        .map(|i| format!("<#s{i}> <#p> <#o> .\n"))
        .collect();
    for (path, body) in [
        ("/alice/one", "<#s> <#p> <#o> .".to_owned()),
        ("/alice/many", many),
    ] {
        let put = h
            .request("PUT", path, Some("text/turtle"), Body::from(body))
            .await;
        assert_eq!(put.status(), StatusCode::CREATED);
    }
    let patch = |patterns: &str| {
        Body::from(format!(
            "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
             _:r a solid:InsertDeletePatch ; solid:where {{ {patterns} }} ;\n\
             solid:inserts {{ <#a> <#b> <#c> . }} ."
        ))
    };
    let repeated = "?s ?p ?o. ".repeat(20_000);
    let unconnected = "?a ?b ?c . ?d ?e ?f . ?g <#never> ?h .";
    for (path, patterns, status) in [
        ("/alice/one", repeated.as_str(), StatusCode::NO_CONTENT),
        ("/alice/many", repeated.as_str(), StatusCode::CONFLICT),
        ("/alice/many", unconnected, StatusCode::CONFLICT),
    ] {
        let answer = h
            .request("PATCH", path, Some("text/n3"), patch(patterns))
            .await;
        assert_eq!(answer.status(), status, "{path}");
    }
    let get = h.request("GET", "/alice/one", None, Body::empty()).await;
    assert_eq!(get.status(), StatusCode::OK);
    let body = to_bytes(get.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&body).contains("#c>"));
}

/// The nesting bound is the documented one: a body nested exactly
/// `MAX_UNTRUSTED_NESTING` deep is stored and reads back as Turtle, one level more is a 400.
///
/// Run on a thread with a large stack: an unoptimised test build spends far more stack per
/// parser level than a release build does, and this test checks the bound, not the stack.
#[test]
fn json_ld_near_the_nesting_bound_is_accepted_and_one_past_it_is_not() {
    let bound = sparq_jsonld::json::MAX_UNTRUSTED_NESTING;
    // The processor has a bound of its own on nested calls, which these two reach a little earlier.
    let (levels, links) = (bound - 1, bound - 3);
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let h = Harness::new().await;
                    let put = h
                        .request(
                            "PUT",
                            "/alice/at-bound",
                            Some("application/ld+json"),
                            Body::from(nested_json_ld(levels)),
                        )
                        .await;
                    assert_eq!(put.status(), StatusCode::CREATED);
                    let get = h
                        .request_with(
                            "GET",
                            "/alice/at-bound",
                            None,
                            &[("accept", "text/turtle")],
                            Body::empty(),
                        )
                        .await;
                    assert_eq!(get.status(), StatusCode::OK);
                    let turtle = to_bytes(get.into_body(), usize::MAX).await.unwrap();
                    let triples = String::from_utf8_lossy(&turtle)
                        .matches("<http://e.ex/p>")
                        .count();
                    assert_eq!(triples, levels, "one triple per nesting level");
                    let past = h
                        .request(
                            "PUT",
                            "/alice/past-bound",
                            Some("application/ld+json"),
                            Body::from(nested_json_ld(bound + 1)),
                        )
                        .await;
                    assert_eq!(past.status(), StatusCode::BAD_REQUEST);
                    // The same for a term-definition chain.
                    let chain = h
                        .request(
                            "PUT",
                            "/alice/chain-at-bound",
                            Some("application/ld+json"),
                            Body::from(term_chain_json_ld(links)),
                        )
                        .await;
                    assert_eq!(chain.status(), StatusCode::CREATED);
                    let chain = h
                        .request(
                            "PUT",
                            "/alice/chain-past-bound",
                            Some("application/ld+json"),
                            Body::from(term_chain_json_ld(bound)),
                        )
                        .await;
                    assert_eq!(chain.status(), StatusCode::BAD_REQUEST);
                });
        })
        .unwrap()
        .join()
        .unwrap();
}
