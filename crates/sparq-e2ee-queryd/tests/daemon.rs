//! The daemon, over TCP and HTTP.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::StreamTransport;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, Server, ServerConfig};
use sparq_e2ee_queryd::Limits;
use sparq_e2ee_sync::{Client, Connection, ConnectionLimits, Store};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const PATIENCE: Duration = Duration::from_secs(60);
const DEPTH: usize = 200;

fn broker(listener: TcpListener) -> SocketAddr {
    let addr = listener.local_addr().unwrap();
    let broker = Broker::new(BrokerConfig::default()).unwrap();
    let server = Server::new(listener, broker, ServerConfig::default());
    std::thread::spawn(move || server.run());
    addr
}

fn sync<S: Store>(client: &mut Client<S>, broker: SocketAddr) {
    let stream = TcpStream::connect(broker).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let limits = ConnectionLimits::default();
    let link = StreamTransport::new(stream, limits.max_frame_bytes);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let mut connection = Connection::open(link, limits).unwrap();
    let report = client.sync(&mut connection, now.unwrap().as_secs());
    assert!(report.unwrap().complete);
}

struct Daemon {
    child: Child,
    addr: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sparq-e2ee-queryd"))
}

impl Daemon {
    fn start(dir: &Path, broker: SocketAddr, more: &[&str]) -> Self {
        let mut child = command()
            .args(["--listen", "127.0.0.1:0"])
            .args(more)
            .args(["--broker", &broker.to_string()])
            .arg("--invitations")
            .arg(dir.join("invitations"))
            .arg("--store")
            .arg(dir.join("store"))
            .arg("--token-file")
            .arg(dir.join("token"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let stdout = child.stdout.take().unwrap();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let addr = line.trim().strip_prefix("listening http://");
        let addr = addr.and_then(|a| a.strip_suffix("/sparql"));
        let addr = addr.unwrap_or_else(|| panic!("{line}")).to_owned();
        Daemon { child, addr }
    }

    /// The whole response to a query, sent with this token.
    fn ask(&self, query: &str, token: &str) -> String {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let length = query.len();
        write!(
            stream,
            "POST /sparql HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAccept: text/csv\r\n\
             Authorization: Bearer {token}\r\nContent-Type: application/sparql-query\r\n\
             Content-Length: {length}\r\n\r\n{query}"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    /// Ask until the answer has this in it.
    fn wait_for(&self, query: &str, expected: &str) {
        let start = Instant::now();
        loop {
            let response = self.ask(query, TOKEN);
            if response.contains(expected) {
                return;
            }
            assert!(start.elapsed() < PATIENCE, "no {expected} in {response}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn it_follows_a_branch_and_survives_restarts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("invitations")).unwrap();
    std::fs::write(dir.path().join("token"), format!("{TOKEN}\n")).unwrap();
    let keys = keys();
    let invitation = keys.reader(Epoch::ZERO).unwrap();
    invite(&dir.path().join("invitations"), "0", &invitation);
    let mut alice = member(&keys.writer("alice").unwrap());

    // At first the broker ends every connection. The daemon tries again.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let daemon = Daemon::start(
        dir.path(),
        listener.local_addr().unwrap(),
        &["--sync-secs", "3600"],
    );
    drop(listener.accept().unwrap());
    let count = "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }";
    assert!(daemon.ask(count, TOKEN).starts_with("HTTP/1.1 503"));
    let addr = broker(listener);
    update(&mut alice, "INSERT DATA { <urn:a> <urn:p> 1 }");
    sync(&mut alice, addr);
    daemon.wait_for(count, "\r\nn\r\n1\r\n");
    let refused = daemon.ask(count, &TOKEN.replace('0', "1"));
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");

    // It hears of news before the next sync is due.
    update(&mut alice, "INSERT DATA { <urn:a> <urn:p> 2 }");
    sync(&mut alice, addr);
    daemon.wait_for(count, "\r\nn\r\n2\r\n");

    // Its threads have the stack that a deep query needs.
    let deep = format!("SELECT ({} AS ?n) {{}}", ["1"; DEPTH].join("+"));
    let answer = daemon.ask(&deep, TOKEN);
    assert!(
        answer.contains(&format!("\r\nn\r\n{DEPTH}\r\n")),
        "{answer}"
    );

    // A second one cannot use the same store.
    let second = command()
        .args(["--listen", "127.0.0.1:0", "--allow-anyone"])
        .arg("--invitations")
        .arg(dir.path().join("invitations"))
        .arg("--store")
        .arg(dir.path().join("store"))
        .output()
        .unwrap();
    assert!(!second.status.success());
    drop(daemon);
    let daemon = Daemon::start(dir.path(), addr, &["--sync-secs", "1"]);
    daemon.wait_for(count, "\r\nn\r\n2\r\n");

    // It syncs without news, too.
    let synced = |answer: &str| {
        let (_, after) = answer.split_once("synced=").unwrap();
        after.split_once(',').unwrap().0.parse::<u64>().unwrap()
    };
    let (first, start) = (synced(&daemon.ask(count, TOKEN)), Instant::now());
    while synced(&daemon.ask(count, TOKEN)) == first {
        assert!(start.elapsed().as_secs() < 8, "it stays at {first}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // Ctrl-C ends it.
    let mut daemon = daemon;
    let pid = daemon.child.id().to_string();
    let sent = Command::new("kill").args(["-INT", &pid]).status();
    assert!(sent.unwrap().success());
    assert!(daemon.child.wait().unwrap().success());

    // The limits on its command line hold.
    let daemon = Daemon::start(dir.path(), addr, &["--max-query-bytes", "1"]);
    daemon.wait_for(count, "HTTP/1.1 413 ");
    drop(daemon);
    let daemon = Daemon::start(dir.path(), addr, &["--query-timeout-secs", "1"]);
    daemon.wait_for(count, "HTTP/1.1 200 ");
    let numbers = "1 ".repeat(100);
    let product = ["a", "b", "c", "d", "e"].map(|v| format!("VALUES ?{v} {{ {numbers} }}"));
    let long = format!(
        "SELECT (SUM(?a + ?b + ?c + ?d + ?e) AS ?n) {{ {} }}",
        product.join(" ")
    );
    let start = Instant::now();
    let answer = daemon.ask(&long, TOKEN);
    assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
    assert!(start.elapsed() < Limits::default().query_timeout / 2);
    drop(daemon);
    let daemon = Daemon::start(dir.path(), addr, &["--max-concurrent", "1"]);
    daemon.wait_for(count, "HTTP/1.1 200 ");
    let mut unfinished = TcpStream::connect(&daemon.addr).unwrap();
    write!(
        unfinished,
        "POST /sparql HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\n\
         Content-Type: application/sparql-query\r\nContent-Length: 6\r\n\r\nASK"
    )
    .unwrap();
    daemon.wait_for(count, "HTTP/1.1 429 ");

    // Neither the token nor a key is in the store.
    let secrets = [TOKEN.as_bytes().to_vec(), {
        let capability = &invitation.access[0].capability;
        let branch = invitation.branch.trust.branch;
        let secret = capability.read_secret_for(&branch, Epoch::ZERO).unwrap();
        secret.expose().to_vec()
    }];
    let mut files = 0;
    for entry in std::fs::read_dir(dir.path().join("store")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        files += 1;
        for secret in &secrets {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret));
        }
    }
    assert!(files > 1);
}

#[test]
fn it_says_what_is_wrong_with_the_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let (good, short) = (file("good", TOKEN), file("short", "secret\n"));
    let spaces = file("spaces", &format!("{TOKEN} {TOKEN}"));
    let needed = ["--invitations", "i", "--store", "s"];
    let with = |more: &[&str]| [&needed[..], more].concat().join("\u{1f}");
    for (args, expected) in [
        (String::new(), "--invitations is needed"),
        ("--invitations\u{1f}i".into(), "--store is needed"),
        (with(&[]), "--token-file is needed, or --allow-anyone"),
        (with(&["--token-file", &short]), "not 32 or more"),
        (with(&["--token-file", &spaces]), "not 32 or more"),
        (with(&["--token-file", "/nowhere"]), "/nowhere"),
        (
            with(&["--token-file", &good, "--allow-anyone"]),
            "not together",
        ),
        (
            with(&["--allow-anyone", "--token-file", &good]),
            "--token-file: not",
        ),
        (with(&["--allow-anyone", "--sync-secs", "0"]), "--sync-secs"),
        (
            with(&["--allow-anyone", "--max-query-bytes", "x"]),
            "--max-query-bytes",
        ),
        (with(&["--allow-anyone", "--verbose"]), "--verbose"),
        (with(&["--allow-anyone", "--nonsense", "1"]), "--nonsense"),
    ] {
        let args = args.split('\u{1f}').filter(|a| !a.is_empty());
        let output = command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{expected}");
        let text = String::from_utf8(output.stderr).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.contains(expected), "{first}, not {expected}");
        assert!(text.contains("Whoever runs this server can read the whole branch"));
    }
    let help = command().arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("can read the whole branch, every query and every answer"));
}
