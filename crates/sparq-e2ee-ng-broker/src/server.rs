//! The listeners: one thread per connection. On TCP, frames are behind a 4-byte
//! length; `websocket.rs` has the other kind.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sparq_e2ee_ng::broker_protocol::{peek_asks_for_blocks, ErrorCode, FrameBuffer, Response};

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
    ///
    /// The bound is shared, so `max_unsent_bytes / max_message_bytes` connections,
    /// eight by default, hold up every other request for blocks if they ask for
    /// large answers and do not read them. Each does so for up to `write_timeout`
    /// and can then connect again. Only room for one message for every allowed
    /// connection rules this out.
    ///
    /// [`WireLimits::max_blockless_bytes`]: sparq_e2ee_ng::broker_protocol::WireLimits::max_blockless_bytes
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
    #[cfg(feature = "websocket")]
    websocket: Option<(TcpListener, crate::websocket::Origins)>,
    broker: Arc<Mutex<Broker>>,
    cfg: ServerConfig,
}

/// What the connections have in common.
pub(crate) struct Shared {
    broker: Arc<Mutex<Broker>>,
    pub(crate) cfg: ServerConfig,
    unsent: Unsent,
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
            #[cfg(feature = "websocket")]
            websocket: None,
            broker: Arc::new(Mutex::new(broker)),
            cfg,
        }
    }

    /// Serve the same broker over WebSocket on a second listener, for browsers. One
    /// binary message holds one frame, without the length that precedes it on TCP.
    /// All limits hold for both listeners together.
    ///
    /// A browser names the origin of the page that connects, such as
    /// `https://app.example`. It is refused unless `origins` has it, or has `*`.
    /// This keeps other pages from using a broker that only their visitor can
    /// reach. It is no access control: a program can send any origin, or none, and
    /// is served without one.
    #[cfg(feature = "websocket")]
    #[cfg_attr(docsrs, doc(cfg(feature = "websocket")))]
    pub fn with_websocket(
        mut self,
        listener: TcpListener,
        origins: impl IntoIterator<Item = String>,
    ) -> Self {
        self.websocket = Some((listener, origins.into_iter().collect()));
        self
    }

    /// Accept connections until the process ends. Returns only if a thread that it
    /// needs cannot be started.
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
        let shared = Arc::new(Shared {
            broker: self.broker,
            cfg: self.cfg,
            unsent: Unsent {
                free: Mutex::new(self.cfg.max_unsent_bytes.max(limits.max_message_bytes)),
                freed: Condvar::new(),
            },
        });
        #[cfg(feature = "websocket")]
        if let Some((listener, origins)) = self.websocket {
            let (shared, origins) = (Arc::clone(&shared), Arc::new(origins));
            thread::Builder::new()
                .name("websocket".into())
                .spawn(move || {
                    accept(&shared, &listener, move |shared, id, stream| {
                        crate::websocket::serve(shared, id, stream, &origins)
                    })
                })?;
        }
        accept(&shared, &self.listener, |shared, id, stream| {
            let connected = Instant::now();
            serve(shared, id, connected, &mut Tcp::new(stream))
        })
    }
}

/// Give each connection a thread that runs `serve`.
fn accept(
    shared: &Arc<Shared>,
    listener: &TcpListener,
    serve: impl Fn(&Shared, ConnectionId, TcpStream) -> io::Result<()> + Clone + Send + 'static,
) -> ! {
    loop {
        let Ok((stream, _)) = listener.accept() else {
            // Out of file descriptors, most likely: let connections end.
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let Some(id) = lock(&shared.broker).connect(now()) else {
            continue;
        };
        let (mine, serve) = (Arc::clone(shared), serve.clone());
        let spawned = thread::Builder::new().spawn(move || {
            // Either side ending the connection is ordinary.
            let _ = prepare(&stream, &mine.cfg).and_then(|()| serve(&mine, id, stream));
            lock(&mine.broker).disconnect(id);
        });
        if spawned.is_err() {
            lock(&shared.broker).disconnect(id);
        }
    }
}

fn prepare(stream: &TcpStream, cfg: &ServerConfig) -> io::Result<()> {
    // A zero timeout is an error; it would mean waiting for ever.
    let tick = cfg.poll_interval.max(Duration::from_millis(1));
    stream.set_read_timeout(Some(tick))?;
    stream.set_write_timeout(Some(tick))?;
    stream.set_nodelay(true)
}

/// A client's end of one connection.
pub(crate) trait Link {
    /// The next frame, of at most `limit` bytes. Bytes that arrived with an earlier
    /// one come first; only without a whole frame among them does this read, and
    /// then only once.
    fn next_frame(&mut self, limit: u64, read: MayRead) -> io::Result<Received>;

    /// Write one frame, giving the client `timeout` for all of it rather than for
    /// each part.
    fn write_frame(&mut self, frame: &[u8], timeout: Duration) -> io::Result<()>;
}

/// Whether and how [`Link::next_frame`] may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MayRead {
    No,
    /// What is there already.
    Ready,
    /// Wait for bytes, for the stream's read timeout.
    Wait,
}

pub(crate) enum Received {
    Frame(Vec<u8>),
    /// No whole frame yet.
    Nothing,
    /// A frame that is longer than allowed. The connection cannot go on.
    TooLong,
    Closed,
}

/// Read once. `None` if there is nothing, `Some(0)` if the client has closed.
pub(crate) fn read_once(
    stream: &mut TcpStream,
    buf: &mut [u8],
    read: MayRead,
) -> io::Result<Option<usize>> {
    if read == MayRead::No {
        return Ok(None);
    }
    if read == MayRead::Ready {
        stream.set_nonblocking(true)?;
    }
    let got = stream.read(buf);
    if read == MayRead::Ready {
        stream.set_nonblocking(false)?;
    }
    match got {
        Ok(n) => Ok(Some(n)),
        Err(e) if is_wait(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

struct Tcp {
    stream: TcpStream,
    frames: FrameBuffer,
    chunk: Vec<u8>,
}

impl Tcp {
    fn new(stream: TcpStream) -> Self {
        Tcp {
            stream,
            frames: FrameBuffer::default(),
            chunk: vec![0; CHUNK],
        }
    }
}

/// Most bytes read at once.
pub(crate) const CHUNK: usize = 64 * 1024;

impl Link for Tcp {
    fn next_frame(&mut self, limit: u64, mut read: MayRead) -> io::Result<Received> {
        loop {
            match self.frames.next_frame(limit) {
                Ok(Some(f)) => return Ok(Received::Frame(f)),
                Ok(None) => {}
                Err(_) => return Ok(Received::TooLong),
            }
            match read_once(&mut self.stream, &mut self.chunk, read)? {
                Some(0) => return Ok(Received::Closed),
                Some(n) => self.frames.extend(&self.chunk[..n]),
                None => return Ok(Received::Nothing),
            }
            read = MayRead::No;
        }
    }

    fn write_frame(&mut self, frame: &[u8], timeout: Duration) -> io::Result<()> {
        let prefix = FrameBuffer::prefix(frame).map_err(io::Error::other)?;
        // Not joined: that would be a second copy of a large frame.
        write_parts(&mut self.stream, [&prefix, frame], timeout)
    }
}

/// Serve one connection, open since `connected`, until it ends.
pub(crate) fn serve(
    shared: &Shared,
    id: ConnectionId,
    connected: Instant,
    link: &mut impl Link,
) -> io::Result<()> {
    let Shared {
        broker,
        cfg,
        unsent,
    } = shared;
    let limits = lock(broker).limits();
    let mut last_frame = connected;
    let mut read = MayRead::No;
    loop {
        let limit = lock(broker).frame_limit(id);
        match link.next_frame(limit, read)? {
            Received::Frame(frame) => {
                last_frame = Instant::now();
                // The answer's size is known only once it exists, so take room for
                // the largest one first.
                let mut room = None;
                if peek_asks_for_blocks(&frame) {
                    room = Some(unsent.reserve(limits.max_message_bytes, cfg.write_timeout)?);
                }
                let turn = lock(broker).receive(id, now(), &frame);
                drop(frame);
                if let Some(r) = &mut room {
                    r.shrink_to(turn.reply.len() as u64);
                }
                link.write_frame(&turn.reply, cfg.write_timeout)?;
                if turn.close {
                    return Ok(());
                }
                // Frames are handled before more is read, so at most one frame and
                // one chunk are buffered.
                read = MayRead::No;
                continue;
            }
            Received::Nothing => {}
            Received::TooLong => {
                let e = Response::Error(ErrorCode::LimitExceeded).encode(0);
                return link.write_frame(&e, cfg.write_timeout);
            }
            Received::Closed => return Ok(()),
        }
        // One announcement per turn, so that a busy topic does not keep the
        // connection's own requests waiting.
        let push = lock(broker).poll(id, now());
        read = if push.is_some() {
            MayRead::Ready
        } else {
            MayRead::Wait
        };
        if let Some(p) = push {
            link.write_frame(&p, cfg.write_timeout)?;
        }
        let idle = last_frame.elapsed() >= cfg.idle_timeout;
        let late = connected.elapsed() >= cfg.handshake_timeout;
        if idle || late && !lock(broker).is_negotiated(id) {
            return Ok(());
        }
    }
}

pub(crate) fn is_wait(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Write all `parts`, within `timeout` altogether.
pub(crate) fn write_parts(
    stream: &mut TcpStream,
    parts: [&[u8]; 2],
    timeout: Duration,
) -> io::Result<()> {
    let start = Instant::now();
    for mut rest in parts {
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
    fn a_read_waits_only_if_it_may() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut read = |read, timeout| {
            stream.set_read_timeout(Some(timeout)).unwrap();
            let start = Instant::now();
            let got = read_once(&mut stream, &mut [0; 8], read).unwrap();
            (got, start.elapsed())
        };
        let (short, long) = (Duration::from_millis(100), Duration::from_secs(20));
        for may_not_wait in [MayRead::No, MayRead::Ready] {
            let (got, took) = read(may_not_wait, long);
            assert!(got.is_none() && took < long / 2, "{may_not_wait:?}");
        }
        let (got, took) = read(MayRead::Wait, short);
        assert!(got.is_none() && took >= short / 2, "{took:?}");
        client.write_all(b"abc").unwrap();
        assert_eq!(read(MayRead::No, long).0, None);
        assert_eq!(read(MayRead::Wait, long).0, Some(3));
        drop(client);
        assert_eq!(read(MayRead::Wait, long).0, Some(0));
    }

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
}
