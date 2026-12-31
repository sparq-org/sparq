//! `sparq-e2ee-ng-brokerd`: the opaque broker on a TCP port, and on a second one for
//! browsers.

use std::collections::BTreeSet;
use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use sparq_e2ee_ng_broker::{Broker, BrokerConfig, Server, ServerConfig};

const USAGE: &str = "\
sparq-e2ee-ng-brokerd: opaque broker of the sparq E2EE-NG profile

  --listen ADDR              address to bind (default 127.0.0.1:9425)
  --listen-ws ADDR           also serve WebSocket, for browsers, on this address. Only
                             in builds with the feature `websocket`
  --allow-origin ORIGIN      let pages of this origin, such as https://app.example,
                             use --listen-ws (repeatable), or * for all pages. Without
                             it, no page can; programs that send no origin always can.
                             Not an access control: programs can send any origin
  --journal FILE             keep data across restarts; without it, memory only.
                             The file grows with every change, also repeated uploads
                             and pin changes, until a pass once a minute shrinks it if
                             most of it is history. That and every start need room for
                             a second copy. After a failed write, changes are refused
                             until that pass has written a new file
  --admin-key HEX            accept grants of this admin public key only (repeatable),
                             also for topics that exist already. Without it, anyone
                             who can connect can create topics
  --max-connections N        connections at once; one client may take all of them. A
                             connection must finish its Hello within ten seconds
  --max-topics N             topics; retired and ever pinned ones count for ever
  --max-topic-bytes N        stored bytes per topic
  --max-total-bytes N        stored bytes overall. All blocks are held in memory;
                             with the smallest blocks, plan for three times this
  --max-message-bytes N      largest frame
  --max-unsent-bytes N       unsent answers with blocks, all connections together;
                             at least one message. Further requests for blocks wait,
                             and their connection is closed after the write timeout.
                             This divided by --max-message-bytes is the number of
                             connections, eight by default, that can hold up all
                             fetching by not reading large answers: for up to the
                             write timeout, and again after they reconnect.
                             Memory for messages is at most this, plus about 512 bytes
                             times --max-ids-per-request for each connection, plus one
                             --max-message-bytes for each that may publish
  --max-block-bytes N        largest encoded block; the broker does not start with a
                             journal that has a larger one
  --max-ids-per-request N    longest id list
  --unpinned-ttl-secs N      age at which an unpinned block is dropped. After that,
                             whoever opens a topic that was never pinned becomes its
                             admin: owners should pin their topics
  --idle-timeout-secs N      close a connection that sends nothing for this long
  --write-timeout-secs N     disconnect a client that does not take a frame in time
  --quiet                    do not log requests to stderr

Research-grade and externally unaudited (sq-qhy4). There is no TLS and readers are
not authenticated: run it behind a proxy that provides TLS.
";

struct Args {
    listen: String,
    listen_ws: Option<String>,
    origins: BTreeSet<String>,
    journal: Option<PathBuf>,
    broker: BrokerConfig,
    server: ServerConfig,
    quiet: bool,
}

fn parse_key(s: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

/// Whether `s` is an origin as browsers send it. Another spelling would never match.
fn is_origin(s: &str) -> bool {
    let host = s.split_once("://").map_or("", |(_, host)| host);
    let plain = |c: char| c.is_ascii_graphic() && !c.is_ascii_uppercase() && !"/?#@*".contains(c);
    s == "*" || !host.is_empty() && host.chars().all(plain)
}

/// `Ok(None)` when only the usage was asked for.
fn parse_args(mut argv: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args {
        listen: "127.0.0.1:9425".into(),
        listen_ws: None,
        origins: BTreeSet::new(),
        journal: None,
        broker: BrokerConfig::default(),
        server: ServerConfig::default(),
        quiet: false,
    };
    while let Some(flag) = argv.next() {
        match flag.as_str() {
            "--quiet" => {
                a.quiet = true;
                continue;
            }
            "--help" | "-h" => return Ok(None),
            _ => {}
        }
        let value = argv
            .next()
            .ok_or_else(|| format!("{flag}: unknown, or needs a value"))?;
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| format!("{flag}: not a number: {value}"))
        };
        let count =
            || number().and_then(|n| usize::try_from(n).map_err(|_| format!("{flag}: too large")));
        match flag.as_str() {
            "--listen" => a.listen = value,
            "--listen-ws" if cfg!(feature = "websocket") => a.listen_ws = Some(value),
            "--listen-ws" => return Err(format!("{flag}: needs the feature `websocket`")),
            "--allow-origin" if is_origin(&value) => {
                a.origins.insert(value);
            }
            "--allow-origin" => {
                return Err(format!(
                    "{flag}: not an origin like https://app.example, without a path: {value}"
                ))
            }
            "--journal" => a.journal = Some(value.into()),
            "--admin-key" => {
                let key = parse_key(&value).ok_or("--admin-key: not 64 hex digits")?;
                a.broker
                    .admins
                    .get_or_insert_with(BTreeSet::new)
                    .insert(key);
            }
            "--max-connections" => a.broker.max_connections = count()?,
            "--max-topics" => a.broker.max_topics = count()?,
            "--max-topic-bytes" => a.broker.max_topic_bytes = number()?,
            "--max-total-bytes" => a.broker.max_total_bytes = number()?,
            "--max-message-bytes" => a.broker.limits.max_message_bytes = number()?,
            "--max-unsent-bytes" => a.server.max_unsent_bytes = number()?,
            "--max-block-bytes" => a.broker.limits.max_block_bytes = number()?,
            "--max-ids-per-request" => a.broker.limits.max_ids_per_request = number()?,
            "--unpinned-ttl-secs" => a.broker.unpinned_ttl_secs = number()?,
            "--idle-timeout-secs" => a.server.idle_timeout = Duration::from_secs(number()?),
            "--write-timeout-secs" => a.server.write_timeout = Duration::from_secs(number()?),
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    if a.listen_ws.is_none() && !a.origins.is_empty() {
        return Err("--allow-origin: only with --listen-ws".into());
    }
    Ok(Some(a))
}

/// Tells the caller which port was chosen for `:0`.
fn bind(addr: &str, scheme: &str) -> Result<TcpListener, String> {
    let bound = TcpListener::bind(addr).and_then(|l| Ok((l.local_addr()?, l)));
    let (at, listener) = bound.map_err(|e| format!("cannot bind {addr}: {e}"))?;
    writeln!(std::io::stdout(), "listening {scheme}{at}").map_err(|e| e.to_string())?;
    Ok(listener)
}

fn run(a: Args) -> Result<(), String> {
    let mut broker = match &a.journal {
        Some(path) => Broker::open(a.broker, path)
            .map_err(|e| format!("cannot open journal {}: {e}", path.display()))?,
        None => Broker::new(a.broker).map_err(|e| e.to_string())?,
    };
    if broker.dropped_on_open() > 0 {
        let n = broker.dropped_on_open();
        let _ = writeln!(
            std::io::stderr(),
            "journal: dropped an unusable last record of {n} bytes"
        );
    }
    if !a.quiet {
        // A closed stderr must not stop the broker, so no `eprintln!`.
        broker = broker.with_log(|r| {
            let _ = writeln!(std::io::stderr(), "{r}");
        });
    }
    let server = Server::new(bind(&a.listen, "")?, broker, a.server);
    #[cfg(feature = "websocket")]
    let server = match &a.listen_ws {
        Some(addr) => server.with_websocket(bind(addr, "ws://")?, a.origins),
        None => server,
    };
    server.run().map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args().skip(1)) {
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Some(a)) => run(a),
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sparq-e2ee-ng-brokerd: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Result<Option<Args>, String> {
        parse_args(argv.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn every_argument_sets_what_it_says() {
        let (one, two) = ("0a".repeat(32), "FF".repeat(32));
        #[rustfmt::skip]
        let argv = [
            "--listen", "[::1]:1", "--journal", "a b", "--admin-key", &one, "--quiet",
            "--admin-key", &two, "--max-connections", "2", "--max-topics", "3",
            "--max-topic-bytes", "4", "--max-total-bytes", "5", "--max-message-bytes", "6",
            "--max-unsent-bytes", "7", "--max-block-bytes", "8", "--max-ids-per-request", "9",
            "--unpinned-ttl-secs", "10", "--idle-timeout-secs", "11", "--write-timeout-secs", "12",
        ];
        let a = parse(&argv).unwrap().unwrap();
        assert_eq!(
            (a.listen.as_str(), a.listen_ws, a.quiet),
            ("[::1]:1", None, true)
        );
        assert_eq!(a.journal, Some("a b".into()));
        let (broker, server) = (a.broker, a.server);
        assert_eq!(broker.admins, Some([[10; 32], [255; 32]].into()));
        assert_eq!((broker.max_connections, broker.max_topics), (2, 3));
        assert_eq!((broker.max_topic_bytes, broker.max_total_bytes), (4, 5));
        assert_eq!(
            (broker.limits.max_message_bytes, server.max_unsent_bytes),
            (6, 7)
        );
        assert_eq!(
            (
                broker.limits.max_block_bytes,
                broker.limits.max_ids_per_request
            ),
            (8, 9)
        );
        assert_eq!(broker.unpinned_ttl_secs, 10);
        let timeouts = [server.idle_timeout, server.write_timeout];
        assert_eq!(timeouts, [11, 12].map(Duration::from_secs));

        let a = parse(&[]).unwrap().unwrap();
        assert_eq!((a.journal, a.quiet, a.broker.admins), (None, false, None));
        for help in ["-h", "--help"] {
            assert!(parse(&["--quiet", help]).unwrap().is_none());
        }
        // The usage names each of them.
        for flag in argv.iter().filter(|arg| arg.starts_with("--")) {
            assert!(USAGE.contains(&format!("\n  {flag} ")), "{flag}");
        }
    }

    #[test]
    fn what_is_wrong_with_an_argument_is_said() {
        let (short, long) = ("0a".repeat(31), "0a".repeat(33));
        let (no_digit, signs, not_ascii) = ("0g".repeat(32), "+a".repeat(32), "é".repeat(32));
        for argv in [
            ["--max-topics", "-1"],
            ["--max-topics", "18446744073709551616"],
            ["--idle-timeout-secs", "1.5"],
            ["--admin-key", &short],
            ["--admin-key", &long],
            ["--admin-key", &no_digit],
            ["--admin-key", &signs],
            ["--admin-key", &not_ascii],
            ["--allow-origin", "https://app.example"],
            ["--tls", "yes"],
            ["--quiet", "--listen"],
        ] {
            let why = parse(&argv).err().expect(argv[1]);
            let flag = argv.iter().rfind(|arg| arg.starts_with("--")).unwrap();
            assert!(why.contains(flag), "{why}");
        }
    }

    #[test]
    fn origins_are_as_browsers_send_them() {
        for good in [
            "*",
            "https://app.example",
            "http://localhost:3000",
            "app://[::1]",
        ] {
            assert!(is_origin(good), "{good}");
        }
        for bad in [
            "",
            "app.example",
            "https://",
            "https://App.example",
            "https://app.example/",
            "https://a b",
            "https://*.example",
            "https://a?b",
            "https://a@b",
            "https://bücher.example",
        ] {
            assert!(!is_origin(bad), "{bad}");
        }
    }

    #[test]
    #[cfg(feature = "websocket")]
    fn origins_are_for_the_second_address() {
        let argv = [
            "--listen-ws",
            ":1",
            "--allow-origin",
            "a://b",
            "--allow-origin",
            "*",
        ];
        let a = parse(&argv).unwrap().unwrap();
        assert_eq!(a.listen_ws.as_deref(), Some(":1"));
        assert_eq!(a.origins, ["a://b", "*"].map(str::to_owned).into());
        assert!(parse(&["--allow-origin", "https://a/", "--listen-ws", ":1"]).is_err());
    }

    #[test]
    #[cfg(not(feature = "websocket"))]
    fn a_build_without_websocket_says_so() {
        assert!(parse(&["--listen-ws", ":1"])
            .err()
            .unwrap()
            .contains("feature"));
    }
}
