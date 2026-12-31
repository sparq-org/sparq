//! # `did.rs` — pluggable DID resolution + issuer-key binding (`did:key` / `did:web`)
//!
//! Closes the **operator-asserted issuer-key** gap (`sq-pfae.3`, the live forgery
//! vector D′ of the design's §3.3): until now a trust rule named its issuer's
//! verifying key as raw `trust:issuerKey` hex supplied DIRECTLY by the pod operator,
//! so a wrong/forged key in the policy graph silently admitted forged credentials.
//! This module lets a rule instead name its issuer by **DID** (`trust:issuerDid`) and
//! resolves that DID to the SAME [`PublicKey`] the admission gate's signature check
//! already consumes ([`mod@crate::admit`]), via a **pluggable** [`DidResolver`].
//!
//! It is **OPT-IN**: the whole module sits behind the default-OFF `did` cargo feature,
//! so the lean default `sparq-trust` build (and the byte-identical default `sparq-solid`
//! build) gain nothing — strict additivity (design §2.2 G6) is preserved.
//!
//! ## Two methods, two trust models (be precise about which you get)
//!
//! - **`did:key`** ([`DidKeyResolver`]) — **self-certifying, offline, no network.** The
//!   key material is encoded IN the DID identifier (multibase `z`-base58btc over a
//!   multicodec-prefixed compressed point), so "resolving" is a local decode: the DID
//!   *is* the key. There is no document to fetch and nothing to trust beyond the DID
//!   string itself. What it buys over raw `trust:issuerKey` hex is a **stable,
//!   round-trippable, method-tagged identifier** that the same string everywhere refers
//!   to one key — NOT a stronger root of trust (whoever could put a forged hex key in the
//!   policy could equally put a forged `did:key`).
//! - **`did:web`** ([`DidWebResolver`]) — **document-fetched, network/host-rooted.** The
//!   DID maps to an `https://` URL (per the W3C `did:web` method) serving a DID document;
//!   the issuer key is read from the one verification method that `trust:issuerDid` names
//!   by fragment, which the document must list for assertions. The root of trust is
//!   **whoever controls the host + its TLS** — a genuine improvement over an operator
//!   pasting hex, but only as strong as that host's control. The HTTP fetch is **not**
//!   performed by this crate (keeping the default build dependency-light): the caller
//!   supplies a [`DidDocumentFetcher`], so the resolver itself is offline-testable and the
//!   crate forces no HTTP client onto anyone. Wiring a real fetcher is the integration
//!   seam (see the module tests for an in-memory fetcher).
//!
//! ## Honest scope — what DID resolution does and does NOT fix (`sq-pfae.3`)
//!
//! Resolving the issuer key from a DID **narrows** forgery vector D′; it does not close
//! it, and it adds **no** privacy:
//!
//! - **`did:key` is not a trust anchor.** It is self-certifying — it proves the DID and
//!   the key agree, nothing about WHO holds the key. Trust still flows from whoever
//!   authored the (Control-gated) policy that names the DID.
//! - **`did:web` is only as strong as host/TLS control.** A host takeover or a
//!   mis-issued certificate substitutes the issuer key. There is no key-history /
//!   `did:web` deactivation handling here, and revocation stays the input-only
//!   `sq-tu4e` guard.
//! - **No privacy / unlinkability.** This binds an issuer key; it changes nothing about
//!   the in-the-clear admission of the credential value (the verifier still learns
//!   `age 25`, not "≥ 18"). The ZK estate remains research-grade and externally
//!   **UNAUDITED** (`sq-qhy4`); `sparq-mpc` is honest-majority semi-honest only.
//! - **Curve caveat — sparq's keys are Baby-JubJub, not Ed25519.** The shipped issuer
//!   signature is Poseidon2-Schnorr over Baby-JubJub ([`sparq_zk::sig`]), so the standard
//!   `did:key` Ed25519 multicodec (`0xed01`, the `z6Mk…` form) does **not** apply. This
//!   module uses an explicit **sparq-private** multicodec ([`MULTICODEC_BABYJUBJUB_PUB`])
//!   for the compressed Baby-JubJub point, and `did:web` documents must carry the sparq
//!   cryptosuite key. A DID minted for a different curve fails closed. This is an honest
//!   non-interop point with the wider `did:key` ecosystem, recorded so a working group can
//!   register a real codec.
//!
//! sq-pfae.3 (issue #940 / gh-940). Written while Fable unavailable — flag for
//! re-review when Fable returns. 🤖 SPARQ agent — trust-graph authorisation PoC.

use sparq_core::baseenc::{base58btc_decode, base58btc_encode};
use sparq_vc::did::did_key_method_id;
pub use sparq_vc::did::{Did, DidDocumentFetcher, DidError};
use sparq_zk::sig::{public_key_from_hex, public_key_to_hex, PublicKey};

/// The multibase prefix for **base58btc** (`z`), the encoding `did:key` mandates for
/// its multicodec-prefixed key material (W3C `did:key` method §3.1).
pub const MULTIBASE_BASE58BTC: char = 'z';

/// A **sparq-private** multicodec code for a compressed Baby-JubJub public key, as an
/// unsigned-varint prefix on the 32-byte compressed point. The standard multicodec
/// table has no Baby-JubJub entry (sparq's curve is non-standard for `did:key`), so this
/// uses a value in the private-use space. It is documented as **non-interoperable**
/// with the wider `did:key` ecosystem and is the explicit curve-tag a working group would
/// replace with a registered code.
pub const MULTICODEC_BABYJUBJUB_PUB: u64 = 0x30_0100;

/// A pluggable DID resolver: map a verification method to the issuer [`PublicKey`] the
/// admission gate verifies signatures against. Implementations MUST be fail-closed
/// (return `Err(DidError::…)` rather than a wrong key) so an unresolvable method admits
/// nothing.
pub trait DidResolver {
    /// Resolve the complete verification method URL, including any fragment, for a
    /// signature made for `proof_purpose` (such as `assertionMethod`).
    fn resolve_method(
        &self,
        verification_method: &str,
        proof_purpose: &str,
    ) -> Result<PublicKey, DidError>;

    /// [`resolve_method`](Self::resolve_method) for the `assertionMethod` purpose, which
    /// is the purpose of an issuer's and a status authority's signature.
    fn resolve_str(&self, verification_method: &str) -> Result<PublicKey, DidError> {
        self.resolve_method(verification_method, "assertionMethod")
    }
}

// --- did:key (offline, self-certifying) -----------------------------------

/// The offline `did:key` resolver: decode the multibase/multicodec key material in the
/// DID identifier to a [`PublicKey`]. No network, no document — the DID *is* the key. A
/// fragment must repeat the identifier.
///
/// Only the sparq Baby-JubJub multicodec ([`MULTICODEC_BABYJUBJUB_PUB`]) is accepted;
/// any other codec (e.g. the standard Ed25519 `z6Mk…`) fails closed with
/// [`DidError::BadKeyMaterial`], because sparq's issuer signature is Baby-JubJub.
#[derive(Debug, Clone, Copy, Default)]
pub struct DidKeyResolver;

impl DidResolver for DidKeyResolver {
    fn resolve_method(
        &self,
        verification_method: &str,
        _proof_purpose: &str,
    ) -> Result<PublicKey, DidError> {
        decode_did_key_id(&did_key_method_id(verification_method)?)
    }
}

/// Mint the canonical `did:key` string for a sparq issuer [`PublicKey`]: multibase
/// (`z`-base58btc) over the multicodec-prefixed compressed Baby-JubJub point. Round-trips
/// with [`DidKeyResolver`].
pub fn did_key_for(pk: &PublicKey) -> String {
    // Compressed point bytes (the same 32-byte image `public_key_to_hex` encodes).
    let point = from_hex(&public_key_to_hex(pk)).expect("hex from public_key_to_hex is valid");
    let mut payload = encode_varint(MULTICODEC_BABYJUBJUB_PUB);
    payload.extend_from_slice(&point);
    let mb = base58btc_encode(&payload);
    format!("did:key:{}{}", MULTIBASE_BASE58BTC, mb)
}

/// Decode a `did:key` method-specific id to a [`PublicKey`]. Fail-closed on a wrong
/// multibase prefix, bad base58, the wrong multicodec, or a non-Baby-JubJub point.
fn decode_did_key_id(id: &str) -> Result<PublicKey, DidError> {
    let prefix = id
        .chars()
        .next()
        .ok_or_else(|| DidError::BadKeyMaterial("empty did:key id".to_string()))?;
    if prefix != MULTIBASE_BASE58BTC {
        return Err(DidError::BadKeyMaterial(format!(
            "unsupported multibase prefix `{}` (only `z`-base58btc)",
            prefix
        )));
    }
    let b58 = &id[prefix.len_utf8()..];
    let payload = base58btc_decode(b58)
        .map_err(|_| DidError::BadKeyMaterial(format!("bad base58: {}", id)))?;
    let (codec, rest) = decode_varint(&payload)
        .ok_or_else(|| DidError::BadKeyMaterial("truncated multicodec varint".to_string()))?;
    if codec != MULTICODEC_BABYJUBJUB_PUB {
        return Err(DidError::BadKeyMaterial(format!(
            "unsupported multicodec 0x{:x} (sparq uses Baby-JubJub 0x{:x})",
            codec, MULTICODEC_BABYJUBJUB_PUB
        )));
    }
    // The compressed point is the remaining bytes; `public_key_from_hex` re-checks it is
    // a valid (non-identity) Baby-JubJub point and fails closed otherwise.
    let hex = to_hex(rest);
    public_key_from_hex(&hex)
        .ok_or_else(|| DidError::BadKeyMaterial(format!("not a valid Baby-JubJub point: {}", id)))
}

// --- did:web (document-fetched, pluggable fetcher) ------------------------

/// The `did:web` resolver over a pluggable [`DidDocumentFetcher`]. It reads the one
/// verification method that the DID URL names, under the document checks of
/// [`sparq_vc::did::DidWebResolver::verification_method`].
///
/// A bare `did:web` DID names no key and is refused.
pub struct DidWebResolver<F: DidDocumentFetcher>(sparq_vc::did::DidWebResolver<F>);

impl<F: DidDocumentFetcher> DidWebResolver<F> {
    /// Build a `did:web` resolver over the given fetcher. It compares the `expires` and
    /// `revoked` times of a verification method with the system clock.
    pub fn new(fetcher: F) -> Self {
        DidWebResolver(sparq_vc::did::DidWebResolver::new(fetcher))
    }

    /// Compare `expires` and `revoked` with this `xsd:dateTimeStamp` instead of the system
    /// clock.
    pub fn at(self, now: impl Into<String>) -> Self {
        DidWebResolver(self.0.at(now))
    }

    /// The document URL of a `did:web` method-specific id, as
    /// [`sparq_vc::did::DidWebResolver::document_url`].
    pub fn document_url(id: &str) -> Option<String> {
        sparq_vc::did::DidWebResolver::<F>::document_url(id)
    }
}

impl<F: DidDocumentFetcher> DidResolver for DidWebResolver<F> {
    /// The key of the method as `publicKeyMultibase` (the encoding of [`did_key_for`]) or
    /// as `publicKeyHex` (the compressed point). A method carrying both is refused unless
    /// they agree.
    fn resolve_method(
        &self,
        verification_method: &str,
        proof_purpose: &str,
    ) -> Result<PublicKey, DidError> {
        let found = self
            .0
            .verification_method(verification_method, proof_purpose)?;
        let refuse = || DidError::NoIssuerKey(verification_method.to_string());
        let mut keys = Vec::new();
        if let Some(value) = found.get("publicKeyMultibase") {
            let id = value.as_str().ok_or_else(refuse)?;
            keys.push(decode_did_key_id(id).map_err(|_| refuse())?);
        }
        if let Some(value) = found.get("publicKeyHex") {
            let key = value.as_str().and_then(public_key_from_hex);
            keys.push(key.ok_or_else(refuse)?);
        }
        match keys[..] {
            [key] => Ok(key),
            [key, other] if key == other => Ok(key),
            _ => Err(refuse()),
        }
    }
}

// --- minimal multibase / multicodec / hex (no extra deps — lean-core rule) -----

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

/// Decode an unsigned-LEB128 varint from the front of `bytes`; returns `(value, rest)`.
/// `None` on a truncated varint, on more than 64 bits, and on a longer encoding than
/// [`encode_varint`] writes, which would give one key many DIDs (fail-closed).
fn decode_varint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let end = bytes.iter().take(10).position(|b| b & 0x80 == 0)?;
    let (varint, rest) = bytes.split_at(end + 1);
    let value = varint
        .iter()
        .rev()
        .fold(0, |value, b| value << 7 | u64::from(b & 0x7f));
    (encode_varint(value) == varint).then_some((value, rest))
}

/// Lowercase-hex encode, shared with the `expression` module's challenge nonces.
pub(crate) use sparq_core::hex::encode as to_hex;

/// Decode lowercase/uppercase hex (optional `0x`), `None` on odd length / bad nibble.
fn from_hex(s: &str) -> Option<Vec<u8>> {
    sparq_core::hex::decode(s.strip_prefix("0x").unwrap_or(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_zk::sig::SecretKey;

    fn test_pk() -> PublicKey {
        // A deterministic non-identity issuer key for the round-trip tests.
        SecretKey::from_seed(0x1234_5678_9abc_def0).public_key()
    }

    #[test]
    fn base58_round_trips() {
        let cases: Vec<Vec<u8>> = vec![
            vec![0u8],
            vec![0, 0, 1, 2, 3],
            vec![255, 254, 0, 7],
            (0u8..40).collect(),
        ];
        for v in cases {
            let enc = base58btc_encode(&v);
            let dec = base58btc_decode(&enc).unwrap();
            assert_eq!(dec, v, "base58 round-trip for {:?}", v);
        }
        assert!(base58btc_decode("0OIl").is_err()); // chars not in the alphabet
    }

    #[test]
    fn varint_round_trips() {
        for v in [0u64, 1, 127, 128, 300, MULTICODEC_BABYJUBJUB_PUB, u64::MAX] {
            let enc = encode_varint(v);
            let (dec, rest) = decode_varint(&enc).unwrap();
            assert_eq!(dec, v);
            assert!(rest.is_empty());
        }
        assert!(decode_varint(&[0x80]).is_none()); // truncated
        assert!(decode_varint(&[0x81, 0x00]).is_none()); // longer than needed
        let mut beyond = encode_varint(u64::MAX);
        *beyond.last_mut().unwrap() = 0x03; // 65 bits
        assert!(decode_varint(&beyond).is_none());
    }

    #[test]
    fn did_key_round_trips_to_the_same_public_key() {
        let pk = test_pk();
        let did_str = did_key_for(&pk);
        assert!(did_str.starts_with("did:key:z"));
        let resolver = DidKeyResolver;
        let resolved = resolver.resolve_str(&did_str).unwrap();
        assert_eq!(resolved, pk, "did:key resolves to the SAME issuer key");
    }

    #[test]
    fn did_key_fails_closed_on_wrong_method_and_bad_material() {
        let resolver = DidKeyResolver;
        // Wrong method.
        assert!(matches!(
            resolver.resolve_str("did:web:example.com#k"),
            Err(DidError::UnsupportedMethod(_))
        ));
        // Bad multibase prefix.
        assert!(matches!(
            resolver.resolve_str("did:key:QABC"),
            Err(DidError::BadKeyMaterial(_))
        ));
        // A valid base58 string but the wrong multicodec (Ed25519 0xed01 → not sparq).
        let mut payload = encode_varint(0xed01);
        payload.extend_from_slice(&[0u8; 32]);
        let wrong = format!("did:key:z{}", base58btc_encode(&payload));
        assert!(matches!(
            resolver.resolve_str(&wrong),
            Err(DidError::BadKeyMaterial(_))
        ));
    }

    #[test]
    fn did_key_fragment_must_repeat_the_key() {
        let did = did_key_for(&test_pk());
        let id = did.strip_prefix("did:key:").unwrap();
        assert_eq!(
            DidKeyResolver.resolve_str(&format!("{did}#{id}")),
            Ok(test_pk())
        );
        for fragment in ["", "k1"] {
            assert!(matches!(
                DidKeyResolver.resolve_str(&format!("{did}#{fragment}")),
                Err(DidError::BadKeyMaterial(_))
            ));
        }
    }

    const WEB: &str = "did:web:issuer.example:gov";

    /// Serves one document at the URL of [`WEB`].
    struct OneDocument(String);
    impl DidDocumentFetcher for OneDocument {
        fn fetch(&self, url: &str) -> Result<String, String> {
            if url != "https://issuer.example/gov/did.json" {
                return Err(format!("no document at {}", url));
            }
            Ok(self.0.clone())
        }
    }

    fn resolve_web(keys: &str, method: &str) -> Result<PublicKey, DidError> {
        let other = did_key_for(&SecretKey::from_seed(9).public_key());
        let other = other.strip_prefix("did:key:").unwrap();
        let document = format!(
            r##"{{
              "id": "{WEB}",
              "verificationMethod": [
                {{ "id": "{WEB}#other", "controller": "{WEB}", "publicKeyMultibase": "{other}" }},
                {{ "id": "{WEB}#k1", "controller": "{WEB}", {keys} }}
              ],
              "assertionMethod": ["#k1"]
            }}"##
        );
        DidWebResolver::new(OneDocument(document)).resolve_str(method)
    }

    #[test]
    fn did_web_resolves_the_named_method() {
        let pk = test_pk();
        let did = did_key_for(&pk);
        let multibase = format!(
            r#""publicKeyMultibase": "{}""#,
            did.strip_prefix("did:key:").unwrap()
        );
        let hex = format!(r#""publicKeyHex": "{}""#, public_key_to_hex(&pk));
        let method = format!("{WEB}#k1");
        for keys in [
            multibase.clone(),
            hex.clone(),
            format!("{multibase}, {hex}"),
        ] {
            assert_eq!(resolve_web(&keys, &method), Ok(pk), "{keys}");
        }
        // The document lists the other method for no purpose, and a bare DID names none.
        for refused in [format!("{WEB}#other"), WEB.to_string()] {
            assert!(
                matches!(
                    resolve_web(&multibase, &refused),
                    Err(DidError::NoIssuerKey(_))
                ),
                "{refused}"
            );
        }
        let other_hex = public_key_to_hex(&SecretKey::from_seed(9).public_key());
        for keys in [
            r#""type": "Multikey""#.to_string(),
            r#""publicKeyHex": "00""#.to_string(),
            r#""publicKeyMultibase": "z6Mk""#.to_string(),
            format!(r#"{multibase}, "publicKeyHex": "{other_hex}""#),
        ] {
            assert!(
                matches!(resolve_web(&keys, &method), Err(DidError::NoIssuerKey(_))),
                "{keys}"
            );
        }
        assert!(matches!(
            resolve_web(&multibase, "did:web:elsewhere.example#k1"),
            Err(DidError::FetchFailed(_))
        ));
    }

    #[test]
    fn did_web_fails_closed_on_a_missing_or_keyless_document() {
        let resolver = DidWebResolver::new(OneDocument(format!(r#"{{ "id": "{WEB}" }}"#)));
        assert!(matches!(
            resolver.resolve_str("did:web:issuer.example#k1"),
            Err(DidError::FetchFailed(_))
        ));
        assert!(matches!(
            resolver.resolve_str(&format!("{WEB}#k1")),
            Err(DidError::NoIssuerKey(_))
        ));
    }

    #[test]
    fn did_web_document_url_mapping() {
        let url = DidWebResolver::<OneDocument>::document_url;
        for (id, expected) in [
            (
                "example.com",
                Some("https://example.com/.well-known/did.json"),
            ),
            (
                "example.com:user:alice",
                Some("https://example.com/user/alice/did.json"),
            ),
            (
                "example.com%3A3000:u",
                Some("https://example.com:3000/u/did.json"),
            ),
            ("", None),
            ("example.com::x", None), // empty segment
        ] {
            assert_eq!(url(id).as_deref(), expected, "{id}");
        }
    }
}
