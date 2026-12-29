//! Private ORDER BY over authenticated input rows. All occurrences, including
//! those removed by projection, DISTINCT or slicing, participate in the proof.
use crate::table::{TermCell, Table, check_table, same_row, empty, append, unbound};
use crate::suite_entry::BoundedTermOpening;
use crate::ops_core_suite::table_cell;
use crate::ops_order_key::{canonical_words, compare, reversed, spelling, Spelling, value_words};
use crate::suite_constants::{DT_BOOLEAN, DT_STRING, KIND_BLANK_NODE};
use std::collections::bounded_vec::BoundedVec;

/// A sort key over one of the opened columns, or past the last of them for a
/// constant and for a variable without a column.
pub struct Key {
    pub column: u32,
    pub absolute: bool,
    pub descending: bool,
}

pub(crate) fn lexical_order<let L: u32, let D: u32, let G: u32>(
    x: BoundedTermOpening<L,D,G>, y: BoundedTermOpening<L,D,G>,
) -> (bool, bool) {
    crate::expr_compare::string_order(
        crate::expr_core::StringLane { bytes: x.lexical, len: x.lexical_len, lang: 0 },
        crate::expr_core::StringLane { bytes: y.lexical, len: y.lexical_len, lang: 0 },
    )
}

/// Bind each active occurrence exactly once, with identity on the padding. The
/// result holds the position of every index in the permutation.
pub(crate) fn check_permutation<let A: u32>(len: u32, permutation: [u32; A]) -> [u16; A] {
    assert(len <= A, "sequence length");
    // Safety: an index that occurs twice would need two positions.
    let inverse = unsafe { inverted(permutation) };
    for i in 0..A {
        let index = permutation[i];
        assert(index < A, "sequence index");
        assert(if i < len { index < len } else { index == i }, "sequence domain");
        assert(inverse[index] == i as u16, "sequence duplicate index");
    }
    inverse
}

unconstrained fn inverted<let A: u32>(permutation: [u32; A]) -> [u16; A] {
    let mut out = [0; A];
    for i in 0..A { if permutation[i] < A { out[permutation[i]] = i as u16; } }
    out
}

pub(crate) fn permuted<let A: u32, let V: u32>(
    input: Table<A,V>, permutation: [u32; A],
) -> Table<A,V> {
    let _ = check_permutation(input.len, permutation);
    let at = crate::table::positions(permutation.map(|i: u32| i as u16));
    Table { len: input.len, rows: crate::table::rows_at(input.rows, at) }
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
    let mut projected = [[unbound(); W]; A];
    let mut previous = [0; K * (L / 27 + (D + G) / 27 + 3) + W * (L / 27 + (D + G) / 27 + 2)];
    let mut position: u32 = 0;
    let mut take = [false; A];
    let mut taken: u32 = 0;
    for i in 0..A {
        let index = permutation[i];
        let active = i < input.len;
        let cells = crate::ops_closed_common::project_row(sorted.rows[i], opened);
        let mut spellings: [Spelling<L / 27 + 1, (D + G) / 27 + 1>; C] = std::mem::zeroed();
        for c in 0..C {
            crate::ops_lexical::check_read(spelled(cells[c]), reads[i][c]);
            spellings[c] = spelling(cells[c], reads[i][c]);
        }
        // The keys and then the projected columns, as one list of words.
        let mut place = [0; K * (L / 27 + (D + G) / 27 + 3) + W * (L / 27 + (D + G) / 27 + 2)];
        let mut at = 0;
        for key in keys {
            let c = key.column;
            assert(c <= C, "sequence key");
            if c < C {
                let current = value_words(cells[c], reads[i][c], spellings[c], key.absolute);
                assert(!current.beyond, "calendar range");
                for word in current.words {
                    place[at] = if key.descending { reversed(word) } else { word };
                    at += 1;
                }
            }
        }
        for w in 0..W {
            let c = columns[w];
            assert(c <= C, "sequence column");
            if c < C {
                for word in canonical_words(cells[c], spellings[c]) {
                    place[at] = word;
                    at += 1;
                }
                projected[i][w] = cells[c];
            }
        }
        if i > 0 {
            let (before, tied) = compare(previous, place);
            // What is left differs in blank nodes only.
            let identity = crate::table::row_less(projected[i-1], projected[i])
                | (same_row(projected[i-1], projected[i]) & (permutation[i-1] < index));
            assert(!active | before | (tied & identity), "sequence inversion");
        }
        previous = place;
        let mut keep = active;
        if distinct {
            for j in 0..A {
                if j < i { keep = keep & !same_row(projected[i], projected[j]); }
            }
        }
        let skip = position < offset;
        take[i] = keep & !skip & (taken < limit);
        taken = taken + take[i] as u32;
        position = position + keep as u32;
    }
    if sequence {
        crate::table::check_storage(out);
        crate::table::assert_subsequence(projected, take, out);
    } else {
        crate::table::assert_sorted(projected, take, out);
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

pub(crate) fn test_opening<let L: u32, let D: u32>(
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
