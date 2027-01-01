//! What a server says about an answer that isn't whole, over HTTP on this machine.
#![cfg(feature = "fedclient")]

use sparq_fedclient::discovery::{Fetcher, HttpFetcher};
use sparq_fedclient::{EgressGuard, Endpoint, FedError, FederatedSource, SignedHttp, SubQuery};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

const BODY: &str = r#"{"head":{"vars":["s"]},"results":{"bindings":[]}}"#;

/// Start a server that gives each request this status and header, and return its address.
fn server(head: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap() > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            // What is not read resets the connection, and the answer can be lost.
            reader.read_exact(&mut vec![0; length]).unwrap();
            let length = BODY.len();
            let _ = write!(
                stream,
                "HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{BODY}"
            );
        }
    });
    url
}

/// `check_limit` reads the header with the limit, and `read_body` finds an answer cut off by a
/// timeout.
#[test]
fn a_whole_answer_is_told_from_a_part() {
    let guard = EgressGuard::deny_private().allow_host("127.0.0.1");
    let all = "SELECT ?s { ?s ?p ?o }";
    let some = "SELECT ?s { ?s ?p ?o } LIMIT 20";
    let most = "200 OK\r\nX-SPARQL-MaxRows: 20";
    let late = "206 Partial Content\r\nX-SQL-State: S1TAT\r\nX-SQL-Message: Out of time";
    for (head, query, problem) in [
        ("200 OK", all, None),
        ("200 OK\r\nX-SPARQL-MaxRows: many", all, None),
        (most, all, Some(FedError::Cut("URL returns at most 20 of them".into()))),
        (most, some, None),
        (
            "200 OK\r\nX-SPARQL-MaxRows: 19",
            some,
            Some(FedError::Cut("URL returns at most 19 of them".into())),
        ),
        // The limit of a part says nothing about the whole.
        (
            most,
            "SELECT ?s { ?s ?p ?o { SELECT ?s { ?s ?q ?o } LIMIT 5 } }",
            Some(FedError::Cut("URL returns at most 20 of them".into())),
        ),
        (
            late,
            some,
            Some(FedError::Transport(
                "fedclient: endpoint URL returned only a part of the answer: Out of time".into(),
            )),
        ),
        // The status can be set to another one.
        (
            "200 OK\r\nX-SQL-State: S1TAT",
            some,
            Some(FedError::Transport(
                "fedclient: endpoint URL returned only a part of the answer: it ran out of time"
                    .into(),
            )),
        ),
        (
            "206 Partial Content",
            some,
            Some(FedError::Transport(
                "fedclient: endpoint URL returned only a part of the answer: it ran out of time"
                    .into(),
            )),
        ),
        ("200 OK\r\nX-SQL-State: 00000", some, None),
    ] {
        let url = server(head);
        let native = Endpoint::with_guard_native(&url, guard.clone());
        let signed = SignedHttp::from_guard(&guard).endpoint(&url);
        let ask = |endpoint: &Endpoint| endpoint.execute(&SubQuery::new(query));
        let named = |e: &str| e.replace("URL", &url);
        let want = match &problem {
            None => Ok(BODY.to_owned()),
            Some(FedError::Cut(e)) => Err(FedError::Cut(named(e))),
            Some(FedError::Transport(e)) => Err(FedError::Transport(named(e))),
            Some(e) => panic!("{e}"),
        };
        assert_eq!(ask(&native), want, "{head} {query}");
        // A private storage is not asked again for parts.
        let want = want.map_err(|e| match e {
            FedError::Cut(_) => FedError::Transport(e.to_string()),
            e => e,
        });
        assert_eq!(ask(&signed), want, "{head} {query}");
    }
}

/// Otherwise a source that ran out of time would seem to have no triples.
#[test]
fn a_probe_that_ran_out_of_time_says_nothing() {
    let url = server("206 Partial Content");
    let http = HttpFetcher::new().allow_private_host("127.0.0.1");
    let error = http.get(&format!("{url}?query=ASK%7B%7D"), "*/*").unwrap_err();
    assert!(error.contains("only a part of the answer"), "{error}");
}
