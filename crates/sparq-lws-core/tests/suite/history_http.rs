//! Version/trash lifecycle through the deployed HTTP routers.
#![cfg(not(target_arch = "wasm32"))]
use crate::common;
use axum::{
    body::{to_bytes, Body, Bytes},
    http::{HeaderMap, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use solid_oidc_verifier::{
    config::VerifierConfig, replay::InMemoryReplayStore, verifier::Verifier,
};
use sparq_lws_core::{
    app::{build_router, AppState},
    auth::AuthContext,
    ldp::handler::LdpState,
    lws::{self, LwsConfig},
    store::{
        history::HistoryConfig, CompositeStore, InMemoryBlobStore, InMemorySparqClient,
        SparqClient, Store,
    },
};
use tower::ServiceExt;
const BASE: &str = common::BASE_URL;
struct Harness {
    app: Router,
    issuer: common::KeyKit,
    client: common::KeyKit,
    lws: bool,
    lws_config: Option<LwsConfig>,
}
impl Harness {
    async fn new<S: SparqClient + 'static>(lws: bool, index: S, enabled: bool) -> Self {
        Self::with_policy(
            lws,
            index,
            HistoryConfig {
                versions: enabled,
                trash: enabled,
                ..Default::default()
            },
        )
        .await
    }
    async fn with_policy<S: SparqClient + 'static>(
        lws: bool,
        index: S,
        policy: HistoryConfig,
    ) -> Self {
        let store = CompositeStore::new(index, InMemoryBlobStore::new())
            .with_history(policy)
            .unwrap();
        store
            .write(&format!("{BASE}/"), Bytes::new(), "text/turtle")
            .await
            .unwrap();
        let issuer = common::KeyKit::generate();
        let client = common::KeyKit::generate();
        let app = if lws {
            let mut cfg = LwsConfig::new(BASE);
            cfg.open = true;
            lws::router(store, cfg).await.unwrap()
        } else {
            let acl = format!("@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#a> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control.",common::WEBID);
            store
                .write(&format!("{BASE}/.acl"), Bytes::from(acl), "text/turtle")
                .await
                .unwrap();
            let cfg = VerifierConfig::new(vec![common::ISSUER.into()], BASE);
            let replay = InMemoryReplayStore::with_window(cfg.replay_ttl());
            let verifier = Verifier::new(cfg, common::jwks_provider(&issuer), replay).unwrap();
            build_router(AppState::new(
                AuthContext::new(verifier, BASE),
                LdpState::new(store, BASE),
            ))
        };
        Self {
            app,
            issuer,
            client,
            lws,
            lws_config: None,
        }
    }
    async fn call(
        &self,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, HeaderMap, Bytes) {
        self.call_as(common::WEBID, method, path, extra, body).await
    }
    async fn call_as(
        &self,
        agent: &str,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, HeaderMap, Bytes) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(cfg) = &self.lws_config {
            req = req.header(
                "authorization",
                format!(
                    "Bearer {}",
                    lws::tokens::mint(cfg, agent, "https://app.example/", &format!("{BASE}/"))
                ),
            );
        }
        if !self.lws {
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
        let response = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        (
            parts.status,
            parts.headers,
            to_bytes(body, 1024 * 1024).await.unwrap(),
        )
    }
    async fn create(&self, body: &str) -> String {
        let (status, headers, bytes) = if self.lws {
            self.call("POST", "/", &[("content-type", "text/plain")], body)
                .await
        } else {
            self.call("PUT", "/note", &[("content-type", "text/plain")], body)
                .await
        };
        assert!(
            status.is_success(),
            "{status}: {}",
            String::from_utf8_lossy(&bytes)
        );
        if self.lws {
            headers["location"]
                .to_str()
                .unwrap()
                .strip_prefix(BASE)
                .unwrap()
                .to_string()
        } else {
            "/note".into()
        }
    }
    fn versions(&self, resource: &str) -> String {
        format!(
            "{}?resource={BASE}{resource}",
            if self.lws {
                "/.lws/versions/"
            } else {
                "/.versions/"
            }
        )
    }
    fn trash(&self) -> &'static str {
        if self.lws {
            "/.lws/trash/"
        } else {
            "/.trash/"
        }
    }
    fn accept(&self) -> &'static str {
        if self.lws {
            "application/lws+json"
        } else {
            "application/ld+json"
        }
    }
    async fn versions_list(&self, path: &str) -> Vec<(String, String)> {
        self.versions_list_as(common::WEBID, path).await
    }
    async fn versions_list_as(&self, agent: &str, path: &str) -> Vec<(String, String)> {
        let (status, _, body) = self
            .call_as(
                agent,
                "GET",
                &self.versions(path),
                &[("accept", self.accept())],
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let v: Value = serde_json::from_slice(&body).unwrap();
        if self.lws {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    (
                        i["id"].as_str().unwrap().into(),
                        i["etag"].as_str().unwrap().into(),
                    )
                })
                .collect()
        } else {
            v.as_array()
                .unwrap()
                .iter()
                .filter_map(|i| {
                    Some((
                        i["@id"].as_str()?.to_string(),
                        i["https://jeswr.org/ns/solid-sd#etag"][0]["@value"]
                            .as_str()?
                            .to_string(),
                    ))
                })
                .collect()
        }
    }
    async fn trash_list(&self) -> Vec<String> {
        let (status, _, body) = self
            .call("GET", self.trash(), &[("accept", self.accept())], "")
            .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let v: Value = serde_json::from_slice(&body).unwrap();
        if self.lws {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_str().unwrap().to_string())
                .collect()
        } else {
            v.as_array().unwrap()[0]["http://www.w3.org/ns/ldp#contains"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["@id"].as_str().unwrap().into())
                .collect()
        }
    }
}
async fn sq8<S: SparqClient + 'static>(lws: bool, index: S) {
    let h = Harness::new(lws, index, true).await;
    let resource = h.create("one").await;
    let mut live_tag = String::new();
    for text in ["two", "three"] {
        let (status, headers, body) = h
            .call("PUT", &resource, &[("content-type", "text/plain")], text)
            .await;
        assert!(
            status.is_success(),
            "{status}: {}",
            String::from_utf8_lossy(&body)
        );
        live_tag = headers["etag"].to_str().unwrap().to_string();
    }
    let versions = h.versions_list(&resource).await;
    assert_eq!(versions.len(), 3);
    let first = versions
        .iter()
        .find(|(id, _)| id != &format!("{BASE}{resource}"))
        .unwrap();
    let path = first.0.strip_prefix(BASE).unwrap();
    let (status, headers, bytes) = h.call("GET", path, &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.contains_key("memento-datetime"));
    assert_eq!(headers["etag"], first.1);
    assert!(headers["link"]
        .to_str()
        .unwrap()
        .contains("rel=\"original\""));
    let (status, _, _) = h
        .call("PUT", path, &[("content-type", "text/plain")], "change")
        .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (status, _, _) = h
        .call(
            "PUT",
            &resource,
            &[("content-type", "text/plain"), ("if-match", &live_tag)],
            std::str::from_utf8(&bytes).unwrap(),
        )
        .await;
    assert!(status.is_success());
    let full_history = h.versions_list(&resource).await;
    assert_eq!(full_history.len(), 4);
    let (status, headers, _) = h.call("GET", &resource, &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers
        .get_all("link")
        .iter()
        .any(|v| v.to_str().unwrap().contains("version-history")));
    assert_eq!(
        h.call("DELETE", &resource, &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    let entries = h.trash_list().await;
    assert_eq!(entries.len(), 1);
    let trashed = entries[0].strip_prefix(BASE).unwrap();
    assert_eq!(h.call("GET", trashed, &[], "").await.0, StatusCode::OK);
    let (status, headers, _) = h
        .call(
            "POST",
            h.trash(),
            &[("content-type", "application/json")],
            &json!({"restore":entries[0]}).to_string(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let target = headers["location"].to_str().unwrap();
    if lws {
        assert_ne!(target, format!("{BASE}{resource}"));
    } else {
        assert_eq!(target, format!("{BASE}{resource}"));
    }
    assert_eq!(
        h.call("GET", target.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .0,
        StatusCode::OK
    );
    let restored_history = h.versions_list(target.strip_prefix(BASE).unwrap()).await;
    assert_eq!(
        restored_history.iter().map(|v| &v.1).collect::<Vec<_>>(),
        full_history.iter().map(|v| &v.1).collect::<Vec<_>>()
    );
    assert!(h.trash_list().await.is_empty());
}
#[tokio::test]
async fn sq8_solid_memory() {
    sq8(false, InMemorySparqClient::new()).await;
}
#[tokio::test]
async fn sq8_lws_memory() {
    sq8(true, InMemorySparqClient::new()).await;
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn sq8_solid_embedded() {
    sq8(
        false,
        sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
    )
    .await;
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn sq8_lws_embedded() {
    sq8(
        true,
        sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
    )
    .await;
}
#[tokio::test]
async fn purge_removes_history_before_iri_reuse_in_both_modes() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let resource = h.create("one").await;
        assert!(h
            .call("PUT", &resource, &[("content-type", "text/plain")], "two")
            .await
            .0
            .is_success());
        assert_eq!(h.versions_list(&resource).await.len(), 2);
        assert_eq!(
            h.call("DELETE", &resource, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        let entries = h.trash_list().await;
        assert_eq!(
            h.call("DELETE", entries[0].strip_prefix(BASE).unwrap(), &[], "")
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        assert!(h.versions_list(&resource).await.is_empty());
        if !lws {
            assert!(h
                .call("PUT", &resource, &[("content-type", "text/plain")], "fresh")
                .await
                .0
                .is_success());
            assert_eq!(h.versions_list(&resource).await.len(), 1);
        }
    }
}
#[tokio::test]
async fn disabled_routes_catalog_and_delete_match_the_baseline() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), false).await;
        let resource = h.create("body").await;
        assert_eq!(
            h.call("DELETE", &resource, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        assert!(h.call("GET", &resource, &[], "").await.0.is_client_error());
        assert!(h
            .call("GET", h.trash(), &[("accept", h.accept())], "")
            .await
            .0
            .is_client_error());
        assert!(h
            .call("GET", &h.versions(&resource), &[("accept", h.accept())], "")
            .await
            .0
            .is_client_error());
        let path = if lws { "/" } else { "/.well-known/solid" };
        let (_, _, body) = h.call("GET", path, &[], "").await;
        let body = String::from_utf8_lossy(&body);
        assert!(!body.contains("#trash\"") && !body.contains("#versions\""));
    }
}

async fn matrix(lws_mode: bool) -> Harness {
    matrix_index(lws_mode, InMemorySparqClient::new()).await
}
async fn matrix_index<S: SparqClient + 'static>(lws_mode: bool, index: S) -> Harness {
    use sparq_lws_core::store::history::TrashFields;
    let store = CompositeStore::new(index, InMemoryBlobStore::new())
        .with_history(HistoryConfig {
            versions: true,
            trash: true,
            ..Default::default()
        })
        .unwrap();
    store
        .write(&format!("{BASE}/"), Bytes::new(), "text/turtle")
        .await
        .unwrap();
    for (name, could_read) in [("readable", true), ("unreadable", false)] {
        let iri = format!("{BASE}/{name}");
        store
            .create_in_container(
                &format!("{BASE}/"),
                &iri,
                Bytes::from_static(b"retained bytes"),
                "text/plain",
            )
            .await
            .unwrap();
        store
            .trash_resource(
                &iri,
                Some(&format!("{BASE}/")),
                TrashFields {
                    original: iri.clone(),
                    trashed_at: std::time::SystemTime::now(),
                    deleted_by: Some("https://deleter.example/#me".into()),
                    deleter_could_read: could_read,
                    rules: None,
                },
            )
            .await
            .unwrap();
    }
    let issuer = common::KeyKit::generate();
    let client = common::KeyKit::generate();
    let mut lws_config = None;
    let app = if lws_mode {
        let mut cfg = LwsConfig::new(BASE);
        cfg.owner = Some(common::WEBID.into());
        lws_config = Some(cfg.clone());
        lws::router(store, cfg).await.unwrap()
    } else {
        store.write(&format!("{BASE}/.acl"),Bytes::from(format!("@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#a> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control.",common::WEBID)),"text/turtle").await.unwrap();
        let cfg = VerifierConfig::new(vec![common::ISSUER.into()], BASE);
        let replay = InMemoryReplayStore::with_window(cfg.replay_ttl());
        build_router(AppState::new(
            AuthContext::new(
                Verifier::new(cfg, common::jwks_provider(&issuer), replay).unwrap(),
                BASE,
            ),
            LdpState::new(store, BASE),
        ))
    };
    Harness {
        app,
        issuer,
        client,
        lws: lws_mode,
        lws_config,
    }
}
fn trash_ids(lws: bool, body: &[u8]) -> Vec<String> {
    let v: Value = serde_json::from_slice(body).unwrap();
    if lws {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_string())
            .collect()
    } else {
        v.as_array().unwrap()[0]["http://www.w3.org/ns/ldp#contains"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["@id"].as_str().unwrap().into())
            .collect()
    }
}
#[tokio::test]
async fn trash_authorization_owner_reading_deleter_nonreading_deleter_and_stranger() {
    for lws in [false, true] {
        let h = matrix(lws).await;
        let all = h.trash_list().await;
        assert_eq!(all.len(), 2);
        let deleter = "https://deleter.example/#me";
        let (status, _, body) = h
            .call_as(deleter, "GET", h.trash(), &[("accept", h.accept())], "")
            .await;
        assert_eq!(status, StatusCode::OK);
        let own = trash_ids(lws, &body);
        assert_eq!(own.len(), 1);
        let allowed = &own[0];
        let denied = all.iter().find(|id| *id != allowed).unwrap();
        for method in ["GET", "DELETE"] {
            assert_eq!(
                h.call_as(deleter, method, denied.strip_prefix(BASE).unwrap(), &[], "")
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            h.call_as(deleter, "GET", allowed.strip_prefix(BASE).unwrap(), &[], "")
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            h.call_as(
                deleter,
                "POST",
                h.trash(),
                &[("content-type", "application/json")],
                &json!({"restore":allowed}).to_string()
            )
            .await
            .0,
            StatusCode::FORBIDDEN,
            "restore also needs parent create permission"
        );
        let stranger = "https://stranger.example/#me";
        let (status, _, body) = h
            .call_as(stranger, "GET", h.trash(), &[("accept", h.accept())], "")
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(trash_ids(lws, &body).is_empty());
        for method in ["GET", "DELETE"] {
            assert_eq!(
                h.call_as(
                    stranger,
                    method,
                    allowed.strip_prefix(BASE).unwrap(),
                    &[],
                    ""
                )
                .await
                .0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            h.call(
                "POST",
                h.trash(),
                &[("content-type", "application/json")],
                &json!({"restore":denied}).to_string()
            )
            .await
            .0,
            StatusCode::CREATED
        );
        assert_eq!(
            h.call_as(
                deleter,
                "DELETE",
                allowed.strip_prefix(BASE).unwrap(),
                &[],
                ""
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
    }
}

#[tokio::test]
async fn retained_records_are_absent_from_live_discovery_in_both_modes() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let resource = h.create("one").await;
        assert!(h
            .call("PUT", &resource, &[("content-type", "text/plain")], "two")
            .await
            .0
            .is_success());
        assert_eq!(
            h.call("DELETE", &resource, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        let mut requests = vec![
            ("/", h.accept()),
            (
                if lws { "/" } else { "/.well-known/solid" },
                if lws {
                    "application/lws+cid"
                } else {
                    "text/turtle"
                },
            ),
        ];
        if lws {
            requests.push(("/.lws/types/index", "application/lws+json"));
        }
        for (path, accept) in requests {
            let (status, _, body) = h.call("GET", path, &[("accept", accept)], "").await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let body = String::from_utf8_lossy(&body);
            assert!(
                !body.contains("urn:x-sparq-lws:versions/")
                    && !body.contains("urn:x-sparq-lws:trash/"),
                "{path}: {body}"
            );
        }
        if !lws {
            #[cfg(feature = "sparql-endpoint")]
            {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair(
                        "query",
                        "SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } }",
                    )
                    .finish();
                let (status, _, body) = h
                    .call(
                        "GET",
                        &format!("/sparql?{query}"),
                        &[("accept", "application/sparql-results+json")],
                        "",
                    )
                    .await;
                assert_eq!(status, StatusCode::OK);
                let body = String::from_utf8_lossy(&body);
                assert!(
                    !body.contains("urn:x-sparq-lws:versions/")
                        && !body.contains("urn:x-sparq-lws:trash/")
                );
            }
        }
    }
}

#[tokio::test]
async fn enabled_catalog_advertises_template_and_duration_in_both_modes() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let (status, _, body) = h
            .call(
                "GET",
                if lws { "/" } else { "/.well-known/solid" },
                &[(
                    "accept",
                    if lws {
                        "application/lws+cid"
                    } else {
                        "text/turtle"
                    },
                )],
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("VersioningService"));
        assert!(body.contains("TrashService"));
        assert!(body.contains("{resource}"));
        assert!(body.contains("retention"));
    }
}

#[tokio::test]
async fn deletion_captures_the_deleters_read_permission_in_both_modes() {
    for lws in [false, true] {
        for may_read in [false, true] {
            let h = matrix(lws).await;
            let deleter = "https://writer.example/#me";
            let resource = h.create("body").await;
            if lws {
                let mut actions = vec!["delete", "create"];
                if may_read {
                    actions.push("read");
                }
                let grant = json!({"@context":["https://www.w3.org/ns/lws/v1"],"type":["AccessGrant"],"storage":format!("{BASE}/"),"access":[{"type":["AccessPolicy"],"action":actions,"assignee":deleter}]});
                let (status, _, body) = h
                    .call(
                        "POST",
                        "/.lws/grants/",
                        &[("content-type", "application/lws+json")],
                        &grant.to_string(),
                    )
                    .await;
                assert_eq!(
                    status,
                    StatusCode::CREATED,
                    "{}",
                    String::from_utf8_lossy(&body)
                );
            } else {
                let extra = if may_read { ", acl:Read" } else { "" };
                let acl=format!("@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#owner> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control. <#writer> a acl:Authorization; acl:agent <{deleter}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Write{extra}.",common::WEBID);
                assert!(h
                    .call("PUT", "/.acl", &[("content-type", "text/turtle")], &acl)
                    .await
                    .0
                    .is_success());
            }
            assert_eq!(
                h.call_as(deleter, "GET", &resource, &[], "")
                    .await
                    .0
                    .is_success(),
                may_read
            );
            assert_eq!(
                h.call_as(deleter, "DELETE", &resource, &[], "").await.0,
                StatusCode::NO_CONTENT
            );
            let (status, _, body) = h
                .call_as(deleter, "GET", h.trash(), &[("accept", h.accept())], "")
                .await;
            assert_eq!(status, StatusCode::OK);
            let ids = trash_ids(lws, &body);
            assert_eq!(ids.len(), usize::from(may_read));
            assert_eq!(h.trash_list().await.len(), 3);
            if may_read {
                assert_eq!(
                    h.call_as(
                        deleter,
                        "POST",
                        h.trash(),
                        &[("content-type", "application/json")],
                        &json!({"restore":ids[0]}).to_string()
                    )
                    .await
                    .0,
                    StatusCode::CREATED
                );
            }
        }
    }
}

#[tokio::test]
async fn restore_conflicts_with_an_existing_target_or_a_missing_parent() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        if !lws {
            let resource = h.create("one").await;
            assert_eq!(
                h.call("DELETE", &resource, &[], "").await.0,
                StatusCode::NO_CONTENT
            );
            let old = h.trash_list().await.remove(0);
            h.create("occupied").await;
            assert_eq!(
                h.call(
                    "POST",
                    h.trash(),
                    &[("content-type", "application/json")],
                    &json!({"restore":old}).to_string()
                )
                .await
                .0,
                StatusCode::CONFLICT
            );
        }
    }
}

#[tokio::test]
async fn missing_parent_conflicts_and_recursive_delete_adds_one_trash_member() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let parent = if lws {
            let (status, headers, _) = h
                .call(
                    "POST",
                    "/",
                    &[(
                        "link",
                        "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
                    )],
                    "",
                )
                .await;
            assert_eq!(status, StatusCode::CREATED);
            headers["location"]
                .to_str()
                .unwrap()
                .strip_prefix(BASE)
                .unwrap()
                .to_string()
        } else {
            assert!(h
                .call("PUT", "/c/", &[("content-type", "text/turtle")], "")
                .await
                .0
                .is_success());
            "/c/".into()
        };
        let resource = if lws {
            let (status, headers, _) = h
                .call("POST", &parent, &[("content-type", "text/plain")], "body")
                .await;
            assert_eq!(status, StatusCode::CREATED);
            headers["location"]
                .to_str()
                .unwrap()
                .strip_prefix(BASE)
                .unwrap()
                .to_string()
        } else {
            let resource = format!("{parent}note");
            assert!(h
                .call("PUT", &resource, &[("content-type", "text/plain")], "body")
                .await
                .0
                .is_success());
            resource
        };
        assert_eq!(
            h.call("DELETE", &resource, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        let copy = h.trash_list().await.remove(0);
        assert_eq!(
            h.call("DELETE", &parent, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            h.call(
                "POST",
                h.trash(),
                &[("content-type", "application/json")],
                &json!({"restore":copy}).to_string()
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        if lws {
            let (status, headers, _) = h
                .call(
                    "POST",
                    "/",
                    &[(
                        "link",
                        "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
                    )],
                    "",
                )
                .await;
            assert_eq!(status, StatusCode::CREATED);
            let parent = headers["location"]
                .to_str()
                .unwrap()
                .strip_prefix(BASE)
                .unwrap();
            assert_eq!(
                h.call(
                    "POST",
                    parent,
                    &[("content-type", "text/plain")],
                    "subtree body"
                )
                .await
                .0,
                StatusCode::CREATED
            );
            assert_eq!(
                h.call("DELETE", parent, &[("depth", "infinity")], "")
                    .await
                    .0,
                StatusCode::NO_CONTENT
            );
            assert_eq!(
                h.trash_list().await.len(),
                2,
                "recursive deletion adds a single subtree entry alongside the original"
            );
        }
    }
}

#[test]
fn boot_refuses_http_index_with_either_service_enabled() {
    for flag in ["SOLID_SERVER_VERSIONS", "SOLID_SERVER_TRASH"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"))
            .env_clear()
            .env("PSS_SPARQ_BACKEND", "http")
            .env(flag, "1")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("versions and trash require the memory or embedded index backend"),
            "{error}"
        );
    }
}

#[cfg(all(feature = "embedded-sparq", feature = "sparql-endpoint"))]
#[tokio::test]
async fn restored_rdf_is_present_in_the_live_solid_query_dataset() {
    let h = Harness::new(
        false,
        sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
        true,
    )
    .await;
    let turtle = "<urn:document> <urn:predicate> \"restored\" .";
    assert!(h
        .call("PUT", "/note", &[("content-type", "text/turtle")], turtle)
        .await
        .0
        .is_success());
    assert_eq!(
        h.call("DELETE", "/note", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    let copy = h.trash_list().await.remove(0);
    assert_eq!(
        h.call(
            "POST",
            h.trash(),
            &[("content-type", "application/json")],
            &json!({"restore":copy}).to_string()
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let query=url::form_urlencoded::Serializer::new(String::new()).append_pair("query","SELECT ?o WHERE { GRAPH <https://pod.example/note> { <urn:document> <urn:predicate> ?o } }").finish();
    let (status, _, body) = h
        .call(
            "GET",
            &format!("/sparql?{query}"),
            &[("accept", "application/sparql-results+json")],
            "",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["results"]["bindings"][0]["o"]["value"], "restored");
}

#[tokio::test(start_paused = true)]
async fn retention_worker_expires_records_without_another_write_in_both_modes() {
    for lws in [false, true] {
        let policy = HistoryConfig {
            versions: true,
            trash: true,
            versions_retention: std::time::Duration::ZERO,
            trash_retention: std::time::Duration::ZERO,
            ..Default::default()
        };
        let h = Harness::with_policy(lws, InMemorySparqClient::new(), policy).await;
        let resource = h.create("one").await;
        assert!(h
            .call("PUT", &resource, &[("content-type", "text/plain")], "two")
            .await
            .0
            .is_success());
        assert_eq!(
            h.call("DELETE", &resource, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(h.trash_list().await.len(), 1);
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        for _ in 0..20 {
            if h.trash_list().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(h.trash_list().await.is_empty(), "the background worker ran");
        assert!(h.versions_list(&resource).await.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn retention_worker_bounds_each_pass_in_both_modes() {
    for lws in [false, true] {
        let policy = HistoryConfig {
            trash: true,
            trash_retention: std::time::Duration::ZERO,
            ..Default::default()
        };
        let h = Harness::with_policy(lws, InMemorySparqClient::new(), policy).await;
        for _ in 0..65 {
            let resource = h.create("body").await;
            assert_eq!(
                h.call("DELETE", &resource, &[], "").await.0,
                StatusCode::NO_CONTENT
            );
        }
        assert_eq!(h.trash_list().await.len(), 65);
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        for _ in 0..20 {
            if h.trash_list().await.len() < 65 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.trash_list().await.len(),
            1,
            "one pass has a fixed record bound"
        );
        tokio::time::advance(std::time::Duration::from_secs(60)).await;
        for _ in 0..20 {
            if h.trash_list().await.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(h.trash_list().await.is_empty());
    }
}

#[cfg(feature = "http-sparq")]
#[test]
fn policy_builder_refuses_a_remote_index_before_router_assembly() {
    use sparq_lws_core::store::HttpSparqClient;
    for (versions, trash) in [(true, false), (false, true)] {
        let result = CompositeStore::new(
            HttpSparqClient::new("http://127.0.0.1:9/sparql"),
            InMemoryBlobStore::new(),
        )
        .with_history(HistoryConfig {
            versions,
            trash,
            ..Default::default()
        });
        assert!(result.is_err());
    }
    assert!(CompositeStore::new(
        HttpSparqClient::new("http://127.0.0.1:9/sparql"),
        InMemoryBlobStore::new()
    )
    .with_history(HistoryConfig::default())
    .is_ok());
}

#[test]
fn disabled_settings_preserve_the_baseline_boot_response() {
    let run = |configure: bool| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"));
        command.env_clear().env("PSS_SPARQ_BACKEND", "http");
        if configure {
            command
                .env("SOLID_SERVER_VERSIONS_MAX", "invalid")
                .env("SOLID_SERVER_VERSIONS_RETENTION", "invalid")
                .env("SOLID_SERVER_TRASH_RETENTION", "invalid");
        }
        command.output().unwrap()
    };
    let baseline = run(false);
    let off = run(true);
    assert_eq!(baseline.status.code(), off.status.code());
    assert_eq!(baseline.stdout, off.stdout);
    assert_eq!(baseline.stderr, off.stderr);
}

#[tokio::test]
async fn history_listings_honor_quality_values_and_explicit_refusal() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let resource = h.create("body").await;
        for path in [h.trash().to_string(), h.versions(&resource)] {
            let refused = if lws {
                "application/lws+json;q=0"
            } else {
                "application/ld+json;q=0, text/turtle;q=0"
            };
            assert_eq!(
                h.call("GET", &path, &[("accept", refused)], "").await.0,
                StatusCode::NOT_ACCEPTABLE
            );
            if !lws {
                let (status, headers, _) = h
                    .call(
                        "GET",
                        &path,
                        &[("accept", "application/ld+json;q=0, text/turtle;q=1")],
                        "",
                    )
                    .await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(headers["content-type"], "text/turtle");
            }
        }
    }
}

async fn history_through_trash<S: SparqClient + 'static>(lws: bool, index: S) {
    let h = matrix_index(lws, index).await;
    let create = |body: &'static str| async {
        let (status, headers, _) = if lws {
            h.call(
                "POST",
                "/",
                &[("slug", "note"), ("content-type", "text/plain")],
                body,
            )
            .await
        } else {
            h.call("PUT", "/note", &[("content-type", "text/plain")], body)
                .await
        };
        assert_eq!(status, StatusCode::CREATED);
        if lws {
            assert_eq!(headers["location"], format!("{BASE}/note"));
        }
    };
    create("old one").await;
    assert!(h
        .call("PUT", "/note", &[("content-type", "text/plain")], "old two")
        .await
        .0
        .is_success());
    let old = h.versions_list("/note").await;
    assert_eq!(old.len(), 2);
    assert_eq!(
        h.call("DELETE", "/note", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    create("new one").await;
    assert!(h
        .call("PUT", "/note", &[("content-type", "text/plain")], "new two")
        .await
        .0
        .is_success());
    let stranger = "https://stranger.example/#me";
    if lws {
        let grant = json!({"@context":["https://www.w3.org/ns/lws/v1"],"type":["AccessGrant"],"storage":format!("{BASE}/"),"access":[{"type":["AccessPolicy"],"action":["read"],"resource":format!("{BASE}/note"),"assignee":stranger}]});
        assert_eq!(
            h.call(
                "POST",
                "/.lws/grants/",
                &[("content-type", "application/lws+json")],
                &grant.to_string()
            )
            .await
            .0,
            StatusCode::CREATED
        );
    } else {
        let acl = format!("@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#read> a acl:Authorization; acl:agent <{stranger}>; acl:accessTo <{BASE}/note>; acl:mode acl:Read. <#owner> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/note>; acl:mode acl:Read, acl:Write, acl:Control.", common::WEBID);
        assert!(h
            .call("PUT", "/note.acl", &[("content-type", "text/turtle")], &acl)
            .await
            .0
            .is_success());
    }
    let new = h.versions_list_as(stranger, "/note").await;
    assert_eq!(new.len(), 2);
    assert!(new.iter().all(|v| old.iter().all(|o| o.1 != v.1)));
    for (id, _) in old.iter().filter(|v| v.0 != format!("{BASE}/note")) {
        assert_eq!(
            h.call_as(stranger, "GET", id.strip_prefix(BASE).unwrap(), &[], "")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    // Select the note's trash entry by its retained content.
    let mut note_trash = None;
    for id in h.trash_list().await {
        if h.call("GET", id.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .2
            == "old two"
        {
            note_trash = Some(id);
        }
    }
    let id = note_trash.unwrap();
    assert_eq!(
        h.call("DELETE", id.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(h.versions_list_as(stranger, "/note").await, new);
}
#[tokio::test]
async fn history_through_trash_memory() {
    for lws in [false, true] {
        history_through_trash(lws, InMemorySparqClient::new()).await;
    }
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn history_through_trash_embedded() {
    for lws in [false, true] {
        history_through_trash(
            lws,
            sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
        )
        .await;
    }
}

async fn solid_restore_target_write<S: SparqClient + 'static>(index: S) {
    let h = matrix_index(false, index).await;
    let deleter = "https://writer.example/#me";
    let acl = |write: bool| {
        format!("@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#owner> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control. <#writer> a acl:Authorization; acl:agent <{deleter}>; acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Append{}. ", common::WEBID, if write { ", acl:Write" } else { "" })
    };
    assert!(h
        .call(
            "PUT",
            "/.acl",
            &[("content-type", "text/turtle")],
            &acl(true)
        )
        .await
        .0
        .is_success());
    h.create("body").await;
    assert_eq!(
        h.call_as(deleter, "DELETE", "/note", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    assert!(h
        .call(
            "PUT",
            "/.acl",
            &[("content-type", "text/turtle")],
            &acl(false)
        )
        .await
        .0
        .is_success());
    let (status, _, body) = h
        .call_as(deleter, "GET", h.trash(), &[("accept", h.accept())], "")
        .await;
    assert_eq!(status, StatusCode::OK);
    let ids = trash_ids(false, &body);
    assert_eq!(ids.len(), 1);
    assert_eq!(
        h.call_as(
            deleter,
            "POST",
            h.trash(),
            &[("content-type", "application/json")],
            &json!({"restore":ids[0]}).to_string()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.call("GET", "/note", &[], "").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call(
            "POST",
            h.trash(),
            &[("content-type", "application/json")],
            &json!({"restore":ids[0]}).to_string()
        )
        .await
        .0,
        StatusCode::CREATED
    );
}
#[tokio::test]
async fn solid_restore_requires_target_write_memory() {
    solid_restore_target_write(InMemorySparqClient::new()).await;
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn solid_restore_requires_target_write_embedded() {
    solid_restore_target_write(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap())
        .await;
}

async fn restore_and_recursive_delete<S: SparqClient + 'static>(index: S) {
    let h = Harness::new(true, index, true).await;
    for _ in 0..12 {
        let (status, headers, _) = h
            .call(
                "POST",
                "/",
                &[(
                    "link",
                    "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
                )],
                "",
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let parent = headers["location"]
            .to_str()
            .unwrap()
            .strip_prefix(BASE)
            .unwrap();
        let (status, headers, _) = h
            .call("POST", parent, &[("content-type", "text/plain")], "body")
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let child = headers["location"]
            .to_str()
            .unwrap()
            .strip_prefix(BASE)
            .unwrap();
        assert_eq!(
            h.call("DELETE", child, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        let trash = h.trash_list().await.pop().unwrap();
        let body = json!({"restore":trash}).to_string();
        let (restored, removed) = tokio::join!(
            h.call(
                "POST",
                h.trash(),
                &[("content-type", "application/json")],
                &body
            ),
            h.call("DELETE", parent, &[("depth", "infinity")], "")
        );
        assert_eq!(removed.0, StatusCode::NO_CONTENT);
        match restored.0 {
            StatusCode::CONFLICT => {}
            StatusCode::CREATED => {
                let target = restored.1["location"]
                    .to_str()
                    .unwrap()
                    .strip_prefix(BASE)
                    .unwrap();
                assert_eq!(
                    h.call("GET", target, &[], "").await.0,
                    StatusCode::NOT_FOUND
                );
                assert_eq!(
                    h.call("GET", &format!("{target}.meta"), &[], "").await.0,
                    StatusCode::NOT_FOUND
                );
            }
            status => panic!("restore: {status}"),
        }
        assert_eq!(
            h.call("GET", parent, &[], "").await.0,
            StatusCode::NOT_FOUND
        );
        for id in h.trash_list().await {
            assert_eq!(
                h.call("DELETE", id.strip_prefix(BASE).unwrap(), &[], "")
                    .await
                    .0,
                StatusCode::NO_CONTENT
            );
        }
    }
}
#[tokio::test]
async fn lws_restore_and_recursive_delete_memory() {
    restore_and_recursive_delete(InMemorySparqClient::new()).await;
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn lws_restore_and_recursive_delete_embedded() {
    restore_and_recursive_delete(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap())
        .await;
}

async fn trash_wire_forms<S: SparqClient + 'static>(lws: bool, index: S) {
    let h = matrix_index(lws, index).await;
    let initial = h.trash_list().await;
    for method in ["DELETE", "POST"] {
        let resource = h.create("one").await;
        assert!(h
            .call("PUT", &resource, &[("content-type", "text/plain")], "two")
            .await
            .0
            .is_success());
        let before = h.versions_list(&resource).await;
        let body = json!({"resource": format!("{BASE}{resource}")}).to_string();
        let path = if method == "POST" {
            h.trash()
        } else {
            &resource
        };
        let headers = [("content-type", "application/json")];
        let stranger = "https://stranger.example/#me";
        let denied_delete = h.call_as(stranger, "DELETE", &resource, &[], "").await.0;
        let denied = h.call_as(stranger, method, path, &headers, &body).await.0;
        assert_eq!(denied, denied_delete);
        assert!(!denied.is_success());
        assert_eq!(h.trash_list().await, initial);
        assert_eq!(
            h.call(
                method,
                path,
                &[
                    ("content-type", "application/json"),
                    ("if-match", "\"different\"")
                ],
                &body
            )
            .await
            .0,
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(h.call("GET", &resource, &[], "").await.2, "two");
        assert_eq!(h.trash_list().await, initial);
        let mut move_headers = headers.to_vec();
        if method == "POST" {
            move_headers.push(("depth", "infinity"));
        }
        let (status, response_headers, _) = h.call(method, path, &move_headers, &body).await;
        assert_eq!(
            status,
            if method == "POST" {
                StatusCode::CREATED
            } else {
                StatusCode::NO_CONTENT
            }
        );
        let entries = h.trash_list().await;
        let added = entries
            .iter()
            .filter(|id| !initial.contains(id))
            .collect::<Vec<_>>();
        assert_eq!(added.len(), 1);
        let member = added[0];
        if method == "POST" {
            assert_eq!(response_headers["location"], member.as_str());
        }
        assert!(!h.call("GET", &resource, &[], "").await.0.is_success());
        let (status, headers, bytes) = h
            .call("GET", member.strip_prefix(BASE).unwrap(), &[], "")
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, "two");
        assert!(headers.get_all("link").iter().any(|v| v
            .to_str()
            .unwrap()
            .contains(&format!("<{BASE}{resource}>; rel=\"original\""))));
        let (status, headers, _) = h
            .call(
                "POST",
                h.trash(),
                &[("content-type", "application/json")],
                &json!({"restore":member}).to_string(),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let restored = headers["location"]
            .to_str()
            .unwrap()
            .strip_prefix(BASE)
            .unwrap();
        assert_eq!(h.call("GET", restored, &[], "").await.2, "two");
        let after = h.versions_list(restored).await;
        assert_eq!(
            after.iter().map(|v| &v.1).collect::<Vec<_>>(),
            before.iter().map(|v| &v.1).collect::<Vec<_>>()
        );
        assert_eq!(h.trash_list().await, initial);
        // Remove the restored resource before the next independent wire-form check.
        assert_eq!(
            h.call("DELETE", restored, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        let entry = h
            .trash_list()
            .await
            .into_iter()
            .find(|id| !initial.contains(id))
            .unwrap();
        assert_eq!(
            h.call("DELETE", entry.strip_prefix(BASE).unwrap(), &[], "")
                .await
                .0,
            StatusCode::NO_CONTENT
        );
    }
}

#[tokio::test]
async fn trash_wire_forms_memory() {
    for lws in [false, true] {
        trash_wire_forms(lws, InMemorySparqClient::new()).await;
    }
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn trash_wire_forms_embedded() {
    for lws in [false, true] {
        trash_wire_forms(
            lws,
            sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
        )
        .await;
    }
}

#[tokio::test]
async fn trash_post_requires_exactly_one_url_in_both_modes() {
    for lws in [false, true] {
        let h = Harness::new(lws, InMemorySparqClient::new(), true).await;
        let resource = h.create("one").await;
        let resource = format!("{BASE}{resource}");
        for body in [
            json!({}),
            json!({"resource":resource,"restore":format!("{BASE}{}missing",h.trash())}),
            json!({"resource":resource,"restore":null}),
            json!({"resource":null}),
            json!({"restore":false}),
            json!([]),
            json!("resource"),
        ] {
            assert_eq!(
                h.call(
                    "POST",
                    h.trash(),
                    &[("content-type", "application/json")],
                    &body.to_string()
                )
                .await
                .0,
                StatusCode::BAD_REQUEST,
                "{body}"
            );
            assert!(h.trash_list().await.is_empty());
            assert_eq!(
                h.call("GET", resource.strip_prefix(BASE).unwrap(), &[], "")
                    .await
                    .2,
                "one"
            );
        }
        for target in [
            format!("{BASE}/"),
            format!("{BASE}/.acl"),
            format!("{BASE}/note.acr"),
            "https://elsewhere.example/note".into(),
        ] {
            assert!(!h
                .call(
                    "POST",
                    h.trash(),
                    &[("content-type", "application/json")],
                    &json!({"resource": target}).to_string()
                )
                .await
                .0
                .is_success());
            assert!(h.trash_list().await.is_empty());
        }
    }
}

#[tokio::test]
async fn rdf_history_listings_use_the_iana_original_relation() {
    use oxrdf::{NamedNode, Term};
    use sparq_lws_core::ldp::content::{parse_to_triples, serialize_triples, RdfFormat};
    let h = Harness::new(false, InMemorySparqClient::new(), true).await;
    let resource = h.create("one").await;
    let (status, first_headers, _) = h.call("GET", &resource, &[], "").await;
    assert_eq!(status, StatusCode::OK);
    let (status, second_headers, _) = h
        .call("PUT", &resource, &[("content-type", "text/plain")], "two")
        .await;
    assert!(status.is_success());
    let expected_etags = [
        first_headers["etag"].to_str().unwrap().to_string(),
        second_headers["etag"].to_str().unwrap().to_string(),
    ];
    for trashed in [false, true] {
        if trashed {
            assert_eq!(
                h.call(
                    "POST",
                    h.trash(),
                    &[("content-type", "application/json")],
                    &json!({"resource":format!("{BASE}{resource}")}).to_string()
                )
                .await
                .0,
                StatusCode::CREATED
            );
        }
        let path = if trashed {
            h.trash().to_string()
        } else {
            h.versions(&resource)
        };
        for (accept, format) in [
            ("text/turtle", RdfFormat::Turtle),
            ("application/ld+json", RdfFormat::JsonLd),
        ] {
            let (status, _, body) = h.call("GET", &path, &[("accept", accept)], "").await;
            assert_eq!(status, StatusCode::OK);
            let graph = parse_to_triples(format, &body, BASE).unwrap();
            let originals = graph
                .iter()
                .filter(|t| {
                    t.predicate.as_str() == "http://www.iana.org/assignments/relation/original"
                })
                .collect::<Vec<_>>();
            assert_eq!(originals.len(), if trashed { 1 } else { 2 });
            let mut etags = graph
                .iter()
                .filter(|t| t.predicate.as_str() == "https://jeswr.org/ns/solid-sd#etag")
                .map(|t| match &t.object {
                    Term::Literal(literal) => literal.value().to_string(),
                    other => panic!("expected an ETag literal, got {other}"),
                })
                .collect::<Vec<_>>();
            let mut expected = if trashed {
                vec![expected_etags[1].clone()]
            } else {
                expected_etags.to_vec()
            };
            etags.sort();
            expected.sort();
            assert_eq!(etags, expected);

            for triple in originals {
                assert_eq!(
                    triple.object,
                    Term::NamedNode(NamedNode::new(format!("{BASE}{resource}")).unwrap())
                );
            }
            assert!(!graph
                .iter()
                .any(|t| t.predicate.as_str() == "https://jeswr.org/ns/solid-sd#original"));
            let ttl = serialize_triples(RdfFormat::Turtle, &graph).unwrap();
            let data =
                sparq_core::Graph::load_str(std::str::from_utf8(&ttl).unwrap(), "turtle").unwrap();
            let shapes = sparq_core::Graph::load_str(
                include_str!("../fixtures/history-shapes.ttl"),
                "turtle",
            )
            .unwrap();
            let report = sparq_shacl::validate(&data, &shapes);
            assert!(report.conforms, "{}", report.to_text());
        }
    }
}

async fn subtree_lifecycle<S: SparqClient + 'static>(index: S) {
    let h = Harness::new(true, index, true).await;
    let container = "<https://www.w3.org/ns/lws#Container>; rel=\"type\", <https://example.org/kind>; rel=\"type\"";
    for (path, slug) in [("/", "tree"), ("/tree/", "nested")] {
        assert_eq!(
            h.call("POST", path, &[("link", container), ("slug", slug)], "")
                .await
                .0,
            StatusCode::CREATED
        );
    }
    let leaf = "/tree/nested/note";
    let text = [("content-type", "text/plain")];
    assert_eq!(
        h.call(
            "POST",
            "/tree/nested/",
            &[
                text[0],
                ("slug", "note"),
                ("link", "<https://example.org/schema>; rel=\"describedby\"")
            ],
            "first"
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert!(h.call("PUT", leaf, &text, "second").await.0.is_success());
    let before = h.versions_list(leaf).await;
    assert_eq!(before.len(), 2);
    let linkset = format!("{leaf}.meta");
    let original = h.call("GET", &linkset, &[], "").await.2;
    assert!(String::from_utf8_lossy(&original).contains("https://example.org/schema"));
    assert_eq!(
        h.call("DELETE", "/tree/", &[], "").await.0,
        StatusCode::CONFLICT
    );
    let depth = ("depth", "infinity");
    assert_eq!(
        h.call("DELETE", "/tree/", &[depth, ("if-match", "\"wrong\"")], "")
            .await
            .0,
        StatusCode::PRECONDITION_FAILED
    );
    assert!(h.trash_list().await.is_empty());
    let (status, headers, _) = h.call("DELETE", "/tree/", &[depth], "").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!headers.contains_key("location"));
    for path in [
        "/tree/",
        "/tree/nested/",
        leaf,
        &linkset,
        before[0].0.strip_prefix(BASE).unwrap(),
    ] {
        assert_eq!(
            h.call("GET", path, &[], "").await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let entries = h.trash_list().await;
    assert_eq!(entries.len(), 1);
    let member = entries[0].strip_prefix(BASE).unwrap();
    assert!(member.ends_with('/'));
    for (suffix, up, original, child) in [
        ("", format!("{BASE}{}", h.trash()), "/tree/", "nested/"),
        ("nested/", entries[0].clone(), "/tree/nested/", "note"),
    ] {
        let path = format!("{member}{suffix}");
        let (status, headers, body) = h.call("GET", &path, &[], "").await;
        assert_eq!(status, StatusCode::OK);
        let links: Vec<_> = headers
            .get_all("link")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert!(
            links.contains(&format!("<{up}>; rel=\"up\"").as_str()),
            "{links:?}"
        );
        assert!(links.contains(&format!("<{BASE}{original}>; rel=\"original\"").as_str()));
        let listing: Value = serde_json::from_slice(&body).unwrap();
        let item = &listing["items"][0];
        assert_eq!(item["id"], format!("{BASE}{path}{child}"));
        assert_eq!(item["original"], format!("{BASE}{original}{child}"));
        if child.ends_with('/') {
            assert_eq!(item["type"], "Container");
        } else {
            assert_eq!(item["type"], "DataResource");
            assert_eq!(item["format"], "text/plain");
        }
        let (status, _, body) = h.call("GET", &format!("{path}.meta"), &[], "").await;
        assert_eq!(status, StatusCode::OK);
        let doc: Value = serde_json::from_slice(&body).unwrap();
        let entry = &doc["linkset"][0];
        assert_eq!(entry["anchor"], format!("{BASE}{path}"));
        assert_eq!(entry["up"][0]["href"], up);
        assert_eq!(entry["original"][0]["href"], format!("{BASE}{original}"));
        assert_eq!(entry["self"][0]["format"][0], lws::LWS_JSON);
        assert!(entry["self"][0].get("size").is_none());
    }
    let nested = format!("{member}nested/note");
    let (status, headers, body) = h.call("GET", &nested, &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "second");
    let up = format!("{}nested/", entries[0]);
    assert!(headers
        .get_all("link")
        .iter()
        .any(|v| v == &format!("<{up}>; rel=\"up\"")));
    let (_, _, body) = h.call("GET", &format!("{nested}.meta"), &[], "").await;
    let doc: Value = serde_json::from_slice(&body).unwrap();
    let entry = &doc["linkset"][0];
    assert_eq!(entry["up"][0]["href"], up);
    assert_eq!(entry["self"][0]["size"][0], "6");
    assert_eq!(
        h.call("DELETE", &nested, &[], "").await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let json = ("content-type", "application/json");
    let restore = json!({"restore": entries[0]}).to_string();
    let (status, headers, _) = h.call("POST", h.trash(), &[json], &restore).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers["location"], format!("{BASE}/tree/"));
    assert!(h.trash_list().await.is_empty());
    assert_eq!(h.call("GET", leaf, &[], "").await.2, "second");
    // The server-managed modification date follows the restored live state.
    let listing = h.call("GET", "/tree/nested/", &[], "").await.2;
    let listing: Value = serde_json::from_slice(&listing).unwrap();
    let modified = &listing["items"][0]["modified"];
    assert!(modified.is_string());
    let mut expected: Value = serde_json::from_slice(&original).unwrap();
    expected["linkset"][0]["self"][0]["modified"] = json!([modified]);
    let restored = h.call("GET", &linkset, &[], "").await.2;
    assert_eq!(
        serde_json::from_slice::<Value>(&restored).unwrap(),
        expected
    );
    assert_eq!(h.versions_list(leaf).await, before);
    assert_eq!(
        h.call("GET", before[0].0.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .2,
        "first"
    );
    assert_eq!(
        h.call("POST", h.trash(), &[json], &restore).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, headers, _) = h
        .call(
            "POST",
            h.trash(),
            &[json, depth],
            &json!({"resource": format!("{BASE}/tree/")}).to_string(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let moved = headers["location"].to_str().unwrap();
    assert_eq!(h.trash_list().await, [moved]);
    // An intervening data resource occupies the same name as the old container.
    assert_eq!(
        h.call("POST", "/", &[text[0], ("slug", "tree")], "new")
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.call(
            "POST",
            h.trash(),
            &[json],
            &json!({"restore":moved}).to_string()
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(h.call("GET", "/tree", &[], "").await.2, "new");
    assert_eq!(h.trash_list().await, [moved]);
    assert_eq!(
        h.call("DELETE", moved.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(h.trash_list().await.is_empty());
    assert_eq!(h.call("GET", leaf, &[], "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(h.call("GET", "/tree", &[], "").await.2, "new");
}

#[tokio::test]
async fn subtree_lifecycle_memory() {
    subtree_lifecycle(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn subtree_lifecycle_embedded() {
    subtree_lifecycle(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn subtree_restore_dates<S: SparqClient + Clone + 'static>(index: S) {
    use std::time::{Duration, UNIX_EPOCH};
    let h = Harness::new(true, index.clone(), true).await;
    let container = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
    let text = ("content-type", "text/plain");
    let note = "/tree/note";
    let iri = format!("{BASE}{note}");
    let create_and_trash = async |body: &str, seconds| {
        assert_eq!(
            h.call("POST", "/", &[("link", container), ("slug", "tree")], "")
                .await
                .0,
            StatusCode::CREATED
        );
        assert_eq!(
            h.call("POST", "/tree/", &[text, ("slug", "note")], body)
                .await
                .0,
            StatusCode::CREATED
        );
        // Separate the two lifetimes at HTTP date precision without sleeping.
        let mut meta = index.get_meta(&iri).await.unwrap();
        meta.last_modified = Some(UNIX_EPOCH + Duration::from_secs(seconds));
        index.put_meta(&iri, meta).await.unwrap();
        let (status, headers, bytes) = h.call("GET", note, &[], "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, body);
        assert_eq!(
            h.call("DELETE", "/tree/", &[("depth", "infinity")], "")
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        headers
    };
    let first = create_and_trash("first", 1000).await;
    let restore = json!({"restore": h.trash_list().await[0]}).to_string();
    let replacement = create_and_trash("replacement", 2000).await;
    assert_eq!(
        h.call(
            "POST",
            h.trash(),
            &[("content-type", "application/json")],
            &restore
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let since = replacement["last-modified"].to_str().unwrap();
    let (status, headers, body) = h
        .call("GET", note, &[("if-modified-since", since)], "")
        .await;
    let (put, _, _) = h
        .call(
            "PUT",
            note,
            &[text, ("if-unmodified-since", since)],
            "stale",
        )
        .await;
    assert_eq!(
        (status, put),
        (StatusCode::OK, StatusCode::PRECONDITION_FAILED)
    );
    assert_eq!(body, "first");
    assert_eq!(headers["etag"], first["etag"]);
    assert_ne!(headers["last-modified"], since);
    assert_eq!(h.call("GET", note, &[], "").await.2, "first");
}

#[tokio::test]
async fn subtree_restore_dates_memory() {
    subtree_restore_dates(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn subtree_restore_dates_embedded() {
    subtree_restore_dates(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn subtree_permissions_and_update<S: SparqClient + 'static>(index: S) {
    let h = matrix_index(true, index).await;
    let mut prior = h.trash_list().await;
    prior.sort();
    let container = "<https://www.w3.org/ns/lws#Container>; rel=\"type\"";
    let text = ("content-type", "text/plain");
    let depth = [("depth", "infinity")];
    let deleter = "https://delete.example/#me";
    assert_eq!(
        h.call("POST", "/", &[("slug", "a"), ("link", container)], "")
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.call("POST", "/a/", &[("slug", "b"), text], "first")
            .await
            .0,
        StatusCode::CREATED
    );
    let headers = [("content-type", lws::LWS_JSON)];
    let grant = async |kind: &str, path: &str, actions: Value| {
        let body = json!({
            "@context":[lws::LWS_CONTEXT], "type":["AccessGrant"], "storage":format!("{BASE}/"),
            "access":[{"type":["AccessPolicy"], "action":actions, "assignee":deleter,
                "target":{"type":kind, "value":[format!("{BASE}{path}")]}}]
        })
        .to_string();
        let (status, response, _) = h.call("POST", lws::GRANTS_PATH, &headers, &body).await;
        assert_eq!(status, StatusCode::CREATED);
        response["location"]
            .to_str()
            .unwrap()
            .strip_prefix(BASE)
            .unwrap()
            .to_string()
    };
    grant("Container", "/a/", json!(["delete", "read"])).await;
    assert_eq!(
        h.call_as(deleter, "DELETE", "/a/", &depth, "").await.0,
        StatusCode::FORBIDDEN
    );
    let mut unchanged = h.trash_list().await;
    unchanged.sort();
    assert_eq!(unchanged, prior);
    assert_eq!(h.call("GET", "/a/b", &[], "").await.2, "first");
    grant("DataResource", "/a/b", json!(["delete"])).await;

    let update_headers = [text];
    let (updated, deleted) = tokio::join!(
        h.call("PUT", "/a/b", &update_headers, "last"),
        h.call_as(deleter, "DELETE", "/a/", &depth, "")
    );
    assert_eq!(deleted.0, StatusCode::NO_CONTENT);
    assert!(updated.0.is_success() || updated.0 == StatusCode::NOT_FOUND);
    let entries = h.trash_list().await;
    assert_eq!(entries.len(), prior.len() + 1);
    let member = entries.iter().find(|m| !prior.contains(m)).unwrap();
    let path = member.strip_prefix(BASE).unwrap();
    let hidden = h.call_as(deleter, "GET", h.trash(), &[], "").await;
    assert_eq!(hidden.0, StatusCode::OK);
    assert!(trash_ids(true, &hidden.2).is_empty());
    for (method, target) in [
        ("GET", path.to_string()),
        ("GET", format!("{path}b")),
        ("DELETE", path.into()),
    ] {
        assert_eq!(
            h.call_as(deleter, method, &target, &[], "").await.0,
            StatusCode::FORBIDDEN
        );
    }
    let restore = json!({"restore": member}).to_string();
    assert_eq!(
        h.call_as(deleter, "POST", h.trash(), &headers, &restore)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.call("POST", h.trash(), &headers, &restore).await.0,
        StatusCode::CREATED
    );
    let versions = h.versions_list("/a/b").await;
    assert_eq!(versions.len(), 1 + usize::from(updated.0.is_success()));
    assert_eq!(
        h.call("GET", versions[0].0.strip_prefix(BASE).unwrap(), &[], "")
            .await
            .2,
        "first"
    );
    assert_eq!(
        h.call("GET", "/a/b", &[], "").await.2,
        if updated.0.is_success() {
            "last"
        } else {
            "first"
        }
    );

    // A deleting agent who could read the whole tree can see the member.
    // Each container that will receive a child needs its own Create grant.
    grant("DataResource", "/a/b", json!(["read"])).await;
    assert_eq!(
        h.call_as(deleter, "DELETE", "/a/", &depth, "").await.0,
        StatusCode::NO_CONTENT
    );
    let visible = h.call_as(deleter, "GET", h.trash(), &[], "").await;
    let entries = trash_ids(true, &visible.2);
    assert_eq!(entries.len(), 1);
    let restore = json!({"restore": entries[0]}).to_string();
    let attempt = || h.call_as(deleter, "POST", h.trash(), &headers, &restore);
    assert_eq!(attempt().await.0, StatusCode::FORBIDDEN);
    let root_grant = grant("Container", "/", json!(["create"])).await;
    assert_eq!(attempt().await.0, StatusCode::FORBIDDEN);
    grant("Container", "/a/", json!(["create"])).await;
    assert_eq!(
        h.call("DELETE", &root_grant, &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(attempt().await.0, StatusCode::FORBIDDEN);
    grant("Container", "/", json!(["create"])).await;
    assert_eq!(attempt().await.0, StatusCode::CREATED);
    assert_eq!(h.versions_list("/a/b").await, versions);
    let mut remaining = h.trash_list().await;
    remaining.sort();
    assert_eq!(remaining, prior);
}

#[tokio::test]
async fn subtree_permissions_and_update_memory() {
    subtree_permissions_and_update(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn subtree_permissions_and_update_embedded() {
    subtree_permissions_and_update(
        sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap(),
    )
    .await;
}

async fn subtree_container_names<S: SparqClient + 'static>(index: S) {
    let h = Harness::new(true, index, true).await;
    let depth = ("depth", "infinity");
    let json = ("content-type", "application/json");
    for (folder, nested, excluded) in [
        ("dir.acl", "dir.acr", "data.acl"),
        ("dir.acr", "dir.acl", "data.acr"),
    ] {
        let root = format!("/{folder}/");
        let dir = format!("{root}{nested}/");
        for (path, name) in [("/", folder), (root.as_str(), nested)] {
            let link = (
                "link",
                "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
            );
            assert_eq!(
                h.call("POST", path, &[link, ("slug", name)], "").await.0,
                StatusCode::CREATED
            );
        }
        assert_eq!(
            h.call(
                "POST",
                &dir,
                &[("slug", "note"), ("content-type", "text/plain")],
                "note"
            )
            .await
            .0,
            StatusCode::CREATED
        );
        let resource = json!({"resource":format!("{BASE}{root}")}).to_string();
        let (status, headers, _) = h.call("POST", h.trash(), &[json, depth], &resource).await;
        assert_eq!(status, StatusCode::CREATED);
        let restore = json!({"restore": headers["location"].to_str().unwrap()}).to_string();
        assert_eq!(
            h.call("POST", h.trash(), &[json], &restore).await.0,
            StatusCode::CREATED
        );
        // The same suffix on a data document prevents the entire move.
        let child = format!("{dir}{excluded}");
        assert_eq!(
            h.call(
                "POST",
                &dir,
                &[("slug", excluded), ("content-type", "text/plain")],
                "data"
            )
            .await
            .0,
            StatusCode::CREATED
        );
        let before = h.trash_list().await;
        assert_eq!(
            h.call("DELETE", &root, &[depth], "").await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(h.trash_list().await, before);
        assert_eq!(h.call("GET", &root, &[], "").await.0, StatusCode::OK);
        assert_eq!(h.call("GET", &dir, &[], "").await.0, StatusCode::OK);
        assert_eq!(h.call("GET", &child, &[], "").await.2, "data");
        assert_eq!(
            h.call("GET", &format!("{dir}note"), &[], "").await.2,
            "note"
        );
        assert_eq!(
            h.call("DELETE", &child, &[], "").await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            h.call("DELETE", &root, &[depth], "").await.0,
            StatusCode::NO_CONTENT
        );
    }
}

#[tokio::test]
async fn subtree_container_names_memory() {
    subtree_container_names(InMemorySparqClient::new()).await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn subtree_container_names_embedded() {
    subtree_container_names(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap()).await;
}

/// A resource's own access rules end with it: a resource created at the same name later
/// starts from the rules it inherits.
async fn deleted_resources_take_their_rules<S: SparqClient + 'static>(index: S, trash: bool) {
    const BOB: &str = "https://bob.example/profile#me";
    let h = Harness::new(false, index, trash).await;
    let link = (
        "link",
        r#"<http://www.w3.org/ns/ldp#BasicContainer>; rel="type""#,
    );
    for (path, headers) in [
        ("/doc", vec![("content-type", "text/plain")]),
        ("/box/", vec![("content-type", "text/turtle"), link]),
    ] {
        let iri = format!("{BASE}{path}");
        let acl_path = format!("{path}.acl");
        let rules = format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>.
             <#o> a acl:Authorization; acl:agent <{}>; acl:accessTo <{iri}>; acl:default <{iri}>;
               acl:mode acl:Read, acl:Write, acl:Control.
             <#b> a acl:Authorization; acl:agent <{BOB}>; acl:accessTo <{iri}>; acl:mode acl:Read.",
            common::WEBID
        );
        let create = || async { h.call("PUT", path, &headers, "").await.0 };
        let bob = || async { h.call_as(BOB, "GET", path, &[], "").await.0 };
        assert!(create().await.is_success(), "{path}");
        assert_eq!(
            bob().await,
            StatusCode::FORBIDDEN,
            "{path}: inherited rules"
        );
        let turtle = [("content-type", "text/turtle")];
        let (status, ..) = h.call("PUT", &acl_path, &turtle, &rules).await;
        assert!(status.is_success(), "{path}: {status}");
        assert_eq!(bob().await, StatusCode::OK, "{path}: its own rules");
        let (status, ..) = h.call("DELETE", path, &[], "").await;
        assert!(status.is_success(), "{path}: {status}");
        let (status, ..) = h.call("GET", &acl_path, &[], "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: its rules are gone");
        assert!(create().await.is_success(), "{path}: created again");
        assert_eq!(
            bob().await,
            StatusCode::FORBIDDEN,
            "{path}: inherited again"
        );
    }
}
#[tokio::test]
async fn deleted_resources_take_their_rules_memory() {
    for trash in [false, true] {
        deleted_resources_take_their_rules(InMemorySparqClient::new(), trash).await;
    }
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn deleted_resources_take_their_rules_embedded() {
    for trash in [false, true] {
        let index = sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap();
        deleted_resources_take_their_rules(index, trash).await;
    }
}

/// In the trash a document's rules govern nothing and are not readable. They come back with it,
/// and a restore that would meet rules stored since is refused and changes nothing.
async fn rules_wait_in_the_trash<S: SparqClient + 'static>(index: S) {
    const BOB: &str = "https://bob.example/profile#me";
    let h = Harness::new(false, index, true).await;
    let rules = |mode: &str| {
        format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>.
             <#o> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/doc>;
               acl:mode acl:Read, acl:Write, acl:Control.
             <#b> a acl:Authorization; acl:agent <{BOB}>; acl:accessTo <{BASE}/doc>; acl:mode acl:{mode}.",
            common::WEBID
        )
    };
    let turtle = [("content-type", "text/turtle")];
    let bob = || async { h.call_as(BOB, "GET", "/doc", &[], "").await.0 };
    let (status, ..) = h
        .call("PUT", "/doc", &[("content-type", "text/plain")], "body")
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let kept = rules("Read");
    assert!(h
        .call("PUT", "/doc.acl", &turtle, &kept)
        .await
        .0
        .is_success());
    assert_eq!(bob().await, StatusCode::OK);
    assert_eq!(
        h.call("DELETE", "/doc", &[], "").await.0,
        StatusCode::NO_CONTENT
    );

    let entries = h.trash_list().await;
    let [entry] = entries.as_slice() else {
        panic!("only the document is listed: {entries:?}")
    };
    let beside = format!("{}.acl", entry.strip_prefix(BASE).unwrap());
    for path in ["/doc.acl", beside.as_str()] {
        let (status, ..) = h.call("GET", path, &[], "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, ..) = h.call("DELETE", &beside, &[], "").await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "only the entry can be purged"
    );

    let request = json!({ "restore": entry }).to_string();
    let restore = || async {
        let kind = [("content-type", "application/json")];
        h.call("POST", "/.trash/", &kind, &request).await.0
    };
    let since = rules("Append");
    assert!(h
        .call("PUT", "/doc.acl", &turtle, &since)
        .await
        .0
        .is_success());
    assert_eq!(restore().await, StatusCode::CONFLICT);
    assert_eq!(h.call("GET", "/doc.acl", &[], "").await.2, since);
    assert_eq!(h.trash_list().await.len(), 1, "the entry stays");
    assert_eq!(
        h.call("DELETE", "/doc.acl", &[], "").await.0,
        StatusCode::NO_CONTENT
    );

    assert_eq!(restore().await, StatusCode::CREATED);
    assert_eq!(h.call("GET", "/doc.acl", &[], "").await.2, kept);
    assert_eq!(bob().await, StatusCode::OK, "its own rules again");
    assert!(h.trash_list().await.is_empty());
}
#[tokio::test]
async fn rules_wait_in_the_trash_memory() {
    rules_wait_in_the_trash(InMemorySparqClient::new()).await;
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn rules_wait_in_the_trash_embedded() {
    let index = sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap();
    rules_wait_in_the_trash(index).await;
}

/// A container's rules do not count as a member, and one with a member keeps both.
#[tokio::test]
async fn a_container_keeps_its_rules_until_it_is_deleted() {
    let h = Harness::new(false, InMemorySparqClient::new(), false).await;
    let turtle = ("content-type", "text/turtle");
    let link = (
        "link",
        r#"<http://www.w3.org/ns/ldp#BasicContainer>; rel="type""#,
    );
    assert!(h
        .call("PUT", "/box/", &[turtle, link], "")
        .await
        .0
        .is_success());
    let rules = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.
         <#o> a acl:Authorization; acl:agent <{}>; acl:accessTo <{BASE}/box/>;
           acl:default <{BASE}/box/>; acl:mode acl:Read, acl:Write, acl:Control.",
        common::WEBID
    );
    assert!(h
        .call("PUT", "/box/.acl", &[turtle], &rules)
        .await
        .0
        .is_success());
    assert!(h.call("PUT", "/box/a", &[turtle], "").await.0.is_success());
    assert_eq!(
        h.call("DELETE", "/box/", &[], "").await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(h.call("GET", "/box/.acl", &[], "").await.0, StatusCode::OK);
    assert_eq!(
        h.call("DELETE", "/box/a", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        h.call("DELETE", "/box/", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        h.call("GET", "/box/.acl", &[], "").await.0,
        StatusCode::NOT_FOUND
    );
}

/// The storage root is not deleted, however empty, and its rules stay.
#[tokio::test]
async fn the_storage_root_cannot_be_deleted() {
    let h = Harness::new(false, InMemorySparqClient::new(), false).await;
    let (status, headers, _) = h.call("DELETE", "/", &[], "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let without = "OPTIONS, HEAD, GET, PUT, POST, PATCH";
    assert_eq!(headers["allow"], without);
    h.call("PUT", "/doc", &[("content-type", "text/plain")], "x")
        .await;
    let with = "OPTIONS, HEAD, GET, PUT, POST, DELETE, PATCH";
    for (path, allow) in [("/", without), ("/doc", with)] {
        for method in ["OPTIONS", "GET"] {
            let (_, headers, _) = h.call(method, path, &[], "").await;
            assert_eq!(headers["allow"], allow, "{method} {path}");
        }
    }
    for path in ["/", "/.acl"] {
        assert_eq!(
            h.call("GET", path, &[], "").await.0,
            StatusCode::OK,
            "{path}"
        );
    }
    let (status, ..) = h
        .call_as("https://bob.example/#me", "DELETE", "/", &[], "")
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// On the LWS surface a document named `x.acl` is a resource of its own.
async fn lws_names_are_not_rules<S: SparqClient + 'static>(index: S, trash: bool) {
    let h = Harness::new(true, index, trash).await;
    let kind = ("content-type", "text/plain");
    for name in ["x", "x.acl"] {
        let (status, headers, _) = h.call("POST", "/", &[kind, ("slug", name)], name).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(headers["location"], format!("{BASE}/{name}"));
    }
    assert_eq!(
        h.call("DELETE", "/x", &[], "").await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(h.call("GET", "/x.acl", &[], "").await.2, "x.acl");
    if trash {
        let request = json!({ "restore": h.trash_list().await.remove(0) }).to_string();
        let kind = [("content-type", "application/json")];
        let (status, ..) = h.call("POST", "/.lws/trash/", &kind, &request).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(h.call("GET", "/x.acl", &[], "").await.2, "x.acl");
    }
}
#[tokio::test]
async fn lws_names_are_not_rules_memory() {
    for trash in [false, true] {
        lws_names_are_not_rules(InMemorySparqClient::new(), trash).await;
    }
}
#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn lws_names_are_not_rules_embedded() {
    for trash in [false, true] {
        let index = sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap();
        lws_names_are_not_rules(index, trash).await;
    }
}
