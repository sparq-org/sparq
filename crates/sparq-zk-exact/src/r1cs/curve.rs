//! Baby Jubjub scalar multiplication for signature checks and the dataset
//! commitment. Incomplete Montgomery formulas are used only where the
//! comments below exclude every exceptional case for all bit patterns.
//! Complete twisted Edwards formulas join the incomplete runs.
use super::{hints::Inverses, *};
use ark_ec::{twisted_edwards::MontCurveConfig, AdditiveGroup, AffineRepr, CurveGroup};
use ark_ed_on_bn254::{EdwardsAffine, EdwardsConfig as C};
use ark_ff::{Field, Zero};
use ark_r1cs_std::groups::curves::twisted_edwards::MontgomeryAffineVar;
use ark_relations::gr1cs::SynthesisError;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

const A: Fr = <C as MontCurveConfig>::COEFF_A;
const B: Fr = <C as MontCurveConfig>::COEFF_B;

/// A Montgomery point `B v² = u³ + A u² + u`. It never represents the
/// identity. Coordinates may be linear combinations.
#[derive(Clone)]
struct Mont {
    u: Wire,
    v: Wire,
}

fn witness(cs: &Cs, f: impl FnOnce() -> Result<Fr>) -> Result<Wire> {
    Wire::new_witness(cs.clone(), f)
}

fn div(n: Fr, d: Fr) -> Result<Fr> {
    div_by(n, d, &mut Inverses::default())
}

#[cfg(test)]
thread_local! {
    static INVERSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Use the next precomputed inverse only if it is one. The quotient is the
// same field element either way.
fn div_by(n: Fr, d: Fr, inverses: &mut Inverses) -> Result<Fr> {
    let inverse = inverses.next().filter(|i| *i * d == Fr::ONE).or_else(|| {
        #[cfg(test)]
        INVERSIONS.set(INVERSIONS.get() + 1);
        d.inverse()
    });
    Ok(n * inverse.ok_or(SynthesisError::Unsatisfiable)?)
}

fn half(p: EdwardsProjective) -> EdwardsProjective {
    p * Scalar::from(2u64).inverse().expect("odd order")
}

fn coords(p: EdwardsAffine) -> (Fr, Fr) {
    MontgomeryAffineVar::<C, Wire>::from_edwards_to_coords(&p).expect("no exceptional point")
}

// Chord rule. Callers guarantee p ≠ ±q, so the first row fixes λ.
fn add(cs: &Cs, p: &Mont, q: &Mont, inverses: &mut Inverses) -> Result<Mont> {
    let l = witness(cs, || {
        div_by(
            q.v.value()? - p.v.value()?,
            q.u.value()? - p.u.value()?,
            inverses,
        )
    })?;
    l.mul_equals(&(&q.u - &p.u), &(&q.v - &p.v))?;
    let u = witness(cs, || {
        Ok(B * l.value()?.square() - A - p.u.value()? - q.u.value()?)
    })?;
    (&l * B).mul_equals(&l, &(&p.u + &q.u + &u + A))?;
    let v = witness(cs, || {
        Ok(l.value()? * (p.u.value()? - u.value()?) - p.v.value()?)
    })?;
    l.mul_equals(&(&p.u - &u), &(&p.v + &v))?;
    Ok(Mont { u, v })
}

// Tangent rule. Callers guarantee v ≠ 0 (no point of order two).
fn double(cs: &Cs, p: &Mont, inverses: &mut Inverses) -> Result<Mont> {
    let xx = p.u.square()?;
    let l = witness(cs, || {
        let x = p.u.value()?;
        div_by(
            x.square() * Fr::from(3u64) + x * A.double() + Fr::ONE,
            p.v.value()? * B.double(),
            inverses,
        )
    })?;
    l.mul_equals(
        &(&p.v * B.double()),
        &(&xx * Fr::from(3u64) + &p.u * A.double() + Fr::ONE),
    )?;
    let u = witness(cs, || {
        Ok(B * l.value()?.square() - A - p.u.value()?.double())
    })?;
    (&l * B).mul_equals(&l, &(&p.u + &p.u + &u + A))?;
    let v = witness(cs, || {
        Ok(l.value()? * (p.u.value()? - u.value()?) - p.v.value()?)
    })?;
    l.mul_equals(&(&p.u - &u), &(&p.v + &v))?;
    Ok(Mont { u, v })
}

// 2p + q as (p + q) + p without the y coordinate of p + q
// (Eisenträger-Lauter-Montgomery). Callers guarantee p ≠ ±q and
// p + q ≠ ±p. Then each row fixes its new witness uniquely.
fn double_add(cs: &Cs, p: &Mont, q: &Mont, inverses: &mut Inverses) -> Result<Mont> {
    let l1 = witness(cs, || {
        div_by(
            q.v.value()? - p.v.value()?,
            q.u.value()? - p.u.value()?,
            inverses,
        )
    })?;
    l1.mul_equals(&(&q.u - &p.u), &(&q.v - &p.v))?;
    let u3 = witness(cs, || {
        Ok(B * l1.value()?.square() - A - p.u.value()? - q.u.value()?)
    })?;
    (&l1 * B).mul_equals(&l1, &(&p.u + &q.u + &u3 + A))?;
    // The chord through p + q and p has slope 2 v_p / (u_p - u_3) - λ1.
    let l2 = witness(cs, || {
        let slope = div_by(p.v.value()?.double(), p.u.value()? - u3.value()?, inverses)?;
        Ok(slope - l1.value()?)
    })?;
    (&l1 + &l2).mul_equals(&(&p.u - &u3), &(&p.v + &p.v))?;
    let u = witness(cs, || {
        Ok(B * l2.value()?.square() - A - p.u.value()? - u3.value()?)
    })?;
    (&l2 * B).mul_equals(&l2, &(&p.u + &u3 + &u + A))?;
    let v = witness(cs, || {
        Ok(l2.value()? * (p.u.value()? - u.value()?) - p.v.value()?)
    })?;
    l2.mul_equals(&(&p.u - &u), &(&p.v + &v))?;
    Ok(Mont { u, v })
}

// u = (1 + y) / (1 - y), v = u / x. The first row is unsatisfiable at
// y = 1 (the identity). The second fixes v unless x = 0, which in the
// prime-order subgroup again means the identity.
fn to_mont(cs: &Cs, p: &Point) -> Result<Mont> {
    let u = witness(cs, || {
        let y = p.y.value()?;
        div(Fr::ONE + y, Fr::ONE - y)
    })?;
    u.mul_equals(&(Wire::Constant(Fr::ONE) - &p.y), &(&p.y + Fr::ONE))?;
    let v = witness(cs, || div(u.value()?, p.x.value()?))?;
    v.mul_equals(&p.x, &u)?;
    Ok(Mont { u, v })
}

// x = u / v, y = (u - 1) / (u + 1). Prime-order nonidentity points have
// v ≠ 0, and u = -1 makes the second row unsatisfiable.
fn into_edwards(cs: &Cs, m: &Mont) -> Result<Point> {
    let x = witness(cs, || div(m.u.value()?, m.v.value()?))?;
    x.mul_equals(&m.v, &m.u)?;
    let y = witness(cs, || {
        let u = m.u.value()?;
        div(u - Fr::ONE, u + Fr::ONE)
    })?;
    y.mul_equals(&(&m.u + Fr::ONE), &(&m.u - Fr::ONE))?;
    Ok(Point::new(x, y))
}

/// Public radix-four table: window i holds (2j + 1) 2^{2i} base / 2 for
/// j in 0..4, and `corr` cancels the sum of the odd offsets.
struct Table {
    xy: Vec<[(Fr, Fr); 4]>,
    // The same points for the prover's native sums.
    points: Vec<EdwardsAffine>,
    corr: EdwardsAffine,
}

fn table(base: EdwardsProjective, windows: usize) -> Table {
    let mut step = half(base);
    let mut offset = EdwardsProjective::zero();
    let mut points = Vec::with_capacity(4 * windows);
    for _ in 0..windows {
        let two = step.double();
        let mut p = step;
        for _ in 0..4 {
            points.push(p);
            p += two;
        }
        offset += step;
        step = two.double();
    }
    let points = EdwardsProjective::normalize_batch(&points);
    let xy = points
        .chunks_exact(4)
        .map(|w| std::array::from_fn(|j| coords(w[j])))
        .collect();
    Table {
        xy,
        points,
        corr: (-offset).into_affine(),
    }
}

type Key = (Fr, Fr, usize);
static TABLES: LazyLock<Mutex<HashMap<Key, Arc<Table>>>> = LazyLock::new(Default::default);

fn cached(base: EdwardsProjective, windows: usize) -> Arc<Table> {
    let b = base.into_affine();
    let key = (b.x, b.y, windows);
    let tables = || TABLES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = tables().get(&key) {
        return t.clone();
    }
    // Normalizing the points waits for the thread pool, whose threads may
    // want this lock. Never hold it here. The first finished table stays.
    let built = Arc::new(table(base, windows));
    tables().entry(key).or_insert(built).clone()
}

/// [k]base for a public prime-order base and little-endian bits of any
/// integer k (no range check: callers decide whether k must be canonical).
///
/// Each two-bit window selects one of four public Montgomery points with
/// one product row. Within a segment of at most 60 windows, measured in
/// units of the segment's first step, the running sum is odd and below
/// 7·4^60/3, and every new summand is (2j+1)4^t with t ≥ 1, hence even and
/// below 2^123. Sums and differences of these integers are nonzero and
/// below the subgroup order ℓ > 2^250, so the running sum is never ± the
/// summand and never the identity: the chord rule is never exceptional.
/// Segments are joined with complete Edwards additions.
pub fn fixed(base: EdwardsProjective, bits: &[Bit]) -> Result<Point> {
    let cs = bits.cs();
    if cs.is_none() {
        let mut k = Scalar::ZERO;
        for b in bits.iter().rev() {
            k = k.double() + Scalar::from(b.value()?);
        }
        return Ok(Point::constant(base * k));
    }
    let t = cached(base, bits.len().div_ceil(2));
    let mut out = Point::constant(t.corr.into_group());
    let segments = bits.chunks(120).zip(t.xy.chunks(60));
    for ((segment, windows), points) in segments.zip(t.points.chunks(240)) {
        let inverses = &mut if hints::enabled(&cs) {
            hints::chain(segment, windows, points)?
        } else {
            Inverses::default()
        };
        let mut acc: Option<Mont> = None;
        for (b, xy) in segment.chunks(2).zip(windows) {
            let lo = &b[0];
            let hi = b.get(1).unwrap_or(&Bit::FALSE);
            let both = Wire::from(lo & hi);
            let select = |c: [Fr; 4]| {
                Wire::Constant(c[0])
                    + Wire::from(lo.clone()) * (c[1] - c[0])
                    + Wire::from(hi.clone()) * (c[2] - c[0])
                    + &both * (c[3] - c[2] - c[1] + c[0])
            };
            let q = Mont {
                u: select(xy.map(|z| z.0)),
                v: select(xy.map(|z| z.1)),
            };
            acc = Some(match acc {
                Some(p) => add(&cs, &p, &q, inverses)?,
                None => q,
            });
        }
        if let Some(acc) = acc {
            out += into_edwards(&cs, &acc)?;
        }
    }
    Ok(out)
}

/// Bits handled by complete Edwards steps at the end of [`variable`].
const TAIL: usize = 6;

/// [h]K for 254 little-endian bits of h and the point K given by `key`.
/// `point` is K's native value. The result is correct for every bit
/// pattern; callers that need the canonical h enforce it on the bits.
///
/// The prover supplies Q with 2Q = K. `Point::new_witness` enforces that Q
/// lies on the curve and in the prime-order subgroup (as 8 times an on-curve
/// point), so K is a prime-order point and Q is unique. `to_mont` rejects
/// Q = O, hence K ≠ O. The ladder computes [c]Q with c = 2V + 1 for the
/// integer V of the bits read so far, starting at c = 1, and returns
/// [2h + 1]Q − Q = [h]K.
///
/// Each Montgomery window maps c to 4c + d with the odd digit
/// d = 2(2·hi + lo) − 3 ∈ {±1, ±3}: double [c]Q, then add [d]Q to [2c]Q
/// with `double_add`. Before window k (1-based), 1 ≤ c < 2^{2k−1}.
/// Doubling needs c ≢ 0 (c odd and below ℓ). `double_add` needs 2c ≢ ±d
/// (even versus odd, both small) and 2c + d ≢ ±2c, i.e. d ≢ 0 and
/// 4c + d ≢ 0 (odd, magnitude below 2^{2k+1} + 3). With 124 windows every
/// such magnitude stays below 2^{249} + 3 < ℓ, so no congruence can hold.
/// The last bits use complete Edwards formulas, where c may exceed ℓ.
pub fn variable(key: &Point, point: EdwardsAffine, bits: &[Bit]) -> Result<Point> {
    assert_eq!(bits.len(), 254);
    let cs = key.cs().or(bits.cs());
    // Only an assignment computes this.
    let native = std::cell::LazyCell::new(|| half(point.into_group()));
    let q = Point::new_witness(cs.clone(), || Ok(*native))?;
    // Never feed `key` itself to ark-r1cs-std point arithmetic: its value
    // accessor panics on off-curve coordinates instead of failing.
    let two = q.double()?;
    two.enforce_equal(key)?;
    let m1 = to_mont(&cs, &q)?;
    let m3 = to_mont(&cs, &(two + &q))?;
    let mut acc = m1.clone();
    let inverses = &mut if hints::enabled(&cs) {
        let multiples = [m1.u.value()?, m3.u.value()?];
        hints::ladder(*native, multiples, &bits[TAIL..])?
    } else {
        Inverses::default()
    };
    for w in bits[TAIL..].chunks_exact(2).rev() {
        let (lo, hi) = (Wire::from(w[0].clone()), Wire::from(w[1].clone()));
        // |d| = 3 exactly when the bits agree; the sign is the high bit.
        let differ = &lo + &hi - Wire::from(&w[0] & &w[1]) * Fr::from(2u64);
        let d = Mont {
            u: &m3.u + (&m1.u - &m3.u) * &differ,
            v: (&m3.v - &m1.v) * &lo + (&m1.v + &m3.v) * &hi - &m3.v,
        };
        let two = double(&cs, &acc, inverses)?;
        acc = double_add(&cs, &two, &d, inverses)?;
    }
    let mut p = into_edwards(&cs, &acc)?;
    for bit in bits[..TAIL].iter().rev() {
        let x = bit.select(&q.x, &(constant(0) - &q.x))?;
        p = p.double()? + Point::new(x, q.y.clone());
    }
    Ok(p - q)
}

/// Bits of an integer representative of a scalar. A group action by a
/// prime-order point depends only on the residue, so no range check.
pub fn representative(cs: Cs, s: Scalar) -> Result<Vec<Bit>> {
    let k = s.into_bigint();
    (0..Scalar::MODULUS_BIT_SIZE as usize)
        .map(|j| Bit::new_witness(cs.clone(), || Ok(k.get_bit(j))))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;
