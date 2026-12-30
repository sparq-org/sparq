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

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize};
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};

use crate::protocol::Attester;
use crate::{METHOD_VERSION, Rejected, Statement, TeeProof, statement_digest};

/// The `parameters` platform name.
pub const PLATFORM: &str = "gcp-confidential-space";
/// Issuer of Confidential Space attestation tokens.
pub const ISSUER: &str = "https://confidentialcomputing.googleapis.com";
/// OIDC discovery document of [`ISSUER`]; its `jwks_uri` lists the signing keys.
pub const DISCOVERY_URL: &str =
    "https://confidentialcomputing.googleapis.com/.well-known/openid-configuration";
/// The launcher's socket as mounted in the workload container.
pub const LAUNCHER_SOCKET: &str = "/run/container_launcher/teeserver.sock";
/// The launcher's token endpoint.
pub const TOKEN_PATH: &str = "/v1/token";
/// The custom token type requested.
pub const TOKEN_TYPE: &str = "OIDC";
/// The `swname` of Confidential Space.
pub const SOFTWARE_NAME: &str = "CONFIDENTIAL_SPACE";
/// The `hwmodel` values accepted by default: AMD SEV, AMD SEV-ES, Intel TDX.
pub const HARDWARE_MODELS: [&str; 3] = ["GCP_AMD_SEV", "GCP_AMD_SEV_ES", "GCP_INTEL_TDX"];
/// The `dbgstat` of a production image.
pub const DEBUG_DISABLED: &str = "disabled-since-boot";
/// The `support_attributes` entry a production image carries.
pub const PRODUCTION_SUPPORT_ATTRIBUTE: &str = "STABLE";
/// Largest token parsed.
pub const MAX_TOKEN_BYTES: usize = 16_384;
/// Accepted clock skew for a token dated after the verifier's clock.
const MAX_FUTURE_SECS: u64 = 60;

/// The two `nonces` of a token request: lowercase hex of `user_data` (the
/// statement digest), then lowercase hex of `nonce` (the request nonce).
pub fn token_nonces(user_data: &[u8; 32], nonce: &[u8; 32]) -> [String; 2] {
    [hex(user_data), hex(nonce)]
}

/// The JSON body of a custom token request to the launcher.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenRequest {
    pub audience: String,
    pub token_type: String,
    pub nonces: Vec<String>,
}

impl TokenRequest {
    /// An OIDC token request for `audience` binding `user_data` and `nonce`.
    pub fn new(audience: &str, user_data: &[u8; 32], nonce: &[u8; 32]) -> Self {
        Self {
            audience: audience.into(),
            token_type: TOKEN_TYPE.into(),
            nonces: token_nonces(user_data, nonce).into(),
        }
    }

    /// The request body.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("token request serializes")
    }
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
        let body = TokenRequest::new(&self.audience, user_data, nonce).to_json();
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

/// The `jwks_uri` of an OIDC discovery document for [`ISSUER`].
///
/// # Errors
/// A malformed document, another issuer, or a key-set address that is not
/// HTTPS.
pub fn jwks_uri(discovery: &[u8]) -> Result<String, Rejected> {
    #[derive(Deserialize)]
    struct Discovery {
        issuer: String,
        jwks_uri: String,
    }
    let discovery: Discovery = serde_json::from_slice(discovery)
        .map_err(|_| Rejected("malformed OIDC discovery document"))?;
    if discovery.issuer != ISSUER {
        return Err(Rejected("OIDC discovery document is for another issuer"));
    }
    if !discovery.jwks_uri.starts_with("https://") {
        return Err(Rejected("OIDC key set is not served over HTTPS"));
    }
    Ok(discovery.jwks_uri)
}

/// RS256 verification keys, by key id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Jwk {
    kid: String,
    n: Vec<u8>,
    e: Vec<u8>,
}

impl Jwks {
    /// Parses a JSON Web Key Set, keeping the RSA keys that may verify RS256
    /// signatures (`alg`, if stated, `RS256`; `use`, if stated, `sig`).
    ///
    /// # Errors
    /// Malformed JSON or key material, a repeated key id, or no usable key.
    pub fn from_json(json: &[u8]) -> Result<Self, Rejected> {
        #[derive(Deserialize)]
        struct RawSet {
            keys: Vec<RawKey>,
        }
        #[derive(Deserialize)]
        struct RawKey {
            kty: String,
            kid: Option<String>,
            alg: Option<String>,
            #[serde(rename = "use")]
            usage: Option<String>,
            n: Option<String>,
            e: Option<String>,
        }
        let set: RawSet =
            serde_json::from_slice(json).map_err(|_| Rejected("malformed JSON Web Key Set"))?;
        let mut keys: Vec<Jwk> = Vec::new();
        for key in set.keys {
            if key.kty != "RSA"
                || key.alg.as_deref().is_some_and(|alg| alg != "RS256")
                || key.usage.as_deref().is_some_and(|usage| usage != "sig")
            {
                continue;
            }
            let (Some(kid), Some(n), Some(e)) = (key.kid, key.n, key.e) else {
                return Err(Rejected("JSON Web Key lacks kid, n or e"));
            };
            let decode = |text: &str| {
                URL_SAFE_NO_PAD
                    .decode(text)
                    .map_err(|_| Rejected("malformed JSON Web Key"))
            };
            if keys.iter().any(|known| known.kid == kid) {
                return Err(Rejected("JSON Web Key Set repeats a key id"));
            }
            keys.push(Jwk {
                n: decode(&n)?,
                e: decode(&e)?,
                kid,
            });
        }
        if keys.is_empty() {
            return Err(Rejected("JSON Web Key Set has no RS256 key"));
        }
        Ok(Self { keys })
    }

    /// The key ids, in the set's order.
    pub fn key_ids(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|key| key.kid.as_str())
    }

    /// The modulus and exponent (big-endian) of the key `kid`.
    pub fn rsa_key(&self, kid: &str) -> Option<(&[u8], &[u8])> {
        self.get(kid)
            .map(|key| (key.n.as_slice(), key.e.as_slice()))
    }

    fn get(&self, kid: &str) -> Option<&Jwk> {
        self.keys.iter().find(|key| key.kid == kid)
    }
}

/// What the verifier accepts.
#[derive(Clone, Debug)]
pub struct TrustPolicy {
    /// Signing keys of the issuer.
    pub jwks: Jwks,
    /// Required `iss`; [`ISSUER`].
    pub issuer: String,
    /// Required `aud`: this string, or an array of only this string.
    pub audience: String,
    /// Accepted `submods.container.image_digest` values: `sha256:` and 64
    /// lowercase hexadecimal digits.
    pub image_digests: Vec<String>,
    /// Accepted `hwmodel` values; [`HARDWARE_MODELS`] by default.
    pub hardware_models: Vec<String>,
    /// Oldest accepted token (by `iat`), in milliseconds before the
    /// verifier's clock.
    pub max_age_ms: u64,
    /// Test only: accept a token from the Confidential Space debug image
    /// (debugging enabled, no production support attribute).
    pub allow_debug_image: bool,
}

impl TrustPolicy {
    /// The default policy for `audience` and the approved `image_digests`.
    pub fn new(jwks: Jwks, audience: impl Into<String>, image_digests: Vec<String>) -> Self {
        Self {
            jwks,
            issuer: ISSUER.into(),
            audience: audience.into(),
            image_digests,
            hardware_models: HARDWARE_MODELS.iter().map(|m| (*m).into()).collect(),
            max_age_ms: 5 * 60 * 1000,
            allow_debug_image: false,
        }
    }
}

/// The verified facts of a token, beyond the statement it binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attestation {
    /// `kid` of the key that signed the token.
    pub key_id: String,
    /// `hwmodel`.
    pub hardware_model: String,
    /// `submods.container.image_digest`.
    pub image_digest: String,
    /// `iat`, seconds since the Unix epoch.
    pub issued_at: u64,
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
    let (attestation, nonces) = verify_token(&proof.attestation, policy, now_ms)?;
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

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
    crit: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    iss: Option<String>,
    aud: Option<OneOrMany>,
    exp: Option<u64>,
    nbf: Option<u64>,
    iat: Option<u64>,
    swname: Option<String>,
    hwmodel: Option<String>,
    secboot: Option<bool>,
    dbgstat: Option<String>,
    eat_nonce: Option<OneOrMany>,
    submods: Option<Submods>,
}

#[derive(Deserialize)]
struct Submods {
    container: Option<Container>,
    confidential_space: Option<ConfidentialSpace>,
}

#[derive(Deserialize)]
struct Container {
    image_digest: Option<String>,
    cmd_override: Option<Vec<String>>,
    env_override: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Deserialize)]
struct ConfidentialSpace {
    support_attributes: Option<Vec<String>>,
}

/// Checks the token's signature and every claim but `eat_nonce`, and returns
/// the verified facts and the `eat_nonce` values (empty when absent; one
/// value when the claim is a single string).
///
/// # Errors
/// As [`verify`], for every check but the nonce binding.
pub fn verify_token(
    token: &[u8],
    policy: &TrustPolicy,
    now_ms: u64,
) -> Result<(Attestation, Vec<String>), Rejected> {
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
    let key = header
        .kid
        .as_deref()
        .and_then(|kid| policy.jwks.get(kid))
        .ok_or(Rejected("attestation token key is not trusted"))?;
    let signature = URL_SAFE_NO_PAD
        .decode(signature_b64)
        .map_err(|_| Rejected("malformed attestation token signature"))?;
    // The JWS signing input: the first two segments and the dot between them.
    let signed = &token.as_bytes()[..header_b64.len() + 1 + payload_b64.len()];
    RsaPublicKeyComponents {
        n: &key.n,
        e: &key.e,
    }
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
    let audience_matches = match &claims.aud {
        Some(OneOrMany::One(aud)) => *aud == policy.audience,
        Some(OneOrMany::Many(auds)) => *auds == [policy.audience.as_str()],
        None => false,
    };
    if !audience_matches {
        return Err(Rejected("attestation token is for another audience"));
    }
    let now = now_ms / 1000;
    let (Some(iat), Some(nbf), Some(exp)) = (claims.iat, claims.nbf, claims.exp) else {
        return Err(Rejected("attestation token lacks iat, nbf or exp"));
    };
    if iat > now.saturating_add(MAX_FUTURE_SECS) {
        return Err(Rejected("attestation is dated in the future"));
    }
    if nbf > now.saturating_add(MAX_FUTURE_SECS) {
        return Err(Rejected("attestation token is not yet valid"));
    }
    if exp <= now {
        return Err(Rejected("attestation token has expired"));
    }
    if now.saturating_sub(iat).saturating_mul(1000) > policy.max_age_ms {
        return Err(Rejected("attestation is too old"));
    }
    if claims.swname.as_deref() != Some(SOFTWARE_NAME) {
        return Err(Rejected("attestation is not from Confidential Space"));
    }
    let hardware_model = claims
        .hwmodel
        .filter(|model| policy.hardware_models.contains(model))
        .ok_or(Rejected("attestation hardware model is not accepted"))?;
    if claims.secboot != Some(true) {
        return Err(Rejected("attestation is not from a secure-booted VM"));
    }
    let submods = claims.submods;
    if !policy.allow_debug_image {
        if claims.dbgstat.as_deref() != Some(DEBUG_DISABLED) {
            return Err(Rejected("attestation is from a VM with debugging enabled"));
        }
        let production = submods
            .as_ref()
            .and_then(|s| s.confidential_space.as_ref())
            .and_then(|cs| cs.support_attributes.as_ref())
            .is_some_and(|attrs| attrs.iter().any(|a| a == PRODUCTION_SUPPORT_ATTRIBUTE));
        if !production {
            return Err(Rejected(
                "attestation is not from a production Confidential Space image",
            ));
        }
    }
    let container = submods
        .and_then(|s| s.container)
        .ok_or(Rejected("attestation does not describe the workload"))?;
    if container.cmd_override.is_some_and(|args| !args.is_empty()) {
        return Err(Rejected("workload command was replaced at launch"));
    }
    if container.env_override.is_some_and(|env| !env.is_empty()) {
        return Err(Rejected("workload environment was changed at launch"));
    }
    let image_digest = container
        .image_digest
        .filter(|digest| is_image_digest(digest))
        .ok_or(Rejected("malformed workload image digest"))?;
    if !policy.image_digests.contains(&image_digest) {
        return Err(Rejected("workload image is not accepted"));
    }
    let nonces = match claims.eat_nonce {
        Some(OneOrMany::One(nonce)) => vec![nonce],
        Some(OneOrMany::Many(nonces)) => nonces,
        None => Vec::new(),
    };
    Ok((
        Attestation {
            key_id: key.kid.clone(),
            hardware_model,
            image_digest,
            issued_at: iat,
        },
        nonces,
    ))
}

/// Whether `text` is `sha256:` followed by 64 lowercase hexadecimal digits.
pub fn is_image_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The `submods.container.image_digest` a token states, without verifying
/// anything. For a workload that reports its own digest; a verifier takes its
/// accepted digests from its own policy.
///
/// # Errors
/// A token without a well-formed image digest.
pub fn stated_image_digest(token: &[u8]) -> Result<String, Rejected> {
    std::str::from_utf8(token)
        .ok()
        .and_then(|token| token.split('.').nth(1))
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload).ok())
        .and_then(|bytes| serde_json::from_slice::<Claims>(&bytes).ok())
        .and_then(|claims| claims.submods?.container?.image_digest)
        .filter(|digest| is_image_digest(digest))
        .ok_or(Rejected("attestation token states no image digest"))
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
