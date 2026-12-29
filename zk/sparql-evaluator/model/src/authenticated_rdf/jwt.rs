//! Compact application/vc+jwt with ES256 and the fixed VC v2 context.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use json_event_parser::{JsonEvent, SliceJsonParser};
use oxrdf::{GraphName, Literal, NamedNodeRef, vocab::xsd};
use p256::ecdsa::{Signature, signature::Verifier};
use serde_json::Value;
use sparq_core::{civil::format_utc, temporal::ExactTimeline};
use std::collections::BTreeSet;

const CONTEXT: &str = "https://www.w3.org/ns/credentials/v2";
pub(super) const V2: &[u8] = include_bytes!("../../contexts/credentials-v2.jsonld");
const VALID_UNTIL: NamedNodeRef<'_> =
    NamedNodeRef::new_unchecked("https://www.w3.org/2018/credentials#validUntil");
const INVALID: &str = "invalid vc+jwt ES256 credential";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    typ: String,
    alg: String,
    kid: String,
}

/// Import an issuer's compact JWS. The encoded segments are preserved verbatim.
/// This issuer-side entry point names missing contexts. Private evaluation
/// repeats verification and returns only a static refusal.
pub fn verify_vc_jwt(compact: &str, policy: &Policy) -> Result<SignedCredential, String> {
    if policy.cryptosuite != Cryptosuite::VcJwtEs256 {
        return Err("expected ES256 issuer policy".into());
    }
    let mut parts = compact.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(INVALID.into());
    };
    if header.len() > MAX_PROOF_CONFIG_BYTES
        || payload.len() > MAX_DOCUMENT_BYTES
        || signature.len() != 86
    {
        return Err(INVALID.into());
    }
    let credential = SignedCredential {
        proof_config: header.into(),
        document: payload.into(),
        signature: B64.decode(signature).map_err(|_| INVALID)?,
    };
    let table = checked_table(policy).map_err(|e| e.0)?;
    verify(&credential, &table, &mut |_| {})?;
    Ok(credential)
}

// Check member uniqueness before decoding into a map, including nested objects.
fn check_json(bytes: &[u8]) -> Result<(), &'static str> {
    let mut parser = SliceJsonParser::new(bytes);
    let mut objects = Vec::new();
    loop {
        match parser.parse_next().map_err(|_| INVALID)? {
            JsonEvent::StartObject => objects.push(BTreeSet::new()),
            JsonEvent::EndObject => {
                objects.pop();
            }
            JsonEvent::ObjectKey(k) => {
                if !objects.last_mut().ok_or(INVALID)?.insert(k) {
                    return Err("duplicate vc+jwt member");
                }
            }
            JsonEvent::Number(n) if !n.parse::<i64>().is_ok_and(|i| i.unsigned_abs() < 1 << 53) => {
                return Err("vc+jwt number outside the safe integer profile");
            }
            JsonEvent::Null => return Err(INVALID),
            JsonEvent::Eof => return Ok(()),
            _ => {}
        }
    }
}

// Each property value in this bounded profile must produce an RDF edge.
// Exclude identifiers, explicit literal metadata and the top-level context.
// This detects dropped terms, types and relative IRIs during expansion.
fn prepare(value: &mut Value, root: bool, next: &mut usize) -> Result<usize, String> {
    match value {
        Value::Object(obj) => {
            if obj.is_empty() {
                return Err(INVALID.into());
            }
            let mut count = 0;
            let literal = obj.contains_key("@value");
            for (key, v) in obj.iter_mut() {
                match key.as_str() {
                    "@context" => {
                        if let Some(iri) = v.as_str() {
                            return Err(format!("expected a context array, found <{iri}>"));
                        }
                        let contexts = v.as_array().ok_or(INVALID)?;
                        for iri in contexts {
                            let iri = iri.as_str().ok_or(INVALID)?;
                            if iri != CONTEXT {
                                return Err(format!("unknown remote @context <{iri}>"));
                            }
                        }
                        if !root || contexts.len() != 1 {
                            return Err(INVALID.into());
                        }
                    }
                    "id" | "@id" => {
                        NamedNode::new(v.as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
                    }
                    "@type" | "type" if literal => {
                        NamedNode::new(v.as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
                    }
                    "@value" | "@language" if literal && !v.is_object() && !v.is_array() => {}
                    "type" | "@type" => count += prepare(v, false, next)?,
                    _ if key.starts_with('@') => return Err(INVALID.into()),
                    _ => count += prepare(v, false, next)?,
                }
            }
            // Assign fresh local labels before expansion. The parser otherwise
            // requests randomness for anonymous resources. Explicit source IDs
            // must be absolute IRIs, so they cannot alias these blank nodes.
            if !literal && !obj.contains_key("id") && !obj.contains_key("@id") {
                obj.insert("@id".into(), Value::String(format!("_:local{next}")));
                *next += 1;
            }
            Ok(count + usize::from(!root))
        }
        Value::Array(items) if items.is_empty() => Err(INVALID.into()),
        Value::Array(items) => items
            .iter_mut()
            .try_fold(0, |n, item| Ok(n + prepare(item, false, next)?)),
        Value::String(s) if s.starts_with("_:") => Err(INVALID.into()),
        _ => Ok(1),
    }
}

// Check the expanded predicate so an absolute IRI or a second spelling cannot
// bypass the comparison. Commit a single UTC value on the credential itself.
fn map_expiry(input: &mut Vec<Quad>, root: NamedOrBlankNode, exp: i64) -> Result<(), &'static str> {
    let utc = format_utc(exp);
    let expiry = ExactTimeline::parse_datetime(&utc).ok_or(INVALID)?;
    let valid_until = |q: &Quad| q.subject == root && q.predicate == VALID_UNTIL;
    for q in input.iter().filter(|q| valid_until(q)) {
        if !matches!(&q.object, Term::Literal(lit)
            if lit.datatype() == xsd::DATE_TIME
                && ExactTimeline::parse_datetime(lit.value())
                    .and_then(|date| date.compare(expiry)) == Some(std::cmp::Ordering::Equal))
        {
            return Err("vc+jwt exp and validUntil must denote the same instant");
        }
    }
    input.retain(|q| !valid_until(q));
    if input.len() >= MAX_DOCUMENT_QUADS {
        return Err("vc+jwt expiry exceeds document statement capacity");
    }
    input.push(Quad::new(
        root,
        VALID_UNTIL,
        Literal::new_typed_literal(utc, xsd::DATE_TIME),
        GraphName::DefaultGraph,
    ));
    Ok(())
}

fn expand(bytes: &[u8], issuer: &str) -> Result<CanonicalInput, String> {
    check_json(bytes)?;
    let mut payload: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let obj = payload.as_object_mut().ok_or(INVALID)?;
    if !obj.contains_key("@context")
        || obj.contains_key("nbf")
        || obj.contains_key("aud")
        || obj.remove("iss").is_some_and(|iss| iss != issuer)
        || obj.remove("iat").is_some_and(|v| !v.is_i64())
    {
        return Err(INVALID.into());
    }
    let exp = obj
        .remove("exp")
        .map(|v| v.as_i64().ok_or(INVALID))
        .transpose()?;
    let expected = prepare(&mut payload, true, &mut 0)?;
    let json = serde_json::to_vec(&payload).map_err(|_| INVALID)?;
    let parser = oxjsonld::JsonLdParser::new()
        .for_slice(&json)
        .with_load_document_callback(|url, _| {
            if url != CONTEXT {
                return Err(format!("unknown remote @context <{url}>").into());
            }
            Ok(oxjsonld::JsonLdRemoteDocument {
                document: V2.to_vec(),
                document_url: CONTEXT.into(),
            })
        });
    let mut input = Vec::new();
    for quad in parser {
        let quad = quad.map_err(|e| e.to_string())?;
        if !quad.graph_name.is_default_graph() || input.len() >= MAX_DOCUMENT_QUADS {
            return Err(INVALID.into());
        }
        input.push(quad);
    }
    if input.len() != expected {
        return Err("lossy vc+jwt JSON-LD expansion".into());
    }
    let (root, _) = check_document(&input, issuer).map_err(|e| e.0)?;
    if !input.iter().any(|q| {
        q.subject == root
            && q.predicate.as_str() == "https://www.w3.org/2018/credentials#credentialSubject"
            && matches!(q.object, Term::NamedNode(_) | Term::BlankNode(_))
    }) {
        return Err("missing vc+jwt credential subject".into());
    }
    if let Some(exp) = exp {
        map_expiry(&mut input, root, exp)?;
    }
    canonical_quads(input, MAX_DOCUMENT_QUADS, Cryptosuite::VcJwtEs256).map_err(|e| e.0.into())
}

pub(super) fn verify(
    credential: &SignedCredential,
    table: &[Entry<'_>],
    observe: &mut dyn FnMut(Phase),
) -> Result<Verified, String> {
    let protected = B64.decode(&credential.proof_config).map_err(|_| INVALID)?;
    // Serde can deserialize structs from sequences too. JWS requires an object.
    if protected.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(INVALID.into());
    }
    let header: Header = serde_json::from_slice(&protected).map_err(|_| INVALID)?;
    if header.typ != "vc+jwt" || header.alg != "ES256" {
        return Err(INVALID.into());
    }
    let (entry, IssuerKey::P256(key)) = lookup(table, &header.kid).map_err(|e| e.0)? else {
        return Err(INVALID.into());
    };
    observe(Phase::ProofConfig);
    let input = format!("{}.{}", credential.proof_config, credential.document);
    let signature = Signature::from_slice(&credential.signature).map_err(|_| INVALID)?;
    key.verify(input.as_bytes(), &signature)
        .map_err(|_| INVALID)?;
    observe(Phase::Signature);
    let payload = B64.decode(&credential.document).map_err(|_| INVALID)?;
    let document = expand(&payload, &entry.issuer)?;
    observe(Phase::Document);
    Ok(Verified {
        document_hash: document.commitment_hash,
        identity: document.commitment_hash,
        config_hash: Sha256::digest(input).into(),
        quads: document.quads,
        method: header.kid,
        message: Vec::new(),
    })
}
