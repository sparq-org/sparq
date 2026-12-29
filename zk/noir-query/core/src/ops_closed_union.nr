//! Multiset UNION projects both entire inputs into the combined schema.
use crate::table::{Table, unbound, check_table, assert_sorted};
use crate::ops_closed_common::project_row;
pub fn union<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V], out: Table<R, V>,
) {
    check_table(left); check_table(right);
    let mut rows = [[unbound(); V]; A + B];
    let mut take = [false; A + B];
    for i in 0..A {
        rows[i] = project_row(left.rows[i], ac);
        take[i] = i < left.len;
    }
    for i in 0..B {
        rows[A + i] = project_row(right.rows[i], bc);
        take[A + i] = i < right.len;
    }
    assert_sorted(rows, take, out);
}
