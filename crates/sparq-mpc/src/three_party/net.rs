//! Links between two programs: ordered messages of 64-bit words, over TCP or inside a process.
//!
//! A message starts with its length, so a receiver notices when the two sides disagree about the
//! next step. Sending never waits for the other side: a thread owns the writing half.
//!
//! The links are plain. A deployment has to run them inside a private, authenticated channel.

use std::io::{BufReader, BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::partial::MpcError;

enum Incoming {
    Tcp(BufReader<TcpStream>),
    Local(Receiver<Vec<u64>>),
    /// The messages of a party that takes turns with the others, see [`super::turns`].
    Kept {
        messages: std::vec::IntoIter<Vec<u64>>,
        /// Set when the party needs a message that is not there yet.
        waiting: Arc<AtomicBool>,
    },
}

/// One end of a link.
pub struct Link {
    out: Option<Sender<Vec<u64>>>,
    writer: Option<JoinHandle<std::io::Result<()>>>,
    incoming: Incoming,
    sent_bytes: u64,
    received_bytes: u64,
}

fn closed(what: impl std::fmt::Display) -> MpcError {
    MpcError::Protocol(format!("a link to another program failed: {what}"))
}

impl Link {
    /// A link over a connected TCP stream.
    pub fn tcp(stream: TcpStream) -> Result<Link, MpcError> {
        stream.set_nodelay(true).map_err(closed)?;
        let reading = stream.try_clone().map_err(closed)?;
        let (out, queue) = channel::<Vec<u64>>();
        let writer = std::thread::spawn(move || {
            let mut stream = BufWriter::with_capacity(1 << 16, stream);
            let mut bytes = Vec::with_capacity(1 << 16);
            for message in queue {
                stream.write_all(&(message.len() as u64).to_le_bytes())?;
                for part in message.chunks(1 << 13) {
                    bytes.clear();
                    bytes.extend(part.iter().flat_map(|w| w.to_le_bytes()));
                    stream.write_all(&bytes)?;
                }
                stream.flush()?;
            }
            Ok(())
        });
        Ok(Link {
            out: Some(out),
            writer: Some(writer),
            incoming: Incoming::Tcp(BufReader::with_capacity(1 << 16, reading)),
            sent_bytes: 0,
            received_bytes: 0,
        })
    }

    /// The two ends of a link inside this process.
    pub fn pair() -> (Link, Link) {
        let (to_b, from_a) = channel();
        let (to_a, from_b) = channel();
        let end = |out, incoming| Link {
            out: Some(out),
            writer: None,
            incoming: Incoming::Local(incoming),
            sent_bytes: 0,
            received_bytes: 0,
        };
        (end(to_b, from_b), end(to_a, from_a))
    }

    /// A link that first reads `messages` and then sets `waiting`, and what is sent to it.
    pub(super) fn kept(
        messages: Vec<Vec<u64>>,
        waiting: &Arc<AtomicBool>,
    ) -> (Link, Receiver<Vec<u64>>) {
        let (out, sent) = channel();
        let link = Link {
            out: Some(out),
            writer: None,
            incoming: Incoming::Kept {
                messages: messages.into_iter(),
                waiting: waiting.clone(),
            },
            sent_bytes: 0,
            received_bytes: 0,
        };
        (link, sent)
    }

    /// Queues a message.
    pub(crate) fn send(&mut self, message: Vec<u64>) -> Result<(), MpcError> {
        self.sent_bytes += 8 + 8 * message.len() as u64;
        let out = self
            .out
            .as_ref()
            .expect("the queue is open until the link is dropped");
        out.send(message)
            .map_err(|_| closed("the other side has gone"))
    }

    /// Waits for the next message, which must have `len` words.
    pub(crate) fn receive(&mut self, len: usize) -> Result<Vec<u64>, MpcError> {
        let message = match &mut self.incoming {
            Incoming::Local(queue) => queue.recv().map_err(closed)?,
            Incoming::Kept { messages, waiting } => messages.next().ok_or_else(|| {
                waiting.store(true, Ordering::Relaxed);
                closed("the message is not there yet")
            })?,
            Incoming::Tcp(stream) => {
                let mut word = [0; 8];
                stream.read_exact(&mut word).map_err(closed)?;
                let announced = u64::from_le_bytes(word);
                if announced != len as u64 {
                    return Err(wrong_length(announced, len));
                }
                let mut message = Vec::new();
                message.try_reserve_exact(len).map_err(|e| {
                    MpcError::Protocol(format!("cannot allocate a message of {len} words: {e}"))
                })?;
                let mut bytes = vec![0; 1 << 16];
                while message.len() < len {
                    let part = &mut bytes[..(8 * (len - message.len())).min(1 << 16)];
                    stream.read_exact(part).map_err(closed)?;
                    message.extend(
                        part.chunks_exact(8)
                            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes"))),
                    );
                }
                message
            }
        };
        if message.len() != len {
            return Err(wrong_length(message.len() as u64, len));
        }
        self.received_bytes += 8 + 8 * len as u64;
        Ok(message)
    }

    /// The sending half of a link inside this process. The link can only receive after this.
    #[cfg(test)]
    pub(crate) fn take_sender(&mut self) -> Sender<Vec<u64>> {
        self.out
            .take()
            .expect("the queue is open until the link is dropped")
    }

    /// The next message of a link inside this process, or `None` after the last one.
    #[cfg(test)]
    pub(crate) fn receive_any(&mut self) -> Option<Vec<u64>> {
        match &mut self.incoming {
            Incoming::Local(queue) => queue.recv().ok(),
            Incoming::Tcp(_) | Incoming::Kept { .. } => unreachable!("not used in tests"),
        }
    }

    /// Bytes given to this link so far, with the length of each message.
    pub fn sent_bytes(&self) -> u64 {
        self.sent_bytes
    }

    /// Bytes taken from this link so far, with the length of each message.
    pub fn received_bytes(&self) -> u64 {
        self.received_bytes
    }

    /// Waits until everything has been written.
    pub fn finish(mut self) -> Result<(), MpcError> {
        self.close().map_or(Ok(()), |r| r.map_err(closed))
    }

    fn close(&mut self) -> Option<std::io::Result<()>> {
        drop(self.out.take());
        self.writer.take().map(|w| {
            w.join()
                .unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into()))
        })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Does `task` for every item, each on its own thread, and returns the results in order. If some
/// fail, returns the error of the first of them, after all have ended.
///
/// Reading several links takes this: a link that nobody reads stalls as soon as the buffers of the
/// system are full, also while another link has nothing to send.
///
/// On a worker thread of rayon the tasks run one after another. Otherwise they could wait for a free
/// worker while this one waits for them.
pub(crate) fn at_the_same_time<I: Send, T: Send>(
    items: impl IntoIterator<Item = I>,
    task: impl Fn(I) -> Result<T, MpcError> + Sync,
) -> Result<Vec<T>, MpcError> {
    if rayon::current_thread_index().is_some() {
        return items.into_iter().map(task).collect();
    }
    let task = &task;
    let results: Vec<Result<T, MpcError>> = std::thread::scope(|scope| {
        let mut items = items.into_iter();
        // The first item needs no thread of its own.
        let Some(first) = items.next() else {
            return vec![];
        };
        let others: Vec<_> = items
            .map(|item| std::thread::Builder::new().spawn_scoped(scope, move || task(item)))
            .collect();
        let others = others.into_iter();
        std::iter::once(task(first))
            .chain(others.map(|thread| {
                thread
                    .map_err(closed)?
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }))
            .collect()
    });
    results.into_iter().collect()
}

/// Whether a deadline, if there is one, is over.
fn passed(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() > deadline)
}

/// The first word on a connection says who calls: a party by its number, holder `h` by `3 + h`.
fn call(address: &str, caller: usize, deadline: Option<Instant>) -> Result<Link, MpcError> {
    let stream = loop {
        match TcpStream::connect(address) {
            Ok(stream) => break stream,
            Err(e) if passed(deadline) => return Err(closed(e)),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let mut link = Link::tcp(stream)?;
    link.send(vec![caller as u64])?;
    Ok(link)
}

/// The links of a computing party.
pub struct PartyLinks {
    /// To party `id + 1`.
    pub next: Link,
    /// To party `id − 1`.
    pub previous: Link,
    /// To each holder.
    pub holders: Vec<Link>,
}

/// Connects party `id` over TCP. It listens on `listener` for the party before it and for all
/// holders, and calls the next party at `next`. Fails if the others do not come in `patience`. That is
/// not a strict limit: a caller that sends its number byte by byte, or a system that is slow to
/// refuse a connection, can stretch it. After this there is no limit on how long a holder takes.
///
/// Nothing checks who calls: the network between the programs must take care of that.
pub fn connect_party(
    id: usize,
    listener: &TcpListener,
    next: &str,
    holders: usize,
    patience: Duration,
) -> Result<PartyLinks, MpcError> {
    let deadline = Instant::now().checked_add(patience);
    let next = call(next, id, deadline)?;
    let mut previous = None;
    let mut calls: Vec<Option<Link>> = (0..holders).map(|_| None).collect();
    for _ in 0..holders + 1 {
        let stream = accept(listener, deadline)?;
        // The limit holds for both handles of the connection.
        let limit = deadline.map(|deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            left.max(Duration::from_millis(1))
        });
        stream.set_read_timeout(limit).map_err(closed)?;
        let handle = stream.try_clone().map_err(closed)?;
        let mut link = Link::tcp(stream)?;
        let caller = link.receive(1)?[0];
        handle.set_read_timeout(None).map_err(closed)?;
        let place = match usize::try_from(caller) {
            Ok(caller) if caller == (id + 2) % 3 => Some(&mut previous),
            Ok(caller) if caller >= 3 => calls.get_mut(caller - 3),
            _ => None,
        };
        match place {
            Some(place @ None) => *place = Some(link),
            _ => return Err(MpcError::Protocol("an unexpected program called".into())),
        }
    }
    let previous = previous.expect("every caller was new, so all of them have called");
    let holders = calls.into_iter().map(|c| c.expect("as before")).collect();
    Ok(PartyLinks {
        next,
        previous,
        holders,
    })
}

fn accept(listener: &TcpListener, deadline: Option<Instant>) -> Result<TcpStream, MpcError> {
    listener.set_nonblocking(true).map_err(closed)?;
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if passed(deadline) {
                    return Err(closed("not every program called in time"));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) => return Err(closed(e)),
        }
    };
    listener.set_nonblocking(false).map_err(closed)?;
    stream.set_nonblocking(false).map_err(closed)?;
    Ok(stream)
}

/// Connects holder number `holder` over TCP to the three parties. Fails if one of them cannot be
/// reached in `patience`.
pub fn connect_holder(
    holder: usize,
    parties: [&str; 3],
    patience: Duration,
) -> Result<[Link; 3], MpcError> {
    let deadline = Instant::now().checked_add(patience);
    let [a, b, c] = parties.map(|address| call(address, 3 + holder, deadline));
    Ok([a?, b?, c?])
}

fn wrong_length(got: u64, wanted: usize) -> MpcError {
    MpcError::Protocol(format!(
        "a message has {got} words where the plan has {wanted}: the programs run different plans"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn exchange(mut a: Link, mut b: Link) {
        // Both sides send more than any buffer holds before either reads.
        let big: Vec<u64> = (0..1 << 21).collect();
        a.send(big.clone()).unwrap();
        b.send(big.clone()).unwrap();
        a.send(vec![]).unwrap();
        assert_eq!(b.receive(1 << 21).unwrap(), big);
        assert_eq!(a.receive(1 << 21).unwrap(), big);
        assert_eq!(b.receive(0).unwrap(), Vec::<u64>::new());
        assert_eq!(a.sent_bytes(), 16 + (8 << 21));
        assert_eq!(b.received_bytes(), a.sent_bytes());
        a.send(vec![1, 2, 3]).unwrap();
        assert!(b
            .receive(2)
            .unwrap_err()
            .to_string()
            .contains("different plans"));
        a.finish().unwrap();
    }

    #[test]
    fn messages_arrive_whole_and_in_order() {
        let (a, b) = Link::pair();
        exchange(a, b);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (b, _) = listener.accept().unwrap();
        exchange(Link::tcp(a).unwrap(), Link::tcp(b).unwrap());
    }

    #[test]
    fn the_plan_length_is_checked_before_reserving_the_message() {
        // One word beyond the maximum byte capacity of a vector.
        let words = isize::MAX as usize / 8 + 1;
        let receive = |len| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (receiver, _) = listener.accept().unwrap();
            sender.write_all(&(words as u64).to_le_bytes()).unwrap();
            drop(sender);
            Link::tcp(receiver)
                .unwrap()
                .receive(len)
                .unwrap_err()
                .to_string()
        };
        assert!(receive(1).contains("different plans"));
        let error = receive(words);
        assert!(error.contains(&format!("cannot allocate a message of {words} words")));
    }

    #[test]
    fn a_lost_program_is_an_error() {
        let (mut a, b) = Link::pair();
        drop(b);
        assert!(a.receive(1).is_err());
        assert!(a.send(vec![1]).is_err());
    }
}
