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
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, SelectiveDisclosureVerifier};
use std::collections::{HashMap, HashSet};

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

fn canonical_ids(doc: &[Triple]) -> Outcome<HashMap<String, String>> {
    sparq_canon::issue_triples(doc).map_err(|_| Rejection::Credential)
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
        let t = relabel(triple, |node| {
            BlankNode::new(label(node.as_str())?).map_err(|_| INVALID)
        })?;
        rows.push((format!("{t} .\n"), triple));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(INVALID);
    }
    Ok(rows)
}

fn mandatory(doc: &[Triple]) -> Outcome<impl Fn(&Triple) -> bool + use<>> {
    let (root, issuer) = credential_root(doc)?;
    let issuer = NamedOrBlankNode::NamedNode(issuer);
    Ok(move |t: &Triple| {
        (t.subject == root
            && (t.predicate == rdf::TYPE || t.predicate.as_str() == crate::disclosure::ISSUER))
            || t.subject == issuer
    })
}

fn sign_data(config: &[Triple], public: &[u8], mandatory: &[u8]) -> Outcome<Vec<u8>> {
    let nq = sparq_canon::canonicalize_triples(config)
        .map_err(|_| INVALID)?
        .to_nquads();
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

fn expand_map<T: Copy + Eq + std::hash::Hash>(
    doc: &[Triple],
    map: &Cbor,
    value: impl Fn(&Cbor) -> Outcome<T>,
) -> Outcome<HashMap<String, T>> {
    let mut labels = HashMap::new();
    let mut unique = HashSet::new();
    for (k, v) in map.as_map().ok_or(INVALID)? {
        let label = value(v)?;
        if !unique.insert(label) || labels.insert(format!("c14n{}", index(k)?), label).is_some() {
            return Err(INVALID);
        }
    }
    if labels.len() != canonical_ids(doc)?.len() {
        return Err(INVALID);
    }
    Ok(labels)
}

fn derived(
    revealed: &[Triple],
    config: &[Triple],
    header: &[u8],
    parts: [Cbor; 5],
) -> Outcome<SignedCredential> {
    Ok(SignedCredential {
        document: sparq_canon::canonicalize_triples(revealed)
            .map_err(|_| INVALID)?
            .to_nquads(),
        proof_config: sparq_canon::canonicalize_triples(config)
            .map_err(|_| INVALID)?
            .to_nquads(),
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
    let is_mandatory = mandatory(doc)?;
    let mut required = String::new();
    let mut signatures = Vec::new();
    for (line, t) in ordered(doc, &pseudonyms(doc, &hmac_key)?)? {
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

impl BaseCredential {
    /// Derive a credential containing mandatory statements plus the selected RDF statements.
    pub fn derive(&self, select: impl Fn(&Triple) -> bool) -> Outcome<SignedCredential> {
        let [base, public, hmac, sigs, required] = components(&decode(&self.proof_value)?, BASE)?;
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
        verify_derived(p).map_err(|_| "invalid ecdsa-sd-2023 disclosure".into())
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
    let canonical = |t: &[Triple]| {
        sparq_canon::canonicalize_triples(t)
            .map(|g| g.lines)
            .map_err(|_| INVALID)
    };
    if canonical(config)? != canonical(&expected)? {
        return Err(INVALID);
    }
    Ok(())
}

fn verify_derived(p: &SdPresentation<'_>) -> Outcome<()> {
    check_config(p.proof_config, SUITE)?;
    let [base, public, sigs, map, indexes] = components(p.derived_proof_value, DERIVED)?;
    let public = public
        .as_bytes()
        .filter(|k| k.len() == 35 && k.starts_with(P256))
        .ok_or(INVALID)?;
    let scoped = VerifyingKey::from_sec1_bytes(&public[2..]).map_err(|_| INVALID)?;
    if p.issuer_pk.len() != 33 {
        return Err(INVALID);
    }
    let issuer = VerifyingKey::from_sec1_bytes(p.issuer_pk).map_err(|_| INVALID)?;
    let doc = sparq_canon::canonicalize_triples(p.disclosed_credential)
        .map_err(|_| INVALID)?
        .triples;
    let labels: Labels = expand_map(&doc, &map, |v| {
        v.as_bytes()
            .ok_or(INVALID)?
            .as_slice()
            .try_into()
            .map_err(|_| INVALID)
    })?;
    let indexes = indices(&indexes, doc.len())?;
    let mut sigs = sigs.as_array().ok_or(INVALID)?.iter();
    let is_mandatory = mandatory(&doc)?;
    let mut mandatory = String::new();
    for (i, (line, t)) in ordered(&doc, &labels)?.iter().enumerate() {
        if indexes.binary_search(&i).is_ok() != is_mandatory(t) {
            return Err(INVALID);
        }
        if is_mandatory(t) {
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
    )
}
