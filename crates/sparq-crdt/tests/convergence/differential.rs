//! The production [`Replica`] against the model, step by step.

use crate::model::{self, join, Dot, EnvelopeId, Op, Quad, ReplicaId, State};
use proptest::prelude::*;
use proptest::sample::Index;
use sparq_crdt::{
    Admission, AppendOutcome, CanonicalQuad, CausalSummary, CrdtError, DatasetId, DeltaEnvelope,
    Limits, LocalDelta, Replica,
};
use std::collections::{BTreeMap, BTreeSet};
use tempfile::TempDir;

const REPLICAS: usize = 3;

#[derive(Clone, Debug)]
enum Step {
    /// Evaluate and commit an update.
    Update {
        at: usize,
        op: Op,
    },
    /// Evaluate an update now and commit it at the next [`Step::Commit`].
    Prepare {
        at: usize,
        op: Op,
    },
    Commit {
        at: usize,
    },
    /// Deliver published envelopes as one batch, repeats and all.
    Deliver {
        to: usize,
        envelopes: Vec<Index>,
    },
    /// Exchange frontiers and transfer what the journal can still serve.
    Sync {
        from: usize,
        to: usize,
    },
    JoinSnapshot {
        from: usize,
        to: usize,
    },
    /// Checkpoint, pruning what `peer` already has.
    Compact {
        at: usize,
        peer: usize,
    },
    Restart {
        at: usize,
    },
    AdvanceEpoch {
        at: usize,
    },
    Reissue {
        at: usize,
        envelope: Index,
    },
}

fn quads() -> impl Strategy<Value = Quad> {
    (0..3u8, graphs()).prop_map(|(subject, graph)| Quad { subject, graph })
}

fn graphs() -> impl Strategy<Value = Option<u8>> {
    prop_oneof![Just(None), Just(Some(0)), Just(Some(1))]
}

fn ops() -> impl Strategy<Value = Op> {
    let some = || prop::collection::vec(quads(), 0..3);
    prop_oneof![
        4 => (some(), some()).prop_map(|(delete, insert)| Op::Edit { delete, insert }),
        1 => (graphs(), graphs()).prop_map(|(from, to)| Op::Move { from, to }),
    ]
}

fn steps() -> impl Strategy<Value = Step> {
    let at = || 0..REPLICAS;
    let batch = prop::collection::vec(any::<Index>(), 1..4);
    prop_oneof![
        8 => (at(), ops()).prop_map(|(at, op)| Step::Update { at, op }),
        2 => (at(), ops()).prop_map(|(at, op)| Step::Prepare { at, op }),
        2 => at().prop_map(|at| Step::Commit { at }),
        8 => (at(), batch).prop_map(|(to, envelopes)| Step::Deliver { to, envelopes }),
        2 => (at(), at()).prop_map(|(from, to)| Step::Sync { from, to }),
        2 => (at(), at()).prop_map(|(from, to)| Step::JoinSnapshot { from, to }),
        2 => (at(), at()).prop_map(|(at, peer)| Step::Compact { at, peer }),
        2 => at().prop_map(|at| Step::Restart { at }),
        1 => at().prop_map(|at| Step::AdvanceEpoch { at }),
        1 => (at(), any::<Index>()).prop_map(|(at, envelope)| Step::Reissue { at, envelope }),
    ]
}

/// Lines sort like [`Quad`]s, so both sides give out dots in the same order.
fn line(quad: Quad) -> CanonicalQuad {
    let graph = quad.graph.map(|g| format!("<https://ex/g{g}> "));
    let line = format!(
        "<https://ex/{}> <https://ex/p> \"o\" {}.",
        quad.subject,
        graph.unwrap_or_default()
    );
    CanonicalQuad::parse(&line, 1024).unwrap()
}

fn all_quads() -> BTreeMap<CanonicalQuad, Quad> {
    let graphs = [None, Some(0), Some(1)];
    (0..3)
        .flat_map(|subject| graphs.map(|graph| Quad { subject, graph }))
        .map(|quad| (line(quad), quad))
        .collect()
}

fn dot(dot: &sparq_crdt::Dot) -> Dot {
    (dot.replica().as_bytes()[0], dot.counter())
}

/// The set a summary denotes, spelled out.
fn denotation(summary: &CausalSummary) -> BTreeSet<Dot> {
    let clock = summary.clock().iter();
    clock
        .flat_map(|(replica, &n)| (1..=n).map(|c| (replica.as_bytes()[0], c)))
        .chain(summary.cloud().iter().map(dot))
        .collect()
}

fn envelope(real: &DeltaEnvelope) -> model::Envelope {
    let names = all_quads();
    let removes = real.removes().iter();
    model::Envelope {
        id: dot(&real.id()),
        epoch: real.epoch(),
        adds: real
            .adds()
            .iter()
            .map(|add| (names[&add.quad], dot(&add.dot)))
            .collect(),
        removes: removes
            .flat_map(|remove| remove.dots.iter().map(|d| (names[&remove.quad], dot(d))))
            .collect(),
    }
}

/// One replica on both sides.
struct Pair {
    dir: TempDir,
    /// `None` only while restarting.
    real: Option<Replica>,
    model: model::Replica,
    pending: Option<(LocalDelta, model::Prepared)>,
    /// What the real journal should still hold.
    journal: BTreeSet<EnvelopeId>,
}

impl Pair {
    fn new(id: ReplicaId) -> Self {
        let mut pair = Pair {
            dir: tempfile::tempdir().unwrap(),
            real: None,
            model: model::Replica::new(id, 0),
            pending: None,
            journal: BTreeSet::new(),
        };
        pair.restart();
        pair
    }

    fn real(&mut self) -> &mut Replica {
        self.real.as_mut().unwrap()
    }

    fn restart(&mut self) {
        self.real = None;
        let id = sparq_crdt::ReplicaId::new([self.model.id]).unwrap();
        let dataset = DatasetId::new("https://ex/d").unwrap();
        let admission = Admission::new(dataset, self.model.epoch);
        self.real = Some(Replica::open(self.dir.path(), id, admission, Limits::default()).unwrap());
    }

    fn prepare(&mut self, op: &Op) {
        let names = all_quads();
        let state = self.real().state();
        let visible = state.quads().map(|quad| names[quad]).collect();
        let (deletes, inserts) = op.evaluate(&visible);
        let delta = state.prepare(inserts.into_iter().map(line), deletes.into_iter().map(line));
        self.pending = Some((delta, self.model.prepare(op)));
    }

    fn assert_equal(&self) {
        let real = self.real.as_ref().unwrap();
        let names = all_quads();
        let live = real.state().store().iter();
        let state = State {
            live: live
                .flat_map(|(quad, dots)| dots.iter().map(|d| (names[quad], dot(d))))
                .collect(),
            context: denotation(real.state().context()),
        };
        assert_eq!(state, self.model.state);
        let visible: BTreeSet<Quad> = real.state().quads().map(|quad| names[quad]).collect();
        assert_eq!(visible, self.model.state.visible());
        assert_eq!(denotation(real.frontier()), self.model.frontier);
        assert_eq!(real.admission().epoch, self.model.epoch);
    }
}

struct Group {
    pairs: Vec<Pair>,
    /// Every envelope published so far, on both sides.
    published: Vec<(Vec<u8>, model::Envelope)>,
}

impl Group {
    fn new() -> Self {
        Group {
            pairs: (0..REPLICAS).map(|i| Pair::new(i as u8)).collect(),
            published: Vec::new(),
        }
    }

    fn publish(&mut self, at: usize, real: &DeltaEnvelope, model: model::Envelope) {
        assert_eq!(envelope(real), model);
        self.pairs[at].journal.insert(model.id);
        self.published.push((real.encode(), model));
    }

    fn commit(&mut self, at: usize) {
        let pair = &mut self.pairs[at];
        if let Some((delta, prepared)) = pair.pending.take() {
            let real = pair.real().commit(delta).unwrap();
            let model = pair.model.commit(prepared, join);
            self.publish(at, &real, model);
        }
    }

    /// Delivers one envelope to the real replica only. True iff admitted.
    fn deliver_real(&mut self, to: usize, index: usize) -> bool {
        let (bytes, sent) = &self.published[index];
        let pair = &mut self.pairs[to];
        let known = pair.model.frontier.contains(&sent.id);
        let current = sent.epoch == pair.model.epoch;
        match pair.real().receive(bytes) {
            Ok(AppendOutcome::Appended) => assert!(current),
            Ok(AppendOutcome::Duplicate) => assert!(current),
            Err(CrdtError::WrongEpoch { .. }) => assert!(!current),
            Err(e) => panic!("{e}"),
        }
        if current && !known {
            pair.journal.insert(sent.id);
        }
        current
    }

    /// Delivers a batch: one by one to the real replica, joined to the model.
    fn deliver(&mut self, to: usize, batch: &[usize]) {
        let admitted: Vec<usize> = batch
            .iter()
            .copied()
            .filter(|&index| self.deliver_real(to, index))
            .collect();
        let admitted: Vec<_> = admitted.iter().map(|&i| &self.published[i].1).collect();
        self.pairs[to].model.receive(&admitted, join);
    }

    fn run(&mut self, step: &Step) {
        match step {
            Step::Update { at, op } => {
                self.pairs[*at].prepare(op);
                self.commit(*at);
            }
            Step::Prepare { at, op } => self.pairs[*at].prepare(op),
            Step::Commit { at } => self.commit(*at),
            Step::Deliver { to, envelopes } if !self.published.is_empty() => {
                let count = self.published.len();
                let batch: Vec<usize> = envelopes.iter().map(|i| i.index(count)).collect();
                self.deliver(*to, &batch);
            }
            Step::Sync { from, to } => self.sync(*from, *to),
            Step::JoinSnapshot { from, to } => self.join_snapshot(*from, *to),
            Step::Compact { at, peer } => {
                let covered = self.pairs[*peer].real().frontier().clone();
                let pair = &mut self.pairs[*at];
                let dropped = pair.real().checkpoint(&covered).unwrap();
                let covered = denotation(&covered);
                let before = pair.journal.len();
                pair.journal.retain(|id| !covered.contains(id));
                assert_eq!(dropped, before - pair.journal.len());
            }
            Step::Restart { at } => self.pairs[*at].restart(),
            Step::AdvanceEpoch { at } => {
                let pair = &mut self.pairs[*at];
                pair.model.epoch += 1;
                let epoch = pair.model.epoch;
                pair.real().advance_epoch(epoch).unwrap();
            }
            Step::Reissue { at, envelope } if !self.published.is_empty() => {
                let old = envelope.get(&self.published).1.clone();
                let pair = &mut self.pairs[*at];
                let id = sparq_crdt::ReplicaId::new([old.id.0]).unwrap();
                let id = sparq_crdt::EnvelopeId::new(id, old.id.1).unwrap();
                let reissued = pair.real().reissue(&id);
                let allowed = old.id.0 == pair.model.id
                    && old.epoch < pair.model.epoch
                    && pair.journal.contains(&old.id);
                assert_eq!(reissued.is_ok(), allowed);
                if let Ok(real) = reissued {
                    let model = pair.model.reissue(&old);
                    self.publish(*at, &real, model);
                }
            }
            Step::Deliver { .. } | Step::Reissue { .. } => {}
        }
        for pair in &self.pairs {
            pair.assert_equal();
        }
    }

    fn sync(&mut self, from: usize, to: usize) {
        if self.pairs[from].model.epoch != self.pairs[to].model.epoch {
            return; // the hello is refused
        }
        let remote = self.pairs[to].real().frontier().clone();
        let known = self.pairs[to].model.frontier.clone();
        let sender = &mut self.pairs[from];
        let served = sender.real().serve_missing(&remote, usize::MAX).unwrap();
        let (epoch, journal) = (sender.model.epoch, sender.journal.clone());
        let expected: BTreeMap<EnvelopeId, usize> = (0..self.published.len())
            .map(|i| (self.published[i].1.id, i))
            .filter(|&(id, i)| {
                let current = self.published[i].1.epoch == epoch;
                current && journal.contains(&id) && !known.contains(&id)
            })
            .collect();
        let expected: Vec<usize> = expected.into_values().collect();
        // The order is only a hint, so compare what is served as a set.
        let bytes: BTreeSet<_> = expected
            .iter()
            .map(|&i| self.published[i].0.clone())
            .collect();
        assert_eq!(served.len(), bytes.len());
        assert_eq!(served.into_iter().collect::<BTreeSet<_>>(), bytes);
        self.deliver(to, &expected);
    }

    fn join_snapshot(&mut self, from: usize, to: usize) {
        let snapshot = self.pairs[from].real().snapshot().unwrap();
        let sender = self.pairs[from].model.clone();
        let pair = &mut self.pairs[to];
        let result = pair.real().join_snapshot(&snapshot);
        assert_eq!(result.is_ok(), sender.epoch == pair.model.epoch);
        if result.is_ok() {
            pair.model.join_snapshot(&sender, join);
        }
    }

    /// Brings everyone to one epoch, exchanges everything, and checks
    /// `CRDT-SEC-2`.
    fn settle(&mut self) {
        let epoch = 1 + self.pairs.iter().map(|p| p.model.epoch).max().unwrap();
        for at in 0..REPLICAS {
            self.commit(at);
            self.pairs[at].model.epoch = epoch;
            self.pairs[at].real().advance_epoch(epoch).unwrap();
        }
        // Everything reaches replica 0, then everyone.
        for from in 1..REPLICAS {
            self.join_snapshot(from, 0);
        }
        for to in 1..REPLICAS {
            self.join_snapshot(0, to);
        }
        let everything = self
            .published
            .iter()
            .fold(State::default(), |state, (_, e)| join(&state, &e.delta()));
        for pair in &mut self.pairs {
            pair.restart();
            pair.assert_equal();
            assert_eq!(pair.model.state, everything);
            assert_eq!(pair.model.frontier.len(), self.published.len());
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn replicas_match_the_model_at_every_step(steps in prop::collection::vec(steps(), 1..40)) {
        let mut group = Group::new();
        for step in &steps {
            group.run(step);
        }
        group.settle();
    }
}
