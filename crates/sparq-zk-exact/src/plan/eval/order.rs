use super::*;
use crate::plan::Expr;
use ark_ff::Field;

pub(in crate::plan) const COUNT_BITS: usize = 15;

pub(crate) fn small_lt(x: &Wire, y: &Wire) -> Result<Bit> {
    let bits = (x - y + Fr::from(1 << 14)).bounded_bits(COUNT_BITS)?;
    Ok(!&bits[14])
}

// An injective interval per ordered family. Reversible IRI encodings
// preserve byte order. Numeric promotion and error/unbound precede sorting.
pub(super) fn key(x: &Cell, live: &Bit) -> Result<Wire> {
    let iri = x.is(IRI)?;
    let payload = (live & &iri).select(&(&x.id - iri_base()), &constant(0))?;
    let _ = payload.bounded_bits(240)?;
    let family = |n: u64| Fr::from(n) * Fr::from(2).pow([241]);
    let mut v =
        Wire::from(x.is(BLANK)?) * family(1) + Wire::from(iri.clone()) * family(2) + payload;
    let mut ok = !x.bound()? | x.is(BLANK)? | iri;
    for (i, mode) in [
        x.numeric()?,
        x.is(BOOL)?,
        x.is(DATETIME)? | x.is(LOCAL_TIME)?,
        x.is(DATE)?,
        x.is(STRING)?,
        x.short_language()?,
    ]
    .into_iter()
    .enumerate()
    {
        v += mode.select(
            &(&x.value + Fr::from(OFFSET) + family(i as u64 + 3)),
            &constant(0),
        )?;
        ok |= mode;
    }
    // Reserve the low bit for zone presence. Adjacent instants must be
    // distinct even when only the earlier one has a zone.
    v += (x.is(DATETIME)? | x.is(LOCAL_TIME)?).select(&x.value, &constant(0))?;
    v += Wire::from(x.is(DATETIME)?);
    ok.conditional_enforce_equal(&Bit::TRUE, live)?;
    live.select(&v, &constant(0))
}
impl Database {
    pub(super) fn order(
        &self,
        rows: &mut [Row],
        keys: &[(Expr, bool)],
        source: &Node,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<()> {
        let mut data = vec![];
        for (i, row) in rows.iter_mut().enumerate() {
            row.order = constant(0);
            let r = row.merge(outer)?;
            data.push(
                keys.iter()
                    .map(|(e, _)| {
                        if let Some(all) = source
                            .subject_page(e)
                            .and_then(|p| self.subject_keys.get(&p))
                        {
                            return Ok(all[i].clone());
                        }
                        Ok(vec![key(&self.expr(e, &r, graph)?, &r.live)?])
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        // VALUES has a public encounter order. In an equal-key pair j
        // precedes i, including when a hidden key is later projected away.
        let stable = source.inline_order();
        for i in 0..rows.len() {
            for j in 0..i {
                let mut eq = Bit::TRUE;
                let mut before = Bit::FALSE;
                for (k, (_, desc)) in keys.iter().enumerate() {
                    let (a, b) = if *desc {
                        (&data[j][k], &data[i][k])
                    } else {
                        (&data[i][k], &data[j][k])
                    };
                    for (x, y) in a.iter().zip(b) {
                        let bits = (x - y + Fr::from(2).pow([246])).bounded_bits(247)?;
                        before |= &eq & !&bits[246];
                        eq &= x.is_eq(y)?;
                    }
                }
                let both = &rows[i].live & &rows[j].live;
                rows[j].order += Wire::from(&both & &before);
                let after = if stable { !before } else { !(before | eq) };
                rows[i].order += Wire::from(both & after);
            }
        }
        Ok(())
    }
}

// Signed object keys are fixed-width sequences of big-endian words.
pub(super) fn lex_before(a: &[Wire], b: &[Wire]) -> Result<Bit> {
    let mut less = Bit::FALSE;
    let mut equal = Bit::TRUE;
    for (x, y) in a.iter().zip(b) {
        less |= &equal & before(x, y)?;
        equal &= x.is_eq(y)?;
    }
    Ok(less)
}
pub(super) fn before(a: &Wire, b: &Wire) -> Result<Bit> {
    less_at_width(a, b, 250)
}
fn less_at_width(a: &Wire, b: &Wire, bits: usize) -> Result<Bit> {
    let sign = bits - 1;
    Ok(!(a - b + Fr::from(2).pow([sign as u64])).bounded_bits(bits)?[sign].clone())
}

// A SELECT tuple reserves a family bit above every possible identity.
// The additional bit in the difference is the comparison sign.
pub(in crate::plan) const PROJECTED_BITS: usize = 251;

pub(super) fn projected(rows: &[Row], projection: &[Var]) -> Result<Vec<Vec<Wire>>> {
    rows.iter()
        .map(|r| {
            let mut tuple = Vec::with_capacity(projection.len());
            for (i, &v) in projection.iter().enumerate() {
                let cell = r.get(v);
                let mut label = constant(i as u64 + 1);
                for (j, &prior) in projection[..i].iter().enumerate().rev() {
                    label = cell
                        .id
                        .is_eq(&r.get(prior).id)?
                        .select(&constant(j as u64 + 1), &label)?;
                }
                let blank = cell.is(BLANK)?;
                let literal = cell.bound()? & !&blank & !cell.is(IRI)?;
                let key = blank.select(&label, &cell.id)?;
                tuple.push(key + Wire::from(literal) * Fr::from(2).pow([249]));
            }
            Ok(tuple)
        })
        .collect()
}

// A consumer restricted to count or existence observes only the
// number of occurrences. The i-th output bit is [start+i < live],
// truncated at end. Never reuse the resulting cells as solution terms.
pub(super) fn count_slice(rows: &mut [Row], start: usize, end: usize) -> Result<()> {
    let live = rows
        .iter()
        .fold(constant(0), |n, r| n + Wire::from(r.live.clone()));
    for (i, row) in rows.iter_mut().enumerate() {
        row.live = if start + i < end {
            small_lt(&constant((start + i) as u64), &live)?
        } else {
            Bit::FALSE
        };
    }
    Ok(())
}

// Count strictly preceding rows. Equal projected tuples have interchangeable
// occurrences, but exactly the requested multiplicity must survive.
pub(super) fn slice(
    rows: &mut [Row],
    start: usize,
    end: usize,
    ordered: bool,
    keys: &[Vec<Wire>],
    bits: usize,
    rank_by_scan: bool,
) -> Result<()> {
    if start >= end {
        for row in rows {
            row.live = Bit::FALSE;
        }
        return Ok(());
    }
    if start == 0 && end >= rows.len() {
        return Ok(());
    }
    // For a top-one window track the current minimum, then walk the
    // replacement bits backwards to select just its last update. On
    // equality the first occurrence survives, as in the full rank pass.
    if start == 0 && end == 1 && !rows.is_empty() {
        let mut any = Bit::FALSE;
        let mut best = vec![constant(0); keys[0].len()];
        let mut rank = constant(0);
        let mut updates = vec![];
        for (row, tuple) in rows.iter().zip(keys) {
            let (mut less, mut equal) = if ordered {
                (small_lt(&row.order, &rank)?, row.order.is_eq(&rank)?)
            } else {
                (Bit::FALSE, Bit::TRUE)
            };
            for (v, b) in tuple.iter().zip(&best) {
                less |= &equal & less_at_width(v, b, bits)?;
                equal &= v.is_eq(b)?;
            }
            let replace = &row.live & (!&any | less);
            any |= &row.live;
            rank = replace.select(&row.order, &rank)?;
            for (v, b) in tuple.iter().zip(&mut best) {
                *b = replace.select(v, b)?;
            }
            updates.push(replace);
        }
        let mut earlier = Bit::TRUE;
        for (row, pick) in rows.iter_mut().zip(updates).rev() {
            row.live = &earlier & &pick;
            earlier &= !pick;
        }
        return Ok(());
    }
    let ranks = ranks(rows, ordered, keys, bits)?;
    for (r, rank) in rows.iter_mut().zip(ranks) {
        // A projection including a subject can distinguish two members
        // of one numeric rank. Authenticate their relative order as well.
        if ordered && rank_by_scan {
            r.order = rank.clone();
        }
        r.live &=
            !small_lt(&rank, &constant(start as u64))? & small_lt(&rank, &constant(end as u64))?;
    }
    Ok(())
}

// Reuse the exact window order even when every occurrence fits.
pub(super) fn ranks(
    rows: &[Row],
    ordered: bool,
    keys: &[Vec<Wire>],
    bits: usize,
) -> Result<Vec<Wire>> {
    let mut ranks = vec![constant(0); rows.len()];
    for (i, r) in rows.iter().enumerate() {
        for (j, other) in rows[..i].iter().enumerate() {
            let (mut less, mut eq) = if ordered {
                (
                    small_lt(&r.order, &other.order)?,
                    r.order.is_eq(&other.order)?,
                )
            } else {
                (Bit::FALSE, Bit::TRUE)
            };
            for (x, y) in keys[i].iter().zip(&keys[j]) {
                less |= &eq & less_at_width(x, y, bits)?;
                eq &= x.is_eq(y)?;
            }
            ranks[j] += Wire::from(&r.live & &less);
            ranks[i] += Wire::from(&other.live & !less);
        }
    }
    Ok(ranks)
}
