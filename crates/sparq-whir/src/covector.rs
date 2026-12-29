// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-common/src/prefix_covector.rs`). Only the forms the single-commitment
// R1CS protocol opens are kept: the R1CS row form (a prefix covector with a
// succinct transcript encoding), the public-input weight and the sumcheck
// blinding-polynomial weight (offset covector). Upstream opens the three alpha
// rows `eq(α,·)ᵀA`, `eq(α,·)ᵀB`, `eq(α,·)ᵀC` as three forms; here they are batched
// with `D` and `E` (when used) into one form `Σ βᵏ M_k` with a Fiat–Shamir `β`
// drawn after the claimed values are in the transcript, and the blinding weights
// follow the shared-constant layout.

use std::ops::Range;

use ark_ff::{One, Zero};
use rayon::prelude::*;
use whir::{
    algebra::{
        linear_form::{encode_tag, encode_vector, LinearForm},
        multilinear_extend,
    },
    transcript::{codecs::U64, Encoding},
};

use crate::{sumcheck::workload_size, Fr};

struct AlphaRow {
    circuit_hash: [u8; 32],
    alpha: Vec<Fr>,
    beta: Fr,
    col_range: Range<usize>,
}

/// A covector that stores only a prefix; the rest up to `domain_size` is zero.
pub(crate) struct PrefixCovector {
    vector: Vec<Fr>,
    domain_size: usize,
    /// When set, the transcript binds this succinct definition of the R1CS alpha
    /// row (circuit hash, matrix, column range, sumcheck point) instead of the
    /// full vector. Sound because the verifier recomputes the vector from it.
    alpha_row: Option<AlphaRow>,
}

impl PrefixCovector {
    pub(crate) fn new(vector: Vec<Fr>, domain_size: usize) -> Self {
        debug_assert!(domain_size.is_power_of_two());
        assert!(domain_size >= vector.len());
        Self {
            vector,
            domain_size,
            alpha_row: None,
        }
    }
}

impl Encoding for PrefixCovector {
    type Encoded = Vec<u8>;

    fn encode(&self) -> Self::Encoded {
        let mut out = Vec::new();
        if let Some(row) = &self.alpha_row {
            encode_tag(&mut out, "sparq-whir/batched-alpha-row/v2");
            out.extend_from_slice(&U64(self.domain_size as u64).encode());
            out.extend_from_slice(&row.circuit_hash);
            out.extend_from_slice(&U64(row.col_range.start as u64).encode());
            out.extend_from_slice(&U64(row.col_range.end as u64).encode());
            encode_vector(&mut out, &row.alpha);
            encode_vector(&mut out, &[row.beta]);
        } else {
            encode_tag(&mut out, "provekit/prefix-covector");
            out.extend_from_slice(&U64(self.domain_size as u64).encode());
            encode_vector(&mut out, &self.vector);
        }
        out
    }
}

impl LinearForm<Fr> for PrefixCovector {
    fn size(&self) -> usize {
        self.domain_size
    }

    fn mle_evaluate(&self, point: &[Fr]) -> Fr {
        multilinear_extend(&self.vector, point)
    }

    fn accumulate(&self, accumulator: &mut [Fr], scalar: Fr) {
        let acc = &mut accumulator[..self.vector.len()];
        let chunk = workload_size::<Fr>();
        if acc.len() <= chunk {
            for (a, &v) in acc.iter_mut().zip(&self.vector) {
                *a += scalar * v;
            }
        } else {
            acc.par_chunks_mut(chunk)
                .zip(self.vector.par_chunks(chunk))
                .for_each(|(acc, vec)| {
                    for (a, &v) in acc.iter_mut().zip(vec) {
                        *a += scalar * v;
                    }
                });
        }
    }
}

/// Zero everywhere except `[offset, offset + weights.len())` in a
/// `domain_size`-length domain.
pub(crate) struct OffsetCovector {
    weights: Vec<Fr>,
    offset: usize,
    domain_size: usize,
}

impl OffsetCovector {
    pub(crate) fn new(weights: Vec<Fr>, offset: usize, domain_size: usize) -> Self {
        debug_assert!(domain_size.is_power_of_two());
        assert!(offset + weights.len() <= domain_size);
        Self {
            weights,
            offset,
            domain_size,
        }
    }
}

impl Encoding for OffsetCovector {
    type Encoded = Vec<u8>;

    fn encode(&self) -> Self::Encoded {
        const TAG: &str = "provekit/offset-covector";
        let mut out = Vec::with_capacity(8 + TAG.len() + 24 + 32 * self.weights.len());
        encode_tag(&mut out, TAG);
        out.extend_from_slice(&U64(self.domain_size as u64).encode());
        out.extend_from_slice(&U64(self.offset as u64).encode());
        encode_vector(&mut out, &self.weights);
        out
    }
}

impl LinearForm<Fr> for OffsetCovector {
    fn size(&self) -> usize {
        self.domain_size
    }

    fn mle_evaluate(&self, point: &[Fr]) -> Fr {
        let n = point.len();
        let mut result = Fr::zero();
        for (i, &w) in self.weights.iter().enumerate() {
            if w.is_zero() {
                continue;
            }
            let idx = self.offset + i;
            // point[0] is the most significant bit, matching `multilinear_extend`.
            let mut basis = Fr::one();
            for (k, pk) in point.iter().enumerate() {
                if (idx >> (n - 1 - k)) & 1 == 1 {
                    basis *= pk;
                } else {
                    basis *= Fr::one() - pk;
                }
            }
            result += w * basis;
        }
        result
    }

    fn accumulate(&self, accumulator: &mut [Fr], scalar: Fr) {
        for (acc, &w) in accumulator[self.offset..self.offset + self.weights.len()]
            .iter_mut()
            .zip(&self.weights)
        {
            *acc += scalar * w;
        }
    }
}

/// The blinding-polynomial weights `[1, α_0, …, α_0^degree, α_1, …]`: `G(α)` for the
/// layout of the prover's `Blinding` (one shared constant, then the non-constant
/// coefficients of each round).
pub(crate) fn blinding_weights(alpha: &[Fr], degree: usize) -> Vec<Fr> {
    let mut result = Vec::with_capacity(1 + alpha.len() * degree);
    result.push(Fr::one());
    for &value in alpha {
        let mut power = value;
        for _ in 0..degree {
            result.push(power);
            power *= value;
        }
    }
    result
}

/// `[1, x, …, x^{num_public}]`, covering the constant column and the public inputs.
pub(crate) fn make_public_weight(x: Fr, num_public: usize, domain_size: usize) -> PrefixCovector {
    let n = num_public + 1;
    let prefix_len = n.next_power_of_two().max(2);
    let mut weights = vec![Fr::zero(); prefix_len];
    let mut pow = Fr::one();
    for slot in weights.iter_mut().take(n) {
        *slot = pow;
        pow *= x;
    }
    PrefixCovector::new(weights, domain_size)
}

/// `⟨[1, x, …, x^{num_public}], z[0..=num_public]⟩`.
pub(crate) fn compute_public_eval(x: Fr, num_public: usize, z: &[Fr]) -> Fr {
    let mut eval = Fr::zero();
    let mut pow = Fr::one();
    for &p in z.iter().take(num_public + 1) {
        eval += pow * p;
        pow *= x;
    }
    eval
}

/// The batched row form `eq(α,·)ᵀ Σ βᵏ M_k` over `col_range`.
pub(crate) fn build_row_covector(
    domain_size: usize,
    circuit_hash: [u8; 32],
    alpha: &[Fr],
    beta: Fr,
    col_range: Range<usize>,
    row: Vec<Fr>,
) -> PrefixCovector {
    assert_eq!(row.len(), col_range.len());
    let mut covector = PrefixCovector::new(row, domain_size);
    covector.alpha_row = Some(AlphaRow {
        circuit_hash,
        alpha: alpha.to_vec(),
        beta,
        col_range,
    });
    covector
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fe(n: u64) -> Fr {
        Fr::from(n)
    }

    fn full_vector(weights: &[Fr], offset: usize, domain_size: usize) -> Vec<Fr> {
        let mut v = vec![Fr::zero(); domain_size];
        v[offset..offset + weights.len()].copy_from_slice(weights);
        v
    }

    #[test]
    fn offset_mle_matches_dense() {
        let weights = vec![fe(7), fe(0), fe(3), fe(11)];
        let point = vec![fe(2), fe(5), fe(13), fe(17)];
        for offset in [0, 5, 12] {
            let covector = OffsetCovector::new(weights.clone(), offset, 16);
            let full = full_vector(&weights, offset, 16);
            assert_eq!(
                covector.mle_evaluate(&point),
                multilinear_extend(&full, &point)
            );
            let mut acc = vec![Fr::zero(); 16];
            covector.accumulate(&mut acc, Fr::one());
            assert_eq!(acc, full);
        }
    }

    #[test]
    fn prefix_accumulate_parallel_path() {
        let len = workload_size::<Fr>() * 2 + 17;
        let domain_size = len.next_power_of_two();
        let weights: Vec<Fr> = (0..len).map(|i| fe(i as u64 + 1)).collect();
        let pc = PrefixCovector::new(weights.clone(), domain_size);
        let mut acc = vec![fe(1); domain_size];
        pc.accumulate(&mut acc, fe(3));
        for (i, a) in acc.iter().enumerate() {
            let w = weights.get(i).copied().unwrap_or_default();
            assert_eq!(*a, fe(1) + fe(3) * w);
        }
    }

    #[test]
    fn encodings_bind_their_fields() {
        let row = |hash: [u8; 32], alpha: &[Fr], beta: u64, range: Range<usize>| {
            build_row_covector(4, hash, alpha, fe(beta), range, vec![fe(1), fe(2)]).encode()
        };
        let base = row([1; 32], &[fe(5)], 9, 0..2);
        assert_ne!(base, row([2; 32], &[fe(5)], 9, 0..2));
        assert_ne!(base, row([1; 32], &[fe(6)], 9, 0..2));
        assert_ne!(base, row([1; 32], &[fe(5)], 8, 0..2));
        assert_ne!(base, row([1; 32], &[fe(5)], 9, 1..3));
        assert_ne!(base, PrefixCovector::new(vec![fe(1), fe(2)], 4).encode());
        let o = OffsetCovector::new(vec![fe(1), fe(2)], 1, 4);
        assert_ne!(
            o.encode(),
            OffsetCovector::new(vec![fe(1), fe(2)], 2, 4).encode()
        );
    }
}
