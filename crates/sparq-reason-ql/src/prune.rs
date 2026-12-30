//! Pruning on the asserted graph (ABox dependencies / T-mappings). The TBox
//! describes entailment, not the contents of the store. Only a caller's positive
//! evidence can justify adding an atom to a containment proof.

use crate::minimise;
use crate::perfectref::{basic_atom, role_atom, seed_fresh, Atom, Cq, Term};
use crate::{Basic, NegativeInclusion, RewriteReport, Role, TBox};
use oxrdf::{NamedNodeRef, TermRef};
use rustc_hash::{FxHashMap, FxHashSet};

/// Facts about the exact snapshot on which the rewritten query will run.
/// Defaults express no knowledge. A false absence claim or an unverified
/// inclusion can lose answers. In particular, do not report ontology axioms
/// as data dependencies unless they also hold in the asserted triples.
pub trait DataFacts {
    /// Return false only if no asserted triple can match. `None` is a wildcard.
    /// A class atom probes `(subject, rdf:type, Some(class))`.
    fn may_match(
        &self,
        _subject: Option<TermRef<'_>>,
        _predicate: &str,
        _object: Option<TermRef<'_>>,
    ) -> bool {
        true
    }

    /// Every asserted member of `sub` is also a member of `sup`.
    /// `Exists(r)` is the set of first components of the oriented relation r.
    fn concept_included(&self, _sub: &Basic, _sup: &Basic) -> bool {
        false
    }

    /// Every asserted pair in `sub` also occurs in `sup`, respecting inverses.
    fn role_included(&self, _sub: &Role, _sup: &Role) -> bool {
        false
    }

    /// Return true only for a graph checked consistent with this ontology.
    fn is_consistent(&self) -> bool {
        false
    }
}

// Bound the additional work even on a very large union or a cyclic set of
// dependencies. An incomplete closure is discarded, never used to drop a CQ.
const MAX_ATOMS: usize = 128;
const MAX_PROBES: usize = 4096;
const MAX_WORK: usize = 200_000;

pub(crate) struct Pruner<'a> {
    data: &'a dyn DataFacts,
    remaining: usize,
}

impl<'a> Pruner<'a> {
    pub(crate) fn new(data: &'a dyn DataFacts) -> Self {
        Self {
            data,
            remaining: MAX_WORK,
        }
    }

    pub(crate) fn prune(&mut self, queries: &mut Vec<Cq>, tbox: &TBox, report: &mut RewriteReport) {
        let negative = if self.data.is_consistent() {
            &tbox.neg_incl[..]
        } else {
            &[]
        };
        queries.retain(|cq| {
            if !self.charge(cq.atoms.len()) {
                return true;
            }
            if cq.atoms.iter().any(|a| !may_match(self.data, a)) {
                report.pruned_empty += 1;
                return false;
            }
            if self.violates(cq, negative) {
                report.pruned_disjoint += 1;
                return false;
            }
            true
        });
        if queries.len() < 2 || self.remaining == 0 {
            return;
        }
        let Some(deps) = Dependencies::discover(queries, self) else {
            return;
        };
        for i in (0..queries.len()).rev() {
            if self.remaining == 0 || queries.len() == 1 {
                break;
            }
            let Some(closed) = deps.close(&queries[i], self) else {
                continue;
            };
            if self.violates(&closed, negative) {
                queries.remove(i);
                report.pruned_disjoint += 1;
            } else if minimise::redundant(queries, i, &closed, &mut self.remaining) {
                queries.remove(i);
                report.pruned_inclusion += 1;
            }
        }
    }

    fn charge(&mut self, cost: usize) -> bool {
        let ok = self.remaining >= cost;
        self.remaining = self.remaining.saturating_sub(cost);
        ok
    }

    fn violates(&mut self, cq: &Cq, negative: &[NegativeInclusion]) -> bool {
        let atoms = &cq.atoms;
        if negative.is_empty() || atoms.len() > MAX_ATOMS {
            return false;
        }
        // The same term (or ordered pair) must witness both sides. Two
        // unrelated variables merely *could* coincide, which proves nothing.
        if !self.charge(negative.len().saturating_mul(atoms.len() * atoms.len())) {
            return false;
        }
        negative.iter().any(|ni| match ni {
            NegativeInclusion::Concept(a, b) => atoms
                .iter()
                .filter_map(|t| member(t, a))
                .any(|x| atoms.iter().any(|t| member(t, b) == Some(x))),
            NegativeInclusion::Role(a, b) => atoms
                .iter()
                .filter_map(|t| pair(t, a))
                .any(|xy| atoms.iter().any(|t| pair(t, b) == Some(xy))),
        })
    }
}

fn may_match(data: &dyn DataFacts, atom: &Atom) -> bool {
    match atom {
        Atom::Class { class, arg } => data.may_match(
            arg.constant(),
            oxrdf::vocab::rdf::TYPE.as_str(),
            Some(NamedNodeRef::new_unchecked(class).into()),
        ),
        Atom::Role { role, s, o } => data.may_match(s.constant(), &role.iri, o.constant()),
    }
}

fn pair<'a>(atom: &'a Atom, r: &Role) -> Option<(&'a Term, &'a Term)> {
    match atom {
        Atom::Role { role, s, o } if role.iri == r.iri => Some(if role.inverse == r.inverse {
            (s, o)
        } else {
            (o, s)
        }),
        _ => None,
    }
}

fn member<'a>(atom: &'a Atom, b: &Basic) -> Option<&'a Term> {
    match (atom, b) {
        (Atom::Class { class, arg }, Basic::Class(c)) if class == c => Some(arg),
        (_, Basic::Exists(r)) => Some(pair(atom, r)?.0),
        _ => None,
    }
}

#[derive(Default)]
struct Dependencies {
    concepts: FxHashMap<Basic, Vec<Basic>>,
    roles: FxHashMap<Role, Vec<Role>>,
}

impl Dependencies {
    /// Probe the query vocabulary, including dependencies between predicates
    /// unrelated by the ontology. Each ordered pair is checked at most once.
    fn discover(queries: &[Cq], pruner: &mut Pruner<'_>) -> Option<Self> {
        let mut concepts = FxHashSet::default();
        let mut roles = FxHashSet::default();
        for atom in queries.iter().flat_map(|q| &q.atoms) {
            match atom {
                Atom::Class { class, .. } => {
                    concepts.insert(Basic::Class(class.clone()));
                }
                Atom::Role { role, .. } => {
                    roles.insert(role.clone());
                    roles.insert(role.inv());
                }
            }
        }
        concepts.extend(roles.iter().cloned().map(Basic::Exists));
        let probes = concepts
            .len()
            .saturating_pow(2)
            .saturating_add(roles.len().saturating_pow(2));
        if probes > MAX_PROBES || !pruner.charge(probes) {
            return None;
        }
        let mut deps = Self::default();
        for sub in &concepts {
            for sup in &concepts {
                if sub != sup && pruner.data.concept_included(sub, sup) {
                    deps.concepts
                        .entry(sub.clone())
                        .or_default()
                        .push(sup.clone());
                }
            }
        }
        for sub in &roles {
            for sup in &roles {
                if sub != sup && pruner.data.role_included(sub, sup) {
                    // Store only forward sources, just like the body atoms.
                    let (from, to) = if sub.inverse {
                        (sub.inv(), sup.inv())
                    } else {
                        (sub.clone(), sup.clone())
                    };
                    deps.roles.entry(from).or_default().push(to);
                }
            }
        }
        (!deps.concepts.is_empty() || !deps.roles.is_empty()).then_some(deps)
    }

    /// Chase a copy of the inner body for containment only. Each new
    /// existential has its own witness, never a guessed constant or join.
    fn close(&self, cq: &Cq, pruner: &mut Pruner<'_>) -> Option<Cq> {
        if cq.atoms.len() > MAX_ATOMS {
            return None;
        }
        let mut closed = cq.clone();
        let mut fresh = seed_fresh(&closed.atoms);
        let mut i = 0;
        while i < closed.atoms.len() {
            let atom = closed.atoms[i].clone();
            i += 1;
            let atoms = &mut closed.atoms;
            if let Atom::Role { role, s, o } = &atom {
                for sup in self.roles.get(role).into_iter().flatten() {
                    if !pruner.charge(atoms.len()) {
                        return None;
                    }
                    let edge = role_atom(sup, s.clone(), o.clone());
                    if !atoms.contains(&edge) {
                        atoms.push(edge);
                    }
                }
            }
            for (sub, supers) in &self.concepts {
                if !pruner.charge(1) {
                    return None;
                }
                let Some(x) = member(&atom, sub) else {
                    continue;
                };
                for sup in supers {
                    if !pruner.charge(atoms.len()) {
                        return None;
                    }
                    if atoms.iter().any(|a| member(a, sup) == Some(x)) {
                        continue;
                    }
                    atoms.push(basic_atom(sup, x.clone(), fresh));
                    if matches!(sup, Basic::Exists(_)) {
                        fresh += 1;
                    }
                }
            }
            if atoms.len() > MAX_ATOMS {
                return None;
            }
        }
        (closed.atoms.len() > cq.atoms.len()).then_some(closed)
    }
}
