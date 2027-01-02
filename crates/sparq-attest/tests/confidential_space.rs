//! Confidential Space token requests, and rejections of synthetic RS256 tokens. Real
//! tokens are checked on a Confidential Space VM.

use serde_json::{Value, json};
use sparq_attest::confidential_space::{self as cs, Jwks, TokenRequest, TrustPolicy};

#[path = "support/confidential_space.rs"]
mod support;
use support::*;

#[test]
fn a_valid_token_gives_its_facts_and_nonces() {
    let now = now_ms();
    let nonces = ["first-nonce".to_owned(), "second-nonce".to_owned()];
    let token = sign(&key_a(), &header(), &claims(AUDIENCE, &nonces, now / 1000));
    let (attestation, stated) = cs::verify_token(token.as_bytes(), &policy(), now).unwrap();
    assert_eq!(
        attestation,
        cs::Attestation {
            key_id: KID.into(),
            hardware_model: "GCP_AMD_SEV".into(),
            image_digest: DIGEST.into(),
            issued_at: now / 1000,
        }
    );
    assert_eq!(stated, nonces);
}

#[test]
fn a_token_request_names_the_audience_the_type_and_the_nonces() {
    let request = TokenRequest::new(AUDIENCE, ["first-nonce".to_owned()]);
    assert_eq!(
        String::from_utf8(request.to_json()).unwrap(),
        format!(r#"{{"audience":"{AUDIENCE}","token_type":"OIDC","nonces":["first-nonce"]}}"#)
    );
}

#[test]
fn rejections() {
    let policy = policy();
    let now = now_ms();
    let now_s = now / 1000;
    let good = claims(AUDIENCE, &["first-nonce".to_owned()], now_s);
    let reject_at = |token: String, policy: &TrustPolicy, now: u64| {
        cs::verify_token(token.as_bytes(), policy, now)
            .unwrap_err()
            .0
    };
    let reject = |token: String| reject_at(token, &policy, now);
    let with = |path: &[&str], value: Value| {
        let mut claims = good.clone();
        let mut slot = &mut claims;
        for key in path {
            slot = &mut slot[*key];
        }
        *slot = value;
        sign(&key_a(), &header(), &claims)
    };
    let without = |name: &str| {
        let mut claims = good.clone();
        claims.as_object_mut().unwrap().remove(name);
        sign(&key_a(), &header(), &claims)
    };

    let accept = |token: String| cs::verify_token(token.as_bytes(), &policy, now).unwrap();

    // The untouched token verifies, so each rejection below is its own.
    let valid = sign(&key_a(), &header(), &good);
    accept(valid.clone());

    // Algorithms other than RS256, including none and HMAC.
    for alg in ["none", "HS256", "RS512", "PS256", "ES256", "rs256"] {
        let header = json!({"alg": alg, "kid": KID});
        assert_eq!(
            reject(sign(&key_a(), &header, &good)),
            "attestation token is not signed with RS256",
            "{alg}"
        );
    }
    let unsigned = format!(
        "{}.{}.",
        b64(br#"{"alg":"none"}"#),
        b64(&serde_json::to_vec(&good).unwrap())
    );
    assert_eq!(
        reject(unsigned),
        "attestation token is not signed with RS256"
    );

    // Signatures: another key under the trusted key id, and a flipped bit.
    assert_eq!(
        reject(sign(&key_b(), &header(), &good)),
        "attestation token signature does not verify"
    );
    let mut flipped = valid.clone().into_bytes();
    let last = flipped.len() - 3;
    flipped[last] = if flipped[last] == b'A' { b'B' } else { b'A' };
    assert_eq!(
        reject(String::from_utf8(flipped).unwrap()),
        "attestation token signature does not verify"
    );
    // Claims changed after signing.
    let mut parts: Vec<String> = valid.split('.').map(str::to_owned).collect();
    let mut tampered = good.clone();
    tampered["hwmodel"] = json!("GCP_INTEL_TDX");
    parts[1] = b64(&serde_json::to_vec(&tampered).unwrap());
    assert_eq!(
        reject(parts.join(".")),
        "attestation token signature does not verify"
    );

    // Key ids: unknown, missing; and a critical header.
    let unknown = json!({"alg": "RS256", "kid": "test-key-b"});
    assert_eq!(
        reject(sign(&key_b(), &unknown, &good)),
        "attestation token key is not trusted"
    );
    assert_eq!(
        reject(sign(&key_a(), &json!({"alg": "RS256"}), &good)),
        "attestation token key is not trusted"
    );
    let critical = json!({"alg": "RS256", "kid": KID, "crit": ["exp"]});
    assert_eq!(
        reject(sign(&key_a(), &critical, &good)),
        "attestation token has a critical header"
    );

    // Issuer and audience.
    assert_eq!(
        reject(with(&["iss"], json!("https://accounts.google.com"))),
        "attestation token is from another issuer"
    );
    assert_eq!(
        reject(without("iss")),
        "attestation token is from another issuer"
    );
    assert_eq!(
        reject(with(&["aud"], json!("https://other.example"))),
        "attestation token is for another audience"
    );
    assert_eq!(
        reject(with(&["aud"], json!(["https://other.example"]))),
        "attestation token is for another audience"
    );
    for aud in [
        json!(["https://other.example", AUDIENCE]),
        json!([AUDIENCE, AUDIENCE]),
        json!([]),
    ] {
        assert_eq!(
            reject(with(&["aud"], aud)),
            "attestation token is for another audience"
        );
    }
    accept(with(&["aud"], json!([AUDIENCE])));

    // Validity window and freshness.
    assert_eq!(
        reject(with(&["exp"], json!(now_s - 1))),
        "attestation token has expired"
    );
    assert_eq!(
        reject_at(valid.clone(), &policy, (now_s + 3600) * 1000),
        "attestation token has expired"
    );
    assert_eq!(
        reject(with(&["nbf"], json!(now_s + 600))),
        "attestation token is not yet valid"
    );
    assert_eq!(
        reject(with(&["iat"], json!(now_s + 600))),
        "attestation is dated in the future"
    );
    assert_eq!(
        reject_at(valid.clone(), &policy, now + policy.max_age_ms + 120_000),
        "attestation is too old"
    );
    assert_eq!(
        reject(without("nbf")),
        "attestation token lacks iat, nbf or exp"
    );

    // Software, hardware, secure boot.
    assert_eq!(
        reject(with(&["swname"], json!("GCE"))),
        "attestation is not from Confidential Space"
    );
    assert_eq!(
        reject(with(&["hwmodel"], json!("GCP_SHIELDED_VM"))),
        "attestation hardware model is not accepted"
    );
    assert_eq!(
        reject(without("hwmodel")),
        "attestation hardware model is not accepted"
    );
    for model in ["GCP_AMD_SEV_ES", "GCP_INTEL_TDX"] {
        let (attestation, _) = accept(with(&["hwmodel"], json!(model)));
        assert_eq!(attestation.hardware_model, model);
    }
    let sev_only = TrustPolicy {
        hardware_models: vec!["GCP_AMD_SEV".into()],
        ..policy.clone()
    };
    assert_eq!(
        reject_at(with(&["hwmodel"], json!("GCP_INTEL_TDX")), &sev_only, now),
        "attestation hardware model is not accepted"
    );
    assert_eq!(
        reject(with(&["secboot"], json!(false))),
        "attestation is not from a secure-booted VM"
    );

    // The debug image: debugging enabled and no production support attribute.
    let mut debug = good.clone();
    debug["dbgstat"] = json!("enabled");
    debug["submods"]["confidential_space"]["support_attributes"] = json!([]);
    let debug = sign(&key_a(), &header(), &debug);
    assert_eq!(
        reject(debug.clone()),
        "attestation is from a VM with debugging enabled"
    );
    assert_eq!(
        reject(with(
            &["submods", "confidential_space", "support_attributes"],
            json!(["EXPERIMENTAL"])
        )),
        "attestation is not from a production Confidential Space image"
    );
    assert_eq!(
        reject(with(&["submods", "confidential_space"], json!({}))),
        "attestation is not from a production Confidential Space image"
    );
    let testing = TrustPolicy {
        allow_debug_image: true,
        ..policy.clone()
    };
    assert!(cs::verify_token(debug.as_bytes(), &testing, now).is_ok());

    // The workload image.
    let other_digest = format!("sha256:{}", "43".repeat(32));
    assert_eq!(
        reject(with(
            &["submods", "container", "image_digest"],
            json!(other_digest)
        )),
        "workload image is not accepted"
    );
    assert_eq!(
        reject(with(&["submods", "container"], json!({}))),
        "malformed workload image digest"
    );
    assert_eq!(
        reject(with(&["submods", "container"], json!(null))),
        "attestation does not describe the workload"
    );
    // Only `sha256:` and 64 lowercase hexadecimal digits, even if listed.
    for digest in [
        format!("sha256:{}", "AB".repeat(32)),
        format!("sha256:{}", "42".repeat(31)),
        format!("sha256:{}", "42".repeat(33)),
        format!("sha384:{}", "42".repeat(32)),
        "42".repeat(32),
    ] {
        let listed = TrustPolicy {
            image_digests: vec![digest.clone()],
            ..policy.clone()
        };
        let token = with(&["submods", "container", "image_digest"], json!(digest));
        assert!(cs::stated_image_digest(token.as_bytes()).is_err());
        assert_eq!(
            reject_at(token, &listed, now),
            "malformed workload image digest"
        );
    }
    assert_eq!(cs::stated_image_digest(valid.as_bytes()).unwrap(), DIGEST);

    // Launch settings that replace the command or the environment.
    let container = |name: &str, value: Value| {
        let mut claims = good.clone();
        claims["submods"]["container"][name] = value;
        sign(&key_a(), &header(), &claims)
    };
    for args in [json!(["--x"]), json!([""])] {
        assert_eq!(
            reject(container("cmd_override", args)),
            "workload command was replaced at launch"
        );
    }
    assert_eq!(
        reject(container("env_override", json!({"REPS": ""}))),
        "workload environment was changed at launch"
    );
    for (name, value) in [
        ("cmd_override", json!("--x")),
        ("cmd_override", json!([1])),
        ("env_override", json!(["REPS=1"])),
    ] {
        assert_eq!(
            reject(container(name, value)),
            "malformed attestation token claims"
        );
    }
    for (name, value) in [
        ("cmd_override", json!([])),
        ("cmd_override", json!(null)),
        ("env_override", json!({})),
        ("env_override", json!(null)),
    ] {
        accept(container(name, value));
    }

    // The nonces are returned, not judged: one string, a list, or none.
    for (nonces, stated) in [
        (json!("one"), vec!["one"]),
        (json!(["one", "two"]), vec!["one", "two"]),
        (json!(null), vec![]),
    ] {
        assert_eq!(accept(with(&["eat_nonce"], nonces)).1, stated);
    }

    // Framing.
    assert_eq!(reject("a.b".into()), "attestation is not a JWT");
    assert_eq!(reject(format!("{valid}.extra")), "attestation is not a JWT");
    assert_eq!(
        reject("x".repeat(cs::MAX_TOKEN_BYTES + 1)),
        "attestation token capacity"
    );
    assert_eq!(
        reject(format!("{}.e30.AA", b64(b"not json"))),
        "malformed attestation token header"
    );
}

#[test]
fn key_sets_and_discovery() {
    let a = jwk(KID, &key_a());
    let b = jwk("test-key-b", &key_b());
    let parse =
        |keys: Value| Jwks::from_json(&serde_json::to_vec(&json!({ "keys": keys })).unwrap());

    let both = parse(json!([a, b])).unwrap();
    assert_eq!(both.key_ids().collect::<Vec<_>>(), [KID, "test-key-b"]);
    // Keys that cannot verify RS256 are skipped.
    let mut encryption = b.clone();
    encryption["use"] = json!("enc");
    let mut ps256 = b.clone();
    ps256["alg"] = json!("PS256");
    let ec = json!({"kty": "EC", "kid": "ec", "crv": "P-256", "x": "AA", "y": "AA"});
    let set = parse(json!([a, encryption, ps256, ec])).unwrap();
    assert_eq!(set.key_ids().collect::<Vec<_>>(), [KID]);
    // A key set that rotated key A out no longer verifies A's tokens.
    let now = now_ms();
    let token = sign(&key_a(), &header(), &claims(AUDIENCE, &[], now / 1000));
    let rotated = TrustPolicy::new(parse(json!([b])).unwrap(), AUDIENCE, vec![DIGEST.into()]);
    assert_eq!(
        cs::verify_token(token.as_bytes(), &rotated, now)
            .unwrap_err()
            .0,
        "attestation token key is not trusted"
    );

    assert_eq!(
        parse(json!([a, a])).unwrap_err().0,
        "JSON Web Key Set repeats a key id"
    );
    assert_eq!(
        parse(json!([])).unwrap_err().0,
        "JSON Web Key Set has no RS256 key"
    );
    let mut no_kid = a.clone();
    no_kid.as_object_mut().unwrap().remove("kid");
    assert_eq!(
        parse(json!([no_kid])).unwrap_err().0,
        "JSON Web Key lacks kid, n or e"
    );
    let mut padded = a.clone();
    padded["e"] = json!("AQAB==");
    assert_eq!(
        parse(json!([padded])).unwrap_err().0,
        "malformed JSON Web Key"
    );

    // The published discovery document's shape.
    let discovery = br#"{
      "issuer": "https://confidentialcomputing.googleapis.com",
      "jwks_uri": "https://www.googleapis.com/service_accounts/v1/metadata/jwk/signer@confidentialspace-sign.iam.gserviceaccount.com",
      "subject_types_supported": ["public"],
      "response_types_supported": ["id_token"],
      "id_token_signing_alg_values_supported": ["RS256"],
      "scopes_supported": ["openid"]
    }"#;
    assert_eq!(
        cs::jwks_uri(discovery).unwrap(),
        "https://www.googleapis.com/service_accounts/v1/metadata/jwk/signer@confidentialspace-sign.iam.gserviceaccount.com"
    );
    assert_eq!(
        cs::jwks_uri(br#"{"issuer":"https://accounts.google.com","jwks_uri":"https://x"}"#)
            .unwrap_err()
            .0,
        "OIDC discovery document is for another issuer"
    );
    assert_eq!(
        cs::jwks_uri(
            br#"{"issuer":"https://confidentialcomputing.googleapis.com","jwks_uri":"http://x"}"#
        )
        .unwrap_err()
        .0,
        "OIDC key set is not served over HTTPS"
    );
}

#[test]
fn rsa_components_must_be_nonempty_unsigned_integers_in_minimal_form() {
    for name in ["n", "e"] {
        for bytes in [&[][..], &[0], &[0, 1]] {
            let mut key = jwk(KID, &key_a());
            key[name] = json!(b64(bytes));
            let set = serde_json::to_vec(&json!({"keys": [key]})).unwrap();
            assert_eq!(
                Jwks::from_json(&set).unwrap_err().to_string(),
                "malformed JSON Web Key",
                "{name} = {bytes:?}"
            );
        }
    }
}

#[test]
fn reporting_the_digest_ignores_unrelated_claim_types() {
    let mut body = claims(AUDIENCE, &[], 1_700_000_000);
    body["aud"] = json!(42);
    let token = sign(&key_a(), &header(), &body);
    assert_eq!(cs::stated_image_digest(token.as_bytes()).unwrap(), DIGEST);
}

#[test]
fn digest_reporting_respects_the_token_size_limit() {
    let mut token = sign(&key_a(), &header(), &claims(AUDIENCE, &[], 1_700_000_000)).into_bytes();
    token.resize(cs::MAX_TOKEN_BYTES, b'A');
    assert_eq!(cs::stated_image_digest(&token).unwrap(), DIGEST);
    token.push(b'A');
    assert_eq!(
        cs::stated_image_digest(&token).unwrap_err().0,
        "attestation token capacity"
    );
}

#[test]
fn look_up_rsa_components_by_key_id() {
    use ring::signature::RsaPublicKeyComponents;
    let b = key_b();
    let set = json!({"keys": [jwk(KID, &key_a()), jwk("b", &b)]});
    let keys = Jwks::from_json(&serde_json::to_vec(&set).unwrap()).unwrap();
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(b.public());
    assert_eq!(
        keys.rsa_key("b"),
        Some((public.n.as_slice(), public.e.as_slice()))
    );
    assert_eq!(keys.rsa_key("unknown"), None);
}

#[test]
fn token_limits_are_inclusive() {
    let policy = policy();
    let now = 1_700_000_000;
    let token = sign(&key_a(), &header(), &claims(AUDIENCE, &[], now));
    for clock in [(now - 60) * 1000, now * 1000 + policy.max_age_ms] {
        let (facts, _) = cs::verify_token(token.as_bytes(), &policy, clock).unwrap();
        assert_eq!(facts.issued_at, now);
    }
    assert_eq!(
        cs::verify_token(&vec![b'x'; cs::MAX_TOKEN_BYTES], &policy, now * 1000)
            .unwrap_err()
            .0,
        "attestation is not a JWT"
    );
}
