//! BLS12-381 arithmetic for the signature and range proofs.
//!
//! Native builds use the assembly backend `blst`. The zkVM guest uses one whose
//! field operations are zkVM instructions. Both produce the same bytes, and the
//! tests compare them.
//!
//! Functions named `secret` take scalars that the holder or the issuer keeps
//! private. Their memory accesses and branches do not depend on a scalar, and
//! a test counts their instructions. All other functions run in variable time
//! and take public values. Only `pairings` also takes the signature of a
//! holder, and it branches on nothing but exceptional points there.
// The guest backend has methods of its own with some of these names.
#[cfg_attr(target_os = "zkvm", allow(unused_imports))]
use group::{prime::PrimeCurveAffine, Curve, Group, GroupEncoding};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::LazyLock;
use subtle::{Choice, ConditionallySelectable, ConstantTimeEq};

#[cfg(any(test, target_os = "zkvm"))]
pub(crate) mod guest;
#[cfg(not(target_os = "zkvm"))]
mod native;
#[cfg(target_os = "zkvm")]
use guest as backend;
#[cfg(not(target_os = "zkvm"))]
use native as backend;

pub(crate) use backend::{
    hash_to_curve, message_generator, pairings, scalar_from_bytes, Key, Scalar,
};
pub(crate) type Point = backend::Point;
pub(crate) const ZERO: Scalar = <Scalar as ff::Field>::ZERO;
pub(crate) const ONE: Scalar = <Scalar as ff::Field>::ONE;
pub(crate) type Affine = <Point as Curve>::AffineRepr;

/// Use the same SHA-256 XMD expansion for scalars and generator seeds.
pub(crate) fn expand_message(input: &[&[u8]], dst: &[u8], out: &mut [u8]) {
    use elliptic_curve::consts::U16;
    use hash2curve::{ExpandMsg, ExpandMsgXmd, Expander};
    use std::num::NonZeroU16;

    let len = u16::try_from(out.len())
        .ok()
        .and_then(NonZeroU16::new)
        .expect("a short nonempty output");
    // The BBS ciphersuite uses a 128-bit security parameter.
    let written =
        <ExpandMsgXmd<sha2::Sha256> as ExpandMsg<U16>>::expand_message(input, &[dst], len)
            .expect("a short output and a nonempty tag")
            .fill_bytes(out)
            .expect("fresh expander");
    assert_eq!(written, out.len());
}

/// Hash to a scalar with `expand_message_xmd` and SHA-256.
pub(crate) fn hash_to_scalar(message: &[u8], dst: &[u8]) -> Scalar {
    let mut wide = [0; 48];
    expand_message(&[message], dst, &mut wide);
    scalar_from_wide(&wide)
}

/// Reduce a 384-bit big-endian integer.
pub(crate) fn scalar_from_wide(wide: &[u8; 48]) -> Scalar {
    let [high, low] = [&wide[..24], &wide[24..]].map(|half| {
        let mut bytes = [0; 32];
        bytes[8..].copy_from_slice(half);
        scalar_from_bytes(&bytes).expect("192 bits fit below the order")
    });
    let mut shift = [0; 32];
    shift[7] = 1;
    high * scalar_from_bytes(&shift).expect("2^192 is below the order") + low
}

/// Big-endian bytes of a scalar.
pub(crate) fn scalar_bytes(value: &Scalar) -> [u8; 32] {
    backend::scalar_bytes(value)
}

/// Decode a point in the prime-order subgroup.
pub(crate) fn decompress(bytes: &[u8; 48]) -> Option<Point> {
    backend::decompress(bytes)
}

fn affine_bytes(point: &Affine) -> [u8; 48] {
    let mut bytes = [0; 48];
    bytes.copy_from_slice(point.to_bytes().as_ref());
    bytes
}

pub(crate) fn compress(point: &Point) -> [u8; 48] {
    affine_bytes(&point.to_affine())
}

/// Append compressed points with one shared field inversion.
pub(crate) fn append(points: &[Point], out: &mut Vec<u8>) {
    out.reserve(48 * points.len());
    for point in backend::normalize(points) {
        out.extend(affine_bytes(&point));
    }
}

// Little-endian bits, extended with zeros to whole words.
fn words(scalar: &Scalar) -> [u64; 5] {
    let bytes = scalar_bytes(scalar);
    std::array::from_fn(|i| match bytes.rchunks_exact(8).nth(i) {
        Some(word) => u64::from_be_bytes(word.try_into().expect("eight bytes")),
        None => 0,
    })
}

// Digits in [-2^(W-1), 2^(W-1)) with the sum of digit * 2^(W i) equal to the
// scalar. The carry is computed without a branch.
fn digits<const W: usize>(scalar: &Scalar) -> impl DoubleEndedIterator<Item = i64> {
    let words = words(scalar);
    let mut carry = 0;
    let mut out = Vec::with_capacity(windows::<W>());
    for i in 0..windows::<W>() {
        let (word, shift) = (i * W / 64, i * W % 64);
        let low = u128::from(words[word]);
        let high = u128::from(words.get(word + 1).copied().unwrap_or(0));
        let value = (((low | high << 64) >> shift) as u64) & ((1 << W) - 1);
        let value = value as i64 + carry;
        carry = (value + (1 << (W - 1))) >> W;
        out.push(value - (carry << W));
    }
    out.into_iter()
}

const fn windows<const W: usize>() -> usize {
    // The order has 255 bits and the last digit absorbs the carry.
    256usize.div_ceil(W)
}

// The multiples 1 to 2^(W-1) of 2^(W i) times a base for each row i.
struct Table<const W: usize>(Vec<Affine>);

impl<const W: usize> Table<W> {
    const ROW: usize = 1 << (W - 1);

    fn new(base: Point, rows: usize) -> Self {
        let mut points = Vec::with_capacity(rows * Self::ROW);
        let mut unit = base;
        for _ in 0..rows {
            let mut multiple = unit;
            for _ in 0..Self::ROW {
                points.push(multiple);
                multiple += unit;
            }
            // The last entry is 2^(W-1) units.
            unit = points[points.len() - 1].double();
        }
        Self(backend::normalize(&points))
    }

    fn row(&self, i: usize) -> &[Affine] {
        &self.0[i * Self::ROW..][..Self::ROW]
    }
}

// Read every entry of the row, whichever one the digit names.
fn select(row: &[Affine], digit: i64) -> Affine {
    let sign = digit >> 63;
    let index = ((digit ^ sign) - sign) as u64;
    let mut found = Affine::identity();
    for (i, entry) in row.iter().enumerate() {
        found.conditional_assign(entry, (i as u64 + 1).ct_eq(&index));
    }
    let negated = backend::negate(&found);
    Affine::conditional_select(&found, &negated, Choice::from((sign & 1) as u8))
}

const SECRET: usize = 5;
const PUBLIC: usize = backend::WINDOW;

/// A base with precomputed multiples for many products.
pub(crate) struct Fixed {
    pub(crate) point: Point,
    secret: LazyLock<Table<SECRET>, Box<dyn FnOnce() -> Table<SECRET> + Send + Sync>>,
    public: LazyLock<Table<PUBLIC>, Box<dyn FnOnce() -> Table<PUBLIC> + Send + Sync>>,
}

impl Fixed {
    pub(crate) fn new(point: Point) -> Self {
        Self {
            point,
            secret: LazyLock::new(Box::new(move || Table::new(point, windows::<SECRET>()))),
            public: LazyLock::new(Box::new(move || Table::new(point, windows::<PUBLIC>()))),
        }
    }

    pub(crate) fn mul_secret(&self, scalar: &Scalar) -> Point {
        let mut sum = Point::identity();
        for (i, digit) in digits::<SECRET>(scalar).enumerate() {
            sum += select(self.secret.row(i), digit);
        }
        sum
    }

    pub(crate) fn mul(&self, scalar: &Scalar) -> Point {
        let mut sum = Point::identity();
        for (i, digit) in digits::<PUBLIC>(scalar).enumerate() {
            add_digit(&mut sum, self.public.row(i), digit);
        }
        sum
    }
}

fn add_digit(sum: &mut Point, row: &[Affine], digit: i64) {
    match digit {
        0 => {}
        1.. => *sum += row[digit as usize - 1],
        _ => *sum -= row[digit.unsigned_abs() as usize - 1],
    }
}

/// A base with a short table for sums of products with private scalars.
pub(crate) struct Term(Table<SECRET>);

impl Term {
    pub(crate) fn new(point: Point) -> Self {
        Self(Table::new(point, 1))
    }
}

/// The sum of the products of `terms` with private scalars.
pub(crate) fn sum_secret<'a>(terms: impl Iterator<Item = (&'a Term, &'a Scalar)>) -> Point {
    let terms: Vec<_> = terms
        .map(|(term, scalar)| (term.0.row(0), digits::<SECRET>(scalar).collect::<Vec<_>>()))
        .collect();
    let mut sum = Point::identity();
    for i in (0..windows::<SECRET>()).rev() {
        for _ in 0..SECRET {
            sum = sum.double();
        }
        for (row, digits) in &terms {
            sum += select(row, digits[i]);
        }
    }
    sum
}

// The absolute value of the curve parameter. An endomorphism multiplies by the
// negative of its square, which splits a scalar into two halves of 128 bits.
const CURVE: u64 = 0xd201_0000_0001_0000;
const SQUARE: u128 = (CURVE as u128).pow(2);

// Signed odd digits below 16 with at least four zeros after each one, for a
// value below 2^256.
fn sparse_digits(words: [u64; 5]) -> Vec<(usize, i8)> {
    let mut digits = Vec::with_capacity(44);
    let mut position = 0;
    let mut carry = 0;
    // A carry past the last bit gives one more digit.
    while position <= 256 {
        let (word, shift) = (position / 64, position % 64);
        let low = u128::from(words[word]);
        let high = u128::from(words.get(word + 1).copied().unwrap_or(0));
        let window = ((low | high << 64) >> shift) as i8 & 31;
        if window & 1 == carry {
            position += 1;
            continue;
        }
        let digit = window + carry;
        carry = i8::from(digit >= 16);
        digits.push((position, digit - 32 * carry));
        position += 5;
    }
    digits
}

fn halves(bytes: &[u8; 32]) -> [[u64; 5]; 2] {
    let [high, low] =
        [&bytes[..16], &bytes[16..]].map(|b| u128::from_be_bytes(b.try_into().expect("half")));
    let (mut rest, mut quotient) = (high, 0u128);
    // The order is below SQUARE^2, so the quotient fits in one word.
    debug_assert!(high < SQUARE);
    for i in (0..128).rev() {
        let overflow = rest >> 127 == 1;
        rest = rest << 1 | (low >> i & 1);
        quotient <<= 1;
        if overflow || rest >= SQUARE {
            rest = rest.wrapping_sub(SQUARE);
            quotient |= 1;
        }
    }
    [rest, quotient].map(|half| [half as u64, (half >> 64) as u64, 0, 0, 0])
}

// The odd multiples 1 to 15 of each point. With the endomorphism, those of its
// image under multiplication by SQUARE follow.
struct Odd(Vec<Affine>);

impl Odd {
    fn new(points: &[Point]) -> Self {
        let mut multiples = Vec::with_capacity(8 * points.len());
        for point in points {
            let twice = point.double();
            let mut multiple = *point;
            for _ in 0..8 {
                multiples.push(multiple);
                multiple += twice;
            }
        }
        let own = backend::normalize(&multiples);
        let Some(times_square) = backend::TIMES_SQUARE else {
            return Self(own);
        };
        let mut all = Vec::with_capacity(2 * own.len());
        for row in own.chunks_exact(8) {
            all.extend(row);
            all.extend(row.iter().map(times_square));
        }
        Self(all)
    }

    fn sum(&self, terms: impl Iterator<Item = (usize, Scalar)>) -> Point {
        let mut schedule = Vec::new();
        let mut plan = |row: usize, value: [u64; 5]| {
            for (position, digit) in sparse_digits(value) {
                if schedule.len() <= position {
                    schedule.resize(position + 1, Vec::new());
                }
                schedule[position].push((8 * row, digit));
            }
        };
        for (index, scalar) in terms {
            if backend::TIMES_SQUARE.is_some() {
                let [own, image] = halves(&scalar_bytes(&scalar));
                plan(2 * index, own);
                plan(2 * index + 1, image);
            } else {
                plan(index, words(&scalar));
            }
        }
        let mut sum = Point::identity();
        for steps in schedule.iter().rev() {
            sum = sum.double();
            for &(row, digit) in steps {
                let entry = self.0[row + usize::from(digit.unsigned_abs() / 2)];
                if digit < 0 {
                    sum -= entry;
                } else {
                    sum += entry;
                }
            }
        }
        sum
    }
}

/// The sum of the products of public points and scalars.
pub(crate) fn sum(points: &[Point], scalars: &[Scalar]) -> Point {
    assert_eq!(points.len(), scalars.len());
    if let Some(sum) = backend::large_sum(points, scalars) {
        return sum;
    }
    Odd::new(points).sum(scalars.iter().copied().enumerate())
}

/// Two products for each public point, sharing its multiples.
pub(crate) fn pairs(points: &[Point], scalars: &[[Scalar; 2]]) -> Vec<[Point; 2]> {
    assert_eq!(points.len(), scalars.len());
    let odd = Odd::new(points);
    let product = |(i, pair): (usize, &[Scalar; 2])| pair.map(|s| odd.sum([(i, s)].into_iter()));
    scalars.iter().enumerate().map(product).collect()
}

/// The JSON form of scalars and points: big-endian hexadecimal text.
pub(crate) mod text {
    use super::*;
    use serde::de::Error as _;

    pub(crate) struct Text<T>(pub(crate) T);

    fn read<'de, const N: usize, D: Deserializer<'de>>(from: D) -> Result<[u8; N], D::Error> {
        let text = std::borrow::Cow::<'de, str>::deserialize(from)?;
        let mut bytes = [0; N];
        hex::decode_to_slice(text.as_ref(), &mut bytes).map_err(D::Error::custom)?;
        Ok(bytes)
    }

    impl Serialize for Text<&Scalar> {
        fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
            to.serialize_str(&hex::encode(scalar_bytes(self.0)))
        }
    }

    impl<'de> Deserialize<'de> for Text<Scalar> {
        fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
            let value = scalar_from_bytes(&read(from)?);
            value.map(Self).ok_or_else(|| D::Error::custom("scalar"))
        }
    }

    impl Serialize for Text<&Point> {
        fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
            to.serialize_str(&hex::encode(compress(self.0)))
        }
    }

    impl<'de> Deserialize<'de> for Text<Point> {
        fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
            let value = decompress(&read(from)?);
            value.map(Self).ok_or_else(|| D::Error::custom("point"))
        }
    }

    /// For `#[serde(with)]` on one scalar or point.
    pub(crate) fn serialize<T, S: Serializer>(value: &T, to: S) -> Result<S::Ok, S::Error>
    where
        for<'a> Text<&'a T>: Serialize,
    {
        Text(value).serialize(to)
    }

    pub(crate) fn deserialize<'de, T, D: Deserializer<'de>>(from: D) -> Result<T, D::Error>
    where
        Text<T>: Deserialize<'de>,
    {
        Text::<T>::deserialize(from).map(|text| text.0)
    }

    /// For `#[serde(with)]` on a list of scalars.
    pub(crate) mod list {
        use super::*;

        pub(crate) fn serialize<S: Serializer>(
            values: &impl AsRef<[Scalar]>,
            to: S,
        ) -> Result<S::Ok, S::Error> {
            to.collect_seq(values.as_ref().iter().map(Text))
        }

        pub(crate) fn deserialize<'de, T: TryFrom<Vec<Scalar>>, D: Deserializer<'de>>(
            from: D,
        ) -> Result<T, D::Error> {
            let values = Vec::<Text<Scalar>>::deserialize(from)?;
            let values: Vec<_> = values.into_iter().map(|text| text.0).collect();
            T::try_from(values).map_err(|_| D::Error::custom("number of scalars"))
        }
    }
}

#[cfg(test)]
mod tests;
