//! Checks what a holder sends against the relation `Enc` in `research/mpc-three-party-engine.md`,
//! with as little of the engine's code as possible.

use std::collections::{HashMap, VecDeque};

use sha2::{Digest, Sha256, Sha512};

use super::super::math::{add, mul, pow, Stream, P};
use super::*;

/// All messages of one holder, and what its seeds expand to.
struct Sent {
    streams: [Stream; 3],
    messages: [VecDeque<Vec<u64>>; 3],
    plan: [u64; 4],
    holder: u64,
    /// The hash of each part of the table that is being read.
    hashes: Vec<Sha256>,
}

fn update(hash: &mut Sha256, words: &[u64]) {
    words.iter().for_each(|w| hash.update(w.to_le_bytes()));
}

impl Sent {
    fn of(plan: &Plan, holder: usize, rows: &HolderRows) -> (Sent, Vec<TableCommitment>) {
        let mut ends = vec![];
        let mut links = [0; 3].map(|_| {
            let (a, b) = Link::pair();
            ends.push(b);
            a
        });
        let commitments = share_rows(plan, holder, rows, &mut links).unwrap();
        drop(links);
        let mut messages: Vec<VecDeque<Vec<u64>>> = ends
            .into_iter()
            .map(|mut end| std::iter::from_fn(|| end.receive_any()).collect())
            .collect();
        let heads: Vec<Vec<u64>> = messages
            .iter_mut()
            .map(|m| m.pop_front().unwrap())
            .collect();
        let seed = |party: usize, at: usize| -> [u64; 4] {
            heads[party][5 + 4 * at..9 + 4 * at].try_into().unwrap()
        };
        for (party, head) in heads.iter().enumerate() {
            assert_eq!(head[..4], plan.digest());
            assert_eq!(head[4], holder as u64);
            assert_eq!(seed(party, 1), seed((party + 1) % 3, 0));
        }
        let sent = Sent {
            streams: [0, 1, 2].map(|part| Stream::new(seed(part, 0), &plan.digest())),
            messages: messages.try_into().ok().unwrap(),
            plan: plan.digest(),
            holder: holder as u64,
            hashes: vec![],
        };
        (sent, commitments)
    }

    fn begin_table(&mut self, table: u64) {
        self.hashes = (0..3)
            .map(|part| {
                let mut hash = Sha256::new();
                hash.update(b"sparq-mpc/three-party-commitment/1\0");
                update(&mut hash, &self.plan);
                update(&mut hash, &[self.holder, table, part as u64]);
                update(&mut hash, &self.streams[part].bits(4));
                hash
            })
            .collect();
    }

    fn end_table(&mut self, commitment: &TableCommitment) {
        for (hash, commitment) in self.hashes.drain(..).zip(commitment) {
            let mut bytes = vec![];
            commitment
                .iter()
                .for_each(|w| bytes.extend(w.to_le_bytes()));
            assert_eq!(hash.finalize().to_vec(), bytes);
        }
    }

    fn column(&mut self, len: usize) -> Vec<u64> {
        let cuts = [0, len / 3, 2 * len / 3, len];
        let mut parts = [0; 3].map(|_| vec![0; len]);
        let mut messages = [0, 1, 2].map(|p| self.messages[p].pop_front().unwrap().into_iter());
        for o in 0..3 {
            let range = cuts[o]..cuts[o + 1];
            for part in [o, (o + 1) % 3] {
                let drawn = self.streams[part].field(range.len());
                parts[part][range.clone()].copy_from_slice(&drawn);
            }
            for at in range {
                let one = messages[(o + 1) % 3].next().unwrap();
                assert_eq!(messages[(o + 2) % 3].next(), Some(one));
                parts[(o + 2) % 3][at] = one;
            }
        }
        assert!(messages.iter().all(|m| m.len() == 0));
        for (hash, part) in self.hashes.iter_mut().zip(&parts) {
            update(hash, part);
        }
        (0..len)
            .map(|i| add(add(parts[0][i], parts[1][i]), parts[2][i]))
            .collect()
    }

    fn reordering(&mut self, from: usize, len: usize) -> Vec<usize> {
        let first = self.streams[1].permutation(from);
        let second = self.streams[2].permutation(from);
        let words = self.messages[0].pop_front().unwrap();
        assert_eq!(self.messages[2].pop_front(), Some(words.clone()));
        let packed = |map: &[u32]| -> Vec<u64> {
            let place = |i: usize| map.get(i).map_or(0, |&m| u64::from(m));
            (0..map.len().div_ceil(2))
                .map(|w| place(2 * w) + (place(2 * w + 1) << 32))
                .collect()
        };
        update(&mut self.hashes[0], &words);
        update(&mut self.hashes[1], &packed(&first));
        update(&mut self.hashes[2], &packed(&second));
        let all: Vec<usize> = (0..len)
            .map(|j| words[j / 2] >> (32 * (j % 2)) & 0xffff_ffff)
            .map(|s2| first[second[s2 as usize] as usize] as usize)
            .collect();
        let mut different = all.clone();
        different.sort_unstable();
        different.dedup();
        assert_eq!(different.len(), len);
        all
    }
}

/// `id(k)` and `cand(k)`.
fn number_and_candidates(plan: &Plan, join: usize, k: u64) -> (u64, Vec<usize>) {
    let mut hash = Sha512::new();
    hash.update(b"sparq-mpc/three-party-run-key/1\0");
    hash.update(plan.run);
    hash.update((join as u64).to_le_bytes());
    let term = format!("sparq-mpc/three-party-key/1\0<https://example.org/{join}/{k}>");
    hash.update(Sha256::digest(term));
    let h = hash.finalize();
    let id = u128::from_le_bytes(h[32..48].try_into().unwrap()) % u128::from(P);
    let mut candidates: Vec<usize> = vec![];
    for i in 0..4 {
        let w = u64::from_le_bytes(h[8 * i..8 * i + 8].try_into().unwrap());
        let free: Vec<usize> = (0..plan.sizes[join].bins)
            .filter(|b| !candidates.contains(b))
            .collect();
        candidates.push(free[((u128::from(w) * free.len() as u128) >> 64) as usize]);
    }
    ((id as u64).max(1), candidates)
}

fn value_at(coefficients: &[u64], x: u64) -> u64 {
    coefficients
        .iter()
        .rev()
        .fold(0, |sum, &c| add(mul(sum, x), c))
}

fn check_register(sent: &mut Sent, plan: &Plan, join: usize, load: usize, rows: &[(u64, u64)]) {
    let bins = plan.sizes[join].bins;
    let q = sent.column(bins * load);
    let pairs = plan.query.joins[join].weight != Weight::Once;
    let c = if pairs {
        sent.column(bins * load)
    } else {
        vec![]
    };
    let mut amounts: HashMap<u64, u64> = HashMap::new();
    for &(k, amount) in rows {
        *amounts.entry(k).or_default() += amount;
    }
    let keys: Vec<(u64, Vec<usize>, u64)> = amounts
        .into_iter()
        .map(|(k, a)| {
            let (id, candidates) = number_and_candidates(plan, join, k);
            (id, candidates, a)
        })
        .collect();
    for bin in 0..bins {
        let here: Vec<_> = keys.iter().filter(|k| k.1.contains(&bin)).collect();
        let mut polynomial = q[bin * load..][..load].to_vec();
        polynomial.push(1);
        // Two polynomials of degree `load` with the same leading 1 are equal if they agree at
        // `load` places.
        for x in 1..=load as u64 {
            let roots = here.iter().fold(1, |p, k| mul(p, add(x, P - k.0)));
            let expected = mul(roots, pow(x, (load - here.len()) as u64));
            assert_eq!(value_at(&polynomial, x), expected);
        }
        if pairs {
            for (id, _, amount) in here {
                assert_eq!(value_at(&c[bin * load..][..load], *id), *amount);
            }
        }
    }
}

/// Checks the powers and returns `β` of each join.
fn check_powers(
    sent: &mut Sent,
    plan: &Plan,
    rows: &[(Vec<u64>, usize, u64)],
) -> Vec<HashMap<u64, usize>> {
    let mut places = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let (s, t) = (sizes.columns, sizes.rows);
        let low = sent.column(sizes.bins * (s - 1));
        let high = sent.column(sizes.bins * (t - 1));
        assert!(s > 1);
        let in_bin: Vec<u64> = (0..sizes.bins).map(|b| low[b * (s - 1)]).collect();
        for (b, &x) in in_bin.iter().enumerate() {
            assert!((1..s).all(|i| low[b * (s - 1) + i - 1] == pow(x, i as u64)));
            assert!((1..t).all(|i| high[b * (t - 1) + i - 1] == pow(x, (s * i) as u64)));
        }
        let mut place = HashMap::new();
        for (keys, ..) in rows {
            let (id, candidates) = number_and_candidates(plan, join, keys[join]);
            let bin = candidates.into_iter().find(|&b| in_bin[b] == id).unwrap();
            place.insert(keys[join], bin);
        }
        assert_eq!(in_bin.iter().filter(|&&x| x != 0).count(), place.len());
        places.push(place);
    }
    places
}

fn check_fact(sent: &mut Sent, plan: &Plan, rows: &[(Vec<u64>, usize, u64)]) {
    let places = check_powers(sent, plan, rows);
    let groups = plan.query.groups;
    let shows = groups > 1 && plan.query.output == Output::Total;
    if places.len() == 1 && groups <= MAX_COLUMN_GROUPS {
        let bins = plan.sizes[0].bins;
        let mut expected = vec![0; groups * bins];
        let mut exists = expected.clone();
        for (keys, group, value) in rows {
            expected[group * bins + places[0][&keys[0]]] += value;
            exists[group * bins + places[0][&keys[0]]] = 1;
        }
        if shows {
            expected.extend(exists);
        }
        assert_eq!(sent.column(expected.len()), expected);
        return;
    }

    let limit = *plan.query.fact_rows.iter().max().unwrap();
    let wide = limit + if groups > 1 { groups } else { 0 };
    let mut v = sent.column(if shows { 2 * wide } else { wide });
    let exists = v.split_off(wide);
    // For each join, the bin that each place of `last` gets its weight from, or `None`. Weight
    // `b + 1` of bin `b` goes through the reorderings as in a run.
    let mut from = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let kept = sizes.bins.min(limit);
        let first = sent.reordering(sizes.bins, kept);
        let second = sent.reordering(kept + limit, limit);
        let third = if join > 0 || groups > 1 {
            sent.reordering(wide, wide)
        } else {
            (0..wide).collect()
        };
        let ordered: Vec<i64> = first.iter().map(|&b| b as i64 + 1).collect();
        let mut steps: Vec<i64> = (0..kept)
            .map(|i| ordered[i] - if i > 0 { ordered[i - 1] } else { 0 })
            .collect();
        steps.resize(kept + limit, 0);
        let mut sum = 0;
        let mut weights: Vec<i64> = second
            .iter()
            .map(|&at| {
                sum += steps[at];
                sum
            })
            .collect();
        weights.resize(wide, 0);
        from.push(third.iter().map(|&at| weights[at]).collect::<Vec<_>>());
    }
    let ends = if groups > 1 {
        sent.reordering(wide, groups)
    } else {
        vec![wide - 1]
    };
    let mut merged: HashMap<(Vec<i64>, usize), u64> = HashMap::new();
    for (keys, group, value) in rows {
        let bins = keys.iter().zip(&places).map(|(k, p)| p[k] as i64 + 1);
        *merged.entry((bins.collect(), *group)).or_default() += value;
    }
    let mut at = 0;
    for (group, end) in ends.into_iter().enumerate() {
        for place in at..=end {
            let weights: Vec<i64> = from.iter().map(|f| f[place]).collect();
            match merged.remove(&(weights, group)) {
                Some(value) => {
                    assert_eq!(v[place], value);
                    assert!(place < end || groups == 1);
                    assert!(!shows || exists[place] == 1);
                }
                None => {
                    assert_eq!(v[place], 0);
                    assert!(!shows || exists[place] == 0);
                }
            }
        }
        at = end + 1;
    }
    assert!(merged.is_empty());
    assert!(v[at..]
        .iter()
        .chain(&exists[at.min(exists.len())..])
        .all(|&x| x == 0));
}

#[test]
fn what_a_holder_sends_is_what_the_design_record_says() {
    let mut stream = Stream::for_test(9);
    for (weights, groups) in [
        (vec![PAIRS], 1),
        (vec![PAIRS], 3),
        (vec![Weight::Once], MAX_COLUMN_GROUPS + 1),
        (vec![Weight::Once, PAIRS], 1),
        (vec![Weight::Once, PAIRS], 3),
    ] {
        let registers = vec![&[7usize, 0, 30][..]; weights.len()];
        let tables = random_tables(&mut stream, &[4, 5, 20], &registers, 12, groups);
        for output in [Output::Total, Output::Above(3)] {
            let query = tables.query(&weights, groups, output);
            let plan = Plan::new(query, [21; 32]).unwrap();
            let mut text = format!("sparq-mpc/three-party-plan/1\0{}", plan.to_text());
            for sizes in &plan.sizes {
                let loads = sizes.loads.iter().map(|(h, load)| format!(" {h}:{load}"));
                let (loads, bins) = (loads.collect::<String>(), sizes.bins);
                text += &format!("sizes {bins} {} {}{loads}\n", sizes.rows, sizes.columns);
            }
            assert_eq!(plan.digest(), plan::words(&Sha256::digest(text)));
            for (holder, rows) in tables.rows().iter().enumerate() {
                let (mut sent, commitments) = Sent::of(&plan, holder, rows);
                let mut commitment = commitments.iter();
                for join in 0..weights.len() {
                    let load = plan.sizes[join].loads.iter().find(|l| l.0 == holder);
                    if let Some(&(_, load)) = load {
                        sent.begin_table(join as u64);
                        let rows = &tables.registers[join][holder];
                        check_register(&mut sent, &plan, join, load, rows);
                        sent.end_table(commitment.next().unwrap());
                    }
                }
                sent.begin_table(weights.len() as u64);
                check_fact(&mut sent, &plan, &tables.fact[holder]);
                sent.end_table(commitment.next().unwrap());
                assert!(commitment.next().is_none());
                let list: Vec<u64> = commitments.concat().concat();
                for messages in &mut sent.messages {
                    assert_eq!(messages.pop_front(), Some(list.clone()));
                    assert!(messages.is_empty());
                }
            }
        }
    }
}
