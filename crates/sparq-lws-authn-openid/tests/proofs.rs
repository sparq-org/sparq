//! Proofs of possession on the token request (RFC 9449 section 4.3).

use serde_json::{json, Map, Value};
use sparq_lws_authn::jose::EcKey;
use sparq_lws_authn_openid::{check_dpop, DpopReplay, ProofOwner, DPOP_WINDOW_SECS};

const NOW: i64 = 1_800_000_000;
const TOKEN_ENDPOINT: &str = "https://as.example/token";
const OWNER: ProofOwner<'static> = ProofOwner {
    issuer: "https://op.example",
    subject: "https://alice.example/#me",
    trusted: false,
};

struct Client {
    key: EcKey,
    replay: DpopReplay,
}

impl Client {
    fn new() -> Self {
        Self {
            key: EcKey::generate("client"),
            replay: DpopReplay::default(),
        }
    }

    /// A good proof, with `edit` applied to its header and claims.
    fn proof(&self, edit: impl FnOnce(&mut Map<String, Value>, &mut Value)) -> String {
        let mut header = Map::new();
        header.insert("typ".into(), json!("dpop+jwt"));
        header.insert("jwk".into(), self.key.public_jwk());
        let mut claims =
            json!({"htm": "POST", "htu": TOKEN_ENDPOINT, "iat": NOW, "jti": "a proof"});
        edit(&mut header, &mut claims);
        self.key.sign_jws(header, &claims)
    }

    fn with(&self, name: &str, value: Value) -> String {
        self.proof(|_, claims| claims[name] = value)
    }

    fn check_at(&self, proof: &str, now: i64) -> Result<(), String> {
        let key = self.key.thumbprint();
        check_dpop(Some(proof), TOKEN_ENDPOINT, &key, now, &self.replay, &OWNER)
    }
}

#[test]
fn a_proof_is_fresh_for_a_minute_and_good_for_one_request() {
    assert_eq!(DPOP_WINDOW_SECS, 60);
    let client = Client::new();
    for (iat, fresh) in [
        (json!(NOW - 60), true),
        (json!(NOW + 60), true),
        (json!(NOW as f64 - 59.5), true),
        (json!(NOW - 61), false),
        (json!(NOW + 61), false),
        (json!(NOW as f64 + 60.5), false),
    ] {
        let proof = client.proof(|_, claims| {
            claims["jti"] = json!(iat.to_string());
            claims["iat"] = iat.clone();
        });
        let answer = client.check_at(&proof, NOW);
        let expected = Err("the DPoP proof is not fresh".to_owned());
        assert_eq!(answer, if fresh { Ok(()) } else { expected }, "{iat}");
    }
    // One from a clock that is ahead stays fresh for two minutes, and is remembered as long.
    let early = client.with("iat", json!(NOW + 60));
    assert_eq!(client.check_at(&early, NOW), Ok(()));
    for later in [NOW, NOW + 1, NOW + 61, NOW + 120] {
        let refused = client.check_at(&early, later).unwrap_err();
        assert_eq!(refused, "the DPoP proof was used before", "{later}");
    }
    let refused = client.check_at(&early, NOW + 121).unwrap_err();
    assert_eq!(refused, "the DPoP proof is not fresh");
}

#[test]
fn a_proof_is_for_this_request_and_by_this_key() {
    let client = Client::new();
    for good in [
        client.with("htu", json!("https://AS.example:443/token?a=b#c")),
        client.with("jti", json!("x".repeat(256))),
    ] {
        assert_eq!(client.check_at(&good, NOW), Ok(()));
    }
    for (name, value, reason) in [
        ("htm", json!("GET"), "htm is not POST"),
        ("htm", Value::Null, "htm is not POST"),
        (
            "htu",
            json!("https://as.example/"),
            "htu is not the token endpoint",
        ),
        (
            "htu",
            json!("http://as.example/token"),
            "htu is not the token endpoint",
        ),
        ("htu", json!("/token"), "htu is not the token endpoint"),
        ("htu", Value::Null, "htu is not the token endpoint"),
        ("iat", Value::Null, "iat is not a time"),
        ("jti", Value::Null, "has no jti"),
        ("jti", json!(""), "has no jti"),
        ("jti", json!("x".repeat(257)), "has no jti"),
    ] {
        let refused = client.check_at(&client.with(name, value.clone()), NOW);
        let refused = refused.unwrap_err();
        assert!(refused.contains(reason), "{name} {value}: {refused}");
    }
    let undated = client.proof(|_, claims| {
        claims.as_object_mut().unwrap().remove("iat");
    });
    let refused = client.check_at(&undated, NOW).unwrap_err();
    assert_eq!(refused, "the DPoP proof has no iat");
    let other = EcKey::generate("other");
    for (name, value, reason) in [
        ("typ", json!("JWT"), "typ is not dpop+jwt"),
        ("jwk", json!("key"), "carries no jwk"),
        ("jwk", other.public_jwk(), "signature does not verify"),
    ] {
        let proof = client.proof(|header, _| {
            header.insert(name.into(), value.clone());
        });
        let refused = client.check_at(&proof, NOW).unwrap_err();
        assert!(refused.contains(reason), "{name} {value}: {refused}");
    }
    for secret in ["d", "p", "q", "dp", "dq", "qi", "k"] {
        let proof = client.proof(|header, _| header["jwk"][secret] = json!("AA"));
        let refused = client.check_at(&proof, NOW).unwrap_err();
        assert_eq!(refused, "the DPoP proof's jwk is not a public key");
    }
    let replay = DpopReplay::default();
    let check = |proof: Option<&str>, key: &str| {
        check_dpop(proof, TOKEN_ENDPOINT, key, NOW, &replay, &OWNER).unwrap_err()
    };
    let good = client.proof(|_, _| {});
    assert!(check(Some(&good), &other.thumbprint()).contains("not signed by the key"));
    assert!(check(Some("a.b"), &client.key.thumbprint()).contains("is not a JWT"));
    assert!(check(None, &client.key.thumbprint()).contains("needs a DPoP proof"));
}
