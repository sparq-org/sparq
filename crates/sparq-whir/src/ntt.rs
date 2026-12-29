//! Reed–Solomon encoder registered with WHIR for BN254 `Fr`.
//!
//! Computes exactly the codewords of `provekit-whir`'s generic `NttEngine` (same
//! domain, same order, canonical values), so commitments, proofs and evaluation
//! points do not depend on which of the two ran. The differences are in how:
//!
//! - Each coset block of the output is an interleaved batch, one row per domain point,
//!   which is the layout the Merkle leaves need. The transforms run directly on those
//!   rows, so there is no transpose and one twiddle serves a whole row.
//! - The coset shift is folded into per-coset twiddles instead of being a separate
//!   multiplication pass.
//! - Butterflies keep values below `4p` (`4p < 2²⁵⁶`) and multiply by a twiddle with a
//!   precomputed quotient (Shoup), so nothing branches on the data and only the final
//!   pass reduces to canonical form.
//! - Polynomials whose length is not a power of two are padded to one, where the
//!   generic engine may use a coset size with a factor three; the rows are then put
//!   in its order.
//!
//! Shapes this does not cover (a codeword length that the padded length does not
//! divide, several segments) are left to the generic engine.

use std::sync::{Arc, RwLock};

use ark_ff::{Field, One, Zero};
use rayon::prelude::*;
use whir::{
    algebra::ntt::{NttEngine, Polynomials, ReedSolomon},
    buffer::{Buffer, BufferOps},
};

use crate::{
    field::{add, from_limbs, reduce_once, sub, Factor, Limbs, P, P2},
    Fr,
};

/// Field elements per parallel task: below this a split costs more than it saves.
const MIN_TASK: usize = 1 << 10;
/// Field elements above which one coset's transform is itself split.
const SPLIT: usize = 1 << 14;

/// `(x + w·y, x − w·y)`; inputs and outputs `< 4p`.
#[inline(always)]
fn butterfly(x: &Limbs, y: &Limbs, w: &Factor) -> (Limbs, Limbs) {
    let x = reduce_once(x, &P2);
    let t = w.mul(y);
    (add(&x, &t), add(&x, &sub(&P2, &t).0))
}

/// Twiddles of all cosets for one transform size and codeword length.
#[derive(Debug)]
struct Table {
    size: usize,
    codeword_length: usize,
    /// For each coset `c`: the entries `ω^{(size/2m)·(c + k·cosets)}` for `k < m`, for
    /// `m = 1, 2, 4, …, size/2`, at offset `m − 1`.
    twiddles: Vec<Factor>,
}

impl Table {
    fn new(omega: Fr, size: usize, codeword_length: usize) -> Self {
        let cosets = codeword_length / size;
        let mut twiddles = vec![Factor::new(Fr::one()); cosets * (size - 1)];
        if size > 1 {
            twiddles
                .par_chunks_mut(size - 1)
                .enumerate()
                .for_each(|(c, out)| {
                    let mut m = 1;
                    while m < size {
                        let base = omega.pow([(size / (2 * m)) as u64]);
                        let step = base.pow([cosets as u64]);
                        let mut w = base.pow([c as u64]);
                        for slot in &mut out[m - 1..2 * m - 1] {
                            *slot = Factor::new(w);
                            w *= step;
                        }
                        m *= 2;
                    }
                });
        }
        Self {
            size,
            codeword_length,
            twiddles,
        }
    }

    fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.twiddles)
    }
}

/// Decimation in time over `size` rows of `width` values in bit-reversed order.
fn transform(rows: &mut [Limbs], width: usize, size: usize, twiddles: &[Factor]) {
    debug_assert_eq!(rows.len(), size * width);
    if size == 1 {
        return;
    }
    if size == 2 {
        let (lo, hi) = rows.split_at_mut(width);
        for (x, y) in lo.iter_mut().zip(hi) {
            (*x, *y) = butterfly(x, y, &twiddles[0]);
        }
        return;
    }
    let quarter = size / 4;
    let half = rows.len() / 2;
    let split = rows.len() >= SPLIT;
    let (ab, cd) = rows.split_at_mut(half);
    let (a, b) = ab.split_at_mut(half / 2);
    let (c, d) = cd.split_at_mut(half / 2);
    if split {
        let run = |x: &mut [Limbs]| transform(x, width, quarter, twiddles);
        rayon::join(
            || rayon::join(|| run(a), || run(b)),
            || rayon::join(|| run(c), || run(d)),
        );
    } else if quarter > 1 {
        for part in [&mut *a, &mut *b, &mut *c, &mut *d] {
            transform(part, width, quarter, twiddles);
        }
    }
    // Two layers at once: half-sizes `quarter` and `2·quarter`.
    let inner = &twiddles[quarter - 1..2 * quarter - 1];
    let (outer0, outer1) = twiddles[2 * quarter - 1..4 * quarter - 1].split_at(quarter);
    let rows = a
        .chunks_exact_mut(width)
        .zip(b.chunks_exact_mut(width))
        .zip(c.chunks_exact_mut(width).zip(d.chunks_exact_mut(width)));
    let factors = inner.iter().zip(outer0.iter().zip(outer1));
    for (((a, b), (c, d)), (w, (w0, w1))) in rows.zip(factors) {
        for ((a, b), (c, d)) in a.iter_mut().zip(b).zip(c.iter_mut().zip(d)) {
            let (a1, b1) = butterfly(a, b, w);
            let (c1, d1) = butterfly(c, d, w);
            (*a, *c) = butterfly(&a1, &c1, w0);
            (*b, *d) = butterfly(&b1, &d1, w1);
        }
    }
}

/// Bytes of twiddles kept between encodings.
const KEPT: usize = 128 << 20;

/// Twiddles computed on first use of a size, oldest first. The newest table is kept
/// whatever its size.
static TABLES: RwLock<Vec<Arc<Table>>> = RwLock::new(Vec::new());

fn push(tables: &mut Vec<Arc<Table>>, table: Arc<Table>, limit: usize) {
    tables.push(table);
    while tables.len() > 1 && tables.iter().map(|t| t.bytes()).sum::<usize>() > limit {
        tables.remove(0);
    }
}

/// Free the twiddles kept for later proofs. Encodings in progress keep theirs.
pub(crate) fn forget_tables() {
    TABLES.write().unwrap_or_else(|e| e.into_inner()).clear();
}

/// The encoder.
#[derive(Debug)]
pub(crate) struct Encoder {
    generic: NttEngine<Fr>,
}

impl Encoder {
    pub(crate) fn new() -> Self {
        Self {
            generic: NttEngine::new_from_fftfield(),
        }
    }

    /// The size of the cosets the generic engine splits this codeword into, if it
    /// supports the lengths and there is something to encode.
    fn coset_size(&self, length: usize, codeword_length: usize) -> Option<usize> {
        let mut size = self.generic.next_order(length.max(1))?;
        while size <= codeword_length && !codeword_length.is_multiple_of(size) {
            size = self.generic.next_order(size + 1)?;
        }
        let supported = self.generic.next_order(codeword_length) == Some(codeword_length);
        (length > 0 && size <= codeword_length && supported).then_some(size)
    }

    fn table(&self, size: usize, codeword_length: usize) -> Arc<Table> {
        let find = |tables: &[Arc<Table>]| {
            tables
                .iter()
                .find(|t| t.size == size && t.codeword_length == codeword_length)
                .cloned()
        };
        // The list only ever holds complete tables, so a poisoned lock is usable.
        let known = find(&TABLES.read().unwrap_or_else(|e| e.into_inner()));
        if let Some(table) = known {
            return table;
        }
        // Computed outside the lock: rayon may run other encodings on this thread.
        let omega = self.generic.generator(codeword_length);
        let table = Arc::new(Table::new(omega, size, codeword_length));
        let mut tables = TABLES.write().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = find(&tables) {
            return known;
        }
        push(&mut tables, table.clone(), KEPT);
        table
    }
}

impl ReedSolomon<Fr> for Encoder {
    fn next_order(&self, size: usize) -> Option<usize> {
        self.generic.next_order(size)
    }

    fn generator(&self, codeword_length: usize) -> Fr {
        self.generic.generator(codeword_length)
    }

    fn evaluation_points(
        &self,
        poly_length: usize,
        codeword_length: usize,
        indices: &[usize],
    ) -> Vec<Fr> {
        self.generic
            .evaluation_points(poly_length, codeword_length, indices)
    }

    /// With the generic engine's coset count `C` and coset size `L`, row `c·L + j`
    /// holds every polynomial at `ω^{c + j·C}`.
    fn interleaved_encode(
        &self,
        polynomials: Polynomials<'_, Fr>,
        codeword_length: usize,
    ) -> Buffer<Fr> {
        let length = polynomials.polynomial_length();
        let width = polynomials.len();
        let size = length.next_power_of_two();
        let ([segment], Some(coset_size), true) = (
            polynomials.segments(),
            self.coset_size(length, codeword_length),
            width > 0 && codeword_length.is_multiple_of(size),
        ) else {
            return self
                .generic
                .interleaved_encode(polynomials, codeword_length);
        };
        let table = self.table(size, codeword_length);
        let sources: Vec<&[Fr]> = (0..segment.buffer_count())
            .flat_map(|i| segment.buffer(i).to_slice().chunks_exact(length))
            .collect();
        let shift = usize::BITS - size.trailing_zeros();
        let block = size * width;
        let mut rows = vec![[0u64; 4]; codeword_length * width];
        rows.par_chunks_exact_mut(block)
            .with_min_len(MIN_TASK.div_ceil(block))
            .enumerate()
            .for_each(|(c, rows)| {
                for (i, row) in rows.chunks_exact_mut(width).enumerate() {
                    let from = i.reverse_bits().checked_shr(shift).unwrap_or(0);
                    if from < length {
                        for (x, source) in row.iter_mut().zip(&sources) {
                            *x = source[from].0 .0;
                        }
                    }
                }
                let twiddles = &table.twiddles[c * (size - 1)..(c + 1) * (size - 1)];
                transform(rows, width, size, twiddles);
                for x in rows {
                    *x = reduce_once(&reduce_once(x, &P2), &P);
                }
            });
        let out: Vec<Fr> = if coset_size == size {
            // Same size and alignment, so this reuses the allocation.
            rows.into_iter().map(from_limbs).collect()
        } else {
            // The generic engine splits the domain into other cosets: find the row of
            // each of its points in ours.
            let (cosets, ours) = (codeword_length / coset_size, codeword_length / size);
            let mut out = vec![Fr::zero(); rows.len()];
            out.par_chunks_exact_mut(coset_size * width)
                .with_min_len(MIN_TASK.div_ceil(coset_size * width))
                .enumerate()
                .for_each(|(c, out)| {
                    for (j, out) in out.chunks_exact_mut(width).enumerate() {
                        let exponent = c + j * cosets;
                        let row = (exponent % ours) * size + exponent / ours;
                        for (x, &y) in out.iter_mut().zip(&rows[row * width..]) {
                            *x = from_limbs(y);
                        }
                    }
                });
            out
        };
        Buffer::from(out)
    }
}

#[cfg(test)]
mod tests {
    use ark_ff::UniformRand;
    use whir::algebra::ntt::PolynomialSegment;

    use super::*;

    #[test]
    fn kept_tables_are_bounded() {
        let table = |size: usize| {
            let omega = NttEngine::<Fr>::new_from_fftfield().generator(2 * size);
            Arc::new(Table::new(omega, size, 2 * size))
        };
        let sizes = |tables: &[Arc<Table>]| tables.iter().map(|t| t.size).collect::<Vec<_>>();
        let limit = table(8).bytes() + table(16).bytes();
        let mut tables = vec![];
        for size in [4, 8, 16] {
            push(&mut tables, table(size), limit);
        }
        assert_eq!(sizes(&tables), [8, 16]);
        push(&mut tables, table(64), limit);
        assert_eq!(sizes(&tables), [64]);
    }

    #[test]
    fn matches_the_generic_engine() {
        let ours = Encoder::new();
        let generic = NttEngine::<Fr>::new_from_fftfield();
        let mut rng = ark_std::test_rng();
        for (buffers, rows, size, codeword_length) in [
            (1, 1, 1, 8),
            (1, 1, 2, 2),
            (1, 8, 4, 32),
            (2, 1, 8, 24),
            (1, 1, 256, 2048),
            (1, 8, 512, 4096),
            (1, 2, 1024, 9216),
            (3, 2, 2048, 4096),
            (1, 8, 4096, 32768),
            // Padded, with and without a factor three in the generic coset size.
            (1, 2, 3, 24),
            (1, 2, 12, 48),
            (1, 1, 100, 1024),
            (2, 1, 1410, 24576),
            (2, 1, 1776, 32768),
            (1, 1, 65, 576),
            // Left to the generic engine.
            (1, 2, 16, 24),
            (1, 1, 5, 9),
            (0, 1, 8, 64),
        ] {
            let mut data: Vec<Vec<Fr>> = (0..buffers)
                .map(|_| (0..rows * size).map(|_| Fr::rand(&mut rng)).collect())
                .collect();
            for d in &mut data {
                d[0] = -Fr::one();
                d[rows * size - 1] = Fr::zero();
            }
            let data: Vec<Buffer<Fr>> = data.into_iter().map(Buffer::from).collect();
            let refs: Vec<&Buffer<Fr>> = data.iter().collect();
            let encode = |engine: &dyn ReedSolomon<Fr>| {
                let segments = [PolynomialSegment::new(&refs, rows, size)];
                engine
                    .interleaved_encode(Polynomials::from_segments(&segments), codeword_length)
                    .into_vec()
            };
            assert!(
                encode(&ours) == encode(&generic),
                "{buffers}x{rows} of {size} to {codeword_length}"
            );
        }
    }

    #[test]
    fn matches_the_generic_engine_on_all_ones_and_segments() {
        let ours = Encoder::new();
        let generic = NttEngine::<Fr>::new_from_fftfield();
        let max = Buffer::from(vec![-Fr::one(); 2048]);
        let half = Buffer::from(vec![-Fr::one(); 1024]);
        for engine_pair in [[&max as &Buffer<Fr>], [&half]] {
            let encode = |engine: &dyn ReedSolomon<Fr>| {
                let segments = [
                    PolynomialSegment::from_rows(&engine_pair, 2),
                    PolynomialSegment::from_rows(&engine_pair, 2),
                ];
                let split = engine
                    .interleaved_encode(Polynomials::from_segments(&segments), 8192)
                    .into_vec();
                let whole = engine
                    .interleaved_encode(Polynomials::from_segments(&segments[..1]), 8192)
                    .into_vec();
                (split, whole)
            };
            assert!(encode(&ours) == encode(&generic));
        }
    }
}
