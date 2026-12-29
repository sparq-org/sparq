//! One issuance of the base licence per suite, reused across methods.
#[path = "../../../tee/examples/support/local.rs"]
mod local;
#[path = "../measure_routing/fixtures.rs"]
#[allow(dead_code)]
pub mod routing;

use p256::elliptic_curve::Generate;
use rand_core::{OsRng, RngCore};
use routing::{Authority, Method};
use sparq_proved_evaluator_model::merkle_suite;
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_vcq_tee::{confidential_space as cs, protocol};
use sparq_zk_answers::*;
use std::cell::RefCell;

pub const SHARED: [VmSuite; 7] = [
    VmSuite::EddsaRdfc2022,
    VmSuite::EcdsaRdfc2019,
    VmSuite::VcJwtEs256,
    VmSuite::EcdsaSd2023,
    VmSuite::Bbs2023,
    VmSuite::Mldsa44Rdfc2024,
    VmSuite::EddsaSha256Merkle2026,
];

pub fn age() -> &'static str {
    licence::QUERIES
        .iter()
        .find(|q| q.query.id == "age")
        .unwrap()
        .query
        .text
}

pub fn full(suite: VmSuite) -> &'static dyn ProofMethod {
    match suite {
        VmSuite::EddsaRdfc2022 => &FullDisclosure,
        VmSuite::EcdsaRdfc2019 => &FullDisclosureEcdsa,
        VmSuite::VcJwtEs256 => &FullDisclosureVcJwt,
        VmSuite::EcdsaSd2023 => &FullDisclosureEcdsaSd,
        VmSuite::Bbs2023 => &FullDisclosureBbs,
        VmSuite::Mldsa44Rdfc2024 => &FullDisclosureMlDsa44,
        VmSuite::EddsaSha256Merkle2026 => &FullDisclosureMerkle,
    }
}

pub struct Issued {
    pub wallet: Wallet,
    pub keys: Vec<IssuerKey>,
}

impl Issued {
    pub fn routing(authority: &Authority, method: Method) -> Self {
        Self {
            wallet: authority.issue(method, Variant::Base),
            keys: authority.keys(method),
        }
    }

    pub fn shared(authority: &Authority, suite: VmSuite) -> Self {
        let text = licence::document(Variant::Base);
        let triples = oxttl::NTriplesParser::new()
            .for_slice(text.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut wallet = Wallet::default();
        // Kept within the circuit's IRI bound for the P-256 comparison.
        let method = format!("urn:licence:{}", suite.name());
        let key = match suite {
            VmSuite::EddsaRdfc2022 => return Self::routing(authority, Method::Full),
            VmSuite::EcdsaSd2023 => return Self::routing(authority, Method::EcdsaSd),
            VmSuite::Bbs2023 => return Self::routing(authority, Method::Bbs),
            VmSuite::Mldsa44Rdfc2024 => {
                let key = sparq_vc::MlDsa44SigningKey::generate();
                wallet
                    .mldsa44
                    .push(sign_mldsa44(&triples, &method, &key).unwrap());
                Key::MlDsa44(Box::new(key.verifying_key()))
            }
            VmSuite::EddsaSha256Merkle2026 => {
                let key = ed25519_dalek::SigningKey::generate(&mut OsRng);
                let config = sparq_vc::ProofConfig::new(&method)
                    .to_triples(suite.name())
                    .unwrap();
                let config = sparq_canon::canonicalize_triples(&config)
                    .unwrap()
                    .to_nquads();
                let mut salt = [0; 32];
                OsRng.fill_bytes(&mut salt);
                wallet
                    .merkle
                    .push(merkle_suite::issue(&text, &config, &key, salt).unwrap());
                Key::Ed25519Merkle(key.verifying_key().to_bytes())
            }
            VmSuite::EcdsaRdfc2019 | VmSuite::VcJwtEs256 => {
                let key = p256::ecdsa::SigningKey::generate();
                let public = key
                    .verifying_key()
                    .to_sec1_point(true)
                    .as_bytes()
                    .try_into()
                    .unwrap();
                if suite == VmSuite::VcJwtEs256 {
                    wallet
                        .vc_jwt
                        .push(sign_vc_jwt(&licence::payload(), &method, &key).unwrap());
                    Key::Es256(public)
                } else {
                    wallet
                        .ecdsa
                        .push(sign_p256(&triples, &method, &key).unwrap());
                    Key::P256Rdfc(public)
                }
            }
        };
        Self {
            wallet,
            keys: vec![IssuerKey {
                issuer: licence::ISSUER.into(),
                verification_method: method,
                key,
            }],
        }
    }

    pub fn request(&self, method: &dyn ProofMethod) -> Request {
        routing::request(age(), &self.keys, method.declaration())
    }
}

/// Run the Confidential Space workload with the routing fixture's local signer.
struct LocalEnclave(RefCell<cs::TokenAttester<local::LocalSigner>>);

impl Enclave for LocalEnclave {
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

pub fn tee(suite: VmSuite) -> Outcome<TeeAttestation> {
    let (policy, attester) = local::setup();
    Ok(TeeAttestation::confidential_space(policy)?
        .with_suite(suite)
        .with_enclave(Box::new(LocalEnclave(RefCell::new(attester)))))
}
