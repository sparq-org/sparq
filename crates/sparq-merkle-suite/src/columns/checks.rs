//! Complete issuer projection of the supported credential envelope.
use super::{limbs, Error, Fr, INVALID};
use crate::metadata;
use ark_ff::PrimeField;
use oxrdf::{NamedNode, NamedOrBlankNode, Quad, Term};
use sha2::{Digest, Sha256};
use sparq_zk::{poseidon2::hash, sig};

const VC: &str = "https://www.w3.org/2018/credentials#";
const STATUS: &str = "https://www.w3.org/ns/credentials/status#";
const SEC: &str = "https://w3id.org/security#";
pub const STATUS_DOMAIN: u64 = u64::from_be_bytes(*b"EXACTSE1");
pub const MAX_ENTRIES: usize = 4;

/// Signed issuer proof instants in Unix milliseconds, independent of the graph.
#[derive(Clone, Copy, Default, Debug)]
pub struct ProofTimes {
    pub created: Option<i64>,
    pub expires: Option<i64>,
}

/// Zero means absent. The remaining codes are strictly increasing in signed time.
pub fn time_code(t: Option<i64>) -> Fr {
    Fr::from(t.map_or(0, |v| (v as i128 - i64::MIN as i128 + 1) as u128))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Purpose {
    Revocation = 1,
    Suspension = 2,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub url: [Fr; 2],
    pub purpose: Purpose,
    pub index: u32,
}

pub fn url_id(url: &str) -> Result<[Fr; 2], Error> {
    NamedNode::new(url).map_err(|_| INVALID)?;
    let (_, rest) = url.split_once("://").ok_or(INVALID)?;
    let host = rest.split(['/', '?', '#']).next().ok_or(INVALID)?;
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || host.is_empty()
        || host.contains('@')
    {
        return Err(INVALID);
    }
    Ok(limbs(
        &Sha256::new_with_prefix(b"EXACTUR1")
            .chain_update(url)
            .finalize()
            .into(),
    ))
}

pub fn entries_digest(entries: &[Entry]) -> Fr {
    let mut words = vec![STATUS_DOMAIN.into(), Fr::from(entries.len() as u64)];
    for i in 0..MAX_ENTRIES {
        words.extend(entries.get(i).map_or([Fr::from(0); 4], |e| {
            [
                e.url[0],
                e.url[1],
                Fr::from(e.purpose as u8),
                e.index.into(),
            ]
        }));
    }
    hash(&words)
}

/// Decode the exact private-use codec and require a canonical round trip.
pub fn parse_multikey(value: &str) -> Result<sig::PublicKey, Error> {
    if value.len() != metadata::MULTIKEY_LENGTH || !value.is_ascii() {
        return Err(INVALID);
    }
    let mut coords = [0u8; 64];
    for (i, b) in coords.iter_mut().enumerate() {
        *b = u8::from_str_radix(&value[9 + 2 * i..11 + 2 * i], 16).map_err(|_| INVALID)?;
    }
    let mut key = sig::PublicKey(Default::default());
    key.0.x = Fr::from_be_bytes_mod_order(&coords[..32]);
    key.0.y = Fr::from_be_bytes_mod_order(&coords[32..]);
    if metadata::multikey(&key)? != value {
        return Err(INVALID);
    }
    Ok(key)
}

struct Node<'a> {
    id: NamedOrBlankNode,
    rows: &'a [Quad],
}
impl<'a> Node<'a> {
    fn at(&self, value: &Term) -> Result<Self, Error> {
        let id = match value {
            Term::BlankNode(b) => b.clone().into(),
            Term::NamedNode(n) => n.clone().into(),
            _ => return Err(INVALID),
        };
        Ok(Self {
            id,
            rows: self.rows,
        })
    }
    fn values(&self, ns: &str, name: &str) -> Vec<&'a Term> {
        self.rows
            .iter()
            .filter(|q| q.subject == self.id && q.predicate.as_str().strip_prefix(ns) == Some(name))
            .map(|q| &q.object)
            .collect()
    }
    fn typed(&self, ns: &str, name: &str) -> bool {
        self.values("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "type")
            .iter()
            .any(|t| matches!(t,Term::NamedNode(n) if n.as_str().strip_prefix(ns)==Some(name)))
    }
    fn one(&self, ns: &str, name: &str) -> Result<&'a Term, Error> {
        match self.values(ns, name).as_slice() {
            [t] => Ok(*t),
            _ => Err(INVALID),
        }
    }
    fn instant(&self, name: &str) -> Result<Option<i64>, Error> {
        match self.values(VC, name).as_slice() {
            [] => Ok(None),
            [t] => metadata::timestamp(Some(t)).map(Some).ok_or(INVALID),
            _ => Err(INVALID),
        }
    }
    // No unique usable method means bearer only. This matters for partial scope.
    fn holder(&self) -> Result<sig::PublicKey, Error> {
        let subject = self.at(self.one(VC, "credentialSubject")?)?;
        let method = self.at(subject.one(VC, "confidenceMethod")?)?;
        let Term::Literal(key) = method.one(SEC, "publicKeyMultibase")? else {
            return Err(INVALID);
        };
        if !method.typed(SEC, "Multikey")
            || key.datatype().as_str() != "https://w3id.org/security#multibase"
        {
            return Err(INVALID);
        }
        parse_multikey(key.value()).or_else(|_| super::registry::parse_holder(key.value()))
    }
    fn entry(&self) -> Result<Entry, Error> {
        if !self.typed(STATUS, "BitstringStatusListEntry") {
            return Err(INVALID);
        }
        let Term::NamedNode(url) = self.one(STATUS, "statusListCredential")? else {
            return Err(INVALID);
        };
        let Term::Literal(index) = self.one(STATUS, "statusListIndex")? else {
            return Err(INVALID);
        };
        let Term::Literal(purpose) = self.one(STATUS, "statusPurpose")? else {
            return Err(INVALID);
        };
        if purpose.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#string" {
            return Err(INVALID);
        }
        let purpose = match purpose.value() {
            "revocation" => Purpose::Revocation,
            "suspension" => Purpose::Suspension,
            _ => return Err(INVALID),
        };
        match self.values(STATUS, "statusSize").as_slice() {
            [] => (),
            [Term::Literal(l)]
                if l.value() == "1"
                    && matches!(
                        l.datatype().as_str(),
                        "http://www.w3.org/2001/XMLSchema#integer"
                            | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
                    ) => {}
            _ => return Err(INVALID),
        }
        Ok(Entry {
            url: url_id(url.as_str())?,
            purpose,
            index: metadata::status_index(index)?
                .try_into()
                .map_err(|_| INVALID)?,
        })
    }
}

pub(super) fn project(
    rows: &[Quad],
    id: &NamedOrBlankNode,
    times: ProofTimes,
    o: &mut super::Opening,
) -> Result<(), Error> {
    let root = Node {
        id: id.clone(),
        rows,
    };
    o.times = [
        root.instant("validFrom")?,
        root.instant("validUntil")?,
        times.created,
        times.expires,
    ];
    o.holder = root.holder().ok();
    let entries = root.values(VC, "credentialStatus");
    if entries.len() > MAX_ENTRIES {
        return Err(INVALID);
    }
    for entry in entries {
        o.entries.push(root.at(entry)?.entry()?);
    }
    Ok(())
}
