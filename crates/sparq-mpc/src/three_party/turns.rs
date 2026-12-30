//! A run on one thread, for places without threads such as a browser tab.
//!
//! A party cannot stop in the middle to let the others work. So the parties take turns, and each
//! starts again from the beginning at every turn, with the same seeds and with all messages that it
//! has received so far. It then sends the same messages as before, and some more. The last turn of a
//! party is a run like any other.
//!
//! This costs one run per round and party. It is fine for small tables only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use super::net::Link;
use super::party::{random_seed, Seeds, SEEDS};
use super::{run, share_rows, HolderRows, Outcome, Party, Plan};
use crate::partial::MpcError;

type Messages = Vec<Vec<u64>>;

/// What [`run_in_turns`] returns.
#[derive(Debug, Clone)]
pub struct Turns {
    /// The outcome at each party. The times are those of the last turn, without waiting.
    pub outcomes: [Outcome; 3],
    /// The messages of holder `h` to party `p`, as `inputs[h][p]`. The first one has the plan digest,
    /// the number of the holder and two seeds.
    pub inputs: Vec<[Messages; 3]>,
}

/// Runs a plan with every holder and party in this process, on the calling thread.
///
/// One program knows all secrets here, as in [`super::run_in_process`]. So this shows the protocol
/// and protects nothing.
pub fn run_in_turns(plan: &Plan, holders: &[HolderRows]) -> Result<Turns, MpcError> {
    if holders.len() != plan.holders() {
        return Err(MpcError::Protocol(
            "the plan has another number of holders".into(),
        ));
    }
    // Inside a scope of rayon, a party reads its links one after another without new threads.
    rayon::scope(|_| {
        let shared = holders
            .iter()
            .enumerate()
            .map(|(h, rows)| share(plan, h, rows))
            .collect::<Result<Vec<_>, _>>()?;
        let outcomes = take_turns(plan, &shared)?;
        Ok(Turns {
            outcomes,
            inputs: shared,
        })
    })
}

/// The messages of holder `h` to each party. A holder never waits for one.
pub(super) fn share(plan: &Plan, h: usize, rows: &HolderRows) -> Result<[Messages; 3], MpcError> {
    let waiting = Arc::default();
    let [a, b, c] = std::array::from_fn(|_| Link::kept(vec![], &waiting));
    let (mut links, sent) = ([a.0, b.0, c.0], [a.1, b.1, c.1]);
    share_rows(plan, h, rows, &mut links)?;
    drop(links);
    Ok(sent.map(|sent| sent.into_iter().collect()))
}

pub(super) fn take_turns(plan: &Plan, shared: &[[Messages; 3]]) -> Result<[Outcome; 3], MpcError> {
    let digest = plan.digest();
    let mut seeds = [[[0; 4]; SEEDS]; 3];
    for seed in seeds.as_flattened_mut() {
        *seed = random_seed()?;
    }
    // What each party has sent to the next one and to the previous one.
    let mut sent: [[Messages; 2]; 3] = Default::default();
    let mut outcomes = [const { None }; 3];
    loop {
        let mut moved = false;
        for id in 0..3 {
            if outcomes[id].is_some() {
                continue;
            }
            let waiting = Arc::new(AtomicBool::new(false));
            let link = |messages: &Messages| Link::kept(messages.clone(), &waiting);
            let (next, to_next) = link(&sent[(id + 1) % 3][1]);
            let (previous, to_previous) = link(&sent[(id + 2) % 3][0]);
            let mut links: Vec<Link> = shared.iter().map(|to| link(&to[id]).0).collect();
            let drawn = Seeds::Drawn(seeds[id].into_iter());
            let outcome = Party::connect_with(id, next, previous, digest, drawn)
                .and_then(|mut party| run(&mut party, plan, &mut links));
            for (old, new) in sent[id].iter_mut().zip([to_next, to_previous]) {
                moved |= extend(old, new)?;
            }
            match outcome {
                Ok(outcome) => {
                    outcomes[id] = Some(outcome);
                    moved = true;
                }
                Err(_) if waiting.load(Ordering::Relaxed) => {}
                Err(error) => return Err(error),
            }
        }
        outcomes = match outcomes {
            [Some(a), Some(b), Some(c)] if a.answer == b.answer && b.answer == c.answer => {
                return Ok([a, b, c]);
            }
            [Some(_), Some(_), Some(_)] => {
                return Err(MpcError::Protocol(
                    "the parties got different answers".into(),
                ));
            }
            unfinished => unfinished,
        };
        if !moved {
            return Err(MpcError::Protocol(
                "every party waits for another one".into(),
            ));
        }
    }
}

/// Keeps what a party sent in this turn. Returns whether that is more than before. Another message
/// in the place of an old one would use the same mask twice.
pub(super) fn extend(old: &mut Messages, new: Receiver<Vec<u64>>) -> Result<bool, MpcError> {
    let new: Messages = new.into_iter().collect();
    if !new.starts_with(old) {
        return Err(MpcError::Protocol(
            "a party sent something else in its next turn".into(),
        ));
    }
    let more = new.len() > old.len();
    *old = new;
    Ok(more)
}
