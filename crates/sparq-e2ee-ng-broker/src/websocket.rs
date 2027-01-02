//! WebSocket connections. `tungstenite` does the HTTP upgrade and the frame
//! headers. Messages are put together here, so that a connection holds at most one
//! message of the allowed length and one chunk, as on TCP.

use std::collections::BTreeSet;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::frame::coding::{CloseCode, Control, Data, OpCode};
use tungstenite::protocol::frame::FrameHeader;
use tungstenite::{accept_hdr, HandshakeError};

use crate::broker::ConnectionId;
use crate::server::{
    self, is_wait, read_once, write_parts, Link, MayRead, Received, Shared, CHUNK,
};

/// Origins whose pages may connect; `*` stands for all.
pub(crate) type Origins = BTreeSet<String>;

pub(crate) fn serve(
    shared: &Shared,
    id: ConnectionId,
    mut stream: TcpStream,
    origins: &Origins,
) -> io::Result<()> {
    let (connected, cfg) = (Instant::now(), &shared.cfg);
    upgrade(
        &mut Upgrading {
            stream: &mut stream,
            start: connected,
            timeout: cfg.handshake_timeout,
        },
        origins,
    )?;
    let mut link = WebSocket::new(stream, cfg.write_timeout);
    // After an error, the last frame may have been written in part.
    server::serve(shared, id, connected, &mut link)?;
    let code = u16::from(link.close).to_be_bytes();
    link.send(OpCode::Control(Control::Close), &code, cfg.write_timeout)
}

/// The stream until the upgrade is done, for which there is `timeout` in all.
struct Upgrading<'a> {
    stream: &'a mut TcpStream,
    start: Instant,
    timeout: Duration,
}

impl Upgrading<'_> {
    fn attempt<T>(&mut self, io: impl FnOnce(&mut TcpStream) -> io::Result<T>) -> io::Result<T> {
        if self.start.elapsed() >= self.timeout {
            return Err(ErrorKind::TimedOut.into());
        }
        io(self.stream).map_err(|e| {
            if is_wait(&e) {
                // The only kind after which `tungstenite` can be called again.
                ErrorKind::WouldBlock.into()
            } else {
                e
            }
        })
    }
}

impl Read for Upgrading<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.attempt(|s| s.read(buf))
    }
}

impl Write for Upgrading<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.attempt(|s| s.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.attempt(TcpStream::flush)
    }
}

fn upgrade(stream: &mut Upgrading<'_>, origins: &Origins) -> io::Result<()> {
    #[allow(clippy::result_large_err)] // the callback's type is given
    let check = |request: &Request, response: Response| {
        if may_connect(request, origins) {
            return Ok(response);
        }
        let mut refusal = ErrorResponse::new(Some("origin not allowed\n".into()));
        *refusal.status_mut() = StatusCode::FORBIDDEN;
        Err(refusal)
    };
    let mut result = accept_hdr(stream, check);
    loop {
        match result {
            // Nothing after the request has been read: it would be an error.
            Ok(_) => return Ok(()),
            Err(HandshakeError::Interrupted(unfinished)) => result = unfinished.handshake(),
            Err(HandshakeError::Failure(e)) => return Err(io::Error::other(e)),
        }
    }
}

/// Browsers always name the page's origin. Other clients need not.
fn may_connect(request: &Request, origins: &Origins) -> bool {
    let known = |origin: &str| origins.contains("*") || origins.contains(origin);
    let mut named = request.headers().get_all("origin").iter();
    named.all(|origin| origin.to_str().is_ok_and(known))
}

/// The frame of which `left` bytes are still to come.
struct Part {
    opcode: OpCode,
    last: bool,
    left: u64,
    /// For the next byte first.
    mask: [u8; 4],
}

struct WebSocket {
    stream: TcpStream,
    write_timeout: Duration,
    input: Vec<u8>,
    /// What part of `input` has been read and not used.
    unused: std::ops::Range<usize>,
    part: Option<Part>,
    /// The data frames of a message so far.
    message: Vec<u8>,
    /// More frames of that message must follow.
    fragmented: bool,
    control: Vec<u8>,
    /// The code to close with.
    close: CloseCode,
}

impl WebSocket {
    fn new(stream: TcpStream, write_timeout: Duration) -> Self {
        WebSocket {
            stream,
            write_timeout,
            input: vec![0; CHUNK],
            unused: 0..0,
            part: None,
            message: Vec::new(),
            fragmented: false,
            control: Vec::new(),
            close: CloseCode::Normal,
        }
    }

    fn send(&mut self, opcode: OpCode, payload: &[u8], timeout: Duration) -> io::Result<()> {
        let header = FrameHeader {
            opcode,
            ..Default::default()
        };
        let mut head = Vec::new();
        header
            .format(payload.len() as u64, &mut head)
            .map_err(io::Error::other)?;
        write_parts(&mut self.stream, [&head, payload], timeout)
    }

    fn fail(&mut self, code: CloseCode) -> Received {
        self.close = code;
        match code {
            CloseCode::Size => Received::TooLong,
            _ => Received::Closed,
        }
    }

    /// The next message in the input. A ping is put in `pong`; if there are more,
    /// the last one is enough to answer.
    fn parse(&mut self, limit: u64, pong: &mut Option<Vec<u8>>) -> Received {
        loop {
            let mut part = match self.part.take() {
                Some(part) => part,
                None => match self.next_part(limit) {
                    Ok(Some(part)) => part,
                    Ok(None) => return Received::Nothing,
                    Err(code) => return self.fail(code),
                },
            };
            let n = part.left.min(self.unused.len() as u64) as usize;
            let payload = &mut self.input[self.unused.start..][..n];
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= part.mask[i % 4];
            }
            let is_control = matches!(part.opcode, OpCode::Control(_));
            if is_control {
                self.control.extend_from_slice(payload);
            } else {
                let len = self.message.len() + n;
                if len > self.message.capacity() {
                    // Twice as much each time, but never more than is allowed.
                    let most = usize::try_from(limit).unwrap_or(usize::MAX);
                    let room = (2 * self.message.len()).min(most).max(len);
                    self.message.reserve_exact(room - self.message.len());
                }
                self.message.extend_from_slice(payload);
            }
            self.unused.start += n;
            part.left -= n as u64;
            part.mask.rotate_left(n % 4);
            if part.left > 0 {
                self.part = Some(part);
                return Received::Nothing;
            }
            if !is_control {
                self.fragmented = !part.last;
                if part.last {
                    return Received::Frame(std::mem::take(&mut self.message));
                }
                continue;
            }
            let payload = std::mem::take(&mut self.control);
            match part.opcode {
                OpCode::Control(Control::Close) => return Received::Closed,
                OpCode::Control(Control::Ping) => *pong = Some(payload),
                _ => {}
            }
        }
    }

    /// The header of the next frame, if all of it is there.
    fn next_part(&mut self, limit: u64) -> Result<Option<Part>, CloseCode> {
        let mut input = Cursor::new(&self.input[self.unused.clone()]);
        let parsed = FrameHeader::parse(&mut input).map_err(|_| CloseCode::Protocol)?;
        let Some((header, left)) = parsed else {
            return Ok(None);
        };
        self.unused.start += input.position() as usize;
        // Clients must mask, and nothing was agreed on that would use the other bits.
        let mask = header.mask.ok_or(CloseCode::Protocol)?;
        if header.rsv1 || header.rsv2 || header.rsv3 {
            return Err(CloseCode::Protocol);
        }
        match header.opcode {
            OpCode::Control(Control::Close | Control::Ping | Control::Pong)
                if header.is_final && left <= 125 => {}
            OpCode::Data(Data::Binary) if !self.fragmented => {}
            OpCode::Data(Data::Continue) if self.fragmented => {}
            OpCode::Data(Data::Text) => return Err(CloseCode::Unsupported),
            _ => return Err(CloseCode::Protocol),
        }
        if matches!(header.opcode, OpCode::Data(_)) {
            let room = limit.saturating_sub(self.message.len() as u64);
            if left > room {
                return Err(CloseCode::Size);
            }
        }
        Ok(Some(Part {
            opcode: header.opcode,
            last: header.is_final,
            left,
            mask,
        }))
    }
}

impl Link for WebSocket {
    fn next_frame(&mut self, limit: u64, read: MayRead) -> io::Result<Received> {
        let mut pong = None;
        let mut received = self.parse(limit, &mut pong);
        if matches!(received, Received::Nothing) {
            // What is left is part of a header, so there is room.
            self.input.copy_within(self.unused.clone(), 0);
            self.unused = 0..self.unused.len();
            let free = &mut self.input[self.unused.end..];
            match read_once(&mut self.stream, free, read)? {
                Some(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Some(n) => {
                    self.unused.end += n;
                    received = self.parse(limit, &mut pong);
                }
                None => {}
            }
        }
        if let Some(payload) = pong {
            let pong = OpCode::Control(Control::Pong);
            self.send(pong, &payload, self.write_timeout)?;
        }
        Ok(received)
    }

    fn write_frame(&mut self, frame: &[u8], timeout: Duration) -> io::Result<()> {
        self.send(OpCode::Data(Data::Binary), frame, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A message takes no more room than it may, and is seldom moved while it grows.
    #[test]
    fn a_long_message_grows_in_few_steps() {
        const LEN: usize = 4_000_000;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let sender = std::thread::spawn(move || {
            let header = FrameHeader {
                opcode: OpCode::Data(Data::Binary),
                mask: Some([0; 4]),
                ..Default::default()
            };
            let mut frame = Vec::new();
            header.format(LEN as u64, &mut frame).unwrap();
            frame.resize(frame.len() + LEN, 7);
            client.write_all(&frame).unwrap();
        });
        let mut link = WebSocket::new(stream, Duration::from_secs(20));
        let mut sizes = BTreeSet::new();
        let message = loop {
            match link.next_frame(LEN as u64, MayRead::Wait).unwrap() {
                Received::Frame(message) => break message,
                Received::Nothing => sizes.insert(link.message.capacity()),
                _ => panic!("not refused"),
            };
        };
        sender.join().unwrap();
        assert_eq!(message, vec![7; LEN]);
        assert_eq!(message.capacity(), LEN);
        let steps = LEN.ilog2() as usize;
        assert!(sizes.len() <= steps, "{sizes:?}");
        assert!(sizes.iter().all(|size| *size <= LEN), "{sizes:?}");
    }
}
