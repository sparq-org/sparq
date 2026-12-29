//! One framed connection to a broker.

use std::io::{self, ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// An ordered, message-framed connection to a broker.
///
/// [`super::BrokerClient`] produces and consumes the frames; an implementation
/// only moves them. [`StreamTransport`] does so over a byte stream, and the
/// broker crate has one that calls an in-memory broker directly.
pub trait BrokerTransport {
    /// Hand one frame to the transport.
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;

    /// The next frame from the broker. `None` means that none arrived in the
    /// time this transport waits; an error means that the connection is gone.
    fn recv(&mut self) -> io::Result<Option<Vec<u8>>>;
}

/// Splits a byte stream into frames, each preceded by its 4-byte big-endian
/// length. It buffers only bytes that have arrived: a declared length reserves
/// nothing.
#[derive(Debug, Default)]
pub struct FrameBuffer {
    buf: Vec<u8>,
}

impl FrameBuffer {
    /// Append received bytes.
    pub fn extend(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Whether bytes of an incomplete or unread frame are waiting.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Take the next complete frame. A declared length over `max` is an error as
    /// soon as it is seen; the stream cannot be used after that.
    pub fn next_frame(&mut self, max: u64) -> Result<Option<Vec<u8>>> {
        let Some(prefix) = self.buf.first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*prefix);
        if u64::from(len) > max {
            return Err(Error::LimitExceeded("frame too large"));
        }
        let end = 4 + len as usize;
        if self.buf.len() < end {
            return Ok(None);
        }
        let rest = self.buf.split_off(end);
        let mut frame = std::mem::replace(&mut self.buf, rest);
        frame.drain(..4);
        Ok(Some(frame))
    }

    /// The length prefix for `frame`.
    pub fn prefix(frame: &[u8]) -> Result<[u8; 4]> {
        u32::try_from(frame.len())
            .map(u32::to_be_bytes)
            .map_err(|_| Error::LimitExceeded("frame exceeds the length prefix"))
    }
}

/// Frames over any byte stream, such as a TCP or TLS connection. How long
/// [`BrokerTransport::recv`] waits is the stream's own read timeout, which starts
/// again whenever some bytes arrive; [`Self::with_max_wait`] bounds the total.
#[derive(Debug)]
pub struct StreamTransport<S> {
    stream: S,
    frames: FrameBuffer,
    max_frame: u64,
    max_wait: Option<Duration>,
}

impl<S: Read + Write> StreamTransport<S> {
    /// Wrap a connected stream. `max_frame` bounds what is accepted from the
    /// broker; use the ceiling given to [`super::BrokerClient::new`].
    pub fn new(stream: S, max_frame: u64) -> Self {
        StreamTransport {
            stream,
            frames: FrameBuffer::default(),
            max_frame,
            max_wait: None,
        }
    }

    /// Let [`BrokerTransport::recv`] return `None` after `max_wait`, plus at most
    /// one read, although a frame is arriving slowly. A later call continues with
    /// the same frame.
    pub fn with_max_wait(mut self, max_wait: Duration) -> Self {
        self.max_wait = Some(max_wait);
        self
    }

    /// The wrapped stream.
    pub fn get_ref(&self) -> &S {
        &self.stream
    }
}

impl<S: Read + Write> BrokerTransport for StreamTransport<S> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        let prefix = FrameBuffer::prefix(frame).map_err(io::Error::other)?;
        self.stream.write_all(&prefix)?;
        self.stream.write_all(frame)?;
        self.stream.flush()
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut chunk = [0; 16 * 1024];
        // No clock without a limit: some targets have none.
        let limit = self.max_wait.map(|max| (Instant::now(), max));
        let mut late = false;
        loop {
            if let Some(f) = self
                .frames
                .next_frame(self.max_frame)
                .map_err(io::Error::other)?
            {
                return Ok(Some(f));
            }
            if late {
                return Ok(None);
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.frames.extend(&chunk[..n]);
                    late = limit.is_some_and(|(start, max)| start.elapsed() >= max);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(None)
                }
                Err(e) => return Err(e),
            }
        }
    }
}
