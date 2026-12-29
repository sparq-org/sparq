//! A bit commitment C = G b + H r has a Schnorr OR proof for C or C-G
//! having a known discrete logarithm to base H. Both distances to the
//! endpoints must fit in at most 65 bits, so their sum cannot wrap in Fr.
//! The weighted sums, shifted by the endpoints, are two commitments to
//! the signed message. Both opening proofs reuse its BBS response.
use crate::bbs::random;
use crate::curve::{self, text, Fixed, Point, Scalar};
use crate::{Error, Result};
use ff::PrimeField;
// The guest backend has methods of its own with some of these names.
#[cfg_attr(target_os = "zkvm", allow(unused_imports))]
use group::Group;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use subtle::{Choice, ConditionallySelectable};

pub(crate) static G: LazyLock<Fixed> = LazyLock::new(|| Fixed::new(Point::generator()));
pub(crate) static H: LazyLock<Fixed> = LazyLock::new(|| {
    Fixed::new(curve::hash_to_curve(
        b"blinding",
        b"SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_",
    ))
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    // Original ASK proofs use the signed ordinal directly, with no subtype bit.
    LegacyInteger,
    Integer,
    UnsignedInt,
    Date,
    DateTime,
}

impl Kind {
    pub(crate) fn family(self) -> Self {
        match self {
            Self::UnsignedInt => Self::Integer,
            other => other,
        }
    }

    // Integer comparisons use twice the signed message. Adjacent even and odd
    // positions represent the same value with different RDF datatypes. This
    // preserves prior integer and date slots and keeps the subtype private.
    pub(crate) fn ordinal(self, value: i64) -> u128 {
        let n = u128::from(value.abs_diff(i64::MIN)) + 1;
        match self {
            Self::LegacyInteger => n,
            Self::Integer => 2 * n,
            Self::UnsignedInt => 2 * n + 1,
            Self::Date => (1 << 64) + n,
            Self::DateTime => (2 << 64) + n,
        }
    }

    // The least and the greatest value of a signed literal of this kind, as
    // `filters::number` reads it. A date has four digits for the year. A time
    // has such a year in its own zone, at most 14 hours from UTC, and a block
    // of 4096 positions for each second.
    pub(crate) fn values(self) -> [i64; 2] {
        match self {
            Self::LegacyInteger | Self::Integer => [i64::MIN, i64::MAX],
            Self::UnsignedInt => [0, u32::MAX as i64],
            Self::Date => [-719_162, 2_932_896],
            Self::DateTime => [-62_135_647_200 * 4096, 253_402_351_199 * 4096 + 4095],
        }
    }

    pub(crate) fn encode(self, value: i64) -> Scalar {
        let m = Scalar::from_u128(self.ordinal(value));
        if self.family() == Self::Integer {
            m * Scalar::TWO_INV
        } else {
            m
        }
    }

    // Apply the same public factor to the BBS nonce and response so that
    // the opening remains bound to the signed message.
    pub(crate) fn scale(self, x: Scalar) -> Scalar {
        if self.family() == Self::Integer {
            x + x
        } else {
            x
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub kind: Kind,
    pub lo: i64,
    pub hi: i64,
}

impl Bounds {
    fn endpoints(self) -> [u128; 2] {
        let lower = self.kind.family();
        let upper = if lower == Kind::Integer {
            Kind::UnsignedInt
        } else {
            lower
        };
        [lower.ordinal(self.lo), upper.ordinal(self.hi)]
    }

    /// The least ordinal of a signed literal in the bounds and the distance to
    /// the greatest one, or nothing if no literal of the kind is in them. An
    /// odd ordinal exists only for a value of the unsigned subtype.
    pub(crate) fn interval(self) -> Option<[u128; 2]> {
        let kind = self.kind.family();
        let [least, greatest] = kind.values();
        let (lo, hi) = (self.lo.max(least), self.hi.min(greatest));
        let [zero, max] = Kind::UnsignedInt.values();
        let last = if kind == Kind::Integer && (zero..=max).contains(&hi) {
            Kind::UnsignedInt
        } else {
            kind
        };
        (lo <= hi).then(|| [kind.ordinal(lo), last.ordinal(hi) - kind.ordinal(lo)])
    }

    // Additional bytes inside the two empty arrays in the size sample.
    // Each side uses one fewer separator than the number of bits.
    pub(crate) fn bit_bytes(self) -> usize {
        static BIT: LazyLock<usize> = LazyLock::new(|| {
            crate::encode_presentation(&Bit {
                commitment: Point::generator(),
                c0: curve::ZERO,
                z: [curve::ZERO; 2],
            })
            .expect("serializable proof bit")
            .len()
        });
        2 * (self.bits() * (*BIT + 1) - 1)
    }

    fn bits(self) -> usize {
        let [lo, hi] = self.endpoints();
        (u128::BITS - hi.abs_diff(lo).leading_zeros()).max(1) as usize
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bit {
    #[serde(with = "text")]
    commitment: Point,
    #[serde(with = "text")]
    c0: Scalar,
    #[serde(with = "text::list")]
    z: [Scalar; 2],
}

struct BitWitness {
    commitment: Point,
    value: Choice,
    blind: Scalar,
    nonce: Scalar,
    simulated_c: Scalar,
    simulated_z: Scalar,
}

// The pair in the order of the two statements. The first member belongs to
// the statement that the bit satisfies.
fn arrange<T: ConditionallySelectable>(value: Choice, [real, simulated]: [T; 2]) -> [T; 2] {
    [
        T::conditional_select(&real, &simulated, value),
        T::conditional_select(&simulated, &real, value),
    ]
}

impl BitWitness {
    fn init(value: Choice, out: &mut Vec<Point>) -> Self {
        let blind = random();
        let (nonce, simulated_c, simulated_z) = (random(), random(), random());
        let point = Point::conditional_select(&Point::identity(), &G.point, value);
        let commitment = H.mul_secret(&blind) + point;
        // The other statement is blind * H plus G for a one and minus G for a
        // zero, so its simulated commitment also has known coordinates.
        let g = Scalar::conditional_select(&simulated_c, &-simulated_c, value);
        let real = H.mul_secret(&nonce);
        let simulated = H.mul_secret(&(simulated_z - blind * simulated_c)) + G.mul_secret(&g);
        out.push(commitment);
        out.extend(arrange(value, [real, simulated]));
        Self {
            commitment,
            value,
            blind,
            nonce,
            simulated_c,
            simulated_z,
        }
    }

    fn finish(self, c: Scalar) -> Bit {
        let real = c - self.simulated_c;
        let z = self.nonce + self.blind * real;
        Bit {
            commitment: self.commitment,
            c0: arrange(self.value, [real, self.simulated_c])[0],
            z: arrange(self.value, [z, self.simulated_z]),
        }
    }
}

pub(crate) struct Pending {
    bits: Vec<BitWitness>,
    nonce: Scalar,
    blind: Scalar,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Side {
    bits: Vec<Bit>,
    #[serde(with = "text")]
    response: Scalar,
}

impl Side {
    pub(crate) fn size_sample() -> Self {
        Self {
            bits: Vec::new(),
            response: curve::ZERO,
        }
    }
}

pub(crate) fn init(
    bounds: Bounds,
    x: i64,
    mask: Scalar,
    out: &mut Vec<u8>,
) -> Result<[Pending; 2]> {
    #[cfg(test)]
    crate::PROOF_STARTS.with(|count| count.set(count.get() + 1));
    if !(bounds.lo..=bounds.hi).contains(&x) {
        return Err(Error::InvalidProof);
    }
    let mask = bounds.kind.scale(mask);
    let witness = bounds.kind.ordinal(x);
    let mut points = Vec::with_capacity(2 * (3 * bounds.bits() + 1));
    let sides = bounds.endpoints().map(|endpoint| {
        let distance = witness.abs_diff(endpoint);
        let bits: Vec<_> = (0..bounds.bits())
            .map(|i| BitWitness::init(Choice::from((distance >> i & 1) as u8), &mut points))
            .collect();
        let blind = bits
            .iter()
            .rev()
            .fold(curve::ZERO, |sum, bit| sum + sum + bit.blind);
        let nonce = random();
        points.push(G.mul_secret(&mask) + H.mul_secret(&nonce));
        Pending { bits, nonce, blind }
    });
    curve::append(&points, out);
    Ok(sides)
}

pub(crate) fn finish([lower, upper]: [Pending; 2], c: Scalar) -> [Side; 2] {
    [(lower, c), (upper, -c)].map(|(side, signed)| Side {
        bits: side.bits.into_iter().map(|bit| bit.finish(c)).collect(),
        response: side.nonce + signed * side.blind,
    })
}

pub(crate) fn verify_init(
    bounds: Bounds,
    proof: &[Side; 2],
    response: Scalar,
    c: Scalar,
    out: &mut Vec<u8>,
) -> Result<()> {
    let response = bounds.kind.scale(response);
    if proof.iter().any(|side| side.bits.len() != bounds.bits()) {
        return Err(Error::InvalidProof);
    }
    // Every bit needs its commitment times each half of the challenge.
    let (commitments, scalars): (Vec<_>, Vec<_>) = proof
        .iter()
        .flat_map(|side| &side.bits)
        .map(|bit| (bit.commitment, [-bit.c0, bit.c0 - c]))
        .unzip();
    let mut products = curve::pairs(&commitments, &scalars).into_iter();
    let mut points = Vec::with_capacity(3 * commitments.len() + 2);
    for (i, (side, endpoint)) in proof.iter().zip(bounds.endpoints()).enumerate() {
        for (bit, [zero, one]) in side.bits.iter().zip(&mut products) {
            points.push(bit.commitment);
            points.push(H.mul(&bit.z[0]) + zero);
            points.push(H.mul(&bit.z[1]) + G.mul(&(c - bit.c0)) + one);
        }
        // The committed distance is x - lo on the first side, hi - x on the second.
        let distance = side
            .bits
            .iter()
            .rev()
            .fold(Point::identity(), |sum, bit| sum.double() + bit.commitment);
        let factor = if i == 0 { -c } else { c };
        points.push(
            G.mul(&(response - c * Scalar::from_u128(endpoint)))
                + H.mul(&side.response)
                + curve::sum(&[distance], &[factor]),
        );
    }
    curve::append(&points, out);
    Ok(())
}
