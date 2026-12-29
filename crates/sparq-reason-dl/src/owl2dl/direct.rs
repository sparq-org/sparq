use super::model::{Axiom, ClassExpression, Ontology};
use super::reasoner::Classification;
use super::vocab::Vocab;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};

impl Classification {
    /// Strict covers of the classified hierarchy, excluding pairs already reachable
    /// through asserted named subclass and equivalence axioms. Equivalent classes form
    /// one node of the hierarchy. A cover can supply a pair for each member of either
    /// node, in the same order as [`Self::subsumptions`].
    #[must_use]
    pub fn direct_inferred(&self, dict: &Dict, onto: &Ontology) -> Vec<(Id, Id)> {
        let relation: FxHashSet<_> = self.subsumptions.iter().copied().collect();
        let mut representative = FxHashMap::default();
        for &(a, b) in &self.subsumptions {
            if relation.contains(&(b, a)) {
                let root = representative.entry(a).or_insert(a);
                *root = (*root).min(b);
            }
        }
        let rep = |a| representative.get(&a).copied().unwrap_or(a);
        let mut supers: FxHashMap<Id, FxHashSet<Id>> = FxHashMap::default();
        for &(a, b) in &self.subsumptions {
            let (a, b) = (rep(a), rep(b));
            if a != b {
                supers.entry(a).or_default().insert(b);
            }
        }
        let mut covers = FxHashSet::default();
        for (&sub, above) in &supers {
            let mut candidates: Vec<_> = above.iter().copied().collect();
            // A strict subclass has more ancestors than its superclass. Visit it first
            // so a single visit to its ancestors removes all the non-cover candidates.
            candidates.sort_unstable_by_key(|a| {
                std::cmp::Reverse(supers.get(a).map_or(0, FxHashSet::len))
            });
            let mut indirect = FxHashSet::default();
            for sup in candidates {
                if !indirect.contains(&sup) {
                    covers.insert((sub, sup));
                    indirect.extend(supers.get(&sup).into_iter().flatten().copied());
                }
            }
        }
        let told = asserted_graph(dict, onto);
        let mut reachable = FxHashSet::default();
        let mut previous = None;
        self.subsumptions
            .iter()
            .copied()
            .filter(|&(a, b)| {
                if !covers.contains(&(rep(a), rep(b))) {
                    return false;
                }
                if previous != Some(a) {
                    previous = Some(a);
                    reachable.clear();
                    let mut work = vec![a];
                    while let Some(c) = work.pop() {
                        if reachable.insert(c) {
                            work.extend(told.get(&c).into_iter().flatten().copied());
                        }
                    }
                }
                !reachable.contains(&b)
            })
            .collect()
    }
}

fn asserted_graph(dict: &Dict, onto: &Ontology) -> FxHashMap<Id, Vec<Id>> {
    let v = Vocab::intern(dict);
    let named = |c: &ClassExpression| match c {
        ClassExpression::Class(id) => Some(*id),
        ClassExpression::Thing => Some(v.thing),
        ClassExpression::Nothing => Some(v.nothing),
        _ => None,
    };
    let mut edges: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    for rec in onto.logical_axioms() {
        match &rec.axiom {
            Axiom::SubClassOf(a, b) => {
                if let (Some(a), Some(b)) = (named(a), named(b)) {
                    edges.entry(a).or_default().push(b);
                }
            }
            Axiom::EquivalentClasses(cs) => {
                let mut ids = cs.iter().filter_map(named);
                if let Some(first) = ids.next() {
                    for id in ids {
                        edges.entry(first).or_default().push(id);
                        edges.entry(id).or_default().push(first);
                    }
                }
            }
            _ => {}
        }
    }
    edges
}
