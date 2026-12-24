//! Skolem IRIs: the replicated identity of blank nodes (`CRDT-BNODE-1/2`).
//!
//! An origin replaces each blank node entering the dataset with
//! `<base><dataset>/<replica>/<sequence>/<index>`, where the dataset IRI and
//! the replica identifier are unpadded base64url and the two numbers are
//! shortest-form decimal. None of those alphabets contains `/`, so distinct
//! [`SkolemId`]s always give distinct IRIs, across replicas and datasets too.

use crate::codec::{b64url_decode, b64url_encode, parse_dec_u64};
use crate::id::{DatasetId, EnvelopeId, ReplicaId};
use crate::CrdtError;
use oxrdf::NamedNode;

/// The IRI prefix a dataset reserves for skolem IRIs. Client-supplied IRIs
/// under it are to be refused unless already minted (`CRDT-BNODE-3`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkolemBase(String);

/// What one skolem IRI encodes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkolemId {
    /// The dataset the blank node entered.
    pub dataset: DatasetId,
    /// The envelope that introduced it: origin replica and journal sequence.
    pub envelope: EnvelopeId,
    /// The origin's request-local number for the blank node.
    pub index: u64,
}

impl SkolemBase {
    /// Validates an absolute IRI ending in `/`, for example
    /// `https://example.org/.well-known/genid/`. The trailing slash keeps one
    /// base from being a prefix of an unrelated path segment.
    pub fn new(iri: &str) -> Result<Self, CrdtError> {
        NamedNode::new(iri).map_err(|e| CrdtError::Invalid {
            what: "skolem base",
            reason: format!("not a valid absolute IRI: {e}"),
        })?;
        if !iri.ends_with('/') {
            return Err(CrdtError::Invalid {
                what: "skolem base",
                reason: "must end in '/'".into(),
            });
        }
        Ok(SkolemBase(iri.to_owned()))
    }

    /// The base IRI text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True iff `iri` lies in the reserved namespace, whether or not it is a
    /// well-formed skolem IRI.
    pub fn is_reserved(&self, iri: &str) -> bool {
        iri.starts_with(&self.0)
    }

    /// The skolem IRI of `id`.
    pub fn mint(&self, id: &SkolemId) -> NamedNode {
        NamedNode::new_unchecked(format!(
            "{}{}/{}/{}/{}",
            self.0,
            b64url_encode(id.dataset.as_str().as_bytes()),
            id.envelope.replica().to_base64url(),
            id.envelope.counter(),
            id.index
        ))
    }

    /// Reads back a skolem IRI under this base: the exact inverse of
    /// [`SkolemBase::mint`], `None` for every other IRI.
    pub fn parse(&self, iri: &str) -> Option<SkolemId> {
        let mut parts = iri.strip_prefix(&self.0)?.split('/');
        let dataset = String::from_utf8(b64url_decode(parts.next()?).ok()?).ok()?;
        let replica = ReplicaId::from_base64url(parts.next()?).ok()?;
        let sequence = parse_dec_u64(parts.next()?).ok()?;
        let index = parse_dec_u64(parts.next()?).ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(SkolemId {
            dataset: DatasetId::new(&dataset).ok()?,
            envelope: EnvelopeId::new(replica, sequence).ok()?,
            index,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn base() -> SkolemBase {
        SkolemBase::new("https://ex.test/.well-known/genid/").unwrap()
    }

    fn id(dataset: &str, replica: &[u8], sequence: u64, index: u64) -> SkolemId {
        SkolemId {
            dataset: DatasetId::new(dataset).unwrap(),
            envelope: EnvelopeId::new(ReplicaId::new(replica).unwrap(), sequence).unwrap(),
            index,
        }
    }

    #[test]
    fn base_must_be_an_absolute_iri_ending_in_a_slash() {
        assert_eq!(base().as_str(), "https://ex.test/.well-known/genid/");
        for bad in ["genid/", "https://ex.test/genid", "https://ex.test/a b/"] {
            assert!(SkolemBase::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn minted_iris_are_valid_distinct_and_read_back() {
        let ids = [
            id("https://ex.test/d", b"a", 1, 11),
            id("https://ex.test/d", b"a", 11, 1),
            id("https://ex.test/d", b"a", 1, 0),
            id("https://ex.test/d", b"b", 1, 0),
            id("https://ex.test/d/", b"a", 1, 0),
            id("https://ex.test/é", &[0xff; 64], u64::MAX, u64::MAX),
        ];
        let mut seen = BTreeSet::new();
        for id in &ids {
            let iri = base().mint(id);
            assert!(NamedNode::new(iri.as_str()).is_ok());
            assert!(base().is_reserved(iri.as_str()));
            assert_eq!(base().parse(iri.as_str()).as_ref(), Some(id));
            assert!(seen.insert(iri));
        }
    }

    #[test]
    fn parse_accepts_only_what_mint_produces() {
        let good = base().mint(&id("https://ex.test/d", b"a", 7, 3));
        let good = good.as_str();
        let stem = good.strip_suffix("/7/3").unwrap();
        for bad in [
            "https://other.test/x".to_owned(),
            "https://ex.test/.well-known/genid/".to_owned(),
            format!("{stem}/7"),
            format!("{stem}/7/3/"),
            format!("{stem}/07/3"),
            format!("{stem}/7/03"),
            format!("{stem}/0/3"),
            format!("{stem}=/7/3"),
            good.replace("genid/", "genid/!"),
        ] {
            assert_eq!(base().parse(&bad), None, "{bad}");
        }
        assert!(base().is_reserved("https://ex.test/.well-known/genid/client-made"));
        assert!(!base().is_reserved("https://ex.test/.well-known/genids"));
    }
}
