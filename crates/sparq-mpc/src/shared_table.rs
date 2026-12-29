//! Secret-shared tables: oblivious sort, merge and compaction.
//!
//! A [`TableCircuit`] works on rows whose key, payload cells and validity bit are all
//! secret-shared. Once the inputs are shared, it computes on shares only, and it picks every
//! row index and every layer size from public numbers only. [`crate::sort_merge_join`]
//! builds joins on it.
//!
//! # Terms
//!
//! - **Key**: any canonical [`Fp`], for example an output of
//!   [`crate::term_encode::encode_term`]. It is shared bit by bit, so a comparison works on
//!   existing sharings. Keys are ordered by their canonical representative in `0..p`.
//!   That order has no meaning for RDF terms, but it puts equal keys next to each other.
//! - **Cell**: one shared field element of payload.
//! - **Validity bit**: a shared 0 or 1. A row whose bit is 0 is not part of the table, but
//!   its presence in the arrays is public.
//!
//! # Operations
//!
//! - **Compare-exchange.** A shared bit `a > b` is computed from the shared key bits with a
//!   tree of multiplications. It then drives `x + bit * (y - x)` on every element of both
//!   rows. Nothing is opened.
//! - **Sort** ([`TableCircuit::sort`]): Batcher's network, `O(n log^2 n)` compare-exchanges.
//!   Ties end up in an unspecified order.
//! - **Merge** of two sorted tables, used by the joins: one stage of Batcher's network,
//!   `O(n log n)` compare-exchanges. A holder that shares its own table sorts it first, in
//!   the clear ([`TableCircuit::share_keyed`]), so such tables need no oblivious sort.
//! - **Compaction** ([`TableCircuit::compact`]): moves the valid rows to the front in their
//!   existing order, with `O(n log n)` row moves. Each valid row must move left by the number
//!   of invalid rows before it. That number is computed in shared binary, and the rows then
//!   move by 1, 2, 4, ... places under its shared bits. Two valid rows never meet, because
//!   the invalid rows between them are exactly the difference of their distances.
//!
//! # What the parties learn
//!
//! Row counts, cell counts and output bounds are public. [`TableCircuit::sort`],
//! [`TableCircuit::compact`] and the share methods open nothing.
//! [`TableCircuit::key_by`] opens uniformly random values. The remaining openings are the
//! `open_*` methods, [`TableCircuit::accept`] and the check of the joins on a unique key, and
//! each states what it reveals.
//! [`TableCircuit::steps`] lists every communication step. For fixed public sizes the list
//! is the same for all data, except that a refused run stops at the opening that refused it.
//!
//! # Security model
//!
//! Honest majority, semi-honest, as in [`crate::compare`]: no deviating party is detected.
//! A holder is trusted to share real bits, and to sort its own table. This is an in-process
//! simulation with a trusted dealer, and it has had no external review.
//!
//! # Cost
//!
//! [`TableCircuit::comm`] counts the steps that were run. One multiplication is one degree
//! reduction, and all independent multiplications of a step share one round.

use crate::compare::{check_party_count, KEY_BITS};
use crate::field::{Fp, P};
use crate::metrics::CommCounter;
use crate::oblivious::{SecretColumn, SortingNetwork};
use crate::oblivious_join::MAX_SLOT_WORK;
use crate::partial::MpcError;
use crate::randomness::{
    checked_oblivious_shuffle, checked_shared_nonzero_mask, checked_vss_own_input,
    DistributedRandomness,
};
use crate::shamir::{self, ShamirDealer, Share};

/// Most rows one [`TableCircuit`] operation accepts. A join counts both of its inputs.
pub const MAX_TABLE_ROWS: usize = 1 << 13;

/// Most payload cells per row.
pub const MAX_TABLE_CELLS: usize = 1 << 8;

/// Bounds the memory of one operation, in shares: parties times rows times the sharings of a
/// row, which are its key bits, its cells and a few single bits.
const MAX_TABLE_SHARES: usize = 1 << 25;

/// One shared field element: a share for each party.
pub(crate) type Sharing = Vec<Share>;

/// One row as a flat list of sharings.
pub(crate) type Lane = Vec<Sharing>;

/// Position of the validity bit in a [`KeyedTable`] lane. The key bits come first.
const KEYED_VALID: usize = KEY_BITS;

/// A holder's plaintext row, before sharing. `Debug` prints no value.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyedRow {
    /// The private join or sort key.
    pub key: Fp,
    /// The private payload.
    pub cells: Vec<Fp>,
}

impl std::fmt::Debug for KeyedRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyedRow")
            .field("key", &"<redacted>")
            .field("cells", &self.cells.len())
            .finish()
    }
}

/// A shared table with a shared key per row, held as key bits.
#[derive(Debug, Clone)]
pub struct KeyedTable {
    /// `[key bits, lowest first | validity | cells]`.
    pub(crate) lanes: Vec<Lane>,
    pub(crate) cells: usize,
    /// Whether the rows are known to be in key order. Public: it follows from how the
    /// table was made.
    pub(crate) sorted: bool,
    /// Public upper bound on the number of valid rows.
    pub(crate) max_valid: usize,
    threshold: usize,
}

impl KeyedTable {
    /// Number of rows, valid or not.
    pub fn rows(&self) -> usize {
        self.lanes.len()
    }

    /// Number of payload cells per row.
    pub fn cells(&self) -> usize {
        self.cells
    }

    /// Whether the rows are known to be in key order.
    pub fn is_sorted(&self) -> bool {
        self.sorted
    }

    /// The same rows with the key as cell 0. Local.
    pub fn into_table(self) -> Result<SharedTable, MpcError> {
        let lanes = self
            .lanes
            .into_iter()
            .map(|lane| {
                let mut out = Vec::with_capacity(2 + self.cells);
                out.push(lane[KEYED_VALID].clone());
                out.push(recompose(&lane[..KEY_BITS])?);
                out.extend(lane.into_iter().skip(KEYED_VALID + 1));
                Ok(out)
            })
            .collect::<Result<_, MpcError>>()?;
        Ok(SharedTable {
            lanes,
            cells: self.cells + 1,
            max_valid: self.max_valid,
            threshold: self.threshold,
        })
    }
}

/// A shared table without a key. The cells of an invalid row are unspecified shared
/// values; the `open_*` methods clear them first.
#[derive(Debug, Clone)]
pub struct SharedTable {
    /// `[validity | cells]`.
    pub(crate) lanes: Vec<Lane>,
    pub(crate) cells: usize,
    /// Public upper bound on the number of valid rows.
    pub(crate) max_valid: usize,
    threshold: usize,
}

impl SharedTable {
    pub(crate) fn new(lanes: Vec<Lane>, cells: usize, max_valid: usize, threshold: usize) -> Self {
        SharedTable {
            lanes,
            cells,
            max_valid,
            threshold,
        }
    }

    /// Number of rows, valid or not.
    pub fn rows(&self) -> usize {
        self.lanes.len()
    }

    /// Number of cells per row.
    pub fn cells(&self) -> usize {
        self.cells
    }

    /// Keep only the named cells, in the given order. Local.
    pub fn project(&self, columns: &[usize]) -> Result<SharedTable, MpcError> {
        check_cells(columns.len())?;
        for &column in columns {
            check_column(column, self.cells)?;
        }
        let lanes = self
            .lanes
            .iter()
            .map(|lane| {
                std::iter::once(lane[0].clone())
                    .chain(columns.iter().map(|&c| lane[1 + c].clone()))
                    .collect()
            })
            .collect();
        Ok(SharedTable {
            lanes,
            cells: columns.len(),
            max_valid: self.max_valid,
            threshold: self.threshold,
        })
    }
}

/// A table cut to a public bound, with the shared bit that says whether rows were lost.
///
/// The table is only reachable through [`TableCircuit::accept`], which refuses a lossy cut,
/// or [`Self::into_parts`], which hands the bit to the caller.
#[derive(Debug, Clone)]
pub struct Compacted {
    table: SharedTable,
    overflow: Option<Sharing>,
}

impl Compacted {
    /// Whether an overflow is possible at all, judged from public sizes.
    pub fn can_overflow(&self) -> bool {
        self.overflow.is_some()
    }

    /// The table and the unopened overflow bit. The bit is 1 when valid rows were cut off,
    /// and `None` when the public sizes rule that out.
    pub fn into_parts(self) -> (SharedTable, Option<Vec<Share>>) {
        (self.table, self.overflow)
    }
}

/// One communication step of a [`TableCircuit`]. Every number is a public size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitStep {
    /// This many values were secret-shared.
    Share(usize),
    /// This many independent multiplications ran in one round.
    Multiply(usize),
    /// This many values were opened to all parties in one round.
    Open(usize),
    /// A table was shuffled. The numbers are the model of
    /// [`crate::oblivious::ShuffleCost`]: conditional swaps times elements per row, and
    /// rounds.
    Shuffle {
        /// Modelled multiplications.
        multiplications: usize,
        /// Modelled rounds.
        rounds: usize,
    },
}

/// Runs table operations on one source of sharing randomness and records each step.
pub struct TableCircuit<'a> {
    source: &'a mut (dyn DistributedRandomness + 'a),
    pub(crate) n: usize,
    pub(crate) t: usize,
    steps: Vec<CircuitStep>,
    /// Every value opened so far, in order.
    #[cfg(test)]
    pub(crate) opened: Vec<Fp>,
}

impl std::fmt::Debug for TableCircuit<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableCircuit")
            .field("parties", &self.n)
            .field("threshold", &self.t)
            .field("steps", &self.steps.len())
            .finish()
    }
}

impl<'a> TableCircuit<'a> {
    /// A circuit that draws all its randomness from `dealer`.
    pub fn new(dealer: &'a mut ShamirDealer) -> Result<Self, MpcError> {
        Self::through(dealer)
    }

    pub(crate) fn through(
        source: &'a mut (dyn DistributedRandomness + 'a),
    ) -> Result<Self, MpcError> {
        let (n, t) = (source.parties(), source.threshold());
        check_party_count(n, t)?;
        Ok(TableCircuit {
            source,
            n,
            t,
            steps: Vec::new(),
            #[cfg(test)]
            opened: Vec::new(),
        })
    }

    /// Every communication step so far, in order.
    pub fn steps(&self) -> &[CircuitStep] {
        &self.steps
    }

    /// The communication of [`Self::steps`], counting the re-sharings of every
    /// multiplication except those inside a modelled shuffle.
    pub fn comm(&self) -> Result<CommCounter, MpcError> {
        let mut c = CommCounter::new(self.n);
        for step in &self.steps {
            match *step {
                CircuitStep::Share(k) => c.record_deals(k as u64)?,
                CircuitStep::Multiply(k) => c.record_mult_round(k as u64, self.t)?,
                CircuitStep::Open(k) => c.record_open_round(k as u64)?,
                CircuitStep::Shuffle {
                    multiplications,
                    rounds,
                } => c.record_modelled_mults(multiplications as u64, rounds as u64)?,
            }
        }
        Ok(c)
    }

    // -----------------------------------------------------------------------------------
    // Inputs
    // -----------------------------------------------------------------------------------

    /// Share a holder's own keyed rows, each with `cells` payload cells.
    ///
    /// The holder first sorts its rows by key in the clear, which costs nothing and lets a
    /// join merge instead of sort. The row count and `cells` become public. A row of any
    /// other width is refused before anything is shared.
    pub fn share_keyed(&mut self, rows: &[KeyedRow], cells: usize) -> Result<KeyedTable, MpcError> {
        self.check_size(rows.len(), cells)?;
        if rows.iter().any(|r| r.cells.len() != cells) {
            return Err(width_mismatch(cells));
        }
        let mut ordered: Vec<&KeyedRow> = rows.iter().collect();
        ordered.sort_by_key(|r| r.key.value());
        let mut lanes = Vec::with_capacity(rows.len());
        for row in ordered {
            let mut lane = Vec::with_capacity(KEYED_VALID + 1 + cells);
            for k in 0..KEY_BITS {
                lane.push(self.share_input(Fp::new((row.key.value() >> k) & 1))?);
            }
            lane.push(self.share_input(Fp::one())?);
            for &cell in &row.cells {
                lane.push(self.share_input(cell)?);
            }
            lanes.push(lane);
        }
        self.record(CircuitStep::Share(rows.len() * (KEYED_VALID + 1 + cells)));
        Ok(KeyedTable {
            lanes,
            cells,
            sorted: true,
            max_valid: rows.len(),
            threshold: self.t,
        })
    }

    /// Share a holder's own rows without a key, in the given order.
    pub fn share_table(&mut self, rows: &[Vec<Fp>], cells: usize) -> Result<SharedTable, MpcError> {
        self.check_size(rows.len(), cells)?;
        if rows.iter().any(|r| r.len() != cells) {
            return Err(width_mismatch(cells));
        }
        let mut lanes = Vec::with_capacity(rows.len());
        for row in rows {
            let mut lane = vec![self.share_input(Fp::one())?];
            for &cell in row {
                lane.push(self.share_input(cell)?);
            }
            lanes.push(lane);
        }
        self.record(CircuitStep::Share(rows.len() * (1 + cells)));
        Ok(SharedTable::new(lanes, cells, rows.len(), self.t))
    }

    /// Turn a shared column into the table's key, so the output of one operation can be
    /// sorted or joined again. All cells are kept.
    ///
    /// The column is decomposed into shared bits. For each row the parties make a random
    /// shared mask `r` from random shared bits, open `column + r`, and subtract `r` again on
    /// shared bits. The openings are the squares that make the random bits, and the masked
    /// column. The masked column is uniform up to a statistical distance of `1/p`, because
    /// `r` is uniform on `0..=p`.
    pub fn key_by(&mut self, table: &SharedTable, column: usize) -> Result<KeyedTable, MpcError> {
        self.check_table(&table.lanes, table.threshold)?;
        self.check_size(table.rows(), table.cells)?;
        check_column(column, table.cells)?;
        let values: Vec<&[Share]> = table.lanes.iter().map(|l| &l[1 + column][..]).collect();
        let bits = self.decompose(&values)?;
        let lanes = bits
            .into_iter()
            .zip(&table.lanes)
            .map(|(mut lane, row)| {
                lane.extend(row.iter().cloned());
                lane
            })
            .collect();
        Ok(KeyedTable {
            lanes,
            cells: table.cells,
            sorted: false,
            max_valid: table.max_valid,
            threshold: self.t,
        })
    }

    // -----------------------------------------------------------------------------------
    // Sort and merge
    // -----------------------------------------------------------------------------------

    /// Sort by key, ascending. Opens nothing. Invalid rows are sorted by their key like
    /// any other row.
    pub fn sort(&mut self, table: &KeyedTable) -> Result<KeyedTable, MpcError> {
        self.check_table(&table.lanes, table.threshold)?;
        self.check_size(table.rows(), table.cells)?;
        let mut sorted = table.clone();
        if !table.sorted {
            self.sort_lanes(&mut sorted.lanes, KEY_BITS)?;
            sorted.sorted = true;
        }
        Ok(sorted)
    }

    /// Sort lanes by the number in their first `key_width` bits.
    pub(crate) fn sort_lanes(
        &mut self,
        lanes: &mut [Lane],
        key_width: usize,
    ) -> Result<(), MpcError> {
        for layer in SortingNetwork::try_new(lanes.len())?.into_layers() {
            self.compare_exchange(lanes, &layer, key_width)?;
        }
        Ok(())
    }

    /// Merge two sorted runs, `lanes[..split]` and `lanes[split..]`, by the number in their
    /// first `key_width` bits.
    pub(crate) fn merge_lanes(
        &mut self,
        lanes: Vec<Lane>,
        split: usize,
        key_width: usize,
    ) -> Result<Vec<Lane>, MpcError> {
        let network = MergeNetwork::new(split, lanes.len() - split);
        let mut lanes = lanes;
        for layer in &network.layers {
            self.compare_exchange(&mut lanes, layer, key_width)?;
        }
        let mut slots: Vec<Option<Lane>> = lanes.into_iter().map(Some).collect();
        Ok(network
            .order
            .iter()
            .map(|&i| slots[i].take().expect("the order is a permutation"))
            .collect())
    }

    /// One layer of compare-exchanges on disjoint pairs `(i, j)`: afterwards the smaller key
    /// is at `i`.
    fn compare_exchange(
        &mut self,
        lanes: &mut [Lane],
        gates: &[(usize, usize)],
        key_width: usize,
    ) -> Result<(), MpcError> {
        let keys: Vec<(&[Sharing], &[Sharing])> = gates
            .iter()
            .map(|&(i, j)| (&lanes[i][..key_width], &lanes[j][..key_width]))
            .collect();
        let swaps = self.greater_than(&keys)?;
        let mut differences = Vec::new();
        for (gate, &(i, j)) in gates.iter().enumerate() {
            for (x, y) in lanes[i].iter().zip(&lanes[j]) {
                differences.push((gate, shamir::sub_shares(y, x)?));
            }
        }
        let factors: Vec<(&[Share], &[Share])> = differences
            .iter()
            .map(|(gate, d)| (&swaps[*gate][..], &d[..]))
            .collect();
        let mut moves = self.multiply(&factors)?.into_iter();
        for &(i, j) in gates {
            for w in 0..lanes[i].len() {
                let delta = moves.next().expect("one product per element");
                lanes[i][w] = shamir::add_shares(&lanes[i][w], &delta)?;
                lanes[j][w] = shamir::sub_shares(&lanes[j][w], &delta)?;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Compaction
    // -----------------------------------------------------------------------------------

    /// Move the valid rows to the front, keeping their order, and cut the table to `bound`
    /// rows, or pad it with invalid rows. Opens nothing.
    ///
    /// If more than `bound` rows are valid, the last ones are lost. The result carries a
    /// shared bit that says so: see [`Compacted`] and [`Self::accept`].
    pub fn compact(&mut self, table: &SharedTable, bound: usize) -> Result<Compacted, MpcError> {
        self.check_table(&table.lanes, table.threshold)?;
        self.check_size(table.rows().max(bound), table.cells)?;
        let mut lanes = self.compact_lanes(&table.lanes)?;
        // The valid rows are contiguous now, so row `bound` is valid exactly when more than
        // `bound` rows are.
        let overflow = (bound < table.max_valid).then(|| lanes[bound][0].clone());
        lanes.truncate(bound);
        while lanes.len() < bound {
            lanes.push(vec![constant(self.n, Fp::zero()); 1 + table.cells]);
        }
        Ok(Compacted {
            table: SharedTable::new(lanes, table.cells, table.max_valid.min(bound), self.t),
            overflow,
        })
    }

    /// Open the overflow bit, if the public sizes allow an overflow, and return the table.
    ///
    /// On overflow the run is refused and the parties learn that more than the bound's
    /// number of rows were valid. Otherwise they learn that at most that many were.
    pub fn accept(&mut self, compacted: Compacted) -> Result<SharedTable, MpcError> {
        if let Some(bit) = &compacted.overflow {
            if self.open_bits(&[bit])?[0] {
                return Err(MpcError::Protocol(format!(
                    "shared table: more valid rows than the public bound {} — refusing the \
                     truncated table",
                    compacted.table.rows()
                )));
            }
        }
        Ok(compacted.table)
    }

    /// The valid lanes first, in order, then all-zero lanes.
    fn compact_lanes(&mut self, lanes: &[Lane]) -> Result<Vec<Lane>, MpcError> {
        let n = lanes.len();
        // How far row `j` moves. A valid row has at most `j` invalid rows before it, so
        // `bit_length(j)` bits hold the distance.
        let mut counts = lanes
            .iter()
            .map(|lane| Ok(vec![one_minus(&lane[0])]))
            .collect::<Result<Vec<_>, MpcError>>()?;
        let count_bits = bit_length(n.saturating_sub(1));
        self.prefix_scan(&mut counts, |c, pairs| c.add_binary(pairs, count_bits))?;

        // Clear the cells and the distance of every invalid row.
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (j, lane) in lanes.iter().enumerate() {
            for cell in &lane[1..] {
                factors.push((&lane[0], cell));
            }
            for bit in &counts[j][..bit_length(j)] {
                factors.push((&lane[0], bit));
            }
        }
        let mut cleared = self.multiply(&factors)?.into_iter();
        // `[validity | cells | remaining distance bits]`
        let mut work: Vec<Lane> = lanes
            .iter()
            .enumerate()
            .map(|(j, lane)| {
                let kept = lane.len() - 1 + bit_length(j);
                std::iter::once(lane[0].clone())
                    .chain(cleared.by_ref().take(kept))
                    .collect()
            })
            .collect();

        let width = lanes.first().map_or(0, Vec::len);
        let mut step = 1;
        while step < n {
            // The lowest remaining distance bit says whether the row moves by `step`. Rows
            // before `step` have no such bit: they cannot move that far.
            let movers: Vec<Option<Sharing>> = work
                .iter_mut()
                .map(|lane| (lane.len() > width).then(|| lane.remove(width)))
                .collect();
            let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
            for (mover, lane) in movers.iter().zip(&work) {
                if let Some(mover) = mover {
                    factors.extend(lane.iter().map(|x| (&mover[..], &x[..])));
                }
            }
            let mut moved = self.multiply(&factors)?.into_iter();
            for j in step..n {
                for w in 0..work[j].len() {
                    let x = moved.next().expect("one product per element");
                    work[j][w] = shamir::sub_shares(&work[j][w], &x)?;
                    // A distance bit that does not fit the target position is 0.
                    if let Some(target) = work[j - step].get_mut(w) {
                        *target = shamir::add_shares(target, &x)?;
                    }
                }
            }
            step *= 2;
        }
        Ok(work)
    }

    /// Add shared binary numbers, keeping at most `max_bits` bits.
    fn add_binary(
        &mut self,
        pairs: &[(&Vec<Sharing>, &Vec<Sharing>)],
        max_bits: usize,
    ) -> Result<Vec<Vec<Sharing>>, MpcError> {
        // `both[k] = a_k AND b_k`, for all bits at once.
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (a, b) in pairs {
            factors.extend(a.iter().zip(b.iter()).map(|(x, y)| (&x[..], &y[..])));
        }
        let mut both = self.multiply(&factors)?.into_iter();
        struct Adder {
            /// `a_k XOR b_k` and `a_k AND b_k`; `None` where one number has no bit `k`.
            half: Vec<(Sharing, Option<Sharing>)>,
            carry: Option<Sharing>,
            sum: Vec<Sharing>,
        }
        let mut adders = Vec::with_capacity(pairs.len());
        for (a, b) in pairs {
            let mut half = Vec::new();
            for k in 0..a.len().max(b.len()) {
                half.push(match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => {
                        let and = both.next().expect("one product per shared position");
                        (xor(x, y, &and)?, Some(and))
                    }
                    (Some(x), None) | (None, Some(x)) => (x.clone(), None),
                    (None, None) => unreachable!("k is below the longer length"),
                });
            }
            adders.push(Adder {
                half,
                carry: None,
                sum: Vec::new(),
            });
        }
        let longest = adders.iter().map(|a| a.half.len()).max().unwrap_or(0);
        for k in 0..longest {
            let factors: Vec<(&[Share], &[Share])> = adders
                .iter()
                .filter_map(|a| Some((&a.half.get(k)?.0[..], &a.carry.as_ref()?[..])))
                .collect();
            let mut carried = self.multiply(&factors)?.into_iter();
            for adder in &mut adders {
                let Some((x, and)) = adder.half.get(k) else {
                    continue;
                };
                let (sum, through) = match &adder.carry {
                    None => (x.clone(), None),
                    Some(carry) => {
                        let through = carried.next().expect("one product per active adder");
                        (xor(x, carry, &through)?, Some(through))
                    }
                };
                // At most one of the two carry sources is 1.
                adder.carry = match (and, through) {
                    (Some(and), Some(through)) => Some(shamir::add_shares(and, &through)?),
                    (Some(only), None) => Some(only.clone()),
                    (None, only) => only,
                };
                adder.sum.push(sum);
            }
        }
        Ok(adders
            .into_iter()
            .map(|mut a| {
                a.sum.extend(a.carry);
                a.sum.truncate(max_bits);
                a.sum
            })
            .collect())
    }

    // -----------------------------------------------------------------------------------
    // Openings
    // -----------------------------------------------------------------------------------

    /// Open a table to all parties, row by row, as `Some(cells)` or `None`.
    ///
    /// This reveals which positions hold valid rows, and the cells of those rows. The
    /// position itself carries information unless the table was compacted, and the output of
    /// a join or sort is in key order: neighbours may share a key. Use [`Self::open_rows`]
    /// unless the order may be public.
    pub fn open_rows_in_order(
        &mut self,
        table: &SharedTable,
    ) -> Result<Vec<Option<Vec<Fp>>>, MpcError> {
        self.check_table(&table.lanes, table.threshold)?;
        let lanes = self.clear_invalid(&table.lanes)?;
        self.open_lanes(&lanes)
    }

    /// Shuffle a table, then open it to all parties. This reveals the number of valid rows
    /// and their cells, in random order.
    pub fn open_rows(&mut self, table: &SharedTable) -> Result<Vec<Option<Vec<Fp>>>, MpcError> {
        self.check_table(&table.lanes, table.threshold)?;
        let width = 1 + table.cells;
        let lanes = self.clear_invalid(&table.lanes)?;
        let column: SecretColumn = lanes.into_iter().map(|lane| lane.concat()).collect();
        let (column, cost) = checked_oblivious_shuffle(self.source, column)?;
        self.record(CircuitStep::Shuffle {
            multiplications: cost.switches * width,
            rounds: cost.depth_rounds,
        });
        let lanes: Vec<Lane> = column
            .iter()
            .map(|entry| entry.chunks(self.n).map(<[Share]>::to_vec).collect())
            .collect();
        self.open_lanes(&lanes)
    }

    /// Open one shared value, such as an aggregate, to all parties.
    pub fn open_value(&mut self, value: &[Share]) -> Result<Fp, MpcError> {
        Ok(self.open(&[value])?[0])
    }

    /// Multiply every cell by its row's validity bit.
    fn clear_invalid(&mut self, lanes: &[Lane]) -> Result<Vec<Lane>, MpcError> {
        let factors: Vec<(&[Share], &[Share])> = lanes
            .iter()
            .flat_map(|lane| lane[1..].iter().map(|cell| (&lane[0][..], &cell[..])))
            .collect();
        let mut cleared = self.multiply(&factors)?.into_iter();
        Ok(lanes
            .iter()
            .map(|lane| {
                std::iter::once(lane[0].clone())
                    .chain(cleared.by_ref().take(lane.len() - 1))
                    .collect()
            })
            .collect())
    }

    fn open_lanes(&mut self, lanes: &[Lane]) -> Result<Vec<Option<Vec<Fp>>>, MpcError> {
        let flat: Vec<&[Share]> = lanes.iter().flatten().map(|s| &s[..]).collect();
        let mut opened = self.open(&flat)?.into_iter();
        lanes
            .iter()
            .map(|lane| {
                let valid = as_bit(opened.next().expect("one value per element"))?;
                let cells: Vec<Fp> = opened.by_ref().take(lane.len() - 1).collect();
                Ok(valid.then_some(cells))
            })
            .collect()
    }

    fn open_bits(&mut self, bits: &[&[Share]]) -> Result<Vec<bool>, MpcError> {
        self.open(bits)?.into_iter().map(as_bit).collect()
    }

    /// Open whether a shared value is 0, and nothing else: the value is multiplied by a
    /// random nonzero mask first.
    pub(crate) fn open_is_zero(&mut self, value: &[Share]) -> Result<bool, MpcError> {
        let mask = checked_shared_nonzero_mask(self.source, self.n)?;
        self.record(CircuitStep::Share(1));
        let masked = self.multiply(&[(value, &mask)])?;
        Ok(self.open(&[&masked[0]])?[0] == Fp::zero())
    }

    // -----------------------------------------------------------------------------------
    // Bit circuits
    // -----------------------------------------------------------------------------------

    /// `a > b` for each pair of shared bit strings (lowest bit first, equal lengths).
    pub(crate) fn greater_than(
        &mut self,
        pairs: &[(&[Sharing], &[Sharing])],
    ) -> Result<Vec<Sharing>, MpcError> {
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (a, b) in pairs {
            factors.extend(a.iter().zip(b.iter()).map(|(x, y)| (&x[..], &y[..])));
        }
        let mut both = self.multiply(&factors)?.into_iter();
        let mut leaves = Vec::with_capacity(pairs.len());
        for (a, b) in pairs {
            let mut bits = Vec::with_capacity(a.len());
            for (x, y) in a.iter().zip(b.iter()) {
                let and = both.next().expect("one product per bit");
                let equal = one_minus(&xor(x, y, &and)?);
                // a AND NOT b
                bits.push((shamir::sub_shares(x, &and)?, equal));
            }
            leaves.push(bits);
        }
        self.compare_tree(leaves)
    }

    /// Combine per-bit `(greater, equal)` sharings, lowest bit first, into `a > b`.
    fn compare_tree(
        &mut self,
        leaves: Vec<Vec<(Sharing, Sharing)>>,
    ) -> Result<Vec<Sharing>, MpcError> {
        // `equal` is dropped on the block that holds the lowest bit: nothing below it needs
        // to know.
        type Block = (Sharing, Option<Sharing>);
        let mut rows: Vec<Vec<Block>> = leaves
            .into_iter()
            .map(|bits| {
                bits.into_iter()
                    .enumerate()
                    .map(|(k, (gt, eq))| (gt, (k > 0).then_some(eq)))
                    .collect()
            })
            .collect();
        while rows.iter().any(|blocks| blocks.len() > 1) {
            let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
            for blocks in &rows {
                for pair in blocks.chunks_exact(2) {
                    let high_equal = pair[1].1.as_ref().expect("not the lowest block");
                    factors.push((high_equal, &pair[0].0));
                    if let Some(low_equal) = &pair[0].1 {
                        factors.push((high_equal, low_equal));
                    }
                }
            }
            let mut products = self.multiply(&factors)?.into_iter();
            let mut next = Vec::with_capacity(rows.len());
            for blocks in &rows {
                let mut merged: Vec<Block> = Vec::with_capacity(blocks.len().div_ceil(2));
                for pair in blocks.chunks(2) {
                    let [low, high] = pair else {
                        merged.push(pair[0].clone());
                        continue;
                    };
                    let from_low = products.next().expect("one product per pair");
                    let equal = low
                        .1
                        .is_some()
                        .then(|| products.next().expect("one more product"));
                    merged.push((shamir::add_shares(&high.0, &from_low)?, equal));
                }
                next.push(merged);
            }
            rows = next;
        }
        rows.into_iter()
            .map(|mut blocks| {
                blocks
                    .pop()
                    .map(|(gt, _)| gt)
                    .ok_or_else(|| MpcError::Protocol("shared table: empty key".into()))
            })
            .collect()
    }

    /// `a == b` for each pair of shared bit strings of equal length.
    pub(crate) fn equal(
        &mut self,
        pairs: &[(&[Sharing], &[Sharing])],
    ) -> Result<Vec<Sharing>, MpcError> {
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (a, b) in pairs {
            factors.extend(a.iter().zip(b.iter()).map(|(x, y)| (&x[..], &y[..])));
        }
        let mut both = self.multiply(&factors)?.into_iter();
        let mut rows = Vec::with_capacity(pairs.len());
        for (a, b) in pairs {
            let bits = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| Ok(one_minus(&xor(x, y, &both.next().expect("one product"))?)))
                .collect::<Result<Vec<Sharing>, MpcError>>()?;
            rows.push(bits);
        }
        self.all_of(rows)
    }

    /// The AND of each non-empty list of shared bits, for lists of one length.
    pub(crate) fn all_of(&mut self, lists: Vec<Vec<Sharing>>) -> Result<Vec<Sharing>, MpcError> {
        let mut rows = lists;
        while rows.iter().any(|bits| bits.len() > 1) {
            let factors: Vec<(&[Share], &[Share])> = rows
                .iter()
                .flat_map(|bits| bits.chunks_exact(2).map(|p| (&p[0][..], &p[1][..])))
                .collect();
            let mut products = self.multiply(&factors)?.into_iter();
            rows = rows
                .iter()
                .map(|bits| {
                    bits.chunks(2)
                        .map(|p| match p {
                            [_, _] => products.next().expect("one product per pair"),
                            odd => odd[0].clone(),
                        })
                        .collect()
                })
                .collect();
        }
        rows.into_iter()
            .map(|mut bits| {
                bits.pop()
                    .ok_or_else(|| MpcError::Protocol("shared table: empty key".into()))
            })
            .collect()
    }

    /// Replace each item by the combination of all items up to and including it, for an
    /// associative `combine(earlier, later)`. Fewer than `2n` combinations in fewer than
    /// `2 log2(n) + 1` layers (Brent and Kung's prefix circuit).
    pub(crate) fn prefix_scan<T>(
        &mut self,
        items: &mut [T],
        mut combine: impl FnMut(&mut Self, &[(&T, &T)]) -> Result<Vec<T>, MpcError>,
    ) -> Result<(), MpcError> {
        for layer in scan_layers(items.len()) {
            let pairs: Vec<(&T, &T)> = layer
                .iter()
                .map(|&(earlier, later)| (&items[earlier], &items[later]))
                .collect();
            let combined = combine(self, &pairs)?;
            for (&(_, later), value) in layer.iter().zip(combined) {
                items[later] = value;
            }
        }
        Ok(())
    }

    /// The [`KEY_BITS`] shared bits of each value's canonical representative.
    fn decompose(&mut self, values: &[&[Share]]) -> Result<Vec<Lane>, MpcError> {
        if values.is_empty() {
            return Ok(Vec::new());
        }
        let mut random = self.random_bits(values.len() * KEY_BITS)?.into_iter();
        let masks: Vec<Lane> = values
            .iter()
            .map(|_| random.by_ref().take(KEY_BITS).collect())
            .collect();
        let masked = values
            .iter()
            .zip(&masks)
            .map(|(value, mask)| shamir::add_shares(value, &recompose(mask)?))
            .collect::<Result<Vec<_>, _>>()?;
        let refs: Vec<&[Share]> = masked.iter().map(|m| &m[..]).collect();
        let opened: Vec<u64> = self.open(&refs)?.iter().map(|c| c.value()).collect();

        // Over the integers `value + r` is `c` or `c + p`, and it is `c + p` exactly when
        // `r > c`.
        let leaves = opened
            .iter()
            .zip(&masks)
            .map(|(&c, mask)| {
                mask.iter()
                    .enumerate()
                    .map(|(k, r)| {
                        if (c >> k) & 1 == 1 {
                            (constant(self.n, Fp::zero()), r.clone())
                        } else {
                            (r.clone(), one_minus(r))
                        }
                    })
                    .collect()
            })
            .collect();
        let wrapped = self.compare_tree(leaves)?;

        // `total = value + r`, as bits: `c + wrapped * p`. Only KEY_BITS are needed, because
        // the difference is below `2^KEY_BITS`.
        let totals: Vec<Lane> = opened
            .iter()
            .zip(&wrapped)
            .map(|(&c, w)| {
                (0..KEY_BITS)
                    .map(|k| {
                        let (low, high) = (Fp::new((c >> k) & 1), Fp::new(((c + P) >> k) & 1));
                        shamir::add_constant(&shamir::scale(w, high.sub(low)), low)
                    })
                    .collect()
            })
            .collect();

        // `value = total - r`. A position generates a borrow (total 0, r 1) or passes one on
        // (equal bits).
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (total, mask) in totals.iter().zip(&masks) {
            factors.extend(total.iter().zip(mask).map(|(x, y)| (&x[..], &y[..])));
        }
        let mut both = self.multiply(&factors)?.into_iter();
        let mut differ: Vec<Lane> = Vec::with_capacity(values.len());
        let mut borrow: Vec<Vec<(Sharing, Sharing)>> = vec![Vec::new(); KEY_BITS];
        for (total, mask) in totals.iter().zip(&masks) {
            let mut bits = Vec::with_capacity(KEY_BITS);
            for (k, (x, r)) in total.iter().zip(mask).enumerate() {
                let and = both.next().expect("one product per bit");
                let differs = xor(x, r, &and)?;
                borrow[k].push((shamir::sub_shares(r, &and)?, one_minus(&differs)));
                bits.push(differs);
            }
            differ.push(bits);
        }
        // The borrow out of the top position is not used.
        borrow.pop();
        self.prefix_scan(&mut borrow, |c, pairs| {
            let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
            for (low, high) in pairs {
                for ((low_out, low_pass), (_, high_pass)) in low.iter().zip(high.iter()) {
                    factors.push((high_pass, low_out));
                    factors.push((high_pass, low_pass));
                }
            }
            let mut products = c.multiply(&factors)?.into_iter();
            pairs
                .iter()
                .map(|(_, high)| {
                    high.iter()
                        .map(|(high_out, _)| {
                            let through = products.next().expect("two products per block");
                            let pass = products.next().expect("two products per block");
                            Ok((shamir::add_shares(high_out, &through)?, pass))
                        })
                        .collect()
                })
                .collect()
        })?;

        // Bit `k` of the difference is `differ XOR borrow into k`.
        let mut factors: Vec<(&[Share], &[Share])> = Vec::new();
        for (v, bits) in differ.iter().enumerate() {
            for k in 1..KEY_BITS {
                factors.push((&bits[k], &borrow[k - 1][v].0));
            }
        }
        let mut both = self.multiply(&factors)?.into_iter();
        differ
            .iter()
            .enumerate()
            .map(|(v, bits)| {
                let mut out = vec![bits[0].clone()];
                for k in 1..KEY_BITS {
                    let and = both.next().expect("one product per bit");
                    out.push(xor(&bits[k], &borrow[k - 1][v].0, &and)?);
                }
                Ok(out)
            })
            .collect()
    }

    /// Shared uniform bits, made by the square protocol: square a random
    /// nonzero value, open the square, and divide the value by the public root. The square is
    /// degree-reduced before it is opened, so the opened shares carry nothing but its value.
    fn random_bits(&mut self, count: usize) -> Result<Vec<Sharing>, MpcError> {
        let masks = (0..count)
            .map(|_| checked_shared_nonzero_mask(self.source, self.n))
            .collect::<Result<Vec<_>, _>>()?;
        self.record(CircuitStep::Share(count));
        let factors: Vec<(&[Share], &[Share])> = masks.iter().map(|m| (&m[..], &m[..])).collect();
        let squares = self.multiply(&factors)?;
        let refs: Vec<&[Share]> = squares.iter().map(|s| &s[..]).collect();
        let half = Fp::new(2).inv();
        self.open(&refs)?
            .into_iter()
            .zip(&masks)
            .map(|(square, mask)| {
                let root = square.sqrt_residue();
                if root == Fp::zero() || root.mul(root) != square {
                    return Err(MpcError::Protocol(
                        "shared table: an opened random square has no nonzero root".into(),
                    ));
                }
                let sign = shamir::scale(mask, root.inv());
                Ok(shamir::scale(&shamir::add_constant(&sign, Fp::one()), half))
            })
            .collect()
    }

    // -----------------------------------------------------------------------------------
    // Gates
    // -----------------------------------------------------------------------------------

    /// Independent multiplications in one round, each reduced to a fresh degree-`t` sharing.
    pub(crate) fn multiply(
        &mut self,
        factors: &[(&[Share], &[Share])],
    ) -> Result<Vec<Sharing>, MpcError> {
        let products = factors
            .iter()
            .map(|(a, b)| {
                shamir::degree_reduce_through(self.source, &shamir::mul_shares_raw(a, b)?)
            })
            .collect::<Result<_, _>>()?;
        self.record(CircuitStep::Multiply(factors.len()));
        Ok(products)
    }

    /// The sum of the products. The local products are added before the one degree reduction,
    /// so this costs one multiplication.
    pub(crate) fn inner_product(
        &mut self,
        factors: &[(&[Share], &[Share])],
    ) -> Result<Sharing, MpcError> {
        let mut sum = constant(self.n, Fp::zero());
        for (a, b) in factors {
            sum = shamir::add_shares(&sum, &shamir::mul_shares_raw(a, b)?)?;
        }
        self.record(CircuitStep::Multiply(1));
        shamir::degree_reduce_through(self.source, &sum)
    }

    /// The only place that opens anything. Every sharing here has degree `t`.
    fn open(&mut self, values: &[&[Share]]) -> Result<Vec<Fp>, MpcError> {
        self.record(CircuitStep::Open(values.len()));
        let opened = values
            .iter()
            .map(|v| shamir::reconstruct_degree(v, self.t))
            .collect::<Result<Vec<Fp>, _>>()?;
        #[cfg(test)]
        self.opened.extend(&opened);
        Ok(opened)
    }

    fn share_input(&mut self, value: Fp) -> Result<Sharing, MpcError> {
        checked_vss_own_input(self.source, self.n, value)
    }

    /// Share a holder's own values as one lane.
    pub(crate) fn share_lane(&mut self, values: &[Fp]) -> Result<Lane, MpcError> {
        let lane = values
            .iter()
            .map(|&v| self.share_input(v))
            .collect::<Result<_, _>>()?;
        self.record(CircuitStep::Share(values.len()));
        Ok(lane)
    }

    /// Steps of size 0 communicate nothing and are left out.
    fn record(&mut self, step: CircuitStep) {
        if !matches!(
            step,
            CircuitStep::Share(0) | CircuitStep::Multiply(0) | CircuitStep::Open(0)
        ) {
            self.steps.push(step);
        }
    }

    /// Refuse a table made for other party parameters.
    pub(crate) fn check_table(&self, lanes: &[Lane], threshold: usize) -> Result<(), MpcError> {
        let parties = lanes.first().map_or(self.n, |lane| lane[0].len());
        if (parties, threshold) != (self.n, self.t) {
            return Err(MpcError::Protocol(format!(
                "shared table: made for (n, t) = ({parties}, {threshold}), used with ({}, {})",
                self.n, self.t
            )));
        }
        Ok(())
    }

    /// Refuse a table that is too large, before anything is allocated or drawn for it.
    pub(crate) fn check_size(&self, rows: usize, cells: usize) -> Result<(), MpcError> {
        check_rows(rows)?;
        check_cells(cells)?;
        self.check_shares(rows, KEY_BITS + 2 + cells)
    }

    /// Refuse rows of `width` shared elements that together exceed the memory budget.
    pub(crate) fn check_shares(&self, rows: usize, width: usize) -> Result<(), MpcError> {
        let shares = self.n.saturating_mul(rows).saturating_mul(width);
        if shares > MAX_TABLE_SHARES {
            return Err(MpcError::Protocol(format!(
                "shared table: {rows} rows of {width} shared elements for {} parties exceed the \
                 memory budget of {MAX_TABLE_SHARES} shares",
                self.n
            )));
        }
        Ok(())
    }

    pub(crate) fn check_keyed(&self, table: &KeyedTable) -> Result<(), MpcError> {
        self.check_table(&table.lanes, table.threshold)
    }
}

/// Batcher's merge of two sorted runs, for any two lengths.
///
/// The textbook network merges two runs of one power-of-two length. Shorter runs are padded
/// at the end with a public "larger than everything" value. A comparison with that value has
/// a known result, so it costs nothing: the row stays or moves to the other wire.
struct MergeNetwork {
    /// Compare-exchanges on array positions; the pairs within a layer are disjoint.
    layers: Vec<Vec<(usize, usize)>>,
    /// Array positions in merged order.
    order: Vec<usize>,
}

impl MergeNetwork {
    fn new(left: usize, right: usize) -> Self {
        let half = left.max(right).next_power_of_two();
        // Which array position each wire holds; `None` is the padding value.
        let mut wires: Vec<Option<usize>> = (0..half)
            .map(|w| (w < left).then_some(w))
            .chain((0..half).map(|w| (w < right).then_some(left + w)))
            .collect();
        let mut layers = Vec::new();
        let mut stride = half;
        while stride >= 1 {
            let mut layer = Vec::new();
            for block in (stride % half..2 * half - stride).step_by(2 * stride) {
                for low in block..block + stride {
                    match (wires[low], wires[low + stride]) {
                        (Some(a), Some(b)) => layer.push((a, b)),
                        (None, Some(_)) => wires.swap(low, low + stride),
                        (_, None) => {}
                    }
                }
            }
            if !layer.is_empty() {
                layers.push(layer);
            }
            stride /= 2;
        }
        MergeNetwork {
            layers,
            order: wires.into_iter().flatten().collect(),
        }
    }
}

/// The `(earlier, later)` index pairs of Brent and Kung's prefix circuit, by layer.
fn scan_layers(n: usize) -> Vec<Vec<(usize, usize)>> {
    let mut layers = Vec::new();
    let mut distance = 1;
    while distance < n {
        layers.push(
            (2 * distance - 1..n)
                .step_by(2 * distance)
                .map(|i| (i - distance, i))
                .collect::<Vec<_>>(),
        );
        distance *= 2;
    }
    while distance > 1 {
        distance /= 2;
        layers.push(
            (3 * distance - 1..n)
                .step_by(2 * distance)
                .map(|i| (i - distance, i))
                .collect(),
        );
    }
    layers.retain(|layer| !layer.is_empty());
    layers
}

/// Number of bits of `v`; 0 for 0.
fn bit_length(v: usize) -> usize {
    (usize::BITS - v.leading_zeros()) as usize
}

/// A public constant as a sharing.
pub(crate) fn constant(n: usize, c: Fp) -> Sharing {
    (1..=n as u64).map(|x| Share { x, y: c }).collect()
}

/// `1 - x`.
pub(crate) fn one_minus(x: &[Share]) -> Sharing {
    shamir::add_constant(&shamir::scale(x, Fp::one().neg()), Fp::one())
}

/// `a XOR b` for shared bits, given their product.
fn xor(a: &[Share], b: &[Share], product: &[Share]) -> Result<Sharing, MpcError> {
    shamir::sub_shares(
        &shamir::add_shares(a, b)?,
        &shamir::scale(product, Fp::new(2)),
    )
}

/// The field element with these shared bits, lowest first.
pub(crate) fn recompose(bits: &[Sharing]) -> Result<Sharing, MpcError> {
    let mut sum = shamir::scale(&bits[0], Fp::one());
    for (k, bit) in bits.iter().enumerate().skip(1) {
        sum = shamir::add_shares(&sum, &shamir::scale(bit, Fp::new(1 << k)))?;
    }
    Ok(sum)
}

fn as_bit(v: Fp) -> Result<bool, MpcError> {
    match v.value() {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(MpcError::Protocol(
            "shared table: an opened bit is neither 0 nor 1".into(),
        )),
    }
}

pub(crate) fn check_rows(rows: usize) -> Result<(), MpcError> {
    if rows > MAX_TABLE_ROWS {
        return Err(MpcError::Protocol(format!(
            "shared table: {rows} rows exceed MAX_TABLE_ROWS = {MAX_TABLE_ROWS}"
        )));
    }
    Ok(())
}

/// Refuse a sort that would move more shared elements than [`MAX_SLOT_WORK`], counting the
/// re-sharings of each multiplication. `width` is the number of elements per row.
pub(crate) fn check_sort_work(
    rows: usize,
    width: usize,
    parties: usize,
    threshold: usize,
) -> Result<(), MpcError> {
    let compare_exchanges = SortingNetwork::try_new(rows)?.gate_count();
    let work = [width, parties, 2 * threshold + 1]
        .iter()
        .try_fold(compare_exchanges as u64, |work, &factor| {
            work.checked_mul(factor as u64)
        });
    match work {
        Some(work) if work <= MAX_SLOT_WORK => Ok(()),
        _ => Err(MpcError::Protocol(format!(
            "shared table: sorting {rows} rows of {width} shared elements among {parties} \
             parties exceeds the MAX_SLOT_WORK budget of {MAX_SLOT_WORK} — refusing before \
             any sharing"
        ))),
    }
}

pub(crate) fn check_cells(cells: usize) -> Result<(), MpcError> {
    if cells > MAX_TABLE_CELLS {
        return Err(MpcError::Protocol(format!(
            "shared table: {cells} cells per row exceed MAX_TABLE_CELLS = {MAX_TABLE_CELLS}"
        )));
    }
    Ok(())
}

pub(crate) fn check_column(column: usize, cells: usize) -> Result<(), MpcError> {
    if column >= cells {
        return Err(MpcError::Protocol(format!(
            "shared table: no column {column} in a table of {cells} cells per row"
        )));
    }
    Ok(())
}

fn width_mismatch(cells: usize) -> MpcError {
    MpcError::Protocol(format!(
        "shared table: a row does not have the declared {cells} cells"
    ))
}

#[cfg(test)]
pub(crate) mod tests;
