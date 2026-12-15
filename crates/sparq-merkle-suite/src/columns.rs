//! Issuer-asserted complete birth-date and residual partitions for exact ASK.
//! The canonical graph is private. Always reconstruct both partitions on import.
use crate::{comparison_key, key_class, Error, Fr};
use ark_ff::PrimeField;
use oxrdf::{Literal, NamedNode, Term};
use sha2::{Digest, Sha256};
use sparq_canon::{canonicalize_nquads_bounded, CanonicalizationLimits};
use sparq_zk::{poseidon2::hash, sig};

pub const SUITE: &str = "schnorr-poseidon2-columns-v1";
/// Fixed schema for the complete licence projection, separate from the suite.
pub const SCHEMA: u64 = u64::from_be_bytes(*b"LICENCE1");
pub const LICENCE: &str = "https://licensing.example/vocab#DrivingLicence";
pub const DATE: &str = "https://schema.org/birthDate";
pub const CAPACITY: usize = 64;
pub const MESSAGE: u64 = u64::from_be_bytes(*b"EXACTMS1");
pub const COLUMN: u64 = u64::from_be_bytes(*b"EXACTBD1");
const INVALID: Error = Error("outside column credential profile");
const LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: CAPACITY,
    max_input_bytes: 65536,
    max_output_bytes: 65536,
    max_hndq_calls: 4000,
    max_permutation_steps: 20000,
};

/// Private holder material. The method, purpose and absent optional sections
/// have a single encoding under this suite.
#[derive(Clone)]
pub struct Credential {
    pub schema: u64,
    pub document: String,
    pub method: String,
    pub key: sig::PublicKey,
    pub salt: [u8; 32],
    pub signature: sig::Signature,
}

/// Signed projection in canonical triple order. The header covers the suite,
/// assertion configuration, graph, dictionary, residual partition and root.
#[derive(Clone)]
pub struct Opening {
    pub schema: u64,
    pub issuer: String,
    pub count: usize,
    pub header: [Fr; 2],
    pub dates: [u32; CAPACITY],
}

pub fn limbs(bytes: &[u8; 32]) -> [Fr; 2] {
    [
        Fr::from_be_bytes_mod_order(&bytes[..16]),
        Fr::from_be_bytes_mod_order(&bytes[16..]),
    ]
}

/// The signed header and the public statement use the same lossless digest.
pub fn schema_digest(credential_type: &str) -> [Fr; 2] {
    limbs(&type_hash(credential_type))
}

fn type_hash(credential_type: &str) -> [u8; 32] {
    let mut h = Sha256::new_with_prefix(b"EXACTTY1");
    h.update(SCHEMA.to_be_bytes());
    frame(&mut h, credential_type.as_bytes());
    h.finalize().into()
}

fn frame(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}

/// Identity part of the authorization tuple. Public key coordinates follow separately.
pub fn identity(issuer: &str, method: &str) -> Result<[Fr; 2], Error> {
    let mut h = Sha256::new_with_prefix(b"EXACTID1");
    for iri in [issuer, method] {
        NamedNode::new(iri).map_err(|_| INVALID)?;
        frame(&mut h, iri.as_bytes());
    }
    Ok(limbs(&h.finalize().into()))
}

pub fn date_code(l: &Literal) -> Result<u32, Error> {
    let b = l.value().as_bytes();
    if l.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#date"
        || b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
        || &b[..4] == b"0000"
        || comparison_key(l)[0] != key_class::DATE
    {
        return Err(INVALID);
    }
    Ok(b.iter()
        .filter(|c| c.is_ascii_digit())
        .fold(0, |v, c| v * 10 + u32::from(c - b'0')))
}

fn project(document: &str) -> Result<Opening, Error> {
    let rows = oxttl::NQuadsParser::new()
        .for_slice(document.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| INVALID)?;
    let mut roots = rows.iter().filter(|q| q.predicate.as_str()=="http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
        && matches!(&q.object,Term::NamedNode(n) if n.as_str()=="https://www.w3.org/2018/credentials#VerifiableCredential"));
    let root = &roots.next().ok_or(INVALID)?.subject;
    let licence = rows.iter().any(|q| {
        &q.subject == root
            && q.predicate.as_str() == "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
            && matches!(&q.object,Term::NamedNode(n) if n.as_str()==LICENCE)
    });
    if !licence || roots.next().is_some() || rows.len() > CAPACITY {
        return Err(INVALID);
    }
    let mut issuer = None;
    let mut subject = false;
    let mut dates = [0; CAPACITY];
    let mut residual = Sha256::new_with_prefix(b"EXACTRS1");
    let mut dictionary = std::collections::BTreeSet::new();
    for (i, q) in rows.iter().enumerate() {
        if !q.graph_name.is_default_graph()
            || matches!(&q.object, Term::Triple(_))
            || matches!(&q.object,Term::Literal(l) if l.direction().is_some())
        {
            return Err(INVALID);
        }
        dictionary.extend([
            q.subject.to_string(),
            q.predicate.to_string(),
            q.object.to_string(),
        ]);
        match q.predicate.as_str() {
            "https://w3id.org/sparq/vcq#verifiedIssuer" => return Err(INVALID),
            "https://www.w3.org/2018/credentials#issuer" => {
                let Term::NamedNode(n) = &q.object else {
                    return Err(INVALID);
                };
                if &q.subject != root || issuer.replace(n.as_str().to_string()).is_some() {
                    return Err(INVALID);
                }
            }
            "https://www.w3.org/2018/credentials#credentialSubject" if &q.subject == root => {
                if matches!(q.object, Term::Literal(_)) {
                    return Err(INVALID);
                }
                subject = true;
            }
            DATE => {
                let Term::Literal(l) = &q.object else {
                    return Err(INVALID);
                };
                dates[i] = date_code(l)?;
                continue;
            }
            _ => {}
        }
        residual.update([i as u8]);
        frame(&mut residual, q.to_string().as_bytes());
    }
    if !subject {
        return Err(INVALID);
    }
    let mut h = Sha256::new_with_prefix(b"EXACTHD1");
    frame(&mut h, SUITE.as_bytes());
    h.update(type_hash(LICENCE));
    frame(&mut h, b"assertionMethod/no-created/no-expires/no-checks");
    frame(&mut h, root.to_string().as_bytes());
    h.update(Sha256::digest(document));
    h.update(residual.finalize());
    for term in dictionary {
        frame(&mut h, term.as_bytes())
    }
    Ok(Opening {
        schema: SCHEMA,
        issuer: issuer.ok_or(INVALID)?,
        count: rows.len(),
        header: limbs(&h.finalize().into()),
        dates,
    })
}

impl Opening {
    pub fn message(&self, method: &str, key: sig::PublicKey, salt: &[u8; 32]) -> Result<Fr, Error> {
        let mut column = vec![Fr::from(COLUMN)];
        for block in self.dates.chunks(7) {
            column.push((0..7).fold(Fr::from(0), |v, i| {
                v * Fr::from(1u64 << 32) + Fr::from(block.get(i).copied().unwrap_or(0))
            }));
        }
        let [a, b] = identity(&self.issuer, method)?;
        let [s, t] = limbs(salt);
        let [d, e] = self.header;
        let [type_hi, type_lo] = schema_digest(LICENCE);
        Ok(hash(&[
            Fr::from(MESSAGE),
            Fr::from(self.schema),
            type_hi,
            type_lo,
            a,
            b,
            key.0.x,
            key.0.y,
            s,
            t,
            d,
            e,
            Fr::from(self.count as u64),
            hash(&column),
        ]))
    }
}

/// Supply an independent, uniformly random issuance salt for each credential.
pub fn issue(
    input: &str,
    method: &str,
    key: &sig::SecretKey,
    salt: [u8; 32],
) -> Result<Credential, Error> {
    let document = canonicalize_nquads_bounded(input, &LIMITS).map_err(|_| INVALID)?;
    let pk = key.public_key();
    if !pk.is_prime_order() {
        return Err(INVALID);
    }
    let message = project(&document)?.message(method, pk, &salt)?;
    Ok(Credential {
        schema: SCHEMA,
        document,
        method: method.into(),
        key: pk,
        salt,
        signature: sig::columns::sign(key, &message),
    })
}

pub fn open(c: &Credential) -> Result<Opening, Error> {
    if c.schema != SCHEMA
        || !c.key.is_prime_order()
        || canonicalize_nquads_bounded(&c.document, &LIMITS).map_err(|_| INVALID)? != c.document
    {
        return Err(INVALID);
    }
    let o = project(&c.document)?;
    let m = o.message(&c.method, c.key, &c.salt)?;
    if !sig::columns::verify(&c.key, &m, &c.signature) {
        return Err(INVALID);
    }
    Ok(o)
}
