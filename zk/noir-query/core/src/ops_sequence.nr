//! Private ORDER BY over authenticated input rows. All occurrences, including
//! those removed by projection, DISTINCT or slicing, participate in the proof.
use crate::table::{TermCell, Table, check_table, equal_cell, equal_row, same_row, empty, append, unbound};
use crate::suite_entry::BoundedTermOpening;
use crate::suite_constants::{DT_DECIMAL, DT_DATE, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_LANGSTRING};
use crate::ops_closed_numeric::{PREFIX, OFFSET};
use std::collections::bounded_vec::BoundedVec;

pub struct Key {
    pub column: u32,
    pub absolute: bool,
    pub descending: bool,
}

pub(crate) fn check_read<let L: u32>(c: TermCell, raw: BoundedTermOpening<L, 64, 16>) {
    let term = crate::suite_entry::open_bounded_cell(raw, c.scope);
    let opened = TermCell {
        bound: term.bound(), kind: term.kind(), enc: term.identity(), key_class: term.key_class(),
        key: term.key(), dt: term.datatype(), lang: term.language(), scope: term.credential(),
    };
    assert(equal_cell(c, opened), "sequence lexical opening");
}

// Kind-first literal order as in sparq-substrate. Scalar keys are derived from
// lexical preimages. No ordering decision trusts an issuer-supplied key alone.
struct Scalar { rank: u8, value: Field, local: bool, lexical: bool }

fn scalar<let L: u32>(c: TermCell, raw: BoundedTermOpening<L, 64, 16>, absolute: bool) -> Scalar {
    check_read(c, raw);
    let text = BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len);
    let integer = crate::term_key::integer_datatype(c.dt);
    let decimal = integer | (c.dt == DT_DECIMAL);
    let temporal = (c.dt == DT_DATE) | (c.dt == DT_DATETIME);
    let mut class: u8 = 0;
    let mut value: Field = 0;
    if decimal | temporal | (c.dt == DT_BOOLEAN) {
        let (tag, key) = if decimal {
            crate::term_key::decimal(text, c.dt, integer)
        } else if temporal {
            crate::term_key::temporal(text, c.dt == DT_DATE)
        } else {
            crate::term_key::recompute(text, DT_BOOLEAN)
        };
        class = tag;
        value = key - tag as Field * PREFIX;
    }
    let mut rank: u8 = if !c.bound { 0 } else if c.kind == 2 { 1 }
        else if c.kind == 1 { 2 } else if class == 1 { 3 }
        else if c.dt == DT_BOOLEAN { 4 } else if (class == 3) | (class == 4) { 5 }
        else if class == 8 { 6 } else if c.dt == DT_STRING { 7 }
        else if c.dt == DT_LANGSTRING { 8 } else { 9 };
    if absolute {
        // The suite encodes exact keys at scale 10^18 with a 2^239 bias.
        // Reflecting around it also handles i64::MIN without signed overflow.
        if rank == 3 {
            if value.lt(OFFSET) { value = OFFSET + (OFFSET - value); }
        } else {
            rank = 0;
        }
    }
    Scalar { rank, value, local: class == 4,
        lexical: (rank == 1) | (rank == 2) | (rank >= 7) | ((rank == 4) & (class == 0)) }
}

fn compare<let L: u32>(a: Scalar, b: Scalar, x: BoundedTermOpening<L, 64, 16>,
    y: BoundedTermOpening<L, 64, 16>) -> (bool, bool) {
    let mut before = a.rank < b.rank;
    let mut tied = a.rank == b.rank;
    if tied & (a.rank != 0) {
        if a.lexical | b.lexical {
            // Zero padding is constrained in open_bounded_cell. Length
            // distinguishes a prefix from that prefix followed by NUL.
            for j in 0..L {
                before = before | (tied & (x.lexical[j] < y.lexical[j]));
                tied = tied & (x.lexical[j] == y.lexical[j]);
            }
            before = before | (tied & (x.lexical_len < y.lexical_len));
            tied = tied & (x.lexical_len == y.lexical_len);
        } else {
            before = a.value.lt(b.value) | ((a.value == b.value) & a.local & !b.local);
            tied = (a.value == b.value) & (a.local == b.local);
        }
    }
    (before, tied)
}

pub fn ordered<let A: u32, let V: u32, let R: u32, let W: u32, let L: u32, let K: u32>(
    input: Table<A,V>, permutation: [u32; A], reads: [[BoundedTermOpening<L,64,16>; K]; A],
    keys: [Key; K], columns: [u32; W], distinct: bool, offset: u32, limit: u32,
    sequence: bool, out: Table<R,W>,
) {
    check_table(input);
    let mut seen = [false; A];
    let mut previous = [Scalar { rank: 0, value: 0, local: false, lexical: false }; K];
    let mut projected = [[unbound(); W]; A];
    let mut position: u32 = 0;
    let mut expected: Table<R,W> = empty();
    for i in 0..A {
        let index = permutation[i];
        let active = i < input.len;
        assert(index < A, "sequence index");
        assert(if active { index < input.len } else { index == i }, "sequence domain");
        assert(!seen[index], "sequence duplicate index");
        seen[index] = true;
        let row = input.rows[index];
        let mut tied = true;
        let mut before = false;
        for k in 0..K {
            let key = keys[k];
            let c = crate::ops_closed_common::get(row, key.column);
            let current = scalar(c, reads[i][k], key.absolute);
            if i > 0 {
                let (lt, eq) = compare(previous[k], current, reads[i-1][k], reads[i][k]);
                before = before | (tied & if key.descending { !lt & !eq } else { lt });
                tied = tied & eq;
            }
            previous[k] = current;
        }
        if i > 0 {
            assert(!active | before | (tied & (permutation[i-1] < index)), "sequence inversion");
        }
        projected[i] = crate::ops_closed_common::project_row(row, columns);
        let mut keep = active;
        if distinct {
            for j in 0..A {
                if j < i { keep = keep & !same_row(projected[i], projected[j]); }
            }
        }
        let skip = position < offset;
        let take = keep & !skip & (expected.len < limit);
        expected = append(expected, projected[i], take);
        position = position + keep as u32;
    }
    if sequence {
        assert(expected.len == out.len, "sequence length");
        for i in 0..R { assert(equal_row(expected.rows[i], out.rows[i]), "sequence output"); }
    } else {
        crate::table::assert_canonicalized(expected, out);
    }
}
