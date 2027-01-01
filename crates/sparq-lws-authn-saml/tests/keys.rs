//! The keys of identity providers, in every form that a configuration may give them. The files in
//! `keys/` were made with OpenSSL for these tests; their private keys were not kept.

use p256::elliptic_curve::sec1::ToSec1Point;
use serde_json::{json, Value};
use sparq_lws_authn::jose::{b64url, EcKey};
use sparq_lws_authn_saml::TrustKey;

const RSA_CERTIFICATE: &str = include_str!("keys/rsa-certificate.pem");
const RSA_PUBLIC_KEY: &str = include_str!("keys/rsa-public-key.pem");
const RSA_PKCS1: &str = include_str!("keys/rsa-pkcs1.pem");
/// Of version 1, so without the field that says the version.
const P256_CERTIFICATE: &str = include_str!("keys/p256-certificate-v1.pem");
const P256_PUBLIC_KEY: &str = include_str!("keys/p256-public-key.pem");

fn rsa(config: &str) -> (Vec<u8>, Vec<u8>) {
    match TrustKey::parse(config).unwrap() {
        TrustKey::Rsa { n, e } => (n, e),
        other => panic!("{other:?}"),
    }
}

fn p256(config: &str) -> Vec<u8> {
    match TrustKey::parse(config).unwrap() {
        TrustKey::P256(key) => key.to_sec1_point(false).as_bytes().to_vec(),
        other => panic!("{other:?}"),
    }
}

fn refusal(config: &str) -> String {
    TrustKey::parse(config).unwrap_err()
}

#[test]
fn a_certificate_holds_the_same_key_as_the_other_forms() {
    let (n, e) = rsa(RSA_CERTIFICATE);
    assert_eq!((n.len(), e.as_slice()), (256, &[1, 0, 1][..]));
    let jwk = json!({"kty": "RSA", "n": b64url(&n), "e": b64url(&e)}).to_string();
    for other in [RSA_PUBLIC_KEY, RSA_PKCS1, &format!("\n {jwk}\n")] {
        assert_eq!(rsa(other), (n.clone(), e.clone()), "{other}");
    }
    assert_eq!(p256(P256_CERTIFICATE), p256(P256_PUBLIC_KEY));
    let key = EcKey::generate("k");
    let point = key.public_key().to_sec1_point(false);
    assert_eq!(p256(&key.public_jwk().to_string()), point.as_bytes());
    // Text around the first block, as certificate tools write it, is no part of the key.
    let explained = format!("Subject: idp\n{P256_CERTIFICATE}\n{RSA_CERTIFICATE}");
    assert_eq!(p256(&explained), p256(P256_PUBLIC_KEY));
}

#[test]
fn a_key_that_is_none_is_refused_with_its_reason() {
    let ec = EcKey::generate("k").public_jwk();
    let with = |field: &str, value: Value| {
        let mut jwk = ec.clone();
        jwk[field] = value;
        jwk.to_string()
    };
    for (config, reason) in [
        ("{", "not a JWK"),
        (r#"{"kty": "oct", "k": "AA"}"#, "unsupported JWK key type"),
        ("{}", "unsupported JWK key type"),
        (r#"{"kty": "RSA", "n": "AA"}"#, "an RSA JWK needs n and e"),
        (r#"{"kty": "RSA", "e": "AA"}"#, "an RSA JWK needs n and e"),
        (&with("crv", json!("P-384")), "not a P-256 JWK"),
        (&with("x", json!("AA")), "not a P-256 JWK"),
        ("", "not PEM"),
        ("-----BEGIN PUBLIC KEY-----", "not PEM"),
        (&RSA_PKCS1.replace("END", "FIN"), "not PEM"),
        (&P256_PUBLIC_KEY.replace("MFkw", "*Fkw"), "not PEM"),
        (
            &P256_PUBLIC_KEY.replace("PUBLIC", "EC PRIVATE"),
            "unsupported PEM EC PRIVATE KEY",
        ),
        (
            include_str!("keys/p384-public-key.pem"),
            "only P-256 EC keys are supported",
        ),
        (
            include_str!("keys/ed25519-public-key.pem"),
            "only RSA and P-256 keys are supported",
        ),
        (
            &RSA_PUBLIC_KEY.replace("PUBLIC KEY", "CERTIFICATE"),
            "not an X.509 certificate",
        ),
        (
            &RSA_PUBLIC_KEY.replace("PUBLIC KEY", "RSA PUBLIC KEY"),
            "not an RSA public key",
        ),
        (
            &RSA_PKCS1.replace("RSA PUBLIC KEY", "PUBLIC KEY"),
            "not a SubjectPublicKeyInfo",
        ),
    ] {
        assert_eq!(refusal(config), reason, "{config}");
    }
}

/// A key or certificate that ends early never reads past its end.
#[test]
fn every_truncated_key_is_refused() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    for pem in [
        RSA_CERTIFICATE,
        RSA_PUBLIC_KEY,
        RSA_PKCS1,
        P256_CERTIFICATE,
        P256_PUBLIC_KEY,
    ] {
        let mut lines: Vec<&str> = pem.lines().collect();
        let end = lines.pop().unwrap();
        let begin = lines.remove(0);
        let der = STANDARD.decode(lines.concat()).unwrap();
        for length in 0..der.len() {
            let cut = STANDARD.encode(&der[..length]);
            let cut = TrustKey::parse(&format!("{begin}\n{cut}\n{end}"));
            assert!(cut.is_err(), "{begin} {length}");
        }
    }
}

#[test]
fn rsa_keys_are_taken_up_to_the_limits_of_the_verifier() {
    let modulus = |bits: usize| {
        let mut n = vec![0x55; bits.div_ceil(8)];
        n[0] = 1 << ((bits - 1) % 8);
        n
    };
    let key = |n: &[u8], e: &[u8]| {
        let jwk = json!({"kty": "RSA", "n": b64url(n), "e": b64url(e)});
        TrustKey::parse(&jwk.to_string())
    };
    for (bits, taken) in [
        (2047, false),
        (2048, true),
        (2049, true),
        (8192, true),
        (8193, false),
    ] {
        let parsed = key(&modulus(bits), &[1, 0, 1]);
        assert_eq!(parsed.is_ok(), taken, "{bits} {parsed:?}");
        if !taken {
            let reason = format!("an RSA modulus of {bits} bits; 2048 to 8192 are supported");
            assert_eq!(parsed.unwrap_err(), reason);
        }
    }
    for (exponent, taken) in [
        (&[0, 0, 3][..], true),
        (&[1], false),
        (&[2], false),
        (&[1, 255, 255, 255, 255], true),
        (&[3, 255, 255, 255, 255], false),
    ] {
        assert_eq!(key(&modulus(2048), exponent).is_ok(), taken, "{exponent:?}");
    }
    let mut even = modulus(2048);
    even[255] = 0x54;
    assert_eq!(key(&even, &[3]).unwrap_err(), "an RSA modulus that is even");
}
