//! Creating a resource whose name reads as an access-control document (`.acl`, `.acr`), in any
//! spelling, over HTTP: a POST never does, every other create takes `acl:Control` as well as the
//! mode of the operation (issue #4964).
#![cfg(not(target_arch = "wasm32"))]

use crate::common;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use solid_oidc_verifier::{
    config::VerifierConfig, replay::InMemoryReplayStore, verifier::Verifier,
};
use sparq_lws_core::app::{build_router, AppState};
use sparq_lws_core::auth::AuthContext;
use sparq_lws_core::ldp::handler::LdpState;
use sparq_lws_core::store::{
    history::HistoryConfig, CompositeStore, InMemoryBlobStore, InMemorySparqClient, Store,
};
use tower::ServiceExt;

const BASE: &str = common::BASE_URL;
/// Holds every mode.
const OWNER: Option<&str> = Some(common::WEBID);
/// Holds Read and Write.
const WRITER: Option<&str> = Some("https://writer.example/#me");
/// Holds Read and Control.
const CONTROLLER: Option<&str> = Some("https://controller.example/#me");
/// Holds what everyone does: Append.
const APPENDER: Option<&str> = Some("https://appender.example/#me");

const INSERT: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#>. \
    <#p> a solid:InsertDeletePatch; solid:inserts { <#s> <urn:p> <urn:o>. }.";

/// Takes out what [`INSERT`] put in.
const DELETE: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#>. \
    <#p> a solid:InsertDeletePatch; solid:deletes { <#s> <urn:p> <urn:o>. }.";

struct Pod {
    app: Router,
    issuer: common::KeyKit,
    client: common::KeyKit,
}

impl Pod {
    /// A pod holding the root, its ACL and `stored`.
    async fn new(stored: &[&str]) -> Self {
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
            .with_history(HistoryConfig {
                trash: true,
                ..Default::default()
            })
            .unwrap();
        let root = format!("{BASE}/");
        let scope = format!("acl:accessTo <{root}>; acl:default <{root}>");
        let acl = format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>.
             <#o> a acl:Authorization; acl:agent <{}>; {scope};
                 acl:mode acl:Read, acl:Write, acl:Control.
             <#w> a acl:Authorization; acl:agent <{}>; {scope}; acl:mode acl:Read, acl:Write.
             <#c> a acl:Authorization; acl:agent <{}>; {scope}; acl:mode acl:Read, acl:Control.
             <#a> a acl:Authorization; acl:agentClass <http://xmlns.com/foaf/0.1/Agent>; {scope};
                 acl:mode acl:Append.",
            OWNER.unwrap(),
            WRITER.unwrap(),
            CONTROLLER.unwrap()
        );
        store
            .write(&root, Bytes::new(), "text/turtle")
            .await
            .unwrap();
        store
            .write(&format!("{root}.acl"), acl.into(), "text/turtle")
            .await
            .unwrap();
        for path in stored {
            store
                .create_in_container(&root, &format!("{BASE}{path}"), "x".into(), "text/plain")
                .await
                .unwrap();
        }
        let issuer = common::KeyKit::generate();
        let cfg = VerifierConfig::new(vec![common::ISSUER.into()], BASE);
        let replay = InMemoryReplayStore::with_window(cfg.replay_ttl());
        let verifier = Verifier::new(cfg, common::jwks_provider(&issuer), replay).unwrap();
        Self {
            app: build_router(AppState::new(
                AuthContext::new(verifier, BASE),
                LdpState::new(store, BASE),
            )),
            issuer,
            client: common::KeyKit::generate(),
        }
    }

    async fn call(
        &self,
        agent: Option<&str>,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, HeaderMap, Bytes) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(agent) = agent {
            let access =
                common::mint_access_token_for(&self.issuer, &self.client.thumbprint, agent);
            let proof =
                common::mint_dpop_proof(&self.client, method, &format!("{BASE}{path}"), &access);
            req = req
                .header("authorization", format!("DPoP {access}"))
                .header("dpop", proof);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let req = req.body(Body::from(body.to_owned())).unwrap();
        let (parts, body) = self.app.clone().oneshot(req).await.unwrap().into_parts();
        let body = to_bytes(body, 1024 * 1024).await.unwrap();
        (parts.status, parts.headers, body)
    }

    async fn post(&self, agent: Option<&str>, slug: &str) -> (StatusCode, HeaderMap) {
        let headers = [("slug", slug), ("content-type", "text/turtle")];
        let (status, headers, _) = self.call(agent, "POST", "/", &headers, "").await;
        (status, headers)
    }

    async fn put(&self, agent: Option<&str>, path: &str) -> StatusCode {
        let headers = [("content-type", "text/turtle")];
        self.call(agent, "PUT", path, &headers, "").await.0
    }

    async fn patch(&self, agent: Option<&str>, path: &str) -> StatusCode {
        self.patch_with(agent, path, INSERT).await
    }

    async fn patch_with(&self, agent: Option<&str>, path: &str, patch: &str) -> StatusCode {
        let headers = [("content-type", "text/n3")];
        self.call(agent, "PATCH", path, &headers, patch).await.0
    }

    async fn wac_allow(&self, agent: Option<&str>, path: &str) -> String {
        let (status, headers, _) = self.call(agent, "HEAD", path, &[], "").await;
        assert_eq!(status, StatusCode::OK, "{path}");
        headers["wac-allow"].to_str().unwrap().to_owned()
    }

    /// Whether the owner finds a resource at `path`.
    async fn stored(&self, path: &str) -> bool {
        match self.call(OWNER, "GET", path, &[], "").await.0 {
            StatusCode::OK => true,
            StatusCode::NOT_FOUND => false,
            other => panic!("{path}: {other}"),
        }
    }
}

/// Spellings of an access-control document's name other than the `.acl` the resolver reads.
const OTHER_SPELLINGS: [&str; 8] = [
    "/note.acr",
    "/.acr",
    "/note.ACL",
    "/note%2Eacl",
    "/note.ac%6C",
    "/note%252Eacl",
    "/note.acl.",
    "/note%2Facl%2Ex.acr",
];

#[tokio::test]
async fn a_post_never_names_an_access_control_document() {
    let pod = Pod::new(&[]).await;
    for slug in [
        "secret.acl",
        "secret.ACL",
        ".acl",
        "secret.acr",
        "secret.AcR",
        "secret%2Eacl",
        "secret.ac%6C",
        "secret%252Eacl",
        "secret%2Facl%2Ex.acl",
        "secret.acl%2F",
        "secret.acl.",
        "secret.acl/",
        // Sanitising the slug drops the space and would join the suffix.
        "secret.a cl",
    ] {
        for agent in [APPENDER, WRITER, OWNER] {
            let (status, _) = pod.post(agent, slug).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{slug:?} by {agent:?}");
        }
        let (status, headers) = pod.post(None, slug).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{slug:?}");
        assert!(headers.contains_key("www-authenticate"), "{slug:?}");
    }
    let listing = pod.call(OWNER, "GET", "/", &[], "").await.2;
    let listing = String::from_utf8(listing.to_vec()).unwrap();
    assert!(!listing.contains("secret"), "{listing}");
}

#[tokio::test]
async fn a_post_with_an_ordinary_slug_is_unchanged() {
    let pod = Pod::new(&[]).await;
    for (slug, stem) in [
        ("note.ttl", "/note.ttl-"),
        ("aclremap", "/aclremap-"),
        ("acl", "/acl-"),
        ("secret.meta", "/secret.meta-"),
        ("100%25 done", "/10025done-"),
        ("x.acl/child", "/x.aclchild-"),
    ] {
        let (status, headers) = pod.post(APPENDER, slug).await;
        assert_eq!(status, StatusCode::CREATED, "{slug:?}");
        let location = headers["location"].to_str().unwrap();
        assert!(
            location.starts_with(&format!("{BASE}{stem}")),
            "{slug:?}: {location}"
        );
    }
}

#[tokio::test]
async fn a_put_or_patch_creates_an_access_control_document_only_with_control() {
    for path in OTHER_SPELLINGS {
        let pod = Pod::new(&[]).await;
        assert_eq!(pod.put(WRITER, path).await, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            pod.patch(WRITER, path).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            pod.patch(APPENDER, path).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            pod.patch(None, path).await,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
        assert!(!pod.stored(path).await, "{path}");

        assert_eq!(pod.patch(OWNER, path).await, StatusCode::CREATED, "{path}");
        // An overwrite is refused as the create was, so the answer does not say which it is.
        assert_eq!(pod.put(WRITER, path).await, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(pod.put(OWNER, path).await, StatusCode::NO_CONTENT, "{path}");
        let pod = Pod::new(&[]).await;
        assert_eq!(pod.put(OWNER, path).await, StatusCode::CREATED, "{path}");
    }
    let pod = Pod::new(&[]).await;
    assert_eq!(pod.put(WRITER, "/note.acl").await, StatusCode::FORBIDDEN);
    assert_eq!(pod.patch(WRITER, "/note.acl").await, StatusCode::FORBIDDEN);
    assert_eq!(pod.put(OWNER, "/note.acl").await, StatusCode::CREATED);
}

#[tokio::test]
async fn control_does_not_stand_in_for_the_mode_of_the_operation() {
    for path in OTHER_SPELLINGS.into_iter().chain(["/note"]) {
        let pod = Pod::new(&[]).await;
        assert_eq!(
            pod.put(CONTROLLER, path).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        // An insert-only patch asks for Append, which everyone holds.
        assert_eq!(
            pod.patch(CONTROLLER, path).await,
            StatusCode::CREATED,
            "{path}"
        );
        assert_eq!(
            pod.put(CONTROLLER, path).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            pod.patch_with(CONTROLLER, path, DELETE).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            pod.patch_with(OWNER, path, DELETE).await,
            StatusCode::NO_CONTENT,
            "{path}"
        );
    }
    let pod = Pod::new(&[]).await;
    for expected in [StatusCode::CREATED, StatusCode::NO_CONTENT] {
        let status = pod.put(CONTROLLER, "/dir.acl/").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(pod.put(OWNER, "/dir.acl/").await, expected);
    }
    // `.acl` itself is governed by Control alone.
    assert_eq!(pod.put(CONTROLLER, "/note.acl").await, StatusCode::CREATED);
}

#[tokio::test]
async fn wac_allow_leaves_out_a_write_that_would_be_refused() {
    let pod = Pod::new(&["/note.ACL", "/note"]).await;
    for dir in ["/dir.acr/", "/dir/"] {
        assert_eq!(pod.put(OWNER, dir).await, StatusCode::CREATED);
    }
    for (agent, path, expected) in [
        (WRITER, "/note.ACL", r#"user="read",public="""#),
        (
            OWNER,
            "/note.ACL",
            r#"user="read write append control",public="""#,
        ),
        (
            CONTROLLER,
            "/note.ACL",
            r#"user="read append control",public="""#,
        ),
        (
            WRITER,
            "/note",
            r#"user="read write append",public="append""#,
        ),
        // A member can still be posted.
        (WRITER, "/dir.acr/", r#"user="read append",public="append""#),
        (
            WRITER,
            "/dir/",
            r#"user="read write append",public="append""#,
        ),
    ] {
        assert_eq!(pod.wac_allow(agent, path).await, expected, "{path}");
    }
}

#[tokio::test]
async fn a_put_or_patch_of_an_ordinary_name_is_unchanged() {
    let pod = Pod::new(&[]).await;
    for name in ["note.ttl", "aclremap", "acl", "a%2Facl", "x%20y"] {
        let (put, patched) = (format!("/{name}"), format!("/p-{name}"));
        assert_eq!(pod.put(WRITER, &put).await, StatusCode::CREATED, "{put}");
        assert_eq!(
            pod.patch(WRITER, &patched).await,
            StatusCode::CREATED,
            "{patched}"
        );
    }
    assert_eq!(pod.put(WRITER, "/dir/").await, StatusCode::CREATED);
}

#[tokio::test]
async fn a_container_of_such_a_name_is_created_only_with_control() {
    for dir in ["/dir.acl/", "/a/dir%2Eacr/"] {
        let pod = Pod::new(&[]).await;
        let (note, deeper) = (format!("{dir}note"), format!("{dir}b/note"));
        assert_eq!(pod.put(WRITER, dir).await, StatusCode::FORBIDDEN, "{dir}");
        // Nor as an intermediate container of a write below it.
        for below in [&note, &deeper] {
            assert_eq!(
                pod.put(WRITER, below).await,
                StatusCode::FORBIDDEN,
                "{below}"
            );
            assert_eq!(
                pod.patch(APPENDER, below).await,
                StatusCode::FORBIDDEN,
                "{below}"
            );
        }
        assert!(!pod.stored(dir).await, "{dir}");

        assert_eq!(pod.put(OWNER, &deeper).await, StatusCode::CREATED, "{dir}");
        assert!(pod.stored(dir).await, "{dir}");
        // What it holds is ordinary: once it exists, a writer creates members in it.
        assert_eq!(pod.put(WRITER, &note).await, StatusCode::CREATED, "{dir}");
    }
}

#[tokio::test]
async fn a_restore_recreates_such_a_name_only_with_control() {
    let pod = Pod::new(&["/old.ACL", "/old%2Eacr", "/note"]).await;
    for (path, by_writer) in [
        ("/old.ACL", StatusCode::FORBIDDEN),
        ("/old%2Eacr", StatusCode::FORBIDDEN),
        ("/note", StatusCode::CREATED),
    ] {
        // What is stored under such a name stays readable and deletable as an ordinary resource.
        assert_eq!(
            pod.call(WRITER, "GET", path, &[], "").await.0,
            StatusCode::OK
        );
        let json = [("content-type", "application/json")];
        let trash = format!(r#"{{"resource":"{BASE}{path}"}}"#);
        let (status, headers, _) = pod.call(WRITER, "POST", "/.trash/", &json, &trash).await;
        assert_eq!(status, StatusCode::CREATED, "{path}");
        let restore = format!(
            r#"{{"restore":"{}"}}"#,
            headers["location"].to_str().unwrap()
        );
        let (status, ..) = pod
            .call(CONTROLLER, "POST", "/.trash/", &json, &restore)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        let (status, ..) = pod.call(WRITER, "POST", "/.trash/", &json, &restore).await;
        assert_eq!(status, by_writer, "{path}");
        if by_writer != StatusCode::CREATED {
            let (status, ..) = pod.call(OWNER, "POST", "/.trash/", &json, &restore).await;
            assert_eq!(status, StatusCode::CREATED, "{path}");
        }
        assert!(pod.stored(path).await, "{path}");
    }
}
