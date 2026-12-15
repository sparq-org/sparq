use crate::{Digest, Error, Result};
use spargebra::{
    algebra::{Expression as E, GraphPattern as G},
    term::{NamedNodePattern as N, TermPattern as T},
    Query, SparqlParser,
};
use sparq_merkle_suite::columns;
use sparq_zk::sig::PublicKey;

#[derive(Clone, Debug)]
pub struct Issuer {
    pub schema: u64,
    pub iri: String,
    pub method: String,
    pub key: PublicKey,
}

/// Inputs from a stored carrier. The digest must be recomputed by that carrier.
#[derive(Clone, Debug)]
pub struct Request {
    pub digest: Digest,
    pub domain: String,
    pub challenge: Digest,
    pub from: u64,
    pub until: u64,
    pub max_bytes: u32,
    pub max_results: u32,
    pub min_credentials: u8,
    pub max_credentials: u8,
    pub verification_key: Digest,
    /// This plan admits only the singleton driving licence allowlist.
    pub allowed_types: Vec<String>,
    pub issuers: Vec<Issuer>,
    pub checks: Vec<String>,
    pub query: String,
}

#[derive(Clone, Copy, Debug)]
pub enum Plan {
    /// Fused default-graph scan, inclusive date filter and ASK reduction.
    /// One position per canonical triple. No correlations or expression errors
    /// are possible in this issuance profile.
    AnyBirthDateThrough(u32),
}

impl Plan {
    pub fn lower(text: &str) -> Result<Self> {
        use Error::UnsupportedQuery as Refuse;
        if text.len() > 16384 {
            return Err(Refuse);
        }
        let Query::Ask {
            dataset: None,
            pattern,
            ..
        } = SparqlParser::new().parse_query(text).map_err(|_| Refuse)?
        else {
            return Err(Refuse);
        };
        let pattern = match pattern {
            G::Project { inner, .. } => *inner,
            other => other,
        };
        let G::Filter {
            expr: E::LessOrEqual(lhs, rhs),
            inner,
        } = pattern
        else {
            return Err(Refuse);
        };
        let G::Bgp { patterns } = *inner else {
            return Err(Refuse);
        };
        let [p] = patterns.as_slice() else {
            return Err(Refuse);
        };
        let (T::Variable(s), N::NamedNode(pred), T::Variable(o), E::Variable(v), E::Literal(l)) =
            (&p.subject, &p.predicate, &p.object, *lhs, *rhs)
        else {
            return Err(Refuse);
        };
        if s == o || o != &v || pred.as_str() != columns::DATE {
            return Err(Refuse);
        }
        Ok(Self::AnyBirthDateThrough(
            columns::date_code(&l).map_err(|_| Refuse)?,
        ))
    }
}

impl Request {
    pub fn admit(&self, key: Digest) -> Result<Plan> {
        if !self.checks.is_empty() {
            return Err(Error::UnsupportedChecks);
        }
        if self.verification_key != key {
            return Err(Error::Key);
        }
        if self.from >= self.until
            || self.domain.is_empty()
            || self.challenge == [0; 32]
            || self.max_results == 0
            || self.max_bytes == 0
        {
            return Err(Error::InvalidRequest);
        }
        if (self.min_credentials, self.max_credentials) != (1, 1) {
            return Err(Error::Capacity);
        }
        if self.allowed_types != [columns::LICENCE] || !(1..=2).contains(&self.issuers.len()) {
            return Err(Error::Issuer);
        }
        for (i, k) in self.issuers.iter().enumerate() {
            if k.schema != columns::SCHEMA
                || !k.key.is_prime_order()
                || self.issuers[..i].iter().any(|x| x.method == k.method)
            {
                return Err(Error::Issuer);
            }
            columns::identity(&k.iri, &k.method).map_err(|_| Error::Issuer)?;
        }
        Plan::lower(&self.query)
    }
}
