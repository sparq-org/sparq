//! One computing party: its shares, its links to the other two, and the linear steps, products and
//! reorderings on shares. The zero tests and comparisons are in [`super::tables`].
//!
//! A value is split into three parts. Party `i` holds parts `i` and `i + 1`, modulo 3, as `a` and
//! `b`. The seed of part `i` is known to the two parties that hold that part.
//!
//! A sum of three numbers, one at each party, is the other form in which a value occurs. A party
//! hides its *summand* before it sends it, with numbers that add up to zero over the three.
//!
//! In some steps the parties have different roles. The rows are then cut in three ranges, and the
//! roles change with the range, so all three send equally much.

use std::ops::Range;

use rayon::prelude::*;
use sha2::{Digest, Sha512};

use super::math::{add, sub, Stream, CHUNK};
use super::net::Link;
use crate::partial::MpcError;

/// Two parts of a column. Store inputs use XOR. Arithmetic on values uses the prime field.
#[derive(Clone, Default)]
pub(crate) struct Field {
    pub(crate) a: Vec<u64>,
    pub(crate) b: Vec<u64>,
}

impl Field {
    pub(crate) fn zeros(len: usize) -> Field {
        Field {
            a: vec![0; len],
            b: vec![0; len],
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.a.len()
    }

    pub(crate) fn append(&mut self, mut other: Field) {
        self.a.append(&mut other.a);
        self.b.append(&mut other.b);
    }

    pub(crate) fn part(&self, range: Range<usize>) -> Field {
        Field {
            a: self.a[range.clone()].to_vec(),
            b: self.b[range].to_vec(),
        }
    }

    /// Applies a linear map to each of the two parts.
    pub(crate) fn map_parts(&self, f: impl Fn(&[u64]) -> Vec<u64>) -> Field {
        Field {
            a: f(&self.a),
            b: f(&self.b),
        }
    }
}

/// What a party sent and how often it waited for another party.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Rounds between the computing parties. Everything that a party sends without waiting in
    /// between is one round.
    pub rounds: u64,
    /// Bytes this party sent to the other two.
    pub sent_bytes: u64,
    /// Bytes this party received from holders.
    pub input_bytes: u64,
}

/// The messages of one round between a party and its two neighbours. Each step adds its words.
#[derive(Default)]
pub(crate) struct Round {
    pub(crate) to_next: Vec<u64>,
    pub(crate) to_previous: Vec<u64>,
    /// How many words come back.
    pub(crate) from_next: usize,
    pub(crate) from_previous: usize,
}

/// What came back. Each step takes its words in the order in which the steps were added.
pub(crate) struct Heard {
    next: std::vec::IntoIter<u64>,
    previous: std::vec::IntoIter<u64>,
}

impl Heard {
    pub(crate) fn next(&mut self, len: usize) -> Vec<u64> {
        self.next.by_ref().take(len).collect()
    }

    pub(crate) fn previous(&mut self, len: usize) -> Vec<u64> {
        self.previous.by_ref().take(len).collect()
    }
}

/// The part that this party has in each range of a step with roles. Party `o` is the *dealer* of
/// range `o`, party `o + 1` is *first* and party `o + 2` is *second*.
#[derive(Clone)]
pub(crate) struct Roles {
    pub(crate) dealer: Range<usize>,
    pub(crate) first: Range<usize>,
    pub(crate) second: Range<usize>,
}

/// One computing party.
pub struct Party {
    pub(crate) id: usize,
    next: Link,
    previous: Link,
    /// Expands the seed of part `id`, which the previous party also has.
    pub(crate) own: Stream,
    /// Expands the seed of part `id + 1`, which the next party also has.
    pub(crate) after: Stream,
    /// A hash that the next round compares, and what a difference means.
    comparison: Option<([u64; 4], &'static str)>,
    rounds: u64,
    /// Bytes sent before the run.
    greeting: u64,
    pub(crate) input_bytes: u64,
}

/// The rows in which each party plays the part of the one that knows a number.
pub(crate) fn thirds(len: usize) -> [Range<usize>; 3] {
    [0..len / 3, len / 3..2 * len / 3, 2 * len / 3..len]
}

impl Party {
    /// Party `id` of three, linked to party `id + 1` and party `id − 1`. Agrees on the common
    /// seeds and checks that both neighbours run the plan with this digest.
    pub fn connect(
        id: usize,
        mut next: Link,
        mut previous: Link,
        plan_digest: [u64; 4],
    ) -> Result<Party, MpcError> {
        if id > 2 {
            return Err(MpcError::Protocol(
                "a computing party is number 0, 1 or 2".into(),
            ));
        }
        let own = random_seed()?;
        let hello = |seed: [u64; 4]| [&plan_digest[..], &[id as u64], &seed].concat();
        previous.send(hello(own))?;
        next.send(hello([0; 4]))?;
        let from_next = next.receive(9)?;
        let from_previous = previous.receive(9)?;
        let expected =
            |hello: &[u64], id: usize| hello[..4] == plan_digest && hello[4] == id as u64;
        if !expected(&from_next, (id + 1) % 3) || !expected(&from_previous, (id + 2) % 3) {
            return Err(MpcError::Protocol(
                "a neighbour runs another plan or has the wrong number".into(),
            ));
        }
        Ok(Party {
            id,
            greeting: next.sent_bytes() + previous.sent_bytes(),
            next,
            previous,
            own: Stream::new(own, &plan_digest),
            after: Stream::new(from_next[5..].try_into().expect("four words"), &plan_digest),
            comparison: None,
            rounds: 0,
            input_bytes: 0,
        })
    }

    /// What has been sent so far, without the first agreement.
    pub fn traffic(&self) -> Traffic {
        Traffic {
            rounds: self.rounds,
            sent_bytes: self.next.sent_bytes() + self.previous.sent_bytes() - self.greeting,
            input_bytes: self.input_bytes,
        }
    }

    /// Closes the links after everything has been written.
    pub fn finish(self) -> Result<(), MpcError> {
        self.next.finish()?;
        self.previous.finish()
    }

    /// Sends and receives the messages of a round.
    pub(crate) fn exchange(&mut self, mut round: Round) -> Result<Heard, MpcError> {
        let comparison = self.comparison.take();
        if let Some((hash, _)) = comparison {
            round.to_next.splice(0..0, hash);
            round.to_previous.splice(0..0, hash);
            round.from_next += hash.len();
            round.from_previous += hash.len();
        }
        self.rounds += 1;
        for (link, message) in [
            (&mut self.next, round.to_next),
            (&mut self.previous, round.to_previous),
        ] {
            if !message.is_empty() {
                link.send(message)?;
            }
        }
        let hear = |link: &mut Link, len| match len {
            0 => Ok(vec![]),
            _ => link.receive(len),
        };
        let mut heard = Heard {
            next: hear(&mut self.next, round.from_next)?.into_iter(),
            previous: hear(&mut self.previous, round.from_previous)?.into_iter(),
        };
        if let Some((hash, otherwise)) = comparison {
            // Everybody compares with both others, so all three notice any difference.
            if heard.next(hash.len()) != hash || heard.previous(hash.len()) != hash {
                return Err(MpcError::Protocol(otherwise.into()));
            }
        }
        Ok(heard)
    }

    /// Makes the next round fail with `otherwise` at every party unless all three have the same
    /// words here.
    pub(crate) fn compare_next(&mut self, words: &[u64], otherwise: &'static str) {
        let mut hash = Sha512::new();
        words.iter().for_each(|w| hash.update(w.to_le_bytes()));
        self.comparison = Some((super::plan::words(&hash.finalize()), otherwise));
    }

    /// The roles of this party for `len` rows.
    pub(crate) fn roles(&self, len: usize) -> Roles {
        let ranges = thirds(len);
        let [dealer, second, first] = [0, 1, 2].map(|k| ranges[(self.id + k) % 3].clone());
        Roles {
            dealer,
            first,
            second,
        }
    }

    /// Hides summands by numbers that add up to zero over the three parties.
    pub(crate) fn hide(&mut self, summand: &mut [u64]) {
        let own = self.own.field(summand.len());
        let after = self.after.field(summand.len());
        summand
            .par_chunks_mut(CHUNK)
            .zip(own.par_chunks(CHUNK).zip(after.par_chunks(CHUNK)))
            .for_each(|(z, (o, n))| {
                for ((z, &o), &n) in z.iter_mut().zip(o).zip(n) {
                    *z = add(*z, sub(o, n));
                }
            });
    }

    /// Hide XOR summands with fresh masks. Each mask occurs twice in the XOR.
    pub(crate) fn hide_xor(&mut self, summand: &mut [u64], mask: u64) {
        let own = self.own.bits(summand.len());
        let after = self.after.bits(summand.len());
        summand
            .par_iter_mut()
            .with_min_len(CHUNK)
            .zip(own)
            .zip(after)
            .for_each(|((z, o), n)| *z = (*z ^ o ^ n) & mask);
    }

    /// Turns summands into shares of the sums, with [`finish_reshare`].
    pub(crate) fn start_reshare(&mut self, mut summand: Vec<u64>, round: &mut Round) -> Vec<u64> {
        self.hide(&mut summand);
        round.to_previous.extend_from_slice(&summand);
        round.from_next += summand.len();
        summand
    }

    /// Turns summands into shares of the sums, in a round of its own.
    pub(crate) fn reshare(&mut self, summand: Vec<u64>) -> Result<Field, MpcError> {
        let mut round = Round::default();
        let a = self.start_reshare(summand, &mut round);
        Ok(finish_reshare(a, &mut self.exchange(round)?))
    }

    /// Makes the sums public, with [`finish_open`].
    pub(crate) fn start_open(&mut self, mut summand: Vec<u64>, round: &mut Round) -> Vec<u64> {
        self.hide(&mut summand);
        round.to_next.extend_from_slice(&summand);
        round.to_previous.extend_from_slice(&summand);
        round.from_next += summand.len();
        round.from_previous += summand.len();
        summand
    }

    /// The products of the elements of `x` and `y`.
    pub(crate) fn multiply(&mut self, x: &Field, y: &Field) -> Result<Field, MpcError> {
        let products = (0..x.len())
            .into_par_iter()
            .with_min_len(CHUNK)
            .map(|i| cross((x.a[i], x.b[i]), (y.a[i], y.b[i])))
            .collect();
        self.reshare(products)
    }

    /// The product of the fields of each list, by a tree. All lists go in the same rounds. No list
    /// is empty, and the fields of one list have one length.
    pub(crate) fn multiply_all(
        &mut self,
        mut lists: Vec<Vec<Field>>,
    ) -> Result<Vec<Field>, MpcError> {
        while lists.iter().any(|list| list.len() > 1) {
            let (mut left, mut right) = (Field::default(), Field::default());
            let mut lengths = vec![];
            for list in &mut lists {
                let pairs = list.len() / 2;
                lengths.push(vec![list[0].len(); pairs]);
                let mut factors = list.drain(..2 * pairs);
                while let (Some(x), Some(y)) = (factors.next(), factors.next()) {
                    left.append(x);
                    right.append(y);
                }
            }
            let products = self.multiply(&left, &right)?;
            let mut at = 0;
            for (list, lengths) in lists.iter_mut().zip(lengths) {
                for len in lengths {
                    list.push(products.part(at..at + len));
                    at += len;
                }
            }
        }
        Ok(lists.into_iter().flatten().collect())
    }

    /// Reorders shared columns by maps that no single party knows, all in the same three rounds.
    /// Element `j` of the result is element `map[j]` of the column.
    pub(crate) fn reorder(
        &mut self,
        columns: Vec<Field>,
        maps: &[&SplitMap],
    ) -> Result<Vec<Field>, MpcError> {
        let mut columns = columns;
        for (stage, part) in [1, 2, 0].into_iter().enumerate() {
            // Parties `part − 1` and `part` know this stage and hold all three parts.
            let lens: Vec<usize> = maps.iter().map(|m| m.lens[stage]).collect();
            let total: usize = lens.iter().sum();
            let role = (self.id + 4 - part) % 3; // 0: `part − 1`, 1: `part`, 2: the third party.
            self.rounds += 1;
            let mut out = Field::zeros(total);
            if role == 2 {
                out.a = self.own.field(total);
                out.b = self.after.field(total);
            } else {
                // The new parts `part − 1` and `part + 1` come from seeds. The new part `part` is
                // the old sum, reordered, minus these two.
                let mut summand = Vec::with_capacity(total);
                for (column, map) in columns.iter().zip(maps) {
                    let map = map.stages[stage]
                        .as_ref()
                        .expect("this party knows the stage");
                    summand.par_extend(map.par_iter().with_min_len(CHUNK).map(|&from| {
                        let from = from as usize;
                        if role == 0 {
                            add(column.a[from], column.b[from])
                        } else {
                            column.b[from]
                        }
                    }));
                }
                let random = if role == 0 {
                    self.own.field(total)
                } else {
                    self.after.field(total)
                };
                summand
                    .par_iter_mut()
                    .zip(&random)
                    .for_each(|(s, &r)| *s = sub(*s, r));
                let link = if role == 0 {
                    &mut self.next
                } else {
                    &mut self.previous
                };
                link.send(summand.clone())?;
                let theirs = link.receive(total)?;
                summand
                    .par_iter_mut()
                    .zip(&theirs)
                    .for_each(|(s, &t)| *s = add(*s, t));
                (out.a, out.b) = if role == 0 {
                    (random, summand)
                } else {
                    (summand, random)
                };
            }
            let mut at = 0;
            columns = lens
                .into_iter()
                .map(|len| {
                    at += len;
                    out.part(at - len..at)
                })
                .collect();
        }
        Ok(columns)
    }
}

/// The shares, from what [`Party::start_reshare`] returned.
pub(crate) fn finish_reshare(a: Vec<u64>, heard: &mut Heard) -> Field {
    let b = heard.next(a.len());
    Field { a, b }
}

/// The sums, from what [`Party::start_open`] returned.
pub(crate) fn finish_open(summand: Vec<u64>, heard: &mut Heard) -> Vec<u64> {
    let (next, previous) = (heard.next(summand.len()), heard.previous(summand.len()));
    summand
        .iter()
        .zip(next.iter().zip(&previous))
        .map(|(&a, (&b, &c))| add(add(a, b), c))
        .collect()
}

/// A reordering in three stages. Each party knows two of them.
///
/// Element `j` of the result of a stage is element `stage[j]` of its input.
pub(crate) struct SplitMap {
    pub(crate) stages: [Option<Vec<u32>>; 3],
    pub(crate) lens: [usize; 3],
}

/// This party's summand of `x · y`, from its two parts of each.
#[inline(always)]
pub(crate) fn cross(x: (u64, u64), y: (u64, u64)) -> u64 {
    super::math::reduce(u128::from(x.0) * u128::from(y.0 + y.1) + u128::from(x.1) * u128::from(y.0))
}

pub(crate) fn random_seed() -> Result<[u64; 4], MpcError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| MpcError::Protocol(format!("no randomness from the system: {e}")))?;
    Ok(std::array::from_fn(|i| {
        u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().expect("8 bytes"))
    }))
}
