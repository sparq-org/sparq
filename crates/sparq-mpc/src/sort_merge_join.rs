//! Joins of two secret-shared tables by sorting instead of comparing all pairs.
//!
//! [`crate::join::HiddenValueJoin::fully_oblivious_batched_join`] runs one shared equality
//! test per pair of rows. The operations here put the rows of both tables into one list in
//! key order, so that equal keys are neighbours, and then need one equality test per row.
//! They are methods of [`TableCircuit`]; read [`crate::shared_table`] first for the terms,
//! the security model and what a shared table reveals.
//!
//! # Which join
//!
//! | Operation | Output rows | Condition |
//! |---|---|---|
//! | [`TableCircuit::join_on_unique_key`] | each right row that has a match, with the left cells | no key occurs twice among the valid left rows |
//! | [`TableCircuit::outer_join_on_unique_key`] | each right row, with the left cells or zeros | the same |
//! | [`TableCircuit::semi_join`], [`TableCircuit::anti_join`] | each right row that has a match, or that has none | none |
//! | [`TableCircuit::join_aggregate`] | one shared COUNT or SUM over all matching pairs | none |
//!
//! With unique left keys, a join has at most one output row per right row, so the output
//! fits in the right table's size. With repeated keys on both sides the number of matching
//! pairs can be the product of the sizes. These operations then give an aggregate over the
//! pairs, but not the pairs themselves. For those use the all-pairs join.
//!
//! The uniqueness condition is checked on shares during the run. The parties open a masked
//! value that is zero exactly when the condition holds. A violation refuses the run and
//! reveals that some left key occurs twice, but not which one or how often.
//!
//! # How it works
//!
//! 1. Each row gets a table bit, 0 for left and 1 for right. The two tables are merged by
//!    the number `key * 2 + table bit`, so left rows come before right rows with the same
//!    key. Tables not in key order are sorted together by that number instead.
//! 2. One equality test per neighbouring pair marks the first row of each key.
//! 3. A prefix scan sums the left validity bits and the left cells within each key. With
//!    unique keys that sum is the one matching left row, or zero.
//! 4. A right row has a match when the summed validity is not zero. A semi-join only needs
//!    to know that there is a match, so its scan restarts at each valid left row, and
//!    repeated left keys do no harm.
//! 5. [`TableCircuit::compact`] moves the output rows to the front and cuts them to the
//!    caller's public bound.
//!
//! # Cost, and when all pairs is cheaper
//!
//! Let `m` be the total number of rows. A merge has `O(m log m)` compare-exchanges, a full
//! sort has `O(m log^2 m)`, and compaction moves `O(m log m)` rows. The all-pairs join named
//! above needs `|L| * |R|` equality tests, and selects every pair's payload once for the
//! output. The sort-merge join moves the whole key and payload through the network, so one of
//! its compare-exchanges costs more multiplications than one equality test. So all pairs is
//! cheaper in multiplications when:
//!
//! - one table is very small, because `|L| * |R|` is then close to `m`;
//! - both tables are small, and more so when they need a full sort;
//! - the public row binding already rules out most pairs.
//!
//! All pairs also needs fewer rounds, because all its tests run at once and the network has
//! one layer after another. Compare [`TableCircuit::comm`] for the sizes at hand: the counts
//! depend on public sizes only.
//!
//! [`crate::join::HiddenValueJoin::batched_join`] is a cheaper all-pairs join, but it opens
//! the result of each test and so reveals which pairs match.
//!
//! # Example
//!
//! ```
//! use sparq_mpc::{Fp, KeyedRow, ShamirBackend, TableCircuit};
//! let row = |key, cell| KeyedRow { key: Fp::new(key), cells: vec![Fp::new(cell)] };
//! let mut dealer = ShamirBackend::new(3)?.dealer();
//! let mut circuit = TableCircuit::new(&mut dealer)?;
//! // people(id; city) and orders(person; amount)
//! let people = circuit.share_keyed(&[row(1, 70), row(2, 71)], 1)?;
//! let orders = circuit.share_keyed(&[row(2, 500), row(9, 700)], 1)?;
//! let joined = circuit.join_on_unique_key(&people, &orders, 2)?;
//! let rows: Vec<_> = circuit.open_rows(&joined)?.into_iter().flatten().collect();
//! assert_eq!(rows, [[2, 500, 71].map(Fp::new)]); // key, amount, city
//! # Ok::<(), sparq_mpc::MpcError>(())
//! ```

use crate::compare::KEY_BITS;
use crate::partial::MpcError;
use crate::shamir::{self, Share};
use crate::shared_table::{
    check_column, constant, one_minus, recompose, KeyedTable, Lane, SharedTable, Sharing,
    TableCircuit,
};
use crate::Fp;

/// An aggregate over all matching pairs of rows, for [`TableCircuit::join_aggregate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aggregate {
    /// The number of matching pairs.
    Count,
    /// The sum of this left cell over all matching pairs.
    SumLeft(usize),
    /// The sum of this right cell over all matching pairs.
    SumRight(usize),
}

/// Both tables in one list in key order, with the table bit resolved.
struct Merged {
    /// `[table bit | key bits | validity | cells]`.
    lanes: Vec<Lane>,
    /// 1 for a valid left row.
    left: Vec<Sharing>,
    /// 1 for a valid right row.
    right: Vec<Sharing>,
    /// 1 for the first row of each key.
    starts: Vec<Sharing>,
}

/// The table bit is the lowest bit of the sort number.
const SORT_BITS: usize = 1 + KEY_BITS;
const VALID: usize = SORT_BITS;
const CELLS: usize = VALID + 1;

impl TableCircuit<'_> {
    /// Join each right row to the one left row with the same key.
    ///
    /// The output has exactly `bound` rows, valid rows first, in key order. Its cells are
    /// the key, then the right cells, then the left cells.
    ///
    /// Opens up to two bits. The first says whether some key occurs twice among the valid
    /// left rows; if so the run is refused. The second is opened only when `bound` is below
    /// the right table's size. It says whether more than `bound` rows matched; if so the run
    /// is refused.
    pub fn join_on_unique_key(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
    ) -> Result<SharedTable, MpcError> {
        self.join_unique(left, right, bound, false)
    }

    /// Like [`Self::join_on_unique_key`], but keep every valid right row (`OPTIONAL` with
    /// the right table as the required side).
    ///
    /// The cells are the key, the right cells, a bit that says whether the row has a match,
    /// and the left cells, which are 0 without a match. The overflow bit now says whether
    /// the right table has more than `bound` valid rows.
    pub fn outer_join_on_unique_key(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
    ) -> Result<SharedTable, MpcError> {
        self.join_unique(left, right, bound, true)
    }

    fn join_unique(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
        keep_unmatched: bool,
    ) -> Result<SharedTable, MpcError> {
        let width = 1 + right.cells() + usize::from(keep_unmatched) + left.cells();
        self.check_join_size(left, right, bound, width)?;
        let merged = self.merge_tables(left, right)?;
        let matches = self.sum_left(&merged, left.cells())?;

        // The `k`-th valid left row of a key sees the count `k`, so this sum of
        // `valid * (count - 1)` is zero exactly when every count stops at 1. It is below
        // `m^2`, so it cannot wrap around the field.
        let minus_one = Fp::one().neg();
        let excess: Vec<Sharing> = matches
            .iter()
            .map(|m| shamir::add_constant(&m[0], minus_one))
            .collect();
        let factors: Vec<_> = merged
            .left
            .iter()
            .zip(&excess)
            .map(|(l, e)| (&l[..], &e[..]))
            .collect();
        let repeats = self.inner_product(&factors)?;
        if !self.open_is_zero(&repeats)? {
            return Err(MpcError::Protocol(
                "sort-merge join: a key occurs more than once among the valid left rows".into(),
            ));
        }

        // An outer join keeps `matches[0]` as a cell instead: compaction clears invalid rows.
        let valid = if keep_unmatched {
            merged.right
        } else {
            let factors: Vec<_> = merged
                .right
                .iter()
                .zip(&matches)
                .map(|(r, m)| (&r[..], &m[0][..]))
                .collect();
            self.multiply(&factors)?
        };
        let lanes = merged
            .lanes
            .iter()
            .zip(valid)
            .zip(matches)
            .map(|((lane, valid), found)| {
                let mut out = right_row(lane, valid, right.cells())?;
                out.extend(found.into_iter().skip(usize::from(!keep_unmatched)));
                Ok(out)
            })
            .collect::<Result<Vec<_>, MpcError>>()?;
        self.finish(lanes, width, right.max_valid, bound)
    }

    /// Keep the right rows whose key occurs in the left table (`EXISTS`).
    ///
    /// The output has exactly `bound` rows, valid rows first, in key order. Its cells are
    /// the key, then the right cells. Left keys may repeat; left cells are not used. Opens
    /// only the overflow bit, as [`Self::join_on_unique_key`] does.
    pub fn semi_join(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
    ) -> Result<SharedTable, MpcError> {
        self.filter_by_match(left, right, bound, true)
    }

    /// Keep the right rows whose key does not occur in the left table (`NOT EXISTS`).
    /// Otherwise like [`Self::semi_join`].
    pub fn anti_join(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
    ) -> Result<SharedTable, MpcError> {
        self.filter_by_match(left, right, bound, false)
    }

    /// A shared COUNT or SUM over all pairs of a valid left row and a valid right row with
    /// the same key. Keys may repeat on both sides. Opens nothing, and needs no bound and no
    /// compaction.
    ///
    /// A SUM is computed modulo `p`. The caller must know from public limits on the cell
    /// values and row counts that the true sum is below `p`.
    pub fn join_aggregate(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        aggregate: Aggregate,
    ) -> Result<Vec<Share>, MpcError> {
        // Only the cell that is summed takes part.
        let (left, right) = match aggregate {
            Aggregate::Count => (left.with_cells(&[])?, right.with_cells(&[])?),
            Aggregate::SumLeft(c) => (left.with_cells(&[c])?, right.with_cells(&[])?),
            Aggregate::SumRight(c) => (left.with_cells(&[])?, right.with_cells(&[c])?),
        };
        let merged = self.merge_tables(&left, &right)?;
        let sums = self.sum_left(&merged, left.cells())?;
        let weights = match aggregate {
            Aggregate::SumRight(_) => {
                let factors: Vec<_> = merged
                    .right
                    .iter()
                    .zip(&merged.lanes)
                    .map(|(r, lane)| (&r[..], &lane[CELLS][..]))
                    .collect();
                self.multiply(&factors)?
            }
            _ => merged.right,
        };
        let of_interest = left.cells();
        let factors: Vec<_> = weights
            .iter()
            .zip(&sums)
            .map(|(w, s)| (&w[..], &s[of_interest][..]))
            .collect();
        self.inner_product(&factors)
    }

    fn filter_by_match(
        &mut self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
        keep_matched: bool,
    ) -> Result<SharedTable, MpcError> {
        let width = 1 + right.cells();
        self.check_join_size(left, right, bound, width)?;
        let merged = self.merge_tables(&left.with_cells(&[])?, right)?;

        // Restart at the first row of a key and at every valid left row, so the running
        // value is a bit: "the last restart was a valid left row".
        let factors: Vec<_> = merged
            .starts
            .iter()
            .zip(&merged.left)
            .map(|(s, l)| (&s[..], &l[..]))
            .collect();
        let both = self.multiply(&factors)?;
        let restarts = merged
            .starts
            .iter()
            .zip(&merged.left)
            .zip(&both)
            .map(|((s, l), b)| shamir::sub_shares(&shamir::add_shares(s, l)?, b))
            .collect::<Result<Vec<_>, _>>()?;
        let values = merged.left.iter().map(|l| vec![l.clone()]).collect();
        let found = self.running_sums(restarts, values)?;

        let wanted: Vec<Sharing> = found
            .into_iter()
            .map(|mut f| {
                let found = f.remove(0);
                if keep_matched {
                    found
                } else {
                    one_minus(&found)
                }
            })
            .collect();
        let factors: Vec<_> = merged
            .right
            .iter()
            .zip(&wanted)
            .map(|(r, w)| (&r[..], &w[..]))
            .collect();
        let kept = self.multiply(&factors)?;
        let lanes = merged
            .lanes
            .iter()
            .zip(kept)
            .map(|(lane, valid)| right_row(lane, valid, right.cells()))
            .collect::<Result<Vec<_>, _>>()?;
        self.finish(lanes, width, right.max_valid, bound)
    }

    /// Before any step: the largest table of a join has all rows, or `bound` rows if that is
    /// more, at the width of the output.
    fn check_join_size(
        &self,
        left: &KeyedTable,
        right: &KeyedTable,
        bound: usize,
        width: usize,
    ) -> Result<(), MpcError> {
        let rows = left.rows().saturating_add(right.rows());
        self.check_size(rows.max(bound), width)
    }

    fn finish(
        &mut self,
        lanes: Vec<Lane>,
        cells: usize,
        max_valid: usize,
        bound: usize,
    ) -> Result<SharedTable, MpcError> {
        let table = SharedTable::new(lanes, cells, max_valid, self.t);
        let compacted = self.compact(&table, bound)?;
        self.accept(compacted)
    }

    /// Steps 1 and 2 of the module docs.
    fn merge_tables(&mut self, left: &KeyedTable, right: &KeyedTable) -> Result<Merged, MpcError> {
        self.check_keyed(left)?;
        self.check_keyed(right)?;
        let cells = left.cells().max(right.cells());
        self.check_size(left.rows().saturating_add(right.rows()), cells)?;
        let mut lanes: Vec<Lane> = Vec::with_capacity(left.rows() + right.rows());
        for (table, bit) in [(left, Fp::zero()), (right, Fp::one())] {
            for row in &table.lanes {
                let mut lane = Vec::with_capacity(CELLS + cells);
                lane.push(constant(self.n, bit));
                lane.extend(row.iter().cloned());
                lane.resize(CELLS + cells, constant(self.n, Fp::zero()));
                lanes.push(lane);
            }
        }
        let lanes = if left.is_sorted() && right.is_sorted() {
            self.merge_lanes(lanes, left.rows(), SORT_BITS)?
        } else {
            self.sort_lanes(&mut lanes, SORT_BITS)?;
            lanes
        };

        let factors: Vec<_> = lanes.iter().map(|l| (&l[0][..], &l[VALID][..])).collect();
        let is_right = self.multiply(&factors)?;
        let is_left = lanes
            .iter()
            .zip(&is_right)
            .map(|(lane, r)| shamir::sub_shares(&lane[VALID], r))
            .collect::<Result<Vec<_>, _>>()?;

        let neighbours: Vec<(&[Sharing], &[Sharing])> = lanes
            .windows(2)
            .map(|w| (&w[0][1..SORT_BITS], &w[1][1..SORT_BITS]))
            .collect();
        let same = self.equal(&neighbours)?;
        let starts = lanes
            .first()
            .map(|_| constant(self.n, Fp::one()))
            .into_iter()
            .chain(same.iter().map(|s| one_minus(s)))
            .collect();
        Ok(Merged {
            lanes,
            left: is_left,
            right: is_right,
            starts,
        })
    }

    /// For each row, `[count, sum of each left cell]` over the valid left rows of its key up
    /// to and including itself. A right row comes after all left rows of its key, so it sees
    /// the full sums.
    fn sum_left(&mut self, merged: &Merged, cells: usize) -> Result<Vec<Lane>, MpcError> {
        let factors: Vec<(&[Share], &[Share])> = merged
            .left
            .iter()
            .zip(&merged.lanes)
            .flat_map(|(l, lane)| {
                lane[CELLS..CELLS + cells]
                    .iter()
                    .map(move |cell| (&l[..], &cell[..]))
            })
            .collect();
        let mut own = self.multiply(&factors)?.into_iter();
        let values = merged
            .left
            .iter()
            .map(|l| {
                std::iter::once(l.clone())
                    .chain(own.by_ref().take(cells))
                    .collect()
            })
            .collect();
        self.running_sums(merged.starts.clone(), values)
    }

    /// Running sums of each value column that restart, at rows whose `restarts` bit is 1,
    /// from that row's own value. Row 0 always restarts.
    fn running_sums(
        &mut self,
        restarts: Vec<Sharing>,
        values: Vec<Lane>,
    ) -> Result<Vec<Lane>, MpcError> {
        // A block of rows is summed up by "does it contain a restart" and its sums since the
        // last one. Blocks that begin at row 0 are never the later operand, so their restart
        // bit is not needed.
        type Block = (Option<Sharing>, Lane);
        let mut blocks: Vec<Block> = restarts
            .into_iter()
            .zip(values)
            .enumerate()
            .map(|(i, (restart, value))| ((i > 0).then_some(restart), value))
            .collect();
        self.prefix_scan(&mut blocks, |c, pairs| {
            let keeps: Vec<Sharing> = pairs
                .iter()
                .map(|(_, later)| {
                    one_minus(later.0.as_ref().expect("a later block is not at row 0"))
                })
                .collect();
            let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
            for ((earlier, _), keep) in pairs.iter().zip(&keeps) {
                factors.extend(earlier.1.iter().map(|v| (&keep[..], &v[..])));
                if let Some(restart) = &earlier.0 {
                    factors.push((keep, restart));
                }
            }
            let mut products = c.multiply(&factors)?.into_iter();
            let mut out = Vec::with_capacity(pairs.len());
            for (earlier, later) in pairs {
                let sums = later
                    .1
                    .iter()
                    .map(|v| shamir::add_shares(v, &products.next().expect("one per column")))
                    .collect::<Result<Lane, _>>()?;
                // later OR (NOT later AND earlier)
                let restart = match (&earlier.0, &later.0) {
                    (Some(_), Some(later)) => Some(shamir::add_shares(
                        later,
                        &products.next().expect("one per restart bit"),
                    )?),
                    _ => None,
                };
                out.push((restart, sums));
            }
            Ok(out)
        })?;
        Ok(blocks.into_iter().map(|(_, sums)| sums).collect())
    }
}

impl KeyedTable {
    /// The same rows with only the named cells.
    fn with_cells(&self, columns: &[usize]) -> Result<KeyedTable, MpcError> {
        for &column in columns {
            check_column(column, self.cells)?;
        }
        let mut table = self.clone();
        table.cells = columns.len();
        for (lane, source) in table.lanes.iter_mut().zip(&self.lanes) {
            // In a keyed lane the validity bit follows the key bits.
            lane.truncate(KEY_BITS + 1);
            lane.extend(columns.iter().map(|&c| source[KEY_BITS + 1 + c].clone()));
        }
        Ok(table)
    }
}

/// `[valid | key | right cells]` from a merged lane.
fn right_row(lane: &Lane, valid: Sharing, cells: usize) -> Result<Lane, MpcError> {
    let mut out = vec![valid, recompose(&lane[1..SORT_BITS])?];
    out.extend(lane[CELLS..CELLS + cells].iter().cloned());
    Ok(out)
}

#[cfg(test)]
mod tests;
