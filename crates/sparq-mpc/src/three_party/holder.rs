//! What a holder does: merge its rows, put keys in bins, and share the result with the three
//! computing parties. A holder sends once and never waits.

use std::collections::HashMap;

use rayon::prelude::*;
use sha2::{Digest, Sha256, Sha512};

use super::math::{add, invert, mul, sub, Stream, CHUNK, P};
use super::net::Link;
use super::party::{random_seed, thirds};
use super::plan::{words, Plan, Sizes, Weight, CHOICES};
use crate::partial::MpcError;

/// The hash of a join key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JoinKey([u64; 4]);

/// What a run uses for a key in place of its hash.
#[derive(Clone, Copy)]
struct Hashed {
    /// Below `p` and not 0. The parties take keys with the same number as equal.
    id: u64,
    /// The bins it can go to.
    candidates: [usize; CHOICES],
}

impl JoinKey {
    /// The key of an RDF term, written as in N-Triples.
    pub fn of_term(term: &str) -> JoinKey {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-key/1\0");
        hash.update(term.as_bytes());
        JoinKey(words(&hash.finalize()))
    }

    /// The run identifier is drawn after the holders have fixed their keys. So the numbers and the
    /// bins of different keys are independent, whatever the keys are.
    fn hashed(&self, run: &[u8; 32], join: usize, bins: usize) -> Hashed {
        let mut hash = Sha512::new();
        hash.update(b"sparq-mpc/three-party-run-key/1\0");
        hash.update(run);
        for word in [join as u64].iter().chain(&self.0) {
            hash.update(word.to_le_bytes());
        }
        let digest = hash.finalize();
        let wide = u128::from_le_bytes(digest[32..48].try_into().expect("16 bytes"));
        // 0 fills up the polynomials.
        let id = ((wide % u128::from(P)) as u64).max(1);
        Hashed {
            id,
            candidates: candidates(&words(&digest), bins),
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
/// Refuses rows that break the limits of the plan. It may also refuse rows that keep to them, with
/// probability at most `2^-45` for each register table, and for each join of a fact table, see
/// [`super::plan::placement_bound`]. Nothing is sent before all checks are done.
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
            match item {
                Item::Column(values) => {
                    let parts = split_column(&values, &mut streams);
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
fn split_column(values: &[u64], streams: &mut [Stream; 3]) -> [Vec<u64>; 3] {
    let mut parts = [0; 3].map(|_| vec![0; values.len()]);
    for (o, range) in thirds(values.len()).into_iter().enumerate() {
        let first = streams[o].field(range.len());
        let second = streams[(o + 1) % 3].field(range.len());
        parts[(o + 2) % 3][range.clone()]
            .par_iter_mut()
            .with_min_len(CHUNK)
            .zip(first.par_iter().zip(&second))
            .zip(&values[range.clone()])
            .for_each(|((r, (&f, &s)), &v)| *r = sub(v, add(f, s)));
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
        if let Some(&(_, load)) = sizes.loads.iter().find(|&&(h, _)| h == holder) {
            let mut items = vec![];
            prepare_register(plan, join, register, spec.weight, load, &mut items)?;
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
    join: usize,
    rows: &[RegisterRow],
    weight: Weight,
    load: usize,
    items: &mut Vec<Item>,
) -> Result<(), MpcError> {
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
    let keys: Vec<(Hashed, u64)> = amounts
        .par_iter()
        .map(|(key, a)| (key.hashed(&plan.run, join, bins), *a))
        .collect();
    let mut filled = vec![0u32; bins];
    let mut contents = vec![0u32; bins * load];
    for (k, (key, _)) in keys.iter().enumerate() {
        for &bin in &key.candidates {
            let slot = filled[bin] as usize;
            if slot == load {
                return refuse("a bin is full, so the holder cannot take part in this run");
            }
            contents[bin * load + slot] = k as u32;
            filled[bin] += 1;
        }
    }
    let content = |bin: usize| {
        contents[bin * load..][..filled[bin] as usize]
            .iter()
            .map(|&k| &keys[k as usize])
    };
    let mut roots = vec![0; bins * load];
    roots
        .par_chunks_mut(load)
        .with_min_len(64)
        .enumerate()
        .for_each(|(bin, out)| {
            let ids: Vec<u64> = content(bin).map(|(key, _)| key.id).collect();
            // The roots that are missing are 0, which is no key.
            let polynomial = with_roots(&ids);
            out[load - ids.len()..].copy_from_slice(&polynomial[..ids.len()]);
        });
    items.push(Item::Column(roots));
    if weight != Weight::Once {
        let mut values = vec![0; bins * load];
        values
            .par_chunks_mut(load)
            .with_min_len(64)
            .enumerate()
            .for_each(|(bin, out)| {
                let points: Vec<(u64, u64)> = content(bin).map(|(key, a)| (key.id, *a)).collect();
                interpolate(points, out);
            });
        items.push(Item::Column(values));
    }
    Ok(())
}

/// The coefficients of `∏ (z − root)`, lowest first.
fn with_roots(roots: &[u64]) -> Vec<u64> {
    let mut out = vec![1];
    for &root in roots {
        out.push(1);
        for i in (0..out.len() - 1).rev() {
            let shifted = if i > 0 { out[i - 1] } else { 0 };
            out[i] = sub(shifted, mul(root, out[i]));
        }
    }
    out
}

/// Writes the coefficients of the polynomial of the lowest degree through all points. Where points
/// have the same first coordinate, it takes the sum of their second ones.
fn interpolate(mut points: Vec<(u64, u64)>, out: &mut [u64]) {
    points.sort_unstable();
    points.dedup_by(|next, kept| {
        let same = next.0 == kept.0;
        if same {
            kept.1 = add(kept.1, next.1);
        }
        same
    });
    let roots: Vec<u64> = points.iter().map(|&(x, _)| x).collect();
    let all = with_roots(&roots);
    for &(x, y) in &points {
        // Divide by `z − x`. The quotient at `x` is the product of the other differences.
        let mut quotient = vec![0; points.len()];
        let mut carry = 0;
        for i in (0..points.len()).rev() {
            carry = add(all[i + 1], mul(carry, x));
            quotient[i] = carry;
        }
        let at_x = quotient.iter().rev().fold(0, |sum, &c| add(mul(sum, x), c));
        let scale = mul(y, invert(at_x));
        for (o, &q) in out.iter_mut().zip(&quotient) {
            *o = add(*o, mul(q, scale));
        }
    }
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
        let hashed: Vec<Hashed> = keys
            .par_iter()
            .map(|key| key.hashed(&plan.run, join, sizes.bins))
            .collect();
        let candidates: Vec<_> = hashed.iter().map(|key| key.candidates).collect();
        let Some(bins) = place_keys(&candidates, sizes.bins) else {
            return refuse(
                "the keys do not fit in the bins, so the holder cannot take part in this run",
            );
        };
        let number: HashMap<JoinKey, usize> =
            keys.iter().enumerate().map(|(i, &key)| (key, i)).collect();
        let key_of_row: Vec<usize> = rows.iter().map(|r| number[&r.keys[join]]).collect();
        share_powers(&hashed, &bins, sizes, items);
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

fn share_powers(keys: &[Hashed], bins: &[usize], sizes: &Sizes, items: &mut Vec<Item>) {
    let mut in_bin = vec![0; sizes.bins];
    for (key, &bin) in keys.iter().zip(bins) {
        in_bin[bin] = key.id;
    }
    let (small, large) = (sizes.columns - 1, sizes.rows - 1);
    let mut low = vec![0; sizes.bins * small];
    let mut high = vec![0; sizes.bins * large];
    let fill = |out: &mut [u64], step: u64| {
        let mut power = 1;
        for o in out {
            power = mul(power, step);
            *o = power;
        }
    };
    if small > 0 {
        low.par_chunks_mut(small)
            .zip(&in_bin)
            .for_each(|(out, &x)| fill(out, x));
    }
    if large > 0 {
        high.par_chunks_mut(large)
            .zip(&in_bin)
            .for_each(|(out, &x)| fill(out, super::math::pow(x, sizes.columns as u64)));
    }
    items.push(Item::Column(low));
    items.push(Item::Column(high));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_polynomial_goes_through_its_points() {
        let at = |c: &[u64], x: u64| c.iter().rev().fold(0, |sum, &c| add(mul(sum, x), c));
        // The parties cannot tell keys with the same number apart, so their amounts add up.
        let points = [(7, 5), (P - 1, 1), (7, P - 2), (3, 0), (9, 4), (7, 1)];
        for (count, amounts) in [
            (0, vec![]),
            (1, vec![(7, 5)]),
            (2, vec![(7, 5), (P - 1, 1)]),
            (6, vec![(7, 4), (P - 1, 1), (3, 0), (9, 4)]),
        ] {
            let mut out = [0; 8];
            interpolate(points[..count].to_vec(), &mut out);
            for &(x, amount) in &amounts {
                assert_eq!(at(&out, x), amount, "{count} points, at {x}");
            }
            assert!(out[amounts.len()..].iter().all(|&c| c == 0));
        }
    }
}
