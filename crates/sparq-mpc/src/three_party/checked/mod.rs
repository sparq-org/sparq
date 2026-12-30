//! Checked execution over the same holder inputs. Each party builds
//! its own proof and the halves of its neighbours' proofs that it can
//! verify. The only reconstruction is after both fields have passed.

mod amount;
mod binary;
mod columns;
mod digits;
mod end;
mod lookup;
mod map;
mod packed;
mod product;
mod relation;
mod rows;
mod scores;
mod session;
mod wire;

use super::holder::TableCommitment;
use super::party::{Party, Round};
use super::plan::Plan;
use super::proof::{self, Batches, Binary, Check, Element, Hash, Hashing, Prime, Schedule, View};
use super::query::{Answer, Fact, Register};
use crate::partial::MpcError;
use columns::Columns;
use digits::Digits;
use end::End;
use packed::Packed;
use relation::Build;
use rows::Rows;
use scores::Scores;
use session::Session;
#[cfg(test)]
pub(super) use wire::Codec;
use wire::{malformed, next, prev, Board, Tape};

enum Sums<'a> {
    Columns(Columns),
    Rows(Rows<'a>),
}

struct Run<'a> {
    session: Session,
    plan: &'a Plan,
    facts: &'a [Fact],
    scores: Scores<'a>,
    sums: Sums<'a>,
    end: End,
}

pub(super) fn compute(
    party: &mut Party,
    plan: &Plan,
    registers: &[Vec<Register>],
    facts: &[Fact],
    commitments: &[Vec<TableCommitment>],
    mut done: impl FnMut(&'static str, &Party),
) -> Result<Answer, MpcError> {
    let words = commitments
        .iter()
        .flat_map(|c| c.as_flattened().as_flattened())
        .copied()
        .collect();
    let (session, mut board) = Session::start(party, plan.digest(), words)?;
    done("setup", party);
    let scores = Scores::compute(&mut board, party, plan, facts, registers)?;
    done("match", party);
    let (sums, totals) = if plan.needs_rows() {
        let (s, v) = Rows::sum(&mut board, party, plan, facts, &scores)?;
        (Sums::Rows(s), v)
    } else {
        let (s, v) = Columns::sum(&mut board, party, plan, facts, &scores)?;
        (Sums::Columns(s), v)
    };
    #[cfg(test)]
    super::tests::checked::observe_totals(&totals);
    done("sum", party);
    let end = End::prepare(&mut board, party, plan, &totals)?;
    done("prepare", party);
    let run = Run {
        session,
        plan,
        facts,
        scores,
        sums,
        end,
    };
    run.check(party, &mut board)?;
    done("proof", party);
    let answer = run.end.open(party, &board.tape)?;
    done("open", party);
    Ok(answer)
}

/// The two salted link hashes and only this link's salt.
const HEADER: usize = 12;

struct Header {
    links: [Hash; 2],
    salt: Hash,
}

fn bind(link: &Hashing, witness: &[u64], salt: Hash) -> Hash {
    let mut h = link.clone();
    h.append(witness);
    h.append(&salt);
    h.finish()
}

impl Header {
    fn write(&self, message: &mut Vec<u64>) {
        message.extend(self.links[0]);
        message.extend(self.links[1]);
        message.extend(self.salt);
    }

    fn read(link: &Hashing, side: usize, wire: &[u64], n: usize) -> Result<Self, MpcError> {
        let (witness, rest) = wire.split_at_checked(n).ok_or_else(malformed)?;
        let Some(header) = rest.get(..HEADER) else {
            return Err(malformed());
        };
        let word = |i| <[u64; 4]>::try_from(&header[i..i + 4]).unwrap();
        let h = Self {
            links: [word(0), word(4)],
            salt: word(8),
        };
        if h.links[side] != bind(link, witness, h.salt) {
            return Err(MpcError::Protocol("checked transcript mismatch".into()));
        }
        Ok(h)
    }
}

struct Checks {
    binary: Check<Binary>,
    prime: Check<Prime>,
}

impl Checks {
    fn message(&self) -> Vec<u64> {
        let mut v = Vec::with_capacity(16);
        self.binary.write(&mut v);
        self.prime.write(&mut v);
        v
    }
    fn accepts(&self, words: &[u64]) -> bool {
        words.len() == 16 && self.binary.accepts(&words[..8]) && self.prime.accepts(&words[8..])
    }
}

impl Run<'_> {
    fn binary<'a>(
        &'a self,
        t: &'a Tape,
        c: usize,
        key: Option<(Hash, Batches<Binary>)>,
    ) -> (Build<'a, Binary>, Packed<'a>) {
        let mut ctx = Build::new(self.session.id, c, t, key);
        let mut packed = Packed::default();
        self.scores.binary(&mut ctx, &mut packed);
        self.end.binary(&mut ctx, &mut packed);
        (ctx, packed)
    }

    fn prime<'a>(
        &'a self,
        t: &'a Tape,
        c: usize,
        key: Option<(Hash, Batches<Prime>)>,
    ) -> (Build<'a, Prime>, Digits<'a>) {
        let mut ctx = Build::new(self.session.id, c, t, key);
        let mut panels = Digits::default();
        self.scores.prime(&mut ctx, &mut panels);
        let alpha = self.end.prime(&mut ctx);
        match &self.sums {
            Sums::Columns(s) => s.relations(
                &mut ctx,
                self.plan,
                self.facts,
                &self.scores,
                &alpha,
                &mut panels,
            ),
            Sums::Rows(s) => s.relations(&mut ctx, self.plan, self.facts, &self.scores, &alpha),
        }
        (ctx, panels)
    }

    fn key<F: Element>(&self, c: usize, links: &[Hash; 2]) -> Hash {
        proof::binding::<F>(&self.session.digest, &self.session.commitments, c, links)
    }

    /// The proof lengths follow from the same public schedule, even
    /// before receiving any witness-only words from the prover.
    fn schedules(&self, t: &Tape, c: usize) -> [Schedule; 2] {
        let (b, _) = self.binary(t, c, None);
        let (p, _) = self.prime(t, c, None);
        let width = if b.wide == 0 { 1 } else { packed::WIDTH };
        [
            Schedule::new(b.dense, width, b.wide),
            Schedule::new(p.dense, if p.wide == 0 { 1 } else { digits::K }, p.wide),
        ]
    }

    fn prove(&self, t: &Tape, links: &[Hash; 2], salt: Hash) -> [proof::Proof; 2] {
        let c = self.session.id;
        let [bs, ps] = self.schedules(t, c);
        let key = self.key::<Binary>(c, links);
        let batch = Batches::prover(bs, key, self.session.coins::<Binary>(c, salt));
        let (b, packed) = self.binary(t, c, Some((key, batch)));
        let binary = b.batch.unwrap().prove(packed);
        let key = self.key::<Prime>(c, links);
        let batch = Batches::prover(ps, key, self.session.coins::<Prime>(c, salt));
        let (p, panels) = self.prime(t, c, Some((key, batch)));
        let prime = p.batch.unwrap().prove(panels);
        [binary, prime]
    }

    fn verify(
        &self,
        t: &Tape,
        c: usize,
        h: Header,
        [bs, ps]: [Schedule; 2],
        wire: &[u64],
    ) -> Result<Checks, MpcError> {
        let side = usize::from(c == next(self.session.id));
        let view = [View::First, View::Second][side];
        let (first, second) = wire
            .split_at_checked(bs.lengths()[side])
            .ok_or_else(malformed)?;
        if second.len() != ps.lengths()[side] {
            return Err(malformed());
        }
        let key = self.key::<Binary>(c, &h.links);
        let batch = Batches::verifier(
            bs,
            key,
            self.session.coins::<Binary>(c, h.salt),
            view,
            first,
        )?;
        let (b, packed) = self.binary(t, c, Some((key, batch)));
        let binary = b.batch.unwrap().verify(packed, b.claim);
        let key = self.key::<Prime>(c, &h.links);
        let batch = Batches::verifier(
            ps,
            key,
            self.session.coins::<Prime>(c, h.salt),
            view,
            second,
        )?;
        let (p, panels) = self.prime(t, c, Some((key, batch)));
        let prime = p.batch.unwrap().verify(panels, p.claim);
        Ok(Checks { binary, prime })
    }

    fn check(&self, party: &mut Party, board: &mut Board) -> Result<(), MpcError> {
        let id = party.id;
        let mut round = board.witnesses();
        let salts = self.session.salts();
        let links = [
            bind(&board.links[0], &round.to_next, salts[0]),
            bind(&board.links[1], &round.to_previous, salts[1]),
        ];
        for (j, out) in [&mut round.to_next, &mut round.to_previous]
            .into_iter()
            .enumerate()
        {
            Header {
                links,
                salt: salts[j],
            }
            .write(out);
        }
        // Enter the pool once for proving and once for both checks.
        // Keep network I/O off the workers and reuse their scratch space.
        for proof in rayon::scope(|_| self.prove(&board.tape, &links, salts[0])) {
            let [p, q] = proof.messages;
            round.to_next.extend(p);
            round.to_previous.extend(q);
        }
        let from_next = self.schedules(&board.tape, next(id));
        let from_prev = self.schedules(&board.tape, prev(id));
        let (n, p) = (round.from_next, round.from_previous);
        round.from_next += HEADER + from_next.iter().map(|s| s.lengths()[1]).sum::<usize>();
        round.from_previous += HEADER + from_prev.iter().map(|s| s.lengths()[0]).sum::<usize>();
        board.release_witnesses();
        let mut heard = party.exchange(round)?;
        let (left, right) = heard.messages();
        let next_header = Header::read(&board.links[0], 1, left, n)?;
        let prev_header = Header::read(&board.links[1], 0, right, p)?;
        board.extras.receive(id, &mut heard, &mut board.tape)?;
        let (left, right) = heard.messages();
        // The large witness prefixes are now in the tape. Keep only
        // the small folding messages while constructing the two views.
        let proofs = [left, right].map(|v| v[HEADER..].to_vec());
        drop(heard);
        let [a, b] = rayon::scope(|_| {
            let a = self.verify(&board.tape, next(id), next_header, from_next, &proofs[0])?;
            let b = self.verify(&board.tape, prev(id), prev_header, from_prev, &proofs[1])?;
            Ok::<_, MpcError>([a, b])
        })?;
        // The check for c goes to the other verifier of c, never to c.
        let checks = party.exchange(Round {
            to_next: b.message(),
            to_previous: a.message(),
            from_next: 16,
            from_previous: 16,
        })?;
        let (left, right) = checks.messages();
        let accepted = [a.accepts(right), b.accepts(left)];
        #[cfg(test)]
        super::tests::checked::observe_checks(accepted);
        if accepted != [true; 2] {
            return Err(MpcError::Protocol("checked proof rejected".into()));
        }
        Ok(())
    }
}
