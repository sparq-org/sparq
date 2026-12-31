//! Brokers and clients on sockets.

use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::*;
use sparq_e2ee_ng_broker::{Server, ServerConfig};

pub const PATIENCE: Duration = Duration::from_secs(20);

pub fn serve(cfg: BrokerConfig, server: ServerConfig) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let broker = Broker::new(cfg).unwrap();
    std::thread::spawn(move || Server::new(listener, broker, server).run());
    addr
}

pub fn dial(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(PATIENCE)).unwrap();
    s
}

/// A connection, and the socket below it.
pub type Link = (TcpStream, Box<dyn BrokerTransport>);

pub fn tcp(addr: SocketAddr) -> Link {
    let s = dial(addr);
    let transport = StreamTransport::new(s.try_clone().unwrap(), 1 << 24);
    (s, Box::new(transport))
}

pub fn peer(addr: SocketAddr) -> Peer {
    Peer::new(tcp(addr).1)
}

/// The server ends the connection; `false` if it does not within [`PATIENCE`].
pub fn closes(mut s: &TcpStream) -> bool {
    let mut sink = Vec::new();
    match s.read_to_end(&mut sink) {
        Ok(_) => true,
        Err(e) => e.kind() == ErrorKind::ConnectionReset,
    }
}

/// For a server with a short `write_timeout`: a connection that does not read is
/// ended, and others are served.
pub fn check_deaf_client(connect: impl Fn() -> Link) {
    let r = Repo::new();
    let mut p = Peer::new(connect().1);
    p.open(r.grant(), &r.publisher).unwrap();
    let big = r.block(&vec![7; 60_000]);
    p.publish(&r, &big);

    let (s, link) = connect();
    let mut slow = Peer::new(link);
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
    let gone = matches!(error, ErrorKind::BrokenPipe | ErrorKind::ConnectionReset);
    assert!(gone, "{error:?}");
    p.ok(r.pin(true)); // others are served
}

/// A connection that asks for blocks many times and never reads an answer. An
/// extension field of `padding` bytes makes its requests as long as uploads.
#[cfg(target_os = "linux")]
fn deaf((s, link): Link, r: &Repo, ids: &[BlockId], requests: usize, padding: usize) -> TcpStream {
    let mut p = Peer::new(link);
    p.open(r.grant(), &r.publisher).unwrap(); // others may not send long frames
    s.set_write_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    for _ in 0..requests {
        let (_, mut get) = p.client.request(&r.get(ids)).unwrap();
        get[0] += 1; // one more map entry, with key -1
        get.push(0x20);
        get.extend(sparq_e2ee_ng::cbor::enc_bytes(&vec![0; padding]));
        if p.link.send(&get).is_err() {
            break;
        }
    }
    s
}

#[cfg(target_os = "linux")]
pub const DEAF_ARGS: &[&str] = &[
    "--max-unsent-bytes",
    "16000000",
    "--max-ids-per-request",
    "16",
];

/// Connections that do not read cost a daemon with [`DEAF_ARGS`] one shared bound.
/// Without it, each would cost the largest answer.
#[cfg(target_os = "linux")]
pub fn check_deaf_clients(d: &Daemon, connect: impl Fn() -> Link) {
    let limits = WireLimits {
        max_ids_per_request: 16,
        ..Default::default()
    };
    let padding = limits.max_blockless_bytes() as usize;
    let rss = || {
        let status = std::fs::read_to_string(format!("/proc/{}/status", d.child.id())).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        let kib = line.split_whitespace().nth(1).unwrap();
        kib.parse::<u64>().unwrap() * 1024
    };
    let r = Repo::new();
    let mut p = Peer::new(connect().1);
    p.open(r.grant(), &r.publisher).unwrap();
    let blocks: Vec<_> = (0..7).map(|_| r.block(&vec![7; 1_000_000])).collect();
    for b in &blocks {
        p.call(r.put(std::slice::from_ref(b))).unwrap();
    }
    let ids: Vec<_> = blocks.iter().map(OpaqueBlock::id).collect();
    assert_eq!(p.fetch(&r, &ids).len(), 7, "one answer has them all");
    let before = rss();
    let deaf: Vec<_> = (0..40)
        .map(|_| deaf(connect(), &r, &ids, 8, padding))
        .collect();
    let mut most = 0;
    for _ in 0..20 {
        most = most.max(rss());
        std::thread::sleep(Duration::from_millis(50));
    }
    let grown = most.saturating_sub(before);
    // 16 MB for the answers, once and not twice, and a little per connection.
    assert!(grown < 30_000_000, "{grown} bytes for messages");

    // Requests that need no room go on, and blocks can be fetched again once the
    // others are gone.
    let start = Instant::now();
    assert_eq!(p.page(&r, None).block_ids.len(), 7);
    drop(deaf);
    assert_eq!(p.fetch(&r, &ids).len(), 7);
    assert!(start.elapsed() < PATIENCE);
}

pub struct Daemon {
    pub child: Child,
    pub addr: SocketAddr,
    /// With `--listen-ws` among the arguments.
    pub ws: Option<SocketAddr>,
}

/// What the daemon writes to its error output while `use_it` runs.
pub fn said_during(args: &[&str], use_it: impl FnOnce(&Daemon)) -> String {
    let mut d = Daemon::start_with(args, Stdio::piped());
    use_it(&d);
    d.child.kill().unwrap();
    let mut said = String::new();
    let mut errors = d.child.stderr.take().unwrap();
    errors.read_to_string(&mut said).unwrap();
    said
}

impl Daemon {
    pub fn start(args: &[&str]) -> Self {
        Daemon::start_with(&[args, &["--quiet"]].concat(), Stdio::inherit())
    }

    fn start_with(args: &[&str], errors: Stdio) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-e2ee-ng-brokerd"))
            .args(["--listen", "127.0.0.1:0"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(errors)
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut address = |prefix: &str| {
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            line.trim()
                .strip_prefix(prefix)
                .expect(&line)
                .parse()
                .unwrap()
        };
        let addr = address("listening ");
        let ws = args.contains(&"--listen-ws");
        let ws = ws.then(|| address("listening ws://"));
        Daemon { child, addr, ws }
    }
}

/// The daemon explains itself and ends, rather than start with `args`.
pub fn check_refused(args: &[&str]) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-e2ee-ng-brokerd"))
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > PATIENCE {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{args:?} was accepted");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut said = String::new();
    child.stderr.unwrap().read_to_string(&mut said).unwrap();
    assert!(!status.success() && !said.is_empty(), "{args:?}: {said}");
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
