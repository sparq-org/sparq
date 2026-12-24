//! A test whether a product of optimal ate pairings is one.
//!
//! The Miller loop runs in affine coordinates, because an inversion costs
//! about as much as a multiplication in the zkVM. Each line is scaled by
//! factors in proper subfields of Fp12, which the final exponentiation maps to
//! one, so that its constant coefficient is one.
use super::field::{Fp, Fp12, Fp2};
use super::raw::Limbs;

/// The absolute value of the curve parameter x, which is negative.
const X: u64 = 0xd201_0000_0001_0000;

/// A point of the first group other than the identity, in affine coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct G1 {
    pub(crate) x: Fp,
    pub(crate) y: Fp,
}

/// A point of the second group, on the twist y^2 = x^3 + 4 xi, other than the
/// identity, in affine coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct G2 {
    pub(crate) x: Fp2,
    pub(crate) y: Fp2,
}

/// The line y = slope (x - x0) + y0 through a point (x0, y0) of the twist,
/// stored as the slope and slope x0 - y0.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Line {
    slope: Fp2,
    constant: Fp2,
}

impl Line {
    pub(crate) const fn from_limbs(limbs: [[Limbs; 2]; 2]) -> Self {
        Self {
            slope: Fp2::from_limbs(limbs[0]),
            constant: Fp2::from_limbs(limbs[1]),
        }
    }

    #[cfg(test)]
    pub(crate) fn canonical(&self) -> [[super::field::Canonical; 2]; 2] {
        [self.slope.canonical(), self.constant.canonical()]
    }
}

// The steps of the loop over the bits of X below the leading one: a doubling,
// and an addition for each set bit.
fn steps() -> impl Iterator<Item = bool> {
    (0..63).rev().map(|i| X >> i & 1 == 1)
}

/// The lines of the Miller loop of a point of prime order, in the order the
/// loop uses them, with the point times |x| that the loop reaches.
///
/// None in the exceptional cases of affine sums, a doubling of a point of
/// order two or a sum with plus or minus the point. They need a point whose
/// order divides a number from 2 to |x| + 1, so never one of order r.
pub(crate) fn walk(q: &G2) -> Option<(Vec<Line>, G2)> {
    let mut lines = Vec::with_capacity(68);
    let mut t = *q;
    for add in steps() {
        lines.push(double(&mut t)?);
        if add {
            lines.push(sum(&mut t, q)?);
        }
    }
    Some((lines, t))
}

pub(crate) fn lines(q: &G2) -> Option<Vec<Line>> {
    walk(q).map(|(lines, _)| lines)
}

// The lines and the new point, with y' = constant - slope x', where the
// constant is slope x - y.
fn double(t: &mut G2) -> Option<Line> {
    let [mut s, mut u] = [Fp2::ZERO; 2];
    t.y.add_into(&t.y, &mut s);
    let inverse = s.invert()?;
    t.x.mul_into(&t.x, &mut s);
    s.mul_into(&Fp2::new(Fp::from_small(3), Fp::ZERO), &mut u);
    let mut slope = Fp2::ZERO;
    u.mul_into(&inverse, &mut slope);
    let mut x = Fp2::ZERO;
    slope.mul_into(&slope, &mut s);
    t.x.add_into(&t.x, &mut u);
    s.sub_into(&u, &mut x);
    Some(advance(t, slope, x))
}

fn sum(t: &mut G2, q: &G2) -> Option<Line> {
    let [mut s, mut u] = [Fp2::ZERO; 2];
    q.x.sub_into(&t.x, &mut s);
    let inverse = s.invert()?;
    q.y.sub_into(&t.y, &mut s);
    let mut slope = Fp2::ZERO;
    s.mul_into(&inverse, &mut slope);
    let mut x = Fp2::ZERO;
    slope.mul_into(&slope, &mut s);
    s.sub_into(&t.x, &mut u);
    u.sub_into(&q.x, &mut x);
    Some(advance(t, slope, x))
}

fn advance(t: &mut G2, slope: Fp2, x: Fp2) -> Line {
    let [mut s, mut constant] = [Fp2::ZERO; 2];
    slope.mul_into(&t.x, &mut s);
    s.sub_into(&t.y, &mut constant);
    slope.mul_into(&x, &mut s);
    constant.sub_into(&s, &mut t.y);
    t.x = x;
    Line { slope, constant }
}

// The factors that turn a line into 1 + (b1 v + b2 v^2) w at a point P: with
// the twist (x, y) -> (x / w^2, y / w^3), the line at P is
// yP - slope xP / w + constant / w^3. Divided by yP, with 1 / w = w^5 / xi and
// 1 / w^3 = w^3 / xi, b1 = constant s and b2 = slope t for s = 1 / (yP xi)
// and t = -xP s.
struct Evaluation {
    s: Fp2,
    t: Fp2,
}

impl Evaluation {
    fn new(p: &G1) -> Option<Self> {
        let s = Fp2::XI_INVERSE.mul_fp(&p.y.invert()?);
        let t = s.mul_fp(&p.x.neg());
        Some(Self { s, t })
    }

    fn apply(&self, f: &Fp12, line: &Line, out: &mut Fp12) {
        let [mut b1, mut b2] = [Fp2::ZERO; 2];
        line.constant.mul_into(&self.s, &mut b1);
        line.slope.mul_into(&self.t, &mut b2);
        f.mul_line_into(&b1, &b2, out);
    }
}

/// Whether the product of the pairings of each point with the point of its
/// lines is one.
pub(crate) fn product_is_one(pairs: &[(G1, &[Line])]) -> bool {
    let f = miller_loop(pairs);
    f.and_then(|f| final_exponentiation(&f))
        .is_some_and(|f| f.is_one())
}

// The pairing with the negative parameter is the conjugate of this one after
// the final exponentiation, which is one exactly if this is. The squarings are
// shared by all pairs.
pub(super) fn miller_loop(pairs: &[(G1, &[Line])]) -> Option<Fp12> {
    let evaluations: Vec<_> = pairs
        .iter()
        .map(|(p, _)| Evaluation::new(p))
        .collect::<Option<_>>()?;
    // Two buffers that trade places after each step, to avoid copies.
    let [mut a, mut b] = [Fp12::ONE, Fp12::ZERO];
    let (mut f, mut spare) = (&mut a, &mut b);
    let mut index = 0;
    for (i, add) in steps().enumerate() {
        if i > 0 {
            f.square_into(spare);
            std::mem::swap(&mut f, &mut spare);
        }
        for _ in 0..1 + usize::from(add) {
            for (evaluation, (_, lines)) in evaluations.iter().zip(pairs) {
                evaluation.apply(f, &lines[index], spare);
                std::mem::swap(&mut f, &mut spare);
            }
            index += 1;
        }
    }
    Some(*f)
}

// f^(3 (p^12 - 1) / r). Three is prime to r, so its test for one is the usual
// one. The hard part follows Hayashida, Hayasaka and Teruya, "Efficient final
// exponentiation via cyclotomic structure for pairings over families of
// elliptic curves", ePrint 2020/875:
// 3 (p^4 - p^2 + 1) / r = (x - 1)^2 (x + p) (x^2 + p^2 - 1) + 3.
pub(super) fn final_exponentiation(f: &Fp12) -> Option<Fp12> {
    // None only for zero, and a product of lines is never zero.
    let inverse = f.invert()?;
    // The easy part, (p^6 - 1) (p^2 + 1).
    let f = f.conjugate().mul(&inverse);
    let y = f.frobenius().frobenius().mul(&f);
    let a = power(&y).mul(&y.conjugate());
    let b = power(&a).mul(&a.conjugate());
    let c = power(&b).mul(&b.frobenius());
    let d = power(&power(&c))
        .mul(&c.frobenius().frobenius())
        .mul(&c.conjugate());
    let mut square = Fp12::ZERO;
    y.cyclotomic_square_into(&mut square);
    Some(d.mul(&square).mul(&y))
}

// g^x for g in the cyclotomic subgroup: compressed squarings, with a full
// value only at each bit of x.
pub(super) fn power(g: &Fp12) -> Fp12 {
    compressed_power(g)
        .unwrap_or_else(|| plain_power(g))
        .conjugate()
}

fn compressed_power(g: &Fp12) -> Option<Fp12> {
    let [mut a, mut b] = [*g, *g];
    let (mut square, mut spare) = (&mut a, &mut b);
    let mut out: Option<Fp12> = None;
    for i in 1..64 {
        square.compressed_square_into(spare);
        std::mem::swap(&mut square, &mut spare);
        if X >> i & 1 == 1 {
            let mut full = *square;
            if !full.decompress() {
                return None;
            }
            out = Some(out.map_or(full, |out| out.mul(&full)));
        }
    }
    out
}

pub(super) fn plain_power(g: &Fp12) -> Fp12 {
    let [mut a, mut b] = [*g, Fp12::ZERO];
    let (mut out, mut spare) = (&mut a, &mut b);
    for add in steps() {
        out.cyclotomic_square_into(spare);
        std::mem::swap(&mut out, &mut spare);
        if add {
            out.mul_into(g, spare);
            std::mem::swap(&mut out, &mut spare);
        }
    }
    *out
}
