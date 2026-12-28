//! The executable model: `CRDT-STATE-1`, `CRDT-JOIN-1` and `CRDT-MUT-1..3` as
//! plain sets. A causal context is the set of dots it denotes.

use std::collections::BTreeSet;

pub type ReplicaId = u8;
pub type Dot = (ReplicaId, u64);
pub type EnvelopeId = (ReplicaId, u64);

/// One of a few quads, all with the same predicate and object. `None` is the
/// default graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quad {
    pub subject: u8,
    pub graph: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct State {
    pub live: BTreeSet<(Quad, Dot)>,
    pub context: BTreeSet<Dot>,
}

pub type Join = fn(&State, &State) -> State;

/// `CRDT-JOIN-1`.
pub fn join(a: &State, b: &State) -> State {
    let both = a.live.intersection(&b.live);
    let only_a_new = a.live.iter().filter(|(_, dot)| !b.context.contains(dot));
    let only_b_new = b.live.iter().filter(|(_, dot)| !a.context.contains(dot));
    State {
        live: both.chain(only_a_new).chain(only_b_new).copied().collect(),
        context: a.context.union(&b.context).copied().collect(),
    }
}

impl State {
    pub fn visible(&self) -> BTreeSet<Quad> {
        self.live.iter().map(|&(quad, _)| quad).collect()
    }

    /// `CRDT-STATE-1`, where the set representation does not already give it.
    pub fn is_well_formed(&self) -> bool {
        let dots: BTreeSet<Dot> = self.live.iter().map(|&(_, dot)| dot).collect();
        dots.len() == self.live.len() && dots.is_subset(&self.context)
    }
}

/// An update an origin evaluates against what it sees.
#[derive(Clone, Debug)]
pub enum Op {
    /// `DELETE DATA` / `INSERT DATA`, or both at once.
    Edit {
        delete: Vec<Quad>,
        insert: Vec<Quad>,
    },
    /// `DELETE { GRAPH from … } INSERT { GRAPH to … } WHERE { GRAPH from … }`:
    /// what it touches depends on the origin's state.
    Move { from: Option<u8>, to: Option<u8> },
}

impl Op {
    /// The concrete delete and insert sets for one visible dataset.
    pub fn evaluate(&self, visible: &BTreeSet<Quad>) -> (BTreeSet<Quad>, BTreeSet<Quad>) {
        match self {
            Op::Edit { delete, insert } => (
                delete.iter().copied().collect(),
                insert.iter().copied().collect(),
            ),
            Op::Move { from, to } => {
                let matched = visible.iter().filter(|quad| quad.graph == *from);
                let moved = |&Quad { subject, .. }: &Quad| Quad {
                    subject,
                    graph: *to,
                };
                (
                    matched.clone().copied().collect(),
                    matched.map(moved).collect(),
                )
            }
        }
    }
}

/// An update evaluated but not committed.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub adds: BTreeSet<Quad>,
    pub removes: BTreeSet<(Quad, Dot)>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Envelope {
    pub id: EnvelopeId,
    pub epoch: u64,
    pub adds: BTreeSet<(Quad, Dot)>,
    pub removes: BTreeSet<(Quad, Dot)>,
}

impl Envelope {
    pub fn delta(&self) -> State {
        State {
            live: self.adds.clone(),
            context: self.adds.union(&self.removes).map(|&(_, d)| d).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Replica {
    pub id: ReplicaId,
    pub epoch: u64,
    pub state: State,
    /// The envelopes incorporated, directly or through a snapshot.
    pub frontier: BTreeSet<EnvelopeId>,
    minted: u64,
    committed: u64,
}

impl Replica {
    pub fn new(id: ReplicaId, epoch: u64) -> Self {
        Replica {
            id,
            epoch,
            state: State::default(),
            frontier: BTreeSet::new(),
            minted: 0,
            committed: 0,
        }
    }

    pub fn prepare(&self, op: &Op) -> Prepared {
        let (deletes, adds) = op.evaluate(&self.state.visible());
        let removes = self.state.live.iter().copied();
        let removes = removes
            .filter(|(quad, _)| deletes.contains(quad) || adds.contains(quad))
            .collect();
        Prepared { adds, removes }
    }

    pub fn commit(&mut self, prepared: Prepared, join: Join) -> Envelope {
        let mut adds = BTreeSet::new();
        for quad in prepared.adds {
            self.minted += 1;
            adds.insert((quad, (self.id, self.minted)));
        }
        self.publish(adds, prepared.removes, join)
    }

    /// `CRDT-EPOCH-2`.
    pub fn reissue(&mut self, old: &Envelope) -> Envelope {
        self.publish(old.adds.clone(), old.removes.clone(), join)
    }

    fn publish(
        &mut self,
        adds: BTreeSet<(Quad, Dot)>,
        removes: BTreeSet<(Quad, Dot)>,
        join: Join,
    ) -> Envelope {
        self.committed += 1;
        let envelope = Envelope {
            id: (self.id, self.committed),
            epoch: self.epoch,
            adds,
            removes,
        };
        self.receive(&[&envelope], join);
        envelope
    }

    /// Admits several envelopes as one joined fragment.
    pub fn receive(&mut self, batch: &[&Envelope], join: Join) {
        let delta = batch.iter().fold(State::default(), |delta, envelope| {
            join(&delta, &envelope.delta())
        });
        self.state = join(&self.state, &delta);
        self.frontier
            .extend(batch.iter().map(|envelope| envelope.id));
    }

    pub fn join_snapshot(&mut self, of: &Replica, join: Join) {
        self.state = join(&self.state, &of.state);
        self.frontier.extend(&of.frontier);
    }
}
