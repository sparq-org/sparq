//! Run one SELECT without SERVICE over several SPARQL endpoints, and print the answer with
//! its timings and request counts as one line of JSON. `bench/federation` uses it.
//!
//! ```text
//! cargo run --release -p sparq-fedclient --features federate --example federate -- \
//!     --source=https://a.example/sparql --source=https://b.example/sparql < query.rq
//! ```
//!
//! Endpoints with a private address, such as 127.0.0.1, are refused unless
//! `--allow-private=<host[:port]>` names them.

use sparq_fedclient::discovery::{Fetcher, HttpFetcher};
use sparq_fedclient::source::Capability;
use sparq_fedclient::{
    Answer, EgressGuard, Endpoint, FedError, FederatedSource, Federation, Member,
    PatternProbeConfig, SourceType, SubQuery,
};
use std::io::Read;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// An endpoint that counts the queries it gets.
struct Counted {
    endpoint: Endpoint,
    queries: AtomicUsize,
}

impl FederatedSource for Counted {
    fn source_type(&self) -> SourceType<'_> {
        self.endpoint.source_type()
    }
    fn discover(&self) -> Result<(Capability, Option<sparq_fedplan::SourceDescriptor>), FedError> {
        self.endpoint.discover()
    }
    fn execute(&self, sub: &SubQuery) -> Result<String, FedError> {
        self.queries.fetch_add(1, Ordering::Relaxed);
        self.endpoint.execute(sub)
    }
}

/// Counts the requests that read descriptions or probe patterns.
struct CountedFetcher {
    http: HttpFetcher,
    requests: AtomicUsize,
}

impl Fetcher for CountedFetcher {
    fn get(&self, url: &str, accept: &str) -> Result<String, String> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.http.get(url, accept)
    }
}

fn run() -> Result<serde_json::Value, String> {
    let mut urls = Vec::new();
    let mut guard = EgressGuard::deny_private();
    let mut http = HttpFetcher::new();
    for arg in std::env::args().skip(1) {
        match arg.split_once('=') {
            Some(("--source", url)) => urls.push(url.to_owned()),
            Some(("--allow-private", host)) => {
                guard = guard.allow_host(host);
                http = http.allow_private_host(host);
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    if urls.is_empty() {
        return Err("Name at least one --source=<url>".into());
    }
    let mut query = String::new();
    std::io::stdin()
        .read_to_string(&mut query)
        .map_err(|e| format!("Can't read the query: {e}"))?;

    let start = Instant::now();
    let fetcher = CountedFetcher {
        http,
        requests: AtomicUsize::new(0),
    };
    let sources: Vec<Arc<Counted>> = urls
        .iter()
        .map(|url| {
            Arc::new(Counted {
                endpoint: Endpoint::with_guard_native(url, guard.clone()),
                queries: AtomicUsize::new(0),
            })
        })
        .collect();
    let members = urls
        .iter()
        .zip(&sources)
        .map(|(url, source)| Member::discover(url, Arc::clone(source) as _, &fetcher))
        .collect::<Result<Vec<_>, _>>()?;
    let discover_ms = start.elapsed().as_secs_f64() * 1e3;
    let answer = Federation::new(&members)
        .probing(&fetcher, PatternProbeConfig::default())
        .query(&query)
        .map_err(|e| e.to_string())?;
    let exec_ms = start.elapsed().as_secs_f64() * 1e3;

    let Answer::Solutions(solutions) = answer else {
        return Err("Use a SELECT query".into());
    };
    let vars: Vec<_> = solutions.vars.iter().map(oxrdf::Variable::new_unchecked).collect();
    let result = sparq_engine::json::to_sparql_json_rows(&vars, &solutions.rows);
    let mut result: serde_json::Value =
        serde_json::from_str(&result).map_err(|e| format!("Unreadable result: {e}"))?;
    let queries: serde_json::Map<_, _> = urls
        .iter()
        .zip(&sources)
        .map(|(url, s)| (url.clone(), s.queries.load(Ordering::Relaxed).into()))
        .collect();
    let bindings = result["results"]["bindings"].take();
    Ok(serde_json::json!({
        "ok": true,
        "engine_version": env!("CARGO_PKG_VERSION"),
        "rows": bindings.as_array().map_or(0, Vec::len),
        // From the first request to the last solution. `discover_ms` is the part of it that
        // a client with cached descriptions saves.
        "exec_ms": exec_ms,
        "discover_ms": discover_ms,
        "described": members.iter().filter(|m| m.descriptor.is_some()).count(),
        "source_selection_requests": fetcher.requests.load(Ordering::Relaxed),
        "queries": queries,
        "bindings": bindings,
    }))
}

fn main() -> ExitCode {
    match run() {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("federate: {e}");
            ExitCode::FAILURE
        }
    }
}
