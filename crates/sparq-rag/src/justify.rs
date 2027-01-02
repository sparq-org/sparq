//! Why a conclusion holds: statements that it follows from, all of which it needs.
//!
//! The reasoner is only asked "does it follow from these?", so this works for every rule set in
//! which more statements never take a conclusion away. The search tries the statements near the
//! two ends of the conclusion first, with the axioms that speak about its property, and then
//! leaves out all that is not needed (QuickXplain, Junker 2004).

use crate::corpus::Corpus;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{is_inline, Dict, Id};

type Triple = [Id; 3];

/// Steps to walk from both ends of the conclusion.
const ROUNDS: usize = 8;
/// Past this many statements the search gives up, so that a question stays quick.
const MOST_STATEMENTS: usize = 5_000;
/// A node with more edges than this is no bridge between two others that is worth trying.
const HUB: usize = 1_000;

/// The axioms of a dataset, by the terms that they are about.
#[derive(Default)]
pub(crate) struct Axioms {
    all: Vec<Triple>,
    by_term: FxHashMap<Id, Vec<usize>>,
}

impl Axioms {
    /// Statements with a property of RDF, RDFS or OWL say how terms are used. `owl:sameAs` between
    /// things and types of things do not.
    pub(crate) fn new(corpus: &Corpus) -> Axioms {
        let mut axioms = Axioms::default();
        for t in corpus.stated() {
            let [s, p, o] = t;
            let is_axiom = if Some(p) == corpus.rdf_type {
                corpus.is_vocabulary(o)
            } else {
                corpus.is_vocabulary(p) && Some(p) != corpus.same_as && !corpus.is_text(p)
            };
            if is_axiom {
                for term in [s, o] {
                    if !is_inline(term) && !corpus.is_vocabulary(term) {
                        axioms
                            .by_term
                            .entry(term)
                            .or_default()
                            .push(axioms.all.len());
                    }
                }
                axioms.all.push(t);
            }
        }
        axioms
    }

    pub(crate) fn has(&self, term: Id) -> bool {
        self.by_term.contains_key(&term)
    }

    /// The axioms that are connected to `start`, and the terms in them.
    fn about(&self, start: &[Id]) -> (Vec<Triple>, FxHashSet<Id>) {
        let mut terms: FxHashSet<Id> = start.iter().copied().collect();
        let mut queue = start.to_vec();
        let mut taken: FxHashSet<usize> = FxHashSet::default();
        while let Some(term) = queue.pop() {
            for &i in self.by_term.get(&term).into_iter().flatten() {
                if taken.insert(i) {
                    for t in [self.all[i][0], self.all[i][2]] {
                        if self.by_term.contains_key(&t) && terms.insert(t) {
                            queue.push(t);
                        }
                    }
                }
            }
        }
        let mut taken: Vec<usize> = taken.into_iter().collect();
        taken.sort_unstable();
        (taken.into_iter().map(|i| self.all[i]).collect(), terms)
    }
}

impl Corpus {
    /// Statements that `triple` follows from, and from no smaller part of them. Empty if the rules
    /// say it by themselves. `None` if the search finds none within its limits.
    pub(crate) fn justify(&self, triple: Triple) -> Option<Vec<Triple>> {
        let [_, p, o] = triple;
        let is_type = Some(p) == self.rdf_type;
        let start: &[Id] = if is_type { &[o] } else { &[p] };
        let (axioms, terms) = self.axioms.about(start);
        self.justify_with(triple, &axioms, Some(&terms))
            // Equality can come from a property that no axiom connects to this one.
            .or_else(|| self.justify_with(triple, &self.axioms.all, None))
    }

    fn justify_with(
        &self,
        triple: Triple,
        axioms: &[Triple],
        terms: Option<&FxHashSet<Id>>,
    ) -> Option<Vec<Triple>> {
        let fits = |[_, p, o]: Triple| match terms {
            None => true,
            Some(terms) => {
                Some(p) == self.same_as
                    || terms.contains(if Some(p) == self.rdf_type { &o } else { &p })
            }
        };
        let mut module: Vec<Triple> = axioms.to_vec();
        let mut seen: FxHashSet<Triple> = module.iter().copied().collect();
        let mut reached: FxHashSet<Id> = FxHashSet::default();
        let mut front = vec![triple[0], triple[2]];
        for _ in 0..ROUNDS {
            let mut next = Vec::new();
            for node in std::mem::take(&mut front) {
                // Everything of a class is no neighbourhood.
                if !reached.insert(node) || !self.is_entity(node) || self.is_term(node) {
                    continue;
                }
                for pattern in [[Some(node), None, None], [None, None, Some(node)]] {
                    let scan = self.graph.store().scan(&pattern);
                    if scan.rows.len() > HUB && node != triple[0] && node != triple[2] {
                        continue;
                    }
                    for row in scan.rows.iter().take(MOST_STATEMENTS) {
                        let t = scan.to_spo(row);
                        if fits(t) && !seen.contains(&t) && self.stated_in(t).is_some() {
                            seen.insert(t);
                            module.push(t);
                            next.push(if t[0] == node { t[2] } else { t[0] });
                        }
                    }
                }
            }
            if module.len() > MOST_STATEMENTS {
                return None;
            }
            if let Some(needed) = self.needed_of(triple, &module) {
                return Some(needed);
            }
            if next.is_empty() {
                return None;
            }
            front = next;
        }
        None
    }
}

impl Corpus {
    fn needed_of(&self, triple: Triple, module: &[Triple]) -> Option<Vec<Triple>> {
        // Half a list reads as a shorter list, which can say something else. So a list stays whole,
        // together with the statement that points to it.
        let parts: Vec<Vec<Triple>> = module
            .iter()
            .filter(|t| !self.is_list_part(t[1]))
            .map(|&t| std::iter::once(t).chain(self.list_at(t[2])).collect())
            .collect();
        let mut problem = Problem::new(self, triple, &parts);
        if !problem.follows(&problem.all()) {
            return None;
        }
        let mut needed: Vec<Triple> = Vec::new();
        for t in problem.minimal().into_iter().flat_map(|i| &parts[i]) {
            if !needed.contains(t) {
                needed.push(*t);
            }
        }
        Some(needed)
    }
}

/// The question "does it follow?" over a few statements, with a dictionary of its own.
struct Problem<'a> {
    corpus: &'a Corpus,
    dict: Dict,
    /// Statements that stay together.
    parts: Vec<Vec<Triple>>,
    goal: Triple,
}

impl<'a> Problem<'a> {
    fn new(corpus: &'a Corpus, goal: Triple, parts: &[Vec<Triple>]) -> Self {
        let mut dict = Dict::new();
        let mut translate = |t: Triple| t.map(|id| dict.intern(&corpus.graph.dict().term(id)));
        let parts = parts
            .iter()
            .map(|p| p.iter().map(|&t| translate(t)).collect())
            .collect();
        let goal = translate(goal);
        Problem {
            corpus,
            dict,
            parts,
            goal,
        }
    }

    fn all(&self) -> Vec<usize> {
        (0..self.parts.len()).collect()
    }

    fn follows(&mut self, from: &[usize]) -> bool {
        let mut triples: Vec<Triple> = from.iter().flat_map(|&i| &self.parts[i]).copied().collect();
        self.corpus
            .closure
            .apply(&mut self.dict, &mut triples)
            .is_ok()
            && triples.contains(&self.goal)
    }

    fn minimal(&mut self) -> Vec<usize> {
        if self.follows(&[]) {
            return Vec::new(); // The rules say it by themselves.
        }
        let all = self.all();
        let mut needed = self.needed(&[], false, &all);
        needed.sort_unstable();
        needed
    }

    /// The part of `candidates` that the goal needs on top of `given`.
    fn needed(&mut self, given: &[usize], changed: bool, candidates: &[usize]) -> Vec<usize> {
        if changed && self.follows(given) {
            return Vec::new();
        }
        if candidates.len() <= 1 {
            return candidates.to_vec();
        }
        let (left, right) = candidates.split_at(candidates.len() / 2);
        let mut from_right = self.needed(&[given, left].concat(), true, right);
        let from_left = self.needed(&[given, &from_right].concat(), !from_right.is_empty(), left);
        from_right.extend(from_left);
        from_right
    }
}
