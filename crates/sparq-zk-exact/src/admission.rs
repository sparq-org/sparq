use crate::plan::{ExactQuery, Program, ResourceReport};
use crate::{Condition, ConditionSet, Digest, Error, Result};
use sha2::{Digest as _, Sha256};
use spargebra::{
    algebra::{Expression as E, GraphPattern as G},
    term::{NamedNodePattern as N, TermPattern as T, Variable},
    Query,
};
use sparq_merkle_suite::{
    columns::{self, registry},
    metadata::multikey,
};
use sparq_zk::sig::PublicKey;
use std::sync::Arc;

pub const MAX_KEYS: usize = 16;
pub const MAX_SLOTS: usize = 4;

// Larger shapes are explicit, fixed-count revealed-signature requests only.
// Leave untyped plan previews and both hidden methods at their original cap.
pub(crate) const fn slot_limit(linkable: bool) -> usize {
    if linkable && cfg!(feature = "five-linkable-slots") {
        5
    } else {
        MAX_SLOTS
    }
}
pub const ISSUERS: &str = "https://w3id.org/sparq/vcq#verifiedIssuers";
pub const VERIFIED: &str = "https://w3id.org/sparq/vcq#verifiedIssuer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuerKey {
    Hidden(PublicKey),
    Linkable(columns::link::Key),
    /// Post-quantum hidden issuer: an ML-DSA-44 key and one root it signed.
    Registry {
        key: registry::Key,
        root: registry::Root,
    },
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
/// Registry rows add `[epoch, size, root, signature]`: decimal integers, then
/// the root and its signature in multibase, and `Multikey` is the raw key.
/// Content is preloaded locally and carried verbatim in a presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustList {
    pub url: String,
    pub digest: Digest,
    pub content: Vec<u8>,
}
impl TrustList {
    pub fn pin(url: String, issuers: &[Issuer]) -> Result<Self> {
        let mut rows = vec![];
        for k in issuers {
            let mut row = |suite: &str, pk: String, rest: Vec<String>| {
                let mut row = vec![suite.to_owned(), k.iri.clone(), k.method.clone(), pk];
                row.extend(rest);
                rows.push(row);
            };
            match &k.key {
                IssuerKey::Hidden(pk) => row(
                    columns::SUITE,
                    multikey(pk).map_err(|_| Error::Issuer)?,
                    vec![],
                ),
                IssuerKey::Linkable(_) => return Err(Error::Issuer),
                IssuerKey::Registry { key, root } => row(
                    registry::SUITE,
                    crate::service::mb(key.bytes()),
                    vec![
                        root.epoch.to_string(),
                        root.size.to_string(),
                        crate::service::mb(&crate::pq::encode_field(root.root)),
                        crate::service::mb(&root.signature),
                    ],
                ),
            }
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
        if self.content.len() > 1 << 17 || Sha256::digest(&self.content).as_slice() != self.digest {
            return Err(Error::Issuer);
        }
        let rows: Vec<Vec<String>> =
            serde_json::from_slice(&self.content).map_err(|_| Error::Issuer)?;
        if serde_json::to_vec(&rows).map_err(|_| Error::Encoding)? != self.content {
            return Err(Error::Issuer);
        }
        let mut keys = vec![];
        for row in rows {
            let (iri, method, key) = match row.as_slice() {
                [suite, iri, method, pk] if suite == columns::SUITE => {
                    // Only registry rows need the larger bound.
                    if self.content.len() > 65536 {
                        return Err(Error::Issuer);
                    }
                    let key = columns::parse_multikey(pk).map_err(|_| Error::Issuer)?;
                    (iri, method, key.into())
                }
                [suite, iri, method, pk, epoch, size, root, signature]
                    if suite == registry::SUITE =>
                {
                    (
                        iri,
                        method,
                        registry_row(method, pk, epoch, size, root, signature)?,
                    )
                }
                _ => return Err(Error::Issuer),
            };
            keys.push(Issuer {
                schema: columns::SCHEMA,
                iri: iri.clone(),
                method: method.clone(),
                key,
            });
        }
        validate_keys(&keys)?;
        Ok(keys)
    }
}

// `validate_keys` checks the signature, method, schema and size.
fn registry_row(
    method: &str,
    pk: &str,
    epoch: &str,
    size: &str,
    root: &str,
    signature: &str,
) -> Result<IssuerKey> {
    fn decimal<T: std::str::FromStr + ToString>(s: &str) -> Result<T> {
        let n = s.parse::<T>().map_err(|_| Error::Issuer)?;
        if n.to_string() != s {
            return Err(Error::Issuer);
        }
        Ok(n)
    }
    let bytes = |s: &str| crate::service::multibase(s).map_err(|_| Error::Issuer);
    Ok(IssuerKey::Registry {
        key: registry::Key(bytes(pk)?.try_into().map_err(|_| Error::Issuer)?),
        root: registry::Root {
            method: method.into(),
            schema: columns::SCHEMA,
            epoch: decimal(epoch)?,
            size: decimal(size)?,
            root: bytes(root)?
                .try_into()
                .map_err(|_| Error::Issuer)
                .and_then(|b| crate::pq::decode_field(&b).map_err(|_| Error::Issuer))?,
            signature: bytes(signature)?,
        },
    })
}

// Every issuer is a required object in the signed table. Setup planning
// also uses the issuer list to determine the holder binding scope.
fn check_issuer_width(keys: &[Issuer]) -> Result<()> {
    if keys.iter().any(|k| k.iri.len() > columns::WIDE_IRI_BYTES) {
        return Err(Error::Issuer);
    }
    Ok(())
}

fn validate_keys(keys: &[Issuer]) -> Result<()> {
    if !(1..=MAX_KEYS).contains(&keys.len()) {
        return Err(Error::Issuer);
    }
    check_issuer_width(keys)?;
    for (i, k) in keys.iter().enumerate() {
        if columns::capacity(k.schema).is_none()
            || k.schema != keys[0].schema
            || (k.schema != columns::SCHEMA && matches!(k.key, IssuerKey::Linkable(_)))
            || !match &k.key {
                IssuerKey::Hidden(pk) => pk.is_prime_order(),
                IssuerKey::Linkable(pk) => keys.len() == 1 && pk.valid(),
                IssuerKey::Registry { key, root } => {
                    root.method == k.method
                        && root.schema == k.schema
                        && (1..=columns::registry::CAPACITY as u32).contains(&root.size)
                        // Exact as a JSON number in the request.
                        && root.epoch < 1 << 53
                        && key.valid()
                        && key.verify_root(root)
                }
            }
            || matches!(k.key, IssuerKey::Registry { .. })
                != matches!(keys[0].key, IssuerKey::Registry { .. })
            || keys[..i].iter().any(|x| x.method == k.method)
        {
            return Err(Error::Issuer);
        }
        columns::identity(&k.iri, &k.method).map_err(|_| Error::Issuer)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPolicy {
    pub accepted: Vec<Digest>,
    pub allow_missing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    /// Exactly [Plan::conditions], in increasing wire-name order, without duplicates.
    pub conditions: Vec<Condition>,
    /// Unix milliseconds. Independent of the service's seconds-based replay window.
    pub validity_time: Option<i64>,
    pub earliest_created: Option<i64>,
    /// None disables binding. An empty vector binds every issuer.
    /// Any other entry must name an issuer in the request.
    pub holder_binding: Option<Vec<String>>,
    /// Prove the same signed holder key for all selected credentials and
    /// disclose a scoped pseudonym. Mutually exclusive with holder_binding.
    pub pseudonym: Option<crate::Pseudonym>,
    pub status: Option<StatusPolicy>,
    /// Require issuer-signed lists in place of independently pinned digests.
    pub signed_status: Option<crate::SignedStatus>,
}
impl Checks {
    pub(crate) fn binds(&self, issuer: &str) -> bool {
        self.holder_binding
            .as_ref()
            .is_some_and(|v| v.is_empty() || v.iter().any(|s| s == issuer))
    }
}

/// Inputs from a stored carrier. The digest must be recomputed by that carrier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub digest: Digest,
    pub domain: String,
    pub challenge: Digest,
    pub from: u64,
    pub until: u64,
    pub max_bytes: u32,
    /// Bounds the released answer. An overflow declines the whole presentation.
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
    pub schema: u64,
    pub subject: bool,
    pub linkable: bool,
    pub holder: bool,
    pub pseudonym: bool,
    // Full entry check. With signed status off, this is the original digest policy.
    pub status: bool,
    pub signed: bool,
    /// Registry issuers and the transparent hash-based proof system.
    pub pq: bool,
}
/// The circuit of a key that is already checked, and the size of its setup
/// without the query text.
type Registered<'a> = Option<(&'a Shape, usize)>;

impl Shape {
    fn setup_bytes(self, registered: Registered<'_>) -> Result<usize> {
        match registered {
            Some((shape, fixed)) if *shape == self => {
                Ok(fixed + self.program.as_ref().map_or(0, |p| p.source.len()))
            }
            _ if self.pq => crate::pq::circuit_bytes(self),
            _ => crate::artifacts::setup_bytes(self),
        }
    }
    pub fn message_domain(&self) -> u64 {
        if self.pq {
            columns::registry::MESSAGE
        } else if self.linkable {
            columns::link::MESSAGE
        } else {
            columns::MESSAGE
        }
    }
    pub fn statement_domain(&self) -> u64 {
        if self.pq {
            crate::pq::STATEMENT
        } else if self.linkable {
            u64::from_be_bytes(*b"LINKSTM1")
        } else {
            crate::statement::STATEMENT
        }
    }

    pub const BASE: Self = Self {
        slots: 1,
        schema: columns::SCHEMA,
        subject: false,
        linkable: false,
        program: None,
        holder: false,
        pseudonym: false,
        status: false,
        signed: false,
        pq: false,
    };
    pub fn check(self) -> Result<Self> {
        if (1..=slot_limit(self.linkable) as u8).contains(&self.slots)
            && !(self.pq && self.linkable)
            && columns::capacity(self.schema).is_some()
            && !(self.pseudonym && (self.holder || self.linkable))
            && !((self.signed || self.schema != columns::SCHEMA) && self.linkable)
            && self
                .program
                .as_ref()
                .is_none_or(|p| p.profile == self.schema)
            && (!self.subject
                || (self.program.is_none()
                    && (self.holder || self.pseudonym)
                    && (self.status || self.signed)
                    && self.slots == 1))
        {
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
    Subject,
    Empty,
    ByIssuer(Option<String>),
    Issuers(Option<String>),
}
impl Plan {
    /// Conditions required by this plan. Preview before requesting consent.
    pub fn conditions(&self) -> &[Condition] {
        self.program.as_ref().map_or(&[], |p| &p.conditions)
    }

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
        Self::with_schema(text, slots, max, columns::SCHEMA)
    }
    /// Preview the public bounds for a particular issuer profile.
    pub fn with_schema(text: &str, slots: u8, max: u32, schema: u64) -> Result<Self> {
        Self::compile(
            text,
            slots,
            max,
            schema,
            None,
            &mut ResourceReport::default(),
        )
    }
    /// Run the same public analysis as admission, retaining the first failure.
    pub fn explain(text: &str, slots: u8, max: u32, schema: u64) -> ResourceReport {
        let mut report = ResourceReport::default();
        let result = Self::compile(text, slots, max, schema, None, &mut report);
        report.finish(result)
    }
    fn compile(
        text: &str,
        slots: u8,
        max: u32,
        schema: u64,
        request: Option<(&Request, Registered<'_>)>,
        report: &mut ResourceReport,
    ) -> Result<Self> {
        report.profile(schema, slots)?;
        report.result_rows = 1;
        report.encoded_bytes = 27;
        let limit = slot_limit(request.is_some_and(|(r, _)| r.link_key().is_some()));
        report.check("credential slots", slots as usize, limit)?;
        if !(1..=limit as u8).contains(&slots) || max == 0 {
            return Err(Error::Capacity);
        }
        let parsed = ExactQuery::parse_for(text, schema)?;
        // Preview has no minimum. On an actual request reject any cut
        // before preparing a constant SELECT. Lowering can still impose
        // additional selection requirements on an unsliced request.
        if request.is_some_and(|(r, _)| r.min_credentials == 0) && parsed.sliced {
            return Err(Error::InvalidRequest);
        }
        if let Ok(plan) = Self::age_query(parsed.query()) {
            return Ok(plan);
        }
        let of = |program| Self {
            program: Some(Arc::new(program)),
            cutoff: 10101,
            view: View::Default,
        };
        let mut retry = report.clone();
        let ordinary = Program::compile_parsed(parsed, slots, max, schema, report).map(of);
        // Read few rows of page 0 only if every lowering that reads it whole
        // is refused, by its analysis or by the size of its setup.
        if matches!(&ordinary, Ok(Self { program: Some(p), .. }) if !p.reads_whole()) {
            return ordinary;
        }
        let Ok(few) = Program::compile_compact(text, slots, max, schema, &mut retry).map(of) else {
            return ordinary;
        };
        let shape = |plan: &Self| match request {
            Some((request, _)) => request.shape_for(plan),
            None => Shape {
                program: plan.program.clone(),
                slots,
                schema,
                ..Shape::BASE
            },
        };
        let registered = request.and_then(|(_, registered)| registered);
        let fits = |shape: Shape| {
            let bytes = shape.setup_bytes(registered);
            bytes.is_ok_and(|bytes| bytes <= crate::artifacts::MAX_ARTIFACT)
        };
        let compact = shape(&few);
        // No circuit is measured for a key that belongs to another one.
        if registered.is_none_or(|(key, _)| *key == compact)
            && compact.clone().check().is_ok()
            && !ordinary.as_ref().is_ok_and(|plan| fits(shape(plan)))
            && fits(compact)
        {
            *report = retry;
            return Ok(few);
        }
        ordinary
    }
    #[cfg(test)]
    pub(crate) fn age(text: &str) -> Result<Self> {
        Self::age_query(ExactQuery::parse(text)?.query())
    }
    fn age_query(query: &Query) -> Result<Self> {
        use Error::UnsupportedQuery as Refuse;
        let Query::Ask {
            dataset: None,
            pattern,
            ..
        } = query
        else {
            return Err(Refuse);
        };
        let mut body = match pattern {
            G::Project { inner, .. } => inner.as_ref(),
            other => other,
        };
        // Every issued credential contains a VC type, a licence type and
        // an issuer triple. The merged default graph is therefore nonempty
        // exactly when the issuer graph has a row. Repeated variables are
        // equality tests and do not qualify for this reduction.
        if let G::Bgp { patterns } = body {
            if let [p] = patterns.as_slice() {
                if let (T::Variable(s), N::Variable(pred), T::Variable(o)) =
                    (&p.subject, &p.predicate, &p.object)
                {
                    if s != pred && s != o && pred != o {
                        return Ok(Self {
                            program: None,
                            cutoff: 10101,
                            view: View::Issuers(None),
                        });
                    }
                }
            }
        }
        // A union of directed property exclusions can also witness
        // nonemptiness through any mandatory predicate left in the set.
        // A fixed endpoint or repeated variable would add a join condition.
        fn guaranteed(g: &G) -> bool {
            use spargebra::algebra::PropertyPathExpression as Path;
            fn mandatory(path: &Path) -> bool {
                match path {
                    Path::Alternative(l, r) => mandatory(l) && mandatory(r),
                    Path::Reverse(inner) => mandatory(inner),
                    Path::NegatedPropertySet(excluded) => [
                        oxrdf::vocab::rdf::TYPE.as_str(),
                        "https://www.w3.org/2018/credentials#issuer",
                        "https://www.w3.org/2018/credentials#credentialSubject",
                    ]
                    .iter()
                    .any(|name| !excluded.iter().any(|n| n.as_str() == *name)),
                    _ => false,
                }
            }
            matches!(g,G::Path{subject:T::Variable(s),path,object:T::Variable(o)} if s!=o && mandatory(path))
        }
        if guaranteed(body) {
            return Ok(Self {
                program: None,
                cutoff: 10101,
                view: View::Issuers(None),
            });
        }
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
        if graph.is_none() && join.is_none() && !empty {
            if let [vc, subject, birth] = patterns.as_slice() {
                if let (T::Variable(root), T::Variable(driver), T::Variable(dob), E::Literal(l)) =
                    (&vc.subject, &subject.object, &birth.object, rhs.as_ref())
                {
                    if root != driver
                        && driver != dob
                        && root != dob
                        && subject.subject == vc.subject
                        && birth.subject == subject.object
                        && matches!(lhs.as_ref(),E::Variable(v) if v==dob)
                        && matches!(&vc.predicate, N::NamedNode(n) if *n == oxrdf::vocab::rdf::TYPE)
                        && matches!(&vc.object,T::NamedNode(n) if n.as_str()=="https://www.w3.org/2018/credentials#VerifiableCredential")
                        && matches!(&subject.predicate,N::NamedNode(n) if n.as_str()=="https://www.w3.org/2018/credentials#credentialSubject")
                        && matches!(&birth.predicate,N::NamedNode(n) if n.as_str()==columns::DATE)
                    {
                        return Ok(Self {
                            program: None,
                            cutoff: columns::date_code(l).map_err(|_| Refuse)?,
                            view: View::Subject,
                        });
                    }
                }
            }
        }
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
    /// A single checked licence with one credential subject and one date on that subject.
    /// The issuer attests this association. Key possession can be delegated.
    pub fn subject_age(
        self,
        cutoff: &str,
        validity_time: i64,
        accepted: Vec<Digest>,
    ) -> Result<Self> {
        self.subject_checks(cutoff, validity_time, |checks| {
            checks.status = Some(StatusPolicy {
                accepted,
                allow_missing: false,
            });
        })
    }

    /// The same checked licence with issuer-signed status lists.
    pub fn subject_age_signed(
        self,
        cutoff: &str,
        validity_time: i64,
        lists: crate::SignedStatus,
    ) -> Result<Self> {
        self.subject_checks(cutoff, validity_time, |checks| {
            checks.signed_status = Some(lists);
        })
    }

    fn subject_checks(
        mut self,
        cutoff: &str,
        validity_time: i64,
        status: impl FnOnce(&mut Checks),
    ) -> Result<Self> {
        let literal = oxrdf::Literal::new_typed_literal(cutoff, oxrdf::vocab::xsd::DATE);
        columns::date_code(&literal).map_err(|_| Error::InvalidRequest)?;
        self.query=format!("PREFIX cred: <https://www.w3.org/2018/credentials#> PREFIX schema: <https://schema.org/> ASK {{ ?vc a cred:VerifiableCredential . ?vc cred:credentialSubject ?driver . ?driver schema:birthDate ?dob . FILTER(?dob <= {literal}) }}");
        self.min_credentials = 1;
        self.max_credentials = 1;
        self.max_results = 1;
        self.checks.validity_time = Some(validity_time);
        self.checks.status = None;
        self.checks.signed_status = None;
        status(&mut self.checks);
        if self.checks.pseudonym.is_none() {
            self.checks.holder_binding = Some(vec![]);
        }
        validate_keys(&self.issuers)?;
        self.shape()?;
        Ok(self)
    }
    pub(crate) fn schema(&self) -> u64 {
        self.issuers.first().map_or(columns::SCHEMA, |i| i.schema)
    }

    /// A single native issuer explicitly selects the revealed-signature method.
    pub fn link_key(&self) -> Option<&columns::link::Key> {
        match &self.issuers.first()?.key {
            IssuerKey::Linkable(k) => Some(k),
            IssuerKey::Hidden(_) | IssuerKey::Registry { .. } => None,
        }
    }
    /// Registry issuers select the post-quantum method.
    pub fn is_pq(&self) -> bool {
        self.issuers
            .first()
            .is_some_and(|i| matches!(i.key, IssuerKey::Registry { .. }))
    }
    pub fn method(&self) -> &'static str {
        if self.is_pq() {
            crate::pq::METHOD
        } else if self.link_key().is_some() {
            crate::LINKABLE_METHOD
        } else {
            crate::METHOD
        }
    }
    pub fn suite(&self) -> &'static str {
        if self.is_pq() {
            return columns::registry::SUITE;
        }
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
        if self.is_pq() {
            return crate::pq::PROOF_BOUND;
        }
        128 + self.link_key().map_or(0, |k| {
            (32 + k.signature_bytes()) * self.max_credentials as usize
        })
    }

    pub(crate) fn shape(&self) -> Result<Shape> {
        let plan = self.analyse(None, &mut ResourceReport::default())?;
        self.shape_for(&plan).check()
    }
    pub(crate) fn shape_for(&self, plan: &Plan) -> Shape {
        Shape {
            program: plan.program.clone(),
            slots: self.max_credentials,
            subject: matches!(plan.view, View::Subject),
            schema: self.schema(),
            linkable: self.link_key().is_some(),
            holder: self.checks.holder_binding.is_some(),
            pseudonym: self.checks.pseudonym.is_some(),
            status: self.checks.status.is_some()
                || self
                    .checks
                    .signed_status
                    .as_ref()
                    .is_some_and(crate::SignedStatus::requires_full_paths),
            signed: self.checks.signed_status.is_some(),
            pq: self.is_pq(),
        }
    }
    /// Analyse the entire request, including the carried presentation budget.
    pub fn explain(&self) -> ResourceReport {
        let mut report = ResourceReport::default();
        let result = self.validate(self.verification_key, None, &mut report);
        report.finish(result)
    }
    pub fn admit(&self, key: Digest) -> Result<Plan> {
        self.validate(key, None, &mut ResourceReport::default())
    }
    pub(crate) fn admit_for(&self, verifier: &crate::VerifierKey) -> Result<Plan> {
        self.validate(
            verifier.digest(),
            Some((&verifier.shape, verifier.fixed_setup_bytes)),
            &mut ResourceReport::default(),
        )
    }
    fn validate(
        &self,
        key: Digest,
        registered: Registered<'_>,
        report: &mut ResourceReport,
    ) -> Result<Plan> {
        self.check_fields(key)?;
        self.analyse(registered, report)
    }
    /// Check public policy and encoding constraints before acquiring a key.
    pub(crate) fn check_fields(&self, key: Digest) -> Result<()> {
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
        if !(1..=slot_limit(self.link_key().is_some()) as u8).contains(&self.max_credentials) {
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
        if let Some(policy) = &self.checks.pseudonym {
            policy.check(self)?;
        }
        if let Some(scope) = &self.checks.holder_binding {
            // A name outside the trust list would bind nothing.
            if scope.len() > MAX_KEYS
                || scope
                    .iter()
                    .any(|s| self.issuers.iter().all(|issuer| issuer.iri != *s))
            {
                return Err(Error::UnsupportedChecks);
            }
        }
        if let Some(policy) = &self.checks.signed_status {
            policy.check(self)?;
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
        if self.is_pq() {
            if let Some(k) = self.input_commitment {
                let _ = crate::pq::decode_field(&k)?;
            }
        } else if let Some(k) = self.input_commitment {
            let _ = crate::witness::decode::<ark_ed_on_bn254::EdwardsAffine>(&k)?;
        }
        Ok(())
    }
    // Generation checks the actual finalized constraint system before key
    // generation. It does not need a second blank synthesis for a preview.
    pub(crate) fn shape_for_generation(&self) -> Result<Shape> {
        check_issuer_width(&self.issuers)?;
        if let Some(policy) = &self.checks.signed_status {
            policy.check(self)?;
        }
        self.compile_plan(None, &mut ResourceReport::default())
            .map(|(_, shape)| shape)
    }
    /// [`Self::admit`] under the key that `derive` finds for the request's
    /// own shape. One compiled plan serves the key and the admission.
    pub(crate) fn admit_derived(
        &self,
        derive: impl FnOnce(&Shape) -> Result<Digest>,
    ) -> Result<Plan> {
        check_issuer_width(&self.issuers)?;
        let mut report = ResourceReport::default();
        let (plan, shape) = self.compile_plan(None, &mut report)?;
        self.check_fields(derive(&shape)?)?;
        self.check_size(plan, shape, None, &mut report)
    }
    fn analyse(&self, registered: Registered<'_>, report: &mut ResourceReport) -> Result<Plan> {
        let (plan, shape) = self.compile_plan(registered, report)?;
        self.check_size(plan, shape, registered, report)
    }
    fn check_size(
        &self,
        plan: Plan,
        shape: Shape,
        registered: Registered<'_>,
        report: &mut ResourceReport,
    ) -> Result<Plan> {
        // The registered dimensions are fixed by the validated artifact.
        // Source spelling can change independently of structural equality.
        if shape.pq {
            // No setup: both parties compile locally, within the same size
            // limit. A Groth16 verifier key never admits such a request.
            if registered.is_some() {
                return Err(Error::Plan);
            }
            let bytes = crate::pq::circuit_bytes(shape)?;
            report.check("circuit bytes", bytes, crate::artifacts::MAX_ARTIFACT)?;
            return Ok(plan);
        }
        if registered.is_some_and(|(key, _)| *key != shape) {
            return Err(Error::Plan);
        }
        report.setup_bytes = shape.setup_bytes(registered)?;
        report.check(
            "setup bytes",
            report.setup_bytes,
            crate::artifacts::MAX_ARTIFACT,
        )?;
        Ok(plan)
    }
    fn compile_plan(
        &self,
        registered: Registered<'_>,
        report: &mut ResourceReport,
    ) -> Result<(Plan, Shape)> {
        if let Some(policy) = &self.checks.pseudonym {
            policy.check(self)?;
        }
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
        let plan = Plan::compile(
            &self.query,
            self.max_credentials,
            self.max_results,
            self.schema(),
            Some((self, registered)),
            report,
        )?;
        if self.checks.conditions != plan.conditions() {
            return Err(Error::NeededConditions(ConditionSet::new(
                plan.conditions(),
            )));
        }
        if matches!(plan.view, View::Subject)
            && (self.min_credentials != 1
                || self.max_credentials != 1
                || self.checks.validity_time.is_none()
                || (self.checks.signed_status.is_none()
                    && self.checks.status.as_ref().is_none_or(|s| s.allow_missing))
                || (self.checks.pseudonym.is_none()
                    && self.checks.holder_binding.as_deref() != Some(&[])))
        {
            return Err(Error::UnsupportedChecks);
        }
        if self.min_credentials == 0 && plan.program.as_ref().is_some_and(|p| p.requires_selection)
        {
            return Err(Error::InvalidRequest);
        }
        let envelope = crate::service::envelope_bytes(self);
        if let Some(p) = &plan.program {
            if p.names.is_some() || p.construct() {
                report.encoded_bytes += envelope - 27 + if p.construct() { 5 } else { 0 };
            } else {
                report.encoded_bytes = envelope;
            }
        } else {
            report.encoded_bytes = envelope;
        }
        report.check(
            "presentation bytes",
            report.encoded_bytes,
            (self.max_bytes as usize).min(crate::service::MAX_PRESENTATION),
        )?;
        let shape = self.shape_for(&plan).check()?;
        Ok((plan, shape))
    }
}

#[test]
fn mismatch_precedes_setup_sizing() {
    let r = crate::tests::request([1; 32]);
    let wrong = Shape {
        status: true,
        ..Shape::BASE
    };
    let mut report = ResourceReport::default();
    assert!(matches!(
        r.validate(r.verification_key, Some((&wrong, usize::MAX)), &mut report),
        Err(Error::Plan)
    ));
    assert!(report.encoded_bytes > 0);
    assert_eq!(report.setup_bytes, 0);
    let mut matched = ResourceReport::default();
    r.validate(
        r.verification_key,
        Some((&Shape::BASE, r.explain().setup_bytes)),
        &mut matched,
    )
    .unwrap();
    assert_eq!(matched.encoded_bytes, report.encoded_bytes);
    assert_eq!(matched.setup_bytes, r.explain().setup_bytes);
    assert!(matched.setup_bytes > 0);
}

// A key can't choose the lowering that names `few-rows` where the ordinary one
// is admitted, whatever list the request has.
#[test]
fn a_key_does_not_choose_the_lowering() {
    let mut r = crate::tests::bags::req("SELECT ?d { ?s <https://schema.org/birthDate> ?d }", 1);
    r.max_results = 8;
    let few = Program::compile_compact(&r.query, 1, 8, r.schema(), &mut Default::default());
    let few = Some(Arc::new(few.unwrap()));
    let shape = Shape {
        program: few,
        ..Shape::BASE
    };
    let mut admit = |conditions: &[Condition]| {
        r.checks.conditions = conditions.to_vec();
        let report = &mut ResourceReport::default();
        r.validate(r.verification_key, Some((&shape, 1)), report)
            .err()
    };
    assert_eq!(admit(&[]), Some(Error::Plan));
    let none = ConditionSet::default();
    let few = &[Condition::FewRows];
    assert_eq!(admit(few), Some(Error::NeededConditions(none)));
}
