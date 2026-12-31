//! # `did.rs` — offline Multikey and Ed25519 `did:web` resolution
//!
//! Resolves a W3C [`did:key`]/[`did:web`] DID (or a fragment-bearing
//! `verificationMethod` IRI) to a **standard Ed25519** [`VerifyingKey`] — the key
//! the `eddsa-rdfc-2022` cryptosuite checks signatures against.
//! [`MlDsa44Resolver::resolve_mldsa44`] separately resolves ML-DSA-44 `did:key` IRIs.
//!
//! [`did:key`]: https://w3c-ccg.github.io/did-method-key/
//! [`did:web`]: https://w3c-ccg.github.io/did-method-web/
//!
//! ## How this differs from `sparq-trust::did` (deliberately)
//!
//! `sparq-trust::did` resolves to a **Baby-JubJub** key under a *sparq-private*
//! multicodec, because the ZK estate's issuer signature is Schnorr-over-Baby-JubJub
//! and it explicitly **rejects** the standard Ed25519 `z6Mk…` form. This module is
//! the opposite: it is the **W3C-interoperable** resolver. Its [`DidResolver`] implementation accepts exactly
//! the standard Ed25519 multicodec (`0xed01`, the `z6Mk…` form) and rejects
//! everything else. The two coexist; they serve the two distinct trust models
//! (vetted-interop here, custom-ZK there).
//!
//! ## Two methods, two trust models (be precise about which you get)
//!
//! - **`did:key`** ([`DidKeyResolver`]) — **self-certifying, offline, no network.**
//!   The Ed25519 public key is encoded IN the DID identifier (multibase `z`-base58btc
//!   over the `0xed01`-prefixed 32-byte point), so "resolving" is a local decode: the
//!   DID *is* the key. What it buys is a stable, round-trippable, method-tagged
//!   identifier — **not** a stronger root of trust (whoever can choose the DID can
//!   choose the key).
//! - **`did:web`** (`DidWebResolver`, `did-web` feature) — **document-fetched,
//!   host-rooted.** The DID maps to an `https://` URL serving a DID document; the key
//!   is read from a verification method. The root of trust is **whoever controls the
//!   host + its TLS**. The key must belong to the exact verification method named, listed
//!   by the document for the proof's purpose. The HTTP fetch is **not** performed here —
//!   the caller supplies a `DidDocumentFetcher` (a `did-web`-feature item), so this crate
//!   ships no HTTP client and stays offline-testable.

use ed25519_dalek::VerifyingKey;

/// The multicodec code for an Ed25519 public key (unsigned-varint `0xed01`). This is
/// the **standard** W3C `did:key` Ed25519 prefix — the `z6Mk…` form — i.e. byte
/// sequence `0xed 0x01` followed by the 32-byte compressed point.
pub const MULTICODEC_ED25519_PUB: u64 = 0xed;

/// A parsed DID: its method (`key` / `web`) and method-specific id, with any
/// `verificationMethod` fragment (`#…`) stripped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Did {
    /// The DID method, e.g. `key` or `web`.
    pub method: String,
    /// The method-specific identifier (no `did:<method>:` prefix, no `#fragment`).
    pub method_specific_id: String,
}

impl Did {
    /// Parse a DID string or a `verificationMethod` IRI. A trailing `#fragment`
    /// (the verification-method id) is stripped — the DID it refers to is what
    /// resolves. Returns `None` if the string is not `did:<method>:<id>` with a
    /// lowercase or numeric method name.
    pub fn parse(s: &str) -> Option<Did> {
        let rest = s.strip_prefix("did:")?;
        // Strip a verificationMethod fragment if present.
        let rest = rest.split('#').next().unwrap_or(rest);
        let (method, id) = rest.split_once(':')?;
        let method_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        if method.is_empty() || id.is_empty() || !method.bytes().all(method_char) {
            return None;
        }
        Some(Did {
            method: method.to_string(),
            method_specific_id: id.to_string(),
        })
    }

    /// Reconstruct the bare DID string (`did:<method>:<id>`, no fragment).
    pub fn to_did_string(&self) -> String {
        // Positional args (CodeQL rust/unused-variable false-positive avoidance).
        format!("did:{}:{}", self.method, self.method_specific_id)
    }
}

/// DID resolution failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DidError {
    /// The string did not parse as `did:<method>:<id>`.
    Malformed(String),
    /// The DID method is not supported by this resolver.
    UnsupportedMethod(String),
    /// The key material does not match the resolver's expected Ed25519
    /// or ML-DSA-44 Multikey format.
    BadKeyMaterial(String),
    /// A `did:web` document fetch failed (the pluggable fetcher returned an error).
    FetchFailed(String),
    /// A `did:web` document carried no usable key for the named verification method and
    /// proof purpose. Carries the DID and the reason.
    NoIssuerKey(String),
}

impl std::fmt::Display for DidError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DidError::Malformed(s) => write!(f, "malformed DID: {}", s),
            DidError::UnsupportedMethod(m) => write!(f, "unsupported DID method: {}", m),
            DidError::BadKeyMaterial(s) => write!(f, "bad key material: {}", s),
            DidError::FetchFailed(e) => write!(f, "did:web document fetch failed: {}", e),
            DidError::NoIssuerKey(s) => write!(f, "no usable verification method: {}", s),
        }
    }
}

impl std::error::Error for DidError {}

/// A pluggable DID resolver: map a verification method to the Ed25519 [`VerifyingKey`]
/// the `eddsa-rdfc-2022` verify checks against.
pub trait DidResolver {
    /// Resolve the complete `verificationMethod` IRI, including any fragment, for a proof
    /// whose `proofPurpose` is `proof_purpose` (a compact term such as `assertionMethod`,
    /// or its absolute IRI). An implementation backed by a DID document or a key table
    /// must refuse a method its controller has not authorized for that purpose.
    fn resolve_method(
        &self,
        verification_method: &str,
        proof_purpose: &str,
    ) -> Result<VerifyingKey, DidError>;

    /// [`resolve_method`](Self::resolve_method) for the `assertionMethod` purpose.
    fn resolve_str(&self, verification_method: &str) -> Result<VerifyingKey, DidError> {
        self.resolve_method(verification_method, "assertionMethod")
    }
}

/// Resolve an ML-DSA-44 verification method to the raw public key.
/// Implement this for a verifier-owned key table or use [`DidKeyResolver`] offline.
pub trait MlDsa44Resolver {
    /// Resolve the complete verification method IRI, including any fragment.
    fn resolve_mldsa44(&self, method: &str) -> Result<[u8; crate::mldsa::KEY_BYTES], DidError>;
}

/// Self-certifying offline `did:key` resolver. [`DidResolver`] requires Ed25519
/// and [`MlDsa44Resolver`] requires the FPWD ML-DSA-44 Multikey.
pub struct DidKeyResolver;

/// Encode the FPWD ML-DSA-44 Multikey (varint 0x1210 followed by the raw key).
pub fn mldsa44_multikey(key: &[u8; crate::mldsa::KEY_BYTES]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let bytes = [&[0x90, 0x24][..], key].concat();
    format!("u{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// Decode only the FPWD base64url Multikey with the ML-DSA-44 codec and size.
pub fn decode_mldsa44_multikey(value: &str) -> Result<[u8; crate::mldsa::KEY_BYTES], DidError> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let bad = || DidError::BadKeyMaterial("invalid ML-DSA-44 Multikey".into());
    let mut bytes = [0; 2 + crate::mldsa::KEY_BYTES];
    let len = URL_SAFE_NO_PAD
        .decode_slice(value.strip_prefix('u').ok_or_else(bad)?, &mut bytes)
        .map_err(|_| bad())?;
    bytes[..len]
        .strip_prefix(&[0x90, 0x24])
        .ok_or_else(bad)?
        .try_into()
        .map_err(|_| bad())
}

/// The method-specific id of a bare `did:key`, or of a `did:key` URL whose fragment
/// repeats that id. The did:key document names no other signature verification method.
///
/// The caller decodes the id with the key encoding of its own suite.
pub fn did_key_method_id(method: &str) -> Result<String, DidError> {
    let did = Did::parse(method).ok_or_else(|| DidError::Malformed(method.into()))?;
    if did.method != "key" {
        return Err(DidError::UnsupportedMethod(did.method));
    }
    if method
        .split_once('#')
        .is_some_and(|(_, id)| id != did.method_specific_id)
    {
        return Err(DidError::BadKeyMaterial(
            "mismatched did:key fragment".into(),
        ));
    }
    Ok(did.method_specific_id)
}

impl MlDsa44Resolver for DidKeyResolver {
    /// Resolve the FPWD bare `did:key` or its matching Multikey fragment offline.
    fn resolve_mldsa44(&self, method: &str) -> Result<[u8; crate::mldsa::KEY_BYTES], DidError> {
        decode_mldsa44_multikey(&did_key_method_id(method)?)
    }
}

impl DidResolver for DidKeyResolver {
    /// Resolve a bare `did:key` or its matching fragment offline. A `did:key` document
    /// lists its one signature key for every signing relationship, so the purpose does
    /// not select a key.
    fn resolve_method(
        &self,
        verification_method: &str,
        _proof_purpose: &str,
    ) -> Result<VerifyingKey, DidError> {
        decode_did_key_id(&did_key_method_id(verification_method)?)
    }
}

/// Mint the canonical `did:key` string for an Ed25519 [`VerifyingKey`]: multibase
/// (`z`-base58btc) over the `0xed01`-multicodec-prefixed 32-byte point. Round-trips
/// with [`DidKeyResolver`].
pub fn did_key_for(vk: &VerifyingKey) -> String {
    let mut payload = encode_varint(MULTICODEC_ED25519_PUB);
    payload.extend_from_slice(vk.as_bytes());
    // Positional args (CodeQL rust/unused-variable false-positive avoidance).
    format!("did:key:z{}", bs58::encode(payload).into_string())
}

/// Decode a `did:key` method-specific id (the `z6Mk…` string) to an Ed25519
/// [`VerifyingKey`]. Fail-closed on a wrong multibase prefix, bad base58, the wrong
/// multicodec or a longer encoding of it, or a non-32-byte point.
pub(crate) fn decode_did_key_id(id: &str) -> Result<VerifyingKey, DidError> {
    let b58 = id
        .strip_prefix('z')
        .ok_or_else(|| DidError::BadKeyMaterial(format!("not multibase-z: {}", id)))?;
    let bytes = bs58::decode(b58)
        .into_vec()
        .map_err(|e| DidError::BadKeyMaterial(format!("base58: {}", e)))?;
    let point = bytes
        .strip_prefix(encode_varint(MULTICODEC_ED25519_PUB).as_slice())
        .ok_or_else(|| {
            DidError::BadKeyMaterial(format!(
                "the multicodec is not Ed25519 (0x{:x}): {}",
                MULTICODEC_ED25519_PUB, id
            ))
        })?;
    let arr: [u8; 32] = point
        .try_into()
        .map_err(|_| DidError::BadKeyMaterial(format!("expected 32-byte Ed25519 point: {}", id)))?;
    VerifyingKey::from_bytes(&arr)
        .map_err(|e| DidError::BadKeyMaterial(format!("not a valid Ed25519 point: {}", e)))
}

// --- did:web (document-fetched, pluggable fetcher) --------------------------

/// A pluggable fetcher for a `did:web` DID document. The resolver hands it the
/// resolved `https://…/did.json` URL; the implementation returns the document bytes
/// (UTF-8 JSON) or an error. This is the **network seam** — the crate ships no HTTP
/// client of its own, so the build forces no `reqwest`/`ureq` onto anyone and the
/// resolver stays offline-testable (an in-memory map is a valid fetcher for tests /
/// a pre-cached registry).
#[cfg(feature = "did-web")]
#[cfg_attr(docsrs, doc(cfg(feature = "did-web")))]
pub trait DidDocumentFetcher {
    /// Fetch the DID document at `url` (always an `https://` URL ending in
    /// `did.json`). Return the raw UTF-8 JSON, or a human-readable error string
    /// (mapped to [`DidError::FetchFailed`]).
    fn fetch(&self, url: &str) -> Result<String, String>;
}

/// The `did:web` resolver over a pluggable [`DidDocumentFetcher`]. Maps the DID to
/// its `https://` document URL (W3C `did:web` method), fetches it, and reads the one
/// verification method that the proof names.
///
/// See [`verification_method`](Self::verification_method) for the checks.
#[cfg(feature = "did-web")]
#[cfg_attr(docsrs, doc(cfg(feature = "did-web")))]
pub struct DidWebResolver<F: DidDocumentFetcher> {
    fetcher: F,
    now: Option<String>,
}

#[cfg(feature = "did-web")]
impl<F: DidDocumentFetcher> DidWebResolver<F> {
    /// Build a `did:web` resolver over the given fetcher. It compares the `expires` and
    /// `revoked` times of a verification method with the system clock.
    pub fn new(fetcher: F) -> Self {
        DidWebResolver { fetcher, now: None }
    }

    /// Compare `expires` and `revoked` with this `xsd:dateTimeStamp` instead of the system
    /// clock. Needed on targets without a clock, where such a method is otherwise refused.
    pub fn at(mut self, now: impl Into<String>) -> Self {
        self.now = Some(now.into());
        self
    }

    /// Map a `did:web` method-specific id to its document URL per the method spec:
    /// the authority (with an optional `%3A`-encoded port) and `:`-separated path
    /// segments become a `/`-separated path. A bare-host DID (`did:web:example.com`)
    /// resolves to `https://example.com/.well-known/did.json`; a pathful DID
    /// (`did:web:example.com:user:alice`) resolves to
    /// `https://example.com/user/alice/did.json`.
    ///
    /// Returns `None` for an invalid id. The authority must be a domain name (not an IP
    /// address) and an optional port, whose separator may be spelled `%3A` or `%3a`. A path
    /// segment may use only DID identifier characters, and must not decode to a dot segment
    /// or contain an encoded `/`, `\`, `?`, `#`, `@` or control character.
    pub fn document_url(id: &str) -> Option<String> {
        let mut parts = id.split(':');
        let authority = did_web_authority(parts.next()?)?;
        let path = parts
            .map(|segment| did_web_segment(segment).then_some(segment))
            .collect::<Option<Vec<_>>>()?;
        // Positional args (CodeQL rust/unused-variable false-positive avoidance).
        Some(if path.is_empty() {
            format!("https://{}/.well-known/did.json", authority)
        } else {
            format!("https://{}/{}/did.json", authority, path.join("/"))
        })
    }

    /// Fetch the DID document and return the JSON object of the verification method that
    /// `method` names, once it is authorized for `proof_purpose`. Callers read the key
    /// material of their own suite from it.
    ///
    /// `method` must be a `did:web` URL with a fragment. The document's `id` must be the
    /// DID, and its relationship for the purpose must list the method, by reference or
    /// embedded. Exactly one method object may carry that id, its `controller` must be the
    /// DID, and the clock must be before its `expires` and `revoked` times, if any.
    pub fn verification_method(
        &self,
        method: &str,
        proof_purpose: &str,
    ) -> Result<serde_json::Value, DidError> {
        use serde_json::Value;
        let did = Did::parse(method).ok_or_else(|| DidError::Malformed(method.into()))?;
        if did.method != "web" {
            return Err(DidError::UnsupportedMethod(did.method));
        }
        let url = Self::document_url(&did.method_specific_id)
            .ok_or_else(|| DidError::Malformed(did.to_did_string()))?;
        let did = did.to_did_string();
        let refuse = |reason: &str| DidError::NoIssuerKey(format!("{}: {}", did, reason));
        if !method.split_once('#').is_some_and(|(_, id)| !id.is_empty()) {
            return Err(refuse("the DID URL names no verification method"));
        }
        let relationship = crate::proof_options::purpose_term(proof_purpose)
            .ok_or_else(|| refuse("the proof purpose is not a verification relationship"))?;

        let document = self.fetcher.fetch(&url).map_err(DidError::FetchFailed)?;
        let document: Value =
            serde_json::from_str(&document).map_err(|e| refuse(&e.to_string()))?;
        if document["id"] != did {
            return Err(refuse("the document id is not the DID"));
        }
        // A method or reference may be spelled relative to the document id.
        let names_method = |entry: &&Value| {
            entry.as_str().or(entry["id"].as_str()).is_some_and(|id| {
                id == method || (id.starts_with('#') && method.strip_prefix(&did) == Some(id))
            })
        };
        let entries = |key: &str| document[key].as_array().into_iter().flatten();
        if !entries(relationship).any(|entry| names_method(&entry)) {
            return Err(refuse("the method is not listed for the proof purpose"));
        }
        let mut methods = entries("verificationMethod")
            .chain(entries(relationship))
            .filter(|entry| entry.is_object())
            .filter(names_method);
        let (Some(found), None) = (methods.next(), methods.next()) else {
            return Err(refuse("expected one object for the method"));
        };
        if found["controller"] != did {
            return Err(refuse("the method controller is not the DID"));
        }
        for end in ["expires", "revoked"] {
            let Some(until) = found.get(end) else {
                continue;
            };
            let now = self.now.clone().or_else(system_now);
            let current = until.as_str().zip(now).is_some_and(|(until, now)| {
                crate::proof_options::check_validity(&now, None, Some(until)).is_ok()
            });
            if !current {
                return Err(refuse("the method is expired or revoked"));
            }
        }
        Ok(found.clone())
    }
}

/// The system time as an `xsd:dateTimeStamp`, or `None` on a target without a clock.
#[cfg(feature = "did-web")]
fn system_now() -> Option<String> {
    // `SystemTime::now` panics on wasm32-unknown-unknown.
    if cfg!(all(target_family = "wasm", target_os = "unknown")) {
        return None;
    }
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seconds = i64::try_from(since.ok()?.as_secs()).ok()?;
    Some(sparq_core::civil::format_utc(seconds))
}

/// The URL authority of a `did:web` id: a domain name and an optional encoded port.
#[cfg(feature = "did-web")]
fn did_web_authority(encoded: &str) -> Option<String> {
    let (host, port) = match encoded.split_once('%') {
        Some((host, rest)) => (
            host,
            Some(rest.strip_prefix("3A").or(rest.strip_prefix("3a"))?),
        ),
        None => (encoded, None),
    };
    let label = |l: &str| {
        !l.is_empty()
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    // A numeric last label makes the host an IPv4 address in URL parsing.
    let last = host.rsplit('.').next()?;
    let numeric = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .or(last.strip_prefix("0X"))
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if numeric || !host.split('.').all(label) {
        return None;
    }
    let Some(port) = port else {
        return Some(host.to_string());
    };
    if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
        return None;
    }
    Some(format!("{}:{}", host, port))
}

/// Whether a `did:web` path segment is safe to place between `/` separators.
#[cfg(feature = "did-web")]
fn did_web_segment(segment: &str) -> bool {
    let mut decoded = Vec::new();
    let mut bytes = segment.bytes();
    while let Some(b) = bytes.next() {
        decoded.push(match b {
            b'%' => {
                let mut digit = || (bytes.next()? as char).to_digit(16);
                let (Some(hi), Some(lo)) = (digit(), digit()) else {
                    return false;
                };
                let b = (hi * 16 + lo) as u8;
                if b.is_ascii_control() || br"/\?#@".contains(&b) {
                    return false;
                }
                b
            }
            b if b.is_ascii_alphanumeric() || b"-._".contains(&b) => b,
            _ => return false,
        });
    }
    !matches!(decoded.as_slice(), b"" | b"." | b"..")
}

#[cfg(feature = "did-web")]
impl<F: DidDocumentFetcher> DidResolver for DidWebResolver<F> {
    /// The standard Ed25519 `publicKeyMultibase` (`z`-base58btc over `0xed01`) of the
    /// [`verification_method`](Self::verification_method).
    fn resolve_method(
        &self,
        verification_method: &str,
        proof_purpose: &str,
    ) -> Result<VerifyingKey, DidError> {
        let found = self.verification_method(verification_method, proof_purpose)?;
        let key = found["publicKeyMultibase"].as_str().unwrap_or_default();
        decode_did_key_id(key)
            .map_err(|e| DidError::NoIssuerKey(format!("{}: {}", verification_method, e)))
    }
}

// --- minimal multicodec varint (no extra deps — lean-core rule) -------------

/// Encode an unsigned-LEB128 varint (the multicodec encoding).
fn encode_varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey as DalekSigningKey;

    fn test_vk() -> VerifyingKey {
        // Deterministic key for a stable did:key string in the assertions below.
        let sk = DalekSigningKey::from_bytes(&[7u8; 32]);
        sk.verifying_key()
    }

    #[test]
    fn did_key_round_trip() {
        let vk = test_vk();
        let did = did_key_for(&vk);
        assert!(
            did.starts_with("did:key:z6Mk"),
            "Ed25519 did:key form: {did}"
        );
        let parsed = Did::parse(&did).unwrap();
        assert_eq!(parsed.method, "key");
        let resolved = DidKeyResolver.resolve_str(&did).unwrap();
        assert_eq!(resolved.as_bytes(), vk.as_bytes());
    }

    /// Interop sanity: a published W3C did:key Ed25519 example
    /// (did-method-key spec / DID test vectors) decodes to a valid Ed25519 key and
    /// re-encodes byte-identically — proving this crate's multibase/multicodec
    /// handling matches the standard `z6Mk…` form (NOT a sparq-private codec).
    #[test]
    fn decodes_published_w3c_did_key_vector() {
        let published = "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
        let vk = decode_did_key_id(published).expect("published vector decodes");
        let reencoded = did_key_for(&vk);
        assert_eq!(reencoded, format!("did:key:{published}"));
    }

    #[test]
    fn resolve_str_strips_fragment() {
        let vk = test_vk();
        let did = did_key_for(&vk);
        let vm = format!("{did}#{}", did.strip_prefix("did:key:").unwrap());
        let resolved = DidKeyResolver.resolve_str(&vm).unwrap();
        assert_eq!(resolved.as_bytes(), vk.as_bytes());
    }

    #[test]
    fn did_key_fragment_must_repeat_the_key() {
        let did = did_key_for(&test_vk());
        let other = did_key_for(&DalekSigningKey::from_bytes(&[8; 32]).verifying_key());
        for fragment in ["", "key-1", other.strip_prefix("did:key:").unwrap()] {
            assert!(matches!(
                DidKeyResolver.resolve_str(&format!("{did}#{fragment}")),
                Err(DidError::BadKeyMaterial(_))
            ));
        }
        assert!(DidKeyResolver.resolve_str(&did).is_ok());
    }

    #[test]
    fn rejects_non_ed25519_multicodec() {
        // 0xec01 is X25519 (a key-agreement key), not Ed25519 — must fail closed.
        let mut payload = encode_varint(0xec);
        payload.extend_from_slice(&[0u8; 32]);
        let id = format!("z{}", bs58::encode(payload).into_string());
        let err = decode_did_key_id(&id).unwrap_err();
        assert!(matches!(err, DidError::BadKeyMaterial(_)), "{err:?}");
    }

    #[test]
    fn rejects_malformed_did() {
        assert!(Did::parse("not-a-did").is_none());
        assert!(Did::parse("did:key:").is_none());
        assert!(Did::parse("did::z6Mk").is_none());
        assert!(Did::parse("did:KEY:z6Mk").is_none());
    }

    #[cfg(feature = "did-web")]
    #[test]
    fn did_web_document_url_mapping() {
        assert_eq!(
            DidWebResolver::<DummyFetcher>::document_url("example.com").unwrap(),
            "https://example.com/.well-known/did.json"
        );
        assert_eq!(
            DidWebResolver::<DummyFetcher>::document_url("example.com:user:alice").unwrap(),
            "https://example.com/user/alice/did.json"
        );
        assert_eq!(
            DidWebResolver::<DummyFetcher>::document_url("example.com%3A8443").unwrap(),
            "https://example.com:8443/.well-known/did.json"
        );
        assert_eq!(
            DidWebResolver::<DummyFetcher>::document_url("example.com%3a8443:a%20b").unwrap(),
            "https://example.com:8443/a%20b/did.json"
        );
        for id in [
            "",
            "example.com::x",
            "example.com:",
            "a@example.com",
            "a%40example.com",
            "example.com/x",
            "example.com%2Fx",
            "example.com?x",
            "example.com%3Fx",
            "example.com%23x",
            "example.com%5Cx",
            "example.com%3A",
            "example.com%3A0",
            "example.com%3A65536",
            "example.com%3A+80",
            "example.com%3A80%3A80",
            "example.com%3A80@other.example",
            "example..com",
            "127.0.0.1",
            "0x7f000001",
            "example.com:..",
            "example.com:%2e%2E",
            "example.com:a%2Fb",
            "example.com:a/b",
            "example.com:a?b",
            "example.com:a%3Fb",
            "example.com:a%0Ab",
            "example.com:a%2",
        ] {
            assert_eq!(
                DidWebResolver::<DummyFetcher>::document_url(id),
                None,
                "{id}"
            );
        }
    }

    #[cfg(feature = "did-web")]
    struct DummyFetcher(String);
    #[cfg(feature = "did-web")]
    impl DidDocumentFetcher for DummyFetcher {
        fn fetch(&self, _url: &str) -> Result<String, String> {
            Ok(self.0.clone())
        }
    }

    #[cfg(feature = "did-web")]
    const WEB: &str = "did:web:example.com";

    /// A document listing `#other` before `#k`, with `#k` for assertions only.
    #[cfg(feature = "did-web")]
    fn web_document() -> serde_json::Value {
        let method = |id: &str, seed: u8| {
            let did = did_key_for(&DalekSigningKey::from_bytes(&[seed; 32]).verifying_key());
            serde_json::json!({
                "id": format!("{WEB}#{id}"), "type": "Multikey", "controller": WEB,
                "publicKeyMultibase": did.strip_prefix("did:key:").unwrap()
            })
        };
        serde_json::json!({
            "id": WEB,
            "verificationMethod": [method("other", 8), method("k", 7)],
            "authentication": [format!("{WEB}#other")],
            "assertionMethod": [format!("{WEB}#k")]
        })
    }

    #[cfg(feature = "did-web")]
    fn resolve_web(
        document: &serde_json::Value,
        method: &str,
        purpose: &str,
    ) -> Result<VerifyingKey, DidError> {
        DidWebResolver::new(DummyFetcher(document.to_string()))
            .at("2026-01-01T00:00:00Z")
            .resolve_method(method, purpose)
    }

    #[cfg(feature = "did-web")]
    #[test]
    fn did_web_selects_the_named_method_for_the_purpose() {
        let doc = web_document();
        let k = format!("{WEB}#k");
        for purpose in [
            "assertionMethod",
            "https://w3id.org/security#assertionMethod",
        ] {
            assert_eq!(resolve_web(&doc, &k, purpose).unwrap(), test_vk());
        }
        assert_ne!(
            resolve_web(&doc, &format!("{WEB}#other"), "authentication").unwrap(),
            test_vk()
        );
        // Relative ids and an embedded method are equivalent spellings.
        let mut relative = doc.clone();
        relative["verificationMethod"][1]["id"] = "#k".into();
        relative["assertionMethod"][0] = "#k".into();
        assert_eq!(
            resolve_web(&relative, &k, "assertionMethod").unwrap(),
            test_vk()
        );
        let mut embedded = doc.clone();
        embedded["assertionMethod"][0] = doc["verificationMethod"][1].clone();
        embedded["verificationMethod"] = serde_json::json!([]);
        assert_eq!(
            resolve_web(&embedded, &k, "assertionMethod").unwrap(),
            test_vk()
        );
    }

    #[cfg(feature = "did-web")]
    #[test]
    fn did_web_refuses_a_method_not_authorized_for_the_purpose() {
        let doc = web_document();
        for (method, purpose) in [
            ("did:web:example.com", "assertionMethod"),
            ("did:web:example.com#", "assertionMethod"),
            ("did:web:example.com#other", "assertionMethod"),
            ("did:web:example.com#missing", "assertionMethod"),
            ("did:web:example.com#k", "authentication"),
            ("did:web:example.com#k", "keyAgreement"),
            ("did:web:example.com#k", "urn:purpose"),
            ("did:web:other.example#k", "assertionMethod"),
        ] {
            assert!(
                matches!(
                    resolve_web(&doc, method, purpose),
                    Err(DidError::NoIssuerKey(_))
                ),
                "{method} {purpose}"
            );
        }
    }

    #[cfg(feature = "did-web")]
    #[test]
    fn did_web_refuses_an_unusable_method_object() {
        let refused = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut doc = web_document();
            change(&mut doc);
            assert!(
                matches!(
                    resolve_web(&doc, &format!("{WEB}#k"), "assertionMethod"),
                    Err(DidError::NoIssuerKey(_))
                ),
                "{doc}"
            );
        };
        refused(&|d| d["id"] = "did:web:other.example".into());
        refused(&|d| d["id"] = serde_json::Value::Null);
        refused(&|d| d["verificationMethod"] = serde_json::json!([]));
        refused(&|d| d["verificationMethod"][0]["id"] = format!("{WEB}#k").into());
        refused(&|d| d["verificationMethod"][1]["controller"] = "did:web:other.example".into());
        refused(&|d| d["verificationMethod"][1]["controller"] = serde_json::Value::Null);
        refused(&|d| d["verificationMethod"][1]["publicKeyMultibase"] = "z6Mk".into());
        for end in ["expires", "revoked"] {
            for time in ["2025-12-31T23:59:59Z", "2026-01-01T00:00:00Z", "2027-01-01"] {
                refused(&|d| d["verificationMethod"][1][end] = time.into());
            }
            refused(&|d| d["verificationMethod"][1][end] = serde_json::Value::Null);
            let mut later = web_document();
            later["verificationMethod"][1][end] = "2026-01-01T00:00:00.1Z".into();
            assert!(resolve_web(&later, &format!("{WEB}#k"), "assertionMethod").is_ok());
        }
        // Without an explicit time the system clock applies.
        for (expires, usable) in [
            ("2020-01-01T00:00:00Z", false),
            ("9999-12-31T00:00:00Z", true),
        ] {
            let mut document = web_document();
            document["verificationMethod"][1]["expires"] = expires.into();
            let resolver = DidWebResolver::new(DummyFetcher(document.to_string()));
            let resolved = resolver.resolve_str(&format!("{WEB}#k"));
            assert_eq!(resolved.is_ok(), usable, "{expires}");
        }
    }

    // A document may write every id relative to itself. Each still names one method only.
    #[cfg(feature = "did-web")]
    #[test]
    fn a_relative_reference_authorizes_no_other_method() {
        let mut doc = web_document();
        doc["verificationMethod"][0]["id"] = "#other".into();
        doc["verificationMethod"][1]["id"] = "#k".into();
        doc["authentication"][0] = "#other".into();
        doc["assertionMethod"][0] = "#k".into();
        let resolve = |id: &str| resolve_web(&doc, &format!("{WEB}{id}"), "assertionMethod");
        assert_eq!(resolve("#k").unwrap(), test_vk());
        assert!(matches!(resolve("#other"), Err(DidError::NoIssuerKey(_))));
    }

    #[test]
    fn an_error_names_its_kind_and_the_did() {
        for (error, message) in [
            (DidError::Malformed("a".into()), "malformed DID: a"),
            (
                DidError::UnsupportedMethod("a".into()),
                "unsupported DID method: a",
            ),
            (DidError::BadKeyMaterial("a".into()), "bad key material: a"),
            (
                DidError::FetchFailed("a".into()),
                "did:web document fetch failed: a",
            ),
            (
                DidError::NoIssuerKey("a".into()),
                "no usable verification method: a",
            ),
        ] {
            assert_eq!(error.to_string(), message);
        }
    }
}
