//! One computing party: its shares, its links to the other two, and the steps on shares.
//!
//! A value is split into three parts. Party `i` holds parts `i` and `i + 1`, modulo 3, as `a` and
//! `b`. The seed of part `i` is known to the two parties that hold that part.
//!
//! Some steps start from numbers that one party knows. The rows are then cut in three ranges, and
//! party `o` plays that role in range `o`, so all three send equally much.

use std::ops::Range;

use rayon::prelude::*;
use sha2::{Digest, Sha512};

use super::math::{add, sub, transpose, Stream, CHUNK, P};
use super::net::Link;
use crate::partial::MpcError;

/// Shares of field elements, as one party holds them.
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

/// Shares of bits. A plane has one bit for each row, 64 to a word, and planes follow each other.
#[derive(Clone)]
pub(crate) struct Bits {
    a: Vec<u64>,
    b: Vec<u64>,
}

/// What a party sent and how often it waited for another party.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Rounds between the computing parties.
    pub rounds: u64,
    /// Bytes this party sent to the other two.
    pub sent_bytes: u64,
    /// Bytes this party received from holders.
    pub input_bytes: u64,
}

/// One computing party.
pub struct Party {
    pub(crate) id: usize,
    next: Link,
    previous: Link,
    /// Expands the seed of part `id`, which the previous party also has.
    own: Stream,
    /// Expands the seed of part `id + 1`, which the next party also has.
    after: Stream,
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

    /// Sends to the previous party and receives as much from the next one.
    fn pass_back(&mut self, message: Vec<u64>) -> Result<Vec<u64>, MpcError> {
        let len = message.len();
        self.rounds += 1;
        self.previous.send(message)?;
        self.next.receive(len)
    }

    /// Sends to the next party and receives `len` words from the previous one.
    fn pass_on(&mut self, message: Vec<u64>, len: usize) -> Result<Vec<u64>, MpcError> {
        self.rounds += 1;
        self.next.send(message)?;
        self.previous.receive(len)
    }

    /// Turns one summand per party into shares of the sum. Each party sends its summand, hidden
    /// by numbers that add up to zero over the three.
    pub(crate) fn reshare(&mut self, mut summand: Vec<u64>) -> Result<Field, MpcError> {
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
        let b = self.pass_back(summand.clone())?;
        Ok(Field { a: summand, b })
    }

    /// The products of the elements of `x` and `y`.
    pub(crate) fn multiply(&mut self, x: &Field, y: &Field) -> Result<Field, MpcError> {
        let products = (0..x.len())
            .into_par_iter()
            .with_min_len(CHUNK)
            .map(|i| cross(x, y, i))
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

    /// For each row, whether the shared value is zero, as a shared bit. Bits after the last row
    /// are not defined.
    pub(crate) fn is_zero(&mut self, x: &Field) -> Result<Bits, MpcError> {
        // The value is zero exactly when the sum of two parts is minus the third part.
        let two_parts = self.bits_of_two_parts(x, 61, |sum| sum)?;
        let minus_third = self.bits_of_third_part(x, 61, |part| sub(0, part));
        let mut same = xor(&two_parts, &minus_third);
        self.flip(&mut same);
        let words = x.len().div_ceil(64);
        let mut planes = 61;
        while planes > 1 {
            let half = planes / 2;
            let both = self.and(
                (&same.a[..half * words], &same.b[..half * words]),
                (
                    &same.a[half * words..2 * half * words],
                    &same.b[half * words..2 * half * words],
                ),
            )?;
            let mut rest = Bits {
                a: same.a.split_off(2 * half * words),
                b: same.b.split_off(2 * half * words),
            };
            rest.a.extend(both.a);
            rest.b.extend(both.b);
            same = rest;
            planes -= half;
        }
        Ok(same)
    }

    /// For each row, whether the shared value is above the public `limit`, as a shared bit. Bits
    /// after the last row are not defined.
    pub(crate) fn is_above(&mut self, x: &Field, limit: u64) -> Result<Bits, MpcError> {
        // As an integer below 2p, let `s` be the sum of two parts plus the third. Then the value is
        // `s` or `s − p`, and it is above the limit exactly when an odd number of these hold:
        // s > limit, s > p − 1, s > p + limit.
        // The three need the same `s`, so they have to start from the same two parts. In each plane,
        // the words of the three comparisons follow each other.
        // Both sides get `p` added, so that neither is negative. They stay below 2^63.
        let row_words = x.len().div_ceil(64);
        let words = 3 * row_words;
        let sum = self.bits_of_two_parts(x, 63, |sum| sum + P)?;
        let sum = side_by_side([&sum, &sum, &sum], row_words);
        let rest = [limit, P - 1, P + limit]
            .map(|bar| self.bits_of_third_part(x, 63, |part| bar + P - part));
        let rest = side_by_side([&rest[0], &rest[1], &rest[2]], row_words);
        let mut unequal = xor(&sum, &rest);
        self.flip(&mut unequal);
        let mut equal = unequal;
        let mut not_rest = rest;
        self.flip(&mut not_rest);
        let mut above = self.and((&sum.a, &sum.b), (&not_rest.a, &not_rest.b))?;
        let mut planes = 63;
        while planes > 1 {
            // Two neighbouring places: above in the high one, or equal there and above in the low
            // one.
            let pairs = planes / 2;
            let pick = |bits: &Bits, offset: usize| Bits {
                a: every_other(&bits.a, words, pairs, offset),
                b: every_other(&bits.b, words, pairs, offset),
            };
            let (above_low, above_high) = (pick(&above, 0), pick(&above, 1));
            let (equal_low, equal_high) = (pick(&equal, 0), pick(&equal, 1));
            let left = joined(&equal_high, &equal_high);
            let right = joined(&above_low, &equal_low);
            let both = self.and((&left.a, &left.b), (&right.a, &right.b))?;
            let merge = |old: &Bits, new_above: bool| {
                let part = |both: &[u64], high: &[u64], old: &[u64]| {
                    let mut out: Vec<u64> = if new_above {
                        both[..pairs * words]
                            .iter()
                            .zip(high)
                            .map(|(l, h)| l ^ h)
                            .collect()
                    } else {
                        both[pairs * words..].to_vec()
                    };
                    out.extend(&old[2 * pairs * words..]);
                    out
                };
                Bits {
                    a: part(&both.a, &above_high.a, &old.a),
                    b: part(&both.b, &above_high.b, &old.b),
                }
            };
            (above, equal) = (merge(&above, true), merge(&equal, false));
            planes -= pairs;
        }
        let odd = |part: &[u64]| -> Vec<u64> {
            (0..row_words)
                .map(|w| part[w] ^ part[row_words + w] ^ part[2 * row_words + w])
                .collect()
        };
        Ok(Bits {
            a: odd(&above.a),
            b: odd(&above.b),
        })
    }

    /// Shared bits as shared numbers 0 and 1.
    pub(crate) fn bits_as_numbers(&mut self, bits: &Bits, rows: usize) -> Result<Field, MpcError> {
        // Party `o` knows `c`, the XOR of two parts of the bit. The bit is c + d − 2cd, where `d`
        // is the third part, which the other two parties know.
        let bit = |part: &[u64], row: usize| part[row / 64] >> (row % 64) & 1;
        let ranges = thirds(rows);
        let mine = ranges[self.id].clone();
        let known: Vec<u64> = mine
            .map(|row| bit(&bits.a, row) ^ bit(&bits.b, row))
            .collect();
        let c = self.input(rows, known)?;
        let mut d = Field::zeros(rows);
        for row in ranges[(self.id + 2) % 3].clone() {
            d.b[row] = bit(&bits.b, row);
        }
        for row in ranges[(self.id + 1) % 3].clone() {
            d.a[row] = bit(&bits.a, row);
        }
        let cd = self.multiply(&c, &d)?;
        let combine = |c: &[u64], d: &[u64], cd: &[u64]| {
            c.iter()
                .zip(d)
                .zip(cd)
                .map(|((&c, &d), &cd)| sub(add(c, d), add(cd, cd)))
                .collect()
        };
        Ok(Field {
            a: combine(&c.a, &d.a, &cd.a),
            b: combine(&c.b, &d.b, &cd.b),
        })
    }

    /// Shares of `len` numbers. Party `o` knows those in range `o` of [`thirds`], and passes
    /// them in `known`.
    fn input(&mut self, len: usize, known: Vec<u64>) -> Result<Field, MpcError> {
        let ranges = thirds(len);
        let [mine, next, previous] = [0, 1, 2].map(|k| ranges[(self.id + k) % 3].clone());
        let mut out = Field::zeros(len);
        let random = self.own.field(mine.len());
        let hidden: Vec<u64> = known
            .iter()
            .zip(&random)
            .map(|(&v, &r)| sub(v, r))
            .collect();
        out.a[mine.clone()].copy_from_slice(&random);
        out.b[mine].copy_from_slice(&hidden);
        out.b[next.clone()].copy_from_slice(&self.after.field(next.len()));
        let received = self.pass_on(hidden, previous.len())?;
        out.a[previous].copy_from_slice(&received);
        Ok(out)
    }

    /// Shares `f` of the sum of two parts of `x`, as `planes` planes of bits with the lowest first.
    /// Party `o` knows these two parts in its range of the words.
    fn bits_of_two_parts(
        &mut self,
        x: &Field,
        planes: usize,
        f: impl Fn(u64) -> u64 + Sync,
    ) -> Result<Bits, MpcError> {
        let words = x.len().div_ceil(64);
        let ranges = thirds(words);
        let [mine, next, previous] = [0, 1, 2].map(|k| ranges[(self.id + k) % 3].clone());
        let known = to_planes(x.len(), mine.clone(), planes, |row| {
            f(add(x.a[row], x.b[row]))
        });
        let random = self.own.bits(known.len());
        let hidden: Vec<u64> = known.iter().zip(&random).map(|(v, r)| v ^ r).collect();
        let mut out = Bits::zeros(planes * words);
        place(&mut out.a, words, mine.clone(), &random);
        place(&mut out.b, words, mine, &hidden);
        let random = self.after.bits(planes * next.len());
        place(&mut out.b, words, next, &random);
        let received = self.pass_on(hidden, planes * previous.len())?;
        place(&mut out.a, words, previous, &received);
        Ok(out)
    }

    /// The same for the part that [`Party::bits_of_two_parts`] leaves out. The other two parties know
    /// it, so nothing is sent.
    fn bits_of_third_part(&self, x: &Field, planes: usize, f: impl Fn(u64) -> u64 + Sync) -> Bits {
        let words = x.len().div_ceil(64);
        let ranges = thirds(words);
        let [next, previous] = [1, 2].map(|k| ranges[(self.id + k) % 3].clone());
        let mut out = Bits::zeros(planes * words);
        let known = to_planes(x.len(), previous.clone(), planes, |row| f(x.b[row]));
        place(&mut out.b, words, previous, &known);
        let known = to_planes(x.len(), next.clone(), planes, |row| f(x.a[row]));
        place(&mut out.a, words, next, &known);
        out
    }

    fn and(&mut self, x: (&[u64], &[u64]), y: (&[u64], &[u64])) -> Result<Bits, MpcError> {
        let len = x.0.len();
        let own = self.own.bits(len);
        let after = self.after.bits(len);
        let mut a = vec![0; len];
        a.par_chunks_mut(CHUNK).enumerate().for_each(|(i, chunk)| {
            let r = i * CHUNK..i * CHUNK + chunk.len();
            let (xa, xb) = (&x.0[r.clone()], &x.1[r.clone()]);
            let (ya, yb) = (&y.0[r.clone()], &y.1[r.clone()]);
            let (own, after) = (&own[r.clone()], &after[r]);
            for (k, z) in chunk.iter_mut().enumerate() {
                *z = xa[k] & (ya[k] ^ yb[k]) ^ xb[k] & ya[k] ^ own[k] ^ after[k];
            }
        });
        let b = self.pass_back(a.clone())?;
        Ok(Bits { a, b })
    }

    /// Adds a public 1 to every bit.
    fn flip(&self, bits: &mut Bits) {
        let part = match self.id {
            0 => &mut bits.a,
            2 => &mut bits.b,
            _ => return,
        };
        part.iter_mut().for_each(|w| *w = !*w);
    }

    /// Fails with `otherwise` at every party unless all three have the same words.
    pub(crate) fn agree(&mut self, words: &[u64], otherwise: &str) -> Result<(), MpcError> {
        let mut hash = Sha512::new();
        words.iter().for_each(|w| hash.update(w.to_le_bytes()));
        let mine = super::plan::words(&hash.finalize());
        self.previous.send(mine.to_vec())?;
        let from_previous = self.pass_on(mine.to_vec(), 4)?;
        if from_previous == mine && self.next.receive(4)? == mine {
            Ok(())
        } else {
            Err(MpcError::Protocol(otherwise.into()))
        }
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

    /// Makes shared numbers public.
    pub(crate) fn open(&mut self, x: &Field) -> Result<Vec<u64>, MpcError> {
        let missing = self.pass_on(x.a.clone(), x.len())?;
        Ok((0..x.len())
            .map(|i| add(add(x.a[i], x.b[i]), missing[i]))
            .collect())
    }

    /// Makes the bits of the first `rows` rows public.
    pub(crate) fn open_bits(&mut self, x: &Bits, rows: usize) -> Result<Vec<bool>, MpcError> {
        let words = rows.div_ceil(64);
        // The places after the last row are not part of the answer.
        let mask = |word: usize| {
            let used = rows - 64 * word;
            if used >= 64 {
                u64::MAX
            } else {
                (1 << used) - 1
            }
        };
        let mine = (0..words).map(|w| x.a[w] & mask(w)).collect();
        let missing = self.pass_on(mine, words)?;
        Ok((0..rows)
            .map(|row| {
                let w = row / 64;
                (x.a[w] ^ x.b[w] ^ missing[w]) >> (row % 64) & 1 == 1
            })
            .collect())
    }
}

/// A reordering in three stages. Each party knows two of them.
///
/// Element `j` of the result of a stage is element `stage[j]` of its input.
pub(crate) struct SplitMap {
    pub(crate) stages: [Option<Vec<u32>>; 3],
    pub(crate) lens: [usize; 3],
}

impl Bits {
    fn zeros(words: usize) -> Bits {
        Bits {
            a: vec![0; words],
            b: vec![0; words],
        }
    }
}

fn xor(x: &Bits, y: &Bits) -> Bits {
    let part = |x: &[u64], y: &[u64]| x.iter().zip(y).map(|(x, y)| x ^ y).collect();
    Bits {
        a: part(&x.a, &y.a),
        b: part(&x.b, &y.b),
    }
}

/// Puts the words of the same plane of three lists next to each other.
fn side_by_side(lists: [&Bits; 3], words: usize) -> Bits {
    let join = |part: fn(&Bits) -> &Vec<u64>| {
        let planes = part(lists[0]).len() / words.max(1);
        let words_of = |plane: usize| lists.map(|l| &part(l)[plane * words..(plane + 1) * words]);
        (0..planes).flat_map(|p| words_of(p).concat()).collect()
    };
    Bits {
        a: join(|l| &l.a),
        b: join(|l| &l.b),
    }
}

fn joined(x: &Bits, y: &Bits) -> Bits {
    Bits {
        a: [&x.a[..], &y.a].concat(),
        b: [&x.b[..], &y.b].concat(),
    }
}

/// Planes `offset`, `offset + 2`, … as `count` planes.
fn every_other(part: &[u64], words: usize, count: usize, offset: usize) -> Vec<u64> {
    (0..count)
        .flat_map(|k| {
            let plane = 2 * k + offset;
            part[plane * words..(plane + 1) * words].iter().copied()
        })
        .collect()
}

/// The low `planes` bits of `value(row)` for the rows of some words, plane after plane. Rows from
/// `rows` on count as 0.
fn to_planes(
    rows: usize,
    words: Range<usize>,
    planes: usize,
    value: impl Fn(usize) -> u64 + Sync,
) -> Vec<u64> {
    let blocks: Vec<[u64; 64]> = words
        .clone()
        .into_par_iter()
        .with_min_len(CHUNK / 64)
        .map(|word| {
            let mut block = std::array::from_fn(|k| {
                let row = 64 * word + k;
                if row < rows {
                    value(row)
                } else {
                    0
                }
            });
            transpose(&mut block);
            block
        })
        .collect();
    (0..planes)
        .flat_map(|p| blocks.iter().map(move |b| b[p]))
        .collect()
}

/// Writes planes of the words `range` into planes of `words` words.
fn place(out: &mut [u64], words: usize, range: Range<usize>, planes: &[u64]) {
    if range.is_empty() {
        return;
    }
    for (plane, part) in planes.chunks_exact(range.len()).enumerate() {
        out[plane * words..][range.clone()].copy_from_slice(part);
    }
}

#[inline(always)]
fn cross(x: &Field, y: &Field, i: usize) -> u64 {
    super::math::reduce(
        u128::from(x.a[i]) * u128::from(y.a[i] + y.b[i]) + u128::from(x.b[i]) * u128::from(y.a[i]),
    )
}

pub(crate) fn random_seed() -> Result<[u64; 4], MpcError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| MpcError::Protocol(format!("no randomness from the system: {e}")))?;
    Ok(std::array::from_fn(|i| {
        u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().expect("8 bytes"))
    }))
}
