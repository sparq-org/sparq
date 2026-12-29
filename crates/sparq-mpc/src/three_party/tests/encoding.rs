//! Checks what a holder sends against the relation `Enc` in `research/mpc-three-party-engine.md`,
//! with as little of the engine's code as possible.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write;

use sha2::{Digest, Sha256, Sha512};

use super::super::math::{add, Stream};
use super::*;
use chacha20::{
    rand_core::{Rng, SeedableRng},
    ChaCha20Rng,
};

/// All messages of one holder, and what its seeds expand to.
struct Sent {
    streams: [Stream; 3],
    messages: [VecDeque<Vec<u64>>; 3],
    plan: [u64; 4],
    holder: u64,
    /// For each fact table and join.
    placement: Vec<Vec<Vec<(JoinKey, usize)>>>,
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
        let (commitments, openings) =
            share_rows_with_openings(plan, holder, rows, &mut links).unwrap();
        let mut placement = vec![];
        for opening in openings {
            if opening.table >= plan.sizes.len() {
                assert_eq!(opening.table, plan.sizes.len() + placement.len());
                assert_eq!(opening.placement.len(), plan.sizes.len());
                placement.push(opening.placement);
            } else {
                assert!(opening.placement.is_empty());
            }
        }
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
            placement,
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

    fn parts(&mut self, len: usize, xor: bool) -> [Vec<u64>; 3] {
        let cuts = [0, len / 3, 2 * len / 3, len];
        let mut parts = [0; 3].map(|_| vec![0; len]);
        let mut messages = [0, 1, 2].map(|p| self.messages[p].pop_front().unwrap().into_iter());
        for o in 0..3 {
            let range = cuts[o]..cuts[o + 1];
            for part in [o, (o + 1) % 3] {
                let drawn = if xor {
                    self.streams[part].bits(range.len())
                } else {
                    self.streams[part].field(range.len())
                };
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
        parts
    }

    fn column(&mut self, len: usize, xor: bool) -> Vec<u64> {
        let parts = self.parts(len, xor);
        (0..len)
            .map(|i| {
                if xor {
                    parts[0][i] ^ parts[1][i] ^ parts[2][i]
                } else {
                    add(add(parts[0][i], parts[1][i]), parts[2][i])
                }
            })
            .collect()
    }

    fn reordering(&mut self, [a, b, c]: [usize; 3], from: usize, len: usize) -> Vec<usize> {
        let part = |x: usize, y: usize| if (x + 1) % 3 == y { y } else { x };
        let first = self.streams[part(a, b)].permutation(from);
        let second = self.streams[part(b, c)].permutation(from);
        let words = self.messages[a].pop_front().unwrap();
        assert_eq!(self.messages[c].pop_front(), Some(words.clone()));
        assert_eq!(words.len(), len.div_ceil(2));
        if len % 2 == 1 {
            assert_eq!(words.last().unwrap() >> 32, 0);
        }
        let packed = |map: &[u32]| -> Vec<u64> {
            let place = |i: usize| map.get(i).map_or(0, |&m| u64::from(m));
            (0..map.len().div_ceil(2))
                .map(|w| place(2 * w) + (place(2 * w + 1) << 32))
                .collect()
        };
        update(&mut self.hashes[part(a, c)], &words);
        update(&mut self.hashes[part(a, b)], &packed(&first));
        update(&mut self.hashes[part(b, c)], &packed(&second));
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

/// Draw from a shrinking list of free buckets.
fn candidates(plan: &Plan, join: usize, k: u64) -> Vec<(usize, u128)> {
    let mut hash = Sha512::new();
    hash.update(b"sparq-mpc/three-party-run-key/3\0");
    hash.update(plan.run);
    hash.update((join as u64).to_le_bytes());
    let term = format!("sparq-mpc/three-party-key/1\0<https://example.org/{join}/{k}>");
    hash.update(Sha256::digest(term));
    let h = hash.finalize();
    let size = &plan.sizes[join];
    let mut free: Vec<_> = (0..size.bins / size.bucket).collect();
    (0..2)
        .map(|i| {
            let w = u64::from_le_bytes(h[8 * i..][..8].try_into().unwrap());
            let bucket = free.remove(((u128::from(w) * free.len() as u128) >> 64) as usize);
            let row = u128::from_le_bytes(h[16 * (i + 1)..][..16].try_into().unwrap());
            (bucket, row)
        })
        .collect()
}

/// Dense elimination by column. Clear above and below each pivot so
/// its value follows directly from the free columns.
fn check_register(
    sent: &mut Sent,
    plan: &Plan,
    join: usize,
    step: usize,
    rows: &[(u64, u64)],
) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
    let start = |b: usize| (b * step / 64) * 4;
    let len = start(plan.sizes[join].bins / plan.sizes[join].bucket - 1) + 128;
    let mut amounts = HashMap::<u64, u64>::new();
    for &(k, a) in rows {
        *amounts.entry(k).or_default() += a;
    }
    let mut equations = vec![];
    for (k, a) in amounts {
        for (b, row) in candidates(plan, join, k) {
            let mut coeff = vec![false; len];
            for j in 0..128 {
                coeff[start(b) + j] = row >> j & 1 == 1;
            }
            equations.push((coeff, a));
        }
    }
    let mut pivots = vec![];
    for col in 0..len {
        let rank = pivots.len();
        let Some(i) = (rank..equations.len()).find(|&i| equations[i].0[col]) else {
            continue;
        };
        equations.swap(i, rank);
        let (row, rhs) = equations[rank].clone();
        for (j, (r, v)) in equations.iter_mut().enumerate() {
            if j != rank && r[col] {
                for (x, y) in r.iter_mut().zip(&row) {
                    *x ^= *y;
                }
                *v ^= rhs;
            }
        }
        pivots.push(col);
    }
    assert_eq!(pivots.len(), equations.len());
    let mut h = Sha256::new();
    h.update(b"sparq-mpc/three-party-store/1\0");
    update(&mut h, &sent.plan);
    update(&mut h, &[sent.holder, join as u64]);
    let seed = h.finalize().into();
    assert_eq!(store_key(&sent.plan, sent.holder as usize, join), seed);
    let mut rng = ChaCha20Rng::from_seed(seed);
    let mut s: Vec<_> = (0..len)
        .map(|i| {
            if i % 4096 == 0 {
                rng.set_stream((i / 4096) as u64);
                rng.set_word_pos(0);
            }
            rng.next_u64() & 0x7fff_ffff_ffff_ffff
        })
        .collect();
    let mut t = vec![0; len];
    for (&col, (row, rhs)) in pivots.iter().zip(equations) {
        s[col] = 0;
        s[col] = row
            .iter()
            .zip(&s)
            .filter(|(b, _)| **b)
            .fold(0, |v, (_, x)| v ^ x);
        t[col] = rhs;
    }
    assert_eq!(sent.column(len, true), s);
    let spec = &plan.query.joins[join];
    let mut packed = vec![];
    if let Weight::Pairs { max_amount } = spec.weight {
        let max = spec.register_rows[sent.holder as usize] as u64 * max_amount;
        let bits = max.max(1).ilog2() as usize + 1;
        packed = t
            .chunks(64 / bits)
            .map(|c| c.iter().enumerate().map(|(i, x)| x << (i * bits)).sum())
            .collect();
        assert_eq!(sent.column(packed.len(), true), packed);
    }
    (s, t, packed)
}

/// Rebuild the assignment independently. A zero row can now be occupied,
/// so its bin cannot be recovered by looking for the row on the wire.
fn assigned(plan: &Plan, join: usize, mut keys: Vec<u64>) -> HashMap<u64, usize> {
    keys.sort_unstable_by_key(|k| {
        let term = format!("sparq-mpc/three-party-key/1\0<https://example.org/{join}/{k}>");
        let hash = Sha256::digest(term);
        std::array::from_fn::<_, 4, _>(|i| {
            u64::from_le_bytes(hash[8 * i..8 * i + 8].try_into().unwrap())
        })
    });
    keys.dedup();
    let mut owner = HashMap::new();
    for key in keys {
        // Search in breadth order, keeping the entire path for these small examples.
        let mut seen = std::collections::HashSet::new();
        let mut queue = VecDeque::from([(key, vec![])]);
        'search: loop {
            let (k, path) = queue.pop_front().unwrap();
            let width = plan.sizes[join].bucket;
            for bin in candidates(plan, join, k)
                .into_iter()
                .flat_map(|(u, _)| u * width..(u + 1) * width)
            {
                if seen.insert(bin) {
                    let mut next = path.clone();
                    next.push((bin, k));
                    if let Some(&other) = owner.get(&bin) {
                        queue.push_back((other, next));
                    } else {
                        owner.extend(next);
                        break 'search;
                    }
                }
            }
        }
    }
    owner.into_iter().map(|(b, k)| (k, b)).collect()
}

/// The rows of one part of a holder's fact table: a third, after merging and sorting by the
/// hashes of the keys and by the group.
fn part_of(plan: &Plan, tables: &Tables, h: usize, part: usize) -> Tables {
    let mut merged = std::collections::BTreeMap::new();
    for (keys, group, value) in &tables.fact[h] {
        let hashes: Vec<_> = keys.iter().enumerate().map(|(j, &k)| key(j, k)).collect();
        merged.entry((hashes, *group)).or_insert((keys, 0)).1 += value;
    }
    let most = *plan.query.fact_rows.iter().max().unwrap();
    let rows = merged
        .into_iter()
        .map(|((_, group), (keys, value))| (keys.clone(), group, value))
        .skip(part * most.div_ceil(plan.parts))
        .take(most.div_ceil(plan.parts));
    let mut tables = tables.clone();
    tables.fact[h] = rows.collect();
    tables
}

fn check_rows(
    sent: &mut Sent,
    plan: &Plan,
    tables: &Tables,
    part: usize,
) -> Vec<HashMap<u64, usize>> {
    let h = sent.holder as usize;
    let mut places = vec![];
    for (j, size) in plan.sizes.iter().enumerate() {
        let words = sent.column(2 * size.bins, true);
        let placed = assigned(plan, j, tables.fact[h].iter().map(|r| r.0[j]).collect());
        let mut expected_places: Vec<_> = placed.iter().map(|(&k, &b)| (key(j, k), b)).collect();
        expected_places.sort_unstable();
        assert!(sent.placement[part][j] == expected_places);
        let spec = &plan.query.joins[j];
        let multiple = spec.register_rows.iter().filter(|&&n| n > 0).count() > 1;
        let mut expected = vec![0; size.bins];
        for (&k, &b) in &placed {
            let own = multiple && tables.registers[j][h].iter().any(|&(r, _)| r == k);
            let (_, row) = candidates(plan, j, k)
                .into_iter()
                .find(|&(u, _)| u == b / size.bucket)
                .expect("bin in a candidate bucket");
            if !own || matches!(spec.weight, Weight::Pairs { .. }) {
                expected[b] = row;
            }
        }
        for (pair, row) in words.chunks_exact(2).zip(expected) {
            assert_eq!(u128::from(pair[0]) | u128::from(pair[1]) << 64, row);
        }
        places.push(placed);
    }
    places
}

/// Checks all fact tables of a holder that shares nothing else.
fn check_facts(sent: &mut Sent, plan: &Plan, tables: &Tables, commitments: &[TableCommitment]) {
    assert_eq!(commitments.len(), plan.parts);
    for (part, commitment) in commitments.iter().enumerate() {
        sent.begin_table((plan.sizes.len() + part) as u64);
        check_fact(sent, plan, tables, part);
        sent.end_table(commitment);
    }
}

fn check_fact(sent: &mut Sent, plan: &Plan, tables: &Tables, part: usize) {
    let h = sent.holder as usize;
    let tables = &part_of(plan, tables, h, part);
    let rows = &tables.fact[h];
    let places = check_rows(sent, plan, tables, part);
    let own = |j: usize| {
        let spec = &plan.query.joins[j];
        if !matches!(spec.weight, Weight::Pairs { .. })
            || spec.register_rows[h] == 0
            || spec.register_rows.iter().filter(|&&n| n > 0).count() == 1
        {
            return None;
        }
        let mut a = vec![0; plan.sizes[j].bins];
        for &(k, v) in &tables.registers[j][h] {
            if let Some(&b) = places[j].get(&k) {
                a[b] += v;
            }
        }
        Some(a)
    };
    let groups = plan.query.groups;
    let shows = groups > 1 && plan.query.output == Output::Total;
    if !plan.needs_rows() {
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
        assert_eq!(sent.column(expected.len(), false), expected);
        if let Some(amounts) = own(0) {
            let sums: Vec<u64> = expected
                .chunks(bins)
                .map(|column| column.iter().zip(&amounts).map(|(&v, &a)| v * a).sum())
                .collect();
            assert_eq!(sent.column(sums.len(), false), sums);
        }
        return;
    }

    let most = *plan.query.fact_rows.iter().max().unwrap();
    let limit = most.div_ceil(plan.parts);
    let wide = limit + if groups > 1 { groups } else { 0 };
    let mut v = sent.column(if shows { 2 * wide } else { wide }, false);
    let exists = v.split_off(wide);
    for a in (0..places.len()).filter_map(own) {
        assert_eq!(sent.column(a.len(), false), a);
    }
    let holders = plan
        .query
        .fact_rows
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let f = holders
        .iter()
        .position(|&h| h == sent.holder as usize)
        .unwrap();
    let t = if plan.parts == 3 {
        part
    } else {
        3 * f / holders.len()
    };
    let distinct: std::collections::HashSet<_> =
        rows.iter().map(|(keys, g, _)| (keys, g)).collect();
    let mut from = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let c = (t + join) % 3;
        let (p, q) = ((c + 1) % 3, (c + 2) % 3);
        let (first, last) = if t == c {
            ([p, q, c], [p, c, q])
        } else if t == p {
            ([p, q, c], [c, p, q])
        } else {
            ([q, p, c], [c, q, p])
        };
        let spread = (sizes.bins + limit).max(wide);
        let map = sent.reordering(first, spread, spread);
        let order = sent.reordering(last, spread, wide);
        let mut count = vec![0usize; sizes.bins];
        for (keys, _) in &distinct {
            count[places[join][&keys[join]]] += 1;
        }
        // Each bin starts with its own difference. Trace its number to
        // exactly the occupied places. Unused places have no source row.
        let mut bins = vec![0i64; spread];
        let mut at = 0;
        for (b, n) in count.into_iter().enumerate() {
            assert_eq!(map[at], b);
            bins[at..at + n].fill(b as i64 + 1);
            at += n.max(1);
        }
        assert!(map
            .iter()
            .copied()
            .filter(|&i| i >= sizes.bins)
            .eq(sizes.bins..spread));
        from.push(order.into_iter().map(|i| bins[i]).collect::<Vec<_>>());
    }
    let ends = if groups > 1 {
        sent.reordering([(t + 1) % 3, (t + 2) % 3, t], wide, groups)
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
        let size = distinct.iter().filter(|(_, g)| **g == group).count();
        if groups > 1 {
            assert_eq!(end, at + size);
        }
        for place in at..at + size {
            let weights: Vec<i64> = from.iter().map(|f| f[place]).collect();
            assert_eq!(merged.remove(&(weights, group)), Some(v[place]));
            assert!(!shows || exists[place] == 1);
        }
        at += size;
        if groups > 1 {
            assert_eq!(v[at], 0);
            assert!(!shows || exists[at] == 0);
            at += 1;
        }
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
        (vec![Weight::Once], 3),
        (vec![Weight::Absent], 3),
        (vec![PAIRS, Weight::Once, PAIRS], 3),
        (vec![Weight::Once], 33),
        (vec![Weight::Once, PAIRS], 1),
        (vec![Weight::Once, PAIRS], 3),
        (vec![Weight::Once, PAIRS, Weight::Once], 3),
    ] {
        let registers = vec![&[7usize, 0, 30][..]; weights.len()];
        let tables = random_tables(&mut stream, &[4, 5, 20], &registers, 12, groups);
        for output in [Output::Total, Output::Above(3)] {
            let query = tables.query(&weights, groups, output);
            for layout in layouts(weights.len(), groups) {
                let plan = Plan::new(
                    Query {
                        layout,
                        ..query.clone()
                    },
                    [21; 32],
                )
                .unwrap();
                let mut text = format!("sparq-mpc/three-party-plan/6\0{}", plan.to_text());
                for sizes in &plan.sizes {
                    let steps = sizes.steps.iter().map(|(h, step)| format!(" {h}:{step}"));
                    let (steps, bins) = (steps.collect::<String>(), sizes.bins);
                    text += &format!("sizes {bins} {}{steps}\n", sizes.bucket);
                }
                text += &match (plan.needs_rows(), plan.parts) {
                    (true, parts) => format!("layout rows {parts}\n"),
                    (false, _) => "layout columns\n".to_string(),
                };
                assert_eq!(plan.digest(), plan::words(&Sha256::digest(text)));
                for (holder, rows) in tables.rows().iter().enumerate() {
                    let (mut sent, commitments) = Sent::of(&plan, holder, rows);
                    let mut commitment = commitments.iter();
                    for join in 0..weights.len() {
                        let step = plan.sizes[join].steps.iter().find(|l| l.0 == holder);
                        if let Some(&(_, step)) = step {
                            sent.begin_table(join as u64);
                            let rows = &tables.registers[join][holder];
                            check_register(&mut sent, &plan, join, step, rows);
                            sent.end_table(commitment.next().unwrap());
                        }
                    }
                    for part in 0..plan.parts {
                        sent.begin_table((weights.len() + part) as u64);
                        check_fact(&mut sent, &plan, &tables, part);
                        sent.end_table(commitment.next().unwrap());
                    }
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
}

#[test]
fn empty_bins_match_but_have_zero_values_indicators_and_amounts() {
    let tables = Tables {
        fact: vec![vec![(vec![1], 0, 7), (vec![1], 1, 0)], vec![], vec![]],
        registers: vec![vec![vec![], vec![(1, 3)], vec![(1, 5)]]],
    };
    let rows = tables.rows();
    for weight in [Weight::Once, Weight::Absent, PAIRS] {
        for (limit, together) in [(4, true), (5000, false)] {
            let groups = 16;
            let mut query = tables.query(&[weight], groups, Output::Total);
            query.fact_rows[0] = limit;
            query.layout = Layout::Columns;
            let plan = Plan::new(query.clone(), [71; 32]).unwrap();
            assert_eq!(plan.sums_with_tests(), together);
            let sizes = &plan.sizes[0];
            let bins = sizes.bins;
            let (mut fact, _) = Sent::of(&plan, 0, &rows[0]);
            fact.begin_table(1);
            let parts = fact.parts(2 * bins, true);
            let values = fact.column(2 * groups * bins, false);
            let empty =
                |b: usize| (2 * b..2 * b + 2).all(|i| parts[0][i] ^ parts[1][i] ^ parts[2][i] == 0);
            assert_eq!((0..bins).filter(|&b| empty(b)).count(), bins - 1);
            for b in 0..bins {
                for g in 0..groups {
                    let present = !empty(b) && g < 2;
                    assert_eq!(values[g * bins + b], if present && g == 0 { 7 } else { 0 });
                    assert_eq!(values[(groups + g) * bins + b], u64::from(present));
                }
            }

            // Check both inner products before a zero value can hide a bad amount.
            for &(h, step) in &sizes.steps {
                let (mut register, _) = Sent::of(&plan, h, &rows[h]);
                register.begin_table(0);
                let len = store::length(bins / sizes.bucket, step);
                let evaluate = |table: [Vec<u64>; 3], mask| {
                    let mut result = vec![0; bins];
                    for i in 0..3 {
                        let j = (i + 1) % 3;
                        let share = store::evaluate(
                            step,
                            sizes.bucket,
                            (&parts[i], &parts[j]),
                            (&table[i], &table[j]),
                            mask,
                        );
                        for (x, y) in result.iter_mut().zip(share) {
                            *x ^= y;
                        }
                    }
                    result
                };
                assert_eq!(
                    evaluate(register.parts(len, true), math::MASK),
                    vec![0; bins]
                );
                if let Some(bits) = plan.query.joins[0].bits(h) {
                    let packed = register.parts(len.div_ceil(64 / bits), true);
                    let t = packed
                        .map(|words| (0..len).map(|i| store::unpack(&words, i, bits)).collect());
                    let amount = tables.registers[0][h][0].1;
                    for (b, a) in evaluate(t, (1 << bits) - 1).into_iter().enumerate() {
                        assert_eq!(a, if empty(b) { 0 } else { amount });
                    }
                }
            }
            let mut expected = vec![None; groups];
            if weight != Weight::Absent {
                expected[0] = Some(if weight == PAIRS { 56 } else { 7 });
                expected[1] = Some(0);
            }
            let outcomes = run_in_process(&plan, &rows).unwrap();
            assert_eq!(outcomes[0].answer, Answer::Totals(expected));
            query.layout = Layout::Rows;
            let by_row = Plan::new(query, [71; 32]).unwrap();
            let (mut fact, _) = Sent::of(&by_row, 0, &rows[0]);
            fact.begin_table(1);
            check_fact(&mut fact, &by_row, &tables, 0);
            assert_eq!(
                run_in_process(&by_row, &rows).unwrap()[0].answer,
                outcomes[0].answer
            );
        }
    }
}

#[test]
fn a_chain_carries_weights_only_from_occupied_bins() {
    let tables = Tables {
        fact: vec![
            vec![
                (vec![1, 2], 0, 5),
                (vec![1, 3], 1, 7),
                (vec![4, 2], 2, 11),
                (vec![1, 2], 3, 0),
            ],
            vec![],
        ],
        registers: vec![vec![vec![], vec![(1, 3)]], vec![vec![], vec![(2, 5)]]],
    };
    let rows = tables.rows();
    for weights in [
        [Weight::Once, PAIRS],
        [PAIRS, Weight::Once],
        [Weight::Once; 2],
        [Weight::Absent; 2],
    ] {
        let mut query = tables.query(&weights, 5, Output::Total);
        query.fact_rows[0] = 8;
        let plan = Plan::new(query, [43; 32]).unwrap();
        assert!(plan.sizes.iter().all(|s| s.bins > 2));
        let (mut sent, _) = Sent::of(&plan, 0, &rows[0]);
        sent.begin_table(2);
        // Give each bin a distinct nonzero weight and trace it to the final rows.
        check_fact(&mut sent, &plan, &tables, 0);
        let expected = tables.totals(&plan.query);
        let outcomes = run_in_process(&plan, &rows).unwrap();
        assert_eq!(outcomes[0].answer, Answer::Totals(expected));
    }
}

#[test]
fn store_vector_for_an_independent_encoder() {
    let tables = Tables {
        fact: vec![vec![(vec![1], 0, 6), (vec![2], 0, 11)], vec![]],
        registers: vec![vec![vec![], vec![(1, 7), (5, 1), (9, 12)]]],
    };
    let run = std::array::from_fn(|i| i as u8);
    let mut out = String::new();
    store_example(&mut out, &tables, 3, run, &[1, 2]);
    own_register_vector(&mut out, tables, run);

    // Enough keys for buckets of eight and for a full first bucket.
    let keys = 1..=80;
    let tables = Tables {
        fact: vec![keys.map(|k| (vec![k], 0, k)).collect(), vec![]],
        registers: vec![vec![vec![], vec![(SECOND, 7), (81, 1), (82, 12)]]],
    };
    out += "\n# A second plan. Holder 0 has the 80 fact rows with key <https://example.org/0/k>,\n";
    out += "# group 0 and value k, for k from 1 to 80. Two of them are shown at the end.\n";
    let plan = store_example(&mut out, &tables, 60, run, &[SECOND, 2]);
    let sizes = &plan.sizes[0];
    let (u, _) = candidates(&plan, 0, SECOND)[1];
    assert!(sizes.bucket == 8 && sizes.buckets() >= 5 && store::start(u, sizes.steps[0].1) > 0);
    assert!(out.contains(&format!("chosen 1 bucket {u} ")));
    assert_eq!(
        out,
        include_str!("../../../tests/data/three-party-store.txt")
    );
}

/// A key that the second plan of the example puts in its second bucket.
const SECOND: u64 = 26;

// Holder 1 has the only register, of at most `limit` rows. `shown` are the fact keys whose lookups
// are written.
fn store_example(
    out: &mut String,
    tables: &Tables,
    limit: usize,
    run: [u8; 32],
    shown: &[u64],
) -> Plan {
    let mut query = tables.query(&[Weight::Pairs { max_amount: 15 }], 1, Output::Total);
    query.joins[0].register_rows[1] = limit;
    let plan = Plan::new(query, run).unwrap();
    let (holder, join) = (1, 0);
    let sizes = &plan.sizes[join];
    let bins = sizes.bins;
    let (h, q) = sizes.steps[0];
    assert_eq!(h, holder);
    let bits = plan.query.joins[join].bits(holder).unwrap();
    let bucket = sizes.bucket;
    let buckets = bins / bucket;
    let suffix = format!("sizes {bins} {bucket} {holder}:{q}\nlayout columns\n");
    let hash = Sha256::digest(format!(
        "sparq-mpc/three-party-plan/6\0{}{suffix}",
        plan.to_text()
    ));
    let digest = plan::words(&hash);
    assert_eq!(plan.digest(), digest);
    let mut stream_hash = Sha256::new();
    stream_hash.update(b"sparq-mpc/three-party-store/1\0");
    stream_hash.update(hash);
    update(&mut stream_hash, &[holder as u64, join as u64]);
    let stream: [u8; 32] = stream_hash.finalize().into();
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    write!(out, "plan\n{}end_plan\n{suffix}", plan.to_text()).unwrap();
    writeln!(out, "digest {}", hex(&hash)).unwrap();
    writeln!(
        out,
        "holder {holder}\njoin {join}\nstream_key {}",
        hex(&stream)
    )
    .unwrap();
    writeln!(
        out,
        "B {bins}\nbucket {bucket}\nM {buckets}\nq {q}\nl {bits}"
    )
    .unwrap();
    *out +=
        "# Hashes and stream key are hex bytes. Rows, stores and dot products are hex integers.\n";
    let describe = |out: &mut String, k: u64| {
        let key = key(join, k).store_rows(plan.run(), join, buckets);
        let term = format!("<https://example.org/{join}/{k}>");
        let hash = Sha256::digest(format!("sparq-mpc/three-party-key/1\0{term}"));
        writeln!(out, "key {term}\nkey_hash {}", hex(&hash)).unwrap();
        for (i, (b, r)) in candidates(&plan, join, k).into_iter().enumerate() {
            assert_eq!((key.buckets[i], key.rows[i]), (b, r));
            writeln!(out, "candidate {i} bucket {b} row {r:032x}").unwrap();
        }
        key
    };
    let register = &tables.registers[join][holder];
    let mut keys = vec![];
    for &(k, amount) in register {
        writeln!(out, "\nregister amount {amount}").unwrap();
        let mut row = describe(out, k);
        row.amount = amount;
        keys.push(row);
    }
    let rows = tables.rows();
    let (mut sent, _) = Sent::of(&plan, holder, &rows[holder]);
    sent.begin_table(join as u64);
    let (s, t, packed) = check_register(&mut sent, &plan, join, q, register);
    let (matches, amounts) = encode_store(buckets, q, true, &keys, stream).unwrap();
    assert_eq!(matches, s);
    assert_eq!(amounts.unwrap(), t);
    assert_eq!(store::pack(&t, bits), packed);
    let digits = bits.div_ceil(4);
    for (name, words) in [("S", &s), ("T", &t), ("T_packed", &packed)] {
        writeln!(out, "\n{name} {}", words.len()).unwrap();
        for line in words.chunks(if name == "T" { 16 } else { 4 }) {
            let width = if name == "T" { digits } else { 16 };
            let words: Vec<_> = line.iter().map(|x| format!("{x:0width$x}")).collect();
            writeln!(out, "{}", words.join(" ")).unwrap();
        }
    }
    let (mut sent, _) = Sent::of(&plan, 0, &rows[0]);
    sent.begin_table(1);
    let places = check_rows(&mut sent, &plan, tables, 0);
    for (keys, group, value) in &tables.fact[0] {
        let k = keys[join];
        if !shown.contains(&k) {
            continue;
        }
        writeln!(out, "\nfact holder 0 group {group} value {value}").unwrap();
        describe(out, k);
        let b = places[join][&k];
        let (i, (_, row)) = candidates(&plan, join, k)
            .into_iter()
            .enumerate()
            .find(|(_, (u, _))| *u == b / plan.sizes[0].bucket)
            .unwrap();
        let dot = |store: &[u64]| {
            (0..128)
                .filter(|&j| row >> j & 1 == 1)
                .fold(0, |v, j| v ^ store[4 * (b / bucket * q / 64) + j])
        };
        let (test, amount) = (dot(&s), dot(&t));
        let weight = if test == 0 { amount } else { 0 };
        let expected = register.iter().find(|&&(key, _)| key == k).map(|r| r.1);
        assert_eq!(test == 0, expected.is_some());
        assert_eq!(weight, expected.unwrap_or(0));
        writeln!(
            out,
            "chosen {i} bucket {} bin {b} row {row:032x}",
            b / bucket
        )
        .unwrap();
        writeln!(
            out,
            "dot_S {test:016x} dot_T {amount:0digits$x} match {} weight {weight}",
            u8::from(test == 0)
        )
        .unwrap();
    }
    plan
}

// Derive the extra rows from the source tables and the public hash inputs.
// Separately check each plan's actual columns against the encoding relation.
fn own_register_vector(out: &mut String, mut tables: Tables, run: [u8; 32]) {
    tables.fact[0] = vec![(vec![1], 0, 6), (vec![2], 1, 11), (vec![3], 0, 13)];
    tables.registers[0][0] = vec![(1, 4), (2, 2), (2, 3)];
    let registers = &tables.registers[0];
    let rows = tables.rows();
    let term = |k| format!("<https://example.org/0/{k}>");
    *out += "\n# Same run and join 0. Holder 1 keeps the three register rows above.\n";
    *out += "# Holder 0 is the only fact holder. Its register has no store or commitment.\n";
    *out += "fact 3 0\nregister_limits 3 3\nB 8\nbucket 4\nM 2\n";
    for &(k, a) in &registers[0] {
        writeln!(out, "register holder 0 key {} amount {a}", term(k)).unwrap();
    }
    let tested: Vec<_> = (1..registers.len()).map(|h| (0, h)).collect();
    *out += "tested_pairs";
    for (f, h) in &tested {
        write!(out, " ({f},{h})").unwrap();
    }
    out.push('\n');

    let pairs = Weight::Pairs { max_amount: 15 };
    let check_plan = |weight, groups| {
        let mut query = tables.query(&[weight], groups, Output::Total);
        query.layout = if groups == 33 {
            Layout::Rows
        } else {
            Layout::Columns
        };
        let plan = Plan::new(query, run).unwrap();
        assert_eq!((plan.sizes[0].bins, plan.sizes[0].bucket), (8, 4));
        assert_eq!(plan.tested(0), tested);
        assert!(!plan.shares_register(0, 0) && plan.shares_register(0, 1));
        let (mut sent, commitments) = Sent::of(&plan, 0, &rows[0]);
        check_facts(&mut sent, &plan, &tables, &commitments);
        plan
    };

    for (weight, mode) in [(Weight::Once, "once"), (pairs, "pairs:15")] {
        let plan = check_plan(weight, 2);
        writeln!(
            out,
            "\n{mode} holder 0 groups 2 output total\nlayout columns"
        )
        .unwrap();
        let own_amount = |k: u64| -> u64 {
            let own = registers[0].iter().filter(|&&(key, _)| key == k);
            own.map(|&(_, a)| a).sum()
        };
        let mut own = [0; 8];
        let mut sums = [0; 4];
        let facts = &tables.fact[0];
        let places = assigned(&plan, 0, facts.iter().map(|r| r.0[0]).collect());
        for (b, amount) in own.iter_mut().enumerate() {
            let Some((keys, g, v)) = facts.iter().find(|r| places[&r.0[0]] == b) else {
                writeln!(out, "bin {b} empty row {:032x}", 0).unwrap();
                continue;
            };
            let k = keys[0];
            let member = |h: usize| registers[h].iter().any(|&(key, _)| key == k);
            let kind = match (member(0), member(1)) {
                (true, true) => "both",
                (true, false) => "own_only",
                (false, true) => "other_only",
                (false, false) => "neither",
            };
            let (i, (_, mut row)) = candidates(&plan, 0, k)
                .into_iter()
                .enumerate()
                .find(|(_, (u, _))| *u == b / plan.sizes[0].bucket)
                .unwrap();
            if weight == pairs {
                *amount = own_amount(k);
                sums[*g] += *amount * v;
                sums[2 + g] += *amount;
            } else if member(0) {
                row = 0;
            }
            writeln!(
                out,
                "bin {b} key {} {kind} group {g} value {v} chosen {i} bucket {} row {row:032x}",
                term(k),
                b / plan.sizes[0].bucket
            )
            .unwrap();
        }
        if weight == pairs {
            *out += "# Local sums in group order, then the presence indicators.\n";
            writeln!(
                out,
                "own_sums {} {} {} {}",
                sums[0], sums[1], sums[2], sums[3]
            )
            .unwrap();

            let plan = check_plan(pairs, 33);
            assert_eq!(plan.parts, 3);
            *out += "# With 33 groups the holder shares three fact tables. Its rows are sorted by the\n";
            *out +=
                "# hash of the key. Each table takes the next rows, up to a third of the limit\n";
            *out += "# (rounded up), and has its own bins, here of the size above.\n";
            *out += "pairs:15 holder 0 groups 33 output total\nlayout rows 3\n";
            for part in 0..3 {
                let part_rows = part_of(&plan, &tables, 0, part);
                let facts = &part_rows.fact[0];
                let places = assigned(&plan, 0, facts.iter().map(|r| r.0[0]).collect());
                for (keys, g, v) in facts {
                    let bin = places[&keys[0]];
                    let amount = own_amount(keys[0]);
                    let term = term(keys[0]);
                    writeln!(
                        out,
                        "part {part} table {} key {term} group {g} value {v} bin {bin} own {amount}",
                        1 + part
                    )
                    .unwrap();
                }
            }
        }
    }
}

#[test]
fn local_columns_are_shared_and_committed_without_a_register_store() {
    let tables = Tables {
        fact: vec![vec![(vec![1], 0, 7), (vec![2], 1, 3)], vec![]],
        registers: vec![vec![vec![(1, 2), (1, 3)], vec![(2, 5)]]],
    };
    let rows = tables.rows();
    for groups in [3, 33] {
        for weight in [Weight::Once, Weight::Absent, PAIRS] {
            for layout in layouts(1, groups) {
                let plan = Plan::new(
                    Query {
                        layout,
                        ..tables.query(&[weight], groups, Output::Total)
                    },
                    [42; 32],
                )
                .unwrap();
                let (mut sent, commitments) = Sent::of(&plan, 0, &rows[0]);
                check_facts(&mut sent, &plan, &tables, &commitments);
                for messages in sent.messages {
                    assert_eq!(messages.len(), 1);
                }
                // Third fact column is the local amount or the local sums.
                // Check the bits of each word, including sums that are zero.
                let index = if weight == PAIRS { 2 } else { 0 };
                let width = if weight == PAIRS { 61 } else { 64 };
                let mut ones = vec![];
                for i in 0..128 {
                    let (sent, _) = Sent::of(&plan, 0, &rows[0]);
                    let words: Vec<_> = sent.messages.iter().flat_map(|m| &m[index]).collect();
                    if i == 0 {
                        ones.resize(words.len(), 0);
                    }
                    assert_eq!(ones.len(), words.len());
                    for (count, &word) in ones.iter_mut().zip(words) {
                        *count += word.count_ones();
                        if width == 61 {
                            assert!(word < math::P);
                        }
                    }
                }
                assert!(!ones.is_empty());
                for count in ones {
                    let bits = f64::from(128 * width);
                    assert!((f64::from(count) - bits / 2.0).abs() < 4.0 * bits.sqrt());
                }
            }
        }
    }
}
