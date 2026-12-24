//! One aggregated Bulletproofs range proof for all ranges of a compact
//! presentation, as Bünz et al. describe it (IEEE S&P 2018).
//!
//! Each range has one Pedersen commitment V = G x + H gamma to the ordinal x
//! of its hidden message. A Schnorr proof under the final challenge c shows
//! that V opens to the signed message, through the shared BBS response. The
//! two sides V - G lo and G hi - V commit to x - lo and hi - x, and the
//! aggregate shows that both lie in [0, 2^65). Their sum is below 2^66, far
//! below the group order, so x - lo + hi - x = hi - lo holds over the
//! integers and lo <= x <= hi. Every valid range has hi - lo < 2^65, so one
//! width serves all of them, and the size of the proof depends only on the
//! number of ranges.
//!
//! All challenges come from one transcript, which begins with the statement
//! and every commitment of the presentation and grows with each message.
//! The BBS and linking responses use the last challenge, which therefore
//! binds every message of the range proof.
use crate::bbs::random;
use crate::curve::{self, text, Point, Scalar, Term};
use crate::range::{Bounds, Kind, G, H};
use crate::{Error, RangeKey, Result};
use ff::{Field, PrimeField};
use group::Group;
use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, RwLock};
use subtle::{Choice, ConditionallySelectable};

/// Bits of each side of a range.
const WIDTH: usize = 65;
/// Ranges in one proof, so that the bit vector has at most 2^15 positions.
pub(crate) const MAX_RANGES: usize = (1 << 15) / (2 * WIDTH);

const GENERATORS: &[u8] =
    b"SPARQ_ZKRDF_MATCHES_COMPACT_V1_BULLETPROOFS_BLS12381G1_XMD:SHA-256_SSWU_RO_";
const CHALLENGE: &[u8] = b"SPARQ_ZKRDF_MATCHES_COMPACT_V1_";

/// The commitment to the value of one range and its link to the signature.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Opening {
    #[serde(with = "text")]
    commitment: Point,
    #[serde(with = "text")]
    response: Scalar,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Round {
    #[serde(with = "text")]
    l: Point,
    #[serde(with = "text")]
    r: Point,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Aggregate {
    pub(crate) ranges: Vec<(RangeKey, Opening)>,
    #[serde(with = "text")]
    a: Point,
    #[serde(with = "text")]
    s: Point,
    #[serde(with = "text")]
    t1: Point,
    #[serde(with = "text")]
    t2: Point,
    #[serde(with = "text")]
    tau: Scalar,
    #[serde(with = "text")]
    mu: Scalar,
    #[serde(with = "text")]
    t: Scalar,
    rounds: Vec<Round>,
    #[serde(with = "text::list")]
    ends: [Scalar; 2],
}

/// The private value of one range and the BBS nonce of its message.
pub(crate) struct Secret {
    pub(crate) kind: Kind,
    pub(crate) x: i64,
    pub(crate) mask: Scalar,
}

// Positions of the bit vector, a power of two.
fn positions(ranges: usize) -> usize {
    (2 * WIDTH * ranges).next_power_of_two()
}

fn rounds(ranges: usize) -> usize {
    positions(ranges).trailing_zeros() as usize
}

// The vector generators, hashed to the curve once and kept for the process.
fn generators(n: usize) -> Vec<[Point; 2]> {
    static KNOWN: LazyLock<RwLock<Vec<[Point; 2]>>> = LazyLock::new(Default::default);
    let known = KNOWN.read().unwrap_or_else(|e| e.into_inner()).len();
    if known < n {
        let point = |label: &[u8], i: usize| {
            curve::hash_to_curve(&[label, &(i as u32).to_be_bytes()].concat(), GENERATORS)
        };
        let more: Vec<_> = (known..n)
            .map(|i| [point(b"G", i), point(b"H", i)])
            .collect();
        let mut all = KNOWN.write().unwrap_or_else(|e| e.into_inner());
        // Another thread may have added some in the meantime.
        let have = all.len();
        if have < n {
            all.extend_from_slice(&more[have - known..]);
        }
    }
    KNOWN.read().unwrap_or_else(|e| e.into_inner())[..n].to_vec()
}

static U: LazyLock<Point> = LazyLock::new(|| curve::hash_to_curve(b"U", GENERATORS));

fn challenge(transcript: &[u8], label: &[u8]) -> Result<Scalar> {
    let c = curve::hash_to_scalar(transcript, &[CHALLENGE, label].concat());
    // Both ends refuse a zero challenge, which needs no inverse to be safe.
    (c != curve::ZERO).then_some(c).ok_or(Error::InvalidProof)
}

fn scalar(transcript: &mut Vec<u8>, value: &Scalar) {
    transcript.extend(curve::scalar_bytes(value));
}

fn family(kind: Kind) -> u8 {
    match kind.family() {
        Kind::Integer | Kind::LegacyInteger => 1,
        Kind::Date => 2,
        _ => 3,
    }
}

// The label of the vector generators, the Pedersen bases and the base of
// the inner product, the number of ranges, the width and the positions,
// then each statement with the commitment to its value and the nonce of
// its link. Nothing that fixes the statement is left out of a challenge.
fn statements(transcript: &mut Vec<u8>, ranges: &[(Bounds, Point, Point)]) {
    let k = ranges.len();
    let p = if k == 0 { 0 } else { positions(k) };
    transcript.extend((GENERATORS.len() as u64).to_be_bytes());
    transcript.extend(GENERATORS);
    curve::append(&[G.point, H.point, *U], transcript);
    for n in [k, WIDTH, p] {
        transcript.extend((n as u64).to_be_bytes());
    }
    for (bounds, v, r) in ranges {
        transcript.push(family(bounds.kind));
        for end in bounds.endpoints() {
            scalar(transcript, &Scalar::from_u128(end));
        }
        curve::append(&[*v, *r], transcript);
    }
}

fn powers(x: Scalar, n: usize) -> Vec<Scalar> {
    std::iter::successors(Some(curve::ONE), |p| Some(*p * x))
        .take(n)
        .collect()
}

fn inner(a: &[Scalar], b: &[Scalar]) -> Scalar {
    a.iter().zip(b).map(|(a, b)| *a * b).sum()
}

// The weight of each position: z^(2+v) 2^t for bit t of side v, and zero for
// the padding. The padding positions are bits that enter no value.
fn weights(z: Scalar, ranges: usize, p: usize) -> Vec<Scalar> {
    let mut weights = Vec::with_capacity(p);
    let mut side = z.square();
    for _ in 0..2 * ranges {
        let mut weight = side;
        for _ in 0..WIDTH {
            weights.push(weight);
            weight = weight.double();
        }
        side *= z;
    }
    weights.resize(p, curve::ZERO);
    weights
}

// The constant part of t(X), with the public endpoints moved in from the
// side commitments.
fn delta(y: Scalar, z: Scalar, ranges: &[Bounds], p: usize) -> Scalar {
    let sum_y: Scalar = powers(y, p).into_iter().sum();
    let mut delta = (z - z.square()) * sum_y;
    let full = Scalar::from_u128((1 << WIDTH) - 1);
    let mut side = z.square();
    for bounds in ranges {
        let [lo, hi] = bounds.endpoints().map(Scalar::from_u128);
        delta -= side * z * full + side * lo;
        side *= z;
        delta -= side * z * full - side * hi;
        side *= z;
    }
    delta
}

// Products with private scalars in short pieces, so that the tables of all
// bases need not exist at once.
fn sum_secret(points: &[Point], scalars: &[Scalar]) -> Point {
    let mut sum = Point::identity();
    for (points, scalars) in points.chunks(64).zip(scalars.chunks(64)) {
        let terms: Vec<_> = points.iter().map(|p| Term::new(*p)).collect();
        sum += curve::sum_secret(terms.iter().zip(scalars));
    }
    sum
}

// Tests can make the prover skip its own check of the bounds.
#[cfg(test)]
thread_local! {
    static FORGING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn forging() -> bool {
    #[cfg(test)]
    return FORGING.get();
    #[cfg(not(test))]
    false
}

/// Prove all ranges and derive the final challenge. The transcript holds
/// the statement digest and the BBS commitments.
pub(crate) fn prove(
    mut transcript: Vec<u8>,
    ranges: Vec<(RangeKey, Bounds, Secret)>,
) -> Result<(Scalar, Option<Aggregate>)> {
    let k = ranges.len();
    if k > MAX_RANGES {
        return Err(Error::Capacity);
    }
    if k == 0 {
        statements(&mut transcript, &[]);
        return Ok((challenge(&transcript, b"C_")?, None));
    }
    let p = positions(k);
    // Commit to each value and to the nonce of its link. The family of the
    // value must match its bound, or the link would fail.
    let mut sides = Vec::with_capacity(2 * k);
    let mut blinds = Vec::with_capacity(k);
    let mut public = Vec::with_capacity(k);
    for (_, bounds, secret) in &ranges {
        let x = secret.kind.ordinal(secret.x);
        let [lo, hi] = bounds.endpoints();
        if (secret.kind.family() != bounds.kind.family()
            || !(bounds.lo..=bounds.hi).contains(&secret.x))
            && !forging()
        {
            return Err(Error::InvalidProof);
        }
        let (gamma, rho) = (random(), random());
        let v = G.mul_secret(&Scalar::from_u128(x)) + H.mul_secret(&gamma);
        let r = G.mul_secret(&bounds.kind.scale(secret.mask)) + H.mul_secret(&rho);
        // Only a forger can have a side outside the width.
        let low = (1 << WIDTH) - 1;
        sides.extend([x.wrapping_sub(lo) & low, hi.wrapping_sub(x) & low]);
        blinds.push((gamma, rho));
        public.push((*bounds, v, r));
    }
    statements(&mut transcript, &public);
    let gens = generators(p);
    // Bits in constant time: a_L is the bit and a_R = a_L - 1.
    let bits: Vec<Choice> = (0..p)
        .map(|i| {
            let (side, bit) = (i / WIDTH, i % WIDTH);
            let value = sides.get(side).map_or(0, |d| (d >> bit & 1) as u8);
            Choice::from(value)
        })
        .collect();
    let alpha = random();
    let mut a = H.mul_secret(&alpha);
    for (bit, [g, h]) in bits.iter().zip(&gens) {
        a += Point::conditional_select(&-*h, g, *bit);
    }
    let left: Vec<_> = bits
        .iter()
        .map(|bit| Scalar::conditional_select(&curve::ZERO, &curve::ONE, *bit))
        .collect();
    let right: Vec<_> = left.iter().map(|l| *l - curve::ONE).collect();
    let (s_left, s_right): (Vec<_>, Vec<_>) = (0..p).map(|_| (random(), random())).unzip();
    let rho = random();
    let points: Vec<_> = gens.iter().flatten().copied().collect();
    let blinding: Vec<_> = s_left
        .iter()
        .zip(&s_right)
        .flat_map(|(l, r)| [*l, *r])
        .collect();
    let s = H.mul_secret(&rho) + sum_secret(&points, &blinding);
    curve::append(&[a, s], &mut transcript);
    let (y, z) = (
        challenge(&transcript, b"Y_")?,
        challenge(&transcript, b"Z_")?,
    );

    // The coefficients of l(X) = l0 + l1 X and r(X) = r0 + r1 X. Field
    // arithmetic runs in constant time.
    let ys = powers(y, p);
    let weight = weights(z, k, p);
    let l0: Vec<_> = left.iter().map(|l| *l - z).collect();
    let r0: Vec<_> = (0..p).map(|i| ys[i] * (right[i] + z) + weight[i]).collect();
    let r1: Vec<_> = (0..p).map(|i| ys[i] * s_right[i]).collect();
    let t1 = inner(&l0, &r1) + inner(&s_left, &r0);
    let t2 = inner(&s_left, &r1);
    let (tau1, tau2) = (random(), random());
    let p1 = G.mul_secret(&t1) + H.mul_secret(&tau1);
    let p2 = G.mul_secret(&t2) + H.mul_secret(&tau2);
    curve::append(&[p1, p2], &mut transcript);
    let x = challenge(&transcript, b"X_")?;

    // The second side commits with the negated blinding.
    let mut tau = tau2 * x.square() + tau1 * x;
    let mut side = z.square();
    for (gamma, _) in &blinds {
        tau += (side - side * z) * gamma;
        side *= z.square();
    }
    let mut l: Vec<_> = (0..p).map(|i| l0[i] + s_left[i] * x).collect();
    let mut r: Vec<_> = (0..p).map(|i| r0[i] + r1[i] * x).collect();
    let t = inner(&l, &r);
    let mu = alpha + rho * x;
    for value in [&tau, &mu, &t] {
        scalar(&mut transcript, value);
    }
    let w = challenge(&transcript, b"W_")?;

    // The range proof without the inner product argument sends l and r in
    // the clear and is still zero knowledge, so the inner product argument
    // runs in variable time. It keeps the original generators and the
    // factor that folding gives each of them.
    let u = *U * w;
    let mut g_factor = vec![curve::ONE; p];
    let mut h_factor = powers(y.invert().unwrap(), p);
    let mut proof_rounds = Vec::with_capacity(rounds(k));
    let mut n = p;
    while n > 1 {
        let half = n / 2;
        let sum = |lo: bool| {
            let (a_part, b_part) = if lo { (0, half) } else { (half, 0) };
            let mut points = Vec::with_capacity(p + 1);
            let mut scalars = Vec::with_capacity(p + 1);
            for (i, [g, h]) in gens.iter().enumerate() {
                let (j, high) = (i % n % half, i % n >= half);
                if high == lo {
                    points.push(*g);
                    scalars.push(l[a_part + j] * g_factor[i]);
                } else {
                    points.push(*h);
                    scalars.push(r[b_part + j] * h_factor[i]);
                }
            }
            points.push(u);
            scalars.push(inner(&l[a_part..a_part + half], &r[b_part..b_part + half]));
            curve::sum(&points, &scalars)
        };
        let (left, right) = (sum(true), sum(false));
        curve::append(&[left, right], &mut transcript);
        proof_rounds.push(Round { l: left, r: right });
        let e = challenge(&transcript, b"U_")?;
        let inverse = e.invert().unwrap();
        for j in 0..half {
            l[j] = l[j] * e + l[half + j] * inverse;
            r[j] = r[j] * inverse + r[half + j] * e;
        }
        l.truncate(half);
        r.truncate(half);
        for i in 0..p {
            let (gf, hf) = if i % n < half {
                (inverse, e)
            } else {
                (e, inverse)
            };
            g_factor[i] *= gf;
            h_factor[i] *= hf;
        }
        n = half;
    }
    let ends = [l[0], r[0]];
    for value in &ends {
        scalar(&mut transcript, value);
    }
    let c = challenge(&transcript, b"C_")?;
    let ranges = ranges
        .into_iter()
        .zip(public.iter().zip(&blinds))
        .map(|((key, _, _), ((_, v, _), (gamma, rho)))| {
            let response = *rho + c * gamma;
            (
                key,
                Opening {
                    commitment: *v,
                    response,
                },
            )
        })
        .collect();
    let proof = Aggregate {
        ranges,
        a,
        s,
        t1: p1,
        t2: p2,
        tau,
        mu,
        t,
        rounds: proof_rounds,
        ends,
    };
    Ok((c, Some(proof)))
}

/// Check the proof of the ranges and the final challenge. Each statement
/// gives the bounds of a range and the BBS response of its message.
pub(crate) fn verify(
    mut transcript: Vec<u8>,
    proof: Option<&Aggregate>,
    ranges: &[(Bounds, Scalar)],
    c: Scalar,
) -> Result<()> {
    let k = ranges.len();
    let Some(proof) = proof else {
        statements(&mut transcript, &[]);
        return (k == 0 && challenge(&transcript, b"C_")? == c)
            .then_some(())
            .ok_or(Error::InvalidProof);
    };
    // Check the sizes before allocating anything that depends on them.
    if k > MAX_RANGES {
        return Err(Error::Capacity);
    }
    if k == 0 || proof.ranges.len() != k || proof.rounds.len() != rounds(k) {
        return Err(Error::InvalidProof);
    }
    let sent = proof.rounds.iter().flat_map(|round| [round.l, round.r]);
    let openings = proof.ranges.iter().map(|(_, o)| o.commitment);
    if [proof.a, proof.s, proof.t1, proof.t2]
        .into_iter()
        .chain(sent)
        .chain(openings)
        .any(|p| p == Point::identity())
    {
        return Err(Error::InvalidProof);
    }
    // Recompute the nonce of each link: G scale(m) + H rho.
    let public: Vec<_> = ranges
        .iter()
        .zip(&proof.ranges)
        .map(|((bounds, response), (_, opening))| {
            let nonce = G.mul(&bounds.kind.scale(*response)) + H.mul(&opening.response)
                - curve::sum(&[opening.commitment], &[c]);
            (*bounds, opening.commitment, nonce)
        })
        .collect();
    statements(&mut transcript, &public);
    let challenges = Challenges::of(transcript, proof)?;
    if challenges.c != c {
        return Err(Error::InvalidProof);
    }
    let bounds: Vec<_> = ranges.iter().map(|(bounds, _)| *bounds).collect();
    match holds(proof, &bounds, &challenges) {
        true => Ok(()),
        false => Err(Error::InvalidProof),
    }
}

// The challenges after the statements, and the weight of the second
// equation, which comes from the same transcript under its own tag.
struct Challenges {
    y: Scalar,
    z: Scalar,
    x: Scalar,
    w: Scalar,
    es: Vec<Scalar>,
    c: Scalar,
    beta: Scalar,
}

impl Challenges {
    fn of(mut transcript: Vec<u8>, proof: &Aggregate) -> Result<Self> {
        curve::append(&[proof.a, proof.s], &mut transcript);
        let (y, z) = (
            challenge(&transcript, b"Y_")?,
            challenge(&transcript, b"Z_")?,
        );
        curve::append(&[proof.t1, proof.t2], &mut transcript);
        let x = challenge(&transcript, b"X_")?;
        for value in [&proof.tau, &proof.mu, &proof.t] {
            scalar(&mut transcript, value);
        }
        let w = challenge(&transcript, b"W_")?;
        let mut es = Vec::with_capacity(proof.rounds.len());
        for round in &proof.rounds {
            curve::append(&[round.l, round.r], &mut transcript);
            es.push(challenge(&transcript, b"U_")?);
        }
        for value in &proof.ends {
            scalar(&mut transcript, value);
        }
        Ok(Self {
            y,
            z,
            x,
            w,
            es,
            c: challenge(&transcript, b"C_")?,
            beta: challenge(&transcript, b"WEIGHT_")?,
        })
    }
}

// Merge the equation of t and that of the inner product argument with a
// weight that the prover cannot predict. All values here are public.
fn holds(proof: &Aggregate, bounds: &[Bounds], challenges: &Challenges) -> bool {
    let Challenges {
        y,
        z,
        x,
        w,
        ref es,
        beta,
        ..
    } = *challenges;
    let k = bounds.len();
    let p = positions(k);
    let inverses: Vec<_> = es.iter().map(|e| e.invert().unwrap()).collect();
    // s_i is the product of e_j or its inverse by bit j of i, first round
    // at the highest bit.
    let mut s = vec![inverses.iter().product::<Scalar>()];
    for i in 1..p {
        let bit = i.ilog2() as usize;
        let e = es[es.len() - 1 - bit];
        s.push(s[i - (1 << bit)] * e.square());
    }
    let [a, b] = proof.ends;
    let y_inverse = powers(y.invert().unwrap(), p);
    let weight = weights(z, k, p);
    let gens = generators(p);
    let mut points = Vec::with_capacity(2 * p + 2 * es.len() + k + 7);
    let mut scalars = Vec::with_capacity(points.capacity());
    for i in 0..p {
        let [g, h] = gens[i];
        points.extend([g, h]);
        scalars.push(-z - a * s[i]);
        scalars.push(z + y_inverse[i] * (weight[i] - b * s[p - 1 - i]));
    }
    points.extend([*U, H.point, G.point, proof.a, proof.s, proof.t1, proof.t2]);
    scalars.extend([
        w * (proof.t - a * b),
        beta * proof.tau - proof.mu,
        beta * (proof.t - delta(y, z, bounds, p)),
        curve::ONE,
        x,
        -beta * x,
        -beta * x.square(),
    ]);
    for (round, e) in proof.rounds.iter().zip(es) {
        let square = e.square();
        points.extend([round.l, round.r]);
        scalars.extend([square, square.invert().unwrap()]);
    }
    let mut side = z.square();
    for (_, opening) in &proof.ranges {
        points.push(opening.commitment);
        scalars.push(-beta * (side - side * z));
        side *= z.square();
    }
    curve::sum(&points, &scalars) == Point::identity()
}

/// The bytes of one range entry with its separator.
pub(crate) fn entry_bytes(key: RangeKey) -> usize {
    let opening = Opening {
        commitment: Point::generator(),
        response: curve::ZERO,
    };
    crate::encode_presentation(&(key, opening))
        .expect("serializable range entry")
        .len()
        + 1
}

/// The bytes that the field of the proof adds beyond its range entries.
pub(crate) fn tail_bytes(ranges: usize) -> usize {
    static PARTS: LazyLock<[usize; 2]> = LazyLock::new(|| {
        let empty = sample(Vec::new(), 0);
        let round = sample(Vec::new(), 1);
        [empty, round].map(|p| crate::encode_presentation(&p).expect("a sample").len())
    });
    if ranges == 0 {
        return 0;
    }
    let [empty, one] = *PARTS;
    // The field name with its separator, the empty structure and each round
    // with its separator, less one for each list without a final separator.
    ",\"range_proof\":".len() + empty + rounds(ranges) * (one - empty + 1) - 2
}

fn sample(keys: Vec<RangeKey>, rounds: usize) -> Aggregate {
    let point = Point::generator();
    let opening = || Opening {
        commitment: point,
        response: curve::ZERO,
    };
    Aggregate {
        ranges: keys.into_iter().map(|key| (key, opening())).collect(),
        a: point,
        s: point,
        t1: point,
        t2: point,
        tau: curve::ZERO,
        mu: curve::ZERO,
        t: curve::ZERO,
        rounds: vec![Round { l: point, r: point }; rounds],
        ends: [curve::ZERO; 2],
    }
}

/// A proof with the encoded size of one for these keys.
pub(crate) fn size_sample(keys: Vec<RangeKey>) -> Result<Option<Aggregate>> {
    match keys.len() {
        0 => Ok(None),
        k if k > MAX_RANGES => Err(Error::Capacity),
        k => Ok(Some(sample(keys, rounds(k)))),
    }
}

#[cfg(test)]
mod tests;
