//! Three levels of single-use tables. In the first round the dealer
//! shares all tables and the sides exchange their summands. Each of
//! the next three rounds opens one masked level to the sides only.

use rayon::prelude::*;

use super::super::math::{sub, P};
use super::wire::{
    rows, Board,
    Codec::{Bits, Field},
    Col, Hidden, Range, Tape,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Test {
    Match,
    Empty,
    Above(u64),
}

impl Test {
    pub(super) fn comparison(self) -> bool {
        matches!(self, Self::Above(_))
    }
}

/// The tables and pads are held on the two dealer links. The two
/// masked replies live on the link between the sides.
pub(super) struct Level {
    pub(super) pads: [Col; 2],
    pub(super) tables: [Col; 2],
    pub(super) answers: Option<[Col; 2]>,
}

pub(super) struct Lookup {
    pub(super) r: Range,
    pub(super) test: Test,
    pub(super) input: Hidden,
    pub(super) targets: Vec<[Col; 2]>,
    pub(super) levels: Vec<Level>,
    pub(super) k: Option<[Col; 2]>,
}

const GROUPS: [usize; 3] = [16, 4, 1];

/// Bits per side after each level. Comparisons keep (equal,greater)
/// per nibble of each target until the last two greater bits combine.
fn width(test: Test, level: usize) -> usize {
    if test.comparison() && level < 2 {
        4 * GROUPS[level]
    } else {
        GROUPS[level]
    }
}

impl Lookup {
    pub(super) fn start(board: &mut Board, r: Range, test: Test, mine: &[u64]) -> Self {
        let (name, codec) = match test {
            Test::Match => ("match.side", Bits(64)),
            Test::Empty => ("empty.side", Field),
            Test::Above(_) => ("threshold.side", Field),
        };
        let (input, s) = Hidden::start(board, r, name, codec, mine);
        let targets = match test {
            Test::Match => vec![r.split(board, "match.s", Bits(64), false, |_, i| s[i])],
            Test::Empty => vec![r.split(board, "empty.u", Bits(61), false, |_, i| sub(0, s[i]))],
            Test::Above(limit) => vec![
                r.split(board, "threshold.e", Bits(61), false, |_, i| {
                    sub(limit, s[i])
                }),
                r.split(board, "threshold.f", Bits(61), false, |_, i| {
                    sub(P - 1, s[i])
                }),
            ],
        };
        let mut out = Self {
            r,
            test,
            input,
            targets,
            levels: vec![],
            k: None,
        };
        for level in 0..3 {
            let pads = r
                .sides()
                .map(|side| board.draw(r.dealer, side, r.n, Bits(width(test, level))));
            let tables = if test.comparison() {
                out.comparison_tables(board, level)
            } else {
                out.equality_tables(board, level)
            };
            out.levels.push(Level {
                pads,
                tables,
                answers: None,
            });
        }
        if test == Test::Match {
            let [a, b] = out.levels[2].pads;
            out.k = Some(r.split(board, "match.kappa", Field, false, |t, i| {
                t.at(a, i) ^ t.at(b, i)
            }));
        }
        out
    }

    pub(super) fn target(&self, t: &Tape, side: usize, level: usize, i: usize) -> u64 {
        if level == 0 {
            t.at(self.targets[0][side], i)
        } else {
            // Four equal groups have the unmasked value 1111.
            let ones = if side == 0 {
                (1 << GROUPS[level - 1]) - 1
            } else {
                0
            };
            t.at(self.levels[level - 1].pads[side], i) ^ ones
        }
    }

    /// Four single-one tables per word, except for the last level.
    fn equality_tables(&self, board: &mut Board, level: usize) -> [Col; 2] {
        let [first, second] = self.r.sides();
        let groups = GROUPS[level];
        let words = groups.div_ceil(4);
        let n = self.r.n * words;
        let codec = Bits(if level == 2 { 16 } else { 64 });
        let share = board.draw(self.r.dealer, second, n, codec);
        let name = if self.test == Test::Empty {
            ["empty.table1", "empty.table2", "empty.table3"][level]
        } else {
            ["equal.table1", "equal.table2", "equal.table3"][level]
        };
        let sent = board.send(name, [self.r.dealer, first], n, codec, |t| {
            rows(n, |j| {
                let i = j / words;
                let target = self.target(t, 0, level, i) ^ self.target(t, 1, level, i);
                let mut table = t.read(share)[j];
                for g in 0..groups.min(4) {
                    let bit = (target >> (16 * (j % words) + 4 * g)) & 15;
                    table ^= 1 << (16 * g + bit as usize);
                }
                table
            })
        });
        [sent, share]
    }

    pub(super) fn place(&self, t: &Tape, level: usize, i: usize) -> u64 {
        if level == 0 {
            match self.test {
                Test::Match => self.input.xor(t, i),
                _ => self.input.sum(t, i),
            }
        } else {
            let [a, b] = self.levels[level - 1].answers.expect("previous exchange");
            t.at(a, i) ^ t.at(b, i)
        }
    }

    /// All indices are bits of fixed width, including for arbitrary
    /// messages from an earlier round.
    pub(super) fn send(&mut self, board: &mut Board, level: usize) {
        let test = self.test;
        let n = self.r.n;
        let sides = self.r.sides();
        let l = &self.levels[level];
        let name = if test.comparison() {
            ["greater.bits1", "greater.bits2", "greater.h"][level]
        } else if test == Test::Empty {
            ["empty.bits1", "empty.bits2", "empty.h"][level]
        } else {
            ["equal.bits1", "equal.bits2", "equal.h"][level]
        };
        let answers = [0, 1].map(|side| {
            board.send(
                name,
                [sides[side], sides[1 - side]],
                n,
                Bits(width(test, level)),
                |t| {
                    let tables = t.read(l.tables[side]);
                    let pads = t.read(l.pads[side]);
                    rows(n, |i| {
                        let x = self.place(t, level, i);
                        let mut value = pads[i];
                        if test.comparison() {
                            for j in 0..compare_outputs(level) {
                                let (g, bar, _) = comparison_index(level, j);
                                let index = comparison_place(x, level, g, bar);
                                let at = (i * compare_outputs(level) + j) * 4 + index / 64;
                                let bit = (tables[at] >> (index % 64)) & 1;
                                value ^= bit << (if level == 2 { 0 } else { j });
                            }
                            if level == 2 {
                                value ^= self.correction(t, side, i);
                            }
                        } else {
                            let groups = GROUPS[level];
                            let base = i * groups.div_ceil(4);
                            for g in 0..groups {
                                let index = (x >> (4 * g)) & 15;
                                value ^=
                                    ((tables[base + g / 4] >> (16 * (g % 4) + index as usize)) & 1)
                                        << g;
                            }
                        }
                        value
                    })
                },
            )
        });
        self.levels[level].answers = Some(answers);
    }

    #[inline]
    pub(super) fn hidden(&self, t: &Tape, i: usize) -> u64 {
        let [a, b] = self.levels[2].answers.expect("last exchange");
        t.at(a, i) ^ t.at(b, i)
    }

    pub(super) fn correction(&self, t: &Tape, side: usize, i: usize) -> u64 {
        let Test::Above(limit) = self.test else {
            return 0;
        };
        let l = if side == 0 { limit } else { 0 };
        (l ^ t.at(self.targets[0][side], i) ^ t.at(self.targets[1][side], i)) & 1
    }

    pub(super) fn shift(
        &self,
        t: &Tape,
        side: usize,
        level: usize,
        i: usize,
        g: usize,
        bar: usize,
    ) -> usize {
        if level == 0 {
            (((t.at(self.targets[bar][side], i) >> (4 * g)) & 15) << 4) as usize
        } else {
            let x = t.at(self.levels[level - 1].pads[side], i);
            ((x >> (8 * (bar * GROUPS[level] + g))) & 255) as usize
        }
    }

    fn comparison_tables(&self, board: &mut Board, level: usize) -> [Col; 2] {
        let [first, second] = self.r.sides();
        let size = compare_outputs(level);
        let n = 4 * size * self.r.n;
        let pad = board.draw(self.r.dealer, second, n, Bits(64));
        let name = ["greater.table1", "greater.table2", "greater.table3"][level];
        let first = board.send(name, [self.r.dealer, first], n, Bits(64), |t| {
            let mut out = t.read(pad).to_vec();
            out.par_chunks_mut(4)
                .with_min_len(1024)
                .enumerate()
                .for_each(|(pos, bits)| {
                    let i = pos / size;
                    let (g, bar, greater) = comparison_index(level, pos % size);
                    let shift =
                        self.shift(t, 0, level, i, g, bar) ^ self.shift(t, 1, level, i, g, bar);
                    for x in 0..256 {
                        bits[x / 64] ^= comparison(level, greater, x ^ shift) << (x % 64);
                    }
                });
            out
        });
        [first, pad]
    }
}

/// Round one uses (place,target). Higher rounds use four pairs
/// (equal,greater), least significant group first. This defines F on
/// all 256 indices, including inconsistent pairs supplied by a peer.
pub(super) fn comparison(level: usize, greater: bool, x: usize) -> u64 {
    if level == 0 {
        let (a, b) = (x & 15, x >> 4);
        return u64::from(if greater { a > b } else { a == b });
    }
    let (mut equal, mut above) = (1, 0);
    for i in 0..4 {
        let eq = (x >> (2 * i)) & 1;
        let gt = (x >> (2 * i + 1)) & 1;
        equal &= eq;
        above = gt | (eq & above);
    }
    (if greater { above } else { equal }) as u64
}

pub(super) fn compare_outputs(level: usize) -> usize {
    if level == 2 {
        2
    } else {
        4 * GROUPS[level]
    }
}

/// Group, target (e or f), and whether this is a greater bit.
pub(super) fn comparison_index(level: usize, j: usize) -> (usize, usize, bool) {
    if level == 2 {
        (0, j, true)
    } else {
        (j / 2 % GROUPS[level], j / 2 / GROUPS[level], j % 2 == 1)
    }
}

pub(super) fn comparison_place(x: u64, level: usize, g: usize, bar: usize) -> usize {
    if level == 0 {
        (x >> (4 * g) & 15) as usize
    } else {
        (x >> (8 * (bar * GROUPS[level] + g)) & 255) as usize
    }
}

use super::super::proof::{Binary as B, Element};
use super::relation::Build;
use super::wire::next;

impl Lookup {
    /// For a shifted public table, H[d] = sum_x gamma[x] F(x XOR d).
    /// A dealer proves the weighted sum of both shares equals H[a XOR b].
    /// A side proves its masked lookup, using the one-hot of its place.
    pub(super) fn comparison_relations(&self, ctx: &mut Build<B>) {
        let access = ctx.access;
        let t = access.t;
        let d = self.r.dealer;
        let sides = self.r.sides();
        let n = self.r.n;
        for (level, l) in self.levels.iter().enumerate() {
            let outputs = compare_outputs(level);
            let places = if level == 0 { 16 } else { 256 };
            if access.c == d {
                let gamma = ctx.draw(256 * outputs);
                let weight = ctx.draw(n);
                let mut shifted = vec![];
                if !ctx.count && access.sees(sides[1]) {
                    shifted = (0..outputs * places)
                        .into_par_iter()
                        .map(|pos| {
                            let j = pos / places;
                            let offset = (pos % places) * if level == 0 { 16 } else { 1 };
                            let greater = comparison_index(level, j).2;
                            (0..256).fold(B::default(), |sum, x| {
                                if comparison(level, greater, x ^ offset) == 1 {
                                    sum.add(gamma[256 * j + x])
                                } else {
                                    sum
                                }
                            })
                        })
                        .collect();
                }
                ctx.rows(n * outputs, places, |pos, row| {
                    let (i, j) = (pos / outputs, pos % outputs);
                    let (g, bar, _) = comparison_index(level, j);
                    let [a, b] = [0, 1].map(|side| {
                        let mut z = B::default();
                        for k in 0..4 {
                            let mut word = t.at(l.tables[side], 4 * pos + k);
                            while word != 0 {
                                z = z.add(gamma[256 * j + 64 * k + word.trailing_zeros() as usize]);
                                word &= word - 1;
                            }
                        }
                        row.local(sides[side], weight[i].mul(z));
                        self.shift(t, side, level, i, g, bar) / if level == 0 { 16 } else { 1 }
                    });
                    for x in 0..places {
                        let h = if shifted.is_empty() {
                            B::default()
                        } else {
                            shifted[j * places + (x ^ b)]
                        };
                        row.cross(next(d), if x == a { weight[i] } else { B::default() }, h);
                    }
                });
            } else {
                let side = self.r.index(access.c);
                let peer = sides[1 - side];
                let reply = l.answers.unwrap()[side];
                let sent = width(self.test, level);
                let alpha = ctx.draw(n * sent);
                ctx.rows(n * outputs, places, |pos, row| {
                    let (i, j) = (pos / outputs, pos % outputs);
                    let (g, bar, _) = comparison_index(level, j);
                    let x = comparison_place(self.place(t, level, i), level, g, bar);
                    let bit = if level == 2 { 0 } else { j };
                    let coefficient = alpha[i * sent + bit];
                    if level < 2 || j == 0 {
                        let flip = if level == 2 {
                            self.correction(t, side, i)
                        } else {
                            0
                        };
                        if (t.at(l.pads[side], i) >> bit & 1) ^ flip == 1 {
                            row.local(d, coefficient);
                        }
                        if t.at(reply, i) >> bit & 1 == 1 {
                            row.local(peer, coefficient);
                        }
                    }
                    for y in 0..places {
                        let value = t.at(l.tables[side], 4 * pos + y / 64) >> (y % 64) & 1;
                        row.cross(
                            d,
                            B(value, 0),
                            if x == y { coefficient } else { B::default() },
                        );
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        math::{add, Stream},
        tests::with_shares,
    };
    use super::super::session::Session;
    use super::*;

    #[test]
    fn four_round_lookup_edges_and_masks() {
        let mut rng = Stream::for_test(300);
        let mut inputs = vec![0, 1, 2, 15, 16, 255, 256, P / 2, P / 2 + 1, P - 2, P - 1];
        inputs.extend(rng.field(18));
        let n = inputs.len();
        let split = rng.field(n);
        let splits = inputs
            .iter()
            .zip(split)
            .map(|(&x, a)| [a, sub(x, a), 0])
            .collect::<Vec<_>>();
        for test in [
            Test::Empty,
            Test::Above(0),
            Test::Above(15),
            Test::Above(P / 2),
            Test::Above(P - 1),
            Test::Match,
        ] {
            let out = with_shares(&splits, |party, field| {
                let (_, mut b) = Session::start(party, [5; 4], vec![])?;
                let r = Range {
                    dealer: 1,
                    start: 0,
                    n,
                };
                let data = if test == Test::Match && party.id == 1 {
                    inputs
                        .iter()
                        .zip(&field.a)
                        .map(|(&x, &b)| x ^ sub(x, b))
                        .collect()
                } else {
                    field.a
                };
                let mut step = Lookup::start(&mut b, r, test, &data);
                b.exchange(party)?;
                for j in 0..3 {
                    step.send(&mut b, j);
                    b.exchange(party)?;
                }
                let t = &b.tape;
                let result = if party.id == 1 {
                    let [a, c] = step.levels[2].pads;
                    rows(n, |i| {
                        let bit = t.at(a, i) ^ t.at(c, i);
                        if let Some([x, y]) = step.k {
                            assert_eq!(bit, add(t.at(x, i), t.at(y, i)));
                        }
                        bit
                    })
                } else {
                    rows(n, |i| step.hidden(t, i))
                };
                assert_eq!(party.traffic().rounds, 6);
                Ok(result)
            });
            assert_eq!(out[0], out[2]);
            for (i, &x) in inputs.iter().enumerate() {
                let expected = if let Test::Above(l) = test {
                    x > l
                } else {
                    x == 0
                };
                assert_eq!(
                    out[0][i] ^ out[1][i],
                    u64::from(expected),
                    "{test:?}, x={x}"
                );
            }
        }
    }
}
