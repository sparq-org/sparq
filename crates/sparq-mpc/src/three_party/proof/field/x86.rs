//! Carry-less multiplication for the binary field. The runtime
//! dispatcher enters these functions only with PCLMULQDQ enabled.
//! On a static target safe_arch supplies the same safe intrinsic.

use super::{binary_reduce, remainder, Binary};
use safe_arch::{
    m128i, shl_imm_u64_m128i as shl, shr_imm_u64_m128i as shr, unpack_high_i64_m128i,
    unpack_low_i64_m128i,
};

#[inline]
#[cfg_attr(
    not(target_feature = "pclmulqdq"),
    target_feature(enable = "pclmulqdq")
)]
fn clmul<const HALF: i32>(x: m128i, y: m128i) -> m128i {
    #[cfg(target_feature = "pclmulqdq")]
    {
        safe_arch::mul_i64_carryless_m128i::<HALF>(x, y)
    }
    #[cfg(not(target_feature = "pclmulqdq"))]
    m128i(std::arch::x86_64::_mm_clmulepi64_si128::<HALF>(x.0, y.0))
}

#[inline]
fn pair(Binary(a, b): Binary) -> m128i {
    [a, b].into()
}

#[inline]
#[cfg_attr(
    not(target_feature = "pclmulqdq"),
    target_feature(enable = "pclmulqdq")
)]
pub(super) fn product(x: u64, y: u64) -> u128 {
    clmul::<0>([x, 0].into(), [y, 0].into()).into()
}

// Sum the four ordinary products in registers before either reduction.
// U² = U + X^63, so bd contributes to both components.
#[cfg_attr(
    not(target_feature = "pclmulqdq"),
    target_feature(enable = "pclmulqdq")
)]
pub(super) fn dot(x: &[Binary], y: &[Binary]) -> Binary {
    let mut ac = m128i::default();
    let (mut bd, mut middle) = (ac, ac);
    for (&x, &y) in x.iter().zip(y) {
        let (a, b) = (pair(x), pair(y));
        ac ^= clmul::<0x00>(a, b);
        bd ^= clmul::<0x11>(a, b);
        middle ^= clmul::<0x01>(a, b) ^ clmul::<0x10>(a, b);
    }
    let h = binary_reduce(bd.into());
    Binary(
        binary_reduce(ac.into()) ^ remainder(h << 63, h >> 1),
        binary_reduce(middle.into()) ^ h,
    )
}

// Apply the two steps in remainder() to both coordinates together.
#[inline]
fn reduce(lo: m128i, hi: m128i) -> m128i {
    let x = hi ^ shr::<63>(hi) ^ shr::<61>(hi) ^ shr::<60>(hi);
    let y = x ^ shl::<1>(x);
    lo ^ y ^ shl::<3>(y)
}

#[cfg_attr(
    not(target_feature = "pclmulqdq"),
    target_feature(enable = "pclmulqdq")
)]
pub(super) fn fold<const REVERSE: bool>(low: &mut [Binary], high: &[Binary], r: Binary) {
    // Multiplication by a constant is a 2x2 matrix over the subfield.
    // Its columns are r and U*r. The two coordinates can be reduced
    // independently in the two lanes of one register.
    let left = pair(r);
    let right = pair(Binary(remainder(r.1 << 63, r.1 >> 1), r.0 ^ r.1));
    for (x, &y) in low.iter_mut().zip(high) {
        let (z, offset) = if REVERSE {
            (pair(*x), pair(y))
        } else {
            (pair(y), pair(*x))
        };
        let a = clmul::<0x00>(z, left) ^ clmul::<0x01>(z, right);
        let b = clmul::<0x10>(z, left) ^ clmul::<0x11>(z, right);
        let v = reduce(unpack_low_i64_m128i(a, b), unpack_high_i64_m128i(a, b));
        let [lo, hi] = (v ^ offset).into();
        *x = Binary(lo, hi);
    }
}
