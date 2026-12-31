// sq-txg1y (issue #3234) — follow-up to sq-9c5e.
//! **Additive** JSON-LD VC *envelope* entry point layered on top of the RDF-native
//! [`crate::vc_bridge`] (design `research/zk-configurable-commitment-design.md` §5).
//!
//! # What this adds, and what it deliberately does not
//! [`crate::vc_bridge`] takes the credential's **RDF** (triples) plus raw key and
//! signature bytes, because that is the form the W3C Data-Integrity `rdfc` suites
//! actually hash. Every real VC, though, arrives as a **JSON-LD document with an
//! attached `proof`**, and turning one into those arguments is a fiddly, easy-to-
//! get-subtly-wrong ritual: split the `proof` off, rebuild the proof
//! configuration, copy the document's `@context` onto it, multibase-decode
//! `proofValue`, expand both halves to RDF. This module does exactly that ritual
//! and nothing else — it then hands the results straight to
//! [`verify_source_proof_by_token`].
//!
//! It is **strictly additive**: the RDF-native functions are unchanged and remain
//! the entry point for a caller who already has the credential's triples. Nothing
//! here weakens or bypasses a check — [`verify_vc_json`] performs the *same*
//! off-circuit verification, just from a different starting shape.
//!
//! ```text
//! VC JSON-LD document
//!    ├─ split           → unsecured document | proof
//!    ├─ proof config    = proof − proofValue, @context ← document.@context   (DI §3.2.2)
//!    ├─ multibase       → proofValue (`z` or `u` by suite) → raw signature bytes
//!    ├─ expand (sparq-jsonld, caller-supplied contexts, NO network), refusing JSON
//!    │  members that would not reach the signed RDF
//!    ├─ expanded form (sparq-jsonld) → RDF triples
//!    └─ verify_source_proof_by_token(credential, proof_config, cryptosuite, pk, sig)
//! ```
//!
//! # Derived proofs of the selective-disclosure suites
//! [`parse_sd_vc_json`] takes the same envelope for `bbs-2023` and `ecdsa-sd-2023`,
//! whose `proofValue` is unpadded base64url Multibase (`u`). It returns an
//! [`SdVcEnvelope`], whose [`presentation`](SdVcEnvelope::presentation) goes to
//! [`ingest_disclosed_vc`](crate::vc_bridge_sd::ingest_disclosed_vc) together with the
//! host's verifier. This module does not check the derived proof, nor that it is a
//! derived proof and not the issuer's base proof: that is the verifier's work.
//!
//! # No ambient network — the `contexts` allowlist (load-bearing)
//! Expansion reads remote contexts **exclusively** from the
//! caller-supplied `contexts` slice, and a referenced `@context` URL that is not in
//! it is refused by name. That slice *is* the allowlist: this crate opens no socket
//! and links no HTTP client, matching `sparq_jsonld::NoopLoader`'s deny-by-default
//! posture and sparq-wasm's `jsonld-contexts` binding. Practically this means a VC
//! quoting `"@context": "https://www.w3.org/ns/credentials/v2"` verifies here only
//! if the host passes that context document in — resolving it is the host's policy
//! decision, not this module's.
//!
//! Honest consequence: because the RDF is produced by *this* expansion, an
//! attacker-supplied context document changes the bytes that get hashed. Supplying
//! a context you do not trust is equivalent to supplying a credential you do not
//! trust — the DI signature is still checked, so a mismatched context makes
//! verification **fail**, it does not make a forged credential pass.
//!
//! # Honest scope boundary
//! - **Default graph only.** The credential and the proof config must expand to
//!   triples in the default graph. A `@graph` container that yields quads in a
//!   *named* graph is refused ([`VcBridgeError::NamedGraphUnsupported`]) rather
//!   than flattened, because flattening would change the very N-Quads the DI hash
//!   covers. (Strip/normalise such a document before calling.)
//! - **One `proof`.** A `proof` array (proof sets / chains) is refused; the bridge
//!   verifies a single Data-Integrity proof.
//! - `mldsa44-rdfc-2024` requires unpadded base64url Multibase (`u`).
//!   Ed25519 and ECDSA require base58btc (`z`). [`parse_sd_vc_json`] requires `u`.
//! - **No `did:` resolution.** As in [`crate::vc_bridge`], the caller supplies the
//!   *resolved* issuer key bytes. `proof.verificationMethod` is returned verbatim
//!   in the [`VcEnvelope`] so the caller can check it names the key it resolved —
//!   this module does **not** check that binding for you.
//! - All suites require the literal JSON string `"DataIntegrityProof"` for
//!   `proof.type`. Aliases are rejected even if they expand to the same IRI.
//!   Verification also checks the expanded RDF type in the signed configuration.
//! - **Not externally audited** (sq-qhy4). Off-circuit, ingest-time host
//!   verification; asserts no in-circuit or query-soundness property.

use crate::vc_bridge::{
    check_proof_config, proof_iri, verify_source_proof_by_token, VcBridgeError,
    VerifiedProofOptions,
};
use crate::vc_bridge_sd::{SdCryptosuite, SdPresentation};
use oxrdf::{GraphName, Triple};
use serde_json::{Map, Value};

/// The JSON key holding the Data-Integrity proof on a secured VC.
const PROOF_KEY: &str = "proof";
/// The JSON key holding the multibase-encoded signature inside a proof.
const PROOF_VALUE_KEY: &str = "proofValue";
/// The `@context` key, copied from the document onto the proof configuration.
const CONTEXT_KEY: &str = "@context";

/// A DI-secured VC JSON document decomposed into everything the RDF-native bridge
/// needs, plus the proof metadata a caller must inspect for itself.
///
/// Produced by [`parse_vc_json`]; the fields are exactly the arguments of
/// [`verify_source_proof_by_token`] plus `verification_method`.
#[derive(Debug, Clone)]
pub struct VcEnvelope {
    /// The **unsecured document** (the VC with `proof` removed) expanded to RDF.
    /// This is the `credential` argument of the RDF-native bridge, and the graph a
    /// caller re-commits with [`crate::vc_bridge::ingest_verified_vc`].
    pub credential: Vec<Triple>,
    /// The **proof configuration** — the proof node without `proofValue`, carrying
    /// the document's `@context` — expanded to RDF (DI §3.2.2).
    pub proof_config: Vec<Triple>,
    /// The verbatim `proof.cryptosuite` token, NOT yet resolved to a
    /// [`crate::vc_bridge::VcCryptosuite`] (resolution is fail-closed and happens
    /// inside [`verify_source_proof_by_token`], so an out-of-scope suite like
    /// `bbs-2023` parses here and is rejected there).
    pub cryptosuite: String,
    /// The single expanded `sec:verificationMethod` IRI. Its spelling must match
    /// `proof.verificationMethod` verbatim. **The caller must check this
    /// names the key it resolved** — this module performs no `did:` dereference
    /// and no binding check.
    pub verification_method: String,
    /// The multibase-decoded `proofValue`: the raw signature bytes.
    pub signature: Vec<u8>,
}

/// Split a DI-secured VC JSON-LD document into a [`VcEnvelope`] **without
/// verifying anything**.
///
/// `contexts` is the `@context`-URL allowlist: an ordered slice of
/// `(url, context_document_text)` pairs the host has already retrieved. A URL the
/// document references but the slice does not carry is refused by name; nothing
/// here touches the network. A duplicate URL takes its FIRST value.
///
/// Every failure is a fail-closed `Err`, never a panic: malformed JSON, a missing
/// or non-object `proof`, a `proof` array, a missing `cryptosuite` /
/// `verificationMethod` / `proofPurpose` / `proofValue`, invalid timestamps, an
/// incorrect multibase, an unavailable `@context`, a JSON member that expansion drops
/// (such as an unmapped term), a document above the limits of [`sparq_vc::jsonld`], or an expansion that escapes
/// the default graph. The verification method must match its single expanded
/// IRI verbatim. The type must be the string `"DataIntegrityProof"`. The purpose
/// and any challenge or timestamps must also be JSON strings.
///
/// Use this when you want the pieces (e.g. to re-commit via
/// [`crate::vc_bridge::ingest_verified_vc`]); use [`verify_vc_json`] when you want
/// the verification too.
pub fn parse_vc_json(
    vc_json: &str,
    contexts: &[(&str, &str)],
) -> Result<VcEnvelope, VcBridgeError> {
    parse_envelope(vc_json, contexts, |cryptosuite, proof_value| {
        if cryptosuite == sparq_vc::MLDSA44_RDFC_2024 {
            sparq_vc::decode_mldsa44_proof_value(proof_value)
                .map_err(|err| VcBridgeError::MalformedVcJson(err.to_string()))
        } else {
            decode_multibase_base58btc(proof_value)
        }
    })
}

/// [`parse_vc_json`] with the suite's own `proofValue` decoder, which receives
/// `proof.cryptosuite` and `proof.proofValue` before anything is expanded.
fn parse_envelope(
    vc_json: &str,
    contexts: &[(&str, &str)],
    decode: impl FnOnce(&str, &str) -> Result<Vec<u8>, VcBridgeError>,
) -> Result<VcEnvelope, VcBridgeError> {
    let document: Value = serde_json::from_str(vc_json)
        .map_err(|e| VcBridgeError::MalformedVcJson(format!("not valid JSON: {}", e)))?;
    let mut document = match document {
        Value::Object(map) => map,
        _ => {
            return Err(VcBridgeError::MalformedVcJson(
                "the VC document must be a JSON object".to_string(),
            ))
        }
    };

    // 1. Split the proof off. `remove` is what makes the remainder the *unsecured*
    //    document — the DI transform hashes the credential WITHOUT its proof.
    let proof = document.remove(PROOF_KEY).ok_or_else(|| {
        VcBridgeError::MalformedVcJson("the VC document has no `proof`".to_string())
    })?;
    let mut proof = match proof {
        Value::Object(map) => map,
        // A proof SET/CHAIN is a real DI feature and deliberately out of scope:
        // verifying "the" proof of a document with several is a policy choice
        // (which one? all? in what order?) this bridge does not make for the caller.
        Value::Array(_) => {
            return Err(VcBridgeError::MalformedVcJson(
                "`proof` is an array (proof set/chain); this bridge verifies a single \
                 Data-Integrity proof — select one and present it as an object"
                    .to_string(),
            ))
        }
        _ => {
            return Err(VcBridgeError::MalformedVcJson(
                "`proof` must be a JSON object".to_string(),
            ))
        }
    };

    // 2. Read the proof metadata, then remove `proofValue` — the signature is not
    //    part of what the signature covers.
    let cryptosuite = required_string(&proof, "cryptosuite")?.to_owned();
    let method_spelling = required_string(&proof, "verificationMethod")?.to_owned();
    let proof_value = required_string(&proof, PROOF_VALUE_KEY)?;
    if required_string(&proof, "type")? != sparq_vc::PROOF_TYPE {
        return Err(VcBridgeError::MalformedVcJson(
            "`proof.type` must be DataIntegrityProof".into(),
        ));
    }
    let signature = decode(&cryptosuite, proof_value)?;
    proof.remove(PROOF_VALUE_KEY);

    required_string(&proof, "proofPurpose")?;
    if proof.contains_key("challenge") {
        required_string(&proof, "challenge")?;
    }
    for field in ["created", "expires"] {
        if proof.contains_key(field) {
            let time = required_string(&proof, field)?;
            sparq_vc::validate_created_zoned(time).map_err(|_| {
                VcBridgeError::MalformedVcJson(format!("invalid `proof.{field}` timestamp"))
            })?;
        }
    }

    // 3. DI §3.2.2 step 4: the proof configuration takes the *document's*
    //    `@context`, replacing whatever the proof node carried. Without this the
    //    proof config expands under a different context and its canonical N-Quads
    //    — hence `proofConfigHash` — differ from what the issuer signed.
    match document.get(CONTEXT_KEY) {
        Some(ctx) => {
            proof.insert(CONTEXT_KEY.to_string(), ctx.clone());
        }
        None => {
            proof.remove(CONTEXT_KEY);
        }
    }

    let credential = expand_to_triples(&Value::Object(document), contexts, "credential")?;
    let proof_config = expand_to_triples(&Value::Object(proof), contexts, "proof configuration")?;
    let verification_method = proof_iri(
        &proof_config,
        "https://w3id.org/security#verificationMethod",
    )
    .map_err(|_| VcBridgeError::MalformedVcJson("expected one verificationMethod IRI".into()))?
    .to_owned();
    if verification_method != method_spelling {
        return Err(VcBridgeError::MalformedVcJson(
            "`proof.verificationMethod` must spell the expanded IRI verbatim".into(),
        ));
    }
    Ok(VcEnvelope {
        credential,
        proof_config,
        cryptosuite,
        verification_method,
        signature,
    })
}

/// Parse a DI-secured VC JSON-LD document **and** verify its Data-Integrity proof
/// off-circuit under `issuer_pk`.
///
/// Exactly [`parse_vc_json`] followed by [`verify_source_proof_by_token`] — the
/// same fail-closed RDF-native verification the bridge has always done, reached
/// from a JSON envelope instead of from triples. In particular the
/// `ecdsa-rdfc-2019` curve profile (P-256/SHA-256 vs P-384/SHA-384) is still
/// resolved from `issuer_pk`. After expansion, optional `dcterms:created` and
/// `sec:expiration` each require a single valid `xsd:dateTime` with a time zone. Their
/// signed spelling is preserved.
///
/// `issuer_pk` is the **already-resolved** verification key (Ed25519 32B,
/// ML-DSA-44 1312B or ECDSA SEC1). Returns the envelope, so that the caller can re-commit
/// with [`crate::vc_bridge::ingest_verified_vc`], and the signed proof options. Check
/// that their verification method names the key you resolved, that the purpose and issuer
/// are the ones you expect, and the clock with [`sparq_vc::check_validity`] — this
/// function does none of these. Asserts no in-circuit /
/// query-soundness property (sq-qhy4).
pub fn verify_vc_json(
    vc_json: &str,
    contexts: &[(&str, &str)],
    issuer_pk: &[u8],
) -> Result<(VcEnvelope, VerifiedProofOptions), VcBridgeError> {
    let envelope = parse_vc_json(vc_json, contexts)?;
    let options = verify_source_proof_by_token(
        &envelope.credential,
        &envelope.proof_config,
        &envelope.cryptosuite,
        issuer_pk,
        &envelope.signature,
    )?;
    Ok((envelope, options))
}

/// A derived `bbs-2023` or `ecdsa-sd-2023` credential, decomposed from its JSON-LD
/// document into the parts of an [`SdPresentation`]. Nothing in it has been verified.
///
/// Produced by [`parse_sd_vc_json`].
#[derive(Debug, Clone)]
pub struct SdVcEnvelope {
    /// The suite that `proof.cryptosuite` and the expanded proof configuration name.
    pub suite: SdCryptosuite,
    /// The disclosed statements: the document without `proof`, expanded to RDF.
    pub disclosed_credential: Vec<Triple>,
    /// The proof without `proofValue`, under the document's `@context`, expanded to
    /// RDF. Read the proof purpose and the times here after verification.
    pub proof_config: Vec<Triple>,
    /// The `sec:verificationMethod` IRI. **The caller must check that it names the key
    /// it resolved**, as for [`VcEnvelope::verification_method`].
    pub verification_method: String,
    /// The decoded `proofValue`, for the host's verifier.
    pub derived_proof_value: Vec<u8>,
}

impl SdVcEnvelope {
    /// The presentation to pass to [`verify_disclosed_proof`] or
    /// [`ingest_disclosed_vc`], under the issuer key that the caller resolved.
    ///
    /// [`verify_disclosed_proof`]: crate::vc_bridge_sd::verify_disclosed_proof
    /// [`ingest_disclosed_vc`]: crate::vc_bridge_sd::ingest_disclosed_vc
    pub fn presentation<'a>(&'a self, issuer_pk: &'a [u8]) -> SdPresentation<'a> {
        SdPresentation {
            suite: self.suite,
            disclosed_credential: &self.disclosed_credential,
            proof_config: &self.proof_config,
            derived_proof_value: &self.derived_proof_value,
            issuer_pk,
        }
    }
}

/// Split a derived selective-disclosure credential into an [`SdVcEnvelope`] **without
/// verifying anything**.
///
/// The envelope rules and the `contexts` allowlist are those of [`parse_vc_json`],
/// with these differences:
/// - only `bbs-2023` and `ecdsa-sd-2023` are accepted. Any other suite, the `rdfc`
///   ones included, is [`VcBridgeError::UnsupportedCryptosuite`];
/// - `proofValue` is unpadded base64url Multibase (`u`), the only encoding that these
///   suites use;
/// - the expanded configuration must be one `sec:DataIntegrityProof` node whose
///   `sec:cryptosuite` is the same suite, so a context can't point the verifier of one
///   suite at a configuration that names another.
///
/// The result claims nothing about the disclosure (sq-qhy4). That a proof is genuine
/// rests on the [`SelectiveDisclosureVerifier`] that the caller passes on.
///
/// [`SelectiveDisclosureVerifier`]: crate::vc_bridge_sd::SelectiveDisclosureVerifier
pub fn parse_sd_vc_json(
    vc_json: &str,
    contexts: &[(&str, &str)],
) -> Result<SdVcEnvelope, VcBridgeError> {
    let sd_suite = |token: &str| {
        SdCryptosuite::from_token(token)
            .ok_or_else(|| VcBridgeError::UnsupportedCryptosuite(token.to_owned()))
    };
    let envelope = parse_envelope(vc_json, contexts, |cryptosuite, proof_value| {
        sd_suite(cryptosuite)?;
        decode_multibase_base64url(proof_value)
    })?;
    let suite = sd_suite(&envelope.cryptosuite)?;
    check_proof_config(&envelope.credential, &envelope.proof_config, suite.token()).map_err(
        |_| {
            VcBridgeError::MalformedVcJson(format!(
                "the expanded proof configuration is not one {} proof",
                suite.token()
            ))
        },
    )?;
    Ok(SdVcEnvelope {
        suite,
        disclosed_credential: envelope.credential,
        proof_config: envelope.proof_config,
        verification_method: envelope.verification_method,
        derived_proof_value: envelope.signature,
    })
}

/// Read a required string member of the proof object, fail-closed on absent or
/// wrong-typed.
fn required_string<'a>(proof: &'a Map<String, Value>, key: &str) -> Result<&'a str, VcBridgeError> {
    match proof.get(key) {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(VcBridgeError::MalformedVcJson(format!(
            "`proof.{}` must be a string",
            key
        ))),
        None => Err(VcBridgeError::MalformedVcJson(format!(
            "`proof.{}` is missing",
            key
        ))),
    }
}

/// Decode a multibase `proofValue`. Only `z` (base58-btc) is accepted — the
/// encoding the Ed25519 and ECDSA suites specify. Any other prefix is refused
/// rather than guessed at, because guessing an alphabet silently changes the
/// signature bytes.
fn decode_multibase_base58btc(proof_value: &str) -> Result<Vec<u8>, VcBridgeError> {
    let mut chars = proof_value.chars();
    match chars.next() {
        Some('z') => {}
        Some(other) => {
            return Err(VcBridgeError::MalformedVcJson(format!(
                "`proof.proofValue` uses multibase prefix {:?}; only `z` (base58-btc) is \
                 implemented for this suite",
                other
            )))
        }
        None => {
            return Err(VcBridgeError::MalformedVcJson(
                "`proof.proofValue` is empty".to_string(),
            ))
        }
    }
    bs58::decode(chars.as_str())
        .into_vec()
        .map_err(|e| VcBridgeError::MalformedVcJson(format!("`proof.proofValue`: {}", e)))
}

/// Decode the `u` (unpadded base64url) multibase `proofValue` of the
/// selective-disclosure suites. As for base58-btc, another prefix is refused.
fn decode_multibase_base64url(proof_value: &str) -> Result<Vec<u8>, VcBridgeError> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let encoded = proof_value.strip_prefix('u').ok_or_else(|| {
        VcBridgeError::MalformedVcJson(
            "`proof.proofValue` must use multibase prefix `u` (unpadded base64url) for this suite"
                .to_string(),
        )
    })?;
    URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|e| VcBridgeError::MalformedVcJson(format!("`proof.proofValue`: {}", e)))
}

/// Expand a JSON-LD document to the RDF triples the DI transform canonicalises.
///
/// [`sparq_vc::jsonld::expand`] bounds the expansion and refuses members that would
/// not reach the signed RDF. Remote `@context` resolution is restricted to `contexts` (see the module docs);
/// `what` names the half being expanded so an error says which one failed.
fn expand_to_triples(
    document: &Value,
    contexts: &[(&str, &str)],
    what: &str,
) -> Result<Vec<Triple>, VcBridgeError> {
    let expanded = sparq_vc::jsonld::expand(document, contexts).map_err(|e| {
        let why = format!("the {}: {}", what, e);
        match e {
            sparq_vc::jsonld::JsonLdRefusal::Expansion(_) => VcBridgeError::JsonLdExpansion(why),
            _ => VcBridgeError::MalformedVcJson(why),
        }
    })?;

    // The expanded text has no `@context`, so this parser loads nothing.
    sparq_jsonld::untrusted::check_untrusted_jsonld(expanded.as_bytes()).map_err(|e| {
        VcBridgeError::JsonLdExpansion(format!("the expanded {what} is refused: {e}"))
    })?;
    let quads = sparq_jsonld::quads::to_quads(
        &expanded,
        None,
        &sparq_jsonld::NoopLoader,
        sparq_jsonld::to_rdf::ToRdfLimits::for_input_len(expanded.len()),
    )
    .map_err(|e| VcBridgeError::JsonLdExpansion(format!("expanding the {what}: {e}")))?;

    let mut triples = Vec::with_capacity(quads.len());
    for quad in quads {
        // Flattening a named graph into the default graph would change the very
        // N-Quads the DI hash covers, so refuse instead.
        if quad.graph_name != GraphName::DefaultGraph {
            return Err(VcBridgeError::NamedGraphUnsupported);
        }
        triples.push(Triple::new(quad.subject, quad.predicate, quad.object));
    }
    Ok(triples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::salt_from_bytes;
    use crate::vc_bridge::{
        hash_data_from_triples, hash_data_from_triples_sha384, ingest_verified_vc, VcCryptosuite,
    };
    use oxrdf::NamedNode;

    /// A self-contained JSON-LD `@context` for the fixtures below.
    ///
    /// Deliberately INLINE (not a URL) for most tests, so they exercise the
    /// expansion + hashing + verification path without any context-resolution
    /// policy in the way. It maps the Data-Integrity proof terms onto the real
    /// `https://w3id.org/security#` vocabulary the `rdfc` suites canonicalise, so
    /// the proof config expands to the same SHAPE the W3C vectors publish.
    const CONTEXT: &str = r#"{
        "id": "@id",
        "type": "@type",
        "sec": "https://w3id.org/security#",
        "xsd": "http://www.w3.org/2001/XMLSchema#",
        "DataIntegrityProof": "sec:DataIntegrityProof",
        "cryptosuite": {"@id": "sec:cryptosuite", "@type": "sec:cryptosuiteString"},
        "proofPurpose": {"@id": "sec:proofPurpose", "@type": "@vocab"},
        "assertionMethod": "sec:assertionMethod",
        "verificationMethod": {"@id": "sec:verificationMethod", "@type": "@id"},
        "created": {"@id": "http://purl.org/dc/terms/created", "@type": "xsd:dateTime"},
        "expires": {"@id": "sec:expiration", "@type": "xsd:dateTime"},
        "challenge": "sec:challenge",
        "alumniOf": "https://example.org/vc#alumniOf",
        "issuer": {"@id": "https://example.org/vc#issuer", "@type": "@id"},
        "credentialSubject": {"@id": "https://example.org/vc#credentialSubject", "@type": "@id"}
    }"#;

    /// The URL the by-reference variants quote for [`CONTEXT`].
    const CONTEXT_URL: &str = "https://example.org/contexts/test-v1";

    /// [`CONTEXT`] as a retrievable *context document* — a JSON-LD context
    /// document is the `{"@context": …}` wrapper, not the bare term map.
    fn context_document() -> String {
        format!(r#"{{"@context": {}}}"#, CONTEXT)
    }

    /// A DI-secured VC with an INLINE `@context`, parameterised by suite token and
    /// `proofValue` so a test can sign it for real.
    fn vc_json(context: &str, cryptosuite: &str, proof_value: &str) -> String {
        // Positional args (not inline captures) — the repo-wide convention that
        // dodges the CodeQL `rust/unused-variable` false positive.
        format!(
            r#"{{
              "@context": {},
              "id": "urn:uuid:58172aac-d8ba-11ed-83dd-0b3aef56cc33",
              "issuer": "https://vc.example/issuers/5678",
              "credentialSubject": {{
                "id": "did:example:abcdefgh",
                "alumniOf": "The School of Examples"
              }},
              "proof": {{
                "type": "DataIntegrityProof",
                "cryptosuite": "{}",
                "created": "2023-02-24T23:36:38Z",
                "verificationMethod": "did:example:issuer#key-1",
                "proofPurpose": "assertionMethod",
                "proofValue": "{}"
              }}
            }}"#,
            context, cryptosuite, proof_value
        )
    }

    /// base58-btc encode, so a test can build a real `proofValue` from a real
    /// signature (the decode side is `bs58`, so this is a genuine round trip
    /// through the module's own decoder).
    fn multibase_z(bytes: &[u8]) -> String {
        format!("z{}", bs58::encode(bytes).into_string())
    }

    /// Sign the envelope's own `hashData` with a fresh Ed25519 key and rebuild the
    /// VC around the resulting `proofValue`. Returns `(vc_json, public_key)`.
    fn signed_eddsa_vc(context: &str) -> (String, Vec<u8>) {
        use ed25519_dalek::{Signer, SigningKey};
        // Parse once with a PLACEHOLDER proofValue purely to derive the triples;
        // `proofValue` is stripped before the proof config is built, so the
        // placeholder cannot affect the hashData.
        let draft = vc_json(context, "eddsa-rdfc-2022", &multibase_z(&[0u8; 64]));
        let ctx_doc = context_document();
        let env = parse_vc_json(&draft, &[(CONTEXT_URL, &ctx_doc)]).expect("draft must parse");
        let hd = hash_data_from_triples(&env.credential, &env.proof_config).unwrap();

        let sk = SigningKey::from_bytes(&[11u8; 32]);
        let sig = sk.sign(&hd);
        (
            vc_json(context, "eddsa-rdfc-2022", &multibase_z(&sig.to_bytes())),
            sk.verifying_key().as_bytes().to_vec(),
        )
    }

    // --- the happy path, end to end ---------------------------------------------

    #[test]
    fn signed_vc_json_verifies_and_reaches_the_commitment_pipeline() {
        let (vc, pk) = signed_eddsa_vc(CONTEXT);
        let (env, options) =
            verify_vc_json(&vc, &[], &pk).expect("a genuine VC envelope must verify");
        assert_eq!(options.verification_method, env.verification_method);
        assert_eq!(options.purpose, "https://w3id.org/security#assertionMethod");
        assert_eq!(options.created.as_deref(), Some("2023-02-24T23:36:38Z"));
        assert_eq!((options.expires, options.issuer), (None, None));

        // The envelope carries the proof metadata verbatim, for the caller's own
        // verification-method binding check.
        assert_eq!(env.cryptosuite, "eddsa-rdfc-2022");
        assert_eq!(env.verification_method, "did:example:issuer#key-1");
        assert_eq!(env.signature.len(), 64);

        // The credential half is the UNSECURED document: the proof node's triples
        // must not be in it.
        assert!(
            !env.credential.iter().any(|t| t
                .predicate
                .as_str()
                .starts_with("https://w3id.org/security#")),
            "the proof must be split off before the credential is expanded"
        );
        assert!(!env.credential.is_empty() && !env.proof_config.is_empty());

        // ...and it feeds the RDF-native bridge unchanged.
        let ingested = ingest_verified_vc(
            NamedNode::new("urn:uuid:58172aac-d8ba-11ed-83dd-0b3aef56cc33").unwrap(),
            &env.credential,
            &env.proof_config,
            VcCryptosuite::EddsaRdfc2022,
            &pk,
            &env.signature,
            salt_from_bytes(&[5u8; 32]),
        )
        .expect("a verified JSON VC must ingest");
        assert_eq!(
            ingested.registry_entry().source_cryptosuite.as_deref(),
            Some("eddsa-rdfc-2022")
        );
    }

    fn signing_input() -> (Vec<Triple>, sparq_vc::ProofConfig) {
        let draft = parse_vc_json(&vc_json(CONTEXT, sparq_vc::CRYPTOSUITE, "z1"), &[]).unwrap();
        let config = sparq_vc::ProofConfig::new(draft.verification_method)
            .with_created("2023-02-24T23:36:38Z");
        (draft.credential, config)
    }

    fn signed_mldsa44_vc() -> (String, [u8; sparq_vc::mldsa::KEY_BYTES]) {
        let (doc, config) = signing_input();
        let sk = sparq_vc::MlDsa44SigningKey::from_seed(&[21; 32]);
        let proof = sparq_vc::sign_mldsa44(&doc, &sk, &config).unwrap();
        let json = vc_json(CONTEXT, &proof.cryptosuite, &proof.proof_value);
        (json, sk.verifying_key())
    }

    #[test]
    fn mldsa44_json_binds_the_suite_key_and_registry_entry() {
        let suite = VcCryptosuite::Mldsa44Rdfc2024;
        let (json, key) = signed_mldsa44_vc();
        let (env, _) = verify_vc_json(&json, &[], &key).unwrap();
        let ingested = ingest_verified_vc(
            NamedNode::new("urn:vc:example").unwrap(),
            &env.credential,
            &env.proof_config,
            suite,
            &key,
            &env.signature,
            salt_from_bytes(&[5; 32]),
        )
        .unwrap();
        assert_eq!(
            ingested.registry_entry().source_cryptosuite.as_deref(),
            Some("mldsa44-rdfc-2024")
        );
        let mut other = key;
        other[0] ^= 1;
        assert!(matches!(
            verify_vc_json(&json, &[], &other),
            Err(VcBridgeError::VerificationFailed)
        ));
        assert!(matches!(
            verify_vc_json(&json, &[], &key[1..]),
            Err(VcBridgeError::MalformedPublicKey)
        ));
        assert!(verify_vc_json(&json.replace("School", "College"), &[], &key).is_err());
        let mut wrong_encoding: Value = serde_json::from_str(&json).unwrap();
        wrong_encoding["proof"]["proofValue"] = multibase_z(&env.signature).into();
        assert!(verify_vc_json(&wrong_encoding.to_string(), &[], &key).is_err());
        assert!(
            verify_vc_json(&json.replace(suite.token(), "eddsa-rdfc-2022"), &[], &key).is_err()
        );
    }

    // Check the signature inputs independently of JSON proof-option validation.
    fn expanded_config(vc: &Value) -> Vec<Triple> {
        let mut config = vc["proof"].clone();
        config.as_object_mut().unwrap().remove(PROOF_VALUE_KEY);
        config[CONTEXT_KEY] = vc[CONTEXT_KEY].clone();
        expand_to_triples(&config, &[], "proof configuration").unwrap()
    }

    fn check_signed_options(original: &Value, key: &[u8]) {
        let (valid, _) = verify_vc_json(&original.to_string(), &[], key).unwrap();
        let reject = |field: &str, value: Value| {
            let mut changed = original.clone();
            changed["proof"][field] = value;
            verify_source_proof_by_token(
                &valid.credential,
                &expanded_config(&changed),
                &valid.cryptosuite,
                key,
                &valid.signature,
            )
            .unwrap();
            assert!(
                matches!(
                    verify_vc_json(&changed.to_string(), &[], key),
                    Err(VcBridgeError::MalformedVcJson(msg)) if msg.contains(field)
                ),
                "{}: {field}",
                valid.cryptosuite
            );
        };
        if original["proof"].get("challenge").is_some() {
            reject("challenge", serde_json::json!(["n"]));
            return;
        }
        reject("type", serde_json::json!(["DataIntegrityProof"]));
        reject("type", "sec:DataIntegrityProof".into());
        reject("challenge", serde_json::json!([]));
        reject("proofPurpose", serde_json::json!(["assertionMethod"]));
        reject("created", serde_json::json!(["2023-02-24T23:36:38Z"]));
        reject("expires", serde_json::json!([]));
        for field in ["created", "expires"] {
            let mut changed = original.clone();
            for time in ["2023-02-29T23:36:38Z", "2023-02-24T23:36:38"] {
                changed["proof"][field] = time.into();
                assert!(matches!(
                    parse_vc_json(&changed.to_string(), &[]),
                    Err(VcBridgeError::MalformedVcJson(msg)) if msg.contains(field)
                ));
            }
        }
    }

    #[test]
    fn signed_json_options_require_strings_before_expansion() {
        use p256::ecdsa::signature::Signer;
        let (doc, config) = signing_input();
        let ed = sparq_vc::SigningKey::from_seed(&[11; 32]);
        let ml = sparq_vc::MlDsa44SigningKey::from_seed(&[21; 32]);
        let p256 = p256::ecdsa::SigningKey::from_slice(&[11; 32]).unwrap();
        let p384 = p384::ecdsa::SigningKey::from_slice(&[13; 48]).unwrap();

        for options in [config.clone(), config.with_challenge("n")] {
            let check = |suite: &str, proof_value: &str, key: &[u8]| {
                let mut vc: Value =
                    serde_json::from_str(&vc_json(CONTEXT, suite, proof_value)).unwrap();
                if let Some(challenge) = &options.challenge {
                    vc["proof"]["challenge"] = challenge.as_str().into();
                }
                check_signed_options(&vc, key);
            };
            let proof = sparq_vc::sign(&doc, &ed, &options).unwrap();
            check(
                &proof.cryptosuite,
                &proof.proof_value,
                ed.verifying_key().as_bytes(),
            );
            let proof = sparq_vc::sign_mldsa44(&doc, &ml, &options).unwrap();
            check(&proof.cryptosuite, &proof.proof_value, &ml.verifying_key());

            let suite = sparq_vc::ECDSA_RDFC_2019;
            let config = options.to_triples(suite).unwrap();
            let sig: p256::ecdsa::Signature =
                p256.sign(&hash_data_from_triples(&doc, &config).unwrap());
            check(
                suite,
                &multibase_z(&sig.to_bytes()),
                p256.verifying_key().to_sec1_point(true).as_bytes(),
            );
            let sig: p384::ecdsa::Signature =
                p384.sign(&hash_data_from_triples_sha384(&doc, &config).unwrap());
            check(
                suite,
                &multibase_z(&sig.to_bytes()),
                p384.verifying_key().to_sec1_point(true).as_bytes(),
            );
        }
    }

    #[test]
    fn expanded_method_must_be_one_iri() {
        let (json, key) = signed_mldsa44_vc();
        let original: Value = serde_json::from_str(&json).unwrap();
        for coercion in [serde_json::json!("sec:verificationMethod"), Value::Null] {
            let mut changed = original.clone();
            changed[CONTEXT_KEY]["verificationMethod"] = coercion;
            assert!(matches!(
                parse_vc_json(&changed.to_string(), &[]),
                Err(VcBridgeError::MalformedVcJson(_))
            ));
        }
        let mut duplicate = original;
        duplicate[CONTEXT_KEY]["second"] = serde_json::json!({
            "@id": "sec:verificationMethod", "@type": "@id"
        });
        duplicate["proof"]["second"] = "urn:another".into();
        assert!(matches!(
            verify_vc_json(&duplicate.to_string(), &[], &key),
            Err(VcBridgeError::MalformedVcJson(_))
        ));
    }

    /// The proof config must carry the DOCUMENT's `@context` (DI §3.2.2 step 4),
    /// so it expands to the security vocabulary rather than to nothing.
    #[test]
    fn proof_config_expands_under_the_documents_context() {
        let (vc, _) = signed_eddsa_vc(CONTEXT);
        let env = parse_vc_json(&vc, &[]).unwrap();
        let predicates: Vec<&str> = env
            .proof_config
            .iter()
            .map(|t| t.predicate.as_str())
            .collect();
        assert!(
            predicates.contains(&"https://w3id.org/security#cryptosuite"),
            "proof config predicates: {:?}",
            predicates
        );
        assert!(predicates.contains(&"https://w3id.org/security#verificationMethod"));
        assert!(predicates.contains(&"http://purl.org/dc/terms/created"));
        // `proofValue` is NOT part of what the signature covers.
        assert!(
            !predicates.iter().any(|p| p.ends_with("proofValue")),
            "proofValue must be stripped from the proof configuration"
        );
    }

    /// The P-384 profile reaches the same envelope path, and the curve is still
    /// resolved from the KEY — nothing in the JSON names it. sq-txg1y.
    #[test]
    fn ecdsa_p384_vc_json_verifies_through_the_envelope() {
        use p384::ecdsa::{signature::Signer, Signature, SigningKey};
        let draft = vc_json(CONTEXT, "ecdsa-rdfc-2019", &multibase_z(&[0u8; 96]));
        let env = parse_vc_json(&draft, &[]).unwrap();
        let hd = hash_data_from_triples_sha384(&env.credential, &env.proof_config).unwrap();

        let sk = SigningKey::from_slice(&[13u8; 48]).unwrap();
        let sig: Signature = sk.sign(&hd);
        let pk = sk.verifying_key().to_sec1_point(true).as_bytes().to_vec();
        let vc = vc_json(CONTEXT, "ecdsa-rdfc-2019", &multibase_z(&sig.to_bytes()));

        let (verified, _) = verify_vc_json(&vc, &[], &pk).expect("P-384 VC envelope must verify");
        assert_eq!(verified.signature.len(), 96);

        // Mutation: the SAME JSON under a P-256 key cannot verify (and the widths
        // no longer line up), so the profile really is key-driven here too.
        let p256_pk = p256::ecdsa::SigningKey::from_slice(&[13u8; 32])
            .unwrap()
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes()
            .to_vec();
        assert!(matches!(
            verify_vc_json(&vc, &[], &p256_pk),
            Err(VcBridgeError::MalformedSignature)
        ));
    }

    #[test]
    fn signed_leap_days_match_library_validation_in_rdf_and_json_ld() {
        use crate::vc_bridge::verify_source_proof;
        use p256::ecdsa::{signature::Signer, Signature, SigningKey};

        let sk = SigningKey::from_slice(&[11; 32]).unwrap();
        let pk = sk.verifying_key().to_sec1_point(true);
        let suite = VcCryptosuite::EcdsaRdfc2019;
        let doc = parse_vc_json(&vc_json(CONTEXT, suite.token(), "z1"), &[])
            .unwrap()
            .credential;
        for (date, valid) in [
            ("2024-02-29T23:36:38Z", true),
            ("2024-02-29T23:36:38.00+00:00", true),
            ("2023-02-29T23:36:38Z", false),
        ] {
            let json = |value: &str| {
                vc_json(CONTEXT, suite.token(), value).replace("2023-02-24T23:36:38Z", date)
            };
            let cfg = expanded_config(&serde_json::from_str(&json("z1")).unwrap());
            assert!(cfg.iter().any(
                |t| t.predicate.as_str() == "http://purl.org/dc/terms/created"
                    && matches!(&t.object, oxrdf::Term::Literal(l) if l.value() == date)
            ));
            let data = hash_data_from_triples(&doc, &cfg).unwrap();
            let sig: Signature = sk.sign(&data);
            let sig = sig.to_bytes();
            sparq_vc::verify_ecdsa_hash_data(pk.as_bytes(), &data, &sig).unwrap();
            let rdf = verify_source_proof(&doc, &cfg, suite, pk.as_bytes(), &sig);
            let envelope = verify_vc_json(&json(&multibase_z(&sig)), &[], pk.as_bytes());
            assert_eq!((rdf.is_ok(), envelope.is_ok()), (valid, valid), "{date}");
        }
    }

    #[test]
    fn signed_expanded_suite_must_match_the_json_dispatch_token() {
        use p256::ecdsa::{signature::Signer, Signature, SigningKey};
        let mut vc: Value =
            serde_json::from_str(&vc_json(CONTEXT, "ecdsa-rdfc-2019", "z1")).unwrap();
        // An alias supplies the RDF suite while the envelope selects ECDSA.
        vc["@context"]["signedSuite"] = vc["@context"]["cryptosuite"].take();
        vc["@context"]["cryptosuite"] = "urn:other".into();
        vc["proof"]["signedSuite"] = "eddsa-rdfc-2022".into();
        let env = parse_vc_json(&vc.to_string(), &[]).unwrap();
        assert_eq!(env.cryptosuite, "ecdsa-rdfc-2019");
        assert!(env.proof_config.iter().any(|t| t.predicate.as_str()
            == "https://w3id.org/security#cryptosuite"
            && matches!(&t.object, oxrdf::Term::Literal(l) if l.value() == "eddsa-rdfc-2022")));
        let hd = hash_data_from_triples(&env.credential, &env.proof_config).unwrap();
        let sk = SigningKey::from_slice(&[11; 32]).unwrap();
        let pk = sk.verifying_key().to_sec1_point(true);
        let sig: Signature = sk.sign(&hd);
        vc["proof"]["proofValue"] = multibase_z(&sig.to_bytes()).into();
        let signed = vc.to_string();
        let parsed = parse_vc_json(&signed, &[]).unwrap();
        sparq_vc::verify_ecdsa_hash_data(pk.as_bytes(), &hd, &parsed.signature).unwrap();
        assert!(matches!(
            verify_vc_json(&signed, &[], pk.as_bytes()),
            Err(VcBridgeError::VerificationFailed)
        ));
    }

    // The check and the conversion to RDF must read the contexts in the same way.
    #[test]
    fn a_type_scoped_null_does_not_reach_a_nested_node() {
        let document = |name: Value| {
            let mut nested = serde_json::json!({"@id": "urn:b"});
            nested["name"] = name;
            serde_json::json!({
                "@context": {
                    "name": "urn:name", "link": "urn:link",
                    "Hides": {"@id": "urn:Hides", "@context": {"name": null}}
                },
                "@type": "Hides", "link": nested
            })
        };
        let triples = |name| expand_to_triples(&document(name), &[], "credential").unwrap();
        assert_eq!(triples("a".into()).len(), 3);
        assert_eq!(triples(serde_json::json!([])).len(), 2);
    }

    /// A member added after signing which expansion drops leaves the signed RDF unchanged.
    #[test]
    fn members_that_expansion_drops_are_refused() {
        let (vc, pk) = signed_eddsa_vc(CONTEXT);
        let original: Value = serde_json::from_str(&vc).unwrap();
        for (path, value) in [
            ("/credentialSubject", serde_json::json!({"role": "admin"})),
            ("/credentialSubject", serde_json::json!({"alumniOf": null})),
            ("/proof", serde_json::json!({"nonce": "n"})),
            ("", serde_json::json!({"type": "Unmapped"})),
        ] {
            let mut changed = original.clone();
            let target = changed.pointer_mut(path).unwrap().as_object_mut().unwrap();
            target.extend(value.as_object().unwrap().clone());
            assert!(
                matches!(
                    verify_vc_json(&changed.to_string(), &[], &pk),
                    Err(VcBridgeError::MalformedVcJson(_))
                ),
                "{path} {value}"
            );
        }
        let deep = (0..sparq_vc::jsonld::MAX_DEPTH).fold(
            serde_json::json!("a"),
            |v, _| serde_json::json!({"alumniOf": v}),
        );
        let mut changed = original;
        changed["credentialSubject"] = deep;
        assert!(matches!(
            parse_vc_json(&changed.to_string(), &[]),
            Err(VcBridgeError::MalformedVcJson(msg)) if msg.contains("limit")
        ));
    }

    // --- the context allowlist ---------------------------------------------------

    #[test]
    fn context_by_url_resolves_only_from_the_allowlist() {
        // The same document, but quoting the context by URL.
        let (vc, pk) = signed_eddsa_vc(&format!("\"{}\"", CONTEXT_URL));

        // Supplied: verifies, and produces the SAME RDF as the inline form (the
        // context is the same document, so the hashed bytes must agree).
        let ctx_doc = context_document();
        let (env, _) = verify_vc_json(&vc, &[(CONTEXT_URL, &ctx_doc)], &pk)
            .expect("an allowlisted context must resolve");
        let (inline_vc, _) = signed_eddsa_vc(CONTEXT);
        let inline = parse_vc_json(&inline_vc, &[]).unwrap();
        assert_eq!(
            hash_data_from_triples(&env.credential, &env.proof_config).unwrap(),
            hash_data_from_triples(&inline.credential, &inline.proof_config).unwrap(),
            "by-URL and inline forms of the same context must hash identically"
        );

        // Not supplied: fail-closed, naming the URL. No network is attempted.
        let err = verify_vc_json(&vc, &[], &pk).expect_err("an unlisted context must fail closed");
        match err {
            VcBridgeError::JsonLdExpansion(msg) => assert!(
                msg.contains(CONTEXT_URL),
                "the error must name the missing context: {}",
                msg
            ),
            other => panic!("expected JsonLdExpansion, got {:?}", other),
        }
    }

    // --- fail-closed envelope parsing --------------------------------------------

    #[test]
    fn malformed_envelopes_fail_closed() {
        let cases: [(&str, &str); 7] = [
            ("not json at all", "not valid JSON"),
            ("[]", "must be a JSON object"),
            (r#"{"id": "urn:x"}"#, "no `proof`"),
            (r#"{"proof": [{}]}"#, "proof set/chain"),
            (r#"{"proof": "z1"}"#, "`proof` must be a JSON object"),
            (
                r#"{"proof": {"verificationMethod": "did:example:1", "proofValue": "z1"}}"#,
                "`proof.cryptosuite` is missing",
            ),
            (
                r#"{"proof": {"cryptosuite": "eddsa-rdfc-2022", "verificationMethod": "did:example:1"}}"#,
                "`proof.proofValue` is missing",
            ),
        ];
        for (json, expected) in cases {
            match parse_vc_json(json, &[]) {
                Err(VcBridgeError::MalformedVcJson(msg)) => assert!(
                    msg.contains(expected),
                    "for {:?}: expected a message containing {:?}, got {:?}",
                    json,
                    expected,
                    msg
                ),
                other => panic!("for {:?}: expected MalformedVcJson, got {:?}", json, other),
            }
        }
    }

    #[test]
    fn non_base58_multibase_proof_value_fails_closed() {
        // Ed25519 requires base58btc even though ML-DSA-44 uses base64url.
        for pv in ["uAAAA", "f00ff", "", "z!!not-base58!!"] {
            let vc = vc_json(CONTEXT, "eddsa-rdfc-2022", pv);
            assert!(
                matches!(
                    parse_vc_json(&vc, &[]),
                    Err(VcBridgeError::MalformedVcJson(_))
                ),
                "proofValue {:?} must fail closed",
                pv
            );
        }
    }

    /// A tampered credential body must not verify — the whole point of routing
    /// through the RDF-native check rather than trusting the envelope.
    #[test]
    fn tampered_json_body_fails_closed() {
        let (vc, pk) = signed_eddsa_vc(CONTEXT);
        let tampered = vc.replace("The School of Examples", "The School of Forgeries");
        assert_ne!(vc, tampered, "the mutation must actually apply");
        assert!(matches!(
            verify_vc_json(&tampered, &[], &pk),
            Err(VcBridgeError::VerificationFailed)
        ));
    }

    /// An out-of-scope cryptosuite still fails closed through the envelope — the
    /// token is passed through verbatim and resolved by the RDF-native layer.
    #[test]
    fn out_of_scope_cryptosuite_fails_closed_through_the_envelope() {
        let vc = vc_json(CONTEXT, "bbs-2023", &multibase_z(&[0u8; 64]));
        assert!(matches!(
            verify_vc_json(&vc, &[], &[0u8; 32]),
            Err(VcBridgeError::UnsupportedCryptosuite(t)) if t == "bbs-2023"
        ));
    }

    // --- derived proofs of the selective-disclosure suites -----------------------

    fn multibase_u(bytes: &[u8]) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        format!("u{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    /// A host verifier that accepts one exact presentation.
    struct Expects {
        suite: SdCryptosuite,
        nquads: (String, String),
        proof: Vec<u8>,
        key: Vec<u8>,
    }

    impl crate::vc_bridge_sd::SelectiveDisclosureVerifier for Expects {
        fn id(&self) -> &str {
            "expects"
        }
        fn supports(&self, suite: SdCryptosuite) -> bool {
            suite == self.suite
        }
        fn verify_derived_proof(&self, p: &SdPresentation<'_>) -> Result<(), String> {
            let same = p.canonical_nquads().unwrap() == self.nquads
                && p.derived_proof_value == self.proof
                && p.issuer_pk == self.key;
            same.then_some(()).ok_or_else(|| "another presentation".to_string())
        }
    }

    #[test]
    fn a_derived_proof_reaches_the_host_verifier() {
        use crate::vc_bridge_sd::{ingest_disclosed_vc, UnavailableSdVerifier};
        // Bytes whose base64url uses both characters that differ from base64.
        let proof = [0xd9, 0x5d, 0x01, 0xfb, 0xff, 0xfe, 0x00];
        assert!(multibase_u(&proof).contains(['-', '_']));
        for suite in [SdCryptosuite::Bbs2023, SdCryptosuite::EcdsaSd2023] {
            let json = vc_json(CONTEXT, suite.token(), &multibase_u(&proof));
            let env = parse_sd_vc_json(&json, &[]).unwrap();
            assert_eq!(env.suite, suite);
            assert_eq!(env.verification_method, "did:example:issuer#key-1");

            // The same document under a whole-credential suite gives the RDF to expect.
            let plain = parse_vc_json(&vc_json(CONTEXT, "eddsa-rdfc-2022", "z1"), &[]).unwrap();
            let (config, credential) =
                crate::vc_bridge::canonical_nquads(&plain.credential, &plain.proof_config).unwrap();
            let verifier = Expects {
                suite,
                nquads: (config.replace("eddsa-rdfc-2022", suite.token()), credential),
                proof: proof.to_vec(),
                key: vec![7; 33],
            };
            let document = NamedNode::new("urn:vc:example").unwrap();
            let salt = salt_from_bytes(&[5; 32]);
            let ingested =
                ingest_disclosed_vc(document.clone(), &env.presentation(&[7; 33]), &verifier, salt)
                    .unwrap();
            assert_eq!(ingested.source_cryptosuite, suite);
            assert_eq!(ingested.commitment.leaves.len(), env.disclosed_credential.len());

            // The verifier decides: with another key, or with none configured, no commitment.
            assert!(matches!(
                ingest_disclosed_vc(document.clone(), &env.presentation(&[8; 33]), &verifier, salt),
                Err(VcBridgeError::SelectiveDisclosureRejected(_))
            ));
            assert!(matches!(
                ingest_disclosed_vc(
                    document,
                    &env.presentation(&[7; 33]),
                    &UnavailableSdVerifier,
                    salt
                ),
                Err(VcBridgeError::SelectiveDisclosureUnavailable(_))
            ));
        }
    }

    #[test]
    fn a_derived_proof_value_must_be_unpadded_base64url() {
        for pv in ["", "_-8", "u!!", "u_-8=", "u+/8", "u_-9", "z_-8", "f00ff"] {
            let json = vc_json(CONTEXT, "ecdsa-sd-2023", pv);
            assert!(
                matches!(
                    parse_sd_vc_json(&json, &[]),
                    Err(VcBridgeError::MalformedVcJson(why)) if why.contains("proofValue")
                ),
                "{pv:?}"
            );
        }
    }

    /// The two entry points accept disjoint suites, whatever the encoding.
    #[test]
    fn whole_credential_suites_do_not_enter_the_disclosure_path() {
        for suite in ["eddsa-rdfc-2022", "ecdsa-rdfc-2019", "mldsa44-rdfc-2024", "other"] {
            for value in [multibase_z(&[1; 64]), multibase_u(&[1; 64])] {
                assert!(matches!(
                    parse_sd_vc_json(&vc_json(CONTEXT, suite, &value), &[]),
                    Err(VcBridgeError::UnsupportedCryptosuite(t)) if t == suite
                ));
            }
        }
        for suite in ["bbs-2023", "ecdsa-sd-2023"] {
            let json = vc_json(CONTEXT, suite, &multibase_u(&[1; 64]));
            assert!(matches!(
                verify_vc_json(&json, &[], &[0; 32]),
                Err(VcBridgeError::MalformedVcJson(_))
            ));
        }
    }

    /// A context may map the JSON members to other terms. The configuration that the
    /// verifier receives must still name the suite that the envelope selected.
    #[test]
    fn the_expanded_configuration_must_name_the_same_disclosure_suite() {
        let json = vc_json(CONTEXT, "bbs-2023", &multibase_u(&[1; 64]));
        assert!(parse_sd_vc_json(&json, &[]).is_ok());
        let mut vc: Value = serde_json::from_str(&json).unwrap();
        vc["@context"]["signedSuite"] = vc["@context"]["cryptosuite"].take();
        vc["@context"]["cryptosuite"] = "urn:other".into();
        vc["proof"]["signedSuite"] = "ecdsa-sd-2023".into();
        assert!(matches!(
            parse_sd_vc_json(&vc.to_string(), &[]),
            Err(VcBridgeError::MalformedVcJson(why)) if why.contains("bbs-2023")
        ));
    }

    /// A document whose expansion escapes the default graph is refused, not
    /// flattened — flattening would silently change the hashed N-Quads.
    #[test]
    fn named_graph_expansion_is_refused() {
        let vc = r#"{
          "@context": {"contains": {"@id": "https://example.org/vc#contains", "@container": "@graph"}},
          "@id": "urn:uuid:outer",
          "contains": {"@id": "urn:uuid:inner", "https://example.org/vc#p": "v"},
          "proof": {
            "type": "DataIntegrityProof",
            "cryptosuite": "eddsa-rdfc-2022",
            "verificationMethod": "did:example:issuer#key-1",
            "proofPurpose": "assertionMethod",
            "proofValue": "z11111111111111111111111111111111111111111111111111111111111111111111111111111111111111"
          }
        }"#;
        assert!(matches!(
            parse_vc_json(vc, &[]),
            Err(VcBridgeError::NamedGraphUnsupported)
        ));
    }

    /// A document or supplied context that would make the JSON-LD parser recurse too deeply
    /// (a long chain of term definitions, at nesting depth 2) is a fail-closed `Err`, never a
    /// stack overflow.
    #[test]
    fn over_deep_term_chains_are_refused() {
        let terms: String = (0..2_000).map(|i| format!("\"t{}\":\"t{}:x\",", i, i + 1)).collect();
        let chain = format!("{{{}\"t2000\":\"https://example.org/\"}}", terms);
        let vc = vc_json(&chain, "eddsa-rdfc-2022", "z111");
        assert!(matches!(
            parse_vc_json(&vc, &[]),
            Err(VcBridgeError::JsonLdExpansion(why)) if why.contains("chain")
        ));
        let in_context = format!(r#"{{"@context": {}}}"#, chain);
        let vc = vc_json(&format!("\"{}\"", CONTEXT_URL), "eddsa-rdfc-2022", "z111");
        assert!(matches!(
            parse_vc_json(&vc, &[(CONTEXT_URL, &in_context)]),
            Err(VcBridgeError::JsonLdExpansion(why)) if why.contains(CONTEXT_URL)
        ));
    }
}
