//! Determinize the Thompson graph one byte class at a time. A state holds
//! the threads *before* epsilon closure, so both neighbours of an anchor
//! are known when we test it. The match bit refers to that same boundary.
use super::{capacity, Error, Program, END};
use regex_automata::{
    nfa::thompson::{State, WhichCaptures, NFA},
    util::{look::Look, primitives::StateID},
};
use regex_syntax::hir::Hir;
use std::{collections::HashMap, hash::Hash};

const MAX_NFA_BYTES: usize = 1 << 20;
// Charge the initial thread lists, each state visited (including repeats)
// and the lengths of variable-size transition lists examined or queued.
const MAX_WORK: usize = 1 << 22;
const MAX_STATES: usize = 4096;
const MAX_EDGES: usize = 1 << 18;

#[derive(Clone, Eq, Hash, PartialEq)]
struct Subset {
    // Only the start of input, LF and other bytes can be distinguished.
    previous: Option<u8>,
    threads: Vec<StateID>,
}

struct Builder<'a> {
    nfa: &'a NFA,
    search: bool,
    stack: Vec<StateID>,
    seen: Vec<usize>,
    epoch: usize,
    remaining: usize,
}

impl Builder<'_> {
    fn previous(&self, byte: Option<u8>) -> Option<u8> {
        let looks = self.nfa.look_set_any();
        match byte {
            None if looks.contains(Look::Start) || looks.contains(Look::StartLF) => None,
            Some(b'\n') if looks.contains(Look::StartLF) || looks.contains(Look::EndLF) => byte,
            _ => Some(0),
        }
    }

    fn spend(&mut self, work: usize) -> Result<(), Error> {
        self.remaining = self.remaining.checked_sub(work).ok_or_else(capacity)?;
        Ok(())
    }

    fn step(&mut self, from: &Subset, byte: Option<u8>) -> Result<(Subset, bool), Error> {
        self.epoch += 1;
        self.stack.clear();
        self.spend(from.threads.len())?;
        self.stack.extend(from.threads.iter().rev());
        let mut threads = Vec::new();
        let mut matched = false;
        while let Some(id) = self.stack.pop() {
            self.spend(1)?;
            if self.seen[id.as_usize()] == self.epoch {
                continue;
            }
            self.seen[id.as_usize()] = self.epoch;
            // Visit earlier alternatives first, including the greedy or
            // reluctant order chosen by the Thompson compiler.
            let next = match self.nfa.state(id) {
                State::ByteRange { trans } => {
                    byte.filter(|&b| trans.matches_byte(b)).map(|_| trans.next)
                }
                State::Sparse(s) => {
                    self.spend(s.transitions.len())?;
                    byte.and_then(|b| s.matches_byte(b))
                }
                State::Dense(d) => byte.and_then(|b| d.matches_byte(b)),
                State::Look { look, next } => {
                    let prev = from.previous;
                    let holds = match look {
                        Look::Start => prev.is_none(),
                        Look::End => byte.is_none(),
                        Look::StartLF => prev.is_none() || (prev == Some(b'\n') && byte.is_some()),
                        Look::EndLF => {
                            byte == Some(b'\n') || (byte.is_none() && prev != Some(b'\n'))
                        }
                        _ => unreachable!("only XPath anchors"),
                    };
                    if holds {
                        self.stack.push(*next);
                    }
                    None
                }
                State::BinaryUnion { alt1, alt2 } => {
                    self.stack.extend([alt2, alt1]);
                    None
                }
                State::Union { alternates } => {
                    self.spend(alternates.len())?;
                    self.stack.extend(alternates.iter().rev());
                    None
                }
                State::Match { .. } => {
                    matched = true;
                    if self.search {
                        // A single accepting sink suffices for existence.
                        threads.clear();
                        threads.push(id);
                    }
                    // For REPLACE only the higher-priority threads already
                    // emitted may supersede this end on a later transition.
                    break;
                }
                State::Fail => None,
                State::Capture { .. } => unreachable!("capture-free NFA"),
            };
            threads.extend(next);
        }
        if self.search {
            threads.sort_unstable();
            threads.dedup();
        }
        let previous = if threads.is_empty() || (matched && self.search) {
            Some(0)
        } else {
            self.previous(byte)
        };
        Ok((Subset { previous, threads }, matched))
    }
}

pub(super) fn compile(hir: &Hir, search: bool) -> Result<Program, Error> {
    let nfa = NFA::compiler()
        .configure(
            NFA::config()
                .which_captures(WhichCaptures::None)
                .nfa_size_limit(Some(MAX_NFA_BYTES)),
        )
        .build_from_hir(hir)
        .map_err(|_| capacity())?;
    let mut builder = Builder {
        nfa: &nfa,
        search,
        stack: Vec::new(),
        seen: vec![0; nfa.states().len()],
        epoch: 0,
        remaining: MAX_WORK,
    };
    let mut ids = HashMap::new();
    let mut states = Vec::new();
    let mut index = |key: Subset, states: &mut Vec<Subset>| {
        if let Some(&id) = ids.get(&key) {
            return Ok(id);
        }
        if states.len() == MAX_STATES {
            return Err(capacity());
        }
        let id = states.len() as u32;
        states.push(key.clone());
        ids.insert(key, id);
        Ok(id)
    };
    let start = if search {
        nfa.start_unanchored()
    } else {
        nfa.start_anchored()
    };
    let mut starts = [0; END + 1];
    for (i, slot) in starts.iter_mut().enumerate() {
        let previous = builder.previous(u8::try_from(i).ok());
        *slot = index(
            Subset {
                previous,
                threads: vec![start],
            },
            &mut states,
        )?;
    }
    // NFA byte classes split at every range boundary and isolate LF for
    // line anchors. The final representative is the end marker.
    let alphabet = nfa.byte_classes();
    let mut edges = Vec::new();
    while edges.len() < states.len() {
        let mut row = Vec::with_capacity(alphabet.alphabet_len());
        for symbol in alphabet.representatives(..) {
            let (to, matched) = builder.step(&states[edges.len()], symbol.as_u8())?;
            // Neither consumer follows a transition past the end marker.
            let id = if symbol.is_eoi() {
                0
            } else {
                index(to, &mut states)?
            };
            row.push(id * 2 + u32::from(matched));
        }
        edges.push(row);
    }

    // Coalesce identical rows in one pass. In particular, a search
    // state that matches unconditionally can share the accepting sink.
    let (remap, keep) = distinct(edges.iter());
    for start in &mut starts {
        *start = remap[*start as usize];
    }
    for (i, &j) in keep.iter().enumerate() {
        edges.swap(i, j);
        for edge in &mut edges[i] {
            *edge = remap[(*edge >> 1) as usize] * 2 + (*edge & 1);
        }
    }
    edges.truncate(keep.len());

    // Merge disjoint byte ranges with the same transitions in every
    // state. Always retain a separate end marker.
    let last = alphabet.alphabet_len() - 1;
    let (remap, mut keep) =
        distinct((0..last).map(|i| edges.iter().map(|row| row[i]).collect::<Vec<_>>()));
    let mut classes = [0; END + 1];
    for b in 0..=u8::MAX {
        classes[b as usize] = remap[alphabet.get(b) as usize];
    }
    classes[END] = keep.len() as u32;
    keep.push(last);
    if edges.len() * keep.len() > MAX_EDGES {
        return Err(capacity());
    }
    for row in &mut edges {
        for (i, &j) in keep.iter().enumerate() {
            row[i] = row[j];
        }
        row.truncate(keep.len());
    }
    Ok(Program {
        starts,
        classes,
        edges,
        valid: true,
    })
}

// Number rows or columns by first occurrence so generated constants
// are independent of the hash map's iteration order.
fn distinct<T: Eq + Hash>(items: impl Iterator<Item = T>) -> (Vec<u32>, Vec<usize>) {
    let mut ids = HashMap::new();
    let mut keep = Vec::new();
    let mut remap = Vec::new();
    for (i, key) in items.enumerate() {
        remap.push(*ids.entry(key).or_insert_with(|| {
            keep.push(i);
            (keep.len() - 1) as u32
        }));
    }
    (remap, keep)
}
