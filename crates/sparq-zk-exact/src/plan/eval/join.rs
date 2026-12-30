//! Joins and the existence of solutions, by comparing one key for each pair of
//! rows where the plan fixes that the join variables are bound.
use super::*;
use crate::plan::Scope;

/// Whether some bit is set: their sum is not zero. No plan has enough rows
/// for the sum to wrap around the field.
pub(super) fn some(bits: impl IntoIterator<Item = Bit>) -> Result<Bit> {
    let bits: Vec<Bit> = bits.into_iter().filter(|b| *b != Bit::FALSE).collect();
    if bits.len() < 3 || bits.contains(&Bit::TRUE) {
        return Ok(bits.iter().fold(Bit::FALSE, |any, b| any | b));
    }
    let sum = bits.into_iter().fold(constant(0), |n, b| n + Wire::from(b));
    sum.is_neq(&constant(0))
}
/// Whether some pair of rows joins.
fn paired(db: &Database, left: &[Row], right: &[Row]) -> Result<Bit> {
    let pairs = Pairs::new(db, left, right)?;
    let mut product = constant(1);
    let mut live = vec![];
    for (i, l) in left.iter().enumerate() {
        for (j, r) in right.iter().enumerate() {
            match &pairs {
                Some(p) if p.exact => product *= p.distance(i, j, l, r)?,
                Some(p) => live.push(p.merge(i, j, l, r)?.live),
                None => live.push(l.merge(r)?.live),
            }
        }
    }
    if live.is_empty() {
        product.is_eq(&constant(0))
    } else {
        some(live)
    }
}
impl Database {
    pub(in crate::plan) fn any(&self, rows: &[Row]) -> Result<Bit> {
        let live = rows.iter().map(|r| r.live.clone());
        if self.registry {
            some(live)
        } else {
            Ok(live.fold(Bit::FALSE, |any, b| any | b))
        }
    }
    /// Whether the plan has a solution, without building every pair of a join.
    pub(super) fn exists(&self, n: &Node, outer: &Row, graph: Option<usize>) -> Result<Bit> {
        match &n.op {
            _ if !self.registry => self.any(&self.eval(n, outer, graph)?),
            Op::Project(child) if outer.cells.is_empty() => self.exists(child, outer, graph),
            Op::Distinct(None, child) => self.exists(child, outer, graph),
            Op::Hide(_, excluded, child) if excluded.is_empty() => self.exists(child, outer, graph),
            Op::Binary(Binary::Join, a, b) => {
                let left = self.eval(a, outer, graph)?;
                let right = self.eval(b, outer, graph)?;
                paired(self, &left, &right)
            }
            _ => self.any(&self.eval(n, outer, graph)?),
        }
    }
    /// Every operator over pairs but the union.
    pub(super) fn join(
        &self,
        op: &Binary,
        left: Vec<Row>,
        right: &[Row],
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<Vec<Row>> {
        let mut out = vec![];
        let pairs = Pairs::new(self, &left, right)?;
        for (i, mut l) in left.into_iter().enumerate() {
            if let (Some(pairs), Binary::Semi | Binary::Minus) = (&pairs, op) {
                // The key is bound in every live pair, so all of them
                // overlap unless a substituted binding supplies it.
                let free = !outer.cells.contains_key(&pairs.key);
                if pairs.exact && (free || matches!(op, Binary::Semi)) {
                    let found = pairs.found(i, &l, right)?;
                    l.live = match op {
                        // A dead row has no pair.
                        Binary::Semi => found,
                        _ => l.live & !found,
                    };
                    out.push(l);
                    continue;
                }
            }
            // The classic order of the constraints is part of its keys.
            let mut hits = vec![];
            let mut any = Bit::FALSE;
            let mut note = |live: Bit| match self.registry {
                true => hits.push(live),
                false => any |= live,
            };
            for (j, r) in right.iter().enumerate() {
                let mut merged = match &pairs {
                    Some(pairs) => pairs.merge(i, j, &l, r)?,
                    None => l.merge(r)?,
                };
                if matches!(op, Binary::Semi) {
                    note(merged.live);
                    continue;
                }
                if matches!(op, Binary::Minus) {
                    note(merged.live & l.overlap(r, outer)?);
                    continue;
                }
                if let Binary::Optional(Some(t)) = op {
                    merged.live &= self.test(t, &merged.merge(outer)?, graph)?.yes();
                }
                note(merged.live.clone());
                out.push(merged);
            }
            if !matches!(op, Binary::Join) {
                let found = if self.registry { some(hits)? } else { any };
                l.live &= if matches!(op, Binary::Semi) {
                    found
                } else {
                    !found
                };
                out.push(l);
            }
        }
        Ok(out)
    }
}

/// Beyond the numbers of the dead rows in a group.
const DEAD: u64 = 1 << 20;

/// The pairs of a join on a variable that is bound in every live row of both
/// sides. A live row takes its identity as the key, a dead row a key that no
/// cell has (see [`Database::dead`]), another one on each side. So equal keys
/// mean that both rows are live and agree on the variable.
struct Pairs {
    key: Var,
    keys: [Vec<Wire>; 2],
    /// Another variable that is bound in every live row of both sides.
    second: Option<Var>,
    /// The key and the second variable are all that the sides share.
    exact: bool,
}
impl Pairs {
    fn new(db: &Database, left: &[Row], right: &[Row]) -> Result<Option<Self>> {
        let (Some(a), Some(b)) = (left.first(), right.first()) else {
            return Ok(None);
        };
        let rows = || left.iter().chain(right);
        let mut shared = a.cells.keys().copied().filter(|v| {
            b.cells.contains_key(v) && rows().all(|r| r.cells.get(v).is_some_and(|x| x.sure))
        });
        let Some(key) = shared.next() else {
            return Ok(None);
        };
        let second = shared.next();
        let named = |rows: &[Row]| rows.iter().flat_map(|r| r.cells.keys()).copied().collect();
        let (names, others): (Scope, Scope) = (named(left), named(right));
        let exact = (&names & &others)
            .iter()
            .all(|v| *v == key || Some(*v) == second);
        let tag = |rows: &[Row], dead: u64| {
            let dead = db.dead(dead);
            rows.iter()
                .map(|r| r.live.select(&r.cells[&key].id, &dead))
                .collect::<Result<Vec<_>>>()
        };
        Ok(Some(Self {
            key,
            keys: [tag(left, DEAD)?, tag(right, DEAD + 1)?],
            second,
            exact,
        }))
    }
    /// Zero just when the rows are live and agree on the key and the second
    /// variable. Five is not a square in the field, so `x² = 5y²` leaves only
    /// `x = y = 0`.
    fn distance(&self, i: usize, j: usize, l: &Row, r: &Row) -> Result<Wire> {
        let key = &self.keys[0][i] - &self.keys[1][j];
        let Some(v) = self.second else {
            return Ok(key);
        };
        let other = &l.cells[&v].id - &r.cells[&v].id;
        Ok(key.square()? - other.square()? * Fr::from(5))
    }
    fn merge(&self, i: usize, j: usize, l: &Row, r: &Row) -> Result<Row> {
        let mut out = l.clone();
        out.live = self.distance(i, j, l, r)?.is_eq(&constant(0))?;
        for (&v, x) in &r.cells {
            if v != self.key && Some(v) != self.second {
                out.bind(v, x.clone())?;
            }
        }
        Ok(out)
    }
    /// Whether left row `i` agrees with a live right row, for exact pairs.
    fn found(&self, i: usize, l: &Row, right: &[Row]) -> Result<Bit> {
        let mut product = constant(1);
        for (j, r) in right.iter().enumerate() {
            product *= self.distance(i, j, l, r)?;
        }
        product.is_eq(&constant(0))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ark_relations::gr1cs::{ConstraintSystem, Matrix};

    pub(in crate::plan::eval) fn constraint_rows(cs: &Cs) -> (Vec<Matrix<Fr>>, Vec<Fr>, usize) {
        cs.finalize();
        let system = cs.borrow().unwrap();
        let rows = system.to_matrices().unwrap().remove("R1CS").unwrap();
        let mut z = system.instance_assignment().unwrap().to_vec();
        let public = z.len();
        z.extend(system.witness_assignment().unwrap());
        (rows, z, public)
    }
    pub(in crate::plan::eval) fn holds(rows: &[Matrix<Fr>], z: &[Fr]) -> bool {
        let dot = |row: &[(Fr, usize)]| row.iter().map(|(c, i)| *c * z[*i]).sum::<Fr>();
        (0..rows[0].len()).all(|i| dot(&rows[0][i]) * dot(&rows[1][i]) == dot(&rows[2][i]))
    }

    type Raw = (bool, [u64; 2]);

    // The live bits of every operator over rows with one or two shared
    // variables, either known to be bound or not. The last one is EXISTS.
    fn run(cs: &Cs, left: &[Raw], right: &[Raw], width: usize, sure: bool) -> Vec<Vec<Bit>> {
        let table = |rows: &[Raw], own: Var| -> Vec<Row> {
            rows.iter()
                .map(|(live, ids)| {
                    let mut row = Row::unit();
                    row.live = if cs.is_none() {
                        Bit::constant(*live)
                    } else {
                        Bit::new_witness(cs.clone(), || Ok(live)).unwrap()
                    };
                    for v in (0..width).chain([own]) {
                        let mut cell = Cell::empty();
                        cell.id = alloc(cs, ids.get(v).copied().unwrap_or(9).into()).unwrap();
                        cell.sure = sure;
                        row.cells.insert(v, cell);
                    }
                    row
                })
                .collect()
        };
        let (left, right) = (table(left, 7), table(right, 8));
        let db = Database {
            registry: true,
            ..Default::default()
        };
        let outer = Row::unit();
        let ops = [
            Binary::Join,
            Binary::Semi,
            Binary::Minus,
            Binary::Optional(None),
        ];
        let mut out: Vec<Vec<Bit>> = ops
            .iter()
            .map(|op| {
                let rows = db.join(op, left.clone(), &right, &outer, None).unwrap();
                rows.into_iter().map(|r| r.live).collect()
            })
            .collect();
        out.push(vec![paired(&db, &left, &right).unwrap()]);
        out
    }

    #[test]
    fn keyed_pairs_agree_with_the_definition() {
        let ids = [[1, 1], [1, 2], [2, 1], [2, 2]];
        let row = |code: usize| (code & 4 != 0, ids[code & 3]);
        for code in 0..8usize.pow(3) {
            let left = [row(code & 7), row(code >> 3 & 7)];
            let right = [row(code >> 6 & 7), row(5), row(3)];
            for (width, sure) in [(1, true), (2, true), (1, false), (2, false)] {
                let equal = |l: &Raw, r: &Raw| l.0 && r.0 && l.1[..width] == r.1[..width];
                let found = |l: &Raw| right.iter().any(|r| equal(l, r));
                let pairs = |l: &Raw| right.map(|r| equal(l, &r)).to_vec();
                let expected = [
                    left.iter().flat_map(pairs).collect(),
                    left.iter().map(found).collect(),
                    left.iter().map(|l| l.0 && !found(l)).collect(),
                    left.iter()
                        .flat_map(|l| [pairs(l), vec![l.0 && !found(l)]].concat())
                        .collect(),
                    vec![left.iter().any(found)],
                ];
                let cs = ConstraintSystem::<Fr>::new_ref();
                for cs in [&Cs::None, &cs] {
                    let lives = run(cs, &left, &right, width, sure);
                    let lives = lives.iter().map(|bits| {
                        let values = bits.iter().map(|b| b.value().unwrap());
                        values.collect::<Vec<_>>()
                    });
                    assert!(lives.eq(expected.iter().cloned()), "{left:?} {right:?}");
                }
                assert!(cs.is_satisfied().unwrap());
            }
        }
    }

    // Change one private value at a time. What still satisfies the rows is the
    // inverse in a zero test of zero, never a live bit.
    #[test]
    fn a_changed_live_bit_is_refused() {
        let left = [(true, [1, 2]), (true, [3, 2]), (false, [1, 1])];
        let right = [(true, [1, 2]), (true, [2, 2]), (false, [3, 2])];
        for width in [1, 2] {
            let cs = ConstraintSystem::<Fr>::new_ref();
            let lives = run(&cs, &left, &right, width, true);
            // Give each result a public name.
            for bit in lives.iter().flatten() {
                let value = bit.value().unwrap();
                let named = Bit::new_input(cs.clone(), || Ok(value)).unwrap();
                named.enforce_equal(bit).unwrap();
            }
            let (rows, z, public) = constraint_rows(&cs);
            assert!(holds(&rows, &z));
            for i in 1..public {
                let mut wrong = z.clone();
                wrong[i] = Fr::from(1) - wrong[i];
                assert!(!holds(&rows, &wrong), "{width} {i}");
            }
            // The first values are the rows themselves: a live bit and its
            // cells. Any other single change is refused or an idle inverse.
            let idle = (public..z.len()).filter(|&i| {
                let mut wrong = z.clone();
                wrong[i] += Fr::from(1);
                holds(&rows, &wrong)
            });
            for i in idle {
                let used = rows[2].iter().flatten().any(|(_, k)| *k == i);
                assert!(!used, "{width} {i} is a result");
            }
        }
    }
}
