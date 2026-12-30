//! Decoding of compressed points, with the checks of `bls12_381`.
use super::field::{Fp, Fp2};
use super::pairing::{self, Line, G2};

// The coefficient 4 (u + 1) of the twist.
const B2: Fp2 = {
    let four = Fp::from_small(4);
    Fp2::new(four, four)
};

// psi(x, y) = (conj(x) / xi^((p - 1) / 3), conj(y) / xi^((p - 1) / 2)).
#[rustfmt::skip]
const PSI: [Fp2; 2] = [
    Fp2::from_limbs([
        [0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000],
        [0x0000_aaad, 0x8bfd_0000, 0x4f49_fffd, 0x4094_27eb, 0x0fb8_5f9b, 0x897d_2965, 0x8975_9ad4, 0xaa0d_857d, 0x63d4_de85, 0xec02_4086, 0x397f_e699, 0x1a01_11ea],
    ]),
    Fp2::from_limbs([
        [0x121b_dea2, 0xf1ee_7b04, 0x3e67_fa0a, 0x3044_66cf, 0xf61e_b45e, 0xef39_6489, 0x30b1_cf60, 0x1c3d_edd9, 0xd77a_2cd9, 0xe2e9_c448, 0x0180_a68e, 0x1352_03e6],
        [0xede3_cc09, 0xc810_84fb, 0x72ec_05f4, 0xee67_992f, 0x0092_41c5, 0x77f7_6e17, 0xc2d3_435e, 0x4839_5dab, 0x6bd1_7ffe, 0x6831_e36d, 0x37ff_400b, 0x06af_0e04],
    ]),
];

/// A compressed point of the second group other than the identity: x with
/// the flags of compression and of the larger y, and a subgroup check. The
/// lines of its Miller loop come out of the check.
pub(crate) fn g2(bytes: &[u8; 96]) -> Option<Vec<Line>> {
    let flags = bytes[0] >> 5;
    if flags & 0b110 != 0b100 {
        return None;
    }
    let mut c1: [u8; 48] = bytes[..48].try_into().expect("48 bytes");
    c1[0] &= 0x1f;
    let c0: [u8; 48] = bytes[48..].try_into().expect("48 bytes");
    let x = Fp2::new(Fp::from_bytes(&c0)?, Fp::from_bytes(&c1)?);
    let mut y = x.square().mul(&x).add(&B2).sqrt()?;
    if y.is_large() != (flags & 1 == 1) {
        y = y.neg();
    }
    lines_in_group(&G2 { x, y })
}

/// The lines of a point with psi(Q) = [x] Q, a test for the group of prime
/// order r of Scott, "A note on group membership tests for G1, G2 and GT on
/// BLS pairing-friendly curves", ePrint 2021/1130, with the condition that El
/// Housni, Guillevic and Piellard add in "Co-factor clearing and subgroup
/// membership testing on pairing-friendly curves", ePrint 2022/352.
///
/// Every point of the twist satisfies psi^2 - [x + 1] psi + [p] = 0, as x + 1
/// is the trace of Frobenius. A point that passes thus has (p - x) Q = 0, and
/// p - x = r (x - 1)^2 / 3. The twist has r h points, r does not divide h, and
/// (x - 1)^2 / 3 is prime to h, so the order of Q divides r.
fn lines_in_group(q: &G2) -> Option<Vec<Line>> {
    // The walk fails only for points outside the group.
    let (lines, t) = pairing::walk(q)?;
    // x is negative, so [x] Q = (t.x, -t.y).
    let x = q.x.conjugate().mul(&PSI[0]);
    let y = q.y.conjugate().mul(&PSI[1]);
    let in_group = x.canonical() == t.x.canonical() && y.canonical() == t.y.neg().canonical();
    in_group.then_some(lines)
}
