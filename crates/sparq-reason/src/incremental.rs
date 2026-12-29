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
/// Owns the base (asserted) triples, the derived set with exact derivation counts, and the
/// closed TBox the counts were computed against. The full closure (base ∪ derived) is exposed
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
    /// set and result as [`crate::materialize_rdfs`]), recording the derivation counts that
    /// make subsequent [`insert`](Self::insert)/[`delete`](Self::delete) incremental.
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

    /// Insert base triples; the closure is updated incrementally (one sweep over the delta).
    /// Triples already asserted are ignored (set semantics). Returns the number of triples
    /// actually added to the base.
    ///
    /// If any *newly added* triple is a TBox triple (`subClassOf` / `subPropertyOf` /
    /// `domain` / `range`), v1 falls back to full re-materialization (see module docs).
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

    /// Delete base triples; the closure is updated incrementally by *decrementing* the exact
    /// derivation counts of the delta's consequences — derived facts disappear precisely when
    /// their last support goes (no overdelete/rederive pass needed; see module docs). Triples
    /// not currently asserted — including derived-only facts — are ignored. Returns the number
    /// of triples actually removed from the base.
    ///
    /// TBox deletions fall back to full re-materialization (v1), like [`insert`](Self::insert).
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

    /// How many times a mutation fell back to full re-materialization (TBox changes; v1).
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
/// deletes — the OWL sibling of [`MaterializedGraph`]. The closure always equals what
/// [`crate::materialize_owl_rl`] would produce from scratch on the current base (the
/// differential property tests assert exactly that after every random edit batch).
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
// Incremental N3 maintenance — the NAF-free / input-stratified fast path
// ════════════════════════════════════════════════════════════════════════════════════════
//
// Extends the counting approach to Notation3 forward rules (`{ premise } => { conclusion }`).
// Unlike RDFS/OWL the rule set is USER-SUPPLIED, so whether counting applies is decided by
// ANALYSIS of the parsed rules (once, at construction):
//
// * **Counting** (the fast path) requires the rule set to be *monotone with input-stratified
//   negation*:
//   - forward rules only (no `<=`/log:isImpliedBy);
//   - plain premise/conclusion atoms with GROUND IRI predicates and Iri/Lit/Var terms
//     (no blanks — conclusion blanks are existentials minted fresh per firing, which breaks
//     the insert/delete emission symmetry counting needs);
//   - builtins from a verified-parity whitelist: `log:uri`, `log:equalTo`/`notEqualTo`,
//     `string:concatenation`, `string:scrape`, `string:encodeForUri` (each mirrors the
//     engine's evaluation exactly — see `eval_n3_builtin`); any other SWAP-vocabulary
//     predicate (math:/list:/time:/other log:/string:) disqualifies;
//   - negation as failure ONLY in the engine's documented store-scoped idiom — `?UNSCOPED
//     log:notIncludes { pattern }` with an unbound, otherwise-unused subject — and only over
//     predicates **no rule derives** (input-only). Guard truth then depends solely on base
//     facts, so it is CONSTANT across ABox deltas; a delta that touches a guard predicate
//     triggers the documented full-rebuild fallback (the OWL TBox-mutation analogue).
//
// * **Recursion** is allowed: the predicate dependency graph (premise pred → conclusion pred
//   per rule) is condensed into SCCs. Rules concluding into a recursive SCC form a **layer**
//   (the generalization of the OWL `prp-trp` transitive layer): the layer's fact set is the
//   local fixpoint of its rules over the facts of its input + SCC predicates, recomputed —
//   cost proportional to those predicates' extents, never the dataset — whenever a delta
//   touches them, and the old/new diff joins the propagation as virtual facts. A fact that is
//   BOTH asserted and layer-derivable is charged to the base (it seeds the local fixpoint, so
//   it is excluded from the layer's derived set), so asserting or retracting its base copy
//   hands ownership over without changing the closure; that hand-off is settled by the same
//   local layer re-derivation (`sq-6tykl.6`) rather than by a full rematerialization.
//   The hand-off is LAZY, and deliberately so: a mutation whose facts are all already settled
//   (asserting a fact the closure already has; retracting one the layer or a count still
//   supports) contributes NOTHING to `pending`, so `propagate` recomputes no layer and
//   `layer_derived` keeps its copy while `base` also holds one. That transient double
//   ownership is INERT, not stale — `recompute_layer`'s `stale_own` test is guarded by
//   `!base && !counts`, so while the base copy exists the layer's entry can never suppress a
//   seed, and the layer's local fixpoint is identical whether the fact arrives as a seed or
//   as its own derivation. The first recompute that layer does see re-attributes it (the fact
//   turns up in that round's `removed`, which is exactly what the hand-off branch in
//   `propagate` absorbs). Nothing in between can observe the difference: the only consult
//   that reads `layer_derived` without the base guard is `delete`'s `in_any_layer`
//   short-circuit, and there the entry is accurate — the layer really does still derive the
//   fact, because a mutation that could have changed that would have hit `pending`. Counting
//   handles everything outside the SCCs exactly: per derived fact, the count of rule firings
//   (computed with the classic delta-rewriting: for a delta at plain-atom position i, atoms
//   before i match the pre-delta store, atom i the delta, atoms after i the post-delta store
//   — each changed firing counted exactly once).
//
// * Everything else runs in **fallback mode**: every effective mutation re-materializes by
//   serializing the base back to N3 and running [`crate::reason_n3_terms`] (always correct,
//   just not incremental). Fallback is also entered at RUNTIME (sticky, with the reason
//   recorded) if evaluation meets data the parity whitelist does not cover — e.g.
//   `string:concatenation` over decimal/double literals or rdf:first/rest data lists —
//   and per-rebuild if `log:implies` is asserted as DATA (the engine would parse it as a
//   rule; the analysis only sees the construction-time rule set).
//
// The closure always equals a from-scratch engine run on (rules ∪ current base) — the
// differential property test (tests/incremental_n3_prop.rs) asserts exactly that after
// every random edit batch, for counting, layered-recursive, guarded, and fallback profiles.
//
// * **Closure limits** (GH #6854): the graph's `ClosureLimits` (`with_limits`) bound the
//   counting path too. Each builtin substitutes through `bounded::substitute` and sizes
//   its result with the text engine's checkpoint before building it (conclusions are
//   simple terms and build nothing new); each propagation wave, and each round of a
//   layer's local fixpoint, is one round of a `ClosureRounds` allowance. A term refused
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
    /// The rule set qualified for exact counting (+ recursive-SCC layers); ABox deltas are
    /// incremental, guard-predicate deltas rebuild.
    Counting,
    /// Every mutation re-materializes through the batch N3 engine (reason recorded — see
    /// [`MaterializedN3Graph::fallback_reason`]).
    Fallback,
}

type NB = FxHashMap<String, N3Term>;

/// A layer recomputation's (added, removed) diff of its derived facts.
type LayerDiff = (Vec<[N3Term; 3]>, Vec<[N3Term; 3]>);

/// Facts + the lookup indexes premise joins need ((pred,subj)→objects, (pred,obj)→subjects,
/// pred→facts). The Term-level sibling of the engine's private `FactIndex`.
#[derive(Default)]
struct N3Index {
    all: FxHashSet<[N3Term; 3]>,
    pred: FxHashMap<N3Term, Vec<[N3Term; 3]>>,
    ps: FxHashMap<(N3Term, N3Term), Vec<N3Term>>,
    po: FxHashMap<(N3Term, N3Term), Vec<N3Term>>,
}

impl N3Index {
    fn insert(&mut self, f: [N3Term; 3]) -> bool {
        if !self.all.insert(f.clone()) {
            return false;
        }
        let [s, p, o] = f;
        self.pred.entry(p.clone()).or_default().push([s.clone(), p.clone(), o.clone()]);
        self.ps.entry((p.clone(), s.clone())).or_default().push(o.clone());
        self.po.entry((p, o)).or_default().push(s);
        true
    }
    fn remove(&mut self, f: &[N3Term; 3]) -> bool {
        if !self.all.remove(f) {
            return false;
        }
        let [s, p, o] = f;
        if let Some(v) = self.pred.get_mut(p) {
            if let Some(ix) = v.iter().position(|x| x == f) {
                v.swap_remove(ix);
            }
        }
        if let Some(v) = self.ps.get_mut(&(p.clone(), s.clone())) {
            if let Some(ix) = v.iter().position(|x| x == o) {
                v.swap_remove(ix);
            }
        }
        if let Some(v) = self.po.get_mut(&(p.clone(), o.clone())) {
            if let Some(ix) = v.iter().position(|x| x == s) {
                v.swap_remove(ix);
            }
        }
        true
    }
    fn contains(&self, f: &[N3Term; 3]) -> bool {
        self.all.contains(f)
    }
    /// Candidate facts for an APPLIED pattern (predicate always ground per qualification).
    fn candidates(&self, s: &N3Term, p: &N3Term, o: &N3Term) -> Vec<[N3Term; 3]> {
        let s_ground = !matches!(s, N3Term::Var(_));
        let o_ground = !matches!(o, N3Term::Var(_));
        if s_ground {
            return match self.ps.get(&(p.clone(), s.clone())) {
                Some(objs) => objs
                    .iter()
                    .filter(|obj| !o_ground || *obj == o)
                    .map(|obj| [s.clone(), p.clone(), obj.clone()])
                    .collect(),
                None => Vec::new(),
            };
        }
        if o_ground {
            return match self.po.get(&(p.clone(), o.clone())) {
                Some(subs) => subs.iter().map(|sub| [sub.clone(), p.clone(), o.clone()]).collect(),
                None => Vec::new(),
            };
        }
        self.pred.get(p).cloned().unwrap_or_default()
    }
}

/// The whitelisted builtins (each verified against the engine's implementation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum N3Builtin {
    LogUri,
    LogEq,
    LogNe,
    Concat,
    Scrape,
    EncodeForUri,
}

#[derive(Clone)]
enum N3Atom {
    /// A store join; `plain_ix` is its position among the rule's plain atoms (the
    /// delta-rewriting partitions by it).
    Plain { pat: [N3Term; 3], plain_ix: usize },
    Builtin { op: N3Builtin, s: N3Term, o: N3Term },
    /// `?UNSCOPED log:notIncludes { inner… }`: passes a binding iff the inner conjunction has
    /// NO match in the (input-only) guard predicates' extents.
    Guard { inner: Vec<[N3Term; 3]> },
}

#[derive(Clone)]
struct N3CompiledRule {
    /// Atoms in evaluation order (the engine's `order_premise` mirrored).
    atoms: Vec<N3Atom>,
    conclusions: Vec<[N3Term; 3]>,
}

struct N3LayerDef {
    rules: Vec<N3CompiledRule>,
    /// Predicates whose facts feed the layer (plain premise preds ∪ SCC preds): a delta
    /// touching any of them re-runs the layer's local fixpoint.
    relevant: FxHashSet<String>,
}

struct N3Compiled {
    counted: Vec<N3CompiledRule>,
    layers: Vec<N3LayerDef>,
    guard_preds: FxHashSet<String>,
}

/// An N3-rule-materialized fact set maintained **incrementally** under base inserts and
/// deletes — the N3 sibling of [`MaterializedGraph`] / [`MaterializedOwlGraph`], operating at
/// the [`Term`](crate::n3::Term) level. The closure always equals a from-scratch
/// [`crate::reason_n3_terms`] run over the rules document plus the current base.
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
    /// Per-layer derived facts (parallel to `compiled.layers`).
    layer_derived: Vec<FxHashSet<[N3Term; 3]>>,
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

/// Evaluation phase of a non-seed plain atom relative to the delta seed (the counting
/// delta-rewriting; `Free` = no delta context, e.g. the layer fixpoint).
#[derive(Clone, Copy, PartialEq)]
enum N3Phase {
    Pre,
    Post,
    Free,
}

struct N3Cx<'a> {
    /// Plain-atom store (the global membership index, or a layer's local index).
    facts: &'a N3Index,
    /// Guard scope — always the GLOBAL index (guard predicates are input-only, so their
    /// extents there equal the base extents at all times).
    guards: &'a N3Index,
    /// The current round's delta and its sign (true = insert: `facts` already contains it;
    /// false = delete: `facts` no longer contains it).
    delta: Option<(&'a FxHashSet<[N3Term; 3]>, bool)>,
    /// Set when evaluation meets data the parity whitelist does not cover.
    unsupported: &'a Cell<bool>,
    /// The graph's cut record ([`crate::n3::bounded::Truncation`]). Kept apart from
    /// `unsupported`: a cut changes no result, so it never switches the evaluation path.
    cuts: &'a crate::n3::bounded::Truncation,
    /// The round's join-work allowance ([`bounded::JoinWork`]), refused on `cuts`.
    work: &'a bounded::JoinWork,
}

impl N3Cx<'_> {
    fn atom_candidates(
        &self,
        s: &N3Term,
        p: &N3Term,
        o: &N3Term,
        phase: N3Phase,
    ) -> Vec<[N3Term; 3]> {
        let mut out = self.facts.candidates(s, p, o);
        match (self.delta, phase) {
            // Insert round, pre-seed position: the OLD store = index minus the delta.
            (Some((d, true)), N3Phase::Pre) => out.retain(|f| !d.contains(f)),
            // Delete round, post-seed position: the OLD store = index plus the delta.
            (Some((d, false)), N3Phase::Post) => {
                let s_ground = !matches!(s, N3Term::Var(_));
                let o_ground = !matches!(o, N3Term::Var(_));
                for f in d.iter() {
                    if &f[1] == p && (!s_ground || &f[0] == s) && (!o_ground || &f[2] == o) {
                        out.push(f.clone());
                    }
                }
            }
            _ => {}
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
    for k in 0..3 {
        if !n3_unify(&pat[k], &fact[k], &mut nb) {
            return None;
        }
    }
    Some(nb)
}

/// Does the guard's inner conjunction match anywhere in the guard scope (under `b`; inner
/// free variables are wildcards, bindings never leak — the engine's notIncludes semantics)?
fn n3_guard_matches(inner: &[[N3Term; 3]], cx: &N3Cx, b: &NB) -> bool {
    let mut binds = vec![b.clone()];
    for pat in inner {
        let mut next = Vec::new();
        for bb in &binds {
            let (s, o) = (n3_apply(&pat[0], bb), n3_apply(&pat[2], bb));
            for f in cx.guards.candidates(&s, &pat[1], &o) {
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
        N3Builtin::LogUri => {
            let ov = bounded::substitute(o, b, run)?;
            let mut nb = b.clone();
            match (&sv, &ov) {
                (N3Term::Iri(i), _) => {
                    if uri_refused(run, run, i, true) {
                        return None;
                    }
                    let lit = N3Term::Lit(i.clone(), N3_XSD_STRING.into(), None);
                    n3_unify(o, &lit, &mut nb).then_some(nb)
                }
                (N3Term::Var(_), N3Term::Lit(v, _, _)) => {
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

/// Evaluate one rule's premise. `seed = Some((plain_ix, fact))` is the counting
/// delta-rewriting: the seed plain atom matches exactly `fact`; plain atoms BEFORE it (by
/// their ORIGINAL `plain_ix`) match the pre-delta store, atoms after it the post-delta store
/// (see [`N3Cx::atom_candidates`]).
///
/// EVALUATION order is dynamic — joins are commutative, so the binding set is unchanged —
/// to keep each step anchored: the seed atom runs first, then greedily the most-bound plain
/// atom / any ready builtin; guards (pure filters over already-bound variables) run last,
/// which is where the engine's `order_premise` lands them too. Without this, atoms placed
/// before the seed in premise order would enumerate whole predicate extents per seed fact
/// (quadratic in the extent — measured 18s on the 1k-doc WAC pod, vs ~1s with anchoring).
fn n3_fire(rule: &N3CompiledRule, cx: &N3Cx, seed: Option<(usize, &[N3Term; 3])>) -> Vec<NB> {
    let mut binds: Vec<NB> = vec![NB::default()];
    let mut bound: FxHashSet<String> = FxHashSet::default();
    let mut remaining: Vec<&N3Atom> = Vec::with_capacity(rule.atoms.len());
    // Seed first.
    for atom in &rule.atoms {
        if let (N3Atom::Plain { pat, plain_ix }, Some((six, f))) = (atom, seed) {
            if *plain_ix == six {
                let mut next = Vec::new();
                for b in &binds {
                    if let Some(nb) = n3_unify_atom(pat, f, b) {
                        if !cx.work.charge(1, cx.cuts) {
                            return Vec::new();
                        }
                        next.push(nb);
                    }
                }
                binds = next;
                for t in pat {
                    n3_term_vars(t, &mut bound);
                }
                continue;
            }
        }
        remaining.push(atom);
    }
    let anchored = |t: &N3Term, bound: &FxHashSet<String>| match t {
        N3Term::Var(v) => bound.contains(v),
        _ => true,
    };
    while !remaining.is_empty() && !binds.is_empty() {
        // Pick: ready builtin > most-anchored plain atom > guard (last).
        let mut pick: Option<usize> = None;
        let mut best_score = -1i32;
        for (i, atom) in remaining.iter().enumerate() {
            match atom {
                N3Atom::Builtin { op, s, o } => {
                    let s_ready = {
                        let mut vs = FxHashSet::default();
                        n3_term_vars(s, &mut vs);
                        vs.is_subset(&bound)
                    };
                    let o_ready = {
                        let mut vs = FxHashSet::default();
                        n3_term_vars(o, &mut vs);
                        vs.is_subset(&bound)
                    };
                    let ready = match op {
                        N3Builtin::LogEq | N3Builtin::LogNe => s_ready && o_ready,
                        N3Builtin::LogUri => s_ready || o_ready,
                        _ => s_ready,
                    };
                    if ready {
                        pick = Some(i);
                        break;
                    }
                }
                N3Atom::Plain { pat, .. } => {
                    let score = i32::from(anchored(&pat[0], &bound))
                        + i32::from(anchored(&pat[2], &bound));
                    if score > best_score {
                        best_score = score;
                        pick = Some(i);
                    }
                }
                N3Atom::Guard { .. } => {}
            }
        }
        // Only guards (or a never-ready builtin) left: take the first remaining.
        let i = pick.unwrap_or(0);
        let atom = remaining.remove(i);
        match atom {
            N3Atom::Plain { pat, plain_ix } => {
                let phase = match seed {
                    Some((six, _)) if *plain_ix < six => N3Phase::Pre,
                    Some(_) => N3Phase::Post,
                    None => N3Phase::Free,
                };
                let mut next = Vec::new();
                for b in &binds {
                    let (s, o) = (n3_apply(&pat[0], b), n3_apply(&pat[2], b));
                    for f in cx.atom_candidates(&s, &pat[1], &o, phase) {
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
                for t in pat {
                    n3_term_vars(t, &mut bound);
                }
            }
            N3Atom::Builtin { op, s, o } => {
                binds = binds
                    .into_iter()
                    .filter_map(|b| eval_n3_builtin(*op, s, o, &b, cx.unsupported, cx.cuts))
                    .collect();
                n3_term_vars(s, &mut bound);
                n3_term_vars(o, &mut bound);
            }
            N3Atom::Guard { inner } => {
                binds.retain(|b| !n3_guard_matches(inner, cx, b));
            }
        }
    }
    // The firings [`n3_emit`] instantiates, charged before any is built.
    if !cx.work.charge(binds.len().saturating_mul(rule.conclusions.len()), cx.cuts) {
        return Vec::new();
    }
    binds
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

fn n3_term_vars(t: &N3Term, out: &mut FxHashSet<String>) {
    match t {
        N3Term::Var(v) => {
            out.insert(v.clone());
        }
        N3Term::List(ms) => ms.iter().for_each(|m| n3_term_vars(m, out)),
        N3Term::Formula(ts) => {
            ts.iter().for_each(|r| r.iter().for_each(|m| n3_term_vars(m, out)))
        }
        _ => {}
    }
}

/// Mirror of the engine's `order_premise`, restricted to the categories the whitelist admits
/// (plain joins always ready and in order; comparisons need both sides; log:uri either side;
/// functional builtins the subject; guards the — never-produced — subject, so they run when
/// nothing else is ready, exactly like the engine).
fn n3_order_premise(premise: &[[N3Term; 3]]) -> Vec<[N3Term; 3]> {
    let vars_of = |t: &N3Term| {
        let mut s = FxHashSet::default();
        n3_term_vars(t, &mut s);
        s
    };
    let is_scope = |p: &N3Term| {
        n3_pred_iri(p).is_some_and(|i| {
            matches!(i.strip_prefix(N3_LOG), Some("includes" | "notIncludes" | "supports"))
        })
    };
    let mut remaining: Vec<usize> = (0..premise.len()).collect();
    let mut produced: FxHashSet<String> = FxHashSet::default();
    let mut out = Vec::new();
    while !remaining.is_empty() {
        let ready = |i: usize| -> bool {
            let pat = &premise[i];
            let kind = n3_pred_iri(&pat[1]).and_then(n3_whitelisted);
            if kind.is_none() && !is_scope(&pat[1]) {
                return true; // join atom
            }
            let subj_ready = vars_of(&pat[0]).is_subset(&produced);
            let obj_ready = vars_of(&pat[2]).is_subset(&produced);
            match kind {
                Some(N3Builtin::LogEq | N3Builtin::LogNe) => subj_ready && obj_ready,
                Some(N3Builtin::LogUri) => subj_ready || obj_ready,
                Some(_) => subj_ready,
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
    struct RawRule {
        atoms: Vec<N3Atom>,
        conclusions: Vec<[N3Term; 3]>,
        premise_preds: FxHashSet<String>,
        conclusion_preds: FxHashSet<String>,
        guard_preds: FxHashSet<String>,
    }
    let not_includes = n3_iri(N3_LOG, "notIncludes");
    let mut raws: Vec<RawRule> = Vec::new();
    for (rix, rule) in parsed.rules.iter().enumerate() {
        // A premise's own universal (GH #6882) needs the batch engine's firing check.
        if crate::n3::premise_universals(&rule.premise).is_some() {
            return Err(format!(
                "rule {rix}: premise-local @forAll universal (matched by the batch engine)"
            ));
        }
        let ordered = n3_order_premise(&rule.premise);
        let mut atoms = Vec::new();
        let mut n_plain = 0usize;
        let mut premise_preds = FxHashSet::default();
        let mut guard_preds = FxHashSet::default();
        let mut guard_subject_vars: Vec<String> = Vec::new();
        for pat in &ordered {
            let Some(p) = n3_pred_iri(&pat[1]) else {
                return Err(format!("rule {rix}: variable/non-IRI predicate in premise"));
            };
            if let Some(op) = n3_whitelisted(p) {
                for t in [&pat[0], &pat[2]] {
                    if matches!(t, N3Term::Formula(_)) {
                        return Err(format!("rule {rix}: formula argument to builtin {p}"));
                    }
                }
                atoms.push(N3Atom::Builtin { op, s: pat[0].clone(), o: pat[2].clone() });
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
                    guard_preds.insert(ip.to_string());
                }
                guard_subject_vars.push(sv.clone());
                atoms.push(N3Atom::Guard { inner: inner.clone() });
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
            premise_preds.insert(p.to_string());
            atoms.push(N3Atom::Plain { pat: pat.clone(), plain_ix: n_plain });
            n_plain += 1;
        }
        // Counting propagation seeds emissions ONLY from N3Atom::Plain premise atoms
        // (see `propagate` / the rematerialize seed). A rule with NO plain join atom — an empty
        // premise `{}` rule or a builtin/guard-only premise — would therefore never fire in
        // counting mode, so its conclusions would be missing from the maintained closure even
        // though the batch engine (reason_n3_terms) derives them. Reject such rules so the graph
        // runs in Fallback mode (always correct). See reviews 1868 / 1884.
        if n_plain == 0 {
            return Err(format!(
                "rule {rix}: premise has no plain join atom (empty or builtin/guard-only premise) \
                 — outside the counting profile (seeds only from plain premise atoms)"
            ));
        }
        // The guard subject (?UNSCOPED) must stay unbound: at most this one occurrence.
        for sv in &guard_subject_vars {
            let occurrences: usize = ordered
                .iter()
                .flat_map(|pat| pat.iter())
                .chain(rule.conclusion.iter().flat_map(|c| c.iter()))
                .map(|t| {
                    let mut vs = FxHashSet::default();
                    n3_term_vars(t, &mut vs);
                    usize::from(vs.contains(sv))
                })
                .sum();
            if occurrences > 1 {
                return Err(format!(
                    "rule {rix}: notIncludes subject {} is used elsewhere",
                    crate::n3::serialize::display_lossy(&N3Term::Var(sv.clone()))
                ));
            }
        }
        // Conclusions: simple ground-predicate atoms, no blanks (existentials).
        let mut conclusion_preds = FxHashSet::default();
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
            conclusion_preds.insert(cp.to_string());
        }
        raws.push(RawRule {
            atoms,
            conclusions: rule.conclusion.clone(),
            premise_preds,
            conclusion_preds,
            guard_preds,
        });
    }
    // Guard predicates must be input-only (derived by no rule).
    let mut guard_preds: FxHashSet<String> = FxHashSet::default();
    for r in &raws {
        guard_preds.extend(r.guard_preds.iter().cloned());
    }
    for r in &raws {
        if let Some(p) = r.conclusion_preds.iter().find(|p| guard_preds.contains(*p)) {
            return Err(format!("negation over derived predicate {p} (not input-stratified)"));
        }
    }
    // Predicate dependency graph → SCCs → recursive layers.
    let mut node_ix: FxHashMap<String, usize> = FxHashMap::default();
    let mut nodes: Vec<String> = Vec::new();
    let ix_of = |p: &str, nodes: &mut Vec<String>, node_ix: &mut FxHashMap<String, usize>| {
        *node_ix.entry(p.to_string()).or_insert_with(|| {
            nodes.push(p.to_string());
            nodes.len() - 1
        })
    };
    let mut edges: FxHashMap<usize, FxHashSet<usize>> = FxHashMap::default();
    for r in &raws {
        for q in &r.premise_preds {
            let qi = ix_of(q, &mut nodes, &mut node_ix);
            for c in &r.conclusion_preds {
                let ci = ix_of(c, &mut nodes, &mut node_ix);
                edges.entry(qi).or_default().insert(ci);
            }
        }
        for c in &r.conclusion_preds {
            ix_of(c, &mut nodes, &mut node_ix);
        }
    }
    let sccs = n3_sccs(nodes.len(), &edges);
    let recursive: Vec<&Vec<usize>> = sccs
        .iter()
        .filter(|scc| {
            scc.len() > 1 || edges.get(&scc[0]).is_some_and(|e| e.contains(&scc[0]))
        })
        .collect();
    let scc_of: FxHashMap<usize, usize> = recursive
        .iter()
        .enumerate()
        .flat_map(|(k, scc)| scc.iter().map(move |&n| (n, k)))
        .collect();
    let mut layer_rules: Vec<Vec<N3CompiledRule>> = vec![Vec::new(); recursive.len()];
    let mut layer_in: Vec<FxHashSet<String>> = vec![FxHashSet::default(); recursive.len()];
    let mut counted = Vec::new();
    for r in &raws {
        let compiled =
            N3CompiledRule { atoms: r.atoms.clone(), conclusions: r.conclusions.clone() };
        let in_sccs: FxHashSet<usize> = r
            .conclusion_preds
            .iter()
            .filter_map(|p| scc_of.get(&node_ix[p]).copied())
            .collect();
        match in_sccs.len() {
            0 => counted.push(compiled),
            1 => {
                let k = *in_sccs.iter().next().unwrap();
                if !r.conclusion_preds.iter().all(|p| scc_of.get(&node_ix[p]) == Some(&k)) {
                    return Err(
                        "rule concludes both inside and outside a recursive component".into()
                    );
                }
                layer_in[k].extend(r.premise_preds.iter().cloned());
                layer_rules[k].push(compiled);
            }
            _ => return Err("rule concludes into two distinct recursive components".into()),
        }
    }
    let layers: Vec<N3LayerDef> = recursive
        .iter()
        .enumerate()
        .map(|(k, scc)| {
            let mut relevant = std::mem::take(&mut layer_in[k]);
            relevant.extend(scc.iter().map(|&n| nodes[n].clone()));
            N3LayerDef { rules: std::mem::take(&mut layer_rules[k]), relevant }
        })
        .collect();
    Ok(N3Compiled { counted, layers, guard_preds })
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
/// The counting engine evaluates guards over input-only predicates, so a cut (a search
/// cut short, [`crate::n3::bounded`]) does not change what its guards read. The batch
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
    /// [`with_limits`](Self::with_limits)).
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
        let n_layers = compiled.as_ref().map_or(0, |c| c.layers.len());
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
            layer_derived: vec![FxHashSet::default(); n_layers],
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

    /// Does mutating `t` require a full rebuild? (Guard predicates — their truth is baked
    /// into every count — and `log:implies`-family predicates, which the batch engine would
    /// parse as RULES, and formula values with variables that counting cannot emit.)
    fn triggers_rebuild(&self, t: &[N3Term; 3]) -> bool {
        if t.iter().any(n3_variable_formula) {
            return true;
        }
        let Some(p) = n3_pred_iri(&t[1]) else { return true };
        if p == n3_iri(N3_LOG, "implies")
            || p == n3_iri(N3_LOG, "isImpliedBy")
            || p == n3_iri(N3_LOG, "impliedBy")
        {
            return true;
        }
        self.compiled.as_ref().is_some_and(|c| c.guard_preds.contains(p))
    }

    /// Does any rule negate (a `log:notIncludes` guard)? Then a cut makes the batch engine
    /// refuse, and a counting result over a cut run cannot stand.
    fn negates(&self) -> bool {
        self.compiled
            .as_ref()
            .is_some_and(|c| !c.guard_preds.is_empty())
    }

    /// The cut checkpoint over the graph's current run record ([`cut_gate::checkpoint`]).
    fn gate(&self, op: Op) -> Result<CountingOk, FullRebuild> {
        checkpoint(&self.cuts, self.negates(), op)
    }

    /// Clear every derived structure (counts, closure index, layers, fallback closure).
    fn clear_derived(&mut self) {
        self.counts.clear();
        self.index = N3Index::default();
        for d in &mut self.layer_derived {
            d.clear();
        }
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
            let pending: Vec<[N3Term; 3]> = self.base.iter().cloned().collect();
            let outcome = match self.gate(Op::Grow) {
                Ok(ok) => self.propagate(ok, pending, true),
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
                self.fallback_closure = self.base.iter().cloned().collect();
            }
        }
    }

    fn in_any_layer(&self, f: &[N3Term; 3]) -> bool {
        self.layer_derived.iter().any(|d| d.contains(f))
    }

    /// Round-based delta propagation (sign-homogeneous; see the module notes). Takes the
    /// checkpoint's evidence that the run may count, and returns its result only through
    /// the checkpoint again: `Err` (a cut the rules' negation cannot stand, or a delta the
    /// counting engine could not settle) means the caller re-materializes.
    fn propagate(
        &mut self,
        ok: CountingOk,
        pending: Vec<[N3Term; 3]>,
        inserting: bool,
    ) -> Result<CountingOk, FullRebuild> {
        // A limit passed mid-propagation is reported by the checkpoint below, which reads
        // the run's refusal first.
        match self.propagate_rounds(&ok, pending, inserting) {
            Ok(true) => {}
            Ok(false) => return Err(FullRebuild::Diverged),
            Err(why) => return Err(FullRebuild::Refused(why)),
        }
        self.gate(if inserting { Op::Grow } else { Op::Shrink })
    }

    /// The rounds of [`propagate`](Self::propagate). Returns `Ok(false)` if evaluation met
    /// unsupported data or an opposite-sign layer diff, and `Err` when the propagation ran
    /// past its round or fact allowance or a term was refused for its size (GH #6854).
    /// Each wave of the delta, and each round of a recursive layer's local fixpoint, is one
    /// round of the propagation's [`bounded::ClosureRounds`].
    fn propagate_rounds(
        &mut self,
        ok: &CountingOk,
        mut pending: Vec<[N3Term; 3]>,
        inserting: bool,
    ) -> Result<bool, String> {
        let Some(compiled) = self.compiled.clone() else {
            return Ok(false);
        };
        let unsupported = Cell::new(false);
        let cuts = self.cuts.clone();
        let mut rounds = bounded::ClosureRounds::forward(&cuts);
        let work = bounded::JoinWork::forward(&cuts);
        while !pending.is_empty() {
            let mut pend_set: FxHashSet<[N3Term; 3]> = pending.iter().cloned().collect();
            for f in &pending {
                if inserting {
                    self.index.insert(f.clone());
                } else {
                    self.index.remove(f);
                }
            }
            // Charged with the wave in the index, so the closure a propagation publishes
            // (its last wave included) never holds more than the fact allowance.
            rounds.round(self.index.all.len(), &cuts)?;
            work.round();
            let mut next: Vec<[N3Term; 3]> = Vec::new();
            let mut queued: FxHashSet<[N3Term; 3]> = FxHashSet::default();
            // 1. Recursive layers (dependency order), recomputed when touched. This runs
            //    BEFORE the counted-rule step so a base↔layer ownership transfer is settled
            //    while the round's delta can still be corrected — no derivation count has
            //    been decremented yet (see the hand-off note below). Layers are emitted in
            //    dependency-first order, so re-inserting a fact a later layer owns cannot
            //    invalidate an already-recomputed earlier layer.
            for li in 0..compiled.layers.len() {
                let def = &compiled.layers[li];
                let relevant = |f: &[N3Term; 3]| {
                    n3_pred_iri(&f[1]).is_some_and(|p| def.relevant.contains(p))
                };
                if !pending.iter().any(relevant) {
                    continue;
                }
                let (added, removed) =
                    self.recompute_layer(ok, &compiled, li, &unsupported, &mut rounds)?;
                if unsupported.get() {
                    self.data_fallback =
                        Some("evaluation met data outside the builtin-parity whitelist".into());
                    return Ok(false);
                }
                // Monotone rules + fixed guards ⇒ diffs normally share the round's sign. The
                // exception is a base↔layer OWNERSHIP TRANSFER: a fact that is both asserted
                // and layer-derivable is excluded from `layer_derived` while asserted (it
                // seeds the local fixpoint), so deleting its base copy makes it APPEAR in the
                // layer diff (and asserting an already-derived fact makes it vanish) without
                // its closure membership changing. That is a state hand-off, not a data
                // disqualification — and the layer fixpoint just recomputed above IS the
                // targeted local re-derivation that decides it, so settle it here instead of
                // re-materializing the whole closure. Anything the hand-off does not explain
                // is still a genuine opposite-sign diff: bail and let the caller rebuild.
                if inserting {
                    // A fact may only leave the layer because it is now independently
                    // present (asserted, counted, or owned by another layer).
                    let handed_off = removed.iter().all(|f| {
                        self.index.contains(f)
                            && (self.base.contains(f)
                                || self.counts.contains_key(f)
                                || self.in_any_layer(f))
                    });
                    if !handed_off {
                        return Ok(false);
                    }
                    for f in added {
                        if !self.index.contains(&f) && queued.insert(f.clone()) {
                            next.push(f);
                            rounds.hold(self.index.all.len().saturating_add(next.len()), &cuts)?;
                        }
                    }
                } else {
                    // A fact may only enter the layer because this round removed the base
                    // copy it was charged to; it never left the closure, so put it back and
                    // drop it from the round's delta — nothing downstream of it changed.
                    if !added.iter().all(|f| pend_set.contains(f)) {
                        return Ok(false);
                    }
                    for f in &added {
                        self.index.insert(f.clone());
                        pend_set.remove(f);
                    }
                    if !added.is_empty() {
                        pending.retain(|f| pend_set.contains(f));
                    }
                    for f in removed {
                        if self.index.contains(&f)
                            && !self.base.contains(&f)
                            && !self.counts.contains_key(&f)
                            && !self.in_any_layer(&f)
                            && queued.insert(f.clone())
                        {
                            next.push(f);
                        }
                    }
                }
            }
            // 2. Counted rules: the delta-rewriting emission multiset.
            let mut emissions: Vec<[N3Term; 3]> = Vec::new();
            {
                let cx = N3Cx {
                    facts: &self.index,
                    guards: &self.index,
                    delta: Some((&pend_set, inserting)),
                    unsupported: &unsupported,
                    cuts: &cuts,
                    work: &work,
                };
                for rule in &compiled.counted {
                    for atom in &rule.atoms {
                        let N3Atom::Plain { pat, plain_ix } = atom else { continue };
                        for f in &pending {
                            if f[1] != pat[1] {
                                continue;
                            }
                            for b in n3_fire(rule, &cx, Some((*plain_ix, f))) {
                                n3_emit(rule, &b, &mut emissions);
                            }
                        }
                    }
                }
            }
            if unsupported.get() {
                self.data_fallback =
                    Some("evaluation met data outside the builtin-parity whitelist".into());
                return Ok(false);
            }
            // A term refused for its size was not built: the wave is incomplete, so stop
            // before counting it (the checkpoint hands the closure to the checked engine).
            if let Some(refused) = cuts.refusal() {
                return Err(refused);
            }
            if inserting {
                for g in emissions {
                    let c = self.counts.entry(g.clone()).or_insert(0);
                    *c += 1;
                    if *c == 1
                        && !self.index.contains(&g)
                        && !self.in_any_layer(&g)
                        && queued.insert(g.clone())
                    {
                        next.push(g);
                        // Each new distinct fact is checked as it is collected.
                        rounds.hold(self.index.all.len().saturating_add(next.len()), &cuts)?;
                    }
                }
            } else {
                for g in emissions {
                    match self.counts.get_mut(&g) {
                        Some(c) if *c > 1 => *c -= 1,
                        Some(_) => {
                            self.counts.remove(&g);
                            if self.index.contains(&g)
                                && !self.base.contains(&g)
                                && !self.in_any_layer(&g)
                                && queued.insert(g.clone())
                            {
                                next.push(g);
                            }
                        }
                        None => debug_assert!(false, "N3 derivation-count underflow"),
                    }
                }
            }
            pending = next;
        }
        Ok(true)
    }

    /// Re-run layer `li`'s local fixpoint over the current closure's relevant-predicate
    /// extents; returns the (added, removed) diff of the layer's derived contribution.
    /// Each round of the local fixpoint is charged to the propagation's `rounds`, with the
    /// closure's facts plus the layer's new ones; `Err` past that allowance or when a term
    /// was refused for its size (the layer is then left as it was).
    fn recompute_layer(
        &mut self,
        _ok: &CountingOk,
        compiled: &N3Compiled,
        li: usize,
        unsupported: &Cell<bool>,
        rounds: &mut bounded::ClosureRounds,
    ) -> Result<LayerDiff, String> {
        let def = &compiled.layers[li];
        let cuts = self.cuts.clone();
        // Seed: relevant facts of the closure, minus the layer's own (possibly stale)
        // contribution — unless a fact is independently present (base / counted).
        let mut seed: Vec<[N3Term; 3]> = Vec::new();
        for p in &def.relevant {
            if let Some(facts) = self.index.pred.get(&N3Term::Iri(p.clone())) {
                for f in facts {
                    let stale_own = self.layer_derived[li].contains(f)
                        && !self.base.contains(f)
                        && !self.counts.contains_key(f);
                    if !stale_own {
                        seed.push(f.clone());
                    }
                }
            }
        }
        let seed_set: FxHashSet<[N3Term; 3]> = seed.iter().cloned().collect();
        let mut local = N3Index::default();
        for f in &seed {
            local.insert(f.clone());
        }
        let mut pending = seed;
        // Facts the local fixpoint holds that the closure does not (yet): with the
        // closure's own, what the closure would hold.
        let mut grown = 0usize;
        // Each local round's own join-work allowance, apart from the enclosing wave's.
        let work = bounded::JoinWork::forward(&cuts);
        while !pending.is_empty() {
            rounds.round(self.index.all.len().saturating_add(grown), &cuts)?;
            work.round();
            let mut emissions = Vec::new();
            {
                let cx = N3Cx {
                    facts: &local,
                    guards: &self.index,
                    delta: None,
                    unsupported,
                    cuts: &cuts,
                    work: &work,
                };
                for rule in &def.rules {
                    for atom in &rule.atoms {
                        let N3Atom::Plain { pat, plain_ix } = atom else { continue };
                        for f in &pending {
                            if f[1] != pat[1] {
                                continue;
                            }
                            for b in n3_fire(rule, &cx, Some((*plain_ix, f))) {
                                n3_emit(rule, &b, &mut emissions);
                            }
                        }
                    }
                }
            }
            if unsupported.get() {
                return Ok((Vec::new(), Vec::new()));
            }
            if let Some(refused) = cuts.refusal() {
                return Err(refused);
            }
            let mut fresh = Vec::new();
            for g in emissions {
                if local.insert(g.clone()) {
                    if !self.index.contains(&g) {
                        grown += 1;
                        rounds.hold(self.index.all.len().saturating_add(grown), &cuts)?;
                    }
                    fresh.push(g);
                }
            }
            pending = fresh;
        }
        let new_derived: FxHashSet<[N3Term; 3]> =
            local.all.into_iter().filter(|f| !seed_set.contains(f)).collect();
        let added: Vec<[N3Term; 3]> =
            new_derived.difference(&self.layer_derived[li]).cloned().collect();
        let removed: Vec<[N3Term; 3]> =
            self.layer_derived[li].difference(&new_derived).cloned().collect();
        self.layer_derived[li] = new_derived;
        Ok((added, removed))
    }

    /// Insert base facts (set semantics; facts with variables outside formulas are ignored).
    /// Counting mode updates incrementally; guard-predicate / implies-as-data deltas,
    /// formula values with variables, and any mutation in fallback mode re-materialize.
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
        let pending: Vec<[N3Term; 3]> = added
            .iter()
            .filter(|f| !self.index.contains(f))
            .cloned()
            .collect();
        // An insert only adds facts, so a cut it records has its cause present: it joins
        // the graph's record, and the checkpoint decides whether the counting result stands.
        let outcome = match self.gate(Op::Grow) {
            Ok(ok) => self.propagate(ok, pending, true),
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
            let pending: Vec<[N3Term; 3]> = removed
                .iter()
                .filter(|f| !self.counts.contains_key(*f) && !self.in_any_layer(f))
                .cloned()
                .collect();
            match self.gate(Op::Shrink) {
                Ok(ok) => self.propagate(ok, pending, false),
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

    /// Number of asserted (base) facts.
    pub fn base_len(&self) -> usize {
        self.base.len()
    }

    /// The active maintenance regime.
    pub fn mode(&self) -> N3Mode {
        self.mode
    }

    /// Set while the batch engine refuses the rules over the current base (a negation
    /// cycle): the closure is then the base facts alone (fail closed).
    pub fn stratification_warning(&self) -> Option<&str> {
        self.strat_warning.as_deref()
    }

    /// Why the graph is (or would be) in fallback mode: the rule-analysis disqualification, the
    /// sticky runtime data disqualification, or the (non-sticky) presence of `log:implies`-family
    /// rules-as-data or formula values with variables in the base, or a counting run cut short
    /// while the rules negate. `None` ⇔ the counting path is active. See review 1868.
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

    /// How many times a mutation re-materialized from scratch (guard-predicate deltas,
    /// implies-as-data, and every mutation in fallback mode).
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
    /// under `string:scrape` cuts the rebuild and the negation over `:blocked` is refused;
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
        assert_eq!(g.mode(), N3Mode::Fallback);
        assert!(g.contains(&allowed_b) && g.cuts.get().is_none());

        // The invalid regex cuts the rebuild; the negation is refused (fail closed).
        let bad = [iri("b"), iri("pat"), lit("(")];
        g.insert(std::slice::from_ref(&bad));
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
