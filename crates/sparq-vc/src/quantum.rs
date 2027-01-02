//! W3C Quantum-Resistant Cryptosuites FPWD, sections 2, 3.1 and 3.3.

use crate::did::{mldsa44_multikey, MlDsa44Resolver};
use crate::mldsa::{self, KEY_BYTES, SIGNATURE_BYTES, SUITE};
use crate::proof_options::{check_for_issuance, CheckedProofConfig};
use crate::suite::{check_proof, proof_config_triples};
use crate::{rdfc_hash_data, DataIntegrityProof, ProofConfig, VcError, VerifiedProof, PROOF_TYPE};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ml_dsa::{Keypair, MlDsa44, Signer};
use oxrdf::Triple;
use sha2::Sha256;

/// ML-DSA-44 signing key. Only the public key and its DID are exported.
pub struct MlDsa44SigningKey(ml_dsa::SigningKey<MlDsa44>);

impl MlDsa44SigningKey {
    /// Generate a fresh key from the operating system CSPRNG.
    ///
    /// # Panics
    /// Panics if the operating system cannot supply random bytes.
    pub fn generate() -> Self {
        let mut seed = [0; 32];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut seed);
        Self::from_seed(&seed)
    }

    /// Expand a 32-byte FIPS 204 key-generation seed.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(ml_dsa::SigningKey::from_seed(seed.into()))
    }

    /// Raw FIPS 204 public key without any Multikey prefix.
    pub fn verifying_key(&self) -> [u8; KEY_BYTES] {
        self.0.verifying_key().encode().into()
    }

    /// Bare DID as used in the FPWD verification method.
    pub fn did_key(&self) -> String {
        format!("did:key:{}", mldsa44_multikey(&self.verifying_key()))
    }
}

/// Decode the `u`-prefixed, unpadded base64url [`DataIntegrityProof::proof_value`]
/// of an `mldsa44-rdfc-2024` proof into raw ML-DSA-44 signature bytes.
/// Returns [`VcError::BadProofValue`] for an invalid prefix, encoding or length.
pub fn decode_mldsa44_proof_value(value: &str) -> Result<Vec<u8>, VcError> {
    let bad = || VcError::BadProofValue("expected a base64url ML-DSA-44 signature".into());
    let mut bytes = vec![0; SIGNATURE_BYTES];
    let len = URL_SAFE_NO_PAD
        .decode_slice(value.strip_prefix('u').ok_or_else(bad)?, &mut bytes)
        .map_err(|_| bad())?;
    if len != SIGNATURE_BYTES {
        return Err(bad());
    }
    Ok(bytes)
}

/// Issue a deterministic `mldsa44-rdfc-2024` proof over an RDF graph.
/// Use [`decode_mldsa44_proof_value`] to recover the raw signature from
/// the `u`-prefixed unpadded base64url [`DataIntegrityProof::proof_value`].
pub fn sign_mldsa44(
    triples: &[Triple],
    key: &MlDsa44SigningKey,
    config: &ProofConfig,
) -> Result<DataIntegrityProof, VcError> {
    sign_checked(triples, key, &check_for_issuance(config)?)
}

/// Check the proof options and sign only the store's default graph.
pub fn sign_mldsa44_graph(
    graph: &sparq_core::Graph,
    key: &MlDsa44SigningKey,
    config: &ProofConfig,
) -> Result<DataIntegrityProof, VcError> {
    let checked = check_for_issuance(config)?;
    sign_checked(&sparq_canon::graph_triples(graph)?, key, &checked)
}

fn sign_checked(
    triples: &[Triple],
    key: &MlDsa44SigningKey,
    checked: &CheckedProofConfig<'_>,
) -> Result<DataIntegrityProof, VcError> {
    let data = rdfc_hash_data::<Sha256>(triples, &proof_config_triples(checked, SUITE))?;
    let sig = key
        .0
        .try_sign(&data)
        .map_err(|_| VcError::SignatureInvalid)?;
    Ok(DataIntegrityProof {
        proof_type: PROOF_TYPE.into(),
        cryptosuite: SUITE.into(),
        config: checked.config.clone(),
        proof_value: format!("u{}", URL_SAFE_NO_PAD.encode(sig.encode())),
    })
}

/// Verify an ML-DSA-44 proof using a verifier-supplied resolver.
/// The caller authorizes the issuer and checks freshness and challenge policy.
pub fn verify_mldsa44(
    triples: &[Triple],
    proof: &DataIntegrityProof,
    resolver: &impl MlDsa44Resolver,
) -> Result<VerifiedProof, VcError> {
    verify_checked(triples, proof, resolver, &check_proof(proof, SUITE)?)
}

/// Verify an ML-DSA-44 proof against only the store's default graph.
pub fn verify_mldsa44_graph(
    graph: &sparq_core::Graph,
    proof: &DataIntegrityProof,
    resolver: &impl MlDsa44Resolver,
) -> Result<VerifiedProof, VcError> {
    let checked = check_proof(proof, SUITE)?;
    verify_checked(
        &sparq_canon::graph_triples(graph)?,
        proof,
        resolver,
        &checked,
    )
}

fn verify_checked(
    triples: &[Triple],
    proof: &DataIntegrityProof,
    resolver: &impl MlDsa44Resolver,
    checked: &CheckedProofConfig<'_>,
) -> Result<VerifiedProof, VcError> {
    let key = resolver
        .resolve_mldsa44(proof.verification_method())
        .map_err(VcError::Did)?;
    let sig = decode_mldsa44_proof_value(&proof.proof_value)?;
    let data = rdfc_hash_data::<Sha256>(triples, &proof_config_triples(checked, SUITE))?;
    if !mldsa::verify(&key, &data, &sig) {
        return Err(VcError::SignatureInvalid);
    }
    Ok(VerifiedProof {
        verification_method: proof.verification_method().into(),
        config: proof.config.clone(),
    })
}
