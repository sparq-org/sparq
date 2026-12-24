//! The TCP listener: one thread per connection, frames behind a 4-byte length.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sparq_e2ee_ng::broker_protocol::{ErrorCode, FrameBuffer, Response};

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
            let spawned = thread::Builder::new().spawn(move || {
                // Either side ending the connection is ordinary.
                let _ = serve(&broker, id, stream, &cfg);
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
) -> io::Result<()> {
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
            let turn = lock(broker).receive(id, now(), &frame);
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
    let bytes = [&prefix, frame].concat();
    let start = Instant::now();
    let mut rest = &bytes[..];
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
    Ok(())
}
