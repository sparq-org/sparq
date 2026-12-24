//! The base field and its tower Fp2 = Fp[u]/(u^2 + 1), Fp6 = Fp2[v]/(v^3 - xi)
//! with xi = u + 1, and Fp12 = Fp6[w]/(w^2 - v).
//!
//! Values are congruent to the element they stand for, not reduced. Every
//! comparison, test and encoding goes through `Canonical`.
use super::raw::{self, Limbs, MODULUS};

/// A base field element as an integer below 2^384, only congruent to it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fp(pub(super) Limbs);

/// The representative below the modulus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Canonical(Limbs);

impl Canonical {
    pub(crate) fn limbs(&self) -> Limbs {
        self.0
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.0 == [0; 12]
    }

    /// Big-endian bytes.
    pub(crate) fn to_bytes(self) -> [u8; 48] {
        let mut bytes = [0; 48];
        for (chunk, word) in bytes.rchunks_exact_mut(4).zip(self.0) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        bytes
    }

    /// Whether the value exceeds that of its negation.
    pub(crate) fn is_large(&self) -> bool {
        let mut negation = [0; 12];
        raw::sub(&[0; 12], &self.0, &mut negation);
        raw::less(&raw::reduce(&negation), &self.0)
    }
}

impl Fp {
    pub(crate) const ZERO: Self = Self([0; 12]);
    pub(crate) const ONE: Self = Self::from_small(1);

    pub(crate) const fn from_limbs(limbs: Limbs) -> Self {
        Self(limbs)
    }

    pub(crate) const fn from_small(value: u32) -> Self {
        let mut limbs = [0; 12];
        limbs[0] = value;
        Self(limbs)
    }

    /// A big-endian encoding below the modulus.
    pub(crate) fn from_bytes(bytes: &[u8; 48]) -> Option<Self> {
        let mut limbs = [0; 12];
        for (word, chunk) in limbs.iter_mut().zip(bytes.rchunks_exact(4)) {
            *word = u32::from_be_bytes(chunk.try_into().expect("four bytes"));
        }
        raw::less(&limbs, &MODULUS).then_some(Self(limbs))
    }

    pub(crate) fn canonical(&self) -> Canonical {
        Canonical(raw::reduce(&self.0))
    }

    pub(crate) fn add(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::add(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn sub(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::sub(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::mul(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn neg(&self) -> Self {
        Self::ZERO.sub(self)
    }

    /// A square root, if there is one. The prime is 3 modulo 4, so it is a
    /// power, checked by squaring.
    pub(crate) fn sqrt(&self) -> Option<Self> {
        // Two buffers that trade places, to avoid copies.
        let [mut a, mut b] = [Self::ONE, Self::ZERO];
        let (mut root, mut spare) = (&mut a, &mut b);
        for i in (0..384).rev() {
            raw::mul(&root.0, &root.0, &mut spare.0);
            std::mem::swap(&mut root, &mut spare);
            if SQRT_EXPONENT[i / 32] >> (i % 32) & 1 == 1 {
                raw::mul(&root.0, &self.0, &mut spare.0);
                std::mem::swap(&mut root, &mut spare);
            }
        }
        (root.mul(root).canonical() == self.canonical()).then_some(*root)
    }

    /// None for zero, which has no proof in the zkVM.
    pub(crate) fn invert(&self) -> Option<Self> {
        if self.canonical().is_zero() {
            return None;
        }
        let mut out = Self::ZERO;
        raw::invert(&self.0, &mut out.0);
        Some(out)
    }
}

// (p + 1) / 4 and (p + 1) / 2.
#[rustfmt::skip]
const SQRT_EXPONENT: Limbs = [0xffff_eaab, 0xee7f_bfff, 0xac54_ffff, 0x07aa_ffff, 0x3dac_3d89, 0xd9cc_34a8, 0x3ce1_44af, 0xd91d_d2e1, 0x90d2_eb35, 0x92c6_e9ed, 0x8e5f_f9a6, 0x0680_447a];
#[rustfmt::skip]
const HALF: Fp = Fp([0xffff_d556, 0xdcff_7fff, 0x58a9_ffff, 0x0f55_ffff, 0x7b58_7b12, 0xb398_6950, 0x79c2_895f, 0xb23b_a5c2, 0x21a5_d66b, 0x258d_d3db, 0x1cbf_f34d, 0x0d00_88f5]);

/// c0 + c1 u.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fp2([Limbs; 2]);

// Methods named `_into` write to an output that is no input. In the zkVM a
// copy of a large value costs more than the arithmetic, so hot paths use them.
impl Fp2 {
    pub(crate) const ZERO: Self = Self([[0; 12]; 2]);
    pub(crate) const ONE: Self = Self([Fp::ONE.0, [0; 12]]);
    const XI: Self = Self([Fp::ONE.0, Fp::ONE.0]);
    /// 1 / xi = (1 - u) / 2.
    #[rustfmt::skip]
    pub(crate) const XI_INVERSE: Self = Self([
        [0xffff_d556, 0xdcff_7fff, 0x58a9_ffff, 0x0f55_ffff, 0x7b58_7b12, 0xb398_6950, 0x79c2_895f, 0xb23b_a5c2, 0x21a5_d66b, 0x258d_d3db, 0x1cbf_f34d, 0x0d00_88f5],
        [0xffff_d555, 0xdcff_7fff, 0x58a9_ffff, 0x0f55_ffff, 0x7b58_7b12, 0xb398_6950, 0x79c2_895f, 0xb23b_a5c2, 0x21a5_d66b, 0x258d_d3db, 0x1cbf_f34d, 0x0d00_88f5],
    ]);

    pub(crate) const fn new(c0: Fp, c1: Fp) -> Self {
        Self([c0.0, c1.0])
    }

    pub(crate) const fn from_limbs(limbs: [Limbs; 2]) -> Self {
        Self(limbs)
    }

    pub(crate) fn c0(&self) -> Fp {
        Fp(self.0[0])
    }

    pub(crate) fn c1(&self) -> Fp {
        Fp(self.0[1])
    }

    pub(crate) fn canonical(&self) -> [Canonical; 2] {
        [self.c0().canonical(), self.c1().canonical()]
    }

    #[cfg(test)]
    pub(crate) fn is_zero(&self) -> bool {
        self.canonical().iter().all(Canonical::is_zero)
    }

    pub(crate) fn add_into(&self, other: &Self, out: &mut Self) {
        raw::add2(&self.0, &other.0, &mut out.0);
    }

    pub(crate) fn sub_into(&self, other: &Self, out: &mut Self) {
        raw::sub2(&self.0, &other.0, &mut out.0);
    }

    pub(crate) fn mul_into(&self, other: &Self, out: &mut Self) {
        raw::mul2(&self.0, &other.0, &mut out.0);
    }

    /// The product with xi = u + 1.
    pub(crate) fn mul_xi_into(&self, out: &mut Self) {
        self.mul_into(&Self::XI, out);
    }

    /// The Frobenius map.
    pub(crate) fn conjugate_into(&self, out: &mut Self) {
        out.0[0] = self.0[0];
        raw::sub(&[0; 12], &self.0[1], &mut out.0[1]);
    }

    pub(crate) fn add(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        self.add_into(other, &mut out);
        out
    }

    pub(crate) fn sub(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        self.sub_into(other, &mut out);
        out
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        self.mul_into(other, &mut out);
        out
    }

    pub(crate) fn square(&self) -> Self {
        self.mul(self)
    }

    pub(crate) fn neg(&self) -> Self {
        Self::ZERO.sub(self)
    }

    pub(crate) fn mul_fp(&self, other: &Fp) -> Self {
        self.mul(&Self([other.0, [0; 12]]))
    }

    pub(crate) fn mul_xi(&self) -> Self {
        self.mul(&Self::XI)
    }

    pub(crate) fn conjugate(&self) -> Self {
        let mut out = Self::ZERO;
        self.conjugate_into(&mut out);
        out
    }

    /// Whether the value exceeds that of its negation, by the second
    /// coefficient and then the first.
    pub(crate) fn is_large(&self) -> bool {
        let [c0, c1] = self.canonical();
        c1.is_large() || (c1.is_zero() && c0.is_large())
    }

    /// A square root, if there is one, from square roots in Fp: with the
    /// norm n = a0^2 + a1^2, the root x0 + x1 u has x0^2 = (a0 +- sqrt(n)) / 2
    /// and x1 = a1 / (2 x0). The result is checked by squaring.
    pub(crate) fn sqrt(&self) -> Option<Self> {
        let [a0, a1] = [self.c0(), self.c1()];
        let root = if a1.canonical().is_zero() {
            match a0.sqrt() {
                Some(root) => Self::new(root, Fp::ZERO),
                None => Self::new(Fp::ZERO, a0.neg().sqrt()?),
            }
        } else {
            let norm = a0.mul(&a0).add(&a1.mul(&a1)).sqrt()?;
            let x0 = a0.add(&norm).mul(&HALF).sqrt();
            let x0 = x0.or_else(|| a0.sub(&norm).mul(&HALF).sqrt())?;
            Self::new(x0, a1.mul(&x0.add(&x0).invert()?))
        };
        (root.square().canonical() == self.canonical()).then_some(root)
    }

    pub(crate) fn invert(&self) -> Option<Self> {
        let conjugate = self.conjugate();
        let norm = self.mul(&conjugate).c0();
        Some(conjugate.mul_fp(&norm.invert()?))
    }
}

/// c0 + c1 v + c2 v^2.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fp6(pub(crate) [Fp2; 3]);

impl Fp6 {
    pub(crate) const ZERO: Self = Self([Fp2::ZERO; 3]);
    pub(crate) const ONE: Self = Self([Fp2::ONE, Fp2::ZERO, Fp2::ZERO]);

    pub(crate) fn add_into(&self, other: &Self, out: &mut Self) {
        for ((a, b), c) in self.0.iter().zip(&other.0).zip(&mut out.0) {
            a.add_into(b, c);
        }
    }

    pub(crate) fn sub_into(&self, other: &Self, out: &mut Self) {
        for ((a, b), c) in self.0.iter().zip(&other.0).zip(&mut out.0) {
            a.sub_into(b, c);
        }
    }

    // An addition costs about as much as a multiplication, so the schoolbook
    // product beats Karatsuba.
    pub(crate) fn mul_into(&self, other: &Self, out: &mut Self) {
        let [a0, a1, a2] = &self.0;
        let [b0, b1, b2] = &other.0;
        let [c0, c1, c2] = &mut out.0;
        let [mut s, mut t, mut u] = [Fp2::ZERO; 3];
        // a0 b0 + xi (a1 b2 + a2 b1)
        a1.mul_into(b2, &mut s);
        a2.mul_into(b1, &mut t);
        s.add_into(&t, &mut u);
        u.mul_xi_into(&mut s);
        a0.mul_into(b0, &mut t);
        s.add_into(&t, c0);
        // a0 b1 + a1 b0 + xi a2 b2
        a2.mul_into(b2, &mut s);
        s.mul_xi_into(&mut t);
        a0.mul_into(b1, &mut s);
        s.add_into(&t, &mut u);
        a1.mul_into(b0, &mut s);
        s.add_into(&u, c1);
        // a0 b2 + a1 b1 + a2 b0
        a0.mul_into(b2, &mut s);
        a1.mul_into(b1, &mut t);
        s.add_into(&t, &mut u);
        a2.mul_into(b0, &mut s);
        s.add_into(&u, c2);
    }

    /// The product with b1 v + b2 v^2.
    fn mul_12_into(&self, b1: &Fp2, b2: &Fp2, out: &mut Self) {
        let [a0, a1, a2] = &self.0;
        let [c0, c1, c2] = &mut out.0;
        let [mut s, mut t, mut u] = [Fp2::ZERO; 3];
        // xi (a1 b2 + a2 b1)
        a1.mul_into(b2, &mut s);
        a2.mul_into(b1, &mut t);
        s.add_into(&t, &mut u);
        u.mul_xi_into(c0);
        // a0 b1 + xi a2 b2
        a2.mul_into(b2, &mut s);
        s.mul_xi_into(&mut t);
        a0.mul_into(b1, &mut s);
        s.add_into(&t, c1);
        // a0 b2 + a1 b1
        a0.mul_into(b2, &mut s);
        a1.mul_into(b1, &mut t);
        s.add_into(&t, c2);
    }

    /// The product with v.
    fn mul_v_into(&self, out: &mut Self) {
        let [a0, a1, a2] = &self.0;
        a2.mul_xi_into(&mut out.0[0]);
        out.0[1] = *a0;
        out.0[2] = *a1;
    }

    fn neg(&self) -> Self {
        let mut out = Self::ZERO;
        Self::ZERO.sub_into(self, &mut out);
        out
    }

    fn mul(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        self.mul_into(other, &mut out);
        out
    }

    pub(crate) fn invert(&self) -> Option<Self> {
        let [a0, a1, a2] = &self.0;
        let c0 = a0.square().sub(&a1.mul(a2).mul_xi());
        let c1 = a2.square().mul_xi().sub(&a0.mul(a1));
        let c2 = a1.square().sub(&a0.mul(a2));
        let norm = a0.mul(&c0).add(&a2.mul(&c1).add(&a1.mul(&c2)).mul_xi());
        let inverse = norm.invert()?;
        Some(Self([c0.mul(&inverse), c1.mul(&inverse), c2.mul(&inverse)]))
    }
}

/// c0 + c1 w.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fp12(pub(crate) [Fp6; 2]);

impl Fp12 {
    pub(crate) const ZERO: Self = Self([Fp6::ZERO; 2]);
    pub(crate) const ONE: Self = Self([Fp6::ONE, Fp6::ZERO]);

    pub(crate) fn is_one(&self) -> bool {
        let one = Fp2::ONE.canonical();
        let zero = Fp2::ZERO.canonical();
        let coefficients = self.0.iter().flat_map(|c| &c.0);
        coefficients
            .enumerate()
            .all(|(i, c)| c.canonical() == if i == 0 { one } else { zero })
    }

    // Karatsuba saves an Fp6 product for some additions here.
    pub(crate) fn mul_into(&self, other: &Self, out: &mut Self) {
        let [a0, a1] = &self.0;
        let [b0, b1] = &other.0;
        let [c0, c1] = &mut out.0;
        let [mut low, mut high, mut s, mut t] = [Fp6::ZERO; 4];
        a0.mul_into(b0, &mut low);
        a1.mul_into(b1, &mut high);
        a0.add_into(a1, &mut s);
        b0.add_into(b1, &mut t);
        s.mul_into(&t, c1);
        c1.sub_into(&low, &mut s);
        s.sub_into(&high, c1);
        high.mul_v_into(&mut t);
        low.add_into(&t, c0);
    }

    pub(crate) fn square_into(&self, out: &mut Self) {
        let [a0, a1] = &self.0;
        let [c0, c1] = &mut out.0;
        let [mut product, mut s, mut t, mut u] = [Fp6::ZERO; 4];
        // (a0 + a1) (a0 + a1 v) - a0 a1 - a0 a1 v and 2 a0 a1.
        a0.mul_into(a1, &mut product);
        a0.add_into(a1, &mut s);
        a1.mul_v_into(&mut t);
        a0.add_into(&t, &mut u);
        s.mul_into(&u, c1);
        c1.sub_into(&product, &mut s);
        product.mul_v_into(&mut t);
        s.sub_into(&t, c0);
        product.add_into(&product, c1);
    }

    /// The product with 1 + (b1 v + b2 v^2) w, the form of every line.
    pub(crate) fn mul_line_into(&self, b1: &Fp2, b2: &Fp2, out: &mut Self) {
        let [a0, a1] = &self.0;
        let [c0, c1] = &mut out.0;
        let [mut s, mut t] = [Fp6::ZERO; 2];
        a1.mul_12_into(b1, b2, &mut s);
        s.mul_v_into(&mut t);
        a0.add_into(&t, c0);
        a0.mul_12_into(b1, b2, &mut s);
        a1.add_into(&s, c1);
    }

    /// The square in the cyclotomic subgroup, after Granger and Scott,
    /// "Faster squaring in the cyclotomic subgroup of sixth degree
    /// extensions", PKC 2010, as three squarings in Fp4.
    pub(crate) fn cyclotomic_square_into(&self, out: &mut Self) {
        self.compressed_square_into(out);
        let [z0, z1] = [&self.0[0].0[0], &self.0[1].0[1]];
        let [o0, o1] = out.coefficients_01();
        let [mut t0, mut t1] = [Fp2::ZERO; 2];
        let mut scratch = [Fp2::ZERO; 2];
        fp4_square(z0, z1, &mut t0, &mut t1, &mut scratch);
        combine(&t0, z0, false, o0, &mut scratch);
        combine(&t1, z1, true, o1, &mut scratch);
    }

    /// The four coefficients of the cyclotomic square other than those of 1
    /// and w^3, which depend only on the same four of the value. The others
    /// are left as they are, so that squarings can be repeated on these four
    /// alone, as Karabina, "Squaring in cyclotomic subgroups", Mathematics of
    /// Computation 82 (2013), does.
    pub(crate) fn compressed_square_into(&self, out: &mut Self) {
        let [[_, z4, z3], [z2, _, z5]] = [&self.0[0].0, &self.0[1].0];
        let [c0, c1] = &mut out.0;
        let [_, o4, o3] = &mut c0.0;
        let [o2, _, o5] = &mut c1.0;
        let [mut t0, mut t1, mut s] = [Fp2::ZERO; 3];
        let mut scratch = [Fp2::ZERO; 2];
        fp4_square(z2, z3, &mut t0, &mut t1, &mut scratch);
        combine(&t0, z4, false, o4, &mut scratch);
        combine(&t1, z5, true, o5, &mut scratch);
        fp4_square(z4, z5, &mut t0, &mut t1, &mut scratch);
        combine(&t0, z3, false, o3, &mut scratch);
        t1.mul_xi_into(&mut s);
        combine(&s, z2, true, o2, &mut scratch);
    }

    /// Recovers the coefficients of 1 and w^3 of an element of the cyclotomic
    /// subgroup from the other four. With c0 + c1 w = z0 + z4 v + z3 v^2 +
    /// (z2 + z1 v + z5 v^2) w, the conjugate is the inverse, so c0^2 = 1 + v
    /// c1^2, whose coefficients of v and v^2 are linear in z0 and z1:
    /// 2 z4 z0 - 2 xi z5 z1 = z2^2 - xi z3^2 and
    /// 2 z3 z0 - 2 z2 z1 = xi z5^2 - z4^2.
    /// False, with nothing changed, if their determinant is zero.
    pub(crate) fn decompress(&mut self) -> bool {
        let [[_, z4, z3], [z2, _, z5]] = [&self.0[0].0, &self.0[1].0];
        let [mut r1, mut r2, mut half, mut s, mut t] = [Fp2::ZERO; 5];
        // r1 = z2^2 - xi z3^2 and r2 = xi z5^2 - z4^2.
        z3.mul_into(z3, &mut s);
        s.mul_xi_into(&mut t);
        z2.mul_into(z2, &mut s);
        s.sub_into(&t, &mut r1);
        z5.mul_into(z5, &mut s);
        s.mul_xi_into(&mut t);
        z4.mul_into(z4, &mut s);
        t.sub_into(&s, &mut r2);
        // The determinant is -4 half, with half = z2 z4 - xi z3 z5.
        z3.mul_into(z5, &mut s);
        s.mul_xi_into(&mut t);
        z2.mul_into(z4, &mut s);
        s.sub_into(&t, &mut half);
        half.add_into(&half, &mut s);
        let Some(inverse) = s.invert() else {
            return false;
        };
        // z0 = (z2 r1 - xi z5 r2) / (2 half) and z1 = (z3 r1 - z4 r2) / (2 half).
        z5.mul_into(&r2, &mut s);
        s.mul_xi_into(&mut t);
        z2.mul_into(&r1, &mut s);
        s.sub_into(&t, &mut half);
        let mut z0 = Fp2::ZERO;
        half.mul_into(&inverse, &mut z0);
        z3.mul_into(&r1, &mut s);
        z4.mul_into(&r2, &mut t);
        s.sub_into(&t, &mut half);
        let [o0, o1] = self.coefficients_01();
        *o0 = z0;
        half.mul_into(&inverse, o1);
        true
    }

    fn coefficients_01(&mut self) -> [&mut Fp2; 2] {
        let [c0, c1] = &mut self.0;
        [&mut c0.0[0], &mut c1.0[1]]
    }

    /// The p^6 power, which inverts elements of the cyclotomic subgroup.
    pub(crate) fn conjugate(&self) -> Self {
        Self([self.0[0], self.0[1].neg()])
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        self.mul_into(other, &mut out);
        out
    }

    pub(crate) fn invert(&self) -> Option<Self> {
        let [a0, a1] = &self.0;
        let mut high = Fp6::ZERO;
        a1.mul(a1).mul_v_into(&mut high);
        let mut norm = Fp6::ZERO;
        a0.mul(a0).sub_into(&high, &mut norm);
        let inverse = norm.invert()?;
        Some(Self([a0.mul(&inverse), a1.mul(&inverse).neg()]))
    }

    /// The p-th power: the coefficient of w^i is conjugated and multiplied
    /// by w^(i (p - 1)).
    pub(crate) fn frobenius(&self) -> Self {
        let mut out = Self::ZERO;
        let mut conjugate = Fp2::ZERO;
        let pairs = self.0.iter().flat_map(|c| &c.0);
        let outputs = out.0.iter_mut().flat_map(|c| &mut c.0);
        for (i, (c, o)) in pairs.zip(outputs).enumerate() {
            let power = if i < 3 { 2 * i } else { 2 * (i - 3) + 1 };
            if power == 0 {
                c.conjugate_into(o);
            } else {
                c.conjugate_into(&mut conjugate);
                conjugate.mul_into(&frobenius_coefficient(power), o);
            }
        }
        out
    }
}

// (a + b s)^2 = a^2 + xi b^2 + 2 a b s with s^2 = xi.
// Scratch space is passed in to spare the zeroing of temporaries.
fn fp4_square(a: &Fp2, b: &Fp2, c0: &mut Fp2, c1: &mut Fp2, [s, t]: &mut [Fp2; 2]) {
    b.mul_into(b, s);
    s.mul_xi_into(t);
    a.mul_into(a, s);
    s.add_into(t, c0);
    a.mul_into(b, s);
    s.add_into(s, c1);
}

// 3 t + 2 z or 3 t - 2 z.
fn combine(t: &Fp2, z: &Fp2, plus: bool, out: &mut Fp2, [s, u]: &mut [Fp2; 2]) {
    if plus {
        t.add_into(z, s);
    } else {
        t.sub_into(z, s);
    }
    s.add_into(s, u);
    u.add_into(t, out);
}

// w^(i (p - 1)) = xi^(i (p - 1) / 6) for i from 1 to 5.
fn frobenius_coefficient(i: usize) -> Fp2 {
    Fp2(FROBENIUS[i - 1])
}

// Checked by a test.
#[rustfmt::skip]
const FROBENIUS: [[Limbs; 2]; 5] = [
    [
        [0x9223_5fb8, 0x8d07_75ed, 0x63e7_813d, 0xf67e_a53d, 0x84ba_b9c4, 0x7b24_43d7, 0x3cbd_5f4f, 0x0fd6_03fd, 0x202c_0d1f, 0xc231_beb4, 0x02bb_0667, 0x1904_d3bf],
        [0x6ddc_4af3, 0x2cf7_8a12, 0x4d6c_7ec2, 0x282d_5ac1, 0x71f6_3c5f, 0xec0c_8ec9, 0xb6c7_b36f, 0x54a1_4787, 0x231f_9fb8, 0x88e9_e902, 0x36c4_e032, 0x00fc_3e2b],
    ],
    [
        [0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000],
        [0x0000_aaac, 0x8bfd_0000, 0x4f49_fffd, 0x4094_27eb, 0x0fb8_5f9b, 0x897d_2965, 0x8975_9ad4, 0xaa0d_857d, 0x63d4_de85, 0xec02_4086, 0x397f_e699, 0x1a01_11ea],
    ],
    [
        [0xede3_cc09, 0xc810_84fb, 0x72ec_05f4, 0xee67_992f, 0x0092_41c5, 0x77f7_6e17, 0xc2d3_435e, 0x4839_5dab, 0x6bd1_7ffe, 0x6831_e36d, 0x37ff_400b, 0x06af_0e04],
        [0xede3_cc09, 0xc810_84fb, 0x72ec_05f4, 0xee67_992f, 0x0092_41c5, 0x77f7_6e17, 0xc2d3_435e, 0x4839_5dab, 0x6bd1_7ffe, 0x6831_e36d, 0x37ff_400b, 0x06af_0e04],
    ],
    [
        [0x0000_aaad, 0x8bfd_0000, 0x4f49_fffd, 0x4094_27eb, 0x0fb8_5f9b, 0x897d_2965, 0x8975_9ad4, 0xaa0d_857d, 0x63d4_de85, 0xec02_4086, 0x397f_e699, 0x1a01_11ea],
        [0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000],
    ],
    [
        [0x8007_8116, 0x9b18_fae9, 0x257f_8732, 0xc63a_3e6e, 0x8e9c_0566, 0x8bea_df4d, 0x0c0b_8fee, 0xf398_1624, 0x48b1_e045, 0xdf47_fa6b, 0x013a_5fd8, 0x05b2_cfd9],
        [0x7ff8_2995, 0x1ee6_0516, 0x8bd4_78cd, 0x5871_c190, 0x6814_f0bd, 0xdb45_f353, 0xe779_82d0, 0x70df_3560, 0xfa99_cc91, 0x6bd3_ad4a, 0x3845_86c1, 0x144e_4211],
    ],
];
