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
    pub(crate) const ONE: Self = Self([1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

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

/// c0 + c1 u.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fp2([Limbs; 2]);

impl Fp2 {
    pub(crate) const ZERO: Self = Self([[0; 12]; 2]);
    pub(crate) const ONE: Self = Self([Fp::ONE.0, [0; 12]]);
    /// 1 / xi = (1 - u) / 2.
    #[rustfmt::skip]
    pub(crate) const XI_INVERSE: Self = Self([
        [0xffff_d556, 0xdcff_7fff, 0x58a9_ffff, 0x0f55_ffff, 0x7b58_7b12, 0xb398_6950, 0x79c2_895f, 0xb23b_a5c2, 0x21a5_d66b, 0x258d_d3db, 0x1cbf_f34d, 0x0d00_88f5],
        [0xffff_d555, 0xdcff_7fff, 0x58a9_ffff, 0x0f55_ffff, 0x7b58_7b12, 0xb398_6950, 0x79c2_895f, 0xb23b_a5c2, 0x21a5_d66b, 0x258d_d3db, 0x1cbf_f34d, 0x0d00_88f5],
    ]);

    pub(crate) fn new(c0: Fp, c1: Fp) -> Self {
        Self([c0.0, c1.0])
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

    pub(crate) fn is_zero(&self) -> bool {
        self.canonical().iter().all(Canonical::is_zero)
    }

    pub(crate) fn add(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::add2(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn sub(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::sub2(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        let mut out = Self::ZERO;
        raw::mul2(&self.0, &other.0, &mut out.0);
        out
    }

    pub(crate) fn square(&self) -> Self {
        self.mul(self)
    }

    pub(crate) fn double(&self) -> Self {
        self.add(self)
    }

    pub(crate) fn neg(&self) -> Self {
        Self::ZERO.sub(self)
    }

    pub(crate) fn mul_fp(&self, other: &Fp) -> Self {
        self.mul(&Self([other.0, [0; 12]]))
    }

    /// The product with xi = u + 1.
    pub(crate) fn mul_xi(&self) -> Self {
        Self::new(self.c0().sub(&self.c1()), self.c0().add(&self.c1()))
    }

    /// The Frobenius map.
    pub(crate) fn conjugate(&self) -> Self {
        Self::new(self.c0(), self.c1().neg())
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

    pub(crate) fn add(&self, other: &Self) -> Self {
        let [a, b] = [&self.0, &other.0];
        Self([a[0].add(&b[0]), a[1].add(&b[1]), a[2].add(&b[2])])
    }

    pub(crate) fn sub(&self, other: &Self) -> Self {
        let [a, b] = [&self.0, &other.0];
        Self([a[0].sub(&b[0]), a[1].sub(&b[1]), a[2].sub(&b[2])])
    }

    pub(crate) fn neg(&self) -> Self {
        Self::ZERO.sub(self)
    }

    // An addition costs about as much as a multiplication, so the schoolbook
    // product beats Karatsuba.
    pub(crate) fn mul(&self, other: &Self) -> Self {
        let [a0, a1, a2] = &self.0;
        let [b0, b1, b2] = &other.0;
        let (a1x, a2x) = (a1.mul_xi(), a2.mul_xi());
        Self([
            a0.mul(b0).add(&a1x.mul(b2)).add(&a2x.mul(b1)),
            a0.mul(b1).add(&a1.mul(b0)).add(&a2x.mul(b2)),
            a0.mul(b2).add(&a1.mul(b1)).add(&a2.mul(b0)),
        ])
    }

    /// The product with b1 v + b2 v^2.
    pub(crate) fn mul_12(&self, b1: &Fp2, b2: &Fp2) -> Self {
        let [a0, a1, a2] = &self.0;
        let (a1x, a2x) = (a1.mul_xi(), a2.mul_xi());
        Self([
            a1x.mul(b2).add(&a2x.mul(b1)),
            a0.mul(b1).add(&a2x.mul(b2)),
            a0.mul(b2).add(&a1.mul(b1)),
        ])
    }

    /// The product with v.
    pub(crate) fn mul_v(&self) -> Self {
        let [a0, a1, a2] = &self.0;
        Self([a2.mul_xi(), *a0, *a1])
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
    pub(crate) const ONE: Self = Self([Fp6::ONE, Fp6::ZERO]);

    pub(crate) fn is_one(&self) -> bool {
        let one = Fp2::ONE.canonical();
        let zero = Fp2::ZERO.canonical();
        let coefficients = self.0.iter().flat_map(|c| &c.0);
        coefficients
            .enumerate()
            .all(|(i, c)| c.canonical() == if i == 0 { one } else { zero })
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        let [a0, a1] = &self.0;
        let [b0, b1] = &other.0;
        let low = a0.mul(b0);
        let high = a1.mul(b1);
        let cross = a0.add(a1).mul(&b0.add(b1)).sub(&low).sub(&high);
        Self([low.add(&high.mul_v()), cross])
    }

    pub(crate) fn square(&self) -> Self {
        let [a0, a1] = &self.0;
        let product = a0.mul(a1);
        let sum = a0.add(a1).mul(&a0.add(&a1.mul_v()));
        let c0 = sum.sub(&product).sub(&product.mul_v());
        Self([c0, product.add(&product)])
    }

    /// The product with 1 + (b1 v + b2 v^2) w, the form of every line.
    pub(crate) fn mul_line(&self, b1: &Fp2, b2: &Fp2) -> Self {
        let [a0, a1] = &self.0;
        Self([
            a0.add(&a1.mul_12(b1, b2).mul_v()),
            a1.add(&a0.mul_12(b1, b2)),
        ])
    }

    /// The p^6 power, which inverts elements of the cyclotomic subgroup.
    pub(crate) fn conjugate(&self) -> Self {
        Self([self.0[0], self.0[1].neg()])
    }

    pub(crate) fn invert(&self) -> Option<Self> {
        let [a0, a1] = &self.0;
        let norm = a0.mul(a0).sub(&a1.mul(a1).mul_v());
        let inverse = norm.invert()?;
        Some(Self([a0.mul(&inverse), a1.mul(&inverse).neg()]))
    }

    /// The p-th power: the coefficient of w^i is conjugated and multiplied
    /// by w^(i (p - 1)).
    pub(crate) fn frobenius(&self) -> Self {
        let mut out = *self;
        for (i, c) in out.0.iter_mut().flat_map(|c| c.0.iter_mut()).enumerate() {
            let power = if i < 3 { 2 * i } else { 2 * (i - 3) + 1 };
            *c = c.conjugate();
            if power > 0 {
                *c = c.mul(&frobenius_coefficient(power));
            }
        }
        out
    }

    /// The square in the cyclotomic subgroup, after Granger and Scott,
    /// "Faster squaring in the cyclotomic subgroup of sixth degree
    /// extensions", PKC 2010, as three squarings in Fp4.
    pub(crate) fn cyclotomic_square(&self) -> Self {
        let [[z0, z4, z3], [z2, z1, z5]] = [self.0[0].0, self.0[1].0];
        let (t0, t1) = fp4_square(&z0, &z1);
        let (t2, t3) = fp4_square(&z2, &z3);
        let (t4, t5) = fp4_square(&z4, &z5);
        // 3 t - 2 z or 3 t + 2 z.
        let minus = |t: &Fp2, z: &Fp2| t.sub(z).double().add(t);
        let plus = |t: &Fp2, z: &Fp2| t.add(z).double().add(t);
        let t5x = t5.mul_xi();
        Self([
            Fp6([minus(&t0, &z0), minus(&t2, &z4), minus(&t4, &z3)]),
            Fp6([plus(&t5x, &z2), plus(&t1, &z1), plus(&t3, &z5)]),
        ])
    }
}

// (a + b s)^2 with s^2 = xi.
fn fp4_square(a: &Fp2, b: &Fp2) -> (Fp2, Fp2) {
    let product = a.mul(b);
    (a.square().add(&b.square().mul_xi()), product.double())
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
