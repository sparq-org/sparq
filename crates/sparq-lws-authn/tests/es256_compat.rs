use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use serde_json::{json, Value};
use sparq_lws_authn::jose::{b64url, b64url_decode, ec_public_from_sec1, EcKey, Jws, VerifyKey};

fn jwk() -> Value {
    json!({
        "kty": "EC",
        "crv": "P-256",
        "x": "HhhTL9R1TALzBB2cdc6zO4P_2BrHzk_ogsyxyYvFiW4",
        "y": "pGwxHE4v9A3ZajZT5uRURdMt_khuztdcepDGoYiBwKM",
        "d": "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc"
    })
}

#[test]
fn jwk_and_compact_es256_bytes() {
    let mut input = jwk();
    let key = EcKey::from_jwk(&input.to_string()).unwrap();
    assert_eq!(key.kid(), "gWjt7nmB1udyFpLYVp0SxJnI8lJEvl7q8AFYZRqnGV8");
    input["kid"] = json!(key.kid());
    input["alg"] = json!("ES256");
    input["use"] = json!("sig");
    assert_eq!(key.private_jwk(), input);
    input.as_object_mut().unwrap().remove("d");
    assert_eq!(key.public_jwk(), input);
    let public = VerifyKey::from_jwk(&input.to_string()).unwrap();
    assert_eq!(public.public_key(), key.public_key());
    assert!(EcKey::from_jwk(&input.to_string()).is_err());
    assert_eq!(
        format!("{key:?}"),
        format!("EcKey {{ kid: {:?}, .. }}", key.kid())
    );

    let signing_input = "eyJhbGciOiJFUzI1NiJ9.e30";
    let signature =
        "4Tkp_hyIkx1clicT2g3ZLaJFhrPO0jnZIGe-hfiwWsDA07MvwSgfyK2l5n78Dgfsnc2Pe5k1e2tcpXGeGnUwLQ";
    assert_eq!(b64url(&key.sign(signing_input.as_bytes())), signature);
    let accepts = |s: &str| {
        Jws::parse(&format!("{signing_input}.{s}"))
            .unwrap()
            .verify_jwk(&input)
    };
    assert!(accepts(signature));
    assert!(accepts(
        "4Tkp_hyIkx1clicT2g3ZLaJFhrPO0jnZIGe-hfiwWsA_LEzPPtfgOFJaGYED8fgTHxlrMg3iIxmXFFkk4e31JA"
    ));
    for bad in [vec![0; 64], vec![1; 63], vec![1; 65]] {
        assert!(!accepts(&b64url(&bad)));
    }
}

#[test]
fn jwk_checks_the_point_and_matching_secret() {
    for (name, value) in [
        ("kty", "OKP".into()),
        ("crv", "P-384".into()),
        ("x", b64url(&[0; 32])),
        ("y", b64url(&[0; 32])),
        ("x", b64url(&[7; 31])),
        ("y", b64url(&[7; 33])),
        ("d", b64url(&[0; 32])),
        ("d", b64url(&[8; 32])),
        ("d", b64url(&[7; 33])),
    ] {
        let mut bad = jwk();
        bad[name] = json!(value);
        assert!(EcKey::from_jwk(&bad.to_string()).is_err());
        assert!(VerifyKey::from_jwk(&bad.to_string()).is_err());
    }
    // The decoder left-pads private scalars from 24 bytes up to the field width.
    let mut short = jwk();
    short["x"] = json!("lg69YA6JOU74WH7U6PokAIOh3W3VR9UoCR5ifEoL9nY");
    short["y"] = json!("qzOlGvPfBTxZEbQIf9IxNG3wUTJ2rbBeRO4fAVers7s");
    short["d"] = json!("BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH");
    let key = EcKey::from_jwk(&short.to_string()).unwrap();
    assert_eq!(
        key.private_jwk()["d"],
        "AAAAAAAAAAAHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc"
    );
    short["d"] = json!(b64url(&[7; 23]));
    assert!(EcKey::from_jwk(&short.to_string()).is_err());

    let mut compressed = vec![3];
    compressed.extend(b64url_decode(jwk()["x"].as_str().unwrap()).unwrap());
    let public = ec_public_from_sec1(&compressed).unwrap();
    assert_eq!(
        public,
        EcKey::from_jwk(&jwk().to_string()).unwrap().public_key()
    );
    assert!(ec_public_from_sec1(&[0]).is_none());
    let mut off_curve = [0; 65];
    off_curve[0] = 4;
    assert!(ec_public_from_sec1(&off_curve).is_none());
}

#[test]
fn pkcs8_keeps_the_named_curve_and_public_point() {
    const PEM: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgBwcHBwcHBwcHBwcH
BwcHBwcHBwcHBwcHBwcHBwcHBwehRANCAAQeGFMv1HVMAvMEHZx1zrM7g//YGsfO
T+iCzLHJi8WJbqRsMRxOL/QN2Wo2U+bkVEXTLf5Ibs7XXHqQxqGIgcCj
-----END PRIVATE KEY-----
";
    let secret = p256::SecretKey::from_pkcs8_pem(PEM).unwrap();
    assert_eq!(&secret.to_bytes()[..], &[7; 32]);
    assert_eq!(secret.to_pkcs8_pem(LineEnding::LF).unwrap().as_str(), PEM);
    let der = secret.to_pkcs8_der().unwrap();
    let der = der.as_bytes();
    assert!(p256::SecretKey::from_pkcs8_der(&der[1..]).is_err());
    for index in [26, der.len() - 1] {
        let mut bad = der.to_vec();
        bad[index] ^= 1;
        assert!(p256::SecretKey::from_pkcs8_der(&bad).is_err());
    }
    let wrong_label = PEM.replace("PRIVATE KEY", "EC PRIVATE KEY");
    assert!(p256::SecretKey::from_pkcs8_pem(&wrong_label).is_err());
}
