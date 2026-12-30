#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/backend.rs"]
mod backend;
use authenticated::{canonical_fixture as fixture, canonical_policy};
use fixture_support::{integer, iri};
use sparq_query_protocol::*;
use sparq_zk_query::credential::SuiteEncoder as FixtureEncoder;
use sparq_zk_query::{
    answer::Answer,
    capacity::{Bounds, BucketPolicy, EcdsaBounds, OpeningProfile},
    ecdsa::{self, TrustMember},
    envelope_policy::PolicyInput,
    method::{Compiler, Prepared},
    request::{IssuerPolicy, Request, SignatureMode, ECDSA_SUITE, PROFILE},
    Error,
};
use std::{collections::HashSet, sync::Mutex};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 4,
};
const NOW: u64 = 1_794_576_000;
fn id(s: &str) -> Identifier {
    Identifier::new(s).unwrap()
}
fn stored(
    prepared: &Prepared,
    query: &str,
    challenge: u8,
    audience: &str,
    anchor: Option<[u8; 32]>,
) -> StoredRequest {
    use sparq_zk_query::plan::ResultForm;
    let (form, contract) = match prepared.plan.form() {
        ResultForm::Ask => (QueryForm::Ask, ResultContract::AskBoolean),
        ResultForm::Select => (QueryForm::Select, ResultContract::SelectSequence),
        ResultForm::Construct => (QueryForm::Construct, ResultContract::GraphRdfc10),
    };
    StoredRequest::new(StoredRequestSpec {
        requirements: QueryRequirements::new(RequirementsSpec {
            contract,
            mode: EvaluationMode::ExactBounded,
            authority: if anchor.is_some() {
                ScopeAuthority::VerifierAgreedAnchor
            } else {
                ScopeAuthority::HolderDeclared
            },
            anchor: anchor.map(|b| Digest32::new(b).unwrap()),
            source_evidence: Some(SourceEvidence::None),
            status: Some(StatusPolicy::NotRequested),
            holder: Some(HolderPolicy::BearerAccepted),
            assembly: DatasetAssembly::UnionDefaultGraph,
            query_profile: QueryProfile {
                dialect: id("urn:sparq:sparql11"),
                fragment: id(PROFILE),
            },
            accepted_suites: vec![],
            accepted_mappings: vec![id(PROFILE)],
            accepted_linking: vec![id(PROFILE)],
            resources: ResourceBounds::new(prepared.plan.bounds().rows_per_table, 1 << 24).unwrap(),
            methods: vec![prepared.descriptor.clone()],
        })
        .unwrap(),
        query: query.into(),
        challenge: Challenge32::new([challenge; 32]).unwrap(),
        audience: id(audience),
        not_before: NOW - 60,
        not_after: NOW + 3600,
        form,
        base_iri: None,
        describe_policy: None,
    })
    .unwrap()
}
fn authenticated_request(
    stored: StoredRequest,
    bounds: Bounds,
    key: Vec<u8>,
) -> Result<Request, Error> {
    authenticated_request_with_policy(stored, bounds, key, canonical_policy())
}
fn authenticated_request_with_policy(
    stored: StoredRequest,
    bounds: Bounds,
    key: Vec<u8>,
    policy: PolicyInput,
) -> Result<Request, Error> {
    Request::new_authenticated_with_envelope(
        authenticated_stored(&stored),
        bounds,
        key,
        policy,
        None,
    )
}
fn authenticated_stored(stored: &StoredRequest) -> StoredRequest {
    stored_for_suite(stored, sparq_zk_query::request::SUITE)
}

fn stored_for_suite(stored: &StoredRequest, suite: &str) -> StoredRequest {
    let mut spec = request_spec(stored);
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.accepted_suites = vec![id(suite)];
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    StoredRequest::new(spec).unwrap()
}

#[derive(Default)]
struct Store(Mutex<HashSet<[u8; 32]>>);
impl ChallengeStore for Store {
    fn consume(&self, challenge: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(if self.0.lock().unwrap().insert(*challenge.as_bytes()) {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}

fn p256_issuer() -> (p256::ecdsa::SigningKey, [TrustMember; 1]) {
    let generator = p256::ecdsa::SigningKey::from_slice(&[1; 32]).unwrap();
    let member = TrustMember {
        issuer: oxrdf::NamedNode::new("urn:issuer").unwrap(),
        verification_method: oxrdf::NamedNode::new("urn:method").unwrap(),
        key: generator
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap(),
    };
    (generator, [member])
}

#[test]
fn ecdsa_request_pins_both_lengths_and_suite() {
    use sparq_zk_query::request::descriptor;
    let query = "ASK {}";
    let bytes = EcdsaBounds {
        document_bytes: 1024,
        config_bytes: 512,
    };
    let plan = sparq_zk_query::lower::lower(query, B)
        .unwrap()
        .with_opening_profile(OpeningProfile::EcdsaRdfc2019(bytes));
    let key = vec![1];
    let prepared = Prepared {
        descriptor: descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let (_, members) = p256_issuer();
    let original = authenticated_stored(&stored(&prepared, query, 7, "urn:verifier", None));
    let make = |spec, limits| Request::new_ecdsa(spec, B, key.clone(), &members, limits);
    assert!(make(original.clone(), bytes).is_err());
    let stored = stored_for_suite(&original, ECDSA_SUITE);
    let request = make(stored.clone(), bytes).unwrap();
    assert!(request.canonical_rdf().contains("documentBytes"));
    assert!(request.canonical_rdf().contains("configBytes"));
    assert!(make(
        stored.clone(),
        EcdsaBounds {
            config_bytes: 513,
            ..bytes
        }
    )
    .is_err());
    assert!(make(
        stored,
        EcdsaBounds {
            document_bytes: 1025,
            ..bytes
        }
    )
    .is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn ecdsa_prepared_shape_and_signed_lexical_forms() {
    use p256::ecdsa::{signature::Signer, Signature};
    let Some(gate) = support::gate(
        "ecdsa_prepared_shape_and_signed_lexical_forms",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(work.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let query = r#"ASK { <urn:s> <urn:p> "\uFFFF"@en }"#;
    let bounds = Bounds {
        credentials: 2,
        ..B
    };
    let bytes = EcdsaBounds {
        document_bytes: 448,
        config_bytes: 528,
    };
    let slots = [4, 8];
    let rows = vec![
        2;
        sparq_zk_query::lower::lower(query, bounds)
            .unwrap()
            .nodes()
            .len()
    ];
    let prepared = compiler
        .prepare_with_table_rows(
            query,
            bounds,
            Some(&slots),
            OpeningProfile::EcdsaRdfc2019(bytes),
            Default::default(),
            Some(&rows),
        )
        .unwrap();
    let (key, members) = p256_issuer();
    let spec = stored_for_suite(
        &stored(&prepared, query, 7, "urn:verifier", None),
        ECDSA_SUITE,
    );
    let make = |quad_bounds: Option<&[u32]>, table_rows: Option<&[u32]>| {
        Request::new_ecdsa_with_bounds(
            spec.clone(),
            bounds,
            prepared.verification_key.clone(),
            &members,
            bytes,
            quad_bounds,
            table_rows,
        )
    };
    assert!(make(None, Some(&rows)).is_err());
    assert!(make(Some(&slots), None).is_err());
    let req = make(Some(&slots), Some(&rows)).unwrap();
    assert_eq!(req.plan().unwrap(), prepared.plan);
    assert_eq!(req.table_row_bounds(), Some(rows.as_slice()));
    let mut policy = BucketPolicy::default();
    policy.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(policy);

    // Use the same Appendix A lines as the bounded canonicalizer, in the default graph.
    let lines = include_str!("../../sparq-canon/tests/fixtures/appendix-a-literals.nq")
        .replace(" <urn:graph>", "");
    let issue = |subject: &str, assertions: &str, time: &str| {
        let document = format!(concat!(
            "<urn:{0}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
            "<urn:{0}> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n",
            "<urn:{0}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n{1}"
        ), subject, assertions);
        let proof_config = ecdsa::configuration(&members[0].verification_method, Some(time));
        let signature: Signature = key.sign(&ecdsa::hash_data(&document, &proof_config));
        ecdsa::Credential {
            document,
            proof_config,
            key: members[0].key,
            signature: signature.to_bytes().into(),
        }
    };
    let good = [
        issue("a", "", "2024-02-29T24:00:00Z"),
        issue("b", &lines, "2026-01-02T03:04:05.123456Z"),
    ];
    let invalid = [issue("a", "", "2026-02-29T03:04:05.123456Z")];
    let local = [issue("a", "", "2024-02-29T24:00:00")];
    for mode in [SignatureMode::Hidden, SignatureMode::Revealed] {
        let request = req.clone().with_signature_mode(mode).unwrap();
        let prove =
            |data: &[ecdsa::Credential]| compiler.prove_ecdsa(&request, data, [5; 32], || NOW);
        for refused in [&invalid, &local] {
            assert_eq!(
                prove(refused).unwrap_err(),
                Error::Invalid("RDFC created".into())
            );
        }
        assert_eq!(
            prove(&good[1..]).unwrap_err(),
            Error::Capacity("per-credential quad count".into())
        );
        let presentation = prove(&good).unwrap();
        if mode == SignatureMode::Revealed {
            assert_eq!(
                presentation.revealed_signatures[1].hash_data,
                ecdsa::hash_data(&good[1].document, &good[1].proof_config)
            );
        }
        assert_eq!(
            compiler
                .verify_ecdsa(
                    &request,
                    &presentation,
                    request.stored().audience(),
                    &Store::default(),
                    || NOW
                )
                .unwrap(),
            Answer::Ask(true)
        );
    }
    support::complete(gate);
}

#[test]
fn stored_signature_mode_checks_disclosures_before_proof_verification() {
    use sparq_zk::sig;
    use sparq_zk_query::{method::Presentation, request::descriptor};

    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B).unwrap();
    let key = vec![1];
    let prepared = Prepared {
        descriptor: descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let hidden =
        authenticated_request(stored(&prepared, query, 7, "urn:verifier", None), B, key).unwrap();
    let request = hidden
        .clone()
        .with_signature_mode(SignatureMode::Revealed)
        .unwrap();
    assert_ne!(request.digest(), hidden.digest());
    let hidden_word = SignatureMode::Hidden.word();
    let revealed_word = SignatureMode::Revealed.word();
    assert_eq!(hidden.check_signature_disclosure(hidden_word, 0), Ok(()));
    assert_eq!(
        hidden.check_signature_disclosure(revealed_word, 0),
        Err(Error::Unsupported("hidden suite signature mode".into()))
    );
    assert_eq!(
        hidden.check_signature_disclosure(hidden_word, 1),
        Err(Error::Invalid("hidden mode has revealed signatures".into()))
    );
    assert_eq!(
        request.check_signature_disclosure(hidden_word, 0),
        Err(Error::Invalid(
            "signature mode mismatch: expected revealed (0), received hidden (1)".into()
        ))
    );
    assert_eq!(
        request.check_signature_disclosure(2, 0),
        Err(Error::Invalid(
            "signature mode mismatch: expected revealed (0), received unknown (2)".into()
        ))
    );
    let slots = request.bounds().credentials as usize;
    assert_eq!(request.check_signature_disclosure(revealed_word, 0), Ok(()));
    assert_eq!(
        request.check_signature_disclosure(revealed_word, slots),
        Ok(())
    );
    assert_eq!(
        request.check_signature_disclosure(revealed_word, slots + 1),
        Err(Error::Capacity("revealed credential count".into()))
    );

    let data = fixture();
    let mut presentation = Presentation {
        request_digest: request.digest(),
        input_commitment: [3; 32],
        signature_mode: revealed_word,
        revealed_signatures: request.disclosed_signatures(&data).unwrap(),
        result: Answer::Ask(true),
        proof: Vec::new(),
    };
    assert!(request.revealed_inputs(&presentation).unwrap().is_some());
    assert!(hidden.disclosed_signatures(&data).unwrap().is_empty());
    let other = sig::SecretKey::from_seed(20);
    let other_signature = sig::sign_deterministic(&other, &data[0].signed_message().unwrap());
    presentation.revealed_signatures[0].signature = other_signature;
    assert_eq!(
        request.revealed_inputs(&presentation).unwrap_err(),
        Error::Invalid("revealed credential signature".into())
    );
    presentation.revealed_signatures[0].key = other.public_key();
    assert_eq!(
        request.revealed_inputs(&presentation).unwrap_err(),
        Error::Invalid("revealed issuer key is untrusted".into())
    );
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn minimum_row_bucket_retains_the_exact_native_key() {
    use sha2::{Digest, Sha256};
    use sparq_zk_query::codegen::generate;

    let Some(gate) = support::gate(
        "minimum_row_bucket_retains_the_exact_native_key",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(root.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let exact_bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let exact = compiler.prepare("ASK {}", exact_bounds).unwrap();
    let rounded = compiler
        .prepare(
            "ASK {}",
            Bounds {
                quads_per_credential: 2,
                rows_per_table: 1,
                ..exact_bounds
            },
        )
        .unwrap();
    assert_eq!(
        generate(&exact.plan).unwrap().name,
        "query_3fb3172b07e42c2e56ce03dfe484695692042c653883165f479611b7620eaa94"
    );
    assert_eq!(
        generate(&rounded.plan).unwrap().name,
        "query_615a571bdf057e9b1dae166dee967e662b09db7adf79ff4f1183ca8ea72bdd68"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(&exact.verification_key)),
        "3075aaec4fbcc8f2a01230affec0a796bb9fae739a75c9a9c410268251bf8508"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(&rounded.verification_key)),
        "3d8ff4e588d945a19663aebe4465c584cdad20a9e9ac5f70e882168c0cc3d70f"
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn revealed_signatures_verify_natively_for_catalogued_and_validity_shapes() {
    let Some(gate) = support::gate(
        "revealed_signatures_verify_natively_for_catalogued_and_validity_shapes",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sha2::{Digest, Sha256};
    use sparq_zk::{field::field_to_be_bytes_32, sig};
    use sparq_zk_query::{
        capacity::OpeningProfile, envelope_policy::TrustMember, plan::EnvelopeFeatures,
    };

    let tmp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(tmp.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let audience = id("urn:verifier");
    let query = "SELECT ?s WHERE {?s <urn:p> ?x . ?s <urn:q> ?y}";
    let bounds = Bounds {
        credentials: 2,
        quads_per_credential: 5,
        rows_per_table: 4,
    };
    let prepared = compiler.prepare(query, bounds).unwrap();
    let catalogue: serde_json::Value =
        serde_json::from_str(include_str!("../../../js/zk-query/assets/catalogue.json")).unwrap();
    assert!(catalogue["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| {
            entry["example"]["name"] == "join-two-credentials"
                && entry["vkSha256"] == format!("{:x}", Sha256::digest(&prepared.verification_key))
        }));
    let validity_query = "ASK {?s <urn:p> ?x}";
    let validity_plan = compiler
        .prepare_with_envelope_features(
            validity_query,
            B,
            None,
            OpeningProfile::Solid,
            EnvelopeFeatures {
                validity: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut buckets = BucketPolicy::catalogue().unwrap().clone();
    buckets.allow_plan(&validity_plan.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let second_key = sig::SecretKey::from_seed(21);
    let second_member = TrustMember {
        issuer: oxrdf::NamedNode::new("urn:issuer:2").unwrap(),
        verification_method: oxrdf::NamedNode::new("urn:method:2").unwrap(),
        key: second_key.public_key(),
    };
    let mut policy = canonical_policy();
    policy.trust_members.push(second_member.clone());
    let hidden = authenticated_request_with_policy(
        stored(&prepared, query, 7, audience.as_str(), None),
        bounds,
        prepared.verification_key,
        policy,
    )
    .unwrap();
    let request = hidden
        .clone()
        .with_signature_mode(SignatureMode::Revealed)
        .unwrap();
    assert_eq!(
        hidden.plan().unwrap().hash(),
        request.plan().unwrap().hash()
    );
    assert_eq!(hidden.key(), request.key());
    assert_ne!(hidden.digest(), request.digest());
    assert!(request.canonical_rdf().contains("signatureMode"));
    assert_eq!(
        request
            .clone()
            .with_signature_mode(SignatureMode::Hidden)
            .unwrap()
            .canonical_rdf(),
        hidden.canonical_rdf()
    );

    let data = [
        authenticated::canonical_sign("<urn:a> <urn:p> <urn:x> .", 0),
        authenticated::canonical_sign_with_key(
            "<urn:a> <urn:q> <urn:y> .",
            1,
            second_member.issuer.as_str(),
            second_member.verification_method.as_str(),
            &second_key,
        ),
    ];
    assert_ne!(data[0].issuer, data[1].issuer);
    let presentation = compiler
        .prove(&request, &data, &[], &FixtureEncoder, [3; 32], || NOW)
        .unwrap();
    assert_eq!(presentation.signature_mode, 0);
    assert_eq!(presentation.revealed_signatures.len(), 2);
    for (disclosed, credential) in presentation.revealed_signatures.iter().zip(&data) {
        assert_eq!(disclosed.key, credential.issuer);
        assert_eq!(disclosed.signature, credential.credential.signature);
        assert_eq!(
            disclosed.message,
            field_to_be_bytes_32(&credential.signed_message().unwrap())
        );
    }
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows: vec![vec![Some(iri("urn:a"))]],
    };
    let store = Store::default();
    let verify = |request: &Request, presentation: &sparq_zk_query::method::Presentation| {
        compiler.verify(
            request,
            presentation,
            &FixtureEncoder,
            &audience,
            &store,
            || NOW,
        )
    };
    for (slot, other_slot) in [(0, 1), (1, 0)] {
        let mut bad = presentation.clone();
        bad.revealed_signatures[slot].signature =
            presentation.revealed_signatures[other_slot].signature;
        assert_eq!(
            verify(&request, &bad),
            Err(Error::Invalid("revealed credential signature".into())),
            "signature at slot {slot}"
        );
        assert!(store.0.lock().unwrap().is_empty());
    }

    let mut bad = presentation.clone();
    bad.revealed_signatures[0].message = presentation.revealed_signatures[1].message;
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Invalid("revealed credential signature".into()))
    );

    let mut bad = presentation.clone();
    bad.signature_mode = 1;
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Invalid(
            "signature mode mismatch: expected revealed (0), received hidden (1)".into()
        ))
    );
    bad.request_digest = hidden.digest();
    bad.revealed_signatures.clear();
    assert_eq!(
        verify(&hidden, &bad),
        Err(Error::Invalid("query proof".into()))
    );

    let mut bad = presentation.clone();
    bad.revealed_signatures.swap(0, 1);
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Invalid("query proof".into()))
    );

    let mut bad = presentation.clone();
    bad.revealed_signatures.pop();
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Invalid("query proof".into()))
    );

    let mut bad = presentation.clone();
    bad.revealed_signatures
        .push(presentation.revealed_signatures[0].clone());
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Capacity("revealed credential count".into()))
    );

    let other_key = sig::SecretKey::from_seed(20);
    let message = data[0].signed_message().unwrap();
    let mut bad = presentation.clone();
    bad.revealed_signatures[0].key = other_key.public_key();
    bad.revealed_signatures[0].signature = sig::sign_deterministic(&other_key, &message);
    assert_eq!(
        verify(&request, &bad),
        Err(Error::Invalid("revealed issuer key is untrusted".into()))
    );
    // An issuer root alone cannot confirm the released method and issuer words.
    let root_only = Request::new_authenticated_with_policy(
        request.stored().clone(),
        bounds,
        request.key().to_vec(),
        request.envelope_inputs().unwrap(),
        None,
    )
    .unwrap()
    .with_signature_mode(SignatureMode::Revealed);
    assert_eq!(
        root_only.unwrap_err(),
        Error::Invalid("revealed signatures require the listed issuers".into())
    );
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(verify(&request, &presentation).unwrap(), expected);
    assert_eq!(store.0.lock().unwrap().len(), 1);

    let policy = sparq_zk_query::envelope_policy::PolicyInput {
        validity_time: Some(NOW * 1000),
        ..canonical_policy()
    };
    let request = authenticated_request_with_policy(
        stored(&validity_plan, validity_query, 8, audience.as_str(), None),
        B,
        validity_plan.verification_key,
        policy,
    )
    .unwrap()
    .with_signature_mode(SignatureMode::Revealed)
    .unwrap();
    let data = [authenticated::canonical_sign(
        concat!(
            "<urn:a> <urn:p> <urn:x> .\n",
            "<urn:credential> <https://www.w3.org/2018/credentials#validFrom> ",
            "\"2020-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> ."
        ),
        2,
    )];
    let presentation = compiler
        .prove_with_envelope(&request, &data, &[], [4; 32], &Default::default(), || NOW)
        .unwrap();
    assert_eq!(presentation.signature_mode, 0);
    assert_eq!(presentation.revealed_signatures.len(), 1);
    assert_eq!(verify(&request, &presentation).unwrap(), Answer::Ask(true));
    assert_eq!(store.0.lock().unwrap().len(), 2);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn poseidon2_commitment_proves_in_both_signature_modes() {
    use sparq_zk_query::{credential::dataset_commitment_with, plan::CommitmentHash};
    let Some(gate) = support::gate(
        "poseidon2_commitment_proves_in_both_signature_modes",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(root.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"))
        .with_commitment_hash(CommitmentHash::Poseidon2);
    let query = "SELECT ?s WHERE { ?s <urn:p> <urn:x> }";
    let prepared = compiler.prepare(query, B).unwrap();
    assert_eq!(prepared.plan.commitment_hash(), CommitmentHash::Poseidon2);
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let audience = id("urn:verifier");
    let data = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:x> .",
        0,
    )];
    let commitment =
        |salt, hash: CommitmentHash| dataset_commitment_with(&data, [salt; 32], hash).unwrap();
    let store = Store::default();
    for (challenge, mode) in [(7, SignatureMode::Hidden), (8, SignatureMode::Revealed)] {
        let request = authenticated_request(
            stored(&prepared, query, challenge, audience.as_str(), None),
            B,
            prepared.verification_key.clone(),
        )
        .unwrap()
        .with_signature_mode(mode)
        .unwrap();
        assert_eq!(request.commitment_hash(), CommitmentHash::Poseidon2);
        assert!(request.canonical_rdf().contains("commitmentHash"));
        let presentation = compiler
            .prove(&request, &data, &[], &FixtureEncoder, [3; 32], || NOW)
            .unwrap();
        assert_eq!(
            presentation.input_commitment,
            commitment(3, CommitmentHash::Poseidon2)
        );
        let verify = |presentation: &_| {
            compiler.verify(
                &request,
                presentation,
                &FixtureEncoder,
                &audience,
                &store,
                || NOW,
            )
        };
        let consumed = store.0.lock().unwrap().len();
        for other in [
            commitment(3, CommitmentHash::Sha256),
            commitment(4, CommitmentHash::Poseidon2),
        ] {
            let mut bad = presentation.clone();
            bad.input_commitment = other;
            assert_eq!(verify(&bad), Err(Error::Invalid("query proof".into())));
        }
        assert_eq!(store.0.lock().unwrap().len(), consumed);
        assert_eq!(
            verify(&presentation).unwrap(),
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![Some(iri("urn:a"))]],
            }
        );
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn optional_exists_proves_matches_and_fallback_together() {
    let Some(gate) = support::gate(
        "optional_exists_proves_matches_and_fallback_together",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let query = "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?y <urn:p> ?z
        FILTER EXISTS { ?s <urn:p> ?z } FILTER NOT EXISTS { ?y <urn:p> 2 }
    } }";
    let bounds = Bounds {
        rows_per_table: 2,
        ..B
    };
    let temp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(temp.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let prepared = compiler.prepare(query, bounds).unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", None),
        bounds,
        prepared.verification_key,
    )
    .unwrap();
    let data = fixture();
    let source = &data[0].credential.document;
    let (_, terms) = fixture_support::dataset(source);
    let proof = compiler
        .prove(&request, &data, &terms, &FixtureEncoder, [3; 32], || NOW)
        .unwrap();
    let result = compiler
        .verify(
            &request,
            &proof,
            &FixtureEncoder,
            &id("urn:verifier"),
            &Store::default(),
            || NOW,
        )
        .unwrap();
    fixture_support::assert_engine(query, source, &result.encode(&FixtureEncoder).unwrap());
    let Answer::Select { rows, .. } = result else {
        panic!("expected SELECT");
    };
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&vec![Some(iri("urn:a")), Some(iri("urn:a"))]));
    assert!(rows.contains(&vec![Some(iri("urn:b")), None]));
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn native_proof_reconstructs_inputs_and_consumes_only_after_acceptance() {
    let Some(gate) = support::gate(
        "native_proof_reconstructs_inputs_and_consumes_only_after_acceptance",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(tmp.path(), &zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let query = "SELECT ?s WHERE {?s <urn:p> ?x}";
    let prepared = compiler.prepare(query, B).unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let prepared_again = compiler.prepare(query, B).unwrap();
    assert_eq!(prepared.verification_key, prepared_again.verification_key);
    let separate = tempfile::tempdir().unwrap();
    let separate_compiler = Compiler::new(separate.path(), &zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let independently_compiled = separate_compiler.prepare(query, B).unwrap();
    assert_eq!(
        prepared.verification_key,
        independently_compiled.verification_key
    );
    assert_eq!(
        prepared.artifact["bytecode"],
        independently_compiled.artifact["bytecode"]
    );
    let request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", None),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let vocabulary = vec![
        iri("urn:a"),
        iri("urn:b"),
        iri("urn:p"),
        integer(1),
        integer(2),
    ];
    let presentation = compiler
        .prove(
            &request,
            &fixture(),
            &vocabulary,
            &FixtureEncoder,
            [3; 32],
            || NOW,
        )
        .unwrap();
    let store = Store::default();
    let audience = id("urn:verifier");
    let check = |p: &sparq_zk_query::method::Presentation| {
        compiler.verify(&request, p, &FixtureEncoder, &audience, &store, || NOW)
    };
    let mut changed = presentation.clone();
    changed.request_digest[31] ^= 1;
    assert_eq!(
        check(&changed).unwrap_err(),
        Error::Invalid("request digest".into())
    );
    let mut changed = presentation.clone();
    changed.input_commitment[31] ^= 1;
    assert!(check(&changed).is_err());
    let mut changed = presentation.clone();
    changed.signature_mode = 0;
    assert_eq!(
        check(&changed).unwrap_err(),
        Error::Unsupported("hidden suite signature mode".into())
    );
    let mut changed = presentation.clone();
    changed.proof[0] ^= 1;
    assert!(check(&changed).is_err());
    let mut changed = presentation.clone();
    if let Answer::Select { rows, .. } = &mut changed.result {
        rows.pop();
    }
    assert!(check(&changed).is_err());
    assert!(compiler
        .verify(
            &request,
            &presentation,
            &FixtureEncoder,
            &id("urn:other"),
            &store,
            || NOW
        )
        .is_err());
    assert!(compiler
        .verify(
            &request,
            &presentation,
            &FixtureEncoder,
            &audience,
            &store,
            || NOW + 3600
        )
        .is_err());
    // This clock is expired before verification starts and valid afterwards.
    // It isolates the initial window check from the final window check.
    assert!(compiler
        .verify(
            &request,
            &presentation,
            &FixtureEncoder,
            &audience,
            &store,
            || {
                let verifying = std::fs::read_dir(tmp.path())
                    .unwrap()
                    .map(Result::unwrap)
                    .any(|entry| entry.file_name().to_string_lossy().starts_with("verify_"));
                if verifying {
                    NOW
                } else {
                    NOW + 3600
                }
            }
        )
        .is_err());
    let late = std::cell::Cell::new(false);
    assert!(compiler
        .verify(
            &request,
            &presentation,
            &FixtureEncoder,
            &audience,
            &store,
            || {
                if late.replace(true) {
                    NOW + 3600
                } else {
                    NOW
                }
            }
        )
        .is_err());
    let mut wrong_prepared = prepared.clone();
    wrong_prepared.verification_key[0] ^= 1;
    wrong_prepared.descriptor =
        sparq_zk_query::request::descriptor(&wrong_prepared.plan, &wrong_prepared.verification_key)
            .unwrap();
    let wrong_key = authenticated_request(
        stored(&wrong_prepared, query, 7, "urn:verifier", None),
        B,
        wrong_prepared.verification_key.clone(),
    )
    .unwrap();
    assert_eq!(
        compiler
            .prove(&wrong_key, &[], &[], &FixtureEncoder, [3; 32], || NOW)
            .unwrap_err(),
        Error::Invalid("verification key mismatch".into())
    );
    assert_eq!(
        compiler
            .verify(
                &wrong_key,
                &sparq_zk_query::method::Presentation {
                    request_digest: wrong_key.digest(),
                    ..presentation.clone()
                },
                &FixtureEncoder,
                &audience,
                &store,
                || NOW
            )
            .unwrap_err(),
        Error::Invalid("verification key mismatch".into())
    );
    let changed_query = "SELECT ?s WHERE {?s <urn:q> ?x}";
    let wrong_request = authenticated_request(
        stored(&prepared, changed_query, 7, "urn:verifier", None),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let mut redirected = presentation.clone();
    redirected.request_digest = wrong_request.digest();
    assert!(compiler
        .verify(
            &wrong_request,
            &redirected,
            &FixtureEncoder,
            &audience,
            &store,
            || NOW
        )
        .is_err());
    let other_challenge = authenticated_request(
        stored(&prepared, query, 8, "urn:verifier", None),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let mut redirected = presentation.clone();
    redirected.request_digest = other_challenge.digest();
    assert!(compiler
        .verify(
            &other_challenge,
            &redirected,
            &FixtureEncoder,
            &audience,
            &store,
            || NOW
        )
        .is_err());
    let mut oversized = presentation.clone();
    if let Answer::Select { rows, .. } = &mut oversized.result {
        rows.resize(5, vec![Some(iri("urn:a"))]);
    }
    assert_eq!(
        check(&oversized).unwrap_err(),
        Error::Capacity("released result".into())
    );
    let anchor_request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", Some([5; 32])),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let mut anchored = presentation.clone();
    anchored.request_digest = anchor_request.digest();
    assert_eq!(
        compiler
            .verify(
                &anchor_request,
                &anchored,
                &FixtureEncoder,
                &audience,
                &store,
                || NOW
            )
            .unwrap_err(),
        Error::Invalid("dataset commitment agreement".into())
    );
    let mut spec = request_spec(request.stored());
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.resources = ResourceBounds::new(4, 1).unwrap();
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let small = authenticated_request(
        StoredRequest::new(spec).unwrap(),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let mut changed = presentation.clone();
    changed.request_digest = small.digest();
    assert_eq!(
        compiler
            .verify(&small, &changed, &FixtureEncoder, &audience, &store, || NOW)
            .unwrap_err(),
        Error::Capacity("presentation bytes".into())
    );
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(check(&presentation).unwrap(), presentation.result);
    assert!(
        matches!(check(&presentation),Err(Error::Protocol(e)) if e.code()==ErrorCode::ChallengeReplayed)
    );
    assert_eq!(*store.0.lock().unwrap(), HashSet::from([[7; 32]]));
    support::complete(gate);
}

fn native_proof_cases(profile: Option<&str>) -> Result<Vec<fixture_support::N0Case>, &'static str> {
    match profile {
        None | Some("full") => Ok(fixture_support::n0_cases()),
        Some("smoke") => Ok(vec![fixture_support::N0Case {
            name: "authenticated-ask-smoke",
            query: "ASK {?s <urn:p> ?o}",
            sources: vec!["<urn:s> <urn:p> <urn:o> .".into()],
        }]),
        _ => Err("invalid native proof profile"),
    }
}

#[test]
fn native_proof_profiles_preserve_the_acceptance_sweep_and_refuse_unknown_profiles() {
    let expected = fixture_support::n0_cases()
        .into_iter()
        .map(|c| c.name)
        .collect::<Vec<_>>();
    let default = native_proof_cases(None).unwrap();
    assert_eq!(default.iter().map(|c| c.name).collect::<Vec<_>>(), expected);
    let full = native_proof_cases(Some("full")).unwrap();
    assert_eq!(full.iter().map(|c| c.name).collect::<Vec<_>>(), expected);
    let smoke = native_proof_cases(Some("smoke")).unwrap();
    assert_eq!(
        smoke.iter().map(|c| c.name).collect::<Vec<_>>(),
        ["authenticated-ask-smoke"]
    );
    assert_eq!(smoke[0].sources, ["<urn:s> <urn:p> <urn:o> ."]);
    assert!(native_proof_cases(Some("other")).is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn n0_native_proof_profile_matches_the_engine_and_refuses_altered_answers() {
    let Some(gate) = support::gate(
        "n0_native_proof_profile_matches_the_engine_and_refuses_altered_answers",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(temp.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let profile = match std::env::var("SPARQ_NOIR_QUERY_PROOF_PROFILE") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => panic!("invalid native proof profile"),
    };
    let case_bounds = |case: &fixture_support::N0Case| Bounds {
        credentials: case.sources.len() as u32,
        rows_per_table: if matches!(case.name, "projection-bag" | "distinct") {
            8
        } else {
            B.rows_per_table
        },
        ..B
    };
    let cases =
        native_proof_cases(profile.as_deref()).expect("native proof profile is full or smoke");
    let mut buckets = BucketPolicy::default();
    for case in &cases {
        buckets.allow_plan(&sparq_zk_query::lower::lower(case.query, case_bounds(case)).unwrap());
    }
    let compiler = compiler.with_bucket_policy(buckets);
    eprintln!(
        "Native proof profile: {}",
        profile.as_deref().unwrap_or("full")
    );
    let store = Store::default();
    for (index, case) in cases.into_iter().enumerate() {
        let bounds = case_bounds(&case);
        let start = std::time::Instant::now();
        let prepared = compiler.prepare(case.query, bounds).unwrap();
        let prepare_seconds = start.elapsed().as_secs_f64();
        let mut data = vec![];
        let mut vocabulary = vec![];
        for (i, source) in case.sources.iter().enumerate() {
            let (_, terms) = fixture_support::dataset(source);
            data.push(authenticated::canonical_sign(source, i as u64));
            vocabulary.extend(terms);
        }
        let request = authenticated_request(
            stored(&prepared, case.query, index as u8 + 1, "urn:verifier", None),
            bounds,
            prepared.verification_key.clone(),
        )
        .unwrap();
        let dataset = sparq_zk_query::credential::assemble_issuer_dataset(
            &data,
            &canonical_policy().trust_members,
            request.digest(),
        )
        .unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&prepared.plan, &dataset, &FixtureEncoder)
                .unwrap();
        // The default graph is the merge of the signed credential documents.
        let source: String = data
            .iter()
            .map(|c| c.credential.document.as_str())
            .collect();
        if case.name != "slice" {
            fixture_support::assert_engine_with_encoder(
                case.query,
                &source,
                &trace.result,
                &FixtureEncoder,
            );
        }
        let start = std::time::Instant::now();
        let presentation = compiler
            .prove(
                &request,
                &data,
                &vocabulary,
                &FixtureEncoder,
                [3; 32],
                || NOW,
            )
            .unwrap_or_else(|e| panic!("{}: {e}", case.name));
        let prove_seconds = start.elapsed().as_secs_f64();
        let mut changed = presentation.clone();
        match &mut changed.result {
            Answer::Construct { ntriples } => ntriples.clear(),
            Answer::Ask(value) => *value = !*value,
            Answer::Select { rows, .. } => {
                rows.pop();
            }
        }
        assert!(
            compiler
                .verify(
                    &request,
                    &changed,
                    &FixtureEncoder,
                    &id("urn:verifier"),
                    &store,
                    || NOW
                )
                .is_err(),
            "{}",
            case.name
        );
        let start = std::time::Instant::now();
        assert_eq!(
            compiler
                .verify(
                    &request,
                    &presentation,
                    &FixtureEncoder,
                    &id("urn:verifier"),
                    &store,
                    || NOW
                )
                .unwrap(),
            presentation.result
        );
        let verify_seconds = start.elapsed().as_secs_f64();
        let artifact_path = temp.path().join("gates.json");
        std::fs::write(
            &artifact_path,
            serde_json::to_vec(&prepared.artifact).unwrap(),
        )
        .unwrap();
        let output = support::live_tool(&gate, "bb")
            .args(["gates", "-s", "ultra_honk", "-t", "noir-recursive", "-b"])
            .arg(&artifact_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let gates: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(gates["functions"][0]["circuit_size"].as_u64().unwrap() > 0);
        if let Some(path) = std::env::var_os("SPARQ_NOIR_QUERY_EVIDENCE") {
            use std::io::Write;
            let record = serde_json::json!({"case":case.name,"query":case.query,"plan":format!("{:#?}",prepared.plan),"prepare_seconds":prepare_seconds,"prove_seconds":prove_seconds,"verify_seconds":verify_seconds,"proof_bytes":presentation.proof.len(),"gates":gates});
            writeln!(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .unwrap(),
                "{record}"
            )
            .unwrap();
        }
    }
    support::complete(gate);
}

#[test]
fn stored_rdf_digest_covers_the_exact_query_key_challenge_and_bounds() {
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B).unwrap();
    let key = vec![1, 2, 3];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let request = |p: &Prepared, q: &str, c: u8, a: &str, b: Bounds| {
        Request::new_operator_fixture(stored(p, q, c, a, None), b, p.verification_key.clone())
            .unwrap()
    };
    let base = request(&prepared, query, 7, "urn:verifier", B);
    assert_eq!(
        base.canonical_rdf(),
        sparq_canon::canonicalize_nquads(base.canonical_rdf()).unwrap()
    );
    use sha2::Digest;
    assert_eq!(
        base.digest(),
        <[u8; 32]>::from(sha2::Sha256::digest(base.canonical_rdf().as_bytes()))
    );
    for other in [
        request(&prepared, "ASK { }", 7, "urn:verifier", B),
        request(&prepared, query, 8, "urn:verifier", B),
        request(&prepared, query, 7, "urn:other", B),
    ] {
        assert_ne!(base.digest(), other.digest());
    }
    let mut different = prepared.clone();
    different.verification_key[0] ^= 1;
    different.descriptor =
        sparq_zk_query::request::descriptor(&different.plan, &different.verification_key).unwrap();
    assert_ne!(
        base.digest(),
        request(&different, query, 7, "urn:verifier", B).digest()
    );
    let bounds = Bounds {
        rows_per_table: 3,
        ..B
    };
    let mut different = prepared.clone();
    different.plan = sparq_zk_query::lower::lower(query, bounds).unwrap();
    different.descriptor =
        sparq_zk_query::request::descriptor(&different.plan, &different.verification_key).unwrap();
    assert_ne!(
        base.digest(),
        request(&different, query, 7, "urn:verifier", bounds).digest()
    );
    assert!(base
        .canonical_rdf()
        .contains("https://w3id.org/sparq/vcq#verificationKey"));
    assert!(base.canonical_rdf().contains("storedRequestEncoding"));
    let mut found = false;
    for quad in oxttl::NQuadsParser::new().for_reader(base.canonical_rdf().as_bytes()) {
        let quad = quad.unwrap();
        if quad.predicate.as_str() == "https://w3id.org/sparq/vcq#parameters" {
            let oxrdf::Term::Literal(literal) = quad.object else {
                panic!("JSON literal")
            };
            let positions: Vec<_> = [
                "bounds",
                "planHash",
                "profile",
                "storedRequest",
                "storedRequestEncoding",
            ]
            .iter()
            .map(|key| literal.value().find(&format!("\"{key}\":")).unwrap())
            .collect();
            assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
            found = true;
        }
    }
    assert!(found);
}

#[test]
fn operator_fixture_requests_refuse_authenticated_proof_routes() {
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B).unwrap();
    let key = vec![1, 2, 3];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let request =
        Request::new_operator_fixture(stored(&prepared, query, 7, "urn:verifier", None), B, key)
            .unwrap();
    let refusal = Error::Unsupported("authenticated issuer policy required".into());
    assert_eq!(request.envelope_inputs().unwrap_err(), refusal);
    assert_eq!(request.issuer_root().unwrap_err(), refusal);

    let work = tempfile::tempdir().unwrap();
    let artifacts = work.path().join("artifacts");
    let compiler = Compiler::new(&artifacts, work.path()).unwrap();
    assert_eq!(
        compiler
            .prove(&request, &[], &[], &FixtureEncoder, [3; 32], || NOW)
            .unwrap_err(),
        refusal
    );
    assert_eq!(
        compiler
            .prove_with_envelope(
                &request,
                &[],
                &[],
                [3; 32],
                &sparq_zk_query::witness::EnvelopeWitness::default(),
                || NOW,
            )
            .unwrap_err(),
        refusal
    );
    let presentation = sparq_zk_query::method::Presentation {
        request_digest: request.digest(),
        input_commitment: [3; 32],
        signature_mode: 0,
        revealed_signatures: vec![],
        result: Answer::Ask(true),
        proof: vec![],
    };
    let store = Store::default();
    assert_eq!(
        compiler
            .verify(
                &request,
                &presentation,
                &FixtureEncoder,
                &id("urn:verifier"),
                &store,
                || NOW,
            )
            .unwrap_err(),
        refusal
    );
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(artifacts).unwrap().count(), 0);
}

fn request_spec(request: &StoredRequest) -> StoredRequestSpec {
    StoredRequestSpec {
        requirements: request.requirements().clone(),
        query: request.query().into(),
        challenge: *request.challenge(),
        audience: request.audience().clone(),
        not_before: request.not_before(),
        not_after: request.not_after(),
        form: request.form(),
        base_iri: request.base_iri().cloned(),
        describe_policy: request.describe_policy().cloned(),
    }
}
fn requirements_spec(r: &QueryRequirements) -> RequirementsSpec {
    RequirementsSpec {
        contract: r.contract(),
        mode: r.mode(),
        authority: r.authority(),
        anchor: r.anchor().copied(),
        source_evidence: Some(r.source_evidence()),
        status: Some(r.status()),
        holder: Some(r.holder()),
        assembly: r.assembly(),
        query_profile: r.query_profile().clone(),
        accepted_suites: r.accepted_suites().to_vec(),
        accepted_mappings: r.accepted_mappings().to_vec(),
        accepted_linking: r.accepted_linking().to_vec(),
        resources: r.resources(),
        methods: r.methods().to_vec(),
    }
}
#[test]
fn draft_profile_refuses_unimplemented_request_obligations_by_name() {
    let plan = sparq_zk_query::lower::lower("ASK {}", B).unwrap();
    let key = vec![1, 2, 3];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let stored = stored(&prepared, "ASK {}", 7, "urn:verifier", None);
    for (name, change) in [
        ("credential suite opening", 0),
        ("credential status envelope", 1),
        ("holder envelope", 2),
        ("dataset assembly", 3),
        ("query mapping and linking profile", 4),
    ] {
        let mut requirements = requirements_spec(stored.requirements());
        match change {
            0 => {
                requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
                requirements.accepted_suites = vec![id("urn:suite")];
            }
            1 => requirements.status = Some(StatusPolicy::Required),
            2 => requirements.holder = Some(HolderPolicy::Required),
            3 => requirements.assembly = DatasetAssembly::CredentialNamedGraphs,
            4 => requirements.query_profile.fragment = id("urn:other"),
            _ => unreachable!(),
        }
        let mut spec = request_spec(&stored);
        spec.requirements = QueryRequirements::new(requirements).unwrap();
        assert_eq!(
            Request::new_operator_fixture(StoredRequest::new(spec).unwrap(), B, key.clone())
                .unwrap_err(),
            Error::Unsupported(name.into())
        );
    }
    let mut spec = request_spec(&stored);
    spec.base_iri = Some(BaseIri::new("urn:base").unwrap());
    assert_eq!(
        Request::new_operator_fixture(StoredRequest::new(spec).unwrap(), B, key.clone())
            .unwrap_err(),
        Error::Excluded("external base IRI".into())
    );
    let mut spec = request_spec(&stored);
    spec.form = QueryForm::Select;
    let mut requirements = requirements_spec(stored.requirements());
    requirements.contract = ResultContract::SelectSequence;
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    assert_eq!(
        Request::new_operator_fixture(StoredRequest::new(spec).unwrap(), B, key.clone())
            .unwrap_err(),
        Error::Invalid("query form and result contract".into())
    );
    let mut spec = request_spec(&stored);
    spec.not_before = u64::MAX - 2;
    spec.not_after = u64::MAX - 1;
    assert_eq!(
        Request::new_operator_fixture(StoredRequest::new(spec).unwrap(), B, key.clone())
            .unwrap_err(),
        Error::Invalid("request validity date".into())
    );
    assert_eq!(
        Request::new_operator_fixture(stored, B, vec![]).unwrap_err(),
        Error::Invalid("verification key".into())
    );
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn shape_cache_reuses_constants_and_invalidates_library_revisions() {
    let Some(gate) = support::gate(
        "shape_cache_reuses_constants_and_invalidates_library_revisions",
        &["nargo", "bb"],
    ) else {
        return;
    };
    fn copy_sources(source: &std::path::Path, destination: &std::path::Path) {
        std::fs::create_dir_all(destination).unwrap();
        for entry in std::fs::read_dir(source).unwrap().map(Result::unwrap) {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() && entry.file_name() != "target" {
                copy_sources(&path, &destination.join(entry.file_name()));
            } else if path.extension().is_some_and(|e| e == "nr")
                || entry.file_name() == "Nargo.toml"
            {
                std::fs::copy(path, destination.join(entry.file_name())).unwrap();
            }
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let zk = temp.path().join("zk");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    for directory in ["noir-query/core", "compose/compose_core", "dual-leaf-v2"] {
        copy_sources(&source.join(directory), &zk.join(directory));
    }
    let cache = temp.path().join("cache");
    let compiler = Compiler::new(&cache, &zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let entries = || {
        std::fs::read_dir(&cache)
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_name().to_string_lossy().starts_with("noir_query_"))
            .count()
    };
    let original = compiler.prepare("ASK {?s <urn:p> ?x}", B).unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&original.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    assert_eq!(entries(), 1);
    let other_constants = compiler.prepare("ASK {?v <urn:q> ?y}", B).unwrap();
    assert_eq!(original.verification_key, other_constants.verification_key);
    assert_eq!(entries(), 1);
    let tighter = compiler
        .prepare(
            "ASK {?s <urn:p> ?x}",
            Bounds {
                rows_per_table: 3,
                ..B
            },
        )
        .unwrap();
    assert_ne!(original.plan.hash(), tighter.plan.hash());
    assert!(
        original.artifact["bytecode"] != tighter.artifact["bytecode"],
        "different bound checks generate different programs"
    );
    assert_eq!(entries(), 2);
    use std::io::Write;
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(zk.join("noir-query/core/src/table.nr"))
            .unwrap(),
        "\n// Library revision fixture."
    )
    .unwrap();
    let revised = compiler.prepare("ASK {?s <urn:p> ?x}", B).unwrap();
    assert_eq!(original.verification_key, revised.verification_key);
    let original_request = authenticated_request(
        stored(&original, "ASK {?s <urn:p> ?x}", 7, "urn:verifier", None),
        B,
        original.verification_key.clone(),
    )
    .unwrap();
    let path = zk.join("noir-query/core/src/ops_core.nr");
    let source = std::fs::read_to_string(&path).unwrap();
    let old = "assert(result == (input.len > 0), \"ASK result\");";
    let new = "assert(result != (input.len > 0), \"ASK result\");";
    assert_eq!(source.matches(old).count(), 1);
    std::fs::write(path, source.replace(old, new)).unwrap();
    let changed = compiler.prepare("ASK {?s <urn:p> ?x}", B).unwrap();
    assert_ne!(original.verification_key, changed.verification_key);
    assert_eq!(entries(), 4);
    assert_eq!(
        compiler
            .prove(
                &original_request,
                &[],
                &[],
                &FixtureEncoder,
                [3; 32],
                || NOW
            )
            .unwrap_err(),
        Error::Invalid("verification key mismatch".into())
    );
    support::complete(gate);
}

#[test]
fn authenticated_issuer_policy_is_part_of_the_canonical_request() {
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B).unwrap();
    let key = vec![1, 2, 3];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", None),
        B,
        key.clone(),
    )
    .unwrap();
    let mut other_root = request.issuer_root().unwrap();
    other_root[31] ^= 1;
    let other = Request::new_authenticated(
        StoredRequest::new(request_spec(request.stored())).unwrap(),
        B,
        key,
        other_root,
    )
    .unwrap();
    assert_ne!(request.digest(), other.digest());
    assert!(request.canonical_rdf().contains("issuerRoot"));
    assert_eq!(
        request.issuer_root().unwrap(),
        sparq_zk_query::envelope_policy::derive(&canonical_policy())
            .unwrap()
            .issuer_root
    );
}

#[test]
fn stored_request_reconstructs_the_verifier_selected_opening_profile() {
    use sparq_zk_query::capacity::OpeningProfile;
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B)
        .unwrap()
        .with_opening_profile(OpeningProfile::Extended);
    let key = vec![37; 8];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::json!({}),
    };
    let mut spec = request_spec(&stored(&prepared, query, 9, "urn:verifier", None));
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.accepted_suites = vec![id(sparq_zk_query::request::SUITE)];
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let stored = StoredRequest::new(spec).unwrap();
    let request = Request::new_authenticated_with_opening_profile(
        stored.clone(),
        B,
        key.clone(),
        authenticated::issuer_root(),
        None,
        OpeningProfile::Extended,
    )
    .unwrap();
    assert_eq!(request.opening_profile(), OpeningProfile::Extended);
    assert_eq!(request.plan().unwrap().hash(), prepared.plan.hash());
    assert!(request.canonical_rdf().contains("openingProfile"));
    let policy = sparq_zk_query::envelope_policy::PolicyInput {
        trust_members: vec![sparq_zk_query::envelope_policy::TrustMember {
            issuer: oxrdf::NamedNode::new_unchecked("urn:issuer"),
            verification_method: oxrdf::NamedNode::new_unchecked("urn:issuer#key"),
            key: sparq_zk::sig::SecretKey::from_seed(19).public_key(),
        }],
        validity_time: Some(1_794_614_400_123),
        ..Default::default()
    };
    let typed_plan =
        prepared
            .plan
            .clone()
            .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures {
                validity: true,
                ..Default::default()
            });
    let mut typed_spec = request_spec(&stored);
    let mut typed_requirements = requirements_spec(&typed_spec.requirements);
    typed_requirements.methods =
        vec![sparq_zk_query::request::descriptor(&typed_plan, &key).unwrap()];
    typed_spec.requirements = QueryRequirements::new(typed_requirements).unwrap();
    let typed = Request::new_authenticated_with_envelope_and_profile(
        StoredRequest::new(typed_spec).unwrap(),
        B,
        key.clone(),
        policy,
        None,
        OpeningProfile::Extended,
    )
    .unwrap();
    assert_eq!(typed.plan().unwrap().hash(), typed_plan.hash());
    assert_ne!(typed.plan().unwrap().hash(), prepared.plan.hash());
    assert_eq!(typed.opening_profile(), OpeningProfile::Extended);
    assert_eq!(typed.envelope_inputs().unwrap().now, 1_794_614_400_123);
    assert_ne!(request.digest(), typed.digest());
    assert_eq!(
        Request::new_authenticated(stored, B, key, authenticated::issuer_root()).unwrap_err(),
        Error::Invalid("method descriptor".into()),
    );
}

#[test]
fn construct_preparation_and_request_use_the_final_projection_bucket() {
    use sparq_zk_compose::driver::ProofArtifacts;
    use sparq_zk_query::{
        driver::{BackendWitness, NativeBackend},
        plan::Plan,
        statement::Layout,
    };
    use std::path::Path;

    // Exercise public preparation without a toolchain. Only accepted plans reach compile.
    struct Admission;
    impl NativeBackend for Admission {
        fn compile(&self, plan: &Plan, _: &Path) -> Result<(serde_json::Value, Vec<u8>), Error> {
            assert_eq!(
                Layout::new(plan).rows,
                3 * plan.result_schema().capacity as usize
            );
            Ok((serde_json::Value::Null, plan.hash().to_vec()))
        }
        fn prove(
            &self,
            _: &Plan,
            _: BackendWitness<'_>,
            _: &Path,
        ) -> Result<ProofArtifacts, Error> {
            unreachable!()
        }
        fn verify(&self, _: &[u8], _: &[u8], _: &[u8], _: &Path) -> Result<bool, Error> {
            unreachable!()
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let compiler = Compiler::native(tmp.path(), Admission).unwrap();
    let query = "CONSTRUCT { <urn:a> <urn:p> ?v . <urn:b> <urn:p> ?v . <urn:c> <urn:p> ?v }
                 WHERE { VALUES ?v { 1 } }";
    let bounds = Bounds {
        rows_per_table: 64,
        ..B
    };
    let prepare = |rows: Option<&[u32]>| {
        compiler.prepare_with_table_rows(
            query,
            bounds,
            None,
            Default::default(),
            Default::default(),
            rows,
        )
    };
    // With three template triples the 32-row projection fits the 128-pair
    // limit. A 64-row projection exceeds it even with small input tables.
    for (projection, pairs) in [([64, 64, 2], 6), ([2, 2, 32], 96)] {
        let prepared = prepare(Some(&projection)).unwrap();
        let stored = authenticated_stored(&stored(&prepared, query, 9, "urn:verifier", None));
        let request = |rows: Option<&[u32]>| {
            Request::new_authenticated_with_envelope_profile_and_table_rows(
                stored.clone(),
                bounds,
                prepared.verification_key.clone(),
                canonical_policy(),
                None,
                Default::default(),
                rows,
            )
        };
        let plan = request(Some(&projection)).unwrap().plan().unwrap();
        assert_eq!(plan.hash(), prepared.plan.hash());
        assert_eq!(Layout::new(&plan).rows, pairs);
        for rows in [None, Some([2, 2, 64].as_slice()), Some([64; 3].as_slice())] {
            let expected = Error::Capacity("CONSTRUCT row-template pairs".into());
            assert_eq!(prepare(rows).unwrap_err(), expected);
            assert_eq!(request(rows).unwrap_err(), expected);
        }
    }
}

#[test]
fn stored_request_reconstructs_per_table_row_bounds() {
    use sparq_zk_query::{capacity::OpeningProfile, plan::EnvelopeFeatures, plan_closed};
    let query = "SELECT ?s WHERE { ?s <urn:p> ?o FILTER NOT EXISTS { ?s <urn:q> ?x } }";
    let ceiling = Bounds {
        rows_per_table: 16,
        ..B
    };
    let lowered = sparq_zk_query::lower::lower(query, ceiling).unwrap();
    let rows = plan_closed::exists_row_bounds(&lowered, 4, 16);
    assert!(rows.contains(&4) && rows.contains(&16), "{rows:?}");
    let shaped = plan_closed::with_row_bounds(lowered, ceiling, &rows).unwrap();
    let key = vec![41; 8];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&shaped, &key).unwrap(),
        plan: shaped,
        verification_key: key.clone(),
        artifact: serde_json::json!({}),
    };
    let mut spec = request_spec(&stored(&prepared, query, 9, "urn:verifier", None));
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.accepted_suites = vec![id(sparq_zk_query::request::SUITE)];
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let stored = StoredRequest::new(spec).unwrap();
    let policy = || sparq_zk_query::envelope_policy::PolicyInput {
        trust_members: vec![sparq_zk_query::envelope_policy::TrustMember {
            issuer: oxrdf::NamedNode::new_unchecked("urn:issuer"),
            verification_method: oxrdf::NamedNode::new_unchecked("urn:issuer#key"),
            key: sparq_zk::sig::SecretKey::from_seed(19).public_key(),
        }],
        ..Default::default()
    };
    let make = |table_rows: Option<&[u32]>| {
        Request::new_authenticated_with_envelope_profile_and_table_rows(
            stored.clone(),
            ceiling,
            key.clone(),
            policy(),
            None,
            OpeningProfile::default(),
            table_rows,
        )
    };
    let request = make(Some(&rows)).unwrap();
    assert_eq!(request.plan().unwrap().hash(), prepared.plan.hash());
    assert_eq!(request.table_row_bounds(), Some(rows.as_slice()));
    assert!(request.canonical_rdf().contains("tableRowBounds"));
    assert_eq!(EnvelopeFeatures::default(), request.envelope_features());
    // A verifier that drops or widens the stored buckets rebuilds a different plan.
    assert_eq!(
        make(None).unwrap_err(),
        Error::Invalid("method descriptor".into())
    );
    assert_eq!(
        make(Some(&vec![16; rows.len()])).unwrap_err(),
        Error::Invalid("method descriptor".into())
    );
    assert_eq!(
        make(Some(&rows[1..])).unwrap_err(),
        Error::Capacity("per-table row bounds".into())
    );
}

#[test]
fn holder_refuses_unlisted_row_buckets_before_proving() {
    use sparq_zk_query::{lower::lower, plan_closed::with_row_bounds};

    let query = "SELECT ?s WHERE { ?s <urn:p> ?o }";
    let make = |query: &str, bounds: Bounds, rows: &[u32]| {
        let plan = with_row_bounds(lower(query, bounds).unwrap(), bounds, rows).unwrap();
        let key = vec![41; 8];
        let prepared = Prepared {
            descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
            plan,
            verification_key: key.clone(),
            artifact: serde_json::Value::Null,
        };
        Request::new_authenticated_with_envelope_profile_and_table_rows(
            authenticated_stored(&stored(&prepared, query, 9, "urn:verifier", None)),
            bounds,
            key,
            canonical_policy(),
            None,
            Default::default(),
            Some(rows),
        )
        .unwrap()
    };

    let allowed = make(query, B, &[2, 4]);
    let swapped = make(query, B, &[4, 2]);
    let other_shape = make("SELECT ?s WHERE { ?s ?p ?o }", B, &[2, 4]);
    let wider = make(
        query,
        Bounds {
            rows_per_table: 5,
            ..B
        },
        &[2, 4],
    );
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&allowed.plan().unwrap());

    // The empty library directory makes any attempt to compile a proving program fail.
    let library = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let compiler = Compiler::new(work.path(), library.path()).unwrap();
    assert_eq!(
        compiler.holder_plan(&allowed).unwrap_err(),
        Error::RowBucketsNotAllowed
    );
    let compiler = compiler.with_bucket_policy(buckets);
    let approved_plan = compiler.holder_plan(&allowed).unwrap();
    assert_eq!(
        approved_plan
            .nodes()
            .iter()
            .map(|node| node.output.capacity)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    sparq_zk_query::codegen::generate(&approved_plan).unwrap();
    assert_eq!(approved_plan.hash(), wider.plan().unwrap().hash());

    let clock = || panic!("holder refusal must precede the proof clock");
    for denied in [&swapped, &other_shape, &wider] {
        assert_eq!(
            compiler
                .prove(denied, &[], &[], &FixtureEncoder, [3; 32], clock)
                .unwrap_err(),
            Error::RowBucketsNotAllowed
        );
        assert_eq!(
            compiler
                .prove_with_envelope(
                    denied,
                    &[],
                    &[],
                    [3; 32],
                    &sparq_zk_query::witness::EnvelopeWitness::default(),
                    clock,
                )
                .unwrap_err(),
            Error::RowBucketsNotAllowed
        );
    }
    assert_eq!(work.path().read_dir().unwrap().count(), 0);

    assert!(matches!(
        compiler.prove(&allowed, &[], &[], &FixtureEncoder, [3; 32], clock),
        Err(Error::Infrastructure(_))
    ));

    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&approved_plan);
    buckets.allow_plan(&swapped.plan().unwrap());
    let compiler = compiler.with_bucket_policy(buckets);
    assert_eq!(compiler.holder_plan(&allowed).unwrap(), approved_plan);
    assert_eq!(
        compiler.holder_plan(&swapped).unwrap(),
        swapped.plan().unwrap()
    );
    assert_eq!(
        compiler.holder_plan(&other_shape).unwrap_err(),
        Error::RowBucketsNotAllowed
    );
}

#[test]
fn holder_defaults_to_the_catalogue_row_policy() {
    let query = "ASK {}";
    let make = |rows_per_table| {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 2,
            rows_per_table,
        };
        let plan = sparq_zk_query::lower::lower(query, bounds).unwrap();
        let key = vec![41; 8];
        let prepared = Prepared {
            descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
            plan,
            verification_key: key.clone(),
            artifact: serde_json::Value::Null,
        };
        authenticated_request(
            stored(&prepared, query, 9, "urn:verifier", None),
            bounds,
            key,
        )
        .unwrap()
    };
    let allowed = make(1);
    let denied = make(2);
    let allowed_plan = allowed.plan().unwrap();
    assert_ne!(allowed_plan.hash(), denied.plan().unwrap().hash());
    let work = tempfile::tempdir().unwrap();
    let compiler = Compiler::new(work.path(), work.path()).unwrap();
    assert_eq!(compiler.holder_plan(&allowed).unwrap(), allowed_plan);
    assert_eq!(
        compiler
            .prove(&denied, &[], &[], &FixtureEncoder, [3; 32], || NOW)
            .unwrap_err(),
        Error::RowBucketsNotAllowed
    );
    let compiler = compiler.with_bucket_policy(BucketPolicy::default());
    assert_eq!(
        compiler.holder_plan(&allowed).unwrap_err(),
        Error::RowBucketsNotAllowed
    );
}

#[test]
fn compiler_is_unwind_safe() {
    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}

    assert_unwind_safe::<Compiler>();
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn holder_keeps_interpreter_capacity_details_local() {
    use std::sync::Arc;

    let Some(gate) = support::gate(
        "holder_keeps_interpreter_capacity_details_local",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(work.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let query = "SELECT ?s WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y }";
    let buckets = [4, 2, 4, 4];
    let prepared = compiler
        .prepare_with_table_rows(
            query,
            B,
            None,
            Default::default(),
            Default::default(),
            Some(&buckets),
        )
        .unwrap();
    let request = Request::new_authenticated_with_envelope_profile_and_table_rows(
        authenticated_stored(&stored(&prepared, query, 9, "urn:verifier", None)),
        B,
        prepared.verification_key,
        canonical_policy(),
        None,
        Default::default(),
        Some(&buckets),
    )
    .unwrap();
    let mut policy = BucketPolicy::default();
    policy.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(policy);
    let cases = [
        (5, 0, "operator output"),
        (1, 3, "per-table operator output"),
        (3, 2, "join output"),
    ];
    let credentials = cases.map(|(p, q, _)| {
        let graph: String = [("p", p), ("q", q)]
            .into_iter()
            .flat_map(|(predicate, count)| {
                (0..count).map(move |i| format!("<urn:s> <urn:{predicate}> <urn:o{i}> .\n"))
            })
            .collect();
        [authenticated::canonical_sign(&graph, 0)]
    });
    let check = |compiler: &Compiler| {
        for data in &credentials {
            let error = compiler
                .prove(&request, data, &[], &FixtureEncoder, [3; 32], || NOW)
                .unwrap_err();
            assert_eq!(error, Error::EvaluationCapacity);
            assert_eq!(error.to_string(), "capacity refusal");
        }
    };
    check(&compiler);
    let diagnostics = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&diagnostics);
    let compiler = compiler.with_capacity_diagnostics(move |reason| {
        captured.lock().unwrap().push(reason.to_owned());
    });
    check(&compiler);
    assert_eq!(
        *diagnostics.lock().unwrap(),
        cases.map(|(_, _, detail)| detail)
    );
    support::complete(gate);
}

#[test]
fn authenticated_request_admits_and_binds_typed_envelope_properties() {
    use sparq_zk_query::statement::EnvelopeInputs;
    let plan = sparq_zk_query::lower::lower("ASK {}", B)
        .unwrap()
        .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures::ALL);
    let key = vec![1, 2, 3];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let base = stored(&prepared, "ASK {}", 7, "urn:verifier", None);
    let mut requirements = requirements_spec(base.requirements());
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.accepted_suites = vec![id(sparq_zk_query::request::SUITE)];
    requirements.holder = Some(HolderPolicy::Required);
    requirements.status = Some(StatusPolicy::Required);
    let mut spec = request_spec(&base);
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let stored = StoredRequest::new(spec).unwrap();
    let mut policy = EnvelopeInputs::issuer_only(authenticated::issuer_root());
    policy.holder_required = true;
    policy.status_required = true;
    policy.validity_required = true;
    policy.now = 1u64 << 40;
    policy.freshness_required = true;
    policy.earliest_created = 1u64 << 39;
    policy.snapshot_root[31] = 7;
    let request = Request::new_authenticated_with_policy(
        stored.clone(),
        B,
        key.clone(),
        policy.clone(),
        None,
    )
    .unwrap();
    assert_eq!(request.envelope_inputs().unwrap(), policy);
    assert_eq!(
        request.plan().unwrap().canonical_bytes(),
        prepared.plan.canonical_bytes()
    );
    let mut altered = policy.clone();
    altered.earliest_created += 1;
    let other =
        Request::new_authenticated_with_policy(stored.clone(), B, key.clone(), altered, None)
            .unwrap();
    assert_ne!(request.digest(), other.digest());
    assert!(request.canonical_rdf().contains("envelopeFeatures"));
    assert_eq!(
        request.envelope_features(),
        sparq_zk_query::plan::EnvelopeFeatures::ALL
    );
    for consumer in ["validity", "freshness"] {
        let mut dropped = policy.clone();
        if consumer == "validity" {
            dropped.validity_required = false;
            dropped.now = 0;
        } else {
            dropped.freshness_required = false;
            dropped.earliest_created = 0;
        }
        assert_eq!(
            Request::new_authenticated_with_policy(stored.clone(), B, key.clone(), dropped, None)
                .unwrap_err(),
            Error::Invalid("method descriptor".into())
        );
    }
    let mut altered = policy;
    altered.holder_required = false;
    assert_eq!(
        Request::new_authenticated_with_policy(stored, B, key, altered, None).unwrap_err(),
        Error::Invalid("request and envelope policy".into())
    );
}

#[test]
fn request_admission_refuses_a_present_empty_holder_issuer_list() {
    let plan = sparq_zk_query::lower::lower("ASK {}", B)
        .unwrap()
        .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures {
            holder: true,
            ..Default::default()
        });
    let key = b"request-admission-fixture".to_vec();
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let mut spec = request_spec(&stored(&prepared, "ASK {}", 1, "urn:receiver", None));
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.holder = Some(HolderPolicy::Required);
    requirements.accepted_suites = vec![id(sparq_zk_query::request::SUITE)];
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let stored = StoredRequest::new(spec).unwrap();
    let mut policy = sparq_zk_query::statement::EnvelopeInputs::issuer_only([7; 32]);
    policy.holder_required = true;
    assert!(Request::new_authenticated_with_policy(
        stored.clone(),
        B,
        key.clone(),
        policy.clone(),
        None
    )
    .is_ok());
    policy.holder_issuers_present = true;
    assert_eq!(
        Request::new_authenticated_with_policy(stored, B, key, policy, None).unwrap_err(),
        Error::Invalid("empty holder issuer list".into())
    );
}

#[test]
fn request_derives_canonical_policy_roots_and_exact_millisecond_words() {
    use oxrdf::NamedNode;
    use sparq_zk_query::envelope_policy::{
        self, AcceptedSnapshots, HolderBinding, PolicyInput, TrustMember,
    };
    let plan = sparq_zk_query::lower::lower("ASK {}", B)
        .unwrap()
        .with_envelope_features(sparq_zk_query::plan::EnvelopeFeatures::ALL);
    let key = b"typed-envelope-fixture".to_vec();
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let mut spec = request_spec(&stored(&prepared, "ASK {}", 1, "urn:receiver", None));
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.source_evidence = Some(SourceEvidence::IssuerAuthenticated);
    requirements.holder = Some(HolderPolicy::Required);
    requirements.status = Some(StatusPolicy::Required);
    requirements.accepted_suites = vec![id(sparq_zk_query::request::SUITE)];
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let stored = StoredRequest::new(spec).unwrap();
    let issuer = NamedNode::new("urn:issuer").unwrap();
    let mut policy = PolicyInput {
        trust_members: vec![TrustMember {
            issuer: issuer.clone(),
            verification_method: NamedNode::new("urn:issuer#key").unwrap(),
            key: sparq_zk::sig::SecretKey::from_seed(19).public_key(),
        }],
        holder_binding: Some(HolderBinding {
            issuers: Some(vec![issuer.clone()]),
        }),
        accepted_snapshots: Some(AcceptedSnapshots {
            digests: vec![sparq_zk_query::statement::number(7)],
            allow_missing: false,
        }),
        validity_time: Some(1_794_614_400_123),
        earliest_created: Some(1_794_528_000_456),
    };
    let request = Request::new_authenticated_with_envelope(
        stored.clone(),
        B,
        key.clone(),
        policy.clone(),
        None,
    )
    .unwrap();
    let expected = envelope_policy::public_words(&policy).unwrap();
    let words_request = Request::new_authenticated_with_policy(
        stored.clone(),
        B,
        key.clone(),
        envelope_policy::derive(&policy).unwrap().into(),
        None,
    )
    .unwrap();
    assert_eq!(request.canonical_rdf(), words_request.canonical_rdf());
    assert_eq!(request.digest(), words_request.digest());
    assert_eq!(
        request.envelope_inputs().unwrap().words().unwrap(),
        expected
    );
    assert_eq!(request.envelope_inputs().unwrap().now, 1_794_614_400_123);
    assert_eq!(
        request.envelope_inputs().unwrap().earliest_created,
        1_794_528_000_456
    );
    assert_eq!(request.envelope_inputs().unwrap().issuer_depth, 0);
    policy.trust_members.push(policy.trust_members[0].clone());
    policy
        .holder_binding
        .as_mut()
        .unwrap()
        .issuers
        .as_mut()
        .unwrap()
        .push(issuer);
    let canonical = Request::new_authenticated_with_envelope(
        stored.clone(),
        B,
        key.clone(),
        policy.clone(),
        None,
    )
    .unwrap();
    assert_eq!(request.digest(), canonical.digest());
    policy.validity_time = policy.validity_time.map(|v| v + 1);
    let altered = Request::new_authenticated_with_envelope(
        stored.clone(),
        B,
        key.clone(),
        policy.clone(),
        None,
    )
    .unwrap();
    assert_ne!(request.digest(), altered.digest());
    assert_eq!(
        request.envelope_inputs().unwrap().words().unwrap(),
        expected
    );
    policy.holder_binding.as_mut().unwrap().issuers = Some(vec![]);
    assert_eq!(
        Request::new_authenticated_with_envelope(stored, B, key, policy, None).unwrap_err(),
        Error::Invalid("empty holder issuer list".into())
    );
}

#[test]
fn canonical_policy_is_wired_to_the_native_program() {
    use oxrdf::NamedNode;
    use sparq_zk_query::envelope_policy::{PolicyInput, TrustMember};
    let plan = sparq_zk_query::lower::lower("ASK {}", B).unwrap();
    let key = b"canonical-policy-refusal-fixture".to_vec();
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key.clone(),
        artifact: serde_json::Value::Null,
    };
    let base = authenticated_request(
        stored(&prepared, "ASK {}", 7, "urn:verifier", None),
        B,
        key.clone(),
    )
    .unwrap();
    let policy = PolicyInput {
        trust_members: (0..(1 << sparq_zk_query::credential::ISSUER_DEPTH))
            .map(|i| TrustMember {
                issuer: NamedNode::new(format!("urn:issuer:{i}")).unwrap(),
                verification_method: NamedNode::new(format!("urn:issuer:{i}#key")).unwrap(),
                key: sparq_zk::sig::SecretKey::from_seed(19).public_key(),
            })
            .collect(),
        ..PolicyInput::default()
    };
    let request =
        Request::new_authenticated_with_envelope(base.stored().clone(), B, key, policy, None)
            .unwrap();
    assert_eq!(
        request.envelope_inputs().unwrap().issuer_depth,
        sparq_zk_query::credential::ISSUER_DEPTH
    );
    let package = sparq_zk_query::codegen::generate(&request.plan().unwrap()).unwrap();
    let source = &package.files[&format!("{}/src/main.nr", package.name)];
    assert!(source.contains("core::ops_core_envelope::select_policy::<0,0,0,0>"));
    assert!(source.contains("core::ops_core_envelope::open_slot"));
    assert!(source.contains("core::ops_core_envelope::check_selected_holders::<0,1>"));
    assert!(!source.contains("open_profile_mode_one"));
}

#[test]
fn native_acceptance_cases_use_the_complete_method_dataset() {
    for case in native_proof_cases(None).unwrap() {
        let bounds = Bounds {
            credentials: case.sources.len() as u32,
            rows_per_table: if matches!(case.name, "projection-bag" | "distinct") {
                8
            } else {
                B.rows_per_table
            },
            ..B
        };
        let plan = sparq_zk_query::lower::lower(case.query, bounds).unwrap();
        let data = case
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| authenticated::canonical_sign(s, i as u64))
            .collect::<Vec<_>>();
        let dataset = sparq_zk_query::credential::assemble_issuer_dataset(
            &data,
            &canonical_policy().trust_members,
            [7; 32],
        )
        .unwrap();
        let trace =
            sparq_zk_query::interp::evaluate_dataset(&plan, &dataset, &FixtureEncoder).unwrap();
        let source: String = data
            .iter()
            .map(|c| c.credential.document.as_str())
            .collect();
        if case.name != "slice" {
            fixture_support::assert_engine_with_encoder(
                case.query,
                &source,
                &trace.result,
                &FixtureEncoder,
            );
        }
    }
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn released_checks_complete_the_native_proof() {
    let Some(gate) = support::gate(
        "released_checks_complete_the_native_proof",
        &["nargo", "bb"],
    ) else {
        return;
    };
    for query in [
        "SELECT DISTINCT ?k (?k = 'a'@en AS ?same)
         WHERE { ?s <urn:p> 1 VALUES ?k { 'a'@en 'b'@en } } ORDER BY DESC(?k)",
        "SELECT DISTINCT ?age (?age >= 2 AS ?adult) (?age AS ?copy) (2 > 1 AS ?yes)
         WHERE { ?s <urn:p> ?age FILTER(1 < 2) } ORDER BY DESC(?age)",
    ] {
        check_native_release(query);
    }
    support::complete(gate);
}

fn check_native_release(query: &str) {
    use sparq_zk_compose::driver::ProgramProver;
    use sparq_zk_query::{codegen, credential, interp, witness};
    let tmp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let crs = std::env::temp_dir().join("sparq_noir_query_crs");
    let compiler = Compiler::new(tmp.path(), &zk).unwrap().with_crs_path(&crs);
    let prepared = compiler.prepare(query, B).unwrap();
    let plan = &prepared.plan;
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", None),
        B,
        prepared.verification_key.clone(),
    )
    .unwrap();
    let data = fixture();
    let terms = &[integer(1), integer(2)];
    let presentation = compiler
        .prove(&request, &data, terms, &FixtureEncoder, [3; 32], || NOW)
        .unwrap();
    let store = Store::default();
    let audience = id("urn:verifier");
    let check = |p: &sparq_zk_query::method::Presentation| {
        compiler.verify(&request, p, &FixtureEncoder, &audience, &store, || NOW)
    };
    for col in 0..plan.released_variables().len() {
        let mut changed = presentation.clone();
        let Answer::Select { rows, .. } = &mut changed.result else {
            unreachable!()
        };
        let reason = if col == 0 {
            rows.reverse();
            "result order"
        } else {
            rows[0][col] = None;
            "released expression"
        };
        assert_eq!(check(&changed).unwrap_err(), Error::Invalid(reason.into()));
    }

    let policy = canonical_policy();
    let evaluate = |digest| {
        let dataset =
            credential::assemble_issuer_dataset(&data, &policy.trust_members, digest).unwrap();
        interp::evaluate_dataset(plan, &dataset, &FixtureEncoder).unwrap()
    };
    let render = |trace: &interp::Trace, digest| {
        witness::prover_toml_enveloped(
            plan,
            &data,
            trace,
            digest,
            [3; 32],
            witness::EnvelopeInput {
                policy: &policy,
                evidence: &Default::default(),
                revealed: None,
            },
        )
        .unwrap()
    };
    let pkg = codegen::generate(plan).unwrap();
    let workspace = fixture_support::Workspace::new(&pkg);
    let prover = ProgramProver::new(&workspace.0, &pkg.name)
        .unwrap()
        .with_crs_path(&crs);
    let digest = request.digest();
    let trace = evaluate(digest);
    let mut changed = trace.clone();
    changed.tables[0].rows.pop().unwrap();
    fixture_support::assert_execution_refused(
        &prover,
        &render(&changed, digest),
        "missing_input",
        "scan completeness or capacity",
    );
    let mut changed = trace.clone();
    let interp::ResultValue::Select { rows, .. } = &mut changed.result else {
        unreachable!()
    };
    rows.pop();
    fixture_support::assert_execution_refused(
        &prover,
        &render(&changed, digest),
        "missing_result",
        "operator length",
    );

    // Both inclusions still hold with a repeated binding. Verify that proof
    // independently, then submit the matching repeated RDF answer.
    let mut changed = trace;
    let table = &mut changed.tables[plan.result_node() as usize].rows;
    table.insert(0, table[0].clone());
    let interp::ResultValue::Select { rows, .. } = &mut changed.result else {
        unreachable!()
    };
    rows.insert(0, rows[0].clone());
    let repeated_answer = Answer::release(&changed.result, plan, terms, &FixtureEncoder).unwrap();
    let proof = prover
        .prove(&render(&changed, digest), tmp.path(), "duplicate")
        .unwrap();
    assert!(prover
        .verify_with(
            &proof.proof,
            &proof.public_inputs,
            &prepared.verification_key,
            tmp.path()
        )
        .unwrap());
    let mut repeated = presentation.clone();
    repeated.proof = proof.proof;
    repeated.result = repeated_answer;
    assert_eq!(
        check(&repeated).unwrap_err(),
        Error::Invalid("duplicate released binding".into())
    );
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(check(&presentation).unwrap(), presentation.result);
}

fn issuer_request(
    prepared: &Prepared,
    query: &str,
    issuers: IssuerPolicy,
    policy: PolicyInput,
) -> Result<Request, Error> {
    Request::new_authenticated_with_issuer_policy(
        authenticated_stored(&stored(prepared, query, 7, "urn:verifier", None)),
        prepared.plan.bounds(),
        prepared.verification_key.clone(),
        policy,
        issuers,
        None,
    )
}

fn referenced(url: &str, content: &[u8]) -> IssuerPolicy {
    use sha2::{Digest, Sha256};
    IssuerPolicy::TrustList {
        url: oxrdf::NamedNode::new(url).unwrap(),
        sha256: Sha256::digest(content).into(),
    }
}

#[test]
fn issuer_policy_binds_reference_and_preserves_listed_bytes() {
    use sparq_zk_query::{issuer_policy::encode_trust_list, statement::hex};
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(query, B).unwrap();
    let key = vec![1];
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &key).unwrap(),
        plan,
        verification_key: key,
        artifact: serde_json::Value::Null,
    };
    let request = |issuers| issuer_request(&prepared, query, issuers, PolicyInput::default());
    let listed = issuer_request(
        &prepared,
        query,
        IssuerPolicy::default(),
        canonical_policy(),
    )
    .unwrap();
    // The digests of a listed policy cover the plan and the method identifier.
    assert_eq!(listed.issuer_policy(), &IssuerPolicy::Listed);
    assert_eq!(
        hex(listed.plan().unwrap().hash()),
        "0x7bcae061c2f0738acb771bf900b0e2f3b1b00118e557532c2928eabed93b7bba"
    );
    assert_eq!(
        hex(listed.digest()),
        "0x67b7c836fa5af670414c3d7bc10d79baf4d9afc0d6ab0f4ba89e1c6d3e38119b"
    );
    let revealed = listed
        .clone()
        .with_signature_mode(SignatureMode::Revealed)
        .unwrap();
    assert_eq!(
        hex(revealed.digest()),
        "0x4bc2d44d01ea6438eeb5076ca54ec1ac224403cab089ebfb0cac635499bbf46c"
    );
    let content = encode_trust_list(&canonical_policy().trust_members);
    let url = "https://example.org/keys";
    let reference = request(referenced(url, &content)).unwrap();
    assert_ne!(listed.digest(), reference.digest());
    assert_ne!(
        reference.digest(),
        request(referenced("https://example.org/v2", &content))
            .unwrap()
            .digest()
    );
    assert_ne!(
        reference.digest(),
        request(referenced(url, b"[]")).unwrap().digest()
    );
    assert_eq!(
        reference.issuer_root().unwrap_err(),
        Error::Invalid("missing issuer evidence".into())
    );
    let resolved = reference.clone().with_issuer_evidence(&content).unwrap();
    assert_eq!(reference.digest(), resolved.digest());
    assert_eq!(resolved.envelope_inputs(), listed.envelope_inputs());
    assert_eq!(resolved.plan(), listed.plan());
    assert_eq!(
        resolved
            .clone()
            .with_signature_mode(SignatureMode::Revealed)
            .unwrap()
            .digest(),
        reference
            .clone()
            .with_signature_mode(SignatureMode::Revealed)
            .unwrap()
            .digest()
    );
    assert!(listed.clone().with_issuer_evidence(&content).is_err());
    for invalid_url in ["urn:list", "https:///list", "https://:80/list"] {
        assert!(request(referenced(invalid_url, &content)).is_err());
    }
    assert!(issuer_request(
        &prepared,
        query,
        referenced(url, &content),
        canonical_policy()
    )
    .is_err());
    let mut changed = content.clone();
    changed.push(b' ');
    assert_eq!(
        reference.with_issuer_evidence(&changed).unwrap_err(),
        Error::Invalid("trust list digest".into())
    );
    for invalid in [b"[]".as_slice(), b"null", br#"[["urn:i","urn:k","00"]]"#] {
        assert!(request(referenced(url, invalid))
            .unwrap()
            .with_issuer_evidence(invalid)
            .is_err());
    }
    let too_many = encode_trust_list(&vec![canonical_policy().trust_members[0].clone(); 17]);
    assert_eq!(
        request(referenced(url, &too_many))
            .unwrap()
            .with_issuer_evidence(&too_many)
            .unwrap_err(),
        Error::Capacity("issuer list entries".into())
    );
    let open = request(IssuerPolicy::Open).unwrap();
    assert_eq!(open.signature_mode(), SignatureMode::Revealed);
    assert_ne!(open.digest(), revealed.digest());
    assert_eq!(open.plan(), listed.plan());
    assert!(open
        .clone()
        .with_signature_mode(SignatureMode::Hidden)
        .is_err());
    assert!(open.issuer_root().is_err());
    assert!(issuer_request(&prepared, query, IssuerPolicy::Open, canonical_policy()).is_err());
    assert_eq!(
        open.clone()
            .with_issuer_evidence(&content)
            .unwrap()
            .digest(),
        open.digest()
    );
}

fn two_issuers() -> [sparq_zk_query::credential::Credential; 2] {
    use sparq_zk::sig;
    [
        authenticated::canonical_sign("<urn:a> <urn:p> <urn:x> .", 0),
        authenticated::canonical_sign_with_key(
            "<urn:b> <urn:q> <urn:y> .",
            1,
            "urn:other",
            "urn:other:key",
            &sig::SecretKey::from_seed(21),
        ),
    ]
}

#[test]
fn open_issuer_evidence_matches_every_revealed_slot_in_order() {
    use sparq_zk_query::{issuer_policy::disclose_issuers, presentation::Presentation};
    let query = "ASK {}";
    let plan = sparq_zk_query::lower::lower(
        query,
        Bounds {
            credentials: 2,
            ..B
        },
    )
    .unwrap();
    let prepared = Prepared {
        descriptor: sparq_zk_query::request::descriptor(&plan, &[1]).unwrap(),
        plan,
        verification_key: vec![1],
        artifact: serde_json::Value::Null,
    };
    let request =
        issuer_request(&prepared, query, IssuerPolicy::Open, PolicyInput::default()).unwrap();
    let mut answer = Presentation {
        request_digest: request.digest(),
        input_commitment: [3; 32],
        signature_mode: SignatureMode::Revealed.word(),
        revealed_signatures: Vec::new(),
        result: Answer::Ask(true),
        proof: Vec::new(),
    };
    assert!(request.revealed_inputs(&answer).is_err());
    let empty = request.clone().with_issuer_evidence(b"[]").unwrap();
    assert!(empty.revealed_inputs(&answer).unwrap().is_some());
    let data = two_issuers();
    let resolved = request
        .with_issuer_evidence(&disclose_issuers(&data).unwrap())
        .unwrap();
    assert!(resolved.revealed_inputs(&answer).is_err());
    answer.revealed_signatures = resolved.disclosed_signatures(&data).unwrap();
    assert!(resolved.revealed_inputs(&answer).unwrap().is_some());
    answer.revealed_signatures.swap(0, 1);
    assert_eq!(
        resolved.revealed_inputs(&answer).unwrap_err(),
        Error::Invalid("open issuer disclosure".into())
    );
    let repeated = [
        authenticated::canonical_sign("<urn:a> <urn:p> <urn:x> .", 0),
        authenticated::canonical_sign("<urn:b> <urn:q> <urn:y> .", 1),
    ];
    let resolved = resolved
        .with_issuer_evidence(&disclose_issuers(&repeated).unwrap())
        .unwrap();
    answer.revealed_signatures = resolved.disclosed_signatures(&repeated).unwrap();
    assert!(resolved.revealed_inputs(&answer).unwrap().is_some());
    answer.revealed_signatures.pop();
    assert!(resolved.revealed_inputs(&answer).is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn issuer_policies_verify_bound_slots_before_consuming_the_challenge() {
    let Some(gate) = support::gate(
        "issuer_policies_verify_bound_slots_before_consuming_the_challenge",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_compose::driver::ProgramProver;
    use sparq_zk_query::{
        credential::assemble_issuer_dataset,
        interp::evaluate_dataset,
        issuer_policy::{disclose_issuers, encode_trust_list},
        statement::{hex, RevealedInputs},
        witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    };
    let tmp = tempfile::tempdir().unwrap();
    let compiler = Compiler::new(
        tmp.path(),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk"),
    )
    .unwrap()
    .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let query = "ASK {?s <urn:p> ?x}";
    let prepared = compiler
        .prepare(
            query,
            Bounds {
                credentials: 2,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
    let plan = &prepared.plan;
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let data = two_issuers();
    let content = disclose_issuers(&data).unwrap();
    let policy = PolicyInput {
        trust_members: data.iter().map(|c| c.trust_member().unwrap()).collect(),
        ..Default::default()
    };
    let url = "https://example.org/list";
    let request =
        |issuers| issuer_request(&prepared, query, issuers, PolicyInput::default()).unwrap();
    let prove =
        |request: &Request| compiler.prove(request, &data, &[], &FixtureEncoder, [3; 32], || NOW);
    let first_only = canonical_policy();
    let incomplete = encode_trust_list(&first_only.trust_members);
    let listed = issuer_request(&prepared, query, IssuerPolicy::Listed, first_only).unwrap();
    for short in [
        listed,
        request(referenced(url, &incomplete))
            .with_issuer_evidence(&incomplete)
            .unwrap(),
    ] {
        assert_eq!(
            prove(&short).unwrap_err(),
            Error::Invalid("issuer authorization set".into())
        );
    }
    let package = sparq_zk_query::codegen::generate(plan).unwrap();
    let workspace = fixture_support::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let audience = id("urn:verifier");
    for issuers in [referenced(url, &content), IssuerPolicy::Open] {
        let stored = request(issuers.clone());
        let holder = stored.clone().with_issuer_evidence(&content).unwrap();
        let digest = stored.digest();
        let dataset = assemble_issuer_dataset(&data, &policy.trust_members, digest).unwrap();
        let trace = evaluate_dataset(plan, &dataset, &FixtureEncoder).unwrap();
        let revealed = (issuers == IssuerPolicy::Open).then(|| {
            let records = holder.disclosed_signatures(&data).unwrap();
            RevealedInputs::verify(&records, &issuers, &policy.trust_members).unwrap()
        });
        let render = |trace: &sparq_zk_query::interp::Trace, digest| {
            prover_toml_enveloped(
                plan,
                &data,
                trace,
                digest,
                [3; 32],
                EnvelopeInput {
                    policy: &policy,
                    evidence: &EnvelopeWitness::default(),
                    revealed: revealed.as_ref(),
                },
            )
            .unwrap()
        };
        let input = render(&trace, digest);
        driver.execute(&input, "honest").unwrap();
        let table = input
            .lines()
            .find(|line| line.starts_with("t0 = "))
            .unwrap();
        let mut cell = trace.tables[0].rows[0][0].enc;
        let original = hex(cell);
        cell[31] ^= 1;
        let changed = input.replace(table, &table.replacen(&original, &hex(cell), 1));
        fixture_support::assert_execution_refused(
            &driver,
            &changed,
            "bad_table",
            "scan completeness or capacity",
        );
        fixture_support::assert_result_refused(&driver, &trace, |changed| render(changed, digest));
        let presentation = prove(&holder).unwrap();
        let verifier = stored.with_issuer_evidence(&content).unwrap();
        let store = Store::default();
        let verify = |p| compiler.verify(&verifier, p, &FixtureEncoder, &audience, &store, || NOW);
        if issuers == IssuerPolicy::Open {
            assert_eq!(
                verify(&presentation),
                Err(Error::Invalid("open issuer decision required".into()))
            );
            let decide = |p, expected: Option<bool>| {
                compiler.verify_with_issuer_decision(
                    &verifier,
                    p,
                    &audience,
                    &store,
                    || NOW,
                    |signers| {
                        let members = [0, 1].map(|i| data[i].trust_member().unwrap());
                        assert_eq!(signers, members);
                        expected.expect("unverified keys must never reach the verifier decision")
                    },
                )
            };
            let mut bad = presentation.clone();
            bad.revealed_signatures.pop();
            assert_eq!(
                decide(&bad, None),
                Err(Error::Invalid("open issuer disclosure".into()))
            );
            let mut bad = presentation.clone();
            bad.result = Answer::Ask(false);
            assert_eq!(
                decide(&bad, None),
                Err(Error::Invalid("query proof".into()))
            );
            assert_eq!(
                decide(&presentation, Some(false)),
                Err(Error::Invalid("open issuer decision rejected".into()))
            );
            assert!(store.0.lock().unwrap().is_empty());
            assert_eq!(
                decide(&presentation, Some(true)).unwrap(),
                Answer::Ask(true)
            );
        } else {
            assert!(presentation.revealed_signatures.is_empty());
            assert_eq!(verify(&presentation).unwrap(), Answer::Ask(true));
        }
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn construct_proof_binds_the_canonical_graph() {
    let Some(gate) = support::gate(
        "construct_proof_binds_the_canonical_graph",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(tmp.path(), &zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let query = "CONSTRUCT { _:n <urn:q> ?s . ?s <urn:r> _:n } WHERE { ?s <urn:p> ?o }";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let prepared = compiler.prepare(query, bounds).unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let request = authenticated_request(
        stored(&prepared, query, 7, "urn:verifier", None),
        bounds,
        prepared.verification_key,
    )
    .unwrap();
    let data = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:b> .",
        0,
    )];
    let mut spec = request_spec(request.stored());
    let mut requirements = requirements_spec(&spec.requirements);
    requirements.resources = ResourceBounds::new(1, 1 << 24).unwrap();
    spec.requirements = QueryRequirements::new(requirements).unwrap();
    let limited = authenticated_request(
        StoredRequest::new(spec).unwrap(),
        bounds,
        request.key().to_vec(),
    )
    .unwrap();
    assert!(matches!(
        compiler.prove(&limited, &data, &[], &FixtureEncoder, [3; 32], || NOW),
        Err(Error::Capacity(reason)) if reason == "released result"
    ));
    let p = compiler
        .prove(&request, &data, &[], &FixtureEncoder, [3; 32], || NOW)
        .unwrap();
    let ntriples = "<urn:a> <urn:r> _:c14n0 .\n_:c14n0 <urn:q> <urn:a> .\n";
    let wire: serde_json::Value = serde_json::from_slice(&p.encoded().unwrap()).unwrap();
    assert_eq!(wire["resultGraph"], ntriples);
    assert!(wire.get("result").is_none());
    let store = Store::default();
    let check = |p: &sparq_zk_query::method::Presentation| {
        compiler.verify(
            &request,
            p,
            &FixtureEncoder,
            &id("urn:verifier"),
            &store,
            || NOW,
        )
    };
    let mut altered = p.clone();
    altered.result = Answer::Construct {
        ntriples: ntriples.replace("urn:a", "urn:b"),
    };
    assert!(check(&altered).is_err());
    assert_eq!(
        check(&p).unwrap(),
        Answer::Construct {
            ntriples: ntriples.into()
        }
    );
    support::complete(gate);
}

#[test]
#[ignore = "requires nargo, bb and, with the provekit feature, the pinned ProveKit CLI"]
fn independent_ask_proofs_and_witness_controls() {
    let Some(gate) = support::gate(
        "independent_ask_proofs_and_witness_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    backend::check_ask();
    support::complete(gate);
}

fn pq_request_round_trip(suite: sparq_zk_query::plan::IssuerSuite) {
    use sparq_merkle_suite::{hbs, mldsa, Fr};
    use sparq_zk_query::{
        credential_pq::{PqCredential, PqPolicy},
        plan::IssuerSuite,
    };
    let query = "ASK { <urn:a> <urn:p> <urn:b> }";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let document = authenticated::canonical_sign("<urn:a> <urn:p> <urn:b> .", 0)
        .credential
        .document;
    let config = sparq_merkle_suite::configuration(
        suite.name(),
        &oxrdf::NamedNode::new_unchecked("urn:method"),
        None,
    );
    let salt = Fr::from(101u64);
    let credential = match suite {
        IssuerSuite::HashBased => {
            let mut signer = sparq_zk::hbs::SecretKey::generate(
                sparq_zk::hbs::Params::SUITE,
                Fr::from(19u64),
                17,
                0,
                |_, _, _| Ok(()),
            )
            .unwrap();
            PqCredential::hash_based(
                hbs::issue(&document, &config, &mut signer, salt).unwrap(),
                signer.public_key(),
            )
        }
        IssuerSuite::MlDsa44 => {
            let signer = mldsa::signing_key([23; 32]);
            PqCredential::ml_dsa(
                mldsa::issue(&document, &config, &signer, salt).unwrap(),
                mldsa::public_key(&signer),
            )
        }
        IssuerSuite::Schnorr => unreachable!(),
    };
    let policy = PqPolicy {
        suite,
        members: vec![credential.trust_member().unwrap()],
        envelope: PolicyInput::default(),
    };
    let work = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    let compiler = Compiler::new(work.path(), zk)
        .unwrap()
        .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"));
    let profile = OpeningProfile::Solid;
    let prepared = compiler
        .prepare_pq(query, bounds, &policy, None, profile, None)
        .unwrap();
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let compiler = compiler.with_bucket_policy(buckets);
    let base = stored(&prepared, query, 7, "urn:verifier", None);
    let spec = stored_for_suite(&base, &format!("urn:sparq:cryptosuite:{}", suite.name()));
    let make = |spec, policy| {
        Request::new_pq(
            spec,
            bounds,
            prepared.verification_key.clone(),
            policy,
            None,
            profile,
            None,
        )
    };
    assert!(make(authenticated_stored(&base), policy.clone()).is_err());
    let request = make(spec.clone(), policy.clone()).unwrap();
    // The request materializes the implicit uniform quad bounds.
    let rebuilt = request.plan().unwrap();
    assert_eq!(rebuilt.canonical_bytes(), prepared.plan.canonical_bytes());
    assert_eq!(
        rebuilt.credential_quad_bounds(),
        prepared.plan.credential_quad_bounds()
    );
    assert_eq!(request.issuer_suite(), suite);
    assert!(request.canonical_rdf().contains("issuerSuite"));
    let opposite = if suite == IssuerSuite::HashBased {
        SignatureMode::Revealed
    } else {
        SignatureMode::Hidden
    };
    assert!(request.clone().with_signature_mode(opposite).is_err());
    let presentation = compiler
        .prove_pq(&request, &[credential], [3; 32], &[], &[], || NOW)
        .unwrap();
    assert_eq!(presentation.result, Answer::Ask(true));
    let store = Store::default();
    let verify = |r: &Request, p: &_| compiler.verify_pq(r, p, &id("urn:verifier"), &store, || NOW);
    let mut changed = presentation.clone();
    if suite == IssuerSuite::HashBased {
        assert!(changed.revealed_signatures.is_empty());
        // There is no released key. Substitute a different verifier-owned key
        // and rebind the request digest so only the proof can reject it.
        let mut other = policy;
        other.members[0].key_word += Fr::from(1u64);
        let request = make(spec, other).unwrap();
        assert_ne!(request.digest(), presentation.request_digest);
        changed.request_digest = request.digest();
        assert_eq!(
            verify(&request, &changed),
            Err(Error::Invalid("query proof".into()))
        );
    } else {
        assert_eq!(changed.revealed_signatures.len(), 1);
        changed.revealed_signatures[0].message[31] ^= 1;
        let invalid = Err(Error::Invalid("revealed credential signature".into()));
        assert_eq!(verify(&request, &changed), invalid);
        changed = presentation.clone();
        changed.revealed_signatures[0].signature[0] ^= 1;
        assert_eq!(verify(&request, &changed), invalid);
        changed = presentation.clone();
        changed.revealed_signatures[0].key[0] ^= 1;
        assert_eq!(
            verify(&request, &changed),
            Err(Error::Invalid("revealed issuer key is untrusted".into()))
        );
        changed.revealed_signatures.clear();
        assert_eq!(
            verify(&request, &changed),
            Err(Error::Invalid("query proof".into()))
        );
    }
    assert_eq!(verify(&request, &presentation).unwrap(), Answer::Ask(true));
    assert!(verify(&request, &presentation).is_err());
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn pq_hash_based_request_round_trip() {
    let Some(gate) = support::gate("pq_hash_based_request_round_trip", &["nargo", "bb"]) else {
        return;
    };
    pq_request_round_trip(sparq_zk_query::plan::IssuerSuite::HashBased);
    support::complete(gate);
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn pq_ml_dsa_request_round_trip() {
    let Some(gate) = support::gate("pq_ml_dsa_request_round_trip", &["nargo", "bb"]) else {
        return;
    };
    pq_request_round_trip(sparq_zk_query::plan::IssuerSuite::MlDsa44);
    support::complete(gate);
}
