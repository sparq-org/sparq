//! Platform `azure-vbs`: a Windows virtualisation-based-security (VBS)
//! enclave attested by Microsoft Azure Attestation (MAA).
//!
//! The whole relation runs inside the enclave (`vbs/enclave-std`): it evaluates
//! the request over the credentials, computes the
//! [statement digest](crate::statement_digest) and keeps it. The host process
//! asks MAA for a challenge, quotes the TPM's PCRs with its attestation key and
//! assembles the request's `report_signed` member. The enclave parses that
//! member strictly and refuses unless its `rp_data` is
//! BASE64URL(statement digest || request nonce) ([`rp_data`]) for the statement
//! it just evaluated. Only then does it return a VBS attestation report over
//! SHA-512 of the member. MAA checks the TPM quote against the measured-boot
//! log, the VBS report against the secure kernel's identity key recorded in
//! that log, applies the instance's policy, and returns a JWT (the `proof`
//! member's `attestation`) whose `rp_data` and `nonce` claims echo that value
//! and whose `enclave*` claims identify the enclave image.
//!
//! The verifier ([`verify`]) checks the token's RS256 signature against
//! signing keys whose certificates chain to the pinned Microsoft root
//! ([`SigningKeys`]), the issuer, validity and freshness, the policy hash, that
//! VBS was enabled and an enclave report present, that the machine booted
//! normally and without boot debugging, the enclave's author, image and family
//! identifiers and security version, that the enclave is not debuggable, and
//! the `rp_data` binding. The TPM's attestation key must be one MAA validated
//! or one the policy lists. Secure Boot is required unless the policy waives it
//! ([`TrustPolicy`]).
//!
//! [`verify`] checks one token against one nonce and does not consume anything,
//! so a token verifies again until it is `max_age_ms` old. A caller that needs
//! single use accepts each request nonce once.
//!
//! What the verifier must trust: Microsoft's attestation service and its
//! signing keys, the TPM (here an Azure vTPM) and its attestation key, the
//! Windows hypervisor and secure kernel that isolate VTL1, and whoever holds
//! the enclave signing key named by the author identifier. The token identifies
//! the enclave by author, image and family identifiers and a security version.
//! It carries no measurement of the image, so the signer is trusted to sign
//! only images that run this relation and to raise the security version
//! ([`MIN_ENCLAVE_SVN`]) with every change that affects security. RS256, the
//! TPM's RSA quote and the VBS report's RSA-PSS signature are not post-quantum.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use der::{Decode, asn1::UintRef};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sparq_attest::certificate::{key_usage, validate_path};
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};

pub use sparq_vcq_tee_vbs_request::{FAMILY_ID, IMAGE_ID, rp_data};

use crate::confidential_space::Jwks;
use crate::{METHOD_VERSION, Rejected, Statement, TeeProof, platform_rejection, statement_digest};

/// The `parameters` platform name.
pub const PLATFORM: &str = "azure-vbs";
/// Largest token parsed.
pub const MAX_TOKEN_BYTES: usize = 65_536;
/// ENCLAVE_FLAG_FULL_DEBUG_ENABLED | ENCLAVE_FLAG_DYNAMIC_DEBUG_ENABLED |
/// ENCLAVE_FLAG_DYNAMIC_DEBUG_ACTIVE (winnt.h).
pub const ENCLAVE_DEBUG_FLAGS: u64 = 0x7;
/// Lowest enclave security version accepted, whatever the policy says. Version
/// 1 was the prototype, with an earlier interface.
pub const MIN_ENCLAVE_SVN: u64 = sparq_vcq_tee_vbs_request::ENCLAVE_SVN as u64;
/// SHA-256 of the DER of "Microsoft Root Certificate Authority 2011" (SHA-1
/// thumbprint 8f43288ad272f3103b6fb1428485ea3014c0bcfe).
pub const MICROSOFT_ROOT_2011_SHA256: [u8; 32] = [
    0x84, 0x7d, 0xf6, 0xa7, 0x84, 0x97, 0x94, 0x3f, 0x27, 0xfc, 0x72, 0xeb, 0x93, 0xf9, 0xa6, 0x37,
    0x32, 0x0a, 0x02, 0xb5, 0x61, 0xd0, 0xa9, 0x1b, 0x09, 0xe8, 0x7a, 0x78, 0x07, 0xed, 0x7c, 0x61,
];
const MAX_FUTURE_SECS: u64 = 60;

/// Token signing keys of an MAA instance whose certificates chain to a pinned
/// root. There is no way to build one from unchecked keys.
#[derive(Clone, Debug)]
pub struct SigningKeys {
    keys: Jwks,
    /// By key id, the last second at which the key's whole chain is valid.
    /// [`verify_token`] refuses the key after it.
    valid_until: BTreeMap<String, u64>,
}

impl SigningKeys {
    /// Reads `<instance>/certs` and keeps the RSA keys whose `x5c` chain ends
    /// at the certificate with SHA-256 `root_sha256`
    /// ([`MICROSOFT_ROOT_2011_SHA256`]) and is valid at `now_ms`. MAA also lists
    /// a self-signed key for each instance, which is dropped here.
    ///
    /// The root also certifies keys of other Microsoft services, and the chain
    /// does not say which service a key belongs to. Take `certs` only from the
    /// instance itself, over authenticated TLS, never from the holder.
    ///
    /// # Errors
    /// A malformed key set, or no key whose chain passes.
    pub fn from_certs(certs: &[u8], root_sha256: &[u8; 32], now_ms: u64) -> Result<Self, Rejected> {
        let set: serde_json::Value =
            serde_json::from_slice(certs).map_err(|_| Rejected("malformed JSON Web Key Set"))?;
        let keys = set["keys"]
            .as_array()
            .ok_or(Rejected("malformed JSON Web Key Set"))?;
        let mut trusted = Vec::new();
        let mut valid_until = BTreeMap::new();
        for key in keys {
            if let Ok(until) = check_key_chain(key, root_sha256, now_ms / 1000) {
                trusted.push(key);
                if let Some(kid) = key["kid"].as_str() {
                    valid_until.insert(kid.to_owned(), until);
                }
            }
        }
        if trusted.is_empty() {
            return Err(Rejected("no signing key chains to the pinned root"));
        }
        let trusted = serde_json::json!({ "keys": trusted }).to_string();
        Ok(Self {
            keys: Jwks::from_json(trusted.as_bytes()).map_err(platform_rejection)?,
            valid_until,
        })
    }

    /// The ids of the keys that passed.
    pub fn key_ids(&self) -> impl Iterator<Item = &str> {
        self.keys.key_ids()
    }
}

/// Checks one key's `x5c` (leaf first) up to the pinned root: RFC 5280 path
/// validation, `keyCertSign` on each issuing certificate, `digitalSignature` on
/// the leaf, and that the leaf certifies this key's `n` and `e`. Returns the
/// last second at which every certificate below the root is valid.
fn check_key_chain(
    key: &serde_json::Value,
    root_sha256: &[u8; 32],
    now_s: u64,
) -> Result<u64, Rejected> {
    let ders: Vec<Vec<u8>> = key["x5c"]
        .as_array()
        .ok_or(Rejected("signing key has no certificate chain"))?
        .iter()
        .map(|cert| cert.as_str().and_then(|text| STANDARD.decode(text).ok()))
        .collect::<Option<_>>()
        .ok_or(Rejected("malformed signing key certificate"))?;
    let [leaf, intermediates @ .., root] = ders.as_slice() else {
        return Err(Rejected("signing key has no certificate chain"));
    };
    if Sha256::digest(root).as_slice() != root_sha256 {
        return Err(Rejected("signing key chains to another root"));
    }
    validate_path(
        &[
            webpki::ring::RSA_PKCS1_2048_8192_SHA256,
            webpki::ring::RSA_PKCS1_2048_8192_SHA384,
        ],
        root,
        intermediates,
        leaf,
        now_s,
        "signing key certificate is outside its validity",
    )
    .map_err(platform_rejection)?;
    let parse = |der: &Vec<u8>| {
        x509_cert::Certificate::from_der(der)
            .map_err(|_| Rejected("malformed signing key certificate"))
    };
    let until = |cert: &x509_cert::Certificate| {
        let not_after = cert.tbs_certificate.validity.not_after;
        not_after.to_unix_duration().as_secs()
    };
    parse(root).and_then(|root| may_certify(&root))?;
    let leaf = parse(leaf)?;
    let mut valid_until = until(&leaf);
    for issuing in intermediates {
        let issuing = parse(issuing)?;
        may_certify(&issuing)?;
        valid_until = valid_until.min(until(&issuing));
    }
    if !key_usage(&leaf)
        .map_err(platform_rejection)?
        .is_some_and(|usage| usage.digital_signature())
    {
        return Err(Rejected("signing key certificate may not sign tokens"));
    }
    let certified = leaf
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    let malformed = Rejected("malformed signing key");
    let certified = der::asn1::AnyRef::from_der(certified)
        .and_then(|any| {
            any.sequence(|reader| Ok((UintRef::decode(reader)?, UintRef::decode(reader)?)))
        })
        .map_err(|_| malformed.clone())?;
    let member = |name: &str| {
        key[name]
            .as_str()
            .and_then(|text| URL_SAFE_NO_PAD.decode(text).ok())
            .ok_or(malformed.clone())
    };
    let (n, e) = (member("n")?, member("e")?);
    let trimmed = |bytes: &[u8]| {
        let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
        bytes[zeros..].to_vec()
    };
    if certified.0.as_bytes() != trimmed(&n) || certified.1.as_bytes() != trimmed(&e) {
        return Err(Rejected("certificate is for another signing key"));
    }
    Ok(valid_until)
}

fn may_certify(issuing: &x509_cert::Certificate) -> Result<(), Rejected> {
    match key_usage(issuing).map_err(platform_rejection)? {
        Some(usage) if usage.key_cert_sign() => Ok(()),
        _ => Err(Rejected("signing key issuer may not sign certificates")),
    }
}

/// What the `azure-vbs` verifier accepts.
#[derive(Clone, Debug)]
pub struct TrustPolicy {
    /// The instance's signing keys, from [`SigningKeys::from_certs`].
    pub keys: SigningKeys,
    /// The MAA instance URL, the tokens' `iss`.
    pub issuer: String,
    /// BASE64URL(SHA-256(BASE64URL(policy text))), the `x-ms-policy-hash`.
    pub policy_hash: String,
    /// Accepted `enclaveAuthorId` values (BASE64URL), from the signing certificate.
    pub author_ids: Vec<String>,
    /// Lowest accepted `enclaveSvn`; [`MIN_ENCLAVE_SVN`] applies in any case.
    pub min_enclave_svn: u64,
    /// Oldest accepted token, in milliseconds before the verifier's clock.
    pub max_age_ms: u64,
    /// Test only: accept a debuggable enclave (not confidential).
    pub allow_debug_enclave: bool,
    /// Accepted `aikPubHash` values for TPM attestation keys that MAA did not
    /// validate (`aikValidated` false), as it reports for an Azure vTPM key on
    /// the `/attest/Tpm` endpoint. The boot log and so the enclave report are
    /// vouched for by this key, so the verifier has to establish by itself that
    /// it belongs to a genuine TPM: from the key's certificate, checked up to
    /// Azure's vTPM certificate authority, or from the Azure control plane. A
    /// token or a value from the holder does not show that. Empty: accept only
    /// keys that MAA validated.
    pub aik_pub_hashes: Vec<String>,
    /// Test only: accept a machine booted without Secure Boot, as test-signed
    /// enclaves need. The attestation then proves nothing about the enclave
    /// against someone who controls the machine and its test signing key.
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
    pub enclave_svn: u64,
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
    #[serde(rename = "rp_data")]
    rp_data: Option<String>,
    nonce: Option<String>,
    #[serde(rename = "x-ms-policy-hash")]
    policy_hash: Option<String>,
    aik_validated: Option<bool>,
    aik_pub_hash: Option<String>,
    secure_boot_enabled: Option<bool>,
    boot_debugging_disabled: Option<bool>,
    not_safe_mode: Option<bool>,
    #[serde(rename = "notWinPE")]
    not_win_pe: Option<bool>,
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
/// by one of `policy.keys`, from another issuer or policy, outside its
/// validity or too old, without VBS or an enclave report, from an enclave
/// whose identifiers or security version are not accepted or that is
/// debuggable, from a TPM key that is neither validated nor listed, from a
/// machine in safe mode, in WinPE, with boot debugging or without Secure Boot
/// (unless waived), or whose `rp_data` does not bind this statement and nonce.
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
        .keys
        .keys
        .rsa_key(&kid)
        .ok_or(Rejected("attestation token key is not trusted"))?;
    if policy
        .keys
        .valid_until
        .get(&kid)
        .is_none_or(|until| now_ms / 1000 > *until)
    {
        return Err(Rejected("signing key certificate is outside its validity"));
    }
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
    let listed = |value: &Option<String>, list: &[String]| {
        value.as_ref().filter(|v| list.contains(v)).cloned()
    };
    if !aik_validated && listed(&claims.aik_pub_hash, &policy.aik_pub_hashes).is_none() {
        return Err(Rejected(
            "attestation key of the TPM is neither validated nor accepted",
        ));
    }
    if claims.boot_debugging_disabled != Some(true)
        || claims.not_safe_mode != Some(true)
        || claims.not_win_pe != Some(true)
    {
        return Err(Rejected(
            "attestation is not from a normally booted machine",
        ));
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
    let author_id = listed(&claims.enclave_author_id, &policy.author_ids)
        .ok_or(Rejected("enclave author is not accepted"))?;
    if claims.enclave_image_id != Some(URL_SAFE_NO_PAD.encode(IMAGE_ID)) {
        return Err(Rejected("enclave image is not accepted"));
    }
    if claims.enclave_family_id != Some(URL_SAFE_NO_PAD.encode(FAMILY_ID)) {
        return Err(Rejected("enclave family is not accepted"));
    }
    let enclave_svn = claims
        .enclave_svn
        .ok_or(Rejected("attestation lacks the enclave security version"))?;
    if enclave_svn < policy.min_enclave_svn.max(MIN_ENCLAVE_SVN) {
        return Err(Rejected("enclave security version is too old"));
    }
    let bound = claims
        .rp_data
        .ok_or(Rejected("attestation carries no rp_data"))?;
    if claims.nonce.as_ref() != Some(&bound) {
        return Err(Rejected("attestation nonce differs from its rp_data"));
    }
    Ok((
        Attestation {
            key_id: kid,
            issued_at: iat,
            aik_validated,
            secure_boot,
            enclave_flags: flags,
            author_id,
            enclave_svn,
        },
        bound,
    ))
}
