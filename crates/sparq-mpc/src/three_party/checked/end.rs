//! Make each answer part known to exactly two parties, with no
//! reconstruction. Only the post-proof exchange supplies a missing
//! part, twice, to its recipient.

use super::super::{
    math::{add, sub},
    party::{thirds, Party, Round},
    plan::{Output, Plan},
    proof::{Binary, Element, Prime},
    query::Answer,
};
use super::lookup::{Lookup, Test};
use super::packed::Packed;
use super::relation::Build;
use super::wire::{malformed, next, prev, ranges, rows, Board, Codec, Col, Tape};
use crate::partial::MpcError;

pub(super) struct Reshared {
    masks: [Col; 3],
    pub(super) parts: [Col; 3],
    n: usize,
}

impl Reshared {
    pub(super) fn start(board: &mut Board, name: &'static str, mine: &[u64]) -> Self {
        let n = mine.len();
        let masks = std::array::from_fn(|i| board.draw(i, prev(i), n, Codec::Field));
        let parts = std::array::from_fn(|i| {
            board.send(name, [i, prev(i)], n, Codec::Field, |t| {
                rows(n, |j| {
                    add(mine[j], sub(t.at(masks[i], j), t.at(masks[next(i)], j)))
                })
            })
        });
        Self { masks, parts, n }
    }

    /// Supply the same coefficients to the computation of the summands.
    pub(super) fn relations(&self, ctx: &mut Build<Prime>) -> Vec<Prime> {
        let alpha = ctx.draw(self.n);
        let (c, t) = (ctx.access.c, ctx.access.t);
        ctx.rows(self.n, 0, |i, row| {
            row.local(
                prev(c),
                alpha[i].scale(sub(t.at(self.parts[c], i), t.at(self.masks[c], i))),
            );
            row.local(next(c), alpha[i].scale(t.at(self.masks[next(c)], i)));
        });
        alpha
    }
}

pub(super) struct End {
    totals: Option<Reshared>,
    bits: Vec<Lookup>,
    groups: usize,
}

impl End {
    pub(super) fn prepare(
        board: &mut Board,
        party: &mut Party,
        plan: &Plan,
        sums: &[u64],
    ) -> Result<Self, MpcError> {
        let groups = plan.query.groups;
        let totals = (plan.query.output == Output::Total)
            .then(|| Reshared::start(board, "total", &sums[..groups]));
        let mut bits = vec![];
        if plan.shows_groups() || totals.is_none() {
            let (input, test) = match plan.query.output {
                Output::Total => (&sums[groups..], Test::Empty),
                Output::Above(limit) => (sums, Test::Above(limit)),
            };
            for r in ranges(groups, 0, thirds(groups)) {
                bits.push(Lookup::start(board, r, test, input));
            }
        }
        board.exchange(party)?;
        if !bits.is_empty() {
            for level in 0..3 {
                for l in &mut bits {
                    l.send(board, level);
                }
                board.exchange(party)?;
            }
        }
        Ok(Self {
            totals,
            bits,
            groups,
        })
    }

    pub(super) fn binary<'t>(&'t self, ctx: &mut Build<'t, Binary>, packed: &mut Packed<'t>) {
        for l in &self.bits {
            match l.test {
                Test::Above(_) => l.comparison_relations(ctx),
                Test::Empty => packed.equality(ctx, l),
                Test::Match => unreachable!(),
            }
        }
    }

    /// Link the target bits or the side summand to the same group sum
    /// used in the query. Nothing here checks a computed integer range.
    pub(super) fn prime(&self, ctx: &mut Build<Prime>) -> Vec<Prime> {
        let mut output = self
            .totals
            .as_ref()
            .map(|s| s.relations(ctx))
            .unwrap_or_default();
        let (t, c) = (ctx.access.t, ctx.access.c);
        for l in &self.bits {
            let r = l.r;
            let d = r.dealer;
            let mut coefficient = ctx.draw(r.n);
            if c == d {
                for (j, &target) in l.targets.iter().enumerate() {
                    let extra = if j == 0 { vec![] } else { ctx.draw(r.n) };
                    let alpha = if j == 0 { &coefficient } else { &extra };
                    let limit = match l.test {
                        Test::Above(limit) if j == 0 => limit,
                        Test::Above(_) => super::super::math::P - 1,
                        _ => 0,
                    };
                    ctx.rows(r.n, 61, |i, row| {
                        let [x, y] = target.map(|col| t.at(col, i));
                        row.local(next(c), alpha[i].scale(limit));
                        for bit in 0..61 {
                            row.bit(
                                next(c),
                                prev(c),
                                alpha[i].scale(1 << bit),
                                x >> bit & 1,
                                y >> bit & 1,
                            );
                        }
                    });
                    for (a, b) in coefficient.iter_mut().zip(extra) {
                        *a = a.add(b);
                    }
                }
            } else {
                let side = r.index(c);
                let peer = r.sides()[1 - side];
                ctx.rows(r.n, 0, |i, row| {
                    row.local(peer, coefficient[i].scale(t.at(l.input.sent[side], i)))
                });
            }
            ctx.rows(r.n, 0, |i, row| {
                row.local(
                    prev(c),
                    coefficient[i].scale(sub(0, t.at(l.input.masks[c], i))),
                );
                row.local(
                    next(c),
                    coefficient[i].scale(t.at(l.input.masks[next(c)], i)),
                );
            });
            output.extend(coefficient);
        }
        output
    }

    fn bit_part(l: &Lookup, t: &Tape, missing: usize, i: usize) -> u64 {
        if missing == l.r.dealer {
            l.hidden(t, i)
        } else {
            t.at(l.levels[2].pads[1 - l.r.index(missing)], i)
        }
    }

    /// Each party supplies precisely the part the peer lacks. All
    /// checks must have completed successfully before this call.
    pub(super) fn open(&self, party: &mut Party, t: &Tape) -> Result<Answer, MpcError> {
        let id = party.id;
        let message = |peer: usize| {
            let mut out = vec![];
            if let Some(s) = &self.totals {
                out.extend(t.read(s.parts[prev(peer)]));
            }
            for l in &self.bits {
                let bits = rows(l.r.n, |i| Self::bit_part(l, t, peer, i));
                Codec::Bits(1).write(&bits, &mut out);
            }
            out
        };
        let (to_next, to_previous) = (message(next(id)), message(prev(id)));
        let n = to_next.len();
        let mut heard = party.exchange(Round {
            to_next,
            to_previous,
            from_next: n,
            from_previous: n,
        })?;
        let missing = heard.next(n);
        if missing != heard.previous(n) {
            return Err(MpcError::Protocol("checked answer parts disagree".into()));
        }
        let mut totals = vec![];
        let mut start = 0;
        if let Some(s) = &self.totals {
            start = self.groups;
            for (i, &x) in missing[..start].iter().enumerate() {
                if x >= super::super::math::P {
                    return Err(malformed());
                }
                let local = add(t.at(s.parts[id], i), t.at(s.parts[next(id)], i));
                totals.push(Some(add(x, local)));
            }
        }
        let mut bits = vec![];
        for l in &self.bits {
            let end = start + l.r.n.div_ceil(64);
            let got = Codec::Bits(1).read(l.r.n, missing[start..end].to_vec())?;
            start = end;
            for (i, v) in got.into_iter().enumerate() {
                let b = v ^ Self::bit_part(l, t, next(id), i) ^ Self::bit_part(l, t, prev(id), i);
                bits.push(b == 1);
            }
        }
        if self.totals.is_none() {
            return Ok(Answer::Above(bits));
        }
        for (v, empty) in totals.iter_mut().zip(bits) {
            if empty {
                *v = None;
            }
        }
        Ok(Answer::Totals(totals))
    }
}
