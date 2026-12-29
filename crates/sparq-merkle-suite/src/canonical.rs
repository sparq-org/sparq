//! Canonical documents and proof configurations shared by every suite member.
use crate::{
    hbs::LMS_POSEIDON2_MERKLE_2026, mldsa::MLDSA44_POSEIDON2_MERKLE_2026,
    poseidon::SCHNORR_POSEIDON2_MERKLE_2026, sha256::EDDSA_SHA256_MERKLE_2026, Error,
};
use oxrdf::{vocab::xsd, Literal, NamedNode, Quad, Term};
use sparq_canon::{canonicalize_nquads_bounded, CanonicalizationLimits};

/// Limits on each document and each proof configuration (MRK-28). The canonical
/// text also has to fit `max_input_bytes`, so verification reads what was issued.
pub const CANONICALIZATION_LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: 16_384,
    max_input_bytes: 4 * 1024 * 1024,
    // Leave space for the canonicalizer's conservative blank node relabeling allowance.
    max_output_bytes: 5 * 1024 * 1024,
    max_hndq_calls: 4_000,
    max_permutation_steps: 20_000,
};

/// The canonical proof configuration of `suite` (MRK-29, MRK-30): the only
/// configuration text that issuance signs and verification accepts for these
/// inputs. `created` must be in the `xsd:dateTimeStamp` lexical space; issuance
/// and verification check it.
#[must_use]
pub fn configuration(suite: &str, method: &NamedNode, created: Option<&str>) -> String {
    let created = created.map_or_else(String::new, |time| {
        let time = Literal::new_typed_literal(time, xsd::DATE_TIME);
        format!("_:c14n0 <http://purl.org/dc/terms/created> {time} .\n")
    });
    format!(
        concat!(
            "{}_:c14n0 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#DataIntegrityProof> .\n",
            "_:c14n0 <https://w3id.org/security#cryptosuite> \"{}\"^^<https://w3id.org/security#cryptosuiteString> .\n",
            "_:c14n0 <https://w3id.org/security#proofPurpose> <https://w3id.org/security#assertionMethod> .\n",
            "_:c14n0 <https://w3id.org/security#verificationMethod> {} .\n",
        ),
        created, suite, method
    )
}

/// Members of a checked proof configuration.
pub(crate) struct Configuration {
    pub method: NamedNode,
    pub created: Option<Literal>,
}

/// Require `text` to be a canonical proof configuration of `suite`. Rebuilding
/// the text from its two variable members also refuses every other member.
pub(crate) fn check_configuration(
    text: &str,
    suite: &str,
    limits: &CanonicalizationLimits,
) -> Result<Configuration, Error> {
    if text.len() > limits.max_input_bytes {
        return Err(Error("configuration byte capacity"));
    }
    let mut method = None;
    let mut created = None;
    for quad in parse(text).map_err(|_| Error("configuration parsing rejected"))? {
        match (quad.predicate.as_str(), quad.object) {
            ("https://w3id.org/security#verificationMethod", Term::NamedNode(node)) => {
                method = Some(node);
            }
            ("http://purl.org/dc/terms/created", Term::Literal(literal)) => {
                created = Some(literal);
            }
            _ => {}
        }
    }
    let method = method.ok_or(Error("configuration verification method"))?;
    if suite == crate::indexed::NAME
        && created.as_ref().is_some_and(|literal| {
            literal.datatype() != xsd::DATE_TIME
                || crate::keys::current_timezone_comparison_key(literal)[0]
                    != crate::key_class::DATE_TIME
        })
    {
        return Err(Error("indexed creation time"));
    }
    if created.as_ref().is_some_and(|literal: &Literal| {
        literal.datatype() != xsd::DATE_TIME || !crate::keys::is_date_time_stamp(literal.value())
    }) {
        return Err(Error("configuration creation time"));
    }
    if configuration(suite, &method, created.as_ref().map(Literal::value)) != text {
        return Err(Error("configuration members"));
    }
    Ok(Configuration { method, created })
}

/// Canonicalize a proof configuration at issuance and check its members.
pub(crate) fn canonical_config(
    text: &str,
    suite: &str,
    limits: &CanonicalizationLimits,
) -> Result<String, Error> {
    let rejected = Error("configuration canonicalization rejected");
    let text = canonicalize(text, limits, rejected)?;
    check_configuration(&text, suite, limits)?;
    Ok(text)
}

/// Canonicalize a document at issuance; the quads follow the order of its lines.
pub(crate) fn canonical_document(
    document: &str,
    suite: &str,
    limits: &CanonicalizationLimits,
) -> Result<(String, Vec<Quad>), Error> {
    let rejected = Error("document canonicalization rejected");
    let text = canonicalize(document, limits, rejected)?;
    let quads = document_quads(&text, suite)?;
    Ok((text, quads))
}

/// Require the lines of a held document to be a permutation of its canonical
/// lines; the quads keep the held order.
pub(crate) fn check_document(
    document: &str,
    suite: &str,
    limits: &CanonicalizationLimits,
) -> Result<Vec<Quad>, Error> {
    let rejected = Error("document canonicalization rejected");
    let canonical = canonicalize(document, limits, rejected)?;
    let mut lines = document.split_inclusive('\n');
    let mut sorted: Vec<_> = lines.by_ref().take(limits.max_quads).collect();
    if lines.next().is_some() {
        return Err(Error("document line capacity"));
    }
    sorted.sort_unstable();
    if !sorted.into_iter().eq(canonical.split_inclusive('\n')) {
        return Err(Error("document is not canonical"));
    }
    document_quads(document, suite)
}

fn canonicalize(
    text: &str,
    limits: &CanonicalizationLimits,
    rejected: Error,
) -> Result<String, Error> {
    let canonical = canonicalize_nquads_bounded(text, limits).map_err(|_| rejected)?;
    if canonical.len() > limits.max_input_bytes {
        return Err(rejected);
    }
    Ok(canonical)
}

fn parse(text: &str) -> Result<Vec<Quad>, Error> {
    sparq_canon::parse_nquads(text).map_err(|_| Error("quad parsing rejected"))
}

/// Parse a canonical document and apply MRK-62, which covers every member but the salted one.
fn document_quads(text: &str, suite: &str) -> Result<Vec<Quad>, Error> {
    let quads = parse(text)?;
    let restricted = [
        EDDSA_SHA256_MERKLE_2026,
        SCHNORR_POSEIDON2_MERKLE_2026,
        LMS_POSEIDON2_MERKLE_2026,
        MLDSA44_POSEIDON2_MERKLE_2026,
    ]
    .contains(&suite);
    if restricted && quads.iter().any(
        |quad| matches!(&quad.object, Term::Literal(literal) if literal.value().contains(excluded)),
    ) {
        return Err(Error("literal contains an excluded code point"));
    }
    Ok(quads)
}

/// Code points that MRK-62 excludes from the lexical form of a literal. A
/// checked configuration cannot contain one: its literals have fixed syntax.
fn excluded(c: char) -> bool {
    matches!(
        c,
        '\0'..='\t' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}' | '\u{fffe}' | '\u{ffff}'
    )
}
