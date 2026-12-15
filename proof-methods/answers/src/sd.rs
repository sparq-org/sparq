//! RDF-level profiles of W3C vc-di-ecdsa (P-256) and vc-di-bbs (baseline).
//! The input has already been expanded to RDF. The one mandatory pointer
//! `/issuer` selects root types, the issuer edge and the issuer's properties.

mod bbs;
pub use bbs::{BBS_SUITE, Bbs2023, issue_bbs};

use super::*;
use crate::disclosure::{configuration, credential_root, relabel};
use ciborium::Value as Cbor;
use hmac::{Hmac, Mac};
use oxrdf::{BlankNode, NamedOrBlankNode, Term, Triple, vocab::rdf};
use p256::ecdsa::{
    Signature, SigningKey, VerifyingKey,
    signature::{Signer, Verifier},
};
use sha2::{Digest as _, Sha256};
use sparq_proved_evaluator_model::authenticated_rdf::RDFC_LIMITS;
use sparq_vc::ecdsa::compressed_p256_key;
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, SelectiveDisclosureVerifier};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const SUITE: &str = "ecdsa-sd-2023";
const BASE: &[u8] = &[0xd9, 0x5d, 0x00];
const DERIVED: &[u8] = &[0xd9, 0x5d, 0x01];
const P256: &[u8] = &[0x80, 0x24];
const INVALID: Rejection = Rejection::InvalidProof;

/// Issuer-to-holder material only. The HMAC key never travels in a derived proof.
pub struct BaseCredential {
    pub document: Vec<Triple>,
    pub verification_method: String,
    pub created: Option<String>,
    pub proof_value: String,
}

pub(crate) fn default_graph_quads(doc: &[Triple]) -> Outcome<Vec<oxrdf::Quad>> {
    if doc.len() > RDFC_LIMITS.max_quads {
        return Err(Rejection::Capacity);
    }
    if doc.iter().any(|t| matches!(&t.object, Term::Triple(_))) {
        return Err(Rejection::Credential);
    }
    Ok(doc
        .iter()
        .cloned()
        .map(|t| t.in_graph(oxrdf::GraphName::DefaultGraph))
        .collect())
}

fn canonical_ids(doc: &[Triple]) -> Outcome<HashMap<String, String>> {
    let quads = default_graph_quads(doc)?;
    sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&quads, &RDFC_LIMITS)
        .map_err(|_| Rejection::Credential)
}

// The view commitment and transport retain the original V5 encoding.
pub(crate) fn canonical(doc: &[Triple]) -> Outcome<String> {
    sparq_canon::canonicalize_quads_bounded_with::<Sha256>(&default_graph_quads(doc)?, &RDFC_LIMITS)
        .map_err(|_| Rejection::Credential)
}

type Labels = HashMap<String, Digest>;

fn pseudonyms(doc: &[Triple], key: &[u8]) -> Outcome<Labels> {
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
fn ordered<'a>(doc: &'a [Triple], labels: &Labels) -> Outcome<Vec<(String, &'a Triple)>> {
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
    let t = relabel(triple, |node| {
        BlankNode::new(label(node.as_str())?).map_err(|_| INVALID)
    })?;
    Ok(format!("{t} .\n"))
}

fn mandatory(doc: &[Triple]) -> Outcome<impl Fn(&Triple) -> bool + use<>> {
    let (root, issuer) = credential_root(doc)?;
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
            return Err(Rejection::Credential);
        }
        pending.extend(objects);
    }
    Ok(move |t: &Triple| {
        (t.subject == root
            && (t.predicate == rdf::TYPE || t.predicate.as_str() == crate::disclosure::ISSUER))
            || subjects.contains(&t.subject)
    })
}

fn sign_data(config: &[Triple], public: &[u8], mandatory: &[u8]) -> Outcome<Vec<u8>> {
    let nq = canonical(config)?;
    let mut bytes = Sha256::digest(nq).to_vec();
    bytes.extend_from_slice(public);
    bytes.extend(Sha256::digest(mandatory));
    Ok(bytes)
}

fn encode(header: &[u8], parts: [Cbor; 5]) -> Outcome<Vec<u8>> {
    let mut proof = header.to_vec();
    ciborium::into_writer(&parts, &mut proof).map_err(|_| INVALID)?;
    Ok(proof)
}

fn components(bytes: &[u8], header: &[u8]) -> Outcome<[Cbor; 5]> {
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

fn compressed_map(doc: &[Triple], value: impl Fn(&str) -> Outcome<Cbor>) -> Outcome<Cbor> {
    let mut map = BTreeMap::new();
    for (label, id) in canonical_ids(doc)? {
        let index = id
            .strip_prefix("c14n")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(INVALID)?;
        map.insert(index, value(&label)?);
    }
    Ok(Cbor::Map(
        map.into_iter().map(|(i, v)| (i.into(), v)).collect(),
    ))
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

fn derived(
    revealed: &[Triple],
    config: &[Triple],
    header: &[u8],
    parts: [Cbor; 5],
) -> Outcome<SignedCredential> {
    Ok(SignedCredential {
        document: canonical(revealed)?,
        proof_config: canonical(config)?,
        signature: encode(header, parts)?,
    })
}

fn sign(key: &SigningKey, bytes: &[u8]) -> Cbor {
    let sig: Signature = key.sign(bytes);
    Cbor::Bytes(sig.to_bytes().to_vec())
}

fn pointers() -> Cbor {
    Cbor::Array(vec![Cbor::Text("/issuer".into())])
}

/// Issue a base proof with a fresh proof-scoped signing key and HMAC key.
pub fn issue(
    doc: &[Triple],
    method: &str,
    created: Option<&str>,
    key: &SigningKey,
) -> Outcome<BaseCredential> {
    let config = configuration(method, SUITE, created)?;
    let scoped = SigningKey::random(&mut OsRng);
    let mut hmac_key = [0; 32];
    OsRng.fill_bytes(&mut hmac_key);
    let mut public = P256.to_vec();
    public.extend_from_slice(scoped.verifying_key().to_encoded_point(true).as_bytes());
    let labels = pseudonyms(doc, &hmac_key)?;
    let is_mandatory = mandatory(doc)?;
    let mut required = String::new();
    let mut signatures = Vec::new();
    for (line, t) in ordered(doc, &labels)? {
        if is_mandatory(t) {
            required.push_str(&line);
        } else {
            signatures.push(sign(&scoped, line.as_bytes()));
        }
    }
    let base = sign(key, &sign_data(&config, &public, required.as_bytes())?);
    let proof = encode(
        BASE,
        [
            base,
            Cbor::Bytes(public),
            Cbor::Bytes(hmac_key.to_vec()),
            Cbor::Array(signatures),
            pointers(),
        ],
    )?;
    Ok(BaseCredential {
        document: doc.to_vec(),
        verification_method: method.into(),
        created: created.map(str::to_owned),
        proof_value: multibase(&proof),
    })
}

fn scoped_key(public: &Cbor) -> Outcome<(&[u8], VerifyingKey)> {
    let multikey = public.as_bytes().ok_or(INVALID)?;
    let point = multikey.strip_prefix(P256).ok_or(INVALID)?;
    Ok((multikey, compressed_p256_key(point).map_err(|_| INVALID)?))
}

impl BaseCredential {
    /// Derive a credential containing mandatory statements plus the selected RDF statements.
    pub fn derive(&self, select: impl Fn(&Triple) -> bool) -> Outcome<SignedCredential> {
        let [base, public, hmac, sigs, required] = components(&decode(&self.proof_value)?, BASE)?;
        scoped_key(&public)?;
        let key = hmac.as_bytes().filter(|k| k.len() == 32).ok_or(INVALID)?;
        if required != pointers() {
            return Err(INVALID);
        }
        let labels = pseudonyms(&self.document, key)?;
        let is_mandatory = mandatory(&self.document)?;
        let mut sigs = sigs.into_array().map_err(|_| INVALID)?.into_iter();
        let mut revealed = Vec::new();
        let mut signatures = Vec::new();
        let mut indexes = Vec::new();
        for (_, t) in ordered(&self.document, &labels)? {
            if is_mandatory(t) {
                indexes.push(Cbor::from(revealed.len() as u64));
            } else {
                let sig = sigs.next().ok_or(INVALID)?;
                if !select(t) {
                    continue;
                }
                signatures.push(sig);
            }
            revealed.push(t.clone());
        }
        if sigs.next().is_some() {
            return Err(INVALID);
        }
        let map = compressed_map(&revealed, |label| {
            Ok(Cbor::Bytes(labels.get(label).ok_or(INVALID)?.to_vec()))
        })?;
        let config = configuration(&self.verification_method, SUITE, self.created.as_deref())?;
        derived(
            &revealed,
            &config,
            DERIVED,
            [
                base,
                public,
                Cbor::Array(signatures),
                map,
                Cbor::Array(indexes),
            ],
        )
    }
}

/// Bridge verifier. `issuer_pk` is a compressed SEC1 P-256 public key resolved by the caller.
pub struct EcdsaSd2023;

impl SelectiveDisclosureVerifier for EcdsaSd2023 {
    fn id(&self) -> &str {
        "sparq-zk-answers/ecdsa-sd-2023"
    }
    fn supports(&self, suite: SdCryptosuite) -> bool {
        suite == SdCryptosuite::EcdsaSd2023
    }
    fn verify_derived_proof(&self, p: &SdPresentation<'_>) -> Result<(), String> {
        if !self.supports(p.suite) {
            return Err("unsupported cryptosuite".into());
        }
        verify_derived(p)
            .map(|_| ())
            .map_err(|_| "invalid ecdsa-sd-2023 disclosure".into())
    }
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

pub(crate) fn verification_method(config: &[Triple]) -> Outcome<&str> {
    config
        .iter()
        .find_map(|t| match (t.predicate.as_str(), &t.object) {
            ("https://w3id.org/security#verificationMethod", Term::NamedNode(vm)) => {
                Some(vm.as_str())
            }
            _ => None,
        })
        .ok_or(Rejection::Issuer)
}

fn check_config(config: &[Triple], suite: &str) -> Outcome<()> {
    let created = config
        .iter()
        .find_map(|t| match (t.predicate.as_str(), &t.object) {
            ("http://purl.org/dc/terms/created", Term::Literal(time)) => Some(time.value()),
            _ => None,
        });
    let expected = configuration(verification_method(config)?, suite, created)?;
    if canonical(config)? != canonical(&expected)? {
        return Err(INVALID);
    }
    Ok(())
}

// Return the exact Multikey bytes authenticated by the issuer signature.
pub(crate) fn verify_derived(p: &SdPresentation<'_>) -> Outcome<Vec<u8>> {
    check_config(p.proof_config, SUITE)?;
    let [base, public, sigs, map, indexes] = components(p.derived_proof_value, DERIVED)?;
    let (public, scoped) = scoped_key(&public)?;
    let issuer = compressed_p256_key(p.issuer_pk).map_err(|_| INVALID)?;
    let lines = disclosed_lines(p.disclosed_credential, &map, |v| {
        let digest = v.as_bytes().filter(|b| b.len() == 32).ok_or(INVALID)?;
        Ok(multibase(digest))
    })?;
    let indexes = indices(&indexes, lines.len())?;
    let mut sigs = sigs.as_array().ok_or(INVALID)?.iter();
    // A derived proof can include mandatory pointers beyond /issuer.
    // The issuer signature authenticates the lines selected by the indexes.
    let mut mandatory = String::new();
    for (i, line) in lines.iter().enumerate() {
        if indexes.binary_search(&i).is_ok() {
            mandatory.push_str(line);
        } else {
            check_signature(&scoped, sigs.next().ok_or(INVALID)?, line.as_bytes())?;
        }
    }
    if sigs.next().is_some() {
        return Err(INVALID);
    }
    check_signature(
        &issuer,
        &base,
        &sign_data(p.proof_config, public, mandatory.as_bytes())?,
    )?;
    Ok(public.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_graph_quads_rejects_nested_triple_terms() {
        let doc = crate::disclosure::parse(concat!(
            "<urn:s> <urn:p> <urn:o> .\n",
            "<urn:s> <urn:p> <<( <urn:a> <urn:b> <<( <urn:x> <urn:y> <urn:z> )>> )>> .\n",
        ))
        .unwrap();
        assert_eq!(default_graph_quads(&doc), Err(Rejection::Credential));
    }

    #[test]
    fn derived_ecdsa_checks_both_compressed_keys_and_signed_mandatory_indexes() {
        // The generator has the smaller y, so the compact encoding decodes
        // to the same point as the compressed encoding.
        let mut scalar = [0; 32];
        scalar[31] = 1;
        let key = SigningKey::from_slice(&scalar).unwrap();
        let point = key.verifying_key().to_encoded_point(true);
        let mut compact = point.as_bytes().to_vec();
        compact[0] = 5;
        assert_eq!(
            VerifyingKey::from_sec1_bytes(&compact).unwrap(),
            *key.verifying_key()
        );

        let config = configuration("urn:key", SUITE, None).unwrap();
        let doc = crate::disclosure::parse(concat!(
            "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
            "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n",
            "<urn:vc> <urn:extra> \"mandatory\" .\n",
        )).unwrap();
        // The issuer signs an additional mandatory statement and the exact
        // scoped key bytes, including when testing a different encoding.
        let lines = sparq_canon::canonicalize_triples(&doc).unwrap().to_nquads();
        let check = |issuer_pk: &[u8], scoped: &[u8]| {
            let public = [P256, scoped].concat();
            let base = sign(
                &key,
                &sign_data(&config, &public, lines.as_bytes()).unwrap(),
            );
            let proof = encode(
                DERIVED,
                [
                    base,
                    Cbor::Bytes(public),
                    Cbor::Array(vec![]),
                    Cbor::Map(vec![]),
                    Cbor::Array(vec![0.into(), 1.into(), 2.into()]),
                ],
            )
            .unwrap();
            verify_derived(&SdPresentation {
                suite: SdCryptosuite::EcdsaSd2023,
                disclosed_credential: &doc,
                proof_config: &config,
                derived_proof_value: &proof,
                issuer_pk,
            })
        };
        check(point.as_bytes(), point.as_bytes()).unwrap();
        let mut base = issue(&doc, "urn:key", None, &key).unwrap();
        let mut parts = components(&decode(&base.proof_value).unwrap(), BASE).unwrap();
        parts[1] = Cbor::Bytes([P256, &compact].concat());
        base.proof_value = multibase(&encode(BASE, parts).unwrap());
        assert!(matches!(base.derive(|_| true), Err(INVALID)));

        let raw = key.verifying_key().to_encoded_point(false);
        for other in [&compact[..], raw.as_bytes()] {
            assert_eq!(check(other, point.as_bytes()), Err(INVALID));
            assert_eq!(check(point.as_bytes(), other), Err(INVALID));
        }
    }
}
