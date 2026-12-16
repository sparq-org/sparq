use crate::plan::Program;
use crate::{Digest, Error, Result};
use oxrdf::NamedNode;
use sha2::{Digest as _, Sha256};
use spargebra::{
    algebra::{Expression as E, GraphPattern as G},
    term::{NamedNodePattern as N, TermPattern as T, Variable},
    Query, SparqlParser,
};
use sparq_merkle_suite::{columns, metadata::multikey};
use sparq_zk::sig::PublicKey;
use std::sync::Arc;

pub const MAX_KEYS: usize = 16;
pub const MAX_SLOTS: usize = 4;
pub const ISSUERS: &str = "https://w3id.org/sparq/vcq#verifiedIssuers";
pub const VERIFIED: &str = "https://w3id.org/sparq/vcq#verifiedIssuer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuerKey {
    Hidden(PublicKey),
    Linkable(columns::link::Key),
}

impl From<PublicKey> for IssuerKey {
    fn from(key: PublicKey) -> Self {
        Self::Hidden(key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issuer {
    pub schema: u64,
    pub iri: String,
    pub method: String,
    pub key: IssuerKey,
}

/// Canonical UTF-8 JSON array of `[suite, issuer, method, Multikey]` tuples.
/// Content is preloaded locally and carried verbatim in a presentation.
#[derive(Clone, Debug)]
pub struct TrustList {
    pub url: String,
    pub digest: Digest,
    pub content: Vec<u8>,
}
impl TrustList {
    pub fn pin(url: String, issuers: &[Issuer]) -> Result<Self> {
        let mut rows = vec![];
        for k in issuers {
            let IssuerKey::Hidden(pk) = &k.key else {
                return Err(Error::Issuer);
            };
            rows.push([
                columns::SUITE.to_owned(),
                k.iri.clone(),
                k.method.clone(),
                multikey(pk).map_err(|_| Error::Issuer)?,
            ]);
        }
        let content = serde_json::to_vec(&rows).map_err(|_| Error::Encoding)?;
        let list = Self {
            url,
            digest: Sha256::digest(&content).into(),
            content,
        };
        if list.resolve()? != issuers {
            return Err(Error::Issuer);
        }
        Ok(list)
    }
    pub fn resolve(&self) -> Result<Vec<Issuer>> {
        columns::url_id(&self.url).map_err(|_| Error::Issuer)?;
        if self.content.len() > 65536 || Sha256::digest(&self.content).as_slice() != self.digest {
            return Err(Error::Issuer);
        }
        let rows: Vec<[String; 4]> =
            serde_json::from_slice(&self.content).map_err(|_| Error::Issuer)?;
        if serde_json::to_vec(&rows).map_err(|_| Error::Encoding)? != self.content {
            return Err(Error::Issuer);
        }
        let mut keys = vec![];
        for [suite, iri, method, pk] in rows {
            if suite != columns::SUITE {
                return Err(Error::Issuer);
            }
            let key = columns::parse_multikey(&pk).map_err(|_| Error::Issuer)?;
            keys.push(Issuer {
                schema: columns::SCHEMA,
                iri,
                method,
                key: key.into(),
            });
        }
        validate_keys(&keys)?;
        Ok(keys)
    }
}

fn validate_keys(keys: &[Issuer]) -> Result<()> {
    if !(1..=MAX_KEYS).contains(&keys.len()) {
        return Err(Error::Issuer);
    }
    for (i, k) in keys.iter().enumerate() {
        if k.schema != columns::SCHEMA
            || !match &k.key {
                IssuerKey::Hidden(pk) => pk.is_prime_order(),
                IssuerKey::Linkable(pk) => keys.len() == 1 && pk.valid(),
            }
            || keys[..i].iter().any(|x| x.method == k.method)
        {
            return Err(Error::Issuer);
        }
        columns::identity(&k.iri, &k.method).map_err(|_| Error::Issuer)?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct StatusPolicy {
    pub accepted: Vec<Digest>,
    pub allow_missing: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Checks {
    /// Unix milliseconds. Independent of the service's seconds-based replay window.
    pub validity_time: Option<i64>,
    pub earliest_created: Option<i64>,
    /// None disables binding. An empty vector binds every issuer.
    pub holder_binding: Option<Vec<String>>,
    pub status: Option<StatusPolicy>,
}
impl Checks {
    pub(crate) fn binds(&self, issuer: &str) -> bool {
        self.holder_binding
            .as_ref()
            .is_some_and(|v| v.is_empty() || v.iter().any(|s| s == issuer))
    }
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
    pub allowed_types: Vec<String>,
    pub issuers: Vec<Issuer>,
    pub trust_list: Option<TrustList>,
    pub checks: Checks,
    pub input_commitment: Option<Digest>,
    pub query: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    pub program: Option<Arc<Program>>,
    pub slots: u8,
    pub linkable: bool,
    pub holder: bool,
    pub status: bool,
}
impl Shape {
    pub fn message_domain(&self) -> u64 {
        if self.linkable {
            columns::link::MESSAGE
        } else {
            columns::MESSAGE
        }
    }
    pub fn statement_domain(&self) -> u64 {
        if self.linkable {
            u64::from_be_bytes(*b"LINKSTM1")
        } else {
            crate::statement::STATEMENT
        }
    }

    pub const BASE: Self = Self {
        slots: 1,
        linkable: false,
        program: None,
        holder: false,
        status: false,
    };
    pub fn check(self) -> Result<Self> {
        if (1..=MAX_SLOTS as u8).contains(&self.slots) {
            Ok(self)
        } else {
            Err(Error::Capacity)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub(crate) program: Option<Arc<Program>>,
    pub(crate) cutoff: u32,
    pub(crate) view: View,
}
#[derive(Clone, Debug)]
pub(crate) enum View {
    Default,
    Named,
    Empty,
    ByIssuer(Option<String>),
    Issuers(Option<String>),
}
impl Plan {
    pub(crate) fn accepts(&self, iri: &str) -> bool {
        match &self.view {
            View::Empty => false,
            View::ByIssuer(Some(i)) | View::Issuers(Some(i)) => iri == i,
            _ => true,
        }
    }
    pub(crate) fn issuer_only(&self) -> bool {
        matches!(self.view, View::Issuers(_))
    }

    pub fn lower(text: &str) -> Result<Self> {
        Self::bounded(text, 1, 64)
    }
    pub fn is_age_profile(&self) -> bool {
        self.program.is_none()
    }
    /// Preview admission at the requested credential and result bounds.
    pub fn bounded(text: &str, slots: u8, max: u32) -> Result<Self> {
        if !(1..=MAX_SLOTS as u8).contains(&slots) || max == 0 {
            return Err(Error::Capacity);
        }
        if let Ok(plan) = Self::age(text) {
            return Ok(plan);
        }
        Ok(Self {
            program: Some(Arc::new(Program::compile(text, slots, max)?)),
            cutoff: 10101,
            view: View::Default,
        })
    }
    pub(crate) fn age(text: &str) -> Result<Self> {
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
        let mut body = match &pattern {
            G::Project { inner, .. } => inner.as_ref(),
            other => other,
        };
        let mut filter = None;
        if let G::Filter { inner, expr } = body {
            filter = Some(expr);
            body = inner;
        }
        // An uncorrelated outer GRAPH only tests whether that named graph
        // exists. Every nonempty selection has the reserved graph, and no
        // credential graph has an IRI name. The inner GRAPH resets the view.
        let mut empty = false;
        while let G::Graph { name, inner } = body {
            if !matches!(inner.as_ref(), G::Graph { .. }) {
                break;
            }
            match name {
                N::NamedNode(n) => empty |= n.as_str() != ISSUERS,
                N::Variable(v) => {
                    let mut shared = false;
                    inner.on_in_scope_variable(|w| shared |= v == w);
                    if shared {
                        return Err(Refuse);
                    }
                }
            }
            body = inner;
        }
        if let Some((_, issuer, _)) = issuer_pattern(body, true) {
            if filter.is_some() {
                return Err(Refuse);
            }
            return Ok(Self {
                program: None,
                cutoff: 10101,
                view: if empty {
                    View::Empty
                } else {
                    View::Issuers(issuer)
                },
            });
        }
        let mut join = None;
        if let G::Join { left, right } = body {
            if let Some(p) = issuer_pattern(left, false) {
                join = Some(p);
                body = right;
            } else {
                join = Some(issuer_pattern(right, false).ok_or(Refuse)?);
                body = left;
            }
        }
        let mut graph = None;
        if let G::Graph { name, inner } = body {
            graph = Some(name);
            body = inner;
        }
        if let G::Filter { inner, expr } = body {
            if filter.replace(expr).is_some() {
                return Err(Refuse);
            }
            body = inner;
        }
        let Some(E::LessOrEqual(lhs, rhs)) = filter else {
            return Err(Refuse);
        };
        let G::Bgp { patterns } = body else {
            return Err(Refuse);
        };
        let [p] = patterns.as_slice() else {
            return Err(Refuse);
        };
        let (T::Variable(s), N::NamedNode(pred), T::Variable(o), E::Variable(v), E::Literal(l)) = (
            &p.subject,
            &p.predicate,
            &p.object,
            lhs.as_ref(),
            rhs.as_ref(),
        ) else {
            return Err(Refuse);
        };
        if s == o || o != v || pred.as_str() != columns::DATE {
            return Err(Refuse);
        }
        let view = match (graph, join) {
            (None, None) => View::Default,
            (Some(N::NamedNode(_)), None) => View::Empty,
            (Some(N::Variable(g)), j) if g != s && g != o => match j {
                None => View::Named,
                Some((link, issuer, obj)) if g == link && obj != Some(s) && obj != Some(o) => {
                    View::ByIssuer(issuer)
                }
                _ => return Err(Refuse),
            },
            _ => return Err(Refuse),
        };
        Ok(Self {
            program: None,
            cutoff: columns::date_code(l).map_err(|_| Refuse)?,
            view: if empty { View::Empty } else { view },
        })
    }
}

fn issuer_pattern(
    body: &G,
    allow_variable: bool,
) -> Option<(&Variable, Option<String>, Option<&Variable>)> {
    let G::Graph { name, inner } = body else {
        return None;
    };
    let G::Bgp { patterns } = inner.as_ref() else {
        return None;
    };
    let [p] = patterns.as_slice() else {
        return None;
    };
    let (T::Variable(g), N::NamedNode(pred)) = (&p.subject, &p.predicate) else {
        return None;
    };
    if pred.as_str() != VERIFIED {
        return None;
    }
    let (iri, obj) = match &p.object {
        T::NamedNode(i) => (Some(i.as_str().into()), None),
        T::Variable(v) if v != g => (None, Some(v)),
        _ => return None,
    };
    match name {
        N::NamedNode(n) if n.as_str() == ISSUERS => (),
        N::Variable(v) if allow_variable && v != g && Some(v) != obj => (),
        _ => return None,
    }
    Some((g, iri, obj))
}

impl Request {
    /// A single native issuer explicitly selects the revealed-signature method.
    pub fn link_key(&self) -> Option<&columns::link::Key> {
        match &self.issuers.first()?.key {
            IssuerKey::Linkable(k) => Some(k),
            IssuerKey::Hidden(_) => None,
        }
    }
    pub fn method(&self) -> &'static str {
        if self.link_key().is_some() {
            crate::LINKABLE_METHOD
        } else {
            crate::METHOD
        }
    }
    pub fn suite(&self) -> &'static str {
        self.link_key()
            .map_or(columns::SUITE, columns::link::Key::suite)
    }
    pub(crate) fn mode(&self) -> &'static str {
        if self.link_key().is_some() {
            "revealed"
        } else {
            "hidden"
        }
    }
    pub(crate) fn proof_len(&self) -> usize {
        128 + self.link_key().map_or(0, |k| {
            (32 + k.signature_bytes()) * self.max_credentials as usize
        })
    }

    pub(crate) fn shape(&self) -> Result<Shape> {
        let plan = self.plan()?;
        self.shape_for(&plan).check()
    }
    pub(crate) fn shape_for(&self, plan: &Plan) -> Shape {
        Shape {
            program: plan.program.clone(),
            slots: self.max_credentials,
            linkable: self.link_key().is_some(),
            holder: self.checks.holder_binding.is_some(),
            status: self.checks.status.is_some(),
        }
    }
    pub fn admit(&self, key: Digest) -> Result<Plan> {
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
        if !(1..=MAX_SLOTS as u8).contains(&self.max_credentials) {
            return Err(Error::Capacity);
        }
        if self.min_credentials > self.max_credentials {
            return Err(Error::Capacity);
        }
        if self.allowed_types != [columns::LICENCE] {
            return Err(Error::Issuer);
        }
        validate_keys(&self.issuers)?;
        if let Some(list) = &self.trust_list {
            if list.resolve()? != self.issuers {
                return Err(Error::Issuer);
            }
        }
        if let Some(scope) = &self.checks.holder_binding {
            if scope.len() > MAX_KEYS || scope.iter().any(|s| NamedNode::new(s.as_str()).is_err()) {
                return Err(Error::UnsupportedChecks);
            }
        }
        if let Some(status) = &self.checks.status {
            if !(1..=MAX_KEYS).contains(&status.accepted.len()) {
                return Err(Error::UnsupportedChecks);
            }
            for (i, d) in status.accepted.iter().enumerate() {
                if status.accepted[..i].contains(d) || crate::status::field(d).is_none() {
                    return Err(Error::UnsupportedChecks);
                }
            }
        }
        if let Some(k) = self.input_commitment {
            let _ = crate::witness::decode::<ark_ed_on_bn254::EdwardsAffine>(&k)?;
        }
        self.plan()
    }
    fn plan(&self) -> Result<Plan> {
        // Signature testing identifies the key and the number of live slots.
        // Both must already be fixed by the request.
        if self
            .issuers
            .iter()
            .any(|i| matches!(i.key, IssuerKey::Linkable(_)))
            && (self.issuers.len() != 1
                || self.min_credentials != self.max_credentials
                || self.trust_list.is_some())
        {
            return Err(Error::InvalidRequest);
        }
        let plan = Plan::bounded(&self.query, self.max_credentials, self.max_results)?;
        if self.min_credentials == 0 && plan.program.as_ref().is_some_and(|p| p.requires_selection)
        {
            return Err(Error::InvalidRequest);
        }
        Ok(plan)
    }
}
