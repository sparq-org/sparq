//! Research-grade, externally unaudited indexed Poseidon2 member.
//! The issuer attests both orders over the same set and the unique VC issuer.
use crate::{key_class, poseidon as p, Error, Fr};
use oxrdf::{GraphName, Term};
use sha2::{Digest, Sha256};
use sparq_zk::{poseidon2, sig};

pub const NAME: &str = "schnorr-poseidon2-merkle-pos-2026";

/// Field identifier of this member, under the shared suite-identifier domain.
/// The Noir mirror is pinned as `INDEXED_SUITE_ID`.
pub fn suite_id() -> Fr {
    p::hash_bytes(p::SUITE_DOMAIN, NAME.as_bytes())
}

pub fn issue(
    document: &str,
    config: &str,
    key: &sig::SecretKey,
    salt: Fr,
) -> Result<p::Credential, Error> {
    p::issue_for(document, config, key, salt, NAME)
}

pub fn issue_deterministic(
    document: &str,
    config: &str,
    key: &sig::SecretKey,
    seed: &[u8; 32],
) -> Result<p::Credential, Error> {
    p::issue_deterministic_for(document, config, key, seed, NAME)
}

pub fn matches(config: &str) -> bool {
    crate::canonical_config(config, NAME).is_ok()
}

pub fn verify(credential: &p::Credential, key: &sig::PublicKey) -> bool {
    p::verify_for(credential, key, NAME)
}

pub fn signed_message(credential: &p::Credential, key: &sig::PublicKey) -> Result<Fr, Error> {
    message_for(
        &credential.document,
        &credential.proof_config,
        key,
        credential.salt,
        credential.count,
        credential.root,
    )
}

/// Proof metadata of this member. Where the proof configuration carries a
/// creation time, its object is an `xsd:dateTime` literal whose comparison key
/// under the current reading carries the zoned date-time class, and the key in
/// its cell is the one that reading gives. The admitted set is one on which the
/// current reading and the legacy reading that MRK-11 reserves for the two
/// older identifiers agree, as the admitted set of `Index::build` already is
/// for a quad.
pub fn metadata(config: &str, key: &sig::PublicKey) -> Result<crate::metadata::Metadata, Error> {
    let metadata = crate::metadata::from_configuration_with(config, key, false)?;
    if let Some(Term::Literal(created)) = &metadata.created {
        let dated = created.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#dateTime";
        if !dated
            || crate::keys::current_timezone_comparison_key(created)[0] != key_class::DATE_TIME
        {
            return Err(Error("indexed creation time"));
        }
    }
    Ok(metadata)
}

/// The message this member signs. One funnel for issuance and for
/// reconstruction, so both read the creation time the same way.
pub(crate) fn message_for(
    document: &str,
    config: &str,
    key: &sig::PublicKey,
    salt: Fr,
    count: u32,
    root: Fr,
) -> Result<Fr, Error> {
    let metadata = metadata(config, key)?;
    Ok(Index::build(document, salt)?.message(
        salt,
        count,
        root,
        &Sha256::digest(config.as_bytes()).into(),
        metadata.digest,
    ))
}

/// Private holder material. Positions refer to the POS order, offsets to the
/// canonical quad-hash order of the credential document.
pub struct Index {
    offsets: Vec<usize>,
    levels: Vec<Vec<Fr>>,
    issuer: Fr,
}

impl Index {
    pub fn build(document: &str, salt: Fr) -> Result<Self, Error> {
        let quads = oxttl::NQuadsParser::new()
            .for_slice(document.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error("quad parsing rejected"))?;
        let mut roots = quads.iter().filter(|q| q.predicate.as_str()=="http://www.w3.org/1999/02/22-rdf-syntax-ns#type" &&
            matches!(&q.object,Term::NamedNode(n) if n.as_str()=="https://www.w3.org/2018/credentials#VerifiableCredential"));
        let subject = &roots
            .next()
            .ok_or(Error("missing credential root"))?
            .subject;
        if roots.next().is_some() {
            return Err(Error("multiple credential roots"));
        }
        let mut issuers = quads.iter().filter(|q| {
            q.subject == *subject
                && q.predicate.as_str() == "https://www.w3.org/2018/credentials#issuer"
        });
        let issuer = match (issuers.next(), issuers.next()) {
            (Some(q), None) if matches!(q.object, Term::NamedNode(_)) => {
                p::resource_digest(&q.object)?
            }
            _ => return Err(Error("expected one issuer IRI")),
        };
        // The member signs a verifiable credential, whose root carries a
        // credential subject.
        if !quads.iter().any(|q| {
            q.subject == *subject
                && q.predicate.as_str()
                    == "https://www.w3.org/2018/credentials#credentialSubject"
        }) {
            return Err(Error("missing credential subject"));
        }
        let mut rows = Vec::new();
        for (offset, q) in quads.iter().enumerate() {
            if q.graph_name != GraphName::DefaultGraph
                || q.predicate.as_str() == "https://w3id.org/sparq/vcq#verifiedIssuer"
            {
                return Err(Error("indexed credential graph or predicate"));
            }
            let cells = p::quad_cells(q, 0)?;
            let [s, pred, o, g] = &cells;
            // Value intervals require a single complete class. Never move an
            // out-of-domain value to the other side of an interval. A value of
            // the unrepresentable class has no side at all, and a value of the
            // floating-point class sorts outside the exact classes while the
            // query language still compares it against them, so an interval
            // over an exact class could pass over it. Refuse both at issuance
            // rather than let an opening skip a row.
            if o.key_class == key_class::UNREPRESENTABLE || o.key_class == key_class::DOUBLE {
                return Err(Error("indexed comparison capacity"));
            }
            // The legacy timezone reading is reserved for the two older suite
            // identifiers, so this member admits an object literal only where
            // the current reading gives it the same key. On the admitted set
            // the two readings therefore agree, and the signed index order
            // never depends on the legacy one.
            if let oxrdf::Term::Literal(literal) = &q.object {
                if crate::keys::current_timezone_comparison_key(literal)
                    != crate::comparison_key(literal)
                {
                    return Err(Error("indexed timezone reading"));
                }
            }
            let order =
                [pred.identity, o.key, o.identity, s.identity, g.identity].map(p::field_bytes);
            rows.push((order, offset, p::hash_quad(cells.map(|c| c.enc))));
        }
        rows.sort_unstable_by_key(|r| r.0);
        if rows.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(Error("duplicate index key"));
        }
        let levels = p::tree(&rows.iter().map(|r| r.2).collect::<Vec<_>>(), salt);
        Ok(Self {
            offsets: rows.iter().map(|r| r.1).collect(),
            levels,
            issuer,
        })
    }
    pub fn offsets(&self) -> &[usize] {
        &self.offsets
    }
    pub fn root(&self) -> Fr {
        self.levels.last().unwrap()[0]
    }
    pub fn issuer_digest(&self) -> Fr {
        self.issuer
    }
    pub fn path(&self, mut position: usize) -> Option<Vec<Fr>> {
        if position >= self.offsets.len() {
            return None;
        }
        Some(
            self.levels[..self.levels.len() - 1]
                .iter()
                .map(|row| {
                    let sibling = row[position ^ 1];
                    position >>= 1;
                    sibling
                })
                .collect(),
        )
    }
    pub(crate) fn message(
        &self,
        salt: Fr,
        count: u32,
        root: Fr,
        config: &[u8; 32],
        metadata: Fr,
    ) -> Fr {
        let roots = poseidon2::hash(&[root, self.root(), self.issuer]);
        p::message_for_suite(
            suite_id(),
            salt,
            count,
            roots,
            config,
            metadata,
        )
    }
}
