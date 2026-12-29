//! Scoped re-materialization: after a write to an access-control or group document, derive
//! again only the part of the auth view the write can change (issue #5579;
//! `research/solid-pod-scoped-materializer-design.md` §5).
//!
//! The view is partitioned by the origin (`scheme://authority`) of the resource each triple
//! is about: a grant's resource, a conditional grant node's `auth:graph`, a mark's subject.
//! The accept-set facts of an exception matcher belong to every slice whose conditional
//! grants name it. An origin's slice is a function of the resource graphs at the origin and
//! its documents' [`ControlDeps::closure`], so [`Retained::derive`] evaluates the unchanged
//! rules over those alone, once per origin the write affects, and keeps the origin's own
//! slice of each result.
//!
//! Two inputs of a slice are global, and are carried rather than read again:
//! - the candidate agents, clients and issuers every policy of the store adds to. They reach
//!   the view only through the accept sets of matchers that accept a whole class
//!   (`auth:Authenticated`, `auth:AnyClient`, `auth:AnyIssuer`), so each slice keeps the
//!   candidates its own documents add ([`Slice::seeds`]) and a derived slice's accept sets
//!   are widened with everyone's;
//! - whether any stored ACL is rejected, which puts `auth:acceptedAcl` marks on every other.
//!
//! The result must be the view a full run installs, triple for triple. Whatever this cannot
//! show falls back to one ([`ScopeFallback`]), which is also what builds the state retained
//! here: the first write after a materialization the caller asked for runs in full.

use crate::authindex::{Mode, ACCEPTED_ACL, ANY_CLIENT, ANY_ISSUER, AUTHENTICATED};
use crate::authindex::{REJECTED_ACL, WITHHELD};
use crate::budget::{AuthBudget, AuthLedger, MaterializeDeadline};
use crate::deps::{is_indexed, own_origins, Changed, ControlDeps, ControlDoc};
use crate::loader::{self, control_target, iri_origin, reads_as_control, Source, System};
use crate::materialize::{evaluate, rules, view_triples, Evaluated};
use crate::materialize::{EXCEPT_MATCHER, MATCHER_FACTS};
use crate::{AccessProvenance, VerifiedCredentials, AUTH_NS, SOLIDX_NS};
use oxrdf::{NamedNode, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};
use sparq_core::meter::Dim;
use sparq_core::Graph;
use sparq_engine::UpdateEffect;
use sparq_reason::ClosureLimits;

/// Why a rebuild of the auth view after an access-control write derived the whole view
/// instead of only the origins the write affects ([`crate::MaterializeStats::fallback`]).
///
/// Every reason is safe: the full rebuild is what the scoped one must equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ScopeFallback {
    /// Nothing is retained to start from: the first access-control write since the store was
    /// made, since a materialization the caller asked for, or since a change the store cannot
    /// attribute to documents (a failed commit, a wildcard `CLEAR` or `DROP`, an edit through
    /// [`crate::PodStore::graph_unchecked_mut`], a new allowance).
    NoRetainedState,
    /// A written document is, or was, used by the documents of more than one origin: a shared
    /// group document, or a shared policy or matcher document.
    SharedDocument,
    /// The write affects a name that is not under a `scheme://authority`, such as a `urn:`.
    OpaqueOrigin,
    /// The write changes what an exception matcher (`acp:noneOf`) of an origin it does not
    /// affect accepts, or adds or removes one that such an origin uses too.
    SharedMatcher,
    /// The write rejects the first, or readmits the last, rejected `.acl` of the store, which
    /// marks every other.
    RejectionMarks,
    /// The write affects more than a quarter of the store's origins.
    ManyOrigins,
    /// The whole view may be over the store's allowance or budget, which only a full run can
    /// refuse.
    Allowance,
    /// A scoped run failed; the full one reports why, or succeeds.
    RunFailed,
}

/// The candidate dimensions: agents, clients, issuers. Each is indexed alike below, and in
/// [`MATCHER_FACTS`].
const DIMS: usize = 3;
/// What a matcher accepting every candidate of a dimension accepts.
const TOPS: [&str; DIMS] = [AUTHENTICATED, ANY_CLIENT, ANY_ISSUER];

type Names = FxHashSet<String>;
type Triple = [Term; 3];

/// The part of the auth view about one origin's resources, and what its documents add to the
/// global candidates.
#[derive(Debug, Default)]
struct Slice {
    /// Each once.
    triples: Vec<Triple>,
    /// The exception matchers its conditional grants name.
    matchers: Names,
    /// Those of [`Slice::matchers`] that accept a whole class, by dimension.
    tops: [Names; DIMS],
    /// The candidates the documents at the origin, and the recorded creators and owners of
    /// its resources, add.
    seeds: [Names; DIMS],
}

/// What a run was charged, and what the charge of a run over more documents grows with.
#[derive(Debug, Clone, Copy, Default)]
struct Usage {
    spent: [usize; CHARGED.len()],
    /// The largest closure of a stratum.
    stratum: usize,
    /// Matcher facts accepting a whole class, by dimension: each is joined with every
    /// candidate of the store.
    tops: [usize; DIMS],
    /// Candidates, by dimension.
    seeds: [usize; DIMS],
}

/// The charged dimensions the budget bounds.
const CHARGED: [Dim; 5] = [
    Dim::Bytes,
    Dim::GeneratedBytes,
    Dim::Facts,
    Dim::JoinRows,
    Dim::ClosureFacts,
];
const ROWS: usize = 3;
const CLOSURE_FACTS: usize = 4;

/// The documents and resources changed since the view was built.
#[derive(Debug, Default, Clone)]
pub(crate) struct Touched {
    /// Written, created or removed access-control and referenced group documents.
    docs: Names,
    /// The origins of resources that began or ended, or whose creator or owner changed.
    origins: Names,
}

/// What a store keeps of the last rebuild of its view, for the next one to start from.
#[derive(Debug)]
pub(crate) struct Retained {
    deps: ControlDeps,
    slices: FxHashMap<String, Slice>,
    /// How many slices name each exception matcher.
    matchers: FxHashMap<String, usize>,
    /// How many slices add each candidate, by dimension.
    seeds: [FxHashMap<String, usize>; DIMS],
    /// The charge of the last full run.
    full: Usage,
    /// The charge of the last scoped run of each origin derived since.
    reruns: FxHashMap<String, Usage>,
    pub(crate) touched: Touched,
    /// Whether the installed view holds grants of another source (a bridged ODRL or trust
    /// grant) on top of the slices, or may.
    pub(crate) overlaid: bool,
}

/// The slices a write leaves different, derived but not installed.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    changed: Changed,
    slices: Vec<(String, Slice, Usage)>,
    /// Closure facts per stratum, over every run.
    pub(crate) strata_facts: Vec<usize>,
    pub(crate) assemble_millis: f64,
    pub(crate) reason_millis: f64,
}

/// What installing a [`Plan`] changes in the view.
#[derive(Debug, Default)]
pub(crate) struct ViewDelta {
    pub(crate) inserts: Vec<Triple>,
    pub(crate) deletes: Vec<Triple>,
    /// Each origin derived again, with the triples its slice had.
    pub(crate) replaced: Vec<(String, Vec<Triple>)>,
    /// Whether the group documents the access-control documents name changed.
    pub(crate) groups_changed: bool,
}

impl Touched {
    /// The access-control document `iri` was written, created or removed.
    pub(crate) fn document(&mut self, iri: &str) {
        self.docs.insert(iri.to_owned());
    }

    /// The recorded creators and owners changed from `old` to `new`.
    pub(crate) fn provenance(&mut self, old: &AccessProvenance, new: &AccessProvenance) {
        for (a, b) in [(old, new), (new, old)] {
            for (r, creator, owner) in a.iter() {
                if (b.creator(r), b.owner(r)) != (creator, owner) {
                    self.origins.insert(iri_origin(r).to_owned());
                }
            }
        }
    }

    /// The access-control documents among those touched.
    pub(crate) fn control_documents(&self) -> impl Iterator<Item = &str> {
        self.docs
            .iter()
            .map(String::as_str)
            .filter(|d| is_indexed(d))
    }
}

/// The graphs `effects` name, each with whether `graph` stores it; `None` when they name no
/// bounded set (a wildcard `CLEAR` or `DROP`).
pub(crate) fn named_by(effects: &[UpdateEffect], graph: &Graph) -> Option<Vec<(Term, bool)>> {
    use spargebra::algebra::GraphTarget;
    let mut names: FxHashSet<Term> = FxHashSet::default();
    for effect in effects {
        match effect {
            UpdateEffect::Delta { slot, .. } => names.extend(slot.clone()),
            UpdateEffect::Create(name) => {
                names.insert(name.clone());
            }
            UpdateEffect::Clear(target) | UpdateEffect::Drop(target) => match target {
                GraphTarget::NamedNode(n) => {
                    names.insert(n.clone().into());
                }
                GraphTarget::DefaultGraph => {}
                GraphTarget::NamedGraphs | GraphTarget::AllGraphs => return None,
            },
        }
    }
    let held = |n: Term| {
        let stored = graph.named_graph_index(&n).is_some();
        (n, stored)
    };
    Some(names.into_iter().map(held).collect())
}

impl Retained {
    /// The state a full `run` over `graph` leaves, whose filtered `view` (decoded) is
    /// installed. `None` when it cannot be partitioned with certainty: the next rebuild then
    /// runs in full too.
    pub(crate) fn split(
        graph: &Graph,
        deps: ControlDeps,
        run: &mut Evaluated,
        work: &AuthLedger,
        view: Vec<Triple>,
    ) -> Option<Self> {
        // The loader reads every stored graph of a name, a scoped run only the first.
        let mut names: FxHashSet<&str> = FxHashSet::default();
        if !loader::named_graphs(graph).all(|(iri, _)| names.insert(iri)) {
            return None;
        }
        let mut slices = partition(view)?;
        let mut full = Usage::of(run, work);
        let mut state = Retained {
            deps,
            slices: FxHashMap::default(),
            matchers: FxHashMap::default(),
            seeds: Default::default(),
            full,
            reruns: FxHashMap::default(),
            touched: Touched::default(),
            overlaid: false,
        };
        if state.deps.system() == System::Acp {
            let found = Candidates::of(run)?;
            full.tops = found.tops;
            for (origin, seeds) in found.by_origin {
                slices.entry(origin).or_default().seeds = seeds;
            }
            for (origin, slice) in slices {
                state.replace(origin, slice);
            }
            // Every candidate of the closure is attributed to a slice, or the slices do not
            // describe it.
            for d in 0..DIMS {
                let all = &found.all[d];
                if state.seeds[d].len() != all.len()
                    || !all.iter().all(|a| state.seeds[d].contains_key(a))
                {
                    debug_assert!(false, "a candidate no slice adds: {all:?}");
                    return None;
                }
                full.seeds[d] = all.len();
            }
        } else {
            for (origin, slice) in slices {
                state.replace(origin, slice);
            }
        }
        state.full = full;
        Some(state)
    }

    fn system(&self) -> System {
        self.deps.system()
    }

    pub(crate) fn is_acp(&self) -> bool {
        self.system() == System::Acp
    }

    /// The index of the documents now in `graph`, for the full run a fallback makes.
    pub(crate) fn into_deps(mut self, graph: &Graph) -> ControlDeps {
        let changed = self.changed(graph, &self.touched);
        self.deps.apply(changed);
        self.deps
    }

    /// The group documents the stored access-control documents name.
    pub(crate) fn group_docs(&self) -> Names {
        self.deps.group_docs()
    }

    /// Whether some stored `.acr` names a creator or owner agent.
    pub(crate) fn any_provenance(&self) -> bool {
        self.deps.any_provenance()
    }

    /// Record in `touched` the graphs `names` lists with whether each was stored before a
    /// change, now that `after` holds it. A change to the content of a resource that existed
    /// and still does, and that no document names as a group document, changes no input.
    pub(crate) fn touch(&self, touched: &mut Touched, names: &[(Term, bool)], after: &Graph) {
        for (name, held) in names {
            let Some(iri) = loader::graph_iri(name) else {
                continue;
            };
            if is_indexed(iri) || self.deps.is_named(iri) {
                touched.docs.insert(iri.to_owned());
            }
            if !loader::is_control_graph(iri) && *held != after.named_graph_index(name).is_some() {
                touched.origins.insert(iri_origin(iri).to_owned());
            }
        }
    }

    fn changed(&self, graph: &Graph, touched: &Touched) -> Changed {
        touched
            .control_documents()
            .map(|doc| {
                let entry = stored(graph, doc)
                    .map(|g| ControlDoc::read(doc, &loader::graph_triples(g), self.system()));
                (doc.to_owned(), entry)
            })
            .collect()
    }

    /// The origins whose slices `touched` can change (§5.2): those of each written document
    /// and of its governed resource, those of every document that depends on it in the state
    /// before the write or the one after, and those of the resources that changed.
    fn affected(&self, changed: &Changed, touched: &Touched) -> Result<Names, ScopeFallback> {
        let suffix = self.system().suffix();
        let mut out: Names = touched.origins.clone();
        for doc in &touched.docs {
            if is_indexed(doc) && reads_as_control(doc, suffix) {
                out.extend(own_origins(doc).map(str::to_owned));
            }
            let mut users: FxHashSet<&str> = FxHashSet::default();
            for d in self.deps.dependents(changed, doc) {
                users.insert(iri_origin(control_target(d)));
                out.extend(own_origins(d).map(str::to_owned));
            }
            if users.len() > 1 {
                return Err(ScopeFallback::SharedDocument);
            }
        }
        if !out.iter().all(|o| is_authority(o)) {
            return Err(ScopeFallback::OpaqueOrigin);
        }
        if out.len() > 1 && out.len() * 4 > self.slices.len() {
            return Err(ScopeFallback::ManyOrigins);
        }
        Ok(out)
    }

    /// Derive the slices `graph`, which differs from the graph the retained slices describe by
    /// `touched`, leaves different. Changes nothing.
    pub(crate) fn derive(
        &self,
        graph: &Graph,
        touched: &Touched,
        (provenance, credentials): (&AccessProvenance, &VerifiedCredentials),
        limits: ClosureLimits,
        budget: AuthBudget,
        deadline: MaterializeDeadline,
    ) -> Result<Plan, ScopeFallback> {
        let system = self.system();
        let changed = self.changed(graph, touched);
        let any_inadmissible = self.deps.any_inadmissible(&changed);
        if system == System::Wac
            && any_inadmissible != self.deps.any_inadmissible(&Changed::default())
        {
            return Err(ScopeFallback::RejectionMarks);
        }
        let affected = self.affected(&changed, touched)?;
        self.unshared(
            &affected,
            affected.iter().filter_map(|o| self.slices.get(o)),
        )?;

        // The resource graphs at each affected origin.
        let mut at: FxHashMap<&str, Vec<(&str, &Graph)>> =
            affected.iter().map(|o| (o.as_str(), Vec::new())).collect();
        for (iri, sub) in loader::named_graphs(graph) {
            if let Some(graphs) = at.get_mut(iri_origin(iri)) {
                if loader::is_resource_graph(iri) {
                    graphs.push((iri, sub));
                }
            }
        }
        let mut plan = Plan::default();
        for (origin, mut graphs) in at {
            let own: FxHashSet<&str> = graphs.iter().map(|(iri, _)| *iri).collect();
            let documents = self.deps.closure(&changed, origin);
            let documents = documents.into_iter().filter(|d| !own.contains(d));
            graphs.extend(documents.filter_map(|d| Some((d, stored(graph, d)?))));
            let source = Source::Origin {
                graphs,
                any_inadmissible,
            };
            let provenance = provenance.at(|r| iri_origin(r) == origin);
            let mut work = AuthLedger::with_deadline(budget, deadline);
            let mut run = evaluate(
                &source,
                system,
                (&provenance, credentials),
                limits,
                &mut work,
                rules,
            )
            .map_err(|_| ScopeFallback::RunFailed)?;
            let mut usage = Usage::of(&run, &work);
            let mut slice = partition(view_triples(&run.dict, &run.closure))
                .ok_or(ScopeFallback::RunFailed)?
                .remove(origin)
                .unwrap_or_default();
            if system == System::Acp {
                let mut found = Candidates::of(&mut run).ok_or(ScopeFallback::RunFailed)?;
                usage.tops = found.tops;
                slice.seeds = found.by_origin.remove(origin).unwrap_or_default();
            }
            plan.assemble_millis += run.assemble_millis;
            plan.reason_millis += run.reason_millis;
            plan.strata_facts.resize(run.strata_facts.len(), 0);
            for (sum, n) in plan.strata_facts.iter_mut().zip(&run.strata_facts) {
                *sum += n;
            }
            plan.slices.push((origin.to_owned(), slice, usage));
        }
        plan.changed = changed;

        self.unshared(&affected, plan.slices.iter().map(|(_, s, _)| s))?;
        let sizes = self.widen(&affected, &mut plan)?;
        if !self.fits(&plan, sizes, limits, budget) {
            return Err(ScopeFallback::Allowance);
        }
        Ok(plan)
    }

    /// Refuse when a slice outside `affected` names an exception matcher that one of `slices`
    /// does.
    fn unshared<'a>(
        &self,
        affected: &Names,
        slices: impl Iterator<Item = &'a Slice>,
    ) -> Result<(), ScopeFallback> {
        let inside = |m: &String| {
            let slices = affected.iter().filter_map(|o| self.slices.get(o));
            slices.filter(|s| s.matchers.contains(m)).count()
        };
        for m in slices.flat_map(|s| &s.matchers) {
            if self.matchers.get(m).is_some_and(|all| *all > inside(m)) {
                return Err(ScopeFallback::SharedMatcher);
            }
        }
        Ok(())
    }

    /// Add to the accept sets of `plan`'s slices the candidates of the whole store, and give
    /// their number by dimension. Refuses when they changed and a slice outside `affected`
    /// has an accept set they reach.
    fn widen(&self, affected: &Names, plan: &mut Plan) -> Result<[usize; DIMS], ScopeFallback> {
        let mut sizes = [0; DIMS];
        for (d, size) in sizes.iter_mut().enumerate() {
            let before = &self.seeds[d];
            let mut change: FxHashMap<&str, isize> = FxHashMap::default();
            let old: Vec<&Slice> = affected.iter().filter_map(|o| self.slices.get(o)).collect();
            for a in old.iter().flat_map(|s| &s.seeds[d]) {
                *change.entry(a).or_insert(0) -= 1;
            }
            for a in plan.slices.iter().flat_map(|(_, s, _)| &s.seeds[d]) {
                *change.entry(a).or_insert(0) += 1;
            }
            let count = |a: &str| before.get(a).map_or(0, |n| *n as isize);
            let gone: FxHashSet<&str> = change
                .iter()
                .filter(|(a, n)| count(a) > 0 && count(a) + **n == 0)
                .map(|(a, _)| *a)
                .collect();
            let new: Vec<&str> = change
                .iter()
                .filter(|(a, n)| count(a) == 0 && **n > 0)
                .map(|(a, _)| *a)
                .collect();
            let all: usize = self.slices.values().map(|s| s.tops[d].len()).sum();
            let inside: usize = old.iter().map(|s| s.tops[d].len()).sum();
            if !(gone.is_empty() && new.is_empty()) && all > inside {
                return Err(ScopeFallback::SharedMatcher);
            }
            *size = before.len() + new.len() - gone.len();
            if plan.slices.iter().all(|(_, s, _)| s.tops[d].is_empty()) {
                continue;
            }
            let accepts = node(MATCHER_FACTS[d]);
            let kept = before.keys().map(String::as_str);
            let accepted: Vec<Term> = kept
                .filter(|a| !gone.contains(a))
                .chain(new)
                .map(node)
                .collect();
            for (_, slice, _) in &mut plan.slices {
                let known: FxHashSet<Triple> = slice
                    .triples
                    .iter()
                    .filter(|t| t[1] == accepts)
                    .cloned()
                    .collect();
                for m in slice.tops[d].iter().map(node) {
                    let facts = accepted
                        .iter()
                        .map(|a| [m.clone(), accepts.clone(), a.clone()])
                        .filter(|t| !known.contains(t));
                    slice.triples.extend(facts);
                }
            }
        }
        Ok(sizes)
    }

    /// Whether a full run over the graph `plan` was derived from surely stays within `limits`
    /// and `budget`, `seeds` being its number of candidates. What the budgets refuse is the
    /// whole store's view, so that no writer can bring the store to where a full rebuild
    /// fails; the sum bounds the charge from above, and past it the full run decides.
    ///
    /// Every origin's documents were charged in the last full run or in the scoped run that
    /// derived it since, except for the join of the candidates with the matchers that accept a
    /// whole class, which grows with both over the whole store. Join rows also depend on the
    /// order the evaluator joins in, which it picks from the size of the facts, so the sum
    /// of theirs is doubled.
    fn fits(
        &self,
        plan: &Plan,
        seeds: [usize; DIMS],
        limits: ClosureLimits,
        budget: AuthBudget,
    ) -> bool {
        let ([bytes, generated, facts, rows, closure], stratum) = self.estimate(plan, seeds);
        bytes <= budget.max_input_bytes
            && generated <= budget.max_generated_bytes
            && facts <= budget.max_input_facts
            && rows <= budget.max_decision_join_rows
            && closure <= budget.max_decision_facts
            && stratum <= limits.max_facts
            && rows <= limits.max_total_join_rows
            && rows <= limits.max_join_rows
    }

    /// The charge [`Retained::fits`] compares, by [`CHARGED`] dimension, and the largest
    /// stratum.
    fn estimate(&self, plan: &Plan, seeds: [usize; DIMS]) -> ([usize; CHARGED.len()], usize) {
        /// The join rows one candidate accepted by one matcher can cost over the strata.
        const ROWS_PER_ACCEPTED: usize = 16;
        let mut sum = self.full;
        let kept = self
            .reruns
            .iter()
            .filter(|(o, _)| !plan.slices.iter().any(|(p, _, _)| p == *o));
        for usage in kept
            .map(|(_, u)| u)
            .chain(plan.slices.iter().map(|(_, _, u)| u))
        {
            for (a, b) in sum.spent.iter_mut().zip(usage.spent) {
                *a = a.saturating_add(b);
            }
            sum.stratum = sum.stratum.saturating_add(usage.stratum);
            for (a, b) in sum.tops.iter_mut().zip(usage.tops) {
                *a = a.saturating_add(b);
            }
        }
        let mut accepted = 0usize;
        for (d, seeds) in seeds.into_iter().enumerate() {
            let now = sum.tops[d].saturating_mul(seeds.max(self.full.seeds[d]));
            let before = self.full.tops[d].saturating_mul(self.full.seeds[d]);
            accepted = accepted.saturating_add(now.saturating_sub(before));
        }
        let strata = if self.system() == System::Acp { 3 } else { 1 };
        let add = |a: &mut usize, n: usize| *a = a.saturating_add(accepted.saturating_mul(n));
        add(&mut sum.spent[ROWS], ROWS_PER_ACCEPTED);
        sum.spent[ROWS] = sum.spent[ROWS].saturating_mul(2);
        add(&mut sum.spent[CLOSURE_FACTS], strata);
        add(&mut sum.stratum, 1);
        (sum.spent, sum.stratum)
    }

    /// Install `plan`'s slices here, and give what they change in the view.
    pub(crate) fn apply(&mut self, plan: Plan) -> ViewDelta {
        let mut delta = ViewDelta {
            groups_changed: self.deps.changes_groups(&plan.changed),
            ..Default::default()
        };
        let mut new: FxHashSet<&Triple> = FxHashSet::default();
        let mut old: FxHashSet<&Triple> = FxHashSet::default();
        for (origin, slice, _) in &plan.slices {
            new.extend(&slice.triples);
            old.extend(self.slices.get(origin).into_iter().flat_map(|s| &s.triples));
        }
        delta.inserts = new.difference(&old).map(|t| (*t).clone()).collect();
        delta.deletes = old.difference(&new).map(|t| (*t).clone()).collect();
        for (origin, slice, usage) in plan.slices {
            self.reruns.insert(origin.clone(), usage);
            let old = self.replace(origin.clone(), slice);
            delta.replaced.push((origin, old.triples));
        }
        self.deps.apply(plan.changed);
        self.touched = Touched::default();
        delta
    }

    /// Make `slice` the slice of `origin`, giving the one it replaces.
    fn replace(&mut self, origin: String, slice: Slice) -> Slice {
        fn count(all: &mut FxHashMap<String, usize>, names: &Names) {
            for n in names {
                *all.entry(n.clone()).or_insert(0) += 1;
            }
        }
        fn uncount(all: &mut FxHashMap<String, usize>, names: &Names) {
            for n in names {
                if let Some(left) = all.get_mut(n) {
                    *left -= 1;
                    if *left == 0 {
                        all.remove(n);
                    }
                }
            }
        }
        let old = self.slices.remove(&origin).unwrap_or_default();
        uncount(&mut self.matchers, &old.matchers);
        count(&mut self.matchers, &slice.matchers);
        for d in 0..DIMS {
            uncount(&mut self.seeds[d], &old.seeds[d]);
            count(&mut self.seeds[d], &slice.seeds[d]);
        }
        if !(slice.triples.is_empty() && slice.seeds.iter().all(Names::is_empty)) {
            self.slices.insert(origin, slice);
        }
        old
    }

    /// The triples of `origin`'s slice.
    pub(crate) fn triples_at(&self, origin: &str) -> impl Iterator<Item = &Triple> {
        self.slices.get(origin).into_iter().flat_map(|s| &s.triples)
    }

    /// Assert that this is what a full run over `graph` leaves, and that the charge estimated
    /// for one bounds the actual.
    #[cfg(test)]
    pub(crate) fn assert_describes(
        &self,
        graph: &Graph,
        (provenance, credentials): (&AccessProvenance, &VerifiedCredentials),
        what: &str,
    ) {
        let system = self.system();
        assert_eq!(self.deps, ControlDeps::build(graph, system), "{what}");
        assert!(self.touched.docs.is_empty() && self.touched.origins.is_empty());
        let mut work = AuthLedger::new(crate::default_auth_budget().without_deadline());
        let mut run = evaluate(
            &Source::Store(graph),
            system,
            (provenance, credentials),
            crate::default_auth_limits(),
            &mut work,
            rules,
        )
        .expect("evaluates");
        let (charge, view) = (
            Usage::of(&run, &work),
            view_triples(&run.dict, &run.closure),
        );
        let deps = ControlDeps::build(graph, system);
        let fresh = Self::split(graph, deps, &mut run, &work, view);
        let fresh = fresh.expect("partitions");
        for origin in self.slices.keys().chain(fresh.slices.keys()) {
            let (ours, theirs) = (self.slices.get(origin), fresh.slices.get(origin));
            let ours = ours.unwrap_or_else(|| panic!("no slice of {origin} ({what})"));
            let theirs = theirs.unwrap_or_else(|| panic!("a slice of {origin} ({what})"));
            let set = |s: &Slice| s.triples.iter().cloned().collect::<FxHashSet<_>>();
            assert_eq!(set(ours), set(theirs), "{origin} ({what})");
            assert_eq!(
                ours.triples.len(),
                theirs.triples.len(),
                "each once ({what})"
            );
            assert_eq!(ours.matchers, theirs.matchers, "{origin} ({what})");
            assert_eq!(ours.tops, theirs.tops, "{origin} ({what})");
            assert_eq!(ours.seeds, theirs.seeds, "{origin} ({what})");
        }
        assert_eq!(self.matchers, fresh.matchers, "{what}");
        assert_eq!(self.seeds, fresh.seeds, "{what}");
        let seeds = [0, 1, 2].map(|d| self.seeds[d].len());
        let (estimate, stratum) = self.estimate(&Plan::default(), seeds);
        for (d, (estimated, actual)) in estimate.iter().zip(charge.spent).enumerate() {
            assert!(
                *estimated >= actual,
                "{:?}: {estimated} estimated, {actual} charged ({what})",
                CHARGED[d]
            );
        }
        assert!(stratum >= charge.stratum, "{what}");
    }

    /// The whole view, from its slices.
    pub(crate) fn view(&self) -> Graph {
        let mut dict = Dict::new();
        let mut seen: FxHashSet<[Id; 3]> = FxHashSet::default();
        let triples = self.slices.values().flat_map(|s| &s.triples);
        let ids = triples
            .map(|[s, p, o]| [dict.intern(s), dict.intern(p), dict.intern(o)])
            .filter(|t| seen.insert(*t))
            .collect();
        Graph::from_parts(dict, ids)
    }
}

impl Usage {
    fn of(run: &Evaluated, work: &AuthLedger) -> Self {
        Usage {
            spent: CHARGED.map(|dim| work.spent(dim)),
            stratum: run.strata_facts.iter().copied().max().unwrap_or(0),
            ..Default::default()
        }
    }
}

/// The candidates an ACP run seeds.
struct Candidates {
    /// Those each origin adds: through a policy one of its documents defines, or as a creator
    /// or owner a matcher finds on one of its resources.
    by_origin: FxHashMap<String, [Names; DIMS]>,
    /// All of them.
    all: [Names; DIMS],
    /// See [`Usage::tops`].
    tops: [usize; DIMS],
}

impl Candidates {
    /// `None` when a policy belongs to no document.
    fn of(run: &mut Evaluated) -> Option<Self> {
        const ACP: &str = "http://www.w3.org/ns/solid/acp#";
        let mut id = |ns: &str, local: &str| run.dict.intern(&node(format!("{ns}{local}")));
        let in_doc = id(SOLIDX_NS, "inDoc");
        let cand = ["candAgent", "candClient", "candIssuer"].map(|p| id(SOLIDX_NS, p));
        let is_cand = ["isCandAgent", "isCandClient", "isCandIssuer"].map(|p| id(SOLIDX_NS, p));
        let (none_of, vc) = (id(ACP, "noneOf"), id(ACP, "vc"));
        let (holds, web_id) = (id(SOLIDX_NS, "holdsVc"), id(SOLIDX_NS, "isWebId"));
        let (prov_agent, res) = (id(SOLIDX_NS, "provAgent"), id(SOLIDX_NS, "instanceRes"));
        let raw_agent = id(SOLIDX_NS, "rawAgentP");
        let accepts = [0, 1, 2].map(|d| run.dict.intern(&node(MATCHER_FACTS[d])));
        let top = TOPS.map(|t| run.dict.intern(&node(t)));

        let mut doc: FxHashMap<Id, Id> = FxHashMap::default();
        let mut cands: Vec<(usize, Id, Id)> = Vec::new();
        let mut all: [FxHashSet<Id>; DIMS] = Default::default();
        let mut excepted: Vec<(Id, Id)> = Vec::new();
        let mut needs: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut holders: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut web_ids: FxHashSet<Id> = FxHashSet::default();
        let mut found: Vec<(Id, Id)> = Vec::new();
        let mut resource: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut tops = [0; DIMS];
        for &[s, p, o] in &run.closure {
            if p == in_doc {
                doc.insert(s, o);
            } else if let Some(d) = cand.iter().position(|c| *c == p) {
                cands.push((d, s, o));
            } else if let Some(d) = is_cand.iter().position(|c| *c == p) {
                all[d].insert(s);
            } else if p == none_of {
                excepted.push((s, o));
            } else if p == vc {
                needs.entry(s).or_default().push(o);
            } else if p == holds {
                holders.entry(o).or_default().push(s);
            } else if p == web_id {
                web_ids.insert(s);
            } else if p == prov_agent {
                found.push((s, o));
            } else if p == res {
                resource.entry(s).or_default().push(o);
            } else if p == raw_agent && o == top[0] {
                tops[0] += 1;
            } else if let Some(d) = accepts.iter().position(|a| *a == p) {
                tops[d] += usize::from(o == top[d]);
            }
        }
        // Each candidate with a name of the origin that adds it.
        let mut added: Vec<(Id, usize, Id)> = Vec::new();
        for (d, policy, a) in cands {
            // The class markers are candidates of every policy, and none of the store's.
            if all[d].contains(&a) {
                added.push((*doc.get(&policy)?, d, a));
            }
        }
        for (policy, matcher) in excepted {
            let needed = needs.get(&matcher).into_iter().flatten();
            for a in needed.flat_map(|c| holders.get(c).into_iter().flatten()) {
                if web_ids.contains(a) {
                    added.push((*doc.get(&policy)?, 0, *a));
                }
            }
        }
        for (instance, a) in found {
            for r in resource.get(&instance).into_iter().flatten() {
                added.push((*r, 0, a));
            }
        }
        let text = |id: Id| match run.dict.term(id) {
            Term::NamedNode(n) => Some(n.into_string()),
            _ => None,
        };
        let mut by_origin: FxHashMap<String, [Names; DIMS]> = FxHashMap::default();
        for (at, d, a) in added {
            let at = text(at)?;
            by_origin.entry(iri_origin(&at).to_owned()).or_default()[d].insert(text(a)?);
        }
        let mut names: [Names; DIMS] = Default::default();
        for (names, ids) in names.iter_mut().zip(all) {
            *names = ids.into_iter().map(text).collect::<Option<_>>()?;
        }
        Some(Candidates {
            by_origin,
            all: names,
            tops,
        })
    }
}

/// `view` by the origin each triple is about (see the module docs). `None` when a triple is
/// about none.
fn partition(view: Vec<Triple>) -> Option<FxHashMap<String, Slice>> {
    fn iri(t: &Term) -> Option<&str> {
        match t {
            Term::NamedNode(n) => Some(n.as_str()),
            _ => None,
        }
    }
    /// The slice of `origin`, copying its name only for a new one.
    fn at<'s>(slices: &'s mut FxHashMap<String, Slice>, origin: &str) -> &'s mut Slice {
        if !slices.contains_key(origin) {
            slices.insert(origin.to_owned(), Slice::default());
        }
        slices.get_mut(origin).expect("just inserted")
    }
    let graph_p = format!("{AUTH_NS}graph");
    let mut slices: FxHashMap<String, Slice> = FxHashMap::default();
    // The conditional grant nodes' origins, their triples, and the matchers' facts.
    let mut origins: FxHashMap<String, String> = FxHashMap::default();
    let mut nodes: Vec<Triple> = Vec::new();
    let mut facts: FxHashMap<String, Vec<Triple>> = FxHashMap::default();
    for t in view {
        let Term::NamedNode(p) = &t[1] else {
            return None;
        };
        let about = match p.as_str() {
            WITHHELD | REJECTED_ACL | ACCEPTED_ACL => &t[0],
            p if Mode::from_pred(p).is_some() => &t[2],
            p if MATCHER_FACTS.contains(&p) => {
                let matcher = iri(&t[0])?;
                match facts.get_mut(matcher) {
                    Some(facts) => facts.push(t),
                    None => drop(facts.insert(matcher.to_owned(), vec![t])),
                }
                continue;
            }
            p => {
                if p == graph_p {
                    origins.insert(iri(&t[0])?.to_owned(), iri_origin(iri(&t[2])?).to_owned());
                }
                nodes.push(t);
                continue;
            }
        };
        at(&mut slices, iri_origin(iri(about)?)).triples.push(t);
    }
    for t in nodes {
        let slice = at(&mut slices, origins.get(iri(&t[0])?)?);
        if matches!(&t[1], Term::NamedNode(p) if p.as_str() == EXCEPT_MATCHER) {
            slice.matchers.insert(iri(&t[2])?.to_owned());
        }
        slice.triples.push(t);
    }
    for slice in slices.values_mut() {
        for m in &slice.matchers {
            for t in facts.get(m).into_iter().flatten() {
                for d in 0..DIMS {
                    let is =
                        |t: &Term, iri: &str| matches!(t, Term::NamedNode(n) if n.as_str() == iri);
                    if is(&t[1], MATCHER_FACTS[d]) && is(&t[2], TOPS[d]) {
                        slice.tops[d].insert(m.clone());
                    }
                }
                slice.triples.push(t.clone());
            }
        }
    }
    Some(slices)
}

fn node(iri: impl Into<String>) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(iri))
}

/// The stored graph `iri`.
fn stored<'g>(graph: &'g Graph, iri: &str) -> Option<&'g Graph> {
    graph.named_graph(&node(iri))
}

/// Whether `origin` ([`iri_origin`]) is a `scheme://authority`.
fn is_authority(origin: &str) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    !scheme.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        && !authority.is_empty()
        && !authority.contains(['/', '?', '#'])
}
