//! The routing-set driver's fixtures: the licensing authority's keys, the
//! licence issued under each method's suite and the shop's request. The
//! licence itself is `sparq_vcq_disclosed::fixtures::licence`. Public test
//! data only; keys are generated per run.

use p256::elliptic_curve::Generate;
use rand_core::{OsRng, RngCore};
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_zk_answers::*;
use sparq_zk_query::credential::Credential;

pub const AUDIENCE: &str = "https://wineshop.example/";

pub const SUBJECT_CUTOFF: &str = "2009-05-23";

/// The policy checks and credential count requested for each draft workload.
pub const DRAFTS: [(&str, &[&str], u8); 12] = [
    ("join-absence", &[], 1),
    ("payment-bag", &[], 1),
    ("group-count", &[], 4),
    (
        "age-subject",
        &["validityTime", "holderBinding", "statusPolicy"],
        1,
    ),
    ("age-trust", &["trustList"], 1),
    ("age-validity", &["validityTime"], 1),
    ("age-freshness", &["earliestCreated"], 1),
    ("age-holder", &["holderBinding"], 1),
    ("age-status", &["statusPolicy"], 1),
    ("age-agreed", &["inputCommitment"], 1),
    (
        "age-checked",
        &[
            "trustList",
            "validityTime",
            "earliestCreated",
            "holderBinding",
            "statusPolicy",
        ],
        1,
    ),
    (
        "age-multiple",
        &["validityTime", "earliestCreated", "holderBinding"],
        4,
    ),
];

/// The initial query and result limit. The subject policy rewrites the age query.
pub fn draft_query(id: &str) -> (&'static str, u32) {
    match id {
        "join-absence" => (
            "PREFIX : <urn:payments:> ASK { ?s :account ?a . ?s :amount ?v . FILTER NOT EXISTS { ?s :returned true } }",
            1,
        ),
        "payment-bag" => ("PREFIX : <urn:payments:> SELECT ?v { ?s :amount ?v }", 8),
        "group-count" => (
            "PREFIX : <urn:payments:> SELECT ?g (COUNT(*) AS ?n) { ?s :category ?g } GROUP BY ?g",
            64,
        ),
        _ => (licence::QUERIES[0].query.text, 1),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Full,
    EcdsaSd,
    Bbs,
    ZkRdf,
    ExactG16,
    Circuit,
}

impl Method {
    pub const ALL: [Method; 6] = [
        Method::Full,
        Method::EcdsaSd,
        Method::Bbs,
        Method::ZkRdf,
        Method::ExactG16,
        Method::Circuit,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Method::Full => "full",
            Method::EcdsaSd => "ecdsa-sd",
            Method::Bbs => "bbs",
            Method::ZkRdf => "zkrdf",
            Method::ExactG16 => "exact-g16",
            Method::Circuit => "circuit",
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs()
}

pub fn options() -> Options<'static> {
    Options {
        now: &now,
        salt: None,
    }
}

#[derive(Default)]
pub struct Store(std::sync::Mutex<std::collections::HashSet<Digest>>);

impl ChallengeStore for Store {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        Ok(
            if self.0.lock().expect("unpoisoned").insert(*c.as_bytes()) {
                ChallengeOutcome::Fresh
            } else {
                ChallengeOutcome::AlreadyConsumed
            },
        )
    }
}

pub fn vm(suffix: &str) -> String {
    format!("{}#{suffix}", licence::ISSUER)
}

/// The authority's circuit key. The circuit's default opening profile admits
/// verification method IRIs of at most 32 bytes.
pub const CIRCUIT_VM: &str = "https://licensing.example/k#sn";

/// The licensing authority's keys, one per suite.
pub struct Authority {
    ed25519: sparq_vc::SigningKey,
    p256: p256::ecdsa::SigningKey,
    bbs2023: sparq_zkrdf::bbs::SecretKey,
    zkrdf: sparq_zkrdf::bbs::SecretKey,
    columns: sparq_zk::sig::SecretKey,
    schnorr: sparq_zk::sig::SecretKey,
}

impl Authority {
    pub fn generate() -> Self {
        Self {
            ed25519: sparq_vc::SigningKey::generate(),
            p256: p256::ecdsa::SigningKey::generate(),
            bbs2023: sparq_zkrdf::bbs::SecretKey::generate(),
            zkrdf: sparq_zkrdf::bbs::SecretKey::generate(),
            columns: sparq_zk::sig::SecretKey::generate().expect("column key"),
            schnorr: sparq_zk::sig::SecretKey::generate().expect("Schnorr key"),
        }
    }

    /// The authority's circuit public key.
    pub fn circuit_key(&self) -> sparq_zk::sig::PublicKey {
        self.schnorr.public_key()
    }

    /// The verifier's one-entry key table for `method`.
    pub fn keys(&self, method: Method) -> Vec<IssuerKey> {
        self.keys_for(method, sparq_zkrdf::Profile::Ask)
    }

    pub fn keys_for(&self, method: Method, profile: sparq_zkrdf::Profile) -> Vec<IssuerKey> {
        let key = match profile {
            sparq_zkrdf::Profile::Ask => Key::Bbs,
            sparq_zkrdf::Profile::AskV3 => Key::BbsAskV3,
            sparq_zkrdf::Profile::Matches => Key::BbsMatches,
            sparq_zkrdf::Profile::TypedMatches => Key::BbsTypedMatches,
            sparq_zkrdf::Profile::CompactMatches => Key::BbsCompactMatches,
        };
        let (verification_method, key) = match method {
            Method::Full => (
                vm("ed"),
                Key::Ed25519(self.ed25519.verifying_key().to_bytes()),
            ),
            Method::EcdsaSd => {
                let point = self.p256.verifying_key().to_sec1_point(true);
                (
                    vm("sd"),
                    Key::P256(point.as_bytes().try_into().expect("33 bytes")),
                )
            }
            Method::Bbs => (vm("bbs-2023"), Key::Bbs2023(self.bbs2023.public_key())),
            Method::ZkRdf => (vm("zkrdf"), key(self.zkrdf.public_key())),
            Method::ExactG16 => (vm("columns"), Key::Columns(self.columns.public_key())),
            Method::Circuit => (CIRCUIT_VM.into(), Key::Schnorr(self.schnorr.public_key())),
        };
        vec![IssuerKey {
            issuer: licence::ISSUER.into(),
            verification_method,
            key,
        }]
    }

    pub fn issue_columns(&self, variant: Variant) -> sparq_merkle_suite::columns::Credential {
        let mut salt = [0; 32];
        OsRng.fill_bytes(&mut salt);
        sparq_merkle_suite::columns::issue(
            &licence::document(variant),
            &vm("columns"),
            &self.columns,
            salt,
        )
        .expect("column credential")
    }

    pub fn checked_columns(
        &self,
        doc: &str,
        times: sparq_merkle_suite::columns::ProofTimes,
    ) -> sparq_merkle_suite::columns::Credential {
        let mut salt = [0; 32];
        OsRng.fill_bytes(&mut salt);
        sparq_merkle_suite::columns::issue_with_times(
            doc,
            &vm("columns"),
            &self.columns,
            salt,
            times,
        )
        .expect("checked columns")
    }

    /// Issuer step: the authority signs the licence under `method`'s suite.
    pub fn issue(&self, method: Method, variant: Variant) -> Wallet {
        self.issue_for(method, variant, sparq_zkrdf::Profile::Ask)
    }

    pub fn issue_for(
        &self,
        method: Method,
        variant: Variant,
        profile: sparq_zkrdf::Profile,
    ) -> Wallet {
        let text = licence::document(variant);
        let triples: Vec<oxrdf::Triple> = oxttl::NTriplesParser::new()
            .for_slice(text.as_bytes())
            .collect::<Result<_, _>>()
            .expect("licence parses");
        let mut wallet = Wallet::default();
        match method {
            Method::Full => wallet
                .ed25519
                .push(sign_ed25519(&triples, &vm("ed"), &self.ed25519).expect("signs")),
            Method::EcdsaSd => wallet
                .selective
                .push(sd::issue(&triples, &vm("sd"), None, &self.p256).expect("issues")),
            Method::Bbs => wallet.bbs.push(
                sd::issue_bbs(&triples, &vm("bbs-2023"), None, &self.bbs2023).expect("issues"),
            ),
            Method::ZkRdf => wallet
                .zkrdf
                .push(profile.issue(&self.zkrdf, &text).expect("issues")),
            Method::ExactG16 => wallet.columns.push(
                sparq_zk_exact::Imported::import(&self.issue_columns(variant))
                    .expect("wallet import"),
            ),
            Method::Circuit => {
                let config = sparq_merkle_suite::configuration(
                    sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
                    &oxrdf::NamedNode::new_unchecked(CIRCUIT_VM),
                    None,
                );
                let mut seed = [0; 32];
                OsRng.fill_bytes(&mut seed);
                wallet.circuit.push(Credential {
                    credential: sparq_merkle_suite::poseidon::issue_deterministic(
                        &text,
                        &config,
                        &self.schnorr,
                        &seed,
                    )
                    .expect("issues"),
                    issuer: self.schnorr.public_key(),
                    issuer_index: 0,
                    issuer_siblings: vec![],
                })
            }
        }
        wallet
    }
}

/// A request offering only `declaration`, valid for an hour.
pub fn request(query: &str, keys: &[IssuerKey], declaration: Declaration) -> Request {
    let mut challenge = [0; 32];
    OsRng.fill_bytes(&mut challenge);
    let start = now();
    Request {
        query: query.into(),
        keys: keys.to_vec(),
        modes: vec![declaration.mode],
        methods: vec![declaration],
        challenge,
        audience: AUDIENCE.into(),
        valid_from: start,
        valid_until: start + 3600,
        max_result_size: 64,
        max_presentation_bytes: 1 << 24,
        commitment: None,
        required_checks: vec![],
    }
}

pub fn verifier(store: &Store) -> Verifier<'_> {
    Verifier {
        audience: AUDIENCE,
        now: &now,
        challenges: store,
    }
}

// In-memory benchmark clock and store, shared across the draft samples.
impl sparq_zk_exact::service::AcceptOnce for Store {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> sparq_zk_exact::Result<()> {
        use sparq_zk_exact::Error;
        let mut used = self.0.lock().map_err(|_| Error::Store)?;
        if !(from..=until).contains(&now()) {
            return Err(Error::Window);
        }
        if !used.insert(challenge) {
            return Err(Error::Replay);
        }
        Ok(())
    }
}
