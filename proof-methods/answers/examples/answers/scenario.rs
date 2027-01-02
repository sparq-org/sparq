use p256::elliptic_curve::Generate;
use rand_core::{OsRng, RngCore};
use sparq_zk_answers::*;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy, EcdsaBounds, OpeningProfile},
    credential::Credential,
    method::Compiler,
};
use std::{
    collections::HashSet,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub const Q1: &str =
    include_str!("../../../../zk/sparql-evaluator/fixtures/paper/q1-ask-payment-returned.rq");
pub const POSITIVE: &str = "PREFIX bank: <https://bank.example/vocab#> ASK { ?p bank:amount ?amount FILTER(?amount > 1300) }";
pub const AMOUNTS: &str = "SELECT ?amount WHERE { ?p <https://bank.example/vocab#amount> ?amount }";
/// Two scans over predicates alone. The record has no refund, so this is false.
pub const REFUND: &str = "PREFIX bank: <https://bank.example/vocab#> ASK { ?p bank:amount ?amount ; bank:refund ?refund }";
/// Two blank nodes with a name each, for the canonical form of an answer.
pub const NAMES: &str = "SELECT ?s ?name WHERE { ?s <urn:name> ?name }";
pub const BYTES: EcdsaBounds = EcdsaBounds {
    document_bytes: 800,
    config_bytes: 416,
};
pub const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 2,
};
pub const AUDIENCE: &str = "https://lender.example/";
pub const ISSUER: &str = "https://bank.example/";
pub const DISCLOSURE_METHODS: [&dyn ProofMethod; 6] = [
    &FullDisclosure,
    &FullDisclosureEcdsa,
    &FullDisclosureMlDsa44,
    &SelectiveDisclosure,
    &SelectiveDisclosureBbs,
    &ZkRdf,
];
pub const VM_SUITES: [VmSuite; 4] = [
    VmSuite::EddsaRdfc2022,
    VmSuite::EcdsaRdfc2019,
    VmSuite::Mldsa44Rdfc2024,
    VmSuite::EddsaSha256Merkle2026,
];

/// Local fixture for the authenticated V5 guest. Deployments approve their own export.
pub fn image_pin(reader: impl std::io::Read) -> [u32; 8] {
    #[derive(serde::Deserialize)]
    struct Pin {
        image_id: [u32; 8],
    }
    serde_json::from_reader::<_, Pin>(reader)
        .expect("parse approved image pin")
        .image_id
}

pub fn example_image() -> [u32; 8] {
    image_pin(
        &include_bytes!("../../../../zk/sparql-evaluator/fixtures/answers-authrdf-pin.json")[..],
    )
}

pub const DOCUMENT: &str = r#"<urn:record> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:record> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .
<urn:record> <https://www.w3.org/2018/credentials#credentialSubject> <urn:account> .
<urn:account> <https://bank.example/vocab#completeFor> "2026-06-01/2026-08-31" .
<urn:account> <https://bank.example/vocab#payment> <urn:payment:2026-07> .
<urn:payment:2026-07> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://bank.example/vocab#Payment> .
<urn:payment:2026-07> <https://bank.example/vocab#paymentStatus> <https://bank.example/vocab#Settled> .
<urn:payment:2026-07> <https://bank.example/vocab#amount> "1310"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

pub fn bank() -> (Wallet, Vec<IssuerKey>) {
    bank_with_p256(&p256::ecdsa::SigningKey::generate())
}

pub fn bank_with_p256(ecdsa: &p256::ecdsa::SigningKey) -> (Wallet, Vec<IssuerKey>) {
    let doc = oxttl::NTriplesParser::new()
        .for_slice(DOCUMENT.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let ed = sparq_vc::SigningKey::generate();
    let mldsa = sparq_vc::MlDsa44SigningKey::generate();
    let merkle = ed25519_dalek::SigningKey::generate(&mut OsRng);
    let bbs_di = sparq_zkrdf::bbs::SecretKey::generate();
    let sd = p256::ecdsa::SigningKey::generate();
    let bbs = sparq_zkrdf::bbs::SecretKey::generate();
    let schnorr = sparq_zk::sig::SecretKey::generate().unwrap();
    let config = sparq_merkle_suite::configuration(
        sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
        &oxrdf::NamedNode::new_unchecked("urn:bank:sn"),
        None,
    );
    let indexed_config = sparq_merkle_suite::configuration(
        sparq_merkle_suite::indexed::NAME,
        &oxrdf::NamedNode::new_unchecked("urn:bank:pos"),
        None,
    );
    let mut seed = [0; 32];
    OsRng.fill_bytes(&mut seed);
    let mut salt = [0; 32];
    OsRng.fill_bytes(&mut salt);
    let ed_credential = sign_ed25519(&doc, "urn:bank:ed", &ed).unwrap();
    let merkle_config = sparq_vc::ProofConfig::new("urn:bank:merkle")
        .to_triples(VmSuite::EddsaSha256Merkle2026.name())
        .unwrap();
    let merkle_config = sparq_canon::canonicalize_triples(&merkle_config)
        .unwrap()
        .to_nquads();
    let wallet = Wallet {
        columns: Vec::new(),
        allow_conditions: false,
        vc_jwt: Vec::new(),
        ed25519: vec![ed_credential],
        mldsa44: vec![sign_mldsa44(&doc, "urn:bank:ml", &mldsa).unwrap()],
        ecdsa: vec![sign_p256(&doc, "urn:bank:ec", ecdsa).unwrap()],
        merkle: vec![
            sparq_proved_evaluator_model::merkle_suite::issue(
                DOCUMENT,
                &merkle_config,
                &merkle,
                salt,
            )
            .unwrap(),
        ],
        bbs: vec![sd::issue_bbs(&doc, "urn:bank:di-bbs", None, &bbs_di).unwrap()],
        selective: vec![sd::issue(&doc, "urn:bank:sd", None, &sd).unwrap()],
        zkrdf: vec![sparq_zkrdf::issue(&bbs, DOCUMENT).unwrap()],
        circuit: vec![Credential {
            credential: sparq_merkle_suite::poseidon::issue_deterministic(
                DOCUMENT, &config, &schnorr, &seed,
            )
            .unwrap(),
            issuer: schnorr.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        }],
        indexed: vec![Credential {
            credential: sparq_merkle_suite::indexed::issue_deterministic(
                DOCUMENT,
                &indexed_config,
                &schnorr,
                &seed,
            )
            .unwrap(),
            issuer: schnorr.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        }],
    };
    let compressed = |key: &p256::ecdsa::SigningKey| {
        key.verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .try_into()
            .unwrap()
    };
    let key = |vm: &str, key| IssuerKey {
        issuer: ISSUER.into(),
        verification_method: vm.into(),
        key,
    };
    (
        wallet,
        vec![
            key("urn:bank:ed", Key::Ed25519(ed.verifying_key().to_bytes())),
            key("urn:bank:sd", Key::P256(compressed(&sd))),
            key("urn:bank:sn", Key::Schnorr(schnorr.public_key())),
            key("urn:bank:pos", Key::IndexedSchnorr(schnorr.public_key())),
            key("urn:bank:bbs", Key::Bbs(bbs.public_key())),
            key("urn:bank:ec", Key::P256Rdfc(compressed(ecdsa))),
            key(
                "urn:bank:merkle",
                Key::Ed25519Merkle(merkle.verifying_key().to_bytes()),
            ),
            key("urn:bank:di-bbs", Key::Bbs2023(bbs_di.public_key())),
            key("urn:bank:ml", Key::MlDsa44(Box::new(mldsa.verifying_key()))),
        ],
    )
}

/// The offers for one cryptosuite. A request lists each method IRI once, so a
/// verifier that accepts several suites sends one request for each.
pub fn for_suite<'a>(methods: &[&'a dyn ProofMethod], suite: &str) -> Vec<&'a dyn ProofMethod> {
    let mut methods = methods.to_vec();
    methods.retain(|m| m.declaration().suite == suite);
    methods
}

pub fn request(query: &str, keys: &[IssuerKey], methods: &[&dyn ProofMethod]) -> Request {
    let mut challenge = [0; 32];
    OsRng.fill_bytes(&mut challenge);
    let start = now();
    Request {
        query: query.into(),
        keys: keys.to_vec(),
        methods: methods.iter().map(|m| m.declaration()).collect(),
        modes: vec![Mode::Hidden, Mode::Revealed],
        challenge,
        audience: AUDIENCE.into(),
        valid_from: start,
        valid_until: start + 3600,
        max_result_size: 2,
        max_presentation_bytes: 1 << 24,
        commitment: None,
        required_checks: vec![],
    }
}

/// Presence needs a positive ASK, so only the positive query is offered it.
pub fn indexed_profile(q: &str) -> OpeningProfile {
    OpeningProfile::Indexed {
        run: if q == NAMES { 2 } else { 1 },
        presence: q == POSITIVE,
    }
}

pub fn compiler(root: &Path, crs: &Path) -> Compiler {
    let mut allowed = BucketPolicy::default();
    for q in [Q1, POSITIVE, AMOUNTS, REFUND, NAMES] {
        let plan = sparq_zk_query::lower::lower(q, BOUNDS).unwrap();
        allowed.allow_plan(&plan);
        allowed.allow_plan(&plan.clone().with_opening_profile(indexed_profile(q)));
        allowed.allow_plan(&plan.with_opening_profile(OpeningProfile::EcdsaRdfc2019(BYTES)));
    }
    Compiler::new(root, Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk"))
        .unwrap()
        .with_crs_path(crs)
        .with_bucket_policy(allowed)
}

// One in-memory verifier for one independent comparison. No production persistence.
#[derive(Default)]
pub struct Store(Mutex<HashSet<Digest>>);
impl ChallengeStore for Store {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(if self.0.lock().unwrap().insert(*c.as_bytes()) {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}
pub fn verifier(store: &Store) -> Verifier<'_> {
    Verifier {
        audience: AUDIENCE,
        now: &now,
        challenges: store,
    }
}
pub fn options() -> Options<'static> {
    Options {
        now: &now,
        salt: None,
    }
}
