//! Platform `azure-vbs`: a Windows virtualisation-based-security (VBS)
//! enclave attested by Microsoft Azure Attestation (MAA).
//!
//! The holder's host process asks MAA for a challenge, quotes the TPM's PCRs
//! with its attestation key, and asks the enclave for a VBS attestation report
//! over SHA-512 of the request's `report_signed` member. The enclave first
//! recomputes the [statement digest](crate::statement_digest) from the
//! statement it is given and refuses unless `report_signed.rp_data` is
//! BASE64URL(statement digest || request nonce) ([`rp_data`]). MAA checks the
//! TPM quote against the measured-boot log, the VBS report against the
//! secure kernel's identity key recorded in that log, applies the instance's
//! policy, and returns a JWT (the `proof` member's `attestation`) whose
//! `rp_data` (and `nonce`) claim echoes that value and whose `enclave*`
//! claims identify the enclave image.
//!
//! The verifier ([`verify`]) checks the token's RS256 signature against the
//! instance's signing keys ([`Jwks`], from `<instance>/certs`; the key's
//! certificate chain to the Microsoft root is checked by the caller when it
//! fetches them), the issuer, validity and freshness, the policy hash,
//! that VBS was enabled and an enclave report present, the enclave's author,
//! image and family identifiers, that the enclave is not debuggable, and the
//! `rp_data` binding. Whether the TPM's attestation key was validated by MAA
//! (`aikValidated`) and whether the machine booted with Secure Boot are
//! checked unless the policy explicitly waives them ([`TrustPolicy`]).
//!
//! What the verifier must trust: Microsoft's attestation service and its
//! signing keys, the TPM (here an Azure vTPM) and its attestation key, the
//! Windows hypervisor and secure kernel that isolate VTL1, and the enclave
//! image identified by its author and image identifiers. RS256, the TPM's
//! RSA quote and the VBS report's RSA-PSS signature are not post-quantum.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};

pub use crate::confidential_space::Jwks;
use crate::{METHOD_VERSION, Rejected, Statement, TeeProof, statement_digest};

/// The `parameters` platform name.
pub const PLATFORM: &str = "azure-vbs";
/// Largest token parsed.
pub const MAX_TOKEN_BYTES: usize = 65_536;
/// ENCLAVE_FLAG_FULL_DEBUG_ENABLED | ENCLAVE_FLAG_DYNAMIC_DEBUG_ENABLED |
/// ENCLAVE_FLAG_DYNAMIC_DEBUG_ACTIVE (winnt.h).
pub const ENCLAVE_DEBUG_FLAGS: u64 = 0x7;
const MAX_FUTURE_SECS: u64 = 60;

/// BASE64URL(statement digest || request nonce): the `rp_data` the enclave
/// requires and the token must carry.
pub fn rp_data(digest: &[u8; 32], nonce: &[u8; 32]) -> String {
    let mut bound = [0u8; 64];
    bound[..32].copy_from_slice(digest);
    bound[32..].copy_from_slice(nonce);
    URL_SAFE_NO_PAD.encode(bound)
}

/// What the `azure-vbs` verifier accepts.
#[derive(Clone, Debug)]
pub struct TrustPolicy {
    pub jwks: Jwks,
    /// The MAA instance URL, the tokens' `iss`.
    pub issuer: String,
    /// BASE64URL(SHA-256(BASE64URL(policy text))), the `x-ms-policy-hash`.
    pub policy_hash: String,
    /// Accepted `enclaveAuthorId` values (BASE64URL), from the signing certificate.
    pub author_ids: Vec<String>,
    /// Accepted `enclaveImageId` values (BASE64URL).
    pub image_ids: Vec<String>,
    /// Accepted `enclaveFamilyId` values (BASE64URL).
    pub family_ids: Vec<String>,
    pub min_enclave_svn: u64,
    /// Oldest accepted token, in milliseconds before the verifier's clock.
    pub max_age_ms: u64,
    /// Test only: accept a debuggable enclave (not confidential).
    pub allow_debug_enclave: bool,
    /// Accept a token whose TPM attestation key MAA did not validate
    /// (`aikValidated` false), e.g. an Azure vTPM key on the `/attest/Tpm`
    /// endpoint. The boot log and so the enclave report are then vouched for
    /// by an unvalidated key.
    pub allow_unvalidated_aik: bool,
    /// Accept a machine booted without Secure Boot (needed for test-signed
    /// enclaves, which load only with test signing on).
    pub allow_no_secure_boot: bool,
}

/// What a verified token states, for the verifier's log.
#[derive(Clone, Debug)]
pub struct Attestation {
    pub key_id: String,
    pub issued_at: u64,
    pub aik_validated: bool,
    pub secure_boot: bool,
    pub enclave_flags: u64,
    pub author_id: String,
    pub image_id: String,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
    crit: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claims {
    iss: Option<String>,
    iat: Option<u64>,
    nbf: Option<u64>,
    exp: Option<u64>,
    rp_data: Option<String>,
    nonce: Option<String>,
    #[serde(rename = "x-ms-policy-hash")]
    policy_hash: Option<String>,
    aik_validated: Option<bool>,
    secure_boot_enabled: Option<bool>,
    vbs_enabled: Option<bool>,
    vbs_report_present: Option<bool>,
    enclave_author_id: Option<String>,
    enclave_image_id: Option<String>,
    enclave_family_id: Option<String>,
    enclave_svn: Option<u64>,
    enclave_flags: Option<u64>,
}

/// Verifier side: checks the presentation's `statement` and `proof` against
/// the verifier's stored `request` and `policy` at `now_ms`.
///
/// # Errors
/// Another version or platform; a request not in the hidden signature mode;
/// a statement not bound to `request`; a token that is malformed, not signed
/// by a key of `policy.jwks`, from another issuer or policy, outside its
/// validity or too old, without VBS or an enclave report, from an enclave
/// whose identifiers are not accepted or that is debuggable, with an
/// unvalidated TPM key or without Secure Boot (unless waived), or whose
/// `rp_data` does not bind this statement and nonce.
pub fn verify(
    request: &Request,
    statement: &Statement,
    proof: &TeeProof,
    policy: &TrustPolicy,
    now_ms: u64,
) -> Result<(Statement, Attestation), Rejected> {
    if proof.version != METHOD_VERSION {
        return Err(Rejected("unsupported TEE proof version"));
    }
    if proof.platform != PLATFORM {
        return Err(Rejected("unsupported TEE platform"));
    }
    if request.policy.signature_mode != auth::SignatureMode::Hidden {
        return Err(Rejected(
            "TEE attestation supports the hidden signature mode only",
        ));
    }
    auth::bind_journal(statement, request)?;
    let (attestation, bound) = verify_token(&proof.attestation, policy, now_ms)?;
    if bound != rp_data(&statement_digest(statement), &request.nonce) {
        return Err(Rejected(
            "attestation does not bind the statement and request nonce",
        ));
    }
    Ok((statement.clone(), attestation))
}

/// Checks the token's signature and every claim but the binding, returning
/// the verified facts and the `rp_data` value.
///
/// # Errors
/// As [`verify`], for every check but the binding.
pub fn verify_token(
    token: &[u8],
    policy: &TrustPolicy,
    now_ms: u64,
) -> Result<(Attestation, String), Rejected> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(Rejected("attestation token capacity"));
    }
    let token = std::str::from_utf8(token).map_err(|_| Rejected("attestation is not a JWT"))?;
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(signature_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Rejected("attestation is not a JWT"));
    };
    let header: Header = URL_SAFE_NO_PAD
        .decode(header_b64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or(Rejected("malformed attestation token header"))?;
    if header.alg != "RS256" {
        return Err(Rejected("attestation token is not signed with RS256"));
    }
    if header.crit.is_some() {
        return Err(Rejected("attestation token has a critical header"));
    }
    let kid = header
        .kid
        .ok_or(Rejected("attestation token names no key"))?;
    let (n, e) = policy
        .jwks
        .rsa_key(&kid)
        .ok_or(Rejected("attestation token key is not trusted"))?;
    let signature = URL_SAFE_NO_PAD
        .decode(signature_b64)
        .map_err(|_| Rejected("malformed attestation token signature"))?;
    let signed = &token.as_bytes()[..header_b64.len() + 1 + payload_b64.len()];
    RsaPublicKeyComponents { n, e }
        .verify(&RSA_PKCS1_2048_8192_SHA256, signed, &signature)
        .map_err(|_| Rejected("attestation token signature does not verify"))?;

    let claims: Claims = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or(Rejected("malformed attestation token claims"))?;
    if claims.iss.as_deref() != Some(policy.issuer.as_str()) {
        return Err(Rejected("attestation token is from another issuer"));
    }
    let now = now_ms / 1000;
    let (Some(iat), Some(nbf), Some(exp)) = (claims.iat, claims.nbf, claims.exp) else {
        return Err(Rejected("attestation token lacks iat, nbf or exp"));
    };
    if iat > now.saturating_add(MAX_FUTURE_SECS) || nbf > now.saturating_add(MAX_FUTURE_SECS) {
        return Err(Rejected("attestation token is not yet valid"));
    }
    if exp <= now {
        return Err(Rejected("attestation token has expired"));
    }
    if now.saturating_sub(iat).saturating_mul(1000) > policy.max_age_ms {
        return Err(Rejected("attestation is too old"));
    }
    if claims.policy_hash.as_deref() != Some(policy.policy_hash.as_str()) {
        return Err(Rejected("attestation was issued under another policy"));
    }
    if claims.vbs_enabled != Some(true) || claims.vbs_report_present != Some(true) {
        return Err(Rejected("attestation carries no VBS enclave report"));
    }
    let aik_validated = claims.aik_validated == Some(true);
    if !aik_validated && !policy.allow_unvalidated_aik {
        return Err(Rejected("attestation key of the TPM was not validated"));
    }
    let secure_boot = claims.secure_boot_enabled == Some(true);
    if !secure_boot && !policy.allow_no_secure_boot {
        return Err(Rejected("attestation is not from a secure-booted machine"));
    }
    let flags = claims
        .enclave_flags
        .ok_or(Rejected("attestation lacks enclave flags"))?;
    if flags & ENCLAVE_DEBUG_FLAGS != 0 && !policy.allow_debug_enclave {
        return Err(Rejected("attestation is from a debuggable enclave"));
    }
    let accepted = |value: &Option<String>, list: &[String]| {
        value.as_ref().filter(|v| list.contains(v)).cloned()
    };
    let author_id = accepted(&claims.enclave_author_id, &policy.author_ids)
        .ok_or(Rejected("enclave author is not accepted"))?;
    let image_id = accepted(&claims.enclave_image_id, &policy.image_ids)
        .ok_or(Rejected("enclave image is not accepted"))?;
    accepted(&claims.enclave_family_id, &policy.family_ids)
        .ok_or(Rejected("enclave family is not accepted"))?;
    if claims.enclave_svn.unwrap_or(0) < policy.min_enclave_svn {
        return Err(Rejected("enclave security version is too old"));
    }
    let bound = claims
        .rp_data
        .or(claims.nonce)
        .ok_or(Rejected("attestation carries no rp_data"))?;
    Ok((
        Attestation {
            key_id: kid,
            issued_at: iat,
            aik_validated,
            secure_boot,
            enclave_flags: flags,
            author_id,
            image_id,
        },
        bound,
    ))
}
