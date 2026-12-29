//! A tighter total for a number of releases that is fixed in advance. See the parent module.

use super::noise::{exp_neg, gcd, Bounds, Ratio, ONE};
use crate::partial::MpcError;

/// The most releases that [`FixedReleases`] accepts. The time to compute their total grows with
/// the square of the number.
pub const MAX_FIXED_RELEASES: u64 = 1024;

/// At most `count` releases, each with at most the same `epsilon` and `delta`.
///
/// All three numbers are chosen before the first release. Then the total privacy loss is limited
/// by the optimal composition theorem (Kairouz, Oh and Viswanath, "The Composition Theorem for
/// Differential Privacy", arXiv 1311.0776v4, Theorem 3.3). For many releases with a small `epsilon`
/// it is far below the sums of basic composition.
///
/// # What may depend on earlier releases
///
/// The theorem holds for *adaptive* composition: the input, the query and everything in the plan of
/// a release may be chosen after seeing the sizes of earlier releases, as long as the release
/// stays within `epsilon` and `delta`. It does **not** hold when these limits or `count` are
/// themselves chosen on the way. That needs a *privacy filter* (Rogers, Roth, Ullman and Vadhan,
/// "Privacy Odometers and Filters", arXiv 1605.08294), which this crate has only in the form of basic
/// composition ([`BudgetLedger::open_account`](super::BudgetLedger::open_account)). As there, a
/// plan that is chosen from the received rows is not covered.
///
/// # The bound
///
/// Kairouz, Oh and Viswanath show that every `(epsilon, delta)` release, whatever was chosen
/// before it, can be produced from one independent draw of a variable with four outcomes. With
/// probability `delta` the draw reveals which of two neighbouring inputs was used. Otherwise it
/// names the right input with probability `1 / (1 + a)` and the wrong one with `a / (1 + a)`,
/// for `a = e^(-epsilon)`. So `count = k` such draws reveal at least as much as all the releases.
/// If `l` of them name the wrong input, the two probabilities of what was seen have the ratio
/// `e^((k - 2l) epsilon)`. For a total of `E`, the `delta` of the `k` draws is therefore
///
/// ```text
/// 1 - (1 - delta)^k * (1 - excess)
/// excess = sum of w(l) * (1 - e^(E - (k - 2l) epsilon)) over all l with (k - 2l) epsilon > E
/// w(l)   = (k choose l) a^l / (1 + a)^k
/// ```
///
/// This is the form that Murtagh and Vadhan give for any `E` ("The Complexity of Computing the
/// Optimal Composition of Differential Privacy", arXiv 1507.03113, Theorems 1.4 and 3.8).
/// [`Self::total_delta`] computes it with integers that are rounded up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedReleases {
    epsilon: Ratio,
    delta: Ratio,
    count: u64,
}

impl FixedReleases {
    /// Needs `epsilon > 0`, `delta < 1` and a `count` from 1 to [`MAX_FIXED_RELEASES`]. Refuses
    /// fractions that need more than 64 bits.
    pub fn new(epsilon: Ratio, delta: Ratio, count: u64) -> Result<Self, MpcError> {
        if epsilon.numerator() == 0 || delta.numerator() >= delta.denominator() {
            return Err(refusal(format!(
                "epsilon {epsilon} must be above zero and delta {delta} below one"
            )));
        }
        if !(1..=MAX_FIXED_RELEASES).contains(&count) {
            return Err(refusal(format!(
                "{count} releases is outside 1..=MAX_FIXED_RELEASES = {MAX_FIXED_RELEASES}"
            )));
        }
        let fits = |r: &Ratio| r.numerator().max(r.denominator()) <= u128::from(u64::MAX);
        if !fits(&epsilon) || !fits(&delta) {
            return Err(refusal(format!(
                "epsilon {epsilon} or delta {delta} needs more than 64 bits"
            )));
        }
        Ok(FixedReleases {
            epsilon,
            delta,
            count,
        })
    }

    /// The largest `epsilon` of one release.
    pub fn epsilon(&self) -> Ratio {
        self.epsilon
    }

    /// The largest `delta` of one release.
    pub fn delta(&self) -> Ratio {
        self.delta
    }

    /// The largest number of releases.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// A `delta` such that all the releases together are `(epsilon, delta)` differentially
    /// private, for the given total `epsilon`.
    ///
    /// It is the smaller of two valid numbers: the bound in the docs of this type, rounded up,
    /// and `count` times the `delta` of one release if basic composition allows it. The rounding
    /// adds an error that grows with `count` and stays below `2^-40`. So the result can be useless for
    /// a wanted `delta` near or below that, but it is never too small. Refuses fractions whose
    /// common denominator does not fit in 64 bits.
    pub fn total_delta(&self, epsilon: Ratio) -> Result<Ratio, MpcError> {
        // Both fractions with one denominator: `each / den` for a release and `total / den`.
        let (d, e) = (self.epsilon.denominator(), epsilon.denominator());
        let scaled = (|| {
            let g = gcd(d, e);
            let den = d.checked_mul(e / g)?;
            let each = self.epsilon.numerator().checked_mul(e / g)?;
            let total = epsilon.numerator().checked_mul(d / g)?;
            // The largest exponent that occurs.
            let sum = each.checked_mul(u128::from(self.count))?;
            (den <= u128::from(u64::MAX)).then_some((den, each, total, sum))
        })();
        let Some((den, each, total, sum)) = scaled else {
            return Err(refusal(format!(
                "epsilon {} and the total {epsilon} need more than 64 bits",
                self.epsilon
            )));
        };
        let excess = excess(self.count, each, total, |x| exp_neg(x, den));
        let optimal = Ratio::new(with_delta(excess, &self.delta, self.count), ONE)?;
        // `delta` has at most 64 bits and `count` at most 11.
        let basic = Ratio::new(
            self.delta.numerator() * u128::from(self.count),
            self.delta.denominator(),
        )?;
        Ok(if sum <= total {
            optimal.min(basic)
        } else {
            optimal
        })
    }
}

fn refusal(why: String) -> MpcError {
    MpcError::Protocol(format!("fixed releases: {why}"))
}

/// An upper bound on `excess` in fixed point. `each` is the `epsilon` of one release and `total` is
/// `E`, in any common unit, and `exp(x)` bounds `e^(-x)` in that unit.
fn excess(count: u64, each: u128, total: u128, exp: impl Fn(u128) -> Bounds) -> u128 {
    let k = count as usize;
    let a = exp(each);
    // Upper bounds on 1 / (1 + a) and a / (1 + a).
    let right = (ONE * ONE).div_ceil(ONE + a.lo);
    let wrong = (a.hi * ONE).div_ceil(ONE + a.hi);
    // weights[l] is at least the probability that `l` of the draws so far name the wrong input.
    let mut weights = vec![0u128; k + 1];
    weights[0] = ONE;
    for draws in 1..=k {
        for l in (0..=draws).rev() {
            let before = if l == 0 { 0 } else { weights[l - 1] };
            weights[l] = (weights[l] * right + before * wrong).div_ceil(ONE);
        }
    }
    let mut sum = 0;
    for (l, weight) in weights.iter().enumerate().take(k.div_ceil(2)) {
        let loss = (k - 2 * l) as u128 * each;
        if loss > total {
            sum += (weight * (ONE - exp(loss - total).lo)).div_ceil(ONE);
        }
    }
    sum.min(ONE)
}

/// An upper bound on `1 - (1 - delta)^count * (1 - excess)` in fixed point.
fn with_delta(excess: u128, delta: &Ratio, count: u64) -> u128 {
    let (num, den) = (delta.numerator(), delta.denominator());
    let keep = (den - num) * ONE / den;
    let mut kept = ONE - excess;
    for _ in 0..count {
        kept = kept * keep / ONE;
    }
    ONE - kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(num: u128, den: u128) -> Ratio {
        Ratio::new(num, den).unwrap()
    }

    /// `2^(-x)`, which the fixed point holds exactly. With it in place of `e^(-x)`, a release with
    /// `each = u` has `e^epsilon = 2^u`, and the tests can compare with exact fractions.
    fn half(x: u128) -> Bounds {
        let value = ONE >> x;
        Bounds {
            lo: value,
            hi: value,
        }
    }

    /// The bound for `e^epsilon = 2^each`, `delta = p/s` and `e^E = 2^total`.
    fn bound(count: u64, each: u32, total: u32, (p, s): (u128, u128)) -> u128 {
        let excess = excess(count, each.into(), total.into(), half);
        with_delta(excess, &ratio(p, s), count)
    }

    /// The law of one release under both of two neighbouring inputs. Integer weights, all with
    /// the same sum.
    type Pair = Vec<(u128, u128)>;

    /// The four outcomes of the worst `(epsilon, delta)` release: `delta` for "certainly the
    /// first input", and randomised response for the rest. The weights add up to `s (1 + 2^each)`.
    fn worst_release(each: u32, (p, s): (u128, u128)) -> Pair {
        let g = 1 << each;
        vec![
            (p * (1 + g), 0),
            ((s - p) * g, s - p),
            (s - p, (s - p) * g),
            (0, p * (1 + g)),
        ]
    }

    /// The largest `P[S] - 2^total P'[S]` over all sets `S`, when an adversary makes `count`
    /// releases and picks each of them from `choices` after it has seen the earlier results.
    /// Computed by trying everything, and scaled by the sum of weights to the power `count`.
    fn best_attack(count: u64, total: u32, choices: &[Pair], (p, q): (u128, u128)) -> u128 {
        if count == 0 {
            return p.saturating_sub(q << total);
        }
        let results = choices.iter().map(|pair| {
            let outcomes = pair.iter();
            outcomes
                .map(|(a, b)| best_attack(count - 1, total, choices, (p * a, q * b)))
                .sum()
        });
        results.max().unwrap()
    }

    /// `bound` is not below the exact fraction `num / den`, and above it only by rounding.
    fn encloses(bound: u128, num: u128, den: u128) -> bool {
        let (bound, exact) = (bound * den, num * ONE);
        bound >= exact && bound - exact <= 200 * den
    }

    #[test]
    fn the_bound_is_the_exact_loss_of_repeated_worst_releases() {
        for delta in [(0, 1), (1, 10), (1, 3)] {
            for each in 1..=2 {
                let worst = [worst_release(each, delta)];
                let scale: u128 = worst[0].iter().map(|w| w.0).sum();
                for count in 1..=6 {
                    // Also totals that are not a multiple of `each`, and one above the sum.
                    for total in 0..=count as u32 * each + 1 {
                        let exact = best_attack(count, total, &worst, (1, 1));
                        let bound = bound(count, each, total, delta);
                        assert!(
                            encloses(bound, exact, scale.pow(count as u32)),
                            "{count} releases, {each}, total {total}, delta {delta:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn choosing_the_next_release_after_the_last_result_does_not_help() {
        // The padding of `dp::noise` for a = 1/2, k = 2 and D = 1. It has e^epsilon = 2 and
        // delta = 1/10. All weights are scaled to a sum of 30.
        let padding = [3u128, 6, 12, 6, 3];
        let at = |i: usize| padding.get(i).copied().unwrap_or(0);
        let up: Pair = (0..=5).map(|i| (at(i), at(i.wrapping_sub(1)))).collect();
        let down: Pair = up.iter().map(|&(a, b)| (b, a)).collect();
        let worst = worst_release(1, (1, 10));
        // Randomised response at the same epsilon and without a delta.
        let plain: Pair = vec![(20, 10), (10, 20)];
        let choices = [up, down, plain, worst];
        for count in 1..=3 {
            for total in 0..=count as u32 {
                let exact = best_attack(count, total, &choices, (1, 1));
                assert!(encloses(
                    bound(count, 1, total, (1, 10)),
                    exact,
                    30u128.pow(count as u32)
                ));
            }
        }
        // A release above the fixed epsilon is not covered.
        let above = [vec![(24, 6), (6, 24)]];
        let exact = best_attack(2, 1, &above, (1, 1));
        assert!(exact * ONE > bound(2, 1, 1, (1, 10)) * 900);
    }

    #[test]
    fn the_bound_agrees_with_the_published_formula() {
        // Theorem 3.3 of Kairouz, Oh and Viswanath, in floating point.
        for (num, den) in [(1u128, 10u128), (1, 2), (2, 1)] {
            let epsilon = num as f64 / den as f64;
            for (count, delta) in [(1u64, 1u128 << 20), (2, 1000), (7, 50), (40, 1 << 30)] {
                let releases = FixedReleases::new(ratio(num, den), ratio(1, delta), count).unwrap();
                let k = count as i32;
                for i in 0..=k / 2 {
                    let mut choose = 1.0;
                    let mut sum = 0.0;
                    for l in 0..i {
                        let power = |e: i32| (f64::from(e) * epsilon).exp();
                        sum += choose * (power(k - l) - power(k - 2 * i + l));
                        choose *= f64::from(k - l) / f64::from(l + 1);
                    }
                    let delta_i = sum / (1.0 + epsilon.exp()).powi(k);
                    let expected = 1.0 - (1.0 - 1.0 / delta as f64).powi(k) * (1.0 - delta_i);
                    let total = ratio((k - 2 * i) as u128 * num, den);
                    let found = releases.total_delta(total).unwrap();
                    let found = found.numerator() as f64 / found.denominator() as f64;
                    assert!(
                        (found - expected).abs() < 1e-12 * f64::from(k),
                        "{count} at {epsilon}, i = {i}: {found} {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn rounding_stays_small_for_the_largest_count() {
        let count = MAX_FIXED_RELEASES;
        let releases = FixedReleases::new(ratio(1, 7), ratio(0, 1), count).unwrap();
        // The same sum from the binomial law, in floating point.
        let a = (-1.0f64 / 7.0).exp();
        let mut weights = vec![1.0f64];
        for _ in 0..count {
            let mut next = vec![0.0; weights.len() + 1];
            for (l, w) in weights.iter().enumerate() {
                next[l] += w / (1.0 + a);
                next[l + 1] += w * a / (1.0 + a);
            }
            weights = next;
        }
        let k = count as f64;
        for total in [0u32, 5, 20, 40, 60, 146, 147] {
            let expected: f64 = (0u32..)
                .zip(&weights)
                .map(|(l, w)| {
                    let loss = (k - 2.0 * f64::from(l)) / 7.0 - f64::from(total);
                    w * -(-loss.max(0.0)).exp_m1()
                })
                .sum();
            let found = releases.total_delta(ratio(total.into(), 1)).unwrap();
            let found = found.numerator() as f64 / found.denominator() as f64;
            let error = found - expected;
            assert!(
                (-1e-13..2f64.powi(-40)).contains(&error),
                "{total}: {error:e}"
            );
        }
    }

    #[test]
    fn every_input_of_the_bound_rounds_in_the_safe_direction() {
        // Wide bounds, so that taking the wrong end shows.
        let wide = |x: u128| Bounds {
            lo: half(x).lo / 8 * 7,
            hi: (half(x).hi / 8 * 9).min(ONE),
        };
        for count in 1..=5 {
            for total in 0..count.into() {
                let (safe, exact) = (excess(count, 1, total, wide), excess(count, 1, total, half));
                assert!(safe > exact, "{count} releases, total {total}");
            }
        }
        // The same by hand for three releases. Here `e^(-epsilon)` lies between 7/16 and 9/16.
        let (right, wrong): (f64, f64) = (16.0 / 23.0, 9.0 / 25.0);
        let by_hand = right.powi(3) * (1.0 - 7.0 / 64.0) + 3.0 * right.powi(2) * wrong * 9.0 / 16.0;
        let found = excess(3, 1, 0, wide) as f64 / ONE as f64;
        assert!((found - by_hand).abs() < 1e-12, "{found} {by_hand}");
    }

    #[test]
    fn the_total_is_never_worse_than_basic_composition() {
        // The delta is not a multiple of the fixed-point step, so the bound alone is above the
        // sum of the 30 deltas.
        let delta = 1_000_000_000_007;
        let releases = FixedReleases::new(ratio(1, 10), ratio(1, delta), 30).unwrap();
        assert!(ratio(with_delta(0, &ratio(1, delta), 30), ONE) > ratio(30, delta));
        for total in [ratio(3, 1), ratio(9, 1)] {
            assert_eq!(releases.total_delta(total).unwrap(), ratio(30, delta));
        }
        // Just below the sum, basic composition says nothing.
        let less = releases.total_delta(ratio(299, 100)).unwrap();
        assert!(less > ratio(30, delta) && less < ratio(1, 1 << 20));
        // A large delta: 1 - (1 - 1/2)^3 is below 3/2.
        let coarse = FixedReleases::new(ratio(1, 1), ratio(1, 2), 3).unwrap();
        assert_eq!(coarse.total_delta(ratio(3, 1)).unwrap(), ratio(7, 8));
    }

    #[test]
    fn unusable_numbers_are_refused() {
        let (e, d) = (ratio(1, 10), ratio(1, 1000));
        assert!(FixedReleases::new(ratio(0, 1), d, 1).is_err());
        assert!(FixedReleases::new(e, ratio(1, 1), 1).is_err());
        assert!(FixedReleases::new(e, d, 0).is_err());
        assert!(FixedReleases::new(e, d, MAX_FIXED_RELEASES).is_ok());
        assert!(FixedReleases::new(e, d, MAX_FIXED_RELEASES + 1).is_err());
        assert!(FixedReleases::new(ratio(1, 1 << 64), d, 1).is_err());
        assert!(FixedReleases::new(e, ratio(1, 1 << 64), 1).is_err());
        // The common denominator is above 64 bits.
        let odd = FixedReleases::new(ratio(1, (1 << 40) - 1), d, 2).unwrap();
        assert!(odd.total_delta(ratio(1, 1 << 40)).is_err());
        assert!(odd.total_delta(ratio(1, 1 << 10)).is_ok());
        // A large but valid epsilon saturates instead of overflowing.
        let large = FixedReleases::new(ratio(u64::MAX.into(), 1), d, 1024).unwrap();
        assert_eq!(large.total_delta(ratio(1, 1)).unwrap(), ratio(1, 1));
    }
}
