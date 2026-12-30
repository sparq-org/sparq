// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-common/src/{r1cs,sparse_matrix,interner}.rs`). Trimmed to what a
// single-commitment prover/verifier needs: rows are canonicalised exactly as
// upstream `R1CS::add_constraint` does (duplicate columns merged, zeros dropped),
// stored as CSR with interned coefficients (unit coefficients skip the multiply),
// and the matrices are transposed once, merged, by counting sort instead of by a
// per-proof parallel sort. The ZK opening-mask gates that upstream's Noir compiler
// appends (`add_opening_mask_gates`) are appended here for every circuit, because
// this crate proves arbitrary R1CS. Changes from upstream: the caller's rows are
// first rewritten by `reduce` into rows `a·b − c + d⁵ + q(e) = 0` over five
// matrices, and the mask gates cover the extra claims.

use ark_ff::{AdditiveGroup, BigInteger, One, PrimeField, Zero};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::{
    field::Wide,
    reduce::{digit_poly, pow5, FastMap, Passes, System, Terms, MA, MB, MD},
    sumcheck::log2_ceil,
    Error, Fr, MIN_WHIR_NUM_VARIABLES,
};

/// Compressed sparse rows over interned coefficients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SparseMatrix {
    pub(crate) num_rows: usize,
    pub(crate) num_cols: usize,
    /// `row_ptr[i]..row_ptr[i + 1]` indexes row `i`; length `num_rows + 1`.
    row_ptr: Vec<u32>,
    cols: Vec<u32>,
    /// Indices into the circuit's coefficient table.
    vals: Vec<u32>,
}

impl SparseMatrix {
    fn new(num_cols: usize) -> Self {
        Self {
            num_rows: 0,
            num_cols,
            row_ptr: vec![0],
            cols: Vec::new(),
            vals: Vec::new(),
        }
    }

    pub(crate) fn num_entries(&self) -> usize {
        self.vals.len()
    }

    /// `⟨row, x⟩`.
    #[inline]
    fn dot(&self, coeffs: &Coeffs, row: usize, x: &[Fr]) -> Fr {
        let (rc, rv) = self.row(row);
        if let ([col], [val]) = (rc, rv) {
            return coeffs.term(*val, x[*col as usize]);
        }
        if rc.is_empty() {
            return Fr::zero();
        }
        let mut acc = Wide::default();
        for (&col, &val) in rc.iter().zip(rv) {
            coeffs.add_term(&mut acc, val, &x[col as usize]);
        }
        acc.finish()
    }

    /// Append a canonical (sorted, duplicate-free) row.
    fn push_row(&mut self, row: impl IntoIterator<Item = (u32, u32)>) -> Result<(), Error> {
        for (col, val) in row {
            self.cols.push(col);
            self.vals.push(val);
        }
        let end = u32::try_from(self.vals.len()).map_err(|_| Error::TooLarge)?;
        self.row_ptr.push(end);
        self.num_rows += 1;
        Ok(())
    }

    #[inline]
    fn row(&self, row: usize) -> (&[u32], &[u32]) {
        let range = self.row_ptr[row] as usize..self.row_ptr[row + 1] as usize;
        (&self.cols[range.clone()], &self.vals[range])
    }

    /// Entries `rows` of `M · x` (parallel over rows), with room for `capacity` entries.
    fn mul_rows(
        &self,
        coeffs: &Coeffs,
        rows: std::ops::Range<usize>,
        x: &[Fr],
        capacity: usize,
    ) -> Vec<Fr> {
        let mut out = Vec::with_capacity(capacity.max(rows.len()));
        rows.into_par_iter()
            .with_min_len(256)
            .map(|row| self.dot(coeffs, row, x))
            .collect_into_vec(&mut out);
        out
    }

    fn hash_into(&self, hasher: &mut Sha256) {
        hasher.update((self.num_rows as u64).to_le_bytes());
        hasher.update((self.num_cols as u64).to_le_bytes());
        for v in [&self.row_ptr, &self.cols, &self.vals] {
            hasher.update((v.len() as u64).to_le_bytes());
            let mut buf = Vec::with_capacity(4 * v.len());
            for x in v.iter() {
                buf.extend_from_slice(&x.to_le_bytes());
            }
            hasher.update(&buf);
        }
    }
}

/// The interned coefficient table, with the indices of `±1` for the fast path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Coeffs {
    pub(crate) table: Vec<Fr>,
    one: u32,
    minus_one: u32,
}

impl Coeffs {
    /// `table[val] · x`.
    #[inline(always)]
    fn term(&self, val: u32, x: Fr) -> Fr {
        if val == self.one {
            x
        } else if val == self.minus_one {
            -x
        } else {
            self.table[val as usize] * x
        }
    }

    /// `acc += table[val] · x`, skipping the multiply for `±1`.
    #[inline(always)]
    fn add_term(&self, acc: &mut Wide, val: u32, x: &Fr) {
        if val == self.one {
            acc.add(x);
        } else if val == self.minus_one {
            acc.sub(x);
        } else {
            acc.add_product(&self.table[val as usize], x);
        }
    }
}

/// The transposes of the claimed matrices (`A`, `B`, `C`, then `D` and `E` when
/// used) in one CSR: row `j` lists every entry of column `j`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MergedTranspose {
    row_ptr: Vec<u32>,
    rows: Vec<u32>,
    /// Indices into `weights`.
    vals: Vec<u32>,
    /// The distinct `(matrix, coefficient index)` pairs.
    weights: Vec<(u8, u32)>,
}

impl MergedTranspose {
    pub(crate) fn new(circuit: &Circuit) -> Self {
        let ms = circuit.claimed_matrices();
        let num_cols = circuit.internal_variables();
        let nnz: usize = ms.iter().map(|m| m.num_entries()).sum();
        let mut counts = vec![0u32; num_cols + 1];
        for m in &ms {
            for &col in &m.cols {
                counts[col as usize + 1] += 1;
            }
        }
        for i in 0..num_cols {
            counts[i + 1] += counts[i];
        }
        let row_ptr = counts.clone();
        let mut next = counts;
        let mut rows = vec![0u32; nnz];
        let mut vals = vec![0u32; nnz];
        let mut weights = Vec::new();
        for (k, m) in ms.iter().enumerate() {
            let mut index = vec![u32::MAX; circuit.coeffs.table.len()];
            for row in 0..m.num_rows {
                let (rc, rv) = m.row(row);
                for (&col, &val) in rc.iter().zip(rv) {
                    let slot = &mut next[col as usize];
                    rows[*slot as usize] = row as u32;
                    let weight = &mut index[val as usize];
                    if *weight == u32::MAX {
                        *weight = weights.len() as u32;
                        weights.push((k as u8, val));
                    }
                    vals[*slot as usize] = *weight;
                    *slot += 1;
                }
            }
        }
        Self {
            row_ptr,
            rows,
            vals,
            weights,
        }
    }

    /// `eqᵀ Σ_k βᵏ M_k`: one entry per internal column.
    pub(crate) fn batched_row(&self, coeffs: &Coeffs, eq: &[Fr], beta: Fr) -> Vec<Fr> {
        let mut powers = [Fr::one(); 5];
        for k in 1..powers.len() {
            powers[k] = powers[k - 1] * beta;
        }
        // `βᵏ·v` for the few distinct pairs, so that each entry costs one product and
        // each column one reduction.
        let weights: Vec<Fr> = self
            .weights
            .iter()
            .map(|&(k, val)| powers[k as usize] * coeffs.table[val as usize])
            .collect();
        (0..self.row_ptr.len() - 1)
            .into_par_iter()
            .with_min_len(256)
            .map(|j| {
                let range = self.row_ptr[j] as usize..self.row_ptr[j + 1] as usize;
                let mut acc = Wide::default();
                for (&row, &val) in self.rows[range.clone()].iter().zip(&self.vals[range]) {
                    acc.add_product(&weights[val as usize], &eq[row as usize]);
                }
                acc.finish()
            })
            .collect()
    }
}

/// The claimed matrices applied to an assignment, in the order `A, B, C, [D], [E]`.
pub(crate) struct Tables<'a> {
    pub(crate) a: &'a [Fr],
    pub(crate) b: &'a [Fr],
    pub(crate) c: &'a [Fr],
    pub(crate) d: Option<&'a [Fr]>,
    pub(crate) e: Option<&'a [Fr]>,
}

impl<'a> Tables<'a> {
    pub(crate) fn new(gates: Gates, tables: &'a [Vec<Fr>]) -> Self {
        let mut rest = tables[3..].iter().map(Vec::as_slice);
        let d = if gates.d { rest.next() } else { None };
        let e = if gates.e { rest.next() } else { None };
        Self {
            a: &tables[0],
            b: &tables[1],
            c: &tables[2],
            d,
            e,
        }
    }

    /// `P = a·b − c + d⁵ + q(e)` at entry `j`.
    #[inline(always)]
    pub(crate) fn row(&self, j: usize) -> Fr {
        let mut p = self.a[j] * self.b[j] - self.c[j];
        if let Some(d) = self.d {
            if !d[j].is_zero() {
                p += pow5(d[j]);
            }
        }
        if let Some(e) = self.e {
            p += digit_poly(e[j]);
        }
        p
    }
}

/// Which non-R1CS terms the proved rows use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Gates {
    /// Fifth powers `d⁵` (matrix `D`).
    pub(crate) d: bool,
    /// Digit polynomials `q(e)` (matrix `E`).
    pub(crate) e: bool,
}

impl Gates {
    fn extended(self) -> bool {
        self.d || self.e
    }

    /// Per-variable degree of `eq·(a·b − c + d⁵ + q(e))`.
    pub(crate) fn degree(self) -> usize {
        if self.extended() {
            6
        } else {
            3
        }
    }

    /// Claimed evaluations: `Az, Bz, Cz`, then `Dz` and `Ez` when used.
    pub(crate) fn num_claims(self) -> usize {
        3 + usize::from(self.d) + usize::from(self.e)
    }

    /// Mask columns: `R_A, R_B, R_C`, then `R_D`, `R_E` and `W` when used.
    pub(crate) fn num_masks(self) -> usize {
        self.num_claims() + usize::from(self.extended())
    }

    /// Mask rows: three for `A, B, C`, one more for `D`/`E`.
    pub(crate) fn mask_rows(self) -> usize {
        3 + usize::from(self.extended())
    }

    /// Committed blinding-polynomial coefficients: a shared constant and `degree`
    /// non-constant coefficients per sumcheck round.
    pub(crate) fn blinding_len(self, rounds: usize) -> usize {
        1 + self.degree() * rounds
    }

    fn tag(self) -> u8 {
        u8::from(self.d) | (u8::from(self.e) << 1)
    }
}

/// Fresh random entries committed after the blinding polynomial. No linear form
/// reads them. Merkle leaves are hashed without a salt, so these make every leaf
/// unpredictable even to someone who can guess the whole assignment.
pub(crate) const SALT_LEN: usize = 4;

/// Sumcheck rounds and log2 committed length for a rewritten system.
pub(crate) fn layout(gates: Gates, cols: usize, rows: usize) -> (usize, usize) {
    let rounds = log2_ceil(rows + gates.mask_rows()).max(1);
    let committed = cols + gates.num_masks() + gates.blinding_len(rounds) + SALT_LEN;
    (rounds, log2_ceil(committed).max(MIN_WHIR_NUM_VARIABLES))
}

/// How [`Circuit::from_rows_with`] rewrites the caller's rows.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rewrite {
    /// Choose the passes that give the smallest committed domain (the default).
    Auto,
    /// Run exactly the given passes, wherever they apply.
    Fixed {
        prune: bool,
        triples: bool,
        linear: bool,
        digits: bool,
    },
}

/// Sizes of the rewritten system (see [`Circuit::rewritten`]).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rewritten {
    /// Rows proved, excluding the internal mask rows.
    pub constraints: usize,
    /// Columns committed, excluding the internal mask columns.
    pub variables: usize,
    /// Fifth-power gates formed.
    pub fifth_powers: usize,
    /// Columns eliminated through linear rows.
    pub linear: usize,
    /// Two-bit digits formed.
    pub digits: usize,
}

/// A constraint system `Az ∘ Bz = Cz` given by the caller, proved in rewritten form.
///
/// Column 0 is the constant `1`, columns `1..=num_public` are the public inputs and
/// the remaining columns are private. [`Circuit::from_rows`] rewrites the rows into
/// a smaller equivalent system over rows `a·b − c + d⁵ + q(e) = 0` (see the crate
/// docs) and appends the internal mask rows and columns; [`Circuit::constraints`] and
/// [`Circuit::variables`] report the caller's sizes, and the caller's assignment is
/// what [`crate::Key::prove`] takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Circuit {
    pub(crate) num_variables: usize,
    pub(crate) num_public: usize,
    pub(crate) num_constraints: usize,
    /// Interned coefficient table.
    pub(crate) coeffs: Coeffs,
    /// Rewritten rows, then mask rows, over rewritten columns then mask columns.
    pub(crate) mats: [SparseMatrix; 5],
    pub(crate) gates: Gates,
    /// Rewritten rows and columns, excluding masks.
    reduced_rows: usize,
    reduced_cols: usize,
    /// Caller column of each kept rewritten column (the first `kept.len()`).
    kept: Vec<u32>,
    /// `(b0, b1)` caller columns of each digit column `b0 + 2·b1`, after the kept ones.
    digits: Vec<(u32, u32)>,
    /// Removed caller rows `(A, B, C)`, checked on the caller's assignment.
    side: [SparseMatrix; 3],
    /// Per removed row, the row of `D` that is the same linear combination as its `A`
    /// and `B` side (`u32::MAX` if there is none), so each is evaluated once.
    side_in_d: [Vec<u32>; 2],
    counts: [usize; 3],
    /// SHA-256 of the rewritten system, the removed caller rows and the column map,
    /// which together determine the caller's rows up to equivalence.
    pub(crate) hash: [u8; 32],
}

/// For each row of `side` (over caller columns), an equal row of `d` (over rewritten
/// columns) under the column map `map`, or `u32::MAX`. A missed match only costs time.
fn find_rows(side: &SparseMatrix, map: &[u32], d: &SparseMatrix) -> Vec<u32> {
    // Enough of a row to make collisions rare; candidates are compared in full.
    let key = |cols: &[u32], vals: &[u32], map: &dyn Fn(u32) -> u32| {
        let last = cols.len().checked_sub(1)?;
        let mid = last / 2;
        Some((cols.len(), [0, mid, last].map(|i| (map(cols[i]), vals[i]))))
    };
    let mut index = FastMap::default();
    for row in 0..d.num_rows {
        let (cols, vals) = d.row(row);
        if let Some(k) = key(cols, vals, &|c| c) {
            index.entry(k).or_insert(row as u32);
        }
    }
    (0..side.num_rows)
        .map(|row| {
            let (cols, vals) = side.row(row);
            key(cols, vals, &|c| map[c as usize])
                .and_then(|k| index.get(&k).copied())
                .filter(|&i| {
                    let (dc, dv) = d.row(i as usize);
                    // Removed columns map to `u32::MAX`, which no row contains.
                    dv == vals && dc.iter().zip(cols).all(|(&d, &c)| d == map[c as usize])
                })
                .unwrap_or(u32::MAX)
        })
        .collect()
}

type FieldMap = FastMap<Fr, u32>;

#[derive(Default)]
struct Interner {
    table: Vec<Fr>,
    index: FieldMap,
}

impl Interner {
    fn intern(&mut self, value: Fr) -> Result<u32, Error> {
        if let Some(&i) = self.index.get(&value) {
            return Ok(i);
        }
        let i = u32::try_from(self.table.len()).map_err(|_| Error::TooLarge)?;
        self.table.push(value);
        self.index.insert(value, i);
        Ok(i)
    }
}

/// Merge duplicate columns (summing coefficients), drop zeros, sort by column.
fn canonicalize(terms: &[(Fr, usize)], num_variables: usize) -> Result<Terms, Error> {
    let mut scratch = Vec::with_capacity(terms.len());
    for &(coeff, col) in terms {
        if col >= num_variables {
            return Err(Error::ColumnOutOfRange {
                column: col,
                num_variables,
            });
        }
        scratch.push((col as u32, coeff));
    }
    scratch.sort_unstable_by_key(|&(col, _)| col);
    let mut out: Terms = Vec::with_capacity(scratch.len());
    for (col, coeff) in scratch {
        match out.last_mut() {
            Some(last) if last.0 == col => last.1 += coeff,
            _ => out.push((col, coeff)),
        }
    }
    out.retain(|(_, coeff)| !coeff.is_zero());
    Ok(out)
}

impl Circuit {
    /// Build a circuit from row-major sparse rows of `(coefficient, column)`.
    ///
    /// Duplicate columns within a row are summed and zero coefficients dropped.
    /// Requires `a`, `b`, `c` to have the same number of rows, every column to be
    /// `< num_variables`, and `num_variables > num_public` (column 0 is the constant).
    /// The rewrite into the proved system is deterministic, so prover and verifier
    /// derive the same circuit from the same rows.
    pub fn from_rows(
        a: &[Vec<(Fr, usize)>],
        b: &[Vec<(Fr, usize)>],
        c: &[Vec<(Fr, usize)>],
        num_variables: usize,
        num_public: usize,
    ) -> Result<Self, Error> {
        Self::from_rows_with(a, b, c, num_variables, num_public, Rewrite::Auto)
    }

    /// SHA-256 of the rewritten system, the removed rows and the column map.
    pub fn digest(&self) -> [u8; 32] {
        self.hash
    }

    /// [`Circuit::from_rows`] with an explicit choice of rewrite passes.
    #[doc(hidden)]
    pub fn from_rows_with(
        a: &[Vec<(Fr, usize)>],
        b: &[Vec<(Fr, usize)>],
        c: &[Vec<(Fr, usize)>],
        num_variables: usize,
        num_public: usize,
        rewrite: Rewrite,
    ) -> Result<Self, Error> {
        if a.len() != b.len() || a.len() != c.len() {
            return Err(Error::MalformedCircuit(
                "A, B and C must have the same number of rows",
            ));
        }
        if num_variables <= num_public {
            return Err(Error::MalformedCircuit(
                "num_variables must exceed num_public (column 0 is the constant one)",
            ));
        }
        // Room for digit columns (at most one per two caller columns) and masks.
        let total_cols = num_variables
            .checked_add(num_variables / 2 + 8)
            .ok_or(Error::TooLarge)?;
        if u32::try_from(total_cols).is_err() || u32::try_from(a.len() + 8).is_err() {
            return Err(Error::TooLarge);
        }
        let canonical = || -> Result<Vec<[Terms; 3]>, Error> {
            (0..a.len())
                .into_par_iter()
                .map(|i| {
                    Ok([
                        canonicalize(&a[i], num_variables)?,
                        canonicalize(&b[i], num_variables)?,
                        canonicalize(&c[i], num_variables)?,
                    ])
                })
                .collect()
        };
        let system = match rewrite {
            Rewrite::Fixed {
                prune,
                triples,
                linear,
                digits,
            } => {
                let mut s = System::new(canonical()?, num_variables, num_public);
                s.run(Passes {
                    prune,
                    triples,
                    linear,
                    digits,
                });
                s
            }
            Rewrite::Auto => choose(canonical()?, num_variables, num_public, a.len()).map_or_else(
                || Ok(System::new(canonical()?, num_variables, num_public)),
                Ok,
            )?,
        };
        Self::build(system, a.len())
    }

    fn build(system: System, num_constraints: usize) -> Result<Self, Error> {
        let num_variables = system.num_cols;
        let num_public = system.num_public;
        let gates = Gates {
            d: system.uses_d(),
            e: system.uses_e(),
        };
        // Column map: kept caller columns in order, then digits, then masks.
        let mut map = vec![u32::MAX; num_variables];
        let mut kept = Vec::new();
        for (col, &alive) in system.col_alive.iter().enumerate() {
            if alive {
                map[col] = kept.len() as u32;
                kept.push(col as u32);
            }
        }
        let reduced_cols = kept.len() + system.digits.len();
        let remap = |col: u32| -> u32 {
            if (col as usize) < num_variables {
                map[col as usize]
            } else {
                (kept.len() + col as usize - num_variables) as u32
            }
        };
        let internal_cols = reduced_cols + gates.num_masks();
        let mut interner = Interner::default();
        let mut mats: [SparseMatrix; 5] = std::array::from_fn(|_| SparseMatrix::new(internal_cols));
        let mut row = Vec::new();
        let mut reduced_rows = 0;
        for (r, terms) in system.rows.iter().enumerate() {
            if !system.row_alive[r] {
                continue;
            }
            reduced_rows += 1;
            for (m, t) in mats.iter_mut().zip(terms) {
                row.clear();
                for &(col, coeff) in t {
                    let col = remap(col);
                    debug_assert_ne!(col, u32::MAX);
                    row.push((col, interner.intern(coeff)?));
                }
                m.push_row(row.iter().copied())?;
            }
        }
        // Opening masks (ProveKit `add_opening_mask_gates`, extended): random R_A, R_B,
        // R_C with R_A·1 = R_A, 1·R_B = R_B, R_C·2 = 2·R_C, and, when D or E is used,
        // random R_D, R_E with W = R_D⁵ + q(R_E) in the row −W + R_D⁵ + q(R_E) = 0.
        let one = interner.intern(Fr::one())?;
        let two = interner.intern(Fr::from(2u64))?;
        let mask = |k: usize| (reduced_cols + k) as u32;
        let (ra, rb, rc) = (mask(0), mask(1), mask(2));
        let mut push = |rows: [&[(u32, u32)]; 5]| -> Result<(), Error> {
            for (m, r) in mats.iter_mut().zip(rows) {
                m.push_row(r.iter().copied())?;
            }
            Ok(())
        };
        push([&[(ra, one)], &[(0, one)], &[(ra, one)], &[], &[]])?;
        push([&[(0, one)], &[(rb, one)], &[(rb, one)], &[], &[]])?;
        push([&[(rc, one)], &[(0, two)], &[(rc, two)], &[], &[]])?;
        if gates.extended() {
            let mut k = 3;
            let mut next = || {
                k += 1;
                mask(k - 1)
            };
            let rd = gates.d.then(&mut next);
            let re = gates.e.then(&mut next);
            let w = next();
            let d: Vec<(u32, u32)> = rd.map(|c| (c, one)).into_iter().collect();
            let e: Vec<(u32, u32)> = re.map(|c| (c, one)).into_iter().collect();
            push([&[], &[], &[(w, one)], &d, &e])?;
        }
        let mut side: [SparseMatrix; 3] = std::array::from_fn(|_| SparseMatrix::new(num_variables));
        for terms in &system.side {
            for (m, t) in side.iter_mut().zip(terms) {
                row.clear();
                for &(col, coeff) in t {
                    row.push((col, interner.intern(coeff)?));
                }
                m.push_row(row.iter().copied())?;
            }
        }
        let side_in_d = [&side[MA], &side[MB]].map(|m| find_rows(m, &map, &mats[MD]));
        let minus_one = interner.index.get(&-Fr::one()).copied().unwrap_or(u32::MAX);
        // Part of which circuits are accepted, so it is the same for every version.
        if interner.table.len() > (1 << 29) - 1 {
            return Err(Error::TooLarge);
        }
        let mut circuit = Self {
            num_variables,
            num_public,
            num_constraints,
            coeffs: Coeffs {
                table: interner.table,
                one,
                minus_one,
            },
            mats,
            gates,
            reduced_rows,
            reduced_cols,
            kept,
            digits: system.digits,
            side,
            side_in_d,
            counts: [system.num_triples, system.num_linear, 0],
            hash: [0; 32],
        };
        circuit.counts[2] = circuit.digits.len();
        circuit.hash = circuit.compute_hash();
        Ok(circuit)
    }

    fn compute_hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sparq-whir/circuit/v2");
        for n in [
            self.num_variables,
            self.num_public,
            self.num_constraints,
            self.reduced_rows,
            self.reduced_cols,
        ] {
            h.update((n as u64).to_le_bytes());
        }
        h.update([self.gates.tag()]);
        let table = &self.coeffs.table;
        h.update((table.len() as u64).to_le_bytes());
        let mut buf = Vec::with_capacity(32 * table.len());
        for v in table {
            buf.extend_from_slice(&fr_bytes(v));
        }
        h.update(&buf);
        for m in self.mats.iter().chain(&self.side) {
            m.hash_into(&mut h);
        }
        let mut buf = Vec::with_capacity(4 * self.kept.len() + 8 * self.digits.len() + 16);
        buf.extend_from_slice(&(self.kept.len() as u64).to_le_bytes());
        for &k in &self.kept {
            buf.extend_from_slice(&k.to_le_bytes());
        }
        buf.extend_from_slice(&(self.digits.len() as u64).to_le_bytes());
        for &(lo, hi) in &self.digits {
            buf.extend_from_slice(&lo.to_le_bytes());
            buf.extend_from_slice(&hi.to_le_bytes());
        }
        h.update(&buf);
        h.finalize().into()
    }

    /// Number of caller constraints.
    pub fn constraints(&self) -> usize {
        self.num_constraints
    }

    /// Number of caller variables, including the constant column 0.
    pub fn variables(&self) -> usize {
        self.num_variables
    }

    /// Number of public inputs (columns `1..=num_public`).
    pub fn public_inputs(&self) -> usize {
        self.num_public
    }

    /// Sizes of the rewritten system that is actually proved.
    #[doc(hidden)]
    pub fn rewritten(&self) -> Rewritten {
        Rewritten {
            constraints: self.reduced_rows,
            variables: self.reduced_cols,
            fifth_powers: self.counts[0],
            linear: self.counts[1],
            digits: self.counts[2],
        }
    }

    /// Whether `z` is a satisfying assignment of the caller's rows: correct length,
    /// `z[0] = 1`, and `(Az)_i · (Bz)_i = (Cz)_i` for every caller constraint `i`.
    pub fn is_satisfied(&self, z: &[Fr]) -> bool {
        z.len() == self.num_variables && z[0] == Fr::one() && self.reduced_assignment(z).is_some()
    }

    /// The rewritten assignment for a caller assignment `z` of the right length and the
    /// claimed matrices applied to it, if `z` satisfies the caller's rows. Checks the
    /// removed rows on `z` and every rewritten row on the projection; by the rewrite's
    /// equivalence this is exactly the caller's satisfiability.
    pub(crate) fn reduced_assignment(&self, z: &[Fr]) -> Option<(Vec<Fr>, Vec<Vec<Fr>>)> {
        let zr = self.project(z);
        let tables = self.tables(&zr);
        let rows = Tables::new(self.gates, &tables);
        let reduced_ok = || {
            (0..self.reduced_rows)
                .into_par_iter()
                .with_min_len(256)
                .all(|i| rows.row(i).is_zero())
        };
        let [sa, sb, sc] = &self.side;
        let [da, db] = &self.side_in_d;
        // A row of `D` recorded for a side row is the same linear combination of kept
        // columns, on which `zr` and `z` agree.
        let side = |m: &SparseMatrix, in_d: &[u32], i: usize| match rows.d {
            Some(d) if in_d[i] != u32::MAX => d[in_d[i] as usize],
            _ => m.dot(&self.coeffs, i, z),
        };
        let side_ok = || {
            (0..sa.num_rows)
                .into_par_iter()
                .with_min_len(256)
                .all(|i| side(sa, da, i) * side(sb, db, i) == sc.dot(&self.coeffs, i, z))
        };
        let (reduced_ok, side_ok) = rayon::join(reduced_ok, side_ok);
        (reduced_ok && side_ok).then_some((zr, tables))
    }

    /// The claimed matrices applied to a rewritten assignment, without the mask rows.
    pub(crate) fn tables(&self, zr: &[Fr]) -> Vec<Vec<Fr>> {
        let padded = 1 << log2_ceil(self.internal_constraints()).max(1);
        self.claimed_matrices()
            .par_iter()
            .map(|m| m.mul_rows(&self.coeffs, 0..self.reduced_rows, zr, padded))
            .collect()
    }

    /// Append the mask rows for the internal assignment `zext` to [`Self::tables`] and
    /// pad with zeros to `len` rows.
    pub(crate) fn complete_tables(&self, tables: &mut [Vec<Fr>], zext: &[Fr], len: usize) {
        for (t, m) in tables.iter_mut().zip(self.claimed_matrices()) {
            debug_assert_eq!(t.len(), self.reduced_rows);
            t.extend((self.reduced_rows..m.num_rows).map(|i| m.dot(&self.coeffs, i, zext)));
            t.resize(len, Fr::zero());
        }
    }

    /// Kept caller columns, then `b0 + 2·b1` per digit.
    pub(crate) fn project(&self, z: &[Fr]) -> Vec<Fr> {
        let mut out = Vec::with_capacity(self.internal_variables());
        out.extend(self.kept.iter().map(|&c| z[c as usize]));
        out.extend(
            self.digits
                .iter()
                .map(|&(lo, hi)| z[lo as usize] + z[hi as usize].double()),
        );
        out
    }

    /// The matrices whose evaluations are claimed, in claim order.
    pub(crate) fn claimed_matrices(&self) -> Vec<&SparseMatrix> {
        let [a, b, c, d, e] = &self.mats;
        let mut out = vec![a, b, c];
        if self.gates.d {
            out.push(d);
        }
        if self.gates.e {
            out.push(e);
        }
        out
    }

    /// Total internal columns (rewritten columns plus masks).
    pub(crate) fn internal_variables(&self) -> usize {
        self.reduced_cols + self.gates.num_masks()
    }

    /// Total internal rows (rewritten rows plus mask rows).
    pub(crate) fn internal_constraints(&self) -> usize {
        self.mats[MA].num_rows
    }
}

/// Pick the passes for [`Rewrite::Auto`]: the smallest committed domain, then the
/// lowest sumcheck degree, no digit polynomial, fewest sumcheck rounds and no linear
/// substitution, in that order of preference. Passes that do not shrink the domain
/// only add sumcheck work, so they are left out. The linear pass is only run when a
/// lower bound on its outcome (see [`System::linear_bounds`]) could beat the best
/// candidate without it. `None` selects the caller's rows unchanged.
fn choose(
    rows: Vec<[Terms; 3]>,
    num_cols: usize,
    num_public: usize,
    num_rows: usize,
) -> Option<System> {
    let key = |cols: usize, rows: usize, gates: Gates, linear: bool| {
        let (rounds, domain) = layout(gates, cols, rows);
        (domain, gates.degree(), gates.e, rounds, linear)
    };
    let plain = Gates { d: false, e: false };
    let mut t = System::new(rows, num_cols, num_public);
    t.prune();
    t.triples();
    let gt = t.plan_digits();
    let d = t.uses_d();
    let with = |s: &System, g: &crate::reduce::DigitPlan| {
        let pairs = g.num_pairs();
        key(
            s.num_vars() - pairs,
            s.num_rows() - g.removed_rows + pairs,
            Gates { d, e: pairs > 0 },
            s.num_linear > 0,
        )
    };
    let mut candidates = vec![
        key(num_cols, num_rows, plain, false),
        key(t.num_vars(), t.num_rows(), Gates { d, e: false }, false),
        with(&t, &gt),
    ];
    let best_so_far = candidates.iter().min().copied();
    // `key` is monotone in columns and rows, so these bound the linear candidates.
    let (lin, booleans) = t.linear_bounds();
    let (cols, rows) = (t.num_vars(), t.num_rows());
    let bound = key(
        cols.saturating_sub(lin),
        rows.saturating_sub(lin),
        Gates { d, e: false },
        false,
    )
    .min(key(
        cols.saturating_sub(lin + booleans / 2),
        rows.saturating_sub(lin + booleans),
        Gates { d, e: true },
        false,
    ));
    let mut linear = None;
    if lin > 0 && best_so_far.is_some_and(|b| bound < b) {
        let mut tl = t.clone();
        tl.linear();
        let gtl = tl.plan_digits();
        candidates.push(key(
            tl.num_vars(),
            tl.num_rows(),
            Gates { d, e: false },
            tl.num_linear > 0,
        ));
        candidates.push(with(&tl, &gtl));
        linear = Some((tl, gtl));
    }
    let best = (0..candidates.len())
        .min_by_key(|&i| candidates[i])
        .unwrap_or(0);
    Some(match (best, linear) {
        (0, _) => return None,
        (1, _) => t,
        (2, _) => {
            t.apply_digits(gt);
            t
        }
        (3, Some((tl, _))) => tl,
        (_, Some((mut tl, gtl))) => {
            tl.apply_digits(gtl);
            tl
        }
        (_, None) => unreachable!("linear candidates exist only when computed"),
    })
}

/// Canonical 32-byte little-endian encoding of a field element.
pub(crate) fn fr_bytes(v: &Fr) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&v.into_bigint().to_bytes_le());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fe(n: u64) -> Fr {
        Fr::from(n)
    }

    #[test]
    fn rows_are_canonicalised() {
        let a = vec![vec![(fe(3), 1), (fe(5), 1), (fe(0), 2)]];
        let b = vec![vec![(fe(1), 0)]];
        let c = vec![vec![(fe(8), 1), (-fe(2), 2), (fe(2), 2)]];
        let circuit = Circuit::from_rows(&a, &b, &c, 3, 0).unwrap();
        let (cols, vals) = circuit.mats[MA].row(0);
        assert_eq!(cols, &[1]);
        assert_eq!(circuit.coeffs.table[vals[0] as usize], fe(8));
        assert_eq!(circuit.mats[2].row(0).0, &[1]);
        assert!(circuit.is_satisfied(&[fe(1), fe(7), fe(9)]));
        assert!(!circuit.is_satisfied(&[fe(2), fe(7), fe(9)]));
    }

    #[test]
    fn batched_row_matches_dense() {
        // x·x = x2, x2·x2 = x4, x4·x = y and a digit, so all five matrices are used.
        let x = |c: usize| vec![(fe(1), c)];
        let a = vec![x(2), x(3), x(4), x(5), x(6), vec![(fe(1), 5), (fe(2), 6)]];
        let b = vec![
            x(2),
            x(3),
            x(2),
            vec![(fe(1), 5), (-fe(1), 0)],
            vec![(fe(1), 6), (-fe(1), 0)],
            x(0),
        ];
        let c = vec![x(3), x(4), x(1), vec![], vec![], x(7)];
        let rewrite = Rewrite::Fixed {
            prune: false,
            triples: true,
            linear: false,
            digits: true,
        };
        let circuit = Circuit::from_rows_with(&a, &b, &c, 8, 1, rewrite).unwrap();
        assert_eq!(circuit.gates, Gates { d: true, e: true });
        let merged = MergedTranspose::new(&circuit);
        let rows = circuit.internal_constraints();
        let eq: Vec<Fr> = (0..rows as u64).map(|i| fe(3 * i + 1)).collect();
        let beta = fe(13);
        let got = merged.batched_row(&circuit.coeffs, &eq, beta);
        let mut want = vec![Fr::zero(); circuit.internal_variables()];
        let mut scale = Fr::one();
        for m in circuit.claimed_matrices() {
            for (row, &e) in eq.iter().enumerate() {
                let (cols, vals) = m.row(row);
                for (&col, &val) in cols.iter().zip(vals) {
                    want[col as usize] += scale * e * circuit.coeffs.table[val as usize];
                }
            }
            scale *= beta;
        }
        assert_eq!(got, want);
    }

    #[test]
    fn rejects_bad_shapes() {
        let r = vec![vec![(fe(1), 3)]];
        assert!(matches!(
            Circuit::from_rows(&r, &r, &r, 3, 0),
            Err(Error::ColumnOutOfRange { .. })
        ));
        assert!(Circuit::from_rows(&r, &[], &r, 4, 0).is_err());
        assert!(Circuit::from_rows(&[], &[], &[], 1, 1).is_err());
    }
}
