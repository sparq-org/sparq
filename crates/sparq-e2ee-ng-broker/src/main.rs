//! `sparq-e2ee-ng-brokerd`: the opaque broker on a TCP port.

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
    journal: Option<PathBuf>,
    broker: BrokerConfig,
    server: ServerConfig,
    quiet: bool,
}

fn parse_key(s: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

/// `Ok(None)` when only the usage was asked for.
fn parse_args(mut argv: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args {
        listen: "127.0.0.1:9425".into(),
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
    Ok(Some(a))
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
    let bound = TcpListener::bind(&a.listen).and_then(|l| Ok((l.local_addr()?, l)));
    let (addr, listener) = bound.map_err(|e| format!("cannot bind {}: {e}", a.listen))?;
    // Tells the caller which port was chosen for `:0`.
    writeln!(std::io::stdout(), "listening {addr}").map_err(|e| e.to_string())?;
    Server::new(listener, broker, a.server)
        .run()
        .map_err(|e| e.to_string())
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
