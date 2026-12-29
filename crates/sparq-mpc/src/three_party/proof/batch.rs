//! Fold one inner product using a bounded amount of working space.
//!
//! To reduce one batch, put *all other* positions (including both
//! pads and previously reduced batches) in block 0, opposite zeros.
//! Their P is unchanged and Q acquires a factor r. Until a batch is
//! reached we can keep this factor outside its vectors and apply it
//! once per outgoing coefficient. No batch has its own claim or pads.

use rayon::prelude::*;

use super::{
    invalid, Check, Coins, Element, Hash, Initial, MpcError, Proof, Reader, Statement, View,
};

#[derive(Clone, Copy)]
pub(crate) struct Schedule {
    limit: usize,
    before: usize,
    width: usize,
    after: usize,
    plain: bool,
}

fn steps(n: usize) -> usize {
    (usize::BITS - n.saturating_sub(1).leading_zeros()) as usize
}

impl Schedule {
    pub(crate) fn new(dense: usize, width: usize, columns: usize) -> Self {
        // Two possible short tails add at most one batch. Include
        // both pads in the final folds and charge a k<=64 initial fold.
        // The numerators of the error bound (research/mpc-three-party-engine.md) are at most
        //   4 + 2*(97*20 + 7 + 63) = 4024,
        //   4 + 2*(65*24 + 7 + 63) = 3264,
        //   4 + 2*(33*59 + 6 + 63) = 4036 (up to usize::MAX).
        // All three are below p² / 2^110.
        let n = dense + columns;
        let batches = if n <= 1 << 26 {
            96
        } else if n <= 1 << 30 {
            64
        } else {
            32
        };
        let limit = n.div_ceil(batches).next_power_of_two().max(1 << 17);
        Self::with_limit(dense, width, columns, limit)
    }

    pub(super) fn with_limit(dense: usize, width: usize, columns: usize, limit: usize) -> Self {
        assert!((1..=64).contains(&width));
        let plain = width == 1 && dense < limit;
        let folds = |n| n / limit * steps(limit) + steps(n % limit);
        let groups = dense.div_ceil(limit) + columns.div_ceil(limit);
        Self {
            limit,
            width,
            plain,
            before: if plain { 0 } else { folds(dense) },
            after: if plain {
                steps(dense + 2)
            } else {
                folds(columns) + steps(groups + 2)
            },
        }
    }

    /// Two words per off-centre value to V1 and one digest per fold to V2.
    pub(crate) fn lengths(self) -> [usize; 2] {
        let pairs = self.before + self.after;
        [
            4 * (pairs + self.width - 1),
            4 * (pairs + usize::from(self.width > 1)),
        ]
    }

    fn widths(self) -> impl Iterator<Item = usize> {
        std::iter::repeat_n(2, self.before)
            .chain((self.width > 1).then_some(self.width))
            .chain(std::iter::repeat_n(2, self.after))
    }
}

enum Transcript<F> {
    Send {
        key: Hash,
        coins: Coins,
        proof: Proof,
    },
    Read {
        challenges: std::vec::IntoIter<F>,
        claim: F,
        weight: F,
        key: Hash,
    },
}

pub(crate) struct Batches<F> {
    schedule: Schedule,
    transcript: Transcript<F>,
    work: Statement<F>,
    filled: usize,
    tail: Statement<F>,
    scale: F,
}

impl<F: Element> Batches<F> {
    pub(crate) fn prover(schedule: Schedule, key: Hash, mut coins: Coins) -> Self {
        let mut tail = Statement::new(View::Prover);
        tail.pad(&mut coins.streams);
        let proof = Proof {
            messages: schedule.lengths().map(Vec::with_capacity),
        };
        Self {
            schedule,
            tail,
            filled: 0,
            work: Statement::new(View::Prover),
            scale: F::ONE,
            transcript: Transcript::Send { key, coins, proof },
        }
    }

    pub(crate) fn verifier(
        schedule: Schedule,
        key: Hash,
        coins: Coins,
        view: View,
        data: &[u64],
    ) -> Result<Self, MpcError> {
        let side = usize::from(view == View::Second);
        let mut reader = Reader {
            key,
            coins,
            data,
            side,
        };
        let mut tail = Statement::new(view);
        tail.pad(&mut reader.coins.streams);
        // Reading first also validates the whole frame before using it.
        // The claim recurrence is affine in the initial local claim,
        // which won't be known until the last row has been visited.
        let mut challenges = Vec::new();
        let (mut claim, mut weight) = (F::default(), F::ONE);
        for k in schedule.widths() {
            let r = reader.read(k, &mut claim)?;
            for _ in 1..k {
                weight = weight.mul(r);
            }
            challenges.push(r);
        }
        if !reader.data.is_empty() {
            return Err(invalid());
        }
        Ok(Self {
            schedule,
            tail,
            filled: 0,
            work: Statement::new(view),
            scale: F::ONE,
            transcript: Transcript::Read {
                challenges: challenges.into_iter(),
                claim,
                weight,
                key: reader.key,
            },
        })
    }

    /// Offer whole rows to the emitter. Only the last row can straddle
    /// the public batch boundary, so move at most k-1 values to the front.
    pub(crate) fn rows(
        &mut self,
        n: usize,
        k: usize,
        mut emit: impl FnMut(usize, usize, &mut [F], &mut [F]),
    ) {
        let cap = self.schedule.limit;
        let mut start = 0;
        while start < n {
            let at = self.filled;
            let rows = if k == 0 {
                n
            } else {
                (n - start).min((cap - at).div_ceil(k))
            };
            let end = at + rows * k;
            let view = self.work.view;
            let [p, q] = &mut self.work.vectors;
            fn extend<F: Element>(
                v: &mut Vec<F>,
                visible: bool,
                at: usize,
                end: usize,
            ) -> &mut [F] {
                if !visible {
                    return &mut [];
                }
                if end > v.len() {
                    v.reserve_exact(end - v.len());
                    v.resize(end, F::default());
                }
                &mut v[at..end]
            }
            emit(
                start,
                rows,
                extend(p, view.sees(0), at, end),
                extend(q, view.sees(1), at, end),
            );
            start += rows;
            self.filled = end;
            while self.filled >= cap {
                self.flush(cap);
            }
        }
    }

    fn flush(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let growth = reduce(&mut self.transcript, &mut self.work, n, self.scale);
        let [_, q] = &mut self.tail.vectors;
        for x in q {
            *x = x.mul(growth);
        }
        for (i, (work, tail)) in self
            .work
            .vectors
            .iter_mut()
            .zip(&mut self.tail.vectors)
            .enumerate()
        {
            if work.is_empty() {
                continue;
            }
            tail.push(if i == 0 {
                work[0]
            } else {
                work[0].mul(self.scale)
            });
            work.copy_within(n..self.filled, 0);
        }
        self.filled -= n;
        self.scale = self.scale.mul(growth);
    }

    fn finish(&mut self, initial: impl Initial<F>) {
        if self.schedule.plain {
            // A small, unstructured statement already fits in one batch.
            for (v, pads) in self.work.vectors.iter_mut().zip(&mut self.tail.vectors) {
                v.append(pads);
            }
            std::mem::swap(&mut self.work, &mut self.tail);
        } else {
            self.flush(self.filled);
            let k = self.schedule.width;
            if k > 1 {
                let r = match &mut self.transcript {
                    Transcript::Send { key, coins, proof } => {
                        let mut c = initial.crosses();
                        assert_eq!(c.len(), 2 * k - 2);
                        for x in &mut c {
                            *x = x.mul(self.scale);
                        }
                        proof.send(key, coins, &c)
                    }
                    Transcript::Read { challenges, .. } => challenges.next().unwrap(),
                };
                // Previously reduced columns and pads go in block k-1.
                // Only their P changes. The evaluated panels still have
                // the same deferred Q factor as every unvisited column.
                let power = (1..k).fold(F::ONE, |x, _| x.mul(r));
                for x in &mut self.tail.vectors[0] {
                    *x = x.mul(power);
                }
                initial.evaluate(r, self);
                self.flush(self.filled);
            }
            for v in &mut self.tail.vectors {
                if !v.is_empty() {
                    v.rotate_left(2);
                }
            }
        }
        let n = self.tail.len();
        reduce(&mut self.transcript, &mut self.tail, n, F::ONE);
    }

    pub(crate) fn prove(mut self, initial: impl Initial<F>) -> Proof {
        self.finish(initial);
        let Transcript::Send { proof, .. } = self.transcript else {
            unreachable!()
        };
        debug_assert_eq!(
            proof.messages.each_ref().map(Vec::len),
            self.schedule.lengths()
        );
        proof
    }

    pub(crate) fn verify(mut self, initial: impl Initial<F>, local: F) -> Check<F> {
        self.finish(initial);
        let Transcript::Read {
            challenges,
            claim,
            weight,
            key,
        } = self.transcript
        else {
            unreachable!()
        };
        assert_eq!(challenges.len(), 0);
        let side = usize::from(self.tail.view == View::Second);
        Check {
            element: self.tail.vectors[side][0],
            claim: claim.add(local.mul(weight)),
            challenge: key,
        }
    }
}

/// For a power-of-two batch the two-block folds give one factor per
/// index bit. A verifier already knows all the challenges. Form the
/// weights for the low and high bits separately and make a single
/// read-only pass over its vector. Q reverses the choice at every bit.
pub(super) fn project<F: Element>(v: &[F], r: &[F], reverse: bool) -> F {
    let weights = |bits: &[F]| {
        let mut out = Vec::with_capacity(1 << bits.len());
        out.push(F::ONE);
        for &x in bits.iter().rev() {
            for i in 0..out.len() {
                out.push(out[i].mul(x));
            }
        }
        if reverse {
            out.reverse();
        }
        out
    };
    let (hi, lo) = r.split_at(r.len() / 2);
    let (rows, cols) = (weights(hi), weights(lo));
    v.par_chunks_exact(cols.len())
        .zip(rows.par_iter())
        .with_min_len(16)
        .map(|(chunk, &row)| F::dot(chunk, &cols).mul(row))
        .reduce(F::default, F::add)
}

fn reduce<F: Element>(t: &mut Transcript<F>, s: &mut Statement<F>, mut n: usize, scale: F) -> F {
    if n >= 4096 && n.is_power_of_two() {
        if let Transcript::Read { challenges, .. } = t {
            let count = n.ilog2() as usize;
            let r = &challenges.as_slice()[..count];
            let side = usize::from(s.view == View::Second);
            let v = &mut s.vectors[side][..n];
            v[0] = project(v, r, side == 1);
            let growth = r.iter().copied().fold(F::ONE, F::mul);
            challenges.nth(count - 1);
            return growth;
        }
    }
    let mut growth = F::ONE;
    match t {
        Transcript::Send { key, coins, proof } if n > 1 => {
            let mut c = s.crosses(n);
            loop {
                let r = proof.send(key, coins, &c.map(|x| x.mul(scale)));
                growth = growth.mul(r);
                if n == 2 {
                    s.fold(n, r);
                    break;
                }
                if n.is_multiple_of(4) {
                    c = s.fold_and_cross(n, r);
                } else {
                    s.fold(n, r);
                    c = s.crosses(n.div_ceil(2));
                }
                n = n.div_ceil(2);
            }
        }
        Transcript::Send { .. } => {}
        Transcript::Read { challenges, .. } => {
            while n > 1 {
                let r = challenges.next().unwrap();
                s.fold(n, r);
                growth = growth.mul(r);
                n = n.div_ceil(2);
            }
        }
    }
    growth
}

#[cfg(test)]
pub(crate) fn batch_values<F: Element>(packed: impl Initial<F>, r: F) -> [Vec<F>; 2] {
    let mut batch = Batches::prover(Schedule::new(0, 1, 0), [0; 4], super::reference::coins());
    packed.evaluate(r, &mut batch);
    batch.work.vectors
}
