//! The relation between the rows of a table and the three parts that a holder commits to.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use chacha20::ChaCha20Rng;
use chacha20::rand_core::{Rng, SeedableRng};
use oxrdf::Term;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};

use crate::{Rejected, Sha256Fn, Statement, Table};

/// The field of the engine, 2^61 − 1.
const P: u64 = (1 << 61) - 1;
/// Number of candidate buckets per key.
const CHOICES: usize = 2;
/// Bound the placement arrays even for a query with just one value column.
const MAX_FACT_BINS: usize = 2 * sparq_proved_evaluator_model::MAX_ROWS as usize;
const MAX_REGISTER_WORDS: usize = 1 << 17;
/// The most words of one part of all tables together.
pub(crate) const MAX_WORDS: usize = 400_000;
/// The most bytes that the statement and the openings take in the guest's input.
pub(crate) const MAX_TABLE_BYTES: usize = 3 * 8 * MAX_WORDS + (1 << 18);
/// The part of [`MAX_TABLE_BYTES`] for the query of the statement and all fields of a fixed size.
const FIXED_BYTES: usize = 1 << 14;
const TOO_LARGE: Rejected = Rejected("the table is too large for this proof");
const INVALID_OPENING: Rejected = Rejected("invalid table opening");
const COMMITMENT_TAG: &[u8] = b"sparq-mpc/three-party-commitment/1\0";
const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

type Row = Vec<Option<String>>;
type Amounts = BTreeMap<JoinKey, u64>;

/// How a fact holder accounts for a skipped test against its own register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Own {
    ZeroRows,
    Sums,
}

/// The public sizes and limits of one table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Shape {
    Register {
        /// Number of buckets in this join.
        buckets: u32,
        /// The step of this holder's binary store.
        step: u32,
        max_rows: u32,
        /// The per-row limit for pairs, or `None` when each key counts once.
        max_amount: Option<u64>,
        /// The columns of the key.
        key: Vec<u32>,
    },
    /// A register used only by this holder, with no store or commitment.
    OwnRegister {
        max_rows: u32,
        max_amount: Option<u64>,
        key: Vec<u32>,
    },
    /// The fact table of a query with one join.
    Fact {
        /// Total number of bins for this holder.
        bins: u32,
        /// Consecutive bins in each bucket.
        bucket: u32,
        max_rows: u32,
        max_value: u64,
        key: Vec<u32>,
        /// The column of the group.
        group: Option<u32>,
        /// The terms that the group can have, in N-Triples. Empty for a query without groups.
        groups: Vec<String>,
        /// The groups of the plan. It can have more than the list, and those stay empty.
        plan_groups: u32,
        /// The column of the number that is summed or counted. `None` counts every row.
        value: Option<u32>,
        /// Whether bound values count as 1 each.
        counts: bool,
        /// Whether the run also opens which groups have a row that counts.
        shows_groups: bool,
        /// The local computation when the parties skip this holder's own register.
        own: Option<Own>,
    },
}

impl Shape {
    /// The number of words of one part.
    ///
    /// # Errors
    /// Rejects a table that this relation does not cover, or that is too large.
    pub fn words(&self) -> Result<usize, Rejected> {
        match *self {
            Shape::Register {
                buckets,
                step,
                max_rows,
                max_amount,
                ..
            } => Ok(StoreLayout::new(buckets, step, max_rows, max_amount)?.words),
            Shape::OwnRegister {
                max_rows,
                max_amount,
                ..
            } => {
                amount_bits(max_rows, max_amount)?;
                Ok(0)
            }
            Shape::Fact {
                bins,
                bucket,
                plan_groups,
                shows_groups,
                own,
                ..
            } => Ok(FactLayout::new(bins, bucket, plan_groups, shows_groups, own)?.words),
        }
    }
}

/// Lengths in words. Bound the entire part before narrowing to the guest's usize.
struct FactLayout {
    binary: usize,
    values: usize,
    words: usize,
}

impl FactLayout {
    fn new(
        bins: u32,
        bucket: u32,
        groups: u32,
        shows_groups: bool,
        own: Option<Own>,
    ) -> Result<Self, Rejected> {
        if bucket == 0 || !bins.is_multiple_of(bucket) || bins / bucket < 2 || groups == 0 {
            return reject("a fact table needs two or more full buckets and at least one group");
        }
        if bins as usize > MAX_FACT_BINS {
            return Err(TOO_LARGE);
        }
        let binary = u64::from(bins).checked_mul(2).ok_or(TOO_LARGE)?;
        let columns = u64::from(groups)
            .checked_mul(1 + u64::from(shows_groups))
            .ok_or(TOO_LARGE)?;
        let values = u64::from(bins).checked_mul(columns).ok_or(TOO_LARGE)?;
        let sums = if own == Some(Own::Sums) { columns } else { 0 };
        let words = binary
            .checked_add(values)
            .and_then(|n| n.checked_add(sums))
            .filter(|&n| n <= MAX_WORDS as u64)
            .ok_or(TOO_LARGE)?;
        Ok(Self {
            binary: binary as usize,
            values: values as usize,
            words: words as usize,
        })
    }
}

/// What the commitments of one table hide.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub salts: [[u64; 4]; 3],
    /// The words of all columns of the table, for each of the three parts.
    pub parts: [Vec<u64>; 3],
    /// Private bin per distinct fact key in increasing JoinKey order. Empty for registers.
    pub placement: Vec<u32>,
}

fn reject<T>(why: &'static str) -> Result<T, Rejected> {
    Err(Rejected(why))
}

fn add(a: u64, b: u64) -> u64 {
    let sum = a + b;
    if sum >= P { sum - P } else { sum }
}

fn commitments(
    statement: &Statement,
    table: u32,
    opening: &Opening,
    sha256: Sha256Fn,
) -> [[u64; 4]; 3] {
    std::array::from_fn(|part| {
        let words = &opening.parts[part];
        let mut input = Vec::with_capacity(COMMITMENT_TAG.len() + 8 * (11 + words.len()));
        input.extend_from_slice(COMMITMENT_TAG);
        let place = [u64::from(statement.holder), u64::from(table), part as u64];
        let head = statement.plan.iter().chain(&place);
        for word in head.chain(&opening.salts[part]).chain(words) {
            input.extend_from_slice(&word.to_le_bytes());
        }
        let digest = sha256(&input);
        std::array::from_fn(|i| {
            u64::from_le_bytes(digest[8 * i..8 * i + 8].try_into().expect("8 bytes"))
        })
    })
}

/// The sizes that the relation covers.
///
/// # Errors
/// Rejects a table that this relation does not cover, and tables that are too large together.
pub fn check_sizes(tables: &[Table]) -> Result<(), Rejected> {
    let too_large = Rejected("the tables are too large for this proof");
    let mut words = 0;
    // The guest's input has a length before each string, and fills up its last word.
    let mut terms = 0;
    for table in tables {
        words += table.shape.words()?;
        if let Shape::Fact {
            bins,
            max_rows,
            groups,
            ..
        } = &table.shape
        {
            // One bin for each distinct key.
            terms += 4 * *bins.min(max_rows) as usize;
            for group in groups {
                terms += 4 + group.len().next_multiple_of(4);
            }
        }
        if words > MAX_WORDS || 3 * 8 * words + terms > MAX_TABLE_BYTES - FIXED_BYTES {
            return Err(too_large);
        }
    }
    Ok(())
}

/// Checks the encoding of all tables and returns the commitments for shared tables in statement
/// order. Only shared tables have openings. The first column of `rows` has
/// the number of the table. This alone says nothing about where the rows come from.
///
/// # Errors
/// Rejects sizes that the relation does not cover, rows outside the limits, and any other encoding.
pub fn check(
    statement: &Statement,
    rows: &[Row],
    openings: &[Opening],
    sha256: Sha256Fn,
) -> Result<Vec<[[u64; 4]; 3]>, Rejected> {
    check_sizes(&statement.tables)?;
    let mut rows_of: BTreeMap<u64, Vec<&Row>> = BTreeMap::new();
    let mut register = None;
    let mut own = None;
    for table in &statement.tables {
        if rows_of.insert(table.number.into(), vec![]).is_some() {
            return reject("a table is in the statement twice");
        }
        match &table.shape {
            Shape::Register {
                max_rows,
                max_amount,
                key,
                ..
            }
            | Shape::OwnRegister {
                max_rows,
                max_amount,
                key,
            } if table.number == 0 => {
                register = Some((*max_rows, *max_amount, key));
            }
            Shape::Fact { own: mode, .. } if table.number == 1 => own = *mode,
            _ => return reject("only a query with one join is covered"),
        }
    }
    let shared = statement
        .tables
        .iter()
        .filter(|t| !matches!(t.shape, Shape::OwnRegister { .. }));
    let count = shared.clone().count();
    if count != statement.tables.len() && own.is_none() {
        return reject("a local register needs a fact table that uses it");
    }
    if count == 0 || count != openings.len() {
        return reject("each shared table needs one opening");
    }
    for row in rows {
        match rows_of.get_mut(&integer(cell(row, 0)?)?) {
            Some(rows) => rows.push(row),
            None => return reject("a row is for a table that is not in the statement"),
        }
    }
    let amounts = match register {
        Some((max_rows, max_amount, key)) => {
            if own.is_some_and(|mode| (mode == Own::Sums) != max_amount.is_some()) {
                return reject("the local computation does not match the register weight");
            }
            merge_register(&rows_of[&0], max_rows, max_amount, key)?
        }
        None if own.is_some() => return reject("the local computation needs a register"),
        None => Amounts::new(),
    };
    let mut out = vec![];
    for (table, opening) in shared.zip(openings) {
        check_table(
            statement,
            table,
            &rows_of[&table.number.into()],
            &amounts,
            opening,
        )?;
        out.push(commitments(statement, table.number, opening, sha256));
    }
    Ok(out)
}

impl Opening {
    fn check_len(&self, words: usize) -> Result<(), Rejected> {
        if self.parts.iter().any(|part| part.len() != words) {
            return reject("a part has another length than the plan says");
        }
        Ok(())
    }

    /// The binary prefix uses full words, even for the shares of a 63-bit column.
    fn xor_words(&self) -> impl Iterator<Item = u64> {
        let [a, b, c] = &self.parts;
        a.iter().zip(b).zip(c).map(|((&a, &b), &c)| a ^ b ^ c)
    }

    fn check_values(&self, start: usize, expected: &[u64]) -> Result<(), Rejected> {
        let [a, b, c] = &self.parts;
        for (i, &value) in expected.iter().enumerate() {
            let at = start + i;
            let (a, b, c) = (a[at], b[at], c[at]);
            if a >= P || b >= P || c >= P {
                return reject("a word is not a field element");
            }
            if add(add(a, b), c) != value {
                return reject("the values are not the sums of the rows");
            }
        }
        Ok(())
    }
}

fn merge_register(
    rows: &[&Row],
    max_rows: u32,
    max_amount: Option<u64>,
    key: &[u32],
) -> Result<Amounts, Rejected> {
    if rows.len() > max_rows as usize {
        return reject("the holder has more rows than the plan allows");
    }
    // SumQuery::rows gives each register row amount one. Once ignores the
    // amount but still needs one set of equations per distinct key.
    if max_amount == Some(0) && !rows.is_empty() {
        return reject("a register row has an amount above the limit");
    }
    let mut amounts = Amounts::new();
    for row in rows {
        let k = JoinKey::of_term(&key_text(row, key)?);
        *amounts.entry(k).or_default() += u64::from(max_amount.is_some());
    }
    Ok(amounts)
}

fn check_table(
    statement: &Statement,
    table: &Table,
    rows: &[&Row],
    amounts: &Amounts,
    opening: &Opening,
) -> Result<(), Rejected> {
    let Shape::Register {
        buckets,
        step,
        max_rows,
        max_amount,
        ..
    } = table.shape
    else {
        return check_fact(&statement.run, table, rows, amounts, opening);
    };
    let layout = StoreLayout::new(buckets, step, max_rows, max_amount)?;
    opening.check_len(layout.words)?;
    if !opening.placement.is_empty() {
        return Err(INVALID_OPENING);
    }
    if amounts.len() > layout.len / CHOICES {
        return reject("dependent rows in a register store");
    }
    let mut equations = Vec::with_capacity(CHOICES * amounts.len());
    for (k, &amount) in amounts {
        let candidates = k.store_rows(&statement.run, table.number, buckets as usize);
        equations.extend(candidates.map(|(bucket, row)| (bucket, row, amount)));
    }
    let seed = store_key(&statement.plan, statement.holder, table.number);
    let (s, t) = layout.encode(equations, seed)?;
    let mut opened = opening.xor_words();
    if !opened.by_ref().take(layout.len).eq(s) {
        return reject("the register store does not encode the keys");
    }
    if let (Some(t), Some(bits)) = (t, layout.bits)
        && !opened.eq(pack(&t, bits))
    {
        return reject("the amount store does not encode the counts");
    }
    Ok(())
}

fn amount_bits(max_rows: u32, max_amount: Option<u64>) -> Result<Option<usize>, Rejected> {
    let Some(limit) = max_amount else {
        return Ok(None);
    };
    let max = limit
        .checked_mul(u64::from(max_rows))
        .filter(|&n| n < P)
        .ok_or(Rejected("the register amount limit is too large"))?;
    Ok(Some((64 - max.leading_zeros() as usize).max(1)))
}

/// Public parameters for the match store and the optional packed amount store.
struct StoreLayout {
    step: usize,
    len: usize,
    bits: Option<usize>,
    words: usize,
}

impl StoreLayout {
    fn new(
        buckets: u32,
        step: u32,
        max_rows: u32,
        max_amount: Option<u64>,
    ) -> Result<Self, Rejected> {
        if buckets < 2 || step == 0 {
            return reject("a register needs at least two buckets and a positive step");
        }
        // Widen before multiplying. Bounding the last window here also makes
        // bucket * step fit in usize on the 32-bit guest during elimination.
        let len = u64::from(buckets - 1)
            .checked_mul(u64::from(step))
            .and_then(|n| (n / 64).checked_mul(4))
            .and_then(|n| n.checked_add(128))
            .ok_or(TOO_LARGE)?;
        let bits = amount_bits(max_rows, max_amount)?;
        let packed = bits.map_or(0, |bits| len.div_ceil(64 / bits as u64));
        let words = len
            .checked_add(packed)
            .filter(|&n| n <= MAX_REGISTER_WORDS as u64)
            .ok_or(TOO_LARGE)?;
        Ok(Self {
            step: step as usize,
            len: len as usize,
            bits,
            words: words as usize,
        })
    }

    /// Solve both equations per distinct key, returning unpacked amounts.
    /// A solution of just the membership equations would leave the free columns
    /// under the holder's control.
    fn encode(
        &self,
        mut equations: Vec<(usize, u128, u64)>,
        seed: [u8; 32],
    ) -> Result<(Vec<u64>, Option<Vec<u64>>), Rejected> {
        let dependent = Rejected("dependent rows in a register store");
        if equations.len() > self.len {
            return Err(dependent);
        }
        equations.sort_by_key(|&(bucket, _, _)| bucket);
        let mut pivots = vec![0u128; self.len];
        let mut t = self.bits.map(|_| vec![0; self.len]);
        for (bucket, mut row, mut amount) in equations {
            // Earlier windows end no later than this one. Normalising each
            // pivot to bit zero keeps the remaining row within 128 bits.
            let mut col = 4 * (bucket * self.step / 64);
            loop {
                if row == 0 {
                    return Err(dependent);
                }
                let skip = row.trailing_zeros();
                col += skip as usize;
                row >>= skip;
                if pivots[col] == 0 {
                    pivots[col] = row;
                    if let Some(t) = &mut t {
                        t[col] = amount;
                    }
                    break;
                }
                row ^= pivots[col];
                if let Some(t) = &t {
                    amount ^= t[col];
                }
            }
        }

        // Draw zero of the public stream. A pivot consumes its word too.
        let mut s = vec![0; self.len];
        for (chunk, words) in s.chunks_mut(4096).enumerate() {
            let mut rng = ChaCha20Rng::from_seed(seed);
            rng.set_stream(chunk as u64);
            for word in words {
                *word = rng.next_u64() & (u64::MAX >> 1);
            }
        }
        // Free columns keep the stream word in S and zero in T.
        for (col, row) in pivots.into_iter().enumerate().rev() {
            if row == 0 {
                continue;
            }
            s[col] = 0;
            let mut rest = row ^ 1;
            while rest != 0 {
                let at = col + rest.trailing_zeros() as usize;
                s[col] ^= s[at];
                if let Some(t) = &mut t {
                    t[col] ^= t[at];
                }
                rest &= rest - 1;
            }
        }
        Ok((s, t))
    }
}

fn store_key(digest: &[u64; 4], holder: u32, join: u32) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"sparq-mpc/three-party-store/1\0");
    for word in digest
        .iter()
        .copied()
        .chain([u64::from(holder), u64::from(join)])
    {
        hash.update(word.to_le_bytes());
    }
    hash.finalize().into()
}

fn pack(values: &[u64], bits: usize) -> impl Iterator<Item = u64> {
    values.chunks(64 / bits).map(move |chunk| {
        chunk
            .iter()
            .enumerate()
            .fold(0, |word, (i, v)| word | (v << (i * bits)))
    })
}

fn check_fact(
    run: &[u8; 32],
    table: &Table,
    rows: &[&Row],
    amounts: &Amounts,
    opening: &Opening,
) -> Result<(), Rejected> {
    let &Shape::Fact {
        bins,
        bucket,
        max_rows,
        max_value,
        ref key,
        group,
        ref groups,
        plan_groups,
        value,
        counts,
        shows_groups,
        own,
    } = &table.shape
    else {
        return reject("not a fact table");
    };
    let layout = FactLayout::new(bins, bucket, plan_groups, shows_groups, own)?;
    opening.check_len(layout.words)?;
    let group_count = plan_groups as usize;
    if group.is_some() == groups.is_empty() || groups.len().max(1) > group_count {
        return reject("the list of groups does not fit the query");
    }
    if groups.iter().collect::<BTreeSet<_>>().len() != groups.len() {
        return reject("the list of groups has a term twice");
    }
    if rows.len() > max_rows as usize {
        return reject("the holder has more rows than the plan allows");
    }
    let bins = bins as usize;
    let bucket = bucket as usize;
    let mut facts = Vec::with_capacity(rows.len());
    let mut keys = BTreeMap::new();
    for row in rows {
        let k = JoinKey::of_term(&key_text(row, key)?);
        keys.insert(k, 0);
        let group = match group {
            None => 0,
            Some(at) => {
                let term = cell(row, at)?;
                match groups.iter().position(|g| Some(g) == term.as_ref()) {
                    Some(number) => number,
                    None => return reject("a row has a group that is not in the list"),
                }
            }
        };
        let number = match value {
            None => 1,
            Some(at) if counts => u64::from(cell(row, at)?.is_some()),
            Some(at) => integer(cell(row, at)?)?,
        };
        if number > max_value || number >= P {
            return reject("a value is above the limit");
        }
        facts.push((k, group, number));
    }

    // Any valid placement works. A key found in either bucket counts once,
    // and we check the committed words and values against the same placement.
    if opening.placement.len() != keys.len() {
        return Err(INVALID_OPENING);
    }
    let mut occupied = vec![false; bins];
    let mut binary = vec![0; layout.binary];
    for ((key, place), &bin) in keys.iter_mut().zip(&opening.placement) {
        let bin = bin as usize;
        let used = occupied.get_mut(bin).ok_or(INVALID_OPENING)?;
        if *used {
            return Err(INVALID_OPENING);
        }
        *used = true;
        let (_, row) = key
            .store_rows(run, 0, bins / bucket)
            .into_iter()
            .find(|&(u, _)| u == bin / bucket)
            .ok_or(INVALID_OPENING)?;
        *place = bin;
        if own == Some(Own::ZeroRows) && amounts.contains_key(key) {
            continue;
        }
        binary[2 * bin] = row as u64;
        binary[2 * bin + 1] = (row >> 64) as u64;
    }
    if !opening.xor_words().take(layout.binary).eq(binary) {
        return reject("the bins do not encode the fact keys");
    }

    let mut expected = vec![0; layout.words - layout.binary];
    for (k, group, number) in facts {
        let at = group * bins + keys[&k];
        expected[at] = add(expected[at], number);
        if shows_groups {
            expected[group_count * bins + at] = 1;
        }
    }
    if own == Some(Own::Sums) {
        let (values, sums) = expected.split_at_mut(layout.values);
        for (key, bin) in keys {
            if let Some(&amount) = amounts.get(&key) {
                for (column, sum) in values.chunks_exact(bins).zip(sums.iter_mut()) {
                    let product = u128::from(amount) * u128::from(column[bin]);
                    *sum = add(*sum, (product % u128::from(P)) as u64);
                }
            }
        }
    }
    opening.check_values(layout.binary, &expected)
}

/// A term of a row as the engine writes it, or `None` if the variable is not bound.
fn cell(row: &Row, at: u32) -> Result<Option<String>, Rejected> {
    match row.get(at as usize) {
        None => reject("the query has fewer columns than the statement says"),
        Some(None) => Ok(None),
        Some(Some(text)) => match Term::from_str(text) {
            Ok(term @ (Term::NamedNode(_) | Term::Literal(_))) => Ok(Some(term.to_string())),
            _ => reject("a cell is not an IRI or a literal"),
        },
    }
}

fn key_text(row: &Row, columns: &[u32]) -> Result<String, Rejected> {
    if columns.is_empty() {
        return reject("a join needs a key");
    }
    let terms: Option<Vec<String>> = columns
        .iter()
        .map(|&at| cell(row, at))
        .collect::<Result<_, _>>()?;
    match terms {
        Some(terms) => Ok(terms.join(" ")),
        None => reject("a join key is not bound"),
    }
}

/// The value of an `xsd:integer` that is not negative.
fn integer(term: Option<String>) -> Result<u64, Rejected> {
    let bad = Rejected("a value is not a whole number that the engine can add");
    let Some(Ok(Term::Literal(literal))) = term.map(|t| Term::from_str(&t)) else {
        return Err(bad);
    };
    if literal.datatype().as_str() != INTEGER {
        return Err(bad);
    }
    let digits = literal.value();
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad);
    }
    digits.parse().map_err(|_| bad)
}

type Candidates = [(usize, u128); CHOICES];

/// Compare the four little-endian digest words in order, as the holder does.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct JoinKey([u64; 4]);

impl JoinKey {
    fn of_term(key: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-key/1\0");
        hash.update(key);
        let digest = hash.finalize();
        Self(std::array::from_fn(|i| {
            u64::from_le_bytes(digest[8 * i..][..8].try_into().expect("8 bytes"))
        }))
    }

    /// The shape guarantees at least two buckets.
    fn store_rows(&self, run: &[u8; 32], join: u32, buckets: usize) -> Candidates {
        let mut hash = Sha512::new();
        hash.update(b"sparq-mpc/three-party-run-key/3\0");
        hash.update(run);
        hash.update(u64::from(join).to_le_bytes());
        for word in self.0 {
            hash.update(word.to_le_bytes());
        }
        let digest = hash.finalize();
        let pick = |i: usize, count: usize| {
            let word = u64::from_le_bytes(digest[8 * i..][..8].try_into().expect("8 bytes"));
            ((u128::from(word) * count as u128) >> 64) as usize
        };
        let first = pick(0, buckets);
        // Skip the first bucket in the increasing list for the second draw.
        let second = pick(1, buckets - 1);
        [
            (
                first,
                u128::from_le_bytes(digest[16..32].try_into().expect("16 bytes")),
            ),
            (
                second + usize::from(second >= first),
                u128::from_le_bytes(digest[32..48].try_into().expect("16 bytes")),
            ),
        ]
    }
}

#[cfg(test)]
mod tests;
