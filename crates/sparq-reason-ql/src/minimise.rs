//! Chandra–Merlin containment for CQs with ordered heads. To prove inner ⊆ outer,
//! map the outer head to the inner head column by column, then extend that same
//! substitution from the outer body into the inner body. Only constants are rigid.
//! Exhausting either search limit leaves containment undecided.

use crate::perfectref::{Atom, Cq, Term};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Containment {
    Contained,
    NotContained,
    Unknown,
}

const HOM_BUDGET: usize = 200_000;
const MAX_DEPTH: usize = 128;

/// Compare only against still-live alternatives. In particular, two equivalent
/// disjuncts cannot delete each other, even when the equivalence is data-dependent.
pub(crate) fn minimise_ucq(mut ucq: Vec<Cq>) -> Vec<Cq> {
    let mut budget = HOM_BUDGET;
    for i in (0..ucq.len()).rev() {
        if budget == 0 {
            break;
        }
        if redundant(&ucq, i, &ucq[i], &mut budget) {
            ucq.remove(i);
        }
    }
    ucq
}

pub(crate) fn redundant(ucq: &[Cq], i: usize, inner: &Cq, budget: &mut usize) -> bool {
    for (j, outer) in ucq.iter().enumerate() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        if i != j && contains_with_budget(outer, inner, budget) == Containment::Contained {
            return true;
        }
    }
    false
}

fn contains_with_budget(outer: &Cq, inner: &Cq, budget: &mut usize) -> Containment {
    if outer.atoms.len() > MAX_DEPTH || outer.answer.len() > MAX_DEPTH {
        return Containment::Unknown;
    }
    let mut subst = Vec::new();
    if outer.answer.len() != inner.answer.len()
        || !outer
            .answer
            .iter()
            .zip(&inner.answer)
            .all(|((x, s), (y, t))| x == y && bind(s, t, &mut subst))
    {
        return Containment::NotContained;
    }
    let result = search_hom(&outer.atoms, &inner.atoms, &mut subst, budget);
    // A body match alone does not imply a displaced subject's type guard.
    // If this mapping cannot prove it, keep the CQ.
    if result == Containment::Contained
        && outer.guards().any(|s| {
            !subst
                .iter()
                .any(|(v, t)| *v == s && inner.requires_resource(t))
        })
    {
        return Containment::Unknown;
    }
    result
}

type Subst<'a> = Vec<(&'a Term, &'a Term)>;

fn search_hom<'a>(
    source: &'a [Atom],
    target: &'a [Atom],
    subst: &mut Subst<'a>,
    budget: &mut usize,
) -> Containment {
    let Some((src, rest)) = source.split_first() else {
        return Containment::Contained;
    };
    for tgt in target {
        if *budget == 0 {
            return Containment::Unknown;
        }
        *budget -= 1;
        let saved = subst.len();
        let matched = match (src, tgt) {
            (Atom::Class { class: c, arg: x }, Atom::Class { class: d, arg: y }) => {
                c == d && bind(x, y, subst)
            }
            (
                Atom::Role { role: p, s, o },
                Atom::Role {
                    role: q,
                    s: u,
                    o: v,
                },
            ) => p == q && bind(s, u, subst) && bind(o, v, subst),
            _ => false,
        };
        if matched {
            let result = search_hom(rest, target, subst, budget);
            if result != Containment::NotContained {
                return result;
            }
        }
        subst.truncate(saved);
    }
    Containment::NotContained
}

fn bind<'a>(s: &'a Term, t: &'a Term, subst: &mut Subst<'a>) -> bool {
    if matches!(s, Term::Const(_) | Term::Lit(..)) {
        return s == t;
    }
    // A repeated blank-node id is the same variable at every occurrence.
    if let Some((_, bound)) = subst.iter().find(|(var, _)| *var == s) {
        return *bound == t;
    }
    subst.push((s, t));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dllite::Role;

    fn contains(outer: &Cq, inner: &Cq) -> Containment {
        let mut budget = HOM_BUDGET;
        contains_with_budget(outer, inner, &mut budget)
    }

    fn class(c: &str, v: &str) -> Atom {
        Atom::Class {
            class: c.to_string(),
            arg: Term::Var(v.to_string()),
        }
    }
    fn class_const(c: &str, k: &str) -> Atom {
        Atom::Class {
            class: c.to_string(),
            arg: Term::Const(k.to_string()),
        }
    }
    fn role(r: &str, s: Term, o: Term) -> Atom {
        Atom::Role {
            role: Role::named(r),
            s,
            o,
        }
    }
    fn cq(atoms: Vec<Atom>, answer: &[&str]) -> Cq {
        Cq::new(atoms, answer.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn identical_cqs_are_mutually_contained() {
        let a = cq(vec![class("A", "x")], &["x"]);
        let b = cq(vec![class("A", "x")], &["x"]);
        assert_eq!(contains(&a, &b), Containment::Contained);
        assert_eq!(contains(&b, &a), Containment::Contained);
    }

    #[test]
    fn more_specific_is_contained_in_more_general() {
        // q1 = A(?x) ∧ B(?x) is contained in q2 = A(?x): every answer of q1 is an answer of q2,
        // because the hom q2 → q1 maps A(?x) onto the A(?x) atom of q1 (fixing ?x).
        let q1 = cq(vec![class("A", "x"), class("B", "x")], &["x"]);
        let q2 = cq(vec![class("A", "x")], &["x"]);
        assert_eq!(contains(&q2, &q1), Containment::Contained, "q1 ⊆ q2");
        // The reverse does NOT hold (q2 has answers q1 lacks): no hom q1 → q2 (B(?x) unmatched).
        assert_eq!(contains(&q1, &q2), Containment::NotContained);
    }

    #[test]
    fn distinct_classes_not_contained() {
        let q1 = cq(vec![class("A", "x")], &["x"]);
        let q2 = cq(vec![class("B", "x")], &["x"]);
        assert_eq!(contains(&q2, &q1), Containment::NotContained);
    }

    #[test]
    fn original_column_names_must_match() {
        let q1 = cq(vec![class("A", "y")], &["y"]);
        let q2 = cq(vec![class("A", "x")], &["x"]);
        assert_eq!(contains(&q2, &q1), Containment::NotContained);
    }

    #[test]
    fn head_equalities_and_constants_constrain_the_body_mapping() {
        let product = cq(vec![class("A", "x"), class("A", "y")], &["x", "y"]);
        let mut diagonal = cq(vec![class("A", "x")], &["x", "y"]);
        diagonal.answer[1].1 = Term::Var("x".into());
        let mut fixed = cq(vec![class_const("A", "a")], &["x", "y"]);
        for (_, term) in &mut fixed.answer {
            *term = Term::Const("a".into());
        }
        for (outer, inner) in [(&product, &diagonal), (&diagonal, &fixed)] {
            assert_eq!(contains(outer, inner), Containment::Contained);
            assert_eq!(contains(inner, outer), Containment::NotContained);
            assert_eq!(
                contains_with_budget(outer, inner, &mut 0),
                Containment::Unknown
            );
        }
    }

    #[test]
    fn const_folds_into_existential_role_one_way() {
        // q1 = R(?x, :c) ; q2 = R(?x, ?w) with ?w NON-distinguished. q1 ⊆ q2: the hom q2 → q1
        // maps ?w ↦ :c (a non-distinguished source var maps to a constant). So R(?x,:c) ⊆ ∃w R(?x,w).
        let q1 = cq(
            vec![role("R", Term::Var("x".into()), Term::Const("c".into()))],
            &["x"],
        );
        let q2 = cq(
            vec![role("R", Term::Var("x".into()), Term::Var("w".into()))],
            &["x"],
        );
        assert_eq!(contains(&q2, &q1), Containment::Contained);
        // Reverse fails: ∃w R(?x,w) ⊄ R(?x,:c) (source const :c cannot map to a variable).
        assert_eq!(contains(&q1, &q2), Containment::NotContained);
    }

    #[test]
    fn minimise_drops_the_contained_disjunct() {
        // UCQ { A(?x), A(?x)∧B(?x) }: the second is contained in the first ⇒ minimise to { A(?x) }.
        let general = cq(vec![class("A", "x")], &["x"]);
        let specific = cq(vec![class("A", "x"), class("B", "x")], &["x"]);
        let out = minimise_ucq(vec![general.clone(), specific]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0], general);
    }

    #[test]
    fn minimise_keeps_incomparable_disjuncts() {
        let a = cq(vec![class("A", "x")], &["x"]);
        let b = cq(vec![class("B", "x")], &["x"]);
        let out = minimise_ucq(vec![a, b]);
        assert_eq!(out.len(), 2, "incomparable disjuncts must both survive");
    }

    #[test]
    fn minimise_dedups_structural_duplicates() {
        let a = cq(vec![class("A", "x")], &["x"]);
        let out = minimise_ucq(vec![a.clone(), a.clone(), a]);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn minimise_keeps_one_of_mutually_equivalent_pair() {
        // Two structurally-distinct but logically-equivalent CQs (a redundant self-join):
        //   q1 = R(?x,?y)             q2 = R(?x,?y) ∧ R(?x,?z)
        // q2 ⊆ q1 (hom q1→q2: identity) and q1 ⊆ q2 (hom q2→q1: ?z↦?y). They are EQUIVALENT.
        // Minimisation must keep EXACTLY ONE (never drop both → that would lose all answers).
        let q1 = cq(
            vec![role("R", Term::Var("x".into()), Term::Var("y".into()))],
            &["x", "y"],
        );
        let q2 = cq(
            vec![
                role("R", Term::Var("x".into()), Term::Var("y".into())),
                role("R", Term::Var("x".into()), Term::Var("z".into())),
            ],
            &["x", "y"],
        );
        let out = minimise_ucq(vec![q1, q2]);
        assert_eq!(
            out.len(),
            1,
            "exactly one of an equivalent pair survives (never zero)"
        );
    }

    #[test]
    fn const_clash_not_contained() {
        let q1 = cq(vec![class_const("A", "c1")], &[]);
        let q2 = cq(vec![class_const("A", "c2")], &[]);
        assert_eq!(contains(&q2, &q1), Containment::NotContained);
    }
}
