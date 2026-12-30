//! Replicated secret sharing among three parties, over the scalar field and
//! over bits. A value is the sum of three components. Party `i` holds the
//! components `i` and `i + 1`, so any two parties hold all three and one party
//! learns nothing.
//!
//! The protocols keep one party that follows them from learning anything. A
//! party that sends wrong messages can spoil the result, which the check of
//! all constraints and the final proof verification then refuse.
use super::link::Link;
use crate::{Error, Result};
use ark_bn254::{Fr, G1Affine, G1Projective};
use ark_ec::{AffineRepr, CurveGroup};
use ark_ff::{AdditiveGroup, BigInteger, Field, PrimeField};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use zeroize::{Zeroize, Zeroizing};

/// The components `i` and `i + 1` of a field element.
pub(super) type Share = [Fr; 2];
pub(super) type Shares = Secret<Share>;
/// A list that is cleared when it is dropped.
pub(super) type Secret<T> = Zeroizing<Vec<T>>;
/// The same for 256 separate bits, with exclusive or as the sum.
type Bits = [[u64; 4]; 2];

pub(super) fn secret<T: Zeroize>(values: impl Iterator<Item = T>) -> Secret<T> {
    // A growing vector would leave copies behind.
    let mut out = Zeroizing::new(Vec::with_capacity(values.size_hint().1.unwrap_or(0)));
    out.extend(values);
    out
}

/// What one party sent and how often it waited for the others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    pub rounds: usize,
    pub bytes: usize,
}

/// A stream of random values from one seed.
pub(super) struct Stream(<Shake256 as ExtendableOutput>::Reader);
impl Stream {
    pub fn new(seed: &[u8; 32], label: &[u8]) -> Self {
        let mut xof = Shake256::default();
        xof.update(b"sparq/exact-g16/joint/v1");
        xof.update(&(label.len() as u64).to_be_bytes());
        xof.update(label);
        xof.update(seed);
        Self(xof.finalize_xof())
    }
    pub fn bytes(&mut self) -> [u8; 32] {
        let mut out = [0; 32];
        self.0.read(&mut out);
        out
    }
    /// Uniform, by rejection. Every holder of the seed rejects alike.
    pub fn field<F: PrimeField>(&mut self) -> F {
        let mut bytes = Zeroizing::new([0u8; 32]);
        loop {
            self.0.read(&mut *bytes);
            if let Some(v) = F::from_random_bytes(&*bytes) {
                return v;
            }
        }
    }
    fn words(&mut self) -> [u64; 4] {
        std::array::from_fn(|_| {
            let mut word = [0u8; 8];
            self.0.read(&mut word);
            u64::from_le_bytes(word)
        })
    }
}

pub(super) struct Party<'a> {
    pub id: usize,
    link: &'a mut dyn Link,
    // The stream `j` is known to the parties that hold component `j`.
    seeds: [Stream; 2],
    pub traffic: Traffic,
}

fn to_bytes<T: CanonicalSerialize>(values: &[T]) -> Vec<u8> {
    let size = values.iter().map(|v| v.compressed_size()).sum();
    let mut out = Vec::with_capacity(size);
    for v in values {
        v.serialize_compressed(&mut out).expect("vector");
    }
    out
}
pub(super) fn from_bytes<T: CanonicalSerialize + CanonicalDeserialize>(
    bytes: &[u8],
    n: usize,
) -> Result<Vec<T>> {
    let mut rest = bytes;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(T::deserialize_compressed(&mut rest).map_err(|_| Error::Peer)?);
    }
    if !rest.is_empty() {
        return Err(Error::Peer);
    }
    Ok(out)
}

impl<'a> Party<'a> {
    /// Agree on the seeds and on common random bytes. Every party must bring
    /// the same tag, which covers the request and the order of the slots.
    ///
    /// `held` are digests of the two components that this party received from
    /// the holders. Each goes only to the other party that has the component,
    /// and a difference stops both before they compute anything.
    pub fn join(
        id: usize,
        link: &'a mut dyn Link,
        tag: &[u8; 32],
        held: [[u8; 32]; 2],
    ) -> Result<(Self, [u8; 32])> {
        use rand::{rngs::OsRng, RngCore};
        let mut fresh = Zeroizing::new([0u8; 64]);
        OsRng
            .try_fill_bytes(&mut *fresh)
            .map_err(|_| Error::Proof)?;
        let (seed, coin) = fresh.split_at(32);
        let (next, prev) = ((id + 1) % 3, (id + 2) % 3);
        link.send(next, [tag.as_slice(), coin, &held[1]].concat())?;
        link.send(prev, [tag.as_slice(), coin, &held[0], seed].concat())?;
        let mut coins = [[0u8; 32]; 3];
        coins[id].copy_from_slice(coin);
        let mut theirs = Zeroizing::new([0u8; 32]);
        for (from, held, width) in [(next, held[1], 128), (prev, held[0], 96)] {
            let message = Zeroizing::new(link.receive(from)?);
            if message.len() != width || message[..32] != tag[..] || message[64..96] != held {
                return Err(Error::Peer);
            }
            coins[from].copy_from_slice(&message[32..64]);
            if from == next {
                theirs.copy_from_slice(&message[96..]);
            }
        }
        let own: &[u8; 32] = seed.try_into().expect("seed width");
        let common = Stream::new(tag, &coins.concat()).bytes();
        // The common bytes cover the tag and are new if any party's are.
        let label = [b"party".as_slice(), &common].concat();
        let party = Self {
            id,
            link,
            seeds: [own, &theirs].map(|s| Stream::new(s, &label)),
            traffic: Traffic {
                rounds: 1,
                bytes: 224,
            },
        };
        Ok((party, common))
    }

    fn next(&self) -> usize {
        (self.id + 1) % 3
    }
    fn prev(&self) -> usize {
        (self.id + 2) % 3
    }
    fn send(&mut self, to: usize, message: Vec<u8>) -> Result<()> {
        self.traffic.bytes += message.len();
        self.link.send(to, message)
    }
    fn receive(&mut self, from: usize) -> Result<Secret<u8>> {
        self.link.receive(from).map(Zeroizing::new)
    }

    /// A value that all parties know.
    pub fn public(&self, v: Fr) -> Share {
        [
            if self.id == 0 { v } else { Fr::ZERO },
            if self.id == 2 { v } else { Fr::ZERO },
        ]
    }
    pub fn random(&mut self) -> Share {
        [self.seeds[0].field(), self.seeds[1].field()]
    }
    // Three such values, one per party, add up to zero.
    fn zero(&mut self) -> Fr {
        self.seeds[0].field::<Fr>() - self.seeds[1].field::<Fr>()
    }

    /// Turn one summand per party into replicated components.
    pub fn reshare(&mut self, mut own: Secret<Fr>) -> Result<Shares> {
        if own.is_empty() {
            return Ok(Shares::default());
        }
        for v in own.iter_mut() {
            *v += self.zero();
        }
        let (next, prev) = (self.next(), self.prev());
        self.send(prev, to_bytes(&own))?;
        self.traffic.rounds += 1;
        let theirs = Zeroizing::new(from_bytes(&self.receive(next)?, own.len())?);
        Ok(secret(own.iter().zip(&*theirs).map(|(a, b)| [*a, *b])))
    }
    /// This party's summand of a product.
    pub fn cross(x: &Share, y: &Share) -> Fr {
        x[0] * (y[0] + y[1]) + x[1] * y[0]
    }
    pub fn multiply(&mut self, pairs: &[(Share, Share)]) -> Result<Shares> {
        self.reshare(secret(pairs.iter().map(|(x, y)| Self::cross(x, y))))
    }

    /// All partial results of runs of steps `x -> u * x + v`. Each run lists
    /// `[u, v]` per step, but the first entry holds the start value as `v`.
    /// Takes two rounds per doubling of the longest run.
    pub fn run(&mut self, runs: &[Secret<[Share; 2]>]) -> Result<Vec<Shares>> {
        if runs.iter().all(|r| r.len() < 2) {
            let starts = runs.iter().map(|r| secret(r.iter().map(|step| step[1])));
            return Ok(starts.collect());
        }
        // Join steps in pairs, solve the shorter runs, then fill the gaps.
        let steps = runs.iter().map(|r| r.len()).sum();
        let mut pairs = Zeroizing::new(Vec::with_capacity(steps));
        for run in runs {
            for (i, two) in run.chunks_exact(2).enumerate() {
                pairs.push((two[1][0], two[0][1]));
                if i > 0 {
                    pairs.push((two[1][0], two[0][0]));
                }
            }
        }
        let products = self.multiply(&pairs)?;
        let mut products = products.iter();
        let mut take = || products.next().copied().unwrap_or_default();
        let halves: Vec<Secret<[Share; 2]>> = runs
            .iter()
            .map(|run| {
                let joined = run.chunks_exact(2).enumerate().map(|(i, two)| {
                    let v = sum(&take(), &two[1][1]);
                    let u = if i > 0 { take() } else { Share::default() };
                    [u, v]
                });
                secret(joined)
            })
            .collect();
        let solved = self.run(&halves)?;
        let mut pairs = Zeroizing::new(Vec::with_capacity(steps));
        for (run, done) in runs.iter().zip(&solved) {
            let gaps = run.iter().skip(2).step_by(2);
            pairs.extend(gaps.zip(done.iter()).map(|(step, x)| (step[0], *x)));
        }
        let products = self.multiply(&pairs)?;
        let mut products = products.iter();
        Ok(runs
            .iter()
            .zip(solved)
            .map(|(run, done)| {
                let value = |(i, step): (usize, &[Share; 2])| match i {
                    0 => step[1],
                    i if i % 2 == 1 => done[i / 2],
                    _ => sum(products.next().expect("one per gap"), &step[1]),
                };
                secret(run.iter().enumerate().map(value))
            })
            .collect())
    }

    /// Reveal shared values to all three parties.
    pub fn open(&mut self, shares: &[Share]) -> Result<Vec<Fr>> {
        let own: Vec<Fr> = shares.iter().map(|s| s[0]).collect();
        let (next, prev) = (self.next(), self.prev());
        self.send(next, to_bytes(&own))?;
        self.traffic.rounds += 1;
        let missing: Vec<Fr> = from_bytes(&self.receive(prev)?, own.len())?;
        Ok(shares
            .iter()
            .zip(missing)
            .map(|(s, m)| s[0] + s[1] + m)
            .collect())
    }
    /// Reveal the sums of one summand per party, and nothing else about them.
    pub fn open_sums(&mut self, mut own: Secret<Fr>) -> Result<Vec<Fr>> {
        for v in own.iter_mut() {
            *v += self.zero();
        }
        let mut total = own.to_vec();
        for message in self.broadcast(to_bytes(&own))? {
            let theirs: Vec<Fr> = from_bytes(&message, own.len())?;
            for (v, w) in total.iter_mut().zip(theirs) {
                *v += w;
            }
        }
        Ok(total)
    }
    /// The same for one group element.
    pub fn open_point(&mut self, own: G1Projective) -> Result<G1Projective> {
        let mut total = own + G1Affine::generator() * self.zero();
        for message in self.broadcast(to_bytes(&[total.into_affine()]))? {
            let [theirs] = from_bytes::<G1Affine>(&message, 1)?[..] else {
                return Err(Error::Peer);
            };
            total += theirs;
        }
        Ok(total)
    }
    /// Send one message to both other parties and return theirs.
    pub fn broadcast(&mut self, message: Vec<u8>) -> Result<[Vec<u8>; 2]> {
        let (next, prev) = (self.next(), self.prev());
        self.send(next, message.clone())?;
        self.send(prev, message)?;
        self.traffic.rounds += 1;
        Ok([self.link.receive(next)?, self.link.receive(prev)?])
    }

    // Values that party 0 knows, as sums of the components 0 and 1.
    fn deal(&mut self, n: usize, known: impl Fn(usize) -> Fr) -> Result<Shares> {
        self.traffic.rounds += 1;
        match self.id {
            0 => {
                let own: Shares = secret((0..n).map(|i| {
                    let r = self.seeds[0].field();
                    [r, known(i) - r]
                }));
                let rest = secret(own.iter().map(|s| s[1]));
                self.send(1, to_bytes(&rest))?;
                Ok(own)
            }
            1 => {
                let own = Zeroizing::new(from_bytes(&self.receive(0)?, n)?);
                Ok(secret(own.iter().map(|v| [*v, Fr::ZERO])))
            }
            _ => Ok(secret((0..n).map(|_| [Fr::ZERO, self.seeds[1].field()]))),
        }
    }
    fn deal_bits(&mut self, n: usize, known: impl Fn(usize) -> [u64; 4]) -> Result<Secret<Bits>> {
        self.traffic.rounds += 1;
        match self.id {
            0 => {
                let own: Secret<Bits> = secret((0..n).map(|i| {
                    let r = self.seeds[0].words();
                    [r, xor(&known(i), &r)]
                }));
                let rest = secret(own.iter().map(|s| s[1]));
                self.send(1, words_to_bytes(&rest, 4))?;
                Ok(own)
            }
            1 => {
                let own = words_from_bytes(&self.receive(0)?, n, 4)?;
                Ok(secret(own.iter().map(|v| [*v, [0; 4]])))
            }
            _ => Ok(secret((0..n).map(|_| [[0; 4], self.seeds[1].words()]))),
        }
    }
    // Conjunction of the low `64 * width` bits.
    fn and(&mut self, pairs: &[(Bits, Bits)], width: usize) -> Result<Secret<Bits>> {
        let own = secret(pairs.iter().map(|(x, y)| {
            let mask = xor(&self.seeds[0].words(), &self.seeds[1].words());
            std::array::from_fn(|k| {
                if k < width {
                    (x[0][k] & (y[0][k] ^ y[1][k])) ^ (x[1][k] & y[0][k]) ^ mask[k]
                } else {
                    0
                }
            })
        }));
        let (next, prev) = (self.next(), self.prev());
        self.send(prev, words_to_bytes(&own, width))?;
        self.traffic.rounds += 1;
        let theirs = words_from_bytes(&self.receive(next)?, own.len(), width)?;
        Ok(secret(own.iter().zip(&*theirs).map(|(a, b)| [*a, *b])))
    }
    /// Field shares of single bits. `bits` lists a word and a position.
    fn lift(&mut self, words: &[Bits], bits: &[(usize, usize)]) -> Result<Shares> {
        let at = |j: usize, i: usize| {
            let (word, k) = bits[i];
            words[word][j][k / 64] >> (k % 64) & 1
        };
        // A bit is the exclusive or of c, which party 0 knows, and of
        // component 2, which the other two know.
        let c = self.deal(bits.len(), |i| Fr::from(at(0, i) ^ at(1, i)))?;
        let id = self.id;
        let pairs = secret(c.iter().enumerate().map(|(i, c)| {
            let d = match id {
                0 => [Fr::ZERO; 2],
                1 => [Fr::ZERO, at(1, i).into()],
                _ => [at(0, i).into(), Fr::ZERO],
            };
            (*c, d)
        }));
        let both = self.multiply(&pairs)?;
        let bit = |((c, d), cd): (&(Share, Share), &Share)| {
            std::array::from_fn(|j| c[j] + d[j] - cd[j].double())
        };
        Ok(secret(pairs.iter().zip(both.iter()).map(bit)))
    }
    // Component 2 is known to the parties 1 and 2, the rest to party 0.
    fn halves(&self, x: &Share) -> Fr {
        match self.id {
            0 => x[0] + x[1],
            1 => x[1],
            _ => x[0],
        }
    }
    fn second(&self, v: [u64; 4]) -> Bits {
        match self.id {
            0 => [[0; 4]; 2],
            1 => [[0; 4], v],
            _ => [v, [0; 4]],
        }
    }

    /// The pairs of the nonzero rule: whether each value differs from zero,
    /// and its inverse, or one for zero.
    pub fn nonzero(&mut self, values: &[Share]) -> Result<Secret<[Share; 2]>> {
        // x = u + v is zero exactly if every bit of u equals that of -v.
        let half = secret(values.iter().map(|x| self.halves(x)));
        let u = self.deal_bits(half.len(), |i| half[i].into_bigint().0)?;
        let mut same = secret(u.iter().zip(&*half).map(|(u, &v)| {
            let v = if self.id == 0 {
                [0; 4]
            } else {
                (-v).into_bigint().0
            };
            add(u, &self.second(v.map(|w| !w)))
        }));
        for shift in [128, 64, 32, 16, 8, 4, 2, 1] {
            let pairs = secret(same.iter().map(|x| (*x, x.map(|c| right(&c, shift)))));
            same = self.and(&pairs, if shift == 128 { 2 } else { 1 })?;
        }
        let bits: Vec<_> = (0..same.len()).map(|i| (i, 0)).collect();
        let zero = self.lift(&same, &bits)?;
        // Open x * r for a random r. The value has no zero after the shift.
        let masks = secret(values.iter().map(|_| self.random()));
        let shifted = values.iter().zip(&*zero).map(|(x, z)| sum(x, z));
        let products = secret(shifted.zip(&*masks).map(|(x, r)| Self::cross(&x, r)));
        let one = self.public(Fr::ONE);
        let mut out = secret(zero.iter().zip(&*masks).map(|(z, r)| {
            let nonzero = [one[0] - z[0], one[1] - z[1]];
            [nonzero, *r]
        }));
        for (pair, p) in out.iter_mut().zip(self.open_sums(products)?) {
            let k = p.inverse().ok_or(Error::Proof)?;
            pair[1] = pair[1].map(|r| r * k);
        }
        Ok(out)
    }

    /// The low bits of each value, taken as an integer below the modulus.
    pub fn decompose(&mut self, values: &[(Share, usize)]) -> Result<Vec<Shares>> {
        // x = u + v, or u + v - p if that is not negative. Adding 2^256 - p
        // to v shows this as a carry out of the top bit.
        let half = secret(values.iter().map(|(x, _)| self.halves(x)));
        let u = self.deal_bits(half.len(), |i| half[i].into_bigint().0)?;
        let mut sums = Zeroizing::new(Vec::with_capacity(2 * half.len()));
        for (u, &v) in u.iter().zip(&*half) {
            let mut v = v.into_bigint();
            sums.push((*u, self.second(v.0)));
            let mut wrap = Fr::MODULUS;
            wrap.0 = wrap.0.map(|w| !w);
            wrap.add_with_carry(&1u64.into());
            v.add_with_carry(&wrap);
            sums.push((*u, self.second(v.0)));
        }
        let half_sums = secret(sums.iter().map(|(a, b)| add(a, b)));
        // Prefix computation of the carries.
        let mut p = half_sums.clone();
        let mut g = self.and(&sums, 4)?;
        for shift in [1, 2, 4, 8, 16, 32, 64, 128] {
            let n = p.len();
            let pairs = secret((0..2 * n).map(|i| {
                let (p, other) = (p[i % n], if i < n { g[i] } else { p[i - n] });
                (p, other.map(|c| left(&c, shift)))
            }));
            let both = self.and(&pairs, 4)?;
            for i in 0..n {
                g[i] = add(&g[i], &both[i]);
                p[i] = both[n + i];
            }
        }
        let total = secret(half_sums.iter().zip(&*g).map(|(h, g)| {
            let carries = g.map(|c| left(&c, 1));
            add(h, &carries)
        }));
        let choices = total.chunks_exact(2).zip(g.chunks_exact(2));
        let choices = secret(choices.map(|(t, g)| {
            let carry = g[1].map(|c| [0u64.wrapping_sub(c[3] >> 63); 4]);
            (carry, add(&t[0], &t[1]))
        }));
        let chosen = self.and(&choices, 4)?;
        let chosen = chosen.iter().zip(total.chunks_exact(2));
        let chosen = secret(chosen.map(|(d, t)| add(d, &t[0])));
        let bits: Vec<_> = values
            .iter()
            .enumerate()
            .flat_map(|(i, (_, n))| (0..*n).map(move |k| (i, k)))
            .collect();
        let lifted = self.lift(&chosen, &bits)?;
        let mut rest = lifted.iter().copied();
        let sized = values.iter().map(|(_, n)| secret(rest.by_ref().take(*n)));
        Ok(sized.collect())
    }
}

pub(super) fn sum(a: &Share, b: &Share) -> Share {
    [a[0] + b[0], a[1] + b[1]]
}
fn xor(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    std::array::from_fn(|k| a[k] ^ b[k])
}
fn add(a: &Bits, b: &Bits) -> Bits {
    [xor(&a[0], &b[0]), xor(&a[1], &b[1])]
}
fn left(a: &[u64; 4], shift: usize) -> [u64; 4] {
    let mut x = ark_ff::BigInt(*a);
    x <<= shift as u32;
    x.0
}
fn right(a: &[u64; 4], shift: usize) -> [u64; 4] {
    let mut x = ark_ff::BigInt(*a);
    x >>= shift as u32;
    x.0
}
fn words_to_bytes(values: &[[u64; 4]], width: usize) -> Vec<u8> {
    values
        .iter()
        .flat_map(|v| &v[..width])
        .flat_map(|w| w.to_le_bytes())
        .collect()
}
fn words_from_bytes(bytes: &[u8], n: usize, width: usize) -> Result<Secret<[u64; 4]>> {
    if bytes.len() != 8 * n * width {
        return Err(Error::Peer);
    }
    Ok(secret(bytes.chunks_exact(8 * width).map(|v| {
        let mut out = [0; 4];
        for (w, b) in out.iter_mut().zip(v.chunks_exact(8)) {
            *w = u64::from_le_bytes(b.try_into().expect("word"));
        }
        out
    })))
}

#[cfg(test)]
mod tests;
