//! The first group in affine coordinates, with the curve operations of the
//! zkVM, whose results are checked to be reduced. Coordinates are therefore
//! always reduced, and comparisons of their words are exact.
use super::field::Fp;
use super::raw::{self, Limbs};

/// The absolute value of the curve parameter x, which is negative.
const X: u64 = 0xd201_0000_0001_0000;

// A cube root of unity with (beta x, y) = -[x^2] (x, y) on the group.
#[rustfmt::skip]
const BETA: Fp = Fp::from_limbs([0xfffe_fffe, 0x2e01_ffff, 0x620a_0002, 0xde17_d813, 0xe6f8_9688, 0xddb3_a93b, 0x6a0f_77ea, 0xba69_c607, 0xdf76_ce51, 0x5f19_672f, 0x0000_0000, 0x0000_0000]);

/// A point of the curve y^2 = x^3 + 4, or the identity as None.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Affine(Option<[Limbs; 2]>);

impl Affine {
    pub(crate) const IDENTITY: Self = Self(None);

    pub(crate) fn coordinates(&self) -> Option<[Fp; 2]> {
        self.0.map(|[x, y]| [Fp(x), Fp(y)])
    }

    /// Big-endian x and y, or None for the identity.
    pub(crate) fn to_uncompressed(self) -> Option<[u8; 96]> {
        let [x, y] = self.0?;
        let mut bytes = [0; 96];
        bytes[..48].copy_from_slice(&Fp(x).canonical().to_bytes());
        bytes[48..].copy_from_slice(&Fp(y).canonical().to_bytes());
        Some(bytes)
    }

    /// A point from reduced coordinates on the curve. Callers check both.
    fn from_coordinates(x: &Fp, y: &Fp) -> Self {
        Self(Some([x.canonical().limbs(), y.canonical().limbs()]))
    }

    /// Big-endian x and y, unchecked but for the range of each coordinate.
    pub(crate) fn from_uncompressed_unchecked(bytes: &[u8; 96]) -> Option<Self> {
        let x = Fp::from_bytes(bytes[..48].try_into().expect("48 bytes"))?;
        let y = Fp::from_bytes(bytes[48..].try_into().expect("48 bytes"))?;
        Some(Self::from_coordinates(&x, &y))
    }

    pub(crate) fn neg(&self) -> Self {
        Self(self.0.map(|[x, y]| [x, Fp(y).neg().canonical().limbs()]))
    }

    pub(crate) fn double(&self) -> Self {
        match self.0 {
            Some(p) if p[1] != [0; 12] => {
                let mut out = [[0; 12]; 2];
                raw::g1_double(&p, &mut out);
                Self(Some(out))
            }
            _ => Self::IDENTITY,
        }
    }

    // The exceptional cases are the identity, equal points and opposite
    // points.
    pub(crate) fn add(&self, other: &Self) -> Self {
        let (Some(p), Some(q)) = (self.0, other.0) else {
            return Self(self.0.or(other.0));
        };
        if p[0] == q[0] {
            return if p[1] == q[1] {
                self.double()
            } else {
                Self::IDENTITY
            };
        }
        let mut out = [[0; 12]; 2];
        raw::g1_add(&p, &q, &mut out);
        Self(Some(out))
    }

    /// The product with x^2, (beta x, -y).
    fn times_square(&self) -> Self {
        Self(self.0.map(|[x, y]| {
            let x = Fp(x).mul(&BETA).canonical().limbs();
            [x, Fp(y).neg().canonical().limbs()]
        }))
    }

    fn times_x(&self) -> Self {
        let mut t = *self;
        for i in (0..63).rev() {
            t = t.double();
            if X >> i & 1 == 1 {
                t = t.add(self);
            }
        }
        t
    }

    /// Whether the point is in the group of prime order: (beta x, y) =
    /// -[x^2] P, the test of Scott, "A note on group membership tests for G1,
    /// G2 and GT on BLS pairing-friendly curves", ePrint 2021/1130, section 6,
    /// which El Housni, Guillevic and Piellard prove complete for this curve
    /// in "Co-factor clearing and subgroup membership testing on
    /// pairing-friendly curves", ePrint 2022/352.
    fn in_group(&self) -> bool {
        self.times_x().times_x() == self.times_square()
    }

    /// A compressed point, with the checks of `bls12_381`: the flags of
    /// compression, identity and the larger y, a reduced x, and the group.
    pub(crate) fn decompress(bytes: &[u8; 48]) -> Option<Self> {
        let flags = bytes[0] >> 5;
        let mut x = *bytes;
        x[0] &= 0x1f;
        match flags {
            0b110 => (x == [0; 48]).then_some(Self::IDENTITY),
            0b100 | 0b101 => {
                let x = Fp::from_bytes(&x)?;
                let mut y = x.mul(&x).mul(&x).add(&Fp::from_small(4)).sqrt()?;
                if y.canonical().is_large() != (flags & 1 == 1) {
                    y = y.neg();
                }
                let point = Self::from_coordinates(&x, &y);
                point.in_group().then_some(point)
            }
            _ => None,
        }
    }
}

/// The sum of the products, with odd digits below 16 at sparse positions and
/// the endomorphism for the upper half of each scalar.
pub(crate) fn sum(terms: &[(Affine, [[u64; 5]; 2])]) -> Affine {
    let mut rows = Vec::with_capacity(2 * terms.len());
    let mut schedule: Vec<Vec<(usize, i8)>> = Vec::new();
    for (point, halves) in terms {
        let twice = point.double();
        let mut row = [*point; 8];
        for i in 1..8 {
            row[i] = row[i - 1].add(&twice);
        }
        let image = row.map(|p| p.times_square());
        for (row, half) in [row, image].into_iter().zip(halves) {
            for (position, digit) in super::super::sparse_digits(*half) {
                if schedule.len() <= position {
                    schedule.resize(position + 1, Vec::new());
                }
                schedule[position].push((rows.len(), digit));
            }
            rows.push(row);
        }
    }
    let mut total = Affine::IDENTITY;
    for steps in schedule.iter().rev() {
        total = total.double();
        for &(row, digit) in steps {
            let entry = rows[row][usize::from(digit.unsigned_abs() / 2)];
            let entry = if digit < 0 { entry.neg() } else { entry };
            total = total.add(&entry);
        }
    }
    total
}
