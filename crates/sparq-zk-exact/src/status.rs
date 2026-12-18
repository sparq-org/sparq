//! Ordered, leftmost-bit-first, multi-purpose snapshot tree. Supply already
//! validated local snapshots. No fetches occur at presentation time.
use crate::{Digest, Error, Result};
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use sparq_merkle_suite::columns::{url_id, Entry, Purpose};
use sparq_zk::poseidon2::hash;

const LEAF: u64 = u64::from_be_bytes(*b"EXACTSL1");
const EMPTY: u64 = u64::from_be_bytes(*b"EXACTSP1");
const NODE: u64 = u64::from_be_bytes(*b"EXACTSN2");
const HEADER: u64 = u64::from_be_bytes(*b"EXACTSH1");

pub(crate) fn field(d: &Digest) -> Option<Fr> {
    let f = Fr::from_be_bytes_mod_order(d);
    (f.into_bigint().to_bytes_be() == *d).then_some(f)
}

pub struct Snapshot {
    url: [Fr; 2],
    purposes: u8,
    len: u64,
    levels: Vec<Vec<Fr>>,
    digest: Digest,
}

#[derive(Clone, Default)]
pub(crate) struct Path {
    pub len: u64,
    pub purposes: u8,
    pub siblings: [Fr; 32],
}

impl Snapshot {
    /// Bound local tree allocation independently of the signed index width.
    pub const MAX_BITS: u64 = 1 << 20;

    /// Use the exact uncompressed bit length. Unused low bits must be zero.
    pub fn new(url: &str, purposes: &[Purpose], bytes: &[u8], len: u64) -> Result<Self> {
        if !(1..=Self::MAX_BITS).contains(&len)
            || len.div_ceil(8) != bytes.len() as u64
            || (!len.is_multiple_of(8) && bytes[bytes.len() - 1] & ((1 << (8 - len % 8)) - 1) != 0)
            || purposes.is_empty()
        {
            return Err(Error::Credential);
        }
        let url = url_id(url).map_err(|_| Error::Credential)?;
        let mut mask = 0;
        for p in purposes {
            if mask & *p as u8 != 0 {
                return Err(Error::Credential);
            }
            mask |= *p as u8;
        }
        let depth = u64::BITS - (len - 1).leading_zeros();
        let leaves = [
            hash(&[LEAF.into(), 0u64.into()]),
            hash(&[LEAF.into(), 1u64.into()]),
        ];
        let mut layer = (0..len as usize)
            .map(|i| leaves[((bytes[i / 8] >> (7 - i % 8)) & 1) as usize])
            .collect::<Vec<_>>();
        let mut empty = hash(&[EMPTY.into()]);
        let mut levels = vec![];
        let node = |l, r| hash(&[NODE.into(), l, r]);
        while layer.len() > 1 {
            if !layer.len().is_multiple_of(2) {
                layer.push(empty);
            }
            let next = layer.chunks_exact(2).map(|p| node(p[0], p[1])).collect();
            levels.push(layer);
            layer = next;
            empty = node(empty, empty);
        }
        let digest = hash(&[
            HEADER.into(),
            url[0],
            url[1],
            mask.into(),
            len.into(),
            depth.into(),
            layer[0],
        ])
        .into_bigint()
        .to_bytes_be()
        .try_into()
        .expect("BN254");
        levels.push(layer);
        Ok(Self {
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
    pub(crate) fn path(&self, e: &Entry) -> Option<Path> {
        if e.url != self.url
            || e.purpose as u8 & self.purposes == 0
            || e.index as u64 >= self.len
            || self.levels[0][e.index as usize] != hash(&[LEAF.into(), 0u64.into()])
        {
            return None;
        }
        let mut path = Path {
            len: self.len,
            purposes: self.purposes,
            ..Default::default()
        };
        for (i, level) in self.levels[..self.levels.len() - 1].iter().enumerate() {
            path.siblings[i] = level[((e.index as usize) >> i) ^ 1];
        }
        Some(path)
    }
}

use crate::r1cs::*;
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::Result as Synthesis;
use sparq_merkle_suite::columns::{MAX_ENTRIES, STATUS_DOMAIN};

pub(crate) fn check(
    cs: Cs,
    entries: &[Option<Entry>; MAX_ENTRIES],
    paths: &[Path; MAX_ENTRIES],
    live: &Bit,
    allow: &Bit,
    accepted: &[(Wire, Bit)],
) -> Synthesis<Wire> {
    let mut words = vec![constant(STATUS_DOMAIN), constant(0)];
    let mut prev = live.clone();
    let private = |v: Fr| Wire::new_witness(cs.clone(), || Ok(v));
    for (i, (entry, path)) in entries.iter().zip(paths).enumerate() {
        let active = Bit::new_witness(cs.clone(), || Ok(entry.is_some()))?;
        active.conditional_enforce_equal(&Bit::FALSE, &!&prev)?;
        if i == 0 {
            active.conditional_enforce_equal(live, &!allow)?;
        }
        prev = active.clone();
        let off = !&active;
        let [a, b] = entry.map_or([Fr::from(0); 2], |e| e.url);
        let (a, b) = (private(a)?, private(b)?);
        let purpose = private(entry.map_or(0, |e| e.purpose as u8).into())?;
        let index = private(entry.map_or(0, |e| e.index).into())?;
        let len = private(path.len.into())?;
        let mask = private(path.purposes.into())?;
        for w in [&a, &b, &purpose, &index, &len, &mask] {
            w.conditional_enforce_equal(&constant(0), &off)?;
        }
        words[1] += Wire::from(active.clone());
        words.extend([a.clone(), b.clone(), purpose.clone(), index.clone()]);
        let (mask_bits, _) = mask.to_bits_le_with_top_bits_zero(2)?;
        let allowed = (purpose.is_eq(&constant(1))? & &mask_bits[0])
            | (purpose.is_eq(&constant(2))? & &mask_bits[1]);
        allowed.enforce_equal(&active)?;

        let (directions, _) = index.to_bits_le_with_top_bits_zero(32)?;
        let last = &len - Wire::from(active.clone());
        let (bits, _) = last.to_bits_le_with_top_bits_zero(32)?;
        let _ = (last - index).to_bits_le_with_top_bits_zero(32)?;
        // Depth is the bit length of len - 1. Unused path positions are zero.
        let mut used = vec![Bit::FALSE; 33];
        for j in (0..32).rev() {
            used[j] = &used[j + 1] | &bits[j];
        }
        let mut root = sponge(&[constant(LEAF), constant(0)]);
        let mut depth = constant(0);
        for j in 0..32 {
            let sibling = private(path.siblings[j])?;
            sibling.conditional_enforce_equal(&constant(0), &!&used[j])?;
            let l = directions[j].select(&sibling, &root)?;
            let r = &root + &sibling - &l;
            root = used[j].select(&sponge(&[constant(NODE), l, r]), &root)?;
            depth += Wire::from(used[j].clone());
        }
        let digest = sponge(&[constant(HEADER), a, b, mask, len, depth, root]);
        let mut found = Bit::FALSE;
        for (d, enabled) in accepted {
            found |= enabled & digest.is_eq(d)?;
        }
        found.conditional_enforce_equal(&Bit::TRUE, &active)?;
    }
    Ok(sponge(&words))
}
