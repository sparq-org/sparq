//! MIN and MAX use ORDER BY's value order over authenticated terms.
//! A group returns an input cell verbatim, including datatype and scope.
use crate::ops_decimal::lexical_relation;
use std::collections::bounded_vec::BoundedVec;
use crate::ops_lexical::Opened;
use crate::ops_order_key::{compare, value};
use crate::ops_sequence::check_permutation;
use crate::suite_entry::BoundedTermOpening;
use crate::table::{TermCell, unbound};

pub struct Candidate {
    cell: TermCell,
    rank: u32,
    beyond: bool,
}

// Check a private permutation of the source with the keys of ORDER BY.
// Equal keys receive the same rank. Repeated joined occurrences can then
// compare the ranks in their original order, including complete ties. Only
// an occurrence that a group aggregates can refuse.
pub fn read<let A: u32, let L: u32, let D: u32, let G: u32>(
    opened: [Opened<L, D, G>; A], order: [u32; A], len: u32,
) -> [Candidate; A] {
    let ranked = crate::table::positions(check_permutation(len, order));
    let at = crate::table::positions(order.map(|i: u32| i as u16));
    let mut result = [Candidate { cell: unbound(), rank: 0, beyond: false }; A];
    let mut words = [[0; A]; L / 27 + (D + G) / 27 + 3];
    for i in 0..A {
        let entry = opened[i];
        let own = value(entry.original, entry.raw, false);
        for w in 0..L / 27 + (D + G) / 27 + 3 { words[w][i] = own.words[w]; }
        result[i].cell = entry.original;
        result[i].beyond = own.beyond;
    }
    let mut sorted = [[0; L / 27 + (D + G) / 27 + 3]; A];
    for w in 0..L / 27 + (D + G) / 27 + 3 {
        let column = at.read(words[w]);
        for i in 0..A { sorted[i][w] = column[i]; }
    }
    let mut ranks = [0; A];
    for i in 1..A {
        let (before, tied) = compare(sorted[i - 1], sorted[i]);
        assert((i >= len) | before | tied, "extremum inversion");
        ranks[i] = ranks[i - 1] + before as Field;
    }
    let ranks = ranked.read(ranks);
    for i in 0..A { result[i].rank = ranks[i] as u32; }
    result
}

// The join map is already checked. Rank the source once and use the
// same checked gather as the numeric aggregate for every occurrence.
pub fn joined<let A: u32, let R: u32, let W: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; A], order: [u32; A], len: u32,
    table: crate::table::Table<R, W>, column: u32,
    pairs: [[u32; 2]; R], side: u32,
) -> [Candidate; R] {
    crate::ops_lexical::gather(source, read(source, order, len), std::mem::zeroed(), table, column, pairs, side).1
}

// Visit each occurrence in canonical input order. On a complete tie MIN
// retains the first occurrence and MAX takes the last one. MAX ignores an
// unbound or failed operand, which leaves MIN without a value.
pub fn extremum<let A: u32, let R: u32>(
    values: [Candidate; A], members: crate::ops_closed_group_plan::Members<A>,
    groups: [[bool; A]; R], maximum: bool,
) -> [TermCell; R] {
    let mut winners: [Candidate; R] = std::mem::zeroed();
    let mut failed = [false; R];
    for i in 0..A {
        let slot = crate::ops_closed_group_plan::destination(groups, i);
        let current = winners[slot];
        let next = values[i];
        let before = next.rank < current.rank;
        if members.selected[i] {
            assert(!next.beyond, "calendar range");
            if !next.cell.bound {
                failed[slot] = true;
            } else if !current.cell.bound | (before != maximum) {
                winners[slot] = next;
            }
        }
    }
    let mut result = [unbound(); R];
    for g in 0..R { if maximum | !failed[g] { result[g] = winners[g].cell; } }
    result
}

#[test]
fn exact_integer_and_decimal_can_straddle_the_same_double() {
    let position = |text: BoundedVec<u8, 24>| crate::term_float::ranked(text, false).3;
    assert(position(BoundedVec::from_array("9007199254740993".as_bytes())) == 2);
    assert(position(BoundedVec::from_array("-9007199254740993".as_bytes())) == 0);
    assert(position(BoundedVec::from_array("0.1".as_bytes())) == 0);
    assert(position(BoundedVec::from_array("0.5".as_bytes())) == 1);
    let a = BoundedVec::<u8, 48>::from_array("-1000000000000000000000000000000000000001".as_bytes());
    let b = BoundedVec::<u8, 48>::from_array("-1000000000000000000000000000000000000000".as_bytes());
    assert(lexical_relation(a, b, crate::expr_compare::LT));
    let c = BoundedVec::<u8, 8>::from_array("+01.0200".as_bytes());
    let d = BoundedVec::<u8, 4>::from_array("1.02".as_bytes());
    assert(lexical_relation(c, d, crate::expr_compare::EQ));
}

#[test(should_fail_with="boolean key differs from lexical form")]
fn extrema_rechecks_an_authenticated_boolean() {
    let mut raw = crate::ops_core_reads::integer(1);
    let dt = "http://www.w3.org/2001/XMLSchema#boolean".as_bytes();
    for i in 0..dt.len() { raw.datatype[i] = dt[i]; }
    raw.key = [0; 31];
    raw.key[0] = crate::suite_constants::CLASS_BOOLEAN;
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let _value = read([crate::ops_lexical::constant(cell, raw)], [0], 1);
}

#[test]
fn joined_extrema_preserve_occurrences_groups_and_ties() {
    let one = crate::ops_core_reads::integer(1);
    let mut padded = one;
    padded.lexical[0] = 48;
    padded.lexical[1] = 49;
    padded.lexical_len = 2;
    let two = crate::ops_core_reads::integer(2);
    let cell = |raw: BoundedTermOpening<65, 41, 1>| crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(raw, 0));
    let a = cell(one);
    let b = cell(padded);
    let c = cell(two);
    assert(!crate::table::same_term(a, b));
    let input = crate::table::Table { rows: [[a], [b], [c]], len: 3 };
    let source = crate::ops_lexical::open(input, 0, [one, padded, two]);
    // The same source row reaches two groups. The last occurrence of
    // the larger value is excluded, and the final slot is padding.
    let table = crate::table::Table {
        rows: [[a], [b], [a], [c], [c], [unbound()]], len: 5,
    };
    let indices = [[0, 0], [0, 1], [1, 0], [1, 2], [0, 2], [0, 0]];
    let values = joined(source, [1, 0, 2], 3, table, 0, indices, 1);
    let members = crate::ops_closed_group_plan::Members {
        selected: [true, true, true, true, false, false], errors: [false; 6],
    };
    let groups = [
        [true, true, false, false, true, false],
        [false, false, true, true, false, false],
        [false; 6],
    ];
    let low = extremum(values, members, groups, false);
    let high = extremum(values, members, groups, true);
    assert(crate::table::equal_row(low, [a, a, unbound()]));
    assert(crate::table::equal_row(high, [b, c, unbound()]));
}

#[test(should_fail_with="extremum inversion")]
fn extrema_reject_reversed_hint() {
    let a = crate::ops_core_reads::integer(1);
    let b = crate::ops_core_reads::integer(2);
    let first = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(a, 0));
    let second = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(b, 0));
    let table = crate::table::Table { rows: [[first], [second]], len: 2 };
    let source = crate::ops_lexical::open(table, 0, [a, b]);
    let _values = read(source, [1, 0], 2);
}

fn beside_a_far_date(selected: bool) -> [TermCell; 1] {
    let cell = crate::ops_core_suite::table_cell(crate::suite_entry::open_bounded_cell(crate::ops_core_reads::integer(1), 0));
    let far = crate::ops_order_key_tests::far_date(false);
    let values = [
        Candidate { cell, rank: 1, beyond: false },
        Candidate { cell: far.0, rank: 0, beyond: far.1 },
    ];
    let members = crate::ops_closed_group_plan::Members { selected: [true, selected], errors: [false; 2] };
    let result = extremum(values, members, [[true, selected]], true);
    assert(crate::table::equal_cell(result[0], cell));
    result
}

#[test]
fn extrema_ignore_an_unselected_date_outside_the_timeline() {
    let _result = beside_a_far_date(false);
}

#[test(should_fail_with="calendar range")]
fn extrema_refuse_a_date_outside_the_timeline() {
    let _result = beside_a_far_date(true);
}
