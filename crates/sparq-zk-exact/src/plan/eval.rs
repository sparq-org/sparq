//! Run the same program with constant field elements for the holder and with
//! allocated wires for synthesis. Only shape data controls loop bounds.
use super::{Aggregate, Atom, Binary, Comparison, Node, Op, Program, Test, Var, F};
use crate::{
    admission::{ISSUERS, VERIFIED},
    r1cs::*,
    relation::Slot,
};
use ark_bn254::Fr;
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result;
use oxrdf::NamedNode;
use sparq_merkle_suite::columns::table::*;
use std::collections::BTreeMap;

pub(super) fn alloc(cs: &Cs, v: Fr) -> Result<Wire> {
    if cs.is_none() {
        Ok(Wire::Constant(v))
    } else {
        Wire::new_witness(cs.clone(), || Ok(v))
    }
}
#[derive(Clone)]
pub(super) struct Cell {
    pub id: Wire,
    pub kind: Wire,
    pub value: Wire,
}
impl Cell {
    fn empty() -> Self {
        Self {
            id: constant(0),
            kind: constant(0),
            value: constant(0),
        }
    }
    fn iri(id: Wire) -> Self {
        Self {
            id,
            kind: constant(IRI),
            value: constant(0),
        }
    }
    fn graph(i: usize) -> Self {
        Self {
            id: constant(i as u64 + 1),
            kind: constant(BLANK),
            value: constant(0),
        }
    }
    fn bound(&self) -> Result<Bit> {
        self.id.is_neq(&constant(0))
    }
    fn is(&self, kind: u64) -> Result<Bit> {
        self.kind.is_eq(&constant(kind))
    }
    fn numeric(&self) -> Result<Bit> {
        Ok(self.is(INT)? | self.is(DEC)? | self.is(DEC_ZERO)?)
    }
    fn short_language(&self) -> Result<Bit> {
        // All other families (including unbound) have consecutive codes.
        (0..LANG_BASE)
            .fold(constant(1), |p, i| p * (&self.kind - constant(i)))
            .is_neq(&constant(0))
    }
    fn choose(bit: &Bit, a: &Self, b: &Self) -> Result<Self> {
        Ok(Self {
            id: bit.select(&a.id, &b.id)?,
            kind: bit.select(&a.kind, &b.kind)?,
            value: bit.select(&a.value, &b.value)?,
        })
    }
    fn number(v: Wire, decimal: Bit, zero_scale: Bit) -> Result<Self> {
        // A bounded integral multiple of the fixed unit, including the
        // rounded quotient for AVG.
        let _ = (&v + Fr::from(1u128 << 95)).to_bits_le_with_top_bits_zero(96)?;
        Ok(Self {
            id: &v
                + Fr::from(OFFSET)
                + Wire::from(decimal.clone()) * Fr::from(2 * OFFSET)
                + Wire::from(zero_scale.clone()) * Fr::from(4 * OFFSET),
            kind: zero_scale.select(
                &constant(DEC_ZERO),
                &decimal.select(&constant(DEC), &constant(INT))?,
            )?,
            value: v,
        })
    }
    fn comparable(&self, b: &Self) -> Result<Bit> {
        Ok((self.numeric()? & b.numeric()?)
            | (self.kind.is_eq(&b.kind)?
                & (self.is(DATE)? | self.is(BOOL)? | self.is(STRING)? | self.short_language()?)))
    }
    fn lt(&self, b: &Self) -> Result<Bit> {
        // Issued comparison keys have magnitude below 2^97.
        let (bits, _) =
            (&self.value - &b.value + Fr::from(1u128 << 99)).to_bits_le_with_top_bits_zero(100)?;
        Ok(!&bits[99])
    }
    fn compare(&self, cmp: &Comparison, b: &Self, live: &Bit) -> Result<Truth> {
        let both = self.bound()? & b.bound()?;
        let same = self.id.is_eq(&b.id)?;
        if matches!(cmp, Comparison::Same) {
            return Ok(Truth(both, same));
        }
        let valid = self.comparable(b)?;
        let special = self.is(OTHER)? | b.is(OTHER)?;
        let long = self.is(LONG)? | b.is(LONG)? | self.is(LANG_LONG)? | b.is(LANG_LONG)?;
        let active = live & &both;
        special.conditional_enforce_equal(&Bit::FALSE, &active)?;
        if matches!(cmp, Comparison::Eq) {
            let resource = self.is(IRI)? | self.is(BLANK)? | b.is(IRI)? | b.is(BLANK)?;
            let text = ((self.is(STRING)? | self.is(LONG)?) & (b.is(STRING)? | b.is(LONG)?))
                | self.is(LANG_LONG)?
                | self.short_language()?
                | b.is(LANG_LONG)?
                | b.short_language()?;
            return Ok(Truth(
                both & (&valid | resource | text),
                same | (valid & self.value.is_eq(&b.value)?),
            ));
        }
        long.conditional_enforce_equal(&Bit::FALSE, &active)?;
        let lt = self.lt(b)?;
        let eq = self.value.is_eq(&b.value)?;
        Ok(Truth(
            both & valid,
            match cmp {
                Comparison::Lt => lt,
                Comparison::Le => lt | eq,
                Comparison::Gt => !(lt | eq),
                Comparison::Ge => !lt,
                _ => unreachable!(),
            },
        ))
    }
}

// Defined, Boolean result. The second bit is immaterial on errors.
struct Truth(Bit, Bit);
impl Truth {
    fn yes(&self) -> Bit {
        &self.0 & &self.1
    }
    fn no(&self) -> Bit {
        &self.0 & !&self.1
    }
}
#[derive(Clone)]
pub(super) struct Row {
    pub live: Bit,
    cells: BTreeMap<Var, Cell>,
}
impl Row {
    fn unit() -> Self {
        Self {
            live: Bit::TRUE,
            cells: BTreeMap::new(),
        }
    }
    pub fn get(&self, v: Var) -> Cell {
        self.cells.get(&v).cloned().unwrap_or_else(Cell::empty)
    }
    fn bind(&mut self, v: Var, x: Cell) -> Result<()> {
        if let Some(y) = self.cells.get(&v) {
            let bound = y.bound()?;
            self.live &= !(&bound & x.bound()?) | y.id.is_eq(&x.id)?;
            self.cells.insert(v, Cell::choose(&bound, y, &x)?);
        } else {
            self.cells.insert(v, x);
        }
        Ok(())
    }
    fn merge(&self, b: &Self) -> Result<Self> {
        let mut out = self.clone();
        out.live &= &b.live;
        for (&v, x) in &b.cells {
            out.bind(v, x.clone())?;
        }
        Ok(out)
    }
    fn overlap(&self, b: &Self, outer: &Self) -> Result<Bit> {
        let mut common = Bit::FALSE;
        for (&v, x) in &self.cells {
            if let Some(y) = b.cells.get(&v) {
                // A substituted outer binding is a constant in both
                // operands, so it contributes no MINUS domain overlap.
                common |= x.bound()? & y.bound()? & !outer.get(v).bound()?;
            }
        }
        Ok(common)
    }
    fn same(&self, b: &Self, keys: impl Iterator<Item = Var>) -> Result<Bit> {
        let mut same = Bit::TRUE;
        for v in keys {
            same &= self.get(v).id.is_eq(&b.get(v).id)?;
        }
        Ok(same)
    }
}
struct Triple {
    live: Bit,
    unique: Bit,
    cells: [Cell; 3],
    slot: usize,
}
#[derive(Default)]
pub(crate) struct Database {
    pages: BTreeMap<usize, Vec<Triple>>,
    issuers: Vec<Triple>,
    params: Vec<Cell>,
}
fn iri(s: &str) -> Cell {
    Cell::iri(Wire::Constant(
        encode(&NamedNode::new_unchecked(s).into()).expect("IRI")[0],
    ))
}
impl Database {
    pub fn open(
        &mut self,
        cs: &Cs,
        plan: &Program,
        slot: &Slot,
        live: &Bit,
        issuer: Wire,
        count: &Wire,
    ) -> Result<Vec<Wire>> {
        let index = self.issuers.len();
        self.issuers.push(Triple {
            live: live.clone(),
            unique: live.clone(),
            cells: [Cell::graph(index), iri(VERIFIED), Cell::iri(issuer)],
            slot: index,
        });
        let mut roots = vec![];
        for (page, (_, capacity)) in PAGES.into_iter().enumerate() {
            let root = alloc(cs, slot.table.roots[page])?;
            root.conditional_enforce_equal(&constant(0), &!live)?;
            if plan.root.reads.contains(&page) {
                let rows = self.pages.entry(page).or_default();
                let prior = rows.len();
                let mut prev = live.clone();
                let mut n = constant(0);
                let mut words = vec![constant(TAG), constant(page as u64), constant(0)];
                for i in 0..capacity {
                    let raw = slot.table.pages[page].get(i).copied().unwrap_or_default();
                    let w = raw
                        .into_iter()
                        .map(|x| alloc(cs, x))
                        .collect::<Result<Vec<_>>>()?;
                    words.extend(w.iter().cloned());
                    let on = w[0].is_neq(&constant(0))?;
                    on.conditional_enforce_equal(&Bit::FALSE, &!prev)?;
                    for field in &w[1..] {
                        field.conditional_enforce_equal(&constant(0), &!&on)?;
                    }
                    prev = on.clone();
                    n += Wire::from(on.clone());
                    let scoped = |id: &Wire, kind: &Wire| -> Result<Wire> {
                        Ok(id
                            + Wire::from(kind.is_eq(&constant(BLANK))?)
                                * Fr::from(index as u64 + 1))
                    };
                    let cells = [
                        Cell {
                            id: scoped(&w[0], &w[1])?,
                            kind: w[1].clone(),
                            value: constant(0),
                        },
                        Cell::iri(w[2].clone()),
                        Cell {
                            id: scoped(&w[3], &w[4])?,
                            kind: w[4].clone(),
                            value: w[5].clone(),
                        },
                    ];
                    let mut unique = on.clone();
                    // Each canonical credential is already a set. Only earlier
                    // credentials can duplicate a triple in the default merge.
                    for other in &rows[..prior] {
                        let mut same = other.live.clone();
                        for (a, b) in other.cells.iter().zip(&cells) {
                            same &= a.id.is_eq(&b.id)?;
                        }
                        unique &= !same;
                    }
                    rows.push(Triple {
                        live: on,
                        unique,
                        cells,
                        slot: index,
                    });
                }
                if page == 0 {
                    n.enforce_equal(count)?;
                }
                words[2] = n;
                if !cs.is_none() {
                    sponge(&words).conditional_enforce_equal(&root, live)?;
                }
            }
            roots.push(root);
        }
        Ok(roots)
    }
    pub(super) fn run(&mut self, cs: &Cs, p: &Program, words: &mut Vec<Wire>) -> Result<Vec<Row>> {
        for t in &p.params {
            let [i, k, v] = encode(t).expect("admitted");
            let x = Cell {
                id: alloc(cs, i)?,
                kind: alloc(cs, k)?,
                value: alloc(cs, v)?,
            };
            words.extend([x.id.clone(), x.kind.clone(), x.value.clone()]);
            self.params.push(x);
        }
        self.eval(&p.root, &Row::unit(), None)
    }
    fn atom(&self, a: &Atom, row: &Row) -> Cell {
        match a {
            Atom::Var(v) => row.get(*v),
            Atom::Param(i) => self.params[*i].clone(),
        }
    }
    fn match_atom(&self, row: &mut Row, atom: &Atom, x: &Cell, outer: &Row) -> Result<()> {
        match atom {
            Atom::Var(v) => {
                if let Some(y) = outer.cells.get(v) {
                    row.live &= !y.bound()? | y.id.is_eq(&x.id)?;
                }
                row.bind(*v, x.clone())?;
            }
            Atom::Param(i) => row.live &= self.params[*i].id.is_eq(&x.id)?,
        }
        Ok(())
    }
    fn test(&self, t: &Test, row: &Row, graph: Option<usize>) -> Result<Truth> {
        Ok(match t {
            Test::Exists(n) => {
                let rows = self.eval(n, row, graph)?;
                Truth(Bit::TRUE, any(&rows))
            }
            Test::Not(t) => {
                let Truth(ok, v) = self.test(t, row, graph)?;
                Truth(ok, !v)
            }
            Test::And(a, b) | Test::Or(a, b) => {
                let x = self.test(a, row, graph)?;
                let y = self.test(b, row, graph)?;
                let both = &x.0 & &y.0;
                if matches!(t, Test::And(..)) {
                    Truth(both | x.no() | y.no(), x.yes() & y.yes())
                } else {
                    let yes = x.yes() | y.yes();
                    Truth(both | &yes, yes)
                }
            }
            Test::False => Truth(Bit::TRUE, Bit::FALSE),
            Test::Bound(v) => Truth(Bit::TRUE, row.get(*v).bound()?),
            Test::Ebv(a) => {
                let x = self.atom(a, row);
                x.is(OTHER)?
                    .conditional_enforce_equal(&Bit::FALSE, &row.live)?;
                Truth(
                    x.numeric()?
                        | x.is(BOOL)?
                        | x.is(STRING)?
                        | x.is(LONG)?
                        | x.short_language()?
                        | x.is(LANG_LONG)?,
                    x.value.is_neq(&constant(0))? | x.is(LANG_LONG)?,
                )
            }
            Test::Compare(cmp, a, b) => {
                self.atom(a, row)
                    .compare(cmp, &self.atom(b, row), &row.live)?
            }
        })
    }
    fn eval(&self, n: &Node, outer: &Row, graph: Option<usize>) -> Result<Vec<Row>> {
        let mut out = vec![];
        match &n.op {
            Op::Scan(page, atoms) => {
                let triples = if graph == Some(self.issuers.len()) {
                    &self.issuers
                } else {
                    &self.pages[page]
                };
                for t in triples {
                    if graph.is_some_and(|i| i < self.issuers.len() && i != t.slot) {
                        continue;
                    }
                    let mut row = Row::unit();
                    row.live = if graph.is_none() {
                        t.unique.clone()
                    } else {
                        t.live.clone()
                    };
                    for (a, x) in atoms.iter().zip(&t.cells) {
                        self.match_atom(&mut row, a, x, outer)?;
                    }
                    out.push(row);
                }
            }
            Op::Values(rows) => {
                for data in rows {
                    let mut row = Row::unit();
                    for (v, a) in data {
                        self.match_atom(&mut row, &Atom::Var(*v), &self.atom(a, outer), outer)?;
                    }
                    out.push(row);
                }
            }
            Op::Graph(name, child) => {
                let start = if matches!(name, Atom::Param(_)) {
                    self.issuers.len()
                } else {
                    0
                };
                for i in start..=self.issuers.len() {
                    let (live, x) = if let Some(slot) = self.issuers.get(i) {
                        (slot.live.clone(), Cell::graph(i))
                    } else {
                        (Bit::TRUE, iri(ISSUERS))
                    };
                    for mut row in self.eval(child, outer, Some(i))? {
                        row.live &= &live;
                        self.match_atom(&mut row, name, &x, outer)?;
                        out.push(row);
                    }
                }
            }
            Op::Binary(op, a, b) => {
                let left = self.eval(a, outer, graph)?;
                let right = self.eval(b, outer, graph)?;
                if matches!(op, Binary::Union) {
                    return Ok(left.into_iter().chain(right).collect());
                }
                for mut l in left {
                    let mut found = Bit::FALSE;
                    for r in &right {
                        let mut merged = l.merge(r)?;
                        if matches!(op, Binary::Minus) {
                            found |= &merged.live & l.overlap(r, outer)?;
                            continue;
                        }
                        if let Binary::Optional(Some(t)) = op {
                            merged.live &= self.test(t, &merged.merge(outer)?, graph)?.yes();
                        }
                        found |= &merged.live;
                        out.push(merged);
                    }
                    if !matches!(op, Binary::Join) {
                        l.live &= !found;
                        out.push(l);
                    }
                }
            }
            Op::Filter(t, child) => {
                out = self.eval(child, outer, graph)?;
                for row in &mut out {
                    row.live &= self.test(t, &row.merge(outer)?, graph)?.yes();
                }
            }
            Op::Project(child) => {
                out = self.eval(child, &Row::unit(), graph)?;
                for row in &mut out {
                    row.cells.retain(|v, _| n.schema.contains(v));
                    row.live = row.merge(outer)?.live;
                }
            }
            Op::Extend(v, a, child) => {
                out = self.eval(child, outer, graph)?;
                for row in &mut out {
                    row.cells.insert(*v, self.atom(a, &row.merge(outer)?));
                }
            }
            Op::Group(keys, aggs, child) => {
                let rows = self.eval(child, outer, graph)?;
                let mut keep = vec![];
                for agg in aggs {
                    let mut distinct = vec![];
                    for (i, r) in rows.iter().enumerate() {
                        let mut first = Bit::TRUE;
                        if agg.distinct {
                            for prior in &rows[..i] {
                                let same = if let Some(arg) = &agg.arg {
                                    self.atom(arg, r).id.is_eq(&self.atom(arg, prior).id)?
                                } else {
                                    r.same(prior, child.schema.iter().copied())?
                                };
                                first &=
                                    !(&prior.live & same & r.same(prior, keys.iter().copied())?);
                            }
                        }
                        distinct.push(first);
                    }
                    keep.push(distinct);
                }
                for i in 0..if keys.is_empty() { 1 } else { rows.len() } {
                    let mut row = Row::unit();
                    if !keys.is_empty() {
                        row.live = rows[i].live.clone();
                        for &v in keys {
                            row.cells.insert(v, rows[i].get(v));
                        }
                    }
                    let mut group = vec![];
                    for (j, r) in rows.iter().enumerate() {
                        let member = &r.live & row.same(r, keys.iter().copied())?;
                        if j < i {
                            row.live &= !&member;
                        }
                        group.push(member);
                    }
                    for (agg, first) in aggs.iter().zip(&keep) {
                        let cell = self.aggregate(agg, &rows, &group, first)?;
                        row.cells.insert(agg.out, cell);
                    }
                    out.push(row);
                }
            }
        }
        debug_assert!(out.len() <= n.bound);
        Ok(out)
    }
    fn aggregate(
        &self,
        agg: &Aggregate,
        rows: &[Row],
        group: &[Bit],
        first: &[Bit],
    ) -> Result<Cell> {
        let mut count = constant(0);
        let mut sum = constant(0);
        let mut best = Cell::empty();
        let mut bad = Bit::FALSE;
        let mut decimal = Bit::FALSE;
        let mut integral_decimal = Bit::FALSE;
        for ((row, in_group), unique) in rows.iter().zip(group).zip(first) {
            let mut on = in_group & unique;
            if let Some(a) = &agg.arg {
                let x = self.atom(a, row);
                on &= x.bound()?;
                match agg.name {
                    F::Max | F::Min => {
                        let have = best.bound()?;
                        let comparable = best.comparable(&x)?;
                        comparable.conditional_enforce_equal(&Bit::TRUE, &(&on & &have))?;
                        let better = if agg.name == F::Min {
                            x.lt(&best)?
                        } else {
                            !x.lt(&best)?
                        };
                        best = Cell::choose(&(&on & (!have | better)), &x, &best)?;
                    }
                    F::Sum | F::Avg => {
                        x.is(OTHER)?.conditional_enforce_equal(&Bit::FALSE, &on)?;
                        bad |= &on & !x.numeric()?;
                        decimal |= &on & x.is(DEC)?;
                        integral_decimal |= &on & x.is(DEC_ZERO)?;
                        sum += on.select(&x.value, &constant(0))?;
                    }
                    _ => (),
                }
            }
            count += Wire::from(on);
        }
        match agg.name {
            F::Count => Cell::number(count * Fr::from(SCALE), Bit::FALSE, Bit::FALSE),
            F::Min | F::Max => Ok(best),
            F::Sum | F::Avg => {
                let mut v = bad.select(&constant(0), &sum)?;
                if agg.name == F::Avg {
                    decimal = count.is_neq(&constant(0))?;
                    v = average(&v, &decimal.select(&count, &constant(1))?)?;
                }
                let zero_scale = integral_decimal & !&decimal;
                Cell::choose(&bad, &Cell::empty(), &Cell::number(v, decimal, zero_scale)?)
            }
            _ => unreachable!(),
        }
    }
}
pub(super) fn any(rows: &[Row]) -> Bit {
    rows.iter().fold(Bit::FALSE, |b, r| b | &r.live)
}
// Round to nearest at the fixed scale, ties away from zero. The divisor is
// a nonzero row count at most 8192. For m = abs(sum), constrain
// 0 <= 2m + d - 2qd < 2d, with bounded q and a bounded signed input.
fn average(sum: &Wire, d: &Wire) -> Result<Wire> {
    use ark_ff::{BigInteger, PrimeField};
    let (bits, _) = (sum + Fr::from(1u128 << 110)).to_bits_le_with_top_bits_zero(111)?;
    let positive = &bits[110];
    let m = positive.select(sum, &(constant(0) - sum))?;
    let small =
        |v: Fr| u128::from_le_bytes(v.into_bigint().to_bytes_le()[..16].try_into().unwrap());
    let quotient = || {
        let n = small(m.value()?);
        let den = small(d.value()?).max(1);
        Ok(Fr::from((2 * n + den) / (2 * den)))
    };
    let cs = sum.cs().or(d.cs());
    let q = if cs.is_none() {
        Wire::Constant(quotient()?)
    } else {
        Wire::new_witness(cs, quotient)?
    };
    let _ = q.to_bits_le_with_top_bits_zero(110)?;
    let remainder = (&m + &m) + d - (&q + &q) * d;
    let _ = remainder.to_bits_le_with_top_bits_zero(14)?;
    let _ = (d + d - constant(1) - remainder).to_bits_le_with_top_bits_zero(14)?;
    positive.select(&q, &(constant(0) - &q))
}
