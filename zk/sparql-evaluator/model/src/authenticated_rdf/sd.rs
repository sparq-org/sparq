//! Statement labeling and signature checks shared with the holder's SD adapters.
//! Private input uses the issuer's base CBOR. Public input requires a derived
//! proof, with every BBS message disclosed and the request nonce as header.
use super::{CanonicalInput, IssuerKey, RDFC_LIMITS, Rejected, VC_ISSUER};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ciborium::Value as Cbor;
use hmac::{Hmac, Mac};
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple, vocab::rdf};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use sha2::{Digest as _, Sha256};
pub use sparq_zkrdf::bbs::Pairings;
use sparq_zkrdf::bbs::{self, PublicKey};
use std::collections::{BTreeSet, HashMap, HashSet};

const INVALID: Rejected = Rejected("invalid selective disclosure proof");
type Outcome<T> = Result<T, Rejected>;
type Digest = [u8; 32];
pub const P256: &[u8] = &[0x80, 0x24];
pub const ECDSA_BASE: &[u8] = &[0xd9, 0x5d, 0x00];
pub const ECDSA_DERIVED: &[u8] = &[0xd9, 0x5d, 0x01];
pub const BBS_BASE: &[u8] = &[0xd9, 0x5d, 0x02];
pub const BBS_DERIVED: &[u8] = &[0xd9, 0x5d, 0x03];

fn multibase(bytes: &[u8]) -> String {
    format!("u{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub const STATEMENT_CAPACITY: Rejected = Rejected("selective statement capacity");

pub fn default_graph_quads(doc: &[Triple]) -> Outcome<Vec<oxrdf::Quad>> {
    if doc.len() > RDFC_LIMITS.max_quads {
        return Err(STATEMENT_CAPACITY);
    }
    if doc.iter().any(|t| matches!(&t.object, Term::Triple(_))) {
        return Err(INVALID);
    }
    Ok(doc
        .iter()
        .cloned()
        .map(|t| t.in_graph(oxrdf::GraphName::DefaultGraph))
        .collect())
}

pub fn canonical_ids(doc: &[Triple]) -> Outcome<HashMap<String, String>> {
    let quads = default_graph_quads(doc)?;
    sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&quads, &RDFC_LIMITS)
        .map_err(|_| INVALID)
}

type Labels = HashMap<String, Digest>;

pub fn pseudonyms(doc: &[Triple], key: &[u8]) -> Outcome<Labels> {
    let mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| INVALID)?;
    Ok(canonical_ids(doc)?
        .into_iter()
        .map(|(label, id)| {
            let mut h = mac.clone();
            h.update(id.as_bytes());
            (label, h.finalize().into_bytes().into())
        })
        .collect())
}

// Replace only RDF blank node terms. Literal contents can themselves look like labels.
pub fn ordered<'a>(doc: &'a [Triple], labels: &Labels) -> Outcome<Vec<(String, &'a Triple)>> {
    ordered_with(doc, |label| {
        Ok(multibase(labels.get(label).ok_or(INVALID)?))
    })
}

fn ordered_with(
    doc: &[Triple],
    label: impl Fn(&str) -> Outcome<String>,
) -> Outcome<Vec<(String, &Triple)>> {
    let mut rows = Vec::new();
    for triple in doc {
        rows.push((labeled_line(triple, &label)?, triple));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(INVALID);
    }
    Ok(rows)
}

fn labeled_line(triple: &Triple, label: impl Fn(&str) -> Outcome<String>) -> Outcome<String> {
    let rename = |node: &BlankNode| BlankNode::new(label(node.as_str())?).map_err(|_| INVALID);
    let mut t = triple.clone();
    if let NamedOrBlankNode::BlankNode(n) = &triple.subject {
        t.subject = rename(n)?.into();
    }
    match &triple.object {
        Term::BlankNode(n) => t.object = rename(n)?.into(),
        Term::Triple(_) => return Err(INVALID),
        _ => {}
    }
    Ok(format!("{t} .\n"))
}

pub fn mandatory(
    doc: &[Triple],
    (root, issuer): (NamedOrBlankNode, NamedNode),
) -> Outcome<impl Fn(&Triple) -> bool + use<>> {
    // Expanded RDF preserves /issuer unambiguously for a tree of embedded
    // blank nodes. A shared subject or a described IRI below the issuer could
    // instead have come from a different part of the source document.
    let mut outgoing = HashMap::<_, Vec<_>>::new();
    let mut incoming = HashMap::<_, usize>::new();
    for t in doc {
        outgoing.entry(&t.subject).or_default().push(&t.object);
        *incoming.entry(&t.object).or_default() += 1;
    }
    let mut subjects = HashSet::new();
    let issuer = Term::NamedNode(issuer);
    let mut pending = vec![&issuer];
    while let Some(term) = pending.pop() {
        let subject = match term {
            Term::BlankNode(n) => NamedOrBlankNode::BlankNode(n.clone()),
            Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n.clone()),
            _ => continue,
        };
        let Some(objects) = outgoing.get(&subject) else {
            continue;
        };
        if subject == root
            || incoming.get(term) != Some(&1)
            || (term != &issuer && matches!(term, Term::NamedNode(_)))
            || !subjects.insert(subject)
        {
            return Err(INVALID);
        }
        pending.extend(objects);
    }
    Ok(move |t: &Triple| {
        (t.subject == root && (t.predicate == rdf::TYPE || t.predicate.as_str() == VC_ISSUER))
            || subjects.contains(&t.subject)
    })
}

// Rank multibase HMAC identifiers in lexical order. Only bN travels with a proof.
pub fn shuffled(doc: &[Triple], key: &[u8]) -> Outcome<HashMap<String, usize>> {
    let mut labels = pseudonyms(doc, key)?
        .into_iter()
        .map(|(id, digest)| (multibase(&digest), id))
        .collect::<Vec<_>>();
    labels.sort_unstable();
    Ok(labels
        .into_iter()
        .enumerate()
        .map(|(i, (_, id))| (id, i))
        .collect())
}

pub fn rows<'a>(
    doc: &'a [Triple],
    labels: &HashMap<String, usize>,
) -> Outcome<Vec<(String, &'a Triple)>> {
    ordered_with(doc, |label| {
        Ok(format!("b{}", labels.get(label).ok_or(INVALID)?))
    })
}

pub fn public(bytes: &[u8]) -> Outcome<PublicKey> {
    PublicKey::from_bytes(bytes.try_into().map_err(|_| INVALID)?).map_err(|_| INVALID)
}

pub fn components(bytes: &[u8], header: &[u8]) -> Outcome<[Cbor; 5]> {
    let mut input = bytes.strip_prefix(header).ok_or(INVALID)?;
    let value: Cbor =
        ciborium::de::from_reader_with_recursion_limit(&mut input, 6).map_err(|_| INVALID)?;
    if !input.is_empty() {
        return Err(INVALID);
    }
    value
        .into_array()
        .map_err(|_| INVALID)?
        .try_into()
        .map_err(|_| INVALID)
}

fn disclosed_lines(
    doc: &[Triple],
    map: &Cbor,
    value: impl Fn(&Cbor) -> Outcome<String>,
) -> Outcome<BTreeSet<String>> {
    let ids = canonical_ids(doc)?;
    let entries = map.as_map().ok_or(INVALID)?;
    if entries.len() != ids.len() {
        return Err(INVALID);
    }
    let mut labels = HashMap::new();
    let mut unique = HashSet::new();
    for (k, v) in entries {
        let label = value(v)?;
        let id = format!("c14n{}", index(k)?);
        if !unique.insert(label.clone()) || labels.insert(id, label).is_some() {
            return Err(INVALID);
        }
    }
    // Apply the proof map to Appendix A identifiers. The signed statements
    // form a sorted RDF set even when the input repeats a triple.
    let label = |name: &str| {
        let id = ids.get(name).ok_or(INVALID)?;
        labels.get(id).cloned().ok_or(INVALID)
    };
    doc.iter().map(|t| labeled_line(t, label)).collect()
}

pub fn pointers() -> Cbor {
    Cbor::Array(vec![Cbor::Text("/issuer".into())])
}

pub fn scoped_key(public: &Cbor) -> Outcome<(&[u8], VerifyingKey)> {
    let multikey = public.as_bytes().ok_or(INVALID)?;
    let point = multikey.strip_prefix(P256).ok_or(INVALID)?;
    Ok((
        multikey,
        super::ecdsa::compressed_p256_key(point).map_err(|_| INVALID)?,
    ))
}

fn index(v: &Cbor) -> Outcome<usize> {
    v.as_integer()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(INVALID)
}

fn indices(value: &Cbor, limit: usize) -> Outcome<Vec<usize>> {
    let indexes = value
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .map(index)
        .collect::<Outcome<Vec<_>>>()?;
    if indexes.windows(2).any(|w| w[0] >= w[1]) || indexes.last().is_some_and(|i| *i >= limit) {
        return Err(INVALID);
    }
    Ok(indexes)
}

fn check_signature(key: &VerifyingKey, sig: &Cbor, message: &[u8]) -> Outcome<()> {
    let signature = Signature::from_slice(sig.as_bytes().ok_or(INVALID)?).map_err(|_| INVALID)?;
    key.verify(message, &signature).map_err(|_| INVALID)
}

pub fn signed_data(config_hash: &[u8; 32], public: &[u8], mandatory: &[u8]) -> Vec<u8> {
    let mut bytes = config_hash.to_vec();
    bytes.extend_from_slice(public);
    bytes.extend(Sha256::digest(mandatory));
    bytes
}

pub fn verify_ecdsa_view(
    doc: &[Triple],
    config_hash: &Digest,
    proof: &[u8],
    issuer: &VerifyingKey,
) -> Outcome<Vec<u8>> {
    let [base, public, sigs, map, indexes] = components(proof, ECDSA_DERIVED)?;
    let lines = disclosed_lines(doc, &map, |v| {
        let digest = v.as_bytes().filter(|b| b.len() == 32).ok_or(INVALID)?;
        Ok(multibase(digest))
    })?;
    let indexes = indices(&indexes, lines.len())?;
    verify_lines(
        issuer,
        config_hash,
        [&base, &public, &sigs],
        lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| (line, indexes.binary_search(&i).is_ok())),
    )
}

fn verify_lines(
    issuer: &VerifyingKey,
    config_hash: &Digest,
    [base, public, sigs]: [&Cbor; 3],
    lines: impl Iterator<Item = (String, bool)>,
) -> Outcome<Vec<u8>> {
    let (public, scoped) = scoped_key(public)?;
    let mut sigs = sigs.as_array().ok_or(INVALID)?.iter();
    let mut required = String::new();
    for (line, mandatory) in lines {
        if mandatory {
            required.push_str(&line);
        } else {
            check_signature(&scoped, sigs.next().ok_or(INVALID)?, line.as_bytes())?;
        }
    }
    if sigs.next().is_some() {
        return Err(INVALID);
    }
    check_signature(
        issuer,
        base,
        &signed_data(config_hash, public, required.as_bytes()),
    )?;
    Ok(public.to_vec())
}

pub fn verify_bbs_view(
    doc: &[Triple],
    config_hash: &Digest,
    derived: &[u8],
    issuer: PublicKey,
    presentation_header: &[u8],
    require_all: bool,
    pairings: &mut Pairings,
) -> Outcome<()> {
    let [proof, map, required, selected, ph] = components(derived, BBS_DERIVED)?;
    if ph.as_bytes().ok_or(INVALID)? != presentation_header {
        return Err(INVALID);
    }
    let proof = proof.as_bytes().ok_or(INVALID)?;
    // Draft-15 proof encoding has three points, four fixed scalars, and
    // one more scalar for each undisclosed message.
    let extra = proof.len().checked_sub(272).ok_or(INVALID)?;
    if (require_all && extra != 0) || extra % 32 != 0 {
        return Err(INVALID);
    }
    let lines = disclosed_lines(doc, &map, |v| Ok(format!("b{}", index(v)?)))?;
    let required = indices(&required, lines.len())?;
    let total = lines.len() - required.len() + extra / 32;
    let selected = indices(&selected, total)?;
    if selected.len() != lines.len() - required.len() {
        return Err(INVALID);
    }
    let mut mandatory_lines = String::new();
    let mut messages = vec![None; total];
    let mut disclosed = selected.into_iter();
    for (i, line) in lines.iter().enumerate() {
        if required.binary_search(&i).is_ok() {
            mandatory_lines.push_str(line);
        } else {
            messages[disclosed.next().ok_or(INVALID)?] = Some(line.as_bytes());
        }
    }
    let header = signed_data(config_hash, &[], mandatory_lines.as_bytes());
    let ph = presentation_header;
    bbs::proof_verify_with(issuer, &header, ph, &messages, proof, pairings).map_err(|_| INVALID)
}

/// Run the checks of a request, then the pairing equations of all its BBS
/// signatures at once.
pub fn check<T>(run: impl FnOnce(&mut Pairings) -> Outcome<T>) -> Outcome<T> {
    Pairings::check(INVALID, run)
}

pub(super) fn verify(
    document: &CanonicalInput,
    config: &CanonicalInput,
    proof: &[u8],
    key: &IssuerKey<'_>,
    root: (NamedOrBlankNode, NamedNode),
    disclosure: Option<&[u8; 32]>,
    pairings: &mut Pairings,
) -> Outcome<Digest> {
    let doc: Vec<_> = document.quads.iter().cloned().map(Triple::from).collect();
    let hash = &config.signature_hash;
    let scoped = match (key, disclosure) {
        (IssuerKey::P256(issuer), Some(_)) => verify_ecdsa_view(&doc, hash, proof, issuer)?,
        (IssuerKey::Bbs(issuer), Some(ph)) => {
            verify_bbs_view(&doc, hash, proof, *issuer, ph, true, pairings)?;
            return Ok(document.commitment_hash);
        }
        (_, None) => {
            let mandatory = mandatory(&doc, root)?;
            match key {
                IssuerKey::P256(issuer) => {
                    let [base, public, hmac, signatures, required] = components(proof, ECDSA_BASE)?;
                    let labels = pseudonyms(&doc, hmac_key(&hmac, &required)?)?;
                    let lines = ordered(&doc, &labels)?
                        .into_iter()
                        .map(|(line, t)| (line, mandatory(t)));
                    verify_lines(issuer, hash, [&base, &public, &signatures], lines)?
                }
                IssuerKey::Bbs(issuer) => {
                    let [signature, header, pk, hmac, required] = components(proof, BBS_BASE)?;
                    if pk.as_bytes().map(Vec::as_slice) != Some(issuer.to_bytes().as_slice()) {
                        return Err(INVALID);
                    }
                    let labels = shuffled(&doc, hmac_key(&hmac, &required)?)?;
                    let sorted = rows(&doc, &labels)?;
                    let mut required = String::new();
                    let mut messages = Vec::new();
                    for (line, t) in &sorted {
                        if mandatory(t) {
                            required.push_str(line);
                        } else {
                            messages.push(line.as_bytes());
                        }
                    }
                    let expected = signed_data(hash, &[], required.as_bytes());
                    if header.as_bytes() != Some(&expected) {
                        return Err(INVALID);
                    }
                    let signature = signature
                        .as_bytes()
                        .ok_or(INVALID)?
                        .as_slice()
                        .try_into()
                        .map_err(|_| INVALID)?;
                    bbs::verify_with(*issuer, &expected, &messages, signature, pairings)
                        .map_err(|_| INVALID)?;
                    return Ok(document.commitment_hash);
                }
                _ => return Err(INVALID),
            }
        }
        _ => return Err(INVALID),
    };
    Ok(Sha256::digest(scoped).into())
}

pub fn hmac_key<'a>(hmac: &'a Cbor, required: &Cbor) -> Outcome<&'a [u8]> {
    if required != &pointers() {
        return Err(Rejected(
            r#"selective disclosure base proofs require mandatoryPointers == ["/issuer"]"#,
        ));
    }
    hmac.as_bytes()
        .filter(|k| k.len() == 32)
        .map(Vec::as_slice)
        .ok_or(INVALID)
}

// The ECDSA scoped signatures do not commit to the count of optional
// statements. Admit only monotone ASK patterns over the authenticated view.
pub(super) fn check_query(query: &str) -> Outcome<()> {
    use spargebra::algebra::{Expression as E, GraphPattern as G};

    fn comparison(expr: &E) -> bool {
        match expr {
            E::Variable(_) | E::NamedNode(_) | E::Literal(_) => true,
            E::Greater(a, b)
            | E::Less(a, b)
            | E::GreaterOrEqual(a, b)
            | E::LessOrEqual(a, b)
            | E::Equal(a, b)
            | E::And(a, b)
            | E::Or(a, b) => comparison(a) && comparison(b),
            _ => false,
        }
    }
    fn positive(g: &G) -> bool {
        match g {
            G::Bgp { .. } => true,
            G::Filter { expr, inner } => comparison(expr) && positive(inner),
            G::Graph { inner, .. } => positive(inner),
            G::Join { left, right } => positive(left) && positive(right),
            _ => false,
        }
    }
    let err = Rejected("ecdsa-sd-2023 requires a positive ASK");
    let spargebra::Query::Ask {
        pattern,
        dataset: None,
        ..
    } = spargebra::SparqlParser::new()
        .parse_query(query)
        .map_err(|_| err.clone())?
    else {
        return Err(err);
    };
    let pattern = match &pattern {
        G::Project { inner, .. } => inner.as_ref(),
        other => other,
    };
    positive(pattern).then_some(()).ok_or(err)
}
