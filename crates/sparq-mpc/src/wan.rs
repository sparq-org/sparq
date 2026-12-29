//! Choosing a comparison protocol by the network it runs on.
//!
//! On a slow link the number of rounds decides how long a comparison takes. On a fast link,
//! or with many comparisons at once, the number of bytes does. This module knows the families
//! of comparison protocols that the crate implements ([`ComparisonFamily`]), computes what
//! each would send, and picks the cheapest for a [`NetemProfile`].
//!
//! - [`estimates`] and [`select`] work from public numbers only: how many comparisons, how
//!   wide, how many parties.
//! - [`greater_than_batch`] runs a given family on shared operands and
//!   [`greater_than_on`] the picked one. The results stay shared.
//! - [`disclose_threshold_verdict_with`] is
//!   [`disclose_threshold_verdict`](crate::compare::disclose_threshold_verdict) with a choice
//!   of protocol, which [`run_federated_with`](crate::run_federated_with) passes through.
//!
//! ## Costs
//!
//! A cost is a [`CommCounter`]: sharings handed out by the dealer, openings, degree
//! reductions and rounds. Independent comparisons run side by side, so the rounds do not grow
//! with their number. For [`ComparisonFamily::LogDepth`] and
//! [`ComparisonFamily::ConstantRound`] the estimate is exactly what a run counts. For
//! [`ComparisonFamily::BitDecomposition`] the number of multiplications depends on bits that
//! are opened during the run and on the public bar, and the estimate is the largest possible.
//!
//! Rounds from the opening of the masked value to the shared result, for one comparison or
//! many, of operands below `2^k`:
//!
//! | Family | `k ≤ 20` | `20 < k ≤ 60` |
//! |---|---|---|
//! | [`LogDepth`](ComparisonFamily::LogDepth) | `1 + ⌈log₂⌈k/3⌉⌉` | 7 |
//! | [`ConstantRound`](ComparisonFamily::ConstantRound) | 1 for `k ≤ 4`, 2 for `k ≤ 8`, else 3 | 3 |
//!
//! [`ComparisonFamily::BitDecomposition`] always works on all 60 bits, one after the other,
//! and takes hundreds of rounds.
//!
//! ## The time model
//!
//! A round takes one one-way delay, because all parties send at the same time. The bytes of
//! one party, from [`CommCounter::bytes_per_party`], leave at the profile's rate. Jitter,
//! packet loss, computation and protocol headers are not modelled. The sharings from the
//! dealer count as bytes but not as a round: they can be sent before the inputs are known. A
//! modelled time ranks the families. It is not a measurement.
//!
//! ## Security model
//!
//! Honest majority, semi-honest, simulated in one process, no external review. The families do
//! not offer the same: [`crate::low_round`] states what the openings of the two low-round
//! families show, and that they need a dealer that knows the masks.
//! [`BackendInfo`](crate::BackendInfo) describes the default protocol, so its preprocessing
//! cost leaves out what the dealer hands out for these two.

use std::time::Duration;

use crate::compare::{self, COMPARE_BITS, RABBIT_MASK_BITS};
use crate::field::Fp;
use crate::low_round::{negative_cost, Carry, Session};
use crate::metrics::CommCounter;
use crate::netprofiles::NetemProfile;
use crate::oblivious::{SecretColumn, ShuffleCost};
use crate::partial::{MpcError, PartialResult};
use crate::randomness::{DistributedRandomness, RandomnessModel};
use crate::shamir::{self, ShamirBackend, Share};

/// The comparison protocols that this crate implements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComparisonFamily {
    /// [`crate::compare`]: recover the bits of the operands with ripple carries, then compare
    /// them from the top.
    BitDecomposition,
    /// [`crate::low_round`], with the carry from a binary tree.
    LogDepth,
    /// [`crate::low_round`], with the carry from table lookups.
    ConstantRound,
}

impl ComparisonFamily {
    /// Every family. All of them can run.
    pub const ALL: [ComparisonFamily; 3] = [
        ComparisonFamily::BitDecomposition,
        ComparisonFamily::LogDepth,
        ComparisonFamily::ConstantRound,
    ];

    fn carry(self) -> Option<Carry> {
        match self {
            ComparisonFamily::BitDecomposition => None,
            ComparisonFamily::LogDepth => Some(Carry::Tree),
            ComparisonFamily::ConstantRound => Some(Carry::Lookup),
        }
    }
}

/// What a shared value is compared with.
#[derive(Debug, Clone, Copy)]
pub enum Bar<'a> {
    /// A public number.
    Public(u64),
    /// A shared number.
    Shared(&'a [Share]),
}

/// The question `value > bar`, strictly.
#[derive(Debug, Clone, Copy)]
pub struct Comparison<'a> {
    /// The shared value.
    pub value: &'a [Share],
    /// What it is compared with.
    pub bar: Bar<'a>,
}

/// The public shape of a batch of comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workload {
    /// Comparisons with a public bar.
    pub public_bars: u64,
    /// Comparisons with a shared bar.
    pub shared_bars: u64,
    /// Every operand is below `2^width`, with `1 ≤ width ≤ `[`COMPARE_BITS`].
    pub width: usize,
}

impl Workload {
    /// The shape of `comparisons`.
    pub fn of(comparisons: &[Comparison<'_>], width: usize) -> Self {
        let public_bars = comparisons
            .iter()
            .filter(|c| matches!(c.bar, Bar::Public(_)))
            .count() as u64;
        Workload {
            public_bars,
            shared_bars: comparisons.len() as u64 - public_bars,
            width,
        }
    }

    fn count(&self) -> Result<u64, MpcError> {
        self.public_bars
            .checked_add(self.shared_bars)
            .ok_or_else(too_many)
    }
}

/// What one family would cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamilyEstimate {
    /// The family.
    pub family: ComparisonFamily,
    /// What it sends.
    pub cost: CommCounter,
    /// The modelled time on the network that was asked about (module docs).
    pub network_time: Duration,
}

/// The shared results of a batch, and what the run counted.
#[derive(Debug, Clone)]
pub struct ComparisonRun {
    /// The family that ran.
    pub family: ComparisonFamily,
    /// One sharing of `1{value > bar}` per comparison, in order.
    pub verdicts: Vec<Vec<Share>>,
    /// What was dealt, opened and reduced, and in how many rounds. For
    /// [`ComparisonFamily::BitDecomposition`] the rounds are those of the estimate.
    pub cost: CommCounter,
}

/// Which protocol decides a threshold verdict.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ThresholdProtocol {
    /// [`disclose_threshold_verdict`](crate::compare::disclose_threshold_verdict).
    #[default]
    Default,
    /// A given family.
    Family(ComparisonFamily),
    /// The cheapest family on this network, as [`select_for_disclosure`] reports it.
    ForNetwork(NetemProfile),
}

fn too_many() -> MpcError {
    MpcError::Protocol("comparison cost: too many comparisons to count".into())
}

fn check_width(width: usize) -> Result<(), MpcError> {
    if !(1..=COMPARE_BITS).contains(&width) {
        return Err(MpcError::Protocol(format!(
            "comparison: a width of {width} bits is not between 1 and {COMPARE_BITS}"
        )));
    }
    Ok(())
}

// --- costs ------------------------------------------------------------------------------------

/// Reductions of one [`compare::secure_bit_decompose_rabbit`], at most. The wrap bit takes one
/// per bit of the mask and one more where the opened value has a zero. On one bit more, the
/// addition takes two per bit and the subtraction five.
const DECOMPOSE_REDUCTIONS: u64 = (2 * RABBIT_MASK_BITS + 7 * (RABBIT_MASK_BITS + 1)) as u64;
/// The longest chain of reductions through a decomposition and into the comparator. An opened
/// value of zero needs every reduction, so no other value has a longer chain. The test
/// `the_estimate_for_bit_decomposition_is_its_worst_case` finds the chain by experiment.
const DECOMPOSE_DEPTH: u64 = (3 * RABBIT_MASK_BITS - 3) as u64;

/// Adds the largest cost of [`ComparisonFamily::BitDecomposition`], up to the shared verdicts.
fn bit_decomposition_cost(
    cost: &mut CommCounter,
    workload: &Workload,
    threshold: usize,
) -> Result<(), MpcError> {
    if workload.count()? == 0 {
        return Ok(());
    }
    let bits = COMPARE_BITS as u64;
    let checked = |a: Option<u64>| a.ok_or_else(too_many);
    let decompositions = checked(
        workload
            .shared_bars
            .checked_mul(2)
            .and_then(|k| k.checked_add(workload.public_bars)),
    )?;
    let mask_bits = checked(decompositions.checked_mul(RABBIT_MASK_BITS as u64))?;
    // Each mask bit opens one square: a deal for the root and one for the sharing of zero.
    cost.record_deals(checked(mask_bits.checked_mul(2))?)?;
    cost.multiplications = checked(cost.multiplications.checked_add(mask_bits))?;
    cost.record_parallel_round(mask_bits, 0, threshold)?;
    cost.record_parallel_round(decompositions, 0, threshold)?;
    // The comparator spends two per bit on a public bar and four on a shared one.
    let reductions = checked(
        decompositions
            .checked_mul(DECOMPOSE_REDUCTIONS)
            .zip(workload.public_bars.checked_mul(2 * bits))
            .zip(workload.shared_bars.checked_mul(4 * bits))
            .and_then(|((a, b), c)| a.checked_add(b)?.checked_add(c)),
    )?;
    // The bits of a shared bar are compared by a multiplication, those of a public one locally.
    let depth = DECOMPOSE_DEPTH + bits + u64::from(workload.shared_bars > 0);
    cost.record_parallel_round(0, reductions, threshold)?;
    cost.mult_rounds = checked(cost.mult_rounds.checked_add(depth - 1))?;
    Ok(())
}

fn comparison_cost(
    family: ComparisonFamily,
    workload: &Workload,
    backend: &ShamirBackend,
) -> Result<CommCounter, MpcError> {
    check_width(workload.width)?;
    let mut cost = CommCounter::new(backend.parties());
    let t = backend.threshold();
    match family.carry() {
        None => bit_decomposition_cost(&mut cost, workload, t)?,
        Some(carry) => negative_cost(&mut cost, carry, workload.count()?, workload.width, t)?,
    }
    Ok(cost)
}

fn disclosure_cost(
    family: ComparisonFamily,
    backend: &ShamirBackend,
) -> Result<CommCounter, MpcError> {
    let t = backend.threshold();
    let mut cost = CommCounter::new(backend.parties());
    match family.carry() {
        None => {
            let one = Workload {
                public_bars: 1,
                shared_bars: 0,
                width: COMPARE_BITS,
            };
            bit_decomposition_cost(&mut cost, &one, t)?;
            // The range proof opens one product, side by side with the comparator: a deal for
            // the mask and one for the sharing of zero.
            cost.record_deals(2)?;
            cost.multiplications += 1;
            cost.field_elements_opened += 1;
        }
        Some(carry) => {
            negative_cost(&mut cost, carry, 2, COMPARE_BITS, t)?;
            cost.record_parallel_round(1, 0, t)?;
        }
    }
    cost.record_parallel_round(1, 0, t)?;
    Ok(cost)
}

/// The modelled time of `cost` on `network`. See the module docs for what it leaves out.
pub fn network_time(cost: &CommCounter, network: &NetemProfile) -> Result<Duration, MpcError> {
    network_time_for_rounds(cost, cost.total_rounds()?, network)
}

/// [`network_time`] with a given number of rounds.
pub(crate) fn network_time_for_rounds(
    cost: &CommCounter,
    rounds: u64,
    network: &NetemProfile,
) -> Result<Duration, MpcError> {
    let latency = u128::from(rounds) * u128::from(network.delay_ms) * 1_000_000;
    let bits = u128::from(cost.bytes_per_party()?) * 8;
    // One kbit/s is one bit per millisecond.
    let sending = (bits * 1_000_000)
        .checked_div(u128::from(network.rate_kbit))
        .unwrap_or(0);
    u64::try_from(latency + sending)
        .map(Duration::from_nanos)
        .map_err(|_| too_many())
}

/// Every family with its cost from `cost_of`, cheapest first: by time, then by bytes, then by
/// rounds.
fn ranked(
    network: &NetemProfile,
    cost_of: impl Fn(ComparisonFamily) -> Result<CommCounter, MpcError>,
) -> Result<Vec<FamilyEstimate>, MpcError> {
    let mut ranked = ComparisonFamily::ALL
        .into_iter()
        .map(|family| {
            let cost = cost_of(family)?;
            let network_time = network_time(&cost, network)?;
            let key = (network_time, cost.total_bytes()?, cost.total_rounds()?);
            Ok((
                key,
                FamilyEstimate {
                    family,
                    cost,
                    network_time,
                },
            ))
        })
        .collect::<Result<Vec<_>, MpcError>>()?;
    ranked.sort_by_key(|(key, _)| *key);
    Ok(ranked.into_iter().map(|(_, estimate)| estimate).collect())
}

/// What every family would cost for `workload` on `network`, cheapest first.
pub fn estimates(
    backend: &ShamirBackend,
    network: &NetemProfile,
    workload: &Workload,
) -> Result<Vec<FamilyEstimate>, MpcError> {
    ranked(network, |family| comparison_cost(family, workload, backend))
}

/// The cheapest family for `workload` on `network`: the first of [`estimates`].
pub fn select(
    backend: &ShamirBackend,
    network: &NetemProfile,
    workload: &Workload,
) -> Result<ComparisonFamily, MpcError> {
    Ok(estimates(backend, network, workload)?[0].family)
}

/// What every family would cost for one [`disclose_threshold_verdict_with`], including its
/// range check and the opening of the verdict, cheapest first.
pub fn disclosure_estimates(
    backend: &ShamirBackend,
    network: &NetemProfile,
) -> Result<Vec<FamilyEstimate>, MpcError> {
    ranked(network, |family| disclosure_cost(family, backend))
}

/// The cheapest family for one threshold verdict on `network`: the first of
/// [`disclosure_estimates`].
pub fn select_for_disclosure(
    backend: &ShamirBackend,
    network: &NetemProfile,
) -> Result<ComparisonFamily, MpcError> {
    Ok(disclosure_estimates(backend, network)?[0].family)
}

// --- runs -------------------------------------------------------------------------------------

/// Runs `family` on every comparison, side by side. The results stay shared; open one with
/// [`open_verdict`](crate::compare::open_verdict).
///
/// Every operand must be below `2^width`. A public bar outside that range is refused. A shared
/// operand outside it cannot be noticed: the result is then wrong. For widths up to
/// [`NARROW_WIDTH_BITS`](crate::low_round::NARROW_WIDTH_BITS) the result of the low-round
/// families is then not always a bit, and opening it shows the high bits of the difference; see
/// [`crate::low_round`], which also says how the distance of a narrow mask adds up over a batch.
pub fn greater_than_batch(
    backend: &ShamirBackend,
    family: ComparisonFamily,
    comparisons: &[Comparison<'_>],
    width: usize,
) -> Result<ComparisonRun, MpcError> {
    check_width(width)?;
    let mut session = Session::new(backend)?;
    for comparison in comparisons {
        session.check_input(comparison.value)?;
        match comparison.bar {
            Bar::Shared(bar) => session.check_input(bar)?,
            Bar::Public(bar) if bar >> width != 0 => {
                return Err(MpcError::Protocol(format!(
                    "comparison: the public bar does not fit in {width} bits"
                )))
            }
            Bar::Public(_) => {}
        }
    }
    let (verdicts, cost) = match family.carry() {
        Some(carry) => {
            let differences = comparisons
                .iter()
                .map(|comparison| match comparison.bar {
                    Bar::Public(bar) => {
                        shamir::sub_shares(&session.constant(Fp::new(bar)), comparison.value)
                    }
                    Bar::Shared(bar) => shamir::sub_shares(bar, comparison.value),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let verdicts = session.negative(carry, &differences, width)?;
            (verdicts, session.cost())
        }
        None => {
            let mut source = CountingSource::new(session.dealer());
            let verdicts = comparisons
                .iter()
                .map(|comparison| bit_decomposition(&mut source, backend, comparison))
                .collect::<Result<_, _>>()?;
            let estimate = comparison_cost(family, &Workload::of(comparisons, width), backend)?;
            (verdicts, source.cost(&estimate, comparisons)?)
        }
    };
    Ok(ComparisonRun {
        family,
        verdicts,
        cost,
    })
}

/// [`greater_than_batch`] with the family that [`select`] picks for `network`.
pub fn greater_than_on(
    backend: &ShamirBackend,
    network: &NetemProfile,
    comparisons: &[Comparison<'_>],
    width: usize,
) -> Result<ComparisonRun, MpcError> {
    let family = select(backend, network, &Workload::of(comparisons, width))?;
    greater_than_batch(backend, family, comparisons, width)
}

fn bit_decomposition(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    comparison: &Comparison<'_>,
) -> Result<Vec<Share>, MpcError> {
    let value = compare::secure_bit_decompose_rabbit(source, backend, comparison.value)?;
    match comparison.bar {
        Bar::Public(bar) => compare::greater_than_public_bits_with(source, &value, bar),
        Bar::Shared(bar) => {
            let bar = compare::secure_bit_decompose_rabbit(source, backend, bar)?;
            compare::greater_than_bits(source, &value, &bar)
        }
    }
}

/// [`disclose_threshold_verdict`](crate::compare::disclose_threshold_verdict) with a choice of
/// protocol.
///
/// The contract is the same for every choice. The threshold must be below `2^60`. A sum of
/// `2^60` or more aborts the run, and the verdict is opened only after that check, so a run
/// shows `1{sum < 2^60}` and then the verdict. The low-round families open the range bit
/// itself.
pub fn disclose_threshold_verdict_with(
    backend: &ShamirBackend,
    sum_shares: &[Share],
    public_threshold: u64,
    protocol: &ThresholdProtocol,
) -> Result<PartialResult, MpcError> {
    let family = match protocol {
        ThresholdProtocol::Default => ComparisonFamily::BitDecomposition,
        ThresholdProtocol::Family(family) => *family,
        ThresholdProtocol::ForNetwork(network) => select_for_disclosure(backend, network)?,
    };
    match family.carry() {
        None => compare::disclose_threshold_verdict(backend, sum_shares, public_threshold),
        Some(carry) => {
            let mut session = Session::new(backend)?;
            let verdict = low_round_verdict(&mut session, carry, sum_shares, public_threshold)?;
            Ok(compare::verdict_partial(verdict))
        }
    }
}

fn low_round_verdict(
    session: &mut Session<'_>,
    carry: Carry,
    sum_shares: &[Share],
    public_threshold: u64,
) -> Result<bool, MpcError> {
    compare::check_public_threshold(public_threshold)?;
    session.check_input(sum_shares)?;
    let threshold = session.constant(Fp::new(public_threshold));
    let differences = [
        shamir::sub_shares(&threshold, sum_shares)?,
        sum_shares.to_vec(),
    ];
    let bits = session.negative(carry, &differences, COMPARE_BITS)?;
    if session.open_bits(&bits[1..])?[0] {
        return Err(MpcError::Protocol(format!(
            "disclose_threshold_verdict: the shared sum is 2^{COMPARE_BITS} or more, so there is \
             no verdict"
        )));
    }
    Ok(session.open_bits(&bits[..1])?[0])
}

/// Counts what [`crate::compare`] draws. It asks for a nonzero mask and a sharing of zero
/// exactly when it opens a product, and shares a value exactly when it reduces one.
struct CountingSource<'a> {
    inner: &'a mut dyn DistributedRandomness,
    opened_products: u64,
    dealt: u64,
    reshared: u64,
}

impl<'a> CountingSource<'a> {
    fn new(inner: &'a mut dyn DistributedRandomness) -> Self {
        CountingSource {
            inner,
            opened_products: 0,
            dealt: 0,
            reshared: 0,
        }
    }

    /// The counted messages, with the rounds of `estimate`.
    fn cost(
        &self,
        estimate: &CommCounter,
        comparisons: &[Comparison<'_>],
    ) -> Result<CommCounter, MpcError> {
        let resharing_parties = 2 * self.inner.threshold() as u64 + 1;
        let masked_values = comparisons
            .iter()
            .map(|c| match c.bar {
                Bar::Public(_) => 1,
                Bar::Shared(_) => 2,
            })
            .sum::<u64>();
        let mut cost = CommCounter::new(self.inner.parties());
        cost.record_deals(self.dealt)?;
        cost.field_elements_opened = self.opened_products + masked_values;
        cost.multiplications = self.opened_products + self.reshared / resharing_parties;
        cost.field_elements_reshared = self.reshared * self.inner.parties() as u64;
        cost.mult_rounds = estimate.mult_rounds;
        cost.open_rounds = estimate.open_rounds;
        Ok(cost)
    }
}

impl DistributedRandomness for CountingSource<'_> {
    fn randomness_model(&self) -> RandomnessModel {
        self.inner.randomness_model()
    }

    fn parties(&self) -> usize {
        self.inner.parties()
    }

    fn threshold(&self) -> usize {
        self.inner.threshold()
    }

    fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        self.inner.shared_mask()
    }

    fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        self.dealt += 1;
        self.inner.shared_nonzero_mask()
    }

    fn shared_zero_2t(&mut self) -> Result<Vec<Share>, MpcError> {
        self.opened_products += 1;
        self.dealt += 1;
        self.inner.shared_zero_2t()
    }

    fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
        self.reshared += 1;
        self.inner.vss_own_input(secret)
    }

    fn oblivious_shuffle(
        &mut self,
        col: SecretColumn,
    ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
        self.inner.oblivious_shuffle(col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::{open_verdict, rabbit_bits_from_opened};
    use crate::field::P;
    use crate::shamir::ShamirDealer;

    const TOP: u64 = 1 << 60;

    fn backend(n: usize) -> ShamirBackend {
        ShamirBackend::new_seeded(n, 0x3a4).unwrap()
    }

    /// Pairs `(value, bar)` at the ends of the range and inside it.
    fn pairs(width: usize) -> Vec<(u64, u64)> {
        let max = (1u64 << width) - 1;
        let mut random = ShamirBackend::new_seeded(3, width as u64).unwrap().dealer();
        let (a, b) = (
            random.draw_fp().value() & max,
            random.draw_fp().value() & max,
        );
        vec![
            (0, 0),
            (0, max),
            (max, 0),
            (max, max),
            (max, max - 1),
            (a, b),
            (b, a),
            (a, a),
        ]
    }

    /// Runs the pairs twice in one batch, against a public and against a shared bar.
    fn run(n: usize, family: ComparisonFamily, width: usize) -> (ComparisonRun, Workload) {
        let backend = backend(n);
        let mut dealer = backend.dealer();
        let pairs = pairs(width);
        let shared: Vec<_> = pairs
            .iter()
            .map(|&(a, b)| (dealer.share(Fp::new(a)), dealer.share(Fp::new(b))))
            .collect();
        let mut comparisons = Vec::new();
        let mut expected = Vec::new();
        for (&(a, b), (value, bar)) in pairs.iter().zip(&shared) {
            for bar in [Bar::Public(b), Bar::Shared(bar)] {
                comparisons.push(Comparison { value, bar });
                expected.push(a > b);
            }
        }
        // One more public bar, so that the two kinds are not equally many.
        comparisons.push(comparisons[0]);
        expected.push(expected[0]);
        let run = greater_than_batch(&backend, family, &comparisons, width).unwrap();
        let verdicts: Vec<bool> = run
            .verdicts
            .iter()
            .map(|v| open_verdict(&backend, v).unwrap())
            .collect();
        assert_eq!(verdicts, expected, "n = {n}, {family:?}, width {width}");
        (run, Workload::of(&comparisons, width))
    }

    #[test]
    fn every_listed_family_runs_and_costs_what_the_estimate_says() {
        for n in [3, 5] {
            for family in ComparisonFamily::ALL {
                for width in [1, 8, 20, 21, 60] {
                    let (run, workload) = run(n, family, width);
                    let estimate = comparison_cost(family, &workload, &backend(n)).unwrap();
                    assert_eq!(run.family, family);
                    if family != ComparisonFamily::BitDecomposition {
                        assert_eq!(run.cost, estimate, "n = {n}, {family:?}, width {width}");
                        continue;
                    }
                    // Everything but the reductions is exact, and those have a ceiling.
                    let reductions = |c: &CommCounter| c.multiplications;
                    assert!(reductions(&run.cost) < reductions(&estimate));
                    assert!(run.cost.field_elements_reshared < estimate.field_elements_reshared);
                    assert_eq!(
                        CommCounter {
                            multiplications: 0,
                            field_elements_reshared: 0,
                            ..run.cost
                        },
                        CommCounter {
                            multiplications: 0,
                            field_elements_reshared: 0,
                            ..estimate
                        }
                    );
                }
            }
        }
    }

    /// A source that can shift the result of any reduction, and records what each one reduced.
    struct Tracer {
        dealer: ShamirDealer,
        reshared: Vec<Fp>,
        shift: Box<dyn Fn(usize) -> bool>,
    }

    impl DistributedRandomness for Tracer {
        fn randomness_model(&self) -> RandomnessModel {
            RandomnessModel::TrustedDealerSim
        }
        fn parties(&self) -> usize {
            self.dealer.parties()
        }
        fn threshold(&self) -> usize {
            self.dealer.threshold()
        }
        fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
            unreachable!()
        }
        fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
            unreachable!()
        }
        fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
            let resharings = 2 * self.dealer.threshold() + 1;
            let (reduction, party) = (
                self.reshared.len() / resharings,
                self.reshared.len() % resharings,
            );
            self.reshared.push(secret);
            let shares = self.dealer.share(secret);
            Ok(if party == 0 && (self.shift)(reduction) {
                shamir::add_constant(&shares, Fp::new(0x9e37_79b9 + 77 * reduction as u64))
            } else {
                shares
            })
        }
        fn oblivious_shuffle(
            &mut self,
            _: SecretColumn,
        ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
            unreachable!()
        }
    }

    /// The reductions of `circuit` and their depth, found by experiment: shift the results of
    /// all reductions that are not yet placed, and see which ones do not notice.
    fn measure(circuit: impl Fn(&mut Tracer)) -> (u64, u64) {
        let run = |shift: Box<dyn Fn(usize) -> bool>| {
            let mut tracer = Tracer {
                dealer: backend(3).dealer(),
                reshared: Vec::new(),
                shift,
            };
            circuit(&mut tracer);
            tracer.reshared
        };
        let honest = run(Box::new(|_| false));
        let count = honest.len() / 3;
        let mut placed = vec![false; count];
        let mut depth = 0;
        while placed.contains(&false) {
            depth += 1;
            let before = placed.clone();
            let shifted = run(Box::new(move |reduction| !before[reduction]));
            for (i, done) in placed.iter_mut().enumerate() {
                *done = *done || shifted[3 * i..3 * i + 3] == honest[3 * i..3 * i + 3];
            }
        }
        (count as u64, depth)
    }

    /// An opened value of zero and a bar of zero take the most reductions and rounds.
    #[test]
    fn the_estimate_for_bit_decomposition_is_its_worst_case() {
        let one_public = Workload {
            public_bars: 1,
            shared_bars: 0,
            width: 60,
        };
        let one_shared = Workload {
            public_bars: 0,
            shared_bars: 1,
            width: 60,
        };
        let mask_bits = |tracer: &mut Tracer| -> Vec<Vec<Share>> {
            (0..61)
                .map(|k| tracer.dealer.share(Fp::new(k % 2)))
                .collect()
        };
        for c in [0, 0x0f0f_1234_5678_9abc, P - 1] {
            let (count, depth) = measure(|tracer| {
                let mask = mask_bits(tracer);
                let bits = rabbit_bits_from_opened(tracer, c, &mask).unwrap();
                compare::greater_than_public_bits_with(tracer, &bits, 0).unwrap();
            });
            let ones = u64::from(c.count_ones());
            let family = ComparisonFamily::BitDecomposition;
            let estimate = comparison_cost(family, &one_public, &backend(3)).unwrap();
            // The estimate also has the 61 squares of the mask bits.
            assert_eq!(count, estimate.multiplications - 61 - ones, "c = {c:x}");
            if c == 0 {
                assert_eq!(depth, estimate.mult_rounds);
            } else {
                assert!(depth <= estimate.mult_rounds);
            }
        }
        let (count, depth) = measure(|tracer| {
            let masks = [mask_bits(tracer), mask_bits(tracer)];
            let bits = masks.map(|mask| rabbit_bits_from_opened(tracer, 0, &mask).unwrap());
            compare::greater_than_bits(tracer, &bits[0], &bits[1]).unwrap();
        });
        let family = ComparisonFamily::BitDecomposition;
        let estimate = comparison_cost(family, &one_shared, &backend(3)).unwrap();
        assert_eq!(count, estimate.multiplications - 122);
        assert_eq!(depth, estimate.mult_rounds);
    }

    #[test]
    fn a_modelled_time_adds_delays_and_sending() {
        let mut cost = CommCounter::new(4);
        cost.record_deals(250).unwrap(); // 2000 bytes for each party
        cost.record_parallel_round(0, 0, 1).unwrap();
        let network = NetemProfile {
            delay_ms: 7,
            rate_kbit: 100,
            ..NetemProfile::loopback()
        };
        let time = |cost: &CommCounter, network| network_time(cost, network).unwrap();
        assert_eq!(time(&cost, &network), Duration::from_millis(160));
        cost.open_rounds = 2;
        cost.mult_rounds = 3;
        assert_eq!(time(&cost, &network), Duration::from_millis(195));
        // A rate of zero is no limit.
        let unlimited = NetemProfile {
            rate_kbit: 0,
            ..network
        };
        assert_eq!(time(&cost, &unlimited), Duration::from_millis(35));
        assert_eq!(time(&cost, &NetemProfile::loopback()), Duration::ZERO);
    }

    #[test]
    fn the_network_and_the_batch_size_decide() {
        let backend = backend(3);
        let pick = |network: NetemProfile, count| {
            let workload = Workload {
                public_bars: count,
                shared_bars: 0,
                width: 60,
            };
            let estimates = estimates(&backend, &network, &workload).unwrap();
            assert_eq!(estimates.len(), ComparisonFamily::ALL.len());
            for pair in estimates.windows(2) {
                assert!(pair[0].network_time <= pair[1].network_time);
            }
            let picked = select(&backend, &network, &workload).unwrap();
            assert_eq!(picked, estimates[0].family);
            picked
        };
        // Few comparisons: the delay counts, so the fewest rounds win.
        assert_eq!(
            pick(NetemProfile::wan(), 1),
            ComparisonFamily::ConstantRound
        );
        assert_eq!(
            pick(NetemProfile::lan(), 1),
            ComparisonFamily::ConstantRound
        );
        // Many comparisons, or no delay: the fewest bytes win.
        let many = 1_000_000;
        assert_eq!(pick(NetemProfile::wan(), many), ComparisonFamily::LogDepth);
        assert_eq!(
            pick(NetemProfile::loopback(), 1),
            ComparisonFamily::LogDepth
        );
    }

    #[test]
    fn the_picked_family_runs() {
        let backend = backend(3);
        let value = backend.dealer().share(Fp::new(9));
        let comparisons = [Comparison {
            value: &value,
            bar: Bar::Public(8),
        }];
        for network in NetemProfile::standard_set() {
            let run = greater_than_on(&backend, &network, &comparisons, 60).unwrap();
            let workload = Workload::of(&comparisons, 60);
            assert_eq!(run.family, select(&backend, &network, &workload).unwrap());
            assert!(open_verdict(&backend, &run.verdicts[0]).unwrap());
        }
    }

    #[test]
    fn nothing_to_compare_costs_nothing() {
        for family in ComparisonFamily::ALL {
            let run = greater_than_batch(&backend(3), family, &[], 60).unwrap();
            assert!(run.verdicts.is_empty());
            assert_eq!(run.cost, CommCounter::new(3), "{family:?}");
        }
    }

    #[test]
    fn bad_requests_are_refused() {
        let backend = backend(3);
        let value = backend.dealer().share(Fp::new(1));
        let short = &value[..2];
        let mut permuted = value.clone();
        permuted.swap(0, 1);
        for family in ComparisonFamily::ALL {
            let run = |value, bar, width| {
                greater_than_batch(&backend, family, &[Comparison { value, bar }], width)
            };
            assert!(run(&value, Bar::Public(15), 4).is_ok());
            assert!(run(&value, Bar::Public(16), 4).is_err());
            assert!(run(&value, Bar::Public(0), 0).is_err());
            assert!(run(&value, Bar::Public(0), 61).is_err());
            assert!(run(short, Bar::Public(0), 4).is_err());
            assert!(run(&permuted, Bar::Public(0), 4).is_err());
            assert!(run(&value, Bar::Shared(short), 4).is_err());
            let huge = Workload {
                public_bars: u64::MAX / 2,
                shared_bars: 0,
                width: 60,
            };
            assert!(comparison_cost(family, &huge, &backend).is_err());
        }
    }

    fn protocols() -> Vec<ThresholdProtocol> {
        let networks = NetemProfile::standard_set();
        std::iter::once(ThresholdProtocol::Default)
            .chain(ComparisonFamily::ALL.map(ThresholdProtocol::Family))
            .chain(networks.map(ThresholdProtocol::ForNetwork))
            .collect()
    }

    #[test]
    fn every_protocol_discloses_the_same_verdict() {
        for n in [3, 5] {
            let backend = backend(n);
            for protocol in protocols() {
                let disclose = |sum, threshold| {
                    let shares = backend.dealer().share(Fp::new(sum));
                    disclose_threshold_verdict_with(&backend, &shares, threshold, &protocol)
                };
                for (sum, threshold) in [
                    (0, 0),
                    (1, 0),
                    (100_000, 100_000),
                    (100_001, 100_000),
                    (TOP - 1, TOP - 2),
                    (TOP - 1, TOP - 1),
                    (0, TOP - 1),
                ] {
                    assert_eq!(
                        disclose(sum, threshold).unwrap().rows,
                        compare::verdict_partial(sum > threshold).rows,
                        "{protocol:?}: {sum} > {threshold}"
                    );
                }
                // Out of range: no verdict, whichever way it would point.
                for sum in [TOP, TOP + 5, P - 1] {
                    assert!(disclose(sum, 0).is_err(), "{protocol:?}: {sum}");
                    assert!(disclose(sum, TOP - 1).is_err(), "{protocol:?}: {sum}");
                }
                assert!(disclose(1, TOP).is_err());
                assert!(disclose(1, P + 1).is_err());
            }
        }
    }

    /// `P + 1` would be 1 after a reduction modulo `P`.
    #[test]
    fn a_public_threshold_is_checked_before_it_is_reduced() {
        assert!(compare::check_public_threshold(TOP - 1).is_ok());
        for threshold in [TOP, P + 1, u64::MAX] {
            assert!(compare::check_public_threshold(threshold).is_err());
        }
    }

    #[test]
    fn a_disclosure_costs_what_the_estimate_says() {
        for n in [3, 5] {
            let backend = backend(n);
            let sum = backend.dealer().share(Fp::new(7));
            for family in ComparisonFamily::ALL {
                let estimate = disclosure_cost(family, &backend).unwrap();
                let Some(carry) = family.carry() else {
                    let mut dealer = backend.dealer();
                    let mut source = CountingSource::new(&mut dealer);
                    compare::threshold_verdict_through(&mut source, &backend, &sum, 0).unwrap();
                    let value = [Comparison {
                        value: &sum,
                        bar: Bar::Public(0),
                    }];
                    let counted = source.cost(&estimate, &value).unwrap();
                    assert_eq!(
                        counted.field_elements_shared,
                        estimate.field_elements_shared
                    );
                    // The counter does not see the opening of the verdict.
                    assert_eq!(
                        counted.field_elements_opened + 1,
                        estimate.field_elements_opened
                    );
                    assert!(counted.multiplications < estimate.multiplications);
                    // At most one reduction less per zero that could have been a one.
                    assert!(counted.multiplications + 61 >= estimate.multiplications);
                    continue;
                };
                let mut session = Session::new(&backend).unwrap();
                assert!(low_round_verdict(&mut session, carry, &sum, 6).unwrap());
                assert_eq!(session.cost(), estimate, "n = {n}, {family:?}");
            }
        }
    }

    /// An out-of-range sum shows its range bit and nothing after it.
    #[test]
    fn an_aborted_disclosure_does_not_open_the_verdict() {
        let backend = backend(3);
        let sum = backend.dealer().share(Fp::new(TOP));
        for carry in [Carry::Tree, Carry::Lookup] {
            let mut session = Session::new(&backend).unwrap();
            assert!(low_round_verdict(&mut session, carry, &sum, 6).is_err());
            let mut up_to_range = CommCounter::new(3);
            negative_cost(&mut up_to_range, carry, 2, 60, 1).unwrap();
            up_to_range.record_parallel_round(1, 0, 1).unwrap();
            assert_eq!(session.cost(), up_to_range);
        }
    }
}
