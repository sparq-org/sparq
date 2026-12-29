//! A bit commitment C = G b + H r has a Schnorr OR proof for C or C-G
//! having a known discrete logarithm to base H. Both distances to the
//! endpoints must fit in at most 65 bits, so their sum cannot wrap in Fr.
//! The weighted sums, shifted by the endpoints, are two commitments to
//! the signed message. Both opening proofs reuse its BBS response.
use crate::bbs::random;
use crate::{Error, Result};
use bls12_381_plus::{G1Projective as Point, Scalar};
use elliptic_curve::hash2curve::ExpandMsgXmd;
use ff::PrimeField;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::sync::LazyLock;

const G: Point = Point::GENERATOR;
static H: LazyLock<Point> = LazyLock::new(|| {
    Point::hash::<ExpandMsgXmd<Sha256>>(
        b"blinding",
        b"SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_",
    )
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
    fn ordinal(self, value: i64) -> u128 {
        let n = u128::from(value.abs_diff(i64::MIN)) + 1;
        match self {
            Self::LegacyInteger => n,
            Self::Integer => 2 * n,
            Self::UnsignedInt => 2 * n + 1,
            Self::Date => (1 << 64) + n,
            Self::DateTime => (2 << 64) + n,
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
    fn scale(self, x: Scalar) -> Scalar {
        if self.family() == Self::Integer {
            x.double()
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

    // Additional bytes inside the two empty arrays in the size sample.
    // Each side uses one fewer separator than the number of bits.
    pub(crate) fn bit_bytes(self) -> usize {
        static BIT: LazyLock<usize> = LazyLock::new(|| {
            crate::encode_presentation(&Bit {
                commitment: Point::GENERATOR,
                c0: Scalar::ZERO,
                z: [Scalar::ZERO; 2],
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
    commitment: Point,
    c0: Scalar,
    z: [Scalar; 2],
}

struct BitWitness {
    commitment: Point,
    value: usize,
    blind: Scalar,
    nonce: Scalar,
    simulated_c: Scalar,
    simulated_z: Scalar,
}

fn append(out: &mut Vec<u8>, c: Point, t: [Point; 2]) {
    for p in [c, t[0], t[1]] {
        out.extend(p.to_compressed());
    }
}

impl BitWitness {
    fn init(value: usize, out: &mut Vec<u8>) -> Self {
        let blind = random();
        let commitment = *H * blind + G * Scalar::from(value as u64);
        let (nonce, simulated_c, simulated_z) = (random(), random(), random());
        let statements = [commitment, commitment - G];
        let mut t = [*H * nonce; 2];
        t[1 - value] = *H * simulated_z - statements[1 - value] * simulated_c;
        append(out, commitment, t);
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
        let mut z = [self.simulated_z; 2];
        z[self.value] = self.nonce + self.blind * real;
        Bit {
            commitment: self.commitment,
            c0: [real, self.simulated_c][self.value],
            z,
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
    response: Scalar,
}

impl Side {
    pub(crate) fn size_sample() -> Self {
        Self {
            bits: Vec::new(),
            response: Scalar::ZERO,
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
    Ok(bounds.endpoints().map(|endpoint| {
        let distance = witness.abs_diff(endpoint);
        let bits: Vec<_> = (0..bounds.bits())
            .map(|i| BitWitness::init(((distance >> i) & 1) as usize, out))
            .collect();
        let blind = bits
            .iter()
            .rev()
            .fold(Scalar::ZERO, |sum, bit| sum.double() + bit.blind);
        let nonce = random();
        out.extend((G * mask + *H * nonce).to_compressed());
        Pending { bits, nonce, blind }
    }))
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
    let [lo, hi] = bounds.endpoints();
    for (i, side) in proof.iter().enumerate() {
        if side.bits.len() != bounds.bits() {
            return Err(Error::InvalidProof);
        }
        for bit in &side.bits {
            let p = bit.commitment;
            append(
                out,
                p,
                [
                    *H * bit.z[0] - p * bit.c0,
                    *H * bit.z[1] - (p - G) * (c - bit.c0),
                ],
            );
        }
        let sum = side
            .bits
            .iter()
            .rev()
            .fold(Point::IDENTITY, |sum, bit| sum.double() + bit.commitment);
        let commitment = if i == 0 {
            G * Scalar::from_u128(lo) + sum
        } else {
            G * Scalar::from_u128(hi) - sum
        };
        out.extend((G * response + *H * side.response - commitment * c).to_compressed());
    }
    Ok(())
}
