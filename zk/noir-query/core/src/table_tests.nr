//! The supplied positions of table rows: every wrong list is refused, whatever
//! computed it. Four rows compare all positions, eight rows read a memory.
use crate::table::{
    Table, TermCell, assert_canonicalized, assert_selection, assert_sorted_at, assert_subsequence_at,
    check_rows, unbound,
};

fn iri(n: Field) -> TermCell {
    TermCell { bound: true, kind: 1, enc: n, key_class: 0, key: 0, dt: 0, lang: 0, scope: 0 }
}
// One binding with a payload of its own.
fn tagged(n: Field, key: Field) -> TermCell {
    let mut cell = iri(n);
    cell.key = key;
    cell
}
fn table<let R: u32, let N: u32>(cells: [TermCell; N]) -> Table<R, 1> {
    let mut rows = [[unbound()]; R];
    for i in 0..N { rows[i] = [cells[i]]; }
    Table { rows, len: N }
}
fn rows<let A: u32, let N: u32>(cells: [TermCell; N]) -> [[TermCell; 1]; A] {
    table::<A, N>(cells).rows
}
fn first<let A: u32>(count: u32) -> [bool; A] {
    let mut take = [false; A];
    for i in 0..A { take[i] = i < count; }
    take
}
fn at<let R: u32, let N: u32>(positions: [u16; N], none: u16) -> [u16; R] {
    let mut result = [none; R];
    for i in 0..N { result[i] = positions[i]; }
    result
}

fn sorted<let S: u32, let N: u32>(
    cells: [TermCell; 3], count: u32, out: [TermCell; N], positions: [u16; N],
) {
    assert_sorted_at::<S, S, 1>(rows(cells), first(count), table(out), at(positions, S as u16));
}
fn subsequence<let S: u32, let N: u32>(
    cells: [TermCell; 3], count: u32, out: [TermCell; N], positions: [u16; N],
) {
    assert_subsequence_at::<S, S, 1>(rows(cells), first(count), table(out), at(positions, S as u16));
}

#[test]
fn sorted_accepts_equal_rows_in_input_order() {
    let cells = [iri(2), tagged(1, 8), tagged(1, 7)];
    let out = [tagged(1, 8), tagged(1, 7), iri(2)];
    sorted::<4, 3>(cells, 3, out, [1, 2, 0]);
    sorted::<8, 3>(cells, 3, out, [1, 2, 0]);
    assert_canonicalized::<4, 4, 1>(table(cells), table(out));
    assert_canonicalized::<8, 8, 1>(table(cells), table(out));
    assert_canonicalized::<3, 16, 1>(table(cells), table(out));
}
#[test(should_fail_with = "max_bit_size")]
fn sorted_refuses_equal_rows_in_another_order_small() {
    sorted::<4, 3>([iri(2), tagged(1, 8), tagged(1, 7)], 3, [tagged(1, 7), tagged(1, 8), iri(2)], [2, 1, 0]);
}
#[test(should_fail_with = "max_bit_size")]
fn sorted_refuses_equal_rows_in_another_order() {
    sorted::<8, 3>([iri(2), tagged(1, 8), tagged(1, 7)], 3, [tagged(1, 7), tagged(1, 8), iri(2)], [2, 1, 0]);
}
#[test(should_fail_with = "max_bit_size")]
fn sorted_refuses_a_row_used_twice_small() {
    sorted::<4, 3>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(1), iri(3)], [0, 0, 2]);
}
#[test(should_fail_with = "max_bit_size")]
fn sorted_refuses_a_row_used_twice() {
    sorted::<8, 3>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(1), iri(3)], [0, 0, 2]);
}
#[test(should_fail_with = "canonical permutation")]
fn sorted_refuses_a_row_that_is_not_taken_small() {
    sorted::<4, 2>([iri(1), iri(2), iri(3)], 2, [iri(1), iri(3)], [0, 2]);
}
#[test(should_fail_with = "canonical permutation")]
fn sorted_refuses_a_row_that_is_not_taken() {
    sorted::<8, 2>([iri(1), iri(2), iri(3)], 2, [iri(1), iri(3)], [0, 2]);
}
#[test(should_fail_with = "canonical permutation")]
fn sorted_refuses_a_position_past_the_end_small() {
    sorted::<4, 2>([iri(1), iri(2), iri(3)], 2, [iri(1), iri(2)], [0, 4]);
}
#[test(should_fail_with = "canonical permutation")]
fn sorted_refuses_a_position_past_the_end() {
    sorted::<8, 2>([iri(1), iri(2), iri(3)], 2, [iri(1), iri(2)], [0, 8]);
}
#[test(should_fail_with = "operator length")]
fn sorted_refuses_a_missing_row() {
    sorted::<8, 2>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(2)], [0, 1]);
}
#[test(should_fail_with = "canonical payload")]
fn sorted_refuses_another_payload_small() {
    sorted::<4, 2>([tagged(1, 7), iri(2), iri(3)], 2, [iri(1), iri(2)], [0, 1]);
}
#[test(should_fail_with = "canonical payload")]
fn sorted_refuses_another_payload() {
    sorted::<8, 2>([tagged(1, 7), iri(2), iri(3)], 2, [iri(1), iri(2)], [0, 1]);
}

#[test]
fn subsequence_accepts_rows_in_input_order() {
    subsequence::<4, 3>([iri(3), iri(1), iri(2)], 3, [iri(3), iri(1), iri(2)], [0, 1, 2]);
    subsequence::<8, 3>([iri(3), iri(1), iri(2)], 3, [iri(3), iri(1), iri(2)], [0, 1, 2]);
    let input: Table<16, 1> = table([iri(1), iri(2), iri(3)]);
    let mut selected = [true; 16];
    selected[1] = false;
    assert_selection::<16, 2, 1>(input, selected, table([iri(1), iri(3)]));
    assert_selection::<16, 16, 1>(input, selected, table([iri(1), iri(3)]));
}
#[test(should_fail_with = "max_bit_size")]
fn subsequence_refuses_another_order_small() {
    subsequence::<4, 3>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(3), iri(2)], [0, 2, 1]);
}
#[test(should_fail_with = "max_bit_size")]
fn subsequence_refuses_another_order() {
    subsequence::<8, 3>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(3), iri(2)], [0, 2, 1]);
}
#[test(should_fail_with = "max_bit_size")]
fn subsequence_refuses_a_row_used_twice() {
    subsequence::<8, 3>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(1), iri(3)], [0, 0, 2]);
}
#[test(should_fail_with = "canonical permutation")]
fn subsequence_refuses_a_row_that_is_not_taken() {
    subsequence::<8, 2>([iri(1), iri(2), iri(3)], 2, [iri(1), iri(3)], [0, 2]);
}
#[test(should_fail_with = "operator length")]
fn subsequence_refuses_a_missing_row() {
    subsequence::<8, 2>([iri(1), iri(2), iri(3)], 3, [iri(1), iri(3)], [0, 2]);
}
#[test(should_fail_with = "canonical payload")]
fn subsequence_refuses_another_payload() {
    subsequence::<8, 2>([tagged(1, 7), iri(2), iri(3)], 2, [iri(1), iri(2)], [0, 1]);
}

fn pairs(rows: [[Field; 2]; 3]) -> Table<4, 2> {
    let mut out = crate::table::empty::<4, 2>();
    for i in 0..3 { out.rows[i] = [iri(rows[i][0]), iri(rows[i][1])]; }
    out.len = 3;
    out
}

// Not the names of the rows but the constraints refuse these.
#[test]
fn different_rows_are_a_distinct_table() {
    check_rows(table::<4, 3>([iri(1), iri(2), iri(3)]), [1, 1, 1, 0], true);
    check_rows(pairs([[1, 5], [1, 6], [2, 5]]), [1, 1, 1, 0], true);
    check_rows(crate::table::empty::<4, 2>(), [0; 4], true);
    let mut one = crate::table::empty::<2, 0>();
    one.len = 1;
    check_rows(one, [1, 0], true);
}
#[test]
fn equal_rows_are_an_ordered_table() {
    check_rows(table::<4, 3>([iri(1), iri(2), iri(2)]), [1, 1, 1, 0], false);
    check_rows(pairs([[1, 5], [1, 5], [2, 5]]), [1, 1, 1, 0], false);
}
#[test(should_fail_with="call to assert_max_bit_size")]
fn equal_rows_are_no_distinct_table() { check_rows(table::<4, 3>([iri(1), iri(2), iri(2)]), [1, 1, 1, 0], true); }
#[test(should_fail_with="call to assert_max_bit_size")]
fn equal_rows_of_two_columns_are_no_distinct_table() {
    check_rows(pairs([[1, 5], [1, 5], [2, 5]]), [1, 1, 1, 0], true);
}
#[test(should_fail_with="table order")]
fn a_distinct_table_has_no_row_that_is_not_live() { check_rows(table::<4, 3>([iri(1), iri(2), iri(2)]), [1, 1, 0, 0], true); }
#[test(should_fail_with="equal rows")]
fn two_rows_without_columns_are_equal() {
    let mut two = crate::table::empty::<2, 0>();
    two.len = 2;
    check_rows(two, [1, 1], true);
}
