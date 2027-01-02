//! The OWL 2 DL reasoner: consistency, class satisfiability and classification over the
//! hypertableau calculus.
//!
//! Every answer is three-valued and fail-closed. A verdict is given only when the ontology is
//! in OWL 2 DL (no [blocking](super::Violation::blocks_reasoning) profile violation) and
//! inside the fragment the clausifier translates; otherwise the answer is
//! [`Unknown`](Consistency::Unknown) with the reason, and the triples behind it when there are
//! any.
//!
//! The fragment is currently SROIQ(D), top and bottom properties included, with the ABox:
//! classes and all class constructors including nominals (`ObjectOneOf`,
//! `ObjectHasValue`), object properties with inverses, hierarchies, transitivity and
//! regular property chains (encoded by automata, see the clausifier),
//! functionality, reflexivity, irreflexivity, symmetry, asymmetry and disjointness,
//! `hasSelf`, qualified cardinality, class / object-property / negative-property / same /
//! different assertions, and data properties: domain, range, sub- / equivalent / disjoint
//! data properties, functionality, the data restrictions (some, all, has-value, qualified
//! cardinality) and positive and negative data property assertions, over data ranges of the
//! OWL 2 datatype map (datatypes, facet restrictions, `DataOneOf`, `DataIntersectionOf`,
//! `DataUnionOf`, `DataComplementOf` and acyclic `DatatypeDefinition`s), decided by
//! [`super::data_ranges`], and keys (`HasKey`, over named individuals; a key whose data
//! values the tableau has not fixed to literals answers `Unknown(Unconfirmed)`). Keys on a
//! non-simple object property, a property hierarchy the automata cannot encode, datatypes
//! outside the map, and number restrictions above
//! [`MAX_CARDINALITY`] answer `Unknown(OutOfFragment)`; a datatype question the oracle cannot
//! decide answers `Unknown(DatatypeUnknown)`. An ill-typed literal in an assertion,
//! `DataHasValue` or `DataOneOf` has no value, so the ontology has no model: `Inconsistent`.
//!
//! Nominals are decided with SHOIQ's NI-rule. A candidate model is accepted only when its
//! completion graph provably unravels into a model (see the tableau's `unravels`); when
//! nominals tie a repeated part of the graph to an individual whose at-most restriction
//! the repetition could break, the NI-rule makes that part one of the individual's few
//! neighbours. Where it does not apply (the restriction is a disjunct of a larger clause,
//! or no restriction counts the part), the branch is closed as unconfirmed, and if no other
//! branch gives a model the answer is `Unknown(Unconfirmed)`, never a guess.
//!
//! Classification is TBox-only when the ontology has no nominals, which is exact for a
//! consistent ontology: for SHIQ(D) the ABox cannot change a subsumption between classes.
//! With nominals every class test includes the ABox.
//!
//! The tests of a classification share one growing model (see the tableau's `ask`), and every
//! element of every model found is a witness: a class that some element in `A` is not in is
//! not above `A`. What is left after that is tested, and what is above a class found above `A`
//! is above `A` too. All tests together have one budget. When the shared model leads to no
//! answer, that test and those after it start from nothing.

pub use super::clausify::MAX_CARDINALITY;
use super::clausify::{clausify, Atom, AtomKind, Clauses, Refusal};
use super::datatypes::{DatatypeMap, ValueError};
use super::dl_profile::{
    check_dl, for_each_class_in_axiom, for_each_range_in_axiom, DlProfileReport, Violation,
};
use super::hypertableau::{ClauseIndex, Stop, Tableau};
use super::model::{Axiom, ClassExpression, DataRange, Individual, Literal, Ontology};
use super::vocab::{iri_of, OWL};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};
use std::cell::{Cell, OnceCell};
use std::collections::hash_map::Entry;

pub use super::hypertableau::Budget;

/// Why the reasoner gave no verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnknownReason {
    /// The ontology uses a construct outside the decided fragment.
    OutOfFragment {
        /// The construct, e.g. `"ObjectOneOf"`.
        construct: &'static str,
        /// The input triples of the axiom that uses it.
        source: Vec<usize>,
    },
    /// The ontology breaks an OWL 2 DL global restriction the calculus relies on.
    NotInDl(Vec<Violation>),
    /// The deterministic work budget ran out.
    ResourceBudget,
    /// The datatype oracle ([`super::data_ranges`]) answered Unknown for a data range, a
    /// literal or a combination of data constraints the decision depends on (for example
    /// an XSD pattern with a block escape, or a value beyond the represented range).
    DatatypeUnknown {
        /// The input triples of the axioms whose data ranges are involved.
        source: Vec<usize>,
    },
    /// The ontology is consistent on its own, but it imports ontologies that were not
    /// loaded, so it may still be inconsistent.
    ImportsNotLoaded(Vec<Id>),
    /// The tableau built a candidate model that it could not confirm: nominals tie a part of
    /// the completion graph that blocking repeats to an individual whose number
    /// restrictions the repetitions could break, where the NI-rule does not apply, or
    /// a key compares data values the tableau has not fixed.
    Unconfirmed,
}

/// The three-valued consistency answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Consistency {
    /// The ontology has a model.
    Consistent,
    /// The ontology has no model.
    Inconsistent,
    /// No verdict.
    Unknown(UnknownReason),
}

/// The class hierarchy of a consistent ontology, over named classes (`owl:Thing` and
/// `owl:Nothing` excluded).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classification {
    /// The unsatisfiable named classes (each equivalent to `owl:Nothing`).
    pub unsatisfiable: Vec<Id>,
    /// Every entailed `A ⊑ B` between distinct satisfiable named classes, sorted.
    pub subsumptions: Vec<(Id, Id)>,
    /// The entailed `A ⊑ B` that are not asserted (as `SubClassOf(A B)` or by `A` and `B`
    /// sharing an `EquivalentClasses` axiom), sorted.
    pub inferred: Vec<(Id, Id)>,
}

/// Entailments known before a classification (from a check of a subset of the axioms).
#[derive(Clone, Debug, Default)]
pub(crate) struct Known {
    pub unsatisfiable: FxHashSet<Id>,
    pub subsumptions: FxHashSet<(Id, Id)>,
}

/// Everything [`check`] found out about an ontology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DlReport {
    /// The OWL 2 DL profile check.
    pub profile: DlProfileReport,
    /// Consistency of TBox plus ABox.
    pub consistency: Consistency,
    /// The classification; `None` unless the ontology was found [`Consistent`]
    /// (an inconsistent ontology entails every subsumption, and an unloaded import could add
    /// some).
    ///
    /// [`Consistent`]: Consistency::Consistent
    pub classification: Option<Classification>,
    /// Why a consistent ontology has no classification (the budget ran out), so callers
    /// can tell a missing hierarchy from an inconsistent or undecided ontology.
    pub classification_unknown: Option<UnknownReason>,
}

/// A reasoner over one ontology.
pub struct Reasoner {
    clauses: Clauses,
    index: ClauseIndex,
    budget: Budget,
    imports: Vec<Id>,
    /// The atom of each class the clauses mention, by IRI, so queries do not depend on
    /// dictionary ids (an IRI interned after construction, or never, is still recognised).
    class_iris: FxHashMap<String, u32>,
    /// The source triples of each axiom, by axiom index.
    sources: Vec<Vec<usize>>,
    /// Whether TBox plus ABox has a model, once computed.
    model: OnceCell<Result<bool, UnknownReason>>,
    /// The labels of the elements of that model, when it has one: each is the set of atoms
    /// some element is in, and it is in no other.
    witnesses: OnceCell<Vec<Vec<Atom>>>,
    /// Whether deciding that model took the tableau's eager attempt: the tests, over the
    /// same clauses (and the same ABox, with nominals), then start with it.
    eager: Cell<bool>,
    /// The steps deciding that model took.
    steps: Cell<u64>,
}

impl Reasoner {
    /// Prepares `onto` for reasoning, or says why no verdict can be given for it.
    ///
    /// # Errors
    /// [`UnknownReason::NotInDl`], [`UnknownReason::OutOfFragment`],
    /// [`UnknownReason::DatatypeUnknown`] or [`UnknownReason::ResourceBudget`].
    pub fn new(dict: &Dict, onto: &Ontology, budget: Budget) -> Result<Reasoner, UnknownReason> {
        Self::new_with_datatype_map(dict, onto, budget, DatatypeMap::Owl2)
    }

    /// As [`Self::new`], with the selected datatype map for reasoning.
    ///
    /// # Errors
    /// The ontology is outside the selected fragment or preparation could not finish.
    pub fn new_with_datatype_map(
        dict: &Dict,
        onto: &Ontology,
        budget: Budget,
        map: DatatypeMap,
    ) -> Result<Self, UnknownReason> {
        Self::with_profile(dict, onto, &check_dl(dict, onto), budget, map)
    }

    pub(crate) fn with_profile(
        dict: &Dict,
        onto: &Ontology,
        profile: &DlProfileReport,
        budget: Budget,
        map: DatatypeMap,
    ) -> Result<Reasoner, UnknownReason> {
        Self::prepare(dict, onto, profile, budget, map, &Cell::new(0))
    }

    /// As [`Self::with_profile`]. The budget steps spent on the translation are left in
    /// `work`, whether or not it is refused.
    pub(crate) fn prepare(
        dict: &Dict,
        onto: &Ontology,
        profile: &DlProfileReport,
        budget: Budget,
        map: DatatypeMap,
        work: &Cell<u64>,
    ) -> Result<Reasoner, UnknownReason> {
        let blocking: Vec<Violation> = profile.blocking().cloned().collect();
        if !blocking.is_empty() {
            return Err(UnknownReason::NotInDl(blocking));
        }
        let sources: Vec<Vec<usize>> = onto.axioms.iter().map(|r| r.source.clone()).collect();
        if has_ill_typed_literal(onto, map) {
            // No interpretation gives an ill-typed literal a value: no model at all.
            let clauses = Clauses::default();
            let index = ClauseIndex::new(&clauses);
            return Ok(Reasoner {
                clauses,
                index,
                budget,
                imports: onto.imports.clone(),
                class_iris: FxHashMap::default(),
                sources,
                model: OnceCell::from(Ok(false)),
                witnesses: OnceCell::new(),
                eager: Cell::new(false),
                steps: Cell::new(0),
            });
        }
        let clauses = clausify(dict, onto, budget.max_steps, map, work).map_err(|u| {
            let source = onto.axioms[u.axiom].source.clone();
            match u.kind {
                Refusal::Datatype => UnknownReason::DatatypeUnknown { source },
                Refusal::Budget => UnknownReason::ResourceBudget,
                Refusal::Fragment => UnknownReason::OutOfFragment {
                    construct: u.construct,
                    source,
                },
            }
        })?;
        let index = ClauseIndex::new(&clauses);
        let class_iris = clauses
            .classes
            .iter()
            .filter_map(|&(id, a)| iri_of(dict, id).map(|iri| (iri, a)))
            .collect();
        Ok(Reasoner {
            clauses,
            index,
            budget,
            imports: onto.imports.clone(),
            class_iris,
            sources,
            model: OnceCell::new(),
            witnesses: OnceCell::new(),
            eager: Cell::new(false),
            steps: Cell::new(0),
        })
    }

    /// The budget steps spent on indexing the clauses (one per clause) and on deciding
    /// consistency.
    pub(crate) fn work(&self) -> u64 {
        (self.clauses.clauses.len() as u64).saturating_add(self.steps.get())
    }

    /// Consistency of the whole ontology (TBox and ABox).
    pub fn consistency(&self) -> Consistency {
        match self.model() {
            Err(reason) => Consistency::Unknown(reason),
            Ok(false) => Consistency::Inconsistent,
            Ok(true) if !self.imports.is_empty() => {
                Consistency::Unknown(UnknownReason::ImportsNotLoaded(self.imports.clone()))
            }
            Ok(true) => Consistency::Consistent,
        }
    }

    /// Whether the ontology (TBox and ABox) has a model, computed once.
    fn model(&self) -> Result<bool, UnknownReason> {
        self.model
            .get_or_init(|| self.abox_run().map_err(|s| self.reason(s)))
            .clone()
    }

    fn abox_model(&self) -> Option<bool> {
        self.model().ok()
    }

    /// The reason a run stopped without a verdict.
    fn reason(&self, stop: Stop) -> UnknownReason {
        match stop {
            Stop::Exhausted => UnknownReason::ResourceBudget,
            Stop::Undecided(axioms) => {
                let mut source: Vec<usize> = axioms
                    .iter()
                    .flat_map(|&a| self.sources[a as usize].iter().copied())
                    .collect();
                source.sort_unstable();
                source.dedup();
                UnknownReason::DatatypeUnknown { source }
            }
            Stop::Unconfirmed => UnknownReason::Unconfirmed,
        }
    }

    fn abox_run(&self) -> Result<bool, Stop> {
        let mut t = Tableau::new(&self.clauses, &self.index, self.budget);
        if self.clauses.abox.individuals.is_empty() {
            t.add_root();
        }
        self.load_abox(&mut t);
        let r = t.run();
        self.steps.set(t.work());
        self.eager.set(r.is_ok() && t.eager());
        if matches!(r, Ok(true)) {
            let _ = self.witnesses.set(t.element_labels());
        }
        r
    }

    /// Adds the ABox to `t`: individual `i` becomes root node `i`.
    fn load_abox(&self, t: &mut Tableau) {
        let abox = &self.clauses.abox;
        for ind in &abox.individuals {
            let n = t.add_root();
            if matches!(ind, Individual::Named(_)) {
                t.mark_named(n);
            }
        }
        for &(a, n, _) in &abox.concepts {
            t.assert_concept(n, a);
        }
        for &(r, a, b, _) in &abox.roles {
            t.assert_role(r, a, b);
        }
        for &(a, b, _) in &abox.different {
            t.assert_different(a, b);
        }
        let data: Vec<_> = abox
            .data
            .iter()
            .map(|(r, a, atom, v, _)| (*r, *a, *atom, v.clone()))
            .collect();
        t.assert_data(&data);
        for &(a, b, _) in &abox.same {
            t.assert_same(a, b);
        }
    }

    /// The named class an atom stands for.
    fn class_id(&self, a: Atom) -> Option<Id> {
        match self.clauses.atoms[a as usize] {
            AtomKind::Class(id) => Some(id),
            _ => None,
        }
    }

    /// The named classes in a label.
    fn classes_of(&self, label: &[Atom]) -> Vec<Atom> {
        let classes = label.iter().copied();
        classes.filter(|&a| self.class_id(a).is_some()).collect()
    }

    /// How a class IRI enters a test.
    fn concept(&self, class: &str) -> Concept {
        match class.strip_prefix(OWL) {
            Some("Thing") => Concept::Thing,
            Some("Nothing") => Concept::Nothing,
            _ => match self.class_iris.get(class) {
                Some(&a) => Concept::Atom(a),
                None => Concept::Fresh,
            },
        }
    }

    /// Whether some element can be in `class` and outside `outside`, in a model of the
    /// ontology. Without nominals the ABox cannot change that for a consistent ontology, so
    /// the test is TBox-only; with nominals the individuals and their facts come along.
    fn test(&self, class: Option<u32>, outside: Option<u32>) -> Result<bool, UnknownReason> {
        let mut t = self.tableau(self.budget.max_steps);
        let root = t.add_root();
        if let Some(b) = outside {
            t.forbid(root, b);
        }
        if let Some(a) = class {
            t.assert_concept(root, a);
        }
        t.run().map_err(|s| self.reason(s))
    }

    /// The graph a test starts with.
    fn tableau(&self, max_steps: u64) -> Tableau<'_> {
        let budget = Budget {
            max_steps,
            ..self.budget
        };
        let mut t = Tableau::new(&self.clauses, &self.index, budget);
        if self.eager.get() {
            t.start_eager();
        }
        if !self.clauses.nominals.is_empty() {
            self.load_abox(&mut t);
        }
        t
    }

    /// `Some(true)` when the class is satisfiable, `Some(false)` when it is not, `None` when
    /// it cannot be decided. The consistency or class test may be inconclusive, or an
    /// unloaded import could make a class unsatisfiable. An inconsistent ontology makes
    /// every class unsatisfiable.
    pub fn is_satisfiable(&self, class: &str) -> Option<bool> {
        if !self.abox_model()? {
            return Some(false);
        }
        let sat = match self.concept(class) {
            Concept::Nothing => false,
            Concept::Thing | Concept::Fresh => self.test(None, None).ok()?,
            Concept::Atom(a) => self.test(Some(a), None).ok()?,
        };
        (!sat || self.imports.is_empty()).then_some(sat)
    }

    /// `Some(true)` when `sub ⊑ sup` is entailed, `Some(false)` when it is not, `None` when
    /// it cannot be decided (as for [`is_satisfiable`](Self::is_satisfiable)). An inconsistent
    /// ontology entails every subsumption. In a consistent ontology a class that
    /// occurs in no axiom is constrained by nothing: it is below only `owl:Thing`, itself,
    /// and what `owl:Thing` is below.
    pub fn is_subclass_of(&self, sub: &str, sup: &str) -> Option<bool> {
        if !self.abox_model()? {
            return Some(true);
        }
        let below = self
            .below(self.concept(sub), self.concept(sup), sub == sup)
            .ok()?;
        (below || self.imports.is_empty()).then_some(below)
    }

    /// Whether `sub ⊑ sup` holds in a consistent ontology (`same`: the same class).
    fn below(&self, sub: Concept, sup: Concept, same: bool) -> Result<bool, UnknownReason> {
        Ok(match (sub, sup) {
            _ if same => true,
            (Concept::Nothing, _) | (_, Concept::Thing) => true,
            (sub_c, Concept::Nothing | Concept::Fresh) => match sub_c {
                Concept::Atom(a) => !self.test(Some(a), None)?,
                _ => !self.test(None, None)?,
            },
            (Concept::Atom(a), Concept::Atom(b)) => !self.test(Some(a), Some(b))?,
            (_, Concept::Atom(b)) => !self.test(None, Some(b))?,
        })
    }

    /// Classifies the named classes. `None` unless the ontology is consistent with nothing
    /// left unloaded (an unloaded import could add subsumptions), or when the budget ran out
    /// or a datatype question was undecided.
    pub fn classify(&self) -> Option<Classification> {
        if !self.imports.is_empty() || !self.abox_model()? {
            return None;
        }
        self.classify_consistent(&Known::default()).ok()
    }

    /// Classifies a consistent ontology, or says why it could not. What `known` holds is
    /// taken as entailed without a test (it must be: entailments of a subset of the axioms).
    pub(crate) fn classify_consistent(
        &self,
        known: &Known,
    ) -> Result<Classification, UnknownReason> {
        let mut out = Classification::default();
        let mut subs: FxHashSet<(Id, Id)> = FxHashSet::default();
        // Per class classified so far, the classes above it.
        let mut above: FxHashMap<Atom, Vec<Atom>> = FxHashMap::default();
        let mut run = Classifying {
            reasoner: self,
            left: self.budget.max_steps,
            graph: Graph::Missing,
            seen: Seen::default(),
        };
        for label in self.witnesses.get().into_iter().flatten() {
            run.seen.add(self.classes_of(label));
        }
        for &(id, a) in &self.clauses.classes {
            if known.unsatisfiable.contains(&id) {
                out.unsatisfiable.push(id);
                continue;
            }
            // The classes above `a`.
            let mut found: FxHashSet<Atom> = FxHashSet::default();
            let find = |found: &mut FxHashSet<Atom>, b: Atom| {
                let higher = above.get(&b).into_iter().flatten().chain([&b]);
                found.extend(higher.filter(|&&c| c != a));
            };
            // An element of a model of the ontology (the consistency check's, or a test's) in
            // `a` shows `a` satisfiable, and each class it is not in no subsumer of `a`: only
            // the classes every such element is in remain candidates. A test of `a` would cost
            // as much as testing the one candidate left.
            if run.seen.common(a).is_none_or(|c| c.len() > 1) {
                let Some(label) = run.test(a, None, &found)? else {
                    // A witness in `a` would contradict this: the tableau is wrong.
                    debug_assert!(
                        run.seen.common(a).is_none(),
                        "a witnessed class tested unsatisfiable"
                    );
                    out.unsatisfiable.push(id);
                    continue;
                };
                // The model's element is a witness too: a class absent from its label is
                // not a subsumer; one derived without any choice is.
                for (b, derived) in label {
                    if derived && self.class_id(b).is_some() {
                        find(&mut found, b);
                    }
                }
            }
            let mut tested: FxHashSet<Atom> = FxHashSet::default();
            while let Some(b) = run.seen.common(a).and_then(|c| {
                let open = |b: &Atom| !found.contains(b) && !tested.contains(b);
                c.iter().copied().find(open)
            }) {
                tested.insert(b);
                let told = self
                    .class_id(b)
                    .is_some_and(|b| known.subsumptions.contains(&(id, b)));
                if told || run.test(a, Some(b), &found)?.is_none() {
                    find(&mut found, b);
                } else {
                    let common = run.seen.common(a).unwrap_or(&[]);
                    debug_assert!(!common.contains(&b), "the test found no witness");
                }
            }
            subs.extend(
                found
                    .iter()
                    .filter_map(|&b| self.class_id(b))
                    .map(|b| (id, b)),
            );
            above.insert(a, found.into_iter().collect());
        }
        let unsat: FxHashSet<Id> = out.unsatisfiable.iter().copied().collect();
        out.subsumptions = subs
            .into_iter()
            .filter(|(_, b)| !unsat.contains(b))
            .collect();
        out.subsumptions.sort_unstable();
        out.unsatisfiable.sort_unstable();
        out.inferred = out
            .subsumptions
            .iter()
            .copied()
            .filter(|p| !self.clauses.told.contains(p))
            .collect();
        Ok(out)
    }
}

/// Whether a literal the semantics must give a value (in a data property assertion, a
/// `DataHasValue` or a `DataOneOf`) is ill-typed. Facet values are not literals of the
/// interpretation, and annotations have no logical meaning.
fn has_ill_typed_literal(onto: &Ontology, map: DatatypeMap) -> bool {
    let ill = |l: &Literal| {
        map.parse_value(&l.lexical, &l.datatype, l.lang.as_deref()) == Err(ValueError::IllTyped)
    };
    let mut found = false;
    for rec in onto.logical_axioms() {
        if let Axiom::DataPropertyAssertion(_, _, l)
        | Axiom::NegativeDataPropertyAssertion(_, _, l) = &rec.axiom
        {
            found |= ill(l);
        }
        for_each_class_in_axiom(&rec.axiom, &mut |c| {
            if let ClassExpression::DataHasValue(_, l) = c {
                found |= ill(l);
            }
        });
        for_each_range_in_axiom(&rec.axiom, &mut |r| {
            if let DataRange::OneOf(ls) = r {
                found |= ls.iter().any(ill);
            }
        });
    }
    found
}

/// A classification under way: what its tests share.
struct Classifying<'r> {
    reasoner: &'r Reasoner,
    /// What is left of the budget: there is one for the whole classification, not one per
    /// class.
    left: u64,
    /// A model of the ontology, with an element for each class tested so far as long as they
    /// fit together: the next test goes on from it.
    graph: Graph<'r>,
    seen: Seen,
}

/// The graph a classification keeps.
enum Graph<'r> {
    /// None yet, or none any more: to be built.
    Missing,
    Model(Box<Tableau<'r>>),
    /// It led to no answer: each test starts from nothing.
    Unused,
}

impl<'r> Classifying<'r> {
    /// Whether some element can be in `class` and outside `outside`. If so, the atoms such an
    /// element has in a model, and which of them no choice led to. `found` are the classes
    /// known to be above `class`.
    fn test(
        &mut self,
        class: Atom,
        outside: Option<Atom>,
        found: &FxHashSet<Atom>,
    ) -> Result<Option<Vec<(Atom, bool)>>, UnknownReason> {
        let r = self.reasoner;
        if let Some(mut t) = self.model() {
            // The model should not have the element in a class that is not known to be above
            // `class`, so that one test refutes as many of them as possible.
            let open = self.seen.common(class).unwrap_or(&[]).iter().copied();
            let open = open.filter(|b| !found.contains(b)).collect();
            // Where there is another attempt, something is left for it.
            let limit = match r.index.two_attempts() && !t.eager() {
                true => self.left / 3,
                false => self.left,
            };
            let answer = t.ask(class, outside, open, limit);
            self.left = self.left.saturating_sub(t.work());
            match answer {
                Ok(true) => {
                    self.witness(&mut t);
                    let label = t.root_label(t.asked_node());
                    self.graph = Graph::Model(t);
                    return Ok(Some(label));
                }
                Ok(false) => {
                    self.graph = Graph::Model(t);
                    return Ok(None);
                }
                Err(_) => self.graph = Graph::Unused,
            }
        }
        let mut t = r.tableau(self.left);
        let root = t.add_root();
        if let Some(b) = outside {
            t.forbid(root, b);
        }
        t.assert_concept(root, class);
        let answer = t.run();
        self.left = self.left.saturating_sub(t.work());
        let sat = answer.map_err(|s| r.reason(s))?;
        if sat {
            self.witness(&mut t);
        }
        Ok(sat.then(|| t.root_label(root)))
    }

    /// The graph to go on from, taken out.
    fn model(&mut self) -> Option<Box<Tableau<'r>>> {
        match std::mem::replace(&mut self.graph, Graph::Unused) {
            Graph::Model(t) if t.askable() => return Some(t),
            Graph::Unused => return None,
            Graph::Model(_) | Graph::Missing => {}
        }
        let mut t = Box::new(self.reasoner.tableau(self.left));
        if !self.reasoner.clauses.nominals.is_empty() {
            let model = t.run();
            self.left = self.left.saturating_sub(t.work());
            if model != Ok(true) || !t.askable() {
                return None;
            }
            self.witness(&mut t);
        }
        Some(t)
    }

    /// Keeps what the elements of the model in `t` show.
    fn witness(&mut self, t: &mut Tableau) {
        for label in t.element_labels() {
            self.seen.add(self.reasoner.classes_of(&label));
        }
    }
}

/// What the elements of the models found so far show.
#[derive(Default)]
struct Seen {
    /// The classes of each element, sorted.
    labels: FxHashSet<Vec<Atom>>,
    /// Per class of an element, the other classes that all elements in it are in, sorted.
    common: FxHashMap<Atom, Vec<Atom>>,
}

impl Seen {
    fn add(&mut self, classes: Vec<Atom>) {
        if self.labels.contains(&classes) {
            return;
        }
        for &a in &classes {
            match self.common.entry(a) {
                Entry::Occupied(mut e) => {
                    e.get_mut().retain(|b| classes.binary_search(b).is_ok());
                }
                Entry::Vacant(e) => {
                    e.insert(classes.iter().copied().filter(|&b| b != a).collect());
                }
            }
        }
        self.labels.insert(classes);
    }

    /// The classes every element in `a` is in too; `None` when no element is in `a`.
    fn common(&self, a: Atom) -> Option<&[Atom]> {
        self.common.get(&a).map(Vec::as_slice)
    }
}

/// A class as a test sees it.
#[derive(Clone, Copy)]
enum Concept {
    Thing,
    Nothing,
    /// A class with an atom in the clauses.
    Atom(u32),
    /// A class no axiom mentions.
    Fresh,
}

/// Runs the profile check, consistency and (for a consistent ontology) classification.
pub fn check(dict: &Dict, onto: &Ontology, budget: Budget) -> DlReport {
    check_with_datatype_map(dict, onto, budget, DatatypeMap::Owl2)
}

/// As [`check`], with the selected datatype map for reasoning. The profile remains strict OWL 2 DL.
pub fn check_with_datatype_map(
    dict: &Dict,
    onto: &Ontology,
    budget: Budget,
    map: DatatypeMap,
) -> DlReport {
    let profile = check_dl(dict, onto);
    let reasoner = match Reasoner::with_profile(dict, onto, &profile, budget, map) {
        Ok(r) => r,
        Err(reason) => {
            return DlReport {
                profile,
                consistency: Consistency::Unknown(reason),
                classification: None,
                classification_unknown: None,
            }
        }
    };
    let consistency = reasoner.consistency();
    let (classification, classification_unknown) = if consistency == Consistency::Consistent {
        match reasoner.classify_consistent(&Known::default()) {
            Ok(c) => (Some(c), None),
            Err(reason) => (None, Some(reason)),
        }
    } else {
        (None, None)
    };
    DlReport {
        profile,
        consistency,
        classification,
        classification_unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owl2dl::extract;
    use sparq_core::Graph;

    /// Every budget either stops the run or holds the whole of it: the work that confirms
    /// a model (blocking, the unravelling check) is inside the budget too.
    #[test]
    fn a_verdict_never_exceeds_the_budget() {
        let body = r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            :P a owl:Class . :hasParent a owl:ObjectProperty . :livesIn a owl:ObjectProperty .
            :c a owl:NamedIndividual . :bob a owl:NamedIndividual , :P .
            :P rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :hasParent ; owl:someValuesFrom :P ] ,
                [ a owl:Restriction ; owl:onProperty :livesIn ; owl:hasValue :c ] .
        "#;
        let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
        let o = extract(&d, &triples).unwrap();
        let full = Reasoner::new(&d, &o, Budget::default()).unwrap();
        let mut t = Tableau::new(&full.clauses, &full.index, full.budget);
        full.load_abox(&mut t);
        assert_eq!(t.run(), Ok(true));
        let needed = t.work();
        for max_steps in 0..=needed + 2 {
            let budget = Budget {
                max_steps,
                ..Budget::default()
            };
            let r = Reasoner::new(&d, &o, budget).unwrap();
            let mut t = Tableau::new(&r.clauses, &r.index, r.budget);
            r.load_abox(&mut t);
            if t.run() == Ok(true) {
                assert!(t.work() <= max_steps, "{} > {max_steps}", t.work());
            }
        }
    }

    /// The two attempts of a run with nominals and at-most restrictions stay within one
    /// budget, including one the ABox already spent: an inconsistent ontology is never
    /// answered consistent for lack of budget, and a model is never accepted past it.
    #[test]
    fn a_split_run_never_exceeds_the_budget() {
        let body = r#"
            @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :C0 a owl:Class . :C1 a owl:Class . :R a owl:ObjectProperty .
            :o a owl:NamedIndividual . :a a owl:NamedIndividual , :C0 .
            :C0 rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :R ; owl:someValuesFrom :C0 ] ,
                [ a owl:Restriction ; owl:onProperty [ owl:inverseOf :R ] ; owl:hasValue :o ] .
            :R a owl:IrreflexiveProperty .
            :o a [ owl:unionOf ( [ a owl:Restriction ; owl:onProperty :R ;
                    owl:maxQualifiedCardinality "1"^^xsd:nonNegativeInteger ; owl:onClass :C0 ] :C1 ) ] .
        "#;
        for (extra, consistent) in [(":o a [ owl:complementOf :C1 ] .", false), ("", true)] {
            let (d, triples) =
                Graph::parse_to_triples(&format!("{body} {extra}"), "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            let full = Reasoner::new(&d, &o, Budget::default()).unwrap();
            let mut t = Tableau::new(&full.clauses, &full.index, full.budget);
            full.load_abox(&mut t);
            assert_eq!(t.run(), Ok(consistent));
            let needed = t.work();
            let stride = (needed / 300).max(1);
            let mut spent_loading = 0;
            for max_steps in (0..64).chain((64..=needed + 2).step_by(stride as usize)) {
                let budget = Budget {
                    max_steps,
                    ..Budget::default()
                };
                let r = Reasoner::new(&d, &o, budget).unwrap();
                let mut t = Tableau::new(&r.clauses, &r.index, r.budget);
                r.load_abox(&mut t);
                let loaded = t.work();
                match t.run() {
                    // Loading the ABox alone spent the budget: no verdict.
                    r if loaded > max_steps => {
                        spent_loading += 1;
                        assert_eq!(r, Err(Stop::Exhausted), "budget {max_steps}")
                    }
                    Ok(v) => {
                        assert_eq!(v, consistent, "budget {max_steps}");
                        assert!(t.work() <= max_steps, "{} > {max_steps}", t.work());
                    }
                    Err(e) => assert_eq!(e, Stop::Exhausted, "budget {max_steps}"),
                }
            }
            assert!(spent_loading > 0);
        }
    }

    /// Data-key matching is metered: the value scans and the value index count towards the
    /// budget, so a budget below them answers `ResourceBudget`.
    #[test]
    fn data_key_matching_is_inside_the_budget() {
        let (n, k) = (6usize, 8usize);
        let mut body = String::from(
            r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :P a owl:Class . :d a owl:DatatypeProperty . :P owl:hasKey ( :d ) .
            "#,
        );
        for i in 0..n {
            body.push_str(&format!(":i{i} a owl:NamedIndividual , :P"));
            for j in 0..k {
                body.push_str(&format!(" ; :d {}", i * k + j));
            }
            body.push_str(" .\n");
        }
        let work = |body: &str| {
            let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            let full = Reasoner::new(&d, &o, Budget::default()).unwrap();
            let mut t = Tableau::new(&full.clauses, &full.index, full.budget);
            full.load_abox(&mut t);
            assert_eq!(t.run(), Ok(true));
            t.work()
        };
        let needed = work(&body);
        let without_key = work(&body.replace(":P owl:hasKey ( :d ) .", ""));
        // Every member's `k` values are read and indexed.
        let comparisons = (n * k) as u64;
        assert!(
            needed - without_key >= comparisons,
            "{needed} - {without_key} < {comparisons}"
        );
        let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
        let o = extract(&d, &triples).unwrap();
        // Every budget that runs out between the work without the key and the work with it,
        // so inside the member scan, the value cache, the index and the pairs.
        for max_steps in without_key..needed {
            let budget = Budget {
                max_steps,
                ..Budget::default()
            };
            let r = check(&d, &o, budget);
            assert_eq!(
                r.consistency,
                Consistency::Unknown(UnknownReason::ResourceBudget),
                "max_steps {max_steps}"
            );
        }
    }

    /// Metering keys does not cost a modest ABox its answer: each member's values are read
    /// once per key, and only members sharing a value are compared, so neither many members
    /// nor many merges run the default budget out.
    #[test]
    fn data_keys_on_a_modest_abox_are_decided_under_the_default_budget() {
        let n = 300;
        let mut body = String::from(
            r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :P a owl:Class . :d a owl:DatatypeProperty . :r a owl:ObjectProperty .
            :P owl:hasKey ( :d ) .
            "#,
        );
        for i in 0..n {
            body.push_str(&format!(":i{i} a owl:NamedIndividual , :P ; :d {i}"));
            for j in 1..=10 {
                body.push_str(&format!(" ; :r :i{}", (i + j) % n));
            }
            body.push_str(" .\n");
        }
        let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
        let o = extract(&d, &triples).unwrap();
        assert_eq!(
            check(&d, &o, Budget::default()).consistency,
            Consistency::Consistent
        );
        // Many merges: each pair of individuals shares its value, so the key merges half of
        // them, one rule application at a time.
        let mut body = String::from(
            r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :P a owl:Class . :d a owl:DatatypeProperty . :P owl:hasKey ( :d ) .
            "#,
        );
        for i in 0..n {
            body.push_str(&format!(
                ":i{i} a owl:NamedIndividual , :P ; :d {} .\n",
                i / 2
            ));
        }
        let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
        let o = extract(&d, &triples).unwrap();
        assert_eq!(
            check(&d, &o, Budget::default()).consistency,
            Consistency::Consistent
        );
    }

    /// Records deduplicated through a key are decided under the default budget: all of 300
    /// individuals sharing one value (each merge's survivor keeps every duplicate's value),
    /// and 300 in groups of 10, with and without object edges between them. A round merges
    /// every pair it identifies, so the rounds do not grow with the merges.
    #[test]
    fn data_keys_deduplicating_large_groups_are_decided_under_the_default_budget() {
        for (group, edges) in [(300, 0), (10, 0), (300, 10), (10, 30)] {
            let mut body = String::from(
                r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
                :P a owl:Class . :d a owl:DatatypeProperty . :r a owl:ObjectProperty .
                :P owl:hasKey ( :d ) .
                "#,
            );
            for i in 0..300 {
                body.push_str(&format!(
                    ":i{i} a owl:NamedIndividual , :P ; :d {} .\n",
                    i / group
                ));
                for k in 1..=edges {
                    body.push_str(&format!(":i{i} :r :i{} .\n", (i + k) % 300));
                }
            }
            let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            assert_eq!(
                check(&d, &o, Budget::default()).consistency,
                Consistency::Consistent,
                "groups of {group}, {edges} edges each"
            );
        }
    }

    /// Comparing values not fixed to a literal is charged: with every member's values unfixed,
    /// a second key property costs at least one unit per pair over the first alone, and
    /// every budget running out inside the comparisons answers `ResourceBudget`.
    #[test]
    fn unfixed_key_value_comparisons_are_inside_the_budget() {
        let n = 24;
        let ontology = |key: &str| {
            let mut body = format!(
                r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
                @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
                :P a owl:Class . :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
                :P owl:hasKey ( {key} ) .
                :Q a owl:Class ; owl:equivalentClass [ a owl:Class ; owl:intersectionOf (
                    [ a owl:Restriction ; owl:onProperty :d ; owl:someValuesFrom xsd:integer ]
                    [ a owl:Restriction ; owl:onProperty :e ; owl:someValuesFrom xsd:integer ]
                ) ] .
                "#
            );
            for i in 0..n {
                body.push_str(&format!(":i{i} a owl:NamedIndividual , :P , :Q .\n"));
            }
            let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            (d, o)
        };
        let work = |(d, o): &(_, _)| {
            let full = Reasoner::new(d, o, Budget::default()).unwrap();
            let mut t = Tableau::new(&full.clauses, &full.index, full.budget);
            full.load_abox(&mut t);
            let _ = t.run();
            t.work()
        };
        let (both, first) = (ontology(":d :e"), ontology(":d"));
        let (needed, one) = (work(&both), work(&first));
        // The second property's comparison, once per pair (its value lists are empty).
        assert!(needed - one >= (n * (n - 1) / 2) as u64, "{needed} - {one}");
        let (d, o) = &both;
        for max_steps in one..needed {
            let budget = Budget {
                max_steps,
                ..Budget::default()
            };
            assert_eq!(
                check(d, o, budget).consistency,
                Consistency::Unknown(UnknownReason::ResourceBudget),
                "max_steps {max_steps}"
            );
        }
    }

    /// A key matches on any shared value: two individuals sharing only their second value of
    /// the first key property, or only one of several values of a second key property, are
    /// identified (the value index holds every value, not just the first).
    #[test]
    fn data_keys_match_on_any_shared_value() {
        let answer = |abox: &str| {
            let body = format!(
                r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
                :P a owl:Class . :d a owl:DatatypeProperty . :e a owl:DatatypeProperty .
                :s a owl:ObjectProperty . :o a owl:NamedIndividual .
                :a a owl:NamedIndividual , :P . :b a owl:NamedIndividual , :P .
                :a owl:differentFrom :b .
                {abox}"#
            );
            let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            check(&d, &o, Budget::default()).consistency
        };
        // Shared second value of the first key property.
        assert_eq!(
            answer(":P owl:hasKey ( :d ) . :a :d 1 , 2 . :b :d 3 , 2 ."),
            Consistency::Inconsistent
        );
        // Two data properties, the second matching on one of several values.
        assert_eq!(
            answer(":P owl:hasKey ( :d :e ) . :a :d 1 ; :e 5 , 6 . :b :d 1 ; :e 7 , 6 ."),
            Consistency::Inconsistent
        );
        assert_eq!(
            answer(":P owl:hasKey ( :d :e ) . :a :d 1 ; :e 5 . :b :d 1 ; :e 7 ."),
            Consistency::Consistent
        );
        // An object property first, then a data property.
        assert_eq!(
            answer(":P owl:hasKey ( :s :d ) . :a :s :o ; :d 1 , 2 . :b :s :o ; :d 2 ."),
            Consistency::Inconsistent
        );
        // Object properties only.
        assert_eq!(
            answer(":P owl:hasKey ( :s ) . :a :s :o . :b :s :o ."),
            Consistency::Inconsistent
        );
    }

    /// Many candidate pairs (every member shares one value) are generated and sorted inside
    /// the budget: every budget between the work without the key and with it answers
    /// `ResourceBudget`, including those running out while the candidates are built.
    #[test]
    fn key_partners_are_built_inside_the_budget() {
        let n = 16;
        let mut body = String::from(
            r#"@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            :P a owl:Class . :d a owl:DatatypeProperty . :P owl:hasKey ( :d ) .
            "#,
        );
        for i in 0..n {
            body.push_str(&format!(":i{i} a owl:NamedIndividual , :P ; :d 1 .\n"));
        }
        let work = |body: &str| {
            let (d, triples) = Graph::parse_to_triples(body, "turtle").unwrap();
            let o = extract(&d, &triples).unwrap();
            let full = Reasoner::new(&d, &o, Budget::default()).unwrap();
            let mut t = Tableau::new(&full.clauses, &full.index, full.budget);
            full.load_abox(&mut t);
            assert_eq!(t.run(), Ok(true));
            t.work()
        };
        let needed = work(&body);
        let without_key = work(&body.replace(":P owl:hasKey ( :d ) .", ""));
        // Every round's partner list for the first member has every later member.
        assert!(needed - without_key >= (n * (n - 1) / 2) as u64);
        let (d, triples) = Graph::parse_to_triples(&body, "turtle").unwrap();
        let o = extract(&d, &triples).unwrap();
        for max_steps in without_key..needed {
            let budget = Budget {
                max_steps,
                ..Budget::default()
            };
            assert_eq!(
                check(&d, &o, budget).consistency,
                Consistency::Unknown(UnknownReason::ResourceBudget),
                "max_steps {max_steps}"
            );
        }
    }

    /// The ontology `body` as the reasoner sees it, and the atom of each class by its name.
    fn reasoner(body: &str, budget: Budget) -> (Reasoner, FxHashMap<String, Atom>) {
        let prefixes = "@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
            @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
            @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .";
        let (d, triples) =
            Graph::parse_to_triples(&format!("{prefixes} {body}"), "turtle").unwrap();
        let onto = extract(&d, &triples).unwrap();
        let r = Reasoner::new(&d, &onto, budget).unwrap();
        let name = |id| d.term(id).to_string().replace("http://ex/", "");
        let atoms = r.clauses.classes.iter();
        let atoms = atoms.map(|&(id, a)| (name(id).trim_matches(['<', '>']).to_owned(), a));
        let atoms = atoms.collect();
        (r, atoms)
    }

    /// `o` is in `A` or in `B`, so an element of `X` (which needs `o` outside `A`) and one of
    /// `Y` (which needs it outside `B`) are never in one model, and nothing is in `Z ⊑ X ⊓ Y`.
    /// Each question gets the answer it gets alone, whichever were asked before it.
    #[test]
    fn elements_that_do_not_fit_together_are_asked_for_one_after_the_other() {
        let (r, atoms) = reasoner(
            ":A a owl:Class . :B a owl:Class . :r a owl:ObjectProperty .
             :X a owl:Class . :Y a owl:Class . :Z a owl:Class .
             :o a [ owl:unionOf ( :A :B ) ] , owl:NamedIndividual .
             :X rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ; owl:someValuesFrom
                [ owl:intersectionOf ( [ owl:oneOf ( :o ) ] [ owl:complementOf :A ] ) ] ] .
             :Y rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ; owl:someValuesFrom
                [ owl:intersectionOf ( [ owl:oneOf ( :o ) ] [ owl:complementOf :B ] ) ] ] .
             :Z rdfs:subClassOf :X , :Y .",
            Budget::default(),
        );
        let budget = Budget::default().max_steps;
        for order in ["XYZ", "YXZ", "XZY", "ZXYXZYYX", "AXBYAZBX"] {
            let mut t = r.tableau(budget);
            assert_eq!(t.run(), Ok(true));
            for class in order.chars() {
                assert!(t.askable());
                let class = class.to_string();
                let answer = t.ask(atoms[&class], None, FxHashSet::default(), budget);
                assert_eq!(answer, Ok(class != "Z"), "{class} in {order}");
                if answer == Ok(true) {
                    let label = t.root_label(t.asked_node());
                    assert!(label.contains(&(atoms[&class], true)), "{class} in {order}");
                }
            }
        }
    }

    /// `q` is merged into `p` in the first model, so its own label shows nothing until a test
    /// takes the merge back: only then is there an element of `Q` outside `P`.
    #[test]
    fn an_individual_no_longer_merged_is_a_witness() {
        let (r, _) = reasoner(
            ":P owl:equivalentClass [ owl:oneOf ( :p ) ] . :Q owl:equivalentClass [ owl:oneOf ( :q ) ] .
             :S owl:equivalentClass [ owl:oneOf ( :s ) ] .
             :P a owl:Class . :Q a owl:Class . :S a owl:Class . :r a owl:ObjectProperty .
             :p a owl:NamedIndividual . :q a owl:NamedIndividual . :s a owl:NamedIndividual .
             :n a owl:NamedIndividual ; :r :p , :q , :s ; a [ a owl:Restriction ; owl:onProperty :r ;
                 owl:maxCardinality \"2\"^^xsd:nonNegativeInteger ] .",
            Budget::default(),
        );
        assert_eq!(r.abox_model(), Some(true));
        let c = r.classify_consistent(&Known::default()).unwrap();
        assert!(c.unsatisfiable.is_empty());
        assert!(c.subsumptions.is_empty());
    }

    /// The plain attempt goes on without end here, and the eager one has a model at once. They
    /// take turns, so the first does not spend a share of a large budget.
    #[test]
    fn an_attempt_without_end_does_not_hold_up_the_other() {
        let (r, atoms) = reasoner(
            ":C0 a owl:Class . :C1 a owl:Class . :C2 a owl:Class . :i0 a owl:NamedIndividual .
             :r0 a owl:ObjectProperty ; rdfs:subPropertyOf :r2 .
             :r1 a owl:ObjectProperty . :r2 a owl:ObjectProperty .
             :C0 rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r2 ; owl:someValuesFrom :C1 ] ,
                [ a owl:Restriction ; owl:onProperty :r1 ; owl:someValuesFrom :C2 ] .
             :C1 rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r0 ; owl:hasValue :i0 ] .
             :C2 rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r1 ; owl:someValuesFrom :C0 ] .
             :i0 a [ a owl:Restriction ; owl:onProperty [ owl:inverseOf :r2 ] ;
                    owl:maxQualifiedCardinality \"3\"^^xsd:nonNegativeInteger ; owl:onClass [ owl:complementOf :C0 ] ] ,
                [ a owl:Restriction ; owl:onProperty [ owl:inverseOf :r2 ] ;
                    owl:maxQualifiedCardinality \"2\"^^xsd:nonNegativeInteger ; owl:onClass :C1 ] .",
            Budget::default(),
        );
        let budget = Budget::default().max_steps;
        let mut t = r.tableau(budget);
        let root = t.add_root();
        t.assert_concept(root, atoms["C0"]);
        assert_eq!(t.run(), Ok(true));
        assert!(t.eager(), "the plain attempt had the model");
        assert!(t.work() < budget / 10, "{}", t.work());
    }

    /// Whether `a` and `b`, which differ, have the same key value is open, however many steps
    /// there are: an attempt that ends so is not made again.
    #[test]
    fn an_unconfirmed_model_ends_an_attempt_for_good() {
        let (r, _) = reasoner(
            ":A a owl:Class ; owl:hasKey ( :d ) ; rdfs:subClassOf
                [ a owl:Restriction ; owl:onProperty :d ; owl:someValuesFrom xsd:integer ] ,
                [ a owl:Restriction ; owl:onProperty :r ; owl:hasValue :o ] .
             :d a owl:DatatypeProperty . :r a owl:ObjectProperty .
             :a a owl:NamedIndividual , :A . :b a owl:NamedIndividual , :A ; owl:differentFrom :a .
             :o a owl:NamedIndividual , [ a owl:Restriction ; owl:onProperty [ owl:inverseOf :r ] ;
                owl:maxCardinality \"2\"^^xsd:nonNegativeInteger ] .",
            Budget::default(),
        );
        assert!(r.index.two_attempts());
        let budget = Budget::default().max_steps;
        let mut t = r.tableau(budget);
        assert_eq!(t.run(), Err(Stop::Unconfirmed));
        assert!(t.work() < budget / 10, "{}", t.work());
    }

    /// The tests of a classification go on from one model of the individuals: they take far
    /// less than one such model each.
    #[test]
    fn a_classification_does_not_build_the_individuals_once_per_class() {
        use std::fmt::Write as _;
        let mut body = String::from(":r a owl:ObjectProperty . :A a owl:Class . :B a owl:Class .");
        for i in 0..40 {
            let _ = write!(
                body,
                ":i{i} a owl:NamedIndividual ; :r :i{} ; a [ owl:unionOf ( :A :B ) ] .
                 :C{i} a owl:Class ; rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :r ;
                     owl:hasValue :i{i} ] , [ owl:unionOf ( :A :B ) ] .",
                (i + 1) % 40,
            );
        }
        let (r, _) = reasoner(&body, Budget::default());
        let mut t = r.tableau(Budget::default().max_steps);
        assert_eq!(t.run(), Ok(true));
        let budget = Budget {
            max_steps: t.work() * 10,
            ..Budget::default()
        };
        let (r, _) = reasoner(&body, budget);
        assert_eq!(r.abox_model(), Some(true));
        let c = r.classify_consistent(&Known::default()).unwrap();
        assert!(c.subsumptions.is_empty());
    }
}
