use rand_core::{OsRng, RngCore};
use sparq_zk_answers::*;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy, EcdsaBounds, OpeningProfile},
    credential::Credential,
    ecdsa,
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
pub const DISCLOSURE_METHODS: [&dyn ProofMethod; 3] =
    [&FullDisclosure, &SelectiveDisclosure, &ZkRdf];
// Approved V5 image recorded in research/vc-query-methods.json.
pub const IMAGE: [u32; 8] = [
    2794517044, 4278390001, 1088095536, 53994879, 3259643235, 835127579, 1589380955, 3166477348,
];

const DOCUMENT: &str = r#"<urn:record> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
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
    let doc = oxttl::NTriplesParser::new()
        .for_slice(DOCUMENT.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let ed = sparq_vc::SigningKey::generate();
    let sd = p256::ecdsa::SigningKey::random(&mut OsRng);
    let bbs = sparq_zkrdf::bbs::SecretKey::generate();
    let schnorr = sparq_zk::sig::SecretKey::generate().unwrap();
    let config = "_:proof <https://w3id.org/security#cryptosuite> \"schnorr-poseidon2-merkle-2026\" .\n_:proof <https://w3id.org/security#verificationMethod> <urn:bank:sn> .\n";
    let mut seed = [0; 32];
    OsRng.fill_bytes(&mut seed);
    use p256::ecdsa::signature::Signer;
    let rdfc = p256::ecdsa::SigningKey::random(&mut OsRng);
    let document = sparq_canon::canonicalize_nquads(DOCUMENT).unwrap();
    let method = oxrdf::NamedNode::new("urn:bank:p256").unwrap();
    let proof_config = ecdsa::configuration(&method, None);
    let signature: p256::ecdsa::Signature = rdfc.sign(&ecdsa::hash_data(&document, &proof_config));
    let key = rdfc
        .verifying_key()
        .to_encoded_point(true)
        .as_bytes()
        .try_into()
        .unwrap();
    let wallet = Wallet {
        ecdsa: vec![ecdsa::Credential {
            document,
            proof_config,
            signature: signature.to_bytes().into(),
            key,
        }],
        ed25519: vec![sign_ed25519(&doc, "urn:bank:ed", &ed).unwrap()],
        selective: vec![sd::issue(&doc, "urn:bank:sd", None, &sd).unwrap()],
        zkrdf: vec![sparq_zkrdf::issue(&bbs, DOCUMENT).unwrap()],
        circuit: vec![Credential {
            credential: sparq_merkle_suite::poseidon::issue_deterministic(
                DOCUMENT, config, &schnorr, &seed,
            )
            .unwrap(),
            issuer: schnorr.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        }],
    };
    let rdfc_key = key;
    let key = |vm: &str, key| IssuerKey {
        issuer: ISSUER.into(),
        verification_method: vm.into(),
        key,
    };
    (
        wallet,
        vec![
            key("urn:bank:ed", Key::Ed25519(ed.verifying_key().to_bytes())),
            key(
                "urn:bank:sd",
                Key::P256(
                    sd.verifying_key()
                        .to_encoded_point(true)
                        .as_bytes()
                        .try_into()
                        .unwrap(),
                ),
            ),
            key(method.as_str(), Key::EcdsaRdfc2019(rdfc_key)),
            key("urn:bank:sn", Key::Schnorr(schnorr.public_key())),
            key("urn:bank:bbs", Key::Bbs(bbs.public_key())),
        ],
    )
}

pub fn request(query: &str, keys: &[IssuerKey], methods: &[&dyn ProofMethod]) -> Request {
    let mut challenge = [0; 32];
    OsRng.fill_bytes(&mut challenge);
    let start = now();
    Request {
        query: query.into(),
        keys: keys.to_vec(),
        methods: methods.iter().map(|m| m.declaration()).collect(),
        modes: vec![Mode::Hidden, Mode::Disclosed],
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

pub fn compiler(root: &Path, crs: &Path) -> Compiler {
    let mut allowed = BucketPolicy::default();
    for q in [Q1, POSITIVE, AMOUNTS] {
        let plan = sparq_zk_query::lower::lower(q, BOUNDS).unwrap();
        allowed.allow_plan(&plan);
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
