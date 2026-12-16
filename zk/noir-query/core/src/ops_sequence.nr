//! Private ORDER BY over authenticated input rows. All occurrences, including
//! those removed by projection, DISTINCT or slicing, participate in the proof.
use crate::table::{TermCell, Table, check_table, equal_cell, equal_row, same_row, empty, append, unbound};
use crate::suite_entry::BoundedTermOpening;
use crate::ops_core_suite::table_cell;
use crate::suite_constants::{DT_DECIMAL, DT_DATE, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_LANGSTRING};
use crate::suite_constants::{DT_FLOAT, DT_DOUBLE, CLASS_NONE};
use crate::ops_closed_numeric::PREFIX;
use crate::ops_sequence_numeric as numeric;
use std::collections::bounded_vec::BoundedVec;

pub struct Key {
    pub column: u32,
    pub absolute: bool,
    pub descending: bool,
}

pub(crate) fn check_read<let L: u32>(c: TermCell, raw: BoundedTermOpening<L, 64, 16>) {
    let opened = table_cell(crate::suite_entry::open_bounded_cell(raw, c.scope));
    assert(equal_cell(c, opened), "sequence lexical opening");
}

// Kind-first literal order as in sparq-substrate. Scalar keys are derived from
// lexical preimages. No ordering decision trusts an issuer-supplied key alone.
struct Scalar {
    rank: u8,
    value: Field,
    local: bool,
    lexical: bool,
    number: numeric::Number,
}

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
    let floating = (c.dt == DT_FLOAT) | (c.dt == DT_DOUBLE);
    let (is_numeric, number) = if floating | (decimal & (class != CLASS_NONE)) {
        let parts = crate::term_float::parts(text);
        if floating {
            numeric::ieee(parts, c.dt == DT_FLOAT, absolute, c.key_class, c.key)
        } else {
            numeric::exact(parts, absolute)
        }
    } else { (false, numeric::empty()) };
    let rank: u8 = if !c.bound | (absolute & !is_numeric) { 0 } else if c.kind == 2 { 1 }
        else if c.kind == 1 { 2 } else if is_numeric { 3 }
        else if c.dt == DT_BOOLEAN { 4 } else if (class == 3) | (class == 4) { 5 }
        else if class == 8 { 6 } else if c.dt == DT_STRING { 7 }
        else if c.dt == DT_LANGSTRING { 8 } else { 9 };
    Scalar { rank, value, number, local: class == 4,
        lexical: (rank == 1) | (rank == 2) | (rank >= 7) | ((rank == 4) & (class == 0)) }
}

fn compare<let L: u32>(a: Scalar, b: Scalar, x: BoundedTermOpening<L, 64, 16>,
    y: BoundedTermOpening<L, 64, 16>) -> (bool, bool) {
    let mut before = a.rank < b.rank;
    let mut tied = a.rank == b.rank;
    if tied & (a.rank != 0) {
        if a.rank == 3 {
            let (lt, eq) = numeric::compare(a.number, b.number);
            before = lt;
            tied = eq;
        } else if a.lexical | b.lexical {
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
    let mut previous = [Scalar { rank: 0, value: 0, local: false, lexical: false, number: numeric::empty() }; K];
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

fn iri_opening(last: u8) -> BoundedTermOpening<256,64,16> {
    let mut lexical = [97; 256];
    for i in 0..4 { lexical[i] = "urn:".as_bytes()[i]; }
    lexical[255] = last;
    BoundedTermOpening {
        bound: true, kind: 1, lexical, lexical_len: 256, datatype: [0; 64],
        datatype_len: 0, language: [0; 16], language_len: 0, key: [0; 31],
    }
}

fn id(n: u32) -> TermCell {
    TermCell { bound: true, kind: 1, enc: n as Field, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}

#[test]
fn order_profile_hidden_iri_slice() {
    let a = iri_opening(97);
    let b = iri_opening(98);
    let first = table_cell(crate::suite_entry::open_bounded_cell(a, 0));
    let last = table_cell(crate::suite_entry::open_bounded_cell(b, 0));
    let mut input = empty::<64,2>();
    let mut permutation = [0;64];
    let mut reads = [[a];64];
    let mut out = empty::<64,1>();
    for i in 0..64 {
        input = append(input, [id(i+1), if i < 32 { first } else { last }], true);
        permutation[i] = (i + 32) % 64;
        if i < 32 { reads[i] = [b]; }
        if (i > 0) & (i < 63) { out = append(out, [id(permutation[i]+1)], true); }
    }
    ordered(input, permutation, reads, [Key { column: 1, absolute: false, descending: true }],
        [0], false, 1, 62, true, out);
}

fn private_pair(order: [u32;2], bytes: [u8;2]) {
    let first = table_cell(crate::suite_entry::open_bounded_cell(iri_opening(97), 0));
    let last = table_cell(crate::suite_entry::open_bounded_cell(iri_opening(98), 0));
    let input = Table { len: 2, rows: [[id(1), first], [id(2), last]] };
    let out = Table { len: 2, rows: [[id(order[0]+1)], [id(order[1]+1)]] };
    ordered(input, order, [[iri_opening(bytes[0])], [iri_opening(bytes[1])]],
        [Key { column: 1, absolute: false, descending: false }], [0], false, 0, 2, true, out);
}

#[test(should_fail_with = "sequence inversion")]
fn order_profile_reject_inversion() { private_pair([1,0], [98,97]); }

#[test(should_fail_with = "sequence duplicate index")]
fn order_profile_reject_duplicate() { private_pair([0,0], [97,97]); }

#[test(should_fail_with = "sequence lexical opening")]
fn order_profile_reject_substituted_key() { private_pair([1,0], [97,98]); }

fn typed<let L: u32, let D: u32>(lexical: [u8; L], datatype: [u8; D], dt: Field, absolute: bool) -> Scalar {
    let (_, key) = crate::term_key::recompute(BoundedVec::from_parts_unchecked(lexical, L), dt);
    let be = key.to_be_bytes::<32>();
    let mut raw = BoundedTermOpening {
        bound: true, kind: 3, lexical, lexical_len: L, datatype: [0; 64],
        datatype_len: D, language: [0; 16], language_len: 0, key: [0; 31],
    };
    for i in 0..D { raw.datatype[i] = datatype[i]; }
    for i in 0..31 { raw.key[i] = be[i+1]; }
    scalar(table_cell(crate::suite_entry::open_bounded_cell(raw, 0)), raw, absolute)
}

#[test]
fn order_profile_numeric_and_time() {
    let minimum = typed("-9223372036854775808".as_bytes(), "http://www.w3.org/2001/XMLSchema#integer".as_bytes(),
        crate::suite_constants::DT_INTEGER, true);
    let fraction = typed("123456789.123456789".as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(),
        DT_DECIMAL, false);
    let neighbour = typed("123456789.123456788".as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(),
        DT_DECIMAL, false);
    assert((minimum.rank == 3) & (fraction.rank == 3) & (neighbour.rank == 3));
    assert(numeric::compare(fraction.number, minimum.number).0);
    assert(numeric::compare(neighbour.number, fraction.number).0);
    let dt = "http://www.w3.org/2001/XMLSchema#dateTime".as_bytes();
    let zoned = typed("2024-01-02T05:45:00.001+05:45".as_bytes(), dt, DT_DATETIME, false);
    let utc = typed("2024-01-02T00:00:00.002Z".as_bytes(), dt, DT_DATETIME, false);
    let local = typed("2024-01-02T00:00:00.001".as_bytes(), dt, DT_DATETIME, false);
    assert((zoned.rank == 5) & !zoned.local & local.local);
    assert((local.value == zoned.value) & zoned.value.lt(utc.value));
}
