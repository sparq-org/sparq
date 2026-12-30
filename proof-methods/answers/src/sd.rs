//! RDF-level profiles of W3C vc-di-ecdsa (P-256) and vc-di-bbs (baseline).
//! The input has already been expanded to RDF. The one mandatory pointer
//! `/issuer` selects root types, the issuer edge and the issuer's properties.

mod bbs;
pub use bbs::{BBS_SUITE, Bbs2023, issue_bbs};

use super::*;
use crate::disclosure::{configuration, credential_root};
use ciborium::Value as Cbor;
use oxrdf::{Term, Triple};
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::Generate;
use rand_core::{OsRng, RngCore};
use sha2::{Digest as _, Sha256};
use sparq_proved_evaluator_model::authenticated_rdf::RDFC_LIMITS;
use sparq_proved_evaluator_model::authenticated_rdf::sd::{
    self as shared, ECDSA_BASE as BASE, ECDSA_DERIVED as DERIVED, P256, canonical_ids, components,
    hmac_key, ordered, pointers, pseudonyms, scoped_key,
};
use sparq_vc::ecdsa::compressed_p256_key;
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, SelectiveDisclosureVerifier};

pub const SUITE: &str = "ecdsa-sd-2023";
const INVALID: Rejection = Rejection::InvalidProof;

/// Issuer-to-holder material only. The HMAC key never travels in a derived proof.
pub struct BaseCredential {
    pub document: Vec<Triple>,
    pub verification_method: String,
    pub created: Option<String>,
    pub proof_value: String,
}

pub(crate) fn default_graph_quads(doc: &[Triple]) -> Outcome<Vec<oxrdf::Quad>> {
    shared::default_graph_quads(doc).map_err(|e| match e {
        shared::STATEMENT_CAPACITY => Rejection::Capacity,
        _ => Rejection::Credential,
    })
}

// The view commitment and transport of `selective-disclosure:v1` retain this encoding.
pub(crate) fn canonical(doc: &[Triple]) -> Outcome<String> {
    sparq_canon::canonicalize_quads_bounded_with::<Sha256>(&default_graph_quads(doc)?, &RDFC_LIMITS)
        .map_err(|_| Rejection::Credential)
}

impl From<sparq_proved_evaluator_model::Rejected> for Rejection {
    fn from(error: sparq_proved_evaluator_model::Rejected) -> Self {
        if error == shared::STATEMENT_CAPACITY {
            Rejection::Capacity
        } else {
            INVALID
        }
    }
}

fn mandatory(doc: &[Triple]) -> Outcome<impl Fn(&Triple) -> bool + use<>> {
    shared::mandatory(doc, credential_root(doc)?).map_err(|_| Rejection::Credential)
}

fn sign_data(config: &[Triple], public: &[u8], mandatory: &[u8]) -> Outcome<Vec<u8>> {
    Ok(shared::signed_data(
        &Sha256::digest(canonical(config)?).into(),
        public,
        mandatory,
    ))
}

fn encode(header: &[u8], parts: [Cbor; 5]) -> Outcome<Vec<u8>> {
    let mut proof = header.to_vec();
    ciborium::into_writer(&parts, &mut proof).map_err(|_| INVALID)?;
    Ok(proof)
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
    let sig = crate::es256::sign(key, bytes);
    Cbor::Bytes(sig.to_bytes().to_vec())
}

/// Issue a base proof with a fresh proof-scoped signing key and HMAC key.
pub fn issue(
    doc: &[Triple],
    method: &str,
    created: Option<&str>,
    key: &SigningKey,
) -> Outcome<BaseCredential> {
    let config = configuration(method, SUITE, created)?;
    let scoped = SigningKey::generate();
    let mut hmac_key = [0; 32];
    OsRng.fill_bytes(&mut hmac_key);
    let mut public = P256.to_vec();
    public.extend_from_slice(scoped.verifying_key().to_sec1_point(true).as_bytes());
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

impl BaseCredential {
    pub(crate) fn private_credential(&self, suite: VmSuite) -> Outcome<SignedCredential> {
        let config = configuration(
            &self.verification_method,
            suite.name(),
            self.created.as_deref(),
        )?;
        Ok(SignedCredential {
            document: canonical(&self.document)?,
            proof_config: canonical(&config)?,
            signature: decode(&self.proof_value)?,
        })
    }

    /// Derive a credential containing mandatory statements plus the selected RDF statements.
    pub fn derive(&self, select: impl Fn(&Triple) -> bool) -> Outcome<SignedCredential> {
        let [base, public, hmac, sigs, required] = components(&decode(&self.proof_value)?, BASE)?;
        scoped_key(&public)?;
        let key = hmac_key(&hmac, &required)?;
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
    shared::verify_ecdsa_view(
        p.disclosed_credential,
        &Sha256::digest(canonical(p.proof_config)?).into(),
        p.derived_proof_value,
        &compressed_p256_key(p.issuer_pk).map_err(|_| INVALID)?,
    )
    .map_err(|_| INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::VerifyingKey;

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
    fn scoped_statement_signature_bytes() {
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let line = b"<urn:vc> <urn:extra> \"disclosed\" .\n";
        let mut bytes = Vec::new();
        ciborium::into_writer(&sign(&key, line), &mut bytes).unwrap();
        assert_eq!(
            multibase(&bytes),
            "uWEDx0W6IWfQ6jcvH2IU7k6FaNbhW6x3cyYyI-zmFoYES1lTvc57qrjkyxY41SIru-IDL19sJ-QW5wdR5JQu4dbZ7"
        );
    }

    #[test]
    fn derived_ecdsa_checks_both_compressed_keys_and_signed_mandatory_indexes() {
        // The generator has the smaller y, so the compact encoding decodes
        // to the same point as the compressed encoding.
        let mut scalar = [0; 32];
        scalar[31] = 1;
        let key = SigningKey::from_slice(&scalar).unwrap();
        let point = key.verifying_key().to_sec1_point(true);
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

        let raw = key.verifying_key().to_sec1_point(false);
        for other in [&compact[..], raw.as_bytes()] {
            assert_eq!(check(other, point.as_bytes()), Err(INVALID));
            assert_eq!(check(point.as_bytes(), other), Err(INVALID));
        }
    }
}
