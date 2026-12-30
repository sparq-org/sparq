//! Position metadata is ordinary RDF in the same WTX2 frame as the update.
//! A branch names its parent at the exact fork point, including the parent's timeline.

use super::invalid;
use crate::{is_store_id, random_id, Graph, Literal, NamedNode, Term, TxnOp};
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::str::FromStr;
use std::sync::Arc;

/// Reserved named graph and subject of the position and branch statements.
pub const POSITION_GRAPH: &str = "urn:x-sparq:position";
const AT: &str = "urn:x-sparq:position#at";
const BRANCH: &str = "urn:x-sparq:position#branch";
const MAX_BRANCHES: usize = 64;

/// A commit on a particular writer timeline. Sequence numbers alone do not
/// establish order across writers. Use [`History::classify`] to compare states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Position {
    /// Random identifier chosen on each writable shipping open.
    pub timeline: u128,
    /// Positive sequence number, advanced once per frame, including a restart.
    pub seq: u64,
}

impl Position {
    /// The epoch of the writer that opened this timeline, if it was opened by
    /// [`Graph::open_shared_writer`]. Any other timeline has a random number here.
    pub fn epoch(self) -> u64 {
        (self.timeline >> 64) as u64
    }

    pub(super) fn next_seq(self) -> io::Result<u64> {
        let next = self.seq.checked_add(1);
        next.ok_or_else(|| invalid("sequence exhausted"))
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}.{}", self.timeline, self.seq)
    }
}

fn parse_timeline(text: &str) -> io::Result<u128> {
    if !is_store_id(text) {
        return Err(invalid(
            "expected a 32-digit lowercase hexadecimal timeline",
        ));
    }
    u128::from_str_radix(text, 16).map_err(invalid)
}

impl FromStr for Position {
    type Err = io::Error;

    fn from_str(text: &str) -> io::Result<Self> {
        let (timeline, seq) = text
            .split_once('.')
            .ok_or_else(|| invalid("missing sequence"))?;
        if seq.starts_with('0') || !seq.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("invalid position sequence"));
        }
        Ok(Self {
            timeline: parse_timeline(timeline)?,
            seq: seq.parse().map_err(invalid)?,
        })
    }
}

/// The relationship of a requested position to a known state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inclusion {
    /// The state includes this position on its own timeline or an ancestor.
    Included,
    /// This timeline is current but has not reached the requested sequence.
    NotYet,
    /// The position diverged or its ancestry has expired.
    NotOnHistory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Branch {
    timeline: u128,
    parent: Option<Position>,
}

impl Branch {
    fn parse(text: &str) -> io::Result<Self> {
        let (timeline, parent) = match text.split_once(' ') {
            Some((timeline, position)) => (timeline, Some(position.parse()?)),
            None => (text, None),
        };
        Ok(Self {
            timeline: parse_timeline(timeline)?,
            parent,
        })
    }

    fn triple(self) -> [Term; 3] {
        let mut value = format!("{:032x}", self.timeline);
        if let Some(parent) = self.parent {
            value.push(' ');
            value.push_str(&parent.to_string());
        }
        statement(BRANCH, value)
    }
}

/// A position and the bounded branch history stored with it. Cheap to clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    current: Position,
    // Newest first. Even the oldest retained edge proves its parent's cutoff.
    branches: Arc<Vec<Branch>>,
}

impl History {
    /// Last position included in this state.
    pub fn position(&self) -> Position {
        self.current
    }

    /// Decide inclusion using the current timeline and each ancestor's fork point.
    /// A sequence past an ancestor's fork point cannot be reached on this history.
    pub fn classify(&self, requested: Position) -> Inclusion {
        if requested.seq == 0 {
            return Inclusion::NotOnHistory;
        }
        if requested.timeline == self.current.timeline {
            return if requested.seq <= self.current.seq {
                Inclusion::Included
            } else {
                Inclusion::NotYet
            };
        }
        for parent in self.branches.iter().filter_map(|b| b.parent) {
            if parent.timeline == requested.timeline && requested.seq <= parent.seq {
                return Inclusion::Included;
            }
        }
        Inclusion::NotOnHistory
    }

    pub(super) fn load(graph: &Graph) -> io::Result<Self> {
        let name = graph_name();
        let slot = graph
            .named_index
            .positions(&graph.named, &name)
            .filter(|p| p.duplicates.is_empty())
            .ok_or_else(|| invalid("expected one position graph"))?;
        let g = graph.named[slot.first].1.try_graph()?;
        if !g.named.is_empty() || g.len() > MAX_BRANCHES + 1 {
            return Err(invalid("invalid position graph size or nested graphs"));
        }
        let mut current = None;
        let mut records = HashMap::new();
        for ids in g.iter_ids() {
            let triple = ids.map(|id| g.dict().term(id));
            let (predicate, value) = fields(&triple)?;
            match predicate {
                AT if current.is_none() => current = Some(value.parse::<Position>()?),
                BRANCH => {
                    let branch = Branch::parse(value)?;
                    if records.insert(branch.timeline, branch).is_some() {
                        return Err(invalid("duplicate position branch"));
                    }
                }
                _ => return Err(invalid("unexpected position statement")),
            }
        }
        let current = current.ok_or_else(|| invalid("missing index position"))?;
        let mut at = current;
        let mut branches = Vec::new();
        loop {
            let Some(branch) = records.remove(&at.timeline) else {
                if branches.len() == MAX_BRANCHES
                    && !branches.iter().any(|b: &Branch| b.timeline == at.timeline)
                {
                    break;
                }
                return Err(invalid("missing or cyclic position history"));
            };
            branches.push(branch);
            let Some(parent) = branch.parent else { break };
            if parent.seq >= at.seq {
                return Err(invalid("position branch does not advance"));
            }
            at = parent;
        }
        if !records.is_empty() {
            return Err(invalid("unrelated position branch"));
        }
        Ok(Self {
            current,
            branches: Arc::new(branches),
        })
    }

    /// Validate the batch against a private copy, never the caller's cursor.
    /// The frame decoder already checked the +1 step and ordinary suffix.
    pub(super) fn accept(&mut self, frame: &super::format::Frame) -> io::Result<()> {
        if frame.before != self.current {
            return Err(invalid("ship frame does not apply to the replica position"));
        }
        if frame.after.timeline == self.current.timeline {
            self.current = frame.after;
        } else {
            let (next, expected) = self.advance(frame.after.timeline)?;
            if frame.ops != expected {
                return Err(invalid("unexpected branch change"));
            }
            *self = next;
        }
        Ok(())
    }

    /// Start from an ordinary root. A prior position in it is meaningless.
    pub(super) fn initial() -> (Self, Vec<TxnOp>) {
        let timeline = new_timeline();
        let current = Position { timeline, seq: 1 };
        let branch = Branch {
            timeline,
            parent: None,
        };
        let ops = vec![
            TxnOp::Drop(graph_name()),
            insert(statement(AT, current.to_string())),
            insert(branch.triple()),
        ];
        (
            Self {
                current,
                branches: Arc::new(vec![branch]),
            },
            ops,
        )
    }

    /// Construct the only legal metadata suffix for this transition. Used
    /// both to write the frame and to validate branch changes before apply.
    pub(super) fn advance(&self, timeline: u128) -> io::Result<(Self, Vec<TxnOp>)> {
        let current = Position {
            timeline,
            seq: self
                .current
                .seq
                .checked_add(1)
                .ok_or_else(|| invalid("sequence exhausted"))?,
        };
        let mut ops = vec![
            delete(statement(AT, self.current.to_string())),
            insert(statement(AT, current.to_string())),
        ];
        let mut branches = Arc::clone(&self.branches);
        if timeline != self.current.timeline {
            if self.classify(Position { timeline, seq: 1 }) != Inclusion::NotOnHistory {
                return Err(invalid("timeline already used"));
            }
            let branch = Branch {
                timeline,
                parent: Some(self.current),
            };
            let list = Arc::make_mut(&mut branches);
            if list.len() == MAX_BRANCHES {
                ops.push(delete(list.pop().expect("full history").triple()));
            }
            list.insert(0, branch);
            ops.push(insert(branch.triple()));
        }
        Ok((Self { current, branches }, ops))
    }
}

pub(super) fn new_timeline() -> u128 {
    u128::from_str_radix(&random_id(), 16).expect("128-bit store identifier")
}

/// A new timeline that tells the epoch of its writer.
pub(super) fn timeline_of(epoch: u64) -> u128 {
    u128::from(epoch) << 64 | new_timeline() >> 64
}

pub(super) fn graph_name() -> Term {
    NamedNode::new_unchecked(POSITION_GRAPH).into()
}

pub(super) fn reserved(name: &Term) -> bool {
    matches!(name, Term::NamedNode(n) if n.as_str() == POSITION_GRAPH)
}

pub(super) fn targets_position(op: &TxnOp) -> bool {
    match op {
        TxnOp::Create(name) | TxnOp::Drop(name) => reserved(name),
        TxnOp::Insert { slot, .. } | TxnOp::Delete { slot, .. } => {
            slot.as_ref().is_some_and(reserved)
        }
    }
}

fn insert(triple: [Term; 3]) -> TxnOp {
    TxnOp::Insert {
        slot: Some(graph_name()),
        triple,
    }
}

fn delete(triple: [Term; 3]) -> TxnOp {
    TxnOp::Delete {
        slot: Some(graph_name()),
        triple,
    }
}

fn statement(predicate: &str, value: String) -> [Term; 3] {
    [
        graph_name(),
        NamedNode::new_unchecked(predicate).into(),
        Literal::new_simple_literal(value).into(),
    ]
}

fn fields(triple: &[Term; 3]) -> io::Result<(&str, &str)> {
    if let [subject, Term::NamedNode(predicate), Term::Literal(object)] = triple {
        if reserved(subject) && object.datatype() == oxrdf::vocab::xsd::STRING {
            return Ok((predicate.as_str(), object.value()));
        }
    }
    Err(invalid("malformed position statement"))
}

/// The exact predecessor and successor named by one shippable frame.
/// Parentless opening frames have no predecessor and cannot pass this check.
pub(super) fn transition(ops: &[TxnOp]) -> io::Result<(Position, Position)> {
    let split = ops
        .iter()
        .position(targets_position)
        .ok_or_else(|| invalid("frame has no position"))?;
    let [TxnOp::Delete { triple: prior, .. }, TxnOp::Insert {
        slot: Some(name),
        triple: next,
    }, rest @ ..] = &ops[split..]
    else {
        return Err(invalid("expected a position delete and insert"));
    };
    let (AT, old) = fields(prior)? else {
        return Err(invalid("missing old position"));
    };
    let (AT, new) = fields(next)? else {
        return Err(invalid("missing new position"));
    };
    let old: Position = old.parse()?;
    let new: Position = new.parse()?;
    if !reserved(name) || old.seq.checked_add(1) != Some(new.seq) {
        return Err(invalid("position does not advance by one"));
    }
    if old.timeline == new.timeline {
        if split == 0 || !rest.is_empty() {
            return Err(invalid("expected data and just a position change"));
        }
    } else {
        let branch = Branch {
            timeline: new.timeline,
            parent: Some(old),
        };
        if split != 0
            || !(1..=2).contains(&rest.len())
            || rest.last() != Some(&insert(branch.triple()))
        {
            return Err(invalid("invalid opening branch"));
        }
        if rest.len() == 2 {
            let TxnOp::Delete {
                slot: Some(name),
                triple,
            } = &rest[0]
            else {
                return Err(invalid("expected expired branch deletion"));
            };
            let (BRANCH, expired) = fields(triple)? else {
                return Err(invalid("expected expired branch"));
            };
            if !reserved(name) || Branch::parse(expired)?.triple() != *triple {
                return Err(invalid("invalid expired branch"));
            }
        }
    }
    Ok((old, new))
}
