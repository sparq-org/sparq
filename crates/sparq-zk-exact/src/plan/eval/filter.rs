//! FILTER over rows that share their cells, such as the pairs of a join.
use super::*;
use ark_r1cs_std::fields::fp::FpVar;
use ark_relations::gr1cs::Variable;
use std::collections::HashMap;

/// What fixes the value of a wire: its variable, or its constant. The choice
/// of variables is the same for every witness.
fn origin(wire: &Wire) -> (Option<Variable>, Option<Fr>) {
    match wire {
        FpVar::Constant(c) => (None, Some(*c)),
        FpVar::Var(v) => (Some(v.variable), None),
    }
}
impl Database {
    /// Rows whose cells are the same wires for all variables of the test get
    /// the same result, so test one of them for all, as live as the group. A
    /// live row is in a live group. Its cells then meet the same constraints
    /// as in a test of its own, and a group without a live row meets none.
    pub(super) fn filter(
        &self,
        rows: &mut [Row],
        t: &Test,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<()> {
        let mut groups: Vec<Vec<usize>> = vec![];
        let variables = if self.registry { t.variables() } else { None };
        if let Some(variables) = &variables {
            let mut known = HashMap::new();
            for (i, row) in rows.iter().enumerate() {
                let key: Vec<_> = variables
                    .iter()
                    .filter_map(|v| Some((v, row.cells.get(v)?)))
                    .map(|(v, x)| (*v, x.sure, [&x.id, &x.kind, &x.value].map(origin)))
                    .collect();
                let group = *known.entry(key).or_insert(groups.len());
                if group == groups.len() {
                    groups.push(vec![]);
                }
                groups[group].push(i);
            }
        } else {
            groups = (0..rows.len()).map(|i| vec![i]).collect();
        }
        for group in groups {
            let mut row = rows[group[0]].clone();
            if let Some(variables) = &variables {
                // The other cells differ within the group.
                row.cells.retain(|v, _| variables.contains(v));
            }
            row.live = join::some(group.iter().map(|&i| rows[i].live.clone()))?;
            let yes = self.test(t, &row.merge(outer)?, graph)?.yes();
            for i in group {
                rows[i].live &= &yes;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{super::Expr, join::tests::*},
        *,
    };
    use ark_relations::gr1cs::ConstraintSystem;

    // Rows in pairs that share the cells of the test, but not another one.
    fn rows(cs: &Cs, lives: [bool; 4], ids: [u64; 2]) -> Vec<Row> {
        let shared = ids.map(|id| {
            let mut cell = Cell::iri(alloc(cs, id.into()).unwrap());
            cell.value = alloc(cs, Fr::from(id + 1)).unwrap();
            cell
        });
        let fixed = Cell::iri(alloc(cs, Fr::from(5)).unwrap());
        lives
            .iter()
            .enumerate()
            .map(|(i, live)| {
                let mut row = Row::unit();
                row.live = if cs.is_none() {
                    Bit::constant(*live)
                } else {
                    Bit::new_witness(cs.clone(), || Ok(live)).unwrap()
                };
                row.cells.insert(0, shared[i % 2].clone());
                row.cells.insert(1, fixed.clone());
                let own = alloc(cs, Fr::from(i as u64 + 9)).unwrap();
                row.cells.insert(2, Cell::iri(own));
                row
            })
            .collect()
    }
    fn tests() -> [Test; 3] {
        let var = |v| Expr::Term(Atom::Var(v));
        let same = || Test::Compare(Comparison::Eq, var(0), var(1), Default::default());
        [
            same(),
            Test::Not(Box::new(same())),
            Test::And(Box::new(Test::Bound(0)), Box::new(same())),
        ]
    }

    #[test]
    fn a_shared_test_is_the_test_of_each_row() {
        let db = Database {
            registry: true,
            ..Default::default()
        };
        // The outer row may bind a variable of the test.
        let mut bound = Row::unit();
        bound.cells.insert(0, Cell::iri(constant(5)));
        for code in 0..64u32 {
            let lives = [0, 1, 2, 3].map(|i| code >> i & 1 == 1);
            let ids = [4, 5].map(|i| 5 + u64::from(code >> i & 1));
            for t in tests() {
                for outer in [&Row::unit(), &bound] {
                    let cs = ConstraintSystem::<Fr>::new_ref();
                    for cs in [&Cs::None, &cs] {
                        let mut found = rows(cs, lives, ids);
                        let mut expected = vec![];
                        for row in &found {
                            let row = row.merge(outer).unwrap();
                            let yes = db.test(&t, &row, None).unwrap().yes();
                            expected.push(row.live.value().unwrap() && yes.value().unwrap());
                        }
                        db.filter(&mut found, &t, outer, None).unwrap();
                        for (row, expected) in found.iter().zip(expected) {
                            let live = row.merge(outer).unwrap().live;
                            assert_eq!(live.value().unwrap(), expected, "{code}");
                        }
                    }
                    assert!(cs.is_satisfied().unwrap());
                }
                // Another variable of the outer row tells the rows of a group
                // apart. It is no part of the test, so it changes nothing.
                let mut other = Row::unit();
                other.cells.insert(2, Cell::iri(constant(9)));
                let mut found = rows(&Cs::None, lives, ids);
                let mut plain = found.clone();
                db.filter(&mut found, &t, &other, None).unwrap();
                db.filter(&mut plain, &t, &Row::unit(), None).unwrap();
                for (a, b) in found.iter().zip(&plain) {
                    assert_eq!(a.live.value().unwrap(), b.live.value().unwrap());
                }
            }
        }
    }

    #[test]
    fn a_changed_result_is_refused() {
        for t in tests() {
            for ids in [[5, 6], [6, 5]] {
                let cs = ConstraintSystem::<Fr>::new_ref();
                let mut found = rows(&cs, [true, true, false, true], ids);
                let private = cs.num_witness_variables();
                let db = Database {
                    registry: true,
                    ..Default::default()
                };
                db.filter(&mut found, &t, &Row::unit(), None).unwrap();
                for row in &found {
                    let value = row.live.value().unwrap();
                    let named = Bit::new_input(cs.clone(), || Ok(value)).unwrap();
                    named.enforce_equal(&row.live).unwrap();
                }
                let (rows, z, public) = constraint_rows(&cs);
                assert!(holds(&rows, &z));
                for i in 1..public {
                    let mut wrong = z.clone();
                    wrong[i] = Fr::from(1) - wrong[i];
                    assert!(!holds(&rows, &wrong), "{i}");
                }
                // Another single value that passes is the idle inverse in a
                // zero test of zero, never the result of a row.
                for i in public + private..z.len() {
                    let mut wrong = z.clone();
                    wrong[i] += Fr::from(1);
                    if holds(&rows, &wrong) {
                        let used = rows[2].iter().flatten().any(|(_, k)| *k == i);
                        assert!(!used, "{i} is a result");
                    }
                }
            }
        }
    }
}
