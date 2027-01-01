//! `federate` answers a query over several endpoints on this machine.
#![cfg(feature = "federate")]

use sparq_core::percent::decode;
use sparq_core::Graph;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};

const SHOP: &str = "<urn:a> <urn:title> \"A\" . <urn:b> <urn:title> \"B\" .";
const PRICES: &str = "<urn:a> <urn:price> 7 .";
const QUERY: &str = "SELECT ?title ?price { ?x <urn:title> ?title \
    OPTIONAL { ?x <urn:price> ?price } } ORDER BY ?title";

/// Start a SPARQL endpoint without a description, and return its address.
fn endpoint(data: &str) -> String {
    let graph = Graph::load_str(data, "turtle").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            // A client that goes away is no fault of the test.
            let _ = answer(stream.unwrap(), &graph);
        }
    });
    url
}

fn answer(mut stream: TcpStream, graph: &Graph) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut target, mut line, mut length) = (String::new(), String::new(), 0);
    reader.read_line(&mut target)?;
    while reader.read_line(&mut line)? > 2 {
        let lower = line.to_lowercase();
        if let Some(n) = lower.strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        line.clear();
    }
    let mut form = vec![0; length];
    reader.read_exact(&mut form)?;
    let form = format!("{} {}", target, String::from_utf8(form).unwrap());
    let (status, body) = match form.split_once("query=") {
        Some((_, query)) => {
            let query = decode(query.split([' ', '&']).next().unwrap(), true);
            let answer = match sparq_engine::ask(graph, &query) {
                Ok(value) => format!("{{\"head\":{{}},\"boolean\":{value}}}"),
                Err(_) => sparq_engine::query_json(graph, &query).unwrap(),
            };
            ("200 OK", answer)
        }
        None => ("404 Not Found", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/sparql-results+json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The exit code, stdout and stderr.
fn run(sources: &[&str], args: &[&str], input: &str) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-cli"));
    command.arg("federate");
    for source in sources {
        command.args(["--source", source]);
    }
    let pipe = Stdio::piped;
    let mut child = command.args(args).stdin(pipe()).stdout(pipe()).stderr(pipe()).spawn().unwrap();
    // Without `-`, the command can end before it reads this.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

const LOCAL: [&str; 2] = ["--allow-private", "127.0.0.1"];

fn local<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&LOCAL, args].concat()
}

#[test]
fn the_answer_joins_the_sources() {
    let (shop, prices) = (endpoint(SHOP), endpoint(PRICES));
    let sources = [&*shop, &prices];
    let csv = "title,price\r\nA,7\r\nB,\r\n";
    for (args, query, expected) in [
        (&["--format", "csv"][..], QUERY, csv),
        (&["--format", "csv", "--no-probes"], QUERY, csv),
        (&["--format", "csv", "--partial", "--timeout", "60"], QUERY, csv),
        (&[], "ASK { ?x <urn:title> \"A\" ; <urn:price> 7 }", "true\n"),
        (&["--format", "json"], "ASK { ?x <urn:price> 8 }", "{\"head\":{},\"boolean\":false}\n"),
        (
            &[],
            "CONSTRUCT { ?x <urn:t> ?t } { ?x <urn:title> ?t ; <urn:price> 7 }",
            "<urn:a> <urn:t> \"A\" .\n",
        ),
    ] {
        let args = [&local(args)[..], &[query]].concat();
        let (code, out, err) = run(&sources, &args, "");
        assert_eq!((code, &*out, &*err), (Some(0), expected, ""), "{args:?}");
    }
    let (_, out, _) = run(&sources, &local(&["-"]), QUERY);
    assert!(out.contains("| \"A\"") && out.contains("title"), "{out}");
}

#[test]
fn service_uses_an_explicit_source_in_every_mode() {
    let (shop, prices) = (endpoint(SHOP), endpoint(PRICES));
    let query = format!("SELECT ?price {{ SERVICE <{prices}> {{ <urn:a> <urn:price> ?price }} }}");
    for mode in [&[][..], &["--partial"], &["--explain"]] {
        let args = [mode, &["--format", "csv", &query]].concat();
        let (code, out, err) = run(&[&shop, &prices], &local(&args), "");
        assert_eq!(code, Some(0), "{args:?}: {err}");
        if mode.contains(&"--explain") {
            assert!(out.contains(&prices) && !out.contains(&shop), "{out}");
        } else {
            assert_eq!(out, "price\r\n7\r\n");
        }
        let (code, out, err) = run(&[&shop], &local(&args), "");
        assert_eq!((code, out.as_str()), (Some(1), ""));
        assert!(err.contains("no member"), "{err}");
    }
}

#[test]
fn explain_shows_the_steps() {
    let (shop, prices) = (endpoint(SHOP), endpoint(PRICES));
    let (code, out, err) = run(&[&shop, &prices], &local(&["--explain", QUERY]), "");
    let expected = format!(
        "1. Ask
   SELECT ?x ?title WHERE {{ ?x <urn:title> ?title . }}
      at {shop}
2. Ask for the values of ?x so far
   SELECT ?x ?price WHERE {{ VALUES ?x {{ … }} ?x <urn:price> ?price . }}
      at {prices}
3. Here: SELECT ?title ?price of [ORDER BY ASC(?title) of [OPTIONAL of [step 1, step 2]]]
"
    );
    assert_eq!((code, out, &*err), (Some(0), expected, ""));
}

#[test]
fn a_missing_source_is_named() {
    let shop = endpoint(SHOP);
    // Nothing listens on this port any more.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let gone = format!("http://{gone}/sparql");
    let csv = local(&["--format", "csv", QUERY]);
    let (code, out, err) = run(&[&shop, &gone], &csv, "");
    assert_eq!((code, &*out), (Some(1), ""));
    assert!(err.contains(&gone), "{err}");

    let partial = [&csv[..], &["--partial"]].concat();
    let (code, out, err) = run(&[&shop, &gone], &partial, "");
    assert_eq!((code, &*out), (Some(3), "title,price\r\nA,\r\nB,\r\n"));
    assert!(err.starts_with(&format!("missing: {gone} (")), "{err}");

    let count = local(&["--partial", "SELECT (COUNT(*) AS ?n) { ?x <urn:title> ?t }"]);
    let (code, out, err) = run(&[&shop, &gone], &count, "");
    assert_eq!((code, &*out), (Some(1), ""));
    assert!(err.contains("too much is missing"), "{err}");
}

#[test]
fn mistakes_end_before_any_request() {
    let source = "http://a.example/sparql";
    for (sources, args, code, message) in [
        (&[][..], &["ASK {}"][..], 2, "--source"),
        (&[source, source], &["ASK {}"], 2, "twice"),
        (&[source], &[], 2, "one query"),
        (&[source], &["ASK {}", "ASK {}"], 2, "one query"),
        (&[source], &["--wrong", "ASK {}"], 2, "--wrong"),
        (&[source], &["ASK {}", "--timeout"], 2, "needs a value"),
        (&[source], &["--timeout", "5", "ASK {}"], 2, "--partial"),
        (&[source], &["--partial", "--timeout", "-5", "ASK {}"], 2, "-5"),
        (&[source], &["--explain", "--partial", "ASK {}"], 2, "--explain"),
        (&[source], &["ASK {"], 1, "Invalid SPARQL"),
        (&[source], &["ASK { SERVICE <urn:other> { ?s ?p ?o } }"], 1, "SERVICE"),
        // An address on this machine needs permission.
        (&["http://127.0.0.1:9/sparql"], &["ASK {}"], 1, "127.0.0.1"),
    ] {
        let (got, out, err) = run(sources, args, "");
        assert_eq!((got, &*out), (Some(code), ""), "{args:?} {err}");
        assert!(err.contains(message), "{args:?} {err}");
    }
}
