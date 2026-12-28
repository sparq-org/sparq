//! Binary stores for one register holder. A row selects a subset of a window of 128 columns.

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::math::{Stream, MASK};
use super::plan::{CHOICES, MAX_STEP};

/// The four candidate bins and their rows for one distinct register key.
#[derive(Clone, Copy)]
pub struct StoreKey {
    /// Each bin is below the number of bins of this join.
    pub bins: [usize; CHOICES],
    /// Bit zero selects the first column of the window.
    pub rows: [u128; CHOICES],
    /// Sum for this key, or zero when counting each fact row once.
    pub amount: u64,
}

/// The public stream key for the free columns of a register store.
pub fn store_key(digest: &[u64; 4], holder: usize, join: usize) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"sparq-mpc/three-party-store/1\0");
    for word in digest.iter().copied().chain([holder as u64, join as u64]) {
        hash.update(word.to_le_bytes());
    }
    hash.finalize().into()
}

#[inline]
pub(crate) fn start(bin: usize, step: usize) -> usize {
    4 * (bin * step / 64)
}

pub(crate) fn length(bins: usize, step: usize) -> usize {
    start(bins - 1, step) + 128
}

/// Encodes the distinct keys for one holder. The shape comes from the join's
/// [sizes](super::Sizes). Use [`store_key`] for the public ChaCha20 key.
///
/// Returns the 63-bit match store and, for pair counting, the amount store
/// (one number per column before packing). Returns `None` for dependent rows
/// even when the equations are consistent, for invalid bins or for a step
/// outside the planner's range of 1 through 1,024.
/// The caller checks the amount limits.
pub fn encode_store(
    bins: usize,
    step: usize,
    pairs: bool,
    keys: &[StoreKey],
    stream_key: [u8; 32],
) -> Option<(Vec<u64>, Option<Vec<u64>>)> {
    if !(1..=MAX_STEP).contains(&step) || bins < CHOICES || bins > u32::MAX as usize {
        return None;
    }
    (bins - 1).checked_mul(step)?;
    let len = length(bins, step);
    if keys.len() * CHOICES > len {
        return None;
    }
    // Counting sort by bin. Keep only indices in the sorted list.
    let mut ends = vec![0usize; bins];
    for key in keys {
        for b in key.bins {
            *ends.get_mut(b)? += 1;
        }
    }
    let mut total = 0;
    for count in &mut ends {
        let n = *count;
        *count = total;
        total += n;
    }
    let mut order = vec![0usize; total];
    for (k, key) in keys.iter().enumerate() {
        for (i, b) in key.bins.into_iter().enumerate() {
            order[ends[b]] = CHOICES * k + i;
            ends[b] += 1;
        }
    }

    let mut pivots = vec![0u128; len];
    let mut t = pairs.then(|| vec![0; len]);
    let mut from = 0;
    for (bin, end) in ends.into_iter().enumerate() {
        for &index in &order[from..end] {
            let key = &keys[index / CHOICES];
            let mut row = key.rows[index % CHOICES];
            let mut rhs = key.amount;
            let mut col = start(bin, step);
            // Earlier rows end no later than this window. Moving right
            // to a pivot can only shorten what remains of the row.
            loop {
                if row == 0 {
                    return None;
                }
                let skip = row.trailing_zeros();
                row >>= skip;
                col += skip as usize;
                if pivots[col] == 0 {
                    pivots[col] = row;
                    if let Some(t) = &mut t {
                        t[col] = rhs;
                    }
                    break;
                }
                row ^= pivots[col];
                if let Some(t) = &t {
                    rhs ^= t[col];
                }
            }
        }
        from = end;
    }
    drop(order);

    let mut s = Stream::public(stream_key).bits(len);
    for (col, &row) in pivots.iter().enumerate().rev() {
        if row == 0 {
            s[col] &= MASK;
            continue;
        }
        let mut rest = row ^ 1;
        let mut value = 0;
        let mut amount = 0;
        while rest != 0 {
            let at = col + rest.trailing_zeros() as usize;
            value ^= s[at];
            if let Some(t) = &t {
                amount ^= t[at];
            }
            rest &= rest - 1;
        }
        s[col] = value;
        if let Some(t) = &mut t {
            t[col] ^= amount;
        }
    }
    Some((s, t))
}

/// Pack whole numbers, low first. High unused bits are zero.
pub(crate) fn pack(values: &[u64], bits: usize) -> Vec<u64> {
    values
        .chunks(64 / bits)
        .map(|chunk| chunk.iter().rev().fold(0, |w, &v| w << bits | v))
        .collect()
}

pub(crate) fn unpack(words: &[u64], i: usize, bits: usize) -> u64 {
    let per = 64 / bits;
    (words[i / per] >> (i % per * bits)) & ((1 << bits) - 1)
}

/// All subsets of a block of four columns, indexed by four bits of the row.
fn combinations(x: &[u64]) -> [u64; 16] {
    let mut table = [0; 16];
    for (i, &v) in x.iter().enumerate() {
        for j in 0..1 << i {
            table[j + (1 << i)] = table[j] ^ v;
        }
    }
    table
}

/// One XOR summand of each inner product. The two slices in each pair
/// are parts i and i+1. The store has one word per column.
pub(crate) fn evaluate(
    step: usize,
    rows: (&[u64], &[u64]),
    store: (&[u64], &[u64]),
    mask: u64,
) -> Vec<u64> {
    // Two 16-word tables per block. Allow about 128 KiB per task.
    let chunk = (480 * 64 / step).min(4096);
    let mut out = vec![0; rows.0.len() / 2];
    out.par_chunks_mut(chunk).enumerate().for_each(|(k, out)| {
        let first = k * chunk;
        let base = start(first, step);
        let end = start(first + out.len() - 1, step) + 128;
        let tables: Vec<_> = store.0[base..end]
            .chunks_exact(4)
            .zip(store.1[base..end].chunks_exact(4))
            .map(|(a, b)| {
                let both: [u64; 4] = std::array::from_fn(|i| a[i] ^ b[i]);
                (combinations(&both), combinations(a))
            })
            .collect();
        for (i, value) in out.iter_mut().enumerate() {
            let bin = first + i;
            let at = (start(bin, step) - base) / 4;
            let mut sum = 0;
            for word in 0..2 {
                let (mut a, mut b) = (rows.0[2 * bin + word], rows.1[2 * bin + word]);
                for (both, own) in &tables[at + word * 16..][..16] {
                    sum ^= both[a as usize & 15] ^ own[b as usize & 15];
                    a >>= 4;
                    b >>= 4;
                }
            }
            *value = sum & mask;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_does_not_change_the_stores() {
        let mut stream = Stream::for_test(8);
        let keys: Vec<StoreKey> = (0..1200)
            .map(|k| {
                let words = stream.bits(8);
                StoreKey {
                    bins: [k, k + 1, k + 2, k + 3],
                    rows: std::array::from_fn(|j| {
                        (u128::from(words[2 * j]) << 64) | u128::from(words[2 * j + 1])
                    }),
                    amount: k as u64,
                }
            })
            .collect();
        let shuffled: Vec<_> = stream
            .permutation(keys.len())
            .iter()
            .map(|&i| keys[i as usize])
            .collect();
        let encode = |keys: &[StoreKey]| encode_store(1203, 80, true, keys, [9; 32]).unwrap();
        let (s, t) = encode(&keys);
        assert_eq!(encode(&shuffled), (s.clone(), t.clone()));
        let t = t.unwrap();
        for key in keys {
            for (bin, mut row) in key.bins.into_iter().zip(key.rows) {
                let mut result = (0, 0);
                while row != 0 {
                    let i = bin * 80 / 64 * 4 + row.trailing_zeros() as usize;
                    result.0 ^= s[i];
                    result.1 ^= t[i];
                    row &= row - 1;
                }
                assert_eq!(result, (0, key.amount));
            }
        }
        assert_eq!(
            s,
            encode_store(1203, 80, false, &shuffled, [9; 32]).unwrap().0
        );
    }

    #[test]
    fn only_planner_steps_can_be_encoded() {
        let encode = |step| encode_store(4, step, false, &[], [0; 32]);
        assert!(encode(1024).is_some());
        assert!(encode(1025).is_none());
        assert!(encode(1 << 50).is_none());
        assert!(encode(0).is_none());
    }

    #[test]
    fn dependence_is_always_a_failure() {
        let key = StoreKey {
            bins: [0, 1, 2, 3],
            rows: [1, 2, 4, 8],
            amount: 0,
        };
        let encode = |keys: &[StoreKey]| encode_store(4, 1, true, keys, [0; 32]);
        for (bins, step) in [(3, 1), (4, usize::MAX)] {
            assert!(encode_store(bins, step, false, &[], [0; 32]).is_none());
        }
        assert!(encode(&[key; 33]).is_none());
        assert!(encode(&[key]).is_some());
        assert!(encode(&[key, key]).is_none());
        assert!(encode(&[key, StoreKey { amount: 1, ..key }]).is_none());
        assert!(encode(&[StoreKey {
            rows: [1, 2, 4, 7],
            ..key
        }])
        .is_none());
        assert!(encode(&[StoreKey {
            rows: [1, 2, 4, 0],
            ..key
        }])
        .is_none());
        assert!(encode(&[StoreKey {
            bins: [0, 1, 2, 4],
            ..key
        }])
        .is_none());
    }

    #[test]
    fn every_nibble_selects_its_columns() {
        let block = [1, 1 << 8, 1 << 21, 1 << 62];
        for (i, word) in combinations(&block).into_iter().enumerate() {
            let expected = (0..4)
                .filter(|j| i >> j & 1 == 1)
                .fold(0, |s, j| s ^ block[j]);
            assert_eq!(word, expected, "subset {i}");
        }
        let mut stream = Stream::for_test(44);
        for step in [1, 77, 1024] {
            let bins = 4201;
            let a = stream.bits(2 * bins);
            let b = stream.bits(2 * bins);
            let s = stream.bits(length(bins, step));
            let t = stream.bits(s.len());
            let out = evaluate(step, (&a, &b), (&s, &t), MASK);
            for (i, v) in out.into_iter().enumerate() {
                let mut expected = 0;
                for j in 0..128 {
                    let bit = 1 << (j % 64);
                    let at = 4 * (i * step / 64) + j;
                    if a[2 * i + j / 64] & bit != 0 {
                        expected ^= s[at] ^ t[at];
                    }
                    if b[2 * i + j / 64] & bit != 0 {
                        expected ^= s[at];
                    }
                }
                assert_eq!(v, expected & MASK);
            }
        }
    }
}
