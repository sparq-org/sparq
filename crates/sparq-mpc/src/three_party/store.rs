//! Binary stores for one register holder. A row selects a subset of a window of 128 columns.

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::math::{Stream, MASK};
use super::plan::{CHOICES, MAX_STEP};

/// The two candidate buckets and their rows for one distinct register key.
#[derive(Clone, Copy)]
pub struct StoreKey {
    /// Each bucket is below the number of buckets of this join.
    pub buckets: [usize; CHOICES],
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
pub(crate) fn start(bucket: usize, step: usize) -> usize {
    4 * (bucket * step / 64)
}

pub(crate) fn length(buckets: usize, step: usize) -> usize {
    start(buckets - 1, step) + 128
}

/// Encodes the distinct keys for one holder. The shape comes from the join's
/// [sizes](super::Sizes). Pass `sizes.bins / sizes.bucket` buckets.
/// Use [`store_key`] for the public ChaCha20 key.
///
/// Returns the 63-bit match store and, for pair counting, the amount store
/// (one number per column before packing). Returns `None` for dependent rows
/// even when the equations are consistent, for invalid buckets or for a step
/// outside the planner's range of 1 through 1,024, or if the number of
/// equations does not fit in a 32-bit unsigned integer.
/// The caller checks the amount limits.
pub fn encode_store(
    buckets: usize,
    step: usize,
    pairs: bool,
    keys: &[StoreKey],
    stream_key: [u8; 32],
) -> Option<(Vec<u64>, Option<Vec<u64>>)> {
    if !(1..=MAX_STEP).contains(&step) || buckets < CHOICES || buckets > u32::MAX as usize {
        return None;
    }
    (buckets - 1).checked_mul(step)?;
    let segments = segment_count(buckets, rayon::current_num_threads());
    encode_segments(buckets, step, pairs, keys, stream_key, segments)
}

fn segment_count(buckets: usize, threads: usize) -> usize {
    (buckets / 1024).max(1).min(4 * threads)
}

fn equation_count(keys: usize) -> Option<u32> {
    u32::try_from(keys.checked_mul(CHOICES)?).ok()
}

/// Counting sort of equation numbers. The offsets become exclusive ends as
/// we scatter. Use the same pass for segments and for buckets within a segment.
fn scatter(
    indices: impl ExactSizeIterator<Item = u32> + Clone,
    buckets: usize,
    bucket: impl Fn(u32) -> usize,
) -> (Vec<u32>, Vec<usize>) {
    let mut ends = vec![0; buckets];
    for i in indices.clone() {
        ends[bucket(i)] += 1;
    }
    let mut total = 0;
    for n in &mut ends {
        let size = *n;
        *n = total;
        total += size;
    }
    let mut order = vec![0; indices.len()];
    for i in indices {
        let end = &mut ends[bucket(i)];
        order[*end] = i;
        *end += 1;
    }
    (order, ends)
}

type Equation = (usize, u128, u64);

/// One slice of the pivot table. Amounts are empty when counting once.
struct Pivots<'a> {
    base: usize,
    rows: &'a mut [u128],
    amounts: &'a mut [u64],
    spills: Vec<Equation>,
}

impl Pivots<'_> {
    fn insert(&mut self, (mut col, mut row, mut rhs): Equation) -> Option<()> {
        // Both operands have the same leading column. Their XOR still
        // fits in 128 bits, even when we insert a spill out of order.
        loop {
            if row == 0 {
                return None;
            }
            let skip = row.trailing_zeros();
            row >>= skip;
            col += skip as usize;
            let at = col - self.base;
            let Some(pivot) = self.rows.get_mut(at) else {
                self.spills.push((col, row, rhs));
                return Some(());
            };
            if *pivot == 0 {
                *pivot = row;
                if !self.amounts.is_empty() {
                    self.amounts[at] = rhs;
                }
                return Some(());
            }
            row ^= *pivot;
            if !self.amounts.is_empty() {
                rhs ^= self.amounts[at];
            }
        }
    }
}

fn encode_segments(
    buckets: usize,
    step: usize,
    pairs: bool,
    keys: &[StoreKey],
    stream_key: [u8; 32],
    segments: usize,
) -> Option<(Vec<u64>, Option<Vec<u64>>)> {
    let count = equation_count(keys.len())?;
    let len = length(buckets, step);
    if count as usize > len || keys.iter().any(|k| k.buckets.iter().any(|&b| b >= buckets)) {
        return None;
    }
    let bucket = |i: u32| keys[i as usize / CHOICES].buckets[i as usize % CHOICES];
    // The last segment takes the remainder.
    let width = buckets / segments;
    let (indices, ends) = scatter(0..count, segments, |i| {
        (bucket(i) / width).min(segments - 1)
    });
    let mut pivots = vec![0u128; len];
    let mut t = pairs.then(|| vec![0; len]);
    let mut rows = pivots.as_mut_slice();
    let mut amounts = t.as_deref_mut().unwrap_or_default();
    let mut jobs = Vec::with_capacity(segments);
    let mut from = 0;
    for (part, end) in ends.into_iter().enumerate() {
        let first = part * width;
        let base = start(first, step);
        let (last, limit) = if part + 1 == segments {
            (buckets, len)
        } else {
            (first + width, start(first + width, step))
        };
        let (slice, rest) = rows.split_at_mut(limit - base);
        rows = rest;
        let (rhs, rest) = amounts.split_at_mut(if pairs { limit - base } else { 0 });
        amounts = rest;
        let table = Pivots {
            base,
            rows: slice,
            amounts: rhs,
            spills: vec![],
        };
        jobs.push((first..last, &indices[from..end], table));
        from = end;
    }
    let spills: Vec<_> = jobs
        .into_par_iter()
        .map(|(range, indices, mut table)| {
            let (order, ends) = scatter(indices.iter().copied(), range.len(), |i| {
                bucket(i) - range.start
            });
            let mut from = 0;
            for (b, end) in range.zip(ends) {
                let col = start(b, step);
                for &i in &order[from..end] {
                    let key = &keys[i as usize / CHOICES];
                    table.insert((col, key.rows[i as usize % CHOICES], key.amount))?;
                }
                from = end;
            }
            Some(table.spills)
        })
        .collect::<Option<_>>()?;
    drop(indices);

    // Replay in segment order. A spill may cross several more boundaries.
    let mut whole = Pivots {
        base: 0,
        rows: &mut pivots,
        amounts: t.as_deref_mut().unwrap_or_default(),
        spills: vec![],
    };
    for equation in spills.into_iter().flatten() {
        whole.insert(equation)?;
    }
    debug_assert!(whole.spills.is_empty());

    let mut s = Stream::public(stream_key).bits(len);
    match &mut t {
        Some(t) => substitute::<2>(&pivots, &mut s, t),
        None => substitute::<1>(&pivots, &mut s, &mut []),
    }
    Some((s, t))
}

/// Solve blocks of four from the right. Each table entry holds the match
/// word and, for pairs only, the amount. No row can reach past the last
/// column because each initial window fits and elimination only XORs rows.
fn substitute<const WORDS: usize>(pivots: &[u128], s: &mut [u64], t: &mut [u64]) {
    let mut ring = [[[0u64; WORDS]; 16]; 32];
    for block in (0..s.len() / 4).rev() {
        let base = block * 4;
        for i in (0..4).rev() {
            let col = base + i;
            let row = pivots[col];
            if row == 0 {
                s[col] &= MASK;
                continue;
            }
            debug_assert!(col + (128 - row.leading_zeros() as usize) <= s.len());
            let mut value = [0u64; WORDS];
            for j in i + 1..4 {
                if row >> (j - i) & 1 != 0 {
                    value[0] ^= s[base + j];
                    if WORDS == 2 {
                        value[1] ^= t[base + j];
                    }
                }
            }
            let mut rest = row >> (4 - i);
            let mut next = block + 1;
            while rest != 0 {
                let entry = ring[next % 32][rest as usize & 15];
                for w in 0..WORDS {
                    value[w] ^= entry[w];
                }
                rest >>= 4;
                next += 1;
            }
            s[col] = value[0];
            if WORDS == 2 {
                t[col] ^= value[1];
            }
        }
        // The block 32 places ahead can be overwritten only now.
        let table = &mut ring[block % 32];
        for i in 0..4 {
            for j in 0..1 << i {
                let n = j + (1 << i);
                table[n][0] = table[j][0] ^ s[base + i];
                if WORDS == 2 {
                    table[n][1] = table[j][1] ^ t[base + i];
                }
            }
        }
    }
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
    bucket: usize,
    rows: (&[u64], &[u64]),
    store: (&[u64], &[u64]),
    mask: u64,
) -> Vec<u64> {
    // Two 16-word tables per block. Allow about 128 KiB per task.
    let chunk = (480 * 64 / step * bucket).min(4096);
    let mut out = vec![0; rows.0.len() / 2];
    out.par_chunks_mut(chunk).enumerate().for_each(|(k, out)| {
        let first = k * chunk;
        let base = start(first / bucket, step);
        let end = start((first + out.len() - 1) / bucket, step) + 128;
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
            let at = (start(bin / bucket, step) - base) / 4;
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

    // The serial encoder, with a plain sort and one set bit at a time.
    fn serial(
        buckets: usize,
        step: usize,
        pairs: bool,
        keys: &[StoreKey],
    ) -> Option<(Vec<u64>, Option<Vec<u64>>)> {
        let len = 4 * ((buckets - 1) * step / 64) + 128;
        let mut equations = vec![];
        for key in keys {
            for (b, row) in key.buckets.into_iter().zip(key.rows) {
                equations.push((b, row, key.amount));
            }
        }
        equations.sort_by_key(|e| e.0);
        let mut pivots = vec![0u128; len];
        let mut t = vec![0; len];
        for (b, mut row, mut rhs) in equations {
            let mut col = 4 * (b * step / 64);
            loop {
                if row == 0 {
                    return None;
                }
                let skip = row.trailing_zeros();
                row >>= skip;
                col += skip as usize;
                if pivots[col] == 0 {
                    pivots[col] = row;
                    t[col] = rhs;
                    break;
                }
                row ^= pivots[col];
                rhs ^= t[col];
            }
        }
        let mut s = Stream::public([17; 32]).bits(len);
        for col in (0..len).rev() {
            let mut row = pivots[col];
            if row == 0 {
                s[col] &= MASK;
                continue;
            }
            s[col] = 0;
            row ^= 1;
            while row != 0 {
                let at = col + row.trailing_zeros() as usize;
                s[col] ^= s[at];
                t[col] ^= t[at];
                row &= row - 1;
            }
        }
        Some((s, pairs.then_some(t)))
    }

    #[test]
    fn segment_limits_count_buckets() {
        for (buckets, threads, expected) in [(2, 2, 1), (2047, 4, 1), (2048, 1, 2), (9216, 2, 8)] {
            assert_eq!(segment_count(buckets, threads), expected);
        }
    }

    #[test]
    fn segments_match_the_serial_encoder() {
        for (buckets, step, n, parts) in [
            (4, 1, 5, 1),
            (8192, 1024, 500, 2),
            (12301, 1, 120, 3),
            (16403, 71, 14000, 4),
        ] {
            let words = Stream::for_test(76).bits(4 * n);
            let keys: Vec<_> = words
                .chunks_exact(4)
                .enumerate()
                .map(|(k, w)| StoreKey {
                    buckets: std::array::from_fn(|i| k * (buckets - 1) / n + i),
                    rows: std::array::from_fn(|i| {
                        u128::from(w[2 * i]) | (u128::from(w[2 * i + 1]) << 64)
                    }),
                    amount: k as u64 + 1,
                })
                .collect();
            for pairs in [false, true] {
                let expected = serial(buckets, step, pairs, &keys);
                assert!(expected.is_some());
                for segments in 1..=parts {
                    assert_eq!(
                        encode_segments(buckets, step, pairs, &keys, [17; 32], segments),
                        expected
                    );
                }
                assert_eq!(
                    encode_store(buckets, step, pairs, &keys, [17; 32]),
                    expected
                );
            }
        }
    }

    #[test]
    fn spills_cross_several_segments_and_can_be_dependent() {
        // The two rows at 255 leave a single bit at 256. Four pivots
        // in the next segment carry it on to 512 during replay.
        let mut keys = vec![
            StoreKey {
                buckets: [0, 4095],
                rows: [1, 24],
                amount: 11,
            },
            StoreKey {
                buckets: [3, 4095],
                rows: [8, 8],
                amount: 7,
            },
            StoreKey {
                buckets: [4096, 5120],
                rows: [1 | (1 << 64); 2],
                amount: 13,
            },
            StoreKey {
                buckets: [6144, 7168],
                rows: [1 | (1 << 64); 2],
                amount: 13,
            },
        ];
        let encode = |keys: &[StoreKey], pairs| encode_segments(12288, 1, pairs, keys, [17; 32], 3);
        for pairs in [false, true] {
            assert_eq!(encode(&keys, pairs), serial(12288, 1, pairs, &keys));
        }
        let (s, t) = encode(&keys, true).unwrap();
        assert_eq!((s[512], t.unwrap()[512]), (0, 11 ^ 7));

        // Only the replay can find either dependence.
        keys.push(StoreKey {
            buckets: [8192, 8193],
            rows: [1, 2],
            amount: 12,
        });
        assert!(serial(12288, 1, true, &keys).is_none());
        assert!(encode(&keys, true).is_none());
        assert!(encode(&keys, false).is_none());
        keys.pop();
        keys[2].rows[0] = 1;
        assert!(encode(&keys, true).is_none());
    }

    #[test]
    fn substitution_uses_the_last_block_and_all_four_offsets() {
        // The high bit of each first row reaches 127 columns ahead.
        // For offsets 1, 2 and 3 this uses the oldest table in the ring.
        for offset in 0..4 {
            let mut pivots = [0; 132];
            let mut s = [u64::MAX; 132];
            let mut t = [0; 132];
            pivots[offset] = 1 | (1 << 127);
            t[offset] = 3;
            for i in 128..132 {
                pivots[i] = (1 << (132 - i)) - 1;
                t[i] = i as u64;
            }
            substitute::<2>(&pivots, &mut s, &mut t);
            assert_eq!(&s[128..], &[0; 4]);
            assert_eq!(&t[128..], &[1, 3, 1, 131]);
            assert_eq!(s[offset], if offset == 0 { MASK } else { 0 });
            assert_eq!(t[offset], 3 ^ t[offset + 127]);
        }
    }

    #[test]
    fn equation_numbers_fit_in_a_word() {
        let last = u32::MAX as usize / CHOICES;
        assert_eq!(equation_count(last), Some(u32::MAX - 1));
        assert_eq!(equation_count(last + 1), None);
        assert_eq!(equation_count(usize::MAX / CHOICES + 1), None);
    }

    #[test]
    fn order_does_not_change_the_stores() {
        let mut stream = Stream::for_test(8);
        let keys: Vec<StoreKey> = (0..1200)
            .map(|k| {
                let words = stream.bits(4);
                StoreKey {
                    buckets: [k, k + 1],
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
            for (bucket, mut row) in key.buckets.into_iter().zip(key.rows) {
                let mut result = (0, 0);
                while row != 0 {
                    let i = bucket * 80 / 64 * 4 + row.trailing_zeros() as usize;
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
            buckets: [0, 1],
            rows: [1, 2],
            amount: 0,
        };
        let encode = |keys: &[StoreKey]| encode_store(4, 1, true, keys, [0; 32]);
        for (buckets, step) in [(1, 1), (4, usize::MAX)] {
            assert!(encode_store(buckets, step, false, &[], [0; 32]).is_none());
        }
        assert!(encode(&[key; 65]).is_none());
        assert!(encode(&[key]).is_some());
        assert!(encode(&[key, key]).is_none());
        assert!(encode(&[key, StoreKey { amount: 1, ..key }]).is_none());
        assert!(encode(&[StoreKey {
            rows: [1, 1],
            ..key
        }])
        .is_none());
        assert!(encode(&[StoreKey {
            rows: [1, 0],
            ..key
        }])
        .is_none());
        assert!(encode(&[StoreKey {
            buckets: [0, 4],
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
        for (bucket, step) in [(4, 1), (8, 77), (4, 1024)] {
            let buckets = 1051;
            let bins = bucket * buckets;
            let a = stream.bits(2 * bins);
            let b = stream.bits(2 * bins);
            let s = stream.bits(length(buckets, step));
            let t = stream.bits(s.len());
            let out = evaluate(step, bucket, (&a, &b), (&s, &t), MASK);
            for (i, v) in out.into_iter().enumerate() {
                let mut expected = 0;
                for j in 0..128 {
                    let bit = 1 << (j % 64);
                    let at = 4 * (i / bucket * step / 64) + j;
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
