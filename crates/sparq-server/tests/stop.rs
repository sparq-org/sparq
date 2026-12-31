//! How connections end: when the server stops, and when it refuses a request before reading it.
#![cfg(feature = "server")]

use std::net::SocketAddr;
use std::time::Duration;

use sparq_core::Graph;
use sparq_server::{router, AppState, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const SOON: Duration = Duration::from_secs(5);

struct Running {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    ended: JoinHandle<std::io::Result<()>>,
}

async fn start(config: ServerConfig) -> Running {
    let graph = Graph::load_str("<urn:a> <urn:b> <urn:c> .", "turtle").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(AppState::with_config(graph, config));
    let (stop, stopped) = oneshot::channel::<()>();
    let ended = tokio::spawn(sparq_server::serve(listener, app, None, None, async {
        let _ = stopped.await;
    }));
    Running { addr, stop, ended }
}

struct Connection(TcpStream);

impl Connection {
    async fn send(addr: SocketAddr, text: &str) -> Self {
        let mut connection = Self(TcpStream::connect(addr).await.unwrap());
        connection.write(text).await;
        connection
    }

    async fn write(&mut self, text: &str) {
        self.0.write_all(text.as_bytes()).await.unwrap();
    }

    /// Reads until `end` has come, or until the server closes the connection.
    async fn read_until(&mut self, end: &str) -> String {
        let mut text = Vec::new();
        while !String::from_utf8_lossy(&text).contains(end) {
            let read = timeout(SOON, self.0.read_buf(&mut text)).await;
            if read
                .unwrap_or_else(|_| panic!("no '{end}' in {text:?}"))
                .unwrap()
                == 0
            {
                break;
            }
        }
        String::from_utf8(text).unwrap()
    }
}

const STREAM: &str = "GET /subscriptions/sse?query=SELECT%20*%20%7B%3Fs%20%3Fp%20%3Fo%7D HTTP/1.1\r\nHost: x\r\n\r\n";
const HEALTH: &str = "GET /health HTTP/1.1\r\nHost: x\r\n\r\n";

fn head(more: &str) -> String {
    format!("POST /sparql HTTP/1.1\r\nHost: x\r\nContent-Type: application/sparql-query\r\nContent-Length: 14\r\n{more}\r\n")
}

/// Nothing else ends an event stream, so the server would wait for it.
#[tokio::test]
async fn an_event_stream_ends_when_the_server_stops() {
    let server = start(ServerConfig::default()).await;
    let mut stream = Connection::send(server.addr, STREAM).await;
    stream.read_until("event: notification").await;
    server.stop.send(()).unwrap();
    let rest = stream.read_until("\r\n0\r\n\r\n").await;
    assert!(rest.ends_with("0\r\n\r\n"), "{rest:?}");
    timeout(SOON, server.ended)
        .await
        .expect("the server ends")
        .unwrap()
        .unwrap();
}

/// A request that has begun is answered, but nobody new has to wait for a server that stops.
#[tokio::test]
async fn a_stopping_server_finishes_and_takes_nothing_new() {
    let server = start(ServerConfig::default()).await;
    let mut request = Connection::send(server.addr, &head("")).await;
    request.write("ASK {").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.stop.send(()).unwrap();
    let refused = async {
        while TcpStream::connect(server.addr).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(SOON, refused).await.expect("the port is closed");
    request.write("?s ?p ?o}").await;
    let answer = request.read_until("true").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    timeout(SOON, server.ended)
        .await
        .expect("the server ends")
        .unwrap()
        .unwrap();
}

/// Many clients send the body after the head. A refusal that comes between the two has to reach
/// them, and the connection stays good for the next request.
#[tokio::test]
async fn a_refused_request_leaves_the_connection_usable() {
    let server = start(ServerConfig {
        max_concurrent: 1,
        ..ServerConfig::default()
    })
    .await;
    let mut first = Connection::send(server.addr, &head("")).await;
    first.write("ASK {").await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let mut second = Connection::send(server.addr, &head("")).await;
    let answer = second.read_until("retry later\"}").await;
    assert!(answer.starts_with("HTTP/1.1 429"), "{answer}");
    second.write("ASK {?s ?p ?o}").await;
    second.write(HEALTH).await;
    let answer = second.read_until("ok").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

    // This client only sends the body when it is asked to.
    let mut third = Connection::send(server.addr, &head("Expect: 100-continue\r\n")).await;
    let answer = third.read_until("nothing more").await;
    assert!(
        answer.starts_with("HTTP/1.1 429") && !answer.contains("100 Continue"),
        "{answer}"
    );
}

/// The program itself: a signal stops it, and a second one also ends what is still running.
#[cfg(unix)]
#[test]
fn a_second_signal_ends_the_program_at_once() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-server"))
        .args(["--addr", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut log = BufReader::new(child.stderr.take().unwrap())
        .lines()
        .map(Result::unwrap);
    let started = log
        .find(|line| line.contains("listening on http://"))
        .unwrap();
    let addr = started
        .split("http://")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    let mut request = std::net::TcpStream::connect(addr).unwrap();
    write!(request, "{}ASK {{", head("")).unwrap();
    std::thread::sleep(Duration::from_millis(100));

    let pid = child.id().to_string();
    let signal = || {
        assert!(Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success())
    };
    signal();
    log.find(|line| line == "shutting down").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        child.try_wait().unwrap().is_none(),
        "it waits for the request"
    );
    signal();
    log.find(|line| line.contains("before every request was finished"))
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
}
