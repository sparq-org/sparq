//! One computing party: its shares, its links to the other two, and the linear steps on shares.
//! The zero tests and comparisons are in [`super::tables`].
//!
//! A value is split into three parts. Party `i` holds parts `i` and `i + 1`, modulo 3, as `a` and
//! `b`. The seed of part `i` is known to the two parties that hold that part.
//!
//! A value may also be a sum of three numbers, one per party.
//! Before resharing or opening, a party adds masks that cancel across
//! parties. One observer is missing the mask shared by its neighbours.
//! The masked summands therefore reveal only the sum at an opening.
//!
//! Roles rotate over thirds or whole fact tables. The one-round reorderings
//! use summands held by a pair of parties. See [`super::reorder`].

use std::ops::Range;

use rayon::prelude::*;
use sha2::{Digest, Sha512};

use super::math::{add, sub, Stream, CHUNK};
use super::net::{at_the_same_time, Link};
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
    pub(super) fn messages(&self) -> (&[u64], &[u64]) {
        (self.next.as_slice(), self.previous.as_slice())
    }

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

/// The most secret seeds that a party needs: one to connect and two for the checks.
pub(super) const SEEDS: usize = 3;

/// Where a party takes its secret seeds from.
pub(super) enum Seeds {
    /// The system, each time one is needed.
    System,
    /// Drawn before. A party that starts again has to use the same ones, see [`super::turns`].
    Drawn(std::array::IntoIter<[u64; 4], SEEDS>),
}

impl Seeds {
    fn next(&mut self) -> Result<[u64; 4], MpcError> {
        match self {
            Seeds::System => random_seed(),
            Seeds::Drawn(seeds) => seeds
                .next()
                .ok_or_else(|| MpcError::Protocol("a party needs more seeds".into())),
        }
    }
}

/// One computing party.
pub struct Party {
    pub(super) parallel_columns: bool,
    pub(crate) id: usize,
    seeds: Seeds,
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
        next: Link,
        previous: Link,
        plan_digest: [u64; 4],
    ) -> Result<Party, MpcError> {
        Party::connect_with(id, next, previous, plan_digest, Seeds::System)
    }

    pub(super) fn connect_with(
        id: usize,
        mut next: Link,
        mut previous: Link,
        plan_digest: [u64; 4],
        mut seeds: Seeds,
    ) -> Result<Party, MpcError> {
        if id > 2 {
            return Err(MpcError::Protocol(
                "a computing party is number 0, 1 or 2".into(),
            ));
        }
        let own = seeds.next()?;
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
            parallel_columns: false,
            id,
            seeds,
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

    /// Opt into scheduling independent checked columns together on Rayon.
    /// This local option is experimental and externally unaudited. It does
    /// not enter the plan or require the other parties to choose it.
    pub fn with_parallel_columns(mut self) -> Self {
        self.parallel_columns = true;
        self
    }

    /// A secret seed that no other party knows.
    pub(super) fn seed(&mut self) -> Result<[u64; 4], MpcError> {
        self.seeds.next()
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
        let (n, p) = (round.from_next, round.from_previous);
        let (next, previous) = if n == 0 || p == 0 {
            (hear(&mut self.next, n)?, hear(&mut self.previous, p)?)
        } else {
            // At the same time: a link that nobody reads stalls once its buffers are full.
            let links = [(&mut self.next, n), (&mut self.previous, p)];
            let mut heard = at_the_same_time(links, |(link, len)| hear(link, len))?.into_iter();
            let mut heard = || heard.next().expect("two links");
            (heard(), heard())
        };
        let mut heard = Heard {
            next: next.into_iter(),
            previous: previous.into_iter(),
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

    pub(super) fn comparison_hash(&self) -> Option<[u64; 4]> {
        self.comparison.map(|(hash, _)| hash)
    }

    pub(crate) fn roles(&self, ranges: [Range<usize>; 3]) -> Roles {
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

    /// Makes the sums public, with [`finish_open`].
    pub(crate) fn start_open(&mut self, mut summand: Vec<u64>, round: &mut Round) -> Vec<u64> {
        self.hide(&mut summand);
        round.to_next.extend_from_slice(&summand);
        round.to_previous.extend_from_slice(&summand);
        round.from_next += summand.len();
        round.from_previous += summand.len();
        summand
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

pub(crate) fn random_seed() -> Result<[u64; 4], MpcError> {
    #[cfg(test)]
    if let Some(seed) = super::tests::fixed_seed() {
        return Ok(seed);
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| MpcError::Protocol(format!("no randomness from the system: {e}")))?;
    Ok(std::array::from_fn(|i| {
        u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().expect("8 bytes"))
    }))
}
