//! Four independent extension elements at a time. Dispatch only for a
//! full slice and leave any remainder to the same short-slice kernels.

#[rustversion::before(1.89)]
pub(super) use super::{binary_dot, binary_fold, multiply, prime_dot, prime_fold, window};

#[rustversion::since(1.89)]
pub(super) use vector::{binary_dot, binary_fold, multiply, prime_dot, prime_fold, window};

#[rustversion::since(1.89)]
mod vector {
    use multiversion::{multiversion, target::match_target};
    use std::arch::x86_64::*;

    use super::super::{self as scalar, binary_reduce, remainder, Binary, Element, Prime, P};

    #[inline]
    #[target_feature(enable = "avx512f")]
    fn load(x: [[u64; 2]; 4]) -> __m512i {
        _mm512_set_epi64(
            x[3][1] as i64,
            x[3][0] as i64,
            x[2][1] as i64,
            x[2][0] as i64,
            x[1][1] as i64,
            x[1][0] as i64,
            x[0][1] as i64,
            x[0][0] as i64,
        )
    }

    #[inline]
    #[target_feature(enable = "avx512f")]
    fn pairs(x: __m512i) -> [[u64; 2]; 4] {
        let extract = |y| {
            [
                _mm_cvtsi128_si64(y) as u64,
                _mm_cvtsi128_si64(_mm_srli_si128::<8>(y)) as u64,
            ]
        };
        [
            extract(_mm512_extracti32x4_epi32::<0>(x)),
            extract(_mm512_extracti32x4_epi32::<1>(x)),
            extract(_mm512_extracti32x4_epi32::<2>(x)),
            extract(_mm512_extracti32x4_epi32::<3>(x)),
        ]
    }

    #[multiversion(targets("x86_64+avx512f"))]
    pub(in super::super) fn prime_fold<const REVERSE: bool>(
        low: &mut [Prime],
        high: &[Prime],
        r: Prime,
    ) {
        match_target! {
            "x86_64+avx512f" => prime::<REVERSE>(low,high,r),
            _ => scalar::prime_fold::<REVERSE>(low,high,r),
        }
    }

    // Split each residue x = l + 2^31 h. Then 2^62 = 2 (mod p)
    // and the cross terms rotate by 31 positions. Multiplication by
    // c+di uses one diagonal and one swapped pair of components.
    #[inline]
    #[target_feature(enable = "avx512f")]
    fn prime_madd(a: __m512i, c: __m512i, d: __m512i, b: __m512i) -> __m512i {
        let p = _mm512_set1_epi64(P as i64);
        let mask = _mm512_set1_epi64((1 << 31) - 1);
        let ch = _mm512_srli_epi64::<31>(c);
        let dh = _mm512_srli_epi64::<31>(d);
        let cl = _mm512_and_si512(c, mask);
        let dl = _mm512_and_si512(d, mask);
        let al = _mm512_and_si512(a, mask);
        let ah = _mm512_srli_epi64::<31>(a);
        let bl = _mm512_shuffle_epi32::<0x4e>(al);
        let bh = _mm512_shuffle_epi32::<0x4e>(ah);
        let sum = |x, y| _mm512_add_epi64(x, y);
        let mul = |x, y| _mm512_mul_epu32(x, y);
        let lo = sum(mul(al, cl), mul(bl, dl));
        let hi = sum(mul(ah, ch), mul(bh, dh));
        let cross = sum(sum(mul(al, ch), mul(ah, cl)), sum(mul(bl, dh), mul(bh, dl)));
        let rotated = sum(
            _mm512_srli_epi64::<30>(cross),
            _mm512_and_si512(_mm512_slli_epi64::<31>(cross), p),
        );
        // lo + 2 hi <= 6*2^61 - 2^34 + 6, rotated < 2^61 + 2^33,
        // b < 2^61. Thus the complete sum fits in one unsigned lane.
        let z = sum(sum(lo, sum(hi, hi)), sum(rotated, b));
        let v = sum(_mm512_and_si512(z, p), _mm512_srli_epi64::<61>(z));
        _mm512_min_epu64(v, _mm512_sub_epi64(v, p))
    }

    #[target_feature(enable = "avx512f")]
    fn prime<const REVERSE: bool>(low: &mut [Prime], high: &[Prime], r: Prime) {
        let n = low.len().min(high.len());
        let (xs, x_tail) = low[..n].as_chunks_mut::<4>();
        let (ys, y_tail) = high[..n].as_chunks::<4>();
        let c = _mm512_set1_epi64(r.0 as i64);
        let d = load([[P - r.1, r.1]; 4]);
        for (x, y) in xs.iter_mut().zip(ys) {
            let (a, b) = if REVERSE { (*x, *y) } else { (*y, *x) };
            let out = pairs(prime_madd(
                load(a.map(Prime::words)),
                c,
                d,
                load(b.map(Prime::words)),
            ));
            for i in 0..4 {
                x[i] = Prime(out[i][0], out[i][1]);
            }
        }
        scalar::prime_fold::<REVERSE>(x_tail, y_tail, r);
    }

    #[multiversion(targets("x86_64+avx512f+avx512ifma", "x86_64+avx512f"))]
    pub(in super::super) fn prime_dot(x: &[Prime], y: &[Prime]) -> Prime {
        match_target! {
            "x86_64+avx512f+avx512ifma" => accumulated(x,y),
            "x86_64+avx512f" => sum_products(x,y),
            _ => scalar::prime_dot(x,y),
        }
    }

    // x = l + 2^52 h, h < 512. Accumulate the low and high
    // 52-bit pieces of each product separately. Even the sum of
    // three lanes for 512 terms is below 2^63.
    #[inline]
    #[target_feature(enable = "avx512f,avx512ifma")]
    fn accumulate(z: &mut [__m512i; 7], a: __m512i, b: __m512i, c: __m512i, d: __m512i) {
        z[0] = _mm512_madd52lo_epu64(z[0], a, c);
        z[1] = _mm512_madd52hi_epu64(z[1], a, c);
        z[2] = _mm512_madd52lo_epu64(z[2], b, c);
        z[3] = _mm512_madd52lo_epu64(z[3], a, d);
        z[4] = _mm512_madd52hi_epu64(z[4], b, c);
        z[5] = _mm512_madd52hi_epu64(z[5], a, d);
        z[6] = _mm512_madd52lo_epu64(z[6], b, d);
    }

    #[target_feature(enable = "avx512f,avx512ifma")]
    fn accumulated(x: &[Prime], y: &[Prime]) -> Prime {
        let n = x.len().min(y.len());
        if n < 128 {
            return sum_products(x, y);
        }
        let (xs, x_tail) = x[..n].as_chunks::<4>();
        let (ys, y_tail) = y[..n].as_chunks::<4>();
        let mut total = scalar::prime_dot(x_tail, y_tail);
        for (xs, ys) in xs.chunks(512).zip(ys.chunks(512)) {
            let mut diag = [_mm512_setzero_si512(); 7];
            let mut cross = diag;
            for (x, y) in xs.iter().zip(ys) {
                let a = load(x.map(Prime::words));
                let b = _mm512_srli_epi64::<52>(a);
                let c = load(y.map(Prime::words));
                let d = _mm512_srli_epi64::<52>(c);
                accumulate(&mut diag, a, b, c, d);
                accumulate(
                    &mut cross,
                    a,
                    b,
                    _mm512_shuffle_epi32::<0x4e>(c),
                    _mm512_shuffle_epi32::<0x4e>(d),
                );
            }
            let finish = |z: [__m512i; 7]| {
                let sum =
                    |i: usize| pairs(_mm512_add_epi64(z[i], _mm512_add_epi64(z[i + 1], z[i + 2])));
                let [lo, mid, hi] = [pairs(z[0]), sum(1), sum(4)];
                let value = |k| {
                    // 2^104 = 2^43 (mod p). Sum four residues in u128.
                    scalar::reduce(
                        (0..4)
                            .map(|i| {
                                u128::from(lo[i][k])
                                    + (u128::from(mid[i][k]) << 52)
                                    + (u128::from(hi[i][k]) << 43)
                            })
                            .sum(),
                    )
                };
                [value(0), value(1)]
            };
            let [ac, bd] = finish(diag);
            let [ad, bc] = finish(cross);
            total = total.add(Prime(scalar::sub(ac, bd), scalar::add(ad, bc)));
        }
        total
    }

    #[target_feature(enable = "avx512f")]
    fn sum_products(x: &[Prime], y: &[Prime]) -> Prime {
        let n = x.len().min(y.len());
        let (xs, x_tail) = x[..n].as_chunks::<4>();
        let (ys, y_tail) = y[..n].as_chunks::<4>();
        let p = _mm512_set1_epi64(P as i64);
        let mut total = _mm512_setzero_si512();
        for (x, y) in xs.iter().zip(ys) {
            let a = load(x.map(Prime::words));
            let v = load(y.map(Prime::words));
            let c = _mm512_unpacklo_epi64(v, v);
            let d = _mm512_unpackhi_epi64(v, v);
            let d = _mm512_mask_sub_epi64(d, 0x55, p, d);
            total = prime_madd(a, c, d, total);
        }
        pairs(total)
            .into_iter()
            .fold(scalar::prime_dot(x_tail, y_tail), |s, [a, b]| {
                s.add(Prime(a, b))
            })
    }

    #[inline]
    #[target_feature(enable = "avx512f")]
    fn reduce(lo: __m512i, hi: __m512i) -> __m512i {
        let xor = |a, b| _mm512_xor_si512(a, b);
        let z = xor(
            xor(hi, _mm512_srli_epi64::<63>(hi)),
            xor(_mm512_srli_epi64::<61>(hi), _mm512_srli_epi64::<60>(hi)),
        );
        let w = xor(z, _mm512_slli_epi64::<1>(z));
        xor(lo, xor(w, _mm512_slli_epi64::<3>(w)))
    }

    // The same two matrix columns as the single-pair PCLMUL fold.
    #[inline]
    #[target_feature(enable = "avx512f,vpclmulqdq")]
    fn product(z: __m512i, left: __m512i, right: __m512i) -> __m512i {
        let a = _mm512_xor_si512(
            _mm512_clmulepi64_epi128::<0x00>(z, left),
            _mm512_clmulepi64_epi128::<0x01>(z, right),
        );
        let b = _mm512_xor_si512(
            _mm512_clmulepi64_epi128::<0x10>(z, left),
            _mm512_clmulepi64_epi128::<0x11>(z, right),
        );
        reduce(_mm512_unpacklo_epi64(a, b), _mm512_unpackhi_epi64(a, b))
    }

    #[multiversion(targets("x86_64+avx512f+bmi2"))]
    pub(in super::super) fn window(
        rows: &[u64; 8],
        weights: &[Binary; 4],
        out: &mut [Binary; 128],
    ) {
        match_target! {
            "x86_64+avx512f+bmi2" => scatter(rows,weights,out),
            _ => scalar::window(rows,weights,out),
        }
    }

    // Four rows share one window. Expand each bit into a pair of
    // adjacent mask bits, one for each coordinate of a column. Apply
    // the masks a byte at a time, updating four columns together.
    #[target_feature(enable = "avx512f,bmi2")]
    fn scatter(rows: &[u64; 8], weights: &[Binary; 4], out: &mut [Binary; 128]) {
        let w: [__m512i; 4] = std::array::from_fn(|j| load([weights[j].words(); 4]));
        for (part, chunk) in out.chunks_exact_mut(32).enumerate() {
            let masks: [u64; 4] = std::array::from_fn(|j| {
                let bits = rows[2 * j + part / 2] >> (32 * (part % 2));
                _pdep_u64(bits, u64::MAX / 3) * 3
            });
            for (j, x) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let mut v = load(x.map(Binary::words));
                for i in 0..4 {
                    v = _mm512_mask_xor_epi64(v, (masks[i] >> (8 * j)) as u8, v, w[i]);
                }
                let y = pairs(v);
                for i in 0..4 {
                    x[i] = Binary(y[i][0], y[i][1]);
                }
            }
        }
    }

    #[multiversion(targets("x86_64+avx512f+vpclmulqdq"))]
    pub(in super::super) fn multiply(x: &mut [Binary], y: &[Binary]) {
        match_target! {
            "x86_64+avx512f+vpclmulqdq" => products(x,y),
            _ => scalar::multiply(x,y),
        }
    }

    #[target_feature(enable = "avx512f,vpclmulqdq")]
    fn products(x: &mut [Binary], y: &[Binary]) {
        let (xs, x_tail) = x.as_chunks_mut::<4>();
        let (ys, y_tail) = y.as_chunks::<4>();
        for (x, y) in xs.iter_mut().zip(ys) {
            let z = load(x.map(Binary::words));
            let left = load(y.map(Binary::words));
            let d = _mm512_shuffle_epi32::<0x4e>(left);
            let shifted = reduce(_mm512_slli_epi64::<63>(d), _mm512_srli_epi64::<1>(d));
            let right = _mm512_mask_blend_epi64(0xaa, shifted, _mm512_xor_si512(left, d));
            let out = pairs(product(z, left, right));
            for i in 0..4 {
                x[i] = Binary(out[i][0], out[i][1]);
            }
        }
        if !x_tail.is_empty() {
            scalar::multiply(x_tail, y_tail);
        }
    }

    #[multiversion(targets("x86_64+avx512f+vpclmulqdq"))]
    pub(in super::super) fn binary_fold<const REVERSE: bool>(
        low: &mut [Binary],
        high: &[Binary],
        r: Binary,
    ) {
        match_target! {
            "x86_64+avx512f+vpclmulqdq" => binary::<REVERSE>(low,high,r),
            _ => scalar::binary_fold::<REVERSE>(low,high,r),
        }
    }

    #[target_feature(enable = "avx512f,vpclmulqdq")]
    fn binary<const REVERSE: bool>(low: &mut [Binary], high: &[Binary], r: Binary) {
        let n = low.len().min(high.len());
        let (xs, x_tail) = low[..n].as_chunks_mut::<4>();
        let (ys, y_tail) = high[..n].as_chunks::<4>();
        let left = load([r.words(); 4]);
        let right = load([[remainder(r.1 << 63, r.1 >> 1), r.0 ^ r.1]; 4]);
        for (x, y) in xs.iter_mut().zip(ys) {
            let (a, b) = if REVERSE { (*x, *y) } else { (*y, *x) };
            let z = load(a.map(Binary::words));
            let offset = load(b.map(Binary::words));
            let out = pairs(_mm512_xor_si512(product(z, left, right), offset));
            for i in 0..4 {
                x[i] = Binary(out[i][0], out[i][1]);
            }
        }
        if !x_tail.is_empty() {
            scalar::binary_fold::<REVERSE>(x_tail, y_tail, r);
        }
    }

    #[multiversion(targets("x86_64+avx512f+vpclmulqdq"))]
    pub(in super::super) fn binary_dot(x: &[Binary], y: &[Binary]) -> Binary {
        match_target! {
            "x86_64+avx512f+vpclmulqdq" => dot(x,y),
            _ => scalar::binary_dot(x,y),
        }
    }

    #[target_feature(enable = "avx512f,vpclmulqdq")]
    fn dot(x: &[Binary], y: &[Binary]) -> Binary {
        let n = x.len().min(y.len());
        let (xs, x_tail) = x[..n].as_chunks::<4>();
        let (ys, y_tail) = y[..n].as_chunks::<4>();
        let mut ac = _mm512_setzero_si512();
        let (mut bd, mut middle) = (ac, ac);
        for (x, y) in xs.iter().zip(ys) {
            let (a, b) = (load(x.map(Binary::words)), load(y.map(Binary::words)));
            ac = _mm512_xor_si512(ac, _mm512_clmulepi64_epi128::<0x00>(a, b));
            bd = _mm512_xor_si512(bd, _mm512_clmulepi64_epi128::<0x11>(a, b));
            middle = _mm512_xor_si512(
                middle,
                _mm512_xor_si512(
                    _mm512_clmulepi64_epi128::<0x01>(a, b),
                    _mm512_clmulepi64_epi128::<0x10>(a, b),
                ),
            );
        }
        let sum = |v| {
            pairs(v)
                .into_iter()
                .fold(0u128, |z, [a, b]| z ^ u128::from(a) ^ (u128::from(b) << 64))
        };
        let h = binary_reduce(sum(bd));
        let part = Binary(
            binary_reduce(sum(ac)) ^ remainder(h << 63, h >> 1),
            binary_reduce(sum(middle)) ^ h,
        );
        if x_tail.is_empty() {
            part
        } else {
            part.add(scalar::binary_dot(x_tail, y_tail))
        }
    }
}
