//! Private ORDER BY over authenticated input rows. All occurrences, including
//! those removed by projection, DISTINCT or slicing, participate in the proof.
use crate::table::{TermCell, Table, check_table, equal_row, same_row, empty, append, unbound};
use crate::suite_entry::BoundedTermOpening;
use crate::ops_core_suite::table_cell;
use crate::ops_term_order::{Split, canonical, plain, split_lexical, tags, valid_string};
use crate::suite_constants::{DT_DECIMAL, DT_DATE, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_LANGSTRING};
use crate::suite_constants::{DT_FLOAT, DT_DOUBLE, CLASS_NONE, KIND_BLANK_NODE};
use crate::ops_closed_numeric::PREFIX;
use crate::ops_sequence_numeric as numeric;
use std::collections::bounded_vec::BoundedVec;

/// A sort key over one of the opened columns, or past the last of them for a
/// constant and for a variable without a column.
pub struct Key {
    pub column: u32,
    pub absolute: bool,
    pub descending: bool,
}

// Value order: unbound, blank nodes, IRIs, then literals. These are numbers
// except NaN, valid strings, booleans, dateTimes, dates and language-tagged
// strings. All others follow in canonical term order. Scalar keys are derived
// from preimages. No ordering decision trusts an issuer-supplied key alone.
pub(crate) struct Scalar {
    rank: u8,
    pub(crate) cell: TermCell,
    value: Field,
    fraction: u32,
    digits: u32,
    number: numeric::Number,
    /// A valid date or dateTime outside the timeline, which has no position.
    pub(crate) beyond: bool,
}

global NUMBER: u8 = 3;
global STRING: u8 = 4;
global DATETIME: u8 = 6;
global TAGGED: u8 = 8;
global OTHER: u8 = 9;

pub(crate) fn scalar<let L: u32, let D: u32, let G: u32>(
    c: TermCell, raw: BoundedTermOpening<L, D, G>, absolute: bool,
) -> Scalar {
    let text = BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len);
    let integer = crate::term_key::integer_datatype(c.dt);
    let decimal = integer | (c.dt == DT_DECIMAL);
    let date = c.dt == DT_DATE;
    let mut fraction = 0;
    let mut digits = 0;
    let mut valid_time = false;
    let mut beyond = false;
    let mut class: u8 = 0;
    let mut value: Field = 0;
    if date | (c.dt == DT_DATETIME) {
        let time = crate::ops_calendar::moment(text, date, false);
        // ABS ignores a calendar value. Any other key needs its instant.
        beyond = time.beyond & !absolute;
        valid_time = time.valid;
        value = time.second as Field;
        fraction = time.fraction;
        digits = if time.end > time.fraction {time.end - time.fraction} else {0};
    } else if decimal | (c.dt == DT_BOOLEAN) {
        let (tag, key) = if decimal {
            crate::term_key::decimal(text, c.dt, integer)
        } else {
            crate::term_key::recompute(text, DT_BOOLEAN)
        };
        if decimal {
            assert(key == c.key, "numeric key differs from lexical form");
        } else {
            assert(key == c.key, "boolean key differs from lexical form");
        }
        class = tag;
        value = key - tag as Field * PREFIX;
    }
    let floating = (c.dt == DT_FLOAT) | (c.dt == DT_DOUBLE);
    let (is_numeric, nan, number) = if floating | (decimal & (class != CLASS_NONE)) {
        let parts = crate::term_float::parts(text);
        numeric::parse(parts, floating, c.dt == DT_FLOAT, absolute, c.key_class, c.key)
    } else { (false, false, numeric::empty()) };
    let rank: u8 = if !c.bound | beyond | (absolute & !is_numeric & !nan) { 0 }
        else if c.kind == KIND_BLANK_NODE { 1 }
        else if c.kind == 1 { 2 } else if is_numeric { NUMBER }
        else if (c.dt == DT_STRING) & valid_string(raw.lexical, raw.lexical_len) { STRING }
        else if (c.dt == DT_BOOLEAN) & (class != CLASS_NONE) { 5 }
        else if valid_time & !date { DATETIME }
        else if valid_time { 7 }
        else if c.dt == DT_LANGSTRING { TAGGED } else { OTHER };
    Scalar { rank, cell: c, value, number, fraction, digits, beyond }
}

fn fractional_digit<let L: u32, let D: u32, let G: u32>(s: Scalar, raw: BoundedTermOpening<L, D, G>, i: u32) -> u8 {
    if i < s.digits {
        let index = s.fraction + i;
        assert((index < raw.lexical_len) & (index < L), "fraction index");
        raw.lexical[index]
    } else { 48 }
}

pub(crate) fn lexical_order<let L: u32, let D: u32, let G: u32>(
    x: BoundedTermOpening<L,D,G>, y: BoundedTermOpening<L,D,G>,
) -> (bool, bool) {
    crate::expr_compare::string_order(
        crate::expr_core::StringLane { bytes: x.lexical, len: x.lexical_len, lang: 0 },
        crate::expr_core::StringLane { bytes: y.lexical, len: y.lexical_len, lang: 0 },
    )
}

// Bind each active occurrence exactly once, with identity on the padding.
pub(crate) fn check_permutation<let A: u32>(len: u32, permutation: [u32; A]) {
    assert(len <= A, "sequence length");
    let mut seen = [false; A];
    for i in 0..A {
        let index = permutation[i];
        assert(index < A, "sequence index");
        assert(if i < len { index < len } else { index == i }, "sequence domain");
        assert(!seen[index], "sequence duplicate index");
        seen[index] = true;
    }
}

pub(crate) fn permuted<let A: u32, let V: u32>(
    input: Table<A,V>, permutation: [u32; A],
) -> Table<A,V> {
    check_permutation(input.len, permutation);
    let mut result = input;
    for i in 0..A { result.rows[i] = input.rows[permutation[i]]; }
    result
}

/// Value order of two keys whose lexical forms `s` splits.
pub(crate) fn compare<let L: u32, let D: u32, let G: u32>(a: Scalar, b: Scalar, x: BoundedTermOpening<L, D, G>,
    y: BoundedTermOpening<L, D, G>, s: Split) -> (bool, bool) {
    let mut before = a.rank < b.rank;
    let mut tied = a.rank == b.rank;
    // Neither blank labels nor their scopes have an order.
    if tied & (a.rank > 1) {
        if a.rank == NUMBER {
            let (lt, eq) = numeric::compare(a.number, b.number);
            before = lt;
            tied = eq;
        } else if a.rank == OTHER {
            let (lt, eq) = canonical(a.cell, b.cell, x, y, s);
            before = lt;
            tied = eq;
        } else if (a.rank == 2) | (a.rank == STRING) | (a.rank == TAGGED) {
            let (lt, eq) = plain(s);
            before = lt;
            tied = eq;
            if eq & (a.rank == TAGGED) {
                let (lt, eq) = tags(x, y);
                before = lt;
                tied = eq;
            }
        } else {
            before = a.value.lt(b.value);
            tied = a.value == b.value;
            if a.rank == DATETIME {
                // Compare decimal fractions padded on the right with zeroes.
                for i in 0..L {
                    let u = fractional_digit(a, x, i);
                    let v = fractional_digit(b, y, i);
                    before = before | (tied & (u < v));
                    tied = tied & (u == v);
                }
            }
        }
    }
    (before, tied)
}

// A blank node has no spelling in any order.
fn spelled(c: TermCell) -> TermCell {
    if c.kind == KIND_BLANK_NODE { unbound() } else { c }
}

/// Rows in the order of the keys. Ties follow the projected columns in
/// canonical term order and then in cell order. `opened` lists every input
/// column of the keys and of the projection, whose entries index that list.
pub fn ordered<let A: u32, let V: u32, let R: u32, let W: u32, let L: u32, let K: u32,
    let D: u32, let G: u32, let C: u32>(
    input: Table<A,V>, permutation: [u32; A], reads: [[BoundedTermOpening<L,D,G>; C]; A], opened: [u32; C],
    keys: [Key; K], columns: [u32; W], distinct: bool, offset: u32, limit: u32,
    sequence: bool, out: Table<R,W>,
) {
    check_table(input);
    let sorted = permuted(input, permutation);
    let mut last_cells = [unbound(); C];
    let mut last_keys: [Scalar; K] = std::mem::zeroed();
    let mut projected = [[unbound(); W]; A];
    let mut position: u32 = 0;
    let mut expected: Table<R,W> = empty();
    for i in 0..A {
        let index = permutation[i];
        let active = i < input.len;
        let cells = crate::ops_closed_common::project_row(sorted.rows[i], opened);
        let mut splits: [Split; C] = std::mem::zeroed();
        for c in 0..C {
            crate::ops_lexical::check_read(spelled(cells[c]), reads[i][c]);
            if i > 0 { splits[c] = split_lexical(reads[i-1][c], reads[i][c]); }
        }
        let mut tied = true;
        let mut before = false;
        for k in 0..K {
            let key = keys[k];
            assert(key.column <= C, "sequence key");
            if key.column < C {
                let c = key.column;
                let current = scalar(cells[c], reads[i][c], key.absolute);
                assert(!current.beyond, "calendar range");
                if i > 0 {
                    let (lt, eq) = compare(last_keys[k], current, reads[i-1][c], reads[i][c], splits[c]);
                    before = before | (tied & if key.descending { !lt & !eq } else { lt });
                    tied = tied & eq;
                }
                last_keys[k] = current;
            }
        }
        for w in 0..W {
            let c = columns[w];
            assert(c <= C, "sequence column");
            if c < C {
                if i > 0 {
                    let (lt, eq) = canonical(last_cells[c], cells[c], reads[i-1][c], reads[i][c], splits[c]);
                    before = before | (tied & lt);
                    tied = tied & eq;
                }
                projected[i][w] = cells[c];
            }
        }
        last_cells = cells;
        if i > 0 {
            // What is left differs in blank nodes only.
            let identity = crate::table::row_less(projected[i-1], projected[i])
                | (same_row(projected[i-1], projected[i]) & (permutation[i-1] < index));
            assert(!active | before | (tied & identity), "sequence inversion");
        }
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

// A blank node, which cell order alone can tell from another.
fn id(n: u32) -> TermCell {
    TermCell { bound: true, kind: 2, enc: n as Field, key_class: 0, key: 0, dt: 0, lang: 0, scope: 1 }
}

fn no_read() -> BoundedTermOpening<256,64,16> { std::mem::zeroed() }

#[test]
fn order_profile_hidden_iri_slice() {
    let a = iri_opening(97);
    let b = iri_opening(98);
    let first = table_cell(crate::suite_entry::open_bounded_cell(a, 0));
    let last = table_cell(crate::suite_entry::open_bounded_cell(b, 0));
    let mut input = empty::<66,2>();
    let mut permutation = [0;66];
    let mut reads = [[a, no_read()];66];
    for i in 0..66 {
        input = append(input, [id(i+1), if i < 33 { first } else { last }], true);
        permutation[i] = (i + 33) % 66;
        if i < 33 { reads[i] = [b, no_read()]; }
    }
    // The high-key run has ids 34..66, the low-key run 1..33.
    // OFFSET removes id 34 and LIMIT removes id 33.
    let mut out = empty::<64,1>();
    for i in 0..32 { out = append(out, [id(35 + i)], true); }
    for i in 0..32 { out = append(out, [id(1 + i)], true); }
    ordered(input, permutation, reads, [1, 0], [Key { column: 0, absolute: false, descending: true }],
        [1], false, 1, 64, true, out);
}

fn private_pair(order: [u32;2], bytes: [u8;2]) {
    let first = table_cell(crate::suite_entry::open_bounded_cell(iri_opening(97), 0));
    let last = table_cell(crate::suite_entry::open_bounded_cell(iri_opening(98), 0));
    let input = Table { len: 2, rows: [[id(1), first], [id(2), last]] };
    let out = Table { len: 2, rows: [[id(order[0]+1)], [id(order[1]+1)]] };
    ordered(input, order, [[iri_opening(bytes[0]), no_read()], [iri_opening(bytes[1]), no_read()]], [1, 0],
        [Key { column: 0, absolute: false, descending: false }], [1], false, 0, 2, true, out);
}

#[test(should_fail_with = "sequence inversion")]
fn order_profile_reject_inversion() { private_pair([1,0], [98,97]); }

#[test(should_fail_with = "sequence duplicate index")]
fn order_profile_reject_duplicate() { private_pair([0,0], [97,97]); }

#[test(should_fail_with = "lexical opening differs from input cell")]
fn order_profile_reject_substituted_key() { private_pair([1,0], [97,98]); }

fn test_opening<let L: u32, let D: u32>(
    lexical: [u8; L], len: u32, datatype: [u8; D], dt: Field,
) -> BoundedTermOpening<L, 64, 16> {
    let (_, key) = crate::term_key::recompute(BoundedVec::from_parts_unchecked(lexical, len), dt);
    let be = key.to_be_bytes::<32>();
    let mut raw = BoundedTermOpening {
        bound: true, kind: 3, lexical, lexical_len: len, datatype: [0; 64],
        datatype_len: D, language: [0; 16], language_len: 0, key: [0; 31],
    };
    for i in 0..D { raw.datatype[i] = datatype[i]; }
    for i in 0..31 { raw.key[i] = be[i+1]; }
    raw
}

#[test(should_fail_with = "sequence inversion")]
fn order_review_reject_rotated_booleans() {
    let dt = "http://www.w3.org/2001/XMLSchema#boolean".as_bytes();
    let reads = [
        [test_opening([102,0,0,0,0], 1, dt, DT_BOOLEAN), std::mem::zeroed()],
        [test_opening("false".as_bytes(), 5, dt, DT_BOOLEAN), std::mem::zeroed()],
        [test_opening([49,0,0,0,0], 1, dt, DT_BOOLEAN), std::mem::zeroed()],
    ];
    let mut input = empty::<3,2>();
    for i in 0..3 {
        let cell = table_cell(crate::suite_entry::open_bounded_cell(reads[i][0], 0));
        input = append(input, [id(i+1), cell], true);
    }
    // "f" < "false" < "1" was locally sorted under the mixed rule.
    ordered(input, [0,1,2], reads, [1, 0], [Key { column: 0, absolute: false, descending: false }],
        [1], false, 0, 1, true, Table { len: 1, rows: [[id(1)]] });
}

#[test(should_fail_with = "sequence inversion")]
fn order_review_reject_hidden_tie_break() {
    let input = Table { len: 2, rows: [[id(1),id(4)], [id(2),id(3)]] };
    let reads: [[BoundedTermOpening<1,1,1>;1];2] = std::mem::zeroed();
    // An absent key ties. The unprojected first column cannot pick id(4).
    ordered(input, [0,1], reads, [1], [Key { column: 1, absolute: false, descending: false }],
        [0], false, 0, 1, true, Table { len: 1, rows: [[id(4)]] });
}

// Rows that tie in a key follow the spelling of the projected column.
fn tied_pair(order: [u32;2]) {
    let raw = [iri_opening(97), iri_opening(98)];
    let mut cells = [unbound(); 2];
    for i in 0..2 { cells[i] = table_cell(crate::suite_entry::open_bounded_cell(raw[i], 0)); }
    let input = crate::table::canonicalize(Table { len: 2, rows: [[cells[0]], [cells[1]]] });
    let first = crate::table::same_term(input.rows[0][0], cells[0]);
    let at = |i: u32| if first { order[i] } else { 1 - order[i] };
    let out = Table { len: 2, rows: [[cells[order[0]]], [cells[order[1]]]] };
    ordered(input, [at(0), at(1)], [[raw[order[0]]], [raw[order[1]]]], [0],
        [Key { column: 1, absolute: false, descending: true }], [0], false, 0, 2, true, out);
}

#[test]
fn order_ties_follow_canonical_term_order() { tied_pair([0,1]); }

#[test(should_fail_with = "sequence inversion")]
fn order_ties_reject_another_spelling_order() { tied_pair([1,0]); }

#[test(should_fail_with = "concat member order")]
fn order_review_reject_hidden_member_order() {
    let dt = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    let z = test_opening([122], 1, dt, DT_STRING);
    let a = test_opening([97], 1, dt, DT_STRING);
    let first = table_cell(crate::suite_entry::open_bounded_cell(z, 0));
    let last = table_cell(crate::suite_entry::open_bounded_cell(a, 0));
    let input = Table { len: 2, rows: [[id(1),first], [id(2),last]] };
    let unit = Table { len: 1, rows: [[unbound()]] };
    crate::ops_concat::concat(input, unit, [], 1, false, [32], false, [0,1], [z,a], unit);
}

fn typed<let L: u32, let D: u32>(lexical: [u8; L], datatype: [u8; D], dt: Field, absolute: bool) -> (Scalar, BoundedTermOpening<L, 64, 16>) {
    let raw = test_opening(lexical, L, datatype, dt);
    (scalar(table_cell(crate::suite_entry::open_bounded_cell(raw, 0)), raw, absolute), raw)
}

#[test]
fn order_profile_numeric_and_time() {
    let (minimum, _) = typed("-9223372036854775808".as_bytes(), "http://www.w3.org/2001/XMLSchema#integer".as_bytes(),
        crate::suite_constants::DT_INTEGER, true);
    let (fraction, _) = typed("123456789.123456789".as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(),
        DT_DECIMAL, false);
    let (neighbour, _) = typed("123456789.123456788".as_bytes(), "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(),
        DT_DECIMAL, false);
    assert((minimum.rank == NUMBER) & (fraction.rank == NUMBER) & (neighbour.rank == NUMBER));
    assert(numeric::compare(fraction.number, minimum.number).0);
    assert(numeric::compare(neighbour.number, fraction.number).0);
    let dt = "http://www.w3.org/2001/XMLSchema#dateTime".as_bytes();
    let (zoned, a) = typed("2024-01-02T05:45:00.001+05:45".as_bytes(), dt, DT_DATETIME, false);
    let (utc, b) = typed("2024-01-02T00:00:00.002+00:00".as_bytes(), dt, DT_DATETIME, false);
    assert((zoned.rank == DATETIME) & (zoned.value == utc.value));
    assert(compare(zoned, utc, a, b, split_lexical(a, b)).0, "fractional time order");
    // A dateTime without a timezone is read in UTC.
    let (local, a) = typed("2024-01-02T00:00:00.0020".as_bytes(), dt, DT_DATETIME, false);
    let (utc, b) = typed("2024-01-02T00:00:00.002Z".as_bytes(), dt, DT_DATETIME, false);
    assert(compare(local, utc, a, b, split_lexical(a, b)).1, "UTC by default");
    // A dateTimeStamp is ordered by its spelling, whatever its year.
    let stamp = "http://www.w3.org/2001/XMLSchema#dateTimeStamp".as_bytes();
    let name = crate::term_ids::datatype(BoundedVec::<u8, 46>::from_array(stamp));
    let (far, _) = typed("999999999999-01-01T00:00:00Z".as_bytes(), stamp, name, false);
    assert(far.rank == OTHER);
}

#[test]
fn order_profile_time_boundaries() {
    let instant = |s: [u8; 28]| crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(s), false, false);
    let last = instant("292277026596-12-04T15:30:07Z".as_bytes());
    assert(last.valid & (last.second == 0xffffffffffffffff));
    let late = instant("292277026596-12-04T15:30:08Z".as_bytes());
    assert(!late.valid & late.beyond & !last.beyond);
    let bad = instant("292277026596-13-04T15:30:08Z".as_bytes());
    assert(!bad.valid & !bad.beyond);
    // Whole seconds must fit before AND after applying the timezone.
    let overflow = "292277026596-12-04T15:30:07-00:01".as_bytes();
    assert(!crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(overflow), false, false).valid);
    let early = "-292277022657-01-27T08:29:52Z".as_bytes();
    assert(!crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(early), false, false).valid);
    let first = "-292277022657-01-28T00:00:00Z".as_bytes();
    let next = crate::ops_calendar::moment(BoundedVec::<u8, 64>::from_array(first), false, false);
    assert(next.valid & (next.second == 55808));
}

fn joined_numbers(second: u32) {
    let dt = "http://www.w3.org/2001/XMLSchema#integer".as_bytes();
    let raw = |digit: u8| {
        let mut bytes = [0; 65];
        bytes[0] = digit;
        test_opening(bytes, 1, dt, crate::suite_constants::DT_INTEGER)
    };
    let a = raw(49);
    let b = raw(50);
    let one = table_cell(crate::suite_entry::open_bounded_cell(a, 0));
    let two = table_cell(crate::suite_entry::open_bounded_cell(b, 0));
    let source = Table { len: 2, rows: [[one], [two]] };
    let joined = Table { len: 3, rows: [[one], [one], [two], [unbound()]] };
    let pairs = [[0,0], [1,second], [2,1], [0,0]];
    let opened = crate::ops_lexical::open(source, 0, [a,b]);
    let (_, data) = crate::ops_number::joined(opened, joined, 0, pairs, 1);
    assert(data[0].valid & data[1].valid & data[2].valid & !data[3].valid);
    assert_eq(data[0].number.magnitude + data[1].number.magnitude + data[2].number.magnitude, 4);
}

#[test]
fn order_review_joined_operands_preserve_multiplicity() { joined_numbers(0); }
#[test(should_fail_with = "numeric join index")]
fn order_review_joined_operand_index() { joined_numbers(2); }
#[test(should_fail_with = "numeric join operand")]
fn order_review_joined_operand_substitution() { joined_numbers(1); }

#[test]
fn order_review_extreme_exponents_and_invalid_ieee() {
    let dt = "http://www.w3.org/2001/XMLSchema#double".as_bytes();
    let (huge, _) = typed("1E+99999".as_bytes(), dt, DT_DOUBLE, false);
    let (tiny, _) = typed("-1e-9999".as_bytes(), dt, DT_DOUBLE, false);
    let (one, _) = typed("1.0e+000".as_bytes(), dt, DT_DOUBLE, false);
    let (bad, _) = typed("-1E++020".as_bytes(), dt, DT_DOUBLE, false);
    assert((huge.rank == NUMBER) & (tiny.rank == NUMBER) & (one.rank == NUMBER) & (bad.rank == OTHER));
    let (nan, _) = typed("NaN".as_bytes(), dt, DT_DOUBLE, false);
    let (absolute, _) = typed("NaN".as_bytes(), dt, DT_DOUBLE, true);
    assert((nan.rank == OTHER) & (absolute.rank == OTHER));
    assert(numeric::compare(tiny.number, one.number).0);
    assert(numeric::compare(one.number, huge.number).0);
}

pub(crate) fn far_key(absolute: bool) -> Scalar {
    let dt = "http://www.w3.org/2001/XMLSchema#date".as_bytes();
    let text = "999999999999-01-01".as_bytes();
    let mut raw = crate::ops_core_profile::empty::<65>();
    raw.bound = true;
    raw.kind = 3;
    for i in 0..text.len() { raw.lexical[i] = text[i]; }
    raw.lexical_len = text.len();
    for i in 0..dt.len() { raw.datatype[i] = dt[i]; }
    raw.datatype_len = dt.len();
    raw.key[0] = crate::suite_constants::CLASS_UNREPRESENTABLE;
    let cell = table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    scalar(cell, raw, absolute)
}

#[test]
fn absolute_order_ignores_a_date_outside_the_timeline() {
    assert(far_key(true).rank == 0);
    assert(!far_key(true).beyond & far_key(false).beyond);
}

#[test(should_fail_with="exact number range")]
fn absolute_order_refuses_an_integer_outside_128_bits() {
    let _key = typed("170141183460469231731687303715884105728".as_bytes(),
        "http://www.w3.org/2001/XMLSchema#integer".as_bytes(), crate::suite_constants::DT_INTEGER, true);
}

#[test]
fn absolute_order_admits_every_integer_whose_result_fits() {
    let (least, _) = typed("-170141183460469231731687303715884105727".as_bytes(),
        "http://www.w3.org/2001/XMLSchema#integer".as_bytes(), crate::suite_constants::DT_INTEGER, true);
    assert(least.rank == NUMBER);
}

#[test(should_fail_with="exact number range")]
fn absolute_order_refuses_the_least_integer() {
    let _key = typed("-170141183460469231731687303715884105728".as_bytes(),
        "http://www.w3.org/2001/XMLSchema#integer".as_bytes(), crate::suite_constants::DT_INTEGER, true);
}

#[test]
fn order_puts_strings_before_booleans_and_malformed_literals_last() {
    let string = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    let boolean = "http://www.w3.org/2001/XMLSchema#boolean".as_bytes();
    let (text, _) = typed("yes".as_bytes(), string, DT_STRING, false);
    let (truth, _) = typed("true".as_bytes(), boolean, DT_BOOLEAN, false);
    let (malformed, _) = typed("yes".as_bytes(), boolean, DT_BOOLEAN, false);
    let (nul, _) = typed([121, 0], string, DT_STRING, false);
    assert((text.rank == STRING) & (truth.rank == 5));
    assert((malformed.rank == OTHER) & (nul.rank == OTHER));
}
