//! `sparq-e2ee-queryd`: answers SPARQL queries on an encrypted branch as one of its readers.

use sparq_e2ee_queryd::{Callers, Endpoint, Follower, Limits};
use sparq_server::http::{serve, ServerConfig};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use zeroize::Zeroizing;

const USAGE: &str = "\
sparq-e2ee-queryd: SPARQL queries on an encrypted branch, for programs that hold no keys

Whoever runs this server can read the whole branch, every query and every answer. The
encryption ends here. Invite it only if its operator may see all that, and tell the other
members.

  --invitations DIR          the invitations of this server, one file each, with nothing
                             but the right to read. New files are taken in while it
                             runs. They are secrets, and so is this directory
  --store DIR                keeps the encrypted commits, without keys
  --broker HOST:PORT         the broker of the branch (default 127.0.0.1:9425)
  --listen ADDR              address of the endpoint (default 127.0.0.1:9427). Queries
                             go to /sparql, and /health says whether there are answers
  --token-file FILE          callers must send this token, 32 characters or more, as
                             `Authorization: Bearer TOKEN`
  --allow-anyone             no token: everyone who can connect can read the branch
  --sync-secs N              sync at least this often (default 30)
  --query-timeout-secs N     longest time for a query (default 30)
  --max-query-bytes N        rough limit on the memory of a query (default 536870912)
  --max-concurrent N         requests at once (default 32)

Members end its access by beginning an epoch without it. It then stops to answer, but
its operator keeps what was read before.

Research-grade and externally unaudited (sq-qhy4). There is no TLS: use a proxy that
provides it, in front of the endpoint and towards the broker.
";

/// As much as the threads of `sparq-server` have.
const THREAD_STACK: usize = 8 << 20;

struct Args {
    invitations: PathBuf,
    store: PathBuf,
    broker: String,
    listen: String,
    callers: Callers,
    interval: Duration,
    limits: Limits,
}

fn token(path: &Path) -> Result<Callers, String> {
    let text = std::fs::read_to_string(path);
    let text = Zeroizing::new(text.map_err(|e| format!("{}: {e}", path.display()))?);
    let token = text.trim_end_matches(['\r', '\n']);
    if token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "{}: not 32 or more printable ASCII characters without spaces",
            path.display()
        ));
    }
    Ok(Callers::Token(Zeroizing::new(token.to_owned())))
}

/// `Ok(None)` when only the usage was asked for.
fn parse_args(mut argv: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let (mut invitations, mut store, mut callers) = (None, None, None);
    let mut broker = "127.0.0.1:9425".to_owned();
    let mut listen = "127.0.0.1:9427".to_owned();
    let mut interval = 30;
    let mut limits = Limits::default();
    while let Some(flag) = argv.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--allow-anyone" => {
                if callers.replace(Callers::Anyone).is_some() {
                    return Err("--allow-anyone: not together with --token-file".into());
                }
                continue;
            }
            _ => {}
        }
        let value = argv
            .next()
            .ok_or_else(|| format!("{flag}: unknown, or needs a value"))?;
        let number = || match value.parse::<u32>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!(
                "{flag}: not a number that is possible here: {value}"
            )),
        };
        match flag.as_str() {
            "--invitations" => invitations = Some(value.into()),
            "--store" => store = Some(value.into()),
            "--broker" => broker = value,
            "--listen" => listen = value,
            "--token-file" => {
                if callers.replace(token(value.as_ref())?).is_some() {
                    return Err("--token-file: not twice, or with --allow-anyone".into());
                }
            }
            "--sync-secs" => interval = number()?,
            "--query-timeout-secs" => {
                limits.query_timeout = Duration::from_secs(number()?.into());
            }
            "--max-query-bytes" => {
                let bytes = value.parse().ok().filter(|n| *n > 0);
                limits.max_query_bytes = bytes.ok_or(format!("{flag}: not a number: {value}"))?;
            }
            "--max-concurrent" => limits.max_concurrent = number()? as usize,
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    Ok(Some(Args {
        invitations: invitations.ok_or("--invitations is needed")?,
        store: store.ok_or("--store is needed")?,
        broker,
        listen,
        callers: callers.ok_or("--token-file is needed, or --allow-anyone")?,
        interval: Duration::from_secs(interval.into()),
        limits,
    }))
}

fn run(args: Args) -> Result<(), String> {
    let endpoint = Endpoint::new(args.callers, args.limits);
    let follower = Follower::open(&args.invitations, &args.store, endpoint.clone())?;
    // The parser and the engine recurse once for each level of a query.
    sparq_engine::set_worker_stack_size(THREAD_STACK);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK)
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(&args.listen).await;
        let listener = listener.map_err(|e| format!("cannot bind {}: {e}", args.listen))?;
        let at = listener.local_addr().map_err(|e| e.to_string())?;
        // Tells the caller which port was chosen for `:0`.
        writeln!(io::stdout(), "listening http://{at}/sparql").map_err(|e| e.to_string())?;

        let (failed, failure) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("follower".into())
            .spawn(move || {
                let Err(e) = follower.run(&args.broker, args.interval);
                let _ = failed.send(format!("cannot go on: {e}"));
            })
            .map_err(|e| e.to_string())?;
        let ServerConfig {
            header_read_timeout,
            body_read_timeout,
            ..
        } = ServerConfig::default();
        let serving = serve(
            listener,
            endpoint.router(),
            header_read_timeout,
            body_read_timeout,
            async {
                let _ = tokio::signal::ctrl_c().await;
            },
        );
        tokio::select! {
            served = serving => served.map_err(|e| e.to_string()),
            why = failure => Err(why.unwrap_or_else(|_| "the follower stopped".into())),
        }
    })
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args().skip(1)) {
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Some(args)) => run(args),
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sparq-e2ee-queryd: {e}");
            ExitCode::FAILURE
        }
    }
}
