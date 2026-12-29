//! Comparison and equality over secret-shared values in few rounds.
//!
//! [`crate::compare`] walks over the bits of a value one after the other, so its rounds grow
//! with the bit length. The protocols here open one masked value and then work on public
//! digits of it. [`crate::wan`] offers them as [`LogDepth`](crate::ComparisonFamily::LogDepth)
//! and [`ConstantRound`](crate::ComparisonFamily::ConstantRound). [`crate::text_match`] uses the
//! equality test, and [`crate::text_regex`] the lookup of a small integer.
//!
//! ## Words used here
//!
//! - `[x]` is a degree-`t` Shamir sharing of `x`. `p = 2^61 − 1` is the field's modulus.
//! - To *open* a value is to send its shares to everyone. To *reduce* a product is one BGW
//!   degree reduction. Independent openings and reductions share one round.
//! - A *mask* is a random `r` that the dealer shares before the inputs are known.
//!
//! ## The mask
//!
//! The dealer cuts `r` into digits of [`TREE_DIGIT_BITS`] or [`LOOKUP_DIGIT_BITS`] bits and
//! shares each digit `v` one-hot: a sharing of `1{v = k}` for every `k ≥ 1`. The sharing of
//! `1{v = 0}` is one minus their sum. Any function of one digit is then a sum of shares, which
//! costs nothing online. In particular `[r]` itself is, and so are `1{d < v}` and `1{d = v}`
//! for a public digit `d`. This does the work of an edaBit (Escudero et al., CRYPTO 2020), a
//! shared random value together with its shared bits.
//!
//! ## From a comparison to a carry
//!
//! Take `a, b < 2^k`. There are two ways, chosen by the declared width `k`.
//!
//! **Full width, `k > `[`NARROW_WIDTH_BITS`].** Let `y = b − a mod p`. If `a ≤ b` then
//! `y < 2^60`. If `a > b` then `y > p/2`, because `p − 2^60 = 2^60 − 1`. So `a > b` exactly
//! when `2y` exceeds `p`, and then `2y mod p = 2y − p` is odd, while otherwise `2y` is even
//! (Nishide and Ohta, PKC 2007). The low bit of `2y mod p` is read off a masked opening. With
//! `r` uniform in `[0, p)`, open `c = 2y + r mod p`. As integers
//! `2y mod p = c − r + p·1{c < r}`, and `p` is odd, so the low bit is
//! `c_0 ⊕ r_0 ⊕ 1{c < r}`.
//!
//! **Narrow, `k ≤ `[`NARROW_WIDTH_BITS`].** Let `y = 2^k + b − a`, which lies in
//! `[1, 2^(k+1))`, and `a > b` exactly when `y < 2^k`. Open `c = y + r` for `r` uniform in
//! `[0, H·2^k)` with `H = 2^(61−k) − 2`, so that nothing wraps. Then
//! `⌊y / 2^k⌋ = ⌊c / 2^k⌋ − ⌊r / 2^k⌋ − 1{c mod 2^k < r mod 2^k}`, which is linear in shares.
//! Only the `k` low bits are compared.
//!
//! Both need the bit `1{c < r}` for a public `c`, called the *carry* here. Per digit, from the
//! top, let `e_i = 1{c_i = r_i}` and `l_i = 1{c_i < r_i}`. The first digit that differs
//! decides, so the carry is `Σ_i l_i · e_1 ⋯ e_(i−1)`.
//!
//! - **Log depth.** Combine neighbours: `(l, e)` and `(l', e')` give `(l + e·l', e·e')`. The
//!   rounds are the depth of a binary tree over the digits.
//! - **Constant round.** The product `e_1 ⋯ e_(i−1)` is 1 exactly when the number
//!   `u_i = Σ_(j<i) (1 − e_j)` of differing digits is zero, and `u_i` is a small integer.
//!   Such a symmetric function can be evaluated as a polynomial in the count (Damgård et al.,
//!   TCC 2006). All `u_i` are tested at once, and the carry is then one sum of products.
//!
//! ## Testing a small integer for zero in one round
//!
//! For `u` in `[0, m]`, `q(X) = Π_(j=1..m) (1 − X/j)` is 1 at 0 and 0 at `1, …, m`. The dealer
//! shares the powers `a, a², …, a^m` of a uniform `a`. The parties open `e = u − a`, and
//! `q(u) = q(e + a)` is a public polynomial in `a`: a sum of the shared powers. This needs one
//! opening and works for `u = 0`, which a multiplicative mask would not.
//!
//! Any function on the integers in `[0, m]` can be represented by a polynomial of degree
//! at most `m`. [`crate::text_regex`] uses the same opening to compute shared class indicators.
//!
//! ## Equality
//!
//! To test whether `[d]` is zero, open `c = d + r mod p` for `r` uniform in `[0, p)`. Then
//! `d = 0` exactly when `c = r`, that is, when no digit differs. The number of differing
//! digits, summed over any number of values, is tested for zero as above: two rounds.
//!
//! ## What the openings show
//!
//! Every opened value is a degree-`t` sharing of `secret + mask` with a mask that is used
//! once, so up to `t` parties see fresh random polynomials. The value itself is
//!
//! - uniform and independent of the secrets for the full-width masking, the equality test and
//!   the zero test or lookup of a small integer, because the dealer draws from `[0, p)`.
//!   [`crate::compare`] states a statistical distance of `2^−61` for its masked opening, whose
//!   mask is uniform in `[0, 2^61)`;
//! - for the narrow masking, within statistical distance `2^−(60−k)` for any two pairs of
//!   operands: at most `2^−40`, at `k = 20`. The distance of two shifts of a uniform value by
//!   at most `2^(k+1) − 2` is `(2^(k+1) − 2) / (H·2^k)`. This is for one comparison. The
//!   distances add up, so `m` comparisons are within `m · 2^−(60−k)`. Declare a larger width
//!   for a large batch: above 20 bits the opened values are uniform.
//!
//! The result is never wrong for operands in range: there is no failure probability. Operands
//! outside the declared width give a wrong result. At full width it is still a bit. With the
//! narrow masking the distance above grows, and the result is a sharing of
//! `1 − ⌊(2^k + b − a) / 2^k⌋`, which need not be a bit: whoever opens it sees the high bits of
//! `b − a`. A function that opens a verdict refuses such a value, but only after the opening.
//! No party can tell from its shares beforehand. Use a narrow width only for operands whose
//! range is known.
//!
//! ## Security model
//!
//! Honest majority, semi-honest, simulated in one process, no external review. The masks come
//! from the trusted dealer, which knows them, and would learn the operands if it also saw the
//! openings. Unlike [`crate::compare`], these protocols cannot run on a source that only hands
//! out random masks.

use crate::compare::check_party_count;
use crate::field::{Fp, P};
use crate::metrics::CommCounter;
use crate::partial::MpcError;
use crate::shamir::{self, ShamirBackend, ShamirDealer, Share};

/// Digit width of the mask in the log-depth family.
pub const TREE_DIGIT_BITS: usize = 3;

/// Digit width of the mask in the constant-round family and the equality test.
pub const LOOKUP_DIGIT_BITS: usize = 4;

/// The widest operands compared with a narrow mask. The bound on the statistical distance is
/// `2^-(60 - width)`, so this keeps it at `2^-40`.
pub const NARROW_WIDTH_BITS: usize = 20;

/// Bits of a full-field mask.
const FIELD_BITS: usize = 61;

type Sharing = Vec<Share>;

/// How the carry `1{c < r}` is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carry {
    Tree,
    Lookup,
}

impl Carry {
    pub(crate) fn digit_bits(self) -> usize {
        match self {
            Carry::Tree => TREE_DIGIT_BITS,
            Carry::Lookup => LOOKUP_DIGIT_BITS,
        }
    }
}

/// The parties of one run: the dealer, the rounds, and what they cost.
pub(crate) struct Session<'a> {
    backend: &'a ShamirBackend,
    dealer: ShamirDealer,
    cost: CommCounter,
    /// Every opened value, in order.
    #[cfg(test)]
    pub(crate) opened: Vec<Fp>,
    /// How many values every call of [`Session::round`] opened and reduced.
    #[cfg(test)]
    pub(crate) rounds: Vec<(usize, usize)>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(backend: &'a ShamirBackend) -> Result<Self, MpcError> {
        check_party_count(backend.parties(), backend.threshold())?;
        #[cfg(test)]
        sessions::record();
        Ok(Session {
            backend,
            dealer: backend.dealer(),
            cost: CommCounter::new(backend.parties()),
            #[cfg(test)]
            opened: Vec::new(),
            #[cfg(test)]
            rounds: Vec::new(),
        })
    }

    pub(crate) fn cost(&self) -> CommCounter {
        self.cost
    }

    pub(crate) fn backend(&self) -> &'a ShamirBackend {
        self.backend
    }

    pub(crate) fn dealer(&mut self) -> &mut ShamirDealer {
        &mut self.dealer
    }

    pub(crate) fn constant(&self, c: Fp) -> Sharing {
        constant(self.backend.parties(), c)
    }

    /// The full sharing on `x = 1..=n`, in order. Everything here pairs shares by position.
    pub(crate) fn check_input(&self, shares: &[Share]) -> Result<(), MpcError> {
        let n = self.backend.parties();
        if shares.len() != n || (1..).zip(shares).any(|(x, share)| share.x != x) {
            return Err(MpcError::Protocol(format!(
                "comparison: an operand is not a sharing on the points 1..={n}, in order"
            )));
        }
        Ok(())
    }

    fn deal(&mut self, value: Fp) -> Result<Sharing, MpcError> {
        self.cost.record_deal()?;
        Ok(self.dealer.share(value))
    }

    /// One round: open every sharing in `opens` and reduce every degree-`2t` sharing in
    /// `products`.
    pub(crate) fn round(
        &mut self,
        opens: &[Sharing],
        products: &[Sharing],
    ) -> Result<(Vec<Fp>, Vec<Sharing>), MpcError> {
        self.cost.record_parallel_round(
            opens.len() as u64,
            products.len() as u64,
            self.backend.threshold(),
        )?;
        let opened: Vec<Fp> = opens
            .iter()
            .map(|shares| self.backend.reconstruct(shares))
            .collect::<Result<_, _>>()?;
        #[cfg(test)]
        {
            self.opened.extend(&opened);
            self.rounds.push((opens.len(), products.len()));
        }
        let reduced = products
            .iter()
            .map(|product| self.dealer.degree_reduce(product))
            .collect::<Result<_, _>>()?;
        Ok((opened, reduced))
    }

    /// Opens single bits in one round, and refuses anything that is not a bit.
    pub(crate) fn open_bits(&mut self, bits: &[Sharing]) -> Result<Vec<bool>, MpcError> {
        let (opened, _) = self.round(bits, &[])?;
        opened
            .into_iter()
            .map(|bit| match bit.value() {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(MpcError::Protocol(
                    "comparison: an opened verdict is neither 0 nor 1".into(),
                )),
            })
            .collect()
    }

    fn deal_mask(&mut self, layout: MaskLayout) -> Result<Mask, MpcError> {
        // Uniform below the bound: `draw_fp` is uniform below p, and the rest is rejected.
        loop {
            let r = self.dealer.draw_fp().value();
            if r < layout.bound {
                return self.share_mask(layout, r);
            }
        }
    }

    fn share_mask(&mut self, layout: MaskLayout, r: u64) -> Result<Mask, MpcError> {
        let mut value = self.constant(Fp::zero());
        let mut digits = Vec::with_capacity(layout.digits());
        for (shift, bits) in layout.digit_ranges() {
            let v = (r >> shift) & ((1 << bits) - 1);
            let mut one_hot = Vec::with_capacity((1 << bits) - 1);
            for k in 1..1u64 << bits {
                let hot = self.deal(Fp::new(u64::from(k == v)))?;
                value = shamir::add_shares(&value, &shamir::scale(&hot, Fp::new(k << shift)))?;
                one_hot.push(hot);
            }
            digits.push(Digit { shift, one_hot });
        }
        let high = if layout.has_high_part() {
            let high = self.deal(Fp::new(r >> layout.low_bits))?;
            value =
                shamir::add_shares(&value, &shamir::scale(&high, Fp::new(1 << layout.low_bits)))?;
            Some(high)
        } else {
            None
        };
        Ok(Mask {
            value,
            digits,
            high,
        })
    }

    /// Sharings of `a, a², …, a^m` for a uniform `a`.
    fn deal_powers(&mut self, m: usize) -> Result<Vec<Sharing>, MpcError> {
        let a = self.dealer.draw_fp();
        let mut power = Fp::one();
        (0..m)
            .map(|_| {
                power = power.mul(a);
                self.deal(power)
            })
            .collect()
    }

    /// Sharings of `1{u = 0}` for shared integers `u`, each with its largest possible value
    /// `m`, in one round. `products` are reduced in the same round.
    pub(crate) fn zero_tests(
        &mut self,
        counts: &[(Sharing, usize)],
        products: &[Sharing],
    ) -> Result<(Vec<Sharing>, Vec<Sharing>), MpcError> {
        // Up to m = 1 the test is linear and sends nothing.
        let mut powers = Vec::new();
        let mut masked = Vec::new();
        for (u, m) in counts.iter().filter(|(_, m)| *m > 1) {
            let shared = self.deal_powers(*m)?;
            masked.push(shamir::sub_shares(u, &shared[0])?);
            powers.push(shared);
        }
        let (opened, reduced) = self.round(&masked, products)?;
        let mut looked_up = opened.into_iter().zip(powers);
        let mut tests = Vec::with_capacity(counts.len());
        for (u, m) in counts {
            if *m <= 1 {
                tests.push(not(u));
                continue;
            }
            let (e, powers) = looked_up.next().expect("one opening for every m > 1");
            let shifted = shift_polynomial(&zero_polynomial(*m), e);
            let mut test = self.constant(shifted[0]);
            for (coefficient, power) in shifted[1..].iter().zip(&powers) {
                test = shamir::add_shares(&test, &shamir::scale(power, *coefficient))?;
            }
            tests.push(test);
        }
        Ok((tests, reduced))
    }

    /// Sharings of `1{class_of[x] = k}` for every shared integer `x` and every `k < classes`,
    /// in one round. Every `x` must be below `class_of.len()`.
    pub(crate) fn class_indicators(
        &mut self,
        values: &[&[Share]],
        class_of: &[usize],
        classes: usize,
    ) -> Result<Vec<Vec<Sharing>>, MpcError> {
        let mut powers = Vec::with_capacity(values.len());
        let mut masked = Vec::with_capacity(values.len());
        for x in values {
            let shared = self.deal_powers(class_of.len() - 1)?;
            masked.push(shamir::sub_shares(x, &shared[0])?);
            powers.push(shared);
        }
        let (opened, _) = self.round(&masked, &[])?;
        let interpolation = Interpolation::new(class_of, classes);
        Ok(opened
            .into_iter()
            .zip(&powers)
            .map(|(e, powers)| {
                interpolation
                    .shifted(e)
                    .iter()
                    .map(|coefficients| self.combine(coefficients, powers))
                    .collect()
            })
            .collect())
    }

    /// `c_0 + Σ_j c_j·[a^j]` for public coefficients and the shared powers from `a` on.
    fn combine(&self, coefficients: &[Fp], powers: &[Sharing]) -> Sharing {
        let mut sum = self.constant(coefficients[0]);
        for (c, power) in coefficients[1..].iter().zip(powers) {
            for (sum, share) in sum.iter_mut().zip(power) {
                sum.y = sum.y.add(share.y.mul(*c));
            }
        }
        sum
    }

    /// `1{c < r}` for every instance, or `s·1{c < r}` where a sign `s` is given. All instances
    /// have the same number of digits, given from the top.
    fn carries(&mut self, carry: Carry, instances: Vec<Digits>) -> Result<Vec<Sharing>, MpcError> {
        match carry {
            Carry::Tree => self.tree_carries(instances),
            Carry::Lookup => self.lookup_carries(instances),
        }
    }

    fn tree_carries(&mut self, instances: Vec<Digits>) -> Result<Vec<Sharing>, MpcError> {
        let (mut layers, signs): (Vec<Vec<DigitTest>>, Vec<Option<Sharing>>) =
            instances.into_iter().map(|i| (i.tests, i.sign)).unzip();
        while layers.first().is_some_and(|layer| layer.len() > 1) {
            let mut products = Vec::new();
            for layer in &layers {
                let last = layer.len().div_ceil(2) - 1;
                for (i, pair) in layer.chunks_exact(2).enumerate() {
                    products.push(shamir::mul_shares_raw(&pair[0].equal, &pair[1].less)?);
                    // Nothing below the last node depends on its equality.
                    if i < last {
                        products.push(shamir::mul_shares_raw(&pair[0].equal, &pair[1].equal)?);
                    }
                }
            }
            let (_, reduced) = self.round(&[], &products)?;
            let mut reduced = reduced.into_iter();
            for layer in &mut layers {
                let last = layer.len().div_ceil(2) - 1;
                let mut next = Vec::with_capacity(last + 1);
                for (i, pair) in layer.chunks(2).enumerate() {
                    if let [high, _] = pair {
                        let term = reduced.next().expect("one product per pair");
                        next.push(DigitTest {
                            less: shamir::add_shares(&high.less, &term)?,
                            equal: if i < last {
                                reduced.next().expect("one product per inner pair")
                            } else {
                                Vec::new()
                            },
                        });
                    } else {
                        next.push(pair[0].clone());
                    }
                }
                *layer = next;
            }
        }
        let carries: Vec<Sharing> = layers
            .into_iter()
            .map(|mut layer| layer.remove(0).less)
            .collect();
        let products = carries
            .iter()
            .zip(&signs)
            .filter_map(|(carry, sign)| {
                sign.as_ref()
                    .map(|sign| shamir::mul_shares_raw(carry, sign))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (_, reduced) = self.round(&[], &products)?;
        let mut reduced = reduced.into_iter();
        Ok(carries
            .into_iter()
            .zip(&signs)
            .map(|(carry, sign)| match sign {
                Some(_) => reduced.next().expect("one product per sign"),
                None => carry,
            })
            .collect())
    }

    fn lookup_carries(&mut self, instances: Vec<Digits>) -> Result<Vec<Sharing>, MpcError> {
        // Round 1: is everything above digit i equal? In the same round, the signs.
        let mut counts = Vec::new();
        let mut products = Vec::new();
        for instance in &instances {
            let mut differing = self.constant(Fp::zero());
            for (i, digit) in instance.tests[..instance.tests.len() - 1]
                .iter()
                .enumerate()
            {
                differing = shamir::add_shares(&differing, &not(&digit.equal))?;
                counts.push((differing.clone(), i + 1));
            }
            if let Some(sign) = &instance.sign {
                for digit in &instance.tests {
                    products.push(shamir::mul_shares_raw(&digit.less, sign)?);
                }
            }
        }
        let (above_equal, signed) = self.zero_tests(&counts, &products)?;
        let (mut above_equal, mut signed) = (above_equal.into_iter(), signed.into_iter());

        // Round 2: the sum of products.
        let mut firsts = Vec::with_capacity(instances.len());
        let mut sums = Vec::with_capacity(instances.len());
        for instance in instances {
            let mut sum: Option<Sharing> = None;
            for (i, digit) in instance.tests.into_iter().enumerate() {
                let less = match instance.sign {
                    Some(_) => signed.next().expect("one product per digit"),
                    None => digit.less,
                };
                if i == 0 {
                    firsts.push(less);
                    continue;
                }
                let above = above_equal.next().expect("one test per lower digit");
                let term = shamir::mul_shares_raw(&above, &less)?;
                sum = Some(match sum {
                    Some(sum) => add_raw(&sum, &term),
                    None => term,
                });
            }
            sums.extend(sum);
        }
        let (_, reduced) = self.round(&[], &sums)?;
        let mut reduced = reduced.into_iter();
        firsts
            .into_iter()
            .map(|first| match reduced.next() {
                Some(rest) => shamir::add_shares(&first, &rest),
                None => Ok(first),
            })
            .collect()
    }

    /// `1{a > b}` for every `[b − a]`, for `a, b < 2^width`. The bits stay shared. At full
    /// width this is `1{d ≥ 2^60}` for any `d = b − a` in the field.
    pub(crate) fn negative(
        &mut self,
        carry: Carry,
        differences: &[Sharing],
        width: usize,
    ) -> Result<Vec<Sharing>, MpcError> {
        let layout = MaskLayout::for_width(width, carry.digit_bits());
        let narrow = layout.has_high_part();
        let mut masks = Vec::with_capacity(differences.len());
        let mut masked = Vec::with_capacity(differences.len());
        for difference in differences {
            let mask = self.deal_mask(layout)?;
            let shifted = if narrow {
                shamir::add_constant(difference, Fp::new(1 << width))
            } else {
                shamir::scale(difference, Fp::new(2))
            };
            masked.push(shamir::add_shares(&shifted, &mask.value)?);
            masks.push(mask);
        }
        let (opened, _) = self.round(&masked, &[])?;
        let mut instances = Vec::with_capacity(masks.len());
        for (mask, c) in masks.iter().zip(&opened) {
            // 1 − 2·r_0.
            let sign = if narrow {
                None
            } else {
                let odd = mask.low_bit()?;
                Some(shamir::add_constant(
                    &shamir::scale(&odd, Fp::new(2).neg()),
                    Fp::one(),
                ))
            };
            instances.push(Digits {
                tests: mask.compare_digits(c.value())?,
                sign,
            });
        }
        let carries = self.carries(carry, instances)?;
        masks
            .iter()
            .zip(opened)
            .zip(carries)
            .map(|((mask, c), carry)| match &mask.high {
                Some(high) => {
                    // 1 − (⌊c / 2^k⌋ − ⌊r / 2^k⌋ − carry).
                    let sum = shamir::add_shares(high, &carry)?;
                    Ok(shamir::add_constant(
                        &sum,
                        Fp::one().sub(Fp::new(c.value() >> width)),
                    ))
                }
                None => {
                    // r_0 ⊕ carry = r_0 + (1 − 2·r_0)·carry, then ⊕ with the public c_0.
                    let bit = shamir::add_shares(&mask.low_bit()?, &carry)?;
                    Ok(if c.value() & 1 == 1 { not(&bit) } else { bit })
                }
            })
            .collect()
    }

    /// For every group, `1{every value in the group is zero}`, in two rounds. An empty group
    /// gives the public constant 1.
    pub(crate) fn all_zero(&mut self, groups: &[Vec<Sharing>]) -> Result<Vec<Sharing>, MpcError> {
        let layout = MaskLayout::full(LOOKUP_DIGIT_BITS);
        let mut masks = Vec::new();
        let mut masked = Vec::new();
        for value in groups.iter().flatten() {
            let mask = self.deal_mask(layout)?;
            masked.push(shamir::add_shares(value, &mask.value)?);
            masks.push(mask);
        }
        let (opened, _) = self.round(&masked, &[])?;
        let mut compared = masks.iter().zip(opened);
        let mut counts = Vec::with_capacity(groups.len());
        for group in groups {
            let mut differing = self.constant(Fp::zero());
            for (mask, c) in compared.by_ref().take(group.len()) {
                for digit in mask.compare_digits(c.value())? {
                    differing = shamir::add_shares(&differing, &not(&digit.equal))?;
                }
            }
            counts.push((differing, group.len() * layout.digits()));
        }
        Ok(self.zero_tests(&counts, &[])?.0)
    }
}

/// Test-only count of the sessions on this thread.
#[cfg(test)]
pub(crate) mod sessions {
    use std::cell::Cell;

    thread_local! {
        static STARTED: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn record() {
        STARTED.with(|s| s.set(s.get() + 1));
    }

    /// The sessions since the last call.
    pub(crate) fn take() -> usize {
        STARTED.with(|s| s.replace(0))
    }
}

/// How a mask is drawn and cut into digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MaskLayout {
    /// The mask is uniform in `[0, bound)`.
    bound: u64,
    /// The bits that are shared digit by digit. The rest is shared as one value.
    low_bits: usize,
    digit_bits: usize,
}

impl MaskLayout {
    fn full(digit_bits: usize) -> Self {
        MaskLayout {
            bound: P,
            low_bits: FIELD_BITS,
            digit_bits,
        }
    }

    fn for_width(width: usize, digit_bits: usize) -> Self {
        if width > NARROW_WIDTH_BITS {
            return Self::full(digit_bits);
        }
        MaskLayout {
            bound: ((1 << (FIELD_BITS - width)) - 2) << width,
            low_bits: width,
            digit_bits,
        }
    }

    fn has_high_part(&self) -> bool {
        self.low_bits < FIELD_BITS
    }

    fn digits(&self) -> usize {
        self.low_bits.div_ceil(self.digit_bits)
    }

    /// `(shift, bits)` of every digit, from the top.
    fn digit_ranges(self) -> impl Iterator<Item = (usize, usize)> {
        (0..self.digits()).rev().map(move |i| {
            let shift = i * self.digit_bits;
            (shift, self.digit_bits.min(self.low_bits - shift))
        })
    }

    /// Sharings the dealer hands out for one mask.
    fn sharings(self) -> u64 {
        let digits: u64 = self.digit_ranges().map(|(_, bits)| (1 << bits) - 1).sum();
        digits + u64::from(self.has_high_part())
    }
}

/// A shared mask.
struct Mask {
    value: Sharing,
    /// From the top.
    digits: Vec<Digit>,
    /// The part above the digits, if there is one.
    high: Option<Sharing>,
}

/// One digit `v` of a mask: sharings of `1{v = k}` for `k ≥ 1`.
struct Digit {
    shift: usize,
    one_hot: Vec<Sharing>,
}

impl Digit {
    /// `1{holds(v)}`.
    fn indicator(&self, holds: impl Fn(u64) -> bool) -> Result<Sharing, MpcError> {
        let of_zero = holds(0);
        let mut sum = constant(self.one_hot[0].len(), Fp::zero());
        for (k, hot) in (1..).zip(&self.one_hot) {
            if holds(k) != of_zero {
                sum = shamir::add_shares(&sum, hot)?;
            }
        }
        Ok(if of_zero { not(&sum) } else { sum })
    }
}

impl Mask {
    fn low_bit(&self) -> Result<Sharing, MpcError> {
        let lowest = self.digits.last().expect("a mask has at least one digit");
        lowest.indicator(|v| v & 1 == 1)
    }

    /// Compares every digit of the public `c` with that of the mask, from the top.
    fn compare_digits(&self, c: u64) -> Result<Vec<DigitTest>, MpcError> {
        self.digits
            .iter()
            .map(|digit| {
                let size = digit.one_hot.len() as u64 + 1;
                let c = (c >> digit.shift) % size;
                Ok(DigitTest {
                    less: digit.indicator(|v| c < v)?,
                    equal: digit.indicator(|v| c == v)?,
                })
            })
            .collect()
    }
}

/// `1{c_i < r_i}` and `1{c_i = r_i}` for one digit, or for a run of digits.
#[derive(Clone)]
struct DigitTest {
    less: Sharing,
    equal: Sharing,
}

/// One carry to compute: the digits from the top, and a sign to multiply it by.
struct Digits {
    tests: Vec<DigitTest>,
    sign: Option<Sharing>,
}

pub(crate) fn constant(n: usize, c: Fp) -> Sharing {
    (1..=n as u64).map(|x| Share { x, y: c }).collect()
}

pub(crate) fn not(bit: &[Share]) -> Sharing {
    shamir::add_constant(&shamir::scale(bit, Fp::one().neg()), Fp::one())
}

/// Adds two products of the same parties, before the reduction.
fn add_raw(a: &[Share], b: &[Share]) -> Sharing {
    a.iter()
        .zip(b)
        .map(|(a, b)| Share {
            x: a.x,
            y: a.y.add(b.y),
        })
        .collect()
}

/// The coefficients of `Π_(j=1..m) (1 − X/j)`, lowest first.
fn zero_polynomial(m: usize) -> Vec<Fp> {
    let mut coefficients = vec![Fp::one()];
    for j in 1..=m as u64 {
        let slope = Fp::new(j).inv().neg();
        coefficients.push(Fp::zero());
        for i in (1..coefficients.len()).rev() {
            coefficients[i] = coefficients[i].add(slope.mul(coefficients[i - 1]));
        }
    }
    coefficients
}

/// The coefficients of `q(X + e)`, by repeated synthetic division.
fn shift_polynomial(q: &[Fp], e: Fp) -> Vec<Fp> {
    let mut shifted = q.to_vec();
    for start in 0..shifted.len() {
        for i in (start..shifted.len() - 1).rev() {
            shifted[i] = shifted[i].add(e.mul(shifted[i + 1]));
        }
    }
    shifted
}

/// The polynomials `f_k` of degree `m` with `f_k(x) = 1{class_of[x] = k}` on `x = 0..=m`.
struct Interpolation<'a> {
    class_of: &'a [usize],
    classes: usize,
    /// The coefficients of `Π_x (X − x)`, lowest first.
    vanishing: Vec<Fp>,
    /// `1 / Π_(y ≠ x) (x − y)` for every `x`.
    weights: Vec<Fp>,
}

impl<'a> Interpolation<'a> {
    fn new(class_of: &'a [usize], classes: usize) -> Self {
        let points = || (0..class_of.len() as u64).map(Fp::new);
        let mut vanishing = vec![Fp::one()];
        for x in points() {
            vanishing.insert(0, Fp::zero());
            for i in 1..vanishing.len() {
                vanishing[i - 1] = vanishing[i - 1].sub(x.mul(vanishing[i]));
            }
        }
        let weights = points()
            .map(|x| {
                points()
                    .filter(|y| *y != x)
                    .fold(Fp::one(), |product, y| product.mul(x.sub(y)))
                    .inv()
            })
            .collect();
        Interpolation {
            class_of,
            classes,
            vanishing,
            weights,
        }
    }

    /// The coefficients of `f_k(X + e)` for every `k`. Lagrange's formula, where the division
    /// of the vanishing polynomial by each of its roots `x − e` is synthetic.
    fn shifted(&self, e: Fp) -> Vec<Vec<Fp>> {
        let degree = self.class_of.len() - 1;
        let vanishing = shift_polynomial(&self.vanishing, e);
        let mut polynomials = vec![vec![Fp::zero(); degree + 1]; self.classes];
        for ((x, &class), weight) in (0..).zip(self.class_of).zip(&self.weights) {
            let root = Fp::new(x).sub(e);
            let mut quotient = Fp::zero();
            for i in (0..=degree).rev() {
                quotient = vanishing[i + 1].add(root.mul(quotient));
                let sum = &mut polynomials[class][i];
                *sum = sum.add(weight.mul(quotient));
            }
        }
        polynomials
    }
}

/// What [`Session::negative`] costs for `count` comparisons, from the parameters alone.
pub(crate) fn negative_cost(
    cost: &mut CommCounter,
    carry: Carry,
    count: u64,
    width: usize,
    threshold: usize,
) -> Result<(), MpcError> {
    let times = |k: u64| {
        k.checked_mul(count)
            .ok_or_else(|| MpcError::Protocol("comparison cost: the count is too large".into()))
    };
    let layout = MaskLayout::for_width(width, carry.digit_bits());
    let digits = layout.digits() as u64;
    let signs = u64::from(!layout.has_high_part());
    cost.record_deals(times(layout.sharings())?)?;
    cost.record_parallel_round(count, 0, threshold)?;
    match carry {
        Carry::Tree => {
            let mut nodes = digits;
            while nodes > 1 {
                // Two products per pair; the last node of a layer needs no equality.
                let products = nodes / 2 * 2 - u64::from(nodes.is_multiple_of(2));
                cost.record_parallel_round(0, times(products)?, threshold)?;
                nodes = nodes.div_ceil(2);
            }
            cost.record_parallel_round(0, times(signs)?, threshold)?;
        }
        Carry::Lookup => {
            // Digit i, counted from 1, has i − 1 digits above it. One digit above needs no
            // opening.
            let tested = 2..digits;
            cost.record_deals(times(tested.clone().sum())?)?;
            cost.record_parallel_round(
                times(tested.count() as u64)?,
                times(signs * digits)?,
                threshold,
            )?;
            cost.record_parallel_round(0, times(u64::from(digits > 1))?, threshold)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARRIES: [Carry; 2] = [Carry::Tree, Carry::Lookup];

    fn backend(n: usize) -> ShamirBackend {
        ShamirBackend::new_seeded(n, 0x10_4007).unwrap()
    }

    fn open(session: &Session<'_>, bits: &[Sharing]) -> Vec<u64> {
        bits.iter()
            .map(|bit| session.backend.reconstruct(bit).unwrap().value())
            .collect()
    }

    /// Runs `a > b` for every pair and compares with the plaintext.
    fn check_pairs(n: usize, carry: Carry, width: usize, pairs: &[(u64, u64)]) {
        let backend = backend(n);
        let mut session = Session::new(&backend).unwrap();
        let differences: Vec<Sharing> = pairs
            .iter()
            .map(|&(a, b)| session.dealer.share(Fp::new(b).sub(Fp::new(a))))
            .collect();
        let bits = session.negative(carry, &differences, width).unwrap();
        let expected: Vec<u64> = pairs.iter().map(|(a, b)| u64::from(a > b)).collect();
        assert_eq!(
            open(&session, &bits),
            expected,
            "n = {n}, {carry:?}, width {width}, pairs {pairs:?}"
        );
    }

    #[test]
    fn every_pair_at_small_widths_agrees_with_the_plaintext() {
        for n in [3, 5] {
            for carry in CARRIES {
                for width in 1..=5 {
                    let values = 0..1u64 << width;
                    let pairs: Vec<_> = values
                        .clone()
                        .flat_map(|a| values.clone().map(move |b| (a, b)))
                        .collect();
                    check_pairs(n, carry, width, &pairs);
                }
            }
        }
    }

    #[test]
    fn boundaries_and_random_pairs_agree_with_the_plaintext_at_every_width() {
        let mut random = ShamirBackend::new_seeded(3, 99).unwrap().dealer();
        for n in [3, 5] {
            for carry in CARRIES {
                for width in 1..=60 {
                    let max = (1u64 << width) - 1;
                    let edges = [0, 1, max / 2, max / 2 + 1, max - 1, max];
                    let mut pairs: Vec<_> = edges
                        .iter()
                        .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
                        .collect();
                    for _ in 0..if width == 60 { 200 } else { 4 } {
                        let a = random.draw_fp().value() & max;
                        pairs.push((a, random.draw_fp().value() & max));
                        // Close pairs differ only in low digits.
                        pairs.push((a, a ^ (random.draw_fp().value() & 7 & max)));
                    }
                    check_pairs(n, carry, width, &pairs);
                }
            }
        }
    }

    /// The range check of a threshold verdict relies on this for values anywhere in the field.
    #[test]
    fn at_full_width_the_result_is_the_upper_half_of_the_field() {
        let half = 1u64 << 60;
        for n in [3, 5] {
            let backend = backend(n);
            for carry in CARRIES {
                let mut session = Session::new(&backend).unwrap();
                let values = [0, 1, half - 1, half, half + 1, P - 1];
                let shared: Vec<_> = values
                    .iter()
                    .map(|&d| session.dealer.share(Fp::new(d)))
                    .collect();
                let bits = session.negative(carry, &shared, 60).unwrap();
                assert_eq!(open(&session, &bits), [0, 0, 0, 1, 1, 1]);
            }
        }
    }

    /// Every opened value against every mask, for several digit counts, with both signs.
    #[test]
    fn the_carry_is_right_for_every_opening_and_every_mask() {
        let backend = backend(3);
        for (low_bits, digit_bits) in [(5, 1), (6, 2), (5, 3), (6, 4), (3, 4)] {
            let layout = MaskLayout {
                bound: 1 << low_bits,
                low_bits,
                digit_bits,
            };
            for carry in CARRIES {
                for sign in [None, Some(Fp::one()), Some(Fp::one().neg())] {
                    let mut session = Session::new(&backend).unwrap();
                    let mut instances = Vec::new();
                    let mut expected = Vec::new();
                    for r in 0..1 << low_bits {
                        let mask = session.share_mask(layout, r).unwrap();
                        for c in 0..1 << low_bits {
                            instances.push(Digits {
                                tests: mask.compare_digits(c).unwrap(),
                                sign: sign.map(|s| session.dealer.share(s)),
                            });
                            let carry = Fp::new(u64::from(c < r));
                            expected.push(sign.map_or(carry, |s| s.mul(carry)).value());
                        }
                    }
                    let carries = session.carries(carry, instances).unwrap();
                    assert_eq!(
                        open(&session, &carries),
                        expected,
                        "{layout:?} {carry:?} {sign:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_mask_is_shared_consistently() {
        let backend = backend(5);
        for (width, digit_bits) in [(1, 3), (7, 3), (20, 4), (60, 3), (60, 4)] {
            let layout = MaskLayout::for_width(width, digit_bits);
            for r in [0, 1, layout.bound / 3, layout.bound - 1] {
                let mut session = Session::new(&backend).unwrap();
                let mask = session.share_mask(layout, r).unwrap();
                let value = |s: &Sharing| backend.reconstruct(s).unwrap().value();
                assert_eq!(value(&mask.value), r);
                assert_eq!(value(&mask.low_bit().unwrap()), r & 1);
                assert_eq!(
                    mask.high.as_ref().map(value),
                    (width <= NARROW_WIDTH_BITS).then(|| r >> width)
                );
            }
        }
    }

    /// The bounds that the module docs state for the narrow mask.
    #[test]
    fn the_narrow_mask_never_wraps_and_keeps_its_distance() {
        for width in 1..=NARROW_WIDTH_BITS {
            let layout = MaskLayout::for_width(width, LOOKUP_DIGIT_BITS);
            assert!(layout.has_high_part());
            assert_eq!(layout.bound % (1 << width), 0);
            let largest = (1u64 << (width + 1)) - 1;
            assert!(largest + (layout.bound - 1) < P, "width {width}");
            // (2^(k+1) − 2) / bound ≤ 2^−(60 − k).
            let shift = u128::from(largest - 1);
            assert!(
                shift << (60 - width) <= u128::from(layout.bound),
                "width {width}"
            );
        }
        assert_eq!(MaskLayout::for_width(NARROW_WIDTH_BITS + 1, 4).bound, P);
    }

    /// Two openings under one mask would show the difference of the secrets.
    #[test]
    fn every_opening_has_a_mask_of_its_own() {
        for carry in CARRIES {
            for width in [12, 60] {
                let backend = backend(3);
                let mut session = Session::new(&backend).unwrap();
                let same = session.dealer.share(Fp::new(5));
                session.negative(carry, &vec![same; 20], width).unwrap();
                let mut opened: Vec<u64> = session.opened.iter().map(|v| v.value()).collect();
                let count = opened.len();
                assert!(count >= 20);
                opened.sort_unstable();
                opened.dedup();
                assert_eq!(opened.len(), count, "{carry:?} {width}");
            }
        }
    }

    /// Runs `protocol` for the same secrets many times. Each opened value must have a mask over
    /// the whole field, so every bit of it is 1 in about half of the runs, and no value repeats.
    fn check_openings(what: &str, protocol: impl Fn(&mut Session<'_>)) {
        const RUNS: usize = 1000;
        let backend = backend(3);
        let mut session = Session::new(&backend).unwrap();
        let mut opened: Vec<Vec<u64>> = Vec::new();
        for _ in 0..RUNS {
            session.opened.clear();
            protocol(&mut session);
            opened.resize(session.opened.len(), Vec::new());
            for (values, value) in opened.iter_mut().zip(&session.opened) {
                values.push(value.value());
            }
        }
        assert!(!opened.is_empty());
        for (i, values) in opened.iter_mut().enumerate() {
            for bit in 0..FIELD_BITS {
                let ones = values.iter().filter(|v| *v >> bit & 1 == 1).count();
                // The standard deviation is 16.
                assert!(
                    ones.abs_diff(RUNS / 2) < 100,
                    "{what}: opening {i}, bit {bit}: {ones} of {RUNS}"
                );
            }
            values.sort_unstable();
            values.dedup();
            assert_eq!(values.len(), RUNS, "{what}: opening {i} repeats");
        }
    }

    #[test]
    fn every_opening_is_spread_over_the_whole_field() {
        for carry in CARRIES {
            for width in [4, 12, 20, 21, 60] {
                check_openings(&format!("{carry:?}, width {width}"), |session| {
                    let difference = session.dealer.share(Fp::new(5));
                    session.negative(carry, &[difference], width).unwrap();
                });
            }
        }
        for value in [0, 5] {
            check_openings(&format!("equality with {value}"), |session| {
                let shared = session.dealer.share(Fp::new(value));
                session.all_zero(&[vec![shared]]).unwrap();
            });
        }
        check_openings("class indicators", |session| {
            let shared = session.dealer.share(Fp::new(5));
            session
                .class_indicators(&[&shared, &shared], &[0, 1, 0, 1, 0, 1, 0], 2)
                .unwrap();
        });
    }

    #[test]
    fn equality_tests_do_not_share_a_mask() {
        let backend = backend(3);
        let mut session = Session::new(&backend).unwrap();
        let same = session.dealer.share(Fp::new(5));
        let groups = vec![vec![same.clone(), same.clone()], vec![same]];
        session.all_zero(&groups).unwrap();
        session.all_zero(&groups).unwrap();
        let mut opened: Vec<u64> = session.opened.iter().map(|v| v.value()).collect();
        // Three masked values and two counts, twice.
        assert_eq!(opened.len(), 10);
        opened.sort_unstable();
        opened.dedup();
        assert_eq!(opened.len(), 10);
    }

    /// What the module docs say about operands that are too large for the declared width.
    #[test]
    fn an_operand_above_a_narrow_width_does_not_give_a_bit() {
        let backend = backend(3);
        for carry in CARRIES {
            let mut session = Session::new(&backend).unwrap();
            let difference = session.dealer.share(Fp::new(100).neg());
            let result = session.negative(carry, &[difference], 4).unwrap();
            // 1 − ⌊(16 − 100) / 16⌋
            assert_eq!(open(&session, &result), [7]);
            assert!(session.open_bits(&result).is_err());
        }
    }

    #[test]
    fn a_small_count_is_tested_for_zero() {
        for n in [3, 5] {
            let backend = backend(n);
            let mut session = Session::new(&backend).unwrap();
            let mut counts = Vec::new();
            let mut expected = Vec::new();
            for m in 0..=20 {
                for u in 0..=m {
                    counts.push((session.dealer.share(Fp::new(u as u64)), m));
                    expected.push(u64::from(u == 0));
                }
            }
            let (tests, _) = session.zero_tests(&counts, &[]).unwrap();
            assert_eq!(open(&session, &tests), expected);
        }
    }

    #[test]
    fn every_small_integer_is_put_into_its_class() {
        for n in [3, 5] {
            let backend = backend(n);
            for class_of in [&[0, 1][..], &[2, 0, 2, 1, 0], &[0, 0, 0]] {
                let mut session = Session::new(&backend).unwrap();
                let shared: Vec<_> = (0..class_of.len() as u64)
                    .map(|x| session.dealer.share(Fp::new(x)))
                    .collect();
                let values: Vec<&[Share]> = shared.iter().map(Vec::as_slice).collect();
                let found = session.class_indicators(&values, class_of, 3).unwrap();
                for (indicators, &class) in found.iter().zip(class_of) {
                    let mut expected = [0; 3];
                    expected[class] = 1;
                    assert_eq!(open(&session, indicators), expected, "{class_of:?}");
                }
                assert_eq!(session.cost().total_rounds().unwrap(), 1);
                assert_eq!(session.cost().field_elements_opened, class_of.len() as u64);
            }
        }
    }

    #[test]
    fn a_group_is_zero_only_if_every_value_is() {
        let backend = backend(5);
        let mut session = Session::new(&backend).unwrap();
        let groups: [&[u64]; 8] = [
            &[],
            &[0],
            &[1],
            &[P - 1],
            &[0, 0, 0],
            &[0, 0, 1 << 60],
            // They sum to zero in the field.
            &[1, P - 1],
            &[7, 0],
        ];
        let shared: Vec<Vec<_>> = groups
            .iter()
            .map(|g| {
                g.iter()
                    .map(|&v| session.dealer.share(Fp::new(v)))
                    .collect()
            })
            .collect();
        let bits = session.all_zero(&shared).unwrap();
        assert_eq!(open(&session, &bits), [1, 1, 0, 0, 1, 0, 0, 0]);
        assert_eq!(session.cost().total_rounds().unwrap(), 2);
    }

    #[test]
    fn a_verdict_that_is_no_bit_is_refused() {
        let backend = backend(3);
        let mut session = Session::new(&backend).unwrap();
        let two = session.dealer.share(Fp::new(2));
        assert!(session.open_bits(&[two]).is_err());
    }

    /// The formula and the run agree, and the rounds are those of the docs of [`crate::wan`].
    #[test]
    fn a_run_costs_what_the_formula_says_at_every_width() {
        for n in [3, 5] {
            let backend = backend(n);
            for carry in CARRIES {
                for width in 1..=60 {
                    for count in [1, 3] {
                        let mut session = Session::new(&backend).unwrap();
                        let differences = vec![session.dealer.share(Fp::zero()); count];
                        session.negative(carry, &differences, width).unwrap();
                        let mut formula = CommCounter::new(n);
                        negative_cost(
                            &mut formula,
                            carry,
                            count as u64,
                            width,
                            backend.threshold(),
                        )
                        .unwrap();
                        assert_eq!(session.cost(), formula, "{carry:?} width {width}");
                        let rounds = match (carry, width) {
                            (Carry::Tree, 1..=20) => {
                                let digits = width.div_ceil(3);
                                1 + digits.next_power_of_two().trailing_zeros() as u64
                            }
                            (Carry::Tree, _) => 7,
                            (Carry::Lookup, 1..=4) => 1,
                            (Carry::Lookup, 5..=8) => 2,
                            (Carry::Lookup, _) => 3,
                        };
                        assert_eq!(formula.total_rounds().unwrap(), rounds, "width {width}");
                    }
                }
            }
        }
    }
}
