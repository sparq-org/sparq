//! Request-time ODRL policies (issue #6743).
//!
//! The materializing bridge ([`crate::odrl_bridge`]) stores a frozen projection of one
//! decision, so it can only store a grant that nothing can end, deny every session on a
//! prohibited asset, and act only on assets someone materialized. Policies attached here
//! are instead evaluated for the **accessing session** on every access decision: its
//! agent is the party (and default recipient), its clock is the request time, and the
//! recorded asset and party memberships are the collection evidence.
//!
//! A mode is **granted** when some attached policy's [`decide`] permits it: [`Mode::Read`]
//! on `odrl:read`, [`Mode::Write`] on both `odrl:modify` and `odrl:delete` (in one
//! policy), [`Mode::Append`] on `odrl:append` or a `Write` grant. The change modes come
//! only from permissions that name those actions: a broader action such as `odrl:use`
//! grants `Read` only. The store applies a
//! grant only to an eligible target: a graph that exists now, that the last static
//! WAC/ACP materialization covered (so every deny that applies to it is in the view),
//! whose static decision is authoritative, and on which the auth view does not
//! explicitly deny the mode. So an ACP deny still wins, and a graph no access-control
//! document governs, or one created since, is never granted. `Write` and `Append` are
//! never granted on a container or on a referenced group document: a permission never
//! creates a resource, and never changes who holds a static grant.
//!
//! A mode is **removed** when some attached prohibition applies (True or Unknown) to a
//! request for any ODRL action that maps to it, after any grant:
//!
//! - `odrl:read`, `display`, `present`, `print` and `play` map to [`Mode::Read`];
//! - `append`, `modify`, `delete` and `write` map to both [`Mode::Append`] and
//!   [`Mode::Write`], since either mode can change the resource.
//!
//! Recorded party memberships are known to hold; an agent may also have others nobody
//! recorded. So when a policy names a party collection (one its document identifies as an
//! `odrl:PartyCollection`, one a membership was recorded in, or a group that ODRL defines,
//! such as `odrl:AllConnections`) a prohibition applies if it
//! applies under any membership the agent could have, and a permission grants only if it
//! permits under every one: a prohibition on a collection applies to every authenticated
//! agent, as the materializing bridge's denies do, one excluding a collection spares only
//! its recorded members, and a permission for a collection's members grants only those.
//!
//! [`Mode::Control`], access-control documents (`.acl`/`.acr`) and the reserved
//! `urn:sparq:` graphs are never touched, so an attached policy cannot lock an owner out
//! of their own rules. Policies whose `odrl:conflict` strategy `decide` cannot honour, and
//! policies with prohibitions naming more than four party collections, are refused at
//! attach time. A membership that would take an attached policy past four is refused too.
//!
//! With `pattern-scope`, a rule may instead target a pattern asset, part of one graph
//! (`crate::pattern_asset`). A prohibition on one hides its triples from every query and
//! leaves the session no whole-graph access: `Read`, `Write` and `Append` are all removed
//! from the graph, since a caller told it may read or write a resource could serve or
//! replace all of it. A prohibition of a change action on one removes `Write` and `Append`.
//! A permission on one covers its triples, on the graphs a whole-graph permission could
//! apply to, and grants no mode on the graph. Updates are authorized by the triple
//! (`PodStore::pattern_update`).
//!
//! Every [`crate::PodStore`] entry point that authorizes a session consults one gate:
//! the cached set behind `accessible`, the views, queries and `wac_allow`; point
//! `decide`, `decide_batch` and `decide_create`; and every update.

use crate::authindex::{Mode, Session};
use oxrdf::NamedNode;
#[cfg(feature = "pattern-scope")]
use sparq_policy::ConflictStrategy;
use sparq_policy::{
    conflict_admissibility, decide, matched_prohibition, names_party, Request, ValidatedPolicy,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
#[cfg(feature = "pattern-scope")]
use crate::{pattern_asset::PatternAssets, pattern_scope::ScopePattern};

const ODRL_NS: &str = "http://www.w3.org/ns/odrl/2/";
/// Reserved graph names (the auth view and its bookkeeping) are never ODRL targets.
const RESERVED_PREFIX: &str = "urn:sparq:";

const READ_ACTIONS: &[&str] = &["read", "display", "present", "print", "play"];
const CHANGE_ACTIONS: &[&str] = &["append", "modify", "delete", "write"];

/// The change actions a permission must name itself to grant `Write` or `Append`.
const CHANGE_GRANT_ACTIONS: &[&str] = &["modify", "delete", "append"];

/// `policy` with only the permissions whose action is one of [`CHANGE_GRANT_ACTIONS`]
/// (prohibitions and the rest kept), so `decide` over it permits a change action only
/// through a rule that names it. `None` (no change is granted) when it names none, or
/// when the narrowed policy does not validate.
fn named_change_policy(policy: &ValidatedPolicy) -> Option<ValidatedPolicy> {
    let mut p = policy.policy().clone();
    p.permissions.retain(|r| {
        CHANGE_GRANT_ACTIONS.iter().any(|a| r.action.0 == format!("{ODRL_NS}{a}"))
    });
    if p.permissions.is_empty() {
        return None;
    }
    p.validate().ok()
}

/// The most party collections a policy with prohibitions may name: every subset of them
/// is evaluated per request, so a larger policy is refused.
const MAX_PARTY_COLLECTIONS: usize = 4;

/// Whether a prohibition of `policy` applies to `req`. A membership `req` does not
/// evidence is unknown, so when the policy names party collections the prohibition applies
/// if it applies under any membership the agent could have (its evidenced ones and any
/// subset of `collections`). A policy with prohibitions has at most
/// [`MAX_PARTY_COLLECTIONS`] of them.
fn prohibited(
    policy: &ValidatedPolicy,
    collections: &[String],
    req: &Request,
    agent: Option<&str>,
) -> bool {
    if policy.prohibitions.is_empty() {
        return false;
    }
    if matched_prohibition(policy, req).is_some() {
        return true;
    }
    let Some(agent) = agent else { return false };
    (1u32..1 << collections.len()).any(|mask| {
        let member_of = collections
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, c)| (agent, c.as_str()));
        matched_prohibition(policy, &req.clone().with_party_memberships(member_of)).is_some()
    })
}

/// Whether `policy` permits `req` through [`decide`] whatever party memberships the
/// agent has. A membership `req` does not evidence is unknown, so when the policy names
/// party collections every membership the agent could have (its evidenced ones and each
/// subset of `collections`) must permit; a policy naming more than
/// [`MAX_PARTY_COLLECTIONS`] never grants.
fn permitted(
    policy: &ValidatedPolicy,
    collections: &[String],
    req: &Request,
    agent: Option<&str>,
) -> bool {
    if policy.permissions.is_empty() {
        return false;
    }
    if collections.len() > MAX_PARTY_COLLECTIONS {
        return false;
    }
    if !decide(policy, req).allow {
        return false;
    }
    let Some(agent) = agent else { return true };
    (1u32..1 << collections.len()).all(|mask| {
        let member_of = collections
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, c)| (agent, c.as_str()));
        decide(policy, &req.clone().with_party_memberships(member_of)).allow
    })
}

/// The ODRL policies a [`crate::PodStore`] evaluates per request, with the membership
/// evidence (`member odrl:partOf collection`) each request carries.
#[derive(Debug, Clone, Default)]
pub struct OdrlEnforcement {
    policies: Vec<Attached>,
    /// `asset -> collections`. A rule's target test only consults the edges of the
    /// request's own target, so a request carries exactly that asset's edges.
    pub(crate) asset_memberships: Memberships,
    /// The same for parties; a request carries the edges of its own agent.
    party_memberships: Memberships,
    /// Every collection a party membership was recorded in since the policies were last
    /// detached. Withdrawing a membership keeps its collection here: the agent is then not
    /// known to be a member, which is not evidence that it is none.
    party_collections: BTreeSet<String>,
    /// The pattern assets the policies' rules may target.
    #[cfg(feature = "pattern-scope")]
    assets: PatternAssets,
}

/// One attached policy.
#[derive(Debug, Clone)]
struct Attached {
    policy: Arc<ValidatedPolicy>,
    /// The policy with only the permissions that name a change action
    /// ([`CHANGE_GRANT_ACTIONS`]) itself: the one `Write` and `Append` are granted from, so
    /// a broader action such as `odrl:use` grants neither.
    change: Option<Arc<ValidatedPolicy>>,
    /// The party collections it names: the ones its document identifies, and the ones a
    /// membership was recorded in.
    collections: Vec<String>,
}

impl Attached {
    /// Whether `collection` is one the policy names and `collections` does not hold yet.
    fn gains(&self, collection: &str) -> bool {
        !self.collections.iter().any(|c| c == collection)
            && names_party(&self.policy, collection)
    }
}

/// Refuse a policy with prohibitions that names `collections` party collections when that is
/// more than [`MAX_PARTY_COLLECTIONS`].
fn check_collections(policy: &ValidatedPolicy, collections: usize) -> Result<(), String> {
    if policy.prohibitions.is_empty() || collections <= MAX_PARTY_COLLECTIONS {
        return Ok(());
    }
    Err(format!(
        "a policy with prohibitions may name at most {MAX_PARTY_COLLECTIONS} party \
         collections; <{}> would name {collections}",
        policy.iri.as_deref().unwrap_or_default()
    ))
}

/// `member -> collections`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Memberships(HashMap<String, Vec<String>>);

impl Memberships {
    fn of(&self, member: &str) -> &[String] {
        self.0.get(member).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn add(&mut self, member: String, collection: String) {
        let of = self.0.entry(member).or_default();
        if !of.contains(&collection) {
            of.push(collection);
        }
    }

    pub(crate) fn remove(&mut self, member: &str, collection: &str) {
        if let Some(of) = self.0.get_mut(member) {
            of.retain(|c| c != collection);
            if of.is_empty() {
                self.0.remove(member);
            }
        }
    }
}

impl OdrlEnforcement {
    /// Whether no policy is attached (the store then behaves exactly as without this
    /// layer).
    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    /// Attach `policy`. Refused when its declared `odrl:conflict` strategy is one
    /// `decide` cannot honour, or when it has prohibitions and names more than
    /// [`MAX_PARTY_COLLECTIONS`] party collections.
    pub(crate) fn attach(&mut self, policy: ValidatedPolicy) -> Result<(), String> {
        conflict_admissibility(&policy)?;
        let recorded = self.party_collections.iter().filter(|c| {
            !policy.party_collections.contains(*c) && names_party(&policy, c)
        });
        let collections: Vec<String> =
            policy.party_collections.iter().chain(recorded).cloned().collect();
        check_collections(&policy, collections.len())?;
        self.policies.push(Attached {
            change: named_change_policy(&policy).map(Arc::new),
            policy: Arc::new(policy),
            collections,
        });
        Ok(())
    }

    /// [`OdrlEnforcement::attach`] the policy the document `graph` states, with the pattern
    /// assets and collection memberships it states for the policy's targets. Refused, with
    /// nothing attached, when either is malformed.
    #[cfg(feature = "pattern-scope")]
    pub(crate) fn attach_graph(&mut self, graph: &sparq_core::Graph) -> Result<(), String> {
        let policy = sparq_policy::parse_policy(graph)?;
        let new = PatternAssets::parse(graph)?;
        // `odrl:invalid` voids a policy whose rules conflict, and conflicts are detected
        // between rules on one target: a permission on a graph and a prohibition on part of
        // it would pass undetected.
        if policy.conflict == Some(ConflictStrategy::Invalid)
            && !policy.permissions.is_empty()
            && !policy.prohibitions.is_empty()
            && new.sources().next().is_some()
        {
            return Err("odrl:conflict odrl:invalid is not supported in a policy with pattern \
                        assets and both permissions and prohibitions"
                .to_owned());
        }
        let members = sparq_policy::target_memberships(&policy, graph)?;
        let assets = self.assets.merged(new)?;
        self.attach(policy)?;
        self.assets = assets;
        for (asset, collection) in members {
            self.asset_memberships.add(asset, collection);
        }
        Ok(())
    }

    /// Record that `party` is a member of `collection`, which every attached policy naming
    /// `collection` then reads as a party collection. Refused, changing nothing, when that
    /// takes a policy with prohibitions past [`MAX_PARTY_COLLECTIONS`].
    pub(crate) fn add_party_membership(
        &mut self,
        party: String,
        collection: String,
    ) -> Result<(), String> {
        if !self.party_collections.contains(&collection) {
            for p in self.policies.iter().filter(|p| p.gains(&collection)) {
                check_collections(&p.policy, p.collections.len() + 1)?;
            }
            for p in self.policies.iter_mut().filter(|p| p.gains(&collection)) {
                p.collections.push(collection.clone());
            }
            self.party_collections.insert(collection.clone());
        }
        self.party_memberships.add(party, collection);
        Ok(())
    }

    pub(crate) fn remove_party_membership(&mut self, party: &str, collection: &str) {
        self.party_memberships.remove(party, collection);
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn request(&self, action: &str, target: &str, s: &Session) -> Request {
        let mut req = Request::new(format!("{ODRL_NS}{action}"))
            .on(target)
            .with_asset_memberships(
                self.asset_memberships.of(target).iter().map(|c| (target, c.as_str())),
            );
        if let Some(agent) = s.agent {
            req = req.by(agent).with_party_memberships(
                self.party_memberships.of(agent).iter().map(|c| (agent, c.as_str())),
            );
        }
        if let Some(now) = s.now {
            req = req.at(now);
        }
        req
    }

    /// Whether `target` is a graph attached policies may restrict: not a reserved
    /// `urn:sparq:` graph and not an access-control document.
    pub(crate) fn governs(target: &str) -> bool {
        !(target.starts_with(RESERVED_PREFIX)
            || target.ends_with(".acl")
            || target.ends_with(".acr"))
    }

    /// Whether an attached prohibition removes `mode` on `target` for `session`, by
    /// targeting `target` or a pattern asset that is part of it. The one gate every
    /// authorizing entry point of [`crate::PodStore`] goes through.
    pub(crate) fn denies(&self, s: &Session, mode: Mode, target: &str) -> bool {
        #[cfg(feature = "pattern-scope")]
        if !self.denied_patterns(s, mode, target).is_empty() {
            return true;
        }
        self.prohibits(s, mode, target)
    }

    /// Whether an attached prohibition on `target` as a whole removes `mode`.
    pub(crate) fn prohibits(&self, s: &Session, mode: Mode, target: &str) -> bool {
        let actions = match mode {
            Mode::Read => READ_ACTIONS,
            Mode::Append | Mode::Write => CHANGE_ACTIONS,
            Mode::Control => return false,
        };
        // Permission-only policies cannot remove a mode, so they cost nothing here.
        if !Self::governs(target) || self.policies.iter().all(|p| p.policy.prohibitions.is_empty()) {
            return false;
        }
        actions.iter().any(|a| {
            let req = self.request(a, target, s);
            self.policies.iter().any(|p| prohibited(&p.policy, &p.collections, &req, s.agent))
        })
    }

    /// Whether an attached permission grants `mode` on `target` to `session` by itself,
    /// through some attached policy's [`decide`]: [`Mode::Read`] when it permits
    /// `odrl:read`; [`Mode::Write`] when one policy permits both `odrl:modify` and
    /// `odrl:delete`; [`Mode::Append`] when it permits `odrl:append` (the store also
    /// grants `Append` wherever it grants `Write`). `Write` and `Append` come only from
    /// permissions that name `odrl:modify`, `odrl:delete` or `odrl:append` themselves: a
    /// broader action such as `odrl:use` grants `Read` only. [`Mode::Control`],
    /// access-control documents and reserved graphs are never granted, and neither is
    /// `Write` or `Append` on a container (a slash-terminated IRI), so a grant never
    /// extends to minting a child, or on a name whose last segment reads as a control
    /// document in any case or encoding. The caller still checks the target's eligibility
    /// and applies [`OdrlEnforcement::denies`].
    pub(crate) fn grants(&self, s: &Session, mode: Mode, target: &str) -> bool {
        if mode == Mode::Control || !Self::governs(target) || !self.may_grant(target) {
            return false;
        }
        // A permission on a pattern asset is for its triples, never for a graph of that name.
        #[cfg(feature = "pattern-scope")]
        if self.assets.contains(target) {
            return false;
        }
        Self::grantable(mode, target) && self.permits(s, mode, target)
    }

    /// Whether `target`'s name allows a permission to grant `mode` on it.
    fn grantable(mode: Mode, target: &str) -> bool {
        mode == Mode::Read
            || !(target.ends_with('/') || crate::is_control_document_name(target))
    }

    /// Whether some attached policy's [`decide`] permits the actions `mode` stands for (see
    /// [`OdrlEnforcement::grants`]) on `target`, a graph or a pattern asset.
    fn permits(&self, s: &Session, mode: Mode, target: &str) -> bool {
        // Whether `policy`, an attached one or its narrowed form, permits every action.
        let permits = |policy: &ValidatedPolicy, of: &Attached, actions: &[&str]| {
            actions.iter().all(|a| {
                permitted(policy, &of.collections, &self.request(a, target, s), s.agent)
            })
        };
        let changes = |actions: &[&str]| {
            self.policies.iter().any(|p| p.change.as_ref().is_some_and(|c| permits(c, p, actions)))
        };
        match mode {
            Mode::Read => self.policies.iter().any(|p| permits(&p.policy, p, &["read"])),
            Mode::Write => changes(&["modify", "delete"]),
            Mode::Append => changes(&["append"]),
            Mode::Control => false,
        }
    }

    /// Whether any attached policy has a permission (only then can [`grants`] hold).
    ///
    /// [`grants`]: OdrlEnforcement::grants
    pub(crate) fn has_permissions(&self) -> bool {
        self.policies.iter().any(|p| !p.policy.permissions.is_empty())
    }

    /// Whether some attached permission could match a request on `target`: one with no
    /// target, one targeting it, or one targeting a collection it is recorded as part of.
    /// A request carries only its own target's membership edges, so no other permission
    /// can match it. A cheap pre-filter for [`grants`].
    ///
    /// [`grants`]: OdrlEnforcement::grants
    pub(crate) fn may_grant(&self, target: &str) -> bool {
        let covers = |t: &str| {
            t == target || self.asset_memberships.of(target).iter().any(|c| c == t)
        };
        self.policies
            .iter()
            .flat_map(|p| p.policy.permissions.iter())
            .any(|r| r.target.as_deref().is_none_or(covers))
    }

    /// The graphs some attached pattern asset is part of.
    #[cfg(feature = "pattern-scope")]
    pub(crate) fn pattern_sources(&self) -> impl Iterator<Item = &str> {
        self.assets.sources()
    }

    /// The patterns of `source` that attached prohibitions keep from `session` in `mode`:
    /// those prohibited for a read action, and for `Write` and `Append` those prohibited
    /// for a change action too.
    #[cfg(feature = "pattern-scope")]
    pub(crate) fn denied_patterns(&self, s: &Session, mode: Mode, source: &str) -> Vec<ScopePattern> {
        let changes = match mode {
            Mode::Read => &[][..],
            Mode::Write | Mode::Append => CHANGE_ACTIONS,
            Mode::Control => return Vec::new(),
        };
        let prohibited = |asset: &str| {
            READ_ACTIONS.iter().chain(changes).any(|a| {
                let req = self.request(a, asset, s);
                self.policies.iter().any(|p| prohibited(&p.policy, &p.collections, &req, s.agent))
            })
        };
        self.patterns_where(source, prohibited)
    }

    /// The patterns of `source` that attached permissions grant `session` in `mode`, by the
    /// rules of [`OdrlEnforcement::grants`]. The caller checks that `source` is eligible.
    #[cfg(feature = "pattern-scope")]
    pub(crate) fn granted_patterns(&self, s: &Session, mode: Mode, source: &str) -> Vec<ScopePattern> {
        if !Self::grantable(mode, source) {
            return Vec::new();
        }
        self.patterns_where(source, |asset| self.permits(s, mode, asset))
    }

    #[cfg(feature = "pattern-scope")]
    fn patterns_where(&self, source: &str, holds: impl Fn(&str) -> bool) -> Vec<ScopePattern> {
        let assets = self.assets.of(source).iter().filter(|a| holds(&a.iri));
        assets.flat_map(|a| a.patterns.iter().cloned()).collect()
    }

    /// The static accessible set `base` minus the graphs [`OdrlEnforcement::denies`]
    /// removes. Order is preserved.
    pub(crate) fn filter(&self, s: &Session, mode: Mode, base: &[NamedNode]) -> Vec<NamedNode> {
        base.iter()
            .filter(|g| !self.denies(s, mode, g.as_str()))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request carries only its own target's membership edges, however many other
    /// assets have recorded memberships, and repeated edges are stored once.
    #[test]
    fn requests_carry_only_their_targets_memberships() {
        let mut odrl = OdrlEnforcement::default();
        for i in 0..1000 {
            odrl.asset_memberships.add(format!("https://pod.ex/other/{i}"), "urn:c:other".into());
        }
        for _ in 0..3 {
            odrl.asset_memberships.add("https://pod.ex/n1".into(), "urn:c:notes".into());
        }
        let s = Session { agent: None, client: None, issuer: None, now: None };
        let req = odrl.request("read", "https://pod.ex/n1", &s);
        assert!(req.asset_matches("urn:c:notes"));
        let shown = format!("{req:?}");
        assert!(!shown.contains("urn:c:other"), "{shown}");
        assert_eq!(shown.matches("urn:c:notes").count(), 1, "{shown}");
        let other = odrl.request("read", "https://pod.ex/other/7", &s);
        assert!(other.asset_matches("urn:c:other") && !other.asset_matches("urn:c:notes"));
    }
}
