//! `LOAD <http://…>` against a server on this machine.
#![cfg(all(feature = "load-http", not(target_arch = "wasm32")))]

use sparq_core::Graph;
use sparq_engine::{
    query, update, update_in_place, update_in_place_with_budget, with_load_http,
    with_loaded_documents, DocumentError, LoadHttp, QueryBudget,
};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Answers every request with `respond(path)`, a whole HTTP response, and keeps the requests.
struct Server {
    host: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new(respond: impl Fn(&str) -> String + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(stream.try_clone().unwrap())
                    .lines()
                    .map(Result::unwrap);
                let request: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
                let path = request[0].split(' ').nth(1).unwrap().to_owned();
                seen.lock().unwrap().push(request.join("\n"));
                // The client hangs up on an answer that is too long.
                let _ = stream.write_all(respond(&path).as_bytes());
            }
        });
        Server { host, requests }
    }

    /// Serves `body` as `content_type` at every path.
    fn of(content_type: &'static str, body: &'static str) -> Self {
        Self::new(move |_| ok(content_type, body))
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.host)
    }

    fn requests(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn only(&self) -> LoadHttp {
        LoadHttp::new(true, [self.host.clone()])
    }
}

fn response(status: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
}

fn ok(content_type: &str, body: &str) -> String {
    response("200 OK", &format!("Content-Type: {content_type}\r\n"), body)
}

/// The dataset after `sparql`, one line for each triple. Both ways to apply an update must agree.
fn load(policy: &LoadHttp, sparql: &str) -> Result<Vec<String>, String> {
    let empty = Graph::load_str("", "turtle").unwrap();
    let lines = |g: &Graph| {
        let all = "SELECT ?g ?s ?p ?o { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
        let line = |row: &Vec<Option<oxrdf::Term>>| {
            let terms = row.iter().flatten().map(ToString::to_string);
            terms.collect::<Vec<_>>().join(" ")
        };
        let mut lines: Vec<_> = query(g, all).unwrap().rows.iter().map(line).collect();
        lines.sort();
        lines
    };
    let rebuilt = with_load_http(policy.clone(), || update(&empty, sparql)).map(|g| lines(&g));
    let mut graph = empty;
    let in_place = with_load_http(policy.clone(), || update_in_place(&mut graph, sparql));
    assert_eq!(rebuilt, in_place.map(|()| lines(&graph)));
    rebuilt
}

const TTL: &str = "PREFIX : <#> :a :p 1, 'é' . <b> :p </c> .";

#[test]
fn loads_a_document_into_a_graph() {
    let server = Server::of("text/turtle", TTL);
    let url = server.url("/dir/d");
    let host = server.url("");
    let expected = [
        format!("<{host}/dir/b> <{url}#p> <{host}/c>"),
        format!("<{url}#a> <{url}#p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        format!("<{url}#a> <{url}#p> \"é\""),
    ];
    assert_eq!(
        load(&server.only(), &format!("LOAD <{url}>")).unwrap(),
        expected
    );
    let into = expected.map(|line| format!("<http://e/g> {line}"));
    // The fragment is not part of the address.
    let sparql = format!("LOAD <{url}#a> INTO GRAPH <http://e/g>");
    assert_eq!(load(&server.only(), &sparql).unwrap(), into);
    let requests = server.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.starts_with("GET /dir/d HTTP/1.1\n")),
        "{requests:?}"
    );
    assert!(
        requests[0]
            .to_lowercase()
            .contains("\naccept: text/turtle, "),
        "{requests:?}"
    );
}

#[test]
fn reads_every_line_based_and_nested_format() {
    let triple = "<http://e/s> <http://e/p> <http://e/o>";
    for (content_type, path, body) in [
        ("application/n-triples", "/d", format!("{triple} .")),
        ("application/n-quads", "/d", format!("{triple} .")),
        ("application/trig", "/d", format!("{{ {triple} }}")),
        ("text/plain", "/d.nt?x", format!("{triple} .")),
        (
            "application/octet-stream",
            "/d.trig",
            format!("{{ {triple} }}"),
        ),
    ] {
        let server = Server::new(move |_| ok(content_type, &body));
        let found = load(&server.only(), &format!("LOAD <{}>", server.url(path)));
        assert_eq!(found.unwrap(), [triple], "{content_type}");
    }
}

#[test]
fn named_graphs_keep_their_names() {
    let trig = "PREFIX : <#> :s :p <o> . <a> { :s :p <o> }";
    let quads = "<http://e/s> <http://e/p> <http://e/o> <http://e/g> .";
    let server = Server::new(move |path| match path {
        "/d/t" => ok("application/trig", trig),
        _ => ok("application/n-quads", quads),
    });
    let policy = server.only();
    let (url, host) = (server.url("/d/t"), server.url(""));
    let triple = format!("<{url}#s> <{url}#p> <{host}/d/o>");
    let mut expected = [triple.clone(), format!("<{host}/d/a> {triple}")];
    expected.sort();
    assert_eq!(load(&policy, &format!("LOAD <{url}>")).unwrap(), expected);
    let url = server.url("/q");
    let found = load(&policy, &format!("LOAD <{url}>")).unwrap();
    assert_eq!(
        found,
        ["<http://e/g> <http://e/s> <http://e/p> <http://e/o>"]
    );

    // INTO GRAPH takes one graph. That is found out before the first operation.
    let insert = "INSERT DATA { <http://e/s> <http://e/p> 1 }";
    let into = |load: &str| format!("{insert} ; {load} <{url}> INTO GRAPH <http://e/into>");
    let mut graph = Graph::new();
    let update = into("LOAD");
    let error = with_load_http(policy.clone(), || update_in_place(&mut graph, &update));
    let error = error.unwrap_err();
    assert!(error.contains("the document has named graphs"), "{error}");
    assert_eq!(graph.len(), 0, "the first operation ran");
    let read = policy.read_documents(&update, &QueryBudget::default());
    assert!(matches!(read, Err(DocumentError::Failed(_))), "{read:?}");
    assert_eq!(load(&policy, &into("LOAD SILENT")).unwrap().len(), 1);
    // One LOAD of the document can fit, and another one not.
    let both = format!("LOAD <{url}> ; {}", into("LOAD SILENT"));
    assert_eq!(load(&policy, &both).unwrap().len(), 2);
}

#[test]
fn blank_nodes_of_two_documents_stay_apart() {
    let server = Server::of("text/turtle", "_:b <http://e/p> 1 . _:b <http://e/q> 2 .");
    let sparql = format!("LOAD <{}> ; LOAD <{}>", server.url("/1"), server.url("/2"));
    let policy = server.only();
    let graph = with_load_http(policy, || {
        update(&Graph::load_str("", "turtle").unwrap(), &sparql)
    })
    .unwrap();
    let count = |q: &str| query(&graph, q).unwrap().rows.len();
    assert_eq!(count("SELECT * { ?b <http://e/p> 1 ; <http://e/q> 2 }"), 2);
    assert_eq!(
        count("SELECT * { ?b <http://e/p> 1 . ?c <http://e/q> 2 }"),
        4
    );
}

#[test]
fn nothing_is_read_without_permission() {
    let server = Server::of("text/turtle", TTL);
    let port = server.host.rsplit(':').next().unwrap().to_owned();
    let sparql = format!("LOAD <{}>", server.url("/d"));
    let mut graph = Graph::load_str("", "turtle").unwrap();
    let error = update_in_place(&mut graph, &sparql).unwrap_err();
    assert!(
        error.starts_with("LOAD refused: no host is allowed"),
        "{error}"
    );
    assert!(update(&graph, &sparql).is_err());

    let list = |entries: &[&str]| entries.iter().map(ToString::to_string).collect::<Vec<_>>();
    // Strict: no other host than those. Not strict: also every host with a public address.
    let (strict, private) = (
        "\"127.0.0.1\" is not allowed",
        "only private or internal addresses",
    );
    for (policy, reason) in [
        (LoadHttp::new(true, []), strict),
        (
            LoadHttp::new(true, list(&["example.org", "127.0.0.1:1", "127.0.0.2"])),
            strict,
        ),
        (LoadHttp::new(false, []), private),
        (LoadHttp::new(false, list(&["127.0.0.1:1"])), private),
    ] {
        let error = load(&policy, &sparql).unwrap_err();
        assert!(
            error.contains("LOAD refused") && error.contains(reason),
            "{policy:?}: {error}"
        );
        let error = policy
            .read_documents(&sparql, &QueryBudget::default())
            .unwrap_err();
        assert!(
            matches!(error, DocumentError::Refused(_)),
            "{policy:?}: {error:?}"
        );
    }
    // SILENT hides the error, and nothing is read either.
    let silent = sparql.replace("LOAD", "LOAD SILENT");
    assert_eq!(load(&LoadHttp::new(true, []), &silent), Ok(vec![]));
    // Other names of the same address are not the listed one.
    let policy = LoadHttp::new(false, [format!("127.0.0.1:{port}")]);
    for host in [
        "localhost",
        "127.1",
        "0x7f.1",
        "2130706433",
        "[::ffff:127.0.0.1]",
    ] {
        let error = load(&policy, &format!("LOAD <http://{host}:{port}/d>")).unwrap_err();
        assert!(
            error.contains("LOAD refused") || error.contains("LOAD <"),
            "{host}: {error}"
        );
    }
    assert_eq!(server.requests(), 0);
    assert_eq!(load(&policy, &sparql).unwrap().len(), 3);
    let policy = LoadHttp::new(true, [format!("LocalHost:{port}")]);
    let sparql = format!("LOAD <HTTP://localHOST:{port}/d>");
    assert_eq!(load(&policy, &sparql).unwrap().len(), 3);
}

#[test]
fn a_document_that_grows_or_nests_too_much_is_refused() {
    let nested = |n: usize| {
        let (open, close) = ("<http://e/s> <http://e/p> <<( ".repeat(n), " )>>".repeat(n));
        format!("{open}<http://e/s> <http://e/p> 1{close} .")
    };
    let repeats = |namespace: usize, unit: &str| {
        let (namespace, objects) = ("x".repeat(namespace), unit.repeat(20_000));
        format!("PREFIX q: <http://q/{namespace}> q:s q:p {objects} 1 .")
    };
    for (content_type, body, loads) in [
        ("text/turtle", nested(3), true),
        ("text/turtle", nested(100_000), false),
        ("application/trig", nested(100_000), false),
        ("application/n-triples", nested(100_000), false),
        ("application/n-quads", nested(100_000), false),
        ("text/turtle", repeats(100, "q:a,"), true),
        ("text/turtle", repeats(20_000, "q:a,"), false),
        // The parser alone lets this pass.
        ("text/turtle", repeats(240, "q:a {| q:a q:a |},"), false),
    ] {
        let length = body.len();
        let server = Server::new(move |_| ok(content_type, &body));
        let sparql = format!("LOAD <{}>", server.url("/d"));
        let read = server
            .only()
            .read_documents(&sparql, &QueryBudget::default());
        assert_eq!(read.is_ok(), loads, "{content_type} {length}: {read:?}");
    }
}

#[test]
fn a_redirect_is_checked_and_sets_the_base() {
    let target = Server::of("text/turtle", "<x> <http://e/p> 1 .");
    let to = target.url("/new/d");
    let first = Server::new(move |path| match path {
        "/loop" => response("302 Found", "Location: /loop\r\n", ""),
        "/file" => response("302 Found", "Location: file:///etc/passwd\r\n", ""),
        _ => response("302 Found", &format!("Location: {to}\r\n"), ""),
    });
    let sparql = format!("LOAD <{}>", first.url("/old"));
    let error = load(&first.only(), &sparql).unwrap_err();
    assert!(error.contains("LOAD refused"), "{error}");
    assert_eq!(target.requests(), 0);

    let both = LoadHttp::new(true, [first.host.clone(), target.host.clone()]);
    let expected = format!(
        "<{}> <http://e/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        target.url("/new/x")
    );
    assert_eq!(load(&both, &sparql).unwrap(), [expected]);

    let before = first.requests();
    assert!(first
        .only()
        .read_documents(
            &format!("LOAD <{}>", first.url("/loop")),
            &QueryBudget::default()
        )
        .is_err());
    assert!(first.requests() - before <= 6);
    assert!(load(&first.only(), &format!("LOAD <{}>", first.url("/file"))).is_err());
}

#[test]
fn all_documents_are_read_once_and_before_the_first_operation() {
    let server = Server::new(|path| match path {
        "/none" => response("404 Not Found", "", "nothing here"),
        "/html" => ok("text/html", "<html></html>"),
        "/bad" => ok("text/turtle", "<a> <b>"),
        _ => ok("text/turtle", TTL),
    });
    let policy = server.only();
    let (good, insert) = (
        server.url("/d"),
        "INSERT DATA { <http://e/s> <http://e/p> 1 }",
    );
    let sparql = format!(
        "LOAD <{good}> INTO GRAPH <http://e/1> ; {insert} ; LOAD <{good}> INTO GRAPH <http://e/2>"
    );
    let documents = policy
        .read_documents(&sparql, &QueryBudget::default())
        .unwrap()
        .unwrap();
    assert_eq!(server.requests(), 1);
    assert!(format!("{documents:?}").contains(&good));
    for _ in 0..2 {
        let mut graph = Graph::load_str("", "turtle").unwrap();
        with_loaded_documents(&documents, || update_in_place(&mut graph, &sparql)).unwrap();
        assert_eq!((graph.len(), graph.named().len()), (1, 2));
        // They are the documents of that update, and of no other.
        let other = format!("LOAD <{}>", server.url("/other"));
        assert!(with_loaded_documents(&documents, || update_in_place(&mut graph, &other)).is_err());
    }
    assert_eq!(server.requests(), 1);

    for (path, reason) in [
        ("/none", "404"),
        ("/html", "text/html is not an RDF format"),
        ("/bad", ""),
    ] {
        let url = server.url(path);
        let mut graph = Graph::load_str("", "turtle").unwrap();
        let sparql = format!("{insert} ; LOAD <{url}>");
        let error =
            with_load_http(policy.clone(), || update_in_place(&mut graph, &sparql)).unwrap_err();
        assert!(error.contains(&url) && error.contains(reason), "{error}");
        assert_eq!(graph.len(), 0, "{path}: the first operation ran");
        assert_eq!(
            load(&policy, &format!("{insert} ; LOAD SILENT <{url}>"))
                .unwrap()
                .len(),
            1
        );
        // A LOAD without SILENT fails also after one with it.
        assert!(load(&policy, &format!("LOAD SILENT <{url}> ; LOAD <{url}>")).is_err());
    }
    // A fragment is not part of the request (RFC 9110 §7.1).
    let once = Server::of("text/turtle", TTL);
    let (one, other) = (once.url("/d#a"), once.url("/d#b"));
    let sparql = format!("LOAD <{one}> INTO GRAPH <{one}> ; LOAD <{other}> INTO GRAPH <{other}>");
    let documents = once.only().max_bytes(TTL.len() as u64).read_documents(&sparql, &QueryBudget::default());
    let empty = Graph::load_str("", "turtle").unwrap();
    let graph = with_loaded_documents(&documents.unwrap().unwrap(), || update(&empty, &sparql)).unwrap();
    assert_eq!((once.requests(), graph.named().len()), (1, 2));
    // An update without a document to read.
    assert!(policy
        .read_documents(
            "INSERT DATA { <http://e/load> <http://e/p> 1 }",
            &QueryBudget::default()
        )
        .unwrap()
        .is_none());
    assert!(policy
        .read_documents("LOAD <file:///d.ttl>", &QueryBudget::default())
        .unwrap()
        .is_none());
    assert!(policy
        .read_documents("LOAD nonsense", &QueryBudget::default())
        .unwrap()
        .is_none());

    // An update that announces its version is read too, and one that would be refused is not.
    let before = server.requests();
    for (label, requests) in [("1.2", 1), ("1.3", 0)] {
        let sparql = format!("VERSION '{label}' LOAD <{good}>");
        let documents = policy.read_documents(&sparql, &QueryBudget::default()).unwrap();
        assert_eq!(documents.is_some(), requests == 1, "{label}");
        assert_eq!(server.requests() - before, 1, "{label}");
    }
}

#[test]
fn an_answer_that_is_not_the_document_is_an_error() {
    let server = Server::new(|path| {
        response(&path[1..].replace('-', " "), "Content-Type: text/turtle\r\n", "<a> <b> 1 .")
    });
    let read = |status: &str| {
        let sparql = format!("LOAD <{}>", server.url(&format!("/{status}")));
        server.only().read_documents(&sparql, &QueryBudget::default())
    };
    // A copy that a proxy changed is still a document.
    for status in ["200-OK", "203-Non-Authoritative"] {
        assert!(read(status).is_ok(), "{status}");
    }
    for status in ["202-Accepted", "206-Partial", "300-Choices", "304-Unmodified"] {
        let error = read(status).unwrap_err().to_string();
        assert!(error.contains(&status[..3]), "{status}: {error}");
    }
}

#[test]
fn the_size_limit_holds_for_all_documents_together() {
    let server = Server::of("text/turtle", TTL);
    let length = TTL.len() as u64;
    let one = format!("LOAD <{}>", server.url("/1"));
    let two = format!("{one} ; LOAD <{}>", server.url("/2"));
    let read = |sparql: &str, max| {
        server
            .only()
            .max_bytes(max)
            .read_documents(sparql, &QueryBudget::default())
    };
    assert!(read(&one, length).is_ok() && read(&two, 2 * length).is_ok());
    for (sparql, max) in [
        (&one, length - 1),
        (&one, 0),
        (&two, 2 * length - 1),
        (&two, length),
    ] {
        let error = read(sparql, max).unwrap_err();
        assert!(matches!(error, DocumentError::TooLarge(_)), "{error:?}");
    }
    // Also without a Content-Length that says so.
    let endless = Server::new(|_| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/turtle\r\nConnection: close\r\n\r\n{}",
            "# \n".repeat(100_000)
        )
    });
    let error = endless.only().max_bytes(1000).read_documents(
        &format!("LOAD <{}>", endless.url("/")),
        &QueryBudget::default(),
    );
    assert!(
        matches!(error, Err(DocumentError::TooLarge(_))),
        "{error:?}"
    );
}

#[test]
fn the_time_limit_holds_for_all_documents_together() {
    let server = Server::new(|path| {
        std::thread::sleep(Duration::from_millis(if path == "/slow" {
            3000
        } else {
            0
        }));
        ok("text/turtle", TTL)
    });
    let start = Instant::now();
    let slow = server.url("/slow");
    let policy = server.only().timeout(Duration::from_millis(200));
    let error = policy
        .read_documents(&format!("LOAD <{slow}>"), &QueryBudget::default())
        .unwrap_err();
    assert!(matches!(error, DocumentError::TimedOut(_)), "{error:?}");
    // The first document takes all the time there is, so the second is not asked for.
    let sparql = format!("LOAD SILENT <{slow}> ; LOAD <{}>", server.url("/fast"));
    let error = policy
        .read_documents(&sparql, &QueryBudget::default())
        .unwrap_err();
    assert!(matches!(error, DocumentError::TimedOut(_)), "{error:?}");
    // The deadline of the update counts too, with the message of a deadline.
    let budget = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_millis(200)),
        ..Default::default()
    };
    let mut graph = Graph::load_str("", "turtle").unwrap();
    let sparql = format!("LOAD <{slow}>");
    let error = with_load_http(server.only(), || {
        update_in_place_with_budget(&mut graph, &sparql, &budget)
    });
    assert_eq!(error, Err("query budget exceeded (timeout)".to_owned()));
    assert!(start.elapsed() < Duration::from_millis(2500));
}

#[test]
fn loaded_triples_count_for_the_budget() {
    let server = Server::of("text/turtle", TTL);
    for silent in ["", "SILENT"] {
        let sparql = format!("LOAD {silent} <{}>", server.url("/d"));
        let run = |budget: QueryBudget| {
            let mut graph = Graph::load_str("", "turtle").unwrap();
            with_load_http(server.only(), || {
                update_in_place_with_budget(&mut graph, &sparql, &budget)
            })
        };
        let rows = |n| QueryBudget {
            max_rows: Some(n),
            ..Default::default()
        };
        assert_eq!(run(rows(3)), Ok(()));
        assert_eq!(
            run(rows(2)),
            Err("query budget exceeded (max-rows)".to_owned())
        );
        let bytes = |n| QueryBudget {
            max_bytes: Some(n),
            ..Default::default()
        };
        assert_eq!(run(bytes(10_000)), Ok(()));
        assert_eq!(
            run(bytes(100)),
            Err("query budget exceeded (max-bytes)".to_owned())
        );
    }
}

#[test]
fn the_permission_ends_with_its_scope() {
    let server = Server::of("text/turtle", TTL);
    let sparql = format!("LOAD <{}>", server.url("/d"));
    let graph = Graph::load_str("", "turtle").unwrap();
    with_load_http(server.only(), || {
        with_load_http(LoadHttp::new(true, []), || {
            assert!(update(&graph, &sparql).is_err())
        });
        assert!(update(&graph, &sparql).is_ok());
        assert!(std::thread::scope(|s| s
            .spawn(|| update(&graph, &sparql).is_err())
            .join()
            .unwrap()));
        let caught =
            std::panic::catch_unwind(|| with_load_http(LoadHttp::new(true, []), || panic!("stop")));
        assert!(caught.is_err() && update(&graph, &sparql).is_ok());
    });
    assert!(update(&graph, &sparql).is_err());
    assert_eq!(server.requests(), 2);
}

/// `SERVICE` has a permission of its own.
#[cfg(feature = "service")]
#[test]
fn service_and_load_have_separate_permissions() {
    let server = Server::of("text/turtle", TTL);
    let sparql = format!("LOAD <{}>", server.url("/d"));
    let graph = Graph::load_str("", "turtle").unwrap();
    let host = server.host.clone();
    sparq_engine::with_service_egress_policy(true, [host.clone()], || {
        assert!(update(&graph, &sparql).is_err())
    });
    let service = format!(
        "SELECT * {{ SERVICE <{}> {{ ?s ?p ?o }} }}",
        server.url("/")
    );
    let error = with_load_http(server.only(), || query(&graph, &service))
        .err()
        .unwrap();
    assert!(
        error.contains(sparq_engine::SERVICE_EGRESS_REFUSED_MARKER),
        "{error}"
    );
    assert_eq!(server.requests(), 0);
}
