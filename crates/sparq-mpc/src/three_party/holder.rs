//! What a holder does: merge its rows, put keys in bins, and share the result with the three
//! computing parties. A holder sends once and never waits.

use std::collections::HashMap;

use rayon::prelude::*;
use sha2::{Digest, Sha256, Sha512};

use super::math::{add, sub, Stream, CHUNK};
use super::net::Link;
use super::party::{random_seed, thirds};
use super::plan::{words, Plan, Weight, CHOICES};
use super::store::{self, encode_store, store_key, StoreKey};
use crate::partial::MpcError;

/// The hash of a join key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JoinKey([u64; 4]);

impl JoinKey {
    /// The key of an RDF term, written as in N-Triples.
    pub fn of_term(term: &str) -> JoinKey {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-key/1\0");
        hash.update(term.as_bytes());
        JoinKey(words(&hash.finalize()))
    }

    /// The four equations of this key, before adding its amount.
    /// The run identifier must be drawn after all keys have been fixed.
    ///
    /// # Panics
    ///
    /// Panics if `bins` is less than four. Use the join's bin count from the plan.
    pub fn store_rows(&self, run: &[u8; 32], join: usize, bins: usize) -> StoreKey {
        assert!(bins >= CHOICES);
        let mut hash = Sha512::new();
        hash.update(b"sparq-mpc/three-party-run-key/2\0");
        hash.update(run);
        for word in [join as u64].iter().chain(&self.0) {
            hash.update(word.to_le_bytes());
        }
        let h0 = hash.clone().chain_update([0]).finalize();
        let h1 = hash.chain_update([1]).finalize();
        StoreKey {
            bins: candidates(&words(&h0), bins),
            rows: std::array::from_fn(|i| {
                u128::from_le_bytes(h1[16 * i..][..16].try_into().expect("16 bytes"))
            }),
            amount: 0,
        }
    }
}

/// Different places below `bins`, from uniform words.
pub(crate) fn candidates(random: &[u64; CHOICES], bins: usize) -> [usize; CHOICES] {
    let mut out = [0; CHOICES];
    for (i, &word) in random.iter().enumerate() {
        let mut place = ((u128::from(word) * (bins - i) as u128) >> 64) as usize;
        // Step over the places that are taken, from the lowest on.
        let mut taken = out;
        taken[..i].sort_unstable();
        for &t in &taken[..i] {
            place += usize::from(place >= t);
        }
        out[i] = place;
    }
    out
}

/// Gives each key one of its candidates and no bin to two keys. Finds a way whenever there is one.
pub(crate) fn place_keys(candidates: &[[usize; CHOICES]], bins: usize) -> Option<Vec<usize>> {
    const FREE: u32 = u32::MAX;
    let mut owner = vec![FREE; bins];
    // For the search from key `k`: which key reached a bin, valid if `seen` is `k`.
    let mut reached_by = vec![0u32; bins];
    let mut seen = vec![FREE; bins];
    let mut queue = vec![];
    let mut place = vec![usize::MAX; candidates.len()];
    for start in 0..candidates.len() {
        queue.clear();
        queue.push(start as u32);
        let mut at = 0;
        let mut end = 'search: loop {
            let key = *queue.get(at)?;
            at += 1;
            for &bin in &candidates[key as usize] {
                if seen[bin] != start as u32 {
                    seen[bin] = start as u32;
                    reached_by[bin] = key;
                    if owner[bin] == FREE {
                        break 'search bin;
                    }
                    queue.push(owner[bin]);
                }
            }
        };
        // Move each key on the path to the bin where the search went on from it.
        loop {
            let key = reached_by[end];
            let before = std::mem::replace(&mut place[key as usize], end);
            owner[end] = key;
            if before == usize::MAX {
                break;
            }
            end = before;
        }
    }
    Some(place)
}

/// One row of the fact table.
#[derive(Clone, PartialEq, Eq)]
pub struct FactRow {
    /// One key for each join, in the order of the query.
    pub keys: Vec<JoinKey>,
    /// The number of the group, or 0 if the query has no groups.
    pub group: usize,
    /// What the row adds to the sum. For a count it is 1.
    pub value: u64,
}

/// One row of a register table.
#[derive(Clone, PartialEq, Eq)]
pub struct RegisterRow {
    /// The join key.
    pub key: JoinKey,
    /// How often the row counts. Not used for [`Weight::Once`].
    pub amount: u64,
}

/// The rows of one holder.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HolderRows {
    /// What the rows were computed from. Must equal [`Plan::source`].
    pub source: Option<[u8; 32]>,
    /// The holder's part of the fact table.
    pub fact: Vec<FactRow>,
    /// The holder's part of each register table.
    pub registers: Vec<Vec<RegisterRow>>,
}

/// A reordering that only the holder knows: element `j` of the result is element `take[j]` of an
/// input with `from` elements.
struct Reorder {
    from: usize,
    take: Vec<u32>,
}

enum Item {
    Column(Vec<u64>),
    Xor(Vec<u64>),
    Reorder(Reorder),
}

/// The commitment of a holder to one part of its sharing of one table: a SHA-256 hash of the plan,
/// the holder, the table, the part, a salt and all words of the part.
///
/// The salt comes from the seed of the part. So the two parties that hold a part can check its
/// commitment, and the third cannot test guesses for it. For a column, the words are the part of
/// each element. For a reordering, they are the stage that the holders of the part know.
pub type Commitment = [u64; 4];

/// The commitments to the three parts of one table.
pub type TableCommitment = [Commitment; 3];

/// Everything that the commitments of one table hide. Whoever has it can read the holder's rows, so
/// it stays with the holder, who needs it to prove something about its input.
pub struct Opening {
    /// The number of the join, or the number of joins for the fact table.
    pub table: usize,
    /// The salt of each part.
    pub salts: [[u64; 4]; 3],
    /// The words of each part: its columns and reorderings in their order.
    pub parts: [Vec<u64>; 3],
}

/// Hashes one part of one table.
pub(crate) struct Commit(Sha256);

impl Commit {
    /// `table` is the number of the join, or the number of joins for the fact table. The salt is
    /// the first draw for this table from the seed of the part.
    pub(crate) fn new(
        plan: &[u64; 4],
        holder: usize,
        table: usize,
        part: usize,
        salt: &[u64],
    ) -> Commit {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-commitment/1\0");
        let place = [holder as u64, table as u64, part as u64];
        for word in plan.iter().chain(&place).chain(salt) {
            hash.update(word.to_le_bytes());
        }
        Commit(hash)
    }

    pub(crate) fn words(&mut self, words: &[u64]) {
        let mut bytes = [0; 1 << 12];
        for part in words.chunks(1 << 9) {
            for (b, w) in bytes.chunks_exact_mut(8).zip(part) {
                b.copy_from_slice(&w.to_le_bytes());
            }
            self.0.update(&bytes[..8 * part.len()]);
        }
    }

    pub(crate) fn finish(self) -> Commitment {
        words(&self.0.finalize())
    }
}

fn refuse<T>(what: impl Into<String>) -> Result<T, MpcError> {
    Err(MpcError::Protocol(what.into()))
}

/// Shares the rows of holder number `holder` with the computing parties. `links[i]` leads to
/// party `i`.
///
/// Refuses a different source or rows that break the plan's limits on counts, groups,
/// values or amounts. Placement or store encoding can also fail for valid rows, with
/// probability at most `2^-45` for each register table, and for each join of a fact table, see
/// [`super::store_bound`] and [`super::placement_bound`]. Nothing is sent before all checks are done.
///
/// Returns the holder's commitments: one for each register table it has a part of, then one for the
/// fact table if it has a part of that. The parties check them and put them in the record of the
/// run.
pub fn share_rows(
    plan: &Plan,
    holder: usize,
    rows: &HolderRows,
    links: &mut [Link; 3],
) -> Result<Vec<TableCommitment>, MpcError> {
    share(plan, holder, rows, links, None)
}

/// The same as [`share_rows`]. Also returns what the commitments hide, for a proof about the input.
/// This keeps three times the shared tables in memory.
pub fn share_rows_with_openings(
    plan: &Plan,
    holder: usize,
    rows: &HolderRows,
    links: &mut [Link; 3],
) -> Result<(Vec<TableCommitment>, Vec<Opening>), MpcError> {
    let mut openings = vec![];
    let commitments = share(plan, holder, rows, links, Some(&mut openings))?;
    Ok((commitments, openings))
}

fn share(
    plan: &Plan,
    holder: usize,
    rows: &HolderRows,
    links: &mut [Link; 3],
    mut openings: Option<&mut Vec<Opening>>,
) -> Result<Vec<TableCommitment>, MpcError> {
    if holder >= plan.holders() {
        return refuse("the plan does not have this holder");
    }
    let tables = prepare(plan, holder, rows)?;
    let seeds = [random_seed()?, random_seed()?, random_seed()?];
    let digest = plan.digest();
    let mut streams = seeds.map(|seed| Stream::new(seed, &digest));
    for (party, link) in links.iter_mut().enumerate() {
        let head = [
            &digest[..],
            &[holder as u64],
            &seeds[party],
            &seeds[(party + 1) % 3],
        ];
        link.send(head.concat())?;
    }
    let mut commitments = vec![];
    for (table, items) in tables {
        let salts: [[u64; 4]; 3] =
            std::array::from_fn(|part| streams[part].bits(4).try_into().expect("four words"));
        let mut commits: Vec<Commit> = salts
            .iter()
            .enumerate()
            .map(|(part, salt)| Commit::new(&digest, holder, table, part, salt))
            .collect();
        let mut kept = openings.is_some().then(|| Opening {
            table,
            salts,
            parts: Default::default(),
        });
        for item in items {
            let xor = matches!(item, Item::Xor(_));
            match item {
                Item::Column(values) | Item::Xor(values) => {
                    let parts = split_column(&values, &mut streams, xor);
                    commits
                        .par_iter_mut()
                        .zip(&parts)
                        .for_each(|(c, part)| c.words(part));
                    if let Some(kept) = &mut kept {
                        for (all, part) in kept.parts.iter_mut().zip(&parts) {
                            all.extend_from_slice(part);
                        }
                    }
                    for (party, link) in links.iter_mut().enumerate() {
                        link.send(message_to(party, &parts))?;
                    }
                }
                Item::Reorder(reorder) => {
                    let stages = split_reorder(&reorder, &mut streams).map(|stage| pack(&stage));
                    // Stage 0 belongs to part 1, stage 1 to part 2 and stage 2 to part 0.
                    commits
                        .par_iter_mut()
                        .enumerate()
                        .for_each(|(part, c)| c.words(&stages[(part + 2) % 3]));
                    if let Some(kept) = &mut kept {
                        for (part, all) in kept.parts.iter_mut().enumerate() {
                            all.extend_from_slice(&stages[(part + 2) % 3]);
                        }
                    }
                    let [_, _, last] = stages;
                    links[2].send(last.clone())?;
                    links[0].send(last)?;
                }
            }
        }
        commitments.push(std::array::from_fn(|_| commits.remove(0).finish()));
        if let (Some(openings), Some(kept)) = (&mut openings, kept) {
            openings.push(kept);
        }
    }
    let message = commitments.as_flattened().as_flattened().to_vec();
    for link in links {
        link.send(message.clone())?;
    }
    Ok(commitments)
}

/// The three parts of a column. In range `o` of [`thirds`], parts `o` and `o + 1` come from seeds.
fn split_column(values: &[u64], streams: &mut [Stream; 3], xor: bool) -> [Vec<u64>; 3] {
    let mut parts = [0; 3].map(|_| vec![0; values.len()]);
    for (o, range) in thirds(values.len()).into_iter().enumerate() {
        let draw = if xor { Stream::bits } else { Stream::field };
        let first = draw(&mut streams[o], range.len());
        let second = draw(&mut streams[(o + 1) % 3], range.len());
        parts[(o + 2) % 3][range.clone()]
            .par_iter_mut()
            .with_min_len(CHUNK)
            .zip(first.par_iter().zip(&second))
            .zip(&values[range.clone()])
            .for_each(|((r, (&f, &s)), &v)| *r = if xor { v ^ f ^ s } else { sub(v, add(f, s)) });
        parts[o][range.clone()].copy_from_slice(&first);
        parts[(o + 1) % 3][range].copy_from_slice(&second);
    }
    parts
}

/// What a party cannot expand from its two seeds: in range `o`, part `o + 2`.
fn message_to(party: usize, parts: &[Vec<u64>; 3]) -> Vec<u64> {
    let mut out = vec![];
    for (o, range) in thirds(parts[0].len()).into_iter().enumerate() {
        if o != party {
            out.extend_from_slice(&parts[(o + 2) % 3][range]);
        }
    }
    out
}

/// The three stages of a reordering. The first two are random.
fn split_reorder(reorder: &Reorder, streams: &mut [Stream; 3]) -> [Vec<u32>; 3] {
    let inverse = |map: &[u32]| {
        let mut out = vec![0; map.len()];
        for (at, &from) in map.iter().enumerate() {
            out[from as usize] = at as u32;
        }
        out
    };
    let first = streams[1].permutation(reorder.from);
    let second = streams[2].permutation(reorder.from);
    let (back, back_again) = (inverse(&first), inverse(&second));
    let last = reorder
        .take
        .iter()
        .map(|&t| back_again[back[t as usize] as usize])
        .collect();
    [first, second, last]
}

pub(crate) fn pack(map: &[u32]) -> Vec<u64> {
    map.chunks(2)
        .map(|c| u64::from(c[0]) | u64::from(c.get(1).copied().unwrap_or(0)) << 32)
        .collect()
}

pub(crate) fn unpack(words: &[u64], len: usize) -> Vec<u32> {
    words
        .iter()
        .flat_map(|&w| [w as u32, (w >> 32) as u32])
        .take(len)
        .collect()
}

/// The columns and reorderings of each table that the holder has a part of. The fact table comes
/// last and has the number of joins as its number.
fn prepare(
    plan: &Plan,
    holder: usize,
    rows: &HolderRows,
) -> Result<Vec<(usize, Vec<Item>)>, MpcError> {
    plan.check_source(rows.source.as_ref())?;
    let query = plan.query();
    if rows.registers.len() != query.joins.len() {
        return refuse("a holder needs one register table for each join, which may be empty");
    }
    let mut tables = vec![];
    for (join, (spec, sizes)) in query.joins.iter().zip(&plan.sizes).enumerate() {
        let register = &rows.registers[join];
        if register.len() > spec.register_rows[holder] {
            return refuse(format!("too many rows for register table {join}"));
        }
        if let Some(&(_, step)) = sizes.steps.iter().find(|&&(h, _)| h == holder) {
            let mut items = vec![];
            prepare_register(plan, holder, join, register, step, &mut items)?;
            tables.push((join, items));
        }
    }
    if rows.fact.len() > query.fact_rows[holder] {
        return refuse("too many rows for the fact table");
    }
    if query.fact_rows[holder] > 0 {
        let mut items = vec![];
        prepare_fact(plan, &rows.fact, &mut items)?;
        tables.push((query.joins.len(), items));
    }
    Ok(tables)
}

fn prepare_register(
    plan: &Plan,
    holder: usize,
    join: usize,
    rows: &[RegisterRow],
    step: usize,
    items: &mut Vec<Item>,
) -> Result<(), MpcError> {
    let spec = &plan.query.joins[join];
    let weight = spec.weight;
    let bins = plan.sizes[join].bins;
    let mut amounts: HashMap<JoinKey, u64> = HashMap::with_capacity(rows.len());
    for row in rows {
        if matches!(weight, Weight::Pairs { max_amount } if row.amount > max_amount) {
            return refuse("a register row has an amount above the limit");
        }
        // The plan checked that all amounts together are below `p`.
        let amount = if weight == Weight::Once {
            0
        } else {
            row.amount
        };
        *amounts.entry(row.key).or_default() += amount;
    }
    let amounts: Vec<(JoinKey, u64)> = amounts.into_iter().collect();
    let keys: Vec<_> = amounts
        .into_par_iter()
        .map(|(k, amount)| {
            let mut key = k.store_rows(&plan.run, join, bins);
            key.amount = amount;
            key
        })
        .collect();
    let bits = spec.bits(holder);
    let stream = store_key(&plan.digest(), holder, join);
    let Some((s, t)) = encode_store(bins, step, bits.is_some(), &keys, stream) else {
        return refuse(
            "dependent rows in a register store, so the holder cannot take part in this run",
        );
    };
    items.push(Item::Xor(s));
    if let (Some(t), Some(bits)) = (t, bits) {
        items.push(Item::Xor(store::pack(&t, bits)));
    }
    Ok(())
}

fn prepare_fact(plan: &Plan, rows: &[FactRow], items: &mut Vec<Item>) -> Result<(), MpcError> {
    let query = plan.query();
    let mut merged: HashMap<(&[JoinKey], usize), u64> = HashMap::with_capacity(rows.len());
    for row in rows {
        if row.keys.len() != query.joins.len() {
            return refuse("a fact row needs one key for each join");
        }
        if row.group >= query.groups {
            return refuse("a fact row has a group that is not in the plan");
        }
        if row.value > query.max_value {
            return refuse("a fact row has a value above the limit");
        }
        *merged.entry((&row.keys, row.group)).or_default() += row.value;
    }
    let rows: Vec<Fact> = merged
        .into_iter()
        .map(|((keys, group), value)| Fact { keys, group, value })
        .collect();

    // For each join: the different keys, the bin of each, and which one each row has.
    let mut placed = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        let mut keys: Vec<JoinKey> = rows.iter().map(|r| r.keys[join]).collect();
        keys.sort_unstable();
        keys.dedup();
        let hashed: Vec<StoreKey> = keys
            .par_iter()
            .map(|key| key.store_rows(&plan.run, join, sizes.bins))
            .collect();
        let candidates: Vec<_> = hashed.iter().map(|key| key.bins).collect();
        let Some(bins) = place_keys(&candidates, sizes.bins) else {
            return refuse(
                "the keys do not fit in the bins, so the holder cannot take part in this run",
            );
        };
        let number: HashMap<JoinKey, usize> =
            keys.iter().enumerate().map(|(i, &key)| (key, i)).collect();
        let key_of_row: Vec<usize> = rows.iter().map(|r| number[&r.keys[join]]).collect();
        let mut words = vec![0; 2 * sizes.bins];
        for (key, &bin) in hashed.iter().zip(&bins) {
            let i = key
                .bins
                .iter()
                .position(|&b| b == bin)
                .expect("placed in a candidate");
            words[2 * bin] = key.rows[i] as u64;
            words[2 * bin + 1] = (key.rows[i] >> 64) as u64;
        }
        items.push(Item::Xor(words));
        placed.push((bins, key_of_row));
    }

    if !plan.needs_rows() {
        let bins = plan.sizes[0].bins;
        let mut values = vec![0; plan.sums() * query.groups * bins];
        for (row, &key) in rows.iter().zip(&placed[0].1) {
            let at = row.group * bins + placed[0].0[key];
            values[at] = row.value;
            if plan.shows_groups() {
                values[query.groups * bins + at] = 1;
            }
        }
        items.push(Item::Column(values));
        return Ok(());
    }
    reorder_rows(plan, &rows, &placed, items);
    Ok(())
}

/// A row after merging: no two have the same keys and group.
struct Fact<'a> {
    keys: &'a [JoinKey],
    group: usize,
    value: u64,
}

/// The values of the rows in their last order, and the reorderings that bring the weights there.
/// The order in which a party applies them is described at [`super::query`].
fn reorder_rows(
    plan: &Plan,
    rows: &[Fact],
    placed: &[(Vec<usize>, Vec<usize>)],
    items: &mut Vec<Item>,
) {
    let limit = plan.rows;
    let by_key = |join: usize| {
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&r| placed[join].1[r]);
        order
    };
    // The last order: with groups, the rows of each group and then one marker row for it. After
    // that come rows that are not used.
    let mut last: Vec<Option<usize>> = vec![];
    let mut markers = vec![];
    if plan.sorts_groups() {
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&r| rows[r].group);
        let mut order = order.into_iter().peekable();
        for group in 0..plan.query().groups {
            while let Some(r) = order.next_if(|&r| rows[r].group == group) {
                last.push(Some(r));
            }
            markers.push(last.len() as u32);
            last.push(None);
        }
    } else {
        last.extend(by_key(0).into_iter().map(Some));
    }
    let mut values: Vec<u64> = last
        .iter()
        .map(|r| r.map_or(0, |r| rows[r].value))
        .collect();
    values.resize(plan.wide_rows(), 0);
    if plan.shows_groups() {
        values.extend(last.iter().map(|r| u64::from(r.is_some())));
        values.resize(2 * plan.wide_rows(), 0);
    }
    items.push(Item::Column(values));

    for (join, (bins, key_of_row)) in placed.iter().enumerate() {
        // 1. The used bins in the order of their keys, then others.
        let total = plan.sizes[join].bins;
        let kept = total.min(limit);
        let mut used = vec![false; total];
        bins.iter().for_each(|&b| used[b] = true);
        let spare = (0..total).filter(|&b| !used[b]);
        let take = bins
            .iter()
            .copied()
            .chain(spare)
            .take(kept)
            .map(|b| b as u32)
            .collect();
        items.push(Item::Reorder(Reorder { from: total, take }));

        // 2. Key `k` goes to its first row. The other rows get zeros, which start at `kept`.
        let order = by_key(join);
        let mut zeros = kept as u32..;
        let mut zero = || zeros.next().expect("an endless range");
        let mut take = Vec::with_capacity(limit);
        for at in 0..limit {
            let first =
                at < order.len() && (at == 0 || key_of_row[order[at]] != key_of_row[order[at - 1]]);
            take.push(if first {
                key_of_row[order[at]] as u32
            } else {
                zero()
            });
        }
        items.push(Item::Reorder(Reorder {
            from: kept + limit,
            take,
        }));

        // 3. From the order by key to the last order.
        if join > 0 || plan.sorts_groups() {
            let mut at = vec![0u32; rows.len()];
            order
                .iter()
                .enumerate()
                .for_each(|(position, &r)| at[r] = position as u32);
            let mut marker = limit as u32..;
            let mut unused = rows.len() as u32..;
            let mut take: Vec<u32> = last
                .iter()
                .map(|r| r.map_or_else(|| marker.next().expect("endless"), |r| at[r]))
                .collect();
            take.extend(unused.by_ref().take(plan.wide_rows() - last.len()));
            items.push(Item::Reorder(Reorder {
                from: plan.wide_rows(),
                take,
            }));
        }
    }
    // 4. The marker of each group.
    if plan.sorts_groups() {
        items.push(Item::Reorder(Reorder {
            from: plan.wide_rows(),
            take: markers,
        }));
    }
}
