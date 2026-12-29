//! Exact integer sampling of the padding, and the choice of its shift. See the parent module.

use crate::oblivious_join::MAX_OUTPUT_BOUND;
use crate::partial::MpcError;
use crate::rng::MpcRng;
use std::cmp::Ordering;

/// Largest shift `k` that [`DpParams::new`] accepts. One draw is at most `2k`, and a release has
/// at least two draws, so all the padding of the smallest legal release still fits in
/// [`MAX_OUTPUT_BOUND`].
pub const MAX_NOISE_SHIFT: u64 = (MAX_OUTPUT_BOUND / 4) as u64;

/// An exact non-negative fraction in lowest terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ratio {
    num: u128,
    den: u128,
}

impl Ratio {
    pub(super) const ZERO: Ratio = Ratio { num: 0, den: 1 };

    /// `num / den`. Refuses a zero denominator.
    pub fn new(num: u128, den: u128) -> Result<Self, MpcError> {
        if den == 0 {
            return Err(MpcError::Protocol(
                "a fraction needs a non-zero denominator".into(),
            ));
        }
        let g = gcd(num, den);
        Ok(Ratio {
            num: num / g,
            den: den / g,
        })
    }

    /// The numerator, in lowest terms.
    pub fn numerator(&self) -> u128 {
        self.num
    }

    /// The denominator, in lowest terms.
    pub fn denominator(&self) -> u128 {
        self.den
    }

    /// The exact sum, or `None` when it does not fit.
    pub(super) fn checked_add(&self, other: &Ratio) -> Option<Ratio> {
        let g = gcd(self.den, other.den);
        let (left, right) = (other.den / g, self.den / g);
        let num = self
            .num
            .checked_mul(left)?
            .checked_add(other.num.checked_mul(right)?)?;
        Ratio::new(num, self.den.checked_mul(left)?).ok()
    }
}

impl std::fmt::Display for Ratio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

impl PartialOrd for Ratio {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ratio {
    /// Compares the whole parts, then the reciprocals of the remainders, as Euclid's algorithm
    /// does. Cross-multiplying could overflow.
    fn cmp(&self, other: &Self) -> Ordering {
        let (mut a, mut b) = (*self, *other);
        loop {
            let whole = (a.num / a.den).cmp(&(b.num / b.den));
            let (ra, rb) = (a.num % a.den, b.num % b.den);
            if whole != Ordering::Equal || ra == 0 || rb == 0 {
                return whole.then(ra.min(1).cmp(&rb.min(1)));
            }
            // ra/a.den < rb/b.den exactly when b.den/rb < a.den/ra.
            let flip = |num, den| Ratio { num, den };
            (a, b) = (flip(b.den, rb), flip(a.den, ra));
        }
    }
}

pub(super) fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The privacy parameters of one release, and the shift that follows from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpParams {
    epsilon: Ratio,
    delta: Ratio,
    sensitivity: u64,
    shift: u64,
}

impl DpParams {
    /// `epsilon > 0`, `0 < delta < 1`, and the largest change `sensitivity >= 1` of the true
    /// size that replacing one record can cause (see the parent module).
    ///
    /// Refuses a `delta` above `epsilon`, because the sampler could then need very many attempts
    /// (see the parent module). Also refuses parameters whose shift would exceed
    /// [`MAX_NOISE_SHIFT`], a `delta` too small for the precision of the search for the shift
    /// (62 bits after the binary point), and fractions too large for the integer arithmetic.
    pub fn new(epsilon: Ratio, delta: Ratio, sensitivity: u64) -> Result<Self, MpcError> {
        let refuse = |why: String| Err(MpcError::Protocol(format!("noised output size: {why}")));
        if epsilon.num == 0 {
            return refuse("epsilon must be above zero".into());
        }
        if delta.num == 0 || delta.num >= delta.den {
            return refuse(format!(
                "delta must be above zero and below one, not {delta}"
            ));
        }
        if delta > epsilon {
            return refuse(format!("delta {delta} must not be above epsilon {epsilon}"));
        }
        if sensitivity == 0 {
            return refuse("the sensitivity must be at least one".into());
        }
        let fits = |v: u128| v <= u128::from(u64::MAX);
        let scale = epsilon.den.checked_mul(u128::from(sensitivity));
        if !fits(epsilon.num) || !fits(delta.den) || !scale.is_some_and(fits) {
            return refuse(format!(
                "epsilon {epsilon}, delta {delta} and sensitivity {sensitivity} need more than \
                 64 bits"
            ));
        }
        match smallest_shift(&epsilon, &delta, sensitivity) {
            Some(shift) => Ok(DpParams {
                epsilon,
                delta,
                sensitivity,
                shift,
            }),
            None => refuse(format!(
                "epsilon {epsilon}, delta {delta} and sensitivity {sensitivity} need a shift \
                 above MAX_NOISE_SHIFT = {MAX_NOISE_SHIFT}, or delta is too small for the 62-bit \
                 precision of the search for one"
            )),
        }
    }

    /// The bound on the ratio of probabilities, as `epsilon` in `e^epsilon`.
    pub fn epsilon(&self) -> Ratio {
        self.epsilon
    }

    /// The probability mass that the ratio bound does not cover.
    pub fn delta(&self) -> Ratio {
        self.delta
    }

    /// The largest change of the true size between neighbouring inputs.
    pub fn sensitivity(&self) -> u64 {
        self.sensitivity
    }

    /// The shift `k`: the average of one party's draw, which lies between `0` and `2k`.
    pub fn shift(&self) -> u64 {
        self.shift
    }

    /// One party's padding: `k + Z`, for `Z` a discrete Laplace value that is drawn again until
    /// `|Z| <= k`.
    pub(super) fn sample_padding<C: Coins>(&self, coins: &mut C) -> u64 {
        // P[Z = z] is proportional to e^(-|z| * epsilon / D), which is Lap(t/s) in the paper.
        let (s, t) = (
            self.epsilon.num,
            self.epsilon.den * u128::from(self.sensitivity),
        );
        loop {
            let (negative, size) = discrete_laplace(coins, s, t);
            if size <= u128::from(self.shift) {
                let size = size as u64;
                let padding = if negative {
                    self.shift - size
                } else {
                    self.shift + size
                };
                #[cfg(test)]
                draws::record(padding);
                return padding;
            }
        }
    }
}

/// The random choices of the sampler. Every one is a choice with an exact rational probability.
/// The tests replace the provided methods to follow all outcomes instead of drawing one.
pub(super) trait Coins {
    /// A uniform integer in `0..m`, for `m >= 1`.
    fn uniform_below(&mut self, m: u128) -> u128;

    /// `true` with probability `num / den`, for `num <= den`.
    fn bernoulli(&mut self, num: u128, den: u128) -> bool {
        self.uniform_below(den) < num
    }

    /// `true` with probability `e^(-num / den)`, for `num <= den`: Algorithm 1 of the paper, in
    /// the case of an exponent of at most one.
    fn bernoulli_exp_neg(&mut self, num: u128, den: u128) -> bool {
        debug_assert!(num <= den);
        // `den` is at most 64 bits wide, and `k` does not reach 2^64.
        let mut k = 1u128;
        while self.bernoulli(num, den * k) {
            k += 1;
        }
        k % 2 == 1
    }
}

impl<R: MpcRng> Coins for R {
    fn uniform_below(&mut self, m: u128) -> u128 {
        // Keep as many random bits as `m - 1` has, and draw again when the result is too large.
        let bits = 128 - (m - 1).leading_zeros();
        if bits == 0 {
            return 0;
        }
        let mask = u128::MAX >> (128 - bits);
        loop {
            let mut raw = u128::from(self.next_u64());
            if bits > 64 {
                raw |= u128::from(self.next_u64()) << 64;
            }
            let value = raw & mask;
            if value < m {
                return value;
            }
        }
    }
}

/// Algorithm 2 of the paper: the sign (`true` for negative) and size of a value `Z` with
/// `P[Z = z]` proportional to `e^(-|z| * s / t)`. Needs `1 <= s, t < 2^64`.
fn discrete_laplace<C: Coins>(coins: &mut C, s: u128, t: u128) -> (bool, u128) {
    loop {
        let u = coins.uniform_below(t);
        if !coins.bernoulli_exp_neg(u, t) {
            continue;
        }
        let mut v = 0u128;
        while coins.bernoulli_exp_neg(1, 1) {
            v += 1;
        }
        let y = (u + t * v) / s;
        let negative = coins.bernoulli(1, 2);
        // Zero must not be counted twice, once with each sign.
        if negative && y == 0 {
            continue;
        }
        return (negative, y);
    }
}

/// The number 1 in fixed point.
pub(super) const ONE: u128 = 1 << 62;

/// A number between 0 and 1, known to lie between two fixed-point numbers.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub(super) lo: u128,
    pub(super) hi: u128,
}

impl Bounds {
    fn times(self, other: Bounds) -> Bounds {
        Bounds {
            lo: (self.lo * other.lo) / ONE,
            hi: (self.hi * other.hi).div_ceil(ONE),
        }
    }
}

/// Bounds on `e^(-num / den)`, for `0 < den < 2^64`.
pub(super) fn exp_neg(num: u128, den: u128) -> Bounds {
    let whole = num / den;
    if whole >= 64 {
        // Below 2^-64, so below one step of the fixed point.
        return Bounds { lo: 0, hi: 1 };
    }
    let part = (num % den) * ONE;
    let mut result = exp_neg_small(Bounds {
        lo: part / den,
        hi: part.div_ceil(den),
    });
    let inverse_e = exp_neg_small(Bounds { lo: ONE, hi: ONE });
    for _ in 0..whole {
        result = result.times(inverse_e);
    }
    result
}

/// Bounds on `e^(-x)` for `0 <= x <= 1`, from the series `1 - x + x^2/2 - x^3/6 + ...`. Its terms
/// shrink and alternate, so stopping after a subtraction is below the value and stopping before
/// it is above.
fn exp_neg_small(x: Bounds) -> Bounds {
    let mut term = Bounds { lo: ONE, hi: ONE };
    let (mut added, mut taken) = (Bounds { lo: ONE, hi: ONE }, Bounds { lo: 0, hi: 0 });
    let mut above = ONE;
    for i in 1..=25u128 {
        let next = term.times(x);
        term = Bounds {
            lo: next.lo / i,
            hi: next.hi.div_ceil(i),
        };
        let side = if i % 2 == 1 { &mut taken } else { &mut added };
        side.lo += term.lo;
        side.hi += term.hi;
        if i % 2 == 0 {
            above = added.hi - taken.lo;
        }
    }
    Bounds {
        lo: added.lo.saturating_sub(taken.hi),
        hi: above.min(ONE),
    }
}

/// A numerator that is not too small and a denominator that is not too large for
/// `power (1 - e) / (1 + a - 2 power e)`, both in fixed point.
fn delta_bound(power: Bounds, a: Bounds, e: Bounds) -> (u128, u128) {
    let above = (power.hi * (ONE - e.lo)).div_ceil(ONE);
    let below = (ONE + a.lo).saturating_sub(2 * power.times(e).hi);
    (above, below)
}

/// The smallest `k` from the sensitivity `D` up to [`MAX_NOISE_SHIFT`] for which
/// `a^(k-D+1) (1 - e^(-epsilon)) / (1 + a - 2 a^(k+1))` is certainly at most `delta`.
fn smallest_shift(epsilon: &Ratio, delta: &Ratio, sensitivity: u64) -> Option<u64> {
    let a = exp_neg(epsilon.num, epsilon.den * u128::from(sensitivity));
    let e = exp_neg(epsilon.num, epsilon.den);
    // Invariant: `power` bounds a^(k-D+1), and a^(k+1) = a^(k-D+1) * e^(-epsilon).
    let mut power = a;
    for k in sensitivity..=MAX_NOISE_SHIFT {
        let (above, below) = delta_bound(power, a, e);
        // above / below <= delta. Both sides stay below 2^127.
        if below > 0 && above * delta.den <= below * delta.num {
            return Some(k);
        }
        power = power.times(a);
    }
    None
}

/// Test-only record of the padding draws on this thread.
#[cfg(test)]
pub(super) mod draws {
    use std::cell::RefCell;

    thread_local! {
        static DRAWS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) fn record(padding: u64) {
        DRAWS.with(|d| d.borrow_mut().push(padding));
    }

    /// The draws since the last call, in order.
    pub(crate) fn take() -> Vec<u64> {
        DRAWS.with(RefCell::take)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dp::output::released_size;
    use crate::rng::InsecureTestRng;
    use std::collections::BTreeMap;

    fn ratio(num: u128, den: u128) -> Ratio {
        Ratio::new(num, den).unwrap()
    }

    /// Follows every outcome of the sampler and adds up exact probabilities.
    ///
    /// The proofs in the paper use only that `e^(-x)` turns sums into products. So the sampler
    /// must be exact for any base `w` in place of `e^(-1/t)`: a coin `e^(-u/t)` comes up `true`
    /// with probability `w^u`. With `w = 1/2` every weight is an integer after scaling, and the
    /// test needs no approximation of `e`.
    struct AllOutcomes {
        /// The choices to replay, then to extend.
        path: Vec<u128>,
        /// How many options each choice on the path had.
        options: Vec<u128>,
        at: usize,
        /// Probability of the path, times `2^SCALE` and without the uniform `1/t`.
        weight: u128,
        uniform_draws: usize,
        alive: bool,
        t: u128,
    }

    const SCALE: u32 = 100;

    impl AllOutcomes {
        fn choose(&mut self, options: u128) -> u128 {
            if self.at == self.path.len() {
                self.path.push(0);
                self.options.push(options);
            }
            self.at += 1;
            self.path[self.at - 1]
        }

        /// Multiply the weight by `num / 2^shift`, and give up on paths that get too unlikely.
        fn weigh(&mut self, num: u128, shift: u128) {
            if self.weight.trailing_zeros() < shift as u32 || self.weight >> shift < 1 << 40 {
                self.alive = false;
            } else {
                self.weight = (self.weight >> shift) * num;
            }
        }
    }

    impl Coins for AllOutcomes {
        fn uniform_below(&mut self, m: u128) -> u128 {
            assert_eq!(m, self.t);
            self.uniform_draws += 1;
            // A second draw means that the sampler started again. Restarting does not change the
            // distribution of the result, so the path is dropped.
            self.alive &= self.uniform_draws == 1;
            if self.alive {
                self.choose(m)
            } else {
                0
            }
        }

        fn bernoulli(&mut self, num: u128, den: u128) -> bool {
            assert_eq!((num, den), (1, 2), "only the sign uses a plain coin");
            if !self.alive {
                return false;
            }
            self.weigh(1, 1);
            self.choose(2) == 1
        }

        fn bernoulli_exp_neg(&mut self, num: u128, den: u128) -> bool {
            // A coin with exponent num/den is w^(num * t / den), and 2^-that for w = 1/2.
            let power = num * self.t / den;
            if self.alive {
                let yes = if num == 0 { true } else { self.choose(2) == 1 };
                self.weigh(if yes { 1 } else { (1 << power) - 1 }, power);
                if self.alive {
                    return yes;
                }
            }
            // A dropped path ends quickly: accept `u = 0`, and stop counting `v`.
            num == 0
        }
    }

    /// The exact weight of every result of `sample`, for `w = 1/2`.
    fn weights<T: Ord>(t: u128, sample: impl Fn(&mut AllOutcomes) -> T) -> BTreeMap<T, u128> {
        let mut found = BTreeMap::new();
        let (mut path, mut options): (Vec<u128>, Vec<u128>) = (Vec::new(), Vec::new());
        loop {
            let mut coins = AllOutcomes {
                path,
                options,
                at: 0,
                weight: 1 << SCALE,
                uniform_draws: 0,
                alive: true,
                t,
            };
            let result = sample(&mut coins);
            if coins.alive {
                *found.entry(result).or_insert(0) += coins.weight;
            }
            (path, options) = (coins.path, coins.options);
            // The next path: advance the last choice that has an option left.
            loop {
                let (Some(choice), Some(count)) = (path.pop(), options.pop()) else {
                    return found;
                };
                if choice + 1 < count {
                    path.push(choice + 1);
                    options.push(count);
                    break;
                }
            }
        }
    }

    #[test]
    fn the_discrete_laplace_sampler_has_exactly_the_stated_law() {
        for (s, t) in [(1, 1), (1, 2), (1, 5), (2, 3), (3, 2), (4, 1)] {
            let found = weights(t, |coins| discrete_laplace(coins, s, t));
            assert!(!found.contains_key(&(true, 0)), "zero has one sign");
            let zero = found[&(false, 0)];
            for size in 1..=6u128 {
                // P[size] / P[0] = w^(s * size)
                let expected = zero >> (s * size);
                assert_eq!(found[&(false, size)], expected, "s={s} t={t} +{size}");
                assert_eq!(found[&(true, size)], expected, "s={s} t={t} -{size}");
            }
        }
    }

    #[test]
    fn the_exponential_coin_matches_known_constants() {
        // Follows the only path that keeps going, and adds up the probability of an odd stop.
        struct Series {
            going: f64,
            answers: usize,
            yes: f64,
        }
        impl Coins for Series {
            fn uniform_below(&mut self, _: u128) -> u128 {
                unreachable!()
            }
            fn bernoulli(&mut self, num: u128, den: u128) -> bool {
                let p = num as f64 / den as f64;
                self.answers += 1;
                if self.answers % 2 == 1 {
                    self.yes += self.going * (1.0 - p);
                }
                self.going *= p;
                self.answers < 40
            }
        }
        for (num, den, value) in [
            (1u128, 1u128, 0.367_879_441_171_442_33_f64),
            (1, 2, 0.606_530_659_712_633_4),
            (0, 7, 1.0),
        ] {
            let mut series = Series {
                going: 1.0,
                answers: 0,
                yes: 0.0,
            };
            // The last answer is number 40, an even stop, so the coin says no on that path.
            assert!(!series.bernoulli_exp_neg(num, den));
            assert!((series.yes - value).abs() < 1e-14, "{num}/{den}");
        }
    }

    /// The numerator and denominator of `delta(k)` for a rational `a = p/q`, from the definition
    /// as two sums. Both are scaled by `q^k`.
    fn delta_from_sums(p: u128, q: u128, d: u64, k: u64) -> (u128, u128) {
        let weight = |z: u64| p.pow(z as u32) * q.pow((k - z) as u32);
        let low = (0..d).map(|i| weight(k - i)).sum();
        let all = weight(0) + 2 * (1..=k).map(weight).sum::<u128>();
        (low, all)
    }

    #[test]
    fn the_exact_privacy_loss_of_the_released_size_is_the_stated_delta() {
        // e^(-epsilon/D) is replaced by 1/2, so e^epsilon is 2^D and every number is exact. The
        // sizes come from the real sampler and the real clamp.
        for sensitivity in 1..=3u64 {
            for shift in sensitivity..=5 {
                // s = 1 and t = D * den, so the base w belongs to one step of the sampler and
                // a = w^(s) = 1/2 for every t.
                let params = DpParams {
                    epsilon: ratio(1, 1),
                    delta: ratio(1, 2),
                    sensitivity,
                    shift,
                };
                let padding = weights(u128::from(sensitivity), |c| params.sample_padding(c));
                assert_eq!(padding.len() as u64, 2 * shift + 1);
                let all: u128 = padding.values().sum();
                let growth = 1u128 << sensitivity;
                let (low, total) = delta_from_sums(1, 2, sensitivity, shift);

                let sizes = |c: u64, bound: usize| {
                    let mut law: BTreeMap<usize, u128> = BTreeMap::new();
                    for (pad, weight) in &padding {
                        *law.entry(released_size(c + pad, bound)).or_insert(0) += weight;
                    }
                    law
                };
                // The largest excess P[O] - e^epsilon * P'[O] over all sets O.
                let excess = |p: &BTreeMap<usize, u128>, q: &BTreeMap<usize, u128>| -> u128 {
                    p.iter()
                        .map(|(o, w)| w.saturating_sub(growth * q.get(o).copied().unwrap_or(0)))
                        .sum()
                };
                let candidates = 6u64;
                let mut worst = 0;
                for bound in [6usize, 9, 40] {
                    for c in 0..=candidates {
                        for other in 0..=candidates {
                            if c.abs_diff(other) <= sensitivity {
                                let loss = excess(&sizes(c, bound), &sizes(other, bound));
                                // loss / all <= low / total
                                assert!(
                                    loss * total <= low * all,
                                    "D={sensitivity} k={shift} B={bound} {c} against {other}"
                                );
                                worst = worst.max(loss);
                            }
                        }
                    }
                }
                assert_eq!(worst * total, low * all, "the bound is reached");
                // A larger change than the declared sensitivity is not covered.
                let beyond = excess(&sizes(0, 40), &sizes(sensitivity + 1, 40));
                assert!(beyond * total > low * all);
            }
        }
    }

    #[test]
    fn the_closed_form_of_delta_equals_its_definition() {
        for (p, q) in [(1u128, 2u128), (2, 3), (3, 4), (9, 10)] {
            for d in 1..=3u32 {
                for k in d..=6 {
                    let (low, all) = delta_from_sums(p, q, d.into(), k.into());
                    // a^(k-d+1) (1 - a^d) / (1 + a - 2 a^(k+1)), scaled by q^(k+1)
                    let num = p.pow(k + 1 - d) * (q.pow(d) - p.pow(d));
                    let den = q.pow(k + 1) + p * q.pow(k) - 2 * p.pow(k + 1);
                    assert_eq!(low * den, num * all, "a={p}/{q} D={d} k={k}");
                }
            }
        }
    }

    #[test]
    fn exponential_bounds_enclose_known_constants_tightly() {
        // e^-1, e^(-1/2), e^(-1/10) and e^-10, times 2^62 and rounded down.
        for (num, den, value) in [
            (1u128, 1u128, 1_696_544_475_317_221_318u128),
            (1, 2, 2_797_128_963_144_291_324),
            (1, 10, 4_172_826_069_706_372_352),
            (10, 1, 209_370_221_323_236),
        ] {
            let bounds = exp_neg(num, den);
            assert!(bounds.lo <= value && value < bounds.hi, "{num}/{den}");
            assert!(bounds.hi - bounds.lo < 200);
        }
        assert_eq!((exp_neg(0, 1).lo, exp_neg(0, 1).hi), (ONE, ONE));
        assert_eq!((exp_neg(64, 1).lo, exp_neg(64, 1).hi), (0, 1));
    }

    #[test]
    fn every_step_to_delta_rounds_in_the_safe_direction() {
        // Wide bounds, so that taking the wrong end shows, and odd numbers, so that no division
        // is exact and rounding the wrong way shows too.
        let tenth = (ONE / 10) | 1;
        let bounds = |lo, hi| Bounds {
            lo: lo * tenth,
            hi: hi * tenth,
        };
        let (power, a, e) = (bounds(3, 5), bounds(6, 9), bounds(1, 3));
        let product = power.times(e);
        assert_eq!(product.lo, 3 * tenth * tenth / ONE);
        assert_eq!(product.hi, 15 * tenth * tenth / ONE + 1);
        let (above, below) = delta_bound(power, a, e);
        assert_eq!(above, 5 * tenth * (ONE - tenth) / ONE + 1);
        assert_eq!(below, ONE + 6 * tenth - 2 * product.hi);
        // A series over a wide range must cover e^-0.9 below and e^-0.1 above.
        let wide = exp_neg_small(bounds(1, 9));
        assert!(wide.lo < exp_neg(9, 10).hi && wide.hi > exp_neg(1, 10).lo);
    }

    #[test]
    fn the_shift_is_the_smallest_that_meets_delta() {
        let delta_at = |epsilon: f64, d: u64, k: u64| {
            let a = (-epsilon / d as f64).exp();
            let low: f64 = (0..d).map(|i| a.powi((k - i) as i32)).sum();
            let all: f64 = 1.0 + 2.0 * (1..=k).map(|z| a.powi(z as i32)).sum::<f64>();
            low / all
        };
        for (num, den) in [(1u128, 1u128), (1, 10), (3, 7), (5, 1), (1, 100)] {
            for delta in [1u128 << 10, 1 << 20, 1 << 40, 1_000_000] {
                for d in [1u64, 2, 25] {
                    let params = DpParams::new(ratio(num, den), ratio(1, delta), d).unwrap();
                    let epsilon = num as f64 / den as f64;
                    let k = params.shift();
                    let wanted = 1.0 / delta as f64;
                    assert!(delta_at(epsilon, d, k) <= wanted * (1.0 + 1e-6));
                    assert!(
                        k == d || delta_at(epsilon, d, k - 1) > wanted * (1.0 - 1e-6),
                        "epsilon={num}/{den} delta=1/{delta} D={d}: {k} is not the smallest"
                    );
                }
            }
        }
        // A loose delta still leaves room for the overlap that the derivation needs.
        let loose = DpParams::new(ratio(1, 1), ratio(99, 100), 7).unwrap();
        assert_eq!(loose.shift(), 7);
    }

    #[test]
    fn unusable_parameters_are_refused() {
        let (e, d) = (ratio(1, 1), ratio(1, 1000));
        assert!(DpParams::new(e, d, 1).is_ok());
        assert!(Ratio::new(1, 0).is_err());
        assert!(DpParams::new(ratio(0, 1), d, 1).is_err());
        assert!(DpParams::new(e, ratio(0, 1), 1).is_err());
        assert!(DpParams::new(e, ratio(1, 1), 1).is_err());
        assert!(DpParams::new(e, d, 0).is_err());
        assert!(DpParams::new(e, d, MAX_NOISE_SHIFT + 1).is_err());
        // The shift would be too large.
        assert!(DpParams::new(ratio(1, 1 << 40), ratio(1, 1 << 40), 1).is_err());
        // A shift of about 44 would do, but the bounds are not tight enough to show it.
        let tiny = DpParams::new(e, ratio(1, 1 << 63), 1).unwrap_err();
        assert!(tiny.to_string().contains("62-bit precision"), "{tiny}");
        // The shift would be small, but nearly every attempt of the sampler would fail.
        assert!(DpParams::new(ratio(1, 1 << 40), d, 1).is_err());
        assert!(DpParams::new(ratio(999, 1_000_000), d, 1).is_err());
        assert!(DpParams::new(d, d, 1).is_ok());
        assert!(DpParams::new(ratio(1, 1 << 63), d, 2).is_err());
        assert!(DpParams::new(ratio(1 << 64, 1), d, 1).is_err());
        assert!(DpParams::new(e, ratio(1, 1 << 64), 1).is_err());
    }

    #[test]
    fn uniform_integers_reject_instead_of_wrapping() {
        struct Stream(Vec<u64>);
        impl MpcRng for Stream {
            fn next_u64(&mut self) -> u64 {
                self.0.remove(0)
            }
        }
        // Two bits for `m = 3`: 7 has low bits 3, which is too large.
        let mut rng = Stream(vec![7, 6, 5, 4]);
        assert_eq!(rng.uniform_below(3), 2);
        assert_eq!((rng.uniform_below(3), rng.uniform_below(3)), (1, 0));
        // One outcome needs no random bits.
        assert_eq!(rng.uniform_below(1), 0);
        // More than 64 bits take two words, the low one first. 2^64 + 6 is too large.
        let mut rng = Stream(vec![6, 3, 9, 0]);
        assert_eq!(rng.uniform_below((1 << 64) + 6), 9);
        let mut rng = Stream(vec![5, 1]);
        assert_eq!(rng.uniform_below((1 << 64) + 6), (1 << 64) + 5);
    }

    #[test]
    fn a_seeded_run_of_the_whole_sampler_follows_the_law() {
        let params = DpParams::new(ratio(1, 2), ratio(1, 20), 1).unwrap();
        let k = params.shift();
        let mut rng = InsecureTestRng::new(2990);
        let runs = 40_000;
        let mut counts = vec![0u32; 2 * k as usize + 1];
        for _ in 0..runs {
            counts[params.sample_padding(&mut rng) as usize] += 1;
        }
        let a = (-0.5f64).exp();
        let all: f64 = (0..=2 * k).map(|v| a.powi(v.abs_diff(k) as i32)).sum();
        for (v, &count) in counts.iter().enumerate() {
            let expected = a.powi((v as u64).abs_diff(k) as i32) / all;
            let seen = f64::from(count) / f64::from(runs);
            assert!((seen - expected).abs() < 0.01, "{v}: {seen} {expected}");
        }
    }

    #[test]
    fn fractions_compare_and_add_exactly() {
        assert_eq!(ratio(2, 20), ratio(1, 10));
        let sum = ratio(1, 10).checked_add(&ratio(1, 5)).unwrap();
        assert_eq!(sum, ratio(3, 10));
        assert!(ratio(1, 3) < ratio(34, 100) && ratio(7, 2) > ratio(10, 3));
        assert!(ratio(0, 1) < ratio(1, u128::MAX) && ratio(2, 1) < ratio(5, 2));
        // Cross products of these do not fit in 128 bits.
        let (big, near) = (ratio(u128::MAX - 1, u128::MAX), ratio(1, 1));
        assert!(big < near && near > big);
        assert!(ratio(u128::MAX - 2, u128::MAX - 1) < big);
        assert_eq!(ratio(1, u128::MAX).checked_add(&ratio(1, 2)), None);
        assert_eq!(ratio(6, 4).to_string(), "3/2");
    }
}
