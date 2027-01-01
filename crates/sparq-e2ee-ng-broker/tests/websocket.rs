//! The daemon over WebSocket.
#![cfg(feature = "websocket")]

mod common;

use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use common::net::*;
use common::*;
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, Server, ServerConfig};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::frame::coding::{Control, Data, OpCode};
use tungstenite::protocol::frame::FrameHeader;
use tungstenite::{Error, HandshakeError, Message, WebSocket};

const BINARY: OpCode = OpCode::Data(Data::Binary);
const TEXT: OpCode = OpCode::Data(Data::Text);
const CONTINUE: OpCode = OpCode::Data(Data::Continue);
const CLOSE: OpCode = OpCode::Control(Control::Close);
const PING: OpCode = OpCode::Control(Control::Ping);
const PONG: OpCode = OpCode::Control(Control::Pong);

/// One broker on TCP and on WebSocket.
fn serve_both(
    cfg: BrokerConfig,
    server: ServerConfig,
    origins: &[&str],
) -> (SocketAddr, SocketAddr) {
    let [tcp, ws] = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let addrs = (tcp.local_addr().unwrap(), ws.local_addr().unwrap());
    let origins: Vec<_> = origins.iter().map(|o| o.to_string()).collect();
    let server = Server::new(tcp, Broker::new(cfg).unwrap(), server).with_websocket(ws, origins);
    std::thread::spawn(move || server.run());
    addrs
}

fn serve_ws(server: ServerConfig) -> SocketAddr {
    serve_both(BrokerConfig::default(), server, &[]).1
}

/// Connect as a page of `origins` would. The error is the HTTP status.
fn upgrade(addr: SocketAddr, origins: &[&str]) -> Result<WebSocket<TcpStream>, u16> {
    let mut request = format!("ws://{addr}/").into_client_request().unwrap();
    for o in origins {
        let o = HeaderValue::from_str(o).unwrap();
        request.headers_mut().append("origin", o);
    }
    match tungstenite::client(request, dial(addr)) {
        Ok((ws, _)) => Ok(ws),
        Err(HandshakeError::Failure(Error::Http(r))) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

struct Transport(WebSocket<TcpStream>);

impl BrokerTransport for Transport {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        match self.0.send(Message::Binary(frame.to_vec().into())) {
            Err(Error::Io(e)) => Err(e),
            sent => sent.map_err(io::Error::other),
        }
    }
    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        match self.0.read() {
            Ok(Message::Binary(frame)) => Ok(Some(frame.into())),
            Err(Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => Ok(None),
            other => Err(io::Error::other(format!("{other:?}"))),
        }
    }
}

fn ws(addr: SocketAddr) -> Link {
    let ws = upgrade(addr, &[]).unwrap();
    let socket = ws.get_ref().try_clone().unwrap();
    (socket, Box::new(Transport(ws)))
}

/// An upgraded connection on which a test writes its own bytes.
struct Raw(TcpStream);

impl Raw {
    fn new(addr: SocketAddr) -> Self {
        Raw(ws(addr).0)
    }

    /// The next frame of the server.
    fn read(&mut self) -> (OpCode, Vec<u8>) {
        let mut head = [0; 10];
        self.0.read_exact(&mut head[..2]).unwrap();
        let more = match head[1] {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        self.0.read_exact(&mut head[2..2 + more]).unwrap();
        let mut head = io::Cursor::new(&head[..2 + more]);
        let (header, len) = FrameHeader::parse(&mut head).unwrap().unwrap();
        assert!(header.is_final && header.mask.is_none(), "{header:?}");
        let mut payload = vec![0; len as usize];
        self.0.read_exact(&mut payload).unwrap();
        (header.opcode, payload)
    }

    /// The server's close frame, after which nothing follows.
    fn close_code(&mut self) -> u16 {
        let (opcode, code) = self.read();
        assert_eq!(opcode, CLOSE);
        assert!(closes(&self.0));
        u16::from_be_bytes(code.try_into().unwrap())
    }
}

/// A client's frame with a declared length of `len`, whatever `payload` has.
fn declared(opcode: OpCode, is_final: bool, payload: &[u8], len: u64) -> Vec<u8> {
    let mask = [0x11, 0x22, 0x44, 0x88];
    let header = FrameHeader {
        is_final,
        opcode,
        mask: Some(mask),
        ..Default::default()
    };
    let mut out = Vec::new();
    header.format(len, &mut out).unwrap();
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

fn frame(opcode: OpCode, is_final: bool, payload: &[u8]) -> Vec<u8> {
    declared(opcode, is_final, payload, payload.len() as u64)
}

fn hello() -> Vec<u8> {
    BrokerClient::new(1 << 24).hello().1
}

fn is_hello_ack(frame: &[u8]) -> bool {
    let limits = WireLimits::handshake_parser_limits();
    matches!(
        Response::decode(frame, limits),
        Ok((_, Response::HelloAck(_)))
    )
}

#[test]
fn clients_on_both_listeners_share_one_broker() {
    let (tcp_addr, ws_addr) = serve_both(Default::default(), Default::default(), &[]);
    let r = Repo::new();
    let mut publisher = Peer::new(ws(ws_addr).1);
    publisher.open(r.grant(), &r.publisher).unwrap();
    let mut readers = [peer(tcp_addr), Peer::new(ws(ws_addr).1)];
    for reader in &mut readers {
        reader.ok(r.open());
        reader.ok(r.subscribe(None));
    }
    // The payload lengths of WebSocket have three formats; these need the last.
    let mut roots: Vec<_> = (0..3).map(|i| r.block(&vec![i; 100_000])).collect();
    for root in &roots {
        publisher.publish(&r, root);
    }
    let told: Vec<_> = roots.iter().map(OpaqueBlock::commit_id).collect();
    roots.sort_by_key(OpaqueBlock::id);
    let ids: Vec<_> = roots.iter().map(OpaqueBlock::id).collect();
    for reader in &mut readers {
        // Only reads: no request of the reader triggers these.
        for commit in &told {
            let frame = reader.link.recv().unwrap().unwrap();
            let Incoming::Event { announcement, .. } = reader.client.receive(&frame).unwrap()
            else {
                panic!()
            };
            assert_eq!(announcement.commit, *commit);
        }
        assert_eq!(reader.fetch(&r, &ids), roots);
    }
}

#[test]
fn only_pages_of_allowed_origins_may_connect() {
    let (app, other) = ("https://app.example", "https://other.example");
    let port = "http://localhost:8080";
    let serve = |origins: &[&str]| serve_both(Default::default(), Default::default(), origins).1;

    let addr = serve(&[app, port]);
    for allowed in [&[][..], &[app], &[port], &[app, port]] {
        assert!(upgrade(addr, allowed).is_ok(), "{allowed:?}");
    }
    for refused in [
        &[other][..],
        &[app, other],
        &[other, app],
        &["null"],
        &[""],
        &["https://app.example.evil.example"],
        &["http://app.example"],
        &["http://localhost"],
        &["*"],
    ] {
        assert_eq!(upgrade(addr, refused).err(), Some(403), "{refused:?}");
    }

    let addr = serve(&[]);
    assert!(upgrade(addr, &[]).is_ok());
    assert_eq!(upgrade(addr, &[app]).err(), Some(403));

    let addr = serve(&["*"]);
    assert!(upgrade(addr, &[app]).is_ok());
    assert!(upgrade(addr, &["null"]).is_ok());
}

#[test]
fn a_message_may_come_in_any_pieces() {
    let mut s = Raw::new(serve_ws(Default::default()));
    let hello = hello();
    let mut bytes = frame(PONG, true, b"not asked for");
    bytes.extend(frame(BINARY, false, &hello[..3]));
    bytes.extend(frame(PING, true, b"early"));
    bytes.extend(frame(CONTINUE, false, &[]));
    bytes.extend(frame(CONTINUE, false, &hello[3..10]));
    bytes.extend(frame(PING, true, &[7; 125]));
    bytes.extend(frame(CONTINUE, true, &hello[10..]));

    // All at once: the later ping is enough to answer.
    s.0.write_all(&bytes).unwrap();
    assert_eq!(s.read(), (PONG, vec![7; 125]));
    let (opcode, ack) = s.read();
    assert!(opcode == BINARY && is_hello_ack(&ack));

    // Byte by byte, on a new connection, and then two messages in one piece.
    let mut s = Raw::new(serve_ws(Default::default()));
    for b in &bytes {
        s.0.write_all(&[*b]).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.read(), (PONG, b"early".to_vec()));
    assert_eq!(s.read(), (PONG, vec![7; 125]));
    let mut client = BrokerClient::new(1 << 24);
    client.hello();
    client.receive(&s.read().1).unwrap();
    let mut open = || {
        let (_, request) = client.request(&Repo::new().open()).unwrap();
        frame(BINARY, true, &request)
    };
    // The first ends in the same piece as the next frame begins.
    let first = open();
    let all = [first.clone(), frame(PING, true, b"x"), open()].concat();
    let (piece, rest) = all.split_at(first.len() + 1);
    s.0.write_all(piece).unwrap();
    let not_found = |id| (BINARY, Response::Error(ErrorCode::NotFound).encode(id));
    assert_eq!(s.read(), not_found(2));
    s.0.write_all(rest).unwrap();
    assert_eq!(s.read(), (PONG, b"x".to_vec()));
    assert_eq!(s.read(), not_found(3));
}

#[test]
fn a_client_that_breaks_the_protocol_is_told_and_disconnected() {
    const PROTOCOL: u16 = 1002;
    let addr = serve_ws(ServerConfig {
        handshake_timeout: 2 * PATIENCE, // not for having said nothing else
        ..Default::default()
    });
    let with = |byte: usize, or: u8| {
        let mut f = frame(BINARY, true, &hello());
        f[byte] |= or;
        f
    };
    let mut unmasked = frame(BINARY, true, &hello());
    unmasked[1] &= 0x7f;
    let nested = [frame(BINARY, false, &[]), frame(BINARY, true, &[])].concat();
    for (what, bytes, code) in [
        ("closes", frame(CLOSE, true, &1000u16.to_be_bytes()), 1000),
        ("closes without a code", frame(CLOSE, true, &[]), 1000),
        ("text", frame(TEXT, true, b"{}"), 1003),
        ("no mask", unmasked, PROTOCOL),
        ("first reserved bit", with(0, 0x40), PROTOCOL),
        ("second reserved bit", with(0, 0x20), PROTOCOL),
        ("third reserved bit", with(0, 0x10), PROTOCOL),
        ("reserved data frame", with(0, 0x03), PROTOCOL),
        ("reserved control frame", with(0, 0x0b), PROTOCOL),
        ("nothing to continue", frame(CONTINUE, true, b"x"), PROTOCOL),
        ("a message inside another", nested, PROTOCOL),
        ("ping in parts", frame(PING, false, b"x"), PROTOCOL),
        ("long ping", frame(PING, true, &[0; 126]), PROTOCOL),
    ] {
        let mut s = Raw::new(addr);
        s.0.write_all(&bytes).unwrap();
        assert_eq!(s.close_code(), code, "{what}");
    }
}

#[test]
fn an_oversized_message_is_refused_from_its_declared_length() {
    let addr = serve_ws(Default::default());
    // What is allowed before a Hello, exactly.
    let mut s = Raw::new(addr);
    let parts = [
        frame(BINARY, false, &[0; 96]),
        frame(CONTINUE, true, &[0; 4000]),
    ];
    s.0.write_all(&parts.concat()).unwrap();
    let refused = Response::Error(ErrorCode::LimitExceeded).encode(0);
    let (opcode, answer) = s.read();
    assert!(opcode == BINARY && answer != refused);

    let part = frame(BINARY, false, &[0; 96]);
    for bytes in [
        declared(BINARY, true, &[], 4097),
        declared(BINARY, false, &[], 1 << 40),
        [part.clone(), declared(CONTINUE, true, &[], 4001)].concat(),
        [part, declared(CONTINUE, true, &[], u64::MAX >> 1)].concat(),
    ] {
        let mut s = Raw::new(addr);
        s.0.write_all(&bytes).unwrap();
        assert_eq!(s.read(), (BINARY, refused.clone()));
        assert_eq!(s.close_code(), 1009);
    }
}

#[test]
fn nothing_but_whole_messages_keeps_a_connection_open() {
    let short = Duration::from_millis(300);
    // Never upgraded, or never negotiated.
    let addr = serve_ws(ServerConfig {
        handshake_timeout: short,
        ..Default::default()
    });
    let mut negotiated = Peer::new(ws(addr).1);
    let start = Instant::now();
    assert!(closes(&dial(addr)), "sends nothing");
    assert!(closes(&Raw::new(addr).0), "sends no Hello");
    // Each of these arrives sooner than the server gives up reading.
    let outlasts = |mut s: TcpStream, first: &[u8], bytes: &[u8]| {
        s.write_all(first).unwrap();
        while s.write_all(bytes).is_ok() {
            if start.elapsed() > PATIENCE {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    assert!(!outlasts(dial(addr), b"GET / HTTP/1.1\r\nX: ", b"x"));
    let unknown = frame(BINARY, true, &[0]);
    assert!(!outlasts(Raw::new(addr).0, &[], &unknown));
    let unknown = Repo::new().open();
    assert_eq!(negotiated.call(unknown), Err(ErrorCode::NotFound));

    // Idle.
    let addr = serve_ws(ServerConfig {
        idle_timeout: short,
        ..Default::default()
    });
    let start_part = frame(BINARY, false, &[]);
    let part = frame(CONTINUE, false, &[]);
    assert!(!outlasts(Raw::new(addr).0, &start_part, &part));
    assert!(!outlasts(Raw::new(addr).0, &[], &frame(PING, true, &[])));
}

#[test]
fn a_client_that_does_not_read_is_disconnected() {
    let addr = serve_ws(ServerConfig {
        write_timeout: Duration::from_millis(300),
        ..Default::default()
    });
    check_deaf_client(|| ws(addr));
}

#[test]
fn both_listeners_share_the_connection_limit() {
    let cfg = BrokerConfig {
        max_connections: 1,
        ..Default::default()
    };
    let (tcp_addr, ws_addr) = serve_both(cfg, Default::default(), &[]);
    let first = peer(tcp_addr);
    assert!(closes(&dial(ws_addr)));
    drop(first);
    let start = Instant::now();
    let second = loop {
        let request = format!("ws://{ws_addr}/").into_client_request().unwrap();
        if let Ok((ws, _)) = tungstenite::client(request, dial(ws_addr)) {
            break ws;
        }
        assert!(start.elapsed() < PATIENCE, "the place is never freed");
    };
    assert!(closes(&dial(tcp_addr)));
    drop(second);
}

#[cfg(target_os = "linux")]
#[test]
fn many_clients_that_do_not_read_share_one_bound() {
    let args = [DEAF_ARGS, &["--listen-ws", "127.0.0.1:0"]].concat();
    let d = Daemon::start(&args);
    let addr = d.ws.unwrap();
    check_deaf_clients(&d, || ws(addr));
}

#[test]
fn the_daemon_lets_the_named_origins_in() {
    let app = "https://app.example";
    let d = Daemon::start(&["--listen-ws", "127.0.0.1:0", "--allow-origin", app]);
    let addr = d.ws.unwrap();
    assert!(upgrade(addr, &[app]).is_ok());
    assert_eq!(upgrade(addr, &["https://other.example"]).err(), Some(403));

    let listen = ["--listen-ws", "127.0.0.1:0", "--allow-origin"];
    for args in [
        &["--listen-ws"][..],
        &["--listen-ws", "nowhere"],
        &["--allow-origin", app],
        &[&listen[..], &["app.example"]].concat(),
        &[&listen[..], &["https://app.example/"]].concat(),
        &[&listen[..], &["https://App.example"]].concat(),
        &[&listen[..], &["https://"]].concat(),
        &[&listen[..], &["https://*"]].concat(),
    ] {
        check_refused(args);
    }
}
