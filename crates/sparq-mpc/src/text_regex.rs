//! Regular expressions over a secret-shared text, with a public pattern.
//!
//! This is what `REGEX(?secret, "pattern")` needs. A holder that knows both the text and the
//! pattern can also decide the match alone and share the one bit. This module is for a text that
//! was shared before the pattern was known.
//!
//! ## Syntax
//!
//! This subset follows XPath 2.0 as used by SPARQL 1.1. An unanchored pattern can match
//! anywhere in the text. Classes match whole characters.
//!
//! | Written | Meaning |
//! |---|---|
//! | a character | itself. One of `` \ . ? * + ( ) { } [ ] ^ $ `` and the vertical bar needs a backslash |
//! | `\n` `\r` `\t` | line feed, carriage return, tab |
//! | `.` | Without `s`, `.` matches any character except line feed (U+000A), including carriage return (U+000D). |
//! | `[a-z_]` `[^a-z_]` | one of these characters, or none of them. A `-` that is no range stands first or last, or has a backslash |
//! | `\s` `\S` | one of space, tab, line feed and carriage return, or any other character. Allowed in a class |
//! | `(…)` and the vertical bar | grouping and alternatives |
//! | `?` `*` `+` `{n}` `{n,}` `{n,m}` | repetition, up to 1000 in braces. A `?` after it (reluctant) changes nothing, because only the existence of a match is asked for |
//! | `^` `$` | the start and the end of the whole text |
//!
//! There is no flags argument. [`Pattern::compile`] rejects unsupported syntax, including
//! `\d`, `\w`, `\i`, `\c`, `\p{…}`, back-references, class subtraction and groups starting with `(?`.
//! Patterns may use up to [`MAX_PATTERN_BYTES`] bytes and 64 nested groups. Compilation allows
//! up to 8192 nondeterministic steps and 1024 deterministic states before minimization.
//! Determinization also limits step visits to `MAX_WORK` (2²⁶) across all transitions.
//! The minimized automaton may have at most [`MAX_STATES`] states.
//!
//! ## Protocol
//!
//! The pattern becomes the smallest deterministic automaton over bytes, computed in the clear.
//! The padding after a text leaves every state as it is, so the state after the whole capacity
//! is the state at the end of the text, and the length does not show.
//!
//! 1. **Classes.** The automaton tells only some classes of bytes apart. One masked opening per
//!    place gives a sharing of `1{the symbol is in class k}` for every class `k`
//!    ([`crate::low_round`], "Testing a small integer for zero in one round").
//! 2. **Transitions.** For every place, the matrix with a 1 where the symbol leads from the row's
//!    state to the column's is a sum of those sharings, which costs nothing.
//! 3. **Product.** The matrices of all places are multiplied. The entry of the start state and
//!    the accepting states is the answer.
//!
//! Each position read costs 256 dealer sharings and one masked opening. A batch opens
//! all positions in one round. Each matrix product then costs one degree reduction per
//! computed entry. The counter records one multiplication per reduction, even though
//! each entry sums several local products.
//!
//! With `s` states, an intermediate product needs `s − 1` columns because each row sums
//! to one. A product ending at the last position needs only one column for acceptance.
//! A product starting at the first position needs only the start row. Other products
//! need one row per state that can change.
//!
//! For the largest capacity `c ≥ 1`, [`Strategy::Run`] takes `c` rounds and [`Strategy::Tree`]
//! takes `1 + ⌈log₂ c⌉`. Both include the opening round. No communication is needed
//! for a one-state pattern, an empty batch or all-zero capacities. Costs exclude
//! sharing the inputs and opening the verdicts.
//!
//! [`matches_on`] uses [`crate::wan`] to rank the strategies by modelled network time.
//! Multiply the positions read and the degree reductions by the party count.
//! The batch must fit [`MAX_PLACE_SHARES`] and [`MAX_REDUCTION_SHARES`] respectively.
//!
//! ## What is public
//!
//! The pattern, automaton, strategy, party count, batch size and capacities are public.
//! They determine the communication schedule. The evaluator opens only masked symbols.
//! The length stays shared. The caller can open the match bit with
//! [`open_verdict`](crate::compare::open_verdict).
//!
//! ## Security model
//!
//! Honest majority, semi-honest, simulated in one process with a trusted dealer that knows the
//! masks, no external review. A holder that shares something other than the bytes of a text and
//! its padding is not caught. The answer can then be wrong and need not be a bit.

mod pattern;
#[cfg(test)]
mod tests;

use std::time::Duration;

use crate::field::Fp;
use crate::low_round::Session;
use crate::metrics::CommCounter;
use crate::netprofiles::NetemProfile;
use crate::partial::MpcError;
use crate::shamir::{self, ShamirBackend, Share};
use crate::text_match::{SharedText, TextMatches};
use crate::wan::network_time;

pub use pattern::{Pattern, MAX_PATTERN_BYTES, MAX_STATES};

/// Maximum positions read across the batch times the number of parties.
/// Each position needs 256 dealer shares per party for the lookup.
pub const MAX_PLACE_SHARES: usize = 1 << 15;

/// Maximum degree reductions across the batch times the number of parties.
pub const MAX_REDUCTION_SHARES: u64 = 1 << 23;

type Sharing = Vec<Share>;

/// The order in which the transition matrices are multiplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strategy {
    /// From the start of the text on, one place per round.
    Run,
    /// Neighbours first, as in a binary tree.
    Tree,
}

impl Strategy {
    /// Both strategies.
    pub const ALL: [Strategy; 2] = [Strategy::Run, Strategy::Tree];

    /// How many pairs of neighbours, from the first on, are multiplied in the next round.
    fn pairs(self, matrices: usize) -> usize {
        match self {
            Strategy::Run => usize::from(matrices > 1),
            Strategy::Tree => matrices / 2,
        }
    }
}

/// What one strategy would cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrategyEstimate {
    /// The strategy.
    pub strategy: Strategy,
    /// What it sends.
    pub cost: CommCounter,
    /// The modelled time on the network that was asked about ([`crate::wan`], "The time model").
    pub network_time: Duration,
}

/// What each strategy would cost for texts of these capacities, fastest first, then the one that
/// sends less. Strategies over [`MAX_REDUCTION_SHARES`] are omitted. Exceeding
/// [`MAX_PLACE_SHARES`] or having no eligible strategy returns an error.
pub fn estimates(
    backend: &ShamirBackend,
    network: &NetemProfile,
    pattern: &Pattern,
    capacities: &[usize],
) -> Result<Vec<StrategyEstimate>, MpcError> {
    let mut estimates = Vec::new();
    let mut refusal = None;
    for strategy in Strategy::ALL {
        match cost_of(backend, strategy, pattern, capacities) {
            Ok(cost) => estimates.push(StrategyEstimate {
                strategy,
                cost,
                network_time: network_time(&cost, network)?,
            }),
            Err(error) => refusal = Some(error),
        }
    }
    match refusal {
        Some(error) if estimates.is_empty() => Err(error),
        _ => {
            estimates.sort_by_key(|e| (e.network_time, e.cost.field_elements_reshared));
            Ok(estimates)
        }
    }
}

/// `REGEX(text, pattern)` for every text, with the first strategy of [`estimates`].
pub fn matches_on(
    backend: &ShamirBackend,
    network: &NetemProfile,
    texts: &[SharedText],
    pattern: &Pattern,
) -> Result<TextMatches, MpcError> {
    let capacities: Vec<usize> = texts.iter().map(SharedText::capacity).collect();
    let strategy = estimates(backend, network, pattern, &capacities)?[0].strategy;
    matches(backend, texts, pattern, strategy)
}

/// `REGEX(text, pattern)` for every text, side by side.
pub fn matches(
    backend: &ShamirBackend,
    texts: &[SharedText],
    pattern: &Pattern,
    strategy: Strategy,
) -> Result<TextMatches, MpcError> {
    let mut session = Session::new(backend)?;
    let verdicts = evaluate(&mut session, texts, pattern, strategy)?;
    Ok(TextMatches {
        verdicts,
        cost: session.cost(),
    })
}

/// The places of a text that are looked at. With one state the answer is public.
fn places(pattern: &Pattern, capacity: usize) -> usize {
    if pattern.states() == 1 {
        0
    } else {
        capacity
    }
}

fn cost_of(
    backend: &ShamirBackend,
    strategy: Strategy,
    pattern: &Pattern,
    capacities: &[usize],
) -> Result<CommCounter, MpcError> {
    let refused = |limit: &str| MpcError::Protocol(format!("text regex: more than {limit}"));
    let mut left: Vec<usize> = capacities.iter().map(|&c| places(pattern, c)).collect();
    // Divide the limits by the party count so even a caller-supplied usize::MAX cannot wrap.
    let total = left
        .iter()
        .try_fold(0usize, |sum, &places| sum.checked_add(places))
        .filter(|&total| total <= MAX_PLACE_SHARES / backend.parties())
        .ok_or_else(|| refused(&format!("MAX_PLACE_SHARES = {MAX_PLACE_SHARES}")))?
        as u64;
    let columns = pattern.states() as u64 - 1;
    let rows = (0..pattern.states())
        .filter(|&state| !pattern.is_final(state))
        .count() as u64;
    let mut cost = CommCounter::new(backend.parties());
    cost.record_deals((pattern.class_of.len() as u64 - 1) * total)?;
    cost.record_parallel_round(total, 0, backend.threshold())?;
    let mut all_reductions = 0;
    loop {
        let mut reductions = 0;
        for matrices in &mut left {
            let pairs = strategy.pairs(*matrices);
            for pair in 0..pairs {
                let is_last = 2 * pair + 2 == *matrices;
                reductions += if pair == 0 { 1 } else { rows } * if is_last { 1 } else { columns };
            }
            *matrices -= pairs;
        }
        if reductions == 0 {
            return Ok(cost);
        }
        all_reductions += reductions;
        if all_reductions > MAX_REDUCTION_SHARES / backend.parties() as u64 {
            return Err(refused(&format!(
                "MAX_REDUCTION_SHARES = {MAX_REDUCTION_SHARES}"
            )));
        }
        cost.record_parallel_round(0, reductions, backend.threshold())?;
    }
}

/// One text during the run.
struct Reading<'a> {
    transitions: &'a Transitions<'a>,
    /// For every place, a sharing of `1{the symbol is in class k}` for every `k`.
    classes: Vec<Vec<Sharing>>,
    factors: Vec<Factor>,
}

/// The product of the transition matrices of some neighbouring places.
enum Factor {
    /// The matrix of one place, not written out.
    Place(usize),
    Product(Matrix),
}

/// `matrix[row][column]`.
type Matrix = Vec<Vec<Sharing>>;

fn evaluate(
    session: &mut Session<'_>,
    texts: &[SharedText],
    pattern: &Pattern,
    strategy: Strategy,
) -> Result<Vec<Sharing>, MpcError> {
    let capacities: Vec<usize> = texts.iter().map(SharedText::capacity).collect();
    // Refuses what is too large before anything is dealt.
    cost_of(session.backend(), strategy, pattern, &capacities)?;
    let mut symbols: Vec<&[Share]> = Vec::new();
    for text in texts {
        for symbol in &text.symbols {
            session.check_input(symbol)?;
        }
        let looked_at = places(pattern, text.capacity());
        symbols.extend(text.symbols[..looked_at].iter().map(Vec::as_slice));
    }
    let mut classes = session
        .class_indicators(&symbols, &pattern.class_of, pattern.classes)?
        .into_iter();
    let transitions = Transitions::new(pattern, session.backend().parties());
    let mut readings: Vec<Reading> = texts
        .iter()
        .map(|text| {
            let places = places(pattern, text.capacity());
            Reading {
                transitions: &transitions,
                classes: classes.by_ref().take(places).collect(),
                factors: (0..places).map(Factor::Place).collect(),
            }
        })
        .collect();
    loop {
        let products: Vec<Vec<Matrix>> = readings
            .iter()
            .map(|reading| reading.products(strategy))
            .collect();
        let raw: Vec<Sharing> = products
            .iter()
            .flatten()
            .flatten()
            .flatten()
            .cloned()
            .collect();
        if raw.is_empty() {
            break;
        }
        let (_, reduced) = session.round(&[], &raw)?;
        let mut reduced = reduced.into_iter();
        for (reading, products) in readings.iter_mut().zip(products) {
            reading.replace(products, &mut reduced);
        }
    }
    Ok(readings.iter().map(Reading::verdict).collect())
}

impl Reading<'_> {
    fn matrix(&self, factor: usize) -> std::borrow::Cow<'_, Matrix> {
        use std::borrow::Cow;
        match &self.factors[factor] {
            Factor::Product(matrix) => Cow::Borrowed(matrix),
            Factor::Place(place) => Cow::Owned(self.transitions.matrix(
                &self.classes[*place],
                factor == 0,
                factor + 1 == self.factors.len(),
            )),
        }
    }

    /// The products of the next round before their reduction, without the rows that are known.
    fn products(&self, strategy: Strategy) -> Vec<Matrix> {
        (0..strategy.pairs(self.factors.len()))
            .map(|pair| {
                let (left, right) = (self.matrix(2 * pair), self.matrix(2 * pair + 1));
                self.transitions.multiply(&left, &right, pair == 0)
            })
            .collect()
    }

    /// Puts the reduced products in the place of their factors.
    fn replace(&mut self, products: Vec<Matrix>, reduced: &mut impl Iterator<Item = Sharing>) {
        let rest = self.factors.split_off(2 * products.len());
        let mut factors: Vec<Factor> = Vec::with_capacity(products.len() + rest.len());
        for (pair, mut product) in products.into_iter().enumerate() {
            for entry in product.iter_mut().flatten() {
                *entry = reduced.next().expect("one reduction per entry");
            }
            let is_last = rest.is_empty() && 2 * pair + 2 == self.factors.len();
            factors.push(Factor::Product(if pair == 0 {
                product
            } else {
                self.transitions.with_final_rows(product, is_last)
            }));
        }
        factors.extend(rest);
        self.factors = factors;
    }

    fn verdict(&self) -> Sharing {
        if self.factors.is_empty() {
            return self
                .transitions
                .constant(self.transitions.pattern.accepts[0]);
        }
        self.matrix(0)[0][0].clone()
    }
}

/// The matrices of one automaton.
struct Transitions<'a> {
    pattern: &'a Pattern,
    parties: usize,
    /// The state whose column is left out: one that nothing leaves, if there is one.
    implied: usize,
}

impl<'a> Transitions<'a> {
    fn new(pattern: &'a Pattern, parties: usize) -> Self {
        let last = pattern.states() - 1;
        let implied = (0..last).find(|&state| pattern.is_final(state));
        Transitions {
            pattern,
            parties,
            implied: implied.unwrap_or(last),
        }
    }

    fn constant(&self, bit: bool) -> Sharing {
        crate::low_round::constant(self.parties, Fp::new(u64::from(bit)))
    }

    /// The columns: the states but the implied one, or for the last matrix a single one, for
    /// all accepting states together.
    fn columns(&self, is_last: bool) -> Vec<Column> {
        if is_last {
            vec![Column::Accepting]
        } else {
            (0..self.pattern.states())
                .filter(|&state| state != self.implied)
                .map(Column::State)
                .collect()
        }
    }

    fn holds(&self, column: Column, state: usize) -> bool {
        match column {
            Column::State(wanted) => state == wanted,
            Column::Accepting => self.pattern.accepts[state],
        }
    }

    /// The matrix of one place. The first has only the row of the start state.
    fn matrix(&self, classes: &[Sharing], is_first: bool, is_last: bool) -> Matrix {
        let rows = if is_first { 1 } else { self.pattern.states() };
        self.pattern.next[..rows]
            .iter()
            .map(|next| {
                self.columns(is_last)
                    .into_iter()
                    .map(|column| {
                        let mut sum = self.constant(false);
                        for (class, &state) in classes.iter().zip(next) {
                            if self.holds(column, state) {
                                add_to(&mut sum, class);
                            }
                        }
                        sum
                    })
                    .collect()
            })
            .collect()
    }

    /// `left · right` before the reduction. Rows of states that nothing leaves are left out,
    /// unless the only row is that of the start state.
    fn multiply(&self, left: &Matrix, right: &Matrix, is_first: bool) -> Matrix {
        let implied = &right[self.implied];
        // With `l_o = 1 − Σ l_j`, the entry is `r_o + Σ l_j · (r_j − r_o)`.
        let differences: Matrix = (0..right.len())
            .filter(|&state| state != self.implied)
            .map(|state| {
                right[state]
                    .iter()
                    .zip(implied)
                    .map(|(entry, implied)| {
                        shamir::sub_shares(entry, implied).expect("the same parties")
                    })
                    .collect()
            })
            .collect();
        left.iter()
            .enumerate()
            .filter(|&(state, _)| is_first || !self.pattern.is_final(state))
            .map(|(_, row)| {
                (0..implied.len())
                    .map(|column| {
                        let mut sum = implied[column].clone();
                        for (entry, differences) in row.iter().zip(&differences) {
                            for ((sum, a), b) in sum.iter_mut().zip(entry).zip(&differences[column])
                            {
                                sum.y = sum.y.add(a.y.mul(b.y));
                            }
                        }
                        sum
                    })
                    .collect()
            })
            .collect()
    }

    /// Puts the known rows back that [`Self::multiply`] left out.
    fn with_final_rows(&self, product: Matrix, is_last: bool) -> Matrix {
        let mut rows = product.into_iter();
        (0..self.pattern.states())
            .map(|state| {
                if self.pattern.is_final(state) {
                    self.columns(is_last)
                        .into_iter()
                        .map(|column| self.constant(self.holds(column, state)))
                        .collect()
                } else {
                    rows.next().expect("one row per state that is not final")
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
enum Column {
    State(usize),
    Accepting,
}

fn add_to(sum: &mut [Share], term: &[Share]) {
    for (sum, term) in sum.iter_mut().zip(term) {
        sum.y = sum.y.add(term.y);
    }
}
