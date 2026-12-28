//! Exact OPTIONAL, MINUS and correlated existence over complete right tables.
//! Pairwise compatibility and canonical sorting dominate these relations.
use crate::table::{TermCell, Table, empty, append, canonicalize, check_table, assert_table};
use crate::ops_core::Boolean;
use crate::ops_core_expr::Step;
use crate::ops_closed_common::{compatible, project_row, overlay};

pub fn left_join<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32,
    let C: u32, let VC: u32, let EV: u32, let P: u32, let E: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V],
    context: Table<C, VC>, eval_cols: [u32; EV], context_cols: [u32; EV],
    parameters: [TermCell; P], steps: [Step; E], has_condition: bool, out: Table<R, V>,
) {
    left_join_indexed([left;2],[right;2],ac,bc,context,eval_cols,context_cols,parameters,[0],steps,has_condition,out);
}
// Each side is the table and its view for the condition.
pub fn left_join_indexed<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32,
    let C: u32, let VC: u32, let EV: u32, let P: u32, let E: u32, let I:u32>(
    lefts: [Table<A, VA>; 2], rights: [Table<B, VB>; 2], ac: [u32; V], bc: [u32; V],
    context: Table<C, VC>, eval_cols: [u32; EV], context_cols: [u32; EV],
    parameters: [TermCell; P], indices:[u32;I], steps: [Step; E], has_condition: bool, out: Table<R, V>,
) {
    let (left, right) = (lefts[0], rights[0]);
    check_table(left); check_table(right); check_table(context);
    let mut expected = empty();
    for i in 0..A {
        let mut matched = false;
        for j in 0..B {
            let (matches, _, row) = compatible(left.rows[i], right.rows[j], ac, bc);
            let mut passes = true;
            if has_condition & matches & (i < left.len) & (j < right.len) {
                let (_, _, read) = compatible(lefts[1].rows[i], rights[1].rows[j], ac, bc);
                let one: Table<1, V> = Table {rows: [read], len: 1};
                let evaluated = overlay(one, context, eval_cols, context_cols);
                let predicate = crate::ops_closed_expr::evaluate_indexed(evaluated, parameters, indices, steps)[0];
                passes = predicate.value & !predicate.is_error;
            }
            let active = (i < left.len) & (j < right.len) & matches & passes;
            matched = matched | active;
            expected = append(expected, row, active);
        }
        expected = append(expected, project_row(left.rows[i], ac), (i < left.len) & !matched);
    }
    assert_table(canonicalize(expected), out);
}
pub fn minus<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA], out: Table<R, VA>,
) {
    check_table(left); check_table(right);
    let mut expected = empty();
    let mut ac = [0; VA]; for v in 0..VA {ac[v] = v;}
    for i in 0..A {
        let mut remove = false;
        for j in 0..B {
            let (matches, shared, _) = compatible(left.rows[i], right.rows[j], ac, right_cols);
            remove = remove | ((j < right.len) & matches & shared);
        }
        expected = append(expected, left.rows[i], (i < left.len) & !remove);
    }
    assert_table(expected, out);
}
/// Uncorrelated EXISTS: one flag per left row, true when a live right row is
/// compatible with it. The right table is the complete, bound-checked body.
pub fn semi_join<let A: u32, let B: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA],
) -> [Boolean; A] {
    check_table(left); check_table(right);
    let mut ac = [0; VA]; for v in 0..VA {ac[v] = v;}
    let mut flags = [Boolean {value: false, is_error: false}; A];
    for i in 0..A {
        let mut found = false;
        for j in 0..B {
            let (matches, _, _) = compatible(left.rows[i], right.rows[j], ac, right_cols);
            found = found | ((j < right.len) & matches);
        }
        flags[i].value = found;
    }
    flags
}
pub fn existence<let A: u32, let B: u32, let V: u32>(rights: [Table<B, V>; A]) -> [Boolean; A] {
    let mut predicates = [Boolean {value: false, is_error: false}; A];
    for i in 0..A {check_table(rights[i]); predicates[i].value = rights[i].len > 0;}
    predicates
}
pub fn exists<let A: u32, let B: u32, let R: u32, let V: u32, let VB: u32>(
    left: Table<A, V>, rights: [Table<B, VB>; A], negated: bool, out: Table<R, V>,
) {
    let mut predicates = existence(rights);
    for i in 0..A {predicates[i].value = predicates[i].value != negated;}
    crate::ops_core::filter(left, predicates, out);
}
