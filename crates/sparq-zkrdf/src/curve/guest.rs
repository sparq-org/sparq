//! The backend for the zkVM guest. The guest patches `bls12_381` to a fork
//! whose field operations are zkVM instructions.
use bls12_381::{multi_miller_loop, G1Affine, G2Affine, G2Prepared, G2Projective, Gt};
use elliptic_curve::hash2curve::ExpandMsgXmd;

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

/// An issuer key in the second source group, never the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key(G2Affine);

impl Key {
    pub(crate) fn of(secret: &Scalar) -> Self {
        Self((G2Projective::generator() * secret).into())
    }

    pub(crate) fn from_bytes(bytes: &[u8; 96]) -> Option<Self> {
        let key = Option::<G2Affine>::from(G2Affine::from_compressed(bytes))?;
        (!bool::from(key.is_identity())).then_some(Self(key))
    }

    pub(crate) fn to_bytes(self) -> [u8; 96] {
        self.0.to_compressed()
    }
}

/// Whether the product of e(a, key) over all pairs equals e(b, generator).
pub(crate) fn pairings(pairs: &[(Key, Point)], b: &Point) -> bool {
    let points: Vec<_> = pairs.iter().map(|(_, a)| *a).chain([-b]).collect();
    let keys = pairs.iter().map(|(key, _)| key.0);
    let keys = keys.chain([G2Affine::generator()]).map(G2Prepared::from);
    let (points, keys): (_, Vec<_>) = (normalize(&points), keys.collect());
    let terms: Vec<_> = points.iter().zip(&keys).collect();
    multi_miller_loop(&terms).final_exponentiation() == Gt::identity()
}
