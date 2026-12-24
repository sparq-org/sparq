//! The TCP listener: one thread per connection, frames behind a 4-byte length.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sparq_e2ee_ng::broker_protocol::{ErrorCode, FrameBuffer, Request, Response, WireLimits};

use crate::broker::{Broker, ConnectionId};
use crate::memory::lock;

/// How a [`Server`] treats slow and silent clients.
///
/// One client may hold every connection the broker allows: the server does not
/// limit connections per address. A proxy in front of it can.
#[derive(Debug, Clone, Copy)]
pub struct ServerConfig {
    /// A connection that has not completed a `Hello` within this time is closed,
    /// whatever else it sent.
    pub handshake_timeout: Duration,
    /// A connection that completes no frame for this long is closed. Subscribers
    /// keep theirs open with any request, such as a pin status.
    pub idle_timeout: Duration,
    /// A client that does not take one frame within this time is disconnected.
    pub write_timeout: Duration,
    /// How long an announcement may wait before it is sent to a quiet subscriber.
    pub poll_interval: Duration,
    /// Most bytes of unsent answers with blocks, over all connections together,
    /// but at least one message. A request for blocks waits until a whole message
    /// fits, for `write_timeout` at most; then its connection is closed.
    ///
    /// This bounds what clients that do not read can cost. Every connection can
    /// hold one more message without blocks in either direction, of up to
    /// [`WireLimits::max_blockless_bytes`], and one that may publish can hold one
    /// incoming message of any allowed size.
    pub max_unsent_bytes: u64,
    /// Time between retention passes.
    pub gc_interval: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            write_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(100),
            max_unsent_bytes: 64 << 20,
            gc_interval: Duration::from_secs(60),
        }
    }
}

/// Serves a [`Broker`] on a TCP listener, without TLS.
#[derive(Debug)]
pub struct Server {
    listener: TcpListener,
    broker: Arc<Mutex<Broker>>,
    cfg: ServerConfig,
}

/// Room for unsent answers that all connections share.
struct Unsent {
    free: Mutex<u64>,
    freed: Condvar,
}

/// Room taken until this is dropped.
struct Room<'a> {
    unsent: &'a Unsent,
    bytes: u64,
}

impl Unsent {
    fn free(&self) -> MutexGuard<'_, u64> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take `bytes`, waiting for them up to `timeout`.
    fn reserve(&self, bytes: u64, timeout: Duration) -> io::Result<Room<'_>> {
        let (mut free, wait) = self
            .freed
            .wait_timeout_while(self.free(), timeout, |free| *free < bytes)
            .unwrap_or_else(PoisonError::into_inner);
        if wait.timed_out() {
            return Err(ErrorKind::TimedOut.into());
        }
        *free -= bytes;
        Ok(Room {
            unsent: self,
            bytes,
        })
    }
}

impl Room<'_> {
    /// Give back all but `bytes`.
    fn shrink_to(&mut self, bytes: u64) {
        let excess = self.bytes.saturating_sub(bytes);
        self.bytes -= excess;
        *self.unsent.free() += excess;
        self.unsent.freed.notify_all();
    }
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.shrink_to(0);
    }
}

/// Whether the answer can contain blocks. Any other is a short one.
fn asks_for_blocks(frame: &[u8], limits: &WireLimits) -> bool {
    // A longer frame is an upload, and not worth reading twice.
    frame.len() as u64 <= limits.max_blockless_bytes()
        && matches!(
            Request::decode(frame, limits.parser_limits()),
            Ok((_, Request::BlocksGet { .. } | Request::CommitGet { .. }))
        )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Server {
    /// Serve `broker` on `listener`.
    pub fn new(listener: TcpListener, broker: Broker, cfg: ServerConfig) -> Self {
        Server {
            listener,
            broker: Arc::new(Mutex::new(broker)),
            cfg,
        }
    }

    /// Accept connections until the process ends. Returns only if the retention
    /// thread cannot be started.
    pub fn run(self) -> io::Result<()> {
        let (broker, every) = (Arc::clone(&self.broker), self.cfg.gc_interval);
        thread::Builder::new()
            .name("retention".into())
            .spawn(move || loop {
                thread::sleep(every);
                if let Err(e) = lock(&broker).collect_garbage(now()) {
                    let _ = writeln!(io::stderr(), "retention pass failed: {e}");
                }
            })?;
        let limits = lock(&self.broker).limits();
        let unsent = Arc::new(Unsent {
            free: Mutex::new(self.cfg.max_unsent_bytes.max(limits.max_message_bytes)),
            freed: Condvar::new(),
        });
        loop {
            let Ok((stream, _)) = self.listener.accept() else {
                // Out of file descriptors, most likely: let connections end.
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let Some(id) = lock(&self.broker).connect(now()) else {
                continue;
            };
            let (broker, cfg) = (Arc::clone(&self.broker), self.cfg);
            let unsent = Arc::clone(&unsent);
            let spawned = thread::Builder::new().spawn(move || {
                // Either side ending the connection is ordinary.
                let _ = serve(&broker, id, stream, &cfg, &unsent);
                lock(&broker).disconnect(id);
            });
            if spawned.is_err() {
                lock(&self.broker).disconnect(id);
            }
        }
    }
}

fn serve(
    broker: &Mutex<Broker>,
    id: ConnectionId,
    mut stream: TcpStream,
    cfg: &ServerConfig,
    unsent: &Unsent,
) -> io::Result<()> {
    let limits = lock(broker).limits();
    // A zero timeout is an error; it would mean waiting for ever.
    let tick = cfg.poll_interval.max(Duration::from_millis(1));
    stream.set_read_timeout(Some(tick))?;
    stream.set_write_timeout(Some(tick))?;
    stream.set_nodelay(true)?;
    let mut frames = FrameBuffer::default();
    let mut chunk = vec![0; 64 * 1024];
    let connected = Instant::now();
    let mut last_frame = connected;
    loop {
        // Frames are handled before more is read, so at most one frame and one
        // chunk are buffered.
        loop {
            let limit = lock(broker).frame_limit(id);
            let frame = match frames.next_frame(limit) {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(_) => {
                    let e = Response::Error(ErrorCode::LimitExceeded).encode(0);
                    return write_frame(&mut stream, &e, cfg.write_timeout);
                }
            };
            last_frame = Instant::now();
            // The answer's size is known only once it exists, so take room for
            // the largest one first.
            let mut room = None;
            if asks_for_blocks(&frame, &limits) {
                room = Some(unsent.reserve(limits.max_message_bytes, cfg.write_timeout)?);
            }
            let turn = lock(broker).receive(id, now(), &frame);
            drop(frame);
            if let Some(r) = &mut room {
                r.shrink_to(turn.reply.len() as u64);
            }
            write_frame(&mut stream, &turn.reply, cfg.write_timeout)?;
            if turn.close {
                return Ok(());
            }
        }
        // One announcement per turn, so that a busy topic does not keep the
        // connection's own requests waiting.
        let push = lock(broker).poll(id, now());
        let pushed = push.is_some();
        if let Some(p) = push {
            write_frame(&mut stream, &p, cfg.write_timeout)?;
        }
        let idle = last_frame.elapsed() >= cfg.idle_timeout;
        let late = connected.elapsed() >= cfg.handshake_timeout;
        if idle || late && !lock(broker).is_negotiated(id) {
            return Ok(());
        }
        if pushed {
            stream.set_nonblocking(true)?;
        }
        let read = stream.read(&mut chunk);
        if pushed {
            stream.set_nonblocking(false)?;
        }
        match read {
            Ok(0) => return Ok(()),
            Ok(n) => frames.extend(&chunk[..n]),
            Err(e) if is_wait(&e) => {}
            Err(e) => return Err(e),
        }
    }
}

fn is_wait(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Write one frame, giving the client `timeout` for all of it rather than for
/// each part.
fn write_frame(stream: &mut TcpStream, frame: &[u8], timeout: Duration) -> io::Result<()> {
    let prefix = FrameBuffer::prefix(frame).map_err(io::Error::other)?;
    let start = Instant::now();
    // Not joined: that would be a second copy of a large frame.
    for mut rest in [&prefix[..], frame] {
        while !rest.is_empty() {
            match stream.write(rest) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => rest = &rest[n..],
                Err(e) if is_wait(&e) => {}
                Err(e) => return Err(e),
            }
            if !rest.is_empty() && start.elapsed() >= timeout {
                return Err(ErrorKind::TimedOut.into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_shared_waited_for_and_given_back() {
        let unsent = Unsent {
            free: Mutex::new(10),
            freed: Condvar::new(),
        };
        let (short, long) = (Duration::from_millis(20), Duration::from_secs(20));
        let mut first = unsent.reserve(10, short).unwrap();
        let refused = unsent.reserve(1, short).err().unwrap();
        assert_eq!(refused.kind(), ErrorKind::TimedOut);
        first.shrink_to(4);
        let second = unsent.reserve(6, short).unwrap();
        assert!(unsent.reserve(1, short).is_err());
        thread::scope(|s| {
            let waiting = s.spawn(|| unsent.reserve(10, long).map(|r| r.bytes));
            thread::sleep(short);
            let start = Instant::now();
            drop(second);
            drop(first);
            assert_eq!(waiting.join().unwrap().unwrap(), 10);
            assert!(start.elapsed() < long / 2, "woken, not timed out");
        });
        assert_eq!(*unsent.free(), 10);
    }

    #[test]
    fn only_requests_for_blocks_need_room() {
        use sparq_e2ee_ng::ids::TopicId;
        let limits = WireLimits::default();
        let (topic, after) = (TopicId([1; 32]), None);
        let (ids, commits) = (vec![], vec![]);
        for (request, needs) in [
            (Request::BlocksGet { topic, ids }, true),
            (Request::CommitGet { topic, commits }, true),
            (Request::TopicSyncReq { topic, after }, false),
            (Request::hello(), false),
        ] {
            assert_eq!(asks_for_blocks(&request.encode(1), &limits), needs);
        }
        assert!(!asks_for_blocks(b"junk", &limits));
    }
}
