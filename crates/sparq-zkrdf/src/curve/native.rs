//! The assembly backend for native builds.
use super::Affine;
use blstrs::{Bls12, G2Affine, G2Prepared, G2Projective};
use ff::Field;
use group::{prime::PrimeCurveAffine, Curve, Group, GroupEncoding};
use pairing::{MillerLoopResult, MultiMillerLoop};
use std::sync::LazyLock;

pub(crate) use blstrs::{G1Projective as Point, Scalar};

// Tables last for the whole process, so spend more on building them.
pub(super) const WINDOW: usize = 8;

pub(crate) fn hash_to_curve(message: &[u8], dst: &[u8]) -> Point {
    Point::hash_to_curve(message, dst, &[])
}

// Hashing is quick here, so there is no table.
pub(crate) fn message_generator(_: usize) -> Option<Point> {
    None
}

pub(super) fn decompress(bytes: &[u8; 48]) -> Option<Point> {
    let mut encoding = <Point as GroupEncoding>::Repr::default();
    encoding.as_mut().copy_from_slice(bytes);
    Point::from_bytes(&encoding).into()
}

pub(crate) fn scalar_from_bytes(bytes: &[u8; 32]) -> Option<Scalar> {
    Scalar::from_bytes_be(bytes).into()
}

pub(super) fn scalar_bytes(value: &Scalar) -> [u8; 32] {
    value.to_bytes_be()
}

pub(super) fn normalize(points: &[Point]) -> Vec<Affine> {
    if points.is_empty() {
        return Vec::new();
    }
    let points: Vec<_> = points.iter().map(|p| *p.as_ref()).collect();
    let affine = blst::p1_affines::from(points.as_slice());
    let own = |point: &blst::blst_p1_affine| {
        let mut own = Affine::default();
        *own.as_mut() = *point;
        own
    };
    affine.as_slice().iter().map(own).collect()
}

// The negation of the backend branches on the identity, which would show that
// a private digit is zero. The identity has two zero coordinates here.
pub(super) fn negate(point: &Affine) -> Affine {
    Affine::from_raw_unchecked(point.x(), -point.y(), false)
}

// A cube root of unity, (-1 + sqrt(-3)) / 2. The backend exports no name for
// its base field, so take the type from a coordinate.
fn cube_root<F: Field + From<u64>>(_: F) -> F {
    let root = (-F::from(3)).sqrt().expect("the prime is 1 modulo 3");
    (root - F::ONE) * F::from(2).invert().expect("an odd prime")
}

// The image of (x, y) is (beta x, -y) for one of the two cube roots of unity.
pub(super) const TIMES_SQUARE: Option<fn(&Affine) -> Affine> = Some(times_square);

fn times_square(point: &Affine) -> Affine {
    // The first coordinate is beta. This pair is never used as a point.
    static BETA: LazyLock<Affine> = LazyLock::new(|| {
        let base = Affine::generator();
        let expected = (base * Scalar::from(super::CURVE).square()).to_affine();
        let beta = cube_root(base.x());
        let beta = if base.x() * beta == expected.x() {
            beta
        } else {
            beta.square()
        };
        Affine::from_raw_unchecked(beta, beta, false)
    });
    let identity = bool::from(point.is_identity());
    Affine::from_raw_unchecked(point.x() * BETA.x(), -point.y(), identity)
}

pub(super) fn large_sum(points: &[Point], scalars: &[Scalar]) -> Option<Point> {
    (points.len() >= 32).then(|| Point::multi_exp(points, scalars))
}

/// An issuer key in the second source group, never the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key(G2Affine);

impl Key {
    pub(crate) fn of(secret: &Scalar) -> Self {
        Self((G2Projective::generator() * secret).to_affine())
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
    static GENERATOR: LazyLock<G2Prepared> =
        LazyLock::new(|| G2Prepared::from(G2Affine::generator()));
    let points = pairs.iter().map(|(_, a)| a.to_affine());
    let points: Vec<_> = points.chain([(-b).to_affine()]).collect();
    let keys: Vec<_> = pairs.iter().map(|(key, _)| key.0.into()).collect();
    let terms: Vec<_> = points
        .iter()
        .zip(keys.iter().chain([&*GENERATOR]))
        .collect();
    let product = Bls12::multi_miller_loop(&terms);
    product.final_exponentiation().is_identity().into()
}
