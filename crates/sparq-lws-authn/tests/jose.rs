//! Keys, thumbprints and signatures, against the examples of the RFCs where they have one.

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Map, Value};
use sparq_lws_authn::jose::{
    b64, b64url, b64url_decode, key_thumbprint, now_secs, random_bytes, random_id, thumbprint,
    EcKey, Jws, VerifyKey, MAX_TIME,
};

/// RFC 7515 appendix A.2: an RSA key, and a token signed with it.
fn rsa() -> (Value, String) {
    let jwk = json!({
        "kty": "RSA",
        "n": concat!(
            "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp-Vaw-4qPCJrcS2mJPMEz",
            "P1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOWvG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf6",
            "3kpaSHSXndS5z5rexMdbBYUsLA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5Zw",
            "Kh9kG4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2PAcDTW9gb54h4FRW",
            "yuXpoQ"
        ),
        "e": "AQAB",
    });
    let token = concat!(
        "eyJhbGciOiJSUzI1NiJ9.",
        "eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0",
        "cnVlfQ.",
        "cC4hiUPoj9Eetdgtv3hF80EGrhuB__dzERat0XF9g2VtQgr9PJbu3XOiZj5RZmh7AAuHIm4Bh-0Qc_lF5YKt_O8W",
        "2Fp5jujGbds9uJdbF9CUAr7t1dnZcAcQjbKBYNX4BAynRFdiuB--f_nZLgrnbyTyWzO75vRK5h6xBArLIARNPvkS",
        "jtQBMHlb1L07Qe7K0GarZRmB_eSN9383LcOLn6_dO--xi12jzDwusC-eOkHWEsqtFZESc6BfI7noOPqvhJ1phCnv",
        "Wh6IeYI2w9QOYEUipUTI8np6LbgGY9Fs98rqVt5AXLIhWkWywlVmtVrBp0igcN_IoypGlUPQGe77Rw"
    );
    (jwk, token.to_owned())
}

/// `field` of `jwk` with `bytes` in front, in base64url.
fn led_by(jwk: &Value, field: &str, bytes: &[u8]) -> Value {
    let mut led = jwk.clone();
    let value = b64url_decode(jwk[field].as_str().unwrap()).unwrap();
    led[field] = json!(b64url(&[bytes, &value].concat()));
    led
}

fn with(jwk: &Value, field: &str, value: Value) -> Value {
    let mut changed = jwk.clone();
    changed[field] = value;
    changed
}

/// `token` with the last bit of its signature changed.
fn tampered(token: &str) -> String {
    let (input, signature) = token.rsplit_once('.').unwrap();
    let mut signature = b64url_decode(signature).unwrap();
    *signature.last_mut().unwrap() ^= 1;
    format!("{input}.{}", b64url(&signature))
}

#[test]
fn an_rsa_signature_needs_its_key_and_algorithm() {
    let (jwk, token) = rsa();
    let jws = Jws::parse(&token).unwrap();
    assert_eq!(jws.claim_str("iss"), Some("joe"));
    assert!(jws.verify_jwk(&jwk));
    assert!(jws.verify_jwk(&with(&jwk, "alg", json!("RS256"))));
    for wrong in [
        with(&jwk, "alg", json!("PS256")),
        with(&jwk, "e", json!("Aw")),
        with(&jwk, "n", json!("***")),
        with(&jwk, "e", Value::Null),
        with(&jwk, "kty", json!("EC")),
        with(&jwk, "kty", Value::Null),
        EcKey::generate("k").public_jwk(),
    ] {
        assert!(!jws.verify_jwk(&wrong), "{wrong}");
    }
    assert!(!Jws::parse(&tampered(&token)).unwrap().verify_jwk(&jwk));
}

#[test]
fn an_ed25519_signature_needs_its_key_and_algorithm() {
    let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let key = pair.public_key().as_ref();
    let jwk = json!({"kty": "OKP", "crv": "Ed25519", "x": b64url(key)});
    let token = |alg: &str| {
        let header = b64url(json!({"alg": alg}).to_string().as_bytes());
        let input = format!("{header}.{}", b64url(br#"{"sub":"a"}"#));
        let signature = b64url(pair.sign(input.as_bytes()).as_ref());
        format!("{input}.{signature}")
    };
    for alg in ["EdDSA", "Ed25519"] {
        let jws = Jws::parse(&token(alg)).unwrap();
        assert!(jws.verify_ed25519(key) && jws.verify_jwk(&jwk), "{alg}");
        for wrong in [
            with(&jwk, "crv", json!("X25519")),
            with(&jwk, "crv", Value::Null),
            with(&jwk, "x", json!(b64url(&key[1..]))),
            with(&jwk, "x", json!(b64url(&[7; 32]))),
            with(&jwk, "x", Value::Null),
            with(&jwk, "kty", json!("EC")),
            with(&jwk, "alg", json!("ES256")),
        ] {
            assert!(!jws.verify_jwk(&wrong), "{alg} {wrong}");
        }
        assert!(!jws.verify_ed25519(&[key, &[0]].concat()));
        let tampered = Jws::parse(&tampered(&token(alg))).unwrap();
        assert!(!tampered.verify_ed25519(key));
    }
    // The signature is right, but the token names another algorithm.
    for alg in ["ES256", "RS256", "none", "eddsa"] {
        let jws = Jws::parse(&token(alg)).unwrap();
        assert!(!jws.verify_ed25519(key) && !jws.verify_jwk(&jwk), "{alg}");
    }
}

#[test]
fn an_es256_signature_needs_its_algorithm() {
    let key = EcKey::generate("k");
    for (alg, verifies) in [("ES256", true), ("ES384", false), ("HS256", false)] {
        let header = b64url(json!({"alg": alg}).to_string().as_bytes());
        let input = format!("{header}.{}", b64url(b"{}"));
        let token = format!("{input}.{}", b64url(&key.sign(input.as_bytes())));
        let jws = Jws::parse(&token).unwrap();
        assert_eq!(jws.verify_es256(&key.public_key()), verifies, "{alg}");
        assert_eq!(jws.verify_jwk(&key.public_jwk()), verifies, "{alg}");
    }
}

/// The thumbprints of RFC 7638 section 3.1 (RSA) and RFC 8037 appendix A.3 (Ed25519).
#[test]
fn thumbprints_are_those_of_the_rfcs() {
    let n = concat!(
        "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJ",
        "ECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW",
        "2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQF",
        "h6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw"
    );
    let rsa = json!({"kty": "RSA", "n": n, "e": "AQAB", "alg": "RS256", "kid": "2011-04-29"});
    let okp = json!({
        "kty": "OKP", "crv": "Ed25519", "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"
    });
    let ec = EcKey::generate_thumbprinted();
    for (jwk, expected) in [
        (&rsa, "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs"),
        (&okp, "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k"),
        (&ec.public_jwk(), ec.kid()),
    ] {
        assert_eq!(thumbprint(jwk), expected);
        assert_eq!(key_thumbprint(jwk).as_deref(), Some(expected));
    }
    assert_eq!(ec.thumbprint(), ec.kid());
    // Another spelling of the key: its own thumbprint differs, that of the key doesn't.
    for field in ["n", "e"] {
        let spelled = led_by(&rsa, field, &[0, 0]);
        assert_ne!(thumbprint(&spelled), thumbprint(&rsa));
        assert_eq!(key_thumbprint(&spelled), key_thumbprint(&rsa));
    }
    let x = okp["x"].as_str().unwrap();
    let padded = with(&okp, "x", json!(format!("{x}=")));
    assert_eq!(key_thumbprint(&padded), key_thumbprint(&okp));
    for no_key in [
        led_by(&okp, "x", &[0]),
        with(&okp, "crv", json!("X25519")),
        with(&okp, "kty", json!("oct")),
        with(&rsa, "e", json!("AAAA")),
        with(&rsa, "n", Value::Null),
        with(&ec.public_jwk(), "x", json!(b64url(&[0; 32]))),
        json!({}),
    ] {
        assert_eq!(key_thumbprint(&no_key), None, "{no_key}");
    }
}

#[test]
fn a_key_keeps_the_id_it_is_given() {
    let key = EcKey::generate("one").with_kid("two");
    assert_eq!(key.kid(), "two");
    let jws = Jws::parse(
        &key.sign_jws(
            [
                ("typ".to_owned(), json!("at+jwt")),
                ("kid".to_owned(), json!("x")),
            ]
            .into_iter()
            .collect(),
            &json!({"sub": "a"}),
        ),
    )
    .unwrap();
    assert_eq!(
        (jws.alg(), jws.kid(), jws.typ()),
        (Some("ES256"), Some("two"), Some("at+jwt"))
    );
    let verify = VerifyKey::from(&key);
    assert_eq!(
        (verify.kid(), verify.public_key()),
        ("two", key.public_key())
    );
    assert_eq!(verify.public_jwk(), key.public_jwk());
    // Without an id, a key is named by its thumbprint.
    let mut jwk = key.private_jwk();
    jwk.as_object_mut().unwrap().remove("kid");
    assert_eq!(
        EcKey::from_jwk(&jwk.to_string()).unwrap().kid(),
        key.thumbprint()
    );
    jwk.as_object_mut().unwrap().remove("d");
    assert_eq!(
        VerifyKey::from_jwk(&jwk.to_string()).unwrap().kid(),
        key.thumbprint()
    );
}

#[test]
fn a_token_has_three_parts_and_two_objects() {
    let object = b64url(b"{}");
    assert!(Jws::parse(&format!("{object}.{object}.")).is_some());
    assert!(Jws::parse(&format!(" {object}.{object}.AA==\n")).is_some());
    let list = b64url(b"[]");
    for bad in [
        format!("{object}.{object}"),
        format!("{object}.{object}.."),
        format!("{list}.{object}."),
        format!("{object}.{list}."),
        format!("{object}.{object}.*"),
        format!("*.{object}."),
        String::new(),
    ] {
        assert!(Jws::parse(&bad).is_none(), "{bad}");
    }
}

#[test]
fn a_time_lies_between_the_epoch_and_the_year_9999() {
    let key = EcKey::generate("k");
    let time = |value: Value| {
        let claims = json!({"nbf": value, "aud": ["a", 1, "b"]});
        let jws = Jws::parse(&key.sign_jws(Map::new(), &claims)).unwrap();
        assert_eq!(jws.audiences(), ["a", "b"]);
        assert_eq!(jws.claim_time("exp"), Ok(None));
        jws.claim_time("nbf")
    };
    assert_eq!(time(json!(0)), Ok(Some(0.0)));
    assert_eq!(time(json!(1.5)), Ok(Some(1.5)));
    assert_eq!(time(json!(MAX_TIME)), Ok(Some(MAX_TIME as f64)));
    for bad in [json!(-1), json!(MAX_TIME + 1), json!("1"), Value::Null] {
        assert_eq!(
            time(bad),
            Err("nbf is not a time between 1970 and 9999".to_owned())
        );
    }
}

#[test]
fn random_ids_and_the_clock() {
    assert_eq!(random_bytes(5).len(), 5);
    assert_ne!(random_bytes(32), random_bytes(32));
    assert_ne!(random_id(), random_id());
    assert_eq!(b64url_decode(&random_id()).unwrap().len(), 16);
    let clock = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
    assert!((clock..clock + 60).contains(&now_secs()));
    // The two alphabets, with and without padding.
    let bytes = [0xfb, 0xff, 0xfe, 0xff];
    assert_eq!(
        (b64(&bytes), b64url(&bytes)),
        ("+//+/w==".into(), "-__-_w".into())
    );
    assert_eq!(b64url_decode("-__-_w==").unwrap(), bytes);
    assert_eq!(b64url_decode("+//+/w"), None);
}
