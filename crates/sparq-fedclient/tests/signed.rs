//! Which requests of [`SignedHttp`] carry credentials, read from the bytes that arrive.
#![cfg(feature = "fedclient")]

use sparq_fedclient::discovery::Fetcher;
use sparq_fedclient::{EgressGuard, FederatedSource, SignedHttp, Storage, SubQuery, Transport};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const QUERY: &str = "SELECT * { ?s ?p \"a&b\" }";

#[derive(Debug, Clone)]
struct Request {
    /// The method and the target, such as `GET /a`.
    line: String,
    headers: Vec<String>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|line| {
            let (found, value) = line.split_once(": ")?;
            found.eq_ignore_ascii_case(name).then_some(value)
        })
    }
}

/// An HTTP server that keeps what it gets. `answer` takes the target of a request.
struct Server {
    url: String,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    fn start(answer: impl Fn(&str) -> String + Send + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::<Mutex<Vec<Request>>>::default();
        let keep = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    match line.trim_end() {
                        "" => break,
                        line => head.push(line.to_owned()),
                    }
                }
                if head.is_empty() {
                    continue;
                }
                let line = head.remove(0).replace(" HTTP/1.1", "");
                let mut request = Request {
                    line,
                    headers: head,
                    body: String::new(),
                };
                let length = request.header("content-length").unwrap_or("0");
                let mut body = vec![0; length.parse().unwrap()];
                reader.read_exact(&mut body).unwrap();
                request.body = String::from_utf8(body).unwrap();
                let answer = answer(request.line.split_once(' ').unwrap().1);
                keep.lock().unwrap().push(request);
                // The client may have given up.
                let _ = reader.get_mut().write_all(answer.as_bytes());
            }
        });
        Server { url, seen }
    }

    fn ok() -> Server {
        Server::start(|_| ok())
    }

    fn seen(&self) -> Vec<Request> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }

    fn storage(&self, path: &str, token: &str) -> Storage {
        Storage::new(&format!("{}{path}", self.url))
            .unwrap()
            .bearer(token)
    }
}

fn ok() -> String {
    "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone".to_owned()
}

fn redirect(status: u16, to: &str) -> String {
    format!(
        "HTTP/1.1 {status} Moved\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

fn client() -> SignedHttp {
    SignedHttp::from_guard(&EgressGuard::deny_private().allow_host("127.0.0.1"))
}

#[test]
fn queries_and_fetches_in_a_storage_carry_its_token() {
    let server = Server::ok();
    let http = client().with_storage(server.storage("/alice/", "t1"));
    let endpoint = format!("{}/alice/sparql", server.url);

    assert_eq!(http.fetch(&endpoint, QUERY).unwrap(), "done");
    assert_eq!(http.get(&endpoint, "text/turtle").unwrap(), "done");
    let sub = SubQuery::new(QUERY);
    assert_eq!(http.endpoint(&endpoint).execute(&sub).unwrap(), "done");

    let [query, get, source] = server.seen().try_into().unwrap();
    for post in [query, source] {
        assert_eq!(post.line, "POST /alice/sparql");
        assert_eq!(post.header("authorization"), Some("Bearer t1"));
        let accept = "application/sparql-results+json";
        assert_eq!(post.header("accept"), Some(accept));
        let form = "application/x-www-form-urlencoded";
        assert_eq!(post.header("content-type"), Some(form));
        let body = "query=SELECT%20%2A%20%7B%20%3Fs%20%3Fp%20%22a%26b%22%20%7D";
        assert_eq!(post.body, body);
    }
    assert_eq!(get.line, "GET /alice/sparql");
    assert_eq!(get.header("authorization"), Some("Bearer t1"));
    assert_eq!(get.header("accept"), Some("text/turtle"));
    assert_eq!(get.header("content-type"), None);
}

#[test]
fn requests_outside_the_storages_carry_no_token() {
    let (server, other) = (Server::ok(), Server::ok());
    let http = client().with_storage(server.storage("/alice", "t1"));
    for path in [
        "/",
        "/alice2",
        "/bob/sparql",
        "/alice/../bob",
        "/alice/%2e%2e%2Fbob",
    ] {
        http.fetch(&format!("{}{path}", server.url), QUERY).unwrap();
        http.get(&format!("{}{path}", server.url), "*/*").unwrap();
    }
    http.fetch(&format!("{}/alice/sparql", other.url), QUERY)
        .unwrap();
    let seen = [server.seen(), other.seen()].concat();
    assert_eq!(seen.len(), 11);
    for request in seen {
        assert_eq!(request.header("authorization"), None, "{request:?}");
    }
}

#[test]
fn the_longest_path_and_the_last_token_win() {
    let server = Server::ok();
    let http = client()
        .with_storage(server.storage("/a/b", "inner"))
        .with_storage(server.storage("", "old"))
        .with_storage(server.storage("/", "outer"));
    for path in ["/a/b", "/a/b/c", "/a/bc", "/"] {
        http.get(&format!("{}{path}", server.url), "*/*").unwrap();
    }
    let tokens = server.seen();
    let tokens: Vec<_> = tokens.iter().map(|r| r.header("authorization")).collect();
    let (inner, outer) = (Some("Bearer inner"), Some("Bearer outer"));
    assert_eq!(tokens, [inner, inner, outer, outer]);
}

#[test]
fn a_redirect_inside_the_storage_is_signed_again() {
    let server = Server::start(|target| match target.strip_prefix("/a/") {
        Some("end") => ok(),
        Some(status) => redirect(status.parse().unwrap(), "end#top"),
        None => redirect(308, "/a/307"),
    });
    let calls = Arc::<Mutex<Vec<String>>>::default();
    let log = calls.clone();
    let storage = Storage::new(&server.url).unwrap();
    let http = client().with_storage(storage.sign_with(move |method, url| {
        let mut log = log.lock().unwrap();
        log.push(format!("{method} {url}"));
        Ok(vec![("DPoP".to_owned(), format!("proof{}", log.len()))])
    }));

    for start in ["/a/301", "/a/302", "/a/307", "/a/308", "/start"] {
        http.fetch(&format!("{}{start}", server.url), QUERY)
            .unwrap();
        let seen = server.seen();
        let last = seen.last().unwrap();
        assert_eq!(last.line, "POST /a/end", "{start}");
        assert_eq!(last.body, seen[0].body);
        let signed: Vec<_> = seen.iter().map(|r| r.header("dpop").unwrap()).collect();
        let calls = std::mem::take(&mut *calls.lock().unwrap());
        assert_eq!(calls.len(), signed.len());
        for (i, (call, request)) in calls.iter().zip(&seen).enumerate() {
            assert_eq!(signed[i], format!("proof{}", i + 1));
            let (method, target) = request.line.split_once(' ').unwrap();
            assert_eq!(*call, format!("{method} {}{target}", server.url));
        }
    }

    // `303 See Other` names a document with the answer.
    http.fetch(&format!("{}/a/303", server.url), QUERY).unwrap();
    let [_, last] = server.seen().try_into().unwrap();
    assert_eq!(last.line, "GET /a/end");
    assert_eq!(last.body, "");
    assert_eq!(last.header("content-type"), None);
    assert_eq!(last.header("dpop"), Some("proof2"));
}

#[test]
fn a_redirect_out_of_the_storage_is_an_error() {
    let elsewhere = Server::ok();
    let to = elsewhere.url.clone();
    let server = Server::start(move |target| match target {
        "/alice/other-server" => redirect(307, &format!("{to}/alice/")),
        "/alice/other-storage" => redirect(302, "/bob/sparql"),
        _ => ok(),
    });
    let http = client()
        .with_storage(server.storage("/alice", "t1"))
        .with_storage(server.storage("/bob", "t2"))
        .with_storage(elsewhere.storage("/alice", "t3"));
    for path in ["/alice/other-server", "/alice/other-storage"] {
        let url = format!("{}{path}", server.url);
        for result in [http.fetch(&url, QUERY), http.get(&url, "*/*")] {
            let error = result.unwrap_err();
            assert!(error.contains("redirected out of its storage"), "{error}");
        }
    }
    assert_eq!(server.seen().len(), 4);
    assert_eq!(elsewhere.seen().len(), 0);
}

/// Else a public source could query a pod with the reader's rights.
#[test]
fn a_public_source_that_redirects_into_a_storage_gets_no_token() {
    let pod = Server::ok();
    let to = format!("{}/sparql", pod.url);
    let public = Server::start(move |_| redirect(307, &to));
    let http = client().with_storage(pod.storage("", "t1"));
    http.fetch(&public.url, QUERY).unwrap();
    let [request] = pod.seen().try_into().unwrap();
    assert_eq!(request.line, "POST /sparql");
    assert_eq!(request.header("authorization"), None);
}

#[test]
fn a_query_names_the_default_graph_of_its_storage() {
    let server = Server::ok();
    let http = client()
        .with_storage(server.storage("/a", "t1").default_graph("urn:g?x=1&y"))
        .with_storage(server.storage("/b", "t2"));
    let url = |path| format!("{}{path}", server.url);
    http.fetch(&url("/a"), "ASK {}").unwrap();
    http.get(&url("/a?query=ASK%7B%7D"), "*/*").unwrap();
    // No query: a service description or a VoID document.
    http.get(&url("/a?myquery=1"), "*/*").unwrap();
    http.get(&url("/a"), "*/*").unwrap();
    http.fetch(&url("/b"), "ASK {}").unwrap();
    // The token stays, and `http` itself doesn't change.
    http.without_default_graphs()
        .fetch(&url("/a"), "ASK {}")
        .unwrap();
    http.fetch(&url("/a"), "ASK {}").unwrap();
    let seen = server.seen();
    for request in seen.iter().filter(|r| r.line.contains("/a")) {
        assert_eq!(request.header("authorization"), Some("Bearer t1"));
    }
    let seen: Vec<_> = seen
        .iter()
        .map(|r| r.line.clone() + " " + &r.body)
        .collect();
    let graph = "default-graph-uri=urn%3Ag%3Fx%3D1%26y";
    assert_eq!(
        seen,
        [
            format!("POST /a query=ASK%20%7B%7D&{graph}"),
            format!("GET /a?query=ASK%7B%7D&{graph} "),
            "GET /a?myquery=1 ".to_owned(),
            "GET /a ".to_owned(),
            "POST /b query=ASK%20%7B%7D".to_owned(),
            "POST /a query=ASK%20%7B%7D".to_owned(),
            format!("POST /a query=ASK%20%7B%7D&{graph}"),
        ]
    );
}

#[test]
fn a_request_that_cannot_be_signed_is_not_sent() {
    let server = Server::ok();
    let storage = || Storage::new(&server.url).unwrap();
    for (storage, why) in [
        (
            storage().sign_with(|_, _| Err("the token has expired".into())),
            "has expired",
        ),
        (
            storage().bearer("secret\nX: y"),
            "\"Authorization\" is invalid",
        ),
        (
            storage().sign_with(|_, _| Ok(vec![("a b".into(), "secret".into())])),
            "\"a b\" is invalid",
        ),
    ] {
        let error = client()
            .with_storage(storage)
            .fetch(&server.url, QUERY)
            .unwrap_err();
        assert!(error.contains(why) && !error.contains("secret"), "{error}");
    }
    assert_eq!(server.seen().len(), 0);
}

#[test]
fn errors_name_the_url_and_the_status() {
    let server = Server::start(|_| {
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
    });
    let error = client().fetch(&server.url, QUERY).unwrap_err();
    assert!(
        error.contains(&server.url) && error.contains("401"),
        "{error}"
    );
    let error = client().get("http://[", "*/*").unwrap_err();
    assert!(error.contains("http://["), "{error}");
    let server = Server::start(|_| redirect(302, "http://["));
    let error = client().fetch(&server.url, QUERY).unwrap_err();
    assert!(error.contains("redirects to no URL"), "{error}");
}

#[test]
fn redirects_end() {
    let server = Server::start(|_| redirect(307, "/"));
    let error = client().fetch(&server.url, QUERY).unwrap_err();
    assert!(error.contains("redirected too often"), "{error}");
    assert_eq!(server.seen().len(), 6);
}

#[test]
fn the_timeout_covers_the_redirects() {
    let server = Server::start(|_| {
        std::thread::sleep(Duration::from_millis(400));
        redirect(307, "/")
    });
    let start = Instant::now();
    let error = client()
        .with_timeout(Duration::from_millis(600))
        .fetch(&server.url, QUERY)
        .unwrap_err();
    assert!(error.contains("timeout"), "{error}");
    assert!(start.elapsed() < Duration::from_millis(1100));
}

#[test]
fn private_hosts_stay_refused_until_the_guard_allows_them() {
    let server = Server::ok();
    let http =
        SignedHttp::from_guard(&EgressGuard::deny_private()).with_storage(server.storage("", "t1"));
    for result in [http.fetch(&server.url, QUERY), http.get(&server.url, "*/*")] {
        let error = result.unwrap_err();
        assert!(error.contains("egress refused"), "{error}");
    }
    let source = http.endpoint(server.url.as_str());
    assert!(source.execute(&SubQuery::new(QUERY)).is_err());
    assert_eq!(server.seen().len(), 0);
}
