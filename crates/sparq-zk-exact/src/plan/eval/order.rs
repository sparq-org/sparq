use super::*;
use crate::plan::{public::classify::CUTS, Expr};
use ark_ff::{Field, PrimeField};

pub(in crate::plan) const COUNT_BITS: usize = 15;

pub(crate) fn small_lt(x: &Wire, y: &Wire) -> Result<Bit> {
    let bits = (x - y + Fr::from(1 << 14)).bounded_bits(COUNT_BITS)?;
    Ok(!&bits[14])
}

// An injective interval per ordered family. Reversible IRI encodings
// preserve byte order. Numeric promotion and error/unbound precede sorting.
// `id` is the encoded identity of the cell if it is a string. With several
// credentials every signed word must also stay in the interval of its family,
// and strings and booleans in the range of their values.
fn key(x: &Cell, id: &Wire, live: &Bit, scope: &Wire, several: bool) -> Result<Wire> {
    let iri = x.is(IRI)?;
    let blank = x.is(BLANK)?;
    let string = x.is(STRING)?;
    let tagged = x.short_language()?;
    let text = &string | &tagged;
    let mut family = Wire::from(blank.clone()) + Wire::from(iri.clone()) * Fr::from(2);
    let mut payload = iri.select(&(&x.id - scope - iri_base()), &constant(0))?;
    let mut ok = !x.bound()? | blank | &iri;
    for (i, mode) in [
        x.numeric()?,
        x.is(BOOL)?,
        x.is(DATETIME)? | x.is(LOCAL_TIME)?,
        x.is(DATE)?,
        string.clone(),
        tagged.clone(),
    ]
    .into_iter()
    .enumerate()
    {
        payload += mode.select(&(&x.value + Fr::from(OFFSET)), &constant(0))?;
        family += Wire::from(mode.clone()) * Fr::from(i as u64 + 3);
        ok |= mode;
    }
    // A string has no sign. Nothing comes before the empty one.
    payload -= Wire::from(text.clone()) * Fr::from(OFFSET);
    // Reserve the low bit for zone presence. Adjacent instants must be
    // distinct even when only the earlier one has a zone.
    payload += (x.is(DATETIME)? | x.is(LOCAL_TIME)?).select(&x.value, &constant(0))?;
    payload += Wire::from(x.is(DATETIME)?);
    let payload = live.select(&payload, &constant(0))?;

    // A short string is one term per language and value. Signed words that
    // disagree would tie with the real term, and the row order would decide
    // between them.
    let tag = tagged.select(&x.kind, &constant(0))?;
    (id - &x.value - Fr::from(TEXT_BASE) - tag * Fr::from(1u128 << 125))
        .require_zero_when(&(live & &text))?;
    let no_iri = iri.is_constant() && !iri.value()?;
    if several || !no_iri {
        let bits = payload.bounded_bits(if no_iri { 128 } else { 240 })?;
        if several {
            let high: Wire = bits[9 * TEXT_BYTES..]
                .iter()
                .map(|b| Wire::from(b.clone()))
                .sum();
            high.require_zero_when(&(live & text))?;
        }
    }
    if several {
        let boolean = live & x.is(BOOL)?;
        (&x.value * (&x.value - Fr::ONE)).require_zero_when(&boolean)?;
    }
    ok.conditional_enforce_equal(&Bit::TRUE, live)?;
    Ok(payload + live.select(&family, &constant(0))? * Fr::from(2).pow([241]))
}
impl Database {
    pub(super) fn sort_key(&self, x: &Cell, live: &Bit) -> Result<Wire> {
        let id = self.bare(x);
        let result = key(x, &id, live, &self.iri_scope(), self.powers.is_some());
        if result.is_err() && x.kind.value()? == Fr::from(IRI) {
            self.checked(ShortIri, result)
        } else {
            self.checked(ShortText, result)
        }
    }
    /// The sort tuple of every row. Descending keys are negated, so smaller
    /// tuples always come first.
    fn tuples(
        &self,
        rows: &[Row],
        keys: &[(Expr, bool)],
        source: &Node,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<Vec<Vec<Wire>>> {
        let mut data = vec![];
        for (i, row) in rows.iter().enumerate() {
            let r = row.merge(outer)?;
            let mut tuple = vec![];
            for (e, desc) in keys {
                // Several issuers only share an order that follows from the
                // terms. The key of a subject refuses more than 30 bytes.
                let words = if let Some(all) = source
                    .subject_page(e)
                    .and_then(|p| self.subject_keys.get(&p))
                    .filter(|_| self.powers.is_none())
                {
                    all[i].clone()
                } else {
                    let x = self.expr(e, &r, graph)?;
                    if source.ground_order.get().is_some() {
                        self.ground(&x, &r.live)?;
                    }
                    vec![self.sort_key(&x, &r.live)?]
                };
                tuple.extend(
                    words
                        .into_iter()
                        .map(|w| if *desc { constant(0) - w } else { w }),
                );
            }
            data.push(tuple);
        }
        Ok(data)
    }
    pub(super) fn order(
        &self,
        rows: &mut [Row],
        keys: &[(Expr, bool)],
        source: &Node,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<()> {
        let data = self.tuples(rows, keys, source, outer, graph)?;
        // VALUES has a public encounter order. In an equal-key pair j
        // precedes i, including when a hidden key is later projected away.
        let shared = (!source.inline_order()).then_some(data.first().map_or(0, Vec::len));
        rank(rows, &data, shared)?;
        Ok(())
    }
    /// Sort the input of an ORDER BY and break its ties by a signed scan
    /// order. One pass over the joined tuples gives both ranks. The complete
    /// rank is returned, and is also the order of the rows if it `refine`s.
    pub(super) fn refined(
        &self,
        ordered: &Node,
        scan: crate::plan::ScanOrder,
        refine: bool,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<Option<(Vec<Row>, Vec<Wire>)>> {
        let (keys, source) = match &ordered.op {
            Op::Order(keys, source) => (keys, source),
            // An outer binding can remove projected rows before the cut.
            Op::Project(child) if outer.cells.is_empty() => {
                let inner = self.refined(child, scan, refine, &Self::inner(outer), graph)?;
                return inner
                    .map(|(rows, ranks)| Ok((Self::project(rows, ordered, outer)?, ranks)))
                    .transpose();
            }
            _ => return Ok(None),
        };
        let mut rows = self.eval(source, outer, graph)?;
        let mut data = self.tuples(&rows, keys, source, outer, graph)?;
        let shared =
            (!refine && !source.inline_order()).then_some(data.first().map_or(0, Vec::len));
        for (tuple, scan) in data.iter_mut().zip(self.scan_keys(scan)) {
            tuple.extend(scan);
        }
        let ranks = rank(&mut rows, &data, shared)?;
        Ok(Some((rows, ranks)))
    }
    /// The first row of an ORDER BY. No other row needs a rank.
    pub(super) fn first(
        &self,
        ordered: &Node,
        scan: Option<crate::plan::ScanOrder>,
        outer: &Row,
        graph: Option<usize>,
    ) -> Result<Option<Vec<Row>>> {
        let (keys, source) = match &ordered.op {
            Op::Order(keys, source) => (keys, source),
            // An outer binding can remove projected rows before the cut.
            Op::Project(child) if outer.cells.is_empty() => {
                let inner = self.first(child, scan, &Self::inner(outer), graph)?;
                return inner
                    .map(|rows| Self::project(rows, ordered, outer))
                    .transpose();
            }
            _ => return Ok(None),
        };
        let mut rows = self.eval(source, outer, graph)?;
        for row in &mut rows {
            row.order = constant(0);
        }
        let mut data = self.tuples(&rows, keys, source, outer, graph)?;
        if let Some(scan) = scan {
            for (tuple, scan) in data.iter_mut().zip(self.scan_keys(scan)) {
                tuple.extend(scan);
            }
        }
        slice(&mut rows, 0, 1, false, &data, 250, false)?;
        Ok(Some(rows))
    }
}

// Count the live rows before each live row and return these ranks. Rows with
// equal tuples keep their physical order. The rows store the same ranks, or
// ranks that ignore everything after the first `shared` words.
fn rank(rows: &mut [Row], data: &[Vec<Wire>], shared: Option<usize>) -> Result<Vec<Wire>> {
    let mut ranks = vec![constant(0); rows.len()];
    let mut orders = ranks.clone();
    for i in 0..rows.len() {
        for j in 0..i {
            let words = data[i].iter().cloned().zip(data[j].iter().cloned());
            let (before, equal) = lexicographic(&words.collect::<Vec<_>>(), 250)?;
            let both = &rows[i].live & &rows[j].live;
            let swapped = Wire::from(&both & before);
            let kept = Wire::from(both) - &swapped;
            if let Some(n) = shared {
                let apart = constant(1) - &equal[n];
                orders[j] += &swapped * &apart;
                orders[i] += &kept * apart;
            }
            ranks[j] += swapped;
            ranks[i] += kept;
        }
    }
    let stored = if shared.is_some() { &orders } else { &ranks };
    for (row, rank) in rows.iter_mut().zip(stored) {
        row.order = rank.clone();
    }
    Ok(ranks)
}

/// Whether the first sequence sorts before the second, and for every k whether
/// the first k words are equal. Two words differ by less than `2^(bits - 1)`.
///
/// The prover marks the first difference. One more bit is set without a mark,
/// so exactly one of these bits is set. All words before the mark are equal,
/// the marked words differ, and without a mark all words are equal. This fixes
/// the bits. Only the marked difference then needs a sign.
fn lexicographic(words: &[(Wire, Wire)], bits: usize) -> Result<(Bit, Vec<Wire>)> {
    let gaps = words.iter().map(|(a, b)| a - b).collect::<Vec<_>>();
    let cs = gaps.cs();
    let mut equal = vec![constant(1)];
    if gaps.len() < 2 || cs.is_none() {
        let mut less = Bit::FALSE;
        let mut same = Bit::TRUE;
        for gap in &gaps {
            // As in the constraint below, only the first unequal word
            // needs a sign. A later identity can still carry an IRI scope
            // when an extremum compares a live row with padding.
            if !matches!(same, Bit::Constant(false)) {
                less |= &same & less_at_width(gap, &constant(0), bits)?;
                same &= gap.is_eq(&constant(0))?;
            }
            equal.push(same.clone().into());
        }
        return Ok((less, equal));
    }
    // Setup has no values, and only the closures below read this.
    let zero = Fr::from(0);
    let first = gaps
        .iter()
        .position(|gap| gap.value().is_ok_and(|v| v != zero));
    let mut open = constant(1);
    let mut gap = constant(0);
    for (k, own) in gaps.iter().enumerate() {
        let mark = Wire::from(Bit::new_witness(cs.clone(), || Ok(first == Some(k)))?);
        open -= &mark;
        open.mul_equals(own, &constant(0))?;
        gap += mark * own;
        equal.push(open.clone());
    }
    Wire::from(Bit::new_witness(cs.clone(), || Ok(first.is_none()))?).enforce_equal(&open)?;
    let inverse = Wire::new_witness(cs, || Ok(gap.value()?.inverse().unwrap_or_default()))?;
    gap.mul_equals(&inverse, &(constant(1) - open))?;
    Ok((less_at_width(&gap, &constant(0), bits)?, equal))
}
pub(super) fn before(a: &Wire, b: &Wire) -> Result<Bit> {
    less_at_width(a, b, 250)
}
fn less_at_width(a: &Wire, b: &Wire, bits: usize) -> Result<Bit> {
    let sign = bits - 1;
    Ok(!(a - b + Fr::from(2).pow([sign as u64])).bounded_bits(bits)?[sign].clone())
}

// Compare the ranks first, if there are any, then the signed keys.
fn ranked_before(
    a: (&Wire, &[Wire]),
    b: (&Wire, &[Wire]),
    ordered: bool,
    bits: usize,
) -> Result<Bit> {
    if ordered && a.1.is_empty() {
        return small_lt(a.0, b.0);
    }
    let ranks = ordered.then(|| (a.0.clone(), b.0.clone()));
    let keys = a.1.iter().cloned().zip(b.1.iter().cloned());
    Ok(lexicographic(&ranks.into_iter().chain(keys).collect::<Vec<_>>(), bits)?.0)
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

/// Pick the live row with the smallest tuple, or none if no row is live. The
/// first of several equal rows is picked, or the last one.
///
/// The prover names the row and every live row is compared with it directly.
/// So the order of two rows never depends on the tuple of a third one, which
/// another issuer may have signed. Two tuples whose words differ by less than
/// `2^(bits - 1)` compare correctly, whatever the other rows hold.
///
/// With several credentials [`key`] keeps every sort key in a range far below
/// that, so all cuts agree on one order of the keys. Words after the keys only
/// choose among equal ones. With nested cuts, one row can still remove another
/// at each level by such words, each at most `2^249` away. [`CUTS`] such steps
/// never lead around the field.
pub(super) fn top(live: &[Bit], tuples: &[Vec<Wire>], bits: usize, last: bool) -> Result<Vec<Bit>> {
    assert_eq!(live.len(), tuples.len(), "one tuple per row");
    let cs = tuples.iter().fold(live.cs(), |cs, t| cs.or(t.cs()));
    let named = named(live, tuples, bits, last);
    let pick = |i: usize| match &cs {
        Cs::None => Ok(Bit::Constant(named.contains(&i))),
        cs => Bit::new_witness(cs.clone(), || Ok(named.contains(&i))),
    };
    let picks = (0..live.len()).map(pick).collect::<Result<Vec<_>>>()?;
    let mut best = vec![constant(0); tuples.first().map_or(0, Vec::len)];
    let mut total = constant(0);
    for ((pick, on), tuple) in picks.iter().zip(live).zip(tuples) {
        let pick = Wire::from(pick.clone());
        pick.mul_equals(&(constant(1) - Wire::from(on.clone())), &constant(0))?;
        for (b, w) in best.iter_mut().zip(tuple) {
            *b += &pick * w;
        }
        total += pick;
    }
    let none = constant(1) - &total;
    total.mul_equals(&none, &constant(0))?;
    // The number of picks up to and including the current row.
    let mut seen = constant(0);
    for ((pick, on), tuple) in picks.iter().zip(live).zip(tuples) {
        let words = tuple.iter().cloned().zip(best.iter().cloned());
        let (less, equal) = lexicographic(&words.collect::<Vec<_>>(), bits)?;
        let pick = Wire::from(pick.clone());
        // Rows on the losing side of an equal pick.
        let side = if last {
            seen.clone()
        } else {
            &total - &seen - &pick
        };
        seen += pick;
        let wrong = Wire::from(less) + side * &equal[equal.len() - 1] + &none;
        // All three are bits, so the sum is zero only if each of them is.
        wrong.mul_equals(&on.clone().into(), &constant(0))?;
    }
    Ok(picks)
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::RefCell<Option<Vec<usize>>> = const { std::cell::RefCell::new(None) };
}

const _: () = assert!(CUTS as u64 + 1 < Fr::MODULUS.0[3] >> (249 - 192));

// The row an honest prover picks. Setup has no values and reads none.
fn named(live: &[Bit], tuples: &[Vec<Wire>], bits: usize, last: bool) -> Vec<usize> {
    #[cfg(test)]
    if let Some(rows) = FORCED.with_borrow(Clone::clone) {
        return rows;
    }
    let half = Fr::from(2).pow([bits as u64 - 1]);
    let less = |a: &[Fr], b: &[Fr]| {
        let (x, y) = a.iter().zip(b).find(|(x, y)| x != y)?;
        Some((*x - y + half).into_bigint() < half.into_bigint())
    };
    let mut best: Option<(usize, Vec<Fr>)> = None;
    for (i, (on, tuple)) in live.iter().zip(tuples).enumerate() {
        if !on.value().unwrap_or(false) {
            continue;
        }
        let tuple = tuple.iter().map(|w| w.value());
        let Ok(tuple) = tuple.collect::<Result<Vec<_>>>() else {
            return vec![];
        };
        if best
            .as_ref()
            .is_none_or(|(_, b)| less(&tuple, b).unwrap_or(last))
        {
            best = Some((i, tuple));
        }
    }
    best.map(|(i, _)| i).into_iter().collect()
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
    if start == 0 && end == 1 {
        let live = rows.iter().map(|r| r.live.clone()).collect::<Vec<_>>();
        // Ranks alone are small.
        let small = ordered && keys.iter().all(Vec::is_empty);
        let tuples = rows
            .iter()
            .zip(keys)
            .map(|(r, key)| {
                let rank = ordered.then(|| r.order.clone());
                rank.into_iter().chain(key.iter().cloned()).collect()
            })
            .collect::<Vec<_>>();
        let bits = if small { COUNT_BITS } else { bits };
        for (row, pick) in rows.iter_mut().zip(top(&live, &tuples, bits, false)?) {
            row.live = pick;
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
        window(r, &rank, start, end)?;
    }
    Ok(())
}
pub(super) fn window(row: &mut Row, rank: &Wire, start: usize, end: usize) -> Result<()> {
    row.live &= !small_lt(rank, &constant(start as u64))? & small_lt(rank, &constant(end as u64))?;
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
            let less = ranked_before(
                (&r.order, &keys[i]),
                (&other.order, &keys[j]),
                ordered,
                bits,
            )?;
            ranks[j] += Wire::from(&r.live & &less);
            ranks[i] += Wire::from(&other.live & !less);
        }
    }
    Ok(ranks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_relations::gr1cs::ConstraintSystem;

    #[test]
    fn the_top_row_is_the_smallest_live_one() {
        // Two words with ties and an unused row, for each rule.
        for code in 0..4096u32 {
            let rows = [0, 1, 2].map(|i| code >> (4 * i) & 15);
            let on = rows.map(|r| r < 12);
            let words = rows.map(|r| [r / 4 % 3, r % 2]);
            for last in [false, true] {
                let expected = (0..3)
                    .filter(|&i| on[i])
                    .min_by_key(|&i| (words[i], if last { 3 - i } else { i }));
                for cs in [Cs::None, ConstraintSystem::new_ref()] {
                    if !cs.is_none() && code % 11 != 0 {
                        continue;
                    }
                    let live = on.map(|b| match &cs {
                        Cs::None => Bit::Constant(b),
                        cs => Bit::new_witness(cs.clone(), || Ok(b)).unwrap(),
                    });
                    let tuples =
                        words.map(|t| t.map(|w| alloc(&cs, u64::from(w).into()).unwrap()).to_vec());
                    let picks = top(&live, &tuples, 250, last).unwrap();
                    for (i, pick) in picks.iter().enumerate() {
                        assert_eq!(pick.value().unwrap(), expected == Some(i));
                    }
                    if cs.is_none() {
                        continue;
                    }
                    assert!(cs.is_satisfied().unwrap());
                    // No other set of rows satisfies the constraints.
                    for set in 0..8 {
                        let forced: Vec<_> = (0..3).filter(|i| set >> i & 1 == 1).collect();
                        let honest = forced == Vec::from_iter(expected);
                        assert_eq!(forced_top(on, words, last, forced), honest, "{code} {set}");
                    }
                }
            }
        }
    }

    // Repeat the check with a named row that the honest prover never picks.
    fn forced_top(on: [bool; 3], words: [[u32; 2]; 3], last: bool, rows: Vec<usize>) -> bool {
        FORCED.set(Some(rows));
        let cs = ConstraintSystem::<Fr>::new_ref();
        let live = on.map(|b| Bit::new_witness(cs.clone(), || Ok(b)).unwrap());
        let tuples = words.map(|t| t.map(|w| alloc(&cs, u64::from(w).into()).unwrap()).to_vec());
        top(&live, &tuples, 250, last).unwrap();
        FORCED.set(None);
        cs.is_satisfied().unwrap()
    }

    #[test]
    fn other_rows_cannot_reorder_two_rows() {
        let run = |words: &[Fr], row: usize| {
            FORCED.set(Some(vec![row]));
            let cs = ConstraintSystem::<Fr>::new_ref();
            let live = vec![Bit::TRUE; words.len()];
            let tuples = words
                .iter()
                .map(|w| vec![alloc(&cs, *w).unwrap()])
                .collect::<Vec<_>>();
            top(&live, &tuples, 250, false).unwrap();
            FORCED.set(None);
            cs.is_satisfied().unwrap()
        };
        // Each word is less than 2^249 below the one before it. Together they
        // go once around the field, from below the first row to above the last.
        let step = Fr::from(2).pow([249]) - Fr::from(1);
        let mut words = vec![Fr::from(5)];
        while words.len() < 25 {
            words.push(words[words.len() - 1] - step);
        }
        words.push(Fr::from(6));
        for pair in words.windows(2) {
            // Alone, the later row of each pair wins.
            assert!(run(pair, 1) && !run(pair, 0));
        }
        assert!(run(&[words[0], words[25]], 0));
        assert!(!run(&words, 25));
        // The same rows without the long way round.
        let near = [5u64, 9, 7, 8, 6].map(Fr::from);
        for row in 0..near.len() {
            assert_eq!(run(&near, row), row == 0);
        }
    }

    #[test]
    fn the_first_difference_decides_and_is_unique() {
        let words = |cs: &Cs, v: [u64; 3]| v.map(|v| alloc(cs, v.into()).unwrap());
        for code in 0..729u64 {
            let digit = |i: u32| code / 3u64.pow(i) % 3;
            let (a, b) = ([0, 1, 2].map(digit), [3, 4, 5].map(digit));
            for cs in [Cs::None, ConstraintSystem::new_ref()] {
                let pairs = words(&cs, a).into_iter().zip(words(&cs, b));
                let (less, equal) = lexicographic(&pairs.collect::<Vec<_>>(), 250).unwrap();
                assert_eq!(less.value().unwrap(), a < b);
                for (k, equal) in equal.iter().enumerate() {
                    assert_eq!(equal.value().unwrap(), Fr::from(a[..k] == b[..k]));
                }
                if cs.is_none() {
                    continue;
                }
                assert!(cs.is_satisfied().unwrap());
                // The inverse of a zero difference is free and unused.
                if code % 13 == 0 && a != b {
                    crate::r1cs::each_witness_is_bound(&cs, 6);
                }
            }
        }
        // A difference beyond the width has no sign.
        let cs = ConstraintSystem::new_ref();
        let far = Fr::from(2).pow([249]);
        let pairs = [(0, 0), (1, 0)].map(|(k, b)| {
            let a = if k == 1 { far } else { Fr::from(7) };
            let b = if k == 1 { Fr::from(b) } else { Fr::from(7) };
            (alloc(&cs, a).unwrap(), alloc(&cs, b).unwrap())
        });
        let _ = lexicographic(&pairs, 250).unwrap();
        assert!(!cs.is_satisfied().unwrap());
    }
}
