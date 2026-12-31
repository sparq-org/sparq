#![cfg(feature = "protocol-drivers")]

use sparq_metamorph::driver::{build_request_parts, EndpointConfig, HttpSparqlEngine, QueryMethod};
use sparq_metamorph::{FailureKind, SparqlEngine};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

#[test]
fn url_parameters_precede_fragments() {
    let mut config = EndpointConfig::generic("fixture", "http://example.org/query#tab?old");
    config.method = QueryMethod::Get;
    let request = build_request_parts(&config, "ASK {}");
    assert_eq!(
        request.url.split('#').next(),
        Some("http://example.org/query?query=ASK+%7B%7D")
    );
    config.method = QueryMethod::PostSparqlQuery;
    config.query_url = "http://example.org/query?a=1#tab".into();
    config.extra_params.push(("mode".into(), "a+b".into()));
    let request = build_request_parts(&config, "ASK {}");
    assert_eq!(
        request.url.split('#').next(),
        Some("http://example.org/query?a=1&mode=a%2Bb")
    );
}

#[test]
fn default_body_limit_is_64_mib() {
    let config = EndpointConfig::generic("fixture", "http://example.org");
    assert_eq!(config.max_body_bytes, 67_108_864);
}

fn endpoint(response: &'static str) -> (EndpointConfig, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/query", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&stream).lines();
        let request = lines.next().unwrap().unwrap();
        for line in lines {
            if line.unwrap().is_empty() {
                break;
            }
        }
        stream.write_all(response.as_bytes()).unwrap();
        request
    });
    let mut config = EndpointConfig::generic("fixture", &url);
    config.method = QueryMethod::Get;
    (config, handle)
}

#[test]
fn get_sends_the_query_and_honours_the_body_limit() {
    let response =
        "HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"boolean\":true}";
    for limit in [15, 16] {
        let (mut config, handle) = endpoint(response);
        config.max_body_bytes = limit;
        let result = HttpSparqlEngine::new(config).select("ASK {}");
        assert_eq!(
            handle.join().unwrap(),
            "GET /query?query=ASK+%7B%7D HTTP/1.1"
        );
        if limit == 15 {
            assert_eq!(result.unwrap_err().kind, FailureKind::Transport);
        } else {
            assert!(matches!(
                result,
                Ok(sparq_difftest::QueryResults::Boolean(true))
            ));
        }
    }
}

#[test]
fn non_success_status_takes_precedence_over_the_body() {
    let (config, handle) = endpoint("HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n");
    let failure = HttpSparqlEngine::new(config).select("ASK {}").unwrap_err();
    handle.join().unwrap();
    assert_eq!(failure.kind, FailureKind::HttpStatus(304));
}
