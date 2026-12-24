//! A test whether a product of optimal ate pairings is one.
//!
//! The Miller loop runs in affine coordinates, because an inversion costs
//! about as much as a multiplication in the zkVM. Each line is scaled by
//! factors in proper subfields of Fp12, which the final exponentiation maps to
//! one, so that its constant coefficient is one.
use super::field::{Fp, Fp12, Fp2};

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
    fn through(slope: Fp2, point: &G2) -> Self {
        let constant = slope.mul(&point.x).sub(&point.y);
        Self { slope, constant }
    }
}

// The steps of the loop over the bits of X below the leading one: a doubling,
// and an addition for each set bit.
fn steps() -> impl Iterator<Item = bool> {
    (0..63).rev().map(|i| X >> i & 1 == 1)
}

/// The lines of the Miller loop of a point of prime order, in the order the
/// loop uses them, or None in the exceptional cases, which need a point of
/// another order.
pub(crate) fn lines(q: &G2) -> Option<Vec<Line>> {
    let mut lines = Vec::with_capacity(68);
    let mut t = *q;
    for add in steps() {
        lines.push(double(&mut t)?);
        if add {
            lines.push(sum(&mut t, q)?);
        }
    }
    Some(lines)
}

fn double(t: &mut G2) -> Option<Line> {
    let square = t.x.square();
    let numerator = square.double().add(&square);
    let slope = numerator.mul(&t.y.double().invert()?);
    let line = Line::through(slope, t);
    let x = slope.square().sub(&t.x.double());
    t.y = slope.mul(&t.x.sub(&x)).sub(&t.y);
    t.x = x;
    Some(line)
}

fn sum(t: &mut G2, q: &G2) -> Option<Line> {
    let slope = q.y.sub(&t.y).mul(&q.x.sub(&t.x).invert()?);
    let line = Line::through(slope, t);
    let x = slope.square().sub(&t.x).sub(&q.x);
    t.y = slope.mul(&t.x.sub(&x)).sub(&t.y);
    t.x = x;
    Some(line)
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

    fn apply(&self, f: &mut Fp12, line: &Line) {
        let b1 = line.constant.mul(&self.s);
        let b2 = line.slope.mul(&self.t);
        *f = f.mul_line(&b1, &b2);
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
    let mut f = Fp12::ONE;
    let mut index = 0;
    for (i, add) in steps().enumerate() {
        if i > 0 {
            f = f.square();
        }
        for _ in 0..1 + usize::from(add) {
            for (evaluation, (_, lines)) in evaluations.iter().zip(pairs) {
                evaluation.apply(&mut f, &lines[index]);
            }
            index += 1;
        }
    }
    Some(f)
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
    Some(d.mul(&y.cyclotomic_square()).mul(&y))
}

// g^x for g in the cyclotomic subgroup.
pub(super) fn power(g: &Fp12) -> Fp12 {
    let mut out = *g;
    for add in steps() {
        out = out.cyclotomic_square();
        if add {
            out = out.mul(g);
        }
    }
    out.conjugate()
}
