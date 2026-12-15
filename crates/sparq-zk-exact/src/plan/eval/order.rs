use super::*;
use crate::plan::Expr;
use ark_ff::Field;

pub(crate) fn small_lt(x: &Wire, y: &Wire) -> Result<Bit> {
    let bits = (x - y + Fr::from(1 << 14)).bounded_bits(15)?;
    Ok(!&bits[14])
}

// An injective interval per ordered family. Reversible IRI encodings
// preserve byte order. Numeric promotion and error/unbound precede sorting.
fn key(x: Cell, live: &Bit) -> Result<Wire> {
    let iri = x.is(IRI)?;
    let payload = (live & &iri).select(&(&x.id - iri_base()), &constant(0))?;
    let _ = payload.bounded_bits(240)?;
    let family = |n: u64| Fr::from(n) * Fr::from(2).pow([241]);
    let mut v =
        Wire::from(x.is(BLANK)?) * family(1) + Wire::from(iri.clone()) * family(2) + payload;
    let mut ok = !x.bound()? | x.is(BLANK)? | iri;
    for (i, mode) in [
        x.numeric()?,
        x.is(STRING)?,
        x.is(BOOL)?,
        x.is(DATETIME)? | x.is(LOCAL_TIME)?,
        x.is(DATE)?,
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
    ok.conditional_enforce_equal(&Bit::TRUE, live)?;
    live.select(&v, &constant(0))
}
impl Database {
    pub(super) fn order(
        &self,
        rows: &mut [Row],
        keys: &[(Expr, bool)],
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<()> {
        let mut data = vec![];
        for row in rows.iter_mut() {
            row.order = constant(0);
            let r = row.merge(outer)?;
            data.push(
                keys.iter()
                    .map(|(e, _)| key(self.expr(e, &r, graph)?, &r.live))
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        // Rank is the number strictly before this row. Ties remain tied
        // for canonical release and are resolved by input position for Slice.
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
                    let bits = (a - b + Fr::from(2).pow([246])).bounded_bits(247)?;
                    before |= &eq & !&bits[246];
                    eq &= a.is_eq(b)?;
                }
                let both = &rows[i].live & &rows[j].live;
                rows[j].order += Wire::from(&both & &before);
                rows[i].order += Wire::from(both & !(before | eq));
            }
        }
        Ok(())
    }
}

pub(super) fn slice(rows: &mut [Row], start: usize, end: usize, ordered: bool) -> Result<()> {
    let mut next = constant(0);
    let mut keep = vec![];
    for (i, r) in rows.iter().enumerate() {
        let rank = if ordered {
            let mut rank = constant(0);
            for (j, other) in rows.iter().enumerate() {
                let first = if j < i {
                    !small_lt(&r.order, &other.order)?
                } else {
                    small_lt(&other.order, &r.order)?
                };
                rank += Wire::from(first & &other.live);
            }
            rank
        } else {
            next.clone()
        };
        next += Wire::from(r.live.clone());
        keep.push(
            !small_lt(&rank, &constant(start as u64))? & small_lt(&rank, &constant(end as u64))?,
        );
    }
    for (r, on) in rows.iter_mut().zip(keep) {
        r.live &= on;
    }
    Ok(())
}
