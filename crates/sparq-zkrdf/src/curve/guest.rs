//! The backend for the zkVM guest. The guest patches `bls12_381` to a fork
//! whose field operations are zkVM instructions.
use bls12_381::{G1Affine, G2Affine, G2Projective};
use elliptic_curve::hash2curve::ExpandMsgXmd;

mod field;
mod generator;
mod pairing;
mod points;
mod raw;
#[cfg(test)]
mod tests;

pub(crate) use bls12_381::{G1Projective as Point, Scalar};

// A guest checks few ranges, so keep the tables small.
#[cfg_attr(not(target_os = "zkvm"), expect(dead_code))]
pub(super) const WINDOW: usize = 6;

pub(crate) fn hash_to_curve(message: &[u8], dst: &[u8]) -> Point {
    // The fork has no accelerated map to the curve.
    use bls12_381_plus::G1Projective;
    let point = G1Projective::hash::<ExpandMsgXmd<sha2::Sha256>>(message, dst);
    let point = G1Affine::from_uncompressed_unchecked(&point.to_uncompressed());
    point.expect("coordinates on the curve").into()
}

/// The generators of the draft interface for the domain and the messages, so
/// that common message counts need no hash to the curve.
pub(crate) fn message_generator(i: usize) -> Option<Point> {
    let line = include_str!("generators.txt").lines().nth(i)?;
    let mut bytes = [0; 96];
    hex::decode_to_slice(line, &mut bytes).expect("a table of points");
    let point = G1Affine::from_uncompressed_unchecked(&bytes);
    Some(point.expect("a table of points").into())
}

pub(crate) fn scalar_from_bytes(bytes: &[u8; 32]) -> Option<Scalar> {
    let mut little = *bytes;
    little.reverse();
    Scalar::from_bytes(&little).into()
}

pub(super) fn scalar_bytes(value: &Scalar) -> [u8; 32] {
    let mut bytes = value.to_bytes();
    bytes.reverse();
    bytes
}

pub(super) fn normalize(points: &[Point]) -> Vec<G1Affine> {
    let mut affine = vec![G1Affine::identity(); points.len()];
    Point::batch_normalize(points, &mut affine);
    affine
}

#[cfg_attr(not(target_os = "zkvm"), expect(dead_code))]
pub(super) fn negate(point: &G1Affine) -> G1Affine {
    -point
}

// The fork keeps its base field private, so it has no quick endomorphism.
#[cfg_attr(not(target_os = "zkvm"), expect(dead_code))]
pub(super) const TIMES_SQUARE: Option<fn(&G1Affine) -> G1Affine> = None;

pub(super) fn large_sum(_: &[Point], _: &[Scalar]) -> Option<Point> {
    None
}

/// An issuer key in the second source group, never the identity, with its
/// encoding, which is the only one of the point.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Key {
    bytes: [u8; 96],
    point: pairing::G2,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for Key {}

impl Key {
    pub(crate) fn of(secret: &Scalar) -> Self {
        let point = G2Affine::from(G2Projective::generator() * secret);
        Self::from_bytes(&point.to_compressed()).expect("a point of the group")
    }

    pub(crate) fn from_bytes(bytes: &[u8; 96]) -> Option<Self> {
        let point = points::g2(bytes)?;
        Some(Self {
            bytes: *bytes,
            point,
        })
    }

    pub(crate) fn to_bytes(self) -> [u8; 96] {
        self.bytes
    }
}

/// Whether the product of e(a, key) over all pairs equals e(b, generator).
pub(crate) fn pairings(pairs: &[(Key, Point)], b: &Point) -> bool {
    let keys: Option<Vec<_>> = pairs
        .iter()
        .map(|(key, _)| pairing::lines(&key.point))
        .collect();
    let Some(keys) = keys else {
        return false;
    };
    let points: Vec<_> = pairs.iter().map(|(_, a)| *a).chain([-b]).collect();
    let lines = keys
        .iter()
        .map(Vec::as_slice)
        .chain([generator::GENERATOR.as_slice()]);
    // The identity pairs to one.
    let terms: Option<Vec<_>> = normalize(&points)
        .iter()
        .zip(lines)
        .filter(|(point, _)| !bool::from(point.is_identity()))
        .map(|(point, lines)| Some((affine(point)?, lines)))
        .collect();
    terms.is_some_and(|terms| pairing::product_is_one(&terms))
}

fn affine(point: &G1Affine) -> Option<pairing::G1> {
    let bytes = point.to_uncompressed();
    let coordinate = |i: usize| {
        let mut c: [u8; 48] = bytes[48 * i..][..48].try_into().expect("48 bytes");
        c[0] &= 0x1f;
        field::Fp::from_bytes(&c)
    };
    Some(pairing::G1 {
        x: coordinate(0)?,
        y: coordinate(1)?,
    })
}
