//! Each column is shared by exactly the two endpoints of one link.
//! A round batches columns in public schedule order. Their sizes and
//! codecs never come from a message. Witness-only columns are packed
//! separately for the first proof message.

use rayon::prelude::*;

use super::super::math::{Stream, CHUNK, P};
use super::super::party::{Heard, Party, Round};
use super::super::proof::Hashing;
use crate::partial::MpcError;

#[inline]
pub(super) fn next(i: usize) -> usize {
    (i + 1) % 3
}

#[inline]
pub(super) fn prev(i: usize) -> usize {
    (i + 2) % 3
}

/// Part j is shared by j and j-1.
pub(super) fn edge(a: usize, b: usize) -> usize {
    debug_assert_ne!(a, b);
    if b == next(a) {
        b
    } else {
        a
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Col(usize);

#[derive(Default)]
pub(super) struct Tape {
    data: Vec<Vec<u64>>,
}

impl Tape {
    fn push(&mut self, data: Vec<u64>) -> Col {
        let col = Col(self.data.len());
        self.data.push(data);
        col
    }

    #[inline]
    pub(super) fn read(&self, c: Col) -> &[u64] {
        &self.data[c.0]
    }

    /// In a verifier's view the missing side is zero. It must never
    /// contribute to the other side's vector or claim.
    #[inline]
    pub(super) fn at(&self, c: Col, i: usize) -> u64 {
        let x = self.read(c);
        if x.is_empty() {
            0
        } else {
            x[i]
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::three_party) enum Codec {
    Field,
    Bits(usize),
}

impl Codec {
    pub(super) fn words(self, n: usize) -> usize {
        match self {
            Self::Field => n,
            Self::Bits(bits) => (n * bits).div_ceil(64),
        }
    }

    pub(super) fn write(self, values: &[u64], out: &mut Vec<u64>) {
        match self {
            Self::Field | Self::Bits(64) => out.extend_from_slice(values),
            Self::Bits(bits) => {
                let mask = (1u64 << bits) - 1;
                let mut buffer = 0u128;
                let mut used = 0;
                out.reserve(self.words(values.len()));
                for &v in values {
                    buffer |= u128::from(v & mask) << used;
                    used += bits;
                    if used >= 64 {
                        out.push(buffer as u64);
                        buffer >>= 64;
                        used -= 64;
                    }
                }
                if used > 0 {
                    out.push(buffer as u64);
                }
            }
        }
    }

    pub(super) fn read(self, n: usize, mut wire: Vec<u64>) -> Result<Vec<u64>, MpcError> {
        if wire.len() != self.words(n) {
            return Err(malformed());
        }
        match self {
            Self::Field => {
                if wire.iter().any(|&x| x >= P) {
                    return Err(malformed());
                }
                Ok(wire)
            }
            Self::Bits(64) => Ok(wire),
            Self::Bits(bits) => {
                let used = n * bits % 64;
                if used != 0 && wire.last().is_some_and(|w| w >> used != 0) {
                    return Err(malformed());
                }
                let mask = (1u64 << bits) - 1;
                let mut buffer = 0u128;
                let mut used = 0;
                let mut out = Vec::with_capacity(n);
                for word in wire.drain(..) {
                    buffer |= u128::from(word) << used;
                    used += 64;
                    while used >= bits && out.len() < n {
                        out.push(buffer as u64 & mask);
                        buffer >>= bits;
                        used -= bits;
                    }
                }
                Ok(out)
            }
        }
    }
}

pub(super) fn malformed() -> MpcError {
    MpcError::Protocol("invalid checked message".into())
}

struct Transfer {
    from: usize,
    to: usize,
    n: usize,
    codec: Codec,
    col: Col,
}

#[derive(Default)]
pub(super) struct Batch(Vec<Transfer>);

impl Batch {
    /// Slots for the messages of the two other parties. In particular
    /// no advertised length is used to allocate the proof extras.
    fn round(&self, id: usize, tape: &Tape) -> Round {
        let mut round = Round::default();
        for m in &self.0 {
            let n = m.codec.words(m.n);
            if m.from == id {
                let data = tape.read(m.col);
                debug_assert_eq!(m.n, data.len());
                m.codec.write(
                    data,
                    if m.to == next(id) {
                        &mut round.to_next
                    } else {
                        &mut round.to_previous
                    },
                );
            } else if m.to == id {
                if m.from == next(id) {
                    round.from_next += n;
                } else {
                    round.from_previous += n;
                }
            }
        }
        round
    }

    pub(super) fn receive(
        &self,
        id: usize,
        heard: &mut Heard,
        tape: &mut Tape,
    ) -> Result<(), MpcError> {
        for m in self.0.iter().filter(|m| m.to == id) {
            let len = m.codec.words(m.n);
            let words = if m.from == next(id) {
                heard.next(len)
            } else {
                heard.previous(len)
            };
            tape.data[m.col.0] = m.codec.read(m.n, words)?;
        }
        Ok(())
    }
}

pub(super) struct Board {
    pub(super) id: usize,
    pub(super) tape: Tape,
    streams: [Stream; 3],
    pub(super) links: [Hashing; 2],
    round: Batch,
    pub(super) extras: Batch,
}

impl Board {
    pub(super) fn new(id: usize, streams: [Stream; 3], links: [Hashing; 2]) -> Self {
        Self {
            id,
            tape: Tape::default(),
            streams,
            links,
            round: Batch::default(),
            extras: Batch::default(),
        }
    }

    /// Exactly the endpoints consume a draw, also for an empty range.
    pub(super) fn draw(&mut self, a: usize, b: usize, n: usize, codec: Codec) -> Col {
        let data = if self.id == a || self.id == b {
            let rng = &mut self.streams[edge(a, b)];
            match codec {
                Codec::Field => rng.field(n),
                Codec::Bits(width) => {
                    let mut bits = rng.bits(n);
                    if width < 64 {
                        let mask = (1u64 << width) - 1;
                        bits.par_iter_mut()
                            .with_min_len(CHUNK)
                            .for_each(|x| *x &= mask);
                    }
                    bits
                }
            }
        } else {
            vec![]
        };
        self.tape.push(data)
    }

    pub(super) fn send(
        &mut self,
        name: &'static str,
        link: [usize; 2],
        n: usize,
        codec: Codec,
        make: impl FnOnce(&Tape) -> Vec<u64>,
    ) -> Col {
        self.schedule(name, link, n, codec, false, make)
    }

    pub(super) fn extra(
        &mut self,
        name: &'static str,
        link: [usize; 2],
        n: usize,
        codec: Codec,
        make: impl FnOnce(&Tape) -> Vec<u64>,
    ) -> Col {
        self.schedule(name, link, n, codec, true, make)
    }

    fn schedule(
        &mut self,
        _name: &'static str,
        [from, to]: [usize; 2],
        n: usize,
        codec: Codec,
        extra: bool,
        make: impl FnOnce(&Tape) -> Vec<u64>,
    ) -> Col {
        let data = if self.id == from {
            make(&self.tape)
        } else {
            vec![]
        };
        let col = self.tape.push(data);
        #[cfg(test)]
        if self.id == from {
            super::super::tests::checked::outgoing(
                _name,
                from,
                to,
                codec,
                &mut self.tape.data[col.0],
            );
        }
        let batch = if extra {
            &mut self.extras
        } else {
            &mut self.round
        };
        if self.id == from || self.id == to {
            batch.0.push(Transfer {
                from,
                to,
                n,
                codec,
                col,
            });
        }
        col
    }

    pub(super) fn exchange(&mut self, party: &mut Party) -> Result<(), MpcError> {
        let batch = std::mem::take(&mut self.round);
        let round = batch.round(self.id, &self.tape);
        let mut heard = exchange(party, &mut self.links, round)?;
        batch.receive(self.id, &mut heard, &mut self.tape)
    }

    pub(super) fn witnesses(&mut self) -> Round {
        self.extras.round(self.id, &self.tape)
    }

    /// Outgoing extras (wB, s, carry and yq) belong only to our own
    /// proof. Its transcript and the packed frame now own everything
    /// we send. Incoming extras instead feed the two verifications.
    pub(super) fn release_witnesses(&mut self) {
        for m in &self.extras.0 {
            if m.from == self.id {
                self.tape.data[m.col.0] = Vec::new();
            }
        }
    }
}

/// Both endpoints hash in the same order, starting with the message
/// in the direction i -> i+1. Empty messages delimit rounds too.
pub(super) fn exchange(
    party: &mut Party,
    links: &mut [Hashing; 2],
    round: Round,
) -> Result<Heard, MpcError> {
    links[0].append(&round.to_next);
    let previous = round.to_previous.clone();
    let heard = party.exchange(round)?;
    let (n, p) = heard.messages();
    links[0].append(n);
    links[1].append(p);
    links[1].append(&previous);
    Ok(heard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_columns_round_trip_and_reject_unused_bits() {
        let mut rng = Stream::for_test(39);
        for bits in 1..=64 {
            let codec = Codec::Bits(bits);
            for n in [0, 1, 63, 64, 65, 233] {
                let mask = u64::MAX >> (64 - bits);
                let v = rng
                    .bits(n)
                    .into_iter()
                    .map(|x| x & mask)
                    .collect::<Vec<_>>();
                let mut wire = vec![];
                codec.write(&v, &mut wire);
                assert_eq!(wire.len(), (bits * n).div_ceil(64));
                for i in 0..n * bits {
                    assert_eq!(
                        (wire[i / 64] >> (i % 64)) & 1,
                        (v[i / bits] >> (i % bits)) & 1
                    );
                }
                assert_eq!(codec.read(n, wire.clone()).unwrap(), v);
                if n * bits % 64 != 0 {
                    *wire.last_mut().unwrap() ^= 1 << 63;
                    assert!(codec.read(n, wire).is_err());
                }
            }
        }
        assert!(Codec::Field.read(1, vec![P]).is_err());
        assert!(Codec::Field.read(1, vec![u64::MAX]).is_err());
        assert!(Codec::Field.read(2, vec![0]).is_err());
    }
}

/// Dealer, first, second. Each side holds one of a pair of shares.
/// First gets a message, second a draw.
#[derive(Clone, Copy)]
pub(super) struct Range {
    pub(super) dealer: usize,
    pub(super) start: usize,
    pub(super) n: usize,
}

impl Range {
    pub(super) fn sides(self) -> [usize; 2] {
        [next(self.dealer), prev(self.dealer)]
    }

    pub(super) fn index(self, id: usize) -> usize {
        debug_assert_ne!(id, self.dealer);
        usize::from(id == prev(self.dealer))
    }

    pub(super) fn split(
        self,
        board: &mut Board,
        name: &'static str,
        codec: Codec,
        extra: bool,
        value: impl Fn(&Tape, usize) -> u64 + Sync,
    ) -> [Col; 2] {
        let [f, s] = self.sides();
        let second = board.draw(self.dealer, s, self.n, codec);
        let first = board.schedule(name, [self.dealer, f], self.n, codec, extra, |t| {
            rows(self.n, |i| {
                let v = value(t, i);
                let pad = t.read(second)[i];
                match codec {
                    Codec::Bits(_) => v ^ pad,
                    Codec::Field => super::super::math::sub(v, pad),
                }
            })
        });
        [first, second]
    }
}

pub(super) fn rows(n: usize, f: impl Fn(usize) -> u64 + Sync) -> Vec<u64> {
    if n < CHUNK {
        (0..n).map(f).collect()
    } else {
        (0..n)
            .into_par_iter()
            .with_min_len(CHUNK / 4)
            .map(&f)
            .collect()
    }
}

pub(super) fn ranges(n: usize, at: usize, ranges: [std::ops::Range<usize>; 3]) -> Vec<Range> {
    ranges
        .into_iter()
        .enumerate()
        .filter_map(|(dealer, range)| {
            let start = range.start.clamp(at, at + n);
            let end = range.end.clamp(at, at + n);
            (end > start).then(|| Range {
                dealer,
                start: start - at,
                n: end - start,
            })
        })
        .collect()
}

/// Mask i is drawn by i and i-1. The signed masks of party i are
/// +mask[i] and -mask[i+1]. They cancel in the three-party sum.
#[derive(Clone, Copy)]
pub(super) struct Hidden {
    pub(super) masks: [Col; 3],
    pub(super) sent: [Col; 2],
}

impl Hidden {
    pub(super) fn start(
        board: &mut Board,
        r: Range,
        name: &'static str,
        codec: Codec,
        mine: &[u64],
    ) -> (Self, Vec<u64>) {
        let masks = std::array::from_fn(|i| board.draw(i, prev(i), r.n, codec));
        let id = board.id;
        let t = &board.tape;
        let mut masked = rows(r.n, |i| {
            let (x, a, b) = (
                mine[r.start + i],
                t.read(masks[id])[i],
                t.read(masks[next(id)])[i],
            );
            match codec {
                Codec::Bits(_) => x ^ a ^ b,
                Codec::Field => super::super::math::add(x, super::super::math::sub(a, b)),
            }
        });
        let sides = r.sides();
        let sent = [0, 1].map(|j| {
            board.send(name, [sides[j], sides[1 - j]], r.n, codec, |_| {
                std::mem::take(&mut masked)
            })
        });
        (Self { masks, sent }, masked)
    }

    #[inline]
    pub(super) fn xor(self, t: &Tape, i: usize) -> u64 {
        t.at(self.sent[0], i) ^ t.at(self.sent[1], i)
    }

    #[inline]
    pub(super) fn sum(self, t: &Tape, i: usize) -> u64 {
        super::super::math::add(t.at(self.sent[0], i), t.at(self.sent[1], i))
    }
}
