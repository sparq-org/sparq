//! The suite as the server uses it, and the keys and references it reads.

use p256::elliptic_curve::sec1::ToSec1Point;
use serde_json::{json, Value};
use sparq_lws_authn::jose::{b64url, now_secs, public_jwk_of, EcKey, Jws};
use sparq_lws_authn::{fetch, Exchange, Suite, Verified, SKEW_SECS};
use sparq_lws_authn_ssi::{
    cid_method_key, decode_multikey, did_key_kid_matches, did_key_public, MultikeyPublic, Ssi,
    JWT_TOKEN_TYPE, MAX_MULTIKEY_CHARS,
};

const ISSUER: &str = "https://as.example";

fn multikey(prefix: [u8; 2], key: &[u8]) -> String {
    let bytes = [&prefix, key].concat();
    format!("z{}", bs58::encode(bytes).into_string())
}

fn p256(key: &EcKey) -> String {
    let point = key.public_key().to_sec1_point(true);
    multikey([0x80, 0x24], point.as_bytes())
}

fn token(key: &EcKey, alg: &str, kid: &str, subject: &str) -> String {
    let now = now_secs();
    let header = json!({"alg": alg, "kid": kid}).to_string();
    let claims = json!({"sub": subject, "iss": subject, "client_id": subject,
        "aud": ISSUER, "iat": now, "exp": now + 300})
    .to_string();
    let input = format!(
        "{}.{}",
        b64url(header.as_bytes()),
        b64url(claims.as_bytes())
    );
    format!("{input}.{}", b64url(&key.sign(input.as_bytes())))
}

async fn verify(token: &str, later: i64) -> Result<Verified, String> {
    let policy = fetch::Policy::default();
    let http = fetch::fetch_client(&policy).unwrap();
    let exchange = Exchange {
        subject_token: token,
        subject_token_type: JWT_TOKEN_TYPE,
        authorization_server: ISSUER,
        token_endpoint: "https://as.example/token",
        dpop: None,
        now: now_secs() + later,
        fetch: policy,
        http: &http,
    };
    Ssi.verify(&exchange).await
}

#[test]
fn the_suite_says_what_it_takes() {
    assert_eq!(Ssi.name(), "ssi");
    assert_eq!(Ssi.token_types(), [JWT_TOKEN_TYPE]);
    assert_eq!(Ssi.identifier_types(), ["https", "http", "did:key"]);
}

#[tokio::test]
async fn a_subject_is_a_did_key_or_a_document_on_the_web() {
    let key = EcKey::generate("k");
    let multikey = p256(&key);
    let did = format!("did:key:{multikey}");
    let good = token(&key, "ES256", &multikey, &did);
    let verified = verify(&good, 0).await.unwrap();
    assert_eq!((&verified.subject, &verified.client), (&did, &did));
    let expired = verify(&good, 301 + SKEW_SECS).await.unwrap_err();
    assert_eq!(expired, "the credential has expired");
    // Any other subject is a document to fetch: only from the web, and never from this machine.
    for (kid, subject, reason) in [
        ("other", did.as_str(), "names no verification method"),
        ("k", "did:web:a.example", "needs an https subject"),
        (
            "",
            "https://127.0.0.1/id",
            "names its verification method in kid",
        ),
        ("k", "https://127.0.0.1/id", "non-public address"),
    ] {
        let refused = verify(&token(&key, "ES256", kid, subject), 0).await;
        let refused = refused.unwrap_err();
        assert!(refused.contains(reason), "{kid} {subject}: {refused}");
    }
}

#[test]
fn a_multikey_is_a_whole_key_of_its_kind() {
    let key = EcKey::generate("k");
    let point = key.public_key().to_sec1_point(true).as_bytes().to_vec();
    match decode_multikey(&multikey([0x80, 0x24], &point)).unwrap() {
        MultikeyPublic::P256(public) => assert_eq!(public, key.public_key()),
        other => panic!("{other:?}"),
    }
    let raw = [9; 32];
    match decode_multikey(&multikey([0xed, 0x01], &raw)).unwrap() {
        MultikeyPublic::Ed25519(public) => assert_eq!(public, raw),
        other => panic!("{other:?}"),
    }
    let neither = "the key is neither a compressed P-256 nor an Ed25519 multikey";
    let uncompressed = key.public_key().to_sec1_point(false);
    for (prefix, bytes) in [
        ([0xed, 0x01], &raw[1..]),
        ([0xed, 0x01], &[9; 33][..]),
        ([0xed, 0x02], &raw[..]),
        ([0xec, 0x01], &raw[..]),
        ([0x80, 0x24], &point[1..]),
        ([0x80, 0x24], &uncompressed.as_bytes()[..33]),
        ([0x81, 0x24], &point[..]),
        ([0x80, 0x25], &point[..]),
    ] {
        let refused = decode_multikey(&multikey(prefix, bytes));
        assert_eq!(refused.unwrap_err(), neither, "{prefix:?} {}", bytes.len());
    }
    let without_z = &multikey([0x80, 0x24], &point)[1..];
    assert!(decode_multikey(without_z).is_err());
    let ones = |n: usize| decode_multikey(&format!("z{}", "1".repeat(n))).unwrap_err();
    assert_eq!(
        ones(MAX_MULTIKEY_CHARS + 1),
        "the multikey is longer than any supported key"
    );
    assert_eq!(
        ones(MAX_MULTIKEY_CHARS),
        "not valid base58btc, or longer than any supported key"
    );
}

#[test]
fn a_did_key_has_nothing_after_its_key() {
    let multikey = p256(&EcKey::generate("k"));
    let did = format!("did:key:{multikey}");
    assert!(did_key_public(&did).is_ok());
    for more in ["#k", "?k", "/k", ":k"] {
        assert_eq!(
            did_key_public(&format!("{did}{more}")).unwrap_err(),
            "a did:key subject carries no path, query or fragment"
        );
    }
    let hash = format!("#{multikey}");
    for kid in [&multikey, &hash, &format!("{did}{hash}")] {
        assert!(did_key_kid_matches(&did, Some(kid)), "{kid}");
        assert!(!did_key_kid_matches(&multikey, Some(kid)), "{kid}");
    }
    for kid in [&did, &format!("#{hash}"), &format!("{did}#"), ""] {
        assert!(!did_key_kid_matches(&did, Some(kid)), "{kid}");
    }
}

#[test]
fn a_key_verifies_only_its_own_algorithm_and_signature() {
    let (key, other) = (EcKey::generate("k"), EcKey::generate("k"));
    let ec = decode_multikey(&p256(&key)).unwrap();
    let ed = decode_multikey(&multikey([0xed, 0x01], &[9; 32])).unwrap();
    let signed = |key: &EcKey, alg: &str| Jws::parse(&token(key, alg, "k", "a")).unwrap();
    assert_eq!(ec.verify(&signed(&key, "ES256")), Ok(()));
    let wrong = Err("the signature does not verify".to_owned());
    assert_eq!(ec.verify(&signed(&other, "ES256")), wrong);
    for alg in ["EdDSA", "Ed25519"] {
        assert_eq!(ed.verify(&signed(&key, alg)), wrong);
        assert_eq!(
            ec.verify(&signed(&key, alg)),
            Err(format!("a P-256 key signs ES256, not {alg}"))
        );
    }
    assert_eq!(
        ed.verify(&signed(&key, "ES256")),
        Err("an Ed25519 key signs EdDSA, not ES256".to_owned())
    );
}

/// What a document has to say of the method that `kid` names.
#[test]
fn a_method_belongs_to_its_subject_and_is_in_force() {
    const SUBJECT: &str = "https://alice.example/id";
    let key = EcKey::generate("k");
    let jws = Jws::parse(&token(&key, "ES256", "k", SUBJECT)).unwrap();
    let method = |edit: Value| {
        let mut method = json!({"id": "#k", "controller": SUBJECT,
            "publicKeyJwk": public_jwk_of(&key.public_key())});
        let fields = method.as_object_mut().unwrap();
        fields.extend(edit.as_object().unwrap().clone());
        fields.retain(|_, value| *value != json!("drop"));
        method
    };
    let find = |doc: Value| cid_method_key(&doc, SUBJECT, "k", 1_000_000_000);
    // One method or reference may stand without a list around it.
    for doc in [
        json!({"id": SUBJECT, "authentication": method(json!({}))}),
        json!({"id": SUBJECT, "authentication": "#k", "verificationMethod": method(json!({}))}),
        json!({"id": SUBJECT, "authentication": [3, "#x", format!("{SUBJECT}#k")],
            "verificationMethod": [method(json!({"id": "#x"})), method(json!({}))]}),
    ] {
        assert_eq!(find(doc).unwrap().verify(&jws), Ok(()));
    }
    // 1,000,000,000 is 2001-09-09T01:46:40Z.
    let embedded = |edit: Value| find(json!({"id": SUBJECT, "authentication": [method(edit)]}));
    let multikey = json!({"publicKeyJwk": "drop", "publicKeyMultibase": p256(&key)});
    for good in [
        multikey,
        json!({"controller": SUBJECT}),
        json!({"revoked": null, "expires": null}),
        json!({"revoked": "2001-09-09T01:46:41Z"}),
        json!({"expires": "2001-09-09T01:46:41Z"}),
    ] {
        let found = embedded(good.clone()).unwrap();
        assert_eq!(found.verify(&jws), Ok(()), "{good}");
    }
    for (bad, reason) in [
        (json!({"id": "#other"}), "names no authentication method"),
        (
            json!({"controller": "drop"}),
            "controlled by another identifier",
        ),
        (json!({"revoked": "2001-09-09T01:46:40Z"}), "#k was revoked"),
        (json!({"expires": "2001-09-09T01:46:40Z"}), "#k has expired"),
        (json!({"expires": "soon"}), "unreadable expires time"),
        (json!({"expires": 5}), "unreadable expires time"),
        (
            json!({"publicKeyJwk": key.private_jwk()}),
            "publishes a private key",
        ),
        (json!({"publicKeyJwk": "x"}), "carries no usable public key"),
        (
            json!({"publicKeyJwk": "drop"}),
            "carries no usable public key",
        ),
    ] {
        let refused = embedded(bad.clone()).unwrap_err();
        assert!(refused.contains(reason), "{bad}: {refused}");
    }
    let other = public_jwk_of(&EcKey::generate("k").public_key());
    let wrong_key = embedded(json!({"publicKeyJwk": other})).unwrap();
    assert!(wrong_key.verify(&jws).is_err());
}
