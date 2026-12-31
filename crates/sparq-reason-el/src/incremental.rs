// sq-clsv6 (Phase E5, `incremental`): incremental classification under TBox edits.
//
// Spike: research/owl2-el-ql-reasoning-spike.md §5 (EL-track E5). The E1–E4 entries
// (`Classifier::classify` / `classify_graph` / their `par` twins) are STATELESS: every call
// re-extracts the TBox and re-runs the CR1–CR6 fixpoint from scratch. An ontology-authoring or
// stream-ingest loop that edits a TBox and re-classifies pays that from-scratch cost per edit even
// when the edit added three triples to a 300k-axiom ontology. This module keeps the saturation
// ALIVE across edits and repairs it.
//
// ## What an edit costs
//
// * **A monotone extension** (added class axioms and brand-new class-expression nodes) keeps the
//   whole closure: only the added axioms are extracted, and only the memberships they can trigger
//   on are re-processed.
// * **Any other edit** — a retraction, or structure on a node the graph already mentions — changes
//   existing axioms. All class axioms are re-extracted over the retained concept names, which makes
//   the edit's effect a set difference of normal-form axioms. The concepts a dropped axiom may have
//   contributed to are recomputed, the others keep their subsumers. No derivations are recorded:
//   the retained closure itself shows where an axiom can have fired
//   (`classify::affected_rows`, after Kazakov & Klinov, "Incremental Reasoning in OWL EL without
//   Bookkeeping", ISWC 2013). An axiom near the top of the hierarchy can affect most concepts, and
//   repairing it then costs about as much as classifying from scratch.
// * **Role axioms and concrete domains** take a full re-classification: a role axiom changes what
//   every link is closed under, and datatype concepts are minted by a whole-graph pre-pass.
//
// Every edit rebuilds the structural index over the FULL post-edit graph (one linear pass, no
// fixpoint) and scans the retained closure once. What is saved is the SATURATION; on a small graph
// the fixed costs can dominate.
//
// On every path the hierarchy after an edit equals a full re-classification of the edited graph
// (`classify::resaturate` carries the argument; `tests/incremental.rs` pins it edit-by-edit against
// the ELK-derived closure oracle and against `Classifier::classify`).

use crate::extract::{self, ExtractOpts};
use crate::normal::{Concept, Normal, Role, BOTTOM, TOP};
use crate::{classify, ClassHierarchy, Report};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};

/// Which path an [`IncrementalClassifier::apply_edits`] call took — the honest disclosure of
/// whether the edit was actually handled incrementally.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditDisposition {
    /// The edit changed nothing: every added triple was already present and every removed one
    /// absent. No re-classification of any kind ran.
    NoOp,
    /// The live saturation was repaired: extended with the axioms the edit added, and recomputed
    /// where an axiom it dropped may have contributed.
    Incremental,
    /// The edit was re-classified from scratch, for the given reason.
    Full(FullReason),
}

impl EditDisposition {
    /// Whether the edit was applied to the live saturation (as opposed to a no-op or a full
    /// re-classification). The hierarchy is correct either way — this reports which path RAN.
    pub fn is_incremental(&self) -> bool {
        matches!(self, EditDisposition::Incremental)
    }
}

/// Why an edit needed a full re-classification instead of a repair of the live saturation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullReason {
    /// (`rbox` only) the edit added or removed a role axiom (`rdfs:subPropertyOf`,
    /// `owl:equivalentProperty`, `owl:propertyChainAxiom` or `owl:TransitiveProperty`) or edited the list of a property
    /// chain, which changes the automaton every existing link is closed under.
    RoleAxiom,
    /// (`cdomain` only) the graph or the edit carries concrete-domain vocabulary. Those datatype
    /// concepts are minted by a whole-graph pre-pass whose node-to-concept map the delta path
    /// cannot reconstruct, so every edit on such a graph takes the full path.
    ConcreteDomain,
    /// Earlier edits left so many concepts behind that the concept index has more than doubled
    /// since it was last built, so it was rebuilt without them.
    Compaction,
}

/// What one [`IncrementalClassifier::apply_edits`] call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IncrementalReport {
    /// Which path ran (and, on a full re-classification, why).
    pub disposition: EditDisposition,
    /// Triples in `added` that were genuinely new (already-present ones are ignored).
    pub added_triples: usize,
    /// Triples in `removed` that were genuinely present (absent ones are ignored).
    pub removed_triples: usize,
    /// Normal-form axioms the edit contributed. `0` on a full re-classification (which re-derives
    /// the whole axiom set rather than a delta) and on a no-op.
    pub added_axioms: usize,
    /// Normal-form axioms the edit dropped; `0` as for `added_axioms`.
    pub removed_axioms: usize,
    /// Concepts whose subsumers were recomputed because a dropped axiom may have contributed to
    /// them — the work measure of a retraction. `0` on a full re-classification and on a no-op.
    pub reset_concepts: usize,
    /// Retained memberships re-queued as the delta frontier — the incremental work measure. `0` on
    /// a full re-classification and on a no-op.
    pub reseeded_memberships: usize,
    /// The post-edit classification [`Report`] (also available via
    /// [`ClassHierarchy::report`](crate::ClassHierarchy::report) on [`IncrementalClassifier::hierarchy`]).
    ///
    /// `skipped_axioms` agrees with a from-scratch extraction of the edited graph on every path.
    /// `named_classes` does NOT: it reports the live concept-index size, which on the incremental
    /// path also counts the concepts earlier edits left behind. Every field that describes the
    /// ENTAILMENTS agrees; that counter describes the index.
    pub report: Report,
}

/// sq-clsv6 (Phase E5, `incremental`): an OWL 2 EL classifier that keeps its
/// saturation alive across TBox edits — the stateful sibling of the stateless
/// [`Classifier`](crate::Classifier).
///
/// Class axioms can be added, removed and changed. Edits that touch role axioms (`rbox`) or
/// concrete domains (`cdomain`) are re-classified from scratch. Which path ran is reported in
/// [`IncrementalReport::disposition`].
///
/// The hierarchy after every edit equals a full re-classification of the edited graph, whichever
/// path ran. This is a **TBox** classifier: like [`Classifier::classify`](crate::Classifier::classify)
/// it never internalizes ABox assertions in any feature state.
///
/// The caller owns the [`Dict`]: every IRI a later edit mentions must already be interned in the
/// dict handed to [`IncrementalClassifier::apply_edits`], exactly as for the stateless entries.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_reason_el::IncrementalClassifier;
///
/// // Classify A ⊑ B once, then ADD B ⊑ C incrementally: A ⊑ C appears. Take it back: gone.
/// let ttl = r#"
///   @prefix : <http://ex/> .
///   @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
///   :A rdfs:subClassOf :B .
///   :B rdfs:subClassOf :C .
/// "#;
/// let (dict, all) = Graph::parse_to_triples(ttl, "turtle").unwrap();
/// let iri = |s: &str| dict.lookup(&oxrdf::Term::NamedNode(oxrdf::NamedNode::new(s).unwrap()));
/// let (a, c) = (iri("http://ex/A"), iri("http://ex/C"));
/// let sub_of = iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
/// let b_sub_c = [iri("http://ex/B"), sub_of, c];
///
/// // Start from the graph WITHOUT B ⊑ C.
/// let start: Vec<_> = all.iter().copied().filter(|t| *t != b_sub_c).collect();
/// let mut inc = IncrementalClassifier::new(&dict, &start);
/// assert!(!inc.hierarchy().is_subclass_of(a, c));
///
/// let r = inc.apply_edits(&dict, &[b_sub_c], &[]);
/// assert!(r.disposition.is_incremental());
/// assert!(inc.hierarchy().is_subclass_of(a, c));
///
/// let r = inc.apply_edits(&dict, &[], &[b_sub_c]);
/// assert!(r.disposition.is_incremental());
/// assert!(!inc.hierarchy().is_subclass_of(a, c));
/// ```
pub struct IncrementalClassifier {
    /// The live graph — the pre-edit triple set plus every applied edit, de-duplicated.
    triples: Vec<[Id; 3]>,
    /// Set view of `triples`, so an edit can tell a genuinely-new triple from a re-add.
    present: FxHashSet<[Id; 3]>,
    /// EVERY term id mentioned by `triples`, in ANY position. An added structural triple is
    /// delta-local only if its subject is NOT here (see `extract::addition_is_incrementally_safe`).
    /// SUBJECTS ALONE WOULD BE WRONG: a node that so far occurs only as an OBJECT — e.g. `_:b` in
    /// `:A rdfs:subClassOf _:b`, which decodes as an opaque class atom while it carries no
    /// structure — changes what that existing axiom means the moment `_:b owl:onProperty :r`
    /// arrives, so it is not a brand-new node either.
    mentioned: FxHashSet<Id>,
    /// The live extraction: the accumulated axiom set, the STABLE name table every retained
    /// membership is indexed by, and the running report.
    ex: extract::Extracted,
    /// The live saturation, resumed rather than rebuilt whenever the edit allows it.
    sat: classify::Saturation,
    /// (`cdomain`) whether the graph carries concrete-domain vocabulary, which disables the
    /// incremental path. Recomputed on every full rebuild, which any edit that sets it takes.
    #[cfg(feature = "cdomain")]
    concrete_domain: bool,
    /// The size of the concept index when it was last built from scratch.
    built_concepts: usize,
}

impl IncrementalClassifier {
    /// Classifies `triples` from scratch and keeps the saturation for later
    /// [`IncrementalClassifier::apply_edits`] calls. Equivalent to
    /// [`Classifier::classify`](crate::Classifier::classify) for the initial hierarchy.
    pub fn new(dict: &Dict, triples: &[[Id; 3]]) -> IncrementalClassifier {
        Self::from_scratch(dict, triples.to_vec())
    }

    /// The full classify-from-scratch build shared by [`IncrementalClassifier::new`] and every
    /// full-re-classification fallback, so the two cannot drift.
    fn from_scratch(dict: &Dict, mut triples: Vec<[Id; 3]>) -> IncrementalClassifier {
        let mut present = FxHashSet::default();
        triples.retain(|&t| present.insert(t));
        let ex = extract::extract(dict, &triples, ExtractOpts::default());
        let sat = crate::saturate_extracted(&ex);
        let mut classifier = IncrementalClassifier {
            present,
            mentioned: triples.iter().flatten().copied().collect(),
            #[cfg(feature = "cdomain")]
            concrete_domain: extract::has_concrete_domain_vocab(dict, &triples),
            triples,
            built_concepts: ex.names.concept_count(),
            ex,
            sat,
        };
        classifier.update_report();
        classifier
    }

    /// Keep the report available for no-op edits without building the whole hierarchy.
    fn update_report(&mut self) {
        self.ex.report.named_classes = self.ex.names.concept_count();
        self.ex.report.thing_unsatisfiable = self.sat.s[TOP as usize].contains(&BOTTOM);
        self.ex.report.unsatisfiable_classes = self
            .sat
            .s
            .iter()
            .enumerate()
            .filter(|(c, row)| {
                row.contains(&BOTTOM) && self.ex.names.dict_of(*c as Concept).is_some()
            })
            .count();
    }

    /// Applies a TBox edit — add `added`, remove `removed` — and re-classifies, repairing the live
    /// saturation unless the edit needs a [`FullReason`]. Returns the
    /// [`IncrementalReport`] describing which path ran; [`IncrementalClassifier::hierarchy`] then
    /// yields the post-edit lattice, which equals a full re-classification of the edited graph on
    /// either path.
    ///
    /// Already-present additions and absent removals are ignored (they change nothing), so a
    /// re-applied edit is a [`EditDisposition::NoOp`] rather than a duplicated axiom.
    pub fn apply_edits(
        &mut self,
        dict: &Dict,
        added: &[[Id; 3]],
        removed: &[[Id; 3]],
    ) -> IncrementalReport {
        // Reduce the edit to its NET EFFECT, applying "remove, then add": a triple in both lists
        // ends up present, so it is neither an effective removal nor (if it was already there) an
        // effective addition. Only the net effect can change the classification, and only it may
        // force the full path — so a no-op edit stays a no-op.
        let readd: FxHashSet<[Id; 3]> = added.iter().copied().collect();
        let drop: FxHashSet<[Id; 3]> = removed
            .iter()
            .copied()
            .filter(|t| self.present.contains(t) && !readd.contains(t))
            .collect();
        let mut seen: FxHashSet<[Id; 3]> = FxHashSet::default();
        let new_triples: Vec<[Id; 3]> = added
            .iter()
            .copied()
            .filter(|t| !self.present.contains(t) && seen.insert(*t))
            .collect();

        let mut report = IncrementalReport {
            disposition: EditDisposition::NoOp,
            added_triples: new_triples.len(),
            removed_triples: drop.len(),
            added_axioms: 0,
            removed_axioms: 0,
            reset_concepts: 0,
            reseeded_memberships: 0,
            report: self.ex.report,
        };
        if drop.is_empty() && new_triples.is_empty() {
            return report;
        }

        // Decided against the PRE-edit graph: whether a node was mentioned before is what makes a
        // structural triple delta-local.
        let foldable = drop.is_empty()
            && extract::addition_is_incrementally_safe(dict, &self.mentioned, &new_triples);
        self.apply_triples(&new_triples, &drop);

        #[cfg(feature = "cdomain")]
        let concrete_domain =
            self.concrete_domain || extract::has_concrete_domain_vocab(dict, &new_triples);
        #[cfg(not(feature = "cdomain"))]
        let concrete_domain = false;

        let full = if concrete_domain {
            Some(FullReason::ConcreteDomain)
        } else if foldable {
            self.fold(dict, &new_triples, &mut report);
            None
        } else {
            let changed: Vec<[Id; 3]> = new_triples.iter().chain(&drop).copied().collect();
            self.repair(dict, &changed, &mut report).err()
        };
        report.disposition = match full {
            None => EditDisposition::Incremental,
            Some(reason) => {
                let triples = std::mem::take(&mut self.triples);
                *self = Self::from_scratch(dict, triples);
                EditDisposition::Full(reason)
            }
        };
        report.report = self.ex.report;
        report
    }

    /// Applies a monotone extension: extracts only the axioms `new_triples` carry.
    fn fold(&mut self, dict: &Dict, new_triples: &[[Id; 3]], report: &mut IncrementalReport) {
        let self_before = self.ex.names.self_concepts().collect();
        let added = extract::extract_added(dict, &self.triples, new_triples, &mut self.ex.names);
        self.ex.report.skipped_axioms += added.skipped;
        self.set_skipped_property_axioms(added.skipped_property_axioms);
        self.ex.axioms.extend_from_slice(&added.axioms);
        self.resume(Vec::new(), added.axioms, &self_before, report);
    }

    /// A class expression that uses one more property can make an axiom about it count.
    fn set_skipped_property_axioms(&mut self, now: usize) {
        let before = std::mem::replace(&mut self.ex.skipped_property_axioms, now);
        self.ex.report.skipped_axioms = self.ex.report.skipped_axioms - before + now;
    }

    /// Applies any other edit: re-extracts the class axioms and repairs the saturation for the
    /// difference. Leaves `self` fit only for a rebuild from its triples when it fails.
    fn repair(
        &mut self,
        dict: &Dict,
        changed: &[[Id; 3]],
        report: &mut IncrementalReport,
    ) -> Result<(), FullReason> {
        let self_before = self.ex.names.self_concepts().collect();
        let after = extract::re_extract(dict, &self.triples, changed, &mut self.ex.names)
            .ok_or(FullReason::RoleAxiom)?;
        // The slack keeps a small graph from being rebuilt every few edits.
        if self.ex.names.concept_count() > 2 * self.built_concepts + 1024 {
            return Err(FullReason::Compaction);
        }
        let removed = missing_from(&self.ex.axioms, &after.axioms);
        let added = missing_from(&after.axioms, &self.ex.axioms);
        self.ex.axioms = after.axioms;
        self.ex.report.skipped_axioms = after.skipped + after.skipped_property_axioms;
        self.ex.skipped_property_axioms = after.skipped_property_axioms;
        self.resume(removed, added, &self_before, report);
        Ok(())
    }

    /// Resumes the live saturation under `self.ex.axioms`, which differ by `removed` and `added`
    /// from the axioms it is saturated under; `self_before` are the self-restrictions those used.
    /// The told role axioms are unchanged, but the edit may have minted new roles, so under `rbox`
    /// the automaton is rebuilt at the new role count — otherwise `super_roles` would index past its
    /// table.
    fn resume(
        &mut self,
        removed: Vec<Normal>,
        added: Vec<Normal>,
        self_before: &FxHashMap<Concept, Role>,
        report: &mut IncrementalReport,
    ) {
        let ex = &self.ex;
        let self_after: FxHashMap<Concept, Role> = ex.names.self_concepts().collect();
        let not_in = |other: &FxHashMap<Concept, Role>, c: Concept| !other.contains_key(&c);
        let delta = classify::Delta {
            removed,
            added,
            removed_self: self_before
                .keys()
                .copied()
                .filter(|&c| not_in(&self_after, c))
                .collect(),
            added_self: ex
                .names
                .self_concepts()
                .filter(|&(c, _)| not_in(self_before, c))
                .collect(),
        };
        #[cfg(feature = "rbox")]
        let role_box = crate::rbox::RoleBox::build(&ex.role_axioms, ex.names.role_count());
        let resumed = classify::resaturate(
            &mut self.sat,
            &ex.axioms,
            &delta,
            &ex.names,
            #[cfg(feature = "rbox")]
            &role_box,
        );
        report.added_axioms = delta.added.len();
        report.removed_axioms = delta.removed.len();
        report.reset_concepts = resumed.reset;
        report.reseeded_memberships = resumed.reseeded;
        self.update_report();
    }

    /// Folds the effective delta into the live triple set and its derived views.
    fn apply_triples(&mut self, new_triples: &[[Id; 3]], drop: &FxHashSet<[Id; 3]>) {
        if !drop.is_empty() {
            self.triples.retain(|t| !drop.contains(t));
            for t in drop {
                self.present.remove(t);
            }
        }
        for &t in new_triples {
            if self.present.insert(t) {
                self.triples.push(t);
                self.mentioned.extend(t);
            }
        }
        if !drop.is_empty() {
            // A retraction can orphan a term, and `mentioned` must stay EXACT: over-approximating
            // only costs a needless re-extraction, but UNDER-approximating would wrongly admit a
            // mutation of a live node as delta-local.
            self.mentioned = self.triples.iter().flatten().copied().collect();
        }
    }

    /// The current subsumption lattice — the same [`ClassHierarchy`] a from-scratch
    /// [`Classifier::classify`](crate::Classifier::classify) of
    /// [`IncrementalClassifier::triples`] returns.
    pub fn hierarchy(&self) -> ClassHierarchy {
        let cls = classify::classify(&self.sat, &self.ex.names);
        crate::hierarchy_from(cls, &self.ex.names, self.ex.report)
    }

    /// The live graph: the triples this classifier was built from plus every applied edit,
    /// de-duplicated. Order is insertion order, so it is stable across edits.
    pub fn triples(&self) -> &[[Id; 3]] {
        &self.triples
    }
}

/// The distinct axioms of `these` that are not in `those`.
fn missing_from(these: &[Normal], those: &[Normal]) -> Vec<Normal> {
    let mut seen: FxHashSet<Normal> = those.iter().copied().collect();
    these
        .iter()
        .copied()
        .filter(|&ax| seen.insert(ax))
        .collect()
}
