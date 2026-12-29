//! The public plan of a run includes the query, sizes, run identifier and any source hash.
//!
//! Every program computes the same plan from the same text. The sizes that the plan adds are the
//! layout, the number of bins, the bucket size and the step of each binary store.
//! [`placement_bound`] and [`store_bound`] bound the probability that a holder's keys do not fit.

use std::ops::Range;

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::math::P;
use crate::partial::MpcError;

/// Each of the two failure probabilities of a table is at most `2^-FAILURE_BITS`.
pub const FAILURE_BITS: u32 = 45;

/// Maximum sum over joins of bins per fact holder times tested holder pairs.
/// A holder skips its own register only if the join has another register holder.
/// With 63-bit match words this bounds accidental matches outside the span by `2^-32`.
/// This is not a memory limit. A plan below it can need more memory than one machine has.
pub const MAX_TESTS: u64 = 1 << 31;

/// Largest step of a store, in sixteenths of a column per bucket.
pub(crate) const MAX_STEP: usize = 64 * 16;

/// Different candidate buckets of each key.
pub(crate) const CHOICES: usize = 2;

// The planner's limit on a bound, as a power of two. The margin covers the rounding of the
// bounds near it.
const MAX_LOG_FAILURE: f64 = -(FAILURE_BITS as f64) - 1e-6;

const MAX_ROWS: usize = 1 << 28;
const MAX_HOLDERS: usize = 1 << 10;
const MAX_JOINS: usize = 8;
const MAX_GROUPS: usize = 1 << 24;

/// How often a fact row counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// Once if any register row has its key.
    Once,
    /// Once for each register row with its key, times the amount of that row.
    Pairs {
        /// The largest amount of one register row.
        max_amount: u64,
    },
}

/// What the recipient learns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// The total of each group. With more than one group also whether the group has a row that
    /// counts, because SPARQL has no solution for a group without one.
    Total,
    /// For each group, whether the total is above this number.
    Above(u64),
}

/// A register table and how it is joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    /// Most rows of each holder. A 0 means that the holder has no part of this table.
    pub register_rows: Vec<usize>,
    /// How often a fact row counts.
    pub weight: Weight,
}

/// How to bring join weights to the values of a fact holder.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Choose by cost, preferring columns on a tie.
    #[default]
    Cheapest,
    /// One value column per group. Requires a single join.
    Columns,
    /// Move weights to individual rows. Requires several joins or groups.
    Rows,
}

/// The query and its public limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Most fact rows of each holder. A 0 means that the holder has no part of this table.
    pub fact_rows: Vec<usize>,
    /// The register tables, in the order of the keys of a fact row.
    pub joins: Vec<Join>,
    /// How many groups there are. 1 means that the query has no groups.
    pub groups: usize,
    /// Requested layout. Use [`Layout::Cheapest`] to let the planner choose.
    pub layout: Layout,
    /// The largest value of a fact row.
    pub max_value: u64,
    /// What is opened.
    pub output: Output,
}

/// The sizes of one join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sizes {
    /// Bins of one fact holder.
    pub bins: usize,
    /// Consecutive bins in each bucket, either four or eight.
    pub bucket: usize,
    /// Each tested register holder and the step of its store.
    pub steps: Vec<(usize, usize)>,
}

impl Sizes {
    pub(crate) fn buckets(&self) -> usize {
        self.bins / self.bucket
    }

    pub(crate) fn step(&self, holder: usize) -> Option<usize> {
        self.steps
            .iter()
            .find_map(|&(h, step)| (h == holder).then_some(step))
    }
}

/// A test vector in fact holder order, possibly leaving out one holder.
/// Positions in the full list determine the dealers even after an omission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Batch {
    facts: usize,
    pub(crate) skip: Option<usize>,
}

impl Batch {
    pub(crate) fn len(self) -> usize {
        self.facts - usize::from(self.skip.is_some())
    }

    /// Whether the holder at position `f` in the full list takes part.
    pub(crate) fn includes(self, f: usize) -> bool {
        self.skip != Some(f)
    }

    /// The position in the full list of a holder in this batch.
    pub(crate) fn fact(self, index: usize) -> usize {
        index + usize::from(self.skip.is_some_and(|f| index >= f))
    }

    pub(crate) fn ranges(self, bins: usize, rows: bool, join: usize) -> [Range<usize>; 3] {
        if !rows {
            return super::party::thirds(self.len() * bins);
        }
        let start = |t: usize| {
            let end = (t * self.facts).div_ceil(3);
            (end - usize::from(self.skip.is_some_and(|f| f < end))) * bins
        };
        let mut ranges = std::array::from_fn(|t| start(t)..start(t + 1));
        ranges.rotate_right(join % 3);
        ranges
    }
}

/// Fact holders with the same number of factors in a binary product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Class {
    pub(crate) factors: usize,
    pub(crate) facts: Vec<usize>,
}

/// Which pairs of one join the parties test. A holder can use its own
/// register locally if another register still supplies a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tests {
    pub(crate) all: Batch,
    /// For each holder number, the position of its omitted fact table.
    own: Vec<Option<usize>>,
    pub(crate) classes: Vec<Class>,
}

impl Tests {
    fn new(join: &Join, facts: &[usize]) -> Tests {
        let count = join.register_rows.iter().filter(|&&n| n > 0).count();
        let all = Batch {
            facts: facts.len(),
            skip: None,
        };
        let mut own = vec![None; join.register_rows.len()];
        let mut classes = [count - 1, count].map(|factors| Class {
            factors,
            facts: vec![],
        });
        for (f, &h) in facts.iter().enumerate() {
            let local = count > 1 && join.register_rows[h] > 0;
            if local {
                own[h] = Some(f);
            }
            classes[usize::from(!local)].facts.push(f);
        }
        let classes = classes
            .into_iter()
            .filter(|c| !c.facts.is_empty())
            .collect();
        Tests { all, own, classes }
    }

    pub(crate) fn local(&self, holder: usize) -> bool {
        self.own[holder].is_some()
    }

    pub(crate) fn batch(&self, holder: usize) -> Batch {
        Batch {
            skip: self.own[holder],
            ..self.all
        }
    }
}

impl Join {
    pub(crate) fn bits(&self, holder: usize) -> Option<usize> {
        match self.weight {
            Weight::Once => None,
            Weight::Pairs { max_amount } => {
                let max = self.register_rows[holder] as u64 * max_amount;
                Some((64 - max.leading_zeros() as usize).max(1))
            }
        }
    }
}

impl Query {
    fn sums(&self) -> usize {
        1 + usize::from(self.groups > 1 && self.output == Output::Total)
    }
}

/// The public query, table sizes and run identifier agreed by all programs.
/// An optional source hash also identifies what the rows were computed from.
/// SPARQL plans include the exact query text and ordered group terms through this hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub(crate) query: Query,
    pub(crate) sizes: Vec<Sizes>,
    // Zero means weights go to individual rows.
    columns: usize,
    pub(crate) tests: Vec<Tests>,
    /// The holders with fact rows.
    pub(crate) fact_holders: Vec<usize>,
    /// The largest row limit of a fact holder. All of them send this many rows.
    pub(crate) rows: usize,
    pub(crate) run: [u8; 32],
    source: Option<[u8; 32]>,
}

fn refuse<T>(what: impl Into<String>) -> Result<T, MpcError> {
    Err(MpcError::Protocol(what.into()))
}

fn refuse_tests<T>() -> Result<T, MpcError> {
    refuse(format!(
        "the plan exceeds MAX_TESTS ({MAX_TESTS} bin and register holder comparisons)"
    ))
}

impl Plan {
    /// Plans `query` for `run` without a source. See [`Plan::with_source`].
    /// Refuses plans with more than [`MAX_TESTS`] bin and register holder comparisons.
    /// Multiple joins require rows. One join without groups requires columns.
    /// With one grouped join [`Layout::Cheapest`] compares both layouts.
    ///
    /// The run identifier picks the hash functions and is part of the digest that every message,
    /// commitment and seed is bound to. It must be random, used once, and unknown until all holders
    /// have fixed their rows, for example the hash of random numbers that all programs first commit
    /// to and then reveal.
    pub fn new(query: Query, run: [u8; 32]) -> Result<Plan, MpcError> {
        let holders = query.fact_rows.len();
        if holders == 0 || holders > MAX_HOLDERS {
            return refuse(format!("a query has 1 to {MAX_HOLDERS} holders"));
        }
        if query.joins.is_empty() || query.joins.len() > MAX_JOINS {
            return refuse(format!("a query has 1 to {MAX_JOINS} joins"));
        }
        if query.groups == 0 || query.groups > MAX_GROUPS {
            return refuse(format!("a query has 1 to {MAX_GROUPS} groups"));
        }
        if query.layout == Layout::Columns && query.joins.len() > 1 {
            return refuse("layout columns requires one join");
        }
        if query.layout == Layout::Rows && query.joins.len() == 1 && query.groups == 1 {
            return refuse("layout rows requires several joins or groups");
        }
        let limits = query
            .joins
            .iter()
            .map(|j| &j.register_rows)
            .chain([&query.fact_rows]);
        for limits in limits {
            if limits.len() != holders {
                return refuse("every table needs one row limit for each holder");
            }
            if limits.iter().all(|&l| l == 0) {
                return refuse("every table needs a holder");
            }
            if limits.iter().any(|&l| l > MAX_ROWS) {
                return refuse(format!("a holder has at most {MAX_ROWS} rows"));
            }
        }
        let rows = *query.fact_rows.iter().max().expect("there are holders");
        let most = largest_total(&query);
        if most.is_none_or(|most| most >= u128::from(P)) {
            return refuse("the limits allow a total that is too large for the arithmetic");
        }
        if matches!(query.output, Output::Above(limit) if limit >= P) {
            return refuse("the threshold is too large");
        }
        let fact_holders: Vec<usize> = (0..holders).filter(|&h| query.fact_rows[h] > 0).collect();
        let tests: Vec<_> = query
            .joins
            .iter()
            .map(|j| Tests::new(j, &fact_holders))
            .collect();
        // Placement depends only on the common fact limit. Evaluate the
        // two starting sizes once, even when comparing both layouts.
        // A table never has fewer bins than rows, so refuse some plans before the long sums.
        let pairs: usize = query
            .joins
            .iter()
            .zip(&tests)
            .flat_map(|(join, tests)| {
                let holders = 0..join.register_rows.len();
                holders
                    .filter(|&h| join.register_rows[h] > 0)
                    .map(|h| tests.batch(h).len())
            })
            .sum();
        if pairs as u64 * rows as u64 > MAX_TESTS {
            return refuse_tests();
        }
        let starts = [8, 4].map(|bucket| (bucket, buckets_for(rows, bucket)));
        let best = |join: &Join, tests: &Tests, columns| {
            starts
                .into_iter()
                .map(|(bucket, buckets)| {
                    join_sizes(join, rows, tests, columns, query.groups, bucket, buckets)
                })
                .min_by_key(|(_, cost)| *cost)
                .expect("two bucket sizes")
        };
        let (sizes, columns) = if query.joins.len() > 1 || query.layout == Layout::Rows {
            let sizes = query
                .joins
                .iter()
                .zip(&tests)
                .map(|(join, tests)| best(join, tests, 0).0)
                .collect();
            (sizes, 0)
        } else {
            let columns = query.groups * query.sums();
            let single = |columns| best(&query.joins[0], &tests[0], columns);
            let (by_bin, words) = single(columns);
            if query.groups > 1 && query.layout == Layout::Cheapest {
                let (by_row, cost) = single(0);
                if cost + (row_extra(&query, fact_holders.len(), rows) as u128) < words {
                    (vec![by_row], 0)
                } else {
                    (vec![by_bin], columns)
                }
            } else {
                (vec![by_bin], columns)
            }
        };
        let comparisons = sizes
            .iter()
            .zip(&tests)
            .try_fold(0u64, |total, (size, tests)| {
                let pairs = size.steps.iter().try_fold(0u64, |pairs, &(h, _)| {
                    pairs.checked_add(tests.batch(h).len() as u64)
                })?;
                total.checked_add(pairs.checked_mul(size.bins as u64)?)
            });
        if comparisons.is_none_or(|n| n > MAX_TESTS) {
            return refuse_tests();
        }
        Ok(Plan {
            query,
            sizes,
            columns,
            tests,
            fact_holders,
            rows,
            run,
            source: None,
        })
    }

    /// Binds the plan to a hash of what the rows were computed from.
    pub fn with_source(mut self, source: [u8; 32]) -> Plan {
        self.source = Some(source);
        self
    }

    /// The source hash, if the plan names a source.
    pub fn source(&self) -> Option<&[u8; 32]> {
        self.source.as_ref()
    }

    pub(crate) fn check_source(&self, source: Option<&[u8; 32]>) -> Result<(), MpcError> {
        if self.source() != source {
            return refuse("the plan was made for another query or another list of groups");
        }
        Ok(())
    }

    /// The query.
    pub fn query(&self) -> &Query {
        &self.query
    }

    /// The sizes of each join, which follow from the query.
    pub fn sizes(&self) -> &[Sizes] {
        &self.sizes
    }

    /// The tested `(fact holder, register holder)` pairs for a zero-based join.
    /// Uses plan numbers in fact holder order, then register holder order.
    /// An unknown join gives an empty list.
    pub fn tested(&self, join: usize) -> Vec<(usize, usize)> {
        let mut pairs = vec![];
        if let Some(size) = self.sizes.get(join) {
            for (f, &fact) in self.fact_holders.iter().enumerate() {
                for &(holder, _) in &size.steps {
                    if self.tests[join].batch(holder).includes(f) {
                        pairs.push((fact, holder));
                    }
                }
            }
        }
        pairs
    }

    /// Whether `holder` sends a register store and commitment for `join`.
    /// Both numbers start at zero. Unknown joins and holders give `false`.
    pub fn shares_register(&self, join: usize, holder: usize) -> bool {
        self.sizes
            .get(join)
            .and_then(|size| size.step(holder))
            .is_some()
    }

    /// The run identifier.
    pub fn run(&self) -> &[u8; 32] {
        &self.run
    }

    /// How many holders there are.
    pub fn holders(&self) -> usize {
        self.query.fact_rows.len()
    }

    /// Whether the weights have to reach the single rows of a holder, and not only its keys.
    pub(crate) fn needs_rows(&self) -> bool {
        self.columns == 0
    }

    /// Whether the sums are computed together with the zero tests.
    pub(crate) fn sums_with_tests(&self) -> bool {
        !self.needs_rows()
            && cost(
                &self.sizes[0],
                &self.query.joins[0],
                &self.tests[0],
                self.columns,
                0,
            )
            .1
    }

    /// Whether the rows are put in groups by a hidden reordering.
    pub(crate) fn sorts_groups(&self) -> bool {
        self.needs_rows() && self.query.groups > 1
    }

    /// Whether the run also opens which groups have a row that counts.
    pub(crate) fn shows_groups(&self) -> bool {
        self.query.sums() == 2
    }

    /// The sums for each group: of the values, and maybe of a 1 for each row.
    pub(crate) fn sums(&self) -> usize {
        self.query.sums()
    }

    /// Rows of one holder once the weights are on them: with groups, one more row for each.
    pub(crate) fn wide_rows(&self) -> usize {
        self.rows
            + if self.sorts_groups() {
                self.query.groups
            } else {
                0
            }
    }

    pub(crate) fn spread(&self, join: usize) -> usize {
        spread_len(self.rows, self.query.groups, self.sizes[join].bins)
    }

    /// The party missing the row weights of fact holder number f.
    pub(crate) fn block(&self, f: usize) -> usize {
        3 * f / self.fact_holders.len()
    }

    /// The roles A, B, C for spreading and then bringing the rows into their last order.
    pub(crate) fn maps(&self, f: usize, join: usize) -> [[usize; 3]; 2] {
        let t = self.block(f);
        let c = self.dealer(f, join);
        let (first, second) = ((c + 1) % 3, (c + 2) % 3);
        match (t + 3 - c) % 3 {
            0 => [[first, second, c], [first, c, second]],
            1 => [[first, second, c], [c, first, second]],
            _ => [[second, first, c], [c, second, first]],
        }
    }

    pub(crate) fn markers(&self, f: usize) -> [usize; 3] {
        let t = self.block(f);
        [(t + 1) % 3, (t + 2) % 3, t]
    }

    pub(crate) fn dealer(&self, f: usize, join: usize) -> usize {
        (self.block(f) + join) % 3
    }

    pub(crate) fn own_amounts(&self, holder: usize, join: usize) -> bool {
        self.tests[join].local(holder) && self.query.joins[join].weight != Weight::Once
    }

    /// Programs compare this SHA-256 digest before they start. It covers the version tag,
    /// [`Plan::to_text`] including the run and any source, and one line per join with
    /// the bin count, bucket size and tested register holders and steps.
    /// A final line gives the selected layout even when the choice was automatic.
    /// Use [`digest_hex`] for the bytes in hash order.
    pub fn digest(&self) -> [u64; 4] {
        let mut text = format!("sparq-mpc/three-party-plan/5\0{}", self.to_text());
        for sizes in &self.sizes {
            text += &format!("sizes {} {}", sizes.bins, sizes.bucket);
            for (holder, step) in &sizes.steps {
                text += &format!(" {holder}:{step}");
            }
            text += "\n";
        }
        text += if self.needs_rows() {
            "layout rows\n"
        } else {
            "layout columns\n"
        };
        words(&Sha256::digest(text))
    }

    /// The plan as text, which [`Plan::from_text`] reads.
    /// A forced layout follows the group count. Automatic selection omits this line.
    /// If present, the source is the last line, after the run identifier.
    pub fn to_text(&self) -> String {
        let list = |l: &[usize]| l.iter().map(|n| format!(" {n}")).collect::<String>();
        let mut out = format!("fact{}\n", list(&self.query.fact_rows));
        for join in &self.query.joins {
            let weight = match join.weight {
                Weight::Once => "once".to_string(),
                Weight::Pairs { max_amount } => format!("pairs:{max_amount}"),
            };
            out += &format!("register {weight}{}\n", list(&join.register_rows));
        }
        out += &format!("groups {}\n", self.query.groups);
        out += match self.query.layout {
            Layout::Cheapest => "",
            Layout::Columns => "layout columns\n",
            Layout::Rows => "layout rows\n",
        };
        out += &format!("max-value {}\n", self.query.max_value);
        out += &match self.query.output {
            Output::Total => "output total\n".to_string(),
            Output::Above(limit) => format!("output above:{limit}\n"),
        };
        let hex = |bytes: &[u8; 32]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        out += &format!("run {}\n", hex(&self.run));
        if let Some(source) = self.source() {
            out += &format!("source {}\n", hex(source));
        }
        out
    }

    /// Reads a plan. Each line has a name and values, separated by spaces.
    ///
    /// ```text
    /// fact 1000 1000 1000        most fact rows of each holder
    /// register once 500 500 0    a register table: `once` or `pairs:LARGEST_AMOUNT`, row limits
    /// groups 1
    /// layout columns             optional, `columns` or `rows`, otherwise choose by cost
    /// max-value 1000000
    /// output above:100000        or `output total`
    /// run 00ff…                  the run identifier, 64 hexadecimal digits
    /// source ffee…               optional source hash, 64 hexadecimal digits
    /// ```
    ///
    /// The `source` and `layout` lines may each occur anywhere, at most once.
    /// Empty lines and lines that start with `#` are skipped. `groups` is 1 if it is left out.
    ///
    /// The text has no version. A text from an older build is read and gets the sizes of this
    /// build. If two builds pick other sizes or use another version of the digest, their
    /// programs have different digests and do not start.
    pub fn from_text(text: &str) -> Result<Plan, MpcError> {
        let mut layout = None;
        let (mut fact, mut joins, mut groups) = (None, vec![], None);
        let (mut max_value, mut output, mut run, mut source) = (None, None, None, None);
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = || MpcError::Protocol(format!("the plan has a line it cannot use: {line}"));
            let number = |s: &str| s.parse::<u64>().map_err(|_| bad());
            let mut parts = line.split_whitespace();
            let name = parts.next().expect("the line is not empty");
            let values: Vec<&str> = parts.collect();
            let sizes = |values: &[&str]| {
                values
                    .iter()
                    .map(|v| v.parse().map_err(|_| bad()))
                    .collect::<Result<Vec<usize>, _>>()
            };
            let repeated = match (name, &values[..]) {
                ("fact", limits) => fact.replace(sizes(limits)?).is_some(),
                ("register", [weight, limits @ ..]) => {
                    let weight = match (*weight, weight.strip_prefix("pairs:")) {
                        ("once", _) => Weight::Once,
                        (_, Some(most)) => Weight::Pairs {
                            max_amount: number(most)?,
                        },
                        _ => return Err(bad()),
                    };
                    joins.push(Join {
                        register_rows: sizes(limits)?,
                        weight,
                    });
                    false
                }
                ("groups", [n]) => groups.replace(n.parse().map_err(|_| bad())?).is_some(),
                ("layout", ["columns"]) => layout.replace(Layout::Columns).is_some(),
                ("layout", ["rows"]) => layout.replace(Layout::Rows).is_some(),
                ("max-value", [n]) => max_value.replace(number(n)?).is_some(),
                ("output", ["total"]) => output.replace(Output::Total).is_some(),
                ("output", [above]) => {
                    let limit = above.strip_prefix("above:").ok_or_else(bad)?;
                    output.replace(Output::Above(number(limit)?)).is_some()
                }
                ("run" | "source", [hex])
                    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    let mut bytes = [0; 32];
                    for (i, byte) in bytes.iter_mut().enumerate() {
                        *byte =
                            u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
                    }
                    let slot = if name == "run" { &mut run } else { &mut source };
                    slot.replace(bytes).is_some()
                }
                _ => return Err(bad()),
            };
            if repeated {
                return refuse(format!("the plan has two lines `{name}`"));
            }
        }
        let missing = |what: &str| MpcError::Protocol(format!("the plan has no line `{what}`"));
        let mut plan = Plan::new(
            Query {
                fact_rows: fact.ok_or_else(|| missing("fact"))?,
                joins,
                groups: groups.unwrap_or(1),
                layout: layout.unwrap_or_default(),
                max_value: max_value.ok_or_else(|| missing("max-value"))?,
                output: output.ok_or_else(|| missing("output"))?,
            },
            run.ok_or_else(|| missing("run"))?,
        )?;
        plan.source = source;
        Ok(plan)
    }
}

/// Formats a [`Plan::digest`] or [`super::Outcome::plan`] as lowercase hex in SHA-256 byte order.
pub fn digest_hex(digest: &[u64; 4]) -> String {
    digest
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The first four words of a digest.
pub(crate) fn words(digest: &[u8]) -> [u64; 4] {
    std::array::from_fn(|i| u64::from_le_bytes(digest[8 * i..8 * i + 8].try_into().expect("8")))
}

/// The largest total that the limits allow, or `None` if it does not fit in 128 bits.
fn largest_total(query: &Query) -> Option<u128> {
    let sum = |limits: &[usize]| limits.iter().map(|&l| l as u128).sum::<u128>();
    // No factor counts as 0: the sums inside one table must also stay below `p`.
    let mut most = sum(&query.fact_rows).checked_mul(query.max_value.max(1).into())?;
    for join in &query.joins {
        if let Weight::Pairs { max_amount } = join.weight {
            let weight = sum(&join.register_rows).checked_mul(max_amount.into())?;
            most = most.checked_mul(weight.max(1))?;
        }
    }
    Some(most)
}

/// How many words, sent by all parties and holders together, are worth one round less.
///
/// The value lies between that of a fast local network and that of a slow long-distance one.
pub(super) const ROUND: usize = 1 << 17;

/// Whole words for the shares of the bits of an amount, from l+1 bits down to two.
pub(crate) fn share_words(bits: usize) -> usize {
    (bits * (bits + 3) / 2).div_ceil(64)
}

/// The product tree splits a list as evenly as possible into groups of at most four.
pub(crate) fn factors(count: usize) -> impl Iterator<Item = usize> {
    let groups = count.div_ceil(4);
    (0..groups).map(move |i| (i + 1) * count / groups - i * count / groups)
}

/// There is space both for a difference per bin and for all group markers.
/// With no groups, the single nominal group fits within the bins.
fn spread_len(rows: usize, groups: usize, bins: usize) -> usize {
    rows + bins.max(groups)
}

/// Each stage belongs to the part shared by the two parties that know it.
/// The party missing part j is j+1.
pub(crate) fn stage_parts([a, b, c]: [usize; 3]) -> [usize; 3] {
    [c, a, b].map(|missing| (missing + 2) % 3)
}

/// Words sent by all holders and parties that vary with the bins or the choice of
/// when to sum. The second result says whether to sum during the tests.
pub(super) fn cost(
    sizes: &Sizes,
    join: &Join,
    tests: &Tests,
    columns: usize,
    spread: usize,
) -> (u128, bool) {
    let facts = tests.all.len();
    let n = sizes.bins * facts;
    // Rotation by the join number leaves the sum of the packed lengths unchanged.
    let packed = |batch: Batch, per: usize| {
        batch
            .ranges(sizes.bins, columns == 0, 0)
            .iter()
            .map(|r| 2 * r.len().div_ceil(per))
            .sum::<usize>()
    };
    let zero = |batch: Batch| 10 * batch.len() * sizes.bins + packed(batch, 10) + packed(batch, 64);
    // Price even layouts that will later exceed MAX_TESTS. With many
    // groups their column counts can overflow a machine word.
    let mut words = n * 4;
    if columns == 0 {
        // Two copies of the packed spread map and two full reorderings.
        // The last map, values, products and markers have fixed lengths.
        words += facts * (2 * spread.div_ceil(2) + 6 * spread);
    }
    let mut with = 0u128;
    for &(holder, step) in &sizes.steps {
        let len = super::store::length(sizes.buckets(), step);
        words += 2 * len;
        if let Some(bits) = join.bits(holder) {
            let batch = tests.batch(holder);
            let rows = batch.len() * sizes.bins;
            let per = 64 / bits;
            words += 2 * len.div_ceil(per) + zero(batch);
            words += rows * (share_words(bits) + 4) + packed(batch, per) + packed(batch, 64);
            with += rows as u128 * 3 * columns as u128;
        }
    }
    if join.weight == Weight::Once {
        for class in &tests.classes {
            let rows = class.facts.len() * sizes.bins;
            let mut count = class.factors;
            while count > 1 {
                for k in factors(count) {
                    if k > 1 {
                        words += rows * ((1 << k) - 1 + 2 * k);
                    }
                }
                count = count.div_ceil(4);
            }
        }
        words += zero(tests.all);
        with = n as u128 * columns as u128;
    } else {
        // Count the local columns even for a holder with no store.
        let local = tests.own.iter().flatten().count();
        words += 2 * local * if columns == 0 { sizes.bins } else { columns };
    }
    if columns == 0 {
        return (words as u128, false);
    }
    let words = words as u128 + 2 * n as u128 * columns as u128;
    let without = (3 * n + ROUND) as u128;
    let together = with <= without;
    (words + if together { with } else { without }, together)
}

/// Costs independent of bin count when comparing layouts for one
/// grouped join. Include both maps, the product and marker selection.
pub(super) fn row_extra(query: &Query, facts: usize, rows: usize) -> usize {
    let (g, h) = (query.groups, query.sums());
    let w = rows + g;
    let input = 2 * h * w + 2 * w.div_ceil(2) + 2 * g.div_ceil(2);
    let products = w * (2 * (1 + h) + h);
    facts * (input + products + 3 * h * w) + 4 * ROUND
}

fn join_sizes(
    join: &Join,
    fact_rows: usize,
    tests: &Tests,
    columns: usize,
    groups: usize,
    bucket: usize,
    mut buckets: usize,
) -> (Sizes, u128) {
    let mut best = None;
    let mut least = u128::MAX;
    loop {
        let steps: Option<Vec<_>> = join
            .register_rows
            .iter()
            .enumerate()
            .filter(|&(h, &keys)| keys != 0 && tests.batch(h).len() > 0)
            .map(|(h, &keys)| Some((h, step_for(keys, buckets, bucket, tests.batch(h).len())?)))
            .collect();
        if let Some(steps) = steps {
            let bins = bucket * buckets;
            let sizes = Sizes {
                bins,
                bucket,
                steps,
            };
            let spread = spread_len(fact_rows, groups, bins);
            let words = cost(&sizes, join, tests, columns, spread).0;
            if words >= least {
                return (best.expect("the previous size fit"), least);
            }
            best = Some(sizes);
            least = words;
        } else if let Some(best) = best {
            return (best, least);
        }
        buckets += buckets.div_ceil(4);
    }
}

/// Starting number of buckets for up to `keys` distinct fact keys.
fn buckets_for(keys: usize, bucket: usize) -> usize {
    let bound = |m| placement_bound(keys, m * bucket, bucket);
    if keys < 4096 {
        return first(keys.div_ceil(bucket).max(2), bound);
    }
    let bins = keys + keys.div_ceil(if bucket == 8 { 40 } else { 8 });
    grow_until_fit(bins.div_ceil(bucket), bound)
}

fn grow_until_fit(mut m: usize, bound: impl Fn(usize) -> f64) -> usize {
    while bound(m) > MAX_LOG_FAILURE {
        m += m.div_ceil(800);
    }
    m
}

fn step_for(keys: usize, buckets: usize, bucket: usize, facts: usize) -> Option<usize> {
    let fits = |q| store_bound(keys, buckets, bucket, q, facts) <= MAX_LOG_FAILURE;
    let (mut low, mut high) = (0, MAX_STEP);
    if !fits(high) {
        return None;
    }
    while high - low > 1 {
        let mid = (low + high) / 2;
        if fits(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(high)
}

/// The first number from `start` on for which a falling bound is low enough.
fn first(start: usize, bound: impl Fn(usize) -> f64) -> usize {
    let enough = |n: usize| bound(n) <= MAX_LOG_FAILURE;
    let (mut low, mut high) = (start - 1, start);
    while !enough(high) {
        (low, high) = (high, 2 * high);
    }
    while high - low > 1 {
        let middle = (low + high) / 2;
        if enough(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// Log base two of an upper bound on placement failure. Each key
/// independently chooses two different buckets uniformly. Each bucket
/// holds `bucket` keys and `bins` is the total number of bins.
///
/// By Hall's theorem placement fails exactly when some set of j buckets
/// contains both choices of at least k = j·bucket + 1 keys. For M buckets
/// a key does this with probability p = j(j−1)/(M(M−1)). Bound the tail
/// by C(keys,k) p^k, by one, and above the mean by the relative entropy
/// bound exp(−keys·KL(k/keys ‖ p)). Sum over all C(M,j) sets of each size.
pub fn placement_bound(keys: usize, bins: usize, bucket: usize) -> f64 {
    if bucket == 0 || !bins.is_multiple_of(bucket) || bins / bucket < 2 || keys > bins {
        return f64::INFINITY;
    }
    if keys <= 2 * bucket {
        return f64::NEG_INFINITY;
    }
    let (n, m) = (keys as f64, (bins / bucket) as f64);
    let term = |j: usize| {
        let k = (bucket * j + 1) as f64;
        let j = j as f64;
        let p = j * (j - 1.0) / (m * (m - 1.0));
        let mut tail = (ln_choose(n, k) + k * p.ln()).min(0.0);
        if k > n * p {
            let mut entropy = k * (k / (n * p)).ln();
            if k < n {
                entropy += (n - k) * ((n - k) / (n * (1.0 - p))).ln();
            }
            tail = tail.min(-entropy);
        }
        ln_choose(m, j) + tail
    };
    ln_sum(2..(keys - 1) / bucket + 1, term) / std::f64::consts::LN_2
}

/// The logarithm of the sum of `exp(term(j))`. The chunks are fixed, so the rounding does not
/// depend on the number of threads.
fn ln_sum(range: Range<usize>, term: impl Fn(usize) -> f64 + Sync) -> f64 {
    const CHUNK: usize = 1 << 14;
    let sums: Vec<f64> = (0..range.len().div_ceil(CHUNK))
        .into_par_iter()
        .map(|c| {
            let start = range.start + c * CHUNK;
            (start..range.end.min(start + CHUNK))
                .map(&term)
                .fold(f64::NEG_INFINITY, ln_add)
        })
        .collect();
    sums.into_iter().fold(f64::NEG_INFINITY, ln_add)
}

/// Log base two of a bound on dependent register rows or a placed row of a
/// nonmember in their span. Assume uniform distinct candidates and independent
/// random rows. Placement uses only the candidates. Count only the fact
/// holders tested against this store. A row set to zero for a local match
/// needs no nonmember bound.
///
/// Cut a nonempty zero sum at every gap in its windows. The sides share no
/// columns, so each connected part sums to zero. For a dependence involving
/// one extra fact row, keep the part containing it. Thus it suffices to count
/// connected sets. For extreme buckets i and j, put n = j−i+1 and c = step/16.
/// Every column from start(i) through start(j)+127 is covered, more than
/// v = 128+c(n−1)−4 columns after rounding. Each has an independent uniform
/// bit. Given N register equations in the interval, at most 2^N subsets
/// each have probability at most 2^−v. This also holds with a fixed extra row.
///
/// For 0 < θ ≤ ln 2, min(1,2^(N−v)) ≤ exp(θ(N−v)). Sampling two different
/// buckets per key gives E exp(θN) ≤ exp(λn(exp(θ)−1)), λ = 2 keys / M.
/// Write g = cθ−λ(exp(θ)−1) > 0. Sum over at most M = buckets starts and
/// n ≥ 1 to get M exp(−θ(124−c))/(exp(g)−1). Each of F tested fact holders
/// has at most l = bucket rows per bucket. The extra row has F l n possible
/// places, giving F l M exp(−θ(124−c)) exp(g)/(exp(g)−1)^2. Minimise the sum.
pub fn store_bound(
    keys: usize,
    buckets: usize,
    bucket: usize,
    step: usize,
    fact_holders: usize,
) -> f64 {
    window_bound(keys, buckets, bucket, step, fact_holders, 128)
}

fn window_bound(
    keys: usize,
    buckets: usize,
    bucket: usize,
    step: usize,
    facts: usize,
    window: usize,
) -> f64 {
    use std::f64::consts::LN_2;
    let lambda = 2.0 * keys as f64 / buckets as f64;
    let c = step as f64 / 16.0;
    if buckets < CHOICES || bucket == 0 || c <= lambda {
        return f64::INFINITY;
    }
    let width = window as f64 - 4.0;
    let f = facts as f64 * bucket as f64;
    // With d = 1-exp(-g), the logarithm is
    // ln M - θ width + λ(exp(θ)-1) - ln d + ln(1 + F l/d).
    // It is convex (a log sum of exponentials of convex functions).
    let mut low = 0.0;
    let mut high = LN_2;
    let mut best = f64::INFINITY;
    let mut theta = high;
    for _ in 0..48 {
        let rise = lambda * theta.exp_m1();
        let g = c * theta - rise;
        let d = -(-g).exp_m1();
        if g <= 0.0 {
            high = theta;
        } else {
            let log = (buckets as f64).ln() - width * theta + rise - d.ln() + (f / d).ln_1p();
            best = best.min(log);
            let slope = lambda + rise;
            let derivative = slope - width - (c - slope) * (1.0 + f / (f + d)) / g.exp_m1();
            if derivative > 0.0 {
                high = theta;
            } else if theta == LN_2 {
                break;
            } else {
                low = theta;
            }
        }
        theta = (low + high) * 0.5;
    }
    best / LN_2
}

fn ln_add(x: f64, y: f64) -> f64 {
    let (low, high) = if x < y { (x, y) } else { (y, x) };
    if low == f64::NEG_INFINITY {
        high
    } else {
        high + (low - high).exp().ln_1p()
    }
}

fn ln_choose(n: f64, k: f64) -> f64 {
    ln_factorial(n) - ln_factorial(k) - ln_factorial(n - k)
}

/// The natural logarithm of `n!`, by Stirling's series.
fn ln_factorial(n: f64) -> f64 {
    let (mut x, mut below) = (n + 1.0, 1.0);
    while x < 12.0 {
        below *= x;
        x += 1.0;
    }
    let series = 1.0 / (12.0 * x) - 1.0 / (360.0 * x.powi(3)) + 1.0 / (1260.0 * x.powi(5));
    (x - 0.5) * x.ln() - x + 0.5 * (2.0 * std::f64::consts::PI).ln() + series - f64::ln(below)
}

#[cfg(test)]
mod tests {
    use super::super::math::Stream;
    use super::*;

    fn query() -> Query {
        Query {
            fact_rows: vec![100, 0, 80],
            joins: vec![
                Join {
                    register_rows: vec![10, 20, 0],
                    weight: Weight::Once,
                },
                Join {
                    register_rows: vec![0, 0, 7],
                    weight: Weight::Pairs { max_amount: 3 },
                },
            ],
            groups: 5,
            layout: Layout::Cheapest,
            max_value: 1000,
            output: Output::Above(99),
        }
    }

    #[test]
    fn tested_pairs_use_plan_numbers_in_fact_order() {
        let plan = Plan::new(query(), [0; 32]).unwrap();
        assert_eq!(plan.tested(0), [(0, 1), (2, 0), (2, 1)]);
        assert_eq!(plan.tested(1), [(0, 2), (2, 2)]);
        for (join, shares) in [[true, true, false], [false, false, true]]
            .iter()
            .enumerate()
        {
            for (holder, &expected) in shares.iter().enumerate() {
                assert_eq!(plan.shares_register(join, holder), expected);
            }
        }
        assert!(plan.tested(2).is_empty());
        assert!(!plan.shares_register(2, 0));
        assert!(!plan.shares_register(0, 3));
    }

    #[test]
    fn untested_register_limits_stay_in_the_digest() {
        let mut q = query();
        q.fact_rows[2] = 0;
        let first = Plan::new(q.clone(), [0; 32]).unwrap();
        q.joins[0].register_rows[0] += 1;
        let second = Plan::new(q, [0; 32]).unwrap();
        assert!(!first.shares_register(0, 0));
        assert_eq!(first.tested(0), [(0, 1)]);
        assert_eq!(first.sizes(), second.sizes());
        assert!(first.to_text().contains("register once 10 20 0\n"));
        assert!(second.to_text().contains("register once 11 20 0\n"));
        assert_ne!(first.digest(), second.digest());
    }

    #[test]
    fn spread_has_room_for_more_groups_than_bins() {
        let mut q = query();
        q.joins.truncate(1);
        q.fact_rows = vec![3, 0, 0];
        q.groups = 33;
        q.layout = Layout::Rows;
        let plan = Plan::new(q, [1; 32]).unwrap();
        assert!(plan.needs_rows());
        assert!(plan.query.groups > plan.sizes()[0].bins);
        assert_eq!(plan.spread(0), 3 + plan.query.groups);
        assert_eq!(plan.spread(0), plan.wide_rows());
    }

    #[test]
    fn a_plan_survives_text() {
        let plan = Plan::new(query(), [0xa5; 32]).unwrap();
        let again = Plan::from_text(&format!("# a comment\n\n{}", plan.to_text())).unwrap();
        assert_eq!(plan, again);
        assert_eq!(plan.digest(), again.digest());
        let mut other = query();
        other.groups = 6;
        assert_ne!(
            Plan::new(other, [0xa5; 32]).unwrap().digest(),
            plan.digest()
        );
        assert_ne!(Plan::new(query(), [5; 32]).unwrap().digest(), plan.digest());
        let mut total = query();
        total.output = Output::Total;
        let plan = Plan::new(total, [0; 32]).unwrap();
        assert_eq!(plan, Plan::from_text(&plan.to_text()).unwrap());
    }

    #[test]
    fn the_source_is_optional_and_part_of_the_digest() {
        let plain = Plan::new(query(), [1; 32]).unwrap();
        assert_eq!(plain.source(), None);
        let line = format!("source {}\n", "ab".repeat(32));
        let named = plain.clone().with_source([0xab; 32]);
        assert_eq!(named.source(), Some(&[0xab; 32]));
        assert_eq!(named.to_text(), plain.to_text() + &line);
        assert_ne!(plain.digest(), named.digest());
        assert_ne!(
            plain.clone().with_source([0xac; 32]).digest(),
            named.digest()
        );
        assert_eq!(Plan::from_text(&named.to_text()).unwrap(), named);
        let first = format!("source {}\n{}", "AB".repeat(32), plain.to_text());
        assert_eq!(Plan::from_text(&first).unwrap(), named);
        assert!(Plan::from_text(&(named.to_text() + &line)).is_err());
        for invalid in [
            "ab".repeat(33),
            "ab".repeat(31),
            "+f".repeat(32),
            "ø".repeat(32),
        ] {
            assert!(Plan::from_text(&format!("source {invalid}\n{}", plain.to_text())).is_err());
        }
    }

    #[test]
    fn a_zero_source_is_distinct_from_no_source() {
        let plain = Plan::new(query(), [0; 32]).unwrap();
        let zero = plain.clone().with_source([0; 32]);
        assert!(plain.check_source(None).is_ok());
        assert!(zero.check_source(Some(&[0; 32])).is_ok());
        assert!(plain.check_source(zero.source()).is_err());
        assert!(zero.check_source(plain.source()).is_err());
    }

    #[test]
    fn a_text_that_is_no_plan_is_refused() {
        let good = Plan::new(query(), [1; 32]).unwrap().to_text();
        for (from, to) in [
            ("groups 5", "groups"),
            ("groups 5", "groups 0"),
            ("groups 5", "groups 5\ngroups 5"),
            ("groups 5", "group 5"),
            ("once", "twice"),
            ("above:99", "above:-1"),
            ("above:99", "below:99"),
            ("max-value 1000", ""),
            ("run 01", "run "),
            ("fact 100 0 80", "fact 100 0"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good);
            assert!(Plan::from_text(&bad).is_err(), "{to}");
        }
    }

    #[test]
    fn limits_that_do_not_fit_are_refused() {
        let refused = |change: fn(&mut Query)| {
            let mut q = query();
            change(&mut q);
            Plan::new(q, [0; 32]).is_err()
        };
        assert!(!refused(|_| {}));
        // 180 rows and a weight of at most 21 give totals up to 3780 times the value.
        assert!(!refused(|q| q.max_value = (P - 1) / 3780));
        assert!(refused(|q| q.max_value = (P - 1) / 3780 + 1));
        assert!(refused(|q| q.max_value = u64::MAX));
        assert!(refused(|q| q.output = Output::Above(P)));
        assert!(refused(|q| q.groups = 0));
        assert!(refused(|q| q.joins.clear()));
        assert!(refused(|q| q.joins[1].register_rows[2] = 0));
        assert!(refused(|q| q.fact_rows = vec![0; 3]));
        assert!(refused(|q| q.fact_rows[0] = MAX_ROWS + 1));
        assert!(!refused(|q| q.groups = MAX_GROUPS));
        assert!(refused(|q| q.groups = MAX_GROUPS + 1));
        assert!(!refused(|q| q.joins = vec![q.joins[0].clone(); MAX_JOINS]));
        assert!(refused(
            |q| q.joins = vec![q.joins[0].clone(); MAX_JOINS + 1]
        ));
        let holders = |q: &mut Query, holders: usize| {
            q.fact_rows = vec![1; holders];
            q.joins.truncate(1);
            q.joins[0].register_rows = vec![1; holders];
        };
        let mut q = query();
        holders(&mut q, MAX_HOLDERS);
        assert!(Plan::new(q.clone(), [0; 32]).is_ok());
        holders(&mut q, MAX_HOLDERS + 1);
        assert!(Plan::new(q, [0; 32]).is_err());
        // A second join with weight 0 must not hide that the first product is too large.
        assert!(refused(|q| {
            q.max_value = P / 2;
            q.joins[1].weight = Weight::Pairs { max_amount: 0 };
        }));
    }

    #[test]
    fn match_limit_counts_all_joins_and_only_participating_holders() {
        // Each of two fact holders skips its own register. Four tests
        // each in two joins with 2^27 bins exactly reach the limit.
        let rows = (1 << 27) * 40 / 41;
        let mut q = query();
        q.fact_rows = vec![rows; 6];
        q.fact_rows[2..].fill(0);
        for join in &mut q.joins {
            join.register_rows = vec![1, 1, 1, 1, 1, 0];
        }
        let plan = Plan::new(q.clone(), [0; 32]).unwrap();
        assert!(plan.sizes().iter().all(|s| s.bins == 1 << 27));
        assert_eq!(MAX_TESTS, 1 << 31);
        q.fact_rows[0] += 1;
        let error = Plan::new(q, [0; 32]).unwrap_err().to_string();
        assert!(error.contains("MAX_TESTS") && error.contains(&MAX_TESTS.to_string()));
    }

    #[test]
    fn each_store_uses_its_own_number_of_tested_holders() {
        let mut q = query();
        q.joins.truncate(1);
        q.fact_rows = vec![1, 1, 0];
        q.joins[0].register_rows = vec![6, 0, 6];
        let plan = Plan::new(q, [1; 32]).unwrap();
        let size = &plan.sizes[0];
        let local = step_for(6, size.buckets(), size.bucket, 1).unwrap();
        let other = step_for(6, size.buckets(), size.bucket, 2).unwrap();
        assert!(local < other);
        assert_eq!(size.steps, [(0, local), (2, other)]);
    }

    #[test]
    fn layout_requests_and_the_resolved_layout_are_bound_to_the_plan() {
        assert_eq!(Layout::default(), Layout::Cheapest);
        let mut q = query();
        q.layout = Layout::Columns;
        assert!(Plan::new(q.clone(), [0; 32]).is_err());
        q.joins.truncate(1);
        for (layout, line) in [(Layout::Rows, "rows"), (Layout::Columns, "columns")] {
            q.layout = layout;
            let plan = Plan::new(q.clone(), [0; 32]).unwrap();
            assert_eq!(plan.needs_rows(), layout == Layout::Rows);
            let text = plan.to_text();
            assert!(text.contains(&format!("groups 5\nlayout {line}\nmax-value")));
            assert_eq!(Plan::from_text(&text).unwrap(), plan);
            assert!(Plan::from_text(&(text + "layout rows\n")).is_err());
        }
        q.layout = Layout::Cheapest;
        let mut plan = Plan::new(q.clone(), [0; 32]).unwrap();
        assert!(!plan.to_text().contains("layout"));
        assert!(Plan::from_text(&(plan.to_text() + "layout cheapest\n")).is_err());
        let digest = plan.digest();
        let bucket = plan.sizes[0].bucket;
        plan.sizes[0].bucket = 12 - bucket;
        assert_ne!(plan.digest(), digest);
        plan.sizes[0].bucket = bucket;
        plan.columns = if plan.needs_rows() { 1 } else { 0 };
        assert_ne!(plan.digest(), digest);
        q.groups = 1;
        q.layout = Layout::Rows;
        assert!(Plan::new(q, [0; 32]).is_err());
    }

    #[test]
    fn placement_matches_the_direct_sum() {
        let choose =
            |n: usize, k: usize| (1..=k).fold(1.0, |x, i| x * (n + 1 - i) as f64 / i as f64);
        for l in [1, 4, 8] {
            for m in 0..=10 {
                for n in 0..=l * m + 1 {
                    let got = placement_bound(n, m * l, l);
                    if m < 2 || n > l * m {
                        assert_eq!(got, f64::INFINITY);
                    } else if n <= 2 * l {
                        assert_eq!(got, f64::NEG_INFINITY);
                    } else {
                        let mut total = 0.0;
                        for j in 2..m {
                            let k = j * l + 1;
                            if k > n {
                                break;
                            }
                            let p = (j * (j - 1)) as f64 / (m * (m - 1)) as f64;
                            let a = k as f64 / n as f64;
                            let mut t = (choose(n, k) * p.powi(k as i32)).min(1.0);
                            if a > p {
                                let kl = a * (a / p).ln()
                                    + if a == 1.0 {
                                        0.0
                                    } else {
                                        (1.0 - a) * ((1.0 - a) / (1.0 - p)).ln()
                                    };
                                t = t.min((-kl * n as f64).exp());
                            }
                            total += choose(m, j) * t;
                        }
                        assert!((got - total.log2()).abs() < 1e-8, "{n} {m} {l}");
                    }
                }
            }
        }
        assert_eq!(placement_bound(0, 0, 0), f64::INFINITY);
        assert_eq!(placement_bound(4, 9, 4), f64::INFINITY);
    }

    #[test]
    fn store_optimum_matches_a_grid() {
        use std::f64::consts::LN_2;
        for (keys, m, l, q, f) in [
            (12, 5, 8, 99, 1),
            (600, 30, 4, 853, 7),
            (9, 20, 8, 71, 0),
            (2, 2, 4, 1024, 2),
        ] {
            let lambda = 2.0 * keys as f64 / m as f64;
            let c = q as f64 / 16.0;
            let mut best = f64::INFINITY;
            for i in 1..=100_000 {
                let theta = i as f64 * LN_2 / 100_000.0;
                let g = c * theta - lambda * (theta.exp() - 1.0);
                if g > 0.0 {
                    let x = g.exp();
                    let base = m as f64 * (-theta * (124.0 - c)).exp();
                    let bound = base / (x - 1.0) + base * (f * l) as f64 * x / (x - 1.0).powi(2);
                    best = best.min(bound.log2());
                }
            }
            let got = store_bound(keys, m, l, q, f);
            assert!(got <= best + 1e-10 && best - got < 1e-6, "{best} {got}");
        }
        assert_eq!(store_bound(2, 1, 4, 1024, 1), f64::INFINITY);
        assert_eq!(store_bound(2, 2, 4, 32, 1), f64::INFINITY);
        assert_eq!(store_bound(2, 2, 0, 1024, 1), f64::INFINITY);
    }

    #[test]
    fn a_long_sum_has_every_term_once() {
        for (start, end) in [(2, 2), (2, 3), (2, 16_386), (2, 16_387), (5, 50_000)] {
            // The terms 1 + j add up to a different number if any is missing or used twice.
            let sum = ln_sum(start..end, |j| (1.0 + j as f64).ln()).exp();
            let expected: usize = (start..end).map(|j| 1 + j).sum();
            assert!((sum - expected as f64).abs() < 0.1, "{start} {end} {sum}");
        }
    }

    #[test]
    fn large_start_is_checked_and_grows_if_needed() {
        // The usual starting sizes already pass. Simulate a missed target.
        // A bound of exactly 45 leaves no room for rounding.
        let bound = |m| if m < 805 { -45.0 } else { -45.1 };
        assert_eq!(grow_until_fit(801, bound), 805);
        assert_eq!(grow_until_fit(802, bound), 806);
        assert_eq!(grow_until_fit(1, |m| if m == 1 { 0.0 } else { -46.0 }), 2);
    }

    #[test]
    fn columns_win_a_tie() {
        let mut q = query();
        q.fact_rows = vec![64; 12];
        q.joins.truncate(1);
        q.joins[0].register_rows = vec![0; 12];
        q.joins[0].register_rows[0] = 1;
        q.output = Output::Total;
        q.groups = 88;
        let p = Plan::new(q.clone(), [0; 32]).unwrap();
        let price = |columns| cost(&p.sizes[0], &q.joins[0], &p.tests[0], columns, p.spread(0)).0;
        assert_eq!(price(176), price(0) + row_extra(&q, 12, 64) as u128);
        assert!(!p.needs_rows());
        q.groups += 1;
        assert!(Plan::new(q, [0; 32]).unwrap().needs_rows());
    }

    #[test]
    fn eight_bins_win_a_tie() {
        let mut q = query();
        q.fact_rows = vec![256];
        q.groups = 1;
        q.joins = vec![Join {
            register_rows: vec![1019],
            weight: Weight::Once,
        }];
        let p = Plan::new(q, [0; 32]).unwrap();
        let [eight, four] = [8, 4].map(|bucket| {
            join_sizes(
                &p.query.joins[0],
                256,
                &p.tests[0],
                1,
                1,
                bucket,
                buckets_for(256, bucket),
            )
        });
        assert_eq!(eight.1, four.1);
        assert_eq!((eight.0.bins, four.0.bins), (376, 404));
        assert_eq!(p.sizes[0], eight.0);
    }

    #[test]
    fn price_large_columns_before_applying_the_test_limit() {
        let j = Join {
            register_rows: vec![1; MAX_HOLDERS],
            weight: Weight::Pairs { max_amount: 1 },
        };
        let tests = Tests::new(&j, &(0..MAX_HOLDERS).collect::<Vec<_>>());
        let sizes = Sizes {
            bins: MAX_ROWS,
            bucket: 8,
            steps: (0..MAX_HOLDERS).map(|h| (h, 1)).collect(),
        };
        let (words, together) = cost(&sizes, &j, &tests, 2 * MAX_GROUPS, 0);
        assert!(words > u64::MAX as u128);
        assert!(!together);
    }

    #[test]
    fn parameters_meet_the_bound() {
        for l in [8, 4] {
            for keys in [
                1,
                2,
                3,
                4,
                5,
                16,
                100,
                256,
                1024,
                4095,
                4096,
                5000,
                30_000,
                1 << 20,
            ] {
                let m = buckets_for(keys, l);
                assert!(m >= 2 && m * l >= keys);
                let bound = placement_bound(keys, m * l, l);
                assert!(
                    bound <= -45.0,
                    "{keys} keys in {m} buckets of {l}: 2^{bound}"
                );
                // The design record proves that the bound falls from here on, up to this load.
                if keys > 2 * l {
                    let load = keys as f64 / (m * l) as f64;
                    assert!(
                        load <= if l == 8 { 0.99 } else { 0.97 },
                        "{keys} {l} {load}"
                    );
                    for more in [m + 1, m + m.div_ceil(4), 3 * m] {
                        assert!(placement_bound(keys, more * l, l) <= bound);
                    }
                }
                if keys < 4096 {
                    assert!(placement_bound(keys, (m - 1) * l, l) > -45.0);
                } else {
                    let expected = if l == 8 {
                        (41 * keys).div_ceil(320)
                    } else {
                        (9 * keys).div_ceil(32)
                    };
                    assert_eq!(m, expected);
                }
                for register in [1, 10, 1000, 100_000] {
                    for facts in [1, 31] {
                        let bound = |q| store_bound(register, m, l, q, facts);
                        if let Some(step) = step_for(register, m, l, facts) {
                            assert!(bound(step) <= -45.0);
                            assert!(step == 1 || bound(step - 1) > -45.0);
                        } else {
                            assert!(bound(1024) > -45.0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_large_register_gets_more_bins() {
        let sizes = |fact: usize, register: usize| {
            let mut q = query();
            q.fact_rows = vec![0, fact, 0];
            q.joins.truncate(1);
            q.joins[0].register_rows = vec![register, 0, 1];
            q.groups = 1;
            Plan::new(q, [0; 32]).unwrap().sizes.remove(0)
        };
        let (same, large) = (sizes(5000, 5000), sizes(10, 1 << 20));
        assert_eq!(same.bucket, 8);
        assert_eq!(same.buckets(), buckets_for(5000, 8));
        assert_eq!(large.bucket, 4);
        assert!(large.buckets() > buckets_for(10, 4));
        assert_eq!(
            Some(large.steps[0].1),
            step_for(1 << 20, large.buckets(), 4, 1)
        );
        assert!(step_for(1 << 20, buckets_for(10, 4), 4, 1).is_none());
    }

    #[test]
    fn the_logarithm_of_a_factorial_is_right() {
        let mut exact = 0.0;
        for n in 1..200 {
            exact += f64::from(n).ln();
            assert!((ln_factorial(f64::from(n)) - exact).abs() < 1e-9 * exact.max(1.0));
        }
        assert!(ln_factorial(0.0).abs() < 1e-9);
    }

    #[test]
    fn the_bounds_are_above_what_happens() {
        // Few bins, so that failures are frequent enough to count.
        let mut stream = Stream::for_test(3);
        let random = |stream: &mut Stream| stream.bits(CHOICES).try_into().expect("as many words");
        let runs = 20_000;
        for (keys, m, l) in [(10, 6, 2), (16, 5, 4), (32, 9, 4)] {
            let mut unplaced = 0;
            for _ in 0..runs {
                let candidates: Vec<_> = stream
                    .bits(2 * keys)
                    .chunks_exact(2)
                    .map(|w| super::super::holder::candidates(&[w[0], w[1]], m))
                    .collect();
                unplaced +=
                    u32::from(super::super::holder::place_keys(&candidates, m * l, l).is_none());
            }
            assert!(
                (f64::from(unplaced) / f64::from(runs)).log2()
                    <= placement_bound(keys, m * l, l) + 0.2
            );
        }

        // Tiny windows make dependencies frequent. Put an independent
        // fact row in every bin and reduce it against the register alone.
        for (keys, buckets, step, window) in [(1, 8, 48, 12), (2, 12, 32, 14)] {
            let bound = window_bound(keys, buckets, 4, step, 1, window);
            assert!(bound < 0.0);
            let mut fails = 0;
            for _ in 0..runs {
                let mut basis = [0u128; 128];
                let mut dependent = |bucket, word: u64, insert| {
                    let mut row = u128::from(word & ((1 << window) - 1))
                        << super::super::store::start(bucket, step);
                    while row != 0 {
                        let i = row.trailing_zeros() as usize;
                        if basis[i] == 0 {
                            if insert {
                                basis[i] = row;
                            }
                            return false;
                        }
                        row ^= basis[i];
                    }
                    true
                };
                let mut words = stream.bits(2 * keys + 4 * buckets).into_iter();
                let failure = (0..keys).any(|_| {
                    super::super::holder::candidates(&random(&mut stream), buckets)
                        .into_iter()
                        .any(|u| dependent(u, words.next().unwrap(), true))
                }) || (0..4 * buckets)
                    .any(|bin| dependent(bin / 4, words.next().unwrap(), false));
                fails += u32::from(failure);
            }
            assert!(fails > 0);
            assert!((f64::from(fails) / f64::from(runs)).log2() <= bound);
        }
    }

    #[test]
    fn planning_for_the_largest_tables_is_fast() {
        let mut query = query();
        query.joins[0].register_rows = vec![MAX_ROWS, 0, 0];
        let start = std::time::Instant::now();
        Plan::new(query.clone(), [0; 32]).unwrap();
        query.fact_rows[0] = MAX_ROWS;
        Plan::new(query, [0; 32]).unwrap();
        // This computes two long sums. One for each size that the planner tries takes hours.
        assert!(start.elapsed() < std::time::Duration::from_secs(60));
    }
}
