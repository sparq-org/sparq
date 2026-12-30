//! A connection to a broker in the same process.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use sparq_e2ee_ng::broker_protocol::BrokerTransport;

use crate::broker::{Broker, ConnectionId};

/// Lock a broker. Its methods do not panic, and a panic elsewhere while the lock
/// was held leaves it consistent, so poisoning is ignored.
pub(crate) fn lock(broker: &Mutex<Broker>) -> MutexGuard<'_, Broker> {
    broker.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A [`BrokerTransport`] that calls a [`Broker`] directly. Dropping it
/// disconnects.
pub struct MemoryTransport<C> {
    broker: Arc<Mutex<Broker>>,
    id: ConnectionId,
    clock: C,
    replies: VecDeque<Vec<u8>>,
    closed: bool,
}

impl<C: FnMut() -> u64> MemoryTransport<C> {
    /// Connect. `clock` returns the current unix second. Fails when the broker
    /// has no free connection.
    pub fn connect(broker: Arc<Mutex<Broker>>, mut clock: C) -> io::Result<Self> {
        let id = lock(&broker)
            .connect(clock())
            .ok_or(ErrorKind::ConnectionRefused)?;
        Ok(MemoryTransport {
            broker,
            id,
            clock,
            replies: VecDeque::new(),
            closed: false,
        })
    }
}

impl<C: FnMut() -> u64> BrokerTransport for MemoryTransport<C> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.closed {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let turn = lock(&self.broker).receive(self.id, (self.clock)(), frame);
        self.replies.push_back(turn.reply);
        self.closed = turn.close;
        Ok(())
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        if let Some(r) = self.replies.pop_front() {
            return Ok(Some(r));
        }
        if self.closed {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(lock(&self.broker).poll(self.id, (self.clock)()))
    }
}

impl<C> Drop for MemoryTransport<C> {
    fn drop(&mut self) {
        lock(&self.broker).disconnect(self.id);
    }
}
