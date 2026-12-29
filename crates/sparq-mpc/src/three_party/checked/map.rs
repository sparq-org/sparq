//! The two permutations and final selection of a holder's map.
//! C re-shares w = (message_A + message_B) composed with s2. This
//! keeps s2 and s3 on separate sides of every proof equation.

use rayon::prelude::*;

use super::super::{
    math::{add, sub},
    proof::{Element, Prime},
    reorder::SplitMap,
};
use super::relation::Build;
use super::wire::{rows, Board, Codec::Field, Col};

pub(super) struct Map<'a> {
    map: &'a SplitMap,
    rho: Col,
    z: Col,
    m: Col,
    ac: Col,
    bc: Col,
    ba: Col,
    w: Option<[Col; 2]>,
}

impl<'a> Map<'a> {
    pub(super) fn start(board: &mut Board, map: &'a SplitMap, x: &[u64]) -> Self {
        let [a, b, c] = map.roles;
        let [s1, s2, _] = &map.stages;
        let n = map.from;
        let rho = board.draw(a, b, n, Field);
        let z = board.draw(a, b, n, Field);
        let m = board.draw(b, c, n, Field);
        let ac = board.send("map.a-c", [a, c], n, Field, |t| {
            rows(n, |j| add(sub(x[s1[j] as usize], t.at(rho, j)), t.at(z, j)))
        });
        let bc = board.send("map.b-c", [b, c], n, Field, |t| {
            rows(n, |j| sub(x[s1[j] as usize], t.at(z, j)))
        });
        let ba = board.send("map.b-a", [b, a], n, Field, |t| {
            rows(n, |j| sub(t.at(rho, s2[j] as usize), t.at(m, j)))
        });
        Self {
            map,
            rho,
            z,
            m,
            ac,
            bc,
            ba,
            w: None,
        }
    }

    pub(super) fn finish(&mut self, board: &mut Board) -> Vec<u64> {
        let [a, b, c] = self.map.roles;
        let [_, s2, s3] = &self.map.stages;
        let (n, len) = (self.map.from, self.map.len);
        let wa = board.draw(c, a, n, Field);
        let wb = board.extra("map.w-b", [c, b], n, Field, |t| {
            rows(n, |j| {
                let i = s2[j] as usize;
                sub(add(t.at(self.ac, i), t.at(self.bc, i)), t.at(wa, j))
            })
        });
        self.w = Some([wa, wb]);
        let t = &board.tape;
        if board.id == b {
            return vec![0; len];
        }
        rows(len, |j| {
            let i = s3[j] as usize;
            if board.id == a {
                t.at(self.ba, i)
            } else {
                add(add(t.at(wa, i), t.at(wb, i)), t.at(self.m, i))
            }
        })
    }

    /// Prove A -> C or B -> C and return the coefficients for x.
    /// Only the verifier sharing s1 can compute those coefficients.
    /// B also proves B -> A. C proves w = d composed with s2.
    pub(super) fn messages(&self, ctx: &mut Build<Prime>) -> Vec<Prime> {
        let v = ctx.access;
        let t = v.t;
        let [a, b, c] = self.map.roles;
        let [s1, s2, _] = &self.map.stages;
        let n = self.map.from;
        let alpha = ctx.indexed(n);
        if v.c == c {
            let [wa, wb] = self.w.unwrap();
            if !ctx.count && v.id == a {
                ctx.local(a, alpha.sum(n, |j| t.at(wa, j)));
            }
            if !ctx.count && v.id == b {
                ctx.local(
                    b,
                    alpha.sum(n, |j| sub(t.at(wb, j), t.at(self.bc, s2[j] as usize))),
                );
            }
            let index = invert(s2, n, !ctx.count && v.sees(b));
            ctx.halves(n, a, |j, part, _| {
                let x = if part == 0 {
                    Prime(t.at(self.ac, j), 0)
                } else {
                    alpha.at(index[j] as usize)
                };
                ([x], Prime::default())
            });
            return vec![];
        }
        let from_a = v.c == a;
        let peer = if from_a { b } else { a };
        let message = if from_a { self.ac } else { self.bc };
        if !ctx.count && v.id == c {
            ctx.local(c, alpha.sum(n, |j| t.at(message, j)));
        }
        if !ctx.count && v.id == peer {
            ctx.local(
                peer,
                alpha.sum(n, |j| {
                    let z = t.at(self.z, j);
                    if from_a {
                        sub(t.at(self.rho, j), z)
                    } else {
                        z
                    }
                }),
            );
        }
        if !from_a {
            let beta = ctx.indexed(n);
            if !ctx.count && v.id == a {
                ctx.local(a, beta.sum(n, |j| t.at(self.ba, j)));
            }
            if !ctx.count && v.id == c {
                ctx.local(c, beta.sum(n, |j| t.at(self.m, j)));
            }
            let index = invert(s2, n, !ctx.count && v.sees(c));
            ctx.halves(n, a, |j, part, _| {
                let x = if part == 0 {
                    Prime(t.at(self.rho, j), 0)
                } else {
                    beta.at(index[j] as usize)
                };
                ([x], Prime::default())
            });
        }
        let index = invert(s1, n, !ctx.count && v.sees(peer));
        index
            .par_iter()
            .with_min_len(4096)
            .map(|&i| alpha.at(i as usize))
            .collect()
    }

    /// Prove the use of an output in the next map, product or sum.
    /// In the next map the holder of the coefficients is exactly
    /// the party sharing s3. Otherwise the coefficients are public.
    pub(super) fn predict(&self, ctx: &mut Build<Prime>, alpha: &[Prime]) {
        let v = ctx.access;
        let t = v.t;
        let [a, b, c] = self.map.roles;
        if v.c == b {
            return;
        }
        let peer = if v.c == a { c } else { a };
        let n = self.map.from;
        let index = invert(&self.map.stages[2], n, !ctx.count && v.sees(peer));
        let [wa, wb] = self.w.unwrap();
        ctx.halves(n, b, |i, part, claim| {
            if part == 0 {
                let x = if v.c == a {
                    t.at(self.ba, i)
                } else {
                    add(t.at(wb, i), t.at(self.m, i))
                };
                ([Prime(x, 0)], Prime::default())
            } else {
                let coefficient = selected(&index, alpha, i);
                let local = if claim && v.c == c {
                    coefficient.scale(sub(0, t.at(wa, i)))
                } else {
                    Prime::default()
                };
                ([coefficient], local)
            }
        });
    }
}

/// Invert only the indices. Stages 1 and 2 are permutations. Stage
/// 3 is an injection and unused positions have coefficient zero.
fn invert(map: &[u32], n: usize, known: bool) -> Vec<u32> {
    if !known {
        return vec![];
    }
    assert!(map.len() <= u32::MAX as usize);
    let mut index = vec![u32::MAX; n];
    for (i, &j) in map.iter().enumerate() {
        index[j as usize] = i as u32;
    }
    index
}

#[inline]
fn selected(index: &[u32], alpha: &[Prime], i: usize) -> Prime {
    index
        .get(i)
        .and_then(|&j| alpha.get(j as usize))
        .copied()
        .unwrap_or_default()
}

/// Move neighbour differences, or a running sum, to the coefficients.
pub(super) fn differences(alpha: &mut [Prime]) {
    for i in 1..alpha.len() {
        alpha[i - 1] = alpha[i - 1].sub(alpha[i]);
    }
}

pub(super) fn suffix(alpha: &mut [Prime]) {
    let mut sum = Prime::default();
    for x in alpha.iter_mut().rev() {
        sum = sum.add(*x);
        *x = sum;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::math::Stream;

    #[test]
    fn transpose_matches_permuting_then_selecting() {
        let mut rng = Stream::for_test(238);
        for n in [1, 3, 8, 71, 513, 4099, 32769] {
            let mut map: Vec<_> = (0..n as u32).collect();
            for (i, r) in rng.bits(n).into_iter().enumerate() {
                map.swap(i, r as usize % n);
            }
            let x = Prime::draw(&mut rng, n);
            for k in [0, 1, n / 2, n] {
                let alpha = Prime::draw(&mut rng, k);
                let inverse = invert(&map[..k], n, true);
                let scattered: Vec<_> = (0..n).map(|i| selected(&inverse, &alpha, i)).collect();
                let expected = alpha
                    .iter()
                    .zip(&map)
                    .map(|(&a, &j)| a.mul(x[j as usize]))
                    .fold(Prime::default(), Prime::add);
                let actual = scattered
                    .iter()
                    .zip(&x)
                    .map(|(&a, &b)| a.mul(b))
                    .fold(Prime::default(), Prime::add);
                assert_eq!(actual, expected);
                let hidden = invert(&[], n, false);
                assert!(hidden.is_empty());
                assert_eq!(selected(&hidden, &alpha, 0), Prime::default());
            }
        }
    }
}
