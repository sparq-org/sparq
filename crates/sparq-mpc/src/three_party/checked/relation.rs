//! From the message equations to the two halves of an inner product.
//!
//! For prover c, V1 is c+1 and V2 is c-1. Write the prediction as
//! local terms plus cross terms. Put the cross terms on the left and
//! the actual message minus the local terms on the right. A verifier
//! stores only its own side. Counting visits the same public shapes
//! without drawing challenges or looking at the data.

use rayon::prelude::*;

use super::super::math::{Stream, CHUNK};
use super::super::party::Field;
use super::super::proof::{coefficients, Batches, Binary, Element, Hash, Prime, View};
use super::wire::{next, prev, Tape};

#[derive(Clone, Copy)]
pub(super) struct Access<'a> {
    pub(super) t: &'a Tape,
    pub(super) c: usize,
    pub(super) id: usize,
    pub(super) view: View,
}

impl Access<'_> {
    #[inline]
    pub(super) fn sees(self, peer: usize) -> bool {
        self.c == self.id || self.id == peer
    }

    /// The holder part shared by c and the named verifier.
    #[inline]
    pub(super) fn part(self, v: &Field, peer: usize) -> &[u64] {
        if !self.sees(peer) {
            return &[];
        }
        let other = if self.c == self.id { peer } else { self.c };
        if other == next(self.id) {
            &v.b
        } else {
            &v.a
        }
    }

    #[inline]
    pub(super) fn value(self, v: &Field, peer: usize, i: usize) -> u64 {
        let a = self.part(v, peer);
        if a.is_empty() {
            0
        } else {
            a[i]
        }
    }
}

pub(super) struct Build<'a, F> {
    pub(super) access: Access<'a>,
    pub(super) batch: Option<Batches<F>>,
    pub(super) claim: F,
    pub(super) count: bool,
    pub(super) dense: usize,
    pub(super) wide: usize,
    stream: Stream,
}

/// Retain only the factors when the next operation is a permutation.
pub(super) struct Weights<F> {
    rows: Vec<F>,
    cols: Vec<F>,
}

impl<F: Element> Weights<F> {
    #[inline]
    pub(super) fn at(&self, i: usize) -> F {
        if self.rows.is_empty() {
            self.cols[i]
        } else {
            self.rows[i / CHUNK].mul(self.cols[i % CHUNK])
        }
    }

    pub(super) fn expand(self, n: usize) -> Vec<F> {
        if self.rows.is_empty() {
            return self.cols;
        }
        let mut out = vec![F::default(); n];
        out.par_chunks_mut(CHUNK)
            .zip(self.rows.par_iter())
            .for_each(|(chunk, &r)| {
                F::fold::<false>(chunk, &self.cols[..chunk.len()], r);
            });
        out
    }
}

impl Weights<Prime> {
    /// Compute Σ_i R_chunk C_offset x_i without ever expanding R C.
    /// Each x_i is one subfield word. The sum of 64 products of two
    /// residues fits per component before modular reduction.
    pub(super) fn sum(&self, n: usize, value: impl Fn(usize) -> u64 + Sync) -> Prime {
        let dot = |start: usize, weights: &[Prime]| {
            let mut total = Prime::default();
            for (j, group) in weights.chunks(64).enumerate() {
                let block = Prime::weighted_sum(
                    group
                        .iter()
                        .enumerate()
                        .map(|(k, &w)| (w, value(start + 64 * j + k))),
                );
                total = total.add(block);
            }
            total
        };
        if self.rows.is_empty() {
            return dot(0, &self.cols);
        }
        self.rows
            .par_iter()
            .enumerate()
            .map(|(j, &r)| {
                let start = j * CHUNK;
                r.mul(dot(start, &self.cols[..CHUNK.min(n - start)]))
            })
            .reduce(Prime::default, Prime::add)
    }
}

impl<'a, F: Element> Build<'a, F> {
    pub(super) fn new(id: usize, c: usize, t: &'a Tape, input: Option<(Hash, Batches<F>)>) -> Self {
        let view = if id == c {
            View::Prover
        } else if id == next(c) {
            View::First
        } else {
            View::Second
        };
        Self {
            access: Access { t, c, id, view },
            claim: F::default(),
            count: input.is_none(),
            dense: 0,
            wide: 0,
            stream: coefficients(input.as_ref().map(|x| x.0).unwrap_or_default()),
            batch: input.map(|x| x.1),
        }
    }

    pub(super) fn draw(&mut self, n: usize) -> Vec<F> {
        if self.count {
            vec![]
        } else {
            F::draw(&mut self.stream, n)
        }
    }

    /// For a long list of equations, take the product of two draws,
    /// one for the chunk and one for the offset. Each equation has its own monomial R[chunk] C[offset]
    /// in independent full-field draws. The degree is two even for the
    /// last short chunk. Relations already indexed by (bin, bit/group)
    /// must use draw() directly for each factor, never this method.
    pub(super) fn indexed(&mut self, n: usize) -> Weights<F> {
        if self.count || n < 8 * CHUNK {
            Weights {
                rows: vec![],
                cols: self.draw(n),
            }
        } else {
            Weights {
                rows: self.draw(n.div_ceil(CHUNK)),
                cols: self.draw(CHUNK),
            }
        }
    }

    pub(super) fn weights(&mut self, n: usize) -> Vec<F> {
        self.indexed(n).expand(n)
    }

    pub(super) fn local(&mut self, peer: usize, value: F) {
        if self.access.id == peer {
            self.claim = self.claim.add(value);
        }
    }

    /// Generate an entire half-row at once. Part 0 belongs to peer,
    /// part 1 to the other verifier. The prover needs both vectors and
    /// neither local claim, a verifier only visits its own part.
    pub(super) fn halves<const N: usize>(
        &mut self,
        n: usize,
        peer: usize,
        emit: impl Fn(usize, usize, bool) -> ([F; N], F) + Sync,
    ) {
        self.half_rows(n, N, peer, |i, part, claim, out| {
            let (values, local) = emit(i, part, claim);
            out.copy_from_slice(&values);
            local
        });
    }

    pub(super) fn half_rows(
        &mut self,
        n: usize,
        k: usize,
        peer: usize,
        emit: impl Fn(usize, usize, bool, &mut [F]) -> F + Sync,
    ) {
        let flip = usize::from(peer == prev(self.access.c));
        let view = self.access.view;
        let claim = view != View::Prover;
        self.blocks(n, k, |start, end, p, q| {
            // Pick the orientation once per block. Each half writes
            // consecutive columns and reads only its own link.
            let (first, second) = if flip == 0 { (p, q) } else { (q, p) };
            let mut total = F::default();
            let mut run = |part, out: &mut [F]| {
                for (j, i) in (start..end).enumerate() {
                    let value = emit(i, part, claim, &mut out[j * k..][..k]);
                    if claim {
                        total = total.add(value);
                    }
                }
            };
            if view.sees(flip) {
                run(0, first);
            }
            if view.sees(1 - flip) {
                run(1, second);
            }
            total
        });
    }

    /// n rows each contributing exactly k two-sided terms. No per-row
    /// allocations. A purely local relation has k=0.
    pub(super) fn rows(&mut self, n: usize, k: usize, f: impl Fn(usize, &mut Row<F>) + Sync) {
        let access = self.access;
        self.blocks(n, k, |start, end, left, right| {
            let mut row = Row {
                c: access.c,
                id: access.id,
                columns: [left, right],
                at: 0,
                claim: F::default(),
            };
            for i in start..end {
                f(i, &mut row);
            }
            debug_assert_eq!(row.at, (end - start) * k);
            row.claim
        });
    }

    fn blocks(
        &mut self,
        n: usize,
        k: usize,
        f: impl Fn(usize, usize, &mut [F], &mut [F]) -> F + Sync,
    ) {
        self.dense += k * n;
        // Only a verifier evaluates a claim. The prover sends no central coefficient.
        if self.count || n == 0 || (k == 0 && self.access.view == View::Prover) {
            return;
        }
        let access = self.access;
        let batch = self.batch.as_mut().unwrap();
        let mut claim = F::default();
        batch.rows(n, k, |base, n, left, right| {
            let work = |start: usize, end: usize, left: &mut [F], right: &mut [F]| {
                f(base + start, base + end, left, right)
            };
            let chunk = CHUNK / k.clamp(1, 64);
            let bounds = |j: usize| (j * chunk, n.min((j + 1) * chunk));
            let z = if n <= chunk {
                work(0, n, left, right)
            } else if k == 0 {
                (0..n.div_ceil(chunk))
                    .into_par_iter()
                    .map(|j| {
                        let (a, b) = bounds(j);
                        work(a, b, &mut [], &mut [])
                    })
                    .reduce(F::default, F::add)
            } else {
                let ls = left.par_chunks_mut(chunk * k);
                let rs = right.par_chunks_mut(chunk * k);
                match access.view {
                    View::Prover => {
                        ls.zip(rs).enumerate().for_each(|(j, (l, r))| {
                            let (a, b) = bounds(j);
                            work(a, b, l, r);
                        });
                        F::default()
                    }
                    View::First => ls
                        .enumerate()
                        .map(|(j, l)| {
                            let (a, b) = bounds(j);
                            work(a, b, l, &mut [])
                        })
                        .reduce(F::default, F::add),
                    View::Second => rs
                        .enumerate()
                        .map(|(j, r)| {
                            let (a, b) = bounds(j);
                            work(a, b, &mut [], r)
                        })
                        .reduce(F::default, F::add),
                }
            };
            claim = claim.add(z);
        });
        self.claim = self.claim.add(claim);
    }
}

/// Accumulate a local word equation through the same binary dot
/// kernel as the fold, without allocating a word per bin.
pub(super) fn word_sum(weights: &[Binary], word: impl Fn(usize) -> Binary + Sync) -> Binary {
    const BLOCK: usize = 128;
    weights
        .par_chunks(CHUNK)
        .enumerate()
        .map(|(j, chunk)| {
            let mut words = [Binary::default(); BLOCK];
            let mut sum = Binary::default();
            for (k, part) in chunk.chunks(BLOCK).enumerate() {
                let offset = j * CHUNK + k * BLOCK;
                for (i, v) in words.iter_mut().take(part.len()).enumerate() {
                    *v = word(offset + i);
                }
                sum = sum.add(Binary::dot(&words[..part.len()], part));
            }
            sum
        })
        .reduce(Binary::default, Binary::add)
}

pub(super) struct Row<'a, F> {
    c: usize,
    columns: [&'a mut [F]; 2],
    at: usize,
    id: usize,
    claim: F,
}

impl<F: Element> Row<'_, F> {
    /// A term of the right hand side, known by peer.
    #[inline]
    pub(super) fn local(&mut self, peer: usize, value: F) {
        debug_assert_ne!(peer, self.c);
        if peer == self.id {
            self.claim = self.claim.add(value);
        }
    }

    /// The first argument belongs to peer, the second to the other
    /// verifier. The two orientations give the same inner product.
    #[inline]
    pub(super) fn cross(&mut self, peer: usize, x: F, y: F) {
        debug_assert_ne!(peer, self.c);
        let [a, b] = if peer == next(self.c) { [x, y] } else { [y, x] };
        let [l, r] = &mut self.columns;
        if !l.is_empty() {
            l[self.at] = a;
        }
        if !r.is_empty() {
            r[self.at] = b;
        }
        self.at += 1;
    }
}

/// For Σ alpha_j (a_j + b_j) (u + v), the first verifier contributes
/// [Σ alpha_j a_j, u] and the second [v, Σ alpha_j b_j]. Each subtracts
/// its local product from its share of the weighted messages.
#[inline]
pub(super) fn products<const N: usize>(
    part: usize,
    factors: [(Prime, u64); N],
    right: u64,
    sent: Option<[u64; N]>,
) -> ([Prime; 2], Prime) {
    let weighted = |shares: [u64; N]| {
        if N == 1 {
            factors[0].0.scale(shares[0])
        } else {
            Prime::weighted_sum(factors.iter().zip(shares).map(|((w, _), x)| (*w, x)))
        }
    };
    let left = weighted(factors.map(|(_, x)| x));
    let mut columns = [left, Prime(right, 0)];
    if part == 1 {
        columns.reverse();
    }
    let local = sent.map_or(Prime::default(), |words| {
        weighted(words).sub(left.scale(right))
    });
    (columns, local)
}

impl Row<'_, Prime> {
    /// Add the prediction alpha * (x XOR y) in the PRIME field.
    #[inline]
    pub(super) fn bit(&mut self, peer: usize, other: usize, alpha: Prime, x: u64, y: u64) {
        let neg = Prime::default().sub(alpha);
        let left = neg.bit(x);
        self.local(peer, left);
        self.local(other, neg.bit(y));
        self.cross(peer, left.add(left), Prime(y, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::proof::{Coins, Schedule};

    fn check<F: Element>() {
        let t = Tape::default();
        let key = [911, 121, 67, 8324];
        let coins = Coins {
            streams: [17, 18].map(Stream::for_test),
            salt: [19; 4],
        };
        let batch = Batches::prover(Schedule::new(0, 1, 0), key, coins);
        let mut ctx = Build::<F>::new(0, 0, &t, Some((key, batch)));
        let mut count = Build::<F>::new(0, 0, &t, None);
        let mut reference = coefficients(key);
        for n in [0usize, 1, 37, 32767, 32768, 32769, 42013, 5] {
            assert!(count.weights(n).is_empty());
            let expected = if n < 32768 {
                F::draw(&mut reference, n)
            } else {
                let row = F::draw(&mut reference, n.div_ceil(4096));
                let col = F::draw(&mut reference, 4096);
                (0..n).map(|i| row[i / 4096].mul(col[i % 4096])).collect()
            };
            let weights = ctx.indexed(n);
            for (i, &w) in expected.iter().enumerate() {
                assert_eq!(weights.at(i), w);
            }
            assert_eq!(weights.expand(n), expected);
        }
        assert_eq!(ctx.draw(1), F::draw(&mut reference, 1));
    }

    #[test]
    fn indexed_coefficients_match_explicit_products() {
        check::<Prime>();
        check::<Binary>();
    }

    #[test]
    fn halves_match_explicit_rows_in_both_orientations() {
        let tape = Tape::default();
        let key = [821, 173, 91, 6];
        let coins = || Coins {
            streams: [7, 12].map(Stream::for_test),
            salt: [24; 4],
        };
        let mut rng = Stream::for_test(8291);
        // Include a purely local relation, an empty one, and a row
        // crossing a batch boundary part way through its seven terms.
        for (n, k) in [(0, 2), (1, 0), (1, 3), (31, 2), (4099, 1), (18749, 7)] {
            let vectors = [Prime::draw(&mut rng, n * k), Prime::draw(&mut rng, n * k)];
            let first = Prime::draw(&mut rng, n);
            let other = (0..n)
                .map(|i| {
                    let terms = k * i..k * (i + 1);
                    terms
                        .map(|j| vectors[0][j].mul(vectors[1][j]))
                        .fold(Prime::default(), Prime::add)
                        .sub(first[i])
                })
                .collect();
            let local = [first, other];
            let schedule = Schedule::new(n * k, 1, 0);
            for peer in [1, 2] {
                let side = peer - 1;
                let mut explicit = Batches::prover(schedule, key, coins());
                explicit.rows(n * k, 1, |start, count, p, q| {
                    p.copy_from_slice(&vectors[side][start..][..count]);
                    q.copy_from_slice(&vectors[1 - side][start..][..count]);
                });
                let proof = explicit.prove(());
                for (id, view) in [View::Prover, View::First, View::Second]
                    .into_iter()
                    .enumerate()
                {
                    let batch = if id == 0 {
                        Batches::prover(schedule, key, coins())
                    } else {
                        Batches::verifier(schedule, key, coins(), view, &proof.messages[id - 1])
                            .unwrap()
                    };
                    let mut ctx = Build::new(id, 0, &tape, Some((key, batch)));
                    ctx.half_rows(n, k, peer, |i, part, claim, out| {
                        assert_eq!(claim, id != 0);
                        if claim {
                            assert_eq!(part, usize::from(id != peer));
                        }
                        out.copy_from_slice(&vectors[part][k * i..][..k]);
                        local[part][i]
                    });
                    assert_eq!(ctx.dense, n * k);
                    if id == 0 {
                        assert_eq!(ctx.batch.unwrap().prove(()).messages, proof.messages);
                    } else {
                        let part = usize::from(id != peer);
                        let claim = local[part]
                            .iter()
                            .copied()
                            .fold(Prime::default(), Prime::add);
                        assert_eq!(ctx.claim, claim);
                        let mut expected = Batches::verifier(
                            schedule,
                            key,
                            coins(),
                            view,
                            &proof.messages[id - 1],
                        )
                        .unwrap();
                        expected.rows(n * k, 1, |start, count, p, q| {
                            let half = if id == 1 { p } else { q };
                            half.copy_from_slice(&vectors[part][start..][..count]);
                        });
                        let (mut reference, mut got) = (vec![], vec![]);
                        expected.verify((), claim).write(&mut reference);
                        ctx.batch.unwrap().verify((), ctx.claim).write(&mut got);
                        assert_eq!(got, reference);
                    }
                }
            }
        }
    }

    #[test]
    fn factored_sum_agrees_with_full_length_dot() {
        let mut rng = Stream::for_test(2938);
        for n in [0usize, 1, 7, 63, 64, 65, 32767, 32768, 32769, 70003] {
            let x = rng.field(n);
            let weights = if n < 32768 {
                Weights {
                    rows: vec![],
                    cols: Prime::draw(&mut rng, n),
                }
            } else {
                Weights {
                    rows: Prime::draw(&mut rng, n.div_ceil(4096)),
                    cols: Prime::draw(&mut rng, 4096),
                }
            };
            let actual = weights.sum(n, |i| x[i]);
            let expected = weights
                .expand(n)
                .into_iter()
                .zip(x)
                .map(|(w, a)| w.scale(a))
                .fold(Prime::default(), Prime::add);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn common_factor_agrees_with_separate_products() {
        use crate::three_party::math::{add, mul};
        fn check<const N: usize>(rng: &mut Stream) {
            for n in [1, 2, 7, 37, 199] {
                let weights = Prime::draw(rng, n * N);
                let v = rng.field(2 * n);
                let u = rng.field(2 * n * N);
                let mut p = vec![Prime::default(); 2 * n];
                let mut q = p.clone();
                let mut rhs = Prime::default();
                for id in 1..=2 {
                    let out = if id == 1 { &mut p } else { &mut q };
                    // Each view has only one of each pair of shares.
                    let part = |values: &[u64], j| values[2 * j + id - 1];
                    for i in 0..n {
                        let factors = std::array::from_fn::<_, N, _>(|j| {
                            (weights[N * i + j], part(&u, N * i + j))
                        });
                        let (columns, local) = products(id - 1, factors, part(&v, i), Some([0; N]));
                        assert_eq!(products(id - 1, factors, part(&v, i), None).0, columns);
                        out[2 * i..2 * i + 2].copy_from_slice(&columns);
                        rhs = rhs.add(local);
                    }
                }
                let mut expected = Prime::default();
                for (j, &w) in weights.iter().enumerate() {
                    let x = add(u[2 * j], u[2 * j + 1]);
                    let y = add(v[2 * (j / N)], v[2 * (j / N) + 1]);
                    expected = expected.add(w.scale(mul(x, y)));
                }
                assert_eq!(Prime::dot(&p, &q).sub(rhs), expected);
            }
        }
        let mut rng = Stream::for_test(594);
        check::<1>(&mut rng);
        check::<3>(&mut rng);
    }

    #[test]
    fn row_bit_matches_explicit_xor() {
        let mut rng = Stream::for_test(811);
        for n in [1, 3, 16, 53, 277] {
            let alpha = Prime::draw(&mut rng, n);
            let bits = rng.bits(n);
            for dealer in [1, 2] {
                let mut p = vec![Prime::default(); n];
                let mut q = p.clone();
                let mut claim = Prime::default();
                for id in [1, 2] {
                    let columns = if id == 1 {
                        [p.as_mut_slice(), &mut [][..]]
                    } else {
                        [&mut [][..], q.as_mut_slice()]
                    };
                    let mut row = Row {
                        c: 0,
                        id,
                        columns,
                        at: 0,
                        claim: Prime::default(),
                    };
                    for i in 0..n {
                        let h = if id == dealer { 0 } else { bits[i] & 1 };
                        let u = if id == dealer { bits[i] >> 1 & 1 } else { 0 };
                        row.bit(dealer, 3 - dealer, alpha[i], u, h);
                    }
                    claim = claim.add(row.claim);
                }
                let expected = (0..n)
                    .map(|i| {
                        let h = bits[i] & 1;
                        let xor = h ^ (bits[i] >> 1 & 1);
                        alpha[i].scale(xor)
                    })
                    .fold(Prime::default(), Prime::add);
                assert_eq!(Prime::dot(&p, &q).sub(claim), expected);
            }
        }
    }

    #[test]
    fn word_sums_match_scalar_products() {
        let mut rng = Stream::for_test(717);
        for n in [0, 1, 117, 127, 128, 129, 4095, 4096, 4097, 32789] {
            let v = Binary::draw(&mut rng, n);
            let w = Binary::draw(&mut rng, n);
            let actual = word_sum(&w, |i| v[i]);
            let expected = v
                .iter()
                .zip(&w)
                .map(|(&a, &b)| a.mul(b))
                .fold(Binary::default(), Binary::add);
            assert_eq!(actual, expected);
        }
    }
}
