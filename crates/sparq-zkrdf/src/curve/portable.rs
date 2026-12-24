//! The portable backend for the zkVM guest.
use bls12_381_plus::{fp::Fp, G1Affine, G2Affine, G2Projective};
use elliptic_curve::hash2curve::ExpandMsgXmd;

pub(crate) use bls12_381_plus::{G1Projective as Point, Scalar};

// A guest checks few ranges, so keep the tables small.
#[cfg_attr(not(target_os = "zkvm"), expect(dead_code))]
pub(super) const WINDOW: usize = 6;

pub(crate) fn hash_to_curve(message: &[u8], dst: &[u8]) -> Point {
    Point::hash::<ExpandMsgXmd<sha2::Sha256>>(message, dst)
}

pub(crate) fn scalar_from_bytes(bytes: &[u8; 32]) -> Option<Scalar> {
    Scalar::from_be_bytes(bytes).into()
}

pub(super) fn scalar_bytes(value: &Scalar) -> [u8; 32] {
    value.to_be_bytes()
}

pub(super) fn normalize(points: &[Point]) -> Vec<G1Affine> {
    let mut affine = vec![G1Affine::identity(); points.len()];
    // The empty product has no inverse in this backend.
    if !points.is_empty() {
        Point::batch_normalize(points, &mut affine);
    }
    affine
}

// A cube root of unity in Montgomery form. The backend keeps its copy private.
const BETA: Fp = Fp::from_raw_unchecked([
    0x30f1_361b_798a_64e8,
    0xf3b8_ddab_7ece_5a2a,
    0x16a8_ca3a_c615_77f7,
    0xc26a_2ff8_74fd_029b,
    0x3636_b766_6070_1c6e,
    0x051b_a4ab_241b_6160,
]);

// The image of (x, y) is (beta x, -y).
pub(super) fn times_square(point: &G1Affine) -> G1Affine {
    if bool::from(point.is_identity()) {
        return *point;
    }
    let mut bytes = (-point).to_uncompressed();
    let x = bytes[..48].try_into().expect("48 bytes");
    let x = Fp::from_bytes(x).expect("canonical coordinate") * BETA;
    bytes[..48].copy_from_slice(&x.to_bytes());
    G1Affine::from_uncompressed_unchecked(&bytes).expect("coordinates on the curve")
}

pub(super) fn large_sum(_: &[Point], _: &[Scalar]) -> Option<Point> {
    None
}

/// An issuer key in the second source group, never the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key(G2Affine);

impl Key {
    pub(crate) fn of(secret: &Scalar) -> Self {
        Self((G2Projective::GENERATOR * secret).into())
    }

    pub(crate) fn from_bytes(bytes: &[u8; 96]) -> Option<Self> {
        let key = Option::<G2Affine>::from(G2Affine::from_compressed(bytes))?;
        (!bool::from(key.is_identity())).then_some(Self(key))
    }

    pub(crate) fn to_bytes(self) -> [u8; 96] {
        self.0.to_compressed()
    }

    /// Whether e(a, key) equals e(b, generator).
    #[cfg(not(target_os = "zkvm"))]
    pub(crate) fn pairs(self, a: &Point, b: &Point) -> bool {
        use bls12_381_plus::pairing;
        pairing(&a.into(), &self.0) == pairing(&b.into(), &G2Affine::generator())
    }

    /// Whether e(a, key) equals e(b, generator).
    #[cfg(target_os = "zkvm")]
    pub(crate) fn pairs(self, a: &Point, b: &Point) -> bool {
        // Cross the backend boundary at the pairing equation only.
        use bls12_381::{pairing, G1Affine, G2Affine};
        let (Some(a), Some(b), Some(key)) = (
            Option::from(G1Affine::from_compressed(&a.to_compressed())),
            Option::from(G1Affine::from_compressed(&b.to_compressed())),
            Option::from(G2Affine::from_compressed(&self.to_bytes())),
        ) else {
            return false;
        };
        pairing(&a, &key) == pairing(&b, &G2Affine::generator())
    }
}
