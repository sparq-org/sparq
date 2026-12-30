//! Ordered, leftmost-bit-first, multi-purpose snapshot tree. Supply already
//! validated local snapshots. No fetches occur at presentation time.
//!
//! A leaf word holds 81 status bits, the first one lowest. Three words fill
//! one rate block of the sponge, so nodes are ternary and every tree has the
//! same nine levels. An index is therefore thirteen ternary digits: four
//! select a bit and nine a path. Bits past the end of the list read as set,
//! which makes an index out of range fail like a revoked one. The fixed depth
//! gives each hash one position, so nodes need no tag of their own.
use crate::{Digest, Error, Result};
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField, Zero};
use sparq_merkle_suite::columns::{url_id, Entry, Purpose};
use sparq_zk::poseidon2::{hash, permutation};
use std::sync::LazyLock;

pub(crate) mod signed;

const HEADER: u64 = u64::from_be_bytes(*b"EXACTSH3");

/// The capacity word of the one permutation that names a snapshot. Its low 64
/// bits are not zero, so it is never the length word of a sponge, and the
/// purpose mask sits below the tag.
fn capacity(purposes: u64) -> Fr {
    Fr::from(HEADER) * Fr::from(256u64) + Fr::from(purposes)
}
const ARITY: usize = 3;
const DIGITS: usize = 4;
const LEVELS: usize = 9;
const LEAF: usize = ARITY.pow(DIGITS as u32);

pub(crate) fn field(d: &Digest) -> Option<Fr> {
    let f = Fr::from_be_bytes_mod_order(d);
    (f.into_bigint().to_bytes_be() == *d).then_some(f)
}

pub struct Snapshot {
    source: String,
    url: [Fr; 2],
    purposes: u8,
    len: u64,
    levels: Vec<Vec<Fr>>,
    digest: Digest,
}

/// The children of every node from the leaf words to the root.
#[derive(Clone)]
pub(crate) struct Path {
    pub purposes: u8,
    pub nodes: [[Fr; ARITY]; LEVELS],
}

// Unused entries walk a consistent path at index zero, so the hash rows need
// no condition. Its result is never compared.
impl Default for Path {
    fn default() -> Self {
        static EMPTY: LazyLock<[[Fr; ARITY]; LEVELS]> = LazyLock::new(|| {
            let mut node = Fr::zero();
            std::array::from_fn(|_| {
                let children = [node, Fr::zero(), Fr::zero()];
                node = hash(&children);
                children
            })
        });
        Self {
            purposes: 0,
            nodes: *EMPTY,
        }
    }
}

impl Snapshot {
    /// Bound local tree allocation independently of the signed index width.
    pub const MAX_BITS: u64 = 1 << 20;

    /// Use the exact uncompressed bit length. Unused low bits must be zero.
    pub fn new(url: &str, purposes: &[Purpose], bytes: &[u8], len: u64) -> Result<Self> {
        const { assert!(Self::MAX_BITS <= (ARITY as u64).pow((DIGITS + LEVELS) as u32)) };
        if !(1..=Self::MAX_BITS).contains(&len)
            || len.div_ceil(8) != bytes.len() as u64
            || (!len.is_multiple_of(8) && bytes[bytes.len() - 1] & ((1 << (8 - len % 8)) - 1) != 0)
            || purposes.is_empty()
        {
            return Err(Error::Credential);
        }
        let source = url.to_owned();
        let url = url_id(url).map_err(|_| Error::Credential)?;
        let mut mask = 0;
        for p in purposes {
            if mask & *p as u8 != 0 {
                return Err(Error::Credential);
            }
            mask |= *p as u8;
        }
        let len_bits = len as usize;
        let bit = |i: usize| i >= len_bits || (bytes[i / 8] >> (7 - i % 8)) & 1 != 0;
        let mut layer = (0..len_bits.div_ceil(LEAF))
            .map(|w| Fr::from((0..LEAF).fold(0u128, |v, i| v | u128::from(bit(w * LEAF + i)) << i)))
            .collect::<Vec<_>>();
        // Everything to the right of the list is one repeated subtree.
        let mut fill = Fr::from((1u128 << LEAF) - 1);
        let mut levels = Vec::with_capacity(LEVELS);
        for _ in 0..LEVELS {
            layer.resize(layer.len().next_multiple_of(ARITY), fill);
            let next = layer.chunks_exact(ARITY).map(hash).collect();
            levels.push(std::mem::replace(&mut layer, next));
            fill = hash(&[fill; ARITY]);
        }
        let [root] = layer[..] else {
            unreachable!("bounded list")
        };
        let digest = permutation(&[root, url[0], url[1], capacity(mask.into())])[0]
            .into_bigint()
            .to_bytes_be()
            .try_into()
            .expect("BN254");
        Ok(Self {
            source,
            url,
            purposes: mask,
            len,
            levels,
            digest,
        })
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
    /// The number of clear entries. A presentation hides its holder among the
    /// issued ones. The list does not show which entries were issued, so this
    /// is an upper bound.
    pub fn clear(&self) -> u64 {
        let set = self.levels[0].iter().map(|leaf| {
            let words = leaf.into_bigint().0;
            u64::from(words.iter().map(|w| w.count_ones()).sum::<u32>())
        });
        (self.levels[0].len() * LEAF) as u64 - set.sum::<u64>()
    }
    pub(crate) fn path(&self, e: &Entry) -> Option<Path> {
        let index = e.index as usize;
        if e.url != self.url
            || e.purpose as u8 & self.purposes == 0
            || e.index as u64 >= self.len
            || self.levels[0][index / LEAF]
                .into_bigint()
                .get_bit(index % LEAF)
        {
            return None;
        }
        let mut node = index / LEAF;
        Some(Path {
            purposes: self.purposes,
            nodes: std::array::from_fn(|k| {
                node /= ARITY;
                std::array::from_fn(|i| self.levels[k][node * ARITY + i])
            }),
        })
    }
}

use crate::r1cs::*;
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synthesis;
use sparq_merkle_suite::columns::{MAX_ENTRIES, STATUS_DOMAIN};

// A ternary digit as two exclusive bits, for one and for two.
struct Trit(Bit, Bit);

impl Trit {
    fn new(cs: &Cs, digit: u32) -> Synthesis<Self> {
        let one = Bit::new_witness(cs.clone(), || Ok(digit == 1))?;
        let two = Bit::new_witness(cs.clone(), || Ok(digit == 2))?;
        one.conditional_enforce_equal(&Bit::FALSE, &two)?;
        Ok(Self(one, two))
    }
    fn value(&self) -> Wire {
        Wire::from(self.0.clone()) + Wire::from(self.1.clone()) * Fr::from(2u64)
    }
    fn select(&self, [a, b, c]: [&Wire; ARITY]) -> Wire {
        a + Wire::from(self.0.clone()) * (b - a) + Wire::from(self.1.clone()) * (c - a)
    }
}

fn digits(cs: &Cs, index: u32, depth: usize) -> Synthesis<(Wire, Vec<Trit>)> {
    let mut digits = Vec::with_capacity(DIGITS + depth);
    let mut weight = 1u32;
    let mut position = constant(0);
    for _ in 0..DIGITS + depth {
        let digit = Trit::new(cs, index / weight % ARITY as u32)?;
        position += digit.value() * Fr::from(weight);
        weight *= ARITY as u32;
        digits.push(digit);
    }

    Ok((position, digits))
}

fn open(cs: &Cs, digits: &[Trit], path: &Path, active: &Bit) -> Synthesis<Wire> {
    let private = |v: Fr| Wire::new_witness(cs.clone(), || Ok(v));
    let (select, climb) = digits.split_at(DIGITS);
    let mut node: Option<Wire> = None;
    for (digit, children) in climb.iter().zip(&path.nodes) {
        let children = children.map(private);
        let [x, y, z] = children;
        let children = [x?, y?, z?];
        let own = digit.select(children.each_ref());
        if let Some(node) = node {
            own.enforce_equal(&node)?;
        } else {
            // The leaf word is unique in 81 bits. The selected bit
            // must be clear.
            let (bits, _) = own.to_bits_le_with_top_bits_zero(LEAF)?;
            let mut bits = bits.into_iter().map(Wire::from).collect::<Vec<_>>();
            for digit in select {
                bits = bits
                    .chunks_exact(ARITY)
                    .map(|c| digit.select([&c[0], &c[1], &c[2]]))
                    .collect();
            }
            bits[0].conditional_enforce_equal(&constant(0), active)?;
        }
        node = Some(sponge(&children)?);
    }

    Ok(node.expect("fixed depth"))
}

/// Check up to four signed entries against the accepted digests and return
/// the signed digest of the entry list.
pub(crate) fn check(
    cs: Cs,
    entries: &[Option<Entry>; MAX_ENTRIES],
    paths: &[Path; MAX_ENTRIES],
    live: &Bit,
    allow: &Bit,
    accepted: &[Wire],
    issuer: Option<&Wire>,
) -> Synthesis<Wire> {
    let mut words = vec![constant(STATUS_DOMAIN), constant(0)];
    let mut prev = live.clone();
    // One while no entry has the revocation purpose. Used with signed lists.
    let mut unnamed = Wire::from(live.clone());
    let zero = constant(0);
    let private = |v: Fr| Wire::new_witness(cs.clone(), || Ok(v));
    let bit = |v: bool| Bit::new_witness(cs.clone(), || Ok(v));
    for (i, (entry, path)) in entries.iter().zip(paths).enumerate() {
        let active = bit(entry.is_some())?;
        active.conditional_enforce_equal(&Bit::FALSE, &!&prev)?;
        if i == 0 {
            active.conditional_enforce_equal(live, &!allow)?;
        }
        prev = active.clone();
        let off = !&active;
        let [a, b] = entry.map_or([Fr::from(0); 2], |e| e.url);
        let (a, b) = (private(a)?, private(b)?);
        for w in [&a, &b] {
            w.conditional_enforce_equal(&zero, &off)?;
        }
        // An active entry has exactly one purpose and the list covers it.
        let mut purpose = constant(0);
        let mut mask = constant(0);
        let mut named = constant(0);
        for p in [Purpose::Revocation, Purpose::Suspension].map(|p| p as u8) {
            let own = bit(entry.is_some_and(|e| e.purpose as u8 == p))?;
            let covered = bit(path.purposes & p != 0)?;
            own.conditional_enforce_equal(&covered, &own)?;
            purpose += Wire::from(own.clone()) * Fr::from(p);
            if issuer.is_some() && p == Purpose::Revocation as u8 {
                unnamed *= Wire::from(!&own);
            }
            mask += Wire::from(covered) * Fr::from(p);
            named += Wire::from(own);
        }
        named.enforce_equal(&Wire::from(active.clone()))?;

        // The digits determine the index. Every value they can take is far
        // below the field size, so an index has one representation. Path
        // building refuses a larger signed index.
        let index = entry.map_or(0, |e| e.index);
        let (position, digits) = digits(&cs, index, LEVELS)?;
        position.conditional_enforce_equal(&zero, &off)?;
        words[1] += Wire::from(active.clone());
        words.extend([a.clone(), b.clone(), purpose, position]);

        let root = open(&cs, &digits, path, &active)?;
        // One permutation of the root and the list URL, keyed by the tag and
        // the purposes in the capacity word.
        let mut state = start(Wire::Constant(capacity(0)) + mask);
        absorb(&mut state, &[root, a, b]);
        let digest = state[0].clone();
        // Zero is padding in the accepted list and never a snapshot.
        digest.enforce_not_equal(&zero)?;
        let mut product = Wire::from(active);
        if let Some(owner) = issuer {
            // Signed summaries are single-purpose. The digest checks the
            // entry's URL and purpose, the paired word checks the key.
            for pair in accepted.chunks_exact(2) {
                let same = owner.is_eq(&pair[0])?;
                product *= same.select(&(&digest - &pair[1]), &constant(1))?;
            }
        } else {
            for d in accepted {
                product *= &digest - d;
            }
        }
        product.enforce_equal(&zero)?;
    }
    if issuer.is_some() {
        unnamed.enforce_equal(&zero)?;
    }
    sponge(&words)
}

// Build an honest path even for a set bit or an omitted all-set subtree.
// Tests use it to exercise the relation independently of wallet refusals.
#[cfg(test)]
impl Snapshot {
    pub(crate) fn unchecked_path(&self, index: u32) -> Path {
        let mut node = index as usize / LEAF;
        let mut fill = Fr::from((1u128 << LEAF) - 1);
        Path {
            purposes: self.purposes,
            nodes: std::array::from_fn(|k| {
                node /= ARITY;
                let children = std::array::from_fn(|i| {
                    self.levels[k]
                        .get(node * ARITY + i)
                        .copied()
                        .unwrap_or(fill)
                });
                fill = hash(&[fill; ARITY]);
                children
            }),
        }
    }
}
