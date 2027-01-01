//! The suite as the server uses it: an ID Token, the documents of its subject and its provider,
//! and what each of them must say.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{header::CONTENT_TYPE, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Map, Value};
use sparq_lws_authn::jose::{b64url, now_secs, EcKey};
use sparq_lws_authn::{fetch, Exchange, Suite, Verified};
use sparq_lws_authn_openid::{OpenId, ID_TOKEN_TYPE};

const ISSUER: &str = "https://as.example";
const TOKEN_ENDPOINT: &str = "https://as.example/token";
const APP: &str = "https://app.example/";

type Files = Arc<Mutex<HashMap<String, (&'static str, String)>>>;

/// An OpenID Provider that also serves the identity documents of its users.
struct Provider {
    base: String,
    files: Files,
    key: EcKey,
}

async fn serve(State(files): State<Files>, Path(path): Path<String>) -> Response {
    match files.lock().unwrap().get(&path) {
        Some((kind, body)) => ([(CONTENT_TYPE, *kind)], body.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Provider {
    async fn new() -> Self {
        let files = Files::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/{*path}", axum::routing::get(serve))
            .with_state(files.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.ok() });
        let key = EcKey::generate("one");
        let provider = Self { base, files, key };
        provider.reset();
        provider
    }

    /// Two users, one for each suite, and the provider's own documents.
    fn reset(&self) {
        let base = &self.base;
        let service = json!({"type": "OpenIdProvider", "serviceEndpoint": base});
        self.json("bob", json!({"id": self.user("bob"), "service": service}));
        let link = "http://www.w3.org/ns/solid/terms#oidcIssuer";
        let profile = format!("<{base}/alice#me> <{link}> <{base}/> .");
        self.put("alice", "text/turtle", profile);
        let jwks = format!("{base}/jwks");
        self.discovery(json!({"issuer": base, "jwks_uri": jwks}));
        self.json("jwks", json!({"keys": [self.key.public_jwk()]}));
    }

    fn user(&self, name: &str) -> String {
        format!("{}/{name}", self.base)
    }

    fn put(&self, path: &str, kind: &'static str, body: String) {
        self.files.lock().unwrap().insert(path.into(), (kind, body));
    }

    fn json(&self, path: &str, body: Value) {
        self.put(path, "application/json", body.to_string());
    }

    fn discovery(&self, body: Value) {
        self.json(".well-known/openid-configuration", body);
    }

    /// What an ID Token of the LWS suite says.
    fn bob(&self) -> Value {
        let now = now_secs();
        json!({"iss": self.base, "sub": self.user("bob"), "aud": ISSUER, "azp": APP,
            "iat": now, "exp": now + 300})
    }

    /// What a Solid-OIDC ID Token says, bound to `client`.
    fn alice(&self, client: &EcKey) -> Value {
        let mut claims = self.bob();
        claims["sub"] = json!("alice");
        claims["webid"] = json!(self.user("alice#me"));
        claims["aud"] = json!(["solid", APP]);
        claims["cnf"] = json!({"jkt": client.thumbprint()});
        claims
    }

    fn token(&self, claims: &Value) -> String {
        self.key.sign_jws(Map::new(), claims)
    }
}

fn proof(client: &EcKey, id: &str) -> String {
    let header = json!({"typ": "dpop+jwt", "alg": "ES256", "jwk": client.public_jwk()});
    let claims = json!({"htm": "POST", "htu": TOKEN_ENDPOINT, "iat": now_secs(), "jti": id});
    let part = |v: Value| b64url(v.to_string().as_bytes());
    let input = format!("{}.{}", part(header), part(claims));
    format!("{input}.{}", b64url(&client.sign(input.as_bytes())))
}

async fn verify(suite: &OpenId, token: &str, dpop: Option<&str>) -> Result<Verified, String> {
    let policy = fetch::Policy {
        allow_insecure_fetch: true,
    };
    let http = fetch::fetch_client(&policy).unwrap();
    let exchange = Exchange {
        subject_token: token,
        subject_token_type: ID_TOKEN_TYPE,
        authorization_server: ISSUER,
        token_endpoint: TOKEN_ENDPOINT,
        dpop,
        now: now_secs(),
        fetch: policy,
        http: &http,
    };
    suite.verify(&exchange).await
}

#[test]
fn the_suite_says_what_it_takes() {
    let suite = OpenId::default();
    assert_eq!(suite.name(), "openid");
    assert_eq!(suite.token_types(), [ID_TOKEN_TYPE]);
    assert_eq!(suite.identifier_types(), ["https", "http"]);
}

#[tokio::test]
async fn an_agent_signs_in_by_either_suite() {
    let provider = Provider::new().await;
    let suite = OpenId::default();
    let bob = provider.bob();
    let verified = verify(&suite, &provider.token(&bob), None).await;
    let expected = |subject: &str| Verified {
        subject: provider.user(subject),
        client: APP.into(),
        expires: bob["exp"].as_i64().unwrap(),
    };
    assert_eq!(verified, Ok(expected("bob")));

    let client = EcKey::generate("client");
    let mut claims = provider.alice(&client);
    claims["exp"] = bob["exp"].clone();
    let token = provider.token(&claims);
    let first = proof(&client, "first");
    let verified = verify(&suite, &token, Some(&first)).await;
    assert_eq!(verified, Ok(expected("alice#me")));
    // The suite remembers the proofs between two exchanges.
    let again = verify(&suite, &token, Some(&first)).await;
    assert_eq!(again.unwrap_err(), "the DPoP proof was used before");
    let second = proof(&client, "second");
    assert!(verify(&suite, &token, Some(&second)).await.is_ok());
    let none = verify(&suite, &token, None).await;
    assert!(none.unwrap_err().contains("needs a DPoP proof"));
}

#[tokio::test]
async fn an_id_token_needs_each_of_its_claims() {
    let provider = Provider::new().await;
    let client = EcKey::generate("client");
    let (bob, alice) = (provider.bob(), provider.alice(&client));
    let identities = "the subject and issuer of an ID Token must be http(s) URLs";
    for (claims, name, value, reason) in [
        (&bob, "iss", Value::Null, "an ID Token needs iss and sub"),
        (&bob, "iss", json!(""), "an ID Token needs iss and sub"),
        (&bob, "sub", Value::Null, "an ID Token needs iss and sub"),
        (&bob, "sub", json!(""), "an ID Token needs iss and sub"),
        (&bob, "iss", json!("urn:op"), identities),
        (&bob, "iss", json!("https://"), identities),
        (&bob, "sub", json!("did:web:bob.example"), identities),
        (&bob, "azp", Value::Null, "names no azp"),
        (&bob, "azp", json!(""), "names no azp"),
        (&bob, "azp", json!("my app"), "azp is not a URI"),
        (&bob, "exp", json!(1), "the credential has expired"),
        (&bob, "aud", json!(APP), "aud does not include this"),
        (&alice, "webid", json!("alice"), "needs a webid that is"),
        (&alice, "webid", Value::Null, "needs a webid that is"),
        (&alice, "aud", json!("solid"), "aud must be an array"),
        (&alice, "aud", json!([APP]), "aud must be an array"),
        (&alice, "aud", json!(["solid"]), "aud must be an array"),
        (&alice, "cnf", json!({}), "must be bound to a key"),
    ] {
        let mut claims = claims.clone();
        claims[name] = value.clone();
        let refused = verify(&OpenId::default(), &provider.token(&claims), None).await;
        let refused = refused.unwrap_err();
        assert!(refused.contains(reason), "{name} {value}: {refused}");
    }
}

#[tokio::test]
async fn the_documents_name_each_other() {
    let provider = Provider::new().await;
    let token = provider.token(&provider.bob());
    let base = provider.base.as_str();
    let jwks = format!("{base}/jwks");
    let service = |edit: Value| {
        let mut service = json!({"type": "OpenIdProvider", "serviceEndpoint": base});
        let fields = service.as_object_mut().unwrap();
        fields.extend(edit.as_object().unwrap().clone());
        json!({"id": provider.user("bob"), "service": [service]})
    };
    let no_provider = "names no OpenID Provider";
    let not_the_issuer = "discovery document names another issuer";
    let discovery = ".well-known/openid-configuration";
    let solid = json!({"id": provider.user("bob"),
        "http://www.w3.org/ns/solid/terms#oidcIssuer": {"id": base}});
    for (path, body, reason) in [
        ("bob", service(json!({"type": "Other"})), no_provider),
        ("bob", service(json!({"type": ["Other", 1]})), no_provider),
        ("bob", service(json!({"type": null})), no_provider),
        ("bob", service(json!({"serviceEndpoint": APP})), no_provider),
        (
            "bob",
            service(json!({"serviceEndpoint": [APP]})),
            no_provider,
        ),
        ("bob", json!({"id": APP}), no_provider),
        ("bob", solid, "names a solid:oidcIssuer needs a webid"),
        (discovery, json!({"jwks_uri": jwks}), not_the_issuer),
        (
            discovery,
            json!({"issuer": format!("{base}/"), "jwks_uri": jwks}),
            not_the_issuer,
        ),
        (discovery, json!({"issuer": base}), "names no jwks_uri"),
        ("jwks", json!({"key": []}), "JWKS has no keys"),
        ("jwks", json!({"keys": []}), "publishes no key one"),
    ] {
        provider.json(path, body.clone());
        let refused = verify(&OpenId::default(), &token, None).await.unwrap_err();
        assert!(refused.contains(reason), "{path} {body}: {refused}");
        provider.reset();
    }
    for (path, reason) in [
        ("bob", no_provider),
        (discovery, "discovery document is not JSON"),
        ("jwks", "JWKS does not parse"),
    ] {
        provider.put(path, "application/json", "{".into());
        let refused = verify(&OpenId::default(), &token, None).await.unwrap_err();
        assert!(refused.contains(reason), "{path}: {refused}");
        provider.reset();
    }
    for good in [
        json!({"type": ["Other", "https://www.w3.org/ns/lws#OpenIdProvider"]}),
        json!({"serviceEndpoint": format!("{base}/")}),
        json!({"serviceEndpoint": [APP, 1, base]}),
    ] {
        provider.json("bob", service(good.clone()));
        let verified = verify(&OpenId::default(), &token, None).await;
        assert!(verified.is_ok(), "{good}: {verified:?}");
    }
}

/// The profile of a Solid user has to name the issuer with `solid:oidcIssuer`.
#[tokio::test]
async fn a_solid_profile_names_the_issuer_in_its_own_way() {
    let provider = Provider::new().await;
    let client = EcKey::generate("client");
    let token = provider.token(&provider.alice(&client));
    let service = json!({"type": "OpenIdProvider", "serviceEndpoint": provider.base});
    for (field, value, reason) in [
        ("service", service, "must name its solid:oidcIssuer"),
        ("name", json!("Alice"), "names no OpenID Provider"),
    ] {
        provider.json(
            "alice",
            json!({"id": provider.user("alice#me"), field: value}),
        );
        let proof = proof(&client, field);
        let refused = verify(&OpenId::default(), &token, Some(&proof)).await;
        let refused = refused.unwrap_err();
        assert!(refused.contains(reason), "{field}: {refused}");
    }
}

#[tokio::test]
async fn the_provider_publishes_the_key_that_signed() {
    let provider = Provider::new().await;
    let claims = provider.bob();
    let (key, other) = (&provider.key, EcKey::generate("one"));
    let publish = |keys: Vec<Value>| provider.json("jwks", json!({ "keys": keys }));
    let edited = |field: &str, value: Value| {
        let mut jwk = key.public_jwk();
        jwk[field] = value;
        jwk
    };
    // Without a `kid`, or when several keys share it, the first eight are tried.
    let unnamed = {
        let part = |v: &Value| b64url(v.to_string().as_bytes());
        let input = format!("{}.{}", part(&json!({"alg": "ES256"})), part(&claims));
        format!("{input}.{}", b64url(&key.sign(input.as_bytes())))
    };
    let named = provider.token(&claims);
    for token in [&named, &unnamed] {
        let mut keys = vec![other.public_jwk(); 7];
        keys.push(key.public_jwk());
        publish(keys.clone());
        assert!(verify(&OpenId::default(), token, None).await.is_ok());
        keys.insert(0, other.public_jwk());
        publish(keys);
        let refused = verify(&OpenId::default(), token, None).await;
        let unverified = "the ID Token's signature does not verify";
        assert_eq!(refused.unwrap_err(), unverified);
        for unfit in [edited("use", json!("enc")), edited("alg", json!("RS256"))] {
            publish(vec![unfit]);
            let refused = verify(&OpenId::default(), token, None).await;
            assert_eq!(refused.unwrap_err(), unverified);
        }
        let mut unmarked = key.public_jwk();
        unmarked.as_object_mut().unwrap().remove("use");
        publish(vec![unmarked]);
        assert!(verify(&OpenId::default(), token, None).await.is_ok());
    }
    publish(vec![edited("kid", json!("two"))]);
    let refused = verify(&OpenId::default(), &named, None).await;
    assert!(refused.unwrap_err().contains("publishes no key one"));
    assert!(verify(&OpenId::default(), &unnamed, None).await.is_ok());
    // A key can't stand for an algorithm that the suite doesn't take.
    publish(vec![key.public_jwk()]);
    let header = b64url(json!({"alg": "HS256", "kid": "one"}).to_string().as_bytes());
    let (_, rest) = named.split_once('.').unwrap();
    let refused = verify(&OpenId::default(), &format!("{header}.{rest}"), None).await;
    assert_eq!(refused.unwrap_err(), "unsupported ID Token alg HS256");
}
