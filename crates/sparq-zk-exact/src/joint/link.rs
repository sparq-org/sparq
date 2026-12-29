//! Messages between the three computing parties.
use crate::{Error, Result};
use std::sync::mpsc::{channel, Receiver, Sender};

/// One computing party's connection to the other two, numbered 0 to 2.
///
/// The caller supplies confidential and mutually authenticated channels, for
/// example TLS with pinned peer certificates. Anyone who reads two of the
/// three parties' messages may learn private data. `send` must not wait until
/// the peer receives, since all three parties send first in most rounds.
/// `receive` should fail after a time limit.
pub trait Link {
    fn send(&mut self, to: usize, message: Vec<u8>) -> Result<()>;
    fn receive(&mut self, from: usize) -> Result<Vec<u8>>;
}

/// A link between threads of one process, for tests and trials.
pub struct Local {
    out: [Option<Sender<Vec<u8>>>; 3],
    into: [Option<Receiver<Vec<u8>>>; 3],
}

impl Local {
    pub fn trio() -> [Self; 3] {
        let mut links: [Self; 3] = std::array::from_fn(|_| Self {
            out: Default::default(),
            into: Default::default(),
        });
        for from in 0..3 {
            for to in (0..3).filter(|&to| to != from) {
                let (tx, rx) = channel();
                links[from].out[to] = Some(tx);
                links[to].into[from] = Some(rx);
            }
        }
        links
    }
}

impl Link for Local {
    fn send(&mut self, to: usize, message: Vec<u8>) -> Result<()> {
        let out = self.out.get(to).and_then(Option::as_ref);
        out.and_then(|c| c.send(message).ok()).ok_or(Error::Peer)
    }
    fn receive(&mut self, from: usize) -> Result<Vec<u8>> {
        let into = self.into.get(from).and_then(Option::as_ref);
        into.and_then(|c| c.recv().ok()).ok_or(Error::Peer)
    }
}
