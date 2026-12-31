//! (sq-lfo84) **Explicit-SIMD distance kernels** for the ANN hot loop.
//!
//! (sq-9wrkc) Exact cosine, DiskANN and PQ preserve scalar score bits. Each
//! group of eight updates the same eight lanes, the tail goes into lane zero,
//! and the lanes are summed in order. Fusing a multiply-add or using a horizontal
//! reduction tree here can change a nearest-neighbour tie or a k-means assignment.
//! Only HNSW uses the faster fused, reassociated squared distance.
//!
//! The x86_64 CI tests require AVX2+FMA (#5065). The vectors-aarch64 workflow
//! runs the same tests on a NEON host (#5028).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kernel {
    #[cfg(target_arch = "aarch64")]
    Neon,
    #[cfg(target_arch = "x86_64")]
    Avx2,
    Scalar,
}

// Test-only feature mask and observation of the kernel actually entered. Thread
// local so a forced fallback cannot change another test's dispatch.
#[cfg(test)]
thread_local! {
    static FORCE_SCALAR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAST_KERNEL: std::cell::Cell<Option<Kernel>> = const { std::cell::Cell::new(None) };
}

#[inline]
fn active_kernel() -> Kernel {
    #[cfg(test)]
    let enabled = !FORCE_SCALAR.get();
    #[cfg(not(test))]
    let enabled = true;
    if enabled {
        #[cfg(target_arch = "aarch64")]
        if std::arch::is_aarch64_feature_detected!("neon") {
            return Kernel::Neon;
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            return Kernel::Avx2;
        }
    }
    Kernel::Scalar
}

// The intrinsic loads and stores below require exactly eight f32s per chunk.
const LANES: usize = 8;
const _: () = assert!(LANES == 8);

#[inline]
pub(crate) fn cosine(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "cosine over mismatched dims");
    let cosine = ordered::<true>(a, b);
    if cosine.is_nan() {
        return wide_cosine(a, b);
    }
    cosine
}

/// [`cosine`] in `f64`, which holds the square of every finite `f32`. 0 if either is zero.
#[cold]
fn wide_cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut value, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        value += x * y;
        aa += x * x;
        bb += y * y;
    }
    if aa == 0.0 || bb == 0.0 {
        return 0.0;
    }
    (value / (aa.sqrt() * bb.sqrt())) as f32
}

/// Whether `v` points anywhere: not all zero, and without `NaN` or an infinite number. Nothing
/// is near a vector that doesn't, so a search by one has no results.
#[inline]
pub(crate) fn has_direction(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite()) && v.iter().any(|&x| x != 0.0)
}

/// `v` scaled to length one, or `None` if it has no direction.
pub(crate) fn normalized(v: &[f32]) -> Option<impl Iterator<Item = f32> + '_> {
    let squares = v.iter().map(|x| x * x).sum::<f32>();
    let norm = if squares.is_normal() {
        f64::from(squares.sqrt())
    } else {
        // The squares of large or small numbers don't fit in an `f32`.
        v.iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            .sqrt()
    };
    // Dividing in `f64` rounds to the same `f32` as dividing in `f32`.
    (norm.is_finite() && norm > 0.0).then(|| v.iter().map(move |&x| (f64::from(x) / norm) as f32))
}

/// Squared distance for Vamana and PQ, including unnormalised subvectors.
#[inline]
pub(crate) fn sq_dist(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len(), "sq_dist over mismatched dims");
    // Small PQ subspaces consist entirely of the scalar tail. Avoid paying
    // for dispatch and reducing seven empty lanes on every centroid.
    if a.len() < LANES {
        #[cfg(test)]
        LAST_KERNEL.set(Some(Kernel::Scalar));
        return a.iter().zip(b).fold(0.0, |sum, (x, y)| {
            let d = x - y;
            sum + d * d
        });
    }
    ordered::<false>(a, b)
}

/// COSINE selects dot product plus both norms, or just squared distance. The
/// unused accumulators and branches disappear at monomorphisation.
#[inline]
fn ordered<const COSINE: bool>(a: &[f32], b: &[f32]) -> f32 {
    match active_kernel() {
        Kernel::Scalar => ordered_scalar::<COSINE>(a, b),
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        // SAFETY: each target has just one non-scalar kernel, selected only
        // after checking its target features. Both inputs are chunked safely.
        _ => unsafe { ordered_simd::<COSINE>(a, b) },
    }
}

#[derive(Default)]
struct Sums {
    value: [f32; LANES],
    aa: [f32; LANES],
    bb: [f32; LANES],
}

impl Sums {
    #[inline]
    fn add<const COSINE: bool>(&mut self, lane: usize, x: f32, y: f32) {
        if COSINE {
            self.value[lane] += x * y;
            self.aa[lane] += x * x;
            self.bb[lane] += y * y;
        } else {
            let d = x - y;
            self.value[lane] += d * d;
        }
    }

    /// The cosine is `NaN` where a sum of squares left the range in which `f32` is precise.
    #[inline]
    fn finish<const COSINE: bool>(mut self, a_tail: &[f32], b_tail: &[f32]) -> f32 {
        for (&x, &y) in a_tail.iter().zip(b_tail) {
            self.add::<COSINE>(0, x, y);
        }
        let value = self.value.iter().sum::<f32>();
        if !COSINE {
            return value;
        }
        let aa = self.aa.iter().sum::<f32>();
        let bb = self.bb.iter().sum::<f32>();
        if aa.is_normal() && bb.is_normal() {
            value / (aa.sqrt() * bb.sqrt())
        } else {
            f32::NAN
        }
    }
}

#[inline]
fn ordered_scalar<const COSINE: bool>(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(test)]
    LAST_KERNEL.set(Some(Kernel::Scalar));
    let (a, at) = a.as_chunks::<LANES>();
    let (b, bt) = b.as_chunks::<LANES>();
    let mut sums = Sums::default();
    for (x, y) in a.iter().zip(b) {
        for lane in 0..LANES {
            sums.add::<COSINE>(lane, x[lane], y[lane]);
        }
    }
    sums.finish::<COSINE>(at, bt)
}

/// # Safety
/// The caller must have detected AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn ordered_simd<const COSINE: bool>(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    #[cfg(test)]
    LAST_KERNEL.set(Some(Kernel::Avx2));
    let (a, at) = a.as_chunks::<LANES>();
    let (b, bt) = b.as_chunks::<LANES>();
    let mut value = _mm256_setzero_ps();
    let mut aa = value;
    let mut bb = value;
    for (x, y) in a.iter().zip(b) {
        // SAFETY: each chunk is eight f32s and loadu requires no alignment.
        let x = _mm256_loadu_ps(x.as_ptr());
        let y = _mm256_loadu_ps(y.as_ptr());
        if COSINE {
            value = _mm256_add_ps(value, _mm256_mul_ps(x, y));
            aa = _mm256_add_ps(aa, _mm256_mul_ps(x, x));
            bb = _mm256_add_ps(bb, _mm256_mul_ps(y, y));
        } else {
            let d = _mm256_sub_ps(x, y);
            value = _mm256_add_ps(value, _mm256_mul_ps(d, d));
        }
    }
    let mut sums = Sums::default();
    // SAFETY: every destination holds eight f32s, with no alignment requirement.
    _mm256_storeu_ps(sums.value.as_mut_ptr(), value);
    _mm256_storeu_ps(sums.aa.as_mut_ptr(), aa);
    _mm256_storeu_ps(sums.bb.as_mut_ptr(), bb);
    sums.finish::<COSINE>(at, bt)
}

/// # Safety
/// The caller must have detected NEON.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn ordered_simd<const COSINE: bool>(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    #[cfg(test)]
    LAST_KERNEL.set(Some(Kernel::Neon));
    let (a, at) = a.as_chunks::<LANES>();
    let (b, bt) = b.as_chunks::<LANES>();
    let mut value = [vdupq_n_f32(0.0); 2];
    let mut aa = value;
    let mut bb = value;
    for (x, y) in a.iter().zip(b) {
        for half in 0..2 {
            // SAFETY: each half of an eight-element chunk holds four f32s.
            let x = vld1q_f32(x.as_ptr().add(4 * half));
            let y = vld1q_f32(y.as_ptr().add(4 * half));
            if COSINE {
                value[half] = vaddq_f32(value[half], vmulq_f32(x, y));
                aa[half] = vaddq_f32(aa[half], vmulq_f32(x, x));
                bb[half] = vaddq_f32(bb[half], vmulq_f32(y, y));
            } else {
                let d = vsubq_f32(x, y);
                value[half] = vaddq_f32(value[half], vmulq_f32(d, d));
            }
        }
    }
    let mut sums = Sums::default();
    for half in 0..2 {
        // SAFETY: as above, the stores write disjoint four-element halves.
        vst1q_f32(sums.value.as_mut_ptr().add(4 * half), value[half]);
        vst1q_f32(sums.aa.as_mut_ptr().add(4 * half), aa[half]);
        vst1q_f32(sums.bb.as_mut_ptr().add(4 * half), bb[half]);
    }
    sums.finish::<COSINE>(at, bt)
}

/// HNSW can use FMA and a tree reduction. Other callers use the ordered kernels.
#[cfg(any(feature = "approx-ann", test))]
#[inline]
pub(crate) fn l2_sq_dist(a: &[f32], b: &[f32]) -> f32 {
    assert!(a.len() == b.len(), "l2_sq_dist over mismatched dims");
    match active_kernel() {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: runtime detection confirmed NEON and the lengths match.
        Kernel::Neon => unsafe { l2_sq_neon(a, b) },
        #[cfg(target_arch = "x86_64")]
        // SAFETY: runtime detection confirmed AVX2 and FMA and the lengths match.
        Kernel::Avx2 => unsafe { l2_sq_avx2(a, b) },
        Kernel::Scalar => l2_sq_scalar(a, b),
    }
}

#[cfg(any(feature = "approx-ann", test))]
#[inline(never)] // Keep the scalar loop's register pressure out of the HNSW dispatcher.
fn l2_sq_scalar(a: &[f32], b: &[f32]) -> f32 {
    ordered_scalar::<false>(a, b)
}

/// NEON squared-Euclidean distance. Four 128-bit accumulators (16 f32 lanes/iteration) with
/// fused multiply-add (`vfmaq_f32`), a 4-wide drain, and a scalar tail.
///
/// # Safety
/// The caller must have confirmed the `neon` feature is available at runtime, and `a` and `b`
/// must have equal length. Reads exactly `a.len()` lanes (no over-read).
#[cfg(all(target_arch = "aarch64", any(feature = "approx-ann", test)))]
#[target_feature(enable = "neon")]
unsafe fn l2_sq_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let n = a.len();
    let (pa, pb) = (a.as_ptr(), b.as_ptr());
    let mut acc0 = vdupq_n_f32(0.0);
    let mut acc1 = vdupq_n_f32(0.0);
    let mut acc2 = vdupq_n_f32(0.0);
    let mut acc3 = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 16 <= n {
        let d0 = vsubq_f32(vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
        let d1 = vsubq_f32(vld1q_f32(pa.add(i + 4)), vld1q_f32(pb.add(i + 4)));
        let d2 = vsubq_f32(vld1q_f32(pa.add(i + 8)), vld1q_f32(pb.add(i + 8)));
        let d3 = vsubq_f32(vld1q_f32(pa.add(i + 12)), vld1q_f32(pb.add(i + 12)));
        acc0 = vfmaq_f32(acc0, d0, d0);
        acc1 = vfmaq_f32(acc1, d1, d1);
        acc2 = vfmaq_f32(acc2, d2, d2);
        acc3 = vfmaq_f32(acc3, d3, d3);
        i += 16;
    }
    while i + 4 <= n {
        let d = vsubq_f32(vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
        acc0 = vfmaq_f32(acc0, d, d);
        i += 4;
    }
    let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(acc0, acc1), vaddq_f32(acc2, acc3)));
    while i < n {
        // SAFETY: `i < n == a.len() == b.len()`, so both reads are in-bounds.
        let d = *a.get_unchecked(i) - *b.get_unchecked(i);
        sum += d * d;
        i += 1;
    }
    sum
}

/// AVX2 + FMA squared-Euclidean distance. Two 256-bit accumulators (16 f32 lanes/iteration)
/// with `_mm256_fmadd_ps`, an 8-wide drain, and a scalar tail.
///
/// # Safety
/// The caller must have confirmed both `avx2` and `fma` are available at runtime, and `a` and
/// `b` must have equal length. Uses unaligned loads and reads exactly `a.len()` lanes.
#[cfg(all(target_arch = "x86_64", any(feature = "approx-ann", test)))]
#[target_feature(enable = "avx2,fma")]
unsafe fn l2_sq_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    let n = a.len();
    let (pa, pb) = (a.as_ptr(), b.as_ptr());
    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut i = 0usize;
    while i + 16 <= n {
        let d0 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)));
        let d1 = _mm256_sub_ps(
            _mm256_loadu_ps(pa.add(i + 8)),
            _mm256_loadu_ps(pb.add(i + 8)),
        );
        acc0 = _mm256_fmadd_ps(d0, d0, acc0);
        acc1 = _mm256_fmadd_ps(d1, d1, acc1);
        i += 16;
    }
    while i + 8 <= n {
        let d = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)));
        acc0 = _mm256_fmadd_ps(d, d, acc0);
        i += 8;
    }
    // Horizontal sum of the two 256-bit accumulators.
    let acc = _mm256_add_ps(acc0, acc1);
    let lo = _mm256_castps256_ps128(acc);
    let hi = _mm256_extractf128_ps(acc, 1);
    let mut s128 = _mm_add_ps(lo, hi);
    s128 = _mm_hadd_ps(s128, s128);
    s128 = _mm_hadd_ps(s128, s128);
    let mut sum = _mm_cvtss_f32(s128);
    while i < n {
        // SAFETY: `i < n == a.len() == b.len()`, so both reads are in-bounds.
        let d = *a.get_unchecked(i) - *b.get_unchecked(i);
        sum += d * d;
        i += 1;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference squared distance — the mathematical definition, computed left-to-right in
    /// f64 so it is the highest-precision baseline the SIMD/scalar kernels are checked against.
    fn reference_l2_sq(a: &[f32], b: &[f32]) -> f64 {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| ((x - y) as f64).powi(2))
            .sum()
    }

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn randf(state: &mut u64) -> f32 {
        ((splitmix64(state) >> 40) as f32 / (1u64 << 23) as f32) * 2.0 - 1.0
    }

    // Independent of Sums::finish, so even a change shared by both paths
    // (e.g. adding the tail after reduction) must still match the old order.
    fn original_sum(a: &[f32], b: &[f32], term: fn(f32, f32) -> f32) -> f32 {
        let mut lanes = [0f32; 8];
        for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
            let lane = if i < a.len() / 8 * 8 { i % 8 } else { 0 };
            lanes[lane] += term(x, y);
        }
        lanes.iter().sum()
    }

    #[test]
    fn ordered_kernels_preserve_scalar_bits_including_unaligned_tails() {
        let mut st = 0x9a42e;
        let kernel = active_kernel();
        #[cfg(target_arch = "aarch64")]
        if std::arch::is_aarch64_feature_detected!("neon") {
            assert_eq!(kernel, Kernel::Neon);
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            assert_eq!(kernel, Kernel::Avx2);
        }
        for dim in (0..=257).chain([384, 767, 768, 1536]) {
            let a: Vec<_> = (0..=dim).map(|_| randf(&mut st) - 1.0).collect();
            let b: Vec<_> = (0..dim + 3).map(|_| randf(&mut st) - 1.0).collect();
            let (a, b) = (&a[1..], &b[3..]);
            let dot = |x, y| original_sum(x, y, |u, v| u * v);
            let expected = if dim == 0 {
                0.0
            } else {
                dot(a, b) / (dot(a, a).sqrt() * dot(b, b).sqrt())
            };
            LAST_KERNEL.set(None);
            let cosine = crate::cosine(a, b);
            assert_eq!(LAST_KERNEL.take(), Some(kernel));
            // Without a dimension there is no length to divide by, which `cosine` answers.
            if dim > 0 {
                assert_eq!(
                    cosine.to_bits(),
                    ordered_scalar::<true>(a, b).to_bits(),
                    "cosine dim {dim}"
                );
            }
            assert_eq!(
                cosine.to_bits(),
                expected.to_bits(),
                "original cosine dim {dim}"
            );

            let expected = original_sum(a, b, |x, y| (x - y) * (x - y));
            LAST_KERNEL.set(None);
            let dist = sq_dist(a, b);
            assert_eq!(
                LAST_KERNEL.take(),
                Some(if dim < 8 { Kernel::Scalar } else { kernel })
            );
            assert_eq!(dist.to_bits(), l2_sq_scalar(a, b).to_bits(), "L2 dim {dim}");
            assert_eq!(dist.to_bits(), expected.to_bits(), "original L2 dim {dim}");
        }
        let zero = [0.0; 17];
        assert_eq!(crate::cosine(&zero, &[1.0; 17]), 0.0);
        assert_eq!(crate::cosine(&[1.0; 17], &zero), 0.0);
    }

    #[test]
    fn runtime_fallback_preserves_rankings_graph_and_pq_codes() {
        use crate::{
            nearest_exact, DiskAnnIndex, DistanceTable, PqConfig, ProductQuantizer, VectorStore,
        };

        // Two full chunks plus a tail in each PQ subspace. Include a duplicate
        // vector so the exact top-k boundary also exercises the id tie-break.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sparq-simd-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut store = VectorStore::create(dir.join("vectors.spqv"), 35).unwrap();
        let mut st = 0x2777;
        let mut vector = || (0..35).map(|_| randf(&mut st)).collect::<Vec<_>>();
        let query = vector();
        store.put(1, &query).unwrap();
        store.put(2, &query).unwrap();
        for id in 3..=40 {
            store.put(id, &vector()).unwrap();
        }
        store.finalize().unwrap();

        let run = |kernel| {
            let check = || assert_eq!(LAST_KERNEL.take(), Some(kernel));
            LAST_KERNEL.set(None);
            let exact = nearest_exact(&store, &query, 1);
            check();
            assert_eq!(exact[0].0, 1);
            let path = dir.join("index.spqg");
            let graph = DiskAnnIndex::build(&store, &path).unwrap();
            check();
            let hits = graph.nearest(&query, 8);
            check();
            assert_eq!(hits.len(), 8);
            let cfg = PqConfig {
                m: 2,
                k: 8,
                iters: 3,
                ..PqConfig::default()
            };
            let pq = ProductQuantizer::fit(35, store.iter().map(|(_, v)| v), cfg).unwrap();
            check();
            let codes = pq.encode_store(&store).unwrap();
            check();
            let table = DistanceTable::new(&pq, &query);
            check();
            let distances: Vec<_> = codes.iter().map(|(_, _, c)| table.distance(c)).collect();
            (
                exact,
                std::fs::read(path).unwrap(),
                hits,
                pq.to_bytes(),
                codes.codes().to_vec(),
                distances,
            )
        };
        let native = run(active_kernel());
        FORCE_SCALAR.set(true);
        let fallback = run(Kernel::Scalar);
        let other = vector();
        let distance = l2_sq_dist(&query, &other);
        assert_eq!(LAST_KERNEL.take(), Some(Kernel::Scalar));
        assert_eq!(distance, l2_sq_scalar(&query, &other));
        FORCE_SCALAR.set(false);
        assert_eq!(native, fallback);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn simd_matches_reference_across_all_dims_and_tails() {
        // The dispatched kernel (SIMD on this box, scalar elsewhere) must agree with the exact
        // f64 reference to within f32 rounding for EVERY length 0..=257 — this exercises the main
        // 16-lane body, the 4/8-wide drain, and the scalar tail on every remainder class.
        let mut st = 0xC0FF_EE00_u64;
        for dim in 0..=257usize {
            let a: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let b: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let got = l2_sq_dist(&a, &b);
            let refv = reference_l2_sq(&a, &b) as f32;
            // Relative tolerance scaled by dim (accumulation error grows with the term count).
            let tol = 1e-4 * (dim as f32).max(1.0);
            assert!(
                (got - refv).abs() <= tol,
                "dim {}: simd {} vs ref {} (tol {})",
                dim,
                got,
                refv,
                tol
            );
        }
    }

    #[test]
    fn scalar_fallback_is_nonnegative_and_zero_for_equal() {
        // Squared distance is >= 0 and exactly 0 for identical inputs (no rounding drift on the
        // zero difference), for both the dispatched kernel and the pinned scalar reduction.
        let mut st = 7u64;
        for dim in [1usize, 3, 8, 15, 16, 100, 128, 129] {
            let a: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            assert_eq!(
                l2_sq_dist(&a, &a),
                0.0,
                "dim {}: self-distance is exactly 0",
                dim
            );
            assert_eq!(
                l2_sq_scalar(&a, &a),
                0.0,
                "dim {}: scalar self-distance is exactly 0",
                dim
            );
            let b: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            assert!(
                l2_sq_dist(&a, &b) >= 0.0,
                "dim {}: distance is non-negative",
                dim
            );
        }
    }

    #[test]
    fn simd_and_scalar_kernels_agree_closely() {
        // On a SIMD box the dispatched kernel and the scalar fallback take DIFFERENT reduction
        // orders, so they need not be bit-identical — but they must agree to within f32 rounding.
        // (On a non-SIMD box they are the same code and this is trivially exact.)
        let mut st = 0xABCD_1234_u64;
        for dim in [16usize, 32, 96, 128, 200, 256] {
            let a: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let b: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let d = l2_sq_dist(&a, &b);
            let s = l2_sq_scalar(&a, &b);
            assert!(
                (d - s).abs() <= 1e-4 * dim as f32,
                "dim {}: simd {} vs scalar {}",
                dim,
                d,
                s
            );
        }
    }

    /// Whether a host that leaves the arch's intrinsic kernel UNEXECUTED must fail this run
    /// rather than skip it.
    ///
    /// Armed by `CI` — GitHub Actions sets it on every lane, so the x86_64 test lanes fail
    /// closed with no edit to `ci.yml`'s shared nextest matrix (which is out of this crate's
    /// scope). `SPARQ_VECTORS_REQUIRE_SIMD` forces it either way: `1` to demand kernel
    /// execution on a dev box, `0` to accept scalar-only coverage on a runner that genuinely
    /// lacks the ISA extension.
    ///
    /// Never armed under Miri: its `is_x86_feature_detected!` answers from an interpreter shim,
    /// not the host CPU, so a `false` there says nothing about the real runner.
    #[cfg(target_arch = "x86_64")]
    fn simd_execution_is_required() -> bool {
        if cfg!(miri) {
            return false;
        }
        match std::env::var("SPARQ_VECTORS_REQUIRE_SIMD") {
            Ok(v) => !matches!(v.trim(), "" | "0" | "false"),
            Err(_) => std::env::var_os("CI").is_some(),
        }
    }

    /// #5065 — NON-VACUITY GUARD for the x86_64 AVX2+FMA kernel.
    ///
    /// The guards above are arch-generic: they check the dispatcher against an f64 reference,
    /// and `l2_sq_scalar` satisfies them exactly as well as `l2_sq_avx2` does. So on a host
    /// without AVX2+FMA the module goes green with the intrinsic kernel never executed — and
    /// the `l2_sq_avx2` row of `compliance/memsafety/unsafe-register.md`, whose evidence IS
    /// this module's numeric agreement, would be resting on a run that never touched it.
    /// #5028 closed that hole for NEON by giving the kernel a real aarch64 host plus a
    /// fail-closed `asimd` preflight; this is the x86_64 half, in-tree rather than in the
    /// shared CI matrix.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn avx2_kernel_is_the_one_the_dispatcher_actually_ran() {
        let kernel = active_kernel();
        if kernel != Kernel::Avx2 {
            assert!(
                !simd_execution_is_required(),
                "this x86_64 host does not advertise avx2+fma, so l2_sq_dist took the {:?} \
                 fallback and l2_sq_avx2 was NEVER EXECUTED — every simd::tests guard on this \
                 run, and the unsafe-register row that cites them, is vacuous for that kernel. \
                 Move the lane onto an AVX2-capable runner, or set SPARQ_VECTORS_REQUIRE_SIMD=0 \
                 to knowingly accept scalar-only coverage here.",
                kernel
            );
            eprintln!(
                "skipping: this host has no avx2+fma, l2_sq_dist dispatches to {:?}",
                kernel
            );
            return;
        }
        // AVX2 is what the dispatcher selects, so these calls DO execute `l2_sq_avx2` — as did
        // every `l2_sq_dist` call in the tests above. Re-check its numerics on the remainder
        // classes that split across the 16-lane body, the 8-wide drain and the scalar tail.
        let mut st = 0x5065_u64;
        for dim in [0usize, 1, 7, 8, 9, 16, 17, 31, 32, 33, 128, 257] {
            let a: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let b: Vec<f32> = (0..dim).map(|_| randf(&mut st)).collect();
            let got = l2_sq_dist(&a, &b);
            let refv = reference_l2_sq(&a, &b) as f32;
            let tol = 1e-4 * (dim as f32).max(1.0);
            assert!(
                (got - refv).abs() <= tol,
                "dim {}: avx2 {} vs ref {} (tol {})",
                dim,
                got,
                refv,
                tol
            );
        }
    }
}
