//! GROUP_CONCAT over a complete group relation and its original solution bag.
use crate::table::{Table, TermCell, check_table, same_term, equal_cell};
use crate::suite_entry::BoundedTermOpening;
use std::collections::bounded_vec::BoundedVec;

fn string_cell<let L: u32>(text: BoundedVec<u8,L>) -> TermCell {
    let dt = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    let (_, key) = crate::term_key::recompute(text, crate::suite_constants::DT_STRING);
    let term = crate::term::open_term(3, text, BoundedVec::from_parts_unchecked(dt, 39),
        BoundedVec::<u8,0>::new(), key.to_be_bytes::<31>(), 0);
    crate::ops_core_suite::table_cell(term)
}

fn string_literal(c: TermCell) -> bool {
    c.bound & (c.kind == 3)
        & ((c.dt == crate::suite_constants::DT_STRING) | (c.dt == crate::suite_constants::DT_LANGSTRING))
}

fn collect<let A: u32, let V: u32, let G: u32, let W: u32, let L: u32, let S: u32,
    let D: u32, let T: u32>(
    input: Table<A,V>, group: [TermCell;W], keys: [u32;G], column: u32, distinct: bool,
    separator: [u8;S], reads: [BoundedTermOpening<L,D,T>;A],
) -> TermCell {
    let mut bytes: [u8; A * (L + S)] = [0; A * (L + S)];
    let mut len = 0;
    let mut included = [false; A];
    let mut started = false;
    let mut invalid = false;
    for i in 0..A {
        let cell = input.rows[i][column];
        let mut take = i < input.len;
        for k in 0..G {
            take = take & same_term(group[k], input.rows[i][keys[k]]);
        }
        // An unbound value or another term is an error for its group.
        invalid = invalid | (take & !string_literal(cell));
        if distinct {
            for j in 0..A {
                if j < i {
                    take = take & !(included[j] & same_term(cell, input.rows[j][column]));
                }
            }
        }
        included[i] = take;
        // At most L + S bytes per member. Write zero at the next
        // free position when skipping a byte, preserving canonical
        // padding without copying the entire buffer on each branch.
        for j in 0..S {
            let emit = take & started;
            assert(len < A * (L + S));
            bytes[len] = if emit { separator[j] } else { 0 };
            len = len + emit as u32;
        }
        for j in 0..L {
            let emit = take & (j < reads[i].lexical_len);
            assert(len < A * (L + S));
            bytes[len] = if emit { reads[i].lexical[j] } else { 0 };
            len = len + emit as u32;
        }
        started = started | take;
    }
    let text = BoundedVec::from_parts_unchecked(bytes, len);
    if invalid { crate::table::unbound() } else { string_cell(text) }
}

pub fn concat<let A: u32, let V: u32, let G: u32, let B: u32, let W: u32,
    let R: u32, let O: u32, let L: u32, let S: u32,
    let D: u32, let T: u32>(
    input: Table<A,V>, groups: Table<B,W>, keys: [u32;G], column: u32, distinct: bool,
    separator: [u8;S], inline: bool, permutation: [u32; A],
    reads: [BoundedTermOpening<L,D,T>;A], out: Table<R,O>,
) {
    // VALUES uses its public source sequence. All other input tables have
    // already been checked by the producer. The unit table has a dummy column.
    std::static_assert((O == W + 1) | ((G == 0) & (O == 1) & (W == 1)), "concat shape");
    std::static_assert(G <= W, "concat keys");
    assert(column < V, "concat column");
    for key in keys { assert(key < V, "concat key"); }
    let members = crate::ops_sequence::permuted(input, permutation);
    for i in 0..A {
        // Open every literal. Its datatype decides whether the group has a
        // value, and only the opening establishes a datatype.
        let member = members.rows[i][column];
        let literal = member.bound & (member.kind == 3);
        let operand = if literal { member } else { crate::table::unbound() };
        crate::ops_lexical::check_read(operand, reads[i]);
        if inline {
            assert(permutation[i] == i, "concat public sequence");
        } else if i > 0 {
            let (before, tied) = crate::ops_sequence::lexical_order(reads[i-1], reads[i]);
            assert((i >= members.len) | before | tied, "concat member order");
        }
    }
    check_table(groups);
    check_table(out);
    assert(out.len == groups.len, "concat group count");
    if G == 0 { assert(groups.len == 1, "concat global group"); }
    for i in 0..B {
        if (G != 0) | (i == 0) {
            if i < groups.len {
                for j in 0..O-1 {
                    assert(equal_cell(groups.rows[i][j], out.rows[i][j]), "concat group");
                }
                let literal = collect(members, groups.rows[i], keys, column, distinct, separator, reads);
                assert(equal_cell(literal, out.rows[i][O-1]), "concat text");
            }
        }
    }
}

// Return a checked opening for each argument once. The column sentinel is
// the ABI width and denotes an absent variable. The opening of a literal
// establishes its datatype. A term that is not a plain string yields an
// expression error, which an unbound result denotes.
pub fn string_column<let A: u32, let V: u32, let L: u32, let D: u32, let T: u32>(
    input: Table<A,V>, column: u32, reads: [BoundedTermOpening<L,D,T>; A],
) -> [BoundedTermOpening<L,D,T>; A] {
    assert(column <= V, "string filter column");
    let mut strings = reads;
    for i in 0..A {
        let cell = if column < V { input.rows[i][column] } else { crate::table::unbound() };
        strings[i] = checked_string(cell, reads[i]);
    }
    strings
}

fn checked_string<let L: u32, let D: u32, let T: u32>(
    cell: TermCell, raw: BoundedTermOpening<L,D,T>,
) -> BoundedTermOpening<L,D,T> {
    let literal = cell.bound & (cell.kind == 3);
    crate::ops_lexical::check_read(if literal { cell } else { crate::table::unbound() }, raw);
    let mut string = raw;
    string.bound = literal & (cell.dt == crate::suite_constants::DT_STRING);
    string
}

pub fn string_parameter<let L: u32, let D: u32, let T: u32>(
    parameter: TermCell, raw: BoundedTermOpening<L,D,T>,
) -> BoundedTermOpening<L,D,T> {
    checked_string(parameter, raw)
}

// Both openings were checked against their source cells. Preserve the
// error bit for logical NOT, AND and OR before applying the selection.
pub fn compare_openings<let A: u32, let L: u32, let D: u32, let T: u32>(
    left: [BoundedTermOpening<L,D,T>; A], right: [BoundedTermOpening<L,D,T>; A],
    descending: bool, inclusive: bool,
) -> [crate::ops_core::Boolean; A] {
    let mut result = [crate::ops_core::Boolean { value: false, is_error: true }; A];
    for i in 0..A {
        let (lt, eq) = crate::ops_sequence::lexical_order(left[i], right[i]);
        // A string without a value has no order.
        let valued = |raw: BoundedTermOpening<L,D,T>| raw.bound & !crate::ops_text::ill_typed(
            BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len),
        );
        let valid = valued(left[i]) & valued(right[i]);
        let value = if eq { inclusive } else { lt != descending };
        result[i] = crate::ops_core::Boolean { value: valid & value, is_error: !valid };
    }
    result
}

#[test]
fn order_concat_profile_wide_language() {
    let mut object: BoundedTermOpening<256,256,128> = std::mem::zeroed();
    object.bound = true;
    object.kind = 3;
    let dt = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".as_bytes();
    for i in 0..53 { object.datatype[i] = dt[i]; }
    object.datatype_len = 53;
    object.language[0] = 102;
    object.language[1] = 114;
    object.language_len = 2;
    object.lexical_len = 128;
    let mut expected = [0; 257];
    for i in 0..64 {
        object.lexical[2*i] = 195;
        object.lexical[2*i+1] = 169;
    }
    for i in 0..128 {
        expected[i] = object.lexical[i];
        expected[129+i] = object.lexical[i];
    }
    expected[128] = 44;
    let raw = object;
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let result = string_cell(BoundedVec::from_parts_unchecked(expected, 257));
    let unit = Table { len: 1, rows: [[crate::table::unbound()]] };
    concat(Table { len: 2, rows: [[cell]; 2] }, unit, [], 0, false, [44], false, [0,1],
        [raw; 2], Table { len: 1, rows: [[result]] });
}

fn filtered(datatype: Field) -> bool {
    let raw = crate::ops_core_reads::integer(1);
    let mut cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    if datatype != 0 { cell.dt = datatype; }
    string_column(Table { len: 1, rows: [[cell]] }, 0, [raw])[0].bound
}
#[test]
fn a_string_filter_opens_a_number_as_an_error() { assert(!filtered(0)); }
#[test(should_fail_with="lexical opening differs from input cell")]
fn a_string_filter_refuses_a_claimed_string() { let _strings = filtered(crate::suite_constants::DT_STRING); }
#[test(should_fail_with="lexical opening differs from input cell")]
fn a_string_filter_refuses_an_omitted_literal() {
    let raw = crate::ops_core_reads::integer(1);
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let _strings = string_column(Table { len: 1, rows: [[cell]] }, 0, [crate::ops_core_profile::empty::<65>()]);
}

// The leaf of a credential object binds the lexical form and the datatype by
// digest. The table cell only repeats the holder's claim of the datatype.
fn concat_member(claimed: Field, open: bool) {
    let mut raw = crate::ops_core_reads::integer(1);
    let dt = "http://www.w3.org/2001/XMLSchema#string".as_bytes();
    raw.datatype = [0; 41];
    for i in 0..39 { raw.datatype[i] = dt[i]; }
    raw.datatype_len = 39;
    let (_, key) = crate::term_key::recompute(BoundedVec::from_parts_unchecked(raw.lexical, raw.lexical_len), crate::suite_constants::DT_STRING);
    raw.key = key.to_be_bytes::<31>();
    let mut cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let text = if claimed == cell.dt { string_cell(BoundedVec::<u8,65>::from_parts_unchecked(raw.lexical, raw.lexical_len)) } else { crate::table::unbound() };
    cell.dt = claimed;
    let read = if open { raw } else { crate::ops_core_profile::empty::<65>() };
    let unit = Table { len: 1, rows: [[crate::table::unbound()]] };
    concat(Table { len: 1, rows: [[cell]] }, unit, [], 0, false, [32], false, [0], [read], Table { len: 1, rows: [[text]] });
}
#[test]
fn concat_reads_a_string_member() { concat_member(crate::suite_constants::DT_STRING, true); }
#[test(should_fail_with="lexical opening differs from input cell")]
fn concat_refuses_an_unopened_literal_as_an_error() { concat_member(99, false); }
#[test(should_fail_with="lexical opening differs from input cell")]
fn concat_refuses_a_false_datatype_as_an_error() { concat_member(99, true); }
