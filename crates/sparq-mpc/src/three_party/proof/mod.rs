//! Distributed proof of a single inner product. V1 knows P and Z1,
//! V2 knows Q and Z2. The prover has both views. The verifiers never
//! exchange anything until the last, padded, scalar check.

mod batch;
mod field;
#[cfg(test)]
mod reference;

use chacha20::rand_core::SeedableRng;
use chacha20::ChaCha20Rng;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::math::{Stream, CHUNK};
use crate::partial::MpcError;
#[cfg(test)]
pub(crate) use batch::batch_values;
pub(crate) use batch::{Batches, Schedule};
pub(crate) use field::{product, Binary, Element, Prime, PrimeSum};

pub(crate) type Hash = [u64; 4];

/// Hash length-delimited word strings in wire byte order.
#[derive(Clone)]
pub(crate) struct Hashing(Sha256);

impl Hashing {
    pub(crate) fn new(domain: &[u8]) -> Self {
        let mut h = Sha256::new();
        h.update(b"sparq-mpc/three-party-checked/1\0");
        h.update(domain);
        h.update([0]);
        Self(h)
    }

    pub(crate) fn append(&mut self, words: &[u64]) {
        self.0.update((words.len() as u64).to_le_bytes());
        let mut bytes = [0; 1024];
        for chunk in words.chunks(128) {
            for (w, b) in chunk.iter().zip(bytes.chunks_exact_mut(8)) {
                b.copy_from_slice(&w.to_le_bytes());
            }
            self.0.update(&bytes[..chunk.len() * 8]);
        }
    }

    pub(crate) fn finish(self) -> Hash {
        let out = self.0.finalize();
        std::array::from_fn(|i| u64::from_le_bytes(out[8 * i..][..8].try_into().unwrap()))
    }
}

pub(crate) fn hash(domain: &[u8], strings: &[&[u64]]) -> Hash {
    let mut h = Hashing::new(domain);
    for s in strings {
        h.append(s);
    }
    h.finish()
}

fn bytes(key: Hash) -> [u8; 32] {
    std::array::from_fn(|i| key[i / 8].to_le_bytes()[i % 8])
}

/// Bind both directions of each link before drawing any coefficients.
pub(crate) fn binding<F: Element>(
    plan: &Hash,
    commitments: &[u64],
    prover: usize,
    links: &[Hash; 2],
) -> Hash {
    let mut h = Hashing::new(b"statement");
    h.append(plan);
    h.append(commitments);
    h.0.update(F::NAME);
    h.append(&[prover as u64]);
    h.append(&links[0]);
    h.append(&links[1]);
    h.finish()
}

pub(crate) fn coefficients(key: Hash) -> Stream {
    Stream::public(bytes(key))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum View {
    Prover,
    First,
    Second,
}

impl View {
    #[inline]
    pub(crate) fn sees(self, side: usize) -> bool {
        match self {
            Self::Prover => true,
            Self::First => side == 0,
            Self::Second => side == 1,
        }
    }
}

/// The two sides of ⟨P,Q⟩ = Z1 + Z2. A verifier only builds its half.
struct Statement<F> {
    pub(crate) view: View,
    pub(crate) vectors: [Vec<F>; 2],
}

impl<F: Element> Statement<F> {
    pub(crate) fn new(view: View) -> Self {
        Self {
            view,
            vectors: Default::default(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.vectors[usize::from(self.view == View::Second)].len()
    }

    fn pad(&mut self, coins: &mut [Stream; 2]) {
        for (i, stream) in coins.iter_mut().enumerate() {
            if self.view.sees(i) {
                let mut pads = [F::default(); 2];
                pads[i] = F::draw(stream, 1)[0];
                self.vectors[i].extend(pads);
            }
        }
    }

    /// For k=2 the two non-central coefficients are the cross products.
    fn crosses(&self, n: usize) -> [F; 2] {
        let [p, q] = self.vectors.each_ref().map(|v| &v[..n]);
        let h = n.div_ceil(2);
        let term = |j: usize| {
            let i = j * CHUNK;
            let end = (i + CHUNK).min(n - h);
            [
                F::dot(&p[i..end], &q[h + i..h + end]),
                F::dot(&p[h + i..h + end], &q[i..end]),
            ]
        };
        if n <= 8 * CHUNK {
            return [F::dot(&p[..n - h], &q[h..]), F::dot(&p[h..], &q[..n - h])];
        }
        (0..(n - h).div_ceil(CHUNK))
            .into_par_iter()
            .map(term)
            .reduce(|| [F::default(); 2], add_pair)
    }

    /// When the length admits four quarters, evaluate this fold and
    /// take the next two cross products while its output is still hot.
    /// Each task touches the same offsets in all four quarters.
    fn fold_and_cross(&mut self, n: usize, r: F) -> [F; 2] {
        let m = n / 4;
        let [p, q] = &mut self.vectors;
        let (p, ph) = p[..n].split_at_mut(2 * m);
        let (q, qh) = q[..n].split_at_mut(2 * m);
        let (p0, p1) = p.split_at_mut(m);
        let (q0, q1) = q.split_at_mut(m);
        let tile = |i: usize, p0: &mut [F], p1: &mut [F], q0: &mut [F], q1: &mut [F]| {
            let end = i + p0.len();
            F::fold::<false>(p0, &ph[i..end], r);
            F::fold::<false>(p1, &ph[m + i..m + end], r);
            F::fold::<true>(q0, &qh[i..end], r);
            F::fold::<true>(q1, &qh[m + i..m + end], r);
            [F::dot(p0, q1), F::dot(p1, q0)]
        };
        if n <= 8 * CHUNK {
            return tile(0, p0, p1, q0, q1);
        }
        (
            p0.par_chunks_mut(CHUNK),
            p1.par_chunks_mut(CHUNK),
            q0.par_chunks_mut(CHUNK),
            q1.par_chunks_mut(CHUNK),
        )
            .into_par_iter()
            .enumerate()
            .map(|(j, (a, b, c, d))| tile(j * CHUNK, a, b, c, d))
            .reduce(|| [F::default(); 2], add_pair)
    }

    fn fold(&mut self, n: usize, r: F) {
        let h = n.div_ceil(2);
        for (side, v) in self.vectors.iter_mut().enumerate() {
            if v.is_empty() {
                continue;
            }
            let (low, high) = v[..n].split_at_mut(h);
            if side == 1 && low.len() != high.len() {
                low[h - 1] = r.mul(low[h - 1]);
            }
            let fold = |(low, high): (&mut [F], &[F])| {
                if side == 0 {
                    F::fold::<false>(low, high, r)
                } else {
                    F::fold::<true>(low, high, r)
                }
            };
            if h <= 4 * CHUNK {
                fold((low, high));
            } else {
                low.par_chunks_mut(CHUNK)
                    .zip(high.par_chunks(CHUNK))
                    .for_each(fold);
            }
        }
    }
}

fn add_pair<F: Element>([a, b]: [F; 2], [c, d]: [F; 2]) -> [F; 2] {
    [a.add(c), b.add(d)]
}

/// A structured fold of the remaining columns. The implementation
/// evaluates them directly without materialising the expanded matrix.
pub(crate) trait Initial<F: Element> {
    fn crosses(&self) -> Vec<F>;
    fn evaluate(self, r: F, out: &mut Batches<F>);
}

// The dense-vector oracles exercise schedules without a structured fold.
#[cfg(test)]
impl<F: Element> Initial<F> for () {
    fn crosses(&self) -> Vec<F> {
        vec![]
    }
    fn evaluate(self, _: F, _: &mut Batches<F>) {}
}

/// All randomness comes from the two shared seeds. V1 also knows the
/// salt that authenticates the prover's folding messages to V2.
pub(crate) struct Coins {
    pub(crate) streams: [Stream; 2],
    pub(crate) salt: Hash,
}

pub(crate) struct Proof {
    pub(crate) messages: [Vec<u64>; 2],
}

/// The only words exchanged by the verifiers, for this field.
#[derive(Debug, Clone)]
pub(crate) struct Check<F> {
    element: F,
    claim: F,
    challenge: Hash,
}

impl<F: Element> Check<F> {
    pub(crate) fn write(&self, out: &mut Vec<u64>) {
        out.extend(self.element.words());
        out.extend(self.claim.words());
        out.extend(self.challenge);
    }

    pub(crate) fn accepts(&self, other: &[u64]) -> bool {
        if other.len() != 8 || self.challenge != other[4..] {
            return false;
        }
        let Some(element) = F::read(other[0], other[1]) else {
            return false;
        };
        let Some(claim) = F::read(other[2], other[3]) else {
            return false;
        };
        self.element.mul(element) == self.claim.add(claim)
    }
}

fn challenge<F: Element>(key: Hash) -> F {
    let mut rng = ChaCha20Rng::from_seed(bytes(key));
    loop {
        let r = F::random(&mut rng);
        if r != F::default() {
            return r;
        }
    }
}

fn advance(previous: Hash, digest: Hash) -> Hash {
    hash(b"challenge", &[&previous, &digest])
}

fn masked_digest(salt: Hash, message: &[u64]) -> Hash {
    hash(b"fold", &[&salt, message])
}

impl Proof {
    fn send<F: Element>(&mut self, key: &mut Hash, coins: &mut Coins, cross: &[F]) -> F {
        let [first, second] = &mut self.messages;
        let start = first.len();
        for (&coefficient, mask) in cross
            .iter()
            .zip(F::draw(&mut coins.streams[1], cross.len()))
        {
            first.extend(coefficient.sub(mask).words());
        }
        let d = masked_digest(coins.salt, &first[start..]);
        second.extend(d);
        *key = advance(*key, d);
        challenge(*key)
    }
}

fn invalid() -> MpcError {
    MpcError::Protocol("invalid checked proof".into())
}

struct Reader<'a> {
    key: Hash,
    coins: Coins,
    data: &'a [u64],
    side: usize,
}

impl Reader<'_> {
    /// Evaluate the claim polynomial, inserting the old claim in its
    /// middle. There is no message slot for that coefficient.
    fn read<F: Element>(&mut self, k: usize, z: &mut F) -> Result<F, MpcError> {
        let n = 2 * k - 2;
        let (digest, shares) = if self.side == 0 {
            let (words, rest) = self.data.split_at_checked(2 * n).ok_or_else(invalid)?;
            self.data = rest;
            let shares = words
                .chunks_exact(2)
                .map(|c| F::read(c[0], c[1]).ok_or_else(invalid))
                .collect::<Result<Vec<_>, _>>()?;
            (masked_digest(self.coins.salt, words), shares)
        } else {
            let (d, rest) = self.data.split_at_checked(4).ok_or_else(invalid)?;
            self.data = rest;
            (
                d.try_into().unwrap(),
                F::draw(&mut self.coins.streams[1], n),
            )
        };
        self.key = advance(self.key, digest);
        let r: F = challenge(self.key);
        let (lower, upper) = shares.split_at(k - 1);
        *z = lower
            .iter()
            .chain([&*z])
            .chain(upper)
            .rev()
            .fold(F::default(), |value, &c| value.mul(r).add(c));
        Ok(r)
    }
}
