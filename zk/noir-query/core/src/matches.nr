//! Which rows of two tables agree on their shared columns.
use crate::classes::classes;
use crate::ops_closed_common::{compatible, get};
use crate::table::{Positions, Table, identity, positions};

/// How many live rows of the right table each live row of the left one matches.
pub(crate) struct Matches<let A: u32, let B: u32> {
    pub(crate) counts: [Field; A],
    // Two live rows match exactly if they have one name. Without names the
    // cells of a pair have to be compared. A row that is not live has no name.
    pub(crate) named: bool,
    pub(crate) left: [Field; A],
    pub(crate) right: [Field; B],
}

pub(crate) fn live<let A: u32, let V: u32>(table: Table<A, V>) -> [bool; A] {
    let mut result = [false; A];
    for i in 0..A { result[i] = i < table.len; }
    result
}

/// An unbound cell matches every term. With `bound`, the shared columns of all
/// live rows have to be bound. With `common`, a match needs a term that both
/// rows bind.
///
/// `ac` and `bc` hold the place of each column in the two tables.
pub(crate) fn matches<let A: u32, let B: u32, let VA: u32, let VB: u32, let V: u32>(
    left: Table<A, VA>, right: Table<B, VB>, ac: [u32; V], bc: [u32; V], bound: bool, common: bool,
) -> Matches<A, B> {
    let lefts = live(left);
    let rights = live(right);
    let mut used = [false; V];
    let mut any = false;
    for v in 0..V {
        assert((ac[v] <= VA) & (bc[v] <= VB), "join column");
        used[v] = (ac[v] < VA) & (bc[v] < VB);
        any = any | used[v];
    }
    let mut result = Matches { counts: [0; A], named: bound, left: [0; A], right: [0; B] };
    if bound & !any {
        // Every pair matches, but no pair has a term in common.
        result.left = lefts.map(|l: bool| l as Field);
        result.right = rights.map(|r: bool| r as Field);
        if !common { result.counts = result.left.map(|l: Field| l * right.len as Field); }
    } else if bound & !few::<A, B>() {
        let mut keys = [[[0; 2]; V]; A + B];
        let mut taken = [false; A + B];
        for i in 0..A { taken[i] = lefts[i]; }
        for j in 0..B { taken[A + j] = rights[j]; }
        for v in 0..V { if used[v] {
            for i in 0..A { keys[i][v] = identity(get(left.rows[i], ac[v])); }
            for j in 0..B { keys[A + j][v] = identity(get(right.rows[j], bc[v])); }
        } }
        assert_bound(left, ac, used);
        assert_bound(right, bc, used);
        let slots = classes(keys, taken, used).slots(taken);
        let mut at = [0; A];
        for i in 0..A { at[i] = slots[i] as u16; result.left[i] = lefts[i] as Field * (slots[i] as Field + 1); }
        let mut sums = [0; A + B];
        for j in 0..B {
            result.right[j] = rights[j] as Field * (slots[A + j] as Field + 1);
            sums[slots[A + j]] += rights[j] as Field;
        }
        let at: Positions<A + B, A> = positions(at);
        let sums = at.read(sums);
        for i in 0..A { result.counts[i] = lefts[i] as Field * sums[i]; }
    } else {
        result.named = false;
        for i in 0..A { for j in 0..B {
            let (matches, shared, _) = compatible(left.rows[i], right.rows[j], ac, bc);
            let hit = (i < left.len) & (j < right.len) & matches & (shared | !common);
            result.counts[i] += hit as Field;
        } }
    }
    result
}

// So few pairs cost less than the classes of all rows.
fn few<let A: u32, let B: u32>() -> bool { A * B <= 6 * (A + B) }

fn assert_bound<let A: u32, let VA: u32, let V: u32>(table: Table<A, VA>, columns: [u32; V], used: [bool; V]) {
    for v in 0..V { if used[v] {
        for i in 0..A { assert((i >= table.len) | get(table.rows[i], columns[v]).bound, "unbound join key"); }
    } }
}
