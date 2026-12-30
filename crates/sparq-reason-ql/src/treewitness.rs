//! Fold a single existential edge into its generator, in either direction.
//! The PerfectRef worklist composes these folds with reductions and other
//! inclusions. It also cuts off cycles such as ∃R ⊑ ∃S ⊑ ∃R.

use crate::dllite::TBox;
use crate::perfectref::{basic_atom, underscore_eligible, Atom, Cq, Worklist};
use crate::CqError;

pub(crate) fn foldings(
    cq: &Cq,
    tbox: &TBox,
    fresh: u32,
    out: &mut Worklist,
) -> Result<(), CqError> {
    for (generator, generated) in &tbox.exists_super {
        for (i, atom) in cq.atoms.iter().enumerate() {
            let Atom::Role { role, s, o } = atom else {
                continue;
            };
            if role.iri != generated.iri {
                continue;
            }
            let (root, filler) = if role.inverse == generated.inverse {
                (s, o)
            } else {
                (o, s)
            };
            // Folding a shared or projected filler would lose a required binding.
            if underscore_eligible(cq, filler) {
                out.add(cq.replacing(i, basic_atom(generator, root.clone(), fresh)))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dllite::{Basic, Role};
    use crate::perfectref::{saturate, seed_fresh, Term};
    use rustc_hash::FxHashSet;

    // Isolate folding from the other rules to check its applicability directly.
    fn tree_witness_ucq(cq: Cq, tbox: &TBox) -> Vec<Cq> {
        saturate([cq], crate::MAX_REWRITING_CQS, |q, out| {
            foldings(q, tbox, seed_fresh(&q.atoms), out)
        })
        .unwrap()
    }

    fn role(r: &str, s: Term, o: Term) -> Atom {
        Atom::Role {
            role: Role::named(r),
            s,
            o,
        }
    }
    fn class(c: &str, v: &str) -> Atom {
        Atom::Class {
            class: c.to_string(),
            arg: Term::Var(v.to_string()),
        }
    }
    fn cq(atoms: Vec<Atom>, answer: &[&str]) -> Cq {
        Cq::new(atoms, answer.iter().map(|s| s.to_string()).collect())
    }

    fn tbox_employee_worksfor() -> TBox {
        // Employee ⊑ ∃worksFor.
        let mut t = TBox::default();
        t.exists_super
            .push((Basic::Class("Employee".into()), Role::named("worksFor")));
        t
    }

    #[test]
    fn folds_existential_role_to_generator() {
        // q = worksFor(?x, ?y) with ?y existential ⇒ tree witness folds to Employee(?x).
        let t = tbox_employee_worksfor();
        let q = cq(
            vec![role("worksFor", Term::Var("x".into()), Term::Var("y".into()))],
            &["x"],
        );
        let ucq = tree_witness_ucq(q.clone(), &t);
        // Input plus the Employee(?x) folding.
        assert!(
            ucq.iter()
                .any(|c| c.atoms == vec![class("Employee", "x")]),
            "expected an Employee(?x) folding; got {ucq:?}"
        );
    }

    #[test]
    fn does_not_fold_on_bound_filler() {
        // ?y projected ⇒ NOT existential ⇒ no fold (would drop the ?y join — unsound).
        let t = tbox_employee_worksfor();
        let q = cq(
            vec![role("worksFor", Term::Var("x".into()), Term::Var("y".into()))],
            &["x", "y"],
        );
        let ucq = tree_witness_ucq(q.clone(), &t);
        assert_eq!(ucq.len(), 1, "no fold when the filler is a bound answer var");
        assert_eq!(ucq[0], q);
    }

    #[test]
    fn does_not_fold_on_shared_filler() {
        // ?y shared between two atoms ⇒ NOT existential ⇒ no fold.
        let t = tbox_employee_worksfor();
        let q = cq(
            vec![
                role("worksFor", Term::Var("x".into()), Term::Var("y".into())),
                role("worksFor", Term::Var("z".into()), Term::Var("y".into())),
            ],
            &["x"],
        );
        let ucq = tree_witness_ucq(q.clone(), &t);
        // ?y is shared so neither worksFor atom is a tree witness on its own.
        assert_eq!(ucq, vec![q], "a shared filler must not fold directly");
    }

    #[test]
    fn exists_generator_emits_unique_fresh_filler() {
        // `∃knows ⊑ ∃worksFor`: the generator is itself an existential `∃knows`, so folding a
        // worksFor(?x,_) witness emits knows(?x, _fresh). The fresh filler must be UNIQUE (not
        // collide with the existing `_`), else a spurious join could lose answers.
        let mut t = TBox::default();
        t.exists_super.push((
            Basic::Exists(Role::named("knows")),
            Role::named("worksFor"),
        ));
        let q = cq(
            vec![role("worksFor", Term::Var("x".into()), Term::Unbound(0))],
            &["x"],
        );
        let ucq = tree_witness_ucq(q, &t);
        // A folded disjunct with a knows(?x, _) atom must appear, and its filler id must differ
        // from any other `_` in that disjunct.
        let folded = ucq.iter().find(|c| {
            c.atoms
                .iter()
                .any(|a| matches!(a, Atom::Role { role, .. } if role.iri == "knows"))
        });
        assert!(folded.is_some(), "expected a knows(?x,_) folding; got {ucq:?}");
        let c = folded.unwrap();
        let mut ids: Vec<u32> = c
            .atoms
            .iter()
            .flat_map(|a| match a {
                Atom::Role { s, o, .. } => vec![s.clone(), o.clone()],
                Atom::Class { arg, .. } => vec![arg.clone()],
            })
            .filter_map(|t| match t {
                Term::Unbound(id) => Some(id),
                _ => None,
            })
            .collect();
        let len = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), len, "every `_` filler id in the folded disjunct must be unique");
    }

    #[test]
    fn termination_on_chain() {
        // Two independent existential roles ⇒ folding terminates (bounded).
        let mut t = TBox::default();
        t.exists_super
            .push((Basic::Class("Employee".into()), Role::named("worksFor")));
        t.exists_super
            .push((Basic::Class("Person".into()), Role::named("hasName")));
        let q = cq(
            vec![
                role("worksFor", Term::Var("x".into()), Term::Var("y".into())),
                role("hasName", Term::Var("x".into()), Term::Var("n".into())),
            ],
            &["x"],
        );
        let ucq = tree_witness_ucq(q, &t);
        // Should terminate and include the fully-folded Employee(?x) ∧ Person(?x) disjunct.
        assert!(
            ucq.iter().any(|c| {
                let names: FxHashSet<&str> = c
                    .atoms
                    .iter()
                    .filter_map(|a| match a {
                        Atom::Class { class, .. } => Some(class.as_str()),
                        _ => None,
                    })
                    .collect();
                names.contains("Employee") && names.contains("Person")
            }),
            "expected a fully-folded disjunct; got {ucq:?}"
        );
    }
}
