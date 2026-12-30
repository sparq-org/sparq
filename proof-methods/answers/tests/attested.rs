//! Disclosed re-evaluation and TEE attestation (`aws-nitro` and
//! `gcp-confidential-space`) through the request envelope: audience, window,
//! challenge and single use, and the attestation nonce bound to the request
//! digest. The Nitro documents come from a test certificate authority and the
//! Confidential Space tokens from local RS256 test keys
//! (`proof-methods/tee/tests/support`); real evidence is checked on the
//! platforms themselves.

#[path = "../../tee/tests/support/confidential_space.rs"]
mod cs_support;
#[path = "../../tee/tests/support/nitro.rs"]
mod nitro_support;
#[allow(dead_code)]
#[path = "../examples/answers/scenario.rs"]
mod scenario;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use nitro_support::{MAX_AGE_MS, PCR0, TestNitro};
use rand_core::{OsRng, RngCore};
use scenario::*;
use sparq_proved_evaluator_model::authenticated_rdf::Journal;
use sparq_vcq_tee::confidential_space::{self as cs, TokenAttester};
use sparq_vcq_tee::protocol::{self, Attester};
use sparq_zk_answers::*;
use std::{cell::RefCell, rc::Rc};

struct NitroEnclave(Rc<RefCell<TestNitro>>);

impl Enclave for NitroEnclave {
    fn run(&self, input: &EnclaveRequest) -> Outcome<EnclaveResponse> {
        let message = serde_json::to_vec(input).unwrap();
        Ok(protocol::handle(&message, &mut *self.0.borrow_mut()))
    }
}

struct CsWorkload(RefCell<TokenAttester<cs_support::FakeLauncher>>);

impl Enclave for CsWorkload {
    fn run(&self, input: &EnclaveRequest) -> Outcome<EnclaveResponse> {
        let statement = protocol::evaluate(&input.request, input.credentials.clone(), input.salt)
            .map_err(|_| Rejection::Credential)?;
        let proof = protocol::attest(
            cs::PLATFORM,
            &input.request,
            &statement,
            &mut *self.0.borrow_mut(),
        )
        .map_err(|_| Rejection::BackendUnavailable)?;
        Ok(EnclaveResponse::Presentation {
            statement: Box::new(statement),
            proof,
        })
    }
}

fn nitro() -> (TeeAttestation, Rc<RefCell<TestNitro>>) {
    let module = Rc::new(RefCell::new(TestNitro::new()));
    let root = module.borrow().root.clone();
    let method = TeeAttestation::nitro(root, PCR0, MAX_AGE_MS)
        .unwrap()
        .with_enclave(Box::new(NitroEnclave(module.clone())));
    (method, module)
}

fn confidential_space() -> TeeAttestation {
    let launcher = TokenAttester::new(cs_support::AUDIENCE, cs_support::FakeLauncher::default());
    TeeAttestation::confidential_space(cs_support::policy())
        .unwrap()
        .with_enclave(Box::new(CsWorkload(RefCell::new(launcher))))
}

fn fresh_challenge(req: &Request) -> Request {
    let mut other = req.clone();
    OsRng.fill_bytes(&mut other.challenge);
    other
}

/// The presentation `p` re-addressed to `req`, with its evidence unchanged.
fn readdressed(p: &AnswerPresentation, req: &Request) -> AnswerPresentation {
    let mut q = p.clone();
    q.request_digest = req.digest().unwrap();
    q.challenge = req.challenge;
    q
}

/// Honest acceptance, then every envelope refusal, then single use.
fn envelope_binds(method: &dyn ProofMethod) -> (Request, AnswerPresentation, Wallet) {
    let (wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[method]);
    let p = prove(method, &req, &wallet, &options()).unwrap();
    assert_eq!(p.result, Answer::Ask(true));
    assert_eq!(p.request_digest, req.digest().unwrap());
    let bytes = p.encode();
    let store = Store::default();

    let elsewhere = Verifier {
        audience: "https://other-lender.example/",
        now: &now,
        challenges: &store,
    };
    assert_eq!(
        verify(method, &req, &bytes, &elsewhere),
        Err(Rejection::Audience)
    );
    let late = || req.valid_until + 1;
    let early = || req.valid_from - 1;
    for clock in [&late as &dyn Fn() -> u64, &early] {
        let outside = Verifier {
            audience: AUDIENCE,
            now: clock,
            challenges: &store,
        };
        assert_eq!(
            verify(method, &req, &bytes, &outside),
            Err(Rejection::Window)
        );
    }
    let second = fresh_challenge(&req);
    assert_eq!(
        verify(method, &second, &bytes, &verifier(&store)),
        Err(Rejection::RequestDigest)
    );
    let mut tampered = p.clone();
    tampered.result = Answer::Ask(false);
    assert_eq!(
        verify(method, &req, &tampered.encode(), &verifier(&store)),
        Err(Rejection::ResultMismatch)
    );

    // None of the refusals consumed the challenge; the first acceptance does.
    let accepted = verify(method, &req, &bytes, &verifier(&store)).unwrap();
    assert_eq!(accepted.result, Answer::Ask(true));
    assert_eq!(
        verify(method, &req, &bytes, &verifier(&store)),
        Err(Rejection::Replay)
    );
    (req, p, wallet)
}

fn proof_json(p: &AnswerPresentation) -> serde_json::Value {
    let bytes = URL_SAFE_NO_PAD
        .decode(p.proof.strip_prefix('u').unwrap())
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn with_attestation(p: &AnswerPresentation, attestation: &[u8]) -> AnswerPresentation {
    let mut json = proof_json(p);
    json["attestation"]["attestation"] = serde_json::json!(attestation);
    let mut q = p.clone();
    q.proof = format!(
        "u{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json).unwrap())
    );
    q
}

fn statement_digest(p: &AnswerPresentation) -> [u8; 32] {
    let journal: Journal = serde_json::from_value(proof_json(p)["statement"].clone()).unwrap();
    sparq_vcq_tee::statement_digest(&journal)
}

/// Signs evidence over (user data, nonce) as the platform's attesting module.
type Attest<'a> = &'a mut dyn FnMut(&[u8; 32], &[u8; 32]) -> Vec<u8>;

/// Evidence for one request does not answer another, and a document whose
/// nonce is another request's digest is refused even over the right statement.
fn attestation_binds_the_request_digest(method: &TeeAttestation, attest: Attest<'_>) {
    let (first, p, wallet) = envelope_binds(method);
    let store = Store::default();
    let second = fresh_challenge(&first);
    assert_eq!(
        verify(
            method,
            &second,
            &readdressed(&p, &second).encode(),
            &verifier(&store)
        ),
        Err(Rejection::InvalidProof)
    );

    let honest = prove(method, &second, &wallet, &options()).unwrap();
    let digest = statement_digest(&honest);
    let stale = with_attestation(&honest, &attest(&digest, &first.digest().unwrap()));
    assert_eq!(
        verify(method, &second, &stale.encode(), &verifier(&store)),
        Err(Rejection::InvalidProof)
    );
    // Control: the same edit with this request's digest as the nonce verifies.
    let fresh = with_attestation(&honest, &attest(&digest, &second.digest().unwrap()));
    verify(method, &second, &fresh.encode(), &verifier(&store)).unwrap();
}

#[test]
fn nitro_attestation_is_bound_to_the_request_envelope() {
    let (method, module) = nitro();
    assert_eq!(
        method.declaration().iri,
        "urn:sparq:vcq:method:tee-attestation:v2"
    );
    assert_eq!(method.declaration().verification_key, PCR0.to_vec());
    attestation_binds_the_request_digest(&method, &mut |user_data, nonce| {
        module.borrow_mut().attest(user_data, nonce).unwrap()
    });
}

#[test]
fn confidential_space_token_is_bound_to_the_request_envelope() {
    let method = confidential_space();
    assert_eq!(
        method.declaration().parameters["platform"],
        "gcp-confidential-space"
    );
    attestation_binds_the_request_digest(&method, &mut |user_data, nonce| {
        let claims = cs_support::claims(
            cs_support::AUDIENCE,
            &cs::token_nonces(user_data, nonce),
            now(),
        );
        cs_support::sign(&cs_support::key_a(), &cs_support::header(), &claims).into_bytes()
    });
}

#[test]
fn tee_prover_without_an_enclave_is_unavailable() {
    let module = TestNitro::new();
    let method = TeeAttestation::nitro(module.root.clone(), PCR0, MAX_AGE_MS).unwrap();
    let (wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&method]);
    assert_eq!(
        prove(&method, &req, &wallet, &options()),
        Err(Rejection::BackendUnavailable)
    );
}

#[test]
fn tee_entry_pins_the_measurement_in_the_request() {
    let (method, _) = nitro();
    let (wallet, keys) = bank();
    let req = request(POSITIVE, &keys, &[&method]);
    let other = TeeAttestation::nitro(TestNitro::new().root, [0x43; 48], MAX_AGE_MS).unwrap();
    assert_eq!(
        prove(&other, &req, &wallet, &options()),
        Err(Rejection::Pin)
    );
}

#[test]
fn tee_entry_refuses_a_max_age_outside_its_range() {
    let root = TestNitro::new().root;
    for refused in [0, 600_001, u64::MAX] {
        assert!(matches!(
            TeeAttestation::nitro(root.clone(), PCR0, refused),
            Err(Rejection::InvalidRequest)
        ));
        let mut policy = cs_support::policy();
        policy.max_age_ms = refused;
        assert!(matches!(
            TeeAttestation::confidential_space(policy),
            Err(Rejection::InvalidRequest)
        ));
    }
    for accepted in [1, 600_000] {
        let method = TeeAttestation::nitro(root.clone(), PCR0, accepted).unwrap();
        assert_eq!(
            method.declaration().parameters["maxAge"],
            accepted.to_string()
        );
        let mut policy = cs_support::policy();
        policy.max_age_ms = accepted;
        TeeAttestation::confidential_space(policy).unwrap();
    }
}

/// Inside the request window, evidence older than the entry's `maxAge` is
/// refused, and the refusal leaves the challenge for a timely verification.
#[test]
fn tee_evidence_older_than_max_age_is_refused() {
    for method in [nitro().0, confidential_space()] {
        let (wallet, keys) = bank();
        let req = request(POSITIVE, &keys, &[&method]);
        let bytes = prove(&method, &req, &wallet, &options()).unwrap().encode();
        let store = Store::default();
        // Ten minutes on: inside the hour-long window, past the five-minute age.
        let later = || now() + 600;
        assert!(later() < req.valid_until);
        let stale = Verifier {
            audience: AUDIENCE,
            now: &later,
            challenges: &store,
        };
        assert_eq!(
            verify(&method, &req, &bytes, &stale),
            Err(Rejection::InvalidProof)
        );
        verify(&method, &req, &bytes, &verifier(&store)).unwrap();
    }
}

#[test]
fn relation_adapters_read_the_credential_and_issuer_graphs() {
    let (nitro, _) = nitro();
    let space = confidential_space();
    let methods: [&dyn ProofMethod; 3] = [&nitro, &space, &DisclosedReevaluation];
    let (wallet, keys) = bank();
    for method in methods {
        for (issuer, expected) in [(ISSUER, true), ("https://other.example/", false)] {
            let query = format!(
                "PREFIX vcq: <https://w3id.org/sparq/vcq#> ASK {{ GRAPH ?g {{ ?s ?p ?o }} \
                 GRAPH vcq:verifiedIssuers {{ ?g vcq:verifiedIssuer <{issuer}> }} }}"
            );
            let req = request(&query, &keys, &[method]);
            let p = prove(method, &req, &wallet, &options()).unwrap();
            let p = verify(method, &req, &p.encode(), &verifier(&Store::default())).unwrap();
            assert_eq!(
                p.result,
                Answer::Ask(expected),
                "{}",
                method.declaration().iri
            );
        }
        // Graph names are blank nodes, which the relation keeps out of EXISTS.
        let query = "ASK { GRAPH ?g { ?s ?p ?o } FILTER NOT EXISTS { ?s <urn:absent> ?z } }";
        let req = request(query, &keys, &[method]);
        assert_eq!(
            prove(method, &req, &wallet, &options()),
            Err(Rejection::UnsupportedQuery),
            "{}",
            method.declaration().iri
        );
    }
}

#[test]
fn disclosed_reevaluation_is_bound_to_the_request_envelope() {
    let method = DisclosedReevaluation;
    assert_eq!(
        method.declaration().iri,
        "urn:sparq:vcq:method:disclosed-reevaluation:v2"
    );
    let (first, p, _) = envelope_binds(&method);
    // The evidence is the credentials, which answer any request: a second
    // request differs from the first by its fresh challenge, consumed once.
    let store = Store::default();
    let second = fresh_challenge(&first);
    let moved = readdressed(&p, &second).encode();
    verify(&method, &second, &moved, &verifier(&store)).unwrap();
    assert_eq!(
        verify(&method, &second, &moved, &verifier(&store)),
        Err(Rejection::Replay)
    );
    let mut json = proof_json(&p);
    json["salt"][0] = serde_json::json!(json["salt"][0].as_u64().unwrap() ^ 1);
    let third = fresh_challenge(&first);
    let mut changed = readdressed(&p, &third);
    changed.proof = format!(
        "u{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json).unwrap())
    );
    // Another salt opens another commitment than the one the answer states.
    assert_eq!(
        verify(&method, &third, &changed.encode(), &verifier(&store)),
        Err(Rejection::Commitment)
    );
}

#[test]
fn credential_methods_agree_on_the_complete_select_table() {
    let key = sparq_vc::SigningKey::generate();
    let keys = [IssuerKey {
        issuer: ISSUER.into(),
        verification_method: "urn:key".into(),
        key: Key::Ed25519(key.verifying_key().to_bytes()),
    }];
    let claims = r#"<urn:account> <urn:q> _:one .
<urn:account> <urn:p> _:one .
<urn:account> <urn:p> <urn:z> .
<urn:account> <urn:p> "a"@EN .
<urn:account> <urn:p> "a" .
<urn:account> <urn:p> "10"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#;
    let doc = format!("{DOCUMENT}{claims}");
    let triples = oxttl::NTriplesParser::new()
        .for_slice(doc.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let wallet = Wallet {
        ed25519: vec![sign_ed25519(&triples, "urn:key", &key).unwrap()],
        ..Default::default()
    };
    let query = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?v ?other ?g {
            GRAPH ?g { { ?s <urn:p> ?v } UNION { ?s <urn:q> ?other } }
            FILTER ("2025-01-01"^^xsd:date = "2025-01-01Z"^^xsd:date)
        }"#;
    let tee = nitro().0;
    let vm = ZkVm::development();
    let methods: [&dyn ProofMethod; 4] = [&FullDisclosure, &DisclosedReevaluation, &tee, &vm];
    let mut req = request(query, &keys, &methods);
    req.max_result_size = 6;
    let cell = |s: &str| Some(s.to_owned());
    let expected = Answer::Select {
        variables: vec!["v".into(), "other".into(), "g".into()],
        rows: vec![
            vec![None, cell("_:b0"), cell("_:b1")],
            vec![cell("_:b0"), None, cell("_:b1")],
            vec![cell("<urn:z>"), None, cell("_:b1")],
            vec![
                cell("\"10\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
                None,
                cell("_:b1"),
            ],
            vec![cell("\"a\""), None, cell("_:b1")],
            vec![cell("\"a\"@en"), None, cell("_:b1")],
        ],
    };
    for method in methods {
        let name = method.declaration().iri;
        let p = prove(method, &req, &wallet, &options()).unwrap();
        assert_eq!(p.result, expected, "{name}");
        let store = Store::default();
        // The envelope rejects both edits before checking evidence or using the challenge.
        for change_order in [true, false] {
            let mut wrong = p.clone();
            let Answer::Select { rows, .. } = &mut wrong.result else {
                unreachable!()
            };
            if change_order {
                rows.swap(2, 3);
            } else {
                rows[0][1] = cell("_:b7");
            }
            assert_eq!(
                verify(method, &req, &wrong.encode(), &verifier(&store)),
                Err(Rejection::ResultForm),
                "{name}"
            );
        }
        let accepted = verify(method, &req, &p.encode(), &verifier(&store)).unwrap();
        assert_eq!(accepted.result, expected, "{name}");
    }
}
