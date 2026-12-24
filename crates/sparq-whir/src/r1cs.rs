// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-common/src/{r1cs,sparse_matrix,interner}.rs`). Trimmed to what a
// single-commitment R1CS prover/verifier needs: rows are canonicalised exactly as
// upstream `R1CS::add_constraint` does (duplicate columns merged, zeros dropped),
// stored as CSR with interned coefficients (unit coefficients skip the multiply),
// and the three matrices are transposed once, merged, by counting sort instead of
// by a per-proof parallel sort. The ZK opening-mask gates that upstream's
// Noir compiler appends (`add_opening_mask_gates`) are appended here for every
// circuit, because this crate proves arbitrary R1CS.

use std::collections::HashMap;

use ark_ff::{BigInteger, One, PrimeField, Zero};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::{Error, Fr};

/// Number of random witness columns (and constraint rows) appended to mask the
/// `Az(α)`, `Bz(α)`, `Cz(α)` openings.
pub(crate) const NUM_MASKS: usize = 3;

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

    /// `M · x` (parallel over rows); `x.len()` must be at least `num_cols`.
    pub(crate) fn mul_vec(&self, coeffs: &Coeffs, x: &[Fr]) -> Vec<Fr> {
        assert!(x.len() >= self.num_cols);
        (0..self.num_rows)
            .into_par_iter()
            .with_min_len(256)
            .map(|row| {
                let (rc, rv) = self.row(row);
                let mut acc = Fr::zero();
                for (&col, &val) in rc.iter().zip(rv) {
                    coeffs.add_term(&mut acc, val, x[col as usize]);
                }
                acc
            })
            .collect()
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
    /// `acc += table[val] · x`, skipping the multiply for `±1`.
    #[inline(always)]
    fn add_term(&self, acc: &mut Fr, val: u32, x: Fr) {
        if val == self.one {
            *acc += x;
        } else if val == self.minus_one {
            *acc -= x;
        } else {
            *acc += self.table[val as usize] * x;
        }
    }
}

/// `Aᵀ`, `Bᵀ` and `Cᵀ` in one CSR: row `j` lists every entry of column `j` of the
/// three matrices; the matrix index sits in the top two bits of each value index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MergedTranspose {
    row_ptr: Vec<u32>,
    rows: Vec<u32>,
    vals: Vec<u32>,
}

const MATRIX_SHIFT: u32 = 30;
const VALUE_MASK: u32 = (1 << MATRIX_SHIFT) - 1;

impl MergedTranspose {
    pub(crate) fn new(circuit: &Circuit) -> Self {
        let ms = [&circuit.a, &circuit.b, &circuit.c];
        let num_cols = circuit.a.num_cols;
        let nnz: usize = ms.iter().map(|m| m.num_entries()).sum();
        let mut counts = vec![0u32; num_cols + 1];
        for m in ms {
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
        for (k, m) in ms.into_iter().enumerate() {
            for row in 0..m.num_rows {
                let (rc, rv) = m.row(row);
                for (&col, &val) in rc.iter().zip(rv) {
                    let slot = &mut next[col as usize];
                    rows[*slot as usize] = row as u32;
                    vals[*slot as usize] = val | ((k as u32) << MATRIX_SHIFT);
                    *slot += 1;
                }
            }
        }
        Self {
            row_ptr,
            rows,
            vals,
        }
    }

    /// `eqᵀ(A + βB + β²C)`: one entry per internal column.
    pub(crate) fn batched_row(&self, coeffs: &Coeffs, eq: &[Fr], beta: Fr) -> Vec<Fr> {
        let num_cols = self.row_ptr.len() - 1;
        (0..num_cols)
            .into_par_iter()
            .with_min_len(256)
            .map(|j| {
                let range = self.row_ptr[j] as usize..self.row_ptr[j + 1] as usize;
                let mut acc = [Fr::zero(); 3];
                for (&row, &tagged) in self.rows[range.clone()].iter().zip(&self.vals[range]) {
                    let k = (tagged >> MATRIX_SHIFT) as usize;
                    coeffs.add_term(&mut acc[k], tagged & VALUE_MASK, eq[row as usize]);
                }
                acc[0] + beta * (acc[1] + beta * acc[2])
            })
            .collect()
    }
}

/// An R1CS instance `Az ∘ Bz = Cz`.
///
/// Column 0 is the constant `1`, columns `1..=num_public` are the public inputs and
/// the remaining columns are private. Internally three random mask columns and three
/// mask rows are appended (see the crate docs); [`Circuit::constraints`] and
/// [`Circuit::variables`] report the caller's sizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Circuit {
    pub(crate) num_variables: usize,
    pub(crate) num_public: usize,
    pub(crate) num_constraints: usize,
    /// Interned coefficient table.
    pub(crate) coeffs: Coeffs,
    pub(crate) a: SparseMatrix,
    pub(crate) b: SparseMatrix,
    pub(crate) c: SparseMatrix,
    /// SHA-256 of the canonical internal matrices and sizes.
    pub(crate) hash: [u8; 32],
}

#[derive(Default)]
struct Interner {
    table: Vec<Fr>,
    index: HashMap<Fr, u32>,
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
fn canonicalize(
    terms: &[(Fr, usize)],
    num_variables: usize,
    scratch: &mut Vec<(usize, Fr)>,
) -> Result<(), Error> {
    scratch.clear();
    for &(coeff, col) in terms {
        if col >= num_variables {
            return Err(Error::ColumnOutOfRange {
                column: col,
                num_variables,
            });
        }
        scratch.push((col, coeff));
    }
    scratch.sort_unstable_by_key(|&(col, _)| col);
    let mut out = 0;
    for i in 0..scratch.len() {
        let (col, coeff) = scratch[i];
        if out > 0 && scratch[out - 1].0 == col {
            scratch[out - 1].1 += coeff;
        } else {
            scratch[out] = (col, coeff);
            out += 1;
        }
    }
    scratch.truncate(out);
    scratch.retain(|(_, coeff)| !coeff.is_zero());
    Ok(())
}

impl Circuit {
    /// Build a circuit from row-major sparse rows of `(coefficient, column)`.
    ///
    /// Duplicate columns within a row are summed and zero coefficients dropped.
    /// Requires `a`, `b`, `c` to have the same number of rows, every column to be
    /// `< num_variables`, and `num_variables > num_public` (column 0 is the constant).
    pub fn from_rows(
        a: &[Vec<(Fr, usize)>],
        b: &[Vec<(Fr, usize)>],
        c: &[Vec<(Fr, usize)>],
        num_variables: usize,
        num_public: usize,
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
        let total_cols = num_variables
            .checked_add(NUM_MASKS)
            .ok_or(Error::TooLarge)?;
        if u32::try_from(total_cols).is_err() || u32::try_from(a.len() + NUM_MASKS).is_err() {
            return Err(Error::TooLarge);
        }
        let mut interner = Interner::default();
        let mut ms = [
            SparseMatrix::new(total_cols),
            SparseMatrix::new(total_cols),
            SparseMatrix::new(total_cols),
        ];
        let mut scratch = Vec::new();
        let mut row = Vec::new();
        for i in 0..a.len() {
            for (m, rows) in ms.iter_mut().zip([a, b, c]) {
                canonicalize(&rows[i], num_variables, &mut scratch)?;
                row.clear();
                for &(col, coeff) in &scratch {
                    row.push((col as u32, interner.intern(coeff)?));
                }
                m.push_row(row.iter().copied())?;
            }
        }
        // Opening masks (ProveKit `add_opening_mask_gates`): random R_A, R_B, R_C with
        // R_A·1 = R_A, 1·R_B = R_B, R_C·2 = 2·R_C. Their contribution to
        // (Az(α), Bz(α), Cz(α)) has determinant eq(x_A,α)·eq(x_B,α)·eq(x_C,α).
        let one = interner.intern(Fr::one())?;
        let two = interner.intern(Fr::from(2u64))?;
        let [ra, rb, rc] = [0, 1, 2].map(|k| (num_variables + k) as u32);
        let [ma, mb, mc] = &mut ms;
        ma.push_row([(ra, one)])?;
        mb.push_row([(0, one)])?;
        mc.push_row([(ra, one)])?;
        ma.push_row([(0, one)])?;
        mb.push_row([(rb, one)])?;
        mc.push_row([(rb, one)])?;
        ma.push_row([(rc, one)])?;
        mb.push_row([(0, two)])?;
        mc.push_row([(rc, two)])?;

        let minus_one = interner.index.get(&-Fr::one()).copied().unwrap_or(u32::MAX);
        if interner.table.len() > VALUE_MASK as usize {
            return Err(Error::TooLarge);
        }
        let [a, b, c] = ms;
        let mut circuit = Self {
            num_variables,
            num_public,
            num_constraints: a.num_rows - NUM_MASKS,
            coeffs: Coeffs {
                table: interner.table,
                one,
                minus_one,
            },
            a,
            b,
            c,
            hash: [0; 32],
        };
        circuit.hash = circuit.compute_hash();
        Ok(circuit)
    }

    fn compute_hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sparq-whir/circuit/v1");
        for n in [self.num_variables, self.num_public, self.num_constraints] {
            h.update((n as u64).to_le_bytes());
        }
        let table = &self.coeffs.table;
        h.update((table.len() as u64).to_le_bytes());
        let mut buf = Vec::with_capacity(32 * table.len());
        for v in table {
            buf.extend_from_slice(&fr_bytes(v));
        }
        h.update(&buf);
        for m in [&self.a, &self.b, &self.c] {
            m.hash_into(&mut h);
        }
        h.finalize().into()
    }

    /// Number of caller constraints (excluding the internal mask rows).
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

    /// Whether `z` is a satisfying assignment: correct length, `z[0] = 1`, and
    /// `(Az)_i · (Bz)_i = (Cz)_i` for every caller constraint `i`.
    pub fn is_satisfied(&self, z: &[Fr]) -> bool {
        if z.len() != self.num_variables || z[0] != Fr::one() {
            return false;
        }
        let dot = |m: &SparseMatrix, row: usize| {
            let (rc, rv) = m.row(row);
            rc.iter().zip(rv).fold(Fr::zero(), |mut acc, (&col, &val)| {
                self.coeffs.add_term(&mut acc, val, z[col as usize]);
                acc
            })
        };
        (0..self.num_constraints)
            .into_par_iter()
            .with_min_len(256)
            .all(|i| dot(&self.a, i) * dot(&self.b, i) == dot(&self.c, i))
    }

    /// Total internal columns (caller variables plus masks).
    pub(crate) fn internal_variables(&self) -> usize {
        self.num_variables + NUM_MASKS
    }

    /// Total internal rows (caller constraints plus mask rows).
    pub(crate) fn internal_constraints(&self) -> usize {
        self.a.num_rows
    }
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
        let (cols, vals) = circuit.a.row(0);
        assert_eq!(cols, &[1]);
        assert_eq!(circuit.coeffs.table[vals[0] as usize], fe(8));
        assert_eq!(circuit.c.row(0).0, &[1]);
        assert!(circuit.is_satisfied(&[fe(1), fe(7), fe(9)]));
        assert!(!circuit.is_satisfied(&[fe(2), fe(7), fe(9)]));
    }

    #[test]
    fn batched_row_matches_dense() {
        let a = vec![
            vec![(fe(2), 0), (fe(3), 2)],
            vec![(fe(5), 1), (-fe(1), 2)],
            vec![],
            vec![(fe(7), 2), (fe(11), 0)],
        ];
        let b = vec![
            vec![(fe(1), 1)],
            vec![],
            vec![(fe(4), 0)],
            vec![(-fe(1), 1)],
        ];
        let c = vec![vec![], vec![(fe(9), 2)], vec![(fe(1), 2)], vec![(fe(6), 1)]];
        let circuit = Circuit::from_rows(&a, &b, &c, 3, 0).unwrap();
        let merged = MergedTranspose::new(&circuit);
        let rows = circuit.internal_constraints();
        let eq: Vec<Fr> = (0..rows as u64).map(|i| fe(3 * i + 1)).collect();
        let beta = fe(13);
        let got = merged.batched_row(&circuit.coeffs, &eq, beta);
        let mut want = vec![Fr::zero(); circuit.internal_variables()];
        for (k, m) in [&circuit.a, &circuit.b, &circuit.c].into_iter().enumerate() {
            let scale = [Fr::one(), beta, beta * beta][k];
            for (row, &e) in eq.iter().enumerate() {
                let (cols, vals) = m.row(row);
                for (&col, &val) in cols.iter().zip(vals) {
                    want[col as usize] += scale * e * circuit.coeffs.table[val as usize];
                }
            }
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
