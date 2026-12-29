//! Credentials of a synthetic issuer.

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::{DatasetAuthority, authenticated_rdf as auth};

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const CRED: &str = "https://www.w3.org/2018/credentials#";
const SEC: &str = "https://w3id.org/security#";
pub const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
const ISSUER: &str = "https://payroll.example/";
const METHOD: &str = "https://payroll.example/#key";

pub fn issue(id: usize, claims: &str) -> auth::SignedCredential {
    let document = format!(
        "<urn:vc:{id}> <{TYPE}> <{CRED}VerifiableCredential> .\n<urn:vc:{id}> <{CRED}issuer> <{ISSUER}> .\n<urn:vc:{id}> <{CRED}credentialSubject> <urn:subject:{id}> .\n{claims}"
    );
    let config = format!(
        "_:proof <{TYPE}> <{SEC}DataIntegrityProof> .\n\
         _:proof <{SEC}cryptosuite> \"eddsa-rdfc-2022\"^^<{SEC}cryptosuiteString> .\n\
         _:proof <{SEC}verificationMethod> <{METHOD}> .\n\
         _:proof <{SEC}proofPurpose> <{SEC}assertionMethod> .\n"
    );
    let hash = |text: &str| Sha256::digest(sparq_canon::canonicalize_nquads(text).unwrap());
    let message = [hash(&config), hash(&document)].concat();
    auth::SignedCredential {
        document,
        proof_config: config,
        signature: key().sign(&message).to_bytes().to_vec(),
    }
}

/// A synthetic key for tests.
pub fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// Accepts credentials of the synthetic issuer, one graph for each.
pub fn request(query: String, nonce: [u8; 32]) -> auth::Request {
    let mut policy = auth::Policy::new(vec![auth::AuthorizedKey {
        issuer: ISSUER.into(),
        verification_method: METHOD.into(),
        public_key: key().verifying_key().to_bytes().to_vec(),
    }]);
    policy.mapping = auth::Mapping::VerifiedIssuerGraphs;
    auth::Request {
        version: auth::VERSION,
        query,
        authority: DatasetAuthority::HolderDeclared,
        policy,
        nonce,
    }
}

/// The data of one holder as the engine reads it: one named graph for each credential.
pub fn nquads(credentials: &[auth::SignedCredential]) -> String {
    let mut out = String::new();
    for (i, credential) in credentials.iter().enumerate() {
        for line in credential.document.lines() {
            let triple = line.strip_suffix(" .").expect("a triple");
            out += &format!("{triple} <urn:graph:{i}> .\n");
        }
    }
    out
}
