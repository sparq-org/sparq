//! Every order of events, and what must hold after each of them.

use crate::state::*;
use crate::steps::Event;
use crate::Rules;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// What must hold in every state.
pub fn check(state: &State) -> Result<(), &'static str> {
    let ensure = |holds: bool, what| if holds { Ok(()) } else { Err(what) };
    if let Some(what) = state.broken {
        return Err(what);
    }
    let history = state.history();
    ensure(
        state.confirmed & !history.set() == 0,
        "a confirmed write is not in the history",
    )?;
    ensure(
        state.pointer.image.is_prefix_of(history),
        "an image holds another history",
    )?;
    ensure(
        state.promised & state.deleted == 0,
        "a snapshot lost a body",
    )?;
    if let Some(follower) = state.follower {
        ensure(
            follower.history.is_prefix_of(history),
            "a follower has another history",
        )?;
    }
    for process in &state.processes {
        let Phase::Writing(writer) = process.phase else {
            continue;
        };
        ensure(
            writer.index.history.is_prefix_of(history),
            "a writer has another history",
        )?;
        if writer.index.next.0 == state.lease.0 {
            ensure(
                state.confirmed & !writer.index.history.set() == 0,
                "the writer lacks a confirmed write",
            )?;
            ensure(
                writer.index.history.bodies() & state.deleted == 0,
                "the writer lacks a body",
            )?;
        }
    }
    Ok(())
}

/// From here, a process that nobody disturbs ends as the writer, or stops because another one is
/// ahead. A process that starts now becomes the writer, whatever index it has. A follower reads
/// the whole log.
pub fn check_progress(state: &State, rules: &Rules) -> Result<(), &'static str> {
    let mut state = state.clone();
    state.left = Limits {
        takeovers: 1,
        ..Limits::default()
    };
    for p in 0..state.processes.len() {
        if state.processes[p].phase != Phase::Off {
            run_alone(state.clone(), p, rules)?;
        }
    }
    if let Some(mut follower) = state.follower {
        while let Some(next) = follower.step(&state, rules) {
            follower = next;
        }
        if follower.history != state.history() {
            return Err("a follower stands still");
        }
    }
    let indexes = state.processes.iter().filter_map(|process| process.index);
    let mut indexes: Vec<_> = indexes.map(Some).chain([None]).collect();
    indexes.dedup();
    let new = state.processes.len();
    for index in indexes {
        let mut state = state.clone();
        state.processes.push(Process {
            phase: Phase::Off,
            index,
            pinned: 0,
        });
        let state = run_alone(state, new, rules)?;
        if state.processes[new].phase == Phase::Off {
            return Err("nobody can take over");
        }
        check(&state)?;
    }
    Ok(())
}

pub fn run_alone(mut state: State, p: usize, rules: &Rules) -> Result<State, &'static str> {
    for step in 0..64 {
        match state.processes[p].phase {
            Phase::Writing(_) => return Ok(state),
            Phase::Off if step > 0 => return Ok(state),
            _ => {}
        }
        let mut next = None;
        state.step(p, rules, &mut |_, state| next = Some(state));
        if let Some(next) = next {
            let sent: Vec<_> = next.messages.difference(&state.messages).copied().collect();
            state = next;
            for message in sent {
                state.deliver(message, rules);
            }
        } else {
            let messages = state.messages.clone();
            if !messages
                .into_iter()
                .any(|message| state.deliver(message, rules))
            {
                return Err("a process waits for ever");
            }
        }
    }
    Err("a takeover never ends")
}

pub fn fingerprint(state: &State) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.hash(&mut hasher);
    hasher.finish()
}

pub struct Broken {
    pub what: &'static str,
    pub events: Vec<Event>,
}

/// Every state that can be reached from `start`, breadth first. Returns their number, or the
/// shortest way to a state that breaks a promise.
pub fn explore(start: State, rules: Rules) -> Result<usize, Broken> {
    let mut seen = HashSet::from([fingerprint(&start)]);
    let mut came: Vec<(u32, Event)> = vec![(0, ("the start", None))];
    let mut level = vec![(0, start)];
    while !level.is_empty() {
        let mut next_level = Vec::new();
        for (number, state) in level {
            for (event, next) in state.successors(&rules) {
                if !seen.insert(fingerprint(&next)) {
                    continue;
                }
                let verdict = check(&next).and_then(|()| check_progress(&next, &rules));
                came.push((number, event));
                let mut at = came.len() as u32 - 1;
                if let Err(what) = verdict {
                    let mut events = Vec::new();
                    while at != 0 {
                        let (parent, event) = came[at as usize];
                        events.push(event);
                        at = parent;
                    }
                    events.reverse();
                    return Err(Broken { what, events });
                }
                next_level.push((at, next));
            }
        }
        level = next_level;
    }
    Ok(seen.len())
}
