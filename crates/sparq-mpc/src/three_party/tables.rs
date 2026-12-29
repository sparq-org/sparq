//! Zero tests and thresholds in three rounds, with tables that are used once.
//!
//! Roles rotate over thirds or whole fact tables. The dealer keeps a summand s.
//! First and second exchange theirs to get t. Addition is either XOR
//! (exclusive or) or field addition. In each exchange a fresh mask shared
//! with the dealer hides the sender's summand from its peer. The three
//! masks cancel in the sum. This also hides each factor and each amount.
//!
//! Each dealer message gives first one share. Independent random shares
//! from the dealer's seed with second hide the bit planes, lookup tables,
//! products of factors, amount bits and all field products. First and
//! second know only their own random shifts. Thus the positions they
//! open in round two are uniform. In round three they mask their lookup
//! bits with separate fresh bits to keep the match hidden. For a public
//! result they instead use the same fresh bit unknown to the dealer.
//! It cancels and the dealer sees only a random split of the answer.
//!
//! For amounts the top bits in round two each have a fresh pad rho.
//! In round three the amount has a fresh additive mask mu. Each side
//! knows only its own pad and share of mu. Auxiliary products of these
//! masks are independently shared, so they give no extra information.
//! Unused packing bits are zero or independent random bits. These
//! arguments assume one semi-honest computing party observes the run.
//!
//! Row products use two summands. Each side masks each factor with
//! fresh randomness shared with the dealer, unknown to the other side.
//! The dealer sees neither message. Every product of masks it sends
//! to Q has a fresh random share known only to P and the dealer.
//! This includes the single sum sent for an ungrouped block.

use std::ops::Range;

use rayon::prelude::*;

use super::math::{add, binary_mul, mul, reduce, sub, Stream, CHUNK, MASK, P};
use super::party::{thirds, Heard, Party, Roles, Round};
use super::plan::{factors, share_words, Batch};
use super::store;
use crate::partial::MpcError;

/// Bits of a field element.
const PLACES: usize = 61;
/// Bits of a number modulo 64.
const PLANES: usize = 6;
/// Numbers below 64 that are packed in one word.
const PACKED: usize = 10;
/// Fewest rows that are worth a task of their own.
const GRAIN: usize = CHUNK / 8;

/// Shares, modulo 64, of the 64 bits of a word. Word `k` has bit `k` of each share.
type Planes = [u64; PLANES];

/// The second share of the bits of `word`, if `random` is the first.
fn other_share(word: u64, random: &[u64]) -> Planes {
    let mut borrow = 0;
    std::array::from_fn(|k| {
        let (from, minus) = (if k == 0 { word } else { 0 }, random[k]);
        let out = from ^ minus ^ borrow;
        borrow = (!from & (minus | borrow)) | (minus & borrow);
        out
    })
}

/// The number at place `i` of ten, packed in a word.
fn unpack(words: &[u64], i: usize) -> u64 {
    words[i / PACKED] >> (PLANES * (i % PACKED)) & 63
}

/// The bits of some rows, 64 to a word.
fn pack_bits(rows: usize, bit: impl Fn(usize) -> u64) -> Vec<u64> {
    (0..rows)
        .step_by(64)
        .map(|start| (start..rows.min(start + 64)).fold(0, |w, row| w | bit(row) << (row - start)))
        .collect()
}

/// What the first or the second party of a range has.
struct Side {
    range: Range<usize>,
    first: bool,
    /// From the dealer or a seed, for each row.
    tables: Vec<u64>,
    /// Its summands of the places `r`, from a seed.
    places: Vec<u64>,
    /// Its own summands, and later the sums `t`.
    value: Vec<u64>,
    /// What it sends to open the places in the tables.
    counts: Vec<u64>,
}

impl Side {
    /// Adds the summands of the other side.
    fn complete(&mut self, others: &[u64], kind: Kind) {
        self.value.iter_mut().zip(others).for_each(|(v, &o)| {
            *v = match kind {
                Kind::Field => add(*v, o),
                Kind::Xor => *v ^ o,
            }
        });
    }

    /// Computes `width` words for each row from its number `t`, its tables and its places.
    fn count(
        &mut self,
        [tables, places, width]: [usize; 3],
        f: impl Fn(u64, &[u64], &[u64], &mut [u64]) + Sync,
    ) {
        self.counts = vec![0; width * self.range.len()];
        self.counts
            .par_chunks_mut(width)
            .with_min_len(GRAIN)
            .enumerate()
            .for_each(|(i, out)| {
                let (table, place) = (&self.tables[i * tables..], &self.places[i * places..]);
                f(self.value[i], &table[..tables], &place[..places], out);
            });
    }
}

impl Party {
    /// The two sides of a step with roles, with `tables` and `places` random words for each row. Also
    /// returns what the dealer has of them: the tables and places of the second party, and the
    /// places of the first.
    fn sides(
        &mut self,
        roles: &Roles,
        summand: &[u64],
        [tables, places]: [usize; 2],
    ) -> ([Side; 2], [Vec<u64>; 3]) {
        let (dealt, first, second) = (roles.dealer.len(), &roles.first, &roles.second);
        // Both parties that have a seed use it in the same order: first for the range of which one
        // of them is the second party, then for the range of which the other is the first party.
        let dealt_tables = self.own.bits(tables * dealt);
        let dealt_second = self.own.bits(places * dealt);
        let second_tables = self.after.bits(tables * second.len());
        let second_places = self.after.bits(places * second.len());
        let dealt_first = self.after.bits(places * dealt);
        let first_places = self.own.bits(places * first.len());
        let side = |range: &Range<usize>, first, tables, places| Side {
            range: range.clone(),
            first,
            tables,
            places,
            value: summand[range.clone()].to_vec(),
            counts: vec![],
        };
        (
            [
                side(first, true, vec![], first_places),
                side(second, false, second_tables, second_places),
            ],
            [dealt_tables, dealt_second, dealt_first],
        )
    }

    /// The first and the second party tell each other their summands.
    fn tell_summands([first, second]: &[Side; 2], round: &mut Round) {
        round.to_next.extend_from_slice(&first.value);
        round.to_previous.extend_from_slice(&second.value);
        round.from_next += first.range.len();
        round.from_previous += second.range.len();
    }

    /// The first and the second party open the places in the tables.
    fn tell_counts([first, second]: &[Side; 2], round: &mut Round) {
        round.to_next.extend_from_slice(&first.counts);
        round.to_previous.extend_from_slice(&second.counts);
        round.from_next += first.counts.len();
        round.from_previous += second.counts.len();
    }
}

/// What combines the three summands of a zero test.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Field,
    Xor,
}

/// One zero test for each row.
pub(crate) struct ZeroTests {
    kind: Kind,
    rows: usize,
    roles: Roles,
    /// For the rows of the dealer: a random bit `c`. The other two get the result XOR `c`.
    mask: Vec<u64>,
    /// The share of `c` as a number at the first and at the second party.
    numbers: [Vec<u64>; 2],
    sides: [Side; 2],
    /// The result XOR `c`, one word for each row.
    hidden: [Vec<u64>; 2],
}

/// The tables of a zero test: shares of bits, and one word that has a 1 at one place.
const ZERO_TABLES: usize = PLANES + 1;

impl Party {
    /// Starts a zero test of the sum of each row. A test takes three rounds: call
    /// [`ZeroTests::count`] with the answer to the first, [`ZeroTests::look_up`] or
    /// [`ZeroTests::start_open`] with that to the second, and [`ZeroTests::finish`] or
    /// [`OpenBits::finish`] with that to the third.
    pub(crate) fn start_zero_tests(
        &mut self,
        mut summand: Vec<u64>,
        kind: Kind,
        ranges: [Range<usize>; 3],
        round: &mut Round,
    ) -> ZeroTests {
        match kind {
            Kind::Field => self.hide(&mut summand),
            Kind::Xor => self.hide_xor(&mut summand, MASK),
        }
        let roles = self.roles(ranges);
        let (sides, [tables, of_second, of_first]) = self.sides(&roles, &summand, [ZERO_TABLES, 1]);
        let hidden_numbers = self.own.field(roles.dealer.len());
        let second_numbers = self.after.field(roles.second.len());

        let mask: Vec<u64> = of_first
            .iter()
            .zip(&of_second)
            .map(|(a, b)| (a ^ b) >> 63)
            .collect();
        let mut message = vec![0; ZERO_TABLES * roles.dealer.len()];
        message
            .par_chunks_mut(ZERO_TABLES)
            .with_min_len(GRAIN)
            .enumerate()
            .for_each(|(i, out)| {
                let random = &tables[i * ZERO_TABLES..][..ZERO_TABLES];
                let s = summand[roles.dealer.start + i];
                let target = match kind {
                    Kind::Field => sub(0, s),
                    Kind::Xor => s,
                };
                out[..PLANES].copy_from_slice(&other_share(target, random));
                let place = of_first[i].wrapping_add(of_second[i]) & 63;
                out[PLANES] = random[PLANES] ^ 1 << place;
            });
        round.to_next.append(&mut message);
        round
            .to_next
            .extend(mask.iter().zip(&hidden_numbers).map(|(&c, &h)| sub(c, h)));
        round.from_previous += (ZERO_TABLES + 1) * roles.first.len();
        Party::tell_summands(&sides, round);
        ZeroTests {
            kind,
            rows: summand.len(),
            roles,
            mask,
            numbers: [vec![], second_numbers],
            sides,
            hidden: [vec![], vec![]],
        }
    }

    /// The dealer tells the first party its part of `c · v`, for `columns` values `v` in each row.
    /// `value(column, row)` is this party's two parts of a value.
    pub(crate) fn start_choice(
        &mut self,
        tests: &ZeroTests,
        columns: usize,
        value: impl Fn(usize, usize) -> (u64, u64) + Sync,
        round: &mut Round,
    ) -> Choice {
        let rows = tests.roles.dealer.clone();
        let mut message = self.own.field(columns * rows.len());
        let second = self.after.field(columns * tests.roles.second.len());
        message
            .par_iter_mut()
            .with_min_len(CHUNK)
            .enumerate()
            .for_each(|(i, m)| {
                let (column, k) = (i / rows.len(), i % rows.len());
                let (a, b) = value(column, rows.start + k);
                let part = if tests.mask[k] == 1 { add(a, b) } else { 0 };
                *m = sub(part, *m);
            });
        round.to_next.append(&mut message);
        round.from_previous += columns * tests.roles.first.len();
        Choice {
            columns,
            products: [vec![], second],
        }
    }
}

impl ZeroTests {
    /// The second round.
    pub(crate) fn count(&mut self, heard: &mut Heard, round: &mut Round) {
        let [first, second] = &mut self.sides;
        first.tables = heard.previous(ZERO_TABLES * first.range.len());
        self.numbers[0] = heard.previous(first.range.len());
        first.complete(&heard.next(first.range.len()), self.kind);
        second.complete(&heard.previous(second.range.len()), self.kind);
        for side in &mut self.sides {
            let first = side.first;
            side.count([ZERO_TABLES, 1, 1], |t, table, place, out| {
                // A bit of the target that differs from a 0 of `t` counts as it is, and one that differs
                // from a 1 as 1 minus itself.
                let start = if first { t.count_ones() } else { 0 };
                let differ = (0..PLANES).fold(start, |sum, k| {
                    let (zeros, ones) = ((table[k] & !t).count_ones(), (table[k] & t).count_ones());
                    sum.wrapping_add(zeros.wrapping_sub(ones) << k)
                });
                out[0] = u64::from(differ).wrapping_add(place[0]) & 63;
            });
            // Ten rows share a word.
            side.counts = side
                .counts
                .par_chunks(PACKED)
                .with_min_len(GRAIN)
                .map(|c| c.iter().rev().fold(0, |w, &c| w << PLANES | c))
                .collect();
        }
        Party::tell_counts(&self.sides, round);
    }

    /// The shares of the results, one word for each row of a side.
    fn shares(&self, heard: &mut Heard) -> [Vec<u64>; 2] {
        let [first, second] = &self.sides;
        let others = [
            heard.next(first.counts.len()),
            heard.previous(second.counts.len()),
        ];
        [(first, &others[0]), (second, &others[1])].map(|(side, others)| {
            (0..side.range.len())
                .into_par_iter()
                .with_min_len(CHUNK)
                .map(|i| {
                    let place = (unpack(&side.counts, i) + unpack(others, i)) & 63;
                    side.tables[i * ZERO_TABLES + PLANES] >> place & 1
                })
                .collect()
        })
    }

    /// The third round, for a result that stays hidden.
    pub(crate) fn look_up(&mut self, heard: &mut Heard, round: &mut Round) {
        self.hidden = self.shares(heard);
        for (bits, side) in self.hidden.iter_mut().zip(&self.sides) {
            bits.iter_mut()
                .zip(&side.places)
                .for_each(|(bit, place)| *bit ^= place >> 63);
        }
        let [first, second] = &self.hidden;
        round
            .to_next
            .extend(pack_bits(first.len(), |row| first[row]));
        round
            .to_previous
            .extend(pack_bits(second.len(), |row| second[row]));
        round.from_next += first.len().div_ceil(64);
        round.from_previous += second.len().div_ceil(64);
    }

    /// Ends the third round. For absence both sides complement the masked
    /// result of the lookup. Its mask and every later formula stay the same.
    pub(crate) fn finish(&mut self, heard: &mut Heard, absent: bool) {
        let [first, second] = &mut self.hidden;
        let others = [
            heard.next(first.len().div_ceil(64)),
            heard.previous(second.len().div_ceil(64)),
        ];
        for (bits, others) in [first, second].into_iter().zip(&others) {
            for (row, bit) in bits.iter_mut().enumerate() {
                *bit ^= (others[row / 64] >> (row % 64) & 1) ^ u64::from(absent);
            }
        }
    }

    /// The third round, for a result that everybody may know.
    pub(crate) fn start_open(
        &self,
        party: &mut Party,
        heard: &mut Heard,
        round: &mut Round,
    ) -> OpenBits {
        let shares = self.shares(heard);
        party.start_open_bits(&self.roles, &shares, round)
    }

    /// This party's summand of the result of each row, as a number 0 or 1.
    pub(crate) fn results(&self) -> Vec<u64> {
        let mut out = vec![0; self.rows];
        for (side, s) in self.sides.iter().enumerate() {
            let one = u64::from(side == 0);
            out[s.range.clone()]
                .par_iter_mut()
                .with_min_len(CHUNK)
                .enumerate()
                .for_each(|(i, w)| {
                    *w = select(self.hidden[side][i], one, self.numbers[side][i]);
                });
        }
        out
    }

    /// This party's summand of the sum over all rows of `result · value`, for each column.
    pub(crate) fn chosen_sums(
        &self,
        choice: &Choice,
        value: impl Fn(usize, usize) -> (u64, u64) + Sync,
    ) -> Vec<u64> {
        (0..choice.columns)
            .map(|column| {
                (0..2).fold(0, |sum, side| {
                    let rows = (0..self.sides[side].range.len()).into_par_iter();
                    let part = rows
                        .with_min_len(CHUNK)
                        .map(|i| self.chosen(choice, side, column, i, &value))
                        .reduce(|| 0, add);
                    add(sum, part)
                })
            })
            .collect()
    }

    /// The summand of `result · v` that a side has at its row `i`.
    #[inline(always)]
    fn chosen(
        &self,
        choice: &Choice,
        side: usize,
        column: usize,
        i: usize,
        value: &impl Fn(usize, usize) -> (u64, u64),
    ) -> u64 {
        let range = &self.sides[side].range;
        let (a, b) = value(column, range.start + i);
        // The first party has one part alone and one part that the second party has too.
        let (common, mine) = if side == 0 { (b, add(a, b)) } else { (a, b) };
        // A summand of c · v. Both have a summand of `c` and know the common part.
        let masked = add(
            choice.products[side][column * range.len() + i],
            mul(self.numbers[side][i], common),
        );
        // The result is `hidden ⊕ c`.
        select(self.hidden[side][i], mine, masked)
    }
}

/// Products of the bits `c` of a [`ZeroTests`] with shared values.
pub(crate) struct Choice {
    columns: usize,
    products: [Vec<u64>; 2],
}

impl Choice {
    pub(crate) fn finish(&mut self, tests: &ZeroTests, heard: &mut Heard) {
        self.products[0] = heard.previous(self.columns * tests.roles.first.len());
    }
}

/// Bits that are being made public.
pub(crate) struct OpenBits {
    rows: usize,
    roles: Roles,
    shares: [Vec<u64>; 2],
}

impl Party {
    /// Opens the XOR of the shares of the first and the second party. The dealer may know the
    /// tables, so it must not see a share: both add a random bit that only these two know.
    fn start_open_bits(
        &mut self,
        roles: &Roles,
        [first, second]: &[Vec<u64>; 2],
        round: &mut Round,
    ) -> OpenBits {
        let second_random = self.own.bits(second.len().div_ceil(64));
        let first_random = self.after.bits(first.len().div_ceil(64));
        let hidden = |shares: &[u64], random: &[u64]| {
            pack_bits(shares.len(), |row| {
                shares[row] ^ random[row / 64] >> (row % 64) & 1
            })
        };
        let shares = [hidden(first, &first_random), hidden(second, &second_random)];
        for message in [&mut round.to_next, &mut round.to_previous] {
            message.extend(shares.iter().flatten());
        }
        let dealt = roles.dealer.len().div_ceil(64);
        round.from_next += dealt + shares[0].len();
        round.from_previous += shares[1].len() + dealt;
        OpenBits {
            rows: roles.dealer.len() + first.len() + second.len(),
            roles: roles.clone(),
            shares,
        }
    }
}

impl OpenBits {
    pub(crate) fn finish(self, heard: &mut Heard) -> Vec<bool> {
        let [first, second] = self.shares;
        let dealt = self.roles.dealer.len().div_ceil(64);
        let dealer = [heard.next(dealt), heard.next(first.len())];
        let [dealer_first, of_first] = dealer;
        let (of_second, dealer_second) = (heard.previous(second.len()), heard.previous(dealt));
        let mut out = vec![false; self.rows];
        for (range, x, y) in [
            (self.roles.dealer, dealer_first, dealer_second),
            (self.roles.first, first, of_first),
            (self.roles.second, second, of_second),
        ] {
            for (row, bit) in out[range].iter_mut().enumerate() {
                *bit = (x[row / 64] ^ y[row / 64]) >> (row % 64) & 1 == 1;
            }
        }
        out
    }
}

/// The table for the place with `above` higher places: its number of bits and where it starts. The
/// number to look up is at most `above + 1`.
const LAYOUT: [(u64, usize); PLACES] = {
    let mut out = [(0, 0); PLACES];
    let (mut above, mut start) = (PLACES, 0);
    while above > 0 {
        above -= 1;
        let bits = (above + 2).next_power_of_two();
        out[above] = (bits as u64, start);
        start += bits;
    }
    out
};
/// Words of the tables of all places.
const PLACE_TABLES: usize = (LAYOUT[0].1 + 2).div_ceil(64);
/// Words of a packed number for each place.
const COUNTS: usize = PLACES.div_ceil(PACKED);
/// For one comparison, the shares of the bits of `e` and the tables.
const BAR: usize = PLANES + PLACE_TABLES;

/// For each row, whether a shared number is above a public limit, for everybody to know.
pub(crate) struct Thresholds {
    roles: Roles,
    sides: [Side; 2],
}

impl Party {
    /// Starts to compare the sum of each row with `limit`. Takes three rounds: call
    /// [`Thresholds::count`] with the answer to the first, [`Thresholds::start_open`] with that to
    /// the second and [`OpenBits::finish`] with that to the third.
    pub(crate) fn start_thresholds(
        &mut self,
        mut summand: Vec<u64>,
        limit: u64,
        round: &mut Round,
    ) -> Thresholds {
        self.hide(&mut summand);
        let roles = self.roles(thirds(summand.len()));
        let (sides, [tables, of_second, of_first]) =
            self.sides(&roles, &summand, [2 * BAR, 2 * COUNTS]);
        let mut message = vec![0; 2 * BAR * roles.dealer.len()];
        message
            .par_chunks_mut(2 * BAR)
            .enumerate()
            .for_each(|(i, out)| {
                // The value is s + t or s + t − p. It is above the limit exactly when an odd number
                // of these hold, where the first two are computed modulo p:
                // t > limit − s, t > −1 − s, (limit − s) > (−1 − s).
                let s = summand[roles.dealer.start + i];
                let bars = [sub(limit, s), sub(P - 1, s)];
                for (j, bar) in bars.into_iter().enumerate() {
                    let out = &mut out[j * BAR..][..BAR];
                    let random = &tables[(2 * i + j) * BAR..][..BAR];
                    let places = [&of_first, &of_second].map(|p| &p[(2 * i + j) * COUNTS..]);
                    let (shares, tables) = out.split_at_mut(PLANES);
                    shares.copy_from_slice(&other_share(bar, random));
                    tables.copy_from_slice(&random[PLANES..]);
                    for (above, &(bits, start)) in LAYOUT.iter().enumerate() {
                        let place = unpack(places[0], above) + unpack(places[1], above);
                        let at = start + (place & (bits - 1)) as usize;
                        tables[at / 64] ^= 1 << (at % 64);
                    }
                    if j == 0 && bars[0] > bars[1] {
                        // Turns the first result over: both entries of the smallest table.
                        let at = LAYOUT[0].1;
                        tables[at / 64] ^= 3 << (at % 64);
                    }
                }
            });
        round.to_next.append(&mut message);
        round.from_previous += 2 * BAR * roles.first.len();
        Party::tell_summands(&sides, round);
        Thresholds { roles, sides }
    }
}

impl Thresholds {
    /// The second round.
    pub(crate) fn count(&mut self, heard: &mut Heard, round: &mut Round) {
        let [first, second] = &mut self.sides;
        first.tables = heard.previous(2 * BAR * first.range.len());
        first.complete(&heard.next(first.range.len()), Kind::Field);
        second.complete(&heard.previous(second.range.len()), Kind::Field);
        for side in &mut self.sides {
            let one = u64::from(side.first);
            side.count(
                [2 * BAR, 2 * COUNTS, 2 * COUNTS],
                |t, table, places, out| {
                    for j in 0..2 {
                        let planes = &table[j * BAR..][..PLANES];
                        // How many higher places differ.
                        let mut differ = 0u64;
                        for above in 0..PLACES {
                            let i = PLACES - 1 - above;
                            // Shares of 1 and of the bit of `e`.
                            let bar = (0..PLANES).fold(0, |b, k| b | (planes[k] >> i & 1) << k);
                            let (fails, differs) = if t >> i & 1 == 1 {
                                (bar, one.wrapping_sub(bar))
                            } else {
                                (one, bar)
                            };
                            let number = differ
                                .wrapping_add(fails)
                                .wrapping_add(unpack(&places[j * COUNTS..], above));
                            out[j * COUNTS + above / PACKED] |=
                                (number & 63) << (PLANES * (above % PACKED));
                            differ = differ.wrapping_add(differs);
                        }
                    }
                },
            );
        }
        Party::tell_counts(&self.sides, round);
    }

    /// The third round.
    pub(crate) fn start_open(
        &self,
        party: &mut Party,
        heard: &mut Heard,
        round: &mut Round,
    ) -> OpenBits {
        let [first, second] = &self.sides;
        let others = [
            heard.next(first.counts.len()),
            heard.previous(second.counts.len()),
        ];
        let shares = [(first, &others[0]), (second, &others[1])].map(|(side, others)| {
            (0..side.range.len())
                .into_par_iter()
                .map(|row| {
                    (0..2 * PLACES).fold(0, |bit, k| {
                        let (j, above) = (2 * row + k / PLACES, k % PLACES);
                        let (bits, start) = LAYOUT[above];
                        let count = |counts: &[u64]| unpack(&counts[j * COUNTS..], above);
                        let place = (count(&side.counts) + count(others)) & (bits - 1);
                        let at = start + place as usize;
                        bit ^ side.tables[j * BAR + PLANES + at / 64] >> (at % 64) & 1
                    })
                })
                .collect()
        });
        party.start_open_bits(&self.roles, &shares, round)
    }
}

const FACTORS: usize = 4;

/// A product of up to four XOR sums in each row.
///
/// The first and the second party tell each other their summands, so each factor is `s ⊕ t` with
/// `s` known to the dealer and `t` to the other two. The dealer shares every product of some of its
/// numbers `s`, and the product of the sums is linear in these.
struct Product {
    factors: Vec<Vec<u64>>,
    /// Shares of the products of the second party.
    second: Vec<u64>,
}

impl Party {
    /// The product of the lists of each group, element by element. Everything is a summand, and all
    /// groups go in the same rounds. No group is empty.
    pub(crate) fn multiply_summands(
        &mut self,
        mut groups: Vec<Vec<Vec<u64>>>,
    ) -> Result<Vec<Vec<u64>>, MpcError> {
        while groups.iter().any(|group| group.len() > 1) {
            let mut round = Round::default();
            let mut started = vec![];
            for group in groups {
                let count = group.len();
                let mut inputs = group.into_iter();
                started.push(
                    factors(count)
                        .map(|size| {
                            let factors = inputs.by_ref().take(size).collect();
                            self.start_product(factors, &mut round)
                        })
                        .collect::<Vec<_>>(),
                );
            }
            let mut heard = self.exchange(round)?;
            groups = started
                .into_iter()
                .map(|products| {
                    products
                        .into_iter()
                        .map(|product| self.finish_product(product, &mut heard))
                        .collect()
                })
                .collect();
        }
        Ok(groups.into_iter().flatten().collect())
    }

    fn start_product(&mut self, mut factors: Vec<Vec<u64>>, round: &mut Round) -> Product {
        if factors.len() == 1 {
            let second = vec![];
            return Product { factors, second };
        }
        factors.iter_mut().for_each(|f| self.hide_xor(f, MASK));
        let roles = self.roles(thirds(factors[0].len()));
        let terms = (1 << factors.len()) - 1;
        let mut message = self.own.bits(terms * roles.dealer.len());
        let mut second = self.after.bits(terms * roles.second.len());
        second.iter_mut().for_each(|w| *w &= MASK);
        message
            .par_chunks_mut(terms)
            .with_min_len(GRAIN)
            .enumerate()
            .for_each(|(i, out)| {
                let mut products = [1; 1 << FACTORS];
                for (set, o) in (1..).zip(out) {
                    let factor = &factors[(set as usize).trailing_zeros() as usize];
                    let rest = products[set as usize & (set as usize - 1)];
                    products[set as usize] = binary_mul(rest, factor[roles.dealer.start + i]);
                    *o = products[set as usize] ^ (*o & MASK);
                }
            });
        round.to_next.append(&mut message);
        for factor in &factors {
            round
                .to_next
                .extend_from_slice(&factor[roles.first.clone()]);
            round
                .to_previous
                .extend_from_slice(&factor[roles.second.clone()]);
        }
        round.from_previous += terms * roles.first.len() + factors.len() * roles.second.len();
        round.from_next += factors.len() * roles.first.len();
        Product { factors, second }
    }

    fn finish_product(&self, product: Product, heard: &mut Heard) -> Vec<u64> {
        let Product {
            mut factors,
            second,
        } = product;
        let count = factors.len();
        if count == 1 {
            return factors.pop().expect("there is one");
        }
        let roles = self.roles(thirds(factors[0].len()));
        let terms = (1 << count) - 1;
        let first = heard.previous(terms * roles.first.len());
        let of_second = heard.next(count * roles.first.len());
        let of_first = heard.previous(count * roles.second.len());
        let mut out = vec![0; factors[0].len()];
        for (range, shares, others, one) in [
            (roles.first, first, of_second, 1),
            (roles.second, second, of_first, 0),
        ] {
            let len = range.len();
            out[range.clone()]
                .par_iter_mut()
                .with_min_len(GRAIN)
                .enumerate()
                .for_each(|(i, out)| {
                    // For each set of factors the share of the product of the dealer's numbers.
                    // Each step takes one factor out of the sets.
                    let mut sets = [one; 1 << FACTORS];
                    sets[1..=terms].copy_from_slice(&shares[i * terms..][..terms]);
                    for (f, factor) in factors.iter().enumerate().rev() {
                        let t = factor[range.start + i] ^ others[f * len + i];
                        for set in 0..1 << f {
                            sets[set] = sets[set | 1 << f] ^ binary_mul(sets[set], t);
                        }
                    }
                    *out = sets[0];
                });
        }
        out
    }
}

/// One holder's columns, split over P and Q. The dealer has zero summands.
pub(crate) struct RowFactors {
    pub(crate) dealer: usize,
    pub(crate) weights: Vec<Vec<u64>>,
    pub(crate) values: Vec<Vec<u64>>,
}

/// One product, or two with the same weights and different last factors.
/// A bit set in a subset stands for one factor. No subset uses both
/// the value and the indicator.
struct RowProduct {
    role: usize,
    masked: Vec<Vec<u64>>,
    shares: Vec<Vec<u64>>,
    outputs: usize,
    sum: bool,
    last: bool,
}

impl Party {
    /// Reduce weights in groups of at most four. Only the last level
    /// includes the value and any indicator. All holders share each round.
    pub(crate) fn multiply_rows(
        &mut self,
        mut rows: Vec<RowFactors>,
        sum: bool,
    ) -> Result<Vec<Vec<Vec<u64>>>, MpcError> {
        while rows[0].weights.len() > 3 {
            let mut round = Round::default();
            let mut level = vec![];
            let per = rows[0].weights.len().div_ceil(4);
            for row in &mut rows {
                let count = row.weights.len();
                let mut inputs = std::mem::take(&mut row.weights).into_iter();
                for size in factors(count) {
                    let group = inputs.by_ref().take(size).collect();
                    level.push(self.start_rows(row.dealer, group, 1, None, false, &mut round));
                }
            }
            let mut heard = self.exchange(round)?;
            let mut level = level.into_iter();
            for row in &mut rows {
                row.weights = level
                    .by_ref()
                    .take(per)
                    .flat_map(|p| p.finish(&mut heard))
                    .collect();
            }
        }
        let mut round = Round::default();
        let mut level = vec![];
        let mut block = 0;
        let mut rows = rows.into_iter().peekable();
        while let Some(mut row) = rows.next() {
            let last = rows.peek().is_none_or(|next| next.dealer != row.dealer);
            let outputs = row.values.len();
            row.weights.extend(row.values);
            level.push(self.start_rows(
                row.dealer,
                row.weights,
                outputs,
                sum.then_some(&mut block),
                last,
                &mut round,
            ));
        }
        let mut heard = self.exchange(round)?;
        Ok(level.into_iter().map(|p| p.finish(&mut heard)).collect())
    }

    fn start_rows(
        &mut self,
        dealer: usize,
        mut factors: Vec<Vec<u64>>,
        outputs: usize,
        block: Option<&mut u64>,
        last: bool,
        round: &mut Round,
    ) -> RowProduct {
        let role = (self.id + 3 - dealer) % 3; // dealer, P, Q
        let n = factors[0].len();
        // Each subset contains the shared weights it needs and at most
        // one of the final factors. Their bits are above all weight bits.
        let weights = factors.len() - outputs;
        let mut shares = vec![vec![]; (outputs + 1) << weights];
        for (i, x) in factors.iter_mut().enumerate() {
            let a = &mut shares[1 << i];
            match role {
                0 => {
                    *a = self.after.field(n);
                    for (v, q) in a.iter_mut().zip(self.own.field(n)) {
                        *v = add(*v, q);
                    }
                }
                1 => {
                    *a = self.own.field(n);
                    for (v, &mask) in x.iter_mut().zip(a.iter()) {
                        *v = sub(*v, mask);
                    }
                    round.to_next.extend_from_slice(x);
                    round.from_next += n;
                }
                _ => {
                    *a = self.after.field(n);
                    for (v, &mask) in x.iter_mut().zip(a.iter()) {
                        *v = sub(*v, mask);
                    }
                    round.to_previous.extend_from_slice(x);
                    round.from_previous += n;
                }
            }
        }
        let sum = block.is_some();
        let full = shares.len() - 1;
        for set in 1..=full {
            if set.is_power_of_two() {
                continue;
            }
            let total = sum && set == full;
            let words = if total { usize::from(last) } else { n };
            match role {
                0 => {
                    let rest = set & (set - 1);
                    let products = shares[rest]
                        .iter()
                        .zip(&shares[set - rest])
                        .map(|(&x, &y)| mul(x, y));
                    if total {
                        let acc = block.expect("ungrouped sum");
                        *acc = products.fold(*acc, add);
                        if last {
                            round.to_previous.push(sub(*acc, self.after.field(1)[0]));
                            *acc = 0;
                        }
                        break;
                    }
                    let product: Vec<_> = products.collect();
                    round.to_previous.extend(
                        product
                            .iter()
                            .zip(self.after.field(n))
                            .map(|(&x, p)| sub(x, p)),
                    );
                    shares[set] = product;
                }
                1 => {
                    if words > 0 {
                        shares[set] = self.own.field(words);
                    }
                }
                _ => round.from_next += words,
            }
        }
        if role == 0 {
            shares.clear();
        }
        RowProduct {
            role,
            masked: factors,
            shares,
            outputs,
            sum,
            last,
        }
    }
}

impl RowProduct {
    fn finish(mut self, heard: &mut Heard) -> Vec<Vec<u64>> {
        let n = self.masked[0].len();
        if self.role == 0 {
            return vec![vec![0; if self.sum { 1 } else { n }]; self.outputs];
        }
        for x in &mut self.masked {
            let peer = if self.role == 1 {
                heard.next(n)
            } else {
                heard.previous(n)
            };
            for (v, other) in x.iter_mut().zip(peer) {
                *v = add(*v, other);
            }
        }
        let weights = self.masked.len() - self.outputs;
        let common = (1 << weights) - 1;
        let end = self.shares.len();
        if self.role == 2 {
            for set in 1usize..end {
                if !set.is_power_of_two() {
                    let words = if self.sum && set == end - 1 {
                        usize::from(self.last)
                    } else {
                        n
                    };
                    self.shares[set] = heard.next(words);
                }
            }
        }
        (0..self.outputs)
            .map(|column| {
                let last = 1 << (weights + column);
                let full = last | common;
                // Expand the last factor first. For each remaining subset
                // combine the terms with and without the next mask.
                let row = |i: usize| {
                    let mut terms = [0; 1 << (FACTORS - 1)];
                    for (set, term) in terms.iter_mut().enumerate().take(common + 1) {
                        let a = if set == 0 {
                            u64::from(self.role == 1)
                        } else {
                            self.shares[set][i]
                        };
                        let b = if self.sum && set == common {
                            0
                        } else {
                            self.shares[set | last][i]
                        };
                        *term = add(mul(a, self.masked[weights + column][i]), b);
                    }
                    for j in (0..weights).rev() {
                        for set in 0..1 << j {
                            terms[set] =
                                add(mul(terms[set], self.masked[j][i]), terms[set | (1 << j)]);
                        }
                    }
                    terms[0]
                };
                let products = (0..n).into_par_iter().with_min_len(GRAIN).map(row);
                if self.sum {
                    let all = self.shares[full].first().copied().unwrap_or(0);
                    vec![add(products.reduce(|| 0, add), all)]
                } else {
                    products.collect()
                }
            })
            .collect()
    }
}

/// One side's masks for converting the XOR amount to a field element.
struct Pads {
    rho: Vec<u64>,
    mu: Vec<u64>,
}

impl Pads {
    fn draw(stream: &mut Stream, len: usize) -> Self {
        Self {
            rho: stream.bits(len.div_ceil(64)),
            mu: stream.field(len),
        }
    }

    fn bit(&self, i: usize) -> u64 {
        self.rho[i / 64] >> (i % 64) & 1
    }
}

struct AmountSide {
    pads: Pads,
    /// Shares of the dealer's bits, from l+1 bits down to two.
    digits: Vec<u64>,
    /// Shares of rho1 rho2, kappa mu and three products per value column.
    products: Vec<u64>,
    /// Initially the XOR summand, then y, then the masked amount A.
    values: Vec<u64>,
    top: Vec<u64>,
}

/// Pair counts computed in the three rounds of a zero test.
pub(crate) struct Amounts {
    bits: usize,
    columns: usize,
    sides: [AmountSide; 2],
}

pub(super) fn digit(words: &[u64], at: usize, width: usize) -> u64 {
    let (word, shift) = (at / 64, at % 64);
    let mut value = words[word] >> shift;
    if shift + width > 64 {
        value |= words[word + 1] << (64 - shift);
    }
    value & ((1 << width) - 1)
}

/// Replace each random digit r by the corresponding bit of s minus r.
/// Flip just the changed bits so adjacent digits stay intact.
pub(super) fn share_digits(words: &mut [u64], s: u64, bits: usize) {
    let mut at = 0;
    for j in 0..bits {
        let width = bits + 1 - j;
        let r = digit(words, at, width);
        let change = r ^ ((s >> j & 1).wrapping_sub(r) & ((1 << width) - 1));
        let (word, shift) = (at / 64, at % 64);
        words[word] ^= change << shift;
        if shift + width > 64 {
            words[word + 1] ^= change >> (64 - shift);
        }
        at += width;
    }
}

impl Party {
    /// Start one register holder's amounts. With zero columns we only need the weights.
    pub(crate) fn start_amounts(
        &mut self,
        tests: &ZeroTests,
        mut values: Vec<u64>,
        bits: usize,
        columns: usize,
        value: impl Fn(usize, usize) -> (u64, u64) + Sync,
        round: &mut Round,
    ) -> Amounts {
        self.hide_xor(&mut values, (1 << bits) - 1);
        let roles = &tests.roles;
        let (n, first, second) = (roles.dealer.len(), roles.first.len(), roles.second.len());
        let (words, fields) = (share_words(bits), 2 + 3 * columns);
        let mut digits = self.own.bits(n * words);
        let mut products = self.own.field(n * fields);
        let pad2 = Pads::draw(&mut self.own, n);
        let second_digits = self.after.bits(second * words);
        let second_products = self.after.field(second * fields);
        let second_pads = Pads::draw(&mut self.after, second);
        let pad1 = Pads::draw(&mut self.after, n);
        let first_pads = Pads::draw(&mut self.own, first);

        digits
            .par_chunks_mut(words)
            .zip(products.par_chunks_mut(fields))
            .with_min_len(GRAIN)
            .enumerate()
            .for_each(|(i, (digits, products))| {
                let row = roles.dealer.start + i;
                share_digits(digits, values[row], bits);
                let k = tests.mask[i];
                let mu = add(pad1.mu[i], pad2.mu[i]);
                let km = mul(k, mu);
                products[0] = sub(pad1.bit(i) & pad2.bit(i), products[0]);
                products[1] = sub(km, products[1]);
                for (col, shares) in products[2..].chunks_exact_mut(3).enumerate() {
                    let (a, b) = value(col, row);
                    let v = add(a, b);
                    for (share, x) in shares.iter_mut().zip([k, mu, km]) {
                        *share = sub(mul(x, v), *share);
                    }
                }
            });
        round.to_next.append(&mut digits);
        round.to_next.append(&mut products);
        round.from_previous += first * (words + fields);
        let side = |range: Range<usize>, pads, digits, products| AmountSide {
            pads,
            digits,
            products,
            values: values[range].to_vec(),
            top: vec![],
        };
        let sides = [
            side(roles.first.clone(), first_pads, vec![], vec![]),
            side(
                roles.second.clone(),
                second_pads,
                second_digits,
                second_products,
            ),
        ];
        round.to_next.extend(store::pack(&sides[0].values, bits));
        round
            .to_previous
            .extend(store::pack(&sides[1].values, bits));
        round.from_next += first.div_ceil(64 / bits);
        round.from_previous += second.div_ceil(64 / bits);
        Amounts {
            bits,
            columns,
            sides,
        }
    }
}

/// h*x + (1−2h)*y for a bit h.
#[inline]
pub(super) fn select(h: u64, x: u64, y: u64) -> u64 {
    if h == 1 {
        sub(x, y)
    } else {
        y
    }
}

impl Amounts {
    /// Round two. Add shares of s XOR t modulo 2^(l+1), then hide the top bit.
    pub(crate) fn count(&mut self, heard: &mut Heard, round: &mut Round) {
        let bits = self.bits;
        let words = share_words(bits);
        let [first, second] = &mut self.sides;
        let n = first.values.len();
        first.digits = heard.previous(n * words);
        first.products = heard.previous(n * (2 + 3 * self.columns));
        let others = [
            heard.next(n.div_ceil(64 / bits)),
            heard.previous(second.values.len().div_ceil(64 / bits)),
        ];
        for (which, (side, peer)) in self.sides.iter_mut().zip(others).enumerate() {
            side.values
                .par_iter_mut()
                .zip(side.digits.par_chunks(words))
                .with_min_len(GRAIN)
                .enumerate()
                .for_each(|(i, (v, digits))| {
                    let t = *v ^ store::unpack(&peer, i, bits);
                    let mut y = if which == 0 { t } else { 0 };
                    let mut at = 0;
                    for j in 0..bits {
                        let width = bits + 1 - j;
                        let term = digit(digits, at, width) << j;
                        y = if t >> j & 1 == 0 {
                            y.wrapping_add(term)
                        } else {
                            y.wrapping_sub(term)
                        };
                        at += width;
                    }
                    *v = y & ((2 << bits) - 1);
                });
            side.digits = vec![];
            side.top = pack_bits(side.values.len(), |i| {
                (side.values[i] >> bits) ^ side.pads.bit(i)
            });
        }
        let [a, b] = &self.sides;
        round.to_next.extend_from_slice(&a.top);
        round.to_previous.extend_from_slice(&b.top);
        round.from_next += a.top.len();
        round.from_previous += b.top.len();
    }

    /// Round three. The sum wraps exactly when either top bit is set,
    /// since the actual amount fits in the low l bits.
    pub(crate) fn look_up(&mut self, heard: &mut Heard, round: &mut Round) {
        let [a, b] = &self.sides;
        let others = [heard.next(a.top.len()), heard.previous(b.top.len())];
        let modulus = reduce(2u128 << self.bits);
        for (which, (side, peer)) in self.sides.iter_mut().zip(others).enumerate() {
            side.values
                .par_iter_mut()
                .with_min_len(GRAIN)
                .enumerate()
                .for_each(|(i, y)| {
                    let mine = side.top[i / 64] >> (i % 64) & 1;
                    let other = peer[i / 64] >> (i % 64) & 1;
                    // Expand (u XOR rho1)(w XOR rho2). First includes uw.
                    let mut product = side.products[i * (2 + 3 * self.columns)];
                    if mine != other {
                        product = sub(0, product);
                    }
                    if other == 1 {
                        product = add(product, select(mine, 0, side.pads.bit(i)));
                        if which == 0 {
                            product = add(product, mine);
                        }
                    }
                    let carry = sub(*y >> self.bits, product);
                    let alpha = sub(reduce((*y).into()), mul(modulus, carry));
                    *y = add(alpha, side.pads.mu[i]);
                });
        }
        let [a, b] = &self.sides;
        round.to_next.extend_from_slice(&a.values);
        round.to_previous.extend_from_slice(&b.values);
        round.from_next += a.values.len();
        round.from_previous += b.values.len();
    }

    pub(crate) fn finish(&mut self, heard: &mut Heard) {
        let [a, b] = &mut self.sides;
        let others = [heard.next(a.values.len()), heard.previous(b.values.len())];
        for (side, peer) in self.sides.iter_mut().zip(others) {
            side.values
                .iter_mut()
                .zip(peer)
                .for_each(|(v, p)| *v = add(*v, p));
        }
    }

    /// A summand of c*a, or of c*a*v when summing in the tests.
    fn chosen(
        &self,
        tests: &ZeroTests,
        side: usize,
        i: usize,
        column: usize,
        v: (u64, u64),
    ) -> u64 {
        let s = &self.sides[side];
        let h = tests.hidden[side][i];
        let a = s.values[i];
        let products = &s.products[i * (2 + 3 * self.columns)..];
        let ka = sub(mul(a, tests.numbers[side][i]), products[1]);
        let amount = select(h, sub(if side == 0 { a } else { 0 }, s.pads.mu[i]), ka);
        if self.columns == 0 {
            return amount;
        }
        let (common, mine) = if side == 0 { (v.1, v.0) } else { (v.0, v.1) };
        let p = &products[2 + 3 * column..];
        let local = select(h, sub(mul(a, mine), p[1]), sub(mul(a, p[0]), p[2]));
        add(mul(amount, common), local)
    }

    /// The tests skip at most one holder. Leave its bins untouched in
    /// the full vector, even when the skipped block splits a side in two.
    pub(crate) fn add_weights(
        &self,
        tests: &ZeroTests,
        weights: &mut [u64],
        batch: Batch,
        bins: usize,
    ) {
        for (table, weights) in weights.chunks_exact_mut(bins).enumerate() {
            let Some(at) = batch.index(table) else {
                continue;
            };
            for (side, s) in tests.sides.iter().enumerate() {
                // The rows of this side in this table.
                let start = s.range.start.clamp(at * bins, (at + 1) * bins);
                let end = s.range.end.clamp(start, (at + 1) * bins);
                weights[start - at * bins..end - at * bins]
                    .par_iter_mut()
                    .with_min_len(CHUNK)
                    .enumerate()
                    .for_each(|(i, w)| {
                        let row = start - s.range.start + i;
                        *w = add(*w, self.chosen(tests, side, row, 0, (0, 0)))
                    });
            }
        }
    }

    pub(crate) fn add_sums(
        &self,
        tests: &ZeroTests,
        sums: &mut [u64],
        value: impl Fn(usize, usize) -> (u64, u64) + Sync,
    ) {
        for (column, sum) in sums.iter_mut().enumerate() {
            for (side, s) in tests.sides.iter().enumerate() {
                let total = s
                    .range
                    .clone()
                    .into_par_iter()
                    .with_min_len(CHUNK)
                    .enumerate()
                    .map(|(i, row)| self.chosen(tests, side, i, column, value(column, row)))
                    .reduce(|| 0, add);
                *sum = add(*sum, total);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_amount_digit_has_its_own_modulus() {
        let mut stream = Stream::for_test(88);
        for bits in 1..=61 {
            let s = stream.bits(1)[0];
            let second = stream.bits(share_words(bits));
            let mut first = second.clone();
            share_digits(&mut first, s, bits);
            let mut at = 0;
            for j in 0..bits {
                let width = bits + 1 - j;
                let read = |words: &[u64]| {
                    (at..at + width)
                        .rev()
                        .fold(0, |x, i| (x << 1) | (words[i / 64] >> (i % 64) & 1))
                };
                assert_eq!((read(&first) + read(&second)) % (1 << width), s >> j & 1);
                at += width;
            }
            assert_eq!(at.div_ceil(64), first.len());
        }
    }

    #[test]
    fn amount_pads_have_separate_draws() {
        let mut stream = Stream::for_test(5);
        let mut expected = stream.clone();
        for n in [65, 0, 128] {
            let pads = Pads::draw(&mut stream, n);
            let bits = expected.bits(n.div_ceil(64));
            for i in 0..n {
                assert_eq!(pads.bit(i), (bits[i / 64] >> (i % 64)) & 1);
            }
            assert_eq!(pads.mu, expected.field(n));
        }
    }

    #[test]
    fn product_messages_mask_zero_factors() {
        super::super::tests::with_shares(&[], |party, _| {
            let mut own = party.own.clone();
            let mut after = party.after.clone();
            let mut round = Round::default();
            let n = 60;
            party.start_product(vec![vec![0; n]; 4], &mut round);
            let roles = party.roles(thirds(n));
            let mut factors = vec![];
            for j in 0..4 {
                let masks: Vec<_> = own
                    .bits(n)
                    .into_iter()
                    .zip(after.bits(n))
                    .map(|(a, b)| (a ^ b) & MASK)
                    .collect();
                let start = (15 + j) * 20;
                assert_eq!(round.to_next[start..start + 20], masks[roles.first.clone()]);
                assert_eq!(
                    round.to_previous[20 * j..20 * j + 20],
                    masks[roles.second.clone()]
                );
                factors.push(masks);
            }
            let masks = own.bits(20 * 15);
            for (row, i) in roles.dealer.enumerate() {
                for subset in 1..=15 {
                    let product = (0..4)
                        .filter(|j| subset >> j & 1 != 0)
                        .fold(1, |p, j| binary_mul(p, factors[j][i]));
                    let at = 15 * row + subset - 1;
                    assert_eq!(round.to_next[at], product ^ (masks[at] & MASK));
                }
            }
            Ok(())
        });
    }

    /// Replay the seed draws independently. Even a missing mask that cancels
    /// in the result, or leaves a uniform marginal, must change this transcript.
    #[test]
    fn every_row_message_uses_fresh_masks() {
        use super::super::{reorder::SplitMap, tests::with_shares};
        with_shares(&[], |party, _| {
            let n = 3;
            let mut seeds = [101, 102, 103].map(Stream::for_test);
            let id = party.id;
            party.own = seeds[id].clone();
            party.after = seeds[(id + 1) % 3].clone();
            let map = SplitMap {
                roles: [0, 1, 2],
                from: n,
                len: n,
                stages: [(); 3].map(|_| vec![0, 1, 2]),
            };
            let mut ones = vec![];
            let trials = 128;
            for trial in 0..=trials {
                let x = if trial == trials { 9 } else { 0 };
                let mut expected: [[Vec<u64>; 3]; 3] = Default::default();
                let mut received = vec![];
                // A = 0, B = 1, C = 2. Identity stages leave the masks in draw order.
                let mut round = Round::default();
                let _step = party.start_reorder(&[x; 3], &map, &mut round);
                let rho = seeds[1].field(n);
                let z = seeds[1].field(n);
                let m = seeds[2].field(n);
                for i in 0..n {
                    expected[0][2].push(add(sub(x, rho[i]), z[i]));
                    expected[1][2].push(sub(x, z[i]));
                    expected[1][0].push(sub(rho[i], m[i]));
                }
                receive(party, round, &expected, &mut received)?;
                // Dealer 0, P = 1, Q = 2. Two weights, then the value
                // and, for groups, the indicator.
                for outputs in [1, 2] {
                    let mut round = Round::default();
                    let total = outputs == 1;
                    let count = 2 + outputs;
                    let mut sum = 0;
                    party.start_rows(
                        0,
                        vec![vec![x; n]; count],
                        outputs,
                        total.then_some(&mut sum),
                        true,
                        &mut round,
                    );
                    expected = Default::default();
                    let mut masks = vec![];
                    for _ in 0..count {
                        let (p, q) = (seeds[1].field(n), seeds[0].field(n));
                        expected[1][2].extend(p.iter().map(|&a| sub(x, a)));
                        expected[2][1].extend(q.iter().map(|&a| sub(x, a)));
                        masks.push((0..n).map(|i| add(p[i], q[i])).collect::<Vec<_>>());
                    }
                    for set in [3, 5, 6, 7, 9, 10, 11]
                        .into_iter()
                        .take(if total { 4 } else { 7 })
                    {
                        let product = |i: usize| {
                            (0..count)
                                .filter(|&k| set & (1 << k) != 0)
                                .fold(1, |v, k| mul(v, masks[k][i]))
                        };
                        if total && set == 7 {
                            expected[0][2]
                                .push(sub((0..n).map(product).fold(0, add), seeds[1].field(1)[0]));
                        } else {
                            expected[0][2].extend(
                                seeds[1]
                                    .field(n)
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, p)| sub(product(i), p)),
                            );
                        }
                    }
                    receive(party, round, &expected, &mut received)?;
                }
                if trial == 0 {
                    ones.resize(received.len(), 0);
                }
                assert_eq!(received.len(), ones.len());
                if trial < trials {
                    for (bits, word) in ones.iter_mut().zip(received) {
                        *bits += word.count_ones();
                    }
                }
            }
            for bits in ones {
                let fraction = bits as f64 / (61 * trials) as f64;
                assert!((0.46..0.54).contains(&fraction));
            }
            Ok(())
        });

        fn receive(
            party: &mut Party,
            round: Round,
            sent: &[[Vec<u64>; 3]; 3],
            received: &mut Vec<u64>,
        ) -> Result<(), MpcError> {
            let (next, prev) = (round.from_next, round.from_previous);
            let mut heard = party.exchange(round)?;
            let id = party.id;
            for (i, words) in [heard.next(next), heard.previous(prev)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(words, sent[(id + i + 1) % 3][id]);
                received.extend(words);
            }
            Ok(())
        }
    }
}
