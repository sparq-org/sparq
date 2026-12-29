//! Public URLs through native LWS routing and a test prefix-stripping proxy.
#![cfg(not(target_arch = "wasm32"))]

use crate::common;

use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get};
use axum::Router;
use common::process::{Directory, Process};
use serde_json::Value;
use sparq_lws_core::app::{with_overload_layers_and_cors, OverloadConfig};
use sparq_lws_core::describe::{ServiceCatalog, ServiceEntry};
use sparq_lws_core::lws::{
    self, jose::EcKey, native_routing, tokens, LwsConfig, LWS_CID, LWS_JSON,
};
use sparq_lws_core::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient, Store};
use tower::ServiceExt;

const ORIGIN: &str = "https://storage.example";
const OWNER: &str = "https://owner.example/#me";
const LWS_METADATA: &str = "/.well-known/lws-configuration";
const OAUTH_METADATA: &str = "/.well-known/oauth-authorization-server";
const KEY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/storage-description/test-key.json"
);

struct Server {
    _process: Process,
    client: reqwest::Client,
    endpoint: String,
    routing: Routing,
}

struct Routing {
    app: Router,
    base: String,
    token: String,
}

impl Server {
    async fn start(base: &str, mount: Option<&str>, proxy: bool) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let bind = listener.local_addr().unwrap().to_string();
        drop(listener);
        let endpoint = format!("http://{bind}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut values = vec![
            ("SOLID_SERVER_BIND", bind.as_str()),
            ("SOLID_SERVER_BASE_URL", base),
            ("SOLID_SERVER_PROTOCOL", "lws"),
            ("SOLID_SERVER_LWS_OWNER", OWNER),
            ("SOLID_SERVER_LWS_AS_KEY_FILE", KEY),
            ("SOLID_SERVER_LWS_NOTIFY_KEY_FILE", KEY),
            ("SOLID_SERVER_RATE_PER_IP", "off"),
        ];
        if let Some(mount) = mount {
            values.push(("SOLID_SERVER_LWS_MOUNT_BASE_PATH", mount));
        }
        let mut process = Process::start(env!("CARGO_BIN_EXE_sparq-lws-core"), &values);
        process.wait_ready(&client, &endpoint).await;
        let forward = Router::new().fallback({
            let client = client.clone();
            let endpoint = endpoint.clone();
            move |req: Request| {
                let client = client.clone();
                let endpoint = endpoint.clone();
                async move {
                    let (parts, body) = req.into_parts();
                    let body = to_bytes(body, 1 << 20).await.unwrap();
                    let response = client
                        .request(
                            parts.method,
                            format!("{endpoint}{}", parts.uri.path_and_query().unwrap()),
                        )
                        .headers(parts.headers)
                        .body(body)
                        .send()
                        .await
                        .unwrap();
                    let mut result = Response::builder().status(response.status());
                    *result.headers_mut().unwrap() = response.headers().clone();
                    result
                        .body(Body::from(response.bytes().await.unwrap()))
                        .unwrap()
                }
            }
        });
        let mut cfg = LwsConfig::new(base);
        cfg.as_key = EcKey::from_jwk(include_str!(
            "../fixtures/storage-description/test-key.json"
        ))
        .unwrap();
        Self {
            _process: process,
            client,
            endpoint,
            routing: Routing::new(forward, &cfg, proxy).unwrap(),
        }
    }
}

fn prefix_stripping_proxy(prefix: &str, upstream: Router) -> Router {
    let prefix = prefix.to_owned();
    Router::new().fallback(move |mut request: Request| async move {
        let uri = request.uri();
        let Some(suffix) = uri.path().strip_prefix(&prefix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        // Keep the query and every slash after the prefix, including at the mount boundary.
        let target = &uri.path_and_query().unwrap().as_str()[prefix.len()..];
        if suffix.is_empty() {
            return Redirect::permanent(&format!("{prefix}/{target}")).into_response();
        }
        if !suffix.starts_with('/') {
            return StatusCode::NOT_FOUND.into_response();
        }
        *request.uri_mut() = target.parse().unwrap();
        upstream.oneshot(request).await.unwrap()
    })
}

impl Routing {
    fn new(forward: Router, cfg: &LwsConfig, proxy: bool) -> Result<Self, String> {
        let prefix = cfg.base_url.strip_prefix(ORIGIN).unwrap();
        let app = if proxy && !prefix.is_empty() {
            // Check the public paths before adding origin routes to the proxy.
            drop(native_routing::prepare_lws_mount(&cfg.base_url, true)?);
            let mut proxy = prefix_stripping_proxy(prefix, forward.clone())
                // Protected-resource discovery retains the entire public path.
                .route_service(
                    "/.well-known/oauth-protected-resource",
                    forward.clone().into_service(),
                )
                .route_service(
                    "/.well-known/oauth-protected-resource/{*path}",
                    forward.clone().into_service(),
                );
            // Rewrite the origin-level issuer path to the upstream metadata route.
            for metadata in [LWS_METADATA, OAUTH_METADATA] {
                let upstream = forward.clone();
                proxy = proxy.route(
                    &format!("{metadata}{prefix}"),
                    any(move |mut request: Request| async move {
                        let target = match request.uri().query() {
                            Some(query) => format!("{metadata}?{query}"),
                            None => metadata.to_owned(),
                        };
                        *request.uri_mut() = target.parse().unwrap();
                        upstream.oneshot(request).await.unwrap()
                    }),
                );
            }
            proxy
        } else {
            forward
        };
        Ok(Self {
            app,
            base: cfg.base_url.clone(),
            token: tokens::mint(cfg, OWNER, "https://app.example/", &cfg.realm()),
        })
    }

    async fn call(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Response {
        let path = url.strip_prefix(ORIGIN).unwrap_or(url);
        let path = if path.is_empty() { "/" } else { path };
        let mut request = Request::builder().method(method).uri(path);
        for (key, value) in headers {
            request = request.header(*key, *value);
        }
        self.app
            .clone()
            .oneshot(request.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap()
    }
}

async fn json(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
}

fn service_endpoint<'a>(description: &'a Value, service_type: &str) -> &'a str {
    description["service"]
        .as_array()
        .unwrap()
        .iter()
        .find(|service| service["type"] == service_type)
        .unwrap()["serviceEndpoint"]
        .as_str()
        .unwrap()
}

async fn exercise_advertised_urls(server: &Routing) {
    let root = format!("{}/", server.base);
    let auth = format!("Bearer {}", server.token);
    let description = json(server.call("GET", &root, &[("accept", LWS_CID)], "").await).await;
    assert_eq!(description["id"], root);
    let subscriptions = service_endpoint(&description, "NotificationService");
    assert_eq!(
        subscriptions,
        format!("{}/.lws/subscriptions/", server.base)
    );

    // Follow Location from both a resource create and a container create.
    for (slug, container) in [
        ("child", false),
        ("oauth-protected-resource", false),
        ("alice", true),
    ] {
        let mut headers = vec![
            ("authorization", auth.as_str()),
            ("slug", slug),
            ("content-type", "text/plain"),
        ];
        if container {
            headers.push((
                "link",
                "<https://www.w3.org/ns/lws#Container>; rel=\"type\"",
            ));
        }
        let response = server
            .call(
                "POST",
                &root,
                &headers,
                if container { "" } else { "outer" },
            )
            .await;
        assert_eq!(response.status(), StatusCode::CREATED, "create {slug}");
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert_eq!(
            location,
            format!("{root}{slug}{}", if container { "/" } else { "" })
        );
        let response = server
            .call(
                "GET",
                location,
                &[
                    ("authorization", &auth),
                    ("accept", if container { LWS_JSON } else { "text/plain" }),
                ],
                "",
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        if container {
            assert_eq!(json(response).await["id"], location);
        } else {
            assert_eq!(to_bytes(response.into_body(), 100).await.unwrap(), "outer");
        }
    }
    // A legitimate child starts with the same segment as the mount. It must survive one strip.
    let nested = format!("{root}alice/child");
    assert_eq!(
        server
            .call(
                "POST",
                &format!("{root}alice/"),
                &[
                    ("authorization", &auth),
                    ("content-type", "text/plain"),
                    ("slug", "child")
                ],
                "inner"
            )
            .await
            .status(),
        StatusCode::CREATED
    );
    let response = server
        .call("GET", &nested, &[("authorization", &auth)], "")
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(to_bytes(response.into_body(), 100).await.unwrap(), "inner");
    assert_eq!(
        server
            .call(
                "GET",
                &format!("{root}?page=0"),
                &[("authorization", &auth), ("accept", LWS_JSON)],
                ""
            )
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "the query must reach the listing handler"
    );

    let mut targets = Vec::new();
    if server.base == ORIGIN {
        targets.push(root.clone());
    } else {
        for query in ["", "?q", "?q=a%2Fb&view=private"] {
            let bare = format!("{}{query}", server.base);
            let response = server.call("GET", &bare, &[], "").await;
            assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT, "{bare}");
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
            let location = response.headers()[header::LOCATION].to_str().unwrap();
            assert_eq!(
                location,
                format!("{}{query}", root.strip_prefix(ORIGIN).unwrap()),
                "{bare}"
            );
            if query.is_empty() {
                targets.push(format!("{ORIGIN}{location}"));
            }
        }
    }
    targets.extend([
        subscriptions.to_owned(),
        format!("{root}a%2fb%20/"),
        format!("{root}a//b/"),
        format!("{root}/child"),
    ]);
    for target in targets {
        let response = server.call("GET", &target, &[], "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let challenge = response.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap();
        let metadata = challenge
            .split("resource_metadata=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let suffix = target.strip_prefix(ORIGIN).unwrap();
        let suffix = if suffix == "/" { "" } else { suffix };
        assert_eq!(
            metadata,
            format!("{ORIGIN}/.well-known/oauth-protected-resource{suffix}")
        );
        let protected = json(server.call("GET", metadata, &[], "").await).await;
        assert_eq!(protected["resource"], target);
        if target == root {
            exercise_issuer_discovery(server, &protected).await;
        }
    }
    let body = serde_json::json!({"@context": ["https://www.w3.org/ns/lws/v1"], "type": "WebhookSubscription", "topic": [format!("{root}alice/")], "inbox": "https://inbox.example/in"}).to_string();
    let response = server
        .call(
            "POST",
            subscriptions,
            &[("authorization", &auth), ("content-type", LWS_JSON)],
            &body,
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(
        server
            .call(
                "DELETE",
                created["subscription"].as_str().unwrap(),
                &[("authorization", &auth)],
                ""
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
}

async fn exercise_issuer_discovery(server: &Routing, protected: &Value) {
    let issuer = protected["authorization_servers"][0].as_str().unwrap();
    assert_eq!(issuer, server.base);
    let issuer_url = url::Url::parse(issuer).unwrap();
    let discover = |metadata_path| {
        let mut url = issuer_url.clone();
        url.set_path(&format!(
            "{metadata_path}{}",
            issuer_url.path().trim_end_matches('/')
        ));
        url
    };
    let url = discover(LWS_METADATA);
    let response = server.call("GET", url.as_str(), &[], "").await;
    assert_eq!(response.status(), StatusCode::OK, "{url}");
    let as_metadata = json(response).await;
    assert_eq!(as_metadata["issuer"], issuer);
    for alias in [
        discover(OAUTH_METADATA).to_string(),
        format!("{issuer}{LWS_METADATA}"),
        format!("{issuer}{OAUTH_METADATA}"),
    ] {
        let response = server.call("GET", &alias, &[], "").await;
        assert_eq!(response.status(), StatusCode::OK, "{alias}");
        assert_eq!(json(response).await, as_metadata, "{alias}");
    }
    let jwks = json(
        server
            .call("GET", as_metadata["jwks_uri"].as_str().unwrap(), &[], "")
            .await,
    )
    .await;
    assert!(!jwks["keys"].as_array().unwrap().is_empty());
    let response = server
        .call(
            "POST",
            as_metadata["token_endpoint"].as_str().unwrap(),
            &[("content-type", "application/x-www-form-urlencoded")],
            "grant_type=password",
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(error["error"], "unsupported_grant_type");
}

#[tokio::test]
async fn native_router_and_proxy_follow_advertised_urls_without_a_listener() {
    for base in [
        ORIGIN.to_owned(),
        format!("{ORIGIN}/"),
        format!("{ORIGIN}/alice"),
        format!("{ORIGIN}/alice/"),
        format!("{ORIGIN}/team/alice/"),
        format!("{ORIGIN}/team/ali%63e/"),
    ] {
        for native_mount in [true, false] {
            let mount = native_routing::prepare_lws_mount(&base, native_mount).unwrap();
            let mut cfg = LwsConfig::new(&base);
            cfg.owner = Some(OWNER.to_owned());
            let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
            let app = lws::router(store, cfg.clone()).await.unwrap();
            let app = with_overload_layers_and_cors(
                mount(app),
                OverloadConfig::new(8, None),
                cfg.cors.clone(),
            );
            let routing = Routing::new(app, &cfg, !native_mount).unwrap();
            exercise_advertised_urls(&routing).await;
        }
    }
}

#[tokio::test]
async fn path_mount_follows_layered_service_from_storage_description() {
    let mut cfg = LwsConfig::new(&format!("{ORIGIN}/alice/"));
    cfg.owner = Some(OWNER.to_owned());
    let path = "/.lws/extra";
    let endpoint = format!("{}{path}", cfg.base_url);
    let mut catalog = ServiceCatalog::default();
    catalog.service(ServiceEntry {
        fragment: "extra".into(),
        type_term: "urn:test:ExtraService".into(),
        endpoint: endpoint.clone(),
        extras: Default::default(),
    });
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let app = lws::router_with_catalog(store, cfg.clone(), catalog)
        .await
        .unwrap()
        .route(path, get(|| async { "extra service" }))
        .route_layer(from_fn(|request: Request, next: Next| async move {
            let mut response = next.run(request).await;
            response
                .headers_mut()
                .insert("x-test-telemetry", HeaderValue::from_static("extra"));
            response
        }));

    for native_mount in [false, true] {
        let app =
            native_routing::mount_lws_router(app.clone(), &cfg.base_url, native_mount).unwrap();
        let routing = Routing::new(app, &cfg, !native_mount).unwrap();
        let root = format!("{}/", routing.base);
        let response = routing.call("GET", &root, &[("accept", LWS_CID)], "").await;
        assert!(
            !response.headers().contains_key("x-test-telemetry"),
            "storage description reached service middleware (native mount: {native_mount})"
        );
        let description = json(response).await;
        let advertised = service_endpoint(&description, "urn:test:ExtraService");
        assert_eq!(advertised, endpoint);
        let response = routing.call("GET", advertised, &[], "").await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "native mount: {native_mount}"
        );
        assert_eq!(
            response.headers().get("x-test-telemetry"),
            Some(&HeaderValue::from_static("extra")),
            "native mount: {native_mount}"
        );
        assert_eq!(
            to_bytes(response.into_body(), 100).await.unwrap(),
            "extra service"
        );
    }
}

#[tokio::test]
async fn proxy_discovery_requires_distinct_routes_and_legacy_stripping_serves_the_resource() {
    for metadata in [LWS_METADATA, OAUTH_METADATA] {
        let prefix = format!("{metadata}/.well-known");
        let base = format!("{ORIGIN}{prefix}");
        let resource = format!("{ORIGIN}{metadata}{prefix}");
        let mount = native_routing::prepare_lws_mount(&base, false).unwrap();
        let mut cfg = LwsConfig::new(&base);
        cfg.owner = Some(OWNER.to_owned());
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        store
            .write(&resource, "stored resource".into(), "text/plain")
            .await
            .unwrap();
        let app = mount(lws::router(store, cfg.clone()).await.unwrap());

        let result = Routing::new(app.clone(), &cfg, true);
        assert!(
            matches!(result, Err(message) if message.contains("path is reserved at the origin"))
        );

        let legacy = prefix_stripping_proxy(&prefix, app);
        let routing = Routing::new(legacy, &cfg, false).unwrap();
        let auth = format!("Bearer {}", routing.token);
        let response = routing
            .call("GET", &resource, &[("authorization", &auth)], "")
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{resource}");
        assert_eq!(
            to_bytes(response.into_body(), 100).await.unwrap(),
            "stored resource"
        );
    }
}

#[tokio::test]
async fn native_mount_follows_public_urls_and_rejects_outside_paths() {
    for (base, mount) in [
        (ORIGIN.to_string(), "1"),
        (format!("{ORIGIN}/"), "true"),
        (format!("{ORIGIN}/alice"), "1"),
        (format!("{ORIGIN}/alice/"), "True"),
        (format!("{ORIGIN}/team/alice/"), "TRUE"),
    ] {
        let process = Server::start(&base, Some(mount), false).await;
        let server = &process.routing;
        exercise_advertised_urls(server).await;
        if server.base != ORIGIN {
            for path in [
                "/",
                "/child",
                "/alice-other/child",
                "/alicex",
                "/%61lice/child",
                "/.lws/subscriptions/",
                "/.well-known/lws-configuration",
                "/.well-known/oauth-protected-resource/elsewhere/",
            ] {
                assert_eq!(
                    server
                        .call(
                            "GET",
                            path,
                            &[("authorization", &format!("Bearer {}", server.token))],
                            ""
                        )
                        .await
                        .status(),
                    StatusCode::NOT_FOUND,
                    "outside mount: {base}{path}"
                );
            }
            let prefix = server.base.strip_prefix(ORIGIN).unwrap();
            for suffix in [
                "/.well-known/oauth-protected-resource",
                "/.well-known/oauth-protected-resource/alice/child",
                "/.well-known/oauth-protected-resource-other",
            ] {
                let response = server
                    .call("GET", &format!("{prefix}{suffix}"), &[], "")
                    .await;
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{prefix}{suffix}");
                assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
            }
        }
        for probe in ["/livez", "/readyz"] {
            assert_eq!(
                server.call("GET", probe, &[], "").await.status(),
                StatusCode::OK
            );
        }
    }
}

#[tokio::test]
async fn default_native_mapping_follows_urls_through_a_stripping_proxy() {
    for mount in [
        None,
        Some(""),
        Some("0"),
        Some("false"),
        Some("False"),
        Some("FALSE"),
    ] {
        for base in [
            ORIGIN.to_string(),
            format!("{ORIGIN}/"),
            format!("{ORIGIN}/alice"),
            format!("{ORIGIN}/alice/"),
        ] {
            let server = Server::start(&base, mount, true).await;
            exercise_advertised_urls(&server.routing).await;
            if server.routing.base != ORIGIN {
                // Bypass the proxy: default mode MUST NOT strip even a matching path prefix.
                let response = server
                    .client
                    .get(format!("{}/alice/child", server.endpoint))
                    .bearer_auth(&server.routing.token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(
                    response.text().await.unwrap(),
                    "inner",
                    "default native requests keep every path segment"
                );
            }
        }
    }
}

#[test]
fn native_mount_rejects_unrecognized_switch_values_at_boot() {
    for value in ["on", "yes", "tru", "tRuE"] {
        let output = Process::start(
            env!("CARGO_BIN_EXE_sparq-lws-core"),
            &[
                ("SOLID_SERVER_PROTOCOL", "lws"),
                ("SOLID_SERVER_LWS_MOUNT_BASE_PATH", value),
            ],
        )
        .finish();
        assert!(!output.status.success(), "accepted {value:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(
            message.contains("SOLID_SERVER_LWS_MOUNT_BASE_PATH"),
            "{message}"
        );
        assert!(message.contains(value), "{message}");
        assert!(message.contains("expected"), "{message}");
    }
}

#[test]
fn native_mount_rejects_unsupported_base_before_listening() {
    let directory = Directory::new();
    let key = directory.0.join("as-key.json");
    for (base, reason) in [
        ("https://storage.example/livez/", Some("reserved")),
        ("https://storage.example//", Some("single leading slash")),
        ("https://storage.example/.well-known", Some("reserved")),
        ("https://storage.example/.well-known/", Some("reserved")),
        ("https://storage.example/ali%ZZce", Some("percent encoding")),
        ("https://storage.example/alice%", Some("percent encoding")),
        ("https://storage.example/ali%63e/", None),
    ] {
        let output = Process::start(
            env!("CARGO_BIN_EXE_sparq-lws-core"),
            &[
                ("SOLID_SERVER_PROTOCOL", "lws"),
                ("SOLID_SERVER_BIND", "127.0.0.1:invalid"),
                ("SOLID_SERVER_BASE_URL", base),
                ("SOLID_SERVER_LWS_MOUNT_BASE_PATH", "1"),
                ("SOLID_SERVER_LWS_AS_KEY_FILE", key.to_str().unwrap()),
                (
                    "PSS_SPARQ_BACKEND",
                    if cfg!(feature = "embedded-sparq") {
                        "embedded"
                    } else {
                        "memory"
                    },
                ),
            ],
        )
        .finish();
        assert!(!output.status.success());
        let message = String::from_utf8(output.stderr).unwrap();
        if let Some(reason) = reason {
            assert!(
                message.contains("invalid LWS mount base URL"),
                "{base}: {message}"
            );
            assert!(message.contains(reason), "{base}: {message}");
            assert!(
                !key.exists(),
                "startup provisioned a signing key for {base}"
            );
        } else {
            assert!(message.contains("invalid port value"), "{base}: {message}");
            assert!(key.is_file(), "startup skipped provisioning for {base}");
        }
    }
}
