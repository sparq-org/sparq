//! A noised output size for hidden joins, with a privacy budget per relying party.
//!
//! [`crate::oblivious_join::oblivious_set_output_to_recipient`] always releases `B` slots,
//! where `B` is a public worst-case bound (all pairs, for a join). That says nothing about the
//! true size `c`, but it is expensive. This module releases a smaller, random number of slots:
//! `c` plus random padding. The number of slots is then related to `c`, and the relation is
//! limited by the usual pair of parameters `(epsilon, delta)`. The idea of resizing a hidden
//! result this way is from Shrinkwrap (Bater et al., PVLDB 12(3), 2018).
//!
//! # What the guarantee is about
//!
//! **Neighbouring inputs.** Two inputs are neighbours when everything public is equal (the
//! number of candidates, the bound, the declared widths) and their true sizes differ by at most
//! the [`sensitivity`](DpParams::sensitivity) `D`. The caller chooses `D`, and it must be at
//! least the largest change that replacing one record can cause. Nothing here checks the value.
//! With a `D` that is too small, the stated `epsilon` and `delta` do not hold.
//!
//! For a join, count every input row that comes from the record, not only one. If a record gives
//! at most `r` rows on one side, and each of them can match at most `m` rows on the other side,
//! then `D = r * m`. If a record gives rows on both sides, add the two products.
//!
//! **What is covered.** The number of slots, as seen by up to `t` compute parties or by anyone
//! who sees only that number. For every set `O` of outcomes and all neighbours,
//! `P[size in O] <= e^epsilon * P'[size in O] + delta`.
//!
//! **What is not covered.**
//!
//! - The recipient. It opens the slots, drops the dummies and so knows `c`. Compute parties
//!   that cooperate with the recipient know it too.
//! - A match bit that was decided in the clear ([`MatchBit::Public`]). Whoever decided the bits
//!   already knows `c`, so such candidates are refused.
//! - A payload width that is derived from the data. It would reveal the length of the longest
//!   row, so the widths must be declared ([`PayloadWidths::declare`]). A row that does not fit
//!   the declaration is still refused, and that refusal is visible.
//! - Running time. The sampler repeats steps until they succeed, so its running time depends on
//!   the values that it draws.
//!
//! The trust model is that of the rest of the crate: an honest majority, semi-honest parties,
//! one process that simulates all of them, and no external review. Nothing checks that a party
//! draws its padding from the right distribution. The random bits come from ChaCha20, so the
//! guarantee also assumes that its output cannot be told from random bits.
//!
//! # Who knows the noise
//!
//! `t + 1` compute parties each draw their own padding, and the released size uses the sum. A
//! group of `t` parties misses at least one of the draws. Subtracting the draws that it knows
//! leaves `c` plus one draw, and one draw alone gives `(epsilon, delta)`. So no group of `t`
//! parties can remove the noise. The price is `t + 1` times as much padding as one trusted
//! drawer would need. With `n < 3` parties `t` is zero, no group is tolerated, and the release
//! is refused.
//!
//! The draws have to be shared before they can be added. Who does this decides who else sees them:
//!
//! - **Entry points without a source argument**, and any entry point that gets the simulated
//!   dealer as its source. The dealer turns each draw into shares, so it sees all of them, as it
//!   sees every other secret. With the opened size it knows `c`. The statement about `t` parties
//!   holds for everyone but the dealer.
//! - **Entry points ending in `_through`, with [`crate::coin_toss::CoinTossRandomness`].** There is
//!   no dealer. Each party shares its own padding, and only this party knows it. The shares that
//!   any `t` others receive have the same distribution whatever the padding is. The parties learn
//!   the released size and their own draws, and the relying party learns the rows.
//!
//! In both cases one process plays all the parties and so holds every value. The second case
//! describes what each party would see if it ran its own part over the channels that
//! [`crate::coin_toss`] assumes: private and authenticated, with an authenticated broadcast.
//!
//! # A party that deviates
//!
//! The guarantee is for parties that follow the protocol. With the coin-toss source, this is what
//! changes when up to `t` of them do not:
//!
//! - **It chooses its padding instead of drawing it.** Nothing detects this. It does not weaken the
//!   guarantee, because that rests on the draw of one honest party alone. It can make the released
//!   size larger or smaller, within the `2k` slots of each party.
//! - **It shares a padding value that is not a bit.** The `_through` entry points check a proof from
//!   each party that its padding values are bits. The proof shows nothing else about them. A wrong
//!   value passes with a probability of at most `2^-51`. Otherwise the release stops
//!   before the size is opened, and the error names the party.
//! - **It stops the run.** Any party can do this at any time. The release stays charged.
//! - **It sends wrong values in any other step**, such as a multiplication or the shuffle. Nothing
//!   detects this in general, and then neither the guarantee nor the rows can be relied on.
//!
//! # One draw
//!
//! Let `a = e^(-epsilon / D)`. A discrete Laplace value `Z` has `P[Z = z]` proportional to
//! `a^|z|`. We draw `Z` again until `|Z| <= k`, and the padding is `k + Z`, a number from `0` to
//! `2k`. It is never negative, so no row is ever dropped. `k` is the [`shift`](DpParams::shift).
//!
//! `Z` is drawn with Algorithms 1 and 2 of Canonne, Kamath and Steinke, "The Discrete Gaussian
//! for Differential Privacy" (NeurIPS 2020, arXiv 2004.00010v6). They use only integers and
//! uniform random integers, and their output has exactly the stated distribution. There is no
//! floating point and no rounded probability in the sampler.
//!
//! # Where delta comes from
//!
//! Take neighbours with sizes `c` and `c + d`, `0 < d <= D <= k`. A released size that both can
//! produce has two probabilities whose ratio is at most `a^(-d) <= e^epsilon`. Those sizes add
//! nothing to `delta`. The `d` smallest sizes that `c` can produce are impossible for `c + d`,
//! so all of their probability counts. It is largest for `d = D`:
//!
//! ```text
//! delta(k) = sum(a^(k-i) for i in 0..D) / sum(a^|z| for z in -k..=k)
//!          = a^(k-D+1) * (1 - e^(-epsilon)) / (1 + a - 2 a^(k+1))
//! ```
//!
//! The other direction is the mirror image and gives the same number. [`DpParams::new`] looks
//! for the smallest `k >= D` whose `delta(k)` is at most the requested `delta`. It bounds the
//! powers of `a` with integers that are rounded in the safe direction.
//!
//! The same formula gives the number of times that `Z` is drawn for one padding. The average is
//! `1 + 2 delta(k) / (e^epsilon - 1)`, which is below `1 + 2 delta / epsilon`. A `delta` far above
//! `epsilon` would make the sampler run practically forever, so [`DpParams::new`] refuses a
//! `delta` above `epsilon`. The average is then below 3.
//!
//! **Clamping.** The size that is released is `min(c + padding, B)`. This is computed from the
//! noised size and the public `B` alone, so it is post-processing and adds nothing to
//! `epsilon` or `delta`. The parties do open `c + padding` itself, before the clamp.
//!
//! # The budget
//!
//! [`BudgetLedger`] holds an account for each relying party, the party that asks for the
//! release and receives the rows. In the usual account, charges add up (basic composition):
//! `epsilon` with `epsilon`, `delta` with `delta`. A charge that would exceed the budget is refused
//! before any noise is drawn. A charge is recorded before the protocol starts, so a release that
//! fails halfway stays charged.
//!
//! An account can instead be opened for a number of releases that is fixed in advance, all with the
//! same limits on `epsilon` and `delta` ([`BudgetLedger::open_fixed_account`]). The optimal
//! composition theorem then gives a smaller total, so the same budget can allow more releases.
//! [`FixedReleases`] states the bound and its conditions.
//!
//! The plan of a release is public, and the relying party knows the exact rows of earlier
//! releases. A bound, `epsilon` or `sensitivity` that is chosen from those rows can show their
//! number to the compute parties. No budget covers that. Choose each plan before the rows arrive,
//! or only from public values and earlier released sizes.
//!
//! Each account limits what the releases for one relying party reveal. A compute party that
//! takes part in releases for several relying parties sees all of them, and its limit is the sum
//! over those accounts. The ledger lives in memory only. A caller that needs the budget to
//! survive a restart has to store it.

mod composition;
mod ledger;
mod noise;
mod output;
mod padding;

pub use composition::{FixedReleases, MAX_FIXED_RELEASES};
pub use ledger::{BudgetAccount, BudgetLedger};
pub use noise::{DpParams, Ratio, MAX_NOISE_SHIFT};
pub use output::{
    dp_join_output, dp_join_output_through, dp_set_output_to_recipient,
    dp_set_output_to_recipient_through, DpOutputCost, DpRelease,
};
pub use padding::BitProofCost;

#[cfg(doc)]
use crate::oblivious_join::{MatchBit, PayloadWidths};
