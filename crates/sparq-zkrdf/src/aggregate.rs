//! One aggregated Bulletproofs range proof for all ranges of a compact
//! presentation, after Bünz et al. (IEEE S&P 2018), with exact bounds.
//!
//! Each range has one Pedersen commitment V = G x + H gamma to the ordinal x
//! of its hidden message. A Schnorr proof under the final challenge c shows
//! that V opens to the signed message, through the shared BBS response. The
//! aggregate shows that x - lo is a sum of some of the public weights
//! 1, 2, 4, ..., 2^(w-2), d - (2^(w-1) - 1), where d = hi - lo has w bits.
//! The weights add up to d and none is negative, so no sum leaves [0, d]. The
//! powers reach every number below 2^(w-1). The last weight is at most
//! 2^(w-1), so with it the sums reach the rest up to d. All these numbers are
//! far below the group order, so nothing wraps and one side is enough. A
//! range with a single value has d = 0 and one weight of zero.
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
use std::sync::{Arc, LazyLock, RwLock};
use subtle::{Choice, ConditionallySelectable};

/// The most positions of the bit vector.
pub(crate) const MAX_POSITIONS: usize = 1 << 15;

const GENERATORS: &[u8] =
    b"SPARQ_ZKRDF_MATCHES_COMPACT_V1_BULLETPROOFS_BLS12381G1_XMD:SHA-256_SSWU_RO_";
const CHALLENGE: &[u8] = b"SPARQ_ZKRDF_MATCHES_COMPACT_V1_";
// The prover folds its bases each time the vectors are this much shorter.
const REFRESH: usize = 8;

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

/// The public statement about one hidden ordinal: it is `lo` plus at most `d`.
#[derive(Clone, Copy)]
struct Span {
    kind: Kind,
    lo: u128,
    d: u128,
}

impl Span {
    fn new(bounds: Bounds) -> Option<Self> {
        let kind = bounds.kind.family();
        let [lo, d] = bounds.interval()?;
        Some(Self { kind, lo, d })
    }

    // At least one, so every range has a position and the vector is never
    // empty. The length of a proof depends only on these public widths.
    fn width(&self) -> usize {
        (u128::BITS - self.d.leading_zeros()).max(1) as usize
    }

    // The sum of all weights but the last.
    fn powers(&self) -> u128 {
        (1 << (self.width() - 1)) - 1
    }

    fn weights(&self) -> impl Iterator<Item = u128> {
        let last = self.d - self.powers();
        (0..self.width() - 1).map(|i| 1 << i).chain([last])
    }

    // The weights that add up to a private distance of at most `d`, without
    // a branch. The last weight is in the sum exactly if the others cannot
    // reach the distance.
    fn bits(&self, distance: u128) -> impl Iterator<Item = Choice> {
        let powers = self.powers();
        let last = powers.wrapping_sub(distance) >> 127;
        let rest = distance.wrapping_sub((self.d - powers) & last.wrapping_neg());
        let bit = |bit: u128| Choice::from(bit as u8 & 1);
        (0..self.width() - 1)
            .map(move |i| bit(rest >> i))
            .chain([bit(last)])
    }
}

/// The positions of one range in the bit vector.
pub(crate) fn width(bounds: Bounds) -> usize {
    Span::new(bounds).map_or(1, |span| span.width())
}

// The length of the bit vector for a number of used positions.
fn length(spans: &[Span]) -> Result<usize> {
    let used: usize = spans.iter().map(Span::width).sum();
    match used {
        0..=MAX_POSITIONS => Ok(used.next_power_of_two()),
        _ => Err(Error::Capacity),
    }
}

/// A vector generator with its table for products with private scalars.
struct Base {
    point: Point,
    term: LazyLock<Term, Box<dyn FnOnce() -> Term + Send + Sync>>,
}

// The vector generators, hashed to the curve once and kept with the tables
// for the whole process.
fn generators(n: usize) -> Vec<Arc<[Base; 2]>> {
    static KNOWN: LazyLock<RwLock<Vec<Arc<[Base; 2]>>>> = LazyLock::new(Default::default);
    let known = KNOWN.read().unwrap_or_else(|e| e.into_inner()).len();
    if known < n {
        let base = |label: &[u8], i: usize| {
            let message = [label, &(i as u32).to_be_bytes()].concat();
            let point = curve::hash_to_curve(&message, GENERATORS);
            let term = LazyLock::new(Box::new(move || Term::new(point)) as Box<_>);
            Base { point, term }
        };
        let more = (known..n).map(|i| Arc::new([base(b"G", i), base(b"H", i)]));
        let more: Vec<_> = more.collect();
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
    // Zero has no inverse and would remove the blinding, so both ends refuse it.
    (c != curve::ZERO).then_some(c).ok_or(Error::InvalidProof)
}

fn scalar(transcript: &mut Vec<u8>, value: &Scalar) {
    transcript.extend(curve::scalar_bytes(value));
}

fn family(kind: Kind) -> u8 {
    match kind.family() {
        Kind::Date => 2,
        Kind::DateTime => 3,
        _ => 1,
    }
}

// The label of the vector generators, the Pedersen bases and the base of
// the inner product, the number of ranges and the length of the vector, then
// each range with the commitment to its value and the nonce of its link.
// The distance d of a range determines its width and its weights.
fn statements(transcript: &mut Vec<u8>, p: usize, ranges: &[(Span, Point, Point)]) {
    transcript.extend((GENERATORS.len() as u64).to_be_bytes());
    transcript.extend(GENERATORS);
    curve::append(&[G.point, H.point, *U], transcript);
    for n in [ranges.len(), p] {
        transcript.extend((n as u64).to_be_bytes());
    }
    for (span, v, r) in ranges {
        transcript.push(family(span.kind));
        for value in [span.lo, span.d] {
            scalar(transcript, &Scalar::from_u128(value));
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

// The weight of each position: the weights of range j times z^(2+j), and
// zero for the padding. The padding positions are bits that enter no value.
fn weights(z: Scalar, spans: &[Span], p: usize) -> Vec<Scalar> {
    let mut weights = Vec::with_capacity(p);
    let mut factor = z.square();
    for span in spans {
        weights.extend(span.weights().map(|w| factor * Scalar::from_u128(w)));
        factor *= z;
    }
    weights.resize(p, curve::ZERO);
    weights
}

// The constant part of t(X) with the least ordinals moved in from the
// commitments. The weights of a range add up to d.
fn delta(y: Scalar, z: Scalar, spans: &[Span], p: usize) -> Scalar {
    // 1 + y + ... + y^(p-1) for a power of two p.
    let mut sum = curve::ONE;
    let mut power = y;
    for _ in 0..p.trailing_zeros() {
        sum *= curve::ONE + power;
        power = power.square();
    }
    let mut delta = (z - z.square()) * sum;
    let mut factor = z.square();
    for span in spans {
        delta -= factor * (Scalar::from_u128(span.lo) + z * Scalar::from_u128(span.d));
        factor *= z;
    }
    delta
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
    if ranges.is_empty() {
        statements(&mut transcript, 0, &[]);
        return Ok((challenge(&transcript, b"C_")?, None));
    }
    let spans = ranges.iter().map(|(_, bounds, _)| Span::new(*bounds));
    let spans: Vec<_> = spans.collect::<Option<_>>().ok_or(Error::InvalidProof)?;
    let p = length(&spans)?;
    // Commit to each value and to the nonce of its link. The family of the
    // value must match its bound, or the link would fail.
    let mut bits = Vec::with_capacity(p);
    let mut blinds = Vec::with_capacity(spans.len());
    let mut public = Vec::with_capacity(spans.len());
    for ((_, bounds, secret), span) in ranges.iter().zip(&spans) {
        if (secret.kind.family() != span.kind || !(bounds.lo..=bounds.hi).contains(&secret.x))
            && !forging()
        {
            return Err(Error::InvalidProof);
        }
        let x = secret.kind.ordinal(secret.x);
        let (gamma, rho) = (random(), random());
        let v = G.mul_secret(&Scalar::from_u128(x)) + H.mul_secret(&gamma);
        let r = G.mul_secret(&span.kind.scale(secret.mask)) + H.mul_secret(&rho);
        bits.extend(span.bits(x.wrapping_sub(span.lo)));
        blinds.push((gamma, rho));
        public.push((*span, v, r));
    }
    statements(&mut transcript, p, &public);
    let used = bits.len();
    let gens = generators(p);
    // a_L is the bit and a_R = a_L - 1. The bits of the padding are zero and
    // public, so only the other positions need blinding.
    let alpha = random();
    let mut a = H.mul_secret(&alpha);
    for (bit, base) in bits.iter().zip(&gens) {
        a += Point::conditional_select(&-base[1].point, &base[0].point, *bit);
    }
    a -= gens[used..].iter().map(|b| b[1].point).sum::<Point>();
    let mut left: Vec<_> = bits
        .iter()
        .map(|bit| Scalar::conditional_select(&curve::ZERO, &curve::ONE, *bit))
        .collect();
    left.resize(p, curve::ZERO);
    let blinding: Vec<_> = (0..2 * used).map(|_| random()).collect();
    let rho = random();
    let terms = gens[..used].iter().flat_map(|b| b.each_ref());
    let terms = terms.map(|base| &*base.term);
    let s = H.mul_secret(&rho) + curve::sum_secret(terms.zip(&blinding));
    curve::append(&[a, s], &mut transcript);
    let (y, z) = (
        challenge(&transcript, b"Y_")?,
        challenge(&transcript, b"Z_")?,
    );

    // The coefficients of l(X) = l0 + l1 X and r(X) = r0 + r1 X. Field
    // arithmetic runs in constant time.
    let ys = powers(y, p);
    let weight = weights(z, &spans, p);
    let mut l: Vec<_> = left.iter().map(|l| *l - z).collect();
    let mut r: Vec<_> = (0..p)
        .map(|i| ys[i] * (left[i] - curve::ONE + z) + weight[i])
        .collect();
    let l1: Vec<_> = blinding.iter().step_by(2).copied().collect();
    let r1 = blinding.iter().skip(1).step_by(2);
    let r1: Vec<_> = r1.zip(&ys).map(|(s, y)| *s * y).collect();
    let t1 = inner(&l, &r1) + inner(&l1, &r);
    let t2 = inner(&l1, &r1);
    let (tau1, tau2) = (random(), random());
    let p1 = G.mul_secret(&t1) + H.mul_secret(&tau1);
    let p2 = G.mul_secret(&t2) + H.mul_secret(&tau2);
    curve::append(&[p1, p2], &mut transcript);
    let x = challenge(&transcript, b"X_")?;

    let mut tau = tau2 * x.square() + tau1 * x;
    let mut factor = z.square();
    for (gamma, _) in &blinds {
        tau += factor * gamma;
        factor *= z;
    }
    for i in 0..used {
        l[i] += l1[i] * x;
        r[i] += r1[i] * x;
    }
    let t = inner(&l, &r);
    let mu = alpha + rho * x;
    for value in [&tau, &mu, &t] {
        scalar(&mut transcript, value);
    }
    let w = challenge(&transcript, b"W_")?;
    let bases = gens.iter().map(|b| [b[0].point, b[1].point]).collect();
    let (rounds, ends) = fold(&mut transcript, bases, y, w, l, r)?;
    let c = challenge(&transcript, b"C_")?;
    let ranges = ranges
        .into_iter()
        .zip(public.iter().zip(&blinds))
        .map(|((key, _, _), ((_, v, _), (gamma, rho)))| {
            let opening = Opening {
                commitment: *v,
                response: *rho + c * gamma,
            };
            (key, opening)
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
        rounds,
        ends,
    };
    Ok((c, Some(proof)))
}

// The inner product argument for l and r over the bases G_i and y^-i H_i.
// The range proof without it sends l and r in the clear and is still zero
// knowledge, so all of this runs in variable time.
fn fold(
    transcript: &mut Vec<u8>,
    mut gens: Vec<[Point; 2]>,
    y: Scalar,
    w: Scalar,
    mut l: Vec<Scalar>,
    mut r: Vec<Scalar>,
) -> Result<(Vec<Round>, [Scalar; 2])> {
    let u = *U * w;
    // A folded base is the sum of the bases that share its index modulo n,
    // each with its factor. One large sum over old bases costs less than new
    // ones, so compute these only once they are much fewer.
    let mut factors: Vec<_> = powers(y.invert().unwrap(), gens.len())
        .into_iter()
        .map(|h| [curve::ONE, h])
        .collect();
    let mut rounds = Vec::with_capacity(l.len().trailing_zeros() as usize);
    while l.len() > 1 {
        let n = l.len();
        let half = n / 2;
        if gens.len() >= REFRESH * n {
            let folded = |j: usize, side: usize| {
                let own = (j..gens.len()).step_by(n);
                let (points, scalars): (Vec<_>, Vec<_>) =
                    own.map(|i| (gens[i][side], factors[i][side])).unzip();
                curve::sum(&points, &scalars)
            };
            gens = (0..n).map(|j| [folded(j, 0), folded(j, 1)]).collect();
            factors = vec![[curve::ONE; 2]; n];
        }
        // The low half of l on the high bases, the high half of r on the low
        // ones, and the other way round.
        let cross = |low: usize| {
            let high = half - low;
            let mut points = Vec::with_capacity(gens.len() + 1);
            let mut scalars = Vec::with_capacity(gens.len() + 1);
            for (i, (bases, factor)) in gens.iter().zip(&factors).enumerate() {
                let i = i % n;
                let (side, value) = match (i & half) == high {
                    true => (0, l[i ^ half]),
                    false => (1, r[i ^ half]),
                };
                points.push(bases[side]);
                scalars.push(value * factor[side]);
            }
            points.push(u);
            scalars.push(inner(&l[low..low + half], &r[high..high + half]));
            curve::sum(&points, &scalars)
        };
        let round = Round {
            l: cross(0),
            r: cross(half),
        };
        curve::append(&[round.l, round.r], transcript);
        rounds.push(round);
        let e = challenge(transcript, b"U_")?;
        let inverse = e.invert().unwrap();
        for j in 0..half {
            l[j] = l[j] + l[half + j] * inverse;
            r[j] = r[j] + r[half + j] * e;
        }
        l.truncate(half);
        r.truncate(half);
        for (i, [g, h]) in factors.iter_mut().enumerate() {
            if i & half != 0 {
                *g *= e;
                *h *= inverse;
            }
        }
    }
    let ends = [l[0], r[0]];
    for value in &ends {
        scalar(transcript, value);
    }
    Ok((rounds, ends))
}

/// Check the proof of the ranges and the final challenge. Each statement
/// gives the bounds of a range and the BBS response of its message.
pub(crate) fn verify(
    mut transcript: Vec<u8>,
    proof: Option<&Aggregate>,
    ranges: &[(Bounds, Scalar)],
    c: Scalar,
) -> Result<()> {
    let Some(proof) = proof else {
        statements(&mut transcript, 0, &[]);
        return (ranges.is_empty() && challenge(&transcript, b"C_")? == c)
            .then_some(())
            .ok_or(Error::InvalidProof);
    };
    // Check the sizes before allocating anything that depends on them.
    let spans = ranges.iter().map(|(bounds, _)| Span::new(*bounds));
    let spans: Vec<_> = spans.collect::<Option<_>>().ok_or(Error::InvalidProof)?;
    let p = length(&spans)?;
    if spans.is_empty()
        || proof.ranges.len() != spans.len()
        || proof.rounds.len() != p.trailing_zeros() as usize
    {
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
    let public: Vec<_> = spans
        .iter()
        .zip(ranges)
        .zip(&proof.ranges)
        .map(|((span, (_, response)), (_, opening))| {
            let nonce = G.mul(&span.kind.scale(*response)) + H.mul(&opening.response)
                - curve::sum(&[opening.commitment], &[c]);
            (*span, opening.commitment, nonce)
        })
        .collect();
    statements(&mut transcript, p, &public);
    let challenges = Challenges::of(transcript, proof)?;
    (challenges.c == c && holds(proof, &spans, p, &challenges))
        .then_some(())
        .ok_or(Error::InvalidProof)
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
fn holds(proof: &Aggregate, spans: &[Span], p: usize, challenges: &Challenges) -> bool {
    let Challenges {
        y,
        z,
        x,
        w,
        ref es,
        beta,
        ..
    } = *challenges;
    // The factor of base i is the product of the challenges whose bit in i
    // is set, the first round at the highest bit.
    let mut s = vec![curve::ONE];
    for e in es.iter().rev() {
        s.extend_from_within(..);
        let half = s.len() / 2;
        s[half..].iter_mut().for_each(|s| *s *= e);
    }
    let [a, b] = proof.ends;
    // The product of s_i and s_(p-1-i) is that of all challenges.
    let b_inverse = b * es.iter().product::<Scalar>().invert().unwrap();
    let y_inverse = powers(y.invert().unwrap(), p);
    let weight = weights(z, spans, p);
    let size = 2 * p + 2 * es.len() + spans.len() + 7;
    let mut points = Vec::with_capacity(size);
    let mut scalars = Vec::with_capacity(size);
    points.extend(generators(p).iter().flat_map(|b| [b[0].point, b[1].point]));
    for i in 0..p {
        scalars.push(-z - a * s[i]);
        scalars.push(z + y_inverse[i] * (weight[i] - b_inverse * s[p - 1 - i]));
    }
    points.extend([*U, H.point, G.point, proof.a, proof.s, proof.t1, proof.t2]);
    scalars.extend([
        w * (proof.t - a * b),
        beta * proof.tau - proof.mu,
        beta * (proof.t - delta(y, z, spans, p)),
        curve::ONE,
        x,
        -beta * x,
        -beta * x.square(),
    ]);
    for (round, e) in proof.rounds.iter().zip(es) {
        points.extend([round.l, round.r]);
        scalars.extend([*e, e.invert().unwrap()]);
    }
    let mut factor = -beta * z.square();
    for (_, opening) in &proof.ranges {
        points.push(opening.commitment);
        scalars.push(factor);
        factor *= z;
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

/// The bytes that the field of the proof adds beyond its range entries, for
/// the total width of the ranges. A choice beyond the limit costs more than
/// any presentation can hold.
pub(crate) fn tail_bytes(positions: usize) -> usize {
    static PARTS: LazyLock<[usize; 2]> = LazyLock::new(|| {
        [0, 1].map(|rounds| {
            let sample = sample(Vec::new(), rounds);
            crate::encode_presentation(&sample).expect("a sample").len()
        })
    });
    let [empty, one] = *PARTS;
    let rounds = positions.next_power_of_two().trailing_zeros() as usize;
    match positions {
        0 => 0,
        // The field name with its separator, the empty structure and each
        // round with its separator, less the last separator of both lists.
        1..=MAX_POSITIONS => {
            let separators = 1 + usize::from(rounds > 0);
            ",\"range_proof\":".len() + empty + rounds * (one - empty + 1) - separators
        }
        _ => 1 << 30,
    }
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

/// A proof with the encoded size of one for these ranges.
pub(crate) fn size_sample(keys: Vec<RangeKey>, positions: usize) -> Result<Option<Aggregate>> {
    match positions {
        0 => Ok(None),
        1..=MAX_POSITIONS => {
            let rounds = positions.next_power_of_two().trailing_zeros();
            Ok(Some(sample(keys, rounds as usize)))
        }
        _ => Err(Error::Capacity),
    }
}

#[cfg(test)]
mod tests;
