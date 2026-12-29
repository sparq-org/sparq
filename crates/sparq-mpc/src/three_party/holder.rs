//! What a holder does: merge its rows, put keys in bins, and share the result with the three
//! computing parties. A holder sends once and never waits.

use rayon::prelude::*;
use sha2::{Digest, Sha256, Sha512};

use super::math::{add, mul, sub, Stream, CHUNK};
use super::net::Link;
use super::party::{random_seed, thirds};
use super::plan::{stage_parts, words, Plan, Weight, CHOICES};
use super::store::{self, encode_store, store_key, StoreKey};
use crate::partial::MpcError;

/// The hash of a join key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JoinKey {
    digest: [u64; 4],
    // Only unresolved SPARQL identities with a blank node are holder-local.
    local: bool,
}

impl JoinKey {
    /// The key of an RDF term, written as in N-Triples.
    pub fn of_term(term: &str) -> JoinKey {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-key/1\0");
        hash.update(term.as_bytes());
        Self {
            digest: words(&hash.finalize()),
            local: false,
        }
    }

    pub(super) fn identity(terms: &str, local: bool) -> Self {
        Self {
            local,
            ..Self::of_term(terms)
        }
    }

    /// Blank-node labels from different holders have separate scopes.
    fn scope(&mut self, holder: usize) {
        if self.local {
            let mut hash = Sha256::new();
            hash.update(b"sparq-mpc/three-party-local-identity/1\0");
            hash.update((holder as u64).to_le_bytes());
            for word in self.digest {
                hash.update(word.to_le_bytes());
            }
            self.digest = words(&hash.finalize());
            self.local = false;
        }
    }

    /// The two equations of this key, before adding its amount.
    /// The run identifier must be drawn after all keys have been fixed.
    ///
    /// # Panics
    ///
    /// Panics for fewer than two buckets. Use `sizes.bins / sizes.bucket`.
    pub fn store_rows(&self, run: &[u8; 32], join: usize, buckets: usize) -> StoreKey {
        assert!(buckets >= CHOICES);
        let mut hash = Sha512::new();
        hash.update(b"sparq-mpc/three-party-run-key/3\0");
        hash.update(run);
        for word in [join as u64].iter().chain(&self.digest) {
            hash.update(word.to_le_bytes());
        }
        let h = hash.finalize();
        let [a, b, _, _] = words(&h);
        StoreKey {
            buckets: candidates(&[a, b], buckets),
            rows: std::array::from_fn(|i| {
                u128::from_le_bytes(h[16 + 16 * i..][..16].try_into().expect("16 bytes"))
            }),
            amount: 0,
        }
    }
}

/// Draw two different buckets from the list of remaining places.
pub(crate) fn candidates(random: &[u64; CHOICES], buckets: usize) -> [usize; CHOICES] {
    let pick = |word: u64, n: usize| ((u128::from(word) * n as u128) >> 64) as usize;
    let first = pick(random[0], buckets);
    let second = pick(random[1], buckets - 1);
    [first, second + usize::from(second >= first)]
}

/// Give each key a different bin in one of its two buckets. Breadth-first
/// search finds an augmenting path whenever a placement exists.
pub(crate) fn place_keys(
    candidates: &[[usize; CHOICES]],
    bins: usize,
    bucket: usize,
) -> Option<Vec<usize>> {
    if bins > u32::MAX as usize || candidates.len() > bins {
        return None;
    }
    const FREE: u32 = u32::MAX;
    let mut owner = vec![FREE; bins];
    // For the search from key `k`: which key reached a bucket, valid if `seen` is `k`.
    let mut reached_by = vec![0u32; bins / bucket];
    let mut seen = vec![FREE; bins / bucket];
    let mut queue = vec![];
    let mut place = vec![usize::MAX; candidates.len()];
    for start in 0..candidates.len() {
        queue.clear();
        queue.push(start as u32);
        let mut at = 0;
        let mut end = 'search: loop {
            let key = *queue.get(at)?;
            at += 1;
            for &u in &candidates[key as usize] {
                if seen[u] == start as u32 {
                    continue;
                }
                seen[u] = start as u32;
                reached_by[u] = key;
                for (i, &other) in owner[u * bucket..][..bucket].iter().enumerate() {
                    if other == FREE {
                        break 'search u * bucket + i;
                    }
                    queue.push(other);
                }
            }
        };
        // Move each key on the path to the bin where the search went on from it.
        loop {
            let key = reached_by[end / bucket];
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
    /// One key for each join in query order. With distinct facts, append an identity
    /// that determines every join key, the group and the value.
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
    /// How often the row counts for [`Weight::Pairs`]. Ignored otherwise.
    pub amount: u64,
}

/// The rows of one holder.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HolderRows {
    /// What the rows were computed from. Must equal [`Plan::source`].
    pub source: Option<[u8; 32]>,
    /// The holder's part of the fact table.
    pub fact: Vec<FactRow>,
    /// The holder's part of each explicit register. The holder derives the identity register.
    pub registers: Vec<Vec<RegisterRow>>,
}

/// A reordering that only the holder knows: element `j` of the result is element `take[j]` of an
/// input with `from` elements.
#[cfg_attr(test, derive(PartialEq, Eq))]
struct Reorder {
    roles: [usize; 3],
    from: usize,
    take: Vec<u32>,
}

#[cfg_attr(test, derive(PartialEq, Eq))]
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
    /// The zero-based step, including the identity register if present. Fact tables
    /// follow all steps, in part order. Skipped stores keep their numbers.
    pub table: usize,
    /// The salt of each part.
    pub salts: [[u64; 4]; 3],
    /// The words of each part: its columns and reorderings in their order.
    pub parts: [Vec<u64>; 3],
    /// Private to the holder. For a fact table, its distinct keys in
    /// increasing order and their bins per step. An untested step has an empty
    /// list. A register opening has no lists.
    pub placement: Vec<Vec<(JoinKey, usize)>>,
}

/// Hashes one part of one table.
pub(crate) struct Commit(Sha256);

impl Commit {
    /// `table` is numbered as in [`Opening::table`]. The salt is the first draw for this table from
    /// the seed of the part.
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
/// values or amounts. Also refuses duplicate identities for distinct facts.
/// Placement or store encoding can also fail for valid rows, with probability at most
/// `2^-45` per register store and per tested step of a fact table. See [`super::store_bound`]
/// and [`super::placement_bound`]. Nothing is sent before all checks are done.
///
/// Returns one commitment triple for each register store the holder sends, then one for each of
/// its fact tables. The parties check them and put them in the record of the run.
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
    let mut placement = vec![];
    let tables = prepare(plan, holder, rows, &mut placement)?;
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
            placement: match table.checked_sub(plan.steps.len()) {
                Some(part) => std::mem::take(&mut placement[part]),
                None => vec![],
            },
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
                    for (stage, part) in stages.iter().zip(stage_parts(reorder.roles)) {
                        commits[part].words(stage);
                        if let Some(kept) = &mut kept {
                            kept.parts[part].extend_from_slice(stage);
                        }
                    }
                    let [a, _, c] = reorder.roles;
                    let [_, _, last] = stages;
                    links[a].send(last.clone())?;
                    links[c].send(last)?;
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
    let [ab, bc, _] = stage_parts(reorder.roles);
    let first = streams[ab].permutation(reorder.from);
    let second = streams[bc].permutation(reorder.from);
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

/// The columns and reorderings of each table that the holder shares, with its number. The fact
/// tables come last. `placement` gets the keys and bins of each of them.
fn prepare(
    plan: &Plan,
    holder: usize,
    rows: &HolderRows,
    placement: &mut Vec<Placement>,
) -> Result<Vec<(usize, Vec<Item>)>, MpcError> {
    plan.check_source(rows.source.as_ref())?;
    let query = plan.query();
    if rows.registers.len() != query.joins.len() {
        return refuse("a holder needs one register table for each join, which may be empty");
    }
    if rows.fact.len() > query.fact_rows[holder] {
        return refuse("too many rows for the fact table");
    }
    let mut registers: Vec<_> = query
        .joins
        .par_iter()
        .zip(&rows.registers)
        .enumerate()
        .map(|(join, (spec, rows))| {
            if rows.len() > spec.register_rows[holder] {
                return refuse(format!("too many rows for register table {join}"));
            }
            merge_register(spec.weight, rows)
        })
        // Collect first, so that several faults always give the error of the first table.
        .collect::<Vec<_>>()
        .into_iter()
        .collect::<Result<_, _>>()?;

    let keys = query.joins.len() + usize::from(query.distinct);
    if rows.fact.iter().any(|row| row.keys.len() != keys) {
        return refuse("a fact row needs one key for each join and an identity for distinct facts");
    }
    let mut facts = std::borrow::Cow::Borrowed(&rows.fact);
    if query.distinct {
        if facts.iter().any(|r| r.keys[keys - 1].local) {
            for row in facts.to_mut() {
                row.keys[keys - 1].scope(holder);
            }
        }
        let mut identities: Vec<_> = facts.iter().map(|row| (row.keys[keys - 1], 0)).collect();
        identities.par_sort_unstable();
        if identities.windows(2).any(|pair| pair[0] == pair[1]) {
            return refuse("a holder has the same fact identity twice");
        }
        if plan.steps.len() > registers.len() {
            registers.push(identities);
        }
    }

    // Both sides read the same merged registers. Keep the stores in join
    // order and put the fact tables last, regardless of which finishes first.
    let (stores, facts) = rayon::join(
        || {
            plan.sizes
                .par_iter()
                .enumerate()
                .filter_map(|(join, sizes)| {
                    let step = sizes.step(holder)?;
                    Some(
                        prepare_register(plan, holder, join, &registers[join], step)
                            .map(|items| (join, items)),
                    )
                })
                .collect::<Vec<_>>()
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
        },
        || {
            let merged = merge_facts(plan, &facts)?;
            plan.facts_of(holder)
                .into_par_iter()
                .enumerate()
                .map(|(part, f)| {
                    let start = (part * plan.rows).min(merged.len());
                    let end = (start + plan.rows).min(merged.len());
                    prepare_fact(plan, f, &merged[start..end], &registers)
                })
                .collect::<Vec<_>>()
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
        },
    );
    let mut tables = stores?;
    for (part, (items, placed)) in facts?.into_iter().enumerate() {
        tables.push((plan.steps.len() + part, items));
        placement.push(placed);
    }
    Ok(tables)
}

// Check and merge even a register used only by its own fact table.
fn merge_register(weight: Weight, rows: &[RegisterRow]) -> Result<Vec<(JoinKey, u64)>, MpcError> {
    let mut amounts = Vec::with_capacity(rows.len());
    for row in rows {
        if matches!(weight, Weight::Pairs { max_amount } if row.amount > max_amount) {
            return refuse("a register row has an amount above the limit");
        }
        let amount = if matches!(weight, Weight::Pairs { .. }) {
            row.amount
        } else {
            0
        };
        amounts.push((row.key, amount));
    }
    amounts.par_sort_unstable();
    amounts.dedup_by(|later, first| {
        if later.0 != first.0 {
            return false;
        }
        // The plan checked that all amounts together are below `p`.
        first.1 += later.1;
        true
    });
    Ok(amounts)
}

fn prepare_register(
    plan: &Plan,
    holder: usize,
    join: usize,
    amounts: &[(JoinKey, u64)],
    step: usize,
) -> Result<Vec<Item>, MpcError> {
    let spec = &plan.steps[join];
    let buckets = plan.sizes[join].buckets();
    let keys: Vec<_> = amounts
        .par_iter()
        .map(|&(k, amount)| {
            let mut key = k.store_rows(&plan.run, join, buckets);
            key.amount = amount;
            key
        })
        .collect();
    let bits = spec.bits(holder);
    let stream = store_key(&plan.digest(), holder, join);
    let Some((s, t)) = encode_store(buckets, step, bits.is_some(), &keys, stream) else {
        return refuse(
            "dependent rows in a register store, so the holder cannot take part in this run",
        );
    };
    let mut items = vec![Item::Xor(s)];
    if let (Some(t), Some(bits)) = (t, bits) {
        items.push(Item::Xor(store::pack(&t, bits)));
    }
    Ok(items)
}

/// Checks the rows and adds up those with the same keys and group. Sorted by keys and group.
fn merge_facts<'a>(plan: &Plan, rows: &'a [FactRow]) -> Result<Vec<Fact<'a>>, MpcError> {
    let query = plan.query();
    for row in rows {
        if row.group >= query.groups {
            return refuse("a fact row has a group that is not in the plan");
        }
        if row.value > query.max_value {
            return refuse("a fact row has a value above the limit");
        }
    }
    // With a single holder the identity has served its purpose. Merge rows
    // sharing a bin and group before assigning their column value.
    let keys = |i: usize| &rows[i].keys[..plan.steps.len()];
    let mut order: Vec<_> = (0..rows.len()).collect();
    order.par_sort_unstable_by_key(|&i| (keys(i), rows[i].group));
    let mut rows: Vec<Fact> = order
        .into_iter()
        .map(|i| {
            let row = &rows[i];
            Fact {
                keys: keys(i),
                group: row.group,
                value: row.value,
            }
        })
        .collect();
    rows.dedup_by(|later, first| {
        if later.keys != first.keys || later.group != first.group {
            return false;
        }
        // The plan checked that all values together are below `p`.
        first.value += later.value;
        true
    });
    Ok(rows)
}

/// The distinct keys of one fact table in increasing order and their bins, for each join.
type Placement = Vec<Vec<(JoinKey, usize)>>;

/// What the holder shares for fact table `f` with these merged rows.
fn prepare_fact(
    plan: &Plan,
    f: usize,
    rows: &[Fact],
    registers: &[Vec<(JoinKey, u64)>],
) -> Result<(Vec<Item>, Placement), MpcError> {
    let query = plan.query();
    let holder = plan.fact_holders[f % plan.fact_holders.len()];
    let mut placement = vec![];
    // For each join: the different keys, the bin of each, and which one each row has.
    let mut items = vec![];
    let mut placed = vec![];
    let mut own = vec![];
    for (join, sizes) in plan.sizes.iter().enumerate() {
        if !plan.tests[join].active.includes(f) {
            // There are no lookups or maps. In columns the values alone
            // still need distinct places for the merged rows.
            placement.push(vec![]);
            placed.push(None);
            continue;
        }
        let (keys, key_of_row) = number_keys(rows, join);
        let hashed: Vec<StoreKey> = keys
            .par_iter()
            .map(|key| key.store_rows(&plan.run, join, sizes.buckets()))
            .collect();
        let candidates: Vec<_> = hashed.iter().map(|key| key.buckets).collect();
        let Some(bins) = place_keys(&candidates, sizes.bins, sizes.bucket) else {
            return refuse(
                "the keys do not fit in the bins, so the holder cannot take part in this run",
            );
        };
        placement.push(keys.iter().copied().zip(bins.iter().copied()).collect());
        let mut local: &[(JoinKey, u64)] = if plan.tests[join].local(holder) {
            &registers[join]
        } else {
            &[]
        };
        let mut words = vec![0; 2 * sizes.bins];
        let mut amounts = plan.own_amounts(holder, join).then(|| vec![0; sizes.bins]);
        for ((k, key), &bin) in keys.iter().zip(&hashed).zip(&bins) {
            // Both lists are sorted and each key occurs at most once.
            while local.first().is_some_and(|(r, _)| r < k) {
                local = &local[1..];
            }
            if let Some(&(_, a)) = local.first().filter(|(r, _)| r == k) {
                if let Some(values) = &mut amounts {
                    values[bin] = a;
                } else {
                    // A local match makes the product zero for both Once and Absent.
                    continue;
                }
            }
            let i = key
                .buckets
                .iter()
                .position(|&u| u == bin / sizes.bucket)
                .expect("placed in a candidate");
            words[2 * bin] = key.rows[i] as u64;
            words[2 * bin + 1] = (key.rows[i] >> 64) as u64;
        }
        items.push(Item::Xor(words));
        own.extend(amounts);
        placed.push(Some((bins, key_of_row)));
    }

    if !plan.needs_rows() {
        let bins = plan.sizes[0].bins;
        let mut values = vec![0; plan.sums() * query.groups * bins];
        for (i, row) in rows.iter().enumerate() {
            let bin = placed[0].as_ref().map_or(i, |(bins, keys)| bins[keys[i]]);
            let at = row.group * bins + bin;
            values[at] = row.value;
            if plan.shows_groups() {
                values[query.groups * bins + at] = 1;
            }
        }
        let totals = own.first().map(|amounts| {
            values
                .chunks_exact(bins)
                .map(|column| {
                    column
                        .iter()
                        .zip(amounts)
                        .fold(0, |sum, (&v, &a)| add(sum, mul(v, a)))
                })
                .collect()
        });
        items.push(Item::Column(values));
        if let Some(totals) = totals {
            items.push(Item::Column(totals));
        }
        return Ok((items, placement));
    }
    reorder_rows(plan, f, rows, &placed, own, &mut items);
    Ok((items, placement))
}

/// A row after merging: no two have the same keys and group.
struct Fact<'a> {
    keys: &'a [JoinKey],
    group: usize,
    value: u64,
}

/// Distinct keys in placement order and the key number of each merged row.
fn number_keys(rows: &[Fact], join: usize) -> (Vec<JoinKey>, Vec<usize>) {
    let mut keys = Vec::with_capacity(rows.len());
    let mut number = vec![0; rows.len()];
    let mut record = |key, row| {
        if keys.last() != Some(&key) {
            keys.push(key);
        }
        number[row] = keys.len() - 1;
    };
    if join == 0 {
        // The merge already sorted by the first key, including for a single join.
        for (i, row) in rows.iter().enumerate() {
            record(row.keys[0], i);
        }
    } else {
        let mut order: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.keys[join], i))
            .collect();
        order.par_sort_unstable();
        for (key, i) in order {
            record(key, i);
        }
    }
    (keys, number)
}

/// The bin of each key and the key of each row.
type Bins = (Vec<usize>, Vec<usize>);

/// The values of the rows in their last order, and the reorderings that bring the weights there.
/// The order in which a party applies them is described at [`super::query`].
fn reorder_rows(
    plan: &Plan,
    f: usize,
    rows: &[Fact],
    placed: &[Option<Bins>],
    own: Vec<Vec<u64>>,
    items: &mut Vec<Item>,
) {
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
        last.extend((0..rows.len()).map(Some));
    }
    last.resize(plan.wide_rows(), None);
    let mut values: Vec<u64> = last
        .iter()
        .map(|r| r.map_or(0, |r| rows[r].value))
        .collect();
    if plan.shows_groups() {
        values.extend(last.iter().map(|r| u64::from(r.is_some())));
    }
    items.push(Item::Column(values));
    items.extend(own.into_iter().map(Item::Column));

    for (join, place) in placed.iter().enumerate() {
        let Some((bins, key_of_row)) = place else {
            continue;
        };
        let from = plan.spread(join);
        let [spread, order] = plan.maps(f, join);
        let [first, second] = spread_maps(plan.sizes[join].bins, from, bins, key_of_row, &last);
        items.push(Item::Reorder(Reorder {
            roles: spread,
            from,
            take: first,
        }));
        items.push(Item::Reorder(Reorder {
            roles: order,
            from,
            take: second,
        }));
    }
    if plan.sorts_groups() {
        items.push(Item::Reorder(Reorder {
            roles: plan.markers(f),
            from: plan.wide_rows(),
            take: markers,
        }));
    }
}

/// Each bin starts with its difference. Extra copies and trailing places take
/// zeros from the end of the input. The last map uses a distinct place even
/// for a marker or padding, where the value and indicator are both zero.
fn spread_maps(
    bins: usize,
    spread: usize,
    placed: &[usize],
    keys: &[usize],
    last: &[Option<usize>],
) -> [Vec<u32>; 2] {
    let mut next = vec![0; bins];
    for &key in keys {
        next[placed[key]] += 1;
    }
    let mut first = Vec::with_capacity(spread);
    let mut zeros = bins as u32..spread as u32;
    for (bin, count) in next.iter_mut().enumerate() {
        let copies = (*count).max(1) - 1;
        *count = first.len();
        first.push(bin as u32);
        first.extend(zeros.by_ref().take(copies));
    }
    first.extend(zeros);
    let mut used = vec![false; spread];
    let positions: Vec<_> = keys
        .iter()
        .map(|&key| {
            let at = &mut next[placed[key]];
            let place = *at;
            used[place] = true;
            *at += 1;
            place as u32
        })
        .collect();
    let mut spare = (0..spread).filter(|&i| !used[i]);
    let second = last
        .iter()
        .map(|row| match row {
            Some(r) => positions[*r],
            None => spare.next().expect("spread covers all rows") as u32,
        })
        .collect();
    [first, second]
}

#[cfg(test)]
mod tests {
    use super::*;

    // Maximum matching by depth-first search over individual bins.
    fn augment(
        key: usize,
        edges: &[[usize; 2]],
        width: usize,
        owner: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for b in 0..owner.len() {
            if !seen[b] && edges[key].contains(&(b / width)) {
                seen[b] = true;
                if owner[b].is_none_or(|k| augment(k, edges, width, owner, seen)) {
                    owner[b] = Some(key);
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn placement_agrees_with_maximum_matching() {
        let mut rng = Stream::for_test(82);
        for width in [1, 4, 8] {
            for m in 2..=8 {
                let bins = m * width;
                for n in 0..=bins + 1 {
                    let edges: Vec<_> = rng
                        .bits(2 * n)
                        .chunks_exact(2)
                        .map(|w| candidates(&[w[0], w[1]], m))
                        .collect();
                    let mut owner = vec![None; bins];
                    let fits = (0..n)
                        .all(|k| augment(k, &edges, width, &mut owner, &mut vec![false; bins]));
                    let result = place_keys(&edges, bins, width);
                    assert_eq!(result.is_some(), fits);
                    if let Some(placed) = result {
                        let mut free = vec![true; bins];
                        for (edge, b) in edges.iter().zip(placed) {
                            assert!(edge.contains(&(b / width)) && free[b]);
                            free[b] = false;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn full_buckets_and_long_paths() {
        assert!(place_keys(&[], usize::MAX, 1).is_none());
        for width in [1, 4, 8] {
            let mut edges = vec![[1, 0]; 2 * width];
            let bins = 3 * width;
            let expected: Vec<_> = (width..2 * width).chain(0..width).collect();
            assert_eq!(place_keys(&edges, bins, width).unwrap(), expected);
            edges.push([0, 1]);
            assert!(place_keys(&edges, bins, width).is_none());

            // Only the last bucket has free bins. Each new key takes
            // one bin of bucket 1 and moves a chain of owners right.
            let m = 128;
            let mut chain: Vec<_> = (0..m - 1)
                .flat_map(|i| std::iter::repeat_n([i, i + 1], width))
                .collect();
            chain.extend(std::iter::repeat_n([0, 1], width));
            let placed = place_keys(&chain, m * width, width).unwrap();
            let expected: Vec<_> = (0..width)
                .chain(2 * width..m * width)
                .chain(width..2 * width)
                .collect();
            assert_eq!(placed, expected);
        }
    }

    #[test]
    fn merging_orders_keys_and_groups_and_keeps_local_amounts() {
        use super::super::plan::{Join, Layout, Output, Query};

        let key = |n| JoinKey {
            digest: [n; 4],
            local: false,
        };
        let register = |rows: &[(u64, u64)]| {
            rows.iter()
                .map(|&(n, amount)| RegisterRow {
                    key: key(n),
                    amount,
                })
                .collect()
        };
        let mut rows = HolderRows {
            source: None,
            fact: [
                (9, 3, 1, 21),
                (1, 9, 1, 2),
                (9, 3, 0, 5),
                (3, 1, 0, 7),
                (1, 9, 1, 8),
                (9, 3, 0, 12),
                (1, 9, 0, 6),
                (3, 2, 0, 4),
            ]
            .into_iter()
            .map(|(a, b, group, value)| FactRow {
                keys: vec![key(a), key(b)],
                group,
                value,
            })
            .collect(),
            registers: vec![
                register(&[(9, 4), (1, 2), (2, 9), (9, 6), (1, 3)]),
                register(&[(3, 1), (1, 1)]),
            ],
        };
        let pairs = Weight::Pairs { max_amount: 9 };
        let merged = merge_register(pairs, &rows.registers[0]).unwrap();
        assert!(merged == [(key(1), 5), (key(2), 9), (key(9), 10)]);
        for groups in [2, 1] {
            let plan = Plan::new(
                Query {
                    layout: Layout::Cheapest,
                    // The first of three tables has room for all rows.
                    distinct: false,
                    fact_rows: vec![24, 0],
                    joins: vec![
                        Join {
                            register_rows: vec![5, 1],
                            weight: pairs,
                        },
                        Join {
                            register_rows: vec![2, 1],
                            weight: Weight::Once,
                        },
                    ],
                    groups,
                    max_value: 21,
                    output: Output::Total,
                },
                [12; 32],
            )
            .unwrap();
            for row in &mut rows.fact {
                row.group %= groups;
            }
            let tables = prepare(&plan, 0, &rows, &mut vec![]).unwrap();
            rows.fact.reverse();
            for register in &mut rows.registers {
                register.reverse();
            }
            assert!(tables == prepare(&plan, 0, &rows, &mut vec![]).unwrap());
            let [(2, items), (3, _), (4, _)] = &tables[..] else {
                panic!("expected only the fact tables")
            };
            let [Item::Xor(_), Item::Xor(_), Item::Column(values), Item::Column(own), ..] =
                &items[..]
            else {
                panic!("expected the two joins, values and local amounts")
            };
            if groups == 2 {
                assert_eq!(&values[..10], &[6, 7, 4, 17, 0, 10, 21, 0, 0, 0]);
                assert_eq!(&values[10..], &[1, 1, 1, 1, 0, 1, 1, 0, 0, 0]);
            } else {
                assert_eq!(values, &[16, 7, 4, 38, 0, 0, 0, 0]);
            }
            // Key 2 occurs only in the register and key 3 only in the facts.
            let candidates = [1, 3, 9].map(|k| {
                key(k)
                    .store_rows(plan.run(), 0, plan.sizes[0].buckets())
                    .buckets
            });
            let bins = place_keys(&candidates, own.len(), plan.sizes[0].bucket).unwrap();
            let mut expected = vec![0; own.len()];
            expected[bins[0]] = 5;
            expected[bins[2]] = 10;
            assert_eq!(own, &expected);
        }
    }

    #[test]
    fn key_numbers_use_sorted_distinct_keys_for_each_join() {
        let key = |n| JoinKey {
            digest: [n; 4],
            local: false,
        };
        let pairs = [[1, 9], [1, 10], [2, 3], [3, 9]].map(|row| row.map(key));
        let rows = pairs.each_ref().map(|keys| Fact {
            keys,
            group: 0,
            value: 1,
        });
        let (keys, numbers) = number_keys(&rows, 0);
        assert!(keys == [key(1), key(2), key(3)]);
        assert_eq!(numbers, [0, 0, 1, 2]);
        let (keys, numbers) = number_keys(&rows, 1);
        assert!(keys == [key(3), key(9), key(10)]);
        assert_eq!(numbers, [1, 2, 0, 1]);
    }

    #[test]
    fn spread_covers_empty_bins_copies_and_padding() {
        // The row limit can exceed the number of bins in this map.
        // Even more groups than bins may make the last order as long as the spread.
        let empty = [None; 11];
        let [map, order] = spread_maps(3, 11, &[], &[], &empty);
        assert!(map.into_iter().eq(0..11));
        assert!(order.into_iter().eq(0..11));

        let mut last = empty;
        for (i, r) in [2, 0, 3, 1, 4].into_iter().enumerate() {
            last[2 * i] = Some(r);
        }
        let [map, order] = spread_maps(3, 11, &[1], &[0; 5], &last);
        assert_eq!(map, [0, 1, 3, 4, 5, 6, 2, 7, 8, 9, 10]);
        assert_eq!(order, [3, 0, 1, 6, 4, 7, 2, 8, 5, 9, 10]);
    }
}
