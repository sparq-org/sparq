//! Access Control Policy (ACP) on the Solid surface.
//!
//! A resource's access control resource (ACR) is `<resource>.acr`. Its own `acp:accessControl` and
//! the `acp:memberAccessControl` of every ancestor container's ACR apply together, and a deny beats
//! any allow, so one decision needs the whole chain. This module loads that chain, and the ACRs it
//! names policies and matchers in, through the [`Store`] into a small in-memory dataset, and lets
//! `sparq-solid` ([`PodStore::materialize_acp`], [`PodStore::decide`]) decide over it.
//!
//! **One view serves a whole container.** What a member without an ACR of its own may do depends
//! only on the ACRs above it, so the view is built for a stand-in member of the nearest container
//! that has one and is reused for everything below. It is reused only while every document it was
//! built from, absent ones included, is the version the store reports now.
//!
//! **Nothing is granted on doubt.** A document that does not parse, that names a policy or matcher
//! outside the ACRs of this storage or in one that is missing, or that uses a matcher this engine
//! does not evaluate, grants nothing to anyone, and neither does anything below what it governs: a
//! deny it may have held is never lost. A store fault is neither: the request gets a 503.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use axum::http::{header, HeaderMap, HeaderValue};
use futures_util::future::try_join_all;
use oxrdf::{NamedNode, NamedOrBlankNode, Quad, Term, Triple};
use sparq_core::Graph;
use sparq_solid::{
    auth_allowance_refusal, default_auth_budget, AuthAllowance, Mode, PodStore, Session,
    ACP_DEPENDENCY_PREDICATES,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::mode::{AccessMode, ACL_SUFFIX};
use super::system::Caller;
use super::wac::{control_chain, AclCandidate, Decision, ReadDecision};
use super::wac_allow::EffectivePermissions;
use crate::error::ServerError;
use crate::ldp::content::{classify, parse_to_triples};
use crate::ldp::target::parse_target;
use crate::store::{Resource, ResourceMeta, Store};

/// The suffix of an access control resource.
pub const ACR_SUFFIX: &str = ".acr";

const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

/// What a response about an ACR says it is (ACP §7.2).
pub(crate) const LINK_TYPE_ACR: HeaderValue = HeaderValue::from_static(
    "<http://www.w3.org/ns/solid/acp#AccessControlResource>; rel=\"type\"",
);

/// The `Link`s by which `OPTIONS` of an ACR says which modes a policy may name, and which matcher
/// attributes this server evaluates (ACP §7.2).
pub(crate) fn add_support_links(headers: &mut HeaderMap) {
    for link in [
        "<http://www.w3.org/ns/auth/acl#Read>; rel=\"http://www.w3.org/ns/solid/acp#grant\"",
        "<http://www.w3.org/ns/auth/acl#Write>; rel=\"http://www.w3.org/ns/solid/acp#grant\"",
        "<http://www.w3.org/ns/auth/acl#Append>; rel=\"http://www.w3.org/ns/solid/acp#grant\"",
        "<http://www.w3.org/ns/auth/acl#Control>; rel=\"http://www.w3.org/ns/solid/acp#grant\"",
        "<http://www.w3.org/ns/solid/acp#agent>; rel=\"http://www.w3.org/ns/solid/acp#attribute\"",
        "<http://www.w3.org/ns/solid/acp#client>; rel=\"http://www.w3.org/ns/solid/acp#attribute\"",
        "<http://www.w3.org/ns/solid/acp#issuer>; rel=\"http://www.w3.org/ns/solid/acp#attribute\"",
    ] {
        headers.append(header::LINK, HeaderValue::from_static(link));
    }
}

/// How many ACRs outside the chain one decision reads. An ACR is written by the resource's owner,
/// so without a bound one document could cost a request any number of reads. Past it the document
/// grants nothing.
pub const MAX_REFERENCED_DOCUMENTS: usize = 16;

/// What one kept view may hold on average, in bytes of N-Quads: all of them together hold at most
/// this times their capacity. An ACR's writer chooses its size, so a bound on the number alone would
/// not bound the memory.
const BYTES_PER_VIEW: usize = 4096;

/// Whether `iri` names an access control document of either system.
pub(super) fn is_control_document(iri: &str) -> bool {
    iri.ends_with(ACR_SUFFIX) || iri.ends_with(ACL_SUFFIX)
}

/// The resource whose Control gates `target`: `target` itself, or what the access control document
/// `target` is about. A document about a document is about the resource underneath.
pub(super) fn protected_resource(target: &str) -> &str {
    let mut resource = target;
    while let Some(inner) = resource
        .strip_suffix(ACR_SUFFIX)
        .or_else(|| resource.strip_suffix(ACL_SUFFIX))
    {
        resource = inner;
    }
    resource
}

/// The ACRs that can govern `target`, nearest first.
pub(super) fn candidates(base_url: &str, target: &str) -> Vec<AclCandidate> {
    control_chain(base_url, protected_resource(target).to_string(), ACR_SUFFIX)
}

/// The stored version of a document, `None` when there is none.
type Version = Option<(String, String)>;

/// Documents, each with the version that was read.
type Versions = Vec<(String, Version)>;

fn version(meta: &ResourceMeta) -> (String, String) {
    (meta.etag.clone(), meta.blob_key.clone())
}

/// What a set of ACRs decides for one resource.
enum View {
    /// The documents cannot be evaluated: nobody is granted anything.
    Withheld,
    Decided {
        pod: Box<PodStore>,
        /// The engine keeps modes apart, but whoever may write may append, unless a policy denies
        /// them just that. When one denies Append to anyone this is the same dataset with every
        /// `acp:allow acl:Write` allowing Append too, and says to whom.
        writers_append: Option<Box<PodStore>>,
    },
}

struct Entry {
    documents: Versions,
    view: Arc<View>,
    bytes: usize,
    inserted_at: i64,
    last_access: u64,
}

#[derive(Default)]
struct Entries {
    by_subject: HashMap<String, Entry>,
    /// The sum over `by_subject`.
    bytes: usize,
    clock: u64,
}

impl Entries {
    fn remove(&mut self, subject: &str) {
        if let Some(entry) = self.by_subject.remove(subject) {
            self.bytes -= entry.bytes;
        }
    }
}

/// The evaluated ACRs kept for reuse, and the bound on evaluating new ones.
///
/// An entry is only ever a saving: it is used after the store has confirmed the version of every
/// document behind it, within the same lifetime as a parsed `.acl`
/// ([`AclCache`](crate::acl_cache::AclCache)). A capacity of 0 keeps nothing.
pub struct AcpViews {
    entries: Mutex<Entries>,
    capacity: usize,
    ttl_secs: i64,
    /// One permit per core: evaluating policies is CPU work, and whoever may write an ACR chooses
    /// how much of it a request does.
    builds: Arc<Semaphore>,
}

impl AcpViews {
    pub fn new(capacity: usize, ttl_secs: i64) -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            entries: Mutex::default(),
            capacity,
            ttl_secs: ttl_secs.max(1),
            builds: Arc::new(Semaphore::new(cores)),
        }
    }

    async fn permit(&self) -> Result<OwnedSemaphorePermit, ServerError> {
        let permit = self.builds.clone().acquire_owned().await;
        permit.map_err(|e| ServerError::AuthorizationUnavailable(e.to_string()))
    }

    /// The documents behind the entry for `subject`, and what they decide.
    fn get(&self, subject: &str) -> Option<(Versions, Arc<View>)> {
        let mut entries = self.entries.lock().ok()?;
        entries.clock += 1;
        let tick = entries.clock;
        let entry = entries.by_subject.get_mut(subject)?;
        if crate::clock::epoch_secs() >= entry.inserted_at.saturating_add(self.ttl_secs) {
            entries.remove(subject);
            return None;
        }
        entry.last_access = tick;
        Some((entry.documents.clone(), entry.view.clone()))
    }

    /// Keep `view`, which holds `bytes` of N-Quads, in place of the longest unused ones.
    fn insert(&self, subject: String, documents: Versions, bytes: usize, view: Arc<View>) {
        let most = self.capacity.saturating_mul(BYTES_PER_VIEW);
        if self.capacity == 0 || bytes > most {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        entries.remove(&subject);
        while entries.by_subject.len() >= self.capacity || entries.bytes > most - bytes {
            let oldest = entries.by_subject.iter().min_by_key(|(_, e)| e.last_access);
            let Some(oldest) = oldest.map(|(subject, _)| subject.clone()) else {
                break;
            };
            entries.remove(&oldest);
        }
        entries.clock += 1;
        entries.bytes += bytes;
        let entry = Entry {
            documents,
            view,
            bytes,
            inserted_at: crate::clock::epoch_secs(),
            last_access: entries.clock,
        };
        entries.by_subject.insert(subject, entry);
    }

    /// Drop every view built from `document`, after a write or delete of it. The version check
    /// already keeps such a view from being used.
    pub(crate) fn invalidate(&self, document: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            let Entries {
                by_subject, bytes, ..
            } = &mut *entries;
            by_subject.retain(|_, e| {
                let keep = e.documents.iter().all(|(iri, _)| iri != document);
                if !keep {
                    *bytes -= e.bytes;
                }
                keep
            });
        }
    }
}

/// A resource, or the stand-in for one, and what the ACRs in force decide for it.
struct Standing {
    subject: String,
    view: Arc<View>,
}

impl Standing {
    /// The modes `caller` holds, with the Append that Write includes.
    fn modes(&self, caller: &Caller<'_>) -> Result<BTreeSet<AccessMode>, ServerError> {
        let View::Decided {
            pod,
            writers_append,
        } = self.view.as_ref()
        else {
            return Ok(BTreeSet::new());
        };
        let session = Session {
            agent: caller.web_id,
            // A client or an issuer says nothing about a requester with no WebID.
            client: caller.web_id.and(caller.client),
            issuer: caller.web_id.and(caller.issuer),
            now: None,
        };
        let granted = |pod: &PodStore| {
            let decision = pod.decide(&session, &self.subject, Mode::Read);
            if decision.status.is_retryable() {
                return Err(ServerError::AuthorizationUnavailable(format!(
                    "undecided: {:?}",
                    decision.status
                )));
            }
            let modes = decision.granted_modes.iter().map(|mode| match mode {
                Mode::Read => AccessMode::Read,
                Mode::Write => AccessMode::Write,
                Mode::Append => AccessMode::Append,
                Mode::Control => AccessMode::Control,
            });
            Ok(modes.collect::<BTreeSet<_>>())
        };
        let mut modes = granted(pod)?;
        if modes.contains(&AccessMode::Write)
            && match writers_append {
                None => true,
                Some(pod) => granted(pod)?.contains(&AccessMode::Append),
            }
        {
            modes.insert(AccessMode::Append);
        }
        Ok(modes)
    }
}

/// A store fault while deciding is a 503, never an answer about access.
pub(crate) fn unavailable(error: ServerError) -> ServerError {
    match error {
        ServerError::Storage(detail) => ServerError::AuthorizationUnavailable(detail),
        other => other,
    }
}

/// Decides requests by the ACRs in a [`Store`].
pub(crate) struct AcpAuthorizer<'a, S: Store> {
    store: &'a S,
    base_url: &'a str,
    views: &'a AcpViews,
}

impl<'a, S: Store> AcpAuthorizer<'a, S> {
    pub(crate) fn new(store: &'a S, base_url: &'a str, views: &'a AcpViews) -> Self {
        Self {
            store,
            base_url,
            views,
        }
    }

    /// Whether `caller` holds `required`, by the `candidates` a read plan found (`rows`).
    pub(crate) async fn authorize(
        &self,
        required: AccessMode,
        caller: &Caller<'_>,
        candidates: &[AclCandidate],
        rows: &[(String, Option<String>)],
    ) -> Result<Decision, ServerError> {
        let user = match self.standing(candidates, rows).await? {
            Some(standing) => standing.modes(caller)?,
            None => BTreeSet::new(),
        };
        Ok(if user.contains(&required) {
            Decision::Allow(user)
        } else if caller.web_id.is_none() {
            Decision::Unauthenticated
        } else {
            Decision::Forbidden
        })
    }

    /// [`authorize`](Self::authorize) for a read, with both `WAC-Allow` audiences.
    pub(crate) async fn authorize_read(
        &self,
        required: AccessMode,
        caller: &Caller<'_>,
        candidates: &[AclCandidate],
        rows: &[(String, Option<String>)],
    ) -> Result<ReadDecision, ServerError> {
        if let Some(standing) = self.standing(candidates, rows).await? {
            let user = standing.modes(caller)?;
            if user.contains(&required) {
                let public = standing.modes(&Caller::default())?;
                return Ok(ReadDecision::Allow(EffectivePermissions { user, public }));
            }
        }
        Ok(if caller.web_id.is_none() {
            ReadDecision::Unauthenticated
        } else {
            ReadDecision::Forbidden
        })
    }

    /// What the ACRs in force decide for the resource `candidates` starts at, or `None` when no
    /// ACR governs it.
    async fn standing(
        &self,
        candidates: &[AclCandidate],
        rows: &[(String, Option<String>)],
    ) -> Result<Option<Standing>, ServerError> {
        if candidates.len() != rows.len()
            || candidates
                .iter()
                .zip(rows)
                .any(|(c, (iri, _))| c.acl != *iri)
        {
            return Err(ServerError::Storage("read-plan/candidate mismatch".into()));
        }
        let Some(resource) = candidates.first().map(|c| c.governed.as_str()) else {
            return Ok(None);
        };
        // A name the engine would not take as a resource holds no grant, whatever is above it.
        if NamedNode::new(resource).is_err()
            || default_auth_budget()
                .validate_resource_iri(resource)
                .is_err()
        {
            return Ok(None);
        }

        // The plan says which documents to look at; what counts is their version now.
        let found = candidates
            .iter()
            .zip(rows)
            .filter(|(_, (_, etag))| etag.is_some());
        let live = try_join_all(found.map(|(candidate, _)| async move {
            let meta = self.store.meta(&candidate.acl).await?;
            Ok::<_, ServerError>(meta.map(|meta| (candidate, version(&meta))))
        }))
        .await
        .map_err(unavailable)?;
        let chain: Vec<_> = live.into_iter().flatten().collect();
        let Some((nearest, _)) = chain.first() else {
            return Ok(None);
        };
        let subject = if nearest.governed == resource {
            resource.to_string()
        } else {
            // No request path carries a `?`, so no resource has this name.
            format!("{}?member", nearest.governed)
        };
        let chain: Versions = chain
            .iter()
            .map(|(candidate, version)| (candidate.acl.clone(), Some(version.clone())))
            .collect();

        if let Some(view) = self.current(&subject, &chain).await? {
            return Ok(Some(Standing { subject, view }));
        }
        let mut loaded = Loaded::default();
        for (iri, _) in &chain {
            let resource = match self.store.read(iri).await {
                // Deleted since: decide again from the start, on the chain without it.
                Err(ServerError::NotFound) => return Err(ServerError::ResourceChanged),
                other => other.map_err(unavailable)?,
            };
            loaded.add(iri, &resource);
        }
        self.load_references(&mut loaded).await?;
        let permit = self.views.permit().await?;
        // Another request may have built it while this one waited.
        if let Some(view) = self.current(&subject, &chain).await? {
            return Ok(Some(Standing { subject, view }));
        }
        let documents = loaded.versions.clone();
        let (view, bytes) = evaluate(loaded, &subject, permit).await?;
        let view = Arc::new(view);
        self.views
            .insert(subject.clone(), documents, bytes, view.clone());
        Ok(Some(Standing { subject, view }))
    }

    /// The kept view for `subject`, if every document it was built from is still the version the
    /// store has. `chain` holds the versions just read.
    async fn current(
        &self,
        subject: &str,
        chain: &[(String, Version)],
    ) -> Result<Option<Arc<View>>, ServerError> {
        let Some((documents, view)) = self.views.get(subject) else {
            return Ok(None);
        };
        let Some(references) = documents.strip_prefix(chain) else {
            return Ok(None);
        };
        let unchanged = try_join_all(references.iter().map(|(iri, version_then)| async move {
            let now = self.store.meta(iri).await?.as_ref().map(version);
            Ok::<_, ServerError>(now == *version_then)
        }))
        .await
        .map_err(unavailable)?;
        Ok(unchanged.into_iter().all(|same| same).then_some(view))
    }

    /// Load the ACRs that `loaded` uses access controls, policies or matchers of, and the ones
    /// those use in turn.
    async fn load_references(&self, loaded: &mut Loaded) -> Result<(), ServerError> {
        let mut read = 0;
        while let Some(reference) = loaded.unresolved() {
            // Reading more cannot turn a document that is already withheld into a grant.
            if loaded.withheld {
                return Ok(());
            }
            if read == MAX_REFERENCED_DOCUMENTS || !self.is_local_acr(&reference) {
                loaded.withheld = true;
                return Ok(());
            }
            read += 1;
            match self.store.read(&reference).await {
                Ok(resource) => loaded.add(&reference, &resource),
                Err(ServerError::NotFound) => {
                    loaded.versions.push((reference, None));
                    loaded.withheld = true;
                }
                Err(e) => return Err(unavailable(e)),
            }
        }
        Ok(())
    }

    /// Whether `iri` names an ACR of this storage: the only documents a policy is read from.
    fn is_local_acr(&self, iri: &str) -> bool {
        let base = self.base_url.trim_end_matches('/');
        iri.ends_with(ACR_SUFFIX)
            && iri
                .strip_prefix(base)
                .and_then(|path| parse_target(base, path).ok())
                .is_some_and(|target| target.iri == iri)
    }

    /// Refuse to store `body` as the ACR `iri` when this server could not evaluate it: everything
    /// it governs would lose every grant, the Control needed to repair it included.
    pub(crate) async fn check_document(
        &self,
        iri: &str,
        content_type: &str,
        body: &bytes::Bytes,
    ) -> Result<(), ServerError> {
        let refused = |why: &str| ServerError::UnusableAccessControl(why.to_string());
        let mut loaded = Loaded::default();
        loaded.add_parsed(iri, None, content_type, body);
        if loaded.withheld {
            return Err(refused("it is not RDF this server reads"));
        }
        self.load_references(&mut loaded).await?;
        if loaded.withheld || loaded.uses_unsupported_matcher() {
            return Err(refused(
                "it uses a matcher this server does not evaluate, or a node of a document that is \
                 not an access control resource of this storage",
            ));
        }
        let (_, own) = loaded.documents.remove(0);
        let own: String = own.iter().fold(String::new(), |mut text, triple| {
            let _ = writeln!(text, "{triple} .");
            text
        });
        let references = loaded.nquads();
        let document = iri.to_string();
        let permit = self.views.permit().await?;
        let outcome = build(permit, move || {
            let mut pod = PodStore::new(Graph::load_dataset(&references, "nquads")?);
            pod.materialize_acp()?;
            pod.put_acl_acp(&document, &own, "ntriples").map(drop)
        })
        .await?;
        match outcome {
            Ok(()) => Ok(()),
            Err(e) if is_transient(&e) => Err(ServerError::AuthorizationUnavailable(e)),
            Err(e) => Err(ServerError::UnusableAccessControl(e)),
        }
    }
}

/// Whether the engine stopped for lack of time, so that the same documents may do another time.
fn is_transient(error: &str) -> bool {
    auth_allowance_refusal(error) == Some(AuthAllowance::Deadline)
}

/// The documents one decision is made from.
#[derive(Default)]
struct Loaded {
    /// Every document looked at, in that order: the chain first, then the ones it uses.
    versions: Versions,
    documents: Vec<(String, Vec<Triple>)>,
    /// One of them cannot be evaluated.
    withheld: bool,
}

impl Loaded {
    fn add(&mut self, iri: &str, resource: &Resource) {
        self.add_parsed(
            iri,
            Some(version(&resource.meta)),
            &resource.meta.content_type,
            &resource.body,
        );
    }

    fn add_parsed(&mut self, iri: &str, version: Version, content_type: &str, body: &[u8]) {
        self.versions.push((iri.to_string(), version));
        let parsed = classify(Some(content_type)).and_then(|f| parse_to_triples(f, body, iri));
        match parsed {
            Ok(triples) => self.documents.push((iri.to_string(), triples)),
            Err(_) => self.withheld = true,
        }
    }

    /// The next document one of these uses a node of, and that has not been looked at.
    fn unresolved(&self) -> Option<String> {
        self.documents
            .iter()
            .flat_map(|(_, triples)| triples)
            .filter(|t| ACP_DEPENDENCY_PREDICATES.contains(&t.predicate.as_str()))
            .find_map(|t| match &t.object {
                Term::NamedNode(node) => {
                    let document = node.as_str().split('#').next().unwrap_or_default();
                    (!self.versions.iter().any(|(iri, _)| iri == document))
                        .then(|| document.to_string())
                }
                _ => None,
            })
    }

    /// Whether a matcher states anything beyond the attributes and values the engine evaluates.
    /// What such a statement would have decided is unknown: it may narrow an allow or carry a deny.
    fn uses_unsupported_matcher(&self) -> bool {
        let mut named: HashSet<Term> = HashSet::new();
        let mut blank: HashSet<(usize, Term)> = HashSet::new();
        for (index, (_, triples)) in self.documents.iter().enumerate() {
            for triple in triples {
                let predicate = triple.predicate.as_str().strip_prefix(ACP);
                if matches!(predicate, Some("allOf" | "anyOf" | "noneOf")) {
                    match &triple.object {
                        Term::NamedNode(_) => named.insert(triple.object.clone()),
                        // A label names a node within its own document only.
                        Term::BlankNode(_) => blank.insert((index, triple.object.clone())),
                        _ => return true,
                    };
                }
            }
        }
        self.documents
            .iter()
            .enumerate()
            .any(|(index, (_, triples))| {
                triples.iter().any(|triple| {
                    let is_matcher = match &triple.subject {
                        NamedOrBlankNode::NamedNode(n) => {
                            named.contains(&Term::NamedNode(n.clone()))
                        }
                        NamedOrBlankNode::BlankNode(b) => {
                            blank.contains(&(index, Term::BlankNode(b.clone())))
                        }
                    };
                    is_matcher && !is_supported_statement(triple.predicate.as_str(), &triple.object)
                })
            })
    }

    fn nquads(&self) -> String {
        let mut out = String::new();
        for (iri, triples) in &self.documents {
            let graph = NamedNode::new_unchecked(iri.as_str());
            for t in triples {
                let quad = Quad::new(
                    t.subject.clone(),
                    t.predicate.clone(),
                    t.object.clone(),
                    graph.clone(),
                );
                let _ = writeln!(out, "{quad} .");
            }
        }
        out
    }
}

/// Whether the engine evaluates what `predicate` `object` says about a matcher, or it says nothing
/// about who matches.
fn is_supported_statement(predicate: &str, object: &Term) -> bool {
    let value = match object {
        Term::NamedNode(node) => Some(node.as_str()),
        _ => None,
    };
    let special = value.and_then(|v| v.strip_prefix(ACP));
    if predicate == RDF_TYPE {
        return matches!(special, None | Some("Matcher"));
    }
    if predicate.strip_prefix(RDFS).is_some() {
        return true;
    }
    let Some(value) = value else {
        return false;
    };
    match predicate.strip_prefix(ACP) {
        Some("agent") => match special {
            Some(name) => matches!(
                name,
                "PublicAgent" | "AuthenticatedAgent" | "CreatorAgent" | "OwnerAgent"
            ),
            None => !value.starts_with(ACL),
        },
        Some("client") => matches!(special, None | Some("PublicClient")),
        // No requester brings a credential to this server, so `acp:vc` matches nobody.
        Some("issuer" | "vc") => special.is_none(),
        _ => false,
    }
}

/// Run `work` on the blocking pool. The permit goes with the work, which outlives a request that is
/// given up.
async fn build<T: Send + 'static>(
    permit: OwnedSemaphorePermit,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ServerError> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|e| ServerError::AuthorizationUnavailable(e.to_string()))
}

/// Evaluate `loaded` for `subject`, and say how many bytes of N-Quads the view holds. What the
/// documents themselves rule out is a view that grants nothing; running out of time is an error,
/// since the same documents may do another time.
async fn evaluate(
    mut loaded: Loaded,
    subject: &str,
    permit: OwnedSemaphorePermit,
) -> Result<(View, usize), ServerError> {
    if loaded.withheld || loaded.uses_unsupported_matcher() {
        return Ok((View::Withheld, 0));
    }
    let names_mode = |t: &Triple, predicate: &str, mode: AccessMode| {
        t.predicate.as_str().strip_prefix(ACP) == Some(predicate)
            && matches!(&t.object, Term::NamedNode(iri)
                if AccessMode::from_acl_iri(iri.as_str()) == Some(mode))
    };
    let mut triples = loaded.documents.iter().flat_map(|(_, triples)| triples);
    let denies_append = triples.any(|t| names_mode(t, "deny", AccessMode::Append));
    // The engine grants access to resources the dataset holds, so it has to hold this one.
    let holds = format!("<{subject}> <{RDF_TYPE}> <{RDFS}Resource> <{subject}> .\n");
    let dataset = loaded.nquads() + &holds;
    let writers_append = denies_append.then(|| {
        for (_, triples) in &mut loaded.documents {
            let writes = triples
                .iter()
                .filter(|t| names_mode(t, "allow", AccessMode::Write));
            let append: Vec<Triple> = writes
                .map(|t| {
                    let mode = NamedNode::new_unchecked(format!("{ACL}Append"));
                    Triple::new(t.subject.clone(), t.predicate.clone(), mode)
                })
                .collect();
            triples.extend(append);
        }
        loaded.nquads() + &holds
    });
    let bytes = dataset.len() + writers_append.as_ref().map_or(0, String::len);
    let built = build(permit, move || {
        let pod = |nquads: &str| {
            let mut pod = PodStore::new(Graph::load_dataset(nquads, "nquads")?);
            pod.materialize_acp()?;
            Ok::<_, String>(Box::new(pod))
        };
        Ok::<_, String>(View::Decided {
            pod: pod(&dataset)?,
            writers_append: writers_append.as_deref().map(pod).transpose()?,
        })
    })
    .await?;
    match built {
        Ok(view) => Ok((view, bytes)),
        Err(e) if is_transient(&e) => Err(ServerError::AuthorizationUnavailable(e)),
        Err(_) => Ok((View::Withheld, 0)),
    }
}

#[cfg(test)]
mod tests;
