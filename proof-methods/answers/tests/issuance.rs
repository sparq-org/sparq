//! Cross-method controls over one issuance of the routing licence.
#[path = "../examples/measure_issuance/fixtures.rs"]
mod fixtures;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use fixtures::{
    Issued, SHARED, full,
    routing::{self, Authority, Store},
};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sparq_proved_evaluator_model::{
    DatasetAuthority, authenticated_rdf as auth, v3::CanonicalResult,
};
use sparq_vcq_disclosed::{self as disclosed, fixtures::licence};
use sparq_vcq_tee::protocol;
use sparq_zk_answers::*;

const SALT: Digest = [17; 32];

// Independently reconstruct the expected model input for the licence fixture.
fn model_request(request: &Request, suite: VmSuite) -> auth::Request {
    auth::Request {
        version: auth::VERSION,
        nonce: request.digest().unwrap(),
        policy: request.issuer_policy(suite),
        query: request.query.clone(),
        authority: DatasetAuthority::HolderDeclared,
    }
}

fn checked_proof(
    method: &dyn ProofMethod,
    request: &Request,
    issued: &Issued,
    suite: VmSuite,
    commitment: Digest,
) -> Vec<u8> {
    let options = Options {
        now: &routing::now,
        salt: Some(SALT),
    };
    let p = prove(method, request, &issued.wallet, &options).unwrap();
    let store = Store::default();
    let verifier = routing::verifier(&store);
    let bytes = p.encode();
    assert_eq!(p.request_digest, request.digest().unwrap());
    assert_eq!(p.suite, suite.name());
    assert_eq!(p.result_kind, full(suite).declaration().result_kind);
    assert_eq!(p.result, Answer::Ask(true));
    assert_eq!(p.commitment, commitment);

    // Change only the window. Even with the same challenge, a TEE token or
    // BBS presentation header must still bind the original envelope digest.
    let mut changed = request.clone();
    changed.valid_until += 1;
    let mut moved = p.clone();
    moved.request_digest = changed.digest().unwrap();
    assert_eq!(
        verify(method, &changed, &bytes, &verifier),
        Err(Rejection::RequestDigest)
    );
    if p.mode == Mode::Hidden || suite == VmSuite::Bbs2023 {
        assert_eq!(
            verify(method, &changed, &moved.encode(), &verifier),
            Err(Rejection::InvalidProof)
        );
    }
    assert_eq!(verify(method, request, &bytes, &verifier).unwrap(), p);
    assert_eq!(
        verify(method, request, &bytes, &verifier),
        Err(Rejection::Replay)
    );
    B64.decode(p.proof.strip_prefix('u').unwrap()).unwrap()
}

fn alter_document(credential: &mut SignedCredential, suite: VmSuite) {
    let original = &credential.document;
    let replace = |s: &str| s.replace(licence::BIRTH_DATE, "1991-04-12");
    let changed = if suite == VmSuite::VcJwtEs256 {
        B64.encode(replace(
            std::str::from_utf8(&B64.decode(original).unwrap()).unwrap(),
        ))
    } else {
        replace(original)
    };
    assert_ne!(*original, changed);
    credential.document = changed;
}

fn alter_signature(credential: &mut SignedCredential, suite: VmSuite) {
    // For both tagged proofs the first component is the issuer signature
    // or the derived BBS proof. Leave the CBOR framing intact.
    let index = if matches!(suite, VmSuite::Bbs2023 | VmSuite::EcdsaSd2023) {
        12
    } else {
        0
    };
    credential.signature[index] ^= 1;
}

#[test]
fn one_licence_verifies_privately_and_publicly_with_the_same_commitment() {
    let authority = Authority::generate();
    let other = Authority::generate();
    for suite in SHARED {
        let issued = Issued::shared(&authority, suite);
        let disclosed = DisclosedReevaluation.with_suite(suite);
        let tee = fixtures::tee(suite).unwrap();
        assert_eq!(tee.declaration().parameters["cryptosuite"], suite.name());
        let mut request = issued.request(&disclosed);
        request.methods.push(tee.declaration());
        request.modes.push(Mode::Hidden);
        let req = model_request(&request, suite);
        let mut wrong = req.clone();
        wrong.policy = Issued::shared(&other, suite)
            .request(&tee)
            .issuer_policy(suite);
        let private = issued.wallet.private_credentials(suite).unwrap();
        let witness = auth::Witness {
            request: req.clone(),
            dataset: auth::PrivateCredentials {
                credentials: private.clone(),
                salt: SALT,
            },
        };
        let expected = auth::evaluate(&witness).unwrap();
        assert_eq!(expected.result, CanonicalResult::Ask(true));
        assert!(expected.signed_messages.is_empty());
        // Each method gets an independent verifier so both can answer the same request.
        let proof = checked_proof(&tee, &request, &issued, suite, expected.dataset_commitment);
        let evidence: serde_json::Value = serde_json::from_slice(&proof).unwrap();
        assert_eq!(
            evidence["statement"],
            serde_json::to_value(&expected).unwrap()
        );
        assert!(auth::bind_journal(&expected, &wrong).is_err());

        let bytes = checked_proof(
            &disclosed,
            &request,
            &issued,
            suite,
            expected.dataset_commitment,
        );
        let decoded = disclosed::decode_proof(&bytes).unwrap();
        assert_eq!(disclosed::reevaluate(&req, &decoded).unwrap(), expected);
        assert!(disclosed::reevaluate(&wrong, &decoded).is_err());
        assert!(protocol::evaluate(&wrong, private.clone(), SALT).is_err());
        assert!(auth::dataset_commitment(&witness.dataset, &wrong.policy).is_err());

        for change in [alter_document, alter_signature] {
            let mut bad = witness.clone();
            change(&mut bad.dataset.credentials[0], suite);
            assert!(auth::evaluate(&bad).is_err(), "{suite:?}");
            assert!(protocol::evaluate(&req, bad.dataset.credentials, SALT).is_err());
            let mut bad = decoded.clone();
            change(&mut bad.credentials[0], suite);
            assert!(disclosed::reevaluate(&req, &bad).is_err());
            assert!(disclosed::present(&req, bad.credentials, SALT).is_err());
        }
        let public = decoded.credentials;
        if matches!(suite, VmSuite::EcdsaSd2023 | VmSuite::Bbs2023) {
            assert!(disclosed::present(&req, private, SALT).is_err());
            assert!(protocol::evaluate(&req, public.clone(), SALT).is_err());
        }
        // Independent parity check with the N-Quads routing fixture, including
        // the date datatype, issuer, identifier and all unqueried claims.
        let (_, graphs) = auth::disclosed_documents(
            &auth::PrivateCredentials {
                credentials: public,
                salt: SALT,
            },
            &req.policy,
            &req.nonce,
        )
        .unwrap();
        assert_eq!(
            sparq_canon::canonicalize_quads(&graphs[0]).unwrap(),
            licence::document(licence::Variant::Base)
        );
    }
}

#[test]
fn full_and_replay_check_the_credential_inside_the_presentation() {
    let authority = Authority::generate();
    let other = Authority::generate();
    for suite in SHARED {
        let issued = Issued::shared(&authority, suite);
        let other = Issued::shared(&other, suite);
        let replay = ZkVm::development().with_suite(suite);
        let options = Options {
            now: &routing::now,
            salt: Some(SALT),
        };
        let mut commitment = None;
        for method in [full(suite), &replay] {
            let request = issued.request(method);
            let presentation = prove(method, &request, &issued.wallet, &options).unwrap();
            let check = |p: &AnswerPresentation| {
                verify(
                    method,
                    &request,
                    &p.encode(),
                    &routing::verifier(&Store::default()),
                )
            };
            assert_eq!(check(&presentation).unwrap().result, Answer::Ask(true));
            assert_eq!(
                *commitment.get_or_insert(presentation.commitment),
                presentation.commitment
            );
            let mut wrong = request.clone();
            wrong.keys = other.keys.clone();
            assert!(prove(method, &wrong, &issued.wallet, &options).is_err());
            let bytes = B64.decode(&presentation.proof[1..]).unwrap();
            let mut body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            // Exercise the verifier's credential check with just the key changed.
            // Keep the challenge and BBS header fixed, and make the replay's
            // embedded policy agree with the verifier to reach authentication.
            let mut other_body = body.clone();
            if let Some(request) = other_body.get_mut("request") {
                request["policy"] = serde_json::to_value(wrong.issuer_policy(suite)).unwrap();
            }
            let checked = method.check_evidence(
                &wrong,
                &presentation,
                &serde_json::to_vec(&other_body).unwrap(),
                options.now,
            );
            assert!(matches!(
                checked,
                Err(Rejection::Credential | Rejection::InvalidProof)
            ));
            let original: SignedCredential =
                serde_json::from_value(body["dataset"]["credentials"][0].clone()).unwrap();
            if matches!(suite, VmSuite::EcdsaSd2023 | VmSuite::Bbs2023) {
                assert_eq!(
                    original.signature[2],
                    if suite == VmSuite::EcdsaSd2023 { 1 } else { 3 }
                );
            }
            for change in [alter_document, alter_signature] {
                let mut bad = presentation.clone();
                let mut credential = original.clone();
                change(&mut credential, suite);
                body["dataset"]["credentials"][0] = serde_json::to_value(credential).unwrap();
                bad.proof = format!("u{}", B64.encode(serde_json::to_vec(&body).unwrap()));
                assert!(check(&bad).is_err(), "{suite:?}");
            }
        }
    }
}

#[test]
fn selective_coverage_and_presentation_header_are_enforced() {
    let authority = Authority::generate();
    let bbs = Issued::shared(&authority, VmSuite::Bbs2023);
    let req = model_request(
        &bbs.request(&DisclosedReevaluation.with_suite(VmSuite::Bbs2023)),
        VmSuite::Bbs2023,
    );
    let subset = bbs.wallet.bbs[0]
        .derive_bbs(&req.nonce, |t| t.predicate.as_str().ends_with("birthDate"))
        .unwrap();
    assert!(disclosed::present(&req, vec![subset], SALT).is_err());
    let replay = bbs
        .wallet
        .disclosed_credentials(VmSuite::Bbs2023, &[2; 32])
        .unwrap();
    assert!(disclosed::present(&req, replay, SALT).is_err());

    let sd = Issued::shared(&authority, VmSuite::EcdsaSd2023);
    let mut req = model_request(
        &sd.request(&DisclosedReevaluation.with_suite(VmSuite::EcdsaSd2023)),
        VmSuite::EcdsaSd2023,
    );
    let public = sd
        .wallet
        .disclosed_credentials(VmSuite::EcdsaSd2023, &req.nonce)
        .unwrap();
    assert_eq!(
        FullDisclosureEcdsaSd.declaration().result_kind,
        ResultKind::Contained
    );
    let (mut statement, _) = disclosed::present(&req, public.clone(), SALT).unwrap();
    statement.result = CanonicalResult::Ask(false);
    assert!(auth::bind_journal(&statement, &req).is_err());
    for query in [
        "SELECT * { ?s ?p ?o }",
        "ASK { ?a <urn:absent> ?b }",
        "ASK { FILTER NOT EXISTS { ?s <urn:absent> ?o } }",
    ] {
        req.query = query.into();
        assert!(disclosed::present(&req, public.clone(), SALT).is_err());
        assert!(
            protocol::evaluate(
                &req,
                sd.wallet.private_credentials(VmSuite::EcdsaSd2023).unwrap(),
                SALT
            )
            .is_err()
        );
    }
}

#[test]
fn compact_jws_binds_original_bytes_issuer_and_offline_context() {
    let key = SigningKey::from_slice(&[37; 32]).unwrap();
    let public = key.verifying_key().to_encoded_point(true);
    let policy = auth::Policy::new(vec![auth::AuthorizedKey {
        verification_method: "urn:key".into(),
        issuer: licence::ISSUER.into(),
        public_key: public.as_bytes().to_vec(),
    }])
    .with_cryptosuite(VmSuite::VcJwtEs256);
    let header = r#"{ "typ": "vc+jwt", "kid":"urn:key", "alg":"ES256" }"#;
    let payload = licence::payload();
    let compact = |header: &str, payload: &str| {
        let input = format!("{}.{}", B64.encode(header), B64.encode(payload));
        let signature: Signature = key.sign(input.as_bytes());
        format!("{input}.{}", B64.encode(signature.to_bytes()))
    };
    let jws = compact(header, &payload);
    let verify = |jws: &str| verify_vc_jwt(jws, &policy);
    let checked = verify(&jws).unwrap();
    let rerendered = jws.replace(&checked.proof_config, &B64.encode(header.replace(' ', "")));
    assert!(verify(&rerendered).is_err());
    assert!(verify(&format!("{jws}.")).is_err());
    assert!(verify(&format!("{jws}=")).is_err());
    for bad in [
        header.replace("vc+jwt", "JWT"),
        r#"["vc+jwt","ES256","urn:key"]"#.into(),
        header.replace("ES256", "ES384"),
        header.replace("urn:key", "urn:unknown"),
        header.replace("}", r#", "crit":["b64"], "b64":false }"#),
        header.replace("}", r#", "kid":"urn:key" }"#),
        // The example ES256 header in VC-JOSE-COSE lacks this profile's typ and IRI kid.
        r#"{"kid":"ExHkBMW9fmbkvV266mRpuP2sUY_N_EWIN1lapUzO8ro","alg":"ES256"}"#.into(),
    ] {
        assert!(verify(&compact(&bad, &payload)).is_err(), "{bad}");
    }
    let anonymous = payload.replace(&format!(r#""id":"{}","#, licence::SUBJECT), "");
    assert_ne!(anonymous, payload);
    let encoded = compact(header, &anonymous);
    let input = auth::PrivateCredentials {
        credentials: vec![verify(&encoded).unwrap()],
        salt: SALT,
    };
    let (_, graphs) = auth::disclosed_documents(&input, &policy, &SALT).unwrap();
    let expected = licence::document(licence::Variant::Base)
        .replace(&format!("<{}>", licence::SUBJECT), "_:c14n0");
    let mut lines: Vec<_> = expected.lines().collect();
    lines.sort();
    assert_eq!(
        sparq_canon::canonicalize_quads(&graphs[0]).unwrap(),
        lines.join("\n") + "\n"
    );
    let remote = "https://unknown.example/context";
    let unknown = payload.replace("https://www.w3.org/ns/credentials/v2", remote);
    assert!(
        verify(&compact(header, &unknown))
            .unwrap_err()
            .contains(remote)
    );
    for bad in [
        payload.replace(licence::ISSUER, "urn:other"),
        payload.replace(licence::SUBJECT, "_:local0"),
        payload.replace("credentialSubject", "undefinedTerm"),
        payload.replace("\"name\":", "\"name\":\"duplicate\",\"name\":"),
        payload.replace("\"name\":", "\"unmapped\":1,\"name\":"),
        payload.replace("\"name\":", "\"urn:test\":9007199254740992,\"name\":"),
        payload.replacen('{', r#"{"iss":"urn:other","#, 1),
        payload.replacen('{', r#"{"aud":"urn:other","#, 1),
        payload.replacen('{', r#"{"nbf":0,"#, 1),
    ] {
        assert_ne!(bad, payload);
        assert!(verify(&compact(header, &bad)).is_err(), "{bad}");
    }
}

#[test]
fn one_wrong_bbs_signature_refuses_all_credentials_of_the_witness() {
    use sparq_zkrdf::bbs::SecretKey;
    let secrets = [(); 2].map(|_| SecretKey::generate());
    let issue = |i: usize, key: usize| {
        let doc = format!(
            "<urn:c:{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
             <urn:c:{i}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .
             <urn:c:{i}> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .
             <urn:s> <urn:p{i}> <urn:o> ."
        );
        let triples = oxttl::NTriplesParser::new().for_slice(doc.as_bytes());
        let triples = triples.collect::<Result<Vec<_>, _>>().unwrap();
        sd::issue_bbs(&triples, &format!("urn:key:{key}"), None, &secrets[key]).unwrap()
    };
    // Two credentials share a key.
    let wallet = Wallet {
        bbs: vec![issue(0, 0), issue(1, 1), issue(2, 0)],
        ..Wallet::default()
    };
    let suite = VmSuite::Bbs2023;
    let keys = (0..2).map(|key| auth::AuthorizedKey {
        issuer: "urn:issuer".into(),
        verification_method: format!("urn:key:{key}"),
        public_key: secrets[key].public_key().to_bytes().to_vec(),
    });
    let witness = auth::Witness {
        request: auth::Request {
            version: auth::VERSION,
            nonce: [5; 32],
            policy: auth::Policy::new(keys.collect()).with_cryptosuite(suite),
            query: "ASK { ?s <urn:p0> ?o ; <urn:p1> ?o ; <urn:p2> ?o }".into(),
            authority: DatasetAuthority::HolderDeclared,
        },
        dataset: auth::PrivateCredentials {
            credentials: wallet.private_credentials(suite).unwrap(),
            salt: SALT,
        },
    };
    let result = auth::evaluate(&witness).unwrap().result;
    assert_eq!(result, CanonicalResult::Ask(true));
    for i in 0..3 {
        // The last byte of the signature scalar follows the CBOR framing and
        // the point. Only the pairing equation can detect this change.
        let mut bad = witness.clone();
        bad.dataset.credentials[i].signature[85] ^= 1;
        assert_eq!(
            auth::evaluate(&bad).unwrap_err().0,
            "invalid selective disclosure proof"
        );
    }
}
