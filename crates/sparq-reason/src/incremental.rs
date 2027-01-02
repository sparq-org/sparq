//! **Incremental maintenance** of the RDFS closure under inserts and deletes (T18).
//!
//! Batch materialization ([`crate::materialize_rdfs`]) recomputes the whole closure; with a
//! delta-overlay store (T17) that means a single triple update invalidates everything. This
//! module keeps the closure up to date in time proportional to the *change*, RDFox-style.
//!
//! # Algorithm: exact **counting** (not DRed) — and why
//!
//! The two standard incremental-materialization algorithms are DRed (overdelete, then
//! rederive survivors) and counting (track how many distinct derivations support each derived
//! fact; a fact dies when its count hits 0). Counting is usually dismissed for recursive
//! datalog because a fact can support its own (re-)derivation, making counts ill-defined or
//! requiring derivation-depth stratification; DRed pays for that generality with a rederivation
//! pass that can touch far more facts than actually change.
//!
//! Our batch RDFS engine, however, is deliberately **non-recursive over the ABox**: it
//! saturates the TBox once (transitive `subClassOf`/`subPropertyOf` closures, domain/range sets
//! closed through both — see [`crate::rdfs`]) and then derives *every* entailed triple in a
//! **single sweep** where each base assertion's consequences (`emit_consequences`) depend
//! only on the closed TBox, never on other derived ABox facts. So with the TBox held fixed:
//!
//! * every derivation is **one step** from a *base* triple — derived facts never feed back;
//! * the multiset of derivations of a derived triple is exactly the multiset of emissions of
//!   `emit_consequences` over the base triples that produce it;
//! * therefore a per-derived-triple **derivation count is exact**: insert a base triple →
//!   `+1` per emission; delete it → `-1` per the *identical* (deterministic, TBox-only)
//!   emission set; a derived fact leaves the closure exactly when its count reaches 0.
//!
//! No overdeletion, no rederivation proofs, no recursion bookkeeping — deletion costs the same
//! as insertion. Memory cost is one `u32` per distinct derived triple (the classic counting
//! objection — one count per *derivation depth* — vanishes because depth is always 1). This is
//! strictly cheaper and simpler than DRed for this rule set, which is why counting was chosen.
//!
//! # TBox mutations (v1)
//!
//! Inserting/deleting a *schema* triple (`rdfs:subClassOf`, `rdfs:subPropertyOf`,
//! `rdfs:domain`, `rdfs:range`) changes the closed TBox that every count was computed against,
//! so v1 falls back to a **full re-materialization** (recomputing closures and all counts).
//! This is documented, deliberate, and cheap to detect (predicate check); ABox-only updates —
//! the overwhelmingly common case — never trigger it. Incremental TBox maintenance (delta
//! TBox closure + re-sweep of affected predicates/classes only) is a follow-up, as is wiring
//! this into the T17 store overlay.
//!
//! **Meta schemas** (#5090) — an RDFS schema property that is a sub-property target/source or
//! carries a domain/range, detected by the same `crate::rdfs::schema_is_meta` predicate the batch
//! closure uses — break the one-step argument: derived facts feed back into the schema. Then the
//! closure is kept by the semi-naive `crate::rdfs::meta::MetaClosure` (the same engine the batch
//! closure uses for meta schemas): an insert adds only its consequences, and a delete runs DRed
//! (overdelete, rederive, propagate) over the fixpoint, so both cost what they change (#6784).
//! Ordinary schemas keep exact counting.
//!
//! # Semantics
//!
//! * `insert`/`delete` operate on the **base** (explicitly asserted) triples with set
//!   semantics: re-inserting a present triple or deleting an absent one is a no-op.
//! * Deleting a base triple that is *also* derivable from the remaining base keeps it in the
//!   closure (its count is still positive) — exactly what from-scratch materialization of the
//!   remainder would produce, and the case DRed needs its rederivation pass for.
//! * Deleting a derived-only triple is a no-op: entailed facts cannot be retracted while
//!   their support exists (standard materialized-view semantics).

use crate::owl::{Owl, XSD_HIERARCHY};
use crate::rdfs::{
    close_dr, for_each_reachable, prop_orientation_closure, schema_is_meta, sweep,
    transitive_closure, MonoOwl,
};
use crate::Vocab;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};

/// Opt-in `why()` provers (the `explain` feature) — a child module so it can reach the
/// private maintenance state, kept in its own file. Everything explanation-related is
/// cfg'd out entirely without the feature.
#[cfg(feature = "explain")]
#[path = "incremental_explain.rs"]
mod incremental_explain;
#[cfg(feature = "explain")]
use incremental_explain::{OwlExplain, RdfsExplain};
#[cfg(feature = "explain")]
pub use incremental_explain::why_n3_document;

use crate::rdfs::meta::MetaClosure;

const OWL_NS: &str = "http://www.w3.org/2002/07/owl#";
const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema#";
#[cfg(feature = "quoted-triples")]
const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// An RDFS-materialized triple set maintained **incrementally** under base inserts/deletes.
///
/// Tracks derivation counts unless inferred triples can feed back into the schema.
/// In that case it maintains a fixpoint. The full closure (base ∪ derived) is exposed
/// via [`closure`](Self::closure) / [`contains`](Self::contains) and always equals what
/// [`crate::materialize_rdfs`] would produce from scratch on the current base.
pub struct MaterializedGraph {
    v: Vocab,
    /// Explicitly asserted triples (set semantics).
    base: FxHashSet<[Id; 3]>,
    /// Derived triple -> number of one-step derivations currently supporting it (always > 0;
    /// zero-count entries are removed eagerly). May overlap `base`: a fact can be both
    /// asserted and derived, and survives deletion of either support alone.
    counts: FxHashMap<[Id; 3], u32>,
    /// TBox-closure triples (transitive `subClassOf`/`subPropertyOf` facts, rdfs11/rdfs5).
    /// Kept separate from `counts`: they are derived from the TBox alone and are rebuilt
    /// wholesale on any TBox mutation, never adjusted by ABox deltas.
    schema_facts: FxHashSet<[Id; 3]>,
    // The closed TBox (see `crate::rdfs::rdfs_closure` steps 1-2), kept so ABox deltas can be
    // swept against it without recomputation.
    sc_closure: FxHashMap<Id, Vec<Id>>,
    sp_closure: FxHashMap<Id, Vec<Id>>,
    dom_full: FxHashMap<Id, Vec<Id>>,
    rng_full: FxHashMap<Id, Vec<Id>>,
    /// `Some` when the base's schema is meta (`crate::rdfs::schema_is_meta`): derived facts
    /// feed back into the schema, so the one-step counting argument fails. The closure is then
    /// maintained by a semi-naive fixpoint, whose fact set IS the closure (`counts` and
    /// `schema_facts` are not used for it): inserts extend it by their consequences only;
    /// deletes run DRed over it.
    meta: Option<Box<MetaClosure>>,
    /// How many times the v1 full-rematerialization fallback ran (TBox mutations). The initial
    /// materialization in [`new`](Self::new) is not counted. Exposed for tests/telemetry.
    rebuilds: usize,
    /// Explanation state (`explain` feature): raw TBox edge maps + base reverse indexes —
    /// everything `why()` needs to reconstruct a derivation deterministically.
    #[cfg(feature = "explain")]
    explain: RdfsExplain,
}

impl MaterializedGraph {
    /// Build the graph from `base_triples` and fully materialize the RDFS closure (same rule
    /// set and result as [`crate::materialize_rdfs`]), keeping the state needed for
    /// incremental [`insert`](Self::insert) and [`delete`](Self::delete).
    ///
    /// `dict` is only needed to intern the RDFS vocabulary ids once; incremental updates are
    /// dictionary-free (callers intern new terms through their own `Dict` as usual).
    pub fn new(dict: &mut Dict, base_triples: &[[Id; 3]]) -> Self {
        let mut g = MaterializedGraph {
            v: Vocab::intern(dict),
            base: base_triples.iter().copied().collect(),
            counts: FxHashMap::default(),
            schema_facts: FxHashSet::default(),
            sc_closure: FxHashMap::default(),
            sp_closure: FxHashMap::default(),
            dom_full: FxHashMap::default(),
            rng_full: FxHashMap::default(),
            meta: None,
            rebuilds: 0,
            #[cfg(feature = "explain")]
            explain: RdfsExplain::default(),
        };
        g.rematerialize();
        g.rebuilds = 0; // the initial materialization is not a fallback
        g
    }

    /// Is `p` one of the four TBox predicates whose triples define the closed schema?
    fn is_tbox_predicate(&self, p: Id) -> bool {
        p == self.v.sub_class || p == self.v.sub_prop || p == self.v.domain || p == self.v.range
    }

    /// Full re-materialization from the current base: recompute the TBox closures, re-sweep
    /// every base triple, and rebuild all derivation counts. Mirrors
    /// `crate::rdfs::rdfs_closure(.., emit_dr_closure = false, MonoOwl::default())` exactly,
    /// except emissions are *counted* instead of deduplicated away. For a meta schema (where
    /// the batch closure iterates rounds, #5090) the derived set comes from a semi-naive
    /// [`MetaClosure`] instead.
    fn rematerialize(&mut self) {
        self.rebuilds += 1;
        let (sc, sp, dom, rng) = self.raw_tbox();
        self.sp_closure = transitive_closure(&sp);
        if schema_is_meta(&self.v, &self.sp_closure, &dom, &rng, &MonoOwl::default()) {
            self.counts.clear();
            self.meta = Some(Box::new(MetaClosure::build(&self.base, &self.v)));
            self.meta_tbox(sc, sp, dom, rng);
            return;
        }
        self.meta = None;
        self.close_tbox(&sc, &dom, &rng);
        // 3. Sweep every base triple against the closed TBox, counting emissions.
        let asserted: Vec<[Id; 3]> = self.base.iter().copied().collect();
        let emitted = sweep(
            &asserted,
            &self.v,
            &self.sc_closure,
            &self.sp_closure,
            &self.dom_full,
            &self.rng_full,
            None,
        );
        self.counts.clear();
        for t in emitted {
            *self.counts.entry(t).or_insert(0) += 1;
        }
        #[cfg(feature = "explain")]
        self.explain.rebuild(&self.base, sc, sp, dom, rng);
    }

    /// Step 1 of [`rematerialize`](Self::rematerialize): the raw `(subClassOf,
    /// subPropertyOf, domain, range)` maps of the base.
    #[allow(clippy::type_complexity)]
    fn raw_tbox(
        &self,
    ) -> (
        FxHashMap<Id, Vec<Id>>,
        FxHashMap<Id, Vec<Id>>,
        FxHashMap<Id, Vec<Id>>,
        FxHashMap<Id, Vec<Id>>,
    ) {
        let v = &self.v;
        let mut sc: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut sp: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut dom: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut rng: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        for &[s, p, o] in &self.base {
            if p == v.sub_class {
                sc.entry(s).or_default().push(o);
            } else if p == v.sub_prop {
                sp.entry(s).or_default().push(o);
            } else if p == v.domain {
                dom.entry(s).or_default().push(o);
            } else if p == v.range {
                rng.entry(s).or_default().push(o);
            }
        }
        (sc, sp, dom, rng)
    }

    /// Step 2 (`sp_closure` is already set): saturate the rest of the TBox, and collect its
    /// closure facts (rdfs11 / rdfs5) as a set of their own.
    fn close_tbox(
        &mut self,
        sc: &FxHashMap<Id, Vec<Id>>,
        dom: &FxHashMap<Id, Vec<Id>>,
        rng: &FxHashMap<Id, Vec<Id>>,
    ) {
        self.sc_closure = transitive_closure(sc);
        self.dom_full = close_dr(dom, &self.sp_closure, &self.sc_closure);
        self.rng_full = close_dr(rng, &self.sp_closure, &self.sc_closure);
        self.fill_schema_facts();
    }

    /// The TBox state of meta mode. The fixpoint holds every TBox-closure fact, so only
    /// `why()` reads a closed TBox here: with `explain` the TBox-closure facts of the ASSERTED
    /// edges keep being proved as rdfs11 / rdfs5 chains over asserted edges (everything else
    /// uses the fixpoint provenance). Without it, nothing is closed.
    fn meta_tbox(
        &mut self,
        sc: FxHashMap<Id, Vec<Id>>,
        sp: FxHashMap<Id, Vec<Id>>,
        dom: FxHashMap<Id, Vec<Id>>,
        rng: FxHashMap<Id, Vec<Id>>,
    ) {
        #[cfg(feature = "explain")]
        {
            self.close_tbox(&sc, &dom, &rng);
            self.explain.rebuild(&self.base, sc, sp, dom, rng);
        }
        #[cfg(not(feature = "explain"))]
        {
            let _ = (sc, sp, dom, rng);
            self.sc_closure.clear();
            self.dom_full.clear();
            self.rng_full.clear();
            self.schema_facts.clear();
        }
    }

    fn fill_schema_facts(&mut self) {
        let v = &self.v;
        self.schema_facts.clear();
        for (&c, ds) in &self.sc_closure {
            self.schema_facts.extend(ds.iter().map(|&d| [c, v.sub_class, d]));
        }
        for (&p, qs) in &self.sp_closure {
            self.schema_facts.extend(qs.iter().map(|&q| [p, v.sub_prop, q]));
        }
    }

    /// All one-step consequences (the exact emission multiset) of `triples` against the
    /// current closed TBox. Parallel for large deltas (same `sweep` as batch).
    fn consequences(&self, triples: &[[Id; 3]]) -> Vec<[Id; 3]> {
        sweep(
            triples,
            &self.v,
            &self.sc_closure,
            &self.sp_closure,
            &self.dom_full,
            &self.rng_full,
            None,
        )
    }

    /// Insert base triples and update the closure.
    /// Triples already asserted are ignored (set semantics). Returns the number of triples
    /// actually added to the base.
    ///
    /// A new TBox triple (`subClassOf`, `subPropertyOf`, `domain` or `range`) triggers
    /// a rebuild unless the graph already maintains a fixpoint for schema feedback.
    pub fn insert(&mut self, triples: &[[Id; 3]]) -> usize {
        let mut added: Vec<[Id; 3]> = Vec::with_capacity(triples.len());
        let mut tbox = false;
        for &t in triples {
            if self.base.insert(t) {
                tbox |= self.is_tbox_predicate(t[1]);
                added.push(t);
            }
        }
        if added.is_empty() {
            return 0;
        }
        // Meta mode: inserts are monotone, so the semi-naive fixpoint just absorbs them (a meta
        // schema stays meta under inserts).
        if let Some(mc) = self.meta.as_mut() {
            mc.insert(&added, &self.v);
            #[cfg(feature = "explain")]
            self.explain.add_triples(&added);
            return added.len();
        }
        if tbox {
            self.rematerialize();
            return added.len();
        }
        #[cfg(feature = "explain")]
        self.explain.add_triples(&added);
        for t in self.consequences(&added) {
            *self.counts.entry(t).or_insert(0) += 1;
        }
        added.len()
    }

    /// Delete base triples. The graph decrements derivation counts or, when inferred
    /// triples can feed back into the schema, deletes and rederives affected facts. Triples
    /// not currently asserted — including derived-only facts — are ignored. Returns the number
    /// of triples actually removed from the base.
    ///
    /// TBox deletions trigger a rebuild unless schema feedback remains active.
    pub fn delete(&mut self, triples: &[[Id; 3]]) -> usize {
        let mut removed: Vec<[Id; 3]> = Vec::with_capacity(triples.len());
        let mut tbox = false;
        for t in triples {
            if self.base.remove(t) {
                tbox |= self.is_tbox_predicate(t[1]);
                removed.push(*t);
            }
        }
        if removed.is_empty() {
            return 0;
        }
        // Meta mode: delete and rederive over the fixpoint (#6784), so the cost follows the
        // affected consequences. A TBox delete also refreshes the TBox state, and falls back to
        // a full rebuild only when the schema stops being meta.
        if let Some(mut mc) = self.meta.take() {
            let mut raw = None;
            if tbox {
                let (sc, sp, dom, rng) = self.raw_tbox();
                self.sp_closure = transitive_closure(&sp);
                if !schema_is_meta(&self.v, &self.sp_closure, &dom, &rng, &MonoOwl::default()) {
                    self.rematerialize();
                    return removed.len();
                }
                raw = Some((sc, sp, dom, rng));
            }
            mc.delete(&removed, &self.base, &self.v);
            self.meta = Some(mc);
            #[cfg(feature = "explain")]
            if raw.is_none() {
                self.explain.remove_triples(&removed);
            }
            if let Some((sc, sp, dom, rng)) = raw {
                self.meta_tbox(sc, sp, dom, rng);
            }
            return removed.len();
        }
        if tbox {
            self.rematerialize();
            return removed.len();
        }
        #[cfg(feature = "explain")]
        self.explain.remove_triples(&removed);
        for t in self.consequences(&removed) {
            match self.counts.get_mut(&t) {
                Some(c) if *c > 1 => *c -= 1,
                Some(_) => {
                    self.counts.remove(&t);
                }
                None => debug_assert!(
                    false,
                    "derivation-count underflow: delete decremented a consequence that was \
                     never counted (TBox drifted without a rebuild?)"
                ),
            }
        }
        removed.len()
    }

    /// Is `t` in the materialized closure (asserted or derived)?
    pub fn contains(&self, t: &[Id; 3]) -> bool {
        if let Some(mc) = self.meta.as_deref() {
            return mc.facts.contains(t);
        }
        self.base.contains(t) || self.counts.contains_key(t) || self.schema_facts.contains(t)
    }

    /// The full materialized closure (base ∪ derived), deduplicated and sorted — identical as
    /// a set to running [`crate::materialize_rdfs`] from scratch on the current base. The
    /// caller can rebuild a `Graph`/index from this; live integration with the T17 store
    /// overlay is a documented follow-up.
    pub fn closure(&self) -> Vec<[Id; 3]> {
        if let Some(mc) = self.meta.as_deref() {
            let mut out: Vec<[Id; 3]> = mc.facts.iter().copied().collect();
            out.sort_unstable();
            return out;
        }
        let mut set: FxHashSet<[Id; 3]> = self.base.clone();
        set.extend(self.counts.keys().copied());
        set.extend(self.schema_facts.iter().copied());
        let mut out: Vec<[Id; 3]> = set.into_iter().collect();
        out.sort_unstable();
        out
    }

    /// Iterate the closure without materializing a `Vec` (unsorted, deduplicated).
    pub fn iter(&self) -> impl Iterator<Item = [Id; 3]> + '_ {
        let meta = self.meta.as_deref().map(|mc| mc.facts.iter().copied());
        let counted = self.meta.is_none().then(|| {
            self.base
                .iter()
                .copied()
                .chain(
                    self.counts
                        .keys()
                        .copied()
                        .filter(|t| !self.base.contains(t)),
                )
                .chain(
                    self.schema_facts
                        .iter()
                        .copied()
                        .filter(|t| !self.base.contains(t) && !self.counts.contains_key(t)),
                )
        });
        meta.into_iter()
            .flatten()
            .chain(counted.into_iter().flatten())
    }

    /// Number of triples in the closure.
    pub fn len(&self) -> usize {
        match self.meta.as_deref() {
            Some(mc) => mc.facts.len(),
            None => self.iter().count(),
        }
    }

    /// Is the closure empty?
    pub fn is_empty(&self) -> bool {
        if let Some(mc) = self.meta.as_deref() {
            return mc.facts.is_empty();
        }
        self.base.is_empty() && self.counts.is_empty() && self.schema_facts.is_empty()
    }

    /// Number of *asserted* (base) triples.
    pub fn base_len(&self) -> usize {
        self.base.len()
    }

    /// Iterate the *asserted* (base) triples (unsorted).
    pub fn base_triples(&self) -> impl Iterator<Item = [Id; 3]> + '_ {
        self.base.iter().copied()
    }

    /// Number of full rebuilds triggered by mutations, excluding initial materialization.
    pub fn full_rebuilds(&self) -> usize {
        self.rebuilds
    }
}

// ════════════════════════════════════════════════════════════════════════════════════════
// Incremental OWL 2 RL maintenance
// ════════════════════════════════════════════════════════════════════════════════════════
//
// Extends the T18 counting approach to the OWL 2 RL profile. The same closed-TBox argument
// applies to the *monotone, non-recursive* OWL-RL assertional rules — prp-spo1 (rdfs7),
// cax-sco (rdfs9), prp-dom/prp-rng (rdfs2/3), prp-inv1/2, prp-symp, prp-eqp1/2, cax-eqc1/2 —
// because with the TBox fixed, every derivation is one deterministic step from a base triple
// (the property-orientation closure `px` precomposes subPropertyOf/inverseOf/symmetric/
// equivalentProperty chains, exactly like the batch engine's `PropExpand`).
//
// **prp-trp (TransitiveProperty)** is the one recursive-over-the-ABox rule supported here.
// Plain counting cannot handle it (derived edges feed their own rederivation), so it gets a
// dedicated **transitive layer**: for each transitive property the *effective edge set* (base
// assertions oriented through `px`, plus inflow from other transitive properties' closures) is
// maintained as an exact multiset, and the property's transitive closure is recomputed — cost
// proportional to that property's subgraph, not the dataset — whenever a delta touches an
// inflow predicate. The old/new closure sets are diffed and the diff is pushed through the
// counting sweep as virtual base facts, so counts stay exact and deletes stay cheap.
//
// **Documented fallbacks** (each detected cheaply, counted in `full_rebuilds`):
// * TBox mutations (subClassOf/subPropertyOf/domain/range/equivalentClass/equivalentProperty/
//   inverseOf/sameAs/restriction-family predicates, or typing a property Symmetric/Transitive/
//   Functional/InverseFunctional) → full re-materialization, like the RDFS v1 fallback. This
//   covers the scm-* schema rules: they only fire on TBox facts, which makes the "scm-* rules
//   derive TBox facts" problem a non-issue for ABox deltas — the closed TBox already includes
//   the full scm closure (computed at rebuild), and ABox deltas can never trigger scm-*.
// * Ontologies using the *recursive/equality* features — `owl:sameAs` (entity rewriting is
//   non-local), Functional/InverseFunctionalProperty (derive sameAs), property chains,
//   restrictions/cardinality/hasKey/oneOf/intersection/union — run in **fallback mode**:
//   every mutation re-materializes via `materialize_owl_rl` (correct, just not incremental).
//   On realistic ABox-update workloads these features live in the (static) TBox, so the mode
//   is decided once at load; the hot path is the counting mode. With the `quoted-triples`
//   feature the re-materialization runs `materialize_owl_rl_reify` in the graph's
//   construction-time `ReifyMode` instead (`Bridge` for `new`, i.e. exactly
//   `materialize_owl_rl`) — sq-afun3 third increment.
// * Deltas mentioning the occurrence-guarded vocabulary (`owl:Thing`/`owl:Nothing`, the XSD
//   numeric-tower datatypes) rebuild, because the batch engine's `pre_monotone` facts are
//   occurrence-dependent.
//
// The differential property test (tests/incremental_owl_prop.rs) holds the closure equal to
// from-scratch `materialize_owl_rl` after every batch of a randomized edit sequence.
//
// NOTE (px fall-through, kept in lockstep with the batch engine): a property that has a
// domain/range but appears nowhere in the property-orientation TBox (no subPropertyOf/
// inverseOf/symmetric/equivalent edge) is absent from the px map. The batch monotone path
// (`rdfs::emit_consequences`) falls through to the plain RDFS emission for such properties
// (regression test `prop_expand_keeps_domain_range_only_properties`); `emit_std` below does
// the same via the identity orientation, so the differential tests hold.

/// OWL vocabulary ids for the incremental OWL-RL graph, interned once at construction: the
/// batch engine's [`Owl`] vocabulary plus the ids only the incremental graph needs.
struct OwlIds {
    o: Owl,
    different_from: Id,
    nothing: Id,
    owl_class: Id,
    /// XSD numeric-tower edges `(sub, sup)` from [`XSD_HIERARCHY`], topologically ordered
    /// subs-before-sups.
    xsd: Vec<(Id, Id)>,
    /// Occurrence-guarded ids: `owl:Thing`, `owl:Nothing`, every XSD tower datatype. A delta
    /// triple mentioning one of these can change the batch `pre_monotone` facts → rebuild.
    special: FxHashSet<Id>,
    /// [Kern] `quoted-triples`: the reify trigger ids — `rdf:reifies` + the classic
    /// `rdf:subject`/`rdf:predicate`/`rdf:object`. Mirrors `reify::occurs`: an
    /// ANY-position occurrence in the base routes it to [`OwlMode::Fallback`] (the batch
    /// reify rules are not modelled by the counting modes), and a mutation mentioning one
    /// forces a re-detection rebuild.
    #[cfg(feature = "quoted-triples")]
    reify: [Id; 4],
}

impl OwlIds {
    fn intern(dict: &mut Dict) -> OwlIds {
        let o = Owl::intern(dict);
        let mut i = |frag: &str| dict.intern_iri(&format!("{OWL_NS}{frag}"));
        let different_from = i("differentFrom");
        let nothing = i("Nothing");
        let owl_class = i("Class");
        let xsd: Vec<(Id, Id)> = XSD_HIERARCHY
            .iter()
            .map(|&(a, b)| {
                (dict.intern_iri(&format!("{XSD_NS}{a}")), dict.intern_iri(&format!("{XSD_NS}{b}")))
            })
            .collect();
        let mut special: FxHashSet<Id> = xsd.iter().flat_map(|&(a, b)| [a, b]).collect();
        special.insert(o.thing);
        special.insert(nothing);
        OwlIds {
            o,
            different_from,
            nothing,
            owl_class,
            xsd,
            special,
            // rdf:type is NOT a trigger (reif-dtr only CONCLUDES rdf:type) — mirrors
            // the `reify::occurs` trigger set exactly.
            #[cfg(feature = "quoted-triples")]
            reify: ["reifies", "subject", "predicate", "object"]
                .map(|frag| dict.intern_iri(&format!("{RDF_NS}{frag}"))),
        }
    }
}

/// Maintenance regime the current base supports (telemetry; decided at every rebuild).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwlMode {
    /// Counting-exact, no transitive properties: mirrors the batch *monotone* fast path
    /// (`rdfs_closure` + `MonoOwl`) — subClassOf/subPropertyOf/domain/range/equivalentClass/
    /// equivalentProperty/inverseOf/SymmetricProperty.
    CountingMono,
    /// Counting-exact with TransitiveProperty: mirrors the batch *fixpoint* path; prp-trp is
    /// handled by the exact transitive layer (see module notes).
    CountingFixpoint,
    /// The base uses recursive/equality features (sameAs, Functional/InverseFunctional,
    /// chains, restrictions, cardinality, hasKey, oneOf, intersection/union) — every mutation
    /// re-materializes via [`crate::materialize_owl_rl`] (documented fallback).
    Fallback,
}

/// An OWL-2-RL-materialized triple set maintained **incrementally** under base inserts and
/// deletes — the OWL sibling of [`MaterializedGraph`]. The closure matches a batch run
/// on the current base with the same reification mode.
///
/// Unlike the RDFS sibling, mutations take `&mut Dict`: the fallback path re-materializes
/// through the batch engine, which interns vocabulary on the fly.
pub struct MaterializedOwlGraph {
    v: Vocab,
    ow: OwlIds,
    /// Explicitly asserted triples (set semantics).
    base: FxHashSet<[Id; 3]>,
    mode: OwlMode,
    /// Derived triple -> exact one-step derivation count (counting modes; empty in fallback).
    counts: FxHashMap<[Id; 3], u32>,
    /// TBox-derived facts rebuilt wholesale at every rebuild: subClassOf/subPropertyOf closure
    /// triples, the domain/range (scm-dom*/rng*) closure, post-equivalences (scm-eqc2/eqp2),
    /// and the occurrence-guarded `pre_monotone` facts plus their sweep emissions.
    schema_facts: FxHashSet<[Id; 3]>,
    // ---- the closed TBox (counting modes) ----
    sc_closure: FxHashMap<Id, Vec<Id>>,
    sp_closure: FxHashMap<Id, Vec<Id>>,
    dom_used: FxHashMap<Id, Vec<Id>>,
    rng_used: FxHashMap<Id, Vec<Id>>,
    /// Property-orientation closure `p -> [(r, swapped)]` (the batch `PropExpand` semantics).
    px: FxHashMap<Id, Vec<(Id, bool)>>,
    /// Whether the px map is consulted at all (mono mode: only when inverseOf/symmetric
    /// present, mirroring the batch; fixpoint mode: always, with identity default).
    px_active: bool,
    // ---- transitive layer (fixpoint mode) ----
    transitive: FxHashSet<Id>,
    /// Asserted predicate -> the transitive properties (with orientation) its edges feed.
    inflow: FxHashMap<Id, Vec<(Id, bool)>>,
    /// Transitive property -> other transitive properties (with orientation) reachable via px
    /// (closure edges transfer there during the layer fixpoint).
    trans_transfer: FxHashMap<Id, Vec<(Id, bool)>>,
    /// Exact multiset of base-derived effective edges per transitive property.
    e0: FxHashMap<Id, FxHashMap<(Id, Id), u32>>,
    /// Current transitive-layer facts (each supported by +1 self count + counted emissions).
    virtual_facts: FxHashSet<[Id; 3]>,
    // ---- fallback mode ----
    fallback_closure: FxHashSet<[Id; 3]>,
    /// [Kern] `quoted-triples` (third increment, sq-afun3): which reify bridge rules the
    /// Fallback re-materialization runs — [`crate::ReifyMode::Bridge`] (the
    /// [`MaterializedOwlGraph::new`] default, matching [`crate::materialize_owl_rl`]) or the
    /// STRICT-OPACITY [`crate::ReifyMode::DestructureOnly`] from
    /// [`MaterializedOwlGraph::with_reify_mode`]. The reify vocabulary always routes a base
    /// to Fallback, so this single site is where the mode is observable.
    #[cfg(feature = "quoted-triples")]
    reify_mode: crate::reify::ReifyMode,
    // ---- rebuild triggers ----
    tbox_preds: FxHashSet<Id>,
    axiom_types: FxHashSet<Id>,
    rebuilds: usize,
    /// Explanation state (`explain` feature): raw TBox edges with origins + base reverse
    /// indexes — everything `why()` needs to reconstruct a derivation deterministically.
    #[cfg(feature = "explain")]
    explain: OwlExplain,
}

impl MaterializedOwlGraph {
    /// Build the graph from `base_triples` and fully materialize the OWL 2 RL closure (same
    /// result as [`crate::materialize_owl_rl`]), recording whatever supporting state the
    /// detected [`OwlMode`] needs for incremental updates.
    ///
    /// With the `quoted-triples` feature this runs the FULL reify bridge (reif-dtr +
    /// reif-ctr), exactly like [`crate::materialize_owl_rl`]; the feature-gated
    /// `with_reify_mode` is the strict-opacity variant.
    pub fn new(dict: &mut Dict, base_triples: &[[Id; 3]]) -> Self {
        let mut g = Self::seed(dict, base_triples);
        g.rematerialize(dict);
        g.rebuilds = 0; // the initial materialization is not a fallback
        g
    }

    /// Kern `quoted-triples` (third increment, sq-afun3): build the graph with the reify
    /// bridge driven in an explicit [`ReifyMode`](crate::ReifyMode) — the incremental
    /// counterpart of [`crate::materialize_owl_rl_reify`], which
    /// [`MaterializedOwlGraph::new`] previously left unreachable (the Fallback
    /// re-materialization always ran the full bridge, so strict opacity was batch-only).
    ///
    /// `ReifyMode::Bridge` is exactly [`MaterializedOwlGraph::new`].
    /// [`ReifyMode::DestructureOnly`](crate::ReifyMode::DestructureOnly) is STRICT OPACITY:
    /// every re-materialization — the initial one and every mutation's — runs reif-dtr alone,
    /// so the graph's closure never contains an inference-minted triple term, and the
    /// invariant this type promises still holds against the matching batch oracle
    /// (`materialize_owl_rl_reify(dict, base, mode)` from scratch). The mode is a property of
    /// the graph, not of a mutation: it cannot change after construction, so the
    /// closure-equals-from-scratch property is stable across the whole edit sequence.
    ///
    /// Mode DETECTION is unchanged — a base (or a mutation) mentioning the reification
    /// vocabulary routes to [`OwlMode::Fallback`] in both reify modes, since the counting
    /// modes model neither bridge rule.
    #[cfg(feature = "quoted-triples")]
    pub fn with_reify_mode(
        dict: &mut Dict,
        base_triples: &[[Id; 3]],
        reify_mode: crate::reify::ReifyMode,
    ) -> Self {
        let mut g = Self::seed(dict, base_triples);
        g.reify_mode = reify_mode;
        g.rematerialize(dict);
        g.rebuilds = 0; // the initial materialization is not a fallback
        g
    }

    /// The un-materialized graph: interned vocabulary, the base, and empty incremental state.
    /// Split out of [`MaterializedOwlGraph::new`] so every constructor shares one struct
    /// literal and differs only in the state it sets before the first `rematerialize`.
    fn seed(dict: &mut Dict, base_triples: &[[Id; 3]]) -> Self {
        let v = Vocab::intern(dict);
        let ow = OwlIds::intern(dict);
        let tbox_preds: FxHashSet<Id> = [
            v.sub_class,
            v.sub_prop,
            v.domain,
            v.range,
            ow.o.equiv_class,
            ow.o.equiv_prop,
            ow.o.inverse_of,
            ow.o.same_as,
            ow.o.property_chain,
            ow.o.on_property,
            ow.o.some_values,
            ow.o.all_values,
            ow.o.has_value,
            ow.o.intersection,
            ow.o.union,
            ow.o.has_key,
            ow.o.max_cardinality, // not-a-limit: data-value (an owl:maxCardinality value)
            ow.o.max_qual_card,   // not-a-limit: data-value (an owl:maxCardinality value)
            ow.o.on_class,
            ow.o.one_of,
        ]
        .into_iter()
        .collect();
        let axiom_types: FxHashSet<Id> =
            [ow.o.symmetric, ow.o.transitive, ow.o.functional, ow.o.inv_functional].into_iter().collect();
        MaterializedOwlGraph {
            v,
            ow,
            base: base_triples.iter().copied().collect(),
            mode: OwlMode::Fallback,
            counts: FxHashMap::default(),
            schema_facts: FxHashSet::default(),
            sc_closure: FxHashMap::default(),
            sp_closure: FxHashMap::default(),
            dom_used: FxHashMap::default(),
            rng_used: FxHashMap::default(),
            px: FxHashMap::default(),
            px_active: false,
            transitive: FxHashSet::default(),
            inflow: FxHashMap::default(),
            trans_transfer: FxHashMap::default(),
            e0: FxHashMap::default(),
            virtual_facts: FxHashSet::default(),
            fallback_closure: FxHashSet::default(),
            #[cfg(feature = "quoted-triples")]
            reify_mode: crate::reify::ReifyMode::default(),
            tbox_preds,
            axiom_types,
            rebuilds: 0,
            #[cfg(feature = "explain")]
            explain: OwlExplain::default(),
        }
    }

    /// Does mutating `t` require a full rebuild (TBox / axiom typing / occurrence-guarded id)?
    fn triggers_rebuild(&self, t: &[Id; 3]) -> bool {
        // [Kern] `quoted-triples`: a mutation mentioning the reification vocabulary in ANY
        // position re-detects the mode (`rematerialize` then routes the base to Fallback).
        #[cfg(feature = "quoted-triples")]
        if t.iter().any(|id| self.ow.reify.contains(id)) {
            return true;
        }
        self.tbox_preds.contains(&t[1])
            || (t[1] == self.v.ty && self.axiom_types.contains(&t[2]))
            || t.iter().any(|id| self.ow.special.contains(id))
    }

    /// Full re-detection + re-materialization from the current base (counts/state rebuilt for
    /// whichever [`OwlMode`] the base now supports).
    fn rematerialize(&mut self, dict: &mut Dict) {
        self.rebuilds += 1;
        #[cfg(feature = "explain")]
        self.explain.rebuild(&self.base, &self.v, &self.ow);
        self.counts.clear();
        self.schema_facts.clear();
        self.virtual_facts.clear();
        self.e0.clear();
        self.fallback_closure.clear();

        // ---- 1. Scan the base: raw TBox maps + feature detection + special occurrences ----
        let (v, ow) = (&self.v, &self.ow);
        let mut sc: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut sp: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut dom: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut rng: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut inverse: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        let mut symmetric: FxHashSet<Id> = FxHashSet::default();
        let mut transitive: FxHashSet<Id> = FxHashSet::default();
        let mut equiv_class: Vec<(Id, Id)> = Vec::new();
        let mut equiv_prop: Vec<(Id, Id)> = Vec::new();
        let mut fallback = false;
        let fallback_preds: FxHashSet<Id> = [
            ow.o.same_as,
            ow.o.property_chain,
            ow.o.on_property,
            ow.o.some_values,
            ow.o.all_values,
            ow.o.has_value,
            ow.o.intersection,
            ow.o.union,
            ow.o.has_key,
            ow.o.max_cardinality, // not-a-limit: data-value (an owl:maxCardinality value)
            ow.o.max_qual_card,   // not-a-limit: data-value (an owl:maxCardinality value)
            ow.o.on_class,
            ow.o.one_of,
        ]
        .into_iter()
        .collect();
        let mut occurring_special: FxHashSet<Id> = FxHashSet::default();
        for &[s, p, o] in &self.base {
            if p == v.sub_class {
                sc.entry(s).or_default().push(o);
            } else if p == v.sub_prop {
                sp.entry(s).or_default().push(o);
            } else if p == v.domain {
                dom.entry(s).or_default().push(o);
            } else if p == v.range {
                rng.entry(s).or_default().push(o);
            } else if p == ow.o.inverse_of {
                inverse.entry(s).or_default().push(o);
                inverse.entry(o).or_default().push(s);
            } else if p == ow.o.equiv_class {
                equiv_class.push((s, o));
            } else if p == ow.o.equiv_prop {
                equiv_prop.push((s, o));
            } else if p == v.ty {
                if o == ow.o.symmetric {
                    symmetric.insert(s);
                } else if o == ow.o.transitive {
                    transitive.insert(s);
                } else if o == ow.o.functional || o == ow.o.inv_functional {
                    fallback = true;
                }
            }
            if fallback_preds.contains(&p) {
                fallback = true;
            }
            // [Kern] `quoted-triples`: ANY-position occurrence of the reification
            // vocabulary (mirroring `reify::occurs` — `ex:p rdfs:subPropertyOf
            // rdf:subject` mentions it only as an OBJECT, yet rdfs7 later derives
            // premises the batch reify rules see) routes the base to Fallback: the
            // counting modes do not model the reify rules.
            #[cfg(feature = "quoted-triples")]
            if [s, p, o].iter().any(|id| ow.reify.contains(id)) {
                fallback = true;
            }
            for id in [s, p, o] {
                if ow.special.contains(&id) {
                    occurring_special.insert(id);
                }
            }
        }

        // ---- 2. Guards: vocabulary entanglement the counting modes do not model ----
        // (a) reserved predicates participating in the property-orientation graph;
        // (b) OWL axiom classes reachable in the class graph (typing could *derive* an axiom).
        if !fallback {
            let reserved: [Id; 9] = [
                v.ty,
                v.sub_class,
                v.sub_prop,
                v.domain,
                v.range,
                ow.o.equiv_class,
                ow.o.equiv_prop,
                ow.o.inverse_of,
                ow.different_from,
            ];
            let in_prop_graph = |id: Id| {
                sp.contains_key(&id)
                    || sp.values().any(|qs| qs.contains(&id))
                    || inverse.contains_key(&id)
                    || symmetric.contains(&id)
                    || transitive.contains(&id)
                    || equiv_prop.iter().any(|&(a, b)| a == id || b == id)
                    || dom.contains_key(&id)
                    || rng.contains_key(&id)
            };
            if reserved.iter().any(|&id| in_prop_graph(id)) {
                fallback = true;
            }
            let axioms = [ow.o.symmetric, ow.o.transitive, ow.o.functional, ow.o.inv_functional];
            let in_class_graph = |id: Id| {
                sc.contains_key(&id)
                    || sc.values().any(|ds| ds.contains(&id))
                    || equiv_class.iter().any(|&(a, b)| a == id || b == id)
            };
            if axioms.iter().any(|&id| in_class_graph(id)) {
                fallback = true;
            }
        }

        if fallback {
            self.mode = OwlMode::Fallback;
            let mut all: Vec<[Id; 3]> = self.base.iter().copied().collect();
            // [Kern] `quoted-triples` (sq-afun3): drive the graph's configured reify mode, so
            // a `with_reify_mode(…, DestructureOnly)` graph is strict on EVERY
            // re-materialization (the mode is immutable after construction). `Bridge` — the
            // `new` default — is exactly `materialize_owl_rl`, so the default path is
            // byte-identical to before this plumbing existed.
            #[cfg(feature = "quoted-triples")]
            crate::materialize_owl_rl_reify(dict, &mut all, self.reify_mode);
            #[cfg(not(feature = "quoted-triples"))]
            crate::materialize_owl_rl(dict, &mut all);
            self.fallback_closure = all.into_iter().collect();
            return;
        }

        // ---- 3. pre_monotone facts (occurrence-guarded; mirror owl::pre_monotone) ----
        let mut pre_facts: Vec<[Id; 3]> = Vec::new();
        for &id in [ow.o.thing, ow.nothing].iter() {
            if occurring_special.contains(&id) {
                pre_facts.push([id, v.ty, ow.owl_class]);
            }
        }
        let mut xsd_chain: Vec<(Id, Id)> = Vec::new();
        for &(sub, sup) in &ow.xsd {
            if occurring_special.contains(&sub) || xsd_chain.iter().any(|&(_, b)| b == sub) {
                xsd_chain.push((sub, sup));
            }
        }
        for &(sub, sup) in &xsd_chain {
            pre_facts.push([sub, v.sub_class, sup]);
            sc.entry(sub).or_default().push(sup); // they join the TBox, like the batch
        }

        // ---- 4. Fold equivalences, saturate the TBox ----
        for &(a, b) in &equiv_class {
            sc.entry(a).or_default().push(b);
            sc.entry(b).or_default().push(a);
        }
        for &(a, b) in &equiv_prop {
            sp.entry(a).or_default().push(b);
            sp.entry(b).or_default().push(a);
        }
        self.sc_closure = transitive_closure(&sc);
        self.sp_closure = transitive_closure(&sp);
        self.transitive = transitive;

        let fixpoint_mode = !self.transitive.is_empty();
        self.mode = if fixpoint_mode { OwlMode::CountingFixpoint } else { OwlMode::CountingMono };

        // ---- 5. Domain/range closure ----
        if fixpoint_mode {
            // The batch FIXPOINT additionally transposes domain/range through owl:inverseOf
            // ((p inv q),(p domain c) ⊢ (q range c) and vice versa) — iterate transposition +
            // re-closure to the (small, TBox-only) fixpoint.
            let (mut d, mut r) = (dom.clone(), rng.clone());
            loop {
                let df = close_dr(&d, &self.sp_closure, &self.sc_closure);
                let rf = close_dr(&r, &self.sp_closure, &self.sc_closure);
                let mut changed = false;
                let add =
                    |m: &mut FxHashMap<Id, Vec<Id>>, q: Id, cs: &[Id], changed: &mut bool| {
                        let e = m.entry(q).or_default();
                        for &c in cs {
                            if !e.contains(&c) {
                                e.push(c);
                                *changed = true;
                            }
                        }
                    };
                for (&p, qs) in &inverse {
                    for &q in qs {
                        if let Some(cs) = df.get(&p) {
                            add(&mut r, q, cs, &mut changed);
                        }
                        if let Some(cs) = rf.get(&p) {
                            add(&mut d, q, cs, &mut changed);
                        }
                    }
                }
                if !changed {
                    self.dom_used = df;
                    self.rng_used = rf;
                    break;
                }
            }
        } else {
            self.dom_used = close_dr(&dom, &self.sp_closure, &self.sc_closure);
            self.rng_used = close_dr(&rng, &self.sp_closure, &self.sc_closure);
        }

        // ---- 6. Property-orientation closure (mirrors rdfs::build_prop_expand) ----
        self.px_active = fixpoint_mode || !inverse.is_empty() || !symmetric.is_empty();
        self.px = prop_orientation_closure(&self.sp_closure, &inverse, &symmetric);

        // ---- 7. Transitive layer (fixpoint mode) ----
        self.inflow.clear();
        self.trans_transfer.clear();
        if fixpoint_mode {
            // Predicates whose asserted edges feed a transitive property's effective edge set.
            let mut preds: FxHashSet<Id> = self.px.keys().copied().collect();
            preds.extend(self.transitive.iter().copied());
            for q in preds {
                let mut feeds: Vec<(Id, bool)> = Vec::new();
                // A transitive property with no other TBox mention has no px entry; its
                // identity orientation still feeds its own edge set.
                let identity = [(q, false)];
                let entries: &[(Id, bool)] = match self.px.get(&q) {
                    Some(e) => e,
                    None => &identity,
                };
                for &(r, swap) in entries {
                    if self.transitive.contains(&r) {
                        feeds.push((r, swap));
                    }
                }
                if !feeds.is_empty() {
                    self.inflow.insert(q, feeds);
                }
            }
            // Closure-edge transfer between transitive properties (everything in px[r] except
            // r's own identity).
            for &r in &self.transitive {
                let mut tr: Vec<(Id, bool)> = Vec::new();
                for &(r2, swap) in px_entries(&self.px, r) {
                    if self.transitive.contains(&r2) && (r2 != r || swap) {
                        tr.push((r2, swap));
                    }
                }
                if !tr.is_empty() {
                    self.trans_transfer.insert(r, tr);
                }
            }
            // Exact effective-edge multisets from the asserted base.
            for &[s, p, o] in &self.base {
                if p == self.v.ty {
                    continue;
                }
                if let Some(feeds) = self.inflow.get(&p) {
                    for &(r, swap) in feeds {
                        let e = if swap { (o, s) } else { (s, o) };
                        *self.e0.entry(r).or_default().entry(e).or_insert(0) += 1;
                    }
                }
            }
            self.virtual_facts = self.compute_virtual();
        }

        // ---- 8. Counting sweep over the base + the transitive layer ----
        let asserted: Vec<[Id; 3]> = self.base.iter().copied().collect();
        for t in self.count_sweep(&asserted) {
            *self.counts.entry(t).or_insert(0) += 1;
        }
        let virt: Vec<[Id; 3]> = self.virtual_facts.iter().copied().collect();
        for &t in &virt {
            *self.counts.entry(t).or_insert(0) += 1; // the layer fact itself
        }
        for t in self.count_sweep(&virt) {
            *self.counts.entry(t).or_insert(0) += 1; // its one-step consequences
        }

        // ---- 9. Schema facts (rebuilt wholesale; never touched by ABox deltas) ----
        for (&c, ds) in &self.sc_closure {
            self.schema_facts.extend(ds.iter().map(|&d| [c, v.sub_class, d]));
        }
        for (&p, qs) in &self.sp_closure {
            self.schema_facts.extend(qs.iter().map(|&q| [p, v.sub_prop, q]));
        }
        for (&p, cs) in &self.dom_used {
            self.schema_facts.extend(cs.iter().map(|&c| [p, v.domain, c]));
        }
        for (&p, cs) in &self.rng_used {
            self.schema_facts.extend(cs.iter().map(|&c| [p, v.range, c]));
        }
        // post_equivalences (scm-eqc2/eqp2): mutual subsumption ⊢ equivalence, both ways.
        for (rel, eq) in [(&self.sc_closure, ow.o.equiv_class), (&self.sp_closure, ow.o.equiv_prop)] {
            for (&a, bs) in rel {
                for &b in bs {
                    if a != b && rel.get(&b).is_some_and(|r| r.contains(&a)) {
                        self.schema_facts.insert([a, eq, b]);
                        self.schema_facts.insert([b, eq, a]);
                    }
                }
            }
        }
        // pre_monotone facts + their one-step emissions.
        let mut pre_emit = Vec::new();
        for &t in &pre_facts {
            self.schema_facts.insert(t);
            self.emit_owl(t, &mut pre_emit);
        }
        self.schema_facts.extend(pre_emit);
    }

    /// All one-step consequences (exact emission multiset) of one triple against the closed
    /// TBox — the OWL analogue of `rdfs::emit_consequences` (see the note on the px
    /// fall-through this mirrors).
    fn emit_owl(&self, [s, p, o]: [Id; 3], out: &mut Vec<[Id; 3]>) {
        let v = &self.v;
        if p == v.ty {
            if let Some(ds) = self.sc_closure.get(&o) {
                out.extend(ds.iter().map(|&d| [s, v.ty, d]));
            }
            return;
        }
        if p == self.ow.different_from {
            // owl::pre_monotone adds the symmetric edge to the base before the closure, so
            // both the mirror and the mirror's own consequences are part of this emission.
            out.push([o, p, s]);
            self.emit_std([o, p, s], out);
        }
        self.emit_std([s, p, o], out);
    }

    /// The plain-edge emission (everything except the rdf:type branch / differentFrom mirror).
    fn emit_std(&self, [s, p, o]: [Id; 3], out: &mut Vec<[Id; 3]>) {
        let v = &self.v;
        if self.px_active {
            // px-absent (e.g. a domain/range-only property): fall through to the identity
            // orientation — plain RDFS emission, matching the fixed batch path
            // (`rdfs::emit_consequences`; regression test
            // `prop_expand_keeps_domain_range_only_properties`).
            let entries: &[(Id, bool)] = self.px.get(&p).map_or(&[], |e| e);
            let identity = [(p, false)];
            let entries = if entries.is_empty() { &identity[..] } else { entries };
            for &(r, swap) in entries {
                let (rs, ro) = if swap { (o, s) } else { (s, o) };
                if r != p || swap {
                    out.push([rs, r, ro]);
                }
                if let Some(cs) = self.dom_used.get(&r) {
                    out.extend(cs.iter().map(|&c| [rs, v.ty, c]));
                }
                if let Some(cs) = self.rng_used.get(&r) {
                    out.extend(cs.iter().map(|&c| [ro, v.ty, c]));
                }
            }
        } else {
            if let Some(qs) = self.sp_closure.get(&p) {
                out.extend(qs.iter().map(|&q| [s, q, o]));
            }
            if let Some(cs) = self.dom_used.get(&p) {
                out.extend(cs.iter().map(|&c| [s, v.ty, c]));
            }
            if let Some(cs) = self.rng_used.get(&p) {
                out.extend(cs.iter().map(|&c| [o, v.ty, c]));
            }
        }
    }

    /// [`emit_owl`] over a slice (parallel for large inputs, mirroring `rdfs::sweep`).
    #[cfg(feature = "parallel")]
    fn count_sweep(&self, triples: &[[Id; 3]]) -> Vec<[Id; 3]> {
        use rayon::prelude::*;
        const PAR_THRESHOLD: usize = 4096; // not-a-limit: parallelism (a threshold, no cut)
        if triples.len() < PAR_THRESHOLD {
            let mut out = Vec::new();
            for &t in triples {
                self.emit_owl(t, &mut out);
            }
            return out;
        }
        triples
            .par_iter()
            .fold(Vec::new, |mut acc, &t| {
                self.emit_owl(t, &mut acc);
                acc
            })
            .reduce(Vec::new, |mut a, mut b| {
                a.append(&mut b);
                a
            })
    }
    #[cfg(not(feature = "parallel"))]
    fn count_sweep(&self, triples: &[[Id; 3]]) -> Vec<[Id; 3]> {
        let mut out = Vec::new();
        for &t in triples {
            self.emit_owl(t, &mut out);
        }
        out
    }

    /// The transitive layer: per transitive property, the transitive closure of its effective
    /// edge set (e0 ∪ inflow from other transitive properties' closures), to a fixpoint across
    /// properties. Cost is proportional to the transitive subgraph, never the whole base.
    fn compute_virtual(&self) -> FxHashSet<[Id; 3]> {
        let mut order: Vec<Id> = self.transitive.iter().copied().collect();
        order.sort_unstable();
        let mut edges: FxHashMap<Id, FxHashSet<(Id, Id)>> = FxHashMap::default();
        for &r in &order {
            edges.insert(r, self.e0.get(&r).map(|m| m.keys().copied().collect()).unwrap_or_default());
        }
        loop {
            let mut changed = false;
            for &r in &order {
                let closed = tc_pairs(&edges[&r]);
                if closed.len() != edges[&r].len() {
                    changed = true;
                }
                let mut transfers: Vec<(Id, (Id, Id))> = Vec::new();
                if let Some(tr) = self.trans_transfer.get(&r) {
                    for &(r2, swap) in tr {
                        for &(x, z) in &closed {
                            transfers.push((r2, if swap { (z, x) } else { (x, z) }));
                        }
                    }
                }
                edges.insert(r, closed);
                for (r2, e) in transfers {
                    if edges.entry(r2).or_default().insert(e) {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let mut out = FxHashSet::default();
        for (r, es) in edges {
            out.extend(es.into_iter().map(|(x, z)| [x, r, z]));
        }
        out
    }

    /// Recompute the transitive layer and apply the (usually tiny) diff to the counts: each
    /// entering/leaving layer fact adjusts its own +1 support and its emission multiset.
    fn refresh_virtual(&mut self) {
        let new_virtual = self.compute_virtual();
        let added: Vec<[Id; 3]> = new_virtual.difference(&self.virtual_facts).copied().collect();
        let removed: Vec<[Id; 3]> = self.virtual_facts.difference(&new_virtual).copied().collect();
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let mut inc_emit = self.count_sweep(&added);
        inc_emit.extend(added.iter().copied());
        for t in inc_emit {
            *self.counts.entry(t).or_insert(0) += 1;
        }
        let mut dec_emit = self.count_sweep(&removed);
        dec_emit.extend(removed.iter().copied());
        for t in dec_emit {
            self.decrement(t);
        }
        self.virtual_facts = new_virtual;
    }

    fn decrement(&mut self, t: [Id; 3]) {
        match self.counts.get_mut(&t) {
            Some(c) if *c > 1 => *c -= 1,
            Some(_) => {
                self.counts.remove(&t);
            }
            None => debug_assert!(
                false,
                "OWL derivation-count underflow: decremented a consequence never counted"
            ),
        }
    }

    /// Update the transitive layer's effective-edge multisets for a delta (sign = +1 insert,
    /// -1 delete). Returns whether any multiset changed at the SET level (layer refresh due).
    fn apply_e0(&mut self, delta: &[[Id; 3]], positive: bool) -> bool {
        let mut touched = false;
        for &[s, p, o] in delta {
            if p == self.v.ty {
                continue;
            }
            let Some(feeds) = self.inflow.get(&p) else { continue };
            for &(r, swap) in feeds {
                let e = if swap { (o, s) } else { (s, o) };
                let m = self.e0.entry(r).or_default();
                if positive {
                    let c = m.entry(e).or_insert(0);
                    *c += 1;
                    if *c == 1 {
                        touched = true;
                    }
                } else {
                    match m.get_mut(&e) {
                        Some(c) if *c > 1 => *c -= 1,
                        Some(_) => {
                            m.remove(&e);
                            touched = true;
                        }
                        None => debug_assert!(false, "transitive-layer e0 underflow"),
                    }
                }
            }
        }
        touched
    }

    /// Insert base triples; the closure is updated incrementally in the counting modes (one
    /// emission sweep over the delta + a transitive-layer refresh when touched). Returns the
    /// number of triples actually added to the base. TBox / axiom-typing / occurrence-guarded
    /// deltas, and any mutation in fallback mode, re-materialize (see module notes).
    pub fn insert(&mut self, dict: &mut Dict, triples: &[[Id; 3]]) -> usize {
        let mut added: Vec<[Id; 3]> = Vec::with_capacity(triples.len());
        let mut rebuild = false;
        for &t in triples {
            if self.base.insert(t) {
                rebuild |= self.triggers_rebuild(&t);
                added.push(t);
            }
        }
        if added.is_empty() {
            return 0;
        }
        if rebuild || self.mode == OwlMode::Fallback {
            self.rematerialize(dict);
            return added.len();
        }
        #[cfg(feature = "explain")]
        self.explain.add_triples(&added);
        for t in self.count_sweep(&added) {
            *self.counts.entry(t).or_insert(0) += 1;
        }
        if self.mode == OwlMode::CountingFixpoint && self.apply_e0(&added, true) {
            self.refresh_virtual();
        }
        added.len()
    }

    /// Delete base triples; exact counting makes deletion as cheap as insertion (no
    /// overdelete/rederive pass). Triples not currently asserted — including derived-only
    /// facts — are ignored. Returns the number of triples actually removed from the base.
    pub fn delete(&mut self, dict: &mut Dict, triples: &[[Id; 3]]) -> usize {
        let mut removed: Vec<[Id; 3]> = Vec::with_capacity(triples.len());
        let mut rebuild = false;
        for t in triples {
            if self.base.remove(t) {
                rebuild |= self.triggers_rebuild(t);
                removed.push(*t);
            }
        }
        if removed.is_empty() {
            return 0;
        }
        if rebuild || self.mode == OwlMode::Fallback {
            self.rematerialize(dict);
            return removed.len();
        }
        #[cfg(feature = "explain")]
        self.explain.remove_triples(&removed);
        for t in self.count_sweep(&removed) {
            self.decrement(t);
        }
        if self.mode == OwlMode::CountingFixpoint && self.apply_e0(&removed, false) {
            self.refresh_virtual();
        }
        removed.len()
    }

    /// Is `t` in the materialized closure (asserted or derived)?
    pub fn contains(&self, t: &[Id; 3]) -> bool {
        if self.mode == OwlMode::Fallback {
            return self.fallback_closure.contains(t);
        }
        self.base.contains(t) || self.counts.contains_key(t) || self.schema_facts.contains(t)
    }

    /// The full materialized closure (base ∪ derived), deduplicated and sorted — identical as
    /// a set to running [`crate::materialize_owl_rl`] from scratch on the current base (or,
    /// for a `with_reify_mode` graph, `materialize_owl_rl_reify` in that same mode).
    pub fn closure(&self) -> Vec<[Id; 3]> {
        let mut set: FxHashSet<[Id; 3]> = if self.mode == OwlMode::Fallback {
            self.fallback_closure.clone()
        } else {
            let mut s = self.base.clone();
            s.extend(self.counts.keys().copied());
            s.extend(self.schema_facts.iter().copied());
            s
        };
        set.extend(self.base.iter().copied());
        let mut out: Vec<[Id; 3]> = set.into_iter().collect();
        out.sort_unstable();
        out
    }

    /// Number of triples in the closure.
    pub fn len(&self) -> usize {
        if self.mode == OwlMode::Fallback {
            return self.fallback_closure.len();
        }
        let mut n = self.base.len();
        n += self.counts.keys().filter(|t| !self.base.contains(*t)).count();
        n += self
            .schema_facts
            .iter()
            .filter(|t| !self.base.contains(*t) && !self.counts.contains_key(*t))
            .count();
        n
    }

    /// Is the closure empty?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of *asserted* (base) triples.
    pub fn base_len(&self) -> usize {
        self.base.len()
    }

    /// Iterate the *asserted* (base) triples (unsorted).
    pub fn base_triples(&self) -> impl Iterator<Item = [Id; 3]> + '_ {
        self.base.iter().copied()
    }

    /// The active maintenance regime (telemetry; re-decided at every rebuild).
    pub fn mode(&self) -> OwlMode {
        self.mode
    }

    /// Kern `quoted-triples` (sq-afun3): the reify bridge mode this graph maintains —
    /// fixed at construction ([`crate::ReifyMode::Bridge`] for
    /// [`MaterializedOwlGraph::new`]), never re-decided by a rebuild.
    #[cfg(feature = "quoted-triples")]
    pub fn reify_mode(&self) -> crate::reify::ReifyMode {
        self.reify_mode
    }

    /// How many times a mutation fell back to full re-materialization (TBox mutations,
    /// occurrence-guarded deltas, and every mutation while in [`OwlMode::Fallback`]).
    pub fn full_rebuilds(&self) -> usize {
        self.rebuilds
    }
}

/// px entries for `q`, defaulting to the empty slice.
fn px_entries(px: &FxHashMap<Id, Vec<(Id, bool)>>, q: Id) -> &[(Id, bool)] {
    static EMPTY: [(Id, bool); 0] = [];
    match px.get(&q) {
        Some(v) => v.as_slice(),
        None => &EMPTY,
    }
}

/// Transitive closure of a set of `(from, to)` pairs: [`transitive_closure`] over the
/// adjacency, flattened back to pairs in adjacency-key order.
fn tc_pairs(pairs: &FxHashSet<(Id, Id)>) -> FxHashSet<(Id, Id)> {
    let mut adj: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    for &(s, o) in pairs {
        adj.entry(s).or_default().push(o);
    }
    let mut out: FxHashSet<(Id, Id)> = FxHashSet::default();
    for_each_reachable(&adj, |src, seen| out.extend(seen.iter().map(|&n| (src, n))));
    out
}

// ════════════════════════════════════════════════════════════════════════════════════════
// Incremental N3 maintenance — stratified rules
// ════════════════════════════════════════════════════════════════════════════════════════
//
// Extends the counting approach to Notation3 forward rules (`{ premise } => { conclusion }`).
// Unlike RDFS/OWL the rule set is USER-SUPPLIED, so whether it can be maintained is decided
// by ANALYSIS of the parsed rules (once, at construction):
//
// * **Counting** (the incremental path) requires:
//   - forward rules only (no `<=`/log:isImpliedBy);
//   - plain premise/conclusion atoms with GROUND IRI predicates and Iri/Lit/Var terms
//     (no blanks — conclusion blanks are existentials minted fresh per firing, which breaks
//     the insert/delete emission symmetry counting needs);
//   - builtins from a verified-parity whitelist: `log:uri`, `log:equalTo`/`notEqualTo`,
//     `string:concatenation`, `string:scrape`, `string:encodeForUri` (each mirrors the
//     engine's evaluation exactly — see `eval_n3_builtin`), with their inputs bound by the
//     rest of the premise; any other SWAP-vocabulary predicate (math:/list:/time:/other
//     log:/string:) disqualifies;
//   - negation as failure ONLY in the engine's documented store-scoped idiom — `?UNSCOPED
//     log:notIncludes { pattern }` whose subject is a variable that the rule uses for nothing
//     but such scopes — and only where no negated predicate depends on the negating rule's conclusions.
//
// * **Order**: `n3::strata::maintenance_order` groups the rules into the strongly connected
//   components of the dependency graph the batch engine stratifies by, dependencies first. A
//   mutation is carried through them once, as the closure's net change so far (`N3Delta`:
//   facts gained and facts lost). When a component is reached, everything it reads is final,
//   in joins and under negation alike, and the old closure is still readable as the new one
//   minus the gains plus the losses. So a gain below can retract above (it now matches a
//   guard) and a loss below can add above, whichever way the base changed.
//
// * **Counting** maintains the rules that read nothing they conclude: per derived fact, the
//   number of rule firings, a firing being a binding of the joins that every guard permits.
//   The change of that number is computed exactly with the classic delta-rewriting (one join
//   on a changed fact, the joins before it over the old closure, the rest over the new one),
//   plus the old bindings whose guards changed their answer. Where to look for those comes
//   from matching the changed facts with the atoms under each guard.
//
// * **Delete-and-rederive** maintains a recursive component (a "layer"), where a count could
//   rest on itself: facts whose firing lost a join or a guard's permission are taken out
//   transitively, those that one firing over the rest still concludes are put back, and the
//   additions are chased semi-naively. The facts it holds (`layered`) entered while neither
//   the base nor a count supported them; asserting one, or retracting an asserted one it can
//   derive, hands ownership over without the closure changing.
//
// * Everything else runs in **fallback mode**: every effective mutation re-materializes by
//   serializing the base back to N3 and running [`crate::reason_n3_terms`] (always correct,
//   just not incremental). Fallback is also entered at RUNTIME (sticky, with the reason
//   recorded) if evaluation meets data the parity whitelist does not cover — e.g.
//   `string:concatenation` over decimal/double literals or rdf:first/rest data lists —
//   and per-rebuild if `log:implies` is asserted as DATA (the engine would parse it as a
//   rule; the analysis only sees the construction-time rule set).
//
// The closure always equals a from-scratch engine run on (rules ∪ current base): the
// differential property tests (tests/incremental_n3_prop.rs for fixed rule sets,
// tests/incremental_n3_stratified.rs for random stratified ones) assert exactly that after
// every random edit batch.
//
// * **Closure limits** (GH #6854): the graph's `ClosureLimits` (`with_limits`) bound the
//   counting path too. Each builtin substitutes through `bounded::substitute` and sizes
//   its result with the text engine's checkpoint before building it (conclusions are
//   simple terms and build nothing new); each wave of components that changes the closure,
//   and each round of a layer's fixpoint, is one round of a `ClosureRounds` allowance. A term refused
//   for its size, or a spent allowance, reaches the cut checkpoint as
//   `FullRebuild::Refused`, and the graph rebuilds through the batch engine under the same
//   limits (which refuses, failing the graph closed, or — near a round, fact or join-row
//   boundary, where the two schedules differ — returns its closure). Each wave and layer
//   round also gets a `JoinWork` allowance (`max_join_rows`, GH #6938) that `n3_fire` and
//   the guard check charge per binding row and per firing. tests/
//   incremental_n3_closure_limits.rs checks the two agree at every term-size limit it
//   sweeps, through construction, insert and delete.

use crate::n3::{bounded, parser as n3p, Term as N3Term};
use std::cell::Cell;
use std::rc::Rc;

const SWAP_NS: &str = "http://www.w3.org/2000/10/swap/";
const N3_LOG: &str = "http://www.w3.org/2000/10/swap/log#";
const N3_STR: &str = "http://www.w3.org/2000/10/swap/string#";
const N3_XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const N3_RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
const N3_RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";

/// Maintenance regime of a [`MaterializedN3Graph`] (decided by rule analysis + base scan).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum N3Mode {
    /// The rule set qualified for incremental maintenance (exact counting, and
    /// delete-and-rederive for recursive rules), stratified `log:notIncludes` included.
    Counting,
    /// Every mutation re-materializes through the batch N3 engine (reason recorded — see
    /// [`MaterializedN3Graph::fallback_reason`]).
    Fallback,
}

type NB = FxHashMap<String, N3Term>;

/// Facts + the lookup indexes premise joins need ((pred,subj)→objects, (pred,obj)→subjects,
/// pred→facts). The Term-level sibling of the engine's private `FactIndex`.
#[derive(Default)]
struct N3Index {
    all: FxHashSet<[N3Term; 3]>,
    pred: FxHashMap<N3Term, FxHashSet<[N3Term; 3]>>,
    ps: FxHashMap<(N3Term, N3Term), FxHashSet<N3Term>>,
    po: FxHashMap<(N3Term, N3Term), FxHashSet<N3Term>>,
}

/// Drop `v` from the bucket at `k`, and the bucket with its last value.
fn n3_unbucket<K: std::hash::Hash + Eq, V: std::hash::Hash + Eq>(
    map: &mut FxHashMap<K, FxHashSet<V>>,
    k: &K,
    v: &V,
) {
    if let Some(bucket) = map.get_mut(k) {
        bucket.remove(v);
        if bucket.is_empty() {
            map.remove(k);
        }
    }
}

impl N3Index {
    fn insert(&mut self, f: [N3Term; 3]) -> bool {
        if !self.all.insert(f.clone()) {
            return false;
        }
        self.pred.entry(f[1].clone()).or_default().insert(f.clone());
        let [s, p, o] = f;
        self.ps.entry((p.clone(), s.clone())).or_default().insert(o.clone());
        self.po.entry((p, o)).or_default().insert(s);
        true
    }
    fn remove(&mut self, f: &[N3Term; 3]) -> bool {
        if !self.all.remove(f) {
            return false;
        }
        let [s, p, o] = f;
        n3_unbucket(&mut self.pred, p, f);
        n3_unbucket(&mut self.ps, &(p.clone(), s.clone()), o);
        n3_unbucket(&mut self.po, &(p.clone(), o.clone()), s);
        true
    }
    fn contains(&self, f: &[N3Term; 3]) -> bool {
        self.all.contains(f)
    }
    fn matching(&self, [s, p, o]: &[N3Term; 3]) -> Vec<[N3Term; 3]> {
        self.candidates(s, p, o)
    }
    /// Candidate facts for an APPLIED pattern (predicate always ground per qualification).
    fn candidates(&self, s: &N3Term, p: &N3Term, o: &N3Term) -> Vec<[N3Term; 3]> {
        if self.all.is_empty() {
            return Vec::new();
        }
        let s_ground = !matches!(s, N3Term::Var(_));
        let o_ground = !matches!(o, N3Term::Var(_));
        if s_ground && o_ground {
            let f = [s.clone(), p.clone(), o.clone()];
            return if self.contains(&f) { vec![f] } else { Vec::new() };
        }
        if s_ground {
            let objects = self.ps.get(&(p.clone(), s.clone())).into_iter().flatten();
            return objects.map(|o| [s.clone(), p.clone(), o.clone()]).collect();
        }
        if o_ground {
            let subjects = self.po.get(&(p.clone(), o.clone())).into_iter().flatten();
            return subjects.map(|s| [s.clone(), p.clone(), o.clone()]).collect();
        }
        self.pred.get(p).into_iter().flatten().cloned().collect()
    }
    /// How many facts [`candidates`](Self::candidates) returns for a pattern with a variable
    /// subject.
    fn extent(&self, [_, p, o]: &[N3Term; 3]) -> usize {
        match o {
            N3Term::Var(_) => self.pred.get(p).map_or(0, FxHashSet::len),
            _ => self.po.get(&(p.clone(), o.clone())).map_or(0, FxHashSet::len),
        }
    }
}

/// The net change of the closure within one mutation: what it holds now and did not hold
/// before (`plus`), and what it held and does not hold now (`minus`).
#[derive(Default)]
struct N3Delta {
    plus: N3Index,
    minus: N3Index,
}

impl N3Delta {
    /// `f` just joined the closure, or left it.
    fn moved(&mut self, f: &[N3Term; 3], joined: bool) {
        let N3Delta { plus, minus } = self;
        let (into, undone) = if joined { (plus, minus) } else { (minus, plus) };
        if !undone.remove(f) {
            into.insert(f.clone());
        }
    }
}

/// The state of one propagation ([`MaterializedN3Graph::propagate`]).
struct N3Run {
    /// `None` while the closure is built from nothing: every firing is then a new one.
    delta: Option<N3Delta>,
    /// How often a fact joined or left the closure.
    moves: usize,
    unsupported: Cell<bool>,
    cuts: bounded::Truncation,
    work: bounded::JoinWork,
    rounds: bounded::ClosureRounds,
}

impl N3Run {
    fn cx<'a>(&'a self, index: &'a N3Index) -> N3Cx<'a> {
        N3Cx {
            index,
            delta: self.delta.as_ref(),
            unsupported: &self.unsupported,
            cuts: &self.cuts,
            work: &self.work,
        }
    }

    /// One more round, the closure now being `index`.
    fn round(&mut self, index: &N3Index) -> Result<(), String> {
        self.work.round();
        self.rounds.round(index.all.len(), &self.cuts)
    }

    /// Whether what was just evaluated is complete: `Err` when a term was refused for its
    /// size (and so not built) or the join work ran out, `Ok(false)` on unsupported data.
    fn complete(&self) -> Result<bool, String> {
        match self.cuts.refusal() {
            Some(refused) => Err(refused),
            None => Ok(!self.unsupported.get()),
        }
    }
}

/// The whitelisted builtins (each verified against the engine's implementation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum N3Builtin {
    /// `?iri log:uri ?text` whose subject the premise binds first: the IRI's text, an
    /// `xsd:string`.
    LogUri,
    /// `?iri log:uri ?text` that binds its subject: the IRI named by a literal of any
    /// datatype or language.
    LogUriOf,
    LogEq,
    LogNe,
    Concat,
    Scrape,
    EncodeForUri,
}

impl N3Builtin {
    /// Whether it can run once its subject / object variables are bound.
    fn ready(self, s_ready: bool, o_ready: bool) -> bool {
        match self {
            N3Builtin::LogEq | N3Builtin::LogNe => s_ready && o_ready,
            N3Builtin::LogUri => s_ready || o_ready,
            N3Builtin::LogUriOf => o_ready,
            N3Builtin::Concat | N3Builtin::Scrape | N3Builtin::EncodeForUri => s_ready,
        }
    }
}

#[derive(Clone)]
struct N3CompiledRule {
    /// Store joins, in premise order (the counting delta-rewriting partitions by position).
    plain: Vec<[N3Term; 3]>,
    builtins: Vec<(N3Builtin, N3Term, N3Term)>,
    /// `?UNSCOPED log:notIncludes { inner… }`: a binding passes iff NO inner conjunction has
    /// a match in the closure.
    guards: Vec<Vec<[N3Term; 3]>>,
    conclusions: Vec<[N3Term; 3]>,
    /// The variables the store joins bind.
    plain_vars: FxHashSet<String>,
}

/// A recursive component is rebuilt once a mutation has taken out more than one in this many
/// of its facts.
const N3_LAYER_KEEP: usize = 4;

/// One step of a maintenance pass ([`crate::n3::strata::maintenance_order`]): everything its
/// rules read is final when it is reached.
struct N3Step {
    /// The rules of a recursive component, restricted to the conclusions that feed it.
    layer: Vec<N3CompiledRule>,
    /// Patterns over every fact `layer` concludes, each once.
    layer_heads: FxHashSet<[N3Term; 3]>,
    /// Conclusions no rule of the step reads, maintained by counting.
    counted: Vec<N3CompiledRule>,
    wave: usize,
}

struct N3Compiled {
    steps: Vec<N3Step>,
    /// Does any rule negate (a `log:notIncludes` guard)?
    negates: bool,
}

/// An N3-rule-materialized fact set maintained **incrementally** under base inserts and
/// deletes — the N3 sibling of [`MaterializedGraph`] / [`MaterializedOwlGraph`], operating at
/// the [`Term`](crate::n3::Term) level. Near a closure limit an incremental update can
/// succeed even when a batch run would fail. See [`with_limits`](Self::with_limits).
///
/// A rules document that negates through a dependency cycle is refused by
/// [`new`](Self::new). When base data makes the batch engine refuse the document later
/// (a negation cycle inside a nested `log:conclusion` / `log:supports` closure over base
/// formulas, or a closure past its [`ClosureLimits`](crate::n3::ClosureLimits), see
/// [`with_limits`](Self::with_limits)), the closure fails closed to the base facts alone
/// and [`stratification_warning`](Self::stratification_warning) says why.
pub struct MaterializedN3Graph {
    rules_src: String,
    compiled: Option<Rc<N3Compiled>>,
    /// Why the RULES disqualified from counting (None when `compiled` is Some).
    disqualified: Option<String>,
    /// Sticky runtime disqualification: evaluation met data outside the builtin-parity
    /// whitelist; every rebuild stays in fallback (always correct).
    data_fallback: Option<String>,
    /// NON-sticky fallback cause: the base currently contains `log:implies`-family
    /// triples (rules-as-data), which the batch engine would parse as RULES, so counting is
    /// forced off this rematerialize. Recomputed every `rematerialize`; cleared when the
    /// implies-data is removed and counting resumes. Keeps `fallback_reason()`'s
    /// `None ⇔ counting active` contract exact for this cause. See review 1868.
    data_rule_fallback: Option<String>,
    /// Non-sticky: formula values with variables in the current base need batch emission.
    data_formula_fallback: Option<String>,
    /// NON-sticky fallback cause: the last counting run recorded a cut and the rules
    /// negate, or passed a closure limit, so the checkpoint ([`cut_gate`]) handed the
    /// rebuild to the checked engine. Recomputed every `rematerialize`.
    cut_fallback: Option<String>,
    base: FxHashSet<[N3Term; 3]>,
    mode: N3Mode,
    counts: FxHashMap<[N3Term; 3], u32>,
    /// Current closure membership (base ∪ counted-derived ∪ layer-derived) + join indexes.
    index: N3Index,
    /// The facts the recursive layers hold in the closure. Each entered while nothing else
    /// supported it, and leaves when a firing it may rest on does, so none rests on itself.
    layered: FxHashSet<[N3Term; 3]>,
    fallback_closure: FxHashSet<[N3Term; 3]>,
    rebuilds: usize,
    /// The batch engine's stratification diagnostic from the last fallback rebuild.
    strat_warning: Option<String>,
    /// The cut record of the current closure ([`crate::n3::bounded`]). Every full
    /// rematerialization starts a fresh one, shared by all of its nested evaluations, and
    /// leaves it here; incremental inserts record into it. So a cut lasts only while the
    /// facts that caused it are present.
    cuts: crate::n3::bounded::Truncation,
    /// The namespace of the caller's blank labels inside the graph (GH #6775): a caller
    /// label `l` is held as `{base_ns}{l}`, fresh against every blank label of the rules
    /// document and never minted by the engine, so a caller's `_b1` never aliases the
    /// parser's `_b1` for a `[]`. Every other blank (the document's, the engine's) is shown
    /// to the caller as `{N3_GRAPH_BLANK}{label}`. Facts cross the API boundary through
    /// [`Self::inward`] and [`Self::outward`] only.
    base_ns: String,
    /// The table of documents the rules parse at run time (`log:parsedAsN3`), kept for the
    /// graph's whole life and shared by every rebuild and proof re-derivation, so a
    /// runtime-parsed blank keeps its label (and the caller its handle on it) across
    /// mutations: an inserted fact naming that blank never moves the table's prefix.
    runtime_docs: crate::n3::RuntimeDocs,
    /// The closure allowance every run of the graph gets ([`Self::with_limits`]).
    limits: crate::n3::ClosureLimits,
}

/// The reserved label space in which [`MaterializedN3Graph`] shows the blank nodes that
/// are not the caller's (the rules document's, the engine's): `_:x` in the rules is
/// `__d.x` to the caller, so it never reads as the caller's own `x`.
pub const N3_GRAPH_BLANK: &str = "__d.";

/// `t` with `f` applied to every blank label (recursing into lists, formulae and quoted
/// triples), or `None` when `f` changes none: a term without blank nodes costs no
/// allocation.
fn map_blank_labels(t: &N3Term, f: &impl Fn(&str) -> Option<String>) -> Option<N3Term> {
    fn row(r: &[N3Term; 3], f: &impl Fn(&str) -> Option<String>) -> Option<[N3Term; 3]> {
        let m: [Option<N3Term>; 3] = [0, 1, 2].map(|i| map_blank_labels(&r[i], f));
        if m.iter().all(Option::is_none) {
            return None;
        }
        let [a, b, c] = m;
        Some([
            a.unwrap_or_else(|| r[0].clone()),
            b.unwrap_or_else(|| r[1].clone()),
            c.unwrap_or_else(|| r[2].clone()),
        ])
    }
    match t {
        N3Term::Blank(l) => f(l).map(N3Term::Blank),
        N3Term::List(ms) => {
            let m: Vec<Option<N3Term>> = ms.iter().map(|x| map_blank_labels(x, f)).collect();
            if m.iter().all(Option::is_none) {
                return None;
            }
            Some(N3Term::List(
                m.into_iter().zip(ms).map(|(n, o)| n.unwrap_or_else(|| o.clone())).collect(),
            ))
        }
        N3Term::Formula(ts) => {
            let m: Vec<Option<[N3Term; 3]>> = ts.iter().map(|r| row(r, f)).collect();
            if m.iter().all(Option::is_none) {
                return None;
            }
            Some(N3Term::Formula(
                m.into_iter().zip(ts).map(|(n, o)| n.unwrap_or_else(|| o.clone())).collect(),
            ))
        }
        N3Term::Triple(tr) => row(tr, f).map(|r| N3Term::Triple(Box::new(r))),
        _ => None,
    }
}

/// Which closure a premise reads while a mutation is carried through the rules.
#[derive(Clone, Copy)]
enum N3View {
    /// The closure before the mutation.
    Old,
    /// The closure as maintained so far (final for everything below the current step).
    New,
}

struct N3Cx<'a> {
    index: &'a N3Index,
    /// The mutation's net change so far; `None` while the closure is built from nothing.
    delta: Option<&'a N3Delta>,
    /// Set when evaluation meets data the parity whitelist does not cover.
    unsupported: &'a Cell<bool>,
    /// The graph's cut record ([`crate::n3::bounded::Truncation`]). Kept apart from
    /// `unsupported`: a cut changes no result, so it never switches the evaluation path.
    cuts: &'a crate::n3::bounded::Truncation,
    /// The round's join-work allowance ([`bounded::JoinWork`]), refused on `cuts`.
    work: &'a bounded::JoinWork,
}

impl N3Cx<'_> {
    fn candidates(&self, s: &N3Term, p: &N3Term, o: &N3Term, view: N3View) -> Vec<[N3Term; 3]> {
        let mut out = self.index.candidates(s, p, o);
        if let (N3View::Old, Some(d)) = (view, self.delta) {
            out.retain(|f| !d.plus.contains(f));
            out.extend(d.minus.candidates(s, p, o));
        }
        out
    }
}

fn n3_apply(t: &N3Term, b: &NB) -> N3Term {
    match t {
        N3Term::Var(v) => b.get(v).cloned().unwrap_or_else(|| t.clone()),
        N3Term::List(ms) => N3Term::List(ms.iter().map(|m| n3_apply(m, b)).collect()),
        N3Term::Formula(ts) => N3Term::Formula(
            ts.iter()
                .map(|r| [n3_apply(&r[0], b), n3_apply(&r[1], b), n3_apply(&r[2], b)])
                .collect(),
        ),
        _ => t.clone(),
    }
}

fn n3_unify(pat: &N3Term, val: &N3Term, b: &mut NB) -> bool {
    match pat {
        N3Term::Var(v) if !crate::n3::quoted_universal(v) => match b.get(v) {
            Some(bound) => bound == val,
            None => {
                b.insert(v.clone(), val.clone());
                true
            }
        },
        _ => pat == val,
    }
}

fn n3_unify_atom(pat: &[N3Term; 3], fact: &[N3Term; 3], b: &NB) -> Option<NB> {
    let mut nb = b.clone();
    for k in [1, 2, 0] {
        if !n3_unify(&pat[k], &fact[k], &mut nb) {
            return None;
        }
    }
    Some(nb)
}

/// Does the guard's inner conjunction match anywhere in `view` (under `b`; inner free
/// variables are wildcards, bindings never leak — the engine's notIncludes semantics)?
fn n3_guard_matches(inner: &[[N3Term; 3]], cx: &N3Cx, b: &NB, view: N3View) -> bool {
    let mut binds = vec![b.clone()];
    for pat in inner {
        let mut next = Vec::new();
        for bb in &binds {
            let (s, o) = (n3_apply(&pat[0], bb), n3_apply(&pat[2], bb));
            for f in cx.candidates(&s, &pat[1], &o, view) {
                if let Some(nb) = n3_unify_atom(pat, &f, bb) {
                    // A spent allowance refuses the run; the guard's answer is then moot.
                    if !cx.work.charge(1, cx.cuts) {
                        return false;
                    }
                    next.push(nb);
                }
            }
        }
        binds = next;
        if binds.is_empty() {
            return false;
        }
    }
    true
}

/// Does no guard of `rule` match in `view` under `b`?
fn n3_permitted(rule: &N3CompiledRule, cx: &N3Cx, b: &NB, view: N3View) -> bool {
    !rule.guards.iter().any(|inner| n3_guard_matches(inner, cx, b, view))
}

/// Evaluate one whitelisted builtin under `b`; `None` ⇒ the premise fails for this binding.
/// Mirrors the engine's `eval_binder` (log:uri), `eval_builtin` (log:equalTo/notEqualTo) and
/// `eval_functional` (concatenation/scrape/encodeForUri) EXACTLY for the data shapes the
/// whitelist covers; anything outside (numeric-literal concatenation beyond integers,
/// rdf:first/rest data lists as functional subjects) flags `unsupported` — the caller falls
/// back to the batch engine, which handles them all.
///
/// Every term it builds passes the text engine's term-size checkpoint first (GH #6854): the
/// subject and object are substituted through [`bounded::substitute`], which sizes a list
/// (a builtin's argument list) from the borrowed terms before building it, and each result
/// is sized from its borrowed inputs ([`crate::n3::counted_result_refused`],
/// [`crate::n3::uri_refused`]). A term past `run`'s `max_term_bytes` is not built: the
/// premise fails for this binding and the refusal is recorded on `run`, which the cut
/// checkpoint reads ([`cut_gate::checkpoint`]) and hands to the checked engine.
fn eval_n3_builtin(
    op: N3Builtin,
    s: &N3Term,
    o: &N3Term,
    b: &NB,
    unsupported: &Cell<bool>,
    run: &bounded::Truncation,
) -> Option<NB> {
    use crate::n3::{counted_result_refused, uri_refused, CountedFunc};
    let sv = bounded::substitute(s, b, run)?;
    match op {
        N3Builtin::LogEq => (sv == bounded::substitute(o, b, run)?).then(|| b.clone()),
        N3Builtin::LogNe => (sv != bounded::substitute(o, b, run)?).then(|| b.clone()),
        N3Builtin::LogUri | N3Builtin::LogUriOf => {
            let ov = bounded::substitute(o, b, run)?;
            let mut nb = b.clone();
            match (&sv, &ov) {
                (N3Term::Iri(i), _) if op == N3Builtin::LogUri => {
                    if uri_refused(run, run, i, true) {
                        return None;
                    }
                    let lit = N3Term::Lit(i.clone(), N3_XSD_STRING.into(), None);
                    n3_unify(o, &lit, &mut nb).then_some(nb)
                }
                (_, N3Term::Lit(v, dt, lang))
                    if op == N3Builtin::LogUriOf || (dt == N3_XSD_STRING && lang.is_none()) =>
                {
                    if uri_refused(run, run, v, false) {
                        return None;
                    }
                    n3_unify(s, &N3Term::Iri(v.clone()), &mut nb).then_some(nb)
                }
                _ => None,
            }
        }
        N3Builtin::Concat => {
            let N3Term::List(ms) = &sv else {
                // The engine would walk an rdf:first/rest data list here.
                if matches!(sv, N3Term::Iri(_) | N3Term::Blank(_)) {
                    unsupported.set(true);
                }
                return None;
            };
            if counted_result_refused(run, CountedFunc::Concat, ms) {
                return None;
            }
            let mut out = String::new();
            for m in ms {
                match m {
                    N3Term::Lit(v, dt, _) => {
                        match dt.strip_prefix("http://www.w3.org/2001/XMLSchema#") {
                            Some("boolean") => out
                                .push_str(if v == "0" || v == "false" { "false" } else { "true" }),
                            Some("integer") => match v.trim().parse::<i128>() {
                                Ok(i) => out.push_str(&i.to_string()),
                                // Past i128: the canonical value string, computed on the
                                // digits (exact); an unparsable integer keeps its lexical
                                // form, as the engine's concatenation does.
                                // not-a-cut: exact-on-digits
                                Err(_) => out.push_str(
                                    &crate::n3::big_numeral_canonical(v)
                                        .unwrap_or_else(|| v.clone()),
                                ),
                            },
                            Some("decimal" | "float" | "double") => {
                                // Engine: canonical numeric value string (scaled-decimal
                                // normalization) — outside the parity whitelist.
                                unsupported.set(true);
                                return None;
                            }
                            _ => out.push_str(v),
                        }
                    }
                    N3Term::Iri(i) => out.push_str(i),
                    _ => return None,
                }
            }
            let lit = N3Term::Lit(out, N3_XSD_STRING.into(), None);
            let mut nb = b.clone();
            n3_unify(o, &lit, &mut nb).then_some(nb)
        }
        N3Builtin::Scrape => {
            let N3Term::List(ms) = &sv else {
                if matches!(sv, N3Term::Iri(_) | N3Term::Blank(_)) {
                    unsupported.set(true);
                }
                return None;
            };
            if ms.len() != 2 {
                return None;
            }
            let (N3Term::Lit(text, _, _), N3Term::Lit(pat, _, _)) = (&ms[0], &ms[1]) else {
                return None;
            };
            if counted_result_refused(run, CountedFunc::Scrape, ms) {
                return None;
            }
            // A pattern the regex engine refuses is no match, as on the checked engine; the
            // cut is recorded on the graph's record and does not change the path.
            let re = bounded::settle(run, bounded::regex(pat, text, run))?;
            let cap = re.captures(text)?.get(1)?.as_str().to_string();
            let lit = N3Term::Lit(cap, N3_XSD_STRING.into(), None);
            let mut nb = b.clone();
            n3_unify(o, &lit, &mut nb).then_some(nb)
        }
        N3Builtin::EncodeForUri => {
            if matches!(sv, N3Term::Iri(_) | N3Term::Blank(_) | N3Term::List(_)) {
                // List subject (engine encodes the first member) / data list: out of parity.
                unsupported.set(true);
                return None;
            }
            let N3Term::Lit(v, _, _) = &sv else { return None };
            if counted_result_refused(run, CountedFunc::EncodeForUri, std::slice::from_ref(&sv)) {
                return None;
            }
            let lit = N3Term::Lit(crate::n3::encode_for_uri(v), N3_XSD_STRING.into(), None);
            let mut nb = b.clone();
            n3_unify(o, &lit, &mut nb).then_some(nb)
        }
    }
}

/// How one evaluation of a premise starts, and what its store joins read.
struct N3Start {
    /// The bindings it extends (of store-join variables only).
    from: NB,
    /// The store join `from` already matched. Joins before it (in premise order) read
    /// `before`, the others `after`.
    matched: Option<usize>,
    before: N3View,
    after: N3View,
}

impl N3Start {
    /// Every store join over `view`, extending `from`.
    fn over(view: N3View, from: NB) -> Self {
        N3Start { from, matched: None, before: view, after: view }
    }
}

/// Evaluate one rule's store joins and builtins, and its guards against `guards` when given.
///
/// EVALUATION order is dynamic — joins are commutative and each builtin is a relation over
/// its operands ([`N3Builtin`]), so the binding set is unchanged — to keep each step
/// anchored: any ready builtin first, then greedily the most-bound store join; guards (pure
/// filters over bound variables) run last, which is where the engine's `order_premise` lands
/// them too. Without this, atoms placed before the matched one in premise order would
/// enumerate whole predicate extents per changed fact.
fn n3_fire(rule: &N3CompiledRule, cx: &N3Cx, start: N3Start, guards: Option<N3View>) -> Vec<NB> {
    let N3Start { from, matched, before, after } = start;
    // The row the matched join produced.
    if matched.is_some() && !cx.work.charge(1, cx.cuts) {
        return Vec::new();
    }
    let mut bound: FxHashSet<&str> =
        rule.plain_vars.iter().map(String::as_str).filter(|v| from.contains_key(*v)).collect();
    let mut binds: Vec<NB> = vec![from];
    let mut plain: Vec<usize> = (0..rule.plain.len()).filter(|i| Some(*i) != matched).collect();
    let mut builtins: Vec<&(N3Builtin, N3Term, N3Term)> = rule.builtins.iter().collect();
    while !binds.is_empty() {
        let ready = builtins
            .iter()
            .position(|(op, s, o)| op.ready(n3_bound(s, &bound), n3_bound(o, &bound)));
        if let Some(i) = ready {
            let (op, s, o) = builtins.remove(i);
            binds = binds
                .into_iter()
                .filter_map(|b| eval_n3_builtin(*op, s, o, &b, cx.unsupported, cx.cuts))
                .collect();
            n3_term_vars(s, &mut bound);
            n3_term_vars(o, &mut bound);
            continue;
        }
        // The most-bound join, the first of equals.
        let unbound = |i: usize| {
            let pat = &rule.plain[i];
            u8::from(!n3_bound(&pat[0], &bound)) + u8::from(!n3_bound(&pat[2], &bound))
        };
        let Some(k) = (0..plain.len()).min_by_key(|&k| unbound(plain[k])) else { break };
        let i = plain.remove(k);
        let pat = &rule.plain[i];
        let view = if matched.is_some_and(|m| i < m) { before } else { after };
        let mut next = Vec::new();
        for b in &binds {
            let (s, o) = (n3_apply(&pat[0], b), n3_apply(&pat[2], b));
            for f in cx.candidates(&s, &pat[1], &o, view) {
                if let Some(nb) = n3_unify_atom(pat, &f, b) {
                    // Each row is charged before it is kept, as the text engine does.
                    if !cx.work.charge(1, cx.cuts) {
                        return Vec::new();
                    }
                    next.push(nb);
                }
            }
        }
        binds = next;
        n3_term_vars(&pat[0], &mut bound);
        n3_term_vars(&pat[2], &mut bound);
    }
    if let Some(view) = guards {
        binds.retain(|b| n3_permitted(rule, cx, b, view));
    }
    // The firings [`n3_emit`] instantiates, charged before any is built.
    if !cx.work.charge(binds.len().saturating_mul(rule.conclusions.len()), cx.cuts) {
        return Vec::new();
    }
    binds
}

/// The distinct bindings `rule`'s store-join variables take when one of `patterns` matches
/// one of `facts`: where to look for the firings a change of those facts can touch.
fn n3_partials<'a>(
    rule: &N3CompiledRule,
    patterns: impl Iterator<Item = &'a [N3Term; 3]>,
    facts: &[&N3Index],
) -> Vec<NB> {
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for pat in patterns {
        for index in facts {
            for f in index.matching(pat) {
                let Some(mut b) = n3_unify_atom(pat, &f, &NB::default()) else { continue };
                b.retain(|v, _| rule.plain_vars.contains(v));
                if seen.insert(n3_binding_key(&b)) {
                    out.push(b);
                }
            }
        }
    }
    out
}

/// A binding as a hashable value.
fn n3_binding_key(b: &NB) -> Vec<(String, N3Term)> {
    let mut key: Vec<_> = b.iter().map(|(v, t)| (v.clone(), t.clone())).collect();
    key.sort_unstable_by(|x, y| x.0.cmp(&y.0));
    key
}

/// The bindings of `rule`'s store joins and builtins over `view` for which a changed fact
/// matches an atom under a guard, each once. The guards themselves are not evaluated.
fn n3_guard_changes(rule: &N3CompiledRule, cx: &N3Cx, view: N3View) -> Vec<NB> {
    let Some(d) = cx.delta else { return Vec::new() };
    let partials = n3_partials(rule, rule.guards.iter().flatten(), &[&d.plus, &d.minus]);
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for from in partials {
        for b in n3_fire(rule, cx, N3Start::over(view, from), None) {
            if seen.insert(n3_binding_key(&b)) {
                out.push(b);
            }
        }
    }
    out
}

/// The conclusions of every firing that matches a store join of `rule` with one of its
/// `facts` (given the join, at least those that match it): the joins before it read
/// `before`, those after it and the guards `after`.
fn n3_fire_on<F: std::borrow::Borrow<[N3Term; 3]>, I: IntoIterator<Item = F>>(
    rule: &N3CompiledRule,
    cx: &N3Cx,
    facts: impl Fn(&[N3Term; 3]) -> I,
    [before, after]: [N3View; 2],
    out: &mut Vec<[N3Term; 3]>,
) {
    for (i, pat) in rule.plain.iter().enumerate() {
        for f in facts(pat) {
            let Some(from) = n3_unify_atom(pat, f.borrow(), &NB::default()) else { continue };
            let start = N3Start { from, matched: Some(i), before, after };
            for b in n3_fire(rule, cx, start, Some(after)) {
                n3_emit(rule, &b, out);
            }
        }
    }
}

/// Ground conclusion instantiations of one full premise binding (non-ground conclusion atoms
/// are skipped, mirroring the engine's `ground_triple`).
fn n3_emit(rule: &N3CompiledRule, b: &NB, out: &mut Vec<[N3Term; 3]>) {
    for c in &rule.conclusions {
        let g = [n3_apply(&c[0], b), n3_apply(&c[1], b), n3_apply(&c[2], b)];
        if g.iter().all(N3Term::is_ground) {
            out.push(g);
        }
    }
}

// ---- rule analysis -----------------------------------------------------------------------

fn n3_pred_iri(t: &N3Term) -> Option<&str> {
    match t {
        N3Term::Iri(i) => Some(i.as_str()),
        _ => None,
    }
}

fn n3_whitelisted(p: &str) -> Option<N3Builtin> {
    if let Some(f) = p.strip_prefix(N3_LOG) {
        return match f {
            // [`n3_compile`] tells it apart from `LogUriOf`.
            "uri" => Some(N3Builtin::LogUri),
            "equalTo" => Some(N3Builtin::LogEq),
            "notEqualTo" => Some(N3Builtin::LogNe),
            _ => None,
        };
    }
    if let Some(f) = p.strip_prefix(N3_STR) {
        return match f {
            "concatenation" => Some(N3Builtin::Concat),
            "scrape" => Some(N3Builtin::Scrape),
            "encodeForUri" => Some(N3Builtin::EncodeForUri),
            _ => None,
        };
    }
    None
}

/// Is this term shape allowed in a plain (join) atom / conclusion atom position?
fn n3_simple_term(t: &N3Term) -> bool {
    matches!(t, N3Term::Iri(_) | N3Term::Lit(..) | N3Term::Var(_))
}

/// Formula-scoped variables are values, as in the batch engine's `ground_triple`.
/// Variables outside formulas still make an inserted fact uninstantiated.
fn n3_fact_term(t: &N3Term) -> bool {
    match t {
        N3Term::Var(_) => false,
        N3Term::List(ms) => ms.iter().all(n3_fact_term),
        N3Term::Triple(tr) => tr.iter().all(n3_fact_term),
        _ => true,
    }
}

/// `n3_emit` requires recursive groundness even for a formula bound by a premise.
/// Only formulas containing variables need fallback; ground formula values still count.
fn n3_variable_formula(t: &N3Term) -> bool {
    match t {
        N3Term::Formula(_) => !t.is_ground(),
        N3Term::List(ms) => ms.iter().any(n3_variable_formula),
        N3Term::Triple(tr) => tr.iter().any(n3_variable_formula),
        _ => false,
    }
}

fn n3_term_vars<'t>(t: &'t N3Term, out: &mut FxHashSet<&'t str>) {
    match t {
        N3Term::Var(v) => {
            out.insert(v);
        }
        N3Term::List(ms) => ms.iter().for_each(|m| n3_term_vars(m, out)),
        N3Term::Formula(ts) => {
            ts.iter().for_each(|r| r.iter().for_each(|m| n3_term_vars(m, out)))
        }
        N3Term::Triple(tr) => tr.iter().for_each(|m| n3_term_vars(m, out)),
        _ => {}
    }
}

/// Are all variables of `t` among `bound`?
fn n3_bound(t: &N3Term, bound: &FxHashSet<&str>) -> bool {
    let mut vs = FxHashSet::default();
    n3_term_vars(t, &mut vs);
    vs.is_subset(bound)
}

fn n3_has_formula(t: &N3Term) -> bool {
    match t {
        N3Term::Formula(_) => true,
        N3Term::List(ms) => ms.iter().any(n3_has_formula),
        N3Term::Triple(tr) => tr.iter().any(n3_has_formula),
        _ => false,
    }
}

/// Mirror of the engine's `order_premise`, restricted to the categories the whitelist admits
/// (plain joins always ready and in order; comparisons need both sides; log:uri either side;
/// functional builtins the subject; guards the — never-produced — subject, so they run when
/// nothing else is ready, exactly like the engine).
fn n3_order_premise(premise: &[[N3Term; 3]]) -> Vec<[N3Term; 3]> {
    let is_scope = |p: &N3Term| {
        n3_pred_iri(p).is_some_and(|i| {
            matches!(i.strip_prefix(N3_LOG), Some("includes" | "notIncludes" | "supports"))
        })
    };
    let mut remaining: Vec<usize> = (0..premise.len()).collect();
    let mut produced = FxHashSet::default();
    let mut out = Vec::new();
    while !remaining.is_empty() {
        let ready = |i: usize| -> bool {
            let pat = &premise[i];
            let kind = n3_pred_iri(&pat[1]).and_then(n3_whitelisted);
            if kind.is_none() && !is_scope(&pat[1]) {
                return true; // join atom
            }
            let subj_ready = n3_bound(&pat[0], &produced);
            let obj_ready = n3_bound(&pat[2], &produced);
            match kind {
                Some(op) => op.ready(subj_ready, obj_ready),
                None => subj_ready, // scope op
            }
        };
        let pos = remaining.iter().position(|&i| ready(i)).unwrap_or(0);
        let i = remaining.remove(pos);
        for t in &premise[i] {
            n3_term_vars(t, &mut produced);
        }
        out.push(premise[i].clone());
    }
    out
}

fn n3_iri(ns: &str, frag: &str) -> String {
    let mut s = String::with_capacity(ns.len() + frag.len());
    s.push_str(ns);
    s.push_str(frag);
    s
}

/// Analyze + compile the parsed rules for the counting fast path (Err = the human-readable
/// disqualification reason; the graph then runs in fallback mode).
fn n3_compile(parsed: &n3p::Parsed) -> Result<N3Compiled, String> {
    if !parsed.backward_rules.is_empty() {
        return Err("backward (<=) rules present".into());
    }
    let not_includes = n3_iri(N3_LOG, "notIncludes");
    let mut compiled: Vec<N3CompiledRule> = Vec::new();
    for (rix, rule) in parsed.rules.iter().enumerate() {
        // A premise's own universal (GH #6882) needs the batch engine's firing check.
        if crate::n3::premise_universals(&rule.premise).is_some() {
            return Err(format!(
                "rule {rix}: premise-local @forAll universal (matched by the batch engine)"
            ));
        }
        let ordered = n3_order_premise(&rule.premise);
        let mut plain: Vec<[N3Term; 3]> = Vec::new();
        let mut plain_vars = FxHashSet::default();
        let mut builtins = Vec::new();
        let mut guards = Vec::new();
        // The variables bound by the atoms before the current one, in the engine's order.
        let mut bound = FxHashSet::default();
        let mut guard_subject_vars: Vec<String> = Vec::new();
        for pat in &ordered {
            let Some(p) = n3_pred_iri(&pat[1]) else {
                return Err(format!("rule {rix}: variable/non-IRI predicate in premise"));
            };
            if let Some(mut op) = n3_whitelisted(p) {
                if n3_has_formula(&pat[0]) || n3_has_formula(&pat[2]) {
                    return Err(format!("rule {rix}: formula argument to builtin {p}"));
                }
                let [s_ready, o_ready] = [&pat[0], &pat[2]].map(|t| n3_bound(t, &bound));
                if op == N3Builtin::LogUri && !s_ready {
                    op = N3Builtin::LogUriOf;
                }
                if !op.ready(s_ready, o_ready) {
                    return Err(format!("rule {rix}: unbound input to builtin {p}"));
                }
                n3_term_vars(&pat[0], &mut bound);
                n3_term_vars(&pat[2], &mut bound);
                builtins.push((op, pat[0].clone(), pat[2].clone()));
                continue;
            }
            if p == not_includes {
                let N3Term::Var(sv) = &pat[0] else {
                    return Err(format!(
                        "rule {rix}: log:notIncludes with a non-variable subject \
                         (formula containment) is outside the counting profile"
                    ));
                };
                let N3Term::Formula(inner) = &pat[2] else {
                    return Err(format!("rule {rix}: log:notIncludes object is not a formula"));
                };
                if inner.is_empty() {
                    return Err(format!("rule {rix}: empty log:notIncludes pattern"));
                }
                for ia in inner {
                    let Some(ip) = n3_pred_iri(&ia[1]) else {
                        return Err(format!("rule {rix}: variable predicate inside notIncludes"));
                    };
                    if ip.starts_with(SWAP_NS) || ip == N3_RDF_FIRST || ip == N3_RDF_REST {
                        return Err(format!("rule {rix}: builtin inside notIncludes pattern"));
                    }
                    if !n3_simple_term(&ia[0]) || !n3_simple_term(&ia[2]) {
                        return Err(format!("rule {rix}: non-simple term inside notIncludes"));
                    }
                }
                guard_subject_vars.push(sv.clone());
                guards.push(inner.clone());
                continue;
            }
            if p.starts_with(SWAP_NS) || p == N3_RDF_FIRST || p == N3_RDF_REST {
                return Err(format!("rule {rix}: unsupported builtin predicate {p}"));
            }
            // Plain join atom.
            if !n3_simple_term(&pat[0]) || !n3_simple_term(&pat[2]) {
                return Err(format!(
                    "rule {rix}: non-simple term in join atom (blank/list/formula)"
                ));
            }
            for t in [&pat[0], &pat[2]] {
                n3_term_vars(t, &mut bound);
                n3_term_vars(t, &mut plain_vars);
            }
            plain.push(pat.clone());
        }
        // Firings are found from the store joins a change matches. A rule with no store join
        // (an empty premise, or builtins and guards only) needs the batch engine.
        // See reviews 1868 / 1884.
        if plain.is_empty() {
            return Err(format!(
                "rule {rix}: premise has no plain join atom (empty or builtin/guard-only premise) \
                 — outside the counting profile"
            ));
        }
        // The scope variable (?UNSCOPED) must stay unbound: it may only name scopes.
        let mut named = FxHashSet::default();
        for pat in &ordered {
            let scope = n3_pred_iri(&pat[1]) == Some(not_includes.as_str());
            pat.iter().skip(usize::from(scope)).for_each(|t| n3_term_vars(t, &mut named));
        }
        for c in &rule.conclusion {
            c.iter().for_each(|t| n3_term_vars(t, &mut named));
        }
        if let Some(sv) = guard_subject_vars.iter().find(|sv| named.contains(sv.as_str())) {
            return Err(format!(
                "rule {rix}: notIncludes subject {} is used elsewhere",
                crate::n3::serialize::display_lossy(&N3Term::Var(sv.clone()))
            ));
        }
        // Conclusions: simple ground-predicate atoms, no blanks (existentials).
        for c in &rule.conclusion {
            let Some(cp) = n3_pred_iri(&c[1]) else {
                return Err(format!("rule {rix}: variable/non-IRI predicate in conclusion"));
            };
            if cp.starts_with(SWAP_NS) {
                return Err(format!("rule {rix}: SWAP-vocabulary conclusion predicate {cp}"));
            }
            if !n3_simple_term(&c[0]) || !n3_simple_term(&c[2]) {
                return Err(format!(
                    "rule {rix}: non-simple conclusion term \
                     (blank-node existential / list / formula)"
                ));
            }
        }
        compiled.push(N3CompiledRule {
            plain,
            builtins,
            guards,
            conclusions: rule.conclusion.clone(),
            plain_vars: plain_vars.into_iter().map(str::to_owned).collect(),
        });
    }
    let negates = compiled.iter().any(|r| !r.guards.is_empty());
    let mut rules: Vec<Option<N3CompiledRule>> = compiled.into_iter().map(Some).collect();
    let steps = crate::n3::strata::maintenance_order(&parsed.rules)?
        .into_iter()
        .map(|component| {
            let mut step = N3Step {
                layer: Vec::new(),
                layer_heads: FxHashSet::default(),
                counted: Vec::new(),
                wave: component.wave,
            };
            for part in component.rules {
                let rule = rules[part.rule].take().expect("a rule is in one component");
                let heads = |own: bool| -> Vec<[N3Term; 3]> {
                    let of = rule.conclusions.iter().zip(&part.feeds_own);
                    of.filter(|&(_, &feeds)| feeds == own).map(|(c, _)| c.clone()).collect()
                };
                let (own, outside) = (heads(true), heads(false));
                let any = || N3Term::Var(String::new());
                step.layer_heads.extend(own.iter().map(|[_, p, o]| match o {
                    N3Term::Var(_) => [any(), p.clone(), any()],
                    _ => [any(), p.clone(), o.clone()],
                }));
                if !own.is_empty() {
                    step.layer.push(N3CompiledRule { conclusions: own, ..rule.clone() });
                }
                if !outside.is_empty() {
                    step.counted.push(N3CompiledRule { conclusions: outside, ..rule });
                }
            }
            step
        })
        .collect();
    Ok(N3Compiled { steps, negates })
}

/// Iterative Tarjan SCC; emitted in DEPENDENCY-FIRST (topological) order of the condensation.
pub(crate) fn n3_sccs(n: usize, edges: &FxHashMap<usize, FxHashSet<usize>>) -> Vec<Vec<usize>> {
    let succ: Vec<Vec<usize>> = (0..n)
        .map(|i| edges.get(&i).map(|s| s.iter().copied().collect()).unwrap_or_default())
        .collect();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0usize;
    let mut out: Vec<Vec<usize>> = Vec::new();
    for root in 0..n {
        if index[root] != usize::MAX {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(root, 0)]; // (node, next-successor pos)
        while let Some(&mut (v, ref mut pos)) = call.last_mut() {
            if *pos == 0 {
                index[v] = next_index;
                low[v] = next_index;
                next_index += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = succ[v].get(*pos) {
                *pos += 1;
                if index[w] == usize::MAX {
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if let Some(&(parent, _)) = call.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut scc = Vec::new();
                    loop {
                        let w = stack.pop().unwrap();
                        on_stack[w] = false;
                        scc.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(scc);
                }
            }
        }
    }
    out.reverse(); // Tarjan emits dependents-first; reverse for dependencies-first.
    out
}

// ---- the cut checkpoint ----------------------------------------------------------------------

/// The ONE checkpoint between the counting engine and a published closure.
///
/// A cut (a search cut short, [`crate::n3::bounded`]) can leave out a derivation that a
/// guard reads, so a guard over a cut run proves nothing. The batch
/// engine refuses a negation over any run that recorded a cut, though, and the graph must
/// end in exactly the state a batch run over the current facts would produce. So no
/// counting result may stand while its run carries a cut and the rules negate.
///
/// A closure limit (GH #6854) is stricter: a term the run refused for its size was not
/// built, so the counting result is missing derivations whatever the rules are. No
/// counting result may stand once its run records a refusal; the checked engine then
/// decides the closure under the same limits (and refuses it, failing the graph closed).
///
/// [`CountingOk`] has a private constructor: only [`checkpoint`] makes one. Every
/// counting step takes one, and `propagate` returns its result only through
/// [`checkpoint`], so no counting path can publish a closure the checkpoint did not pass.
mod cut_gate {
    use crate::n3::bounded::Truncation;

    /// Evidence that the run's cut record allows a counting result.
    pub(super) struct CountingOk(());

    /// The counting result cannot stand: rebuild through the checked engine.
    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum FullRebuild {
        /// A search was cut short. The batch engine decides a negation over it.
        Cut(&'static str),
        /// The run passed a closure limit: a term past `max_term_bytes` was refused, or
        /// a propagation ran past its round or fact allowance. The checked engine decides
        /// the closure under the same limits.
        Refused(String),
        /// The delta cannot be settled incrementally: evaluation met data outside the
        /// builtin-parity whitelist, a layer diff had the opposite sign, or the mutation
        /// itself requires a rebuild.
        Diverged,
    }

    /// Which counting operation the checkpoint guards.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Op {
        /// A full counting run or an insert delta. A cut whose cause is present stands
        /// only when no rule negates.
        Grow,
        /// A delete delta. It cannot tell whether a cut's cause left with the deleted
        /// facts, so any cut rebuilds and is recomputed from the remaining facts.
        Shrink,
    }

    /// Read the run's cut record: `Ok` iff a counting result may stand.
    pub(super) fn checkpoint(
        cuts: &Truncation,
        negates: bool,
        op: Op,
    ) -> Result<CountingOk, FullRebuild> {
        if let Some(refused) = cuts.refusal() {
            return Err(FullRebuild::Refused(refused));
        }
        match cuts.get() {
            Some(why) if negates || op == Op::Shrink => Err(FullRebuild::Cut(why)),
            _ => Ok(CountingOk(())),
        }
    }
}

use cut_gate::{checkpoint, CountingOk, FullRebuild, Op};

// ---- the graph -----------------------------------------------------------------------------

impl MaterializedN3Graph {
    /// Build the graph from an N3 RULES document (forward rules; any facts in the document
    /// join the base) plus `base_facts`, and fully materialize the closure. A `base_facts`
    /// entry with a variable outside a formula is ignored, as by [`insert`](Self::insert). The rules are
    /// analyzed once: if they qualify (see the module notes) the graph runs in
    /// [`N3Mode::Counting`] and ABox mutations are incremental; otherwise it runs in
    /// [`N3Mode::Fallback`] (every mutation re-runs the batch engine — always correct).
    ///
    /// Runs under the default [`ClosureLimits`](crate::n3::ClosureLimits); see
    /// [`with_limits`](Self::with_limits).
    ///
    /// # Errors
    ///
    /// On a rules-document parse failure, unsupported `@forAll` quantifiers in a rule
    /// premise or scoped body pattern, a document the batch engine refuses to stratify,
    /// or a closure past its [`ClosureLimits`](crate::n3::ClosureLimits) (see
    /// [`with_limits`](Self::with_limits)). Also rejects base facts whose blank labels
    /// combine [`N3_GRAPH_BLANK`] with the internal prefix for caller nodes.
    pub fn new(rules_src: &str, base_facts: &[[N3Term; 3]]) -> Result<Self, String> {
        Self::with_limits(rules_src, base_facts, crate::n3::ClosureLimits::default())
    }

    /// [`new`](Self::new) under `limits`: the round, fact and term-size allowance of the
    /// text engine's forward closure ([`ClosureLimits`](crate::n3::ClosureLimits)), kept
    /// for the graph's life and applied to every rebuild and mutation (GH #6854).
    ///
    /// The counting path sizes each term it would build (a builtin's argument list and
    /// result) with the text engine's checkpoint before building it, and charges each
    /// propagation one round per wave against the round allowance. Each new distinct fact
    /// is checked against the fact allowance as it is collected, and the closure after each
    /// wave (the last included), so a closure of exactly `max_facts` facts is accepted and
    /// none larger is published. When the counting path passes a limit, the graph
    /// rebuilds through the checked batch engine
    /// under the same limits, so it ends in the state a batch run over the current facts
    /// gives. When that run refuses the closure, the graph fails closed: its closure is
    /// the base alone and [`stratification_warning`](Self::stratification_warning) holds
    /// the `"forward closure limit exceeded"` error. That is an `Err` here; after an
    /// [`insert`](Self::insert), the graph stays in that state until a mutation brings it
    /// back within the limits.
    ///
    /// The term-size checkpoints are the text engine's, but the counting path does not
    /// run the batch engine's fixpoint schedule (its rounds are propagation waves of one
    /// delta, and a recursive layer's local fixpoint charges the same allowance), so
    /// under equal round or fact limits the graph can hold a closure that a from-scratch
    /// batch run near the boundary would refuse.
    ///
    /// The counting path charges `max_join_rows` (GH #6938) as the batch engine does:
    /// each binding row a plain atom, seed or guard clause produces, before it is stored,
    /// and each conclusion a rule fires, once its premise is evaluated. Each wave, and each
    /// round of a layer's local fixpoint, gets the allowance afresh. Its waves are not the
    /// batch engine's rounds, so the two charge different amounts for the same facts.
    /// Past the allowance the graph rebuilds through the batch engine, so the graph never
    /// refuses a closure that the batch engine accepts. A mutation whose wave fits is
    /// kept even when a from-scratch batch round over the new facts would pass the
    /// allowance.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_limits(
        rules_src: &str,
        base_facts: &[[N3Term; 3]],
        limits: crate::n3::ClosureLimits,
    ) -> Result<Self, String> {
        let cuts = bounded::Truncation::top_level_with(limits);
        let parsed = crate::n3::bounded::parse_n3(rules_src, "", &cuts)?;
        crate::n3::validate_rule_quantifiers(&parsed)?;
        let base_ns = crate::n3::fresh_base_blank_prefix(&parsed);
        let runtime_docs = crate::n3::RuntimeDocs::for_sources(&[&parsed]);
        let (compiled, disqualified) = match n3_compile(&parsed) {
            Ok(c) => (Some(Rc::new(c)), None),
            Err(reason) => (None, Some(reason)),
        };
        let base: FxHashSet<[N3Term; 3]> = parsed.facts.iter().cloned().collect();
        let mut g = MaterializedN3Graph {
            rules_src: rules_src.to_string(),
            compiled,
            disqualified,
            data_fallback: None,
            data_rule_fallback: None,
            data_formula_fallback: None,
            cut_fallback: None,
            base,
            mode: N3Mode::Fallback,
            counts: FxHashMap::default(),
            index: N3Index::default(),
            layered: FxHashSet::default(),
            fallback_closure: FxHashSet::default(),
            rebuilds: 0,
            strat_warning: None,
            cuts: cuts.clone(),
            base_ns,
            runtime_docs,
            limits,
        };
        let mut caller = Vec::with_capacity(base_facts.len());
        // As `insert`: a fact with a variable outside a formula is not a fact.
        for f in base_facts.iter().filter(|f| f.iter().all(n3_fact_term)) {
            let Some(f) = g.inward(f) else {
                return Err(format!(
                    "base blank label in {N3_GRAPH_BLANK}{}… names no node of the graph",
                    g.base_ns
                ));
            };
            caller.push(f.into_owned());
        }
        g.base.extend(caller);
        // The rules parse's record is the counting run's; the checked run re-parses.
        g.rematerialize(cuts, bounded::Truncation::top_level_with(limits));
        g.rebuilds = 0;
        if let Some(w) = g.strat_warning.take() {
            return Err(format!("{w} The rules document is rejected."));
        }
        Ok(g)
    }

    /// A caller's fact as the graph holds it, the inverse of [`Self::outward`]: a label
    /// `l` is the caller's node `{base_ns}{l}`, and `{N3_GRAPH_BLANK}{label}` names the
    /// graph's own node `label`. `None` for `{N3_GRAPH_BLANK}{base_ns}…`, which
    /// [`Self::outward`] never produces. Borrowed (no allocation) when the fact has no
    /// blank node.
    pub(crate) fn inward<'a>(
        &self,
        t: &'a [N3Term; 3],
    ) -> Option<std::borrow::Cow<'a, [N3Term; 3]>> {
        let ns = self.base_ns.as_str();
        let invalid = Cell::new(false);
        let to_ns = |l: &str| match l.strip_prefix(N3_GRAPH_BLANK) {
            Some(own) => {
                invalid.set(invalid.get() || own.starts_with(ns));
                Some(own.to_string())
            }
            None => Some(format!("{ns}{l}")),
        };
        let m: [Option<N3Term>; 3] = [0, 1, 2].map(|i| map_blank_labels(&t[i], &to_ns));
        if invalid.get() {
            return None;
        }
        if m.iter().all(Option::is_none) {
            return Some(std::borrow::Cow::Borrowed(t));
        }
        let [a, b, c] = m;
        Some(std::borrow::Cow::Owned([
            a.unwrap_or_else(|| t[0].clone()),
            b.unwrap_or_else(|| t[1].clone()),
            c.unwrap_or_else(|| t[2].clone()),
        ]))
    }

    /// A closure fact as the caller sees it: labels in [`Self::base_ns`] get the caller's
    /// own label back, every other blank (the rules document's, the engine's: none starts
    /// with `base_ns`) is shown as `{N3_GRAPH_BLANK}{label}`. Injective: a caller label is
    /// never in the reserved space, since [`Self::inward`] reads that space as the graph's.
    pub(crate) fn outward(&self, t: &[N3Term; 3]) -> [N3Term; 3] {
        let ns = self.base_ns.as_str();
        let from_ns = |l: &str| {
            Some(match l.strip_prefix(ns) {
                Some(caller) => caller.to_string(),
                None => format!("{N3_GRAPH_BLANK}{l}"),
            })
        };
        [0, 1, 2].map(|i| map_blank_labels(&t[i], &from_ns).unwrap_or_else(|| t[i].clone()))
    }

    /// Does mutating `t` require a full rebuild? (`log:implies`-family predicates, which the
    /// batch engine would parse as RULES, and formula values with variables that counting
    /// cannot emit.)
    fn triggers_rebuild(&self, t: &[N3Term; 3]) -> bool {
        if t.iter().any(n3_variable_formula) {
            return true;
        }
        let Some(p) = n3_pred_iri(&t[1]) else { return true };
        matches!(p.strip_prefix(N3_LOG), Some("implies" | "isImpliedBy" | "impliedBy"))
    }

    /// Does any rule negate (a `log:notIncludes` guard)? Then a cut makes the batch engine
    /// refuse, and a counting result over a cut run cannot stand.
    fn negates(&self) -> bool {
        self.compiled.as_ref().is_some_and(|c| c.negates)
    }

    /// The cut checkpoint over the graph's current run record ([`cut_gate::checkpoint`]).
    fn gate(&self, op: Op) -> Result<CountingOk, FullRebuild> {
        checkpoint(&self.cuts, self.negates(), op)
    }

    /// Clear every derived structure (counts, closure index, layered facts, fallback closure).
    fn clear_derived(&mut self) {
        self.counts.clear();
        self.index = N3Index::default();
        self.layered.clear();
        self.fallback_closure.clear();
    }

    /// Recompute the whole closure from the base: counting when the rules and data qualify
    /// and the result passes the cut checkpoint, the checked batch engine otherwise.
    /// `counting_run` and `checked_run` are fresh cut records made by the calling entry
    /// point, one per attempt: each replaces the graph's record before its evaluation, so
    /// the checked run starts clean exactly as a batch run over the current facts does, and
    /// a cut from an earlier rebuild whose cause is gone does not survive.
    fn rematerialize(
        &mut self,
        counting_run: crate::n3::bounded::Truncation,
        checked_run: crate::n3::bounded::Truncation,
    ) {
        self.strat_warning = None;
        self.cut_fallback = None;
        self.rebuilds += 1;
        self.clear_derived();
        let implies = [
            n3_iri(N3_LOG, "implies"),
            n3_iri(N3_LOG, "isImpliedBy"),
            n3_iri(N3_LOG, "impliedBy"),
        ];
        let data_rules = self
            .base
            .iter()
            .any(|t| n3_pred_iri(&t[1]).is_some_and(|p| implies.iter().any(|i| i == p)));
        // Record (or clear) the non-sticky data-rule fallback cause so fallback_reason()
        // reports it instead of silently returning None. See review 1868.
        self.data_rule_fallback = data_rules.then(|| {
            "base contains log:implies-family triples (rules-as-data); the batch engine reasons \
             over them — outside the counting profile"
                .to_string()
        });
        self.data_formula_fallback = self.base.iter().flatten().any(n3_variable_formula).then(|| {
            "base contains formula values with variables; counting emission requires recursive \
             groundness — outside the counting profile".to_string()
        });
        if self.compiled.is_some()
            && self.data_fallback.is_none()
            && !data_rules
            && self.data_formula_fallback.is_none()
        {
            self.cuts = counting_run;
            self.mode = N3Mode::Counting;
            let outcome = match self.gate(Op::Grow) {
                Ok(ok) => self.propagate(ok, None, Op::Grow),
                Err(rebuild) => Err(rebuild),
            };
            match outcome {
                Ok(_published) => return,
                Err(FullRebuild::Cut(why)) => {
                    self.cut_fallback = Some(format!(
                        "the counting run was cut short ({why}) and the rules negate; the \
                         checked engine decides the negation"
                    ));
                }
                Err(FullRebuild::Refused(why)) => {
                    self.cut_fallback = Some(format!(
                        "the counting run spent its ClosureLimits allowance ({why}); the checked engine \
                         decides the closure under the same limits"
                    ));
                }
                // Runtime disqualification (unsupported data) — fall through to the engine.
                Err(FullRebuild::Diverged) => {}
            }
            self.clear_derived();
        }
        self.mode = N3Mode::Fallback;
        self.cuts = checked_run;
        // The base goes in AS TERMS, not re-serialized text: an `@forAll` universal has no
        // surface spelling that re-parses to the same variable, and a rename could merge it
        // with another variable of the same formula (GH #6701 review round 2).
        // The graph's own run record: a cut in the fallback reaches it.
        match crate::n3::reason_n3_terms_with_facts(
            &self.rules_src,
            self.base.iter().cloned(),
            crate::NegationCycles::Reject,
            &self.cuts,
            &self.runtime_docs,
        ) {
            Ok(closure) => self.fallback_closure = closure.facts.into_iter().collect(),
            // The rules cannot be stratified (a negation cycle, possibly inside a nested
            // closure over base data), or a negation read a cut run. Fail closed: no
            // derivation at all.
            Err(e) => {
                self.strat_warning = Some(e);
                self.fallback_closure = self.base_facts().cloned().collect();
            }
        }
    }

    /// Is `f` in the closure for a reason other than a recursive layer?
    fn supported(&self, f: &[N3Term; 3]) -> bool {
        self.base.contains(f) || self.counts.contains_key(f)
    }

    /// Bring the closure's membership of `f` in line with what supports it. `Err` when the
    /// closure grows past the fact allowance.
    fn settle(&mut self, f: &[N3Term; 3], run: &mut N3Run) -> Result<(), String> {
        let holds = self.supported(f) || self.layered.contains(f);
        let moved = if holds { self.index.insert(f.clone()) } else { self.index.remove(f) };
        if !moved {
            return Ok(());
        }
        run.moves += 1;
        if let Some(delta) = &mut run.delta {
            delta.moved(f, holds);
        }
        if holds {
            run.rounds.hold(self.index.all.len(), &run.cuts)?;
        }
        Ok(())
    }

    /// Carry a mutation of the base through the rules (see the module notes). `changed` holds
    /// the facts that joined or left the base, already applied to it; `None` builds the
    /// closure from the whole base. Takes the checkpoint's evidence that the run may count,
    /// and returns its result only through the checkpoint again: `Err` (a cut the rules'
    /// negation cannot stand, or a delta the counting engine could not settle) means the
    /// caller re-materializes.
    fn propagate(
        &mut self,
        ok: CountingOk,
        changed: Option<&[[N3Term; 3]]>,
        op: Op,
    ) -> Result<CountingOk, FullRebuild> {
        // A limit passed mid-propagation is reported by the checkpoint below, which reads
        // the run's refusal first.
        match self.propagate_steps(&ok, changed) {
            Ok(true) => {}
            Ok(false) => return Err(FullRebuild::Diverged),
            Err(why) => return Err(FullRebuild::Refused(why)),
        }
        self.gate(op)
    }

    /// The steps of [`propagate`](Self::propagate). Returns `Ok(false)` if evaluation met
    /// unsupported data or a count went out of range, and `Err` when the propagation ran past
    /// its round or fact allowance or a term was refused for its size (GH #6854). The base
    /// change, each wave of steps that changes the closure, and each round of a recursive
    /// layer after its first, is one round of the propagation's [`bounded::ClosureRounds`].
    fn propagate_steps(
        &mut self,
        ok: &CountingOk,
        changed: Option<&[[N3Term; 3]]>,
    ) -> Result<bool, String> {
        let Some(compiled) = self.compiled.clone() else {
            return Ok(false);
        };
        let mut run = N3Run {
            delta: changed.map(|_| N3Delta::default()),
            moves: 0,
            unsupported: Cell::new(false),
            work: bounded::JoinWork::forward(&self.cuts),
            rounds: bounded::ClosureRounds::forward(&self.cuts),
            cuts: self.cuts.clone(),
        };
        match changed {
            Some(changed) => {
                for f in changed {
                    self.settle(f, &mut run)?;
                }
            }
            None => {
                for f in &self.base {
                    self.index.insert(f.clone());
                }
            }
        }
        run.round(&self.index)?;
        let mut last_wave = None;
        for step in &compiled.steps {
            // Nothing changed, or every change was undone: the rest reads what it read.
            if run.delta.as_ref().is_some_and(|d| d.plus.all.is_empty() && d.minus.all.is_empty()) {
                break;
            }
            let moves = run.moves;
            let kept = self.maintain_layer(ok, step, &mut run)?
                && self.maintain_counts(ok, &step.counted, &mut run)?;
            if run.unsupported.get() {
                self.data_fallback =
                    Some("evaluation met data outside the builtin-parity whitelist".into());
            }
            if !kept {
                return Ok(false);
            }
            if run.moves != moves && last_wave != Some(step.wave) {
                last_wave = Some(step.wave);
                run.round(&self.index)?;
            }
        }
        Ok(true)
    }

    /// Adjust the derivation counts of `rules`, whose premises read nothing they conclude,
    /// by exactly the firings the delta adds and removes, and the closure with them.
    ///
    /// A firing is a binding of the store joins under which every guard permits. Joins and
    /// guards change one position at a time: with join `i` on a changed fact, the joins
    /// before it read the old closure and everything after it (guards included) the new
    /// one; then the guards change over bindings the old closure already held.
    ///
    /// Returns `Ok(false)` on unsupported data or a count out of range.
    fn maintain_counts(
        &mut self,
        _ok: &CountingOk,
        rules: &[N3CompiledRule],
        run: &mut N3Run,
    ) -> Result<bool, String> {
        let mut net: FxHashMap<[N3Term; 3], i64> = FxHashMap::default();
        for rule in rules {
            let cx = run.cx(&self.index);
            let (mut gained, mut lost) = (Vec::new(), Vec::new());
            let Some(d) = &run.delta else {
                let start = N3Start::over(N3View::New, NB::default());
                for b in n3_fire(rule, &cx, start, Some(N3View::New)) {
                    n3_emit(rule, &b, &mut gained);
                }
                gained.into_iter().for_each(|f| *net.entry(f).or_default() += 1);
                continue;
            };
            for (facts, out) in [(&d.plus, &mut gained), (&d.minus, &mut lost)] {
                n3_fire_on(rule, &cx, |pat| facts.matching(pat), [N3View::Old, N3View::New], out);
            }
            for b in n3_guard_changes(rule, &cx, N3View::Old) {
                match [N3View::Old, N3View::New].map(|v| n3_permitted(rule, &cx, &b, v)) {
                    [false, true] => n3_emit(rule, &b, &mut gained),
                    [true, false] => n3_emit(rule, &b, &mut lost),
                    _ => {}
                }
            }
            gained.into_iter().for_each(|f| *net.entry(f).or_default() += 1);
            lost.into_iter().for_each(|f| *net.entry(f).or_default() -= 1);
        }
        if !run.complete()? {
            return Ok(false);
        }
        for (f, change) in net {
            let held = self.counts.get(&f).copied().unwrap_or(0);
            let Ok(count) = u32::try_from(i64::from(held) + change) else {
                debug_assert!(false, "N3 derivation count out of range: {held} {change:+}");
                return Ok(false);
            };
            if count == 0 {
                self.counts.remove(&f);
            } else {
                self.counts.insert(f.clone(), count);
            }
            self.settle(&f, run)?;
        }
        Ok(true)
    }

    /// Delete-and-rederive for the rules of the recursive component of `step`.
    ///
    /// Everything resting on a firing the delta removed (a join lost its fact, or a guard
    /// now matches) leaves the layer, transitively; then every fact missing from the closure
    /// that one firing over what remains still concludes comes back, and the additions are
    /// chased to a fixpoint. A fact the base or a count supports stays in the closure
    /// throughout, so nothing past it is taken down.
    ///
    /// Taking facts out only to put most of them back costs more than evaluating the
    /// component anew, so past [`N3_LAYER_KEEP`] the rest goes too and the component is
    /// rebuilt from what it reads, as at construction.
    ///
    /// Returns `Ok(false)` on unsupported data.
    fn maintain_layer(
        &mut self,
        _ok: &CountingOk,
        step: &N3Step,
        run: &mut N3Run,
    ) -> Result<bool, String> {
        let rules = &step.layer;
        if rules.is_empty() {
            return Ok(true);
        }
        run.work.round();
        let extent: usize = step.layer_heads.iter().map(|pat| self.index.extent(pat)).sum();
        // What goes: still in the closure until all of it is known.
        let mut gone: Vec<[N3Term; 3]> = Vec::new();
        // Of a rebuild: the delta so far, the facts taken out and not back yet, those gained.
        let mut rebuilt = None;
        let mut found = Vec::new();
        if let Some(d) = &run.delta {
            let cx = run.cx(&self.index);
            for rule in rules {
                n3_fire_on(rule, &cx, |pat| d.minus.matching(pat), [N3View::Old; 2], &mut found);
                for b in n3_guard_changes(rule, &cx, N3View::Old) {
                    if n3_permitted(rule, &cx, &b, N3View::Old)
                        && !n3_permitted(rule, &cx, &b, N3View::New)
                    {
                        n3_emit(rule, &b, &mut found);
                    }
                }
            }
        }
        loop {
            if !run.complete()? {
                return Ok(false);
            }
            let last = gone.len();
            for f in found.drain(..) {
                if self.layered.remove(&f) && !self.supported(&f) {
                    gone.push(f);
                }
            }
            if gone.len() == last {
                for f in &gone {
                    self.settle(f, run)?;
                }
                break;
            }
            run.round(&self.index)?;
            if gone.len() > extent / N3_LAYER_KEEP {
                let heads = step.layer_heads.iter();
                let mut held: FxHashSet<_> =
                    heads.flat_map(|pat| self.index.matching(pat)).collect();
                held.retain(|f| self.layered.remove(f) && !self.supported(f));
                held.extend(gone);
                held.iter().for_each(|f| {
                    self.index.remove(f);
                });
                run.moves += held.len();
                rebuilt = run.delta.take().map(|delta| (delta, held, Vec::new()));
                break;
            }
            let cx = run.cx(&self.index);
            for rule in rules {
                n3_fire_on(rule, &cx, |_| &gone[last..], [N3View::Old; 2], &mut found);
            }
        }

        let cx = run.cx(&self.index);
        for rule in rules {
            let from = match &run.delta {
                None => vec![NB::default()],
                Some(d) => {
                    n3_fire_on(rule, &cx, |pat| d.plus.matching(pat), [N3View::New; 2], &mut found);
                    for b in n3_guard_changes(rule, &cx, N3View::New) {
                        if n3_permitted(rule, &cx, &b, N3View::New) {
                            n3_emit(rule, &b, &mut found);
                        }
                    }
                    n3_partials(rule, rule.conclusions.iter(), &[&d.minus])
                }
            };
            for from in from {
                let start = N3Start::over(N3View::New, from);
                for b in n3_fire(rule, &cx, start, Some(N3View::New)) {
                    n3_emit(rule, &b, &mut found);
                }
            }
        }
        loop {
            if !run.complete()? {
                return Ok(false);
            }
            let mut fresh = Vec::new();
            for f in found.drain(..) {
                if !self.index.contains(&f) {
                    self.layered.insert(f.clone());
                    self.settle(&f, run)?;
                    if let Some((_, held, joined)) = &mut rebuilt {
                        if !held.remove(&f) {
                            joined.push(f.clone());
                        }
                    }
                    fresh.push(f);
                }
            }
            if fresh.is_empty() {
                if let Some((mut delta, held, joined)) = rebuilt {
                    held.iter().for_each(|f| delta.moved(f, false));
                    joined.iter().for_each(|f| delta.moved(f, true));
                    run.delta = Some(delta);
                }
                // What the wave's other steps may spend does not depend on the layer.
                run.work.round();
                return Ok(true);
            }
            run.round(&self.index)?;
            let cx = run.cx(&self.index);
            for rule in rules {
                n3_fire_on(rule, &cx, |_| &fresh, [N3View::New; 2], &mut found);
            }
        }
    }

    /// Insert base facts with set semantics. Ignores facts with variables outside formulas
    /// or blank labels combining [`N3_GRAPH_BLANK`] with the internal caller prefix.
    /// Counting mode updates incrementally; implies-as-data deltas, formula values with
    /// variables, and any mutation in fallback mode re-materialize. Under negation an insert
    /// can also take derived facts out of the closure, and a delete can add some.
    /// Returns how many facts joined the base.
    pub fn insert(&mut self, facts: &[[N3Term; 3]]) -> usize {
        let mut added = Vec::new();
        let mut rebuild = false;
        for f in facts {
            if !f.iter().all(n3_fact_term) {
                continue;
            }
            // A label `outward` never produces names no node: ignored like a non-ground fact.
            let Some(f) = self.inward(f) else { continue };
            let f = f.into_owned();
            if self.base.insert(f.clone()) {
                rebuild |= self.triggers_rebuild(&f);
                added.push(f);
            }
        }
        if added.is_empty() {
            return 0;
        }
        if rebuild || self.mode == N3Mode::Fallback {
            use bounded::Truncation;
            let limits = self.limits;
            self.rematerialize(Truncation::top_level_with(limits), Truncation::top_level_with(limits));
            return added.len();
        }
        // Without negation an insert only adds facts, so a cut it records has its cause
        // present: it joins the graph's record. With negation the checkpoint lets no cut
        // stand.
        let outcome = match self.gate(Op::Grow) {
            Ok(ok) => self.propagate(ok, Some(&added), Op::Grow),
            Err(rebuild) => Err(rebuild),
        };
        if let Err(_rebuild) = outcome {
            use bounded::Truncation;
            let limits = self.limits;
            self.rematerialize(Truncation::top_level_with(limits), Truncation::top_level_with(limits));
        }
        added.len()
    }

    /// Delete base facts (facts not asserted — including derived-only facts — are ignored;
    /// a deleted base fact that is still derivable stays in the closure). Returns how many
    /// facts left the base.
    pub fn delete(&mut self, facts: &[[N3Term; 3]]) -> usize {
        let mut removed = Vec::new();
        let mut rebuild = false;
        for f in facts {
            let Some(f) = self.inward(f) else { continue };
            if self.base.remove(f.as_ref()) {
                rebuild |= self.triggers_rebuild(&f);
                removed.push(f.into_owned());
            }
        }
        if removed.is_empty() {
            return 0;
        }
        // A delta cannot tell whether a recorded cut's cause is among the removed facts,
        // so a graph that carries a cut (or meets one during the delta) rebuilds and
        // recomputes it from the remaining facts: the checkpoint's `Op::Shrink` refuses
        // any cut.
        let outcome = if rebuild || self.mode == N3Mode::Fallback {
            Err(FullRebuild::Diverged)
        } else {
            match self.gate(Op::Shrink) {
                Ok(ok) => self.propagate(ok, Some(&removed), Op::Shrink),
                Err(rebuild) => Err(rebuild),
            }
        };
        if let Err(_rebuild) = outcome {
            use bounded::Truncation;
            let limits = self.limits;
            self.rematerialize(Truncation::top_level_with(limits), Truncation::top_level_with(limits));
        }
        removed.len()
    }

    /// Is `t` in the materialized closure (asserted or derived)?
    pub fn contains(&self, t: &[N3Term; 3]) -> bool {
        self.inward(t).is_some_and(|t| self.holds(&t))
    }

    /// Is `t`, in the graph's own labels, in the materialized closure?
    pub(crate) fn holds(&self, t: &[N3Term; 3]) -> bool {
        match self.mode {
            N3Mode::Counting => self.index.contains(t),
            N3Mode::Fallback => self.fallback_closure.contains(t),
        }
    }

    /// The full materialized closure (unordered; [`Term`](crate::n3::Term) has no ordering).
    pub fn closure(&self) -> Vec<[N3Term; 3]> {
        match self.mode {
            N3Mode::Counting => self.index.all.iter().map(|t| self.outward(t)).collect(),
            N3Mode::Fallback => self.fallback_closure.iter().map(|t| self.outward(t)).collect(),
        }
    }

    /// Number of facts in the closure.
    pub fn len(&self) -> usize {
        match self.mode {
            N3Mode::Counting => self.index.all.len(),
            N3Mode::Fallback => self.fallback_closure.len(),
        }
    }

    /// Is the closure empty?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    // The batch engine needs the original boolean implications on every rebuild.
    // Keep them in the input, but never expose them as facts after a failed run.
    fn base_facts(&self) -> impl Iterator<Item = &[N3Term; 3]> {
        self.base.iter().filter(|t| n3p::boolean_rule(t).is_none())
    }

    /// Number of asserted facts, excluding boolean implications such as inference fuses.
    pub fn base_len(&self) -> usize {
        if self.data_rule_fallback.is_some() {
            self.base_facts().count()
        } else {
            self.base.len()
        }
    }

    /// The active maintenance regime.
    pub fn mode(&self) -> N3Mode {
        self.mode
    }

    /// Set when batch evaluation fails, including on a negation cycle or a closure limit.
    /// The closure then contains only base facts.
    pub fn stratification_warning(&self) -> Option<&str> {
        self.strat_warning.as_deref()
    }

    /// Why the graph is (or would be) in fallback mode: the rule-analysis disqualification, the
    /// sticky runtime data disqualification, or the (non-sticky) presence of `log:implies`-family
    /// rules-as-data or formula values with variables in the base, or a counting run cut short
    /// under negation or by a closure limit. Returns `None` when counting is active.
    pub fn fallback_reason(&self) -> Option<&str> {
        // Include the data-rule cause so the documented `None ⇔ counting` contract
        // holds even when fallback is forced by implies-as-data rather than rule analysis.
        self.data_fallback
            .as_deref()
            .or(self.disqualified.as_deref())
            .or(self.data_rule_fallback.as_deref())
            .or(self.data_formula_fallback.as_deref())
            .or(self.cut_fallback.as_deref())
    }

    /// How many times a mutation re-materialized from scratch (implies-as-data, a counting
    /// run cut short, and every mutation in fallback mode).
    pub fn full_rebuilds(&self) -> usize {
        self.rebuilds
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materialize_rdfs;

    /// A limit met only on the batch fallback (here a regex the engine refuses, inside a
    /// rule set the counting engine disqualifies) is recorded on the graph's own run
    /// record, not a throwaway one.
    #[test]
    fn a_fallback_only_cut_reaches_the_graphs_record() {
        let rules = "@prefix math: <http://www.w3.org/2000/10/swap/math#> .\n\
                     @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
                     { ?s <http://ex/p> ?v . (1 2) math:sum ?o . \"a\" string:matches \"(\" }\n\
                       => { ?s <http://ex/q> ?o } .";
        let iri = |s: &str| N3Term::Iri(format!("http://ex/{s}"));
        let g = MaterializedN3Graph::new(rules, &[[iri("b"), iri("p"), iri("v")]]).expect("rules");
        assert_eq!(g.mode(), N3Mode::Fallback);
        assert!(
            g.cuts.get().is_some(),
            "the fallback's cut must reach the graph's record"
        );
        let clean = "{ ?s <http://ex/p> ?v } => { ?s <http://ex/q> ?v } .";
        let g = MaterializedN3Graph::new(clean, &[[iri("b"), iri("p"), iri("v")]]).expect("rules");
        assert!(g.cuts.get().is_none());
    }

    /// A cut lasts only while the facts that caused it are present. An invalid regex
    /// under `string:scrape` cuts the run and the negation over `:blocked` is refused;
    /// once that fact is deleted (or replaced by a clean one) the next rebuild records no
    /// cut and equals a fresh graph over the remaining facts.
    #[test]
    fn a_cut_is_recomputed_on_every_rebuild_and_clears_with_its_cause() {
        let rules = "@prefix : <http://ex/> .\n\
             @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?s :text ?t . ?s :pat ?p . (?t ?p) string:scrape ?m } => { ?s :blocked ?m } .\n\
             { ?s :kind :Item . ?SCOPE log:notIncludes { ?s :blocked ?any } } \
               => { ?s :allowed :yes } .";
        let iri = |s: &str| N3Term::Iri(format!("http://ex/{s}"));
        let lit = |s: &str| N3Term::Lit(s.to_string(), N3_XSD_STRING.into(), None);
        let base = vec![
            [iri("a"), iri("kind"), iri("Item")],
            [iri("a"), iri("text"), lit("hello")],
            [iri("a"), iri("pat"), lit("(h)")],
            [iri("b"), iri("kind"), iri("Item")],
            [iri("b"), iri("text"), lit("xyz")],
        ];
        let allowed_b = [iri("b"), iri("allowed"), iri("yes")];
        let sorted = |mut v: Vec<[N3Term; 3]>| {
            v.sort_unstable_by_key(|t| format!("{t:?}"));
            v
        };
        // Incremental state must equal a fresh graph over the same base, cut included.
        let matches_fresh = |g: &MaterializedN3Graph, base: &[[N3Term; 3]]| {
            let fresh = MaterializedN3Graph::new(rules, base).expect("rules");
            assert_eq!(sorted(g.closure()), sorted(fresh.closure()));
            assert_eq!(g.cuts.get(), fresh.cuts.get());
        };

        let mut g = MaterializedN3Graph::new(rules, &base).expect("rules");
        assert_eq!(g.mode(), N3Mode::Counting);
        assert!(g.contains(&allowed_b) && g.cuts.get().is_none());

        // The invalid regex cuts the run; the negation is refused (fail closed).
        let bad = [iri("b"), iri("pat"), lit("(")];
        g.insert(std::slice::from_ref(&bad));
        assert_eq!(g.mode(), N3Mode::Fallback);
        assert!(g.cuts.get().is_some(), "the invalid regex is a cut");
        assert!(
            !g.contains(&allowed_b),
            "the negation is refused over a cut run"
        );

        // Deleting the cause clears the cut and the negation evaluates again.
        g.delete(std::slice::from_ref(&bad));
        assert!(g.cuts.get().is_none(), "the cut left with its cause");
        assert!(g.contains(&allowed_b));
        matches_fresh(&g, &base);

        // Re-insert path: cut, delete, then a clean pattern for the same subject.
        g.insert(std::slice::from_ref(&bad));
        assert!(g.cuts.get().is_some());
        g.delete(std::slice::from_ref(&bad));
        let clean = [iri("b"), iri("pat"), lit("(q)")];
        g.insert(std::slice::from_ref(&clean));
        let mut with_clean = base.clone();
        with_clean.push(clean);
        assert!(g.cuts.get().is_none());
        assert!(g.contains(&allowed_b), "no match, so :b is still allowed");
        matches_fresh(&g, &with_clean);
    }

    const CUT_RULES: &str = "@prefix : <http://ex/> .\n\
         @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
         @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
         { ?s :text ?t . ?s :pat ?p . (?t ?p) string:scrape ?m } => { ?s :blocked ?m } .\n";
    /// A guard over `:denied`, which only the input asserts, so the rules qualify for
    /// counting.
    const INPUT_ONLY_GUARD: &str = "{ ?s <http://ex/kind> <http://ex/Item> . \
         ?scope <http://www.w3.org/2000/10/swap/log#notIncludes> { ?s <http://ex/denied> <http://ex/yes> } } \
         => { ?s <http://ex/allowed> <http://ex/yes> } .\n";
    /// A rule that never fires but whose builtin takes the rules out of the counting
    /// profile, so the same document runs in fallback.
    const DISQUALIFY: &str =
        "{ ?s <http://ex/never> ?x . (1 2) <http://www.w3.org/2000/10/swap/math#sum> ?y } \
         => { ?s <http://ex/neverOut> ?y } .\n";

    fn nx(s: &str) -> N3Term {
        N3Term::Iri(format!("http://ex/{s}"))
    }
    fn nlit(s: &str) -> N3Term {
        N3Term::Lit(s.to_string(), N3_XSD_STRING.into(), None)
    }
    /// The document with `facts` written out as N3 text, for the batch entry points.
    fn with_facts(rules: &str, facts: &[[N3Term; 3]]) -> String {
        let mut doc = rules.to_string();
        for f in facts {
            crate::n3::serialize::write_statement(f, &mut doc).expect("representable");
        }
        doc
    }

    /// The graph's state against a fresh batch `reason_n3_terms` over the same facts: the
    /// same refusal (as `stratification_warning`, closure = base alone) or the same
    /// closure with no warning.
    fn assert_matches_batch(g: &MaterializedN3Graph, rules: &str, at: &str) {
        let base: Vec<[N3Term; 3]> = g.base.iter().cloned().collect();
        let batch = crate::reason_n3_terms(&with_facts(rules, &base), None);
        let closure: FxHashSet<[N3Term; 3]> = g.closure().into_iter().collect();
        match batch {
            Err(e) => {
                assert_eq!(
                    g.stratification_warning(),
                    Some(e.as_str()),
                    "{at}: warning"
                );
                assert_eq!(closure, g.base, "{at}: a refusal fails closed to the base");
            }
            Ok(c) => {
                assert_eq!(g.stratification_warning(), None, "{at}: no warning");
                let want: FxHashSet<[N3Term; 3]> = c.facts.into_iter().collect();
                assert_eq!(closure, want, "{at}: closure");
            }
        }
    }

    /// Codex finding on #6705: a cut recorded by a COUNTING run (an invalid regex under
    /// `string:scrape`) must not leave the input-only guard's permit standing, since the
    /// batch engine refuses the same document. `new` refuses it; an `insert` that brings
    /// the cut in ends in the batch run's fail-closed state.
    #[test]
    fn a_counting_run_that_is_cut_does_not_keep_a_negations_permit() {
        let rules = format!("{CUT_RULES}{INPUT_ONLY_GUARD}");
        let item = [nx("a"), nx("kind"), nx("Item")];
        let text = [nx("a"), nx("text"), nlit("x")];
        let bad = [nx("a"), nx("pat"), nlit("(")];
        let allowed = [nx("a"), nx("allowed"), nx("yes")];
        let doc = with_facts(&rules, &[item.clone(), text.clone(), bad.clone()]);
        let batch = crate::reason_n3_terms(&doc, None);
        let Err(refusal) = batch else {
            panic!("the batch engine must refuse the document")
        };

        // `new`: the same refusal (the document is rejected, as `new` rejects any refusal).
        let new = MaterializedN3Graph::new(&rules, &[item.clone(), text.clone(), bad.clone()]);
        let Err(e) = new else {
            panic!("new must not return a closure over a cut negation")
        };
        assert_eq!(e, format!("{refusal} The rules document is rejected."));
        // The whole document as the rules source takes the same path.
        assert!(MaterializedN3Graph::new(&doc, &[]).is_err());

        // `insert`: the graph counts before the cut...
        let mut g = MaterializedN3Graph::new(&rules, &[item.clone(), text.clone()]).expect("rules");
        assert_eq!(
            g.mode(),
            N3Mode::Counting,
            "the input-only guard qualifies for counting"
        );
        assert!(g.contains(&allowed) && g.cuts.get().is_none());
        // ...and the insert that records the cut hands the rebuild to the checked engine.
        g.insert(std::slice::from_ref(&bad));
        assert!(g.cuts.get().is_some(), "the checked run records the cut");
        assert!(!g.contains(&allowed), "the permit does not survive the cut");
        assert_eq!(g.mode(), N3Mode::Fallback);
        assert!(
            g.fallback_reason().is_some_and(|r| r.contains("cut short")),
            "the counting run met the cut: {:?}",
            g.fallback_reason()
        );
        assert_eq!(g.stratification_warning(), Some(refusal.as_str()));
        assert_matches_batch(&g, &rules, "insert of the cut");

        // Deleting the cause returns to counting with the permit back.
        g.delete(std::slice::from_ref(&bad));
        assert_eq!(g.mode(), N3Mode::Counting);
        assert!(g.contains(&allowed) && g.cuts.get().is_none());
        assert_eq!(g.fallback_reason(), None);
        assert_matches_batch(&g, &rules, "delete of the cut");
    }

    /// Every evaluation mode, with and without a cut, against the batch run. Batch modes
    /// (`reason_n3_terms`, `reason_n3_stratified`, `reason_n3_proof_run`) agree with each
    /// other; every incremental entry point (`new`, `insert`, `delete`), in both counting
    /// and fallback qualification, ends in the batch run's state; and `why` explains only
    /// what that state contains.
    #[test]
    fn every_entry_point_matches_the_batch_run_with_and_without_a_cut() {
        let item = |s: &str| [nx(s), nx("kind"), nx("Item")];
        let text = |s: &str| [nx(s), nx("text"), nlit("x")];
        let pat = |s: &str, p: &str| [nx(s), nx("pat"), nlit(p)];
        let other = [nx("z"), nx("kind"), nx("Other")];
        let guarded = format!("{CUT_RULES}{INPUT_ONLY_GUARD}");
        // (name, counting rules, facts, a cut is present, the batch refuses)
        type Case = (&'static str, String, Vec<[N3Term; 3]>, bool, bool);
        let cases: Vec<Case> = vec![
            (
                "cut with guard",
                guarded.clone(),
                vec![item("a"), text("a"), pat("a", "(")],
                true,
                true,
            ),
            (
                "cut-free with guard",
                guarded.clone(),
                vec![item("a"), text("a"), pat("a", "(x)")],
                false,
                false,
            ),
            (
                "cut-free, guard denied",
                guarded.clone(),
                vec![
                    item("a"),
                    [nx("a"), nx("denied"), nx("yes")],
                    text("a"),
                    pat("a", "x"),
                ],
                false,
                false,
            ),
            (
                "cut without guard",
                CUT_RULES.to_string(),
                vec![item("a"), text("a"), pat("a", "(")],
                true,
                false,
            ),
        ];
        for (name, counting_rules, facts, cut, refused) in cases {
            for (qual, rules) in [
                (N3Mode::Counting, counting_rules.clone()),
                (N3Mode::Fallback, format!("{counting_rules}{DISQUALIFY}")),
            ] {
                let at = format!("{name} / {qual:?}");
                let doc = with_facts(&rules, &facts);

                // Batch modes: all refuse, or all return the same closure.
                let terms = crate::reason_n3_terms(&doc, None);
                assert_eq!(terms.is_err(), refused, "{at}: reason_n3_terms");
                let mut dict = Dict::new();
                let plain = crate::reason_n3(&mut dict, &doc);
                let strat = crate::reason_n3_stratified(&mut dict, &[doc.as_str()]);
                let proof = crate::reason_n3_proof_run(&mut dict, &doc);
                match (&plain, &strat, &proof) {
                    (Ok(p), Ok(s), Ok(r)) => {
                        assert!(!refused, "{at}: batch modes disagree on refusal");
                        let set = |v: &[[Id; 3]]| v.iter().copied().collect::<FxHashSet<_>>();
                        assert_eq!(set(p), set(&s.facts), "{at}: stratified closure");
                        assert_eq!(set(p), set(&r.closure), "{at}: proof-run closure");
                    }
                    (Err(_), Err(_), Err(_)) => assert!(refused, "{at}: batch modes refuse"),
                    _ => panic!(
                        "{at}: batch modes disagree: {plain:?} / {} / {}",
                        strat.is_ok(),
                        proof.is_ok()
                    ),
                }

                // `new` over every fact.
                match MaterializedN3Graph::new(&rules, &facts) {
                    Ok(g) => {
                        assert!(!refused, "{at}: new returned a closure the batch refuses");
                        assert_eq!(
                            g.mode() == N3Mode::Counting,
                            qual == N3Mode::Counting && !(cut && refused),
                            "{at}: mode"
                        );
                        assert_eq!(g.cuts.get().is_some(), cut, "{at}: new's cut record");
                        assert_matches_batch(&g, &rules, &format!("{at} / new"));
                        // A proof run explains only what the closure holds.
                        #[cfg(feature = "explain")]
                        for f in g.closure() {
                            assert!(g.why(&f).is_some(), "{at}: why {f:?}");
                        }
                    }
                    Err(e) => {
                        let Err(r) = &terms else {
                            panic!("{at}: new refused: {e}")
                        };
                        assert_eq!(e, format!("{r} The rules document is rejected."), "{at}");
                    }
                }

                // `insert` of each fact into a graph over the others.
                for i in 0..facts.len() {
                    let mut rest = facts.clone();
                    let f = rest.remove(i);
                    let Ok(mut g) = MaterializedN3Graph::new(&rules, &rest) else {
                        continue;
                    };
                    g.insert(std::slice::from_ref(&f));
                    assert_eq!(g.cuts.get().is_some(), cut, "{at}: insert's cut record");
                    assert_matches_batch(&g, &rules, &format!("{at} / insert #{i}"));
                    // `delete` of the same fact restores the state over the rest.
                    g.delete(std::slice::from_ref(&f));
                    assert_matches_batch(&g, &rules, &format!("{at} / insert+delete #{i}"));
                    // And re-inserting it lands in the batch state again.
                    g.insert(std::slice::from_ref(&f));
                    assert_matches_batch(&g, &rules, &format!("{at} / reinsert #{i}"));
                }

                // `delete` of an unrelated fact from a graph over every fact plus it.
                let mut more = facts.clone();
                more.push(other.clone());
                if let Ok(mut g) = MaterializedN3Graph::new(&rules, &more) {
                    assert!(!refused, "{at}: new over a refused document");
                    g.delete(std::slice::from_ref(&other));
                    assert_eq!(g.cuts.get().is_some(), cut, "{at}: delete's cut record");
                    assert_matches_batch(&g, &rules, &format!("{at} / delete"));
                }
            }
        }
    }

    /// `why` re-derives with the base handed over as TERMS, never re-parsed from text. A
    /// base fact built in code can nest deeper than the parser accepts; it still gets its
    /// explanation, and no parser limit is hit, so the graph's record shows no cut.
    #[cfg(feature = "explain")]
    #[test]
    fn an_explanation_of_a_base_fact_past_the_parse_nesting_limit_is_not_cut() {
        let out = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(|| {
                let iri = |s: &str| N3Term::Iri(format!("http://ex/{s}"));
                let mut deep = iri("leaf");
                for _ in 0..5000 {
                    deep = N3Term::List(vec![deep]);
                }
                let rules = "{ ?s <http://ex/p> ?o } => { ?s <http://ex/q> ?o } .";
                let g = MaterializedN3Graph::new(rules, &[[iri("b"), iri("p"), deep.clone()]])
                    .expect("rules");
                let derived = [iri("b"), iri("q"), deep];
                (
                    g.contains(&derived),
                    g.cuts.get().is_none(),
                    g.why(&derived).is_some(),
                    g.cuts.get().is_none(),
                )
            })
            .expect("spawn")
            .join()
            .expect("join");
        assert_eq!(
            out,
            (true, true, true, true),
            "(derived, no cut before, a proof, no cut after)"
        );
    }
    use oxrdf::vocab::{rdf, rdfs};

    struct V {
        ty: Id,
        sc: Id,
        sp: Id,
        dom: Id,
        rng: Id,
    }

    fn vocab(dict: &mut Dict) -> V {
        V {
            ty: dict.intern_iri(rdf::TYPE.as_str()),
            sc: dict.intern_iri(rdfs::SUB_CLASS_OF.as_str()),
            sp: dict.intern_iri(rdfs::SUB_PROPERTY_OF.as_str()),
            dom: dict.intern_iri(rdfs::DOMAIN.as_str()),
            rng: dict.intern_iri(rdfs::RANGE.as_str()),
        }
    }

    fn ex(dict: &mut Dict, local: &str) -> Id {
        dict.intern_iri(&format!("http://ex/{local}"))
    }

    /// Oracle: from-scratch closure of `base` as a set, via the batch API.
    fn oracle(dict: &mut Dict, base: &FxHashSet<[Id; 3]>) -> FxHashSet<[Id; 3]> {
        let mut v: Vec<[Id; 3]> = base.iter().copied().collect();
        materialize_rdfs(dict, &mut v);
        v.into_iter().collect()
    }

    fn assert_matches_oracle(g: &MaterializedGraph, dict: &mut Dict, base: &FxHashSet<[Id; 3]>) {
        let inc: FxHashSet<[Id; 3]> = g.closure().into_iter().collect();
        let full = oracle(dict, base);
        assert_eq!(inc, full, "incremental closure != from-scratch closure");
        assert_eq!(g.len(), inc.len(), "len() inconsistent with closure()");
    }

    /// Small mixed TBox+ABox: Dog ⊑ Mammal ⊑ Animal; hasParent ⊑ relatedTo with
    /// domain/range Person; rex a Dog; a hasParent b.
    fn fixture(dict: &mut Dict) -> (V, Vec<[Id; 3]>) {
        let v = vocab(dict);
        let (dog, mammal, animal) = (ex(dict, "Dog"), ex(dict, "Mammal"), ex(dict, "Animal"));
        let (hp, rel, person) = (ex(dict, "hasParent"), ex(dict, "relatedTo"), ex(dict, "Person"));
        let (rex, a, b) = (ex(dict, "rex"), ex(dict, "a"), ex(dict, "b"));
        let base = vec![
            [dog, v.sc, mammal],
            [mammal, v.sc, animal],
            [hp, v.sp, rel],
            [hp, v.dom, person],
            [hp, v.rng, person],
            [rex, v.ty, dog],
            [a, hp, b],
        ];
        (v, base)
    }

    /// Every closure triple that is not asserted has a `why()` whose every node is either an
    /// asserted base triple or a valid single application of rdfs2/3/5/7/9/11 to its two
    /// premises, and whose root is the triple asked about.
    #[cfg(feature = "explain")]
    fn assert_whys_valid(g: &MaterializedGraph, dict: &Dict, base: &FxHashSet<[Id; 3]>) {
        use crate::explain::id_triple_strings;
        let vv = vocab(&mut dict.clone());
        let [ty, sc, sp] = id_triple_strings(dict, [vv.ty, vv.sc, vv.sp]);
        let [dom, rng, _] = id_triple_strings(dict, [vv.dom, vv.rng, vv.ty]);
        let base_s: FxHashSet<[String; 3]> =
            base.iter().map(|&t| id_triple_strings(dict, t)).collect();
        let valid = |rule: &str, c: &[String; 3], x: &[String; 3], y: &[String; 3]| -> bool {
            let one = |a: &[String; 3], b: &[String; 3]| match rule {
                "rdfs11" | "rdfs5" => {
                    let r = if rule == "rdfs11" { &sc } else { &sp };
                    &a[1] == r
                        && &b[1] == r
                        && a[2] == b[0]
                        && c == &[a[0].clone(), r.clone(), b[2].clone()]
                }
                "rdfs9" => {
                    a[1] == sc
                        && b[1] == ty
                        && b[2] == a[0]
                        && c == &[b[0].clone(), ty.clone(), a[2].clone()]
                }
                "rdfs7" => {
                    a[1] == sp && b[1] == a[0] && c == &[b[0].clone(), a[2].clone(), b[2].clone()]
                }
                "rdfs2" => {
                    a[1] == dom && b[1] == a[0] && c == &[b[0].clone(), ty.clone(), a[2].clone()]
                }
                "rdfs3" => {
                    a[1] == rng && b[1] == a[0] && c == &[b[2].clone(), ty.clone(), a[2].clone()]
                }
                _ => false,
            };
            one(x, y) || one(y, x)
        };
        for t in g.closure() {
            if base.contains(&t) {
                continue;
            }
            let proof = g
                .why(dict, t)
                .unwrap_or_else(|| panic!("no why() for {:?}", id_triple_strings(dict, t)));
            assert_eq!(proof.conclusion(), &id_triple_strings(dict, t));
            for n in proof.nodes() {
                if n.rule == "asserted" {
                    assert!(
                        base_s.contains(&n.conclusion),
                        "asserted leaf not in base: {:?}",
                        n.conclusion
                    );
                } else {
                    assert_eq!(n.premises.len(), 2, "{} node {:?}", n.rule, n.conclusion);
                    let (x, y) = (
                        &proof.nodes()[n.premises[0] as usize],
                        &proof.nodes()[n.premises[1] as usize],
                    );
                    assert!(
                        valid(&n.rule, &n.conclusion, &x.conclusion, &y.conclusion),
                        "invalid {} step {:?} from {:?}, {:?}",
                        n.rule,
                        n.conclusion,
                        x.conclusion,
                        y.conclusion
                    );
                }
            }
        }
    }

    fn check_step(g: &MaterializedGraph, dict: &mut Dict, base: &FxHashSet<[Id; 3]>) {
        assert_matches_oracle(g, dict, base);
        #[cfg(feature = "explain")]
        assert_whys_valid(g, dict, base);
    }

    /// #5090 meta schemas (a schema property with a domain, or a sub-property of a schema
    /// property): construction, every single-triple delete and re-insert, and an insert-only
    /// build-up must all equal the batch closure, including across meta/non-meta transitions,
    /// and (with `explain`) every derived triple keeps a valid `why()`.
    #[test]
    fn meta_schema_insert_delete_match_batch() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let mut e = |l: &str| ex(&mut dict, l);
        let (thing, x, c, d, a, b, cc) =
            (e("Thing"), e("x"), e("C"), e("D"), e("A"), e("B"), e("CC"));
        let (sub, kind, spo, p, q, s_, o_) = (
            e("sub"),
            e("kind"),
            e("spo"),
            e("p"),
            e("q"),
            e("s"),
            e("o"),
        );
        let cases: Vec<Vec<[Id; 3]>> = vec![
            vec![[v.ty, v.dom, thing], [x, v.ty, c]],
            vec![[sub, v.sp, v.sc], [a, sub, b], [b, v.sc, cc], [x, v.ty, a]],
            vec![[kind, v.sp, v.ty], [x, kind, c], [c, v.sc, d]],
            vec![[v.ty, v.dom, thing], [x, v.ty, c], [c, v.sc, d]],
            vec![[spo, v.sp, v.sp], [p, spo, q], [s_, p, o_]],
            // Review example: an ordinary two-edge rdfs11 proof must survive meta mode.
            vec![[a, v.sc, b], [b, v.sc, cc], [v.ty, v.dom, thing]],
            // #6784: `a sc cc` is both a transitivity conclusion and an rdfs7 edge, plus a
            // cycle, so a delete must rederive edges as well as facts.
            vec![
                [sub, v.sp, v.sc],
                [a, v.sc, b],
                [b, v.sc, cc],
                [a, sub, cc],
                [cc, v.sc, a],
                [x, v.ty, a],
            ],
        ];
        for base in cases {
            let full: FxHashSet<[Id; 3]> = base.iter().copied().collect();
            let mut g = MaterializedGraph::new(&mut dict, &base);
            check_step(&g, &mut dict, &full);
            for &t in &base {
                let mut rest = full.clone();
                rest.remove(&t);
                assert_eq!(g.delete(&[t]), 1);
                check_step(&g, &mut dict, &rest);
                assert_eq!(g.insert(&[t]), 1);
                check_step(&g, &mut dict, &full);
            }
            let mut g = MaterializedGraph::new(&mut dict, &[]);
            let mut sofar: FxHashSet<[Id; 3]> = FxHashSet::default();
            for &t in base.iter().rev() {
                g.insert(&[t]);
                sofar.insert(t);
                check_step(&g, &mut dict, &sofar);
            }
        }
    }

    /// Randomized differential: small graphs over a vocabulary that includes the RDFS schema
    /// properties in every position (so most are meta). The incremental graph, built and then
    /// grown triple by triple, must equal the batch closure at every step.
    #[test]
    fn meta_schema_random_differential() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let mut terms: Vec<Id> = vec![v.ty, v.sc, v.sp, v.dom, v.rng];
        for i in 0..6 {
            terms.push(ex(&mut dict, &format!("n{i}")));
        }
        let mut seed: u64 = 0x5090;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        for _ in 0..400 {
            let len = 4 + next(10);
            let triples: Vec<[Id; 3]> = (0..len)
                .map(|_| {
                    [
                        terms[next(terms.len())],
                        terms[next(terms.len())],
                        terms[next(terms.len())],
                    ]
                })
                .collect();
            // The batch closure itself agrees with a rule-by-rule semi-naive evaluation.
            let all: FxHashSet<[Id; 3]> = triples.iter().copied().collect();
            let vv = crate::Vocab::intern(&mut dict);
            let mut idx = crate::RdfsIndex::default();
            let mut seen = all.clone();
            let mut work: Vec<[Id; 3]> = seen.iter().copied().collect();
            let mut out = Vec::new();
            while let Some(t) = work.pop() {
                idx.insert(t, &vv);
                out.clear();
                idx.derive(t, &vv, &mut out);
                work.extend(out.drain(..).filter(|&d| seen.insert(d)));
            }
            assert_eq!(
                oracle(&mut dict, &all),
                seen,
                "batch closure != rule-by-rule fixpoint"
            );
            let (head, tail) = triples.split_at(len / 2);
            let mut g = MaterializedGraph::new(&mut dict, head);
            let mut sofar: FxHashSet<[Id; 3]> = head.iter().copied().collect();
            check_step(&g, &mut dict, &sofar);
            for &t in tail {
                g.insert(&[t]);
                sofar.insert(t);
                check_step(&g, &mut dict, &sofar);
            }
            if let Some(&t) = head.first() {
                g.delete(&[t]);
                sofar.remove(&t);
                check_step(&g, &mut dict, &sofar);
            }
            // #6784: a random stream of inserts and (multi-triple) deletes.
            for _ in 0..8 {
                if next(2) == 0 || sofar.is_empty() {
                    let t = [
                        terms[next(terms.len())],
                        terms[next(terms.len())],
                        terms[next(terms.len())],
                    ];
                    g.insert(&[t]);
                    sofar.insert(t);
                } else {
                    let mut present: Vec<[Id; 3]> = sofar.iter().copied().collect();
                    present.sort_unstable();
                    let gone: Vec<[Id; 3]> = (0..1 + next(3))
                        .map(|_| present[next(present.len())])
                        .collect();
                    g.delete(&gone);
                    for t in &gone {
                        sofar.remove(t);
                    }
                }
                check_step(&g, &mut dict, &sofar);
            }
        }
    }

    /// #6784: on a meta schema a delete is maintained by delete-and-rederive over the
    /// fixpoint, not by rebuilding it. ABox deletes and TBox deletes that keep the schema meta
    /// never fall back, and the closure stays equal to batch through cycles and alternative
    /// derivations.
    #[test]
    fn meta_schema_delete_is_incremental() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let thing = ex(&mut dict, "Thing");
        let k: Vec<Id> = (0..6).map(|i| ex(&mut dict, &format!("K{i}"))).collect();
        let (x, y) = (ex(&mut dict, "x"), ex(&mut dict, "y"));
        let mut base = vec![[v.ty, v.dom, thing]];
        for w in k.windows(2) {
            base.push([w[0], v.sc, w[1]]);
        }
        base.push([k[3], v.sc, k[1]]); // a cycle K1 -> K2 -> K3 -> K1
        base.push([k[0], v.sc, k[2]]); // a shortcut: alternative derivations
        base.extend([[x, v.ty, k[0]], [x, v.ty, k[2]], [y, v.ty, k[4]]]);
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
        check_step(&g, &mut dict, &set);
        for t in [
            [x, v.ty, k[0]],
            [k[1], v.sc, k[2]],
            [y, v.ty, k[4]],
            [k[3], v.sc, k[1]],
        ] {
            assert_eq!(g.delete(&[t]), 1);
            set.remove(&t);
            check_step(&g, &mut dict, &set);
        }
        let two = [[x, v.ty, k[2]], [k[0], v.sc, k[2]]];
        assert_eq!(g.delete(&two), 2);
        for t in &two {
            set.remove(t);
        }
        check_step(&g, &mut dict, &set);
        assert_eq!(
            g.full_rebuilds(),
            0,
            "a meta-schema delete must not rebuild the closure"
        );
    }

    /// #6842 review: an identity (`subClassOf subPropertyOf subClassOf`) or cyclic property
    /// rewrite re-derives every transitive conclusion of a chain through rdfs7. Those
    /// conclusions must not become traversal edges (that makes transitivity cubic), across
    /// inserts and deletes alike, and the closure must still equal batch.
    #[test]
    fn meta_schema_rewrites_keep_edges_sparse() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let (thing, x, p) = (
            ex(&mut dict, "Thing"),
            ex(&mut dict, "x"),
            ex(&mut dict, "p"),
        );
        let k: Vec<Id> = (0..40).map(|i| ex(&mut dict, &format!("K{i}"))).collect();
        let identity = vec![[v.sc, v.sp, v.sc]];
        let cycle = vec![[v.sc, v.sp, p], [p, v.sp, v.sc]];
        for rewrite in [identity, cycle] {
            let mut base = rewrite.clone();
            base.push([v.ty, v.dom, thing]);
            base.push([x, v.ty, k[0]]);
            for w in k.windows(2) {
                base.push([w[0], v.sc, w[1]]);
            }
            let sparse = |g: &MaterializedGraph| {
                let edges = g.meta.as_deref().expect("meta schema").edge_count();
                assert!(
                    edges <= 2 * k.len(),
                    "{edges} edges for a {}-class chain",
                    k.len()
                );
            };
            let mut g = MaterializedGraph::new(&mut dict, &[]);
            g.insert(&base);
            sparse(&g);
            let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
            check_step(&g, &mut dict, &set);
            let cut = [k[20], v.sc, k[21]];
            g.delete(&[cut]);
            set.remove(&cut);
            sparse(&g);
            check_step(&g, &mut dict, &set);
            g.insert(&[cut]);
            set.insert(cut);
            sparse(&g);
            check_step(&g, &mut dict, &set);
            let g = MaterializedGraph::new(&mut dict, &base);
            sparse(&g);
        }
    }

    /// #6842 review: many individuals share one class, so their typings sit in large index
    /// buckets. Single deletes (and re-inserts) go through the positional bucket removal and
    /// must keep the closure equal to batch.
    #[test]
    fn meta_schema_large_bucket_deletes() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let (thing, c, d) = (
            ex(&mut dict, "Thing"),
            ex(&mut dict, "C"),
            ex(&mut dict, "D"),
        );
        let xs: Vec<Id> = (0..120).map(|i| ex(&mut dict, &format!("x{i}"))).collect();
        let mut base = vec![[v.ty, v.dom, thing], [c, v.sc, d]];
        base.extend(xs.iter().map(|&x| [x, v.ty, c]));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
        for (i, &x) in xs.iter().enumerate().rev().step_by(3) {
            let t = [x, v.ty, c];
            assert_eq!(g.delete(&[t]), 1);
            set.remove(&t);
            if i % 2 == 0 {
                assert_eq!(g.insert(&[[x, v.ty, d]]), 1);
                set.insert([x, v.ty, d]);
            }
            if i % 10 == 0 {
                check_step(&g, &mut dict, &set);
            }
        }
        check_step(&g, &mut dict, &set);
        assert_eq!(g.full_rebuilds(), 0);
    }

    #[test]
    fn initial_materialization_matches_batch() {
        let mut dict = Dict::new();
        let (_, base) = fixture(&mut dict);
        let g = MaterializedGraph::new(&mut dict, &base);
        let set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
        assert_matches_oracle(&g, &mut dict, &set);
        assert_eq!(g.full_rebuilds(), 0, "new() is not a fallback rebuild");
        assert_eq!(g.base_len(), base.len());
        // sq-qcnn.16: exercise base_triples() iterator (previously uncovered).
        let base_via_iter: FxHashSet<[Id; 3]> = g.base_triples().collect();
        assert_eq!(base_via_iter, set, "base_triples() iterator yields the exact asserted set");
    }

    #[test]
    fn abox_insert_is_incremental_and_correct() {
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (dog, hp) = (ex(&mut dict, "Dog"), ex(&mut dict, "hasParent"));
        let (fido, c, d) = (ex(&mut dict, "fido"), ex(&mut dict, "c"), ex(&mut dict, "d"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        let delta = [[fido, v.ty, dog], [c, hp, d]];
        assert_eq!(g.insert(&delta), 2);
        set.extend(delta);
        assert_eq!(g.full_rebuilds(), 0, "ABox insert must not rebuild");
        assert_matches_oracle(&g, &mut dict, &set);
        // Spot-check entailments: fido is an Animal (rdfs9 chain); c is a Person (rdfs2).
        let (animal, person, ty) = (ex(&mut dict, "Animal"), ex(&mut dict, "Person"), v.ty);
        assert!(g.contains(&[fido, ty, animal]));
        assert!(g.contains(&[c, ty, person]));
    }

    #[test]
    fn abox_delete_is_incremental_and_correct() {
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (rex, dog, animal) = (ex(&mut dict, "rex"), ex(&mut dict, "Dog"), ex(&mut dict, "Animal"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        assert!(g.contains(&[rex, v.ty, animal]));
        assert_eq!(g.delete(&[[rex, v.ty, dog]]), 1);
        set.remove(&[rex, v.ty, dog]);
        assert_eq!(g.full_rebuilds(), 0, "ABox delete must not rebuild");
        assert!(!g.contains(&[rex, v.ty, animal]), "derived types retract with their support");
        assert_matches_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn deleted_base_fact_survives_if_still_derivable() {
        // (a relatedTo b) asserted AND derived from (a hasParent b) via rdfs7. Deleting the
        // assertion must keep it (count > 0); deleting (a hasParent b) too must drop it.
        // This is exactly the case DRed needs its rederivation pass for.
        let mut dict = Dict::new();
        let (v, mut base) = fixture(&mut dict);
        let (a, b, hp, rel) =
            (ex(&mut dict, "a"), ex(&mut dict, "b"), ex(&mut dict, "hasParent"), ex(&mut dict, "relatedTo"));
        base.push([a, rel, b]); // assert what rdfs7 also derives
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.delete(&[[a, rel, b]]);
        set.remove(&[a, rel, b]);
        assert!(g.contains(&[a, rel, b]), "still derived from (a hasParent b)");
        assert_matches_oracle(&g, &mut dict, &set);

        g.delete(&[[a, hp, b]]);
        set.remove(&[a, hp, b]);
        assert!(!g.contains(&[a, rel, b]), "last support gone");
        let person = ex(&mut dict, "Person");
        assert!(!g.contains(&[a, v.ty, person]), "domain typing gone too");
        assert_matches_oracle(&g, &mut dict, &set);
        assert_eq!(g.full_rebuilds(), 0);
    }

    #[test]
    fn multi_support_counting() {
        // Two assertions both derive (s type Person) via hasParent's domain; the fact must
        // survive losing one support and die with the second.
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (s, o1, o2, hp, person) = (
            ex(&mut dict, "s"),
            ex(&mut dict, "o1"),
            ex(&mut dict, "o2"),
            ex(&mut dict, "hasParent"),
            ex(&mut dict, "Person"),
        );
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
        g.insert(&[[s, hp, o1], [s, hp, o2]]);
        set.extend([[s, hp, o1], [s, hp, o2]]);
        assert!(g.contains(&[s, v.ty, person]));

        g.delete(&[[s, hp, o1]]);
        set.remove(&[s, hp, o1]);
        assert!(g.contains(&[s, v.ty, person]), "second derivation still supports it");
        assert_matches_oracle(&g, &mut dict, &set);

        g.delete(&[[s, hp, o2]]);
        set.remove(&[s, hp, o2]);
        assert!(!g.contains(&[s, v.ty, person]), "count reached zero");
        assert_matches_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn insert_of_already_derived_fact_then_unwind() {
        // Insert (rex type Mammal), which is already derived. It must remain after the
        // deriving support (rex type Dog) goes, and only vanish when deleted itself.
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (rex, dog, mammal) = (ex(&mut dict, "rex"), ex(&mut dict, "Dog"), ex(&mut dict, "Mammal"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.insert(&[[rex, v.ty, mammal]]);
        set.insert([rex, v.ty, mammal]);
        assert_matches_oracle(&g, &mut dict, &set);

        g.delete(&[[rex, v.ty, dog]]);
        set.remove(&[rex, v.ty, dog]);
        assert!(g.contains(&[rex, v.ty, mammal]), "asserted, even though no longer derived");
        assert_matches_oracle(&g, &mut dict, &set);

        g.delete(&[[rex, v.ty, mammal]]);
        set.remove(&[rex, v.ty, mammal]);
        assert!(!g.contains(&[rex, v.ty, mammal]));
        assert_matches_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn noop_mutations() {
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (rex, dog, animal, ghost) =
            (ex(&mut dict, "rex"), ex(&mut dict, "Dog"), ex(&mut dict, "Animal"), ex(&mut dict, "ghost"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        assert_eq!(g.insert(&[[rex, v.ty, dog]]), 0, "duplicate insert is a no-op");
        assert_eq!(g.delete(&[[ghost, v.ty, dog]]), 0, "deleting absent triple is a no-op");
        assert_eq!(g.delete(&[[rex, v.ty, animal]]), 0, "derived-only facts cannot be deleted");
        assert!(g.contains(&[rex, v.ty, animal]));
        assert_matches_oracle(&g, &mut dict, &set);
        assert_eq!(g.full_rebuilds(), 0);
    }

    #[test]
    fn tbox_insert_triggers_rebuild_and_is_correct() {
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (animal, thing, rex) = (ex(&mut dict, "Animal"), ex(&mut dict, "Thing"), ex(&mut dict, "rex"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.insert(&[[animal, v.sc, thing]]);
        set.insert([animal, v.sc, thing]);
        assert_eq!(g.full_rebuilds(), 1, "TBox insert must fall back to full rematerialization");
        assert!(g.contains(&[rex, v.ty, thing]), "existing ABox re-swept against new TBox");
        assert_matches_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn tbox_delete_triggers_rebuild_and_is_correct() {
        let mut dict = Dict::new();
        let (v, base) = fixture(&mut dict);
        let (mammal, animal, rex) = (ex(&mut dict, "Mammal"), ex(&mut dict, "Animal"), ex(&mut dict, "rex"));
        let mut g = MaterializedGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.delete(&[[mammal, v.sc, animal]]);
        set.remove(&[mammal, v.sc, animal]);
        assert_eq!(g.full_rebuilds(), 1, "TBox delete must fall back to full rematerialization");
        assert!(!g.contains(&[rex, v.ty, animal]), "entailments through the removed edge gone");
        assert_matches_oracle(&g, &mut dict, &set);

        // Mixed batch (ABox + TBox) also rebuilds, once.
        let (dog, mammal2, fido) = (ex(&mut dict, "Dog"), ex(&mut dict, "Mammal"), ex(&mut dict, "fido"));
        g.insert(&[[fido, v.ty, dog], [mammal2, v.sc, animal]]);
        set.extend([[fido, v.ty, dog], [mammal2, v.sc, animal]]);
        assert_eq!(g.full_rebuilds(), 2);
        assert_matches_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn empty_graph() {
        let mut dict = Dict::new();
        let g = MaterializedGraph::new(&mut dict, &[]);
        assert!(g.is_empty());
        assert_eq!(g.closure(), Vec::<[Id; 3]>::new());
        assert_eq!(g.len(), 0);
    }

    // ───────────────────────── MaterializedOwlGraph (incremental OWL 2 RL) ────────────────

    fn owl_id(dict: &mut Dict, frag: &str) -> Id {
        dict.intern_iri(&format!("http://www.w3.org/2002/07/owl#{frag}"))
    }

    /// Oracle: from-scratch OWL-RL closure of `base` as a set, via the batch API.
    fn owl_oracle(dict: &mut Dict, base: &FxHashSet<[Id; 3]>) -> FxHashSet<[Id; 3]> {
        let mut v: Vec<[Id; 3]> = base.iter().copied().collect();
        crate::materialize_owl_rl(dict, &mut v);
        v.into_iter().collect()
    }

    fn assert_owl_oracle(g: &MaterializedOwlGraph, dict: &mut Dict, base: &FxHashSet<[Id; 3]>) {
        let inc: FxHashSet<[Id; 3]> = g.closure().into_iter().collect();
        let full = owl_oracle(dict, base);
        assert_eq!(inc, full, "incremental OWL closure != from-scratch closure");
        assert_eq!(g.len(), inc.len(), "len() inconsistent with closure()");
    }

    #[test]
    fn owl_transitive_chain_insert_and_delete() {
        // ancestorOf transitive; parentOf ⊑ ancestorOf. Insert a parent chain a→b→c→d, expect
        // the full ancestor closure incrementally; delete the middle link, expect exactly the
        // closure of the remainder (counting + transitive layer handles the retraction).
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let transitive = owl_id(&mut dict, "TransitiveProperty");
        let (anc, par) = (ex(&mut dict, "ancestorOf"), ex(&mut dict, "parentOf"));
        let (a, b, c, d) =
            (ex(&mut dict, "a"), ex(&mut dict, "b"), ex(&mut dict, "c"), ex(&mut dict, "d"));
        let base = vec![[anc, v.ty, transitive], [par, v.sp, anc]];
        let mut g = MaterializedOwlGraph::new(&mut dict, &base);
        assert_eq!(g.mode(), crate::OwlMode::CountingFixpoint);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        let chain = [[a, par, b], [b, par, c], [c, par, d]];
        g.insert(&mut dict, &chain);
        set.extend(chain);
        assert_eq!(g.full_rebuilds(), 0, "ABox insert must stay incremental");
        assert!(g.contains(&[a, anc, d]), "3-hop transitive entailment");
        assert!(g.contains(&[a, anc, c]));
        assert_owl_oracle(&g, &mut dict, &set);

        g.delete(&mut dict, &[[b, par, c]]);
        set.remove(&[b, par, c]);
        assert_eq!(g.full_rebuilds(), 0, "ABox delete must stay incremental");
        assert!(!g.contains(&[a, anc, d]), "the chain is severed");
        assert!(g.contains(&[a, anc, b]) && g.contains(&[c, anc, d]), "the stubs remain");
        assert_owl_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn owl_inverse_orientation_and_multi_support() {
        // hasPart inverseOf partOf, hasPart domain Whole. (x hasPart y) ⊢ (y partOf x) and
        // (x type Whole); the inverse-derived edge must retract with its support.
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let inv = owl_id(&mut dict, "inverseOf");
        let (hp, po, whole) =
            (ex(&mut dict, "hasPart"), ex(&mut dict, "partOf"), ex(&mut dict, "Whole"));
        let (x, y) = (ex(&mut dict, "x"), ex(&mut dict, "y"));
        let base = vec![[hp, inv, po], [hp, v.dom, whole]];
        let mut g = MaterializedOwlGraph::new(&mut dict, &base);
        assert_eq!(g.mode(), crate::OwlMode::CountingMono);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.insert(&mut dict, &[[x, hp, y]]);
        set.insert([x, hp, y]);
        assert!(g.contains(&[y, po, x]), "prp-inv orientation");
        assert!(g.contains(&[x, v.ty, whole]), "domain typing");
        assert_owl_oracle(&g, &mut dict, &set);

        // Assert the derived edge too: deleting the original must keep it (multi-support
        // via its own assertion), then deleting the assertion drops everything.
        g.insert(&mut dict, &[[y, po, x]]);
        set.insert([y, po, x]);
        g.delete(&mut dict, &[[x, hp, y]]);
        set.remove(&[x, hp, y]);
        assert!(g.contains(&[y, po, x]), "still asserted");
        assert!(g.contains(&[x, hp, y]), "re-derived from the inverse assertion");
        assert_owl_oracle(&g, &mut dict, &set);
        g.delete(&mut dict, &[[y, po, x]]);
        set.remove(&[y, po, x]);
        assert!(!g.contains(&[y, po, x]) && !g.contains(&[x, hp, y]));
        assert_owl_oracle(&g, &mut dict, &set);
        assert_eq!(g.full_rebuilds(), 0);
    }

    #[test]
    fn owl_domain_range_only_property_under_active_px() {
        // REGRESSION (mirrors rdfs::prop_expand_keeps_domain_range_only_properties): with the
        // property-orientation closure active (CountingMono via the inverse pair), a property
        // that has ONLY domain/range declarations is absent from the px map — emit_std must
        // fall through to the identity orientation (plain RDFS emission, matching the fixed
        // batch path), not drop its rdfs2/rdfs3 typing.
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let inv = owl_id(&mut dict, "inverseOf");
        let (q, r, p) = (ex(&mut dict, "q"), ex(&mut dict, "r"), ex(&mut dict, "p"));
        let (c, d, a, b) =
            (ex(&mut dict, "C"), ex(&mut dict, "D"), ex(&mut dict, "a"), ex(&mut dict, "b"));
        let base = vec![[q, inv, r], [p, v.dom, c], [p, v.rng, d]];
        let mut g = MaterializedOwlGraph::new(&mut dict, &base);
        assert_eq!(g.mode(), crate::OwlMode::CountingMono);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();

        g.insert(&mut dict, &[[a, p, b]]);
        set.insert([a, p, b]);
        assert_eq!(g.full_rebuilds(), 0, "ABox insert must stay incremental");
        assert!(g.contains(&[a, v.ty, c]), "rdfs2 domain typing under active px");
        assert!(g.contains(&[b, v.ty, d]), "rdfs3 range typing under active px");
        assert_owl_oracle(&g, &mut dict, &set);

        g.delete(&mut dict, &[[a, p, b]]);
        set.remove(&[a, p, b]);
        assert!(!g.contains(&[a, v.ty, c]), "domain typing retracts with its support");
        assert_owl_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn owl_tbox_mutation_rebuilds() {
        let mut dict = Dict::new();
        let v = vocab(&mut dict);
        let symmetric = owl_id(&mut dict, "SymmetricProperty");
        let near = ex(&mut dict, "near");
        let (x, y) = (ex(&mut dict, "x"), ex(&mut dict, "y"));
        let base = vec![[x, near, y]];
        let mut g = MaterializedOwlGraph::new(&mut dict, &base);
        let mut set: FxHashSet<[Id; 3]> = base.iter().copied().collect();
        assert!(!g.contains(&[y, near, x]));

        // Typing the property symmetric is a TBox mutation → rebuild, then the mirror holds.
        g.insert(&mut dict, &[[near, v.ty, symmetric]]);
        set.insert([near, v.ty, symmetric]);
        assert_eq!(g.full_rebuilds(), 1);
        assert!(g.contains(&[y, near, x]), "existing ABox re-swept under the new axiom");
        assert_owl_oracle(&g, &mut dict, &set);
    }

    #[test]
    fn owl_empty_graph() {
        let mut dict = Dict::new();
        let g = MaterializedOwlGraph::new(&mut dict, &[]);
        assert!(g.is_empty());
        assert_eq!(g.closure(), Vec::<[Id; 3]>::new());
    }
}
