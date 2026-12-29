//! PerfectRef for DL-Lite_R (Calvanese et al., JAR 2007). Saturate under backward
//! inclusions, tree-witness folding and reduction. Each step preserves the head
//! tuple or specialises it along with the body, keeping the original disjunct.
//! Reducing a join can free an existential for a later fold. Only a variable
//! absent from the head and used once in the body can be consumed.

use crate::dllite::{Basic, Role, TBox};
use crate::CqError;
use rustc_hash::FxHashSet;

/// Keep the RDF term intact for BIND and data probes, including language and direction.
/// The order is only for canonicalisation, never for SPARQL value comparison.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Literal(pub oxrdf::Literal);

impl Ord for Literal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn key(l: &oxrdf::Literal) -> (&str, &str, Option<&str>, Option<u8>) {
            (
                l.value(),
                l.datatype().as_str(),
                l.language(),
                l.direction().map(|d| d as u8),
            )
        }
        key(&self.0).cmp(&key(&other.0))
    }
}

impl PartialOrd for Literal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Term {
    Var(String),
    Const(String),
    /// Existential id. Repeated occurrences of a query blank node share one id.
    Unbound(u32),
    Lit(Literal),
}

impl Term {
    pub(crate) fn constant(&self) -> Option<oxrdf::TermRef<'_>> {
        match self {
            Self::Const(iri) => Some(oxrdf::NamedNodeRef::new_unchecked(iri).into()),
            Self::Lit(lit) => Some(lit.0.as_ref().into()),
            _ => None,
        }
    }

    /// Anonymous ids can be shared, so eligibility also depends on the body.
    #[cfg(test)]
    pub fn is_unbound(&self) -> bool {
        matches!(self, Term::Unbound(_))
    }
}

/// A rewritten atom: either a class atom `A(t)` or a role atom `R(t1, t2)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Atom {
    Class { class: String, arg: Term },
    Role { role: Role, s: Term, o: Term },
}

impl Atom {
    pub(crate) fn terms(&self) -> impl Iterator<Item = &Term> {
        let object = match self {
            Self::Role { o, .. } => Some(o),
            Self::Class { .. } => None,
        };
        std::iter::once(self.subject()).chain(object)
    }

    /// Inverses are stored as forward atoms with swapped arguments.
    pub(crate) fn subject(&self) -> &Term {
        match self {
            Self::Class { arg, .. } => arg,
            Self::Role { s, .. } => s,
        }
    }
}

/// The head records the current term for each original column, in projection order.
/// Equal bodies with different heads can contribute different answers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cq {
    pub atoms: Vec<Atom>,
    pub answer: Vec<(String, Term)>,
    // A range or inverse rewrite can move an original subject into object position.
    subjects: Vec<Term>,
}

impl Cq {
    #[cfg(any(test, feature = "ql-consistency"))]
    pub(crate) fn new(atoms: Vec<Atom>, names: Vec<String>) -> Self {
        Self::with_subjects(atoms, names, Vec::new())
    }

    pub(crate) fn with_subjects(
        atoms: Vec<Atom>,
        names: Vec<String>,
        mut subjects: Vec<Term>,
    ) -> Self {
        let answer = names
            .into_iter()
            .map(|v| (v.clone(), Term::Var(v)))
            .collect();
        subjects.extend(atoms.iter().map(|a| a.subject().clone()));
        Self {
            atoms,
            answer,
            subjects,
        }
        .normalised()
    }

    pub(crate) fn requires_resource(&self, term: &Term) -> bool {
        matches!(term, Term::Const(_))
            || self.subjects.contains(term)
            || self.atoms.iter().any(|a| a.subject() == term)
    }

    /// Only displaced subjects need an explicit check at evaluation time.
    pub(crate) fn guards(&self) -> impl Iterator<Item = &Term> {
        self.subjects
            .iter()
            .filter(|t| !self.atoms.iter().any(|a| a.subject() == *t))
    }

    fn substitute(&mut self, replace: impl Fn(&Term) -> Term) {
        for atom in &mut self.atoms {
            map_terms(atom, &replace);
        }
        for t in self
            .subjects
            .iter_mut()
            .chain(self.answer.iter_mut().map(|(_, t)| t))
        {
            *t = replace(t);
        }
    }

    fn distinguished(&self, t: &Term) -> bool {
        self.answer.iter().any(|(_, term)| term == t)
    }

    pub(crate) fn replacing(&self, i: usize, atom: Atom) -> Option<Self> {
        if matches!(atom.subject(), Term::Lit(_)) {
            return None;
        }
        let mut next = self.clone();
        next.atoms[i] = atom;
        Some(next.normalised())
    }

    /// Sorting and renumbering anonymous variables lets cyclic rewrites reach a fixpoint.
    fn normalised(mut self) -> Cq {
        let atoms = &mut self.atoms;
        atoms.sort_by_cached_key(|atom| {
            let mut unnamed = atom.clone();
            map_terms(&mut unnamed, |t| match t {
                Term::Unbound(_) => Term::Unbound(0),
                t => t.clone(),
            });
            (unnamed, atom.clone())
        });
        atoms.dedup();
        let mut ids: Vec<u32> = Vec::new();
        for atom in atoms.iter_mut() {
            map_terms(atom, |t| match t {
                Term::Unbound(id) => {
                    let at = ids.iter().position(|i| i == id).unwrap_or_else(|| {
                        ids.push(*id);
                        ids.len() - 1
                    });
                    Term::Unbound(at as u32)
                }
                t => t.clone(),
            });
        }
        // Drop consumed witnesses and rename any surviving blank nodes with the body.
        self.subjects.retain_mut(|term| match term {
            Term::Unbound(id) => {
                let Some(index) = ids.iter().position(|i| i == id) else {
                    return false;
                };
                *id = index as u32;
                true
            }
            Term::Var(_) => atoms.iter().flat_map(Atom::terms).any(|t| t == term),
            _ => false,
        });
        self.subjects.sort_unstable();
        self.subjects.dedup();
        self
    }
}

/// A query blank node can be shared just like a named variable.
pub(crate) fn underscore_eligible(cq: &Cq, t: &Term) -> bool {
    t.constant().is_none()
        && !cq.distinguished(t)
        && cq
            .atoms
            .iter()
            .flat_map(Atom::terms)
            .filter(|v| *v == t)
            .take(2)
            .count()
            == 1
}

pub(crate) fn perfect_ref(
    starts: impl IntoIterator<Item = Cq>,
    tbox: &TBox,
    limit: usize,
) -> Result<Vec<Cq>, CqError> {
    saturate(starts, limit, |cq, out| {
        // Each replacement produces a separate CQ, so one fresh id suffices per step.
        let fresh = seed_fresh(&cq.atoms);
        crate::treewitness::foldings(cq, tbox, fresh, out)?;
        for (i, atom) in cq.atoms.iter().enumerate() {
            match atom {
                Atom::Class { class, arg } => {
                    for incl in &tbox.concept_incl {
                        if &incl.sup == class {
                            out.add(cq.replacing(i, basic_atom(&incl.sub, arg.clone(), fresh)))?;
                        }
                    }
                }
                Atom::Role { role, s, o } => {
                    for (sub, sup) in &tbox.role_incl {
                        if let Some(edge) = apply_role_inclusion(role, s, o, sub, sup) {
                            out.add(cq.replacing(i, edge))?;
                        }
                    }
                }
            }
            for j in i + 1..cq.atoms.len() {
                out.add(reduce(cq, i, j))?;
            }
        }
        Ok(())
    })
}

// Check each candidate as it is generated, even for a single high-fanout step.
pub(crate) struct Worklist {
    seen: FxHashSet<Cq>,
    pending: Vec<Cq>,
    limit: usize,
}

impl Worklist {
    pub(crate) fn add(&mut self, candidate: Option<Cq>) -> Result<(), CqError> {
        let Some(q) = candidate else { return Ok(()) };
        if !self.seen.contains(&q) {
            if self.seen.len() == self.limit {
                return Err(CqError::TooLarge);
            }
            self.seen.insert(q.clone());
            self.pending.push(q);
        }
        Ok(())
    }
}

pub(crate) fn saturate(
    starts: impl IntoIterator<Item = Cq>,
    limit: usize,
    expand: impl Fn(&Cq, &mut Worklist) -> Result<(), CqError>,
) -> Result<Vec<Cq>, CqError> {
    let mut work = Worklist {
        seen: FxHashSet::default(),
        pending: Vec::new(),
        limit,
    };
    for start in starts {
        work.add(Some(start))?;
    }
    while let Some(cq) = work.pending.pop() {
        expand(&cq, &mut work)?;
    }
    Ok(work.seen.into_iter().collect())
}

pub(crate) fn seed_fresh(atoms: &[Atom]) -> u32 {
    atoms
        .iter()
        .flat_map(Atom::terms)
        .filter_map(|t| match t {
            Term::Unbound(id) => Some(id + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// Build the body atom for `R(s, o)` accounting for the role's direction: an inverse role swaps
/// subject/object so the underlying NAMED property is always stored forward.
pub(crate) fn role_atom(role: &Role, s: Term, o: Term) -> Atom {
    if role.inverse {
        Atom::Role {
            role: Role::named(role.iri.clone()),
            s: o,
            o: s,
        }
    } else {
        Atom::Role {
            role: role.clone(),
            s,
            o,
        }
    }
}

/// Introduce a distinct witness when the premise is itself existential.
pub(crate) fn basic_atom(b: &Basic, arg: Term, fresh: u32) -> Atom {
    match b {
        Basic::Class(c) => Atom::Class {
            class: c.clone(),
            arg,
        },
        Basic::Exists(role) => role_atom(role, arg, Term::Unbound(fresh)),
    }
}

/// Apply a role inclusion `r1 ⊑ r2` backward to atom `R(s,o)` (role direction in `role`):
/// if the atom's role is `r2` (same direction), rewrite to `r1`; if it is `r2⁻`, rewrite to
/// `r1⁻`. Inverse directions are handled by comparing the (iri, inverse) pair both ways.
fn apply_role_inclusion(role: &Role, s: &Term, o: &Term, r1: &Role, r2: &Role) -> Option<Atom> {
    if role == r2 {
        // Same direction: replace role with r1, keep (s,o), then forward-normalise.
        Some(role_atom(r1, s.clone(), o.clone()))
    } else if role == &r2.inv() {
        // The atom uses the inverse of r2; the inclusion then yields r1 inverted, with the
        // atom's (s,o) preserved (the double inverse cancels at the named-property level).
        Some(role_atom(&r1.inv(), s.clone(), o.clone()))
    } else {
        None
    }
}

/// REDUCE: attempt to unify atoms `a` and `b` of `cq` (must be the same predicate/arity/role),
/// apply the most-general unifier across the whole query, then ANONYMISE — any variable that, in
/// the unified query, is neither distinguished nor shared becomes a fresh `_`. Returns the
/// reduced CQ, or `None` if the two atoms do not unify.
fn reduce(cq: &Cq, a: usize, b: usize) -> Option<Cq> {
    let mut pairs = atom_unify_pairs(&cq.atoms[a], &cq.atoms[b])?;
    // Identifying two fully distinguished/ground atoms cannot free a witness.
    let fixed = |t: &Term| t.constant().is_some() || cq.distinguished(t);
    if pairs.iter().all(|(x, y)| fixed(x) && fixed(y)) {
        return None;
    }

    let mut reduced = cq.clone();
    reduced.atoms.remove(b);
    // At most two bindings. Prefer a projected representative to an existential,
    // and a constant to either. Propagate each binding into the remaining equation.
    while let Some((mut from, mut to)) = pairs.pop() {
        if from == to {
            continue;
        }
        if from.constant().is_some() || (reduced.distinguished(&from) && !fixed(&to)) {
            std::mem::swap(&mut from, &mut to);
        }
        if from.constant().is_some()
            || (matches!(to, Term::Lit(_)) && reduced.requires_resource(&from))
        {
            return None;
        }
        let replace = |t: &Term| if *t == from { to.clone() } else { t.clone() };
        for (x, y) in &mut pairs {
            *x = replace(x);
            *y = replace(y);
        }
        reduced.substitute(replace);
    }
    anonymise(&mut reduced);
    Some(reduced.normalised())
}

/// The position-wise term pairs that must unify for two atoms to be unifiable (same predicate /
/// same role direction). `None` if the atoms are not the same predicate shape.
fn atom_unify_pairs(a: &Atom, b: &Atom) -> Option<Vec<(Term, Term)>> {
    match (a, b) {
        (
            Atom::Class { class: c1, arg: a1 },
            Atom::Class { class: c2, arg: a2 },
        ) if c1 == c2 => Some(vec![(a1.clone(), a2.clone())]),
        (
            Atom::Role {
                role: r1,
                s: s1,
                o: o1,
            },
            Atom::Role {
                role: r2,
                s: s2,
                o: o2,
            },
        ) if r1 == r2 => Some(vec![(s1.clone(), s2.clone()), (o1.clone(), o2.clone())]),
        _ => None,
    }
}

/// Anonymise: replace every NON-distinguished `Var` that occurs exactly once across `atoms` with
/// a fresh `_` (Unbound). This is the τ step that can re-enable existential rewrites after a
/// reduce.
fn anonymise(cq: &mut Cq) {
    use rustc_hash::FxHashMap;
    let mut counts = FxHashMap::default();
    for t in cq.atoms.iter().flat_map(Atom::terms) {
        if let Term::Var(_) = t {
            *counts.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let fresh = seed_fresh(&cq.atoms);
    let rename: FxHashMap<_, _> = counts
        .into_iter()
        .filter(|(v, count)| *count == 1 && !cq.distinguished(v))
        .enumerate()
        .map(|(i, (v, _))| (v, Term::Unbound(fresh + i as u32)))
        .collect();
    if !rename.is_empty() {
        cq.substitute(|t| rename.get(t).unwrap_or(t).clone());
    }
}

fn map_terms(a: &mut Atom, mut f: impl FnMut(&Term) -> Term) {
    match a {
        Atom::Class { arg, .. } => *arg = f(arg),
        Atom::Role { s, o, .. } => {
            *s = f(s);
            *o = f(o);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dllite::ConceptInclusion;

    fn class(c: &str, v: &str) -> Atom {
        Atom::Class {
            class: c.to_string(),
            arg: Term::Var(v.to_string()),
        }
    }

    #[test]
    fn subclass_rewrite_adds_disjunct() {
        // A ⊑ B ; query B(?x) ⇒ UCQ { B(?x), A(?x) }.
        let mut tbox = TBox::default();
        tbox.concept_incl.push(ConceptInclusion {
            sub: Basic::Class("A".into()),
            sup: "B".into(),
        });
        let ucq = perfect_ref(
            [Cq::new(vec![class("B", "x")], vec!["x".into()])],
            &tbox,
            crate::MAX_REWRITING_CQS,
        )
        .unwrap();
        assert_eq!(ucq.len(), 2, "original + one rewrite");
        assert!(ucq.iter().any(|q| q.atoms == vec![class("A", "x")]));
    }

    #[test]
    fn domain_rewrite_introduces_role() {
        // ∃R ⊑ A ; query A(?x) ⇒ add R(?x, _).
        let mut tbox = TBox::default();
        tbox.concept_incl.push(ConceptInclusion {
            sub: Basic::Exists(Role::named("R")),
            sup: "A".into(),
        });
        let ucq = perfect_ref(
            [Cq::new(vec![class("A", "x")], vec!["x".into()])],
            &tbox,
            crate::MAX_REWRITING_CQS,
        )
        .unwrap();
        assert!(ucq.iter().any(|q| matches!(
            q.atoms.as_slice(),
            [Atom::Role { role, s: Term::Var(v), o }] if role.iri == "R" && v == "x" && o.is_unbound()
        )));
    }

    fn role(r: &str, s: Term, o: Term) -> Atom {
        Atom::Role {
            role: Role::named(r),
            s,
            o,
        }
    }

    #[test]
    fn unify_unbound_with_const_binds_to_const() {
        // The hardened-unifier soundness case: `_` unified against a constant must bind to the
        // constant (not silently drop the constraint). Reduce two role atoms R(?x, _) and
        // R(?x, :c) — unifying the objects (_ vs :c) ⇒ the surviving atom is R(?x, :c).
        let cq = Cq::new(
            vec![
                role("R", Term::Var("x".into()), Term::Unbound(0)),
                role("R", Term::Var("x".into()), Term::Const("c".into())),
            ],
            vec!["x".into()],
        );
        let reduced = reduce(&cq, 0, 1).expect("the two R atoms unify");
        // After reduce the single surviving atom must keep the constant object :c.
        assert!(
            reduced.atoms.iter().any(|a| matches!(
                a,
                Atom::Role { role, s: Term::Var(v), o: Term::Const(c) }
                    if role.iri == "R" && v == "x" && c == "c"
            )),
            "reduce must preserve the constant object; got {:?}",
            reduced.atoms
        );
    }

    #[test]
    fn requires_resource_blocks_literal_reduction_after_an_inverse_swap() {
        let x = Term::Var("x".into());
        let value = Term::Var("value".into());
        let lit = Term::Lit(Literal(oxrdf::Literal::new_simple_literal("text")));
        let mut atoms = vec![
            role("name", x.clone(), value.clone()),
            role("name", x.clone(), lit.clone()),
        ];
        let ordinary = Cq::new(atoms.clone(), vec!["value".into()]);
        assert!(!ordinary.requires_resource(&value));
        assert_eq!(reduce(&ordinary, 0, 1).unwrap().answer[0].1, lit);

        atoms.push(role("p", value.clone(), x.clone()));
        let original = Cq::new(atoms, vec!["value".into()]);
        let swapped = original.replacing(2, role("q", x, value.clone())).unwrap();
        assert!(swapped.requires_resource(&value));
        assert!(reduce(&swapped, 0, 1).is_none());
    }

    #[test]
    fn reduce_const_clash_fails() {
        // Two atoms with DIFFERENT constants in the same position do NOT unify (reduce = None).
        let cq = Cq::new(
            vec![
                class_const("A", "c1"),
                class_const("A", "c2"),
            ],
            vec![],
        );
        assert!(reduce(&cq, 0, 1).is_none(), "distinct constants must not unify");
    }

    #[test]
    fn reduce_skips_fully_projected_class_atoms() {
        // Both unary atoms are fully projected. Keep the complete product without
        // generating a redundant diagonal, since no witness can be freed here.
        let cq = Cq::new(
            vec![class("B", "x"), class("B", "y")],
            vec!["x".into(), "y".into()],
        );
        assert!(
            reduce(&cq, 0, 1).is_none(),
            "a fully projected class product needs no reduction"
        );
    }

    #[test]
    fn reduce_still_collapses_nondistinguished_shared_var() {
        // The LEGITIMATE reduce: `R(?x,?y)` and `R(?x,?z)` with ONLY ?x distinguished — unifying
        // the objects ?y,?z (both non-distinguished) is sound and re-enables existential rewrites.
        let cq = Cq::new(
            vec![
                role("R", Term::Var("x".into()), Term::Var("y".into())),
                role("R", Term::Var("x".into()), Term::Var("z".into())),
            ],
            vec!["x".into()],
        );
        let reduced = reduce(&cq, 0, 1).expect("non-distinguished objects must unify");
        // One surviving R atom; the merged object is non-distinguished+single → anonymised to `_`.
        assert_eq!(reduced.atoms.len(), 1, "the two R atoms collapse to one");
        assert!(matches!(
            reduced.atoms[0],
            Atom::Role { s: Term::Var(ref v), o: Term::Unbound(_), .. } if v == "x"
        ));
    }

    #[test]
    fn reduce_skips_a_projected_class_atom_and_a_ground_one() {
        // Likewise, a ground class atom and a projected one cannot free a witness.
        let cq = Cq::new(
            vec![
                class("A", "x"),
                class_const("A", "c"),
            ],
            vec!["x".into()],
        );
        assert!(
            reduce(&cq, 0, 1).is_none(),
            "the ground class atom cannot free a witness"
        );
    }

    fn class_const(c: &str, k: &str) -> Atom {
        Atom::Class {
            class: c.to_string(),
            arg: Term::Const(k.to_string()),
        }
    }
}
