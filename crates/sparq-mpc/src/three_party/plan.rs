//! The public plan of a run: the query, the sizes, and the run identifier.
//!
//! Every program computes the same plan from the same text. The sizes that the plan adds are the
//! number of bins, how many register keys a bin may get, and how the polynomials are evaluated.
//! [`placement_bound`] and [`load_bound`] give the probability that a holder's keys do not fit.

use sha2::{Digest, Sha256};

use super::math::P;
use crate::partial::MpcError;

/// Each of the two failure probabilities of a table is at most `2^-FAILURE_BITS`.
pub const FAILURE_BITS: u32 = 45;

/// How many bins a key can go to.
pub(crate) const CHOICES: usize = 4;

/// Groups up to this number get one column of values each. More groups use a hidden reordering.
pub const MAX_COLUMN_GROUPS: usize = 32;

const MAX_ROWS: usize = 1 << 28;
const MAX_HOLDERS: usize = 1 << 10;
const MAX_JOINS: usize = 8;
const MAX_GROUPS: usize = 1 << 24;
/// Most keys that a register holder may have to put in one bin.
const MAX_LOAD: usize = 1 << 11;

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

/// The query and its public limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Most fact rows of each holder. A 0 means that the holder has no part of this table.
    pub fact_rows: Vec<usize>,
    /// The register tables, in the order of the keys of a fact row.
    pub joins: Vec<Join>,
    /// How many groups there are. 1 means that the query has no groups.
    pub groups: usize,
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
    /// The holders with a part of the register, and the most keys in one bin for each.
    pub loads: Vec<(usize, usize)>,
    /// A polynomial is cut in this many rows of `columns` coefficients.
    pub rows: usize,
    /// See `rows`.
    pub columns: usize,
}

/// A query with everything the programs have to agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub(crate) query: Query,
    pub(crate) sizes: Vec<Sizes>,
    /// The holders with fact rows.
    pub(crate) fact_holders: Vec<usize>,
    /// The largest row limit of a fact holder. All of them send this many rows.
    pub(crate) rows: usize,
    pub(crate) run: [u8; 32],
}

fn refuse<T>(what: impl Into<String>) -> Result<T, MpcError> {
    Err(MpcError::Protocol(what.into()))
}

impl Plan {
    /// Plans `query` for the run with identifier `run`.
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
        let sizes = query
            .joins
            .iter()
            .map(|join| join_sizes(join, rows))
            .collect();
        Ok(Plan {
            query,
            sizes,
            fact_holders,
            rows,
            run,
        })
    }

    /// The query.
    pub fn query(&self) -> &Query {
        &self.query
    }

    /// The sizes of each join, which follow from the query.
    pub fn sizes(&self) -> &[Sizes] {
        &self.sizes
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
        self.query.joins.len() > 1 || self.query.groups > MAX_COLUMN_GROUPS
    }

    /// Whether the rows are put in groups by a hidden reordering.
    pub(crate) fn sorts_groups(&self) -> bool {
        self.needs_rows() && self.query.groups > 1
    }

    /// Whether the run also opens which groups have a row that counts.
    pub(crate) fn shows_groups(&self) -> bool {
        self.query.groups > 1 && self.query.output == Output::Total
    }

    /// The sums for each group: of the values, and maybe of a 1 for each row.
    pub(crate) fn sums(&self) -> usize {
        1 + usize::from(self.shows_groups())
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

    /// Identifies the plan and the run: a SHA-256 hash of a tag, [`Plan::to_text`], and one line for
    /// each join with its bins, rows and columns, and the holders and loads of its register table.
    /// Programs compare it before they start.
    pub fn digest(&self) -> [u64; 4] {
        let mut text = format!("sparq-mpc/three-party-plan/1\0{}", self.to_text());
        for sizes in &self.sizes {
            text += &format!("sizes {} {} {}", sizes.bins, sizes.rows, sizes.columns);
            for (holder, load) in &sizes.loads {
                text += &format!(" {holder}:{load}");
            }
            text += "\n";
        }
        words(&Sha256::digest(text))
    }

    /// The plan as text, which [`Plan::from_text`] reads.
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
        out += &format!(
            "groups {}\nmax-value {}\n",
            self.query.groups, self.query.max_value
        );
        out += &match self.query.output {
            Output::Total => "output total\n".to_string(),
            Output::Above(limit) => format!("output above:{limit}\n"),
        };
        let run: String = self.run.iter().map(|b| format!("{b:02x}")).collect();
        out + &format!("run {run}\n")
    }

    /// Reads a plan. Each line has a name and values, separated by spaces:
    ///
    /// ```text
    /// fact 1000 1000 1000        most fact rows of each holder
    /// register once 500 500 0    a register table: `once` or `pairs:LARGEST_AMOUNT`, row limits
    /// groups 1
    /// max-value 1000000
    /// output above:100000        or `output total`
    /// run 00ff…                  the run identifier, 64 hexadecimal digits
    /// ```
    ///
    /// Empty lines and lines that start with `#` are skipped. `groups` is 1 if it is left out.
    pub fn from_text(text: &str) -> Result<Plan, MpcError> {
        let (mut fact, mut joins, mut groups) = (None, vec![], None);
        let (mut max_value, mut output, mut run) = (None, None, None);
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
                ("max-value", [n]) => max_value.replace(number(n)?).is_some(),
                ("output", ["total"]) => output.replace(Output::Total).is_some(),
                ("output", [above]) => {
                    let limit = above.strip_prefix("above:").ok_or_else(bad)?;
                    output.replace(Output::Above(number(limit)?)).is_some()
                }
                ("run", [hex]) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    let mut bytes = [0; 32];
                    for (i, byte) in bytes.iter_mut().enumerate() {
                        *byte =
                            u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
                    }
                    run.replace(bytes).is_some()
                }
                _ => return Err(bad()),
            };
            if repeated {
                return refuse(format!("the plan has two lines `{name}`"));
            }
        }
        let missing = |what: &str| MpcError::Protocol(format!("the plan has no line `{what}`"));
        Plan::new(
            Query {
                fact_rows: fact.ok_or_else(|| missing("fact"))?,
                joins,
                groups: groups.unwrap_or(1),
                max_value: max_value.ok_or_else(|| missing("max-value"))?,
                output: output.ok_or_else(|| missing("output"))?,
            },
            run.ok_or_else(|| missing("run"))?,
        )
    }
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

/// The sizes with the least traffic, unless a bin gets so many register keys that its polynomials
/// take long to compute.
fn join_sizes(join: &Join, fact_rows: usize) -> Sizes {
    let mut bins = bins_for(fact_rows);
    let most_rows = *join.register_rows.iter().max().expect("there are holders");
    // The first test is on the average load, and fast.
    while CHOICES * most_rows > MAX_LOAD * bins || load_for(most_rows, bins) > MAX_LOAD {
        bins *= 2;
    }
    let loads: Vec<(usize, usize)> = join
        .register_rows
        .iter()
        .enumerate()
        .filter(|(_, &rows)| rows > 0)
        .map(|(holder, &rows)| (holder, load_for(rows, bins)))
        .collect();
    let most = loads
        .iter()
        .map(|&(_, load)| load)
        .max()
        .expect("a register has a holder");
    // Elements for each bin: the powers go to two parties, and each row of each polynomial of each
    // register holder is one message of each party.
    let kinds = if join.weight == Weight::Once { 1 } else { 2 };
    let cost = |rows: usize| {
        let powers = (most + 1).div_ceil(rows) - 1 + rows - 1;
        let steps = if rows > 1 { rows + 1 } else { 1 };
        2 * powers + 3 * kinds * loads.len() * steps
    };
    let rows = (1..=most.div_ceil(2)).min_by_key(|&r| cost(r)).unwrap_or(1);
    Sizes {
        bins,
        rows,
        columns: (most + 1).div_ceil(rows),
        loads,
    }
}

/// How many bins a fact holder with up to `keys` keys needs.
pub(crate) fn bins_for(keys: usize) -> usize {
    if keys >= 4096 {
        return keys + (3 * keys).div_ceil(20);
    }
    first(keys.max(CHOICES), |bins| placement_bound(keys, bins))
}

/// How many of up to `keys` register keys one of `bins` bins has room for.
pub(crate) fn load_for(keys: usize, bins: usize) -> usize {
    first(1, |load| load_bound(keys, bins, load))
}

/// The first number from `start` on for which a falling bound is low enough.
fn first(start: usize, bound: impl Fn(usize) -> f64) -> usize {
    let enough = |n: usize| bound(n) <= -f64::from(FAILURE_BITS);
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

/// An upper bound, as a power of two, on the probability that some keys out of `keys` cannot get a
/// bin each, when every key has four different random candidates out of `bins`.
///
/// Keys cannot be placed exactly when some set of `q` keys has fewer than `q` candidate bins
/// (Hall). Take a smallest such set. It has exactly `q − 1` candidate bins, and each of them is a
/// candidate of two or more keys of the set: otherwise the set without the only key of that bin
/// would be a smaller one. The bound is the expected number of such sets. For a set of `q` keys and
/// `m = q − 1` bins, the probability is at most the smaller of
///
/// - `(C(m, d) / C(bins, d))^q`, where `d` is the number of candidates: all candidates of the keys
///   are among the `m` bins;
/// - `(dq)! · f(x)^m / x^(dq) / (bins·(bins−1)·…·(bins−d+1))^q`, with `f(x) = e^x − 1 − x` and any
///   `x > 0`: the ways to give `dq` choices to `m` bins so that each gets at least two are the
///   coefficient of `x^(dq)` in `f(x)^m`, times `(dq)!`.
pub fn placement_bound(keys: usize, bins: usize) -> f64 {
    if keys <= CHOICES {
        return if bins >= CHOICES {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if bins <= CHOICES {
        return f64::INFINITY;
    }
    let (n, b, d) = (keys as f64, bins as f64, CHOICES as f64);
    // The logarithm of the number of ordered choices among `from` bins.
    let ordered = |from: f64| (0..CHOICES).map(|i| (from - i as f64).ln()).sum::<f64>();
    let mut total = f64::NEG_INFINITY;
    let mut x = d;
    for q in CHOICES + 1..=keys.min(bins + 1) {
        let q = q as f64;
        let m = q - 1.0;
        // Two Newton steps towards the best `x`. Any `x` gives a bound.
        for _ in 0..2 {
            let (e, f) = (x.exp(), x.exp() - 1.0 - x);
            let slope = m * (e - 1.0) / f - d * q / x;
            let bend = m * (e * f - (e - 1.0) * (e - 1.0)) / (f * f) + d * q / (x * x);
            x = (x - slope / bend).clamp(1.0, 2.0 * d);
        }
        let cover = ln_factorial(d * q) + m * (x.exp() - 1.0 - x).ln() - d * q * x.ln();
        let inside = q * ordered(m);
        let sets = ln_choose(n, q) + ln_choose(b, m);
        total = ln_add(total, sets + cover.min(inside) - q * ordered(b));
    }
    total / std::f64::consts::LN_2
}

/// An upper bound, as a power of two, on the probability that one of `bins` bins gets more than
/// `load` of `keys` keys, when every key goes to four different random bins.
pub fn load_bound(keys: usize, bins: usize, load: usize) -> f64 {
    if load >= keys {
        return f64::NEG_INFINITY;
    }
    if bins <= CHOICES {
        return f64::INFINITY;
    }
    let n = keys as f64;
    let p = CHOICES as f64 / bins as f64;
    let mut tail = f64::NEG_INFINITY;
    for k in load + 1..=keys {
        let term = ln_choose(n, k as f64) + k as f64 * p.ln() + (n - k as f64) * (-p).ln_1p();
        tail = ln_add(tail, term);
        // The terms fall by more than half from here on.
        if term < tail - 50.0 && k as f64 > 2.0 * n * p + 1.0 {
            break;
        }
    }
    (tail + (bins as f64).ln()) / std::f64::consts::LN_2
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
            max_value: 1000,
            output: Output::Above(99),
        }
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
    fn a_text_that_is_no_plan_is_refused() {
        let good = Plan::new(query(), [1; 32]).unwrap().to_text();
        for (from, to) in [
            ("groups 5", "groups"),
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
    fn parameters_meet_the_bound() {
        for keys in [1, 2, 3, 4, 5, 16, 100, 256, 1024, 4095, 4096, 5000, 30_000] {
            let bins = bins_for(keys);
            assert!(bins >= keys.max(CHOICES));
            let bound = placement_bound(keys, bins);
            assert!(bound <= -45.0, "{keys} keys in {bins} bins: 2^{bound}");
            for register in [1, 10, 1000, 100_000] {
                let load = load_for(register, bins);
                assert!(load_bound(register, bins, load) <= -45.0);
                assert!(load == 1 || load_bound(register, bins, load - 1) > -45.0);
            }
        }
    }

    #[test]
    fn a_large_register_gets_more_bins() {
        let sizes = |fact: usize, register: usize| {
            let join = Join {
                register_rows: vec![register, 0, 1],
                weight: Weight::Once,
            };
            join_sizes(&join, fact)
        };
        let (same, large) = (sizes(5000, 5000), sizes(10, 1 << 20));
        assert_eq!(same.bins, bins_for(5000));
        assert!(large.bins > bins_for(10));
        assert!(large.loads[0].1 <= MAX_LOAD);
        assert_eq!(large.loads[0].1, load_for(1 << 20, large.bins));
        assert!(load_for(1 << 20, large.bins / 2) > MAX_LOAD);
        // Here only the average load fits in the first number of bins.
        let limit = MAX_LOAD * bins_for(10) / CHOICES;
        assert_eq!(sizes(10, limit).bins, 2 * bins_for(10));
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
        for (keys, bins, load) in [(8, 9, 7), (16, 17, 8), (32, 36, 9)] {
            let (mut unplaced, mut overfull) = (0, 0);
            let runs = 20_000;
            for _ in 0..runs {
                let candidates: Vec<[usize; CHOICES]> = (0..keys)
                    .map(|_| super::super::holder::candidates(&random(&mut stream), bins))
                    .collect();
                let mut loads = vec![0; bins];
                candidates.iter().flatten().for_each(|&b| loads[b] += 1);
                overfull += u32::from(loads.iter().any(|&l| l > load));
                unplaced +=
                    u32::from(super::super::holder::place_keys(&candidates, bins).is_none());
            }
            let rate = |count: u32| (f64::from(count) / f64::from(runs)).log2();
            assert!(rate(overfull) <= load_bound(keys, bins, load) + 0.2);
            assert!(rate(unplaced) <= placement_bound(keys, bins) + 0.2);
            assert!(overfull > 0, "nothing was tested");
        }
    }

    #[test]
    fn planning_for_the_largest_tables_is_fast() {
        let mut query = query();
        query.joins[0].register_rows = vec![MAX_ROWS, 0, 0];
        let start = std::time::Instant::now();
        Plan::new(query, [0; 32]).unwrap();
        // It takes well below a second, and hours if a long sum is computed for each size.
        assert!(start.elapsed() < std::time::Duration::from_secs(60));
    }
}
