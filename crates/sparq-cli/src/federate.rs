//! `federate`: one query over several SPARQL endpoints, as if their data were one dataset.

use sparq_fedclient::discovery::HttpFetcher;
use sparq_fedclient::{
    Action, Answer, Capability, EgressGuard, Endpoint, Explanation, Federation, Member, Operation,
    Outcome, PatternProbeConfig,
};
use std::fmt::Write;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

const USAGE: &str = "sparq-cli federate --source <url> [--source <url> ...] \
    [--format <table|tsv|csv|xml|json|ntriples>] [--explain | --partial [--timeout <seconds>]] \
    [--no-probes] [--allow-private <host[:port]>] <sparql | ->";

/// The exit code for an answer that lacks what a source has.
const INCOMPLETE: i32 = 3;

struct Options {
    urls: Vec<String>,
    guard: EgressGuard,
    http: HttpFetcher,
    explain: bool,
    partial: bool,
    timeout: Option<Duration>,
    probes: bool,
    sparql: String,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        urls: Vec::new(),
        guard: EgressGuard::deny_private(),
        http: HttpFetcher::new(),
        explain: false,
        partial: false,
        timeout: None,
        probes: true,
        sparql: String::new(),
    };
    let mut queries = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--source" => {
                let url = value()?;
                if options.urls.contains(&url) {
                    return Err(format!("{url} is there twice"));
                }
                options.urls.push(url);
            }
            "--allow-private" => {
                let host = value()?;
                options.guard = options.guard.allow_host(&host);
                options.http = options.http.allow_private_host(&host);
            }
            "--timeout" => {
                let text = value()?;
                let time = text.parse().ok().and_then(|s| Duration::try_from_secs_f64(s).ok());
                let time = time.ok_or_else(|| format!("{text} is no number of seconds"))?;
                options.timeout = Some(time);
            }
            // Read by `out_format_flag`.
            "--format" => drop(value()?),
            "--explain" => options.explain = true,
            "--partial" => options.partial = true,
            "--no-probes" => options.probes = false,
            flag if flag.starts_with("--") => return Err(format!("Unknown option {flag}")),
            query => queries.push(query),
        }
    }
    if options.urls.is_empty() {
        return Err("Name at least one --source".into());
    }
    if options.explain && options.partial {
        return Err("--explain gives no answer, so --partial has no effect".into());
    }
    if options.timeout.is_some() && !options.partial {
        return Err("--timeout needs --partial".into());
    }
    let [query] = queries[..] else {
        return Err("Give one query, or - to read it from stdin".into());
    };
    if query == "-" {
        let read = std::io::stdin().read_to_string(&mut options.sparql);
        read.map_err(|e| format!("Can't read the query: {e}"))?;
    } else {
        options.sparql = query.into();
    }
    Ok(options)
}

pub(crate) fn cmd_federate(args: &[String]) {
    let format = crate::out_format_flag(args);
    let start = Instant::now();
    let mut options = options(&args[2..]).unwrap_or_else(|e| {
        eprintln!("{e}\nusage: {USAGE}");
        std::process::exit(2);
    });
    if let Some(time) = options.timeout {
        // Up to three requests for the description of a source leave time for the query.
        options.http = options.http.with_timeout(time / 4);
    }
    // Validate SERVICE against the configured addresses before discovery or probes.
    let configured: Vec<Member> = options
        .urls
        .iter()
        .map(|url| Member {
            url: url.clone(),
            source: Arc::new(Endpoint::with_guard_native(url, options.guard.clone())),
            capability: Capability::endpoint(),
            descriptor: None,
        })
        .collect();
    if let Err(e) = Federation::new(&configured).explain(&options.sparql) {
        crate::die_query(e.to_string());
    }
    let members: Vec<Member> = std::thread::scope(|scope| {
        let options = &options;
        let mut found = Vec::new();
        for source in configured {
            found.push(scope.spawn(move || member(source, options)));
        }
        found.into_iter().map(|m| m.join().expect("reading a description panicked")).collect()
    });
    let mut federation = Federation::new(&members);
    if options.probes {
        federation = federation.probing(&options.http, PatternProbeConfig::default());
    }
    if options.explain {
        let explanation = federation.explain(&options.sparql);
        let explanation = explanation.unwrap_or_else(|e| crate::die_query(e.to_string()));
        print!("{}", story(&explanation, &members));
        return;
    }
    if !options.partial {
        let answer = federation.query(&options.sparql);
        return print(answer.unwrap_or_else(|e| crate::die_query(e.to_string())), format);
    }
    let left = options.timeout.map(|time| time.saturating_sub(start.elapsed()));
    let found = federation.query_partial(&options.sparql, left);
    let found = found.unwrap_or_else(|e| crate::die_query(e.to_string()));
    for (url, outcome) in options.urls.iter().zip(&found.outcomes) {
        match outcome {
            Outcome::Failed(e) => eprintln!("missing: {url} ({e})"),
            Outcome::Late => eprintln!("missing: {url} (no answer in time)"),
            _ => {}
        }
    }
    let complete = found.is_complete();
    match found.answer {
        Some(answer) => print(answer, format),
        None => crate::die_query("too much is missing for an answer".into()),
    }
    if !complete {
        std::process::exit(INCOMPLETE);
    }
}

/// The endpoint with its service description and statistics.
fn member(configured: Member, options: &Options) -> Member {
    match Member::discover(&configured.url, configured.source.clone(), &options.http) {
        Ok(member) => member,
        // The answer goes on without it and says so.
        Err(_) if options.partial => configured,
        Err(e) => crate::die_query(e),
    }
}

fn print(answer: Answer, format: crate::OutFormat) {
    use crate::OutFormat as F;
    use sparq_server::results::{
        ask_to_json, ask_to_xml, select_to_csv, select_to_tsv, select_to_xml,
    };
    let solutions = match answer {
        Answer::Solutions(solutions) => solutions,
        Answer::Boolean(value) => {
            return match format {
                F::Json => println!("{}", ask_to_json(value)),
                F::Xml => print!("{}", ask_to_xml(value)),
                _ => println!("{value}"),
            }
        }
        Answer::Graph(triples) => return triples.iter().for_each(|t| println!("{t} .")),
    };
    let rows = sparq_engine::QueryResult {
        vars: solutions.vars.iter().map(oxrdf::Variable::new_unchecked).collect(),
        rows: solutions.rows,
    };
    match format {
        F::Table => print!("{}", crate::select_to_table(&rows)),
        F::Csv => print!("{}", select_to_csv(&rows)),
        F::Xml => print!("{}", select_to_xml(&rows)),
        F::Json => println!("{}", sparq_engine::json::to_sparql_json(&rows)),
        F::Tsv | F::NTriples => print!("{}", select_to_tsv(&rows)),
    }
}

/// The steps with their requests as text.
fn story(explanation: &Explanation, members: &[Member]) -> String {
    let mut text = String::new();
    for (i, step) in explanation.steps.iter().enumerate() {
        let _ = write!(text, "{}. ", i + 1);
        let requests: Vec<(String, usize)> = match &step.action {
            Action::Join { select, selection } => {
                let empty = step.patterns.iter().find(|p| p.members.is_empty());
                if let Some(pattern) = empty {
                    let _ = writeln!(text, "No source has {}", pattern.pattern);
                    continue;
                }
                let capabilities: Vec<_> = members.iter().map(|m| m.capability.clone()).collect();
                let requests = select.requests(selection, &capabilities).unwrap_or_default();
                requests.into_iter().map(|r| (r.pushed.sub.sparql, r.group.source)).collect()
            }
            Action::Ask { members, query } => members.iter().map(|m| (query.clone(), *m)).collect(),
            Action::Here(operation) => {
                let _ = writeln!(text, "Here: {}", here(operation));
                continue;
            }
            _ => continue,
        };
        text += "Ask";
        if !step.values.is_empty() {
            let _ = write!(text, " for the values of ?{} so far", step.values.join(", ?"));
        }
        if step.repeated {
            text += ", again until there are no new values";
        }
        text += "\n";
        let mut shown: Vec<&str> = Vec::new();
        for (query, _) in &requests {
            if shown.contains(&query.as_str()) {
                continue;
            }
            shown.push(query);
            let _ = writeln!(text, "   {query}");
            for (_, member) in requests.iter().filter(|(q, _)| q == query) {
                let _ = writeln!(text, "      at {}", members[*member].url);
            }
        }
    }
    text
}

fn here(operation: &Operation) -> String {
    match operation {
        Operation::Step(i) => format!("step {}", i + 1),
        Operation::Operator(name, parts) if parts.is_empty() => name.clone(),
        Operation::Operator(name, parts) => {
            let parts: Vec<String> = parts.iter().map(here).collect();
            format!("{name} of [{}]", parts.join(", "))
        }
    }
}
