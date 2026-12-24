//! The daemon over TCP.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, Server, ServerConfig};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);

fn serve(cfg: BrokerConfig, server: ServerConfig) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let broker = Broker::new(cfg).unwrap();
    std::thread::spawn(move || Server::new(listener, broker, server).run());
    addr
}

fn dial(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(PATIENCE)).unwrap();
    s
}

fn peer(addr: SocketAddr) -> Peer {
    Peer::new(Box::new(StreamTransport::new(dial(addr), 1 << 24)))
}

/// The server ends the connection; `false` if it does not within [`PATIENCE`].
fn closes(mut s: &TcpStream) -> bool {
    let mut sink = Vec::new();
    match s.read_to_end(&mut sink) {
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
    }
}

#[test]
fn quiet_subscribers_are_told_and_can_fetch() {
    let addr = serve(BrokerConfig::default(), ServerConfig::default());
    let r = Repo::new();
    let mut publisher = peer(addr);
    publisher.open(r.grant(), &r.publisher).unwrap();
    let mut reader = peer(addr);
    reader.ok(r.open());
    reader.ok(r.subscribe(None));
    let roots: Vec<_> = (0..3).map(|i| r.block(&[i])).collect();
    for root in &roots {
        publisher.publish(&r, root);
    }
    for root in &roots {
        // Only reads: no request of the reader triggers this.
        let frame = reader.link.recv().unwrap().unwrap();
        let Incoming::Event { announcement, .. } = reader.client.receive(&frame).unwrap() else {
            panic!()
        };
        assert_eq!(announcement.commit, root.commit_id());
    }
    let mut roots = roots;
    roots.sort_by_key(OpaqueBlock::id);
    let ids: Vec<_> = roots.iter().map(OpaqueBlock::id).collect();
    assert_eq!(reader.fetch(&r, &ids), roots);
}

#[test]
fn silent_and_trickling_clients_are_disconnected() {
    let idle_timeout = Duration::from_millis(300);
    let addr = serve(
        BrokerConfig::default(),
        ServerConfig {
            idle_timeout,
            ..Default::default()
        },
    );
    assert!(closes(&dial(addr)), "sends nothing");
    // Bytes without a complete frame are not activity.
    let mut s = dial(addr);
    let start = Instant::now();
    s.write_all(&100u32.to_be_bytes()).unwrap();
    while s.write_all(&[0]).is_ok() {
        assert!(start.elapsed() < PATIENCE, "still open");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn frames_before_a_hello_do_not_keep_a_connection_open() {
    let handshake_timeout = Duration::from_millis(300);
    let addr = serve(
        BrokerConfig::default(),
        ServerConfig {
            handshake_timeout,
            ..Default::default()
        },
    );
    let mut negotiated = peer(addr);
    let mut s = dial(addr);
    let start = Instant::now();
    while s.write_all(&[0, 0, 0, 1, 0]).is_ok() {
        assert!(start.elapsed() < PATIENCE, "still open");
        std::thread::sleep(Duration::from_millis(50));
    }
    let unknown = Repo::new().open();
    assert_eq!(negotiated.call(unknown), Err(ErrorCode::NotFound));
}

#[test]
fn a_client_that_does_not_read_is_disconnected() {
    let write_timeout = Duration::from_millis(300);
    let addr = serve(
        BrokerConfig::default(),
        ServerConfig {
            write_timeout,
            ..Default::default()
        },
    );
    let r = Repo::new();
    let mut p = peer(addr);
    p.open(r.grant(), &r.publisher).unwrap();
    let big = r.block(&vec![7; 60_000]);
    p.publish(&r, &big);

    let s = dial(addr);
    let mut slow = Peer::new(Box::new(StreamTransport::new(
        s.try_clone().unwrap(),
        1 << 24,
    )));
    slow.ok(r.open());
    let (_, get) = slow.client.request(&r.get(&[big.id()])).unwrap();
    s.set_write_timeout(Some(PATIENCE / 4)).unwrap();
    // Ask again and again, never read. Once the server gives up, writing fails
    // because the connection is gone, not because this end ran out of patience.
    let error = loop {
        if let Err(e) = slow.link.send(&get) {
            break e.kind();
        }
    };
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
    assert!(matches!(error, BrokenPipe | ConnectionReset), "{error:?}");
    p.ok(r.pin(true)); // others are served
}

#[test]
fn an_oversized_frame_is_refused_from_its_length() {
    let addr = serve(BrokerConfig::default(), ServerConfig::default());
    let mut s = dial(addr);
    s.write_all(&u32::MAX.to_be_bytes()).unwrap();
    let mut link = StreamTransport::new(s, 1024);
    let frame = link.recv().unwrap().unwrap();
    let limits = WireLimits::handshake_parser_limits();
    let refused = Response::Error(ErrorCode::LimitExceeded);
    assert_eq!(Response::decode(&frame, limits).unwrap(), (0, refused));
    assert!(closes(link.get_ref()));
}

#[test]
fn connections_over_the_limit_are_closed_at_once() {
    let addr = serve(
        BrokerConfig {
            max_connections: 1,
            ..Default::default()
        },
        Default::default(),
    );
    let first = peer(addr);
    assert!(closes(&dial(addr)));
    drop(first);
    let start = Instant::now();
    while closes_quickly(addr) {
        assert!(start.elapsed() < PATIENCE, "the place is never freed");
    }
}

fn closes_quickly(addr: SocketAddr) -> bool {
    let mut s = dial(addr);
    s.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    !matches!(s.read(&mut [0]), Err(e) if e.kind() != std::io::ErrorKind::ConnectionReset)
}

struct Daemon(Child, SocketAddr);

impl Daemon {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-e2ee-ng-brokerd"))
            .args(["--listen", "127.0.0.1:0", "--quiet"])
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let addr = line
            .trim()
            .strip_prefix("listening ")
            .expect(&line)
            .parse()
            .unwrap();
        Daemon(child, addr)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_killed_daemon_with_a_journal_keeps_what_it_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal");
    let args = ["--journal", journal.to_str().unwrap()];
    let r = Repo::new();
    let root = r.block(b"x");
    let d = Daemon::start(&args);
    let mut p = peer(d.1);
    p.open(r.grant(), &r.publisher).unwrap();
    p.publish(&r, &root);
    p.ok(r.pin(true));
    drop(d); // SIGKILL

    let d = Daemon::start(&args);
    let mut q = peer(d.1);
    q.ok(r.open());
    assert_eq!(q.page(&r, None).events, [r.announce(&root)]);
    assert_eq!(q.fetch(&r, &[root.id()]), [root]);
    let bytes = matches!(
        q.call(r.status()),
        Ok(Response::PinStatus { pinned: true, .. })
    );
    assert!(bytes);
}

#[test]
fn the_daemon_refuses_arguments_it_does_not_understand() {
    for args in [
        &["--lissten", "127.0.0.1:0"][..],
        &["--listen"],
        &["--max-topics", "many"],
        &["--admin-key", "abcd"],
        &["--max-block-bytes", "0"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sparq-e2ee-ng-brokerd"))
            .args(args)
            .output();
        let out = out.unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
}
