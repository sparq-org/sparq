//! Pattern-scoped (sub-named-graph) result masking — the `pattern-scope` feature.
//!
//! Spike `sq-lrtc3.3` (epic `sq-lrtc3`): an ODRL target can denote a
//! **derived sub-graph asset** — the subset of a named graph visible under a set of
//! allow/deny triple patterns — instead of a whole graph. Design record:
//! `research/odrl-pattern-scoped-targets-2026-07.md`.
//!
//! # Architecture (masked-subgraph materialization)
//!
//! Masking happens by **materialization, not filtering**: a scoped graph is decoded,
//! filtered per its [`GraphScope`], and rebuilt as a physical [`Graph`] replica; the
//! engine then evaluates over a dataset in which masked triples are **physically
//! absent**. Soundness under `OPTIONAL` / `EXISTS` / `MINUS` / aggregates / `COUNT` /
//! `ASK` is therefore an identity with the oracle dataset (the source with the masked
//! triples deleted), not a per-construct audit obligation — no engine scan path, fast
//! path, or `estimate()` shortcut can observe a triple that is not there. The
//! graph-granular enforcement machinery (`DatasetView` allowlist, `wrap_read`
//! default-graph semantics) is reused unchanged.
//!
//! # Fail-closed semantics
//!
//! * A triple is visible iff it matches ≥ 1 `allow` pattern AND 0 `deny` patterns
//!   (**deny overrides allow**; an empty `allow` list grants nothing).
//! * [`masked_dataset`] is **explicit-decision**: a graph absent from the decision map
//!   is absent from the assembled dataset (absence = deny).
//! * [`PodStore::scoped_dataset`] is **refinement-only**: a scope entry can only
//!   shrink the session's graph-level accessible set, never widen it.
//! * A scoped graph whose mask evaluates empty is **omitted entirely** — a fully
//!   masked graph is indistinguishable from an absent one (`GRAPH <g> {}` unit-row
//!   semantics and `GRAPH ?g` enumeration reveal nothing).
//!
//! Matching is **term-identity** (the same syntactic identity the RDF dataset model
//! uses), not value equality: `"01"^^xsd:integer` does not match a pattern naming
//! `"1"^^xsd:integer`. Policies must name terms as they appear in the data.
//!
//! # Where scopes come from
//!
//! A caller can pass scopes to [`PodStore::scoped_dataset`], and with `odrl-bridge` an
//! attached policy can target a pattern asset ([`crate::pattern_asset`]). The second kind
//! is evaluated per request and applies to every query entry point on its own.
//!
//! # Cost
//!
//! Replicas and assembled datasets are cached (`scope_cache`): sessions with the same
//! scopes share them, and a write rebuilds only the replicas of the graphs it changed. A
//! write that rebuilds the authorization view (an access-control or group document)
//! rebuilds them all.
//! A [`ScopedDataset`] itself is a snapshot: it never sees a later write, so ask the store
//! for a new one after writing.

use crate::authindex::{Mode, Session};
use crate::scope_cache::{GenerationCache, SHARD_CAP};
#[cfg(feature = "odrl-bridge")]
use crate::update;
use crate::PodStore;
use oxrdf::{NamedNode, Term};
use rustc_hash::FxHashMap;
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_engine::{DatasetView, DefaultGraphMode, FxHashSet, QueryResult};
use std::collections::BTreeSet;
use std::sync::Arc;

/// One triple pattern of a scope: each component is a concrete [`Term`] or a wildcard
/// (`None`). No join variables — a `ScopePattern` is a per-triple predicate, so a
/// masked sub-graph is well-defined without any evaluation-order dependence.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ScopePattern {
    s: Option<Term>,
    p: Option<Term>,
    o: Option<Term>,
}

impl ScopePattern {
    /// A pattern matching triples whose components equal the given terms
    /// (`None` = wildcard, matches anything in that position).
    pub fn new(s: Option<Term>, p: Option<Term>, o: Option<Term>) -> Self {
        ScopePattern { s, p, o }
    }

    /// The all-wildcard pattern (matches every triple).
    pub fn any() -> Self {
        ScopePattern { s: None, p: None, o: None }
    }

    /// `true` iff every concrete component equals the triple's component
    /// (term identity — see the module docs).
    pub fn matches(&self, triple: &[Term; 3]) -> bool {
        fn hit(want: &Option<Term>, got: &Term) -> bool {
            want.as_ref().is_none_or(|t| t == got)
        }
        hit(&self.s, &triple[0]) && hit(&self.p, &triple[1]) && hit(&self.o, &triple[2])
    }

    /// The pattern matching exactly the triples both match, `None` when there are none.
    fn meet(&self, other: &ScopePattern) -> Option<ScopePattern> {
        fn both(a: &Option<Term>, b: &Option<Term>) -> Option<Option<Term>> {
            match (a, b) {
                (Some(a), Some(b)) if a != b => None,
                (a, b) => Some(a.clone().or_else(|| b.clone())),
            }
        }
        Some(ScopePattern {
            s: both(&self.s, &other.s)?,
            p: both(&self.p, &other.p)?,
            o: both(&self.o, &other.o)?,
        })
    }

    /// The pattern over `base`'s ids, `None` when it names a term `base` does not hold (it
    /// then matches nothing there). Equal terms have equal ids, so matching ids is
    /// [`ScopePattern::matches`].
    fn ids(&self, base: &Graph) -> Option<[Option<Id>; 3]> {
        let id = |t: &Option<Term>| match t {
            Some(t) => base.id_of(t).map(Some),
            None => Some(None),
        };
        Some([id(&self.s)?, id(&self.p)?, id(&self.o)?])
    }
}

/// The visibility scope applied to one source graph: a triple is visible iff it
/// matches at least one `allow` pattern and no `deny` pattern (deny overrides allow;
/// empty `allow` grants nothing — fail-closed).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct GraphScope {
    allow: Vec<ScopePattern>,
    deny: Vec<ScopePattern>,
}

impl GraphScope {
    /// A scope granting ONLY the given patterns (an ODRL *permission* targeting a
    /// pattern asset). An empty list grants nothing.
    pub fn allow_only(allow: Vec<ScopePattern>) -> Self {
        GraphScope { allow, deny: Vec::new() }
    }

    /// A scope granting the whole graph EXCEPT the given patterns (an ODRL
    /// *prohibition* carving a hole out of an otherwise-granted graph).
    pub fn deny_within(deny: Vec<ScopePattern>) -> Self {
        GraphScope { allow: vec![ScopePattern::any()], deny }
    }

    /// The scope of the triples both scopes leave visible.
    pub fn and(&self, other: &GraphScope) -> GraphScope {
        let allow = self.allow.iter().flat_map(|a| other.allow.iter().filter_map(|b| a.meet(b)));
        GraphScope {
            allow: allow.collect(),
            deny: self.deny.iter().chain(&other.deny).cloned().collect(),
        }
    }

    /// The same scope with its patterns deduplicated and in one order, so that scopes listing
    /// the same patterns are equal as cache keys.
    fn normalized(&self) -> GraphScope {
        fn canonical(patterns: &[ScopePattern]) -> Vec<ScopePattern> {
            if patterns.contains(&ScopePattern::any()) {
                return vec![ScopePattern::any()];
            }
            let mut out = patterns.to_vec();
            if out.len() > 1 {
                out.sort_by_cached_key(|p| format!("{p:?}"));
                out.dedup();
            }
            out
        }
        GraphScope { allow: canonical(&self.allow), deny: canonical(&self.deny) }
    }

    /// The visibility predicate: matches ≥ 1 allow AND 0 deny.
    pub fn visible(&self, triple: &[Term; 3]) -> bool {
        self.allow.iter().any(|a| a.matches(triple)) && !self.deny.iter().any(|d| d.matches(triple))
    }
}

/// Filter → rebuild: the sub-graph of `base` visible under `scope`, as a fresh [`Graph`]
/// (own dictionary + indexes). Triples failing [`GraphScope::visible`] are **physically
/// absent** from the result, and so are the terms only they used.
///
/// The result depends on the visible triples alone. Its ids follow the order of the terms,
/// not that of `base`, because rows without an `ORDER BY` come out in id order.
pub fn masked_graph(base: &Graph, scope: &GraphScope) -> Graph {
    let resolve = |ps: &[ScopePattern]| ps.iter().filter_map(|p| p.ids(base)).collect::<Vec<_>>();
    let (allow, deny) = (resolve(&scope.allow), resolve(&scope.deny));
    let matches = |ps: &[[Option<Id>; 3]], t: &[Id; 3]| {
        ps.iter().any(|p| p.iter().zip(t).all(|(want, got)| want.is_none_or(|w| w == *got)))
    };
    let visible: Vec<[Id; 3]> =
        base.iter_ids().filter(|t| matches(&allow, t) && !matches(&deny, t)).collect();
    let used: BTreeSet<Id> = visible.iter().flatten().copied().collect();
    let mut terms: Vec<(Id, Term)> =
        used.into_iter().map(|id| (id, base.dict().term(id))).collect();
    terms.sort_by_cached_key(|(_, term)| term.to_string());
    let mut dict = Dict::new();
    let ids: FxHashMap<Id, Id> =
        terms.iter().map(|(old, term)| (*old, dict.intern(term))).collect();
    Graph::from_parts(dict, visible.into_iter().map(|t| t.map(|id| ids[&id])).collect())
}

/// Assemble a dataset from **explicit, complete visibility decisions**: the result
/// holds, for each `(name, scope)` entry whose masked sub-graph is non-empty, that
/// masked replica under `name` — and nothing else. The default graph is empty (pod
/// data never lives in the default graph) and a graph absent from `decisions` is
/// absent from the result (absence = deny). Intended caller: a policy layer that has
/// already run deny-overrides across all rules and owns the final per-graph outcome.
pub fn masked_dataset(base: &Graph, decisions: &FxHashMap<Term, GraphScope>) -> Graph {
    let mut out = Graph::from_parts(Dict::new(), Vec::new());
    for (name, sub) in base.named() {
        if let Some(scope) = decisions.get(name) {
            let masked = masked_graph(sub, scope);
            if !masked.is_empty() {
                out.add_named(name.clone(), masked)
                    .expect("a fresh in-memory graph takes in-memory named graphs");
            }
        }
    }
    out
}

/// A pattern-scoped dataset: a snapshot to query many times. Produced by
/// [`PodStore::scoped_dataset`]; cheap to clone. See the module docs for the semantics.
#[derive(Clone)]
pub struct ScopedDataset {
    graph: Arc<Graph>,
    named: Arc<FxHashSet<Term>>,
}

impl ScopedDataset {
    /// The engine view over this replica: every contained named graph is visible,
    /// the default graph is empty — the same fail-closed shape as
    /// [`PodStore::view_for`]. Take it to drive any other engine entry point via
    /// `sparq_engine::with_view`.
    pub fn view(&self) -> DatasetView<'_> {
        DatasetView { base: &self.graph, named: Arc::clone(&self.named), default: DefaultGraphMode::Empty }
    }

    /// Execute the same prepared algebra as [`PodStore::query_as`] under the
    /// replica's view, where the masked triples are absent.
    ///
    /// # Errors
    /// Returns `Err` if parsing, rewriting, or evaluation fails, as in [`PodStore::query_as`].
    pub fn query(&self, sparql: &str) -> Result<QueryResult, String> {
        let prepared = crate::wrap_read(sparql)?;
        sparq_engine::with_view(&self.view(), || sparq_engine::query_prepared(&self.graph, &prepared))
    }

    /// [`ScopedDataset::query`], returning the SPARQL 1.1 JSON results serialization.
    ///
    /// # Errors
    /// Returns `Err` if parsing, rewriting, or evaluation fails, as in [`PodStore::query_as`].
    pub fn query_json(&self, sparql: &str) -> Result<String, String> {
        let prepared = crate::wrap_read(sparql)?;
        sparq_engine::with_view(&self.view(), || sparq_engine::query_json_prepared(&self.graph, &prepared))
    }

    /// ASK over the replica (same rewrite + view path as [`PodStore::ask_as`]).
    ///
    /// # Errors
    /// Returns `Err` if parsing, rewriting, or evaluation fails, as in [`PodStore::query_as`].
    pub fn ask(&self, sparql: &str) -> Result<bool, String> {
        let prepared = crate::wrap_read(sparql)?;
        sparq_engine::with_view(&self.view(), || sparq_engine::ask_prepared(&self.graph, &prepared))
    }
}

/// What an update may do to a graph that a pattern rule applies to.
#[cfg(feature = "odrl-bridge")]
struct WriteScope {
    insert: GraphScope,
    delete: GraphScope,
}

#[cfg(feature = "odrl-bridge")]
impl WriteScope {
    fn on(&self, mode: Mode) -> &GraphScope {
        if mode == Mode::Append { &self.insert } else { &self.delete }
    }
}

/// What an assembled dataset holds: the graphs it takes whole and the ones it masks.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Members {
    whole: Vec<NamedNode>,
    masked: Vec<(Term, GraphScope)>,
}

/// The replicas and datasets a [`PodStore`] has built (see `scope_cache`).
pub(crate) struct ScopeCaches {
    /// `None` is the graph unmasked: a snapshot with a shareable dictionary, so putting the
    /// graph into another dataset does not copy it.
    replicas: GenerationCache<(Term, Option<GraphScope>), Arc<Graph>>,
    datasets: GenerationCache<Members, ScopedDataset>,
}

impl Default for ScopeCaches {
    fn default() -> Self {
        ScopeCaches {
            replicas: GenerationCache::new(SHARD_CAP),
            datasets: GenerationCache::new(SHARD_CAP),
        }
    }
}

impl PodStore {
    /// The session's pattern-scoped dataset, as a snapshot: the graphs it may read, each
    /// **refined** by the entry `scopes` has for it. An accessible graph with an entry
    /// contributes its masked sub-graph (omitted entirely when fully masked), one without an
    /// entry contributes whole, and a non-accessible graph contributes nothing no matter
    /// what `scopes` says (restriction composes, never widens).
    ///
    /// The pattern rules of attached ODRL policies ([`crate::pattern_asset`]) apply first:
    /// with an empty `scopes` this is the dataset [`PodStore::query_as`] evaluates, for a
    /// caller that needs another engine entry point over it ([`ScopedDataset::view`]) or
    /// serves a partly visible graph.
    pub fn scoped_dataset(
        &self,
        s: &Session,
        mode: Mode,
        scopes: &FxHashMap<Term, GraphScope>,
    ) -> ScopedDataset {
        self.refine(s, mode, self.pattern_scopes(s, mode), scopes)
    }

    /// The dataset a query by `s` in `mode` evaluates over when an attached pattern rule
    /// leaves some graph partly visible to it; `None` when none does.
    pub(crate) fn pattern_dataset(&self, s: &Session, mode: Mode) -> Option<ScopedDataset> {
        let masked = self.pattern_scopes(s, mode);
        (!masked.is_empty()).then(|| self.refine(s, mode, masked, &FxHashMap::default()))
    }

    /// The graphs `s` may access in `mode`, those in `masked` under their scope, each
    /// refined by its entry in `scopes`.
    fn refine(
        &self,
        s: &Session,
        mode: Mode,
        mut masked: Vec<(Term, GraphScope)>,
        scopes: &FxHashMap<Term, GraphScope>,
    ) -> ScopedDataset {
        for (name, scope) in &mut masked {
            if let Some(refine) = scopes.get(name) {
                *scope = scope.and(refine);
            }
        }
        let mut whole = Vec::new();
        for g in self.accessible(s, mode).iter() {
            let name = Term::NamedNode(g.clone());
            if masked.iter().any(|(n, _)| *n == name) {
                continue;
            }
            match scopes.get(&name) {
                Some(scope) => masked.push((name, scope.clone())),
                None => whole.push(g.clone()),
            }
        }
        self.assemble(whole, masked)
    }

    /// The dataset of `whole` and `masked`, from the caches when they are current.
    fn assemble(&self, whole: Vec<NamedNode>, masked: Vec<(Term, GraphScope)>) -> ScopedDataset {
        let mut masked: Vec<_> = masked.into_iter().map(|(n, s)| (n, s.normalized())).collect();
        masked.sort_by_cached_key(|(n, _)| n.to_string());
        let members = Members { whole, masked };
        let weigh = |d: &ScopedDataset| d.graph.named().iter().map(|(_, g)| g.len().max(64)).sum();
        self.scope_caches.datasets.get_or_build(
            &members,
            self.graph.dataset_generation(),
            weigh,
            || {
                let whole = members.whole.iter().map(|g| (Term::NamedNode(g.clone()), None));
                let masked = members.masked.iter().cloned().map(|(n, s)| (n, Some(s)));
                let mut named: Vec<(usize, Term, Graph)> = whole
                    .chain(masked)
                    .filter_map(|(name, scope)| {
                        let at = self.graph.named_graph_index(&name)?;
                        let hides = scope.is_some();
                        let replica = self.replica(at, name.clone(), scope);
                        // A fully masked graph is omitted: absent, not empty.
                        (!hides || !replica.is_empty()).then(|| (at, name, replica.fork()))
                    })
                    .collect();
                // The store's order, so results enumerate as they do over the store.
                named.sort_unstable_by_key(|(at, ..)| *at);
                let names = named.iter().map(|(_, n, _)| n.clone()).collect();
                let mut graph = Graph::new();
                graph
                    .extend_named(named.into_iter().map(|(_, n, g)| (n, g)))
                    .expect("a fresh in-memory graph takes in-memory named graphs");
                ScopedDataset { graph: Arc::new(graph), named: Arc::new(names) }
            },
        )
    }

    /// The stored graph at `at` (called `name`) under `scope`, whole for `None`.
    fn replica(&self, at: usize, name: Term, scope: Option<GraphScope>) -> Arc<Graph> {
        let generation = self.graph.generation(&name);
        let key = (name, scope);
        self.scope_caches.replicas.get_or_build(
            &key,
            generation,
            |g| g.len(),
            || {
                let base = &self.graph.named()[at].1;
                // Forking a graph with a flat dictionary copies the dictionary; forking a
                // fork shares it.
                Arc::new(match &key.1 {
                    Some(scope) => masked_graph(base, scope).fork(),
                    None => base.fork(),
                })
            },
        )
    }

    /// The graphs attached pattern rules leave partly visible to `s` in `mode`.
    #[cfg(not(feature = "odrl-bridge"))]
    pub(crate) fn pattern_scopes(&self, _: &Session, _: Mode) -> Vec<(Term, GraphScope)> {
        Vec::new()
    }

    /// The graphs attached pattern rules leave partly visible to `s` in `mode`, each with
    /// what is visible: everything a whole-graph grant gives, or else the triples a pattern
    /// permission grants, minus every pattern some applicable prohibition targets.
    ///
    /// Whether a graph is listed depends on the policies and never on its triples, so what
    /// a mask hides cannot be read off the fact that there is one. `Write` and `Append` are
    /// absent from the result because an applicable pattern prohibition removes them from
    /// the graph altogether ([`crate::OdrlEnforcement`]).
    #[cfg(feature = "odrl-bridge")]
    pub(crate) fn pattern_scopes(&self, s: &Session, mode: Mode) -> Vec<(Term, GraphScope)> {
        let mut out = Vec::new();
        if matches!(mode, Mode::Write | Mode::Append) {
            return out;
        }
        for name in self.partial_sources() {
            let g = name.as_str();
            let deny = self.odrl.denied_patterns(s, Mode::Read, g);
            let allow = self.allowed_patterns(s, mode, &name);
            if !allow.is_empty() && (allow != [ScopePattern::any()] || !deny.is_empty()) {
                out.push((name.into(), GraphScope { allow, deny }));
            }
        }
        out
    }

    /// The stored graphs some attached pattern asset is part of.
    #[cfg(feature = "odrl-bridge")]
    fn partial_sources(&self) -> impl Iterator<Item = NamedNode> + '_ {
        let names = self.odrl.pattern_sources().map(NamedNode::new_unchecked);
        names.filter(|g| self.graph.named_graph_index(&Term::NamedNode(g.clone())).is_some())
    }

    /// What grants give `s` of `graph` in `mode`, before any pattern prohibition: everything
    /// for a whole-graph grant, or the patterns that permissions on assets of it cover.
    #[cfg(feature = "odrl-bridge")]
    fn allowed_patterns(&self, s: &Session, mode: Mode, graph: &NamedNode) -> Vec<ScopePattern> {
        let g = graph.as_str();
        if self.odrl.prohibits(s, mode, g) {
            return Vec::new();
        }
        if self.static_sets(s, mode).set.contains(&Term::NamedNode(graph.clone()))
            || (self.odrl_grants_present(s, mode, g) && self.resolved(s, mode, g))
        {
            return vec![ScopePattern::any()];
        }
        let eligible = mode != Mode::Control
            && self.odrl_eligible(mode, g)
            && !self.auth.denies(s, mode, g)
            && self.resolved(s, mode, g);
        if eligible { self.odrl.granted_patterns(s, mode, g) } else { Vec::new() }
    }

    /// What an update by `s` may change in each graph where an attached pattern rule about
    /// changes, or a prohibition of reading, applies to `s`.
    ///
    /// A triple may be inserted where `Write` or `Append` is granted and deleted where `Write`
    /// is, on the graph or on a pattern matching it, unless a pattern prohibition of changing
    /// *or reading* matches it. A triple hidden from the session is thus as untouchable as one
    /// it may not change, and is refused by its own terms: nothing depends on whether the
    /// store holds it.
    #[cfg(feature = "odrl-bridge")]
    fn write_scopes(&self, s: &Session) -> FxHashMap<Term, WriteScope> {
        let mut out = FxHashMap::default();
        for name in self.partial_sources() {
            let deny = self.odrl.denied_patterns(s, Mode::Write, name.as_str());
            let delete = self.allowed_patterns(s, Mode::Write, &name);
            let mut insert = self.allowed_patterns(s, Mode::Append, &name);
            insert.extend(delete.iter().cloned());
            let whole = |allow: &[ScopePattern]| allow.iter().all(|p| *p == ScopePattern::any());
            if !deny.is_empty() || !whole(&insert) || !whole(&delete) {
                let scope = |allow| GraphScope { allow, deny: deny.clone() };
                out.insert(name.into(), WriteScope { insert: scope(insert), delete: scope(delete) });
            }
        }
        out
    }

    /// Apply `upd` when a pattern rule bears on what `s` may read or change, authorizing each
    /// triple it changes. `Ok(false)`, with nothing applied, when no such rule applies, or for
    /// a request this does not cover (one that manages graphs, that has a `WHERE` and another
    /// operation, or that changes an access-control or group document); the caller's own path
    /// then decides, and refuses whatever involves a partly visible or changeable graph.
    ///
    /// The `WHERE` runs over the dataset the session's queries run over, so what it matches,
    /// and with it what the update does, is what the session can see. The changes go to the
    /// store itself, where the hidden triples stay as they are.
    #[cfg(feature = "odrl-bridge")]
    pub(crate) fn pattern_update(
        &mut self,
        s: &Session,
        sparql: &str,
        upd: &spargebra::Update,
        acp: bool,
        budget: &sparq_engine::QueryBudget,
    ) -> Result<bool, String> {
        let conditional = update::evaluates_patterns(upd);
        if !update::changes_data_only(upd) || (conditional && upd.operations.len() > 1) {
            return Ok(false);
        }
        let writes = self.write_scopes(s);
        let reads = self.pattern_scopes(s, Mode::Read);
        if writes.is_empty() && reads.is_empty() {
            return Ok(false);
        }
        let auth = Arc::clone(&self.auth);
        let gate = |mode: Mode, g: &str, granted: bool| {
            match writes.get(&Term::NamedNode(NamedNode::new_unchecked(g))) {
                Some(scope) => !scope.on(mode).allow.is_empty(),
                None => self.odrl_gate(s, mode, g, granted),
            }
        };
        let effects = if conditional {
            // A graph the masks leave nothing of is readable and empty.
            let mut readable = self.accessible_set(s, Mode::Read);
            Arc::make_mut(&mut readable).extend(reads.iter().map(|(name, _)| name.clone()));
            update::scope_reads(upd, &readable, false)?;
            update::check(&self.graph, &auth, s, upd, self.group_docs(), &gate)?;
            let store: &Graph = &self.graph;
            if reads.is_empty() {
                sparq_engine::where_update_effects(store, upd, Some(&readable), budget)?
            } else {
                let seen = self.refine(s, Mode::Read, reads, &FxHashMap::default());
                let named = Some(&seen.named);
                sparq_engine::where_update_effects_over(&seen.graph, store, upd, named, budget)?
            }
        } else {
            update::check(&self.graph, &auth, s, upd, self.group_docs(), &gate)?;
            sparq_engine::data_update_effects(sparql, budget)?
        };
        let Some(effects) = effects else { return Ok(false) };
        // What the session may not do to a graph as a whole is refused first, in the words used
        // for any graph, stored or not.
        if update::check_effects(&self.graph, &auth, s, &effects, self.group_docs(), &gate)? {
            return Ok(false);
        }
        for effect in &effects {
            let sparq_engine::UpdateEffect::Delta { slot: Some(name), inserts, deletes } = effect
            else {
                continue; // the default graph, refused above
            };
            let Some(scope) = writes.get(name) else { continue };
            if !inserts.iter().all(|t| scope.insert.visible(t))
                || !deletes.iter().all(|t| scope.delete.visible(t))
            {
                return Err(format!(
                    "update denied: the session may change only part of {name}, and the update \
                     changes a triple outside it"
                ));
            }
        }
        let staged = self.staged_provenance(&effects)?;
        let rebuild = self.provenance_rebuilds(&staged);
        self.commit_update(&effects, staged, acp, rebuild)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::NamedNode;

    fn iri(s: &str) -> Term {
        Term::NamedNode(NamedNode::new(s).unwrap())
    }

    fn triple(s: &str, p: &str, o: &str) -> [Term; 3] {
        [iri(s), iri(p), iri(o)]
    }

    const T: (&str, &str, &str) = ("http://ex/s", "http://ex/p", "http://ex/o");

    #[test]
    fn scope_pattern_new_matches_each_component_and_wildcards() {
        let t = triple(T.0, T.1, T.2);
        assert!(ScopePattern::new(Some(iri(T.0)), Some(iri(T.1)), Some(iri(T.2))).matches(&t));
        assert!(ScopePattern::new(None, Some(iri(T.1)), None).matches(&t));
        assert!(!ScopePattern::new(None, Some(iri("http://ex/other")), None).matches(&t));
        assert!(!ScopePattern::new(Some(iri("http://ex/other")), None, None).matches(&t));
        assert!(!ScopePattern::new(None, None, Some(iri("http://ex/other"))).matches(&t));
    }

    #[test]
    fn scope_pattern_any_matches_everything() {
        assert!(ScopePattern::any().matches(&triple(T.0, T.1, T.2)));
        assert!(ScopePattern::any().matches(&triple("http://a/x", "http://a/y", "http://a/z")));
    }

    #[test]
    fn graph_scope_allow_only_is_fail_closed_and_deny_overrides_allow() {
        let t = triple(T.0, T.1, T.2);
        // Empty allow grants nothing (fail-closed).
        assert!(!GraphScope::allow_only(Vec::new()).visible(&t));
        // A matching allow grants…
        let p = ScopePattern::new(None, Some(iri(T.1)), None);
        assert!(GraphScope::allow_only(vec![p.clone()]).visible(&t));
        // …but an equally-matching deny overrides it.
        let both = GraphScope { allow: vec![p.clone()], deny: vec![p] };
        assert!(!both.visible(&t));
    }

    #[test]
    fn graph_scope_deny_within_carves_a_hole_out_of_allow_all() {
        let scope = GraphScope::deny_within(vec![ScopePattern::new(None, Some(iri(T.1)), None)]);
        assert!(!scope.visible(&triple(T.0, T.1, T.2)));
        assert!(scope.visible(&triple(T.0, "http://ex/q", T.2)));
    }

    #[test]
    fn masked_graph_drops_exactly_the_invisible_triples() {
        let g = Graph::load_dataset(
            "<http://ex/s> <http://ex/p> <http://ex/o> .\n\
             <http://ex/s> <http://ex/q> <http://ex/o> .",
            "ntriples",
        )
        .unwrap();
        let masked =
            masked_graph(&g, &GraphScope::deny_within(vec![ScopePattern::new(None, Some(iri("http://ex/p")), None)]));
        assert_eq!(masked.len(), 1);
        let none = masked_graph(&g, &GraphScope::allow_only(Vec::new()));
        assert_eq!(none.len(), 0);
        let all = masked_graph(&g, &GraphScope::deny_within(Vec::new()));
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn masked_dataset_is_explicit_decision_and_omits_fully_masked_graphs() {
        let base = Graph::load_dataset(
            "<http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g1> .\n\
             <http://ex/s> <http://ex/p> <http://ex/o> <http://ex/g2> .",
            "nquads",
        )
        .unwrap();
        let mut decisions = FxHashMap::default();
        decisions.insert(iri("http://ex/g1"), GraphScope::deny_within(Vec::new()));
        // g2 has NO decision entry -> absent (absence = deny). Default graph empty.
        let out = masked_dataset(&base, &decisions);
        assert_eq!(out.len(), 0, "default graph must be empty");
        assert_eq!(out.named().len(), 1);
        assert_eq!(out.named()[0].0, iri("http://ex/g1"));
        // A decision masking EVERYTHING omits the graph entirely.
        decisions.insert(iri("http://ex/g1"), GraphScope::allow_only(Vec::new()));
        assert!(masked_dataset(&base, &decisions).named().is_empty());
    }

    /// Tiny WAC pod: alice may Read the subtree; one data graph with two triples.
    fn pod() -> PodStore {
        let nq = "<https://pod.ex/d#s> <http://ex/p> \"keep\" <https://pod.ex/d> .\n\
                  <https://pod.ex/d#s> <http://ex/hide> \"mask\" <https://pod.ex/d> .\n\
                  <https://pod.ex/.acl#r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .\n\
                  <https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .\n\
                  <https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .\n\
                  <https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .";
        let mut s = PodStore::new(Graph::load_dataset(nq, "nquads").unwrap());
        s.materialize_wac().unwrap();
        s
    }

    fn alice() -> Session<'static> {
        Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None }
    }

    fn hide_scope() -> FxHashMap<Term, GraphScope> {
        let mut scopes = FxHashMap::default();
        scopes.insert(
            iri("https://pod.ex/d"),
            GraphScope::deny_within(vec![ScopePattern::new(None, Some(iri("http://ex/hide")), None)]),
        );
        scopes
    }

    #[test]
    fn scoped_dataset_refines_the_accessible_set() {
        let store = pod();
        let scoped = store.scoped_dataset(&alice(), Mode::Read, &hide_scope());
        assert_eq!(scoped.graph.named().len(), 1, "only the accessible data graph");
        assert_eq!(scoped.graph.named()[0].1.len(), 1, "hide-triple masked out");
        // Grant-less session: nothing, no matter the scopes.
        let none = store.scoped_dataset(&Session::default(), Mode::Read, &hide_scope());
        assert!(none.graph.named().is_empty());
    }

    #[test]
    fn scoped_dataset_view_exposes_exactly_the_contained_names() {
        let scoped = pod().scoped_dataset(&alice(), Mode::Read, &hide_scope());
        let v = scoped.view();
        assert!(matches!(v.default, DefaultGraphMode::Empty));
        assert!(v.named.contains(&iri("https://pod.ex/d")));
        assert_eq!(v.named.len(), 1);
    }

    #[test]
    fn scoped_dataset_query_masks_and_errors_on_bad_sparql() {
        let scoped = pod().scoped_dataset(&alice(), Mode::Read, &hide_scope());
        let q = "SELECT ?o WHERE { GRAPH ?g { ?s <http://ex/hide> ?o } }";
        assert_eq!(scoped.query(q).unwrap().rows.len(), 0);
        let kept = "SELECT ?o WHERE { GRAPH ?g { ?s <http://ex/p> ?o } }";
        assert_eq!(scoped.query(kept).unwrap().rows.len(), 1);
        assert!(scoped.query("SELECT nonsense").is_err());
    }

    #[test]
    fn scoped_dataset_query_json_masks() {
        let scoped = pod().scoped_dataset(&alice(), Mode::Read, &hide_scope());
        let json = scoped
            .query_json("SELECT ?o WHERE { GRAPH ?g { ?s ?p ?o } } ORDER BY ?o")
            .unwrap();
        assert!(json.contains("keep") && !json.contains("mask"));
    }

    #[test]
    fn scoped_dataset_ask_masks() {
        let scoped = pod().scoped_dataset(&alice(), Mode::Read, &hide_scope());
        assert!(scoped.ask("ASK { GRAPH ?g { ?s <http://ex/p> ?o } }").unwrap());
        assert!(!scoped.ask("ASK { GRAPH ?g { ?s <http://ex/hide> ?o } }").unwrap());
    }

    /// Issue #3054: what may be shared is, and only what a write changed is rebuilt.
    #[test]
    fn a_write_rebuilds_only_the_replicas_of_the_graphs_it_changed() {
        let mut nq = String::from("<http://ex/s> <http://ex/p> \"other\" <https://pod.ex/e> .\n");
        let mut b = crate::AclBuilder::new();
        for g in ["https://pod.ex/d", "https://pod.ex/e"] {
            b.access_to(g, |a| a.public().mode(Mode::Read).mode(Mode::Write));
        }
        nq += "<http://ex/s> <http://ex/p> \"keep\" <https://pod.ex/d> .\n";
        let nq = nq + &b.into_nquads();
        let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").unwrap());
        store.materialize_wac().unwrap();
        let get = |store: &PodStore, s: &Session| store.scoped_dataset(s, Mode::Read, &hide_scope());
        let part = |store: &PodStore, name: &str, scope: Option<GraphScope>| {
            store.replica(store.graph.named_graph_index(&iri(name)).unwrap(), iri(name), scope)
        };
        let scope = hide_scope().remove(&iri("https://pod.ex/d"));
        let all = |store: &PodStore| {
            [part(store, "https://pod.ex/d", scope.clone()), part(store, "https://pod.ex/e", None)]
        };

        let (first, before) = (get(&store, &alice()), all(&store));
        assert!(Arc::ptr_eq(&first.graph, &get(&store, &alice()).graph));
        assert!(Arc::ptr_eq(&first.graph, &get(&store, &Session::default()).graph), "same access");

        let insert = "INSERT DATA { GRAPH <https://pod.ex/e> { <http://ex/s> <http://ex/p> \"new\" } }";
        store.update_as(&alice(), insert).unwrap();
        let (second, after) = (get(&store, &alice()), all(&store));
        assert!(!Arc::ptr_eq(&first.graph, &second.graph));
        assert!(Arc::ptr_eq(&before[0], &after[0]), "an unchanged graph keeps its replica");
        assert!(!Arc::ptr_eq(&before[1], &after[1]));
        let new = "ASK { GRAPH ?g { ?s ?p \"new\" } }";
        assert!(second.ask(new).unwrap() && !first.ask(new).unwrap(), "a dataset is a snapshot");

        let _: &mut Graph = store.graph_unchecked_mut();
        assert!(!Arc::ptr_eq(&after[0], &all(&store)[0]), "an undeclared write counts as any");
    }
}
