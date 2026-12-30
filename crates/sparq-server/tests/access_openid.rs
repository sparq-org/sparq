//! Tokens of an OpenID provider against the access rules (`--access`), with a provider on the
//! loopback interface.
#![cfg(feature = "access-openid")]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_lws_authn::jose::{now_secs, EcKey};
use sparq_server::access::AccessRules;
use sparq_server::{router, AppState, ServerConfig};

const DATA: &str = r#"
<http://ex/a> <http://ex/p> "open" <http://ex/open> .
<http://ex/a> <http://ex/p> "secret" <http://ex/secret> .
"#;

async fn listen(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// A provider whose keys can change.
struct Provider {
    issuer: String,
    keys: Arc<Mutex<Vec<Value>>>,
    /// How often its key set was fetched.
    fetches: Arc<AtomicUsize>,
}

impl Provider {
    async fn start(keys: &[&EcKey]) -> Self {
        Self::naming(keys, None).await
    }

    /// `named` replaces the issuer in the discovery document.
    async fn naming(keys: &[&EcKey], named: Option<&str>) -> Self {
        let keys: Vec<Value> = keys.iter().map(|k| k.public_jwk()).collect();
        let keys = Arc::new(Mutex::new(keys));
        let fetches = Arc::new(AtomicUsize::new(0));
        let discovery = Arc::new(Mutex::new(Value::Null));
        let (served, counted, found) = (keys.clone(), fetches.clone(), discovery.clone());
        let issuer = listen(
            Router::new()
                .route(
                    "/.well-known/openid-configuration",
                    get(move || async move { Json(found.lock().unwrap().clone()) }),
                )
                .route(
                    "/jwks",
                    get(move || async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"keys": served.lock().unwrap().clone()}))
                    }),
                ),
        )
        .await;
        *discovery.lock().unwrap() = json!({
            "issuer": named.unwrap_or(&issuer),
            "jwks_uri": format!("{issuer}/jwks"),
        });
        Self {
            issuer,
            keys,
            fetches,
        }
    }

    fn claims(&self) -> Value {
        let now = now_secs();
        json!({
            "iss": self.issuer, "aud": "sparq", "sub": "user-1", "iat": now, "exp": now + 300,
            "groups": ["staff", "editors"],
        })
    }

    fn rules(&self) -> Value {
        json!({
            "roles": [
                {"name": "reader", "may": "read"},
                {"name": "sees-open", "may": "read", "graphs": ["http://ex/open"]},
                {"name": "writer", "may": "write"},
            ],
            "openid": [{
                "issuer": self.issuer, "audience": "sparq", "insecure_fetch": true,
                "claim": "groups",
                "grant": [
                    {"roles": ["sees-open"]},
                    {"value": "staff", "roles": ["reader"]},
                    {"value": "editors", "roles": ["writer"]},
                ],
            }],
        })
    }
}

fn sign(key: &EcKey, header: Value, claims: &Value) -> String {
    key.sign_jws(header.as_object().unwrap().clone(), claims)
}

fn load(rules: &Value, dir: &Path) -> Result<AccessRules, String> {
    let file = dir.join("access.json");
    std::fs::write(&file, rules.to_string()).unwrap();
    AccessRules::load(&file)
}

struct Server {
    base: String,
    http: reqwest::Client,
}

impl Server {
    async fn start(rules: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            access: Some(Arc::new(load(rules, dir.path()).unwrap())),
            ..ServerConfig::default()
        };
        let graph = Graph::load_dataset(DATA, "nquads").unwrap();
        let base = listen(router(AppState::with_config(graph, config))).await;
        Self {
            base,
            http: reqwest::Client::new(),
        }
    }

    /// The status of a query with this token, and the number of rows it sees.
    async fn query(&self, token: &str) -> (u16, usize) {
        let query = [("query", "SELECT * { GRAPH ?g { ?s ?p ?o } }")];
        let request = self.http.get(format!("{}/sparql", self.base)).query(&query);
        let request = request.header("accept", "text/csv").bearer_auth(token);
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let rows = response.text().await.unwrap().lines().count();
        (status, if status == 200 { rows - 1 } else { 0 })
    }

    async fn update(&self, token: &str) -> u16 {
        let request = self
            .http
            .post(format!("{}/sparql", self.base))
            .bearer_auth(token);
        let request = request.header("content-type", "application/sparql-update");
        let request = request.body("INSERT DATA { <http://ex/n> <http://ex/p> 1 }");
        request.send().await.unwrap().status().as_u16()
    }
}

#[tokio::test]
async fn the_claim_decides_the_roles() {
    let key = EcKey::generate("one");
    let provider = Provider::start(&[&key]).await;
    // The claim's name or path, its value, and what the token may then see and do.
    let cases = [
        (
            json!("groups"),
            json!({"groups": ["staff", "editors"]}),
            2,
            204,
        ),
        (json!("groups"), json!({"groups": ["staff"]}), 2, 403),
        (
            json!("groups"),
            json!({"groups": ["Staff", 7, null]}),
            1,
            403,
        ),
        (json!("groups"), json!({"groups": "other editors"}), 2, 204),
        (json!("groups"), json!({"groups": {"staff": true}}), 1, 403),
        (json!("groups"), json!({}), 1, 403),
        (
            json!(["realm", "roles"]),
            json!({"realm": {"roles": ["staff"]}}),
            2,
            403,
        ),
        (
            json!(["realm", "roles"]),
            json!({"realm": ["staff"]}),
            1,
            403,
        ),
        (
            json!(["realm", "roles"]),
            json!({"realm.roles": ["staff"]}),
            1,
            403,
        ),
    ];
    for (claim, groups, rows, update) in cases {
        let mut rules = provider.rules();
        rules["openid"][0]["claim"] = claim;
        let server = Server::start(&rules).await;
        let mut claims = provider.claims();
        claims.as_object_mut().unwrap().remove("groups");
        claims
            .as_object_mut()
            .unwrap()
            .extend(groups.as_object().unwrap().clone());
        let token = sign(&key, json!({}), &claims);
        assert_eq!(server.query(&token).await, (200, rows), "{groups}");
        assert_eq!(server.update(&token).await, update, "{groups}");
    }
    // Without a role of its own, a token still has the ones of everyone.
    let token = sign(&key, json!({}), &provider.claims());
    let mut rules = provider.rules();
    rules["openid"][0]["grant"] = json!([]);
    assert_eq!(Server::start(&rules).await.query(&token).await.0, 403);
    rules["everyone"] = json!(["sees-open"]);
    assert_eq!(Server::start(&rules).await.query(&token).await, (200, 1));
}

#[tokio::test]
async fn a_token_must_be_valid_and_meant_for_this_server() {
    let (key, other) = (EcKey::generate("one"), EcKey::generate("one"));
    let provider = Provider::start(&[&key]).await;
    let server = Server::start(&provider.rules()).await;
    let now = now_secs();

    let good = sign(&key, json!({}), &provider.claims());
    assert_eq!(server.query(&good).await, (200, 2));
    let mut several = provider.claims();
    several["aud"] = json!(["another", "sparq"]);
    assert_eq!(server.query(&sign(&key, json!({}), &several)).await.0, 200);
    for typ in ["JWT", "at+jwt", "application/at+JWT"] {
        let token = sign(&key, json!({"typ": typ}), &provider.claims());
        assert_eq!(server.query(&token).await.0, 200, "{typ}");
    }

    let claims = [
        ("iss", json!("https://other.example")),
        ("iss", json!(format!("{}/", provider.issuer))),
        ("aud", json!("another")),
        ("aud", Value::Null),
        ("sub", json!("")),
        ("sub", Value::Null),
        ("exp", json!(now - 3600)),
        ("exp", Value::Null),
        ("exp", json!("tomorrow")),
        ("iat", json!(now + 3600)),
        ("iat", Value::Null),
        ("nbf", json!(now + 3600)),
        // Bound to a key, whose proof the server doesn't check.
        ("cnf", json!({"jkt": "x"})),
    ];
    for (name, value) in claims {
        let mut changed = provider.claims();
        if value.is_null() {
            changed.as_object_mut().unwrap().remove(name);
        } else {
            changed[name] = value.clone();
        }
        let token = sign(&key, json!({}), &changed);
        assert_eq!(server.query(&token).await.0, 401, "{name} = {value}");
    }
    for header in [
        json!({"typ": "logout+jwt"}),
        json!({"crit": ["exp"], "exp": now}),
    ] {
        let token = sign(&key, header.clone(), &provider.claims());
        assert_eq!(server.query(&token).await.0, 401, "{header}");
    }
    let parts: Vec<&str> = good.split('.').collect();
    let mut admin = provider.claims();
    admin["sub"] = json!("user-2");
    let forged = sign(&other, json!({}), &admin);
    let renamed = sign(&key.clone().with_kid("unknown"), json!({}), &admin);
    let swapped = format!(
        "{}.{}.{}",
        parts[0],
        forged.split('.').nth(1).unwrap(),
        parts[2]
    );
    let none = sparq_lws_authn::jose::b64url(br#"{"alg":"none"}"#);
    for token in [
        forged,
        renamed,
        swapped,
        format!("{none}.{}.", parts[1]),
        format!("{}.{}", parts[0], parts[1]),
        "x.y.z".to_string(),
    ] {
        assert_eq!(server.query(&token).await.0, 401, "{token}");
    }
}

/// New keys are found when a token names one, but strange tokens cause no more than one fetch.
#[tokio::test]
async fn the_keys_are_fetched_rarely() {
    let (old, new) = (EcKey::generate("old"), EcKey::generate("new"));
    let provider = Provider::start(&[&old]).await;
    let server = Server::start(&provider.rules()).await;
    let token = |key: &EcKey| sign(key, json!({}), &provider.claims());
    assert_eq!(provider.fetches.load(Ordering::SeqCst), 0);
    for _ in 0..3 {
        assert_eq!(server.query(&token(&old)).await.0, 200);
    }
    assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
    provider.keys.lock().unwrap().push(new.public_jwk());
    for _ in 0..3 {
        assert_eq!(server.query(&token(&new)).await.0, 401);
    }
    assert_eq!(server.query(&token(&old)).await.0, 200);
    assert_eq!(provider.fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn without_the_providers_keys_the_answer_is_try_again() {
    let key = EcKey::generate("one");
    let provider = Provider::naming(&[&key], Some("https://other.example")).await;
    let mut rules = provider.rules();
    rules["everyone"] = json!(["sees-open"]);
    let server = Server::start(&rules).await;
    let token = sign(&key, json!({}), &provider.claims());
    assert_eq!(server.query(&token).await.0, 503);
    assert_eq!(server.query(&token).await.0, 503);
    assert_eq!(provider.fetches.load(Ordering::SeqCst), 0);
    // Everybody else is served.
    let open = server
        .http
        .get(format!("{}/sparql?query=ASK%7B%7D", server.base));
    assert_eq!(open.send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn keys_can_come_from_a_file() {
    let key = EcKey::generate("one");
    let dir = tempfile::tempdir().unwrap();
    let jwks = json!({"keys": [key.public_jwk()]});
    std::fs::write(dir.path().join("keys.json"), jwks.to_string()).unwrap();
    let mut rules = json!({
        "roles": [{"name": "reader", "may": "read"}],
        "openid": [{
            "issuer": "https://login.internal", "audience": "sparq", "jwks_file": "keys.json",
            "grant": [{"roles": ["reader"]}],
        }],
    });
    let config = ServerConfig {
        access: Some(Arc::new(load(&rules, dir.path()).unwrap())),
        ..ServerConfig::default()
    };
    let graph = Graph::load_dataset(DATA, "nquads").unwrap();
    let base = listen(router(AppState::with_config(graph, config))).await;
    let server = Server {
        base,
        http: reqwest::Client::new(),
    };
    let now = now_secs();
    let claims = json!({
        "iss": "https://login.internal", "aud": "sparq", "sub": "x", "iat": now, "exp": now + 60,
    });
    assert_eq!(
        server.query(&sign(&key, json!({}), &claims)).await,
        (200, 2)
    );
    let stranger = EcKey::generate("one");
    assert_eq!(
        server.query(&sign(&stranger, json!({}), &claims)).await.0,
        401
    );

    rules["openid"][0]["jwks_file"] = json!("missing.json");
    let error = load(&rules, dir.path()).unwrap_err();
    assert!(error.contains("missing.json"), "{error}");
}

#[tokio::test]
async fn a_mistake_in_a_provider_is_an_error() {
    type Edit = fn(&mut Value);
    let provider = Provider::start(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, Edit); 6] = [
        ("only https", |p| p["insecure_fetch"] = json!(false)),
        ("audience is empty", |p| p["audience"] = json!("")),
        ("missing field", |p| p["grant"] = json!([{"value": "x"}])),
        ("unknown field", |p| p["algorithm"] = json!("HS256")),
        ("no role is called", |p| {
            p["grant"][0]["roles"] = json!(["guest"])
        }),
        ("needs the claim", |p| {
            p.as_object_mut().unwrap().remove("claim");
        }),
    ];
    assert!(load(&provider.rules(), dir.path()).is_ok());
    for (message, edit) in cases {
        let mut rules = provider.rules();
        edit(&mut rules["openid"][0]);
        let error = load(&rules, dir.path()).unwrap_err();
        assert!(error.contains(message), "{message}: {error}");
    }
}
