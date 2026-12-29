//! Choose the order of the two factors of each public R1CS product.
//! A live A column needs a query in G1. A live B column needs queries in
//! both G1 and G2. Count the latter as three base-field points in total.
//! This is a heuristic for the work of the prover, never a validity test.
use super::{Fr, Template};

#[derive(Clone, Default)]
struct Column {
    occurrences: usize,
    last_left: usize,
    original: [bool; 2],
    chosen: [bool; 2],
}

// The extra cost of placing this factor on B instead of A. Give more
// weight to columns with few chances to appear elsewhere. Use fixed
// integer arithmetic so independent compilations agree on all ties.
fn cost(row: &[(Fr, usize)], columns: &[Column]) -> i64 {
    row.iter()
        .map(|&(_, j)| {
            let col = &columns[j];
            let [a, b] = col.chosen;
            (3 * i64::from(!b) - i64::from(!a)) * 100 / col.occurrences as i64
        })
        .sum()
}

pub(super) fn orient(t: &mut Template) {
    let [a, b, _] = t.matrices.as_mut_slice() else {
        unreachable!("checked R1CS template");
    };
    let mut columns = vec![Column::default(); t.variables];
    // The reduction appends the constant and public inputs on A.
    for col in &mut columns[..t.inputs] {
        col.original[0] = true;
        col.chosen[0] = true;
    }
    for (i, (left, right)) in a.iter().zip(&*b).enumerate() {
        for &(_, j) in left {
            columns[j].original[0] = true;
            columns[j].occurrences += 1;
            columns[j].last_left = i + 1;
        }
        for &(_, j) in right {
            let col = &mut columns[j];
            col.original[1] = true;
            col.occurrences += 1;
            // A column in both factors is live on both sides either way.
            if col.last_left == i + 1 {
                col.chosen = [true; 2];
            }
        }
    }
    let mut swaps = Vec::with_capacity(a.len());
    for (left, right) in a.iter().zip(&*b) {
        let swap = cost(right, &columns) > cost(left, &columns);
        swaps.push(swap);
        for &(_, j) in left {
            columns[j].chosen[usize::from(swap)] = true;
        }
        for &(_, j) in right {
            columns[j].chosen[usize::from(!swap)] = true;
        }
    }
    // Retain the original matrices unless both B and total work shrink.
    let [da, db] = [0, 1].map(|side| {
        columns
            .iter()
            .map(|c| i64::from(c.chosen[side]) - i64::from(c.original[side]))
            .sum::<i64>()
    });
    if db < 0 && da + 3 * db < 0 {
        // The only edit is x*y=z -> y*x=z at the same row index.
        for ((left, right), swap) in a.iter_mut().zip(b).zip(swaps) {
            if swap {
                std::mem::swap(left, right);
            }
        }
    }
}

#[cfg(test)]
mod tests;
