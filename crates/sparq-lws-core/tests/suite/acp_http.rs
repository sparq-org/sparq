//! Access Control Policy as the access control system of the Solid surface, over HTTP: every path
//! that authorizes decides by the `.acr`s in the store, and none by an `.acl`.
#![cfg(all(feature = "acp", not(target_arch = "wasm32")))]

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use common::{jwks_provider, mint_access_token_from, mint_dpop_proof, KeyKit, BASE_URL, ISSUER};
use solid_oidc_verifier::config::VerifierConfig;
use solid_oidc_verifier::replay::InMemoryReplayStore;
use solid_oidc_verifier::verifier::Verifier;
use sparq_lws_core::app::{build_router, AppState};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::authz::AccessControl;
use sparq_lws_core::error::{ServerError, ServerResult};
use sparq_lws_core::ldp::handler::LdpState;
use sparq_lws_core::store::history::{HistoryConfig, TrashEntry, TrashFields};
use sparq_lws_core::store::{
    CompositeStore, DeleteOutcome, InMemoryBlobStore, InMemorySparqClient, Lifecycle, Resource,
    ResourceMeta, Store, ValidatedChildIri,
};
use tower::ServiceExt;

const OWNER: &str = common::WEBID;
const BOB: &str = "https://bob.example/#me";
const CAROL: &str = "https://carol.example/#me";
const APP: &str = "https://app.example/id";
const OTHER_APP: &str = "https://other.example/id";
const TURTLE: (&str, &str) = ("content-type", "text/turtle");
const PREFIXES: &str = "@prefix acp: <http://www.w3.org/ns/solid/acp#>.\n\
                        @prefix acl: <http://www.w3.org/ns/auth/acl#>.\n";

type Memory = CompositeStore<InMemorySparqClient, InMemoryBlobStore>;

/// A policy that applies to the resource (`accessControl`) or to what is in it
/// (`memberAccessControl`), allowing `modes` to whoever `matcher` describes.
fn policy(name: &str, property: &str, modes: &str, matcher: &str) -> String {
    format!(
        "<> acp:{property} <#{name}-control>. <#{name}-control> acp:apply <#{name}>.\n\
         <#{name}> acp:allow {modes}; acp:anyOf <#{name}-matcher>.\n\
         <#{name}-matcher> {matcher}.\n"
    )
}

fn reads(who: &str) -> String {
    policy(
        "reads",
        "accessControl",
        "acl:Read",
        &format!("acp:agent <{who}>"),
    )
}

/// The root container, governed by an ACR that gives the owner everything everywhere. The `.acl`
/// beside it opens the whole pod to anyone: a path that still read it would let them in.
async fn seeded(store: Memory) -> Memory {
    let root = format!("{BASE_URL}/");
    let everything = "acl:Read, acl:Write, acl:Append, acl:Control";
    let owner = format!("acp:agent <{OWNER}>");
    let acr = PREFIXES.to_string()
        + &policy("own", "accessControl", everything, &owner)
        + &policy("own-members", "memberAccessControl", everything, &owner);
    let acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
         <#anyone> a acl:Authorization; acl:agentClass <http://xmlns.com/foaf/0.1/Agent>;\n\
           acl:accessTo <{root}>; acl:default <{root}>;\n\
           acl:mode acl:Read, acl:Write, acl:Control."
    );
    for (iri, body) in [
        (root.clone(), String::new()),
        (format!("{root}.acr"), acr),
        (format!("{root}.acl"), acl),
    ] {
        store
            .write(&iri, Bytes::from(body), "text/turtle")
            .await
            .unwrap();
    }
    store
}

fn memory() -> Memory {
    CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
}

struct World {
    app: axum::Router,
    issuer: KeyKit,
    client: KeyKit,
}

type Answer = (StatusCode, HeaderMap, String);

impl World {
    async fn new() -> Self {
        Self::over(seeded(memory()).await)
    }

    fn over<S: Store + 'static>(store: S) -> Self {
        Self::with(store, |_| ())
    }

    fn with<S: Store + 'static>(store: S, configure: impl FnOnce(&mut LdpState<S>)) -> Self {
        let issuer = KeyKit::generate();
        let config = VerifierConfig::new(vec![ISSUER.to_string()], BASE_URL);
        let replay = InMemoryReplayStore::with_window(config.replay_ttl());
        let verifier = Verifier::new(config, jwks_provider(&issuer), replay).unwrap();
        let mut ldp = LdpState::new(store, BASE_URL);
        ldp.set_access_control(AccessControl::from_setting("acp", 64, 300).unwrap());
        configure(&mut ldp);
        Self {
            app: build_router(AppState::new(AuthContext::new(verifier, BASE_URL), ldp)),
            issuer,
            client: KeyKit::generate(),
        }
    }

    async fn call(
        &self,
        who: Option<&str>,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Answer {
        self.call_through(APP, who, method, path, headers, body)
            .await
    }

    async fn call_through(
        &self,
        client: &str,
        who: Option<&str>,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(who) = who {
            let path = uri.split('?').next().unwrap();
            let token = mint_access_token_from(&self.issuer, &self.client.thumbprint, who, client);
            let proof = mint_dpop_proof(&self.client, method, &format!("{BASE_URL}{path}"), &token);
            request = request
                .header("authorization", format!("DPoP {token}"))
                .header("dpop", proof);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let (parts, body) = self
            .app
            .clone()
            .oneshot(request)
            .await
            .unwrap()
            .into_parts();
        let body = to_bytes(body, usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&body).into_owned();
        (parts.status, parts.headers, body)
    }

    async fn status(&self, who: Option<&str>, method: &str, path: &str) -> StatusCode {
        self.call(who, method, path, &[], "").await.0
    }

    /// The owner stores `body` at `path`.
    async fn put(&self, path: &str, body: &str) {
        let body = format!("{PREFIXES}{body}");
        let (status, ..) = self.call(Some(OWNER), "PUT", path, &[TURTLE], &body).await;
        assert!(status.is_success(), "PUT {path}: {status}");
    }
}

fn links(headers: &HeaderMap) -> Vec<&str> {
    headers
        .get_all("link")
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_grant_written_by_the_owner_opens_the_resource_until_it_is_removed() {
    let world = World::new().await;
    world.put("/note", "<#it> acl:label \"hello\".").await;
    for who in [Some(BOB), Some(CAROL)] {
        assert_eq!(
            world.status(who, "GET", "/note").await,
            StatusCode::FORBIDDEN
        );
    }

    world.put("/note.acr", &reads(BOB)).await;
    for method in ["GET", "HEAD"] {
        let (status, headers, _) = world.call(Some(BOB), method, "/note", &[], "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["wac-allow"], "user=\"read\",public=\"\"");
        assert_eq!(world.status(Some(CAROL), method, "/note").await, 403);
        let (status, headers, _) = world.call(None, method, "/note", &[], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(headers.contains_key("www-authenticate"));
    }
    // Reading is all Bob was given.
    let write = world
        .call(Some(BOB), "PUT", "/note", &[TURTLE], "<#a> <#b> <#c>.")
        .await;
    assert_eq!(write.0, StatusCode::FORBIDDEN);
    assert_eq!(world.status(Some(BOB), "DELETE", "/note").await, 403);
    // The root ACR's grant to the owner is still in force beside the resource's own ACR.
    let (_, headers, _) = world.call(Some(OWNER), "GET", "/note", &[], "").await;
    assert_eq!(
        headers["wac-allow"],
        "user=\"read write append control\",public=\"\""
    );

    // Opening it to everyone shows in both audiences.
    let public = policy(
        "all",
        "accessControl",
        "acl:Read",
        "acp:agent acp:PublicAgent",
    );
    world.put("/note.acr", &public).await;
    let (status, headers, _) = world.call(None, "GET", "/note", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["wac-allow"], "user=\"read\",public=\"read\"");

    // Taking the grant away works at once, by a rewrite and by a delete alike.
    world.put("/note.acr", &reads(CAROL)).await;
    assert_eq!(world.status(Some(BOB), "GET", "/note").await, 403);
    assert_eq!(world.status(None, "GET", "/note").await, 401);
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 200);
    assert_eq!(world.status(Some(OWNER), "DELETE", "/note.acr").await, 204);
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 403);
}

#[tokio::test]
async fn member_policies_reach_everything_below_and_a_deny_wins() {
    let world = World::new().await;
    world.put("/c/d/r", "<#a> <#b> <#c>.").await;
    let members = policy(
        "m",
        "memberAccessControl",
        "acl:Read, acl:Write",
        &format!("acp:agent <{BOB}>, <{CAROL}>"),
    );
    world.put("/c/.acr", &members).await;
    // Not the container the policy is written in, but all there is in it, at any depth.
    assert_eq!(world.status(Some(BOB), "GET", "/c/").await, 403);
    assert_eq!(world.status(Some(BOB), "GET", "/c/d/").await, 200);
    assert_eq!(world.status(Some(BOB), "GET", "/c/d/r").await, 200);
    // An own ACR adds to what is inherited, and a deny in it takes away from one agent only.
    let deny = format!(
        "<> acp:accessControl <#c>. <#c> acp:apply <#p>.\n\
         <#p> acp:deny acl:Read; acp:anyOf <#m>. <#m> acp:agent <{BOB}>.\n"
    );
    world.put("/c/d/r.acr", &deny).await;
    assert_eq!(world.status(Some(BOB), "GET", "/c/d/r").await, 403);
    assert_eq!(world.status(Some(CAROL), "GET", "/c/d/r").await, 200);

    // Whoever may write may append, unless denied just that.
    let post = |who| {
        let headers = [TURTLE];
        let world = &world;
        async move { world.call(Some(who), "POST", "/c/d/", &headers, "").await.0 }
    };
    assert_eq!(post(BOB).await, StatusCode::CREATED);
    let deny = deny.replace("acl:Read", "acl:Append");
    world.put("/c/d/.acr", &deny).await;
    assert_eq!(post(BOB).await, StatusCode::FORBIDDEN);
    assert_eq!(post(CAROL).await, StatusCode::CREATED);
}

#[tokio::test]
async fn the_client_and_issuer_of_the_token_are_matched() {
    let world = World::new().await;
    world.put("/note", "<#a> <#b> <#c>.").await;
    let through_app = format!("acp:agent <{BOB}>; acp:client <{APP}>; acp:issuer <{ISSUER}>");
    let acr = policy("app", "accessControl", "acl:Read", &through_app);
    world.put("/note.acr", &acr).await;
    let get =
        |client: &'static str, who| world.call_through(client, Some(who), "GET", "/note", &[], "");
    assert_eq!(get(APP, BOB).await.0, StatusCode::OK);
    assert_eq!(get(OTHER_APP, BOB).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get(APP, CAROL).await.0, StatusCode::FORBIDDEN);
    let elsewhere = acr.replace(ISSUER, "https://another-idp.example/");
    world.put("/note.acr", &elsewhere).await;
    assert_eq!(get(APP, BOB).await.0, StatusCode::FORBIDDEN);
    // A matcher may leave the issuer open, and say things about itself.
    let titled = "acp:PublicIssuer; <http://purl.org/dc/terms/title> \"the app\"";
    let anywhere = acr.replace(&format!("<{ISSUER}>"), titled);
    world.put("/note.acr", &anywhere).await;
    assert_eq!(get(APP, BOB).await.0, StatusCode::OK);
}

#[tokio::test]
async fn control_documents_need_control_whatever_the_operation() {
    let world = World::new().await;
    world.put("/c/r", "<#a> <#b> <#c>.").await;
    let writer = policy(
        "w",
        "memberAccessControl",
        "acl:Read, acl:Write, acl:Append",
        &format!("acp:agent <{BOB}>"),
    );
    let on_container = writer
        .replace("memberAccessControl", "accessControl")
        .replace("#w", "#own");
    world.put("/c/.acr", &(writer + &on_container)).await;
    world.put("/c/r.acr", &reads(CAROL)).await;
    assert_eq!(world.status(Some(BOB), "GET", "/c/r").await, 200);

    let insert = "@prefix solid: <http://www.w3.org/ns/solid/terms#>.\n\
                  _:p a solid:InsertDeletePatch; solid:inserts { <#x> <#y> <#z>. }.";
    let patch = [("content-type", "text/n3")];
    // Bob may write anything in the container but the documents that say who may, there or not,
    // of this system or of the other.
    for path in [
        "/c/.acr",
        "/c/r.acr",
        "/c/new.acr",
        "/c/r.acl",
        "/c/r.acr.acr",
    ] {
        for method in ["GET", "HEAD", "DELETE"] {
            let status = world.status(Some(BOB), method, path).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(
                world.status(None, method, path).await,
                401,
                "{method} {path}"
            );
        }
        for (method, headers, body) in [("PUT", [TURTLE], ""), ("PATCH", patch, insert)] {
            let (status, ..) = world.call(Some(BOB), method, path, &headers, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    // Nor may a create name one.
    for name in [".acr", "x.acr", "x.ACR", "x.acl", ".acl", "x.acr.acl"] {
        for (who, refusal) in [(Some(BOB), 403), (Some(OWNER), 403), (None, 401)] {
            let headers = [TURTLE, ("slug", name)];
            let (status, ..) = world.call(who, "POST", "/c/", &headers, "").await;
            assert_eq!(status, refusal, "{who:?} {name}");
        }
    }
    // They are no members of the container, and the holder of Control edits them in place.
    let (_, _, listing) = world.call(Some(OWNER), "GET", "/c/", &[], "").await;
    assert!(!listing.contains(".acr"), "{listing}");
    let (status, ..) = world
        .call(Some(OWNER), "PATCH", "/c/r.acr", &patch, insert)
        .await;
    assert!(status.is_success());
    let (status, _, body) = world.call(Some(OWNER), "GET", "/c/r.acr", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("r.acr#x") || body.contains("#x"), "{body}");
}

#[tokio::test]
async fn every_response_names_the_access_control_resource() {
    let world = World::new().await;
    world.put("/c/r", "<#a> <#b> <#c>.").await;
    world.put("/c/r.acr", &reads(BOB)).await;
    let acl = |iri: &str| format!("<{BASE_URL}{iri}.acr>; rel=\"acl\"");
    let typed = "<http://www.w3.org/ns/solid/acp#AccessControlResource>; rel=\"type\"";

    let (_, headers, _) = world.call(Some(OWNER), "GET", "/c/r", &[], "").await;
    let etag = headers["etag"].to_str().unwrap().to_string();
    let not_modified = [("if-none-match", etag.as_str())];
    let n3 = [("content-type", "text/n3")];
    let insert = "@prefix solid: <http://www.w3.org/ns/solid/terms#>.\n\
                  _:p a solid:InsertDeletePatch; solid:inserts { <#x> <#y> <#z>. }.";
    for (method, path, headers, body, expected) in [
        ("GET", "/c/r", &[][..], "", 200),
        ("HEAD", "/c/r", &[], "", 200),
        ("GET", "/c/r", &not_modified, "", 304),
        ("OPTIONS", "/c/r", &[], "", 204),
        ("PUT", "/c/r", &[TURTLE], "", 204),
        ("POST", "/", &[TURTLE], "", 201),
        ("PATCH", "/c/r", &n3, insert, 204),
        ("DELETE", "/c/r", &[], "", 204),
        ("GET", "/c/", &[], "", 200),
        ("OPTIONS", "/c/", &[], "", 204),
        ("DELETE", "/c/", &[], "", 204),
    ] {
        let (status, headers, _) = world.call(Some(OWNER), method, path, headers, body).await;
        assert_eq!(status, expected, "{method} {path}");
        let links = links(&headers);
        let named = links.iter().filter(|l| l.contains("rel=\"acl\""));
        assert_eq!(named.collect::<Vec<_>>(), [&acl(path)], "{method} {path}");
        assert!(!links.contains(&typed), "{method} {path}");
    }

    // An ACR is governed by itself, and says what it is. The one of `/c/r` went with it.
    world.put("/c/r", "").await;
    world.put("/c/r.acr", "").await;
    for (method, headers, body) in [
        ("GET", &[][..], ""),
        ("HEAD", &[], ""),
        ("OPTIONS", &[], ""),
        ("PUT", &[TURTLE], ""),
        ("PATCH", &n3, insert),
        ("DELETE", &[], ""),
    ] {
        let path = "/c/r.acr";
        let (status, headers, _) = world.call(Some(OWNER), method, path, headers, body).await;
        assert!(status.is_success(), "{method} {status}");
        let links = links(&headers);
        assert!(links.contains(&acl("/c/r").as_str()), "{method} {links:?}");
        assert!(links.contains(&typed), "{method} {links:?}");
        // OPTIONS also says what a policy written in it may use.
        for (rel, names) in [
            (
                "grant",
                &[
                    "auth/acl#Read",
                    "auth/acl#Write",
                    "auth/acl#Append",
                    "auth/acl#Control",
                ][..],
            ),
            (
                "attribute",
                &["solid/acp#agent", "solid/acp#client", "solid/acp#issuer"],
            ),
        ] {
            let rel = format!("rel=\"http://www.w3.org/ns/solid/acp#{rel}\"");
            let listed = links.iter().filter(|l| l.ends_with(&rel));
            let expected = names
                .iter()
                .map(|n| format!("<http://www.w3.org/ns/{n}>; {rel}"));
            let expected = if method == "OPTIONS" {
                expected.collect()
            } else {
                vec![]
            };
            assert_eq!(
                listed.collect::<Vec<_>>(),
                expected.iter().collect::<Vec<_>>()
            );
        }
    }
}

/// Stored without the check a request goes through, as documents written before it existed are.
#[tokio::test]
async fn what_cannot_be_evaluated_grants_nothing() {
    let store = Arc::new(seeded(memory()).await);
    let world = World::over(Shared(store.clone(), Default::default()));
    let store_acr = |path: &'static str, body: String| {
        let store = store.clone();
        async move {
            let body = Bytes::from(format!("{PREFIXES}{body}"));
            let iri = format!("{BASE_URL}{path}");
            store.write(&iri, body, "text/turtle").await.unwrap();
        }
    };
    let elsewhere = "<> acp:accessControl <#c>. <#c> acp:apply ";
    let bob = reads(BOB);
    let matcher = format!("<#reads-matcher> acp:agent <{BOB}>");
    assert!(bob.contains(&matcher));
    // The container grants Bob the same: what one ACR withholds, no other gives back.
    let below = policy(
        "below",
        "memberAccessControl",
        "acl:Read",
        &format!("acp:agent <{BOB}>"),
    );
    store_acr("/room/.acr", below).await;
    store_acr("/room/note", String::new()).await;
    for (why, body) in [
        ("not RDF", "this is not Turtle".to_string()),
        (
            "a policy of another origin",
            format!("{bob}{elsewhere}<https://elsewhere.example/p.acr#p>."),
        ),
        (
            "a policy of a resource that is no ACR",
            format!("{bob}{elsewhere}<{BASE_URL}/policies#p>."),
        ),
        (
            "a policy of an ACR that is not there",
            format!("{bob}{elsewhere}<{BASE_URL}/missing.acr#p>."),
        ),
        (
            "a matcher attribute this server does not know",
            bob.replace(&matcher, &format!("{matcher}; acp:weather acp:Sunny")),
        ),
        (
            "an agent this server does not know",
            bob.replace(&matcher, &format!("{matcher}, acp:NeighbourAgent")),
        ),
        (
            "a matcher that says nothing",
            bob.replace(&matcher, "<#reads-matcher> a acp:Matcher"),
        ),
    ] {
        store_acr("/note.acr", bob.clone()).await;
        store_acr("/note", String::new()).await;
        assert_eq!(world.status(Some(BOB), "GET", "/note").await, 200, "{why}");
        store_acr("/note.acr", body.clone()).await;
        assert_eq!(world.status(Some(BOB), "GET", "/note").await, 403, "{why}");
        assert_eq!(world.status(None, "GET", "/note").await, 401, "{why}");
        store_acr("/room/note.acr", bob.clone()).await;
        assert_eq!(world.status(Some(BOB), "GET", "/room/note").await, 200);
        store_acr("/room/note.acr", body.clone()).await;
        let inherited = world.status(Some(BOB), "GET", "/room/note").await;
        // A matcher that says nothing is a valid one that matches nobody, so only it withholds
        // nothing that the container grants.
        let valid = why == "a matcher that says nothing";
        assert_eq!(inherited, if valid { 200 } else { 403 }, "{why}");
        // The owner still gets at the documents above it, and a request is told before it stores
        // such a document (which would lock its own writer out).
        if !valid {
            let body = format!("{PREFIXES}{body}");
            let (status, ..) = world
                .call(Some(OWNER), "PUT", "/other.acr", &[TURTLE], &body)
                .await;
            assert!(
                status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST,
                "{why}: {status}"
            );
        }
        assert_eq!(world.status(Some(OWNER), "GET", "/").await, 200, "{why}");
    }
    let (status, ..) = world
        .call(
            Some(OWNER),
            "PUT",
            "/other.acr",
            &[("content-type", "image/png")],
            "png",
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_patch_that_would_leave_an_unusable_acr_is_refused() {
    let world = World::new().await;
    world.put("/note", "").await;
    world.put("/note.acr", &reads(BOB)).await;
    let patch = |inserted: &str| {
        format!("{PREFIXES}@prefix solid: <http://www.w3.org/ns/solid/terms#>.\n<> a solid:InsertDeletePatch; solid:inserts {{ {inserted} }}.")
    };
    let n3 = [("content-type", "text/n3")];
    let matcher = format!("<{BASE_URL}/note.acr#reads-matcher> acp:agent");
    for (agent, expected) in [
        ("acp:NeighbourAgent".to_string(), 422),
        (format!("<{CAROL}>"), 204),
    ] {
        let body = patch(&format!("{matcher} {agent}."));
        let (status, _, answer) = world
            .call(Some(OWNER), "PATCH", "/note.acr", &n3, &body)
            .await;
        assert_eq!(status, expected, "{agent}: {answer}");
        assert_eq!(world.status(Some(BOB), "GET", "/note").await, 200);
    }
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 200);
}

#[tokio::test]
async fn a_policy_may_live_in_another_acr_of_the_storage() {
    let world = World::new().await;
    world.put("/note", "").await;
    world.put("/shared.acr", &reads(BOB)).await;
    let uses = format!("<> acp:accessControl <{BASE_URL}/shared.acr#reads-control>.");
    world.put("/note.acr", &uses).await;
    assert_eq!(world.status(Some(BOB), "GET", "/note").await, 200);
    // A change there, and its disappearance, are seen here at once.
    world.put("/shared.acr", &reads(CAROL)).await;
    assert_eq!(world.status(Some(BOB), "GET", "/note").await, 403);
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 200);
    assert_eq!(
        world.status(Some(OWNER), "DELETE", "/shared.acr").await,
        204
    );
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 403);
}

#[tokio::test]
async fn the_identity_namespace_is_refused_before_access_is_judged() {
    let world = World::new().await;
    for path in [
        "/.identity/alice",
        "/.identity/alice.acr",
        "/.identity/.acr",
    ] {
        for method in ["GET", "PUT", "DELETE"] {
            let refused = world.call(Some(OWNER), method, path, &[TURTLE], "").await;
            let anonymous = world.call(None, method, path, &[TURTLE], "").await;
            assert_eq!(refused.0, anonymous.0, "{method} {path}");
            assert_eq!(refused.0, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
}

#[tokio::test]
async fn subscriptions_are_decided_for_the_client_that_asked() {
    let world = World::new().await;
    world.put("/note", "").await;
    let matcher = format!("acp:agent <{BOB}>; acp:client <{APP}>; acp:issuer <{ISSUER}>");
    let acr = policy("app", "accessControl", "acl:Read", &matcher);
    world.put("/note.acr", &acr).await;
    let subscribe = |client: &'static str, who, topic: &'static str| {
        let body = format!(
            r#"{{"type":"http://www.w3.org/ns/solid/notifications#WebSocketChannel2023","topic":"{BASE_URL}{topic}"}}"#
        );
        let world = &world;
        async move {
            let headers = [("content-type", "application/json")];
            let path = "/.notifications/WebSocketChannel2023/";
            world
                .call_through(client, Some(who), "POST", path, &headers, &body)
                .await
        }
    };
    assert_eq!(subscribe(OTHER_APP, BOB, "/note").await.0, 403);
    assert_eq!(subscribe(APP, CAROL, "/note").await.0, 403);
    assert_eq!(subscribe(APP, BOB, "/note.acr").await.0, 403);
    assert_eq!(subscribe(APP, OWNER, "/note.acr").await.0, 200);
    let (status, _, body) = subscribe(APP, BOB, "/note").await;
    assert_eq!(status, StatusCode::OK);

    // Opening the socket asks again, for the same client: these requests are no WebSocket
    // handshakes, which is only found out once access is granted.
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    let receive = body["receiveFrom"].as_str().unwrap();
    let receive = receive.strip_prefix("wss://pod.example").unwrap();
    let opened = world.status(None, "GET", receive).await;
    assert!(
        opened.is_client_error() && opened != 401 && opened != 403,
        "{opened}"
    );
    world.put("/note.acr", &acr.replace(APP, OTHER_APP)).await;
    assert_eq!(world.status(None, "GET", receive).await, 403);
    let other_issuer = acr.replace(ISSUER, "https://other.example/");
    world.put("/note.acr", &other_issuer).await;
    assert_eq!(world.status(None, "GET", receive).await, 403);
}

#[tokio::test]
async fn versions_are_listed_to_readers_only() {
    let history = HistoryConfig {
        versions: true,
        trash: true,
        ..Default::default()
    };
    let store = seeded(memory().with_history(history).unwrap()).await;
    let world = World::over(store);
    world.put("/note", "<#a> <#b> 1.").await;
    world.put("/note", "<#a> <#b> 2.").await;
    world.put("/note.acr", &reads(BOB)).await;
    let versions = format!("/.versions/?resource={BASE_URL}/note");
    assert_eq!(world.status(Some(BOB), "GET", &versions).await, 200);
    assert_ne!(world.status(Some(CAROL), "GET", &versions).await, 200);
    assert_ne!(world.status(None, "GET", &versions).await, 200);
}

/// A resource's `.acr` ends with it, straight or through the trash, and nothing else does: neither
/// the resource when its `.acr` goes, nor that `.acr` when a document about it goes.
#[tokio::test]
async fn deleted_resources_take_their_acr() {
    for trash in [false, true] {
        let history = HistoryConfig {
            trash,
            ..Default::default()
        };
        let world = World::over(seeded(memory().with_history(history).unwrap()).await);
        let bob = |path: &'static str| world.status(Some(BOB), "GET", path);
        let owner = |method, path: &'static str| world.status(Some(OWNER), method, path);
        for (path, acr) in [("/doc", "/doc.acr"), ("/box/", "/box/.acr")] {
            world.put(path, "<#s> <#p> 1.").await;
            assert_eq!(bob(path).await, 403, "{path}: inherited rules");
            world.put(acr, &reads(BOB)).await;
            assert_eq!(bob(path).await, 200, "{path}: its own rules");
            assert_eq!(owner("DELETE", path).await, 204, "{path}");
            assert_eq!(owner("GET", acr).await, 404, "{path}: its rules are gone");
            world.put(path, "<#s> <#p> 2.").await;
            assert_eq!(bob(path).await, 403, "{path}: inherited again");
        }
        world.put("/doc.acr", &reads(BOB)).await;
        world.put("/doc.acl", "<#s> <#p> 1.").await;
        assert_eq!(owner("DELETE", "/doc.acl").await, 204);
        assert_eq!(
            bob("/doc").await,
            200,
            "a leftover .acl takes no .acr along"
        );
        assert_eq!(owner("DELETE", "/doc.acr").await, 204);
        assert_eq!(owner("GET", "/doc").await, 200);
        assert_eq!(bob("/doc").await, 403);
    }
}

/// What the deleter could read may have depended on the client, which the entry does not record.
#[tokio::test]
async fn trash_is_open_to_the_storage_controllers_only() {
    let history = HistoryConfig {
        trash: true,
        ..Default::default()
    };
    let store = Arc::new(seeded(memory().with_history(history).unwrap()).await);
    let down = Arc::new(AtomicBool::new(false));
    let world = World::over(Shared(store, down.clone()));
    world.put("/room/note", "<#a> <#b> 1.").await;
    let matcher = format!("acp:agent <{BOB}>; acp:client <{APP}>");
    let modes = "acl:Read, acl:Write";
    let acr = policy("own", "accessControl", modes, &matcher)
        + &policy("below", "memberAccessControl", modes, &matcher);
    world.put("/room/.acr", &acr).await;
    assert_eq!(world.status(Some(BOB), "DELETE", "/room/note").await, 204);

    let entries = |who| {
        let world = &world;
        async move {
            let (status, _, body) = world.call(Some(who), "GET", "/.trash/", &[], "").await;
            assert_eq!(status, StatusCode::OK);
            let entry = body.split(['<', '>']).find(|iri| {
                iri.strip_prefix(BASE_URL)
                    .is_some_and(|path| path.starts_with("/.trash/") && path != "/.trash/")
            });
            entry.map(|iri| iri.strip_prefix(BASE_URL).unwrap().to_string())
        }
    };
    let entry = entries(OWNER).await.expect("the owner sees the entry");
    assert_eq!(entries(BOB).await, None);
    assert_eq!(world.status(Some(OWNER), "GET", &entry).await, 200);
    for client in [APP, OTHER_APP] {
        let (status, ..) = world
            .call_through(client, Some(BOB), "GET", &entry, &[], "")
            .await;
        assert!(status == 403 || status == 404, "{client}: {status}");
    }

    down.store(true, Ordering::SeqCst);
    for path in ["/.trash/", entry.as_str()] {
        let status = world.status(Some(OWNER), "GET", path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
}

/// A document's rules wait in the trash with it, readable to nobody, and come back with it.
#[tokio::test]
async fn an_acr_waits_in_the_trash() {
    let history = HistoryConfig {
        trash: true,
        ..Default::default()
    };
    let world = World::over(seeded(memory().with_history(history).unwrap()).await);
    world.put("/note", "<#a> <#b> 1.").await;
    world.put("/note.acr", &reads(BOB)).await;
    assert_eq!(world.status(Some(OWNER), "DELETE", "/note").await, 204);
    let (_, _, listed) = world.call(Some(OWNER), "GET", "/.trash/", &[], "").await;
    let entries = trash_entries(&listed);
    let [entry] = &entries.iter().collect::<Vec<_>>()[..] else {
        panic!("only the document is listed: {listed}")
    };
    for path in [
        "/note.acr",
        &format!("{entry}.acr"),
        &format!("{entry}.acl"),
    ] {
        assert_eq!(world.status(Some(OWNER), "GET", path).await, 404, "{path}");
    }

    let restore = format!(r#"{{"restore":"{BASE_URL}{entry}"}}"#);
    let json = [("content-type", "application/json")];
    let (status, ..) = world
        .call(Some(OWNER), "POST", "/.trash/", &json, &restore)
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(world.status(Some(BOB), "GET", "/note").await, 200);
    assert_eq!(world.status(Some(CAROL), "GET", "/note").await, 403);
}

/// The paths of the entries a `/.trash/` listing names.
fn trash_entries(listing: &str) -> std::collections::BTreeSet<String> {
    let paths = listing
        .split(['<', '>'])
        .filter_map(|iri| iri.strip_prefix(BASE_URL));
    paths
        .filter(|path| path.starts_with("/.trash/") && *path != "/.trash/")
        .map(str::to_string)
        .collect()
}

/// What an attached ODRL policy closes stays closed in the version history and in the trash, to
/// a storage controller too, who can still list, restore and purge. What it permits opens the
/// document at most, and none of its old versions.
#[cfg(feature = "odrl-authz")]
#[tokio::test]
async fn an_attached_policy_closes_versions_and_trash() {
    use sparq_lws_core::authz::odrl::PolicyOdrlGate;
    let rule = |kind: &str, name: &str, who: &str| {
        format!(
            "odrl:{kind} [ odrl:action odrl:read; odrl:target <{BASE_URL}{name}>; \
             odrl:assignee <{who}> ]"
        )
    };
    // Who a policy names no rule for may not read its targets either.
    let rules = [
        rule("prohibition", "/barred", BOB),
        rule("permission", "/barred", OWNER),
        rule("prohibition", "/sealed", OWNER),
        rule("permission", "/sealed", BOB),
        rule("permission", "/permitted", BOB),
        rule("permission", "/permitted", OWNER),
    ];
    let odrl = format!(
        "@prefix odrl: <http://www.w3.org/ns/odrl/2/>.\n<urn:p> a odrl:Set; {}.",
        rules.join("; ")
    );
    for acp in [true, false] {
        let history = HistoryConfig {
            versions: true,
            trash: true,
            ..Default::default()
        };
        let store = seeded(memory().with_history(history).unwrap()).await;
        let own = |target: &str| {
            format!(
                "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
                 <#own> a acl:Authorization; acl:agent <{OWNER}>; acl:accessTo <{target}>;\n\
                   acl:default <{target}>; acl:mode acl:Read, acl:Write, acl:Control.\n"
            )
        };
        let root = format!("{BASE_URL}/");
        let all = own(&root)
            + &format!(
                "<#all> a acl:Authorization; acl:agentClass acl:AuthenticatedAgent;\n\
                 acl:accessTo <{root}>; acl:default <{root}>; acl:mode acl:Read, acl:Write."
            );
        for (iri, acl) in [
            (format!("{root}.acl"), all),
            (
                format!("{root}permitted.acl"),
                own(&format!("{root}permitted")),
            ),
        ] {
            store
                .write(&iri, Bytes::from(acl), "text/turtle")
                .await
                .unwrap();
        }
        let gate = Arc::new(PolicyOdrlGate::from_turtle(&odrl).unwrap());
        let world = World::with(store, |ldp| {
            ldp.set_odrl_gate(gate);
            if !acp {
                ldp.set_access_control(AccessControl::Wac);
            }
        });
        for path in ["/open", "/barred", "/sealed", "/permitted"] {
            world.put(path, "<#a> <#b> 1.").await;
            world.put(path, "<#a> <#b> 2.").await;
            if acp && path != "/permitted" {
                let modes = "acl:Read, acl:Write";
                let matcher = format!("acp:agent <{BOB}>");
                let acr = policy("bob", "accessControl", modes, &matcher);
                world.put(&format!("{path}.acr"), &acr).await;
            }
        }

        let versions = |path: &str| format!("/.versions/?resource={BASE_URL}{path}");
        for (who, path, now, before) in [
            (BOB, "/open", 200, 200),
            (BOB, "/barred", 403, 403),
            (OWNER, "/barred", 200, 200),
            (OWNER, "/sealed", 403, 403),
            (BOB, "/permitted", if acp { 403 } else { 200 }, 403),
        ] {
            let at = format!("acp={acp} {who} {path}");
            assert_eq!(world.status(Some(who), "GET", path).await, now, "{at}");
            let listed = world.status(Some(who), "GET", &versions(path)).await;
            assert_eq!(listed, before, "{at}: listing");
            let reader = if path == "/sealed" { BOB } else { OWNER };
            let (_, _, listing) = world
                .call(Some(reader), "GET", &versions(path), &[], "")
                .await;
            let old = listing
                .split(['<', '>'])
                .filter_map(|iri| iri.strip_prefix(BASE_URL))
                .find(|path| path.starts_with("/.versions/") && !path.contains('?'))
                .unwrap_or_else(|| panic!("{at}: {listing}"));
            for method in ["GET", "HEAD"] {
                let status = world.status(Some(who), method, old).await;
                assert_eq!(status, before, "{at}: {method}");
            }
        }
        let anonymous = world.status(None, "GET", &versions("/barred")).await;
        assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "acp={acp}");

        // Under WAC whoever could read a document reads what they deleted: not if it was barred.
        let deleter = if acp { OWNER } else { BOB };
        let trash = |who| {
            let world = &world;
            async move {
                let (status, _, body) = world.call(Some(who), "GET", "/.trash/", &[], "").await;
                assert_eq!(status, StatusCode::OK);
                trash_entries(&body)
            }
        };
        assert_eq!(world.status(Some(deleter), "DELETE", "/barred").await, 204);
        let entries = trash(OWNER).await;
        let entry = entries.first().expect("the owner sees the entry").as_str();
        assert!(trash(BOB).await.is_empty(), "acp={acp}");
        assert_eq!(world.status(Some(BOB), "GET", entry).await, 403);
        assert_eq!(world.status(Some(OWNER), "GET", entry).await, 200);
        assert_eq!(world.status(Some(OWNER), "DELETE", entry).await, 204);

        assert_eq!(world.status(Some(OWNER), "DELETE", "/sealed").await, 204);
        let entries = trash(OWNER).await;
        let entry = entries.first().expect("a controller sees the entry");
        for method in ["GET", "HEAD"] {
            let status = world.status(Some(OWNER), method, entry).await;
            assert_eq!(status, 403, "acp={acp} {method}");
        }
        let restore = format!(r#"{{"restore":"{BASE_URL}{entry}"}}"#);
        let json = [("content-type", "application/json")];
        let (status, ..) = world
            .call(Some(OWNER), "POST", "/.trash/", &json, &restore)
            .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(world.status(Some(OWNER), "DELETE", "/sealed").await, 204);
        let entries = trash(OWNER).await;
        let entry = entries.first().unwrap();
        assert_eq!(world.status(Some(OWNER), "DELETE", entry).await, 204);
        assert!(trash(OWNER).await.is_empty());
    }
}

/// An attached ODRL policy takes access away and gives none that the ACRs refuse.
#[cfg(feature = "odrl-authz")]
#[tokio::test]
async fn an_attached_policy_only_narrows() {
    use sparq_lws_core::authz::odrl::PolicyOdrlGate;
    let permits = |name: &str| {
        format!(
            "odrl:permission [ odrl:action odrl:read; odrl:target <{BASE_URL}{name}>; \
             odrl:assignee <{BOB}> ]"
        )
    };
    let odrl = format!(
        "@prefix odrl: <http://www.w3.org/ns/odrl/2/>.\n<urn:p> a odrl:Set; {}; {}; {}; \
         odrl:prohibition [ odrl:action odrl:read; odrl:target <{BASE_URL}/barred>; \
         odrl:assignee <{BOB}> ].",
        permits("/open/"),
        permits("/denied/"),
        permits("/broken/"),
    );
    let store = Arc::new(seeded(memory()).await);
    let gate = Arc::new(PolicyOdrlGate::from_turtle(&odrl).unwrap());
    let shared = Shared(store.clone(), Default::default());
    let world = World::with(shared, |ldp| ldp.set_odrl_gate(gate));
    for container in ["/open/", "/denied/", "/broken/", "/barred"] {
        world.put(container, "<#s> <#p> 1.").await;
        world.put(&format!("{container}.acr"), &reads(BOB)).await;
    }
    let denied = reads(BOB).replace(
        "acp:allow acl:Read",
        "acp:allow acl:Read; acp:deny acl:Read",
    );
    world.put("/denied/.acr", &denied).await;
    let broken = Bytes::from("this is not Turtle");
    let iri = format!("{BASE_URL}/broken/.acr");
    store.write(&iri, broken, "text/turtle").await.unwrap();

    let json = ("content-type", "application/json");
    for (path, open) in [
        ("/open/", true),
        ("/denied/", false),
        ("/broken/", false),
        ("/barred", false),
    ] {
        let status = world.status(Some(BOB), "GET", path).await;
        assert_eq!(status == 200, open, "GET {path}: {status}");
        let topic = format!(
            r#"{{"type":"http://www.w3.org/ns/solid/notifications#WebSocketChannel2023","topic":"{BASE_URL}{path}"}}"#
        );
        let subscribe = "/.notifications/WebSocketChannel2023/";
        let (status, ..) = world
            .call(Some(BOB), "POST", subscribe, &[json], &topic)
            .await;
        assert_eq!(status == 200, open, "subscribe {path}: {status}");
        if cfg!(feature = "crdt-sync") && path.ends_with('/') {
            let room = format!(r#"{{"room":"{BASE_URL}{path}"}}"#);
            let (status, ..) = world
                .call(Some(BOB), "POST", "/.crdt/tickets", &[json], &room)
                .await;
            assert_eq!(status.is_success(), open, "join {path}: {status}");
        }
    }
    if cfg!(feature = "sparql-endpoint") {
        let headers = [
            ("content-type", "application/sparql-query"),
            ("accept", "application/sparql-results+json"),
        ];
        let query = "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }";
        let (status, _, body) = world
            .call(Some(BOB), "POST", "/sparql", &headers, query)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for (name, open) in [
            ("open/", true),
            ("denied/", false),
            ("broken/", false),
            ("barred", false),
        ] {
            let graph = format!("\"{BASE_URL}/{name}\"");
            assert_eq!(body.contains(&graph), open, "{name}: {body}");
        }
    }
}

#[cfg(feature = "sparql-endpoint")]
#[tokio::test]
async fn a_query_sees_what_its_requester_may_read() {
    let world = World::new().await;
    world.put("/open", "<urn:open> <urn:p> 1.").await;
    world.put("/shut", "<urn:shut> <urn:p> 1.").await;
    world.put("/open.acr", &reads(BOB)).await;
    let ask = |who| {
        let headers = [
            ("content-type", "application/sparql-query"),
            ("accept", "application/sparql-results+json"),
        ];
        let query = "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }";
        let world = &world;
        async move { world.call(who, "POST", "/sparql", &headers, query).await }
    };
    let graphs = |(status, _, body): Answer| {
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let rows = body["results"]["bindings"].as_array().unwrap().clone();
        let mut graphs: Vec<String> = rows
            .iter()
            .map(|row| row["g"]["value"].as_str().unwrap().replace(BASE_URL, ""))
            .collect();
        graphs.sort();
        graphs
    };
    assert_eq!(graphs(ask(Some(BOB)).await), ["/open"]);
    assert_eq!(graphs(ask(Some(CAROL)).await), [""; 0]);
    // So does one for the client and issuer of the token.
    let matcher = format!("acp:agent <{BOB}>; acp:client <{APP}>; acp:issuer <{ISSUER}>");
    for (matcher, seen) in [
        (matcher.clone(), true),
        (matcher.replace(APP, OTHER_APP), false),
        (matcher.replace(ISSUER, "https://other.example/"), false),
    ] {
        let acr = policy("app", "accessControl", "acl:Read", &matcher);
        world.put("/open.acr", &acr).await;
        assert_eq!(graphs(ask(Some(BOB)).await).is_empty(), !seen, "{matcher}");
    }
    // Control over an ACR is what it takes to query it.
    let all = graphs(ask(Some(OWNER)).await);
    assert_eq!(all, ["/.acr", "/open", "/open.acr", "/shut"]);
}

#[cfg(feature = "crdt-sync")]
#[tokio::test]
async fn a_room_is_joined_by_its_readers() {
    let world = World::new().await;
    world.put("/room/", "").await;
    let matcher = format!("acp:agent <{BOB}>; acp:client <{APP}>; acp:issuer <{ISSUER}>");
    let acr = policy("app", "accessControl", "acl:Read", &matcher);
    world.put("/room/.acr", &acr).await;
    let ticket = |client: &'static str, who| {
        let body = format!(r#"{{"room":"{BASE_URL}/room/"}}"#);
        let headers = [("content-type", "application/json")];
        let world = &world;
        async move {
            world
                .call_through(client, Some(who), "POST", "/.crdt/tickets", &headers, &body)
                .await
                .0
        }
    };
    assert!(ticket(APP, BOB).await.is_success());
    assert_eq!(ticket(OTHER_APP, BOB).await, StatusCode::FORBIDDEN);
    assert_eq!(ticket(APP, CAROL).await, StatusCode::FORBIDDEN);
}

/// No path answers about access while the ACRs cannot be read: not a 403, which says there is no
/// grant, and never a 200.
#[tokio::test]
async fn a_store_fault_is_unavailable_on_every_path() {
    let store = Arc::new(seeded(memory()).await);
    let down = Arc::new(AtomicBool::new(false));
    let world = World::over(Shared(store, down.clone()));
    world.put("/room/note", "").await;
    world.put("/note.acr", &reads(BOB)).await;
    // Warm: what was decided before the fault must not stand in for a decision during it.
    assert_eq!(world.status(Some(OWNER), "GET", "/room/note").await, 200);
    let json = ("content-type", "application/json");
    let topic = format!(
        r#"{{"type":"http://www.w3.org/ns/solid/notifications#WebSocketChannel2023","topic":"{BASE_URL}/room/note"}}"#
    );
    let versions = format!("/.versions/?resource={BASE_URL}/room/note");
    let room = format!(r#"{{"room":"{BASE_URL}/room/"}}"#);
    let mut requests = vec![
        ("GET", "/room/note", TURTLE, ""),
        ("HEAD", "/room/note", TURTLE, ""),
        ("GET", "/note.acr", TURTLE, ""),
        ("PUT", "/room/note", TURTLE, ""),
        ("PUT", "/note.acr", TURTLE, ""),
        ("POST", "/room/", TURTLE, ""),
        ("DELETE", "/room/note", TURTLE, ""),
        ("GET", versions.as_str(), TURTLE, ""),
        (
            "POST",
            "/.notifications/WebSocketChannel2023/",
            json,
            topic.as_str(),
        ),
    ];
    if cfg!(feature = "sparql-endpoint") {
        let query = ("content-type", "application/sparql-query");
        requests.push(("POST", "/sparql", query, "ASK { ?s ?p ?o }"));
    }
    if cfg!(feature = "crdt-sync") {
        requests.push(("POST", "/.crdt/tickets", json, room.as_str()));
    }
    down.store(true, Ordering::SeqCst);
    for (method, path, header, body) in &requests {
        for who in [OWNER, CAROL] {
            let (status, ..) = world.call(Some(who), method, path, &[*header], body).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method} {path}");
        }
    }
    down.store(false, Ordering::SeqCst);
    assert_eq!(world.status(Some(OWNER), "GET", "/room/note").await, 200);
    assert_eq!(world.status(Some(CAROL), "GET", "/room/note").await, 403);
}

/// A store a test keeps a handle on, whose access control documents cannot be read while the flag
/// is up.
struct Shared(Arc<Memory>, Arc<AtomicBool>);

impl Shared {
    fn reach(&self, iri: &str) -> ServerResult<()> {
        if self.1.load(Ordering::SeqCst) && iri.ends_with(".acr") {
            return Err(ServerError::Storage("the index does not answer".into()));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl Store for Shared {
    fn lifecycle(&self) -> Arc<Lifecycle> {
        self.0.lifecycle()
    }
    async fn read(&self, iri: &str) -> ServerResult<Resource> {
        self.reach(iri)?;
        self.0.read(iri).await
    }
    async fn meta(&self, iri: &str) -> ServerResult<Option<ResourceMeta>> {
        self.reach(iri)?;
        self.0.meta(iri).await
    }
    async fn exists(&self, iri: &str) -> ServerResult<bool> {
        self.0.exists(iri).await
    }
    async fn write(&self, iri: &str, body: Bytes, media: &str) -> ServerResult<ResourceMeta> {
        self.0.write(iri, body, media).await
    }
    async fn create_in_container(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        media: &str,
    ) -> ServerResult<ResourceMeta> {
        self.0
            .create_in_container(container, child, body, media)
            .await
    }
    async fn delete(&self, iri: &str, parent: Option<&str>) -> ServerResult<()> {
        self.0.delete(iri, parent).await
    }
    fn history_config(&self) -> HistoryConfig {
        self.0.history_config()
    }
    async fn trash_entries(&self) -> ServerResult<Vec<TrashEntry>> {
        self.0.trash_entries().await
    }
    async fn trash_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
        fields: TrashFields,
    ) -> ServerResult<String> {
        self.0.trash_resource(iri, parent, fields).await
    }
    async fn delete_container_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> ServerResult<DeleteOutcome> {
        self.0.delete_container_if_empty(iri, parent).await
    }
    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> ServerResult<DeleteOutcome> {
        self.0.delete_with_rules(iri, parent, rules).await
    }
    async fn list_children(&self, iri: &str) -> ServerResult<Vec<ValidatedChildIri>> {
        self.0.list_children(iri).await
    }
}
