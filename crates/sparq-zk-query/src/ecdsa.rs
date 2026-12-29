//! Research-grade, externally unaudited P-256 opening of W3C ecdsa-rdfc-2019.
//! Inputs start at the canonical RDF boundary, after context processing.
use crate::{
    capacity::EcdsaBounds,
    credential::{cell, commit_messages, CredentialIdentities, SuiteEncoder},
    envelope_policy::{canonical_set_membership, trust_leaf},
    interp::{Cell, CredentialCells, EncodeTerm, Word},
    request::{Request, SignatureMode},
    revealed::{
        check_count, resolve_issuers, RecordIdentifiers, RevealedInputs, Source,
        DATA_INTEGRITY_RDFC,
    },
    Error,
};
use oxrdf::{NamedNode, Quad, Term};
use p256::ecdsa::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{poseidon as suite, Fr};
use sparq_vc::ecdsa as di;

/// Canonical default-graph N-Quads including final line feeds, decoded raw
/// signature (r || s) and the resolved compressed SEC1 issuer key.
#[derive(Clone, Debug)]
pub struct Credential {
    pub document: String,
    pub proof_config: String,
    pub signature: [u8; 64],
    pub key: [u8; 33],
}

#[derive(Clone, Debug)]
pub struct TrustMember {
    pub issuer: NamedNode,
    pub verification_method: NamedNode,
    pub key: [u8; 33],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealedSignature {
    pub identifiers: RecordIdentifiers,
    pub key: [u8; 33],
    pub hash_data: [u8; 64],
    pub signature: [u8; 64],
}

pub type Presentation = crate::presentation::Presentation<RevealedSignature>;

fn public_key(key: &[u8; 33]) -> Result<VerifyingKey, Error> {
    di::compressed_p256_key(key).map_err(|_| Error::Invalid("P-256 issuer key".into()))
}

fn key_word(key: &VerifyingKey) -> Fr {
    suite::hash_bytes(
        u64::from_be_bytes(*b"RDFCP256"),
        &key.to_encoded_point(false).as_bytes()[1..],
    )
}

impl TrustMember {
    pub(crate) fn digest(&self) -> Result<Word, Error> {
        trust_leaf(
            &self.issuer,
            &self.verification_method,
            key_word(&public_key(&self.key)?),
        )
    }
}

fn verify(key: &[u8; 33], hash_data: &[u8; 64], sig: &[u8; 64]) -> Result<VerifyingKey, Error> {
    let key = public_key(key)?;
    di::verify_p256(&key, hash_data, sig)
        .map_err(|_| Error::Invalid("ecdsa-rdfc-2019 signature".into()))?;
    Ok(key)
}

impl RevealedSignature {
    fn verify(&self) -> Result<VerifyingKey, Error> {
        verify(&self.key, &self.hash_data, &self.signature)
    }
    fn content(&self) -> Word {
        self.hash_data[32..].try_into().expect("document SHA-256")
    }
    fn message(&self) -> Word {
        suite::field_bytes(suite::hash_bytes(
            u64::from_be_bytes(*b"RDFCMSG1"),
            &self.hash_data,
        ))
    }
}

pub(crate) fn revealed(
    request: &Request,
    p: &Presentation,
) -> Result<Option<RevealedInputs>, Error> {
    request.check_signature_disclosure(p.signature_mode, p.revealed_signatures.len())?;
    if request.signature_mode() == SignatureMode::Hidden {
        return Ok(None);
    }
    verify_disclosures(&p.revealed_signatures, &request.ecdsa_members).map(Some)
}

fn verify_disclosures(
    signatures: &[RevealedSignature],
    members: &[TrustMember],
) -> Result<RevealedInputs, Error> {
    check_count(signatures.len())?;
    let records: Vec<_> = signatures.iter().map(|s| (&s.identifiers, s.key)).collect();
    let issuers = resolve_issuers(
        &records,
        (DATA_INTEGRITY_RDFC, "ecdsa-rdfc-2019"),
        Source::Policy,
        members
            .iter()
            .map(|m| (&m.issuer, &m.verification_method, m.key)),
    )?;
    let mut inputs = RevealedInputs::default();
    // Identical canonical documents necessarily contain the same unique
    // issuer. The proof binds this public half of hashData to the opening.
    let mut documents = std::collections::BTreeSet::new();
    for (s, issuer) in signatures.iter().zip(issuers) {
        let key = s.verify()?;
        if !documents.insert(s.content()) {
            return Err(Error::DuplicateCredential);
        }
        inputs.push(
            s.message(),
            suite::field_bytes(key_word(&key)),
            &s.identifiers.verification_method,
            &issuer,
        )?;
    }
    Ok(inputs)
}

/// W3C hashData. Sign this message with ordinary ECDSA/SHA-256.
pub fn hash_data(document: &str, proof_config: &str) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(&Sha256::digest(proof_config.as_bytes()));
    bytes[32..].copy_from_slice(&Sha256::digest(document.as_bytes()));
    bytes
}

/// Canonical configuration for a single proof with assertion purpose.
pub fn configuration(method: &NamedNode, created: Option<&str>) -> String {
    let mut text = String::new();
    if let Some(time) = created {
        let value = oxrdf::Literal::new_typed_literal(time, oxrdf::vocab::xsd::DATE_TIME);
        text.push_str(&format!(
            "_:c14n0 <http://purl.org/dc/terms/created> {value} .\n"
        ));
    }
    text.push_str(&format!(concat!(
        "_:c14n0 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#DataIntegrityProof> .\n",
        "_:c14n0 <https://w3id.org/security#cryptosuite> \"ecdsa-rdfc-2019\"^^<https://w3id.org/security#cryptosuiteString> .\n",
        "_:c14n0 <https://w3id.org/security#proofPurpose> <https://w3id.org/security#assertionMethod> .\n",
        "_:c14n0 <https://w3id.org/security#verificationMethod> {} .\n"), method));
    text
}

fn parse(text: &str) -> Result<Vec<Quad>, Error> {
    let quads = sparq_canon::parse_nquads(text).map_err(|e| Error::Invalid(e.to_string()))?;
    if quads.iter().any(|q| !q.graph_name.is_default_graph()) {
        return Err(Error::Unsupported("credential named graph".into()));
    }
    if sparq_canon::canonicalize_quads_appendix_a_with::<Sha256>(&quads, None)
        .map_err(|e| Error::Invalid(e.to_string()))?
        != text
    {
        return Err(Error::Invalid("noncanonical RDFC input".into()));
    }
    Ok(quads)
}

pub(crate) struct Opening<'a> {
    pub credential: &'a Credential,
    pub quads: Vec<Quad>,
    pub method: Term,
    pub created: Option<Term>,
    pub issuer: NamedNode,
    pub index: u32,
    pub siblings: Vec<Word>,
    pub disclosure: RevealedSignature,
    pub normalized: [u8; 64],
    pub point: p256::EncodedPoint,
}

impl Credential {
    fn open(&self, limits: EcdsaBounds, leaves: &[Word]) -> Result<Opening<'_>, Error> {
        limits.check(self.document.len(), self.proof_config.len())?;
        let hash_data = hash_data(&self.document, &self.proof_config);
        let key = verify(&self.key, &hash_data, &self.signature)?;
        // The Noir primitive takes low S. Preserve the original DI bytes for disclosure.
        let signature = Signature::from_slice(&self.signature)
            .map_err(|_| Error::Invalid("ecdsa-rdfc-2019 signature".into()))?;
        let normalized = signature
            .normalize_s()
            .unwrap_or(signature)
            .to_bytes()
            .into();
        let quads = parse(&self.document)?;
        let config = parse(&self.proof_config)?;
        let get = |name: &str| {
            config
                .iter()
                .find(|q| q.predicate.as_str() == name)
                .map(|q| q.object.clone())
        };
        let Some(Term::NamedNode(method)) = get("https://w3id.org/security#verificationMethod")
        else {
            return Err(Error::Invalid("RDFC verification method".into()));
        };
        let created = get("http://purl.org/dc/terms/created");
        let time = match &created {
            Some(Term::Literal(l)) if l.datatype() == oxrdf::vocab::xsd::DATE_TIME => {
                if l.value().len() > crate::credential::CREATION_CAPACITY {
                    return Err(Error::Capacity("opening profile metadata bytes".into()));
                }
                // Data Integrity writes `created` as an xsd:dateTimeStamp.
                sparq_vc::validate_created_zoned(l.value())
                    .map_err(|_| Error::Invalid("RDFC created".into()))?;
                Some(l.value())
            }
            None => None,
            _ => return Err(Error::Invalid("RDFC created".into())),
        };
        if configuration(&method, time) != self.proof_config {
            return Err(Error::Unsupported("RDFC proof configuration".into()));
        }
        let issuer = crate::credential::credential_issuer(&quads)?;
        let leaf = trust_leaf(&issuer, &method, key_word(&key))?;
        let (_, index, siblings) = canonical_set_membership(leaves, leaf)?;
        let disclosure = RevealedSignature {
            identifiers: RecordIdentifiers::ecdsa_rdfc(method.clone()),
            key: self.key,
            signature: self.signature,
            hash_data,
        };
        Ok(Opening {
            credential: self,
            quads,
            method: method.into(),
            created,
            issuer,
            index,
            siblings,
            disclosure,
            normalized,
            point: key.to_encoded_point(false),
        })
    }
}

pub(crate) struct Dataset<'a> {
    pub openings: Vec<Opening<'a>>,
    pub cells: Vec<CredentialCells>,
    pub issuers: Vec<Cell>,
    pub vocabulary: Vec<Term>,
    pub commitment: Word,
}

pub(crate) fn open<'a>(
    plan: &crate::plan::Plan,
    members: &[Word],
    credentials: &'a [Credential],
    salt: Word,
) -> Result<Dataset<'a>, Error> {
    let limits = plan
        .opening_profile()
        .ecdsa_bounds()
        .ok_or_else(|| Error::Invalid("credential suite mismatch".into()))?;
    if credentials.len() > plan.bounds().credentials as usize {
        return Err(Error::Capacity("credential dataset".into()));
    }
    let mut seen = CredentialIdentities::default();
    let mut messages = Vec::with_capacity(credentials.len());
    let mut dataset = Dataset {
        openings: vec![],
        cells: vec![],
        issuers: vec![],
        vocabulary: vec![],
        commitment: [0; 32],
    };
    let bounds = plan.credential_quad_bounds();
    for (slot, credential) in credentials.iter().enumerate() {
        let opening = credential.open(limits, members)?;
        if opening.quads.len() > bounds[slot] as usize {
            return Err(Error::Capacity("per-credential quad count".into()));
        }
        seen.insert(opening.issuer.clone(), opening.disclosure.content())?;
        messages.push(opening.disclosure.message());
        let mut quads = vec![];
        for q in &opening.quads {
            let [s, p, o, _] =
                suite::quad_cells(q, slot as u32 + 1).map_err(|e| Error::Invalid(e.to_string()))?;
            quads.push([cell(s), cell(p), cell(o), Cell::default()]);
            dataset.vocabulary.extend([
                q.subject.clone().into(),
                q.predicate.clone().into(),
                q.object.clone(),
            ]);
        }
        dataset
            .issuers
            .push(SuiteEncoder.encode(&opening.issuer.clone().into())?);
        dataset.cells.push(CredentialCells {
            quads,
            source: crate::interp::CellSource::Ecdsa,
        });
        dataset.openings.push(opening);
    }
    dataset.commitment = commit_messages(&messages, salt);
    Ok(dataset)
}

#[cfg(test)]
#[path = "ecdsa_tests.rs"]
mod tests;
