//! Exact OPTIONAL, MINUS and correlated existence over complete right tables.
use crate::table::{TermCell, Table, check_table, equal_row};
use crate::matches::{live, matches};
use crate::ops_core::Boolean;
use crate::ops_core_expr::Step;
use crate::ops_closed_common::{compatible, overlay, project_row};
use crate::ops_closed_join::{assert_merged, checked_pairs};

pub fn left_join<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32,
    let C: u32, let VC: u32, let EV: u32, let P: u32, let E: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V],
    context: Table<C, VC>, eval_cols: [u32; EV], context_cols: [u32; EV],
    parameters: [TermCell; P], steps: [Step; E], has_condition: bool, out: Table<R, V>,
) {
    left_join_indexed([left;2],[right;2],ac,bc,context,eval_cols,context_cols,parameters,[0],steps,has_condition,out);
}
// Each side is the table and its view for the condition. The condition is
// evaluated for every pair. The output needs only one of them per row.
pub fn left_join_indexed<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32,
    let C: u32, let VC: u32, let EV: u32, let P: u32, let E: u32, let I:u32>(
    lefts: [Table<A, VA>; 2], rights: [Table<B, VB>; 2], ac: [u32; V], bc: [u32; V],
    context: Table<C, VC>, eval_cols: [u32; EV], context_cols: [u32; EV],
    parameters: [TermCell; P], indices:[u32;I], steps: [Step; E], has_condition: bool, out: Table<R, V>,
) {
    let (left, right) = (lefts[0], rights[0]);
    check_table(left); check_table(right); check_table(context); check_table(out);
    // One for each pair that makes an output row, then one zero for no pair.
    let mut chosen = [0; A * B + 1];
    let mut counts = [0; A];
    for i in 0..A {
        for j in 0..B {
            let (matches, _, _) = compatible(left.rows[i], right.rows[j], ac, bc);
            let mut active = (i < left.len) & (j < right.len) & matches;
            if has_condition & active {
                let (_, _, read) = compatible(lefts[1].rows[i], rights[1].rows[j], ac, bc);
                let one: Table<1, V> = Table {rows: [read], len: 1};
                let evaluated = overlay(one, context, eval_cols, context_cols);
                let predicate = crate::ops_closed_expr::evaluate_indexed(evaluated, parameters, indices, steps)[0];
                active = predicate.value & !predicate.is_error;
            }
            chosen[i * B + j] = active as Field;
            counts[i] += active as Field;
        }
    }
    // Safety: checked_pairs and assert_merged accept exactly the pairs of the output.
    let pairs = unsafe { pairs_of(left, right, ac, bc, chosen, counts, out) };
    let found = checked_pairs(counts, left.len, live(right), pairs, true, out.len);
    for r in 0..R {
        let active = (r < out.len) as Field - found.fallback[r];
        let place = found.left.at(r) as Field * B as Field + found.right.at(r) as Field;
        let at = crate::expr_arith::small_word(active * place + (1 - active) * (A * B) as Field);
        assert(chosen[at] == active, "join pair compatibility");
    }
    assert_merged(left, right, ac, bc, false, found, out);
}

unconstrained fn pairs_of<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32, let V: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V],
    chosen: [Field; A * B + 1], counts: [Field; A], out: Table<R, V>,
) -> [[u32; 2]; R] {
    let mut pairs = [[0; 2]; R];
    let mut used = [false; R];
    for i in 0..left.len { for j in 0..B + 1 {
        let real = j < B;
        if if real { chosen[i * B + j] == 1 } else { counts[i] == 0 } {
            let mut row = project_row(left.rows[i], ac);
            if real { row = compatible(left.rows[i], right.rows[j], ac, bc).2; }
            let mut placed = false;
            for r in 0..R { if !placed & !used[r] & (r < out.len) & equal_row(row, out.rows[r]) {
                pairs[r] = [i, j];
                used[r] = true;
                placed = true;
            } }
        }
    } }
    pairs
}

pub fn minus<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA], out: Table<R, VA>,
) { subtract(left, right, right_cols, false, out); }

/// MINUS with shared columns that are bound in every row. Others are refused.
pub fn minus_bound<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA], out: Table<R, VA>,
) { subtract(left, right, right_cols, true, out); }

fn subtract<let A: u32, let B: u32, let R: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA], bound: bool, out: Table<R, VA>,
) {
    check_table(right);
    let found = matches(left, right, own_columns(), right_cols, bound, true);
    crate::table::assert_selection(left, found.counts.map(|c: Field| c == 0), out);
}

fn own_columns<let V: u32>() -> [u32; V] {
    let mut columns = [0; V];
    for v in 0..V { columns[v] = v; }
    columns
}

/// Uncorrelated EXISTS: one flag per left row, true when a live right row is
/// compatible with it. The right table is the complete, bound-checked body.
pub fn semi_join<let A: u32, let B: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA],
) -> [Boolean; A] { matched(left, right, right_cols, false) }

/// EXISTS with shared columns that are bound in every row. Others are refused.
pub fn semi_join_bound<let A: u32, let B: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA],
) -> [Boolean; A] { matched(left, right, right_cols, true) }

// A row that is not live matches nothing.
fn matched<let A: u32, let B: u32, let VA: u32, let VB: u32>(
    left: Table<A, VA>, right: Table<B, VB>, right_cols: [u32; VA], bound: bool,
) -> [Boolean; A] {
    check_table(left); check_table(right);
    let found = matches(left, right, own_columns(), right_cols, bound, false);
    found.counts.map(|c: Field| Boolean { value: c != 0, is_error: false })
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
