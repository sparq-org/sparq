//! Platform `gcp-confidential-space`: Google Cloud Confidential Space on a
//! Confidential VM (AMD SEV, or Intel TDX).
//!
//! The workload runs the same relation as the Nitro enclave
//! ([`protocol::evaluate`](crate::protocol::evaluate)) inside the attested
//! container, then asks the Confidential Space launcher for a custom OIDC
//! attestation token over its Unix socket ([`LAUNCHER_SOCKET`], `POST`
//! [`TOKEN_PATH`], body [`TokenRequest`]). The token binds the statement
//! through its `eat_nonce` claim, which carries two nonces ([`token_nonces`]):
//!
//! 1. the lowercase hex of the [statement digest](crate::statement_digest),
//!    the value Nitro carries in `user_data`;
//! 2. the lowercase hex of the request nonce, the value Nitro carries in
//!    `nonce`.
//!
//! Each is 64 bytes, inside the per-nonce bounds of the custom-token API, and
//! two is inside its nonce count. The `proof` member's `attestation` is the
//! compact JWT the launcher returns.
//!
//! The verifier ([`verify`]) checks the token's RS256 signature against a key
//! set the verifier supplies ([`Jwks`]: Google's Confidential Space signing
//! keys, listed at the `jwks_uri` of [`DISCOVERY_URL`]), the issuer, the
//! audience, the validity window and freshness, that the software is
//! Confidential Space on an accepted hardware model, with secure boot, with
//! debugging disabled since boot and on a production image, that the
//! container's image digest is one the verifier accepts (the analogue of
//! PCR0), that the launch replaced neither its command nor its environment,
//! and that `eat_nonce` binds this statement and request. It needs no network
//! access.
//!
//! What the verifier must trust: the token is signed by Google's attestation
//! service, which checks the Confidential VM's hardware report (AMD SEV or
//! Intel TDX) and the measured boot of the Confidential Space image and the
//! container it launched. Trust rests on the hardware vendor, on Google's
//! attestation service and its signing keys, and on the measured image,
//! identified by its digest. As on Nitro, the proof is not zero-knowledge in
//! the cryptographic sense, and the evidence is transferable. RS256 is not a
//! post-quantum signature.

use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};

pub use sparq_attest::confidential_space::{
    Attestation, DEBUG_DISABLED, DISCOVERY_URL, HARDWARE_MODELS, ISSUER, Jwks, LAUNCHER_SOCKET,
    MAX_TOKEN_BYTES, PRODUCTION_SUPPORT_ATTRIBUTE, SOFTWARE_NAME, TOKEN_PATH, TOKEN_TYPE,
    TokenRequest, TrustPolicy, is_image_digest, jwks_uri, stated_image_digest, verify_token,
};

use crate::protocol::Attester;
use crate::{METHOD_VERSION, Rejected, Statement, TeeProof, platform_rejection, statement_digest};

/// The `parameters` platform name.
pub const PLATFORM: &str = "gcp-confidential-space";

/// The two `nonces` of a token request: lowercase hex of `user_data` (the
/// statement digest), then lowercase hex of `nonce` (the request nonce).
pub fn token_nonces(user_data: &[u8; 32], nonce: &[u8; 32]) -> [String; 2] {
    [hex(user_data), hex(nonce)]
}

/// Sends a token request body to the launcher and returns the response body.
pub trait TokenTransport {
    /// # Errors
    /// A description of the transport failure or of the launcher's refusal.
    fn post_token(&mut self, body: &[u8]) -> Result<Vec<u8>, String>;
}

/// [`Attester`] that obtains a custom token from the launcher.
pub struct TokenAttester<T> {
    pub audience: String,
    pub transport: T,
    /// Why the last request failed, for the operator's log.
    pub last_error: Option<String>,
}

impl<T> TokenAttester<T> {
    pub fn new(audience: impl Into<String>, transport: T) -> Self {
        Self {
            audience: audience.into(),
            transport,
            last_error: None,
        }
    }
}

impl<T: TokenTransport> Attester for TokenAttester<T> {
    fn attest(&mut self, user_data: &[u8; 32], nonce: &[u8; 32]) -> Result<Vec<u8>, Rejected> {
        let body = TokenRequest::new(&self.audience, token_nonces(user_data, nonce)).to_json();
        match self.transport.post_token(&body) {
            Ok(token) => {
                let token = token.trim_ascii().to_vec();
                if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
                    self.last_error = Some(format!("token of {} bytes", token.len()));
                    return Err(Rejected(
                        "Confidential Space launcher returned no usable token",
                    ));
                }
                Ok(token)
            }
            Err(error) => {
                self.last_error = Some(error);
                Err(Rejected(
                    "Confidential Space launcher refused the token request",
                ))
            }
        }
    }
}

/// Building block of the verifier: as [`crate::verify`], for a
/// `gcp-confidential-space` proof checked against `policy` at `now_ms`
/// (milliseconds since the Unix epoch).
///
/// Like [`crate::verify`] it is not the protocol entry point: it neither
/// binds an audience, validity window or challenge of a query request nor
/// consumes anything. Verify answers with the `TeeAttestation` method of
/// `sparq-zk-answers`.
///
/// # Errors
/// Another version or platform; a request in another signature mode than
/// hidden; a statement whose request digest does not match `request`; a token
/// that is malformed, not RS256, not signed by a key in `policy.jwks`, from
/// another issuer or for another audience, expired, not yet valid or too old,
/// not from Confidential Space on an accepted hardware model with secure
/// boot, from the debug image (unless `policy.allow_debug_image`), from a
/// container image that is not accepted, from a workload launched with a
/// replaced command or changed environment, or whose `eat_nonce` does not bind
/// this statement and request.
pub fn verify(
    request: &Request,
    statement: &Statement,
    proof: &TeeProof,
    policy: &TrustPolicy,
    now_ms: u64,
) -> Result<Statement, Rejected> {
    verify_attested(request, statement, proof, policy, now_ms).map(|(statement, _)| statement)
}

/// [`verify`], also returning the token's verified [`Attestation`].
///
/// # Errors
/// As [`verify`].
pub fn verify_attested(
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
    let (attestation, nonces) =
        verify_token(&proof.attestation, policy, now_ms).map_err(platform_rejection)?;
    let [digest, nonce] = <[String; 2]>::try_from(nonces)
        .map_err(|_| Rejected("attestation does not carry the statement and request nonces"))?;
    let [expected_digest, expected_nonce] =
        token_nonces(&statement_digest(statement), &request.nonce);
    if digest != expected_digest {
        return Err(Rejected("attestation does not bind the stated statement"));
    }
    if nonce != expected_nonce {
        return Err(Rejected("attestation does not bind the request nonce"));
    }
    Ok((statement.clone(), attestation))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                DIGITS[usize::from(byte >> 4)],
                DIGITS[usize::from(byte & 15)],
            ]
        })
        .map(char::from)
        .collect()
}
