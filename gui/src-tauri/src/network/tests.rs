use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// Answers every question the same way and keeps the questions.
struct User {
    agrees: bool,
    asked: Arc<Mutex<Vec<String>>>,
}

impl User {
    fn who(agrees: bool) -> Self {
        let asked = Arc::default();
        Self { agrees, asked }
    }

    fn ask(&self) -> Arc<Ask> {
        let (agrees, asked) = (self.agrees, Arc::clone(&self.asked));
        Arc::new(move |question| {
            lock(&asked).push(question.to_string());
            agrees
        })
    }

    fn questions(&self) -> Vec<String> {
        lock(&self.asked).clone()
    }
}

fn url(address: &str) -> Url {
    Url::parse(address).unwrap()
}

fn list(entries: &[&str]) -> Vec<String> {
    entries.iter().map(ToString::to_string).collect()
}

#[test]
fn a_server_is_asked_about_once_and_any_other_again() {
    let (consent, user) = (Consent::default(), User::who(true));
    let ask = user.ask();
    for address in [
        "https://example.org/a",
        "https://example.org/b?c",
        "https://example.org:443/",
    ] {
        consent.permit_url(&url(address), None, &*ask).unwrap();
    }
    assert_eq!(user.questions().len(), 1);
    assert!(user.questions()[0].contains("\n\nhttps://example.org"));

    for other in [
        "http://example.org/",
        "https://example.org:8443/",
        "https://www.example.org/",
    ] {
        consent.permit_url(&url(other), None, &*ask).unwrap();
    }
    assert_eq!(user.questions().len(), 4);
}

#[test]
fn a_refusal_stops_the_request_but_does_not_last() {
    let consent = Consent::default();
    let target = url("https://example.org/");
    let refusal = consent.permit_url(&target, None, &*User::who(false).ask());
    assert_eq!(
        refusal.unwrap_err(),
        "You did not allow a connection to https://example.org."
    );
    let user = User::who(true);
    consent.permit_url(&target, None, &*user.ask()).unwrap();
    assert_eq!(user.questions().len(), 1);
}

/// The server tool sends several requests at once: they share one dialog and its answer.
#[test]
fn requests_that_wait_for_the_same_dialog_share_its_answer() {
    for agrees in [true, false] {
        let consent = Consent::default();
        let dialogs = Arc::new(AtomicUsize::new(0));
        let waiting = Arc::new(AtomicUsize::new(0));
        let ask: Arc<Ask> = {
            let (dialogs, waiting) = (Arc::clone(&dialogs), Arc::clone(&waiting));
            Arc::new(move |_| {
                dialogs.fetch_add(1, Ordering::SeqCst);
                // Leave the dialog open until all four have asked.
                while waiting.load(Ordering::SeqCst) < 4 {
                    std::thread::yield_now();
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                agrees
            })
        };
        let answers: Vec<bool> = std::thread::scope(|scope| {
            let run = || {
                waiting.fetch_add(1, Ordering::SeqCst);
                let target = url("https://example.org/");
                consent.permit_url(&target, None, &*ask).is_ok()
            };
            let runs: Vec<_> = (0..4).map(|_| scope.spawn(run)).collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        assert_eq!(answers, [agrees; 4]);
        assert_eq!(dialogs.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn the_question_names_what_matters_about_the_connection() {
    let question = |address: &str, sender| {
        let user = User::who(true);
        let consent = Consent::default();
        consent
            .permit_url(&url(address), sender, &*user.ask())
            .unwrap();
        user.questions().remove(0)
    };
    let open = "not encrypted";
    assert!(question("http://example.org/", None).contains(open));
    for safe in [
        "https://example.org/",
        "http://localhost:3030/",
        "http://127.0.0.1:3030/",
        "http://[::1]:3030/",
    ] {
        assert!(!question(safe, None).contains(open), "{safe}");
    }
    let redirected = question("https://example.org/", Some("https://w3id.org"));
    assert!(redirected.contains("https://w3id.org passes the request on"));
    // A look-alike letter shows in the ASCII form.
    assert!(question("https://b\u{430}nk.org/", None).contains("https://xn--bnk-6cd.org"));
}

#[test]
fn pages_in_the_browser_have_an_answer_of_their_own() {
    let consent = Consent::default();
    let page = url("https://example.org/a?b");
    assert_eq!(
        consent.permit_page(&page, &*User::who(false).ask()),
        Ok(false)
    );
    let user = User::who(true);
    for page in [&page, &url("https://example.org/c")] {
        assert_eq!(consent.permit_page(page, &*user.ask()), Ok(true));
    }
    assert_eq!(user.questions().len(), 1);
    assert!(user.questions()[0].contains("browser?\n\nhttps://example.org\n"));
    // It does not let the app itself connect.
    consent.permit_url(&page, None, &*user.ask()).unwrap();
    assert_eq!(user.questions().len(), 2);
    // Where the app may connect, a page needs no question.
    let server = url("https://id.example.org/");
    consent.permit_url(&server, None, &*user.ask()).unwrap();
    let nobody = User::who(false);
    let page = url("https://id.example.org/authorize?x");
    assert_eq!(consent.permit_page(&page, &*nobody.ask()), Ok(true));
    let other_port = url("https://id.example.org:8443/authorize");
    assert_eq!(consent.permit_page(&other_port, &*nobody.ask()), Ok(false));
    consent
        .permit_service(&list(&["example.org"]), &*user.ask())
        .unwrap();
    assert_eq!(
        consent.list(),
        [
            "https://example.org (pages in your browser)",
            "example.org (queries with SERVICE)",
            "https://example.org",
            "https://id.example.org",
        ]
    );
}

#[test]
fn service_entries_are_asked_about_together_and_must_look_like_hosts() {
    let (consent, user) = (Consent::default(), User::who(true));
    let entries = list(&["dbpedia.org", " *.example.org ", "", "localhost:3030"]);
    consent.permit_service(&entries, &*user.ask()).unwrap();
    assert_eq!(user.questions().len(), 1);
    assert!(user.questions()[0].contains("\n\ndbpedia.org\n*.example.org\nlocalhost:3030\n\n"));

    // Only the new one is asked about.
    let more = list(&["dbpedia.org", "query.example.com"]);
    consent.permit_service(&more, &*user.ask()).unwrap();
    assert!(user.questions()[1].contains("servers?\n\nquery.example.com\n\n"));

    // An agreement about SERVICE is not one about other requests, nor the other way round.
    assert!(!consent.allows("https://dbpedia.org"));

    let refusal = consent.permit_service(&list(&["example.net"]), &*User::who(false).ask());
    assert!(refusal.is_err());
    for odd in [
        "a.org\nand nothing else",
        "\u{202e}gro.a",
        "a b",
        &"a".repeat(261),
    ] {
        let asked = user.questions().len();
        assert!(
            consent.permit_service(&list(&[odd]), &*user.ask()).is_err(),
            "{odd:?}"
        );
        assert_eq!(user.questions().len(), asked);
    }
}

#[test]
fn a_long_service_list_takes_several_dialogs() {
    let (consent, user) = (Consent::default(), User::who(true));
    let entries: Vec<String> = (0..25).map(|i| format!("host{i}.example")).collect();
    consent.permit_service(&entries, &*user.ask()).unwrap();
    assert_eq!(user.questions().len(), 3);
    assert!(entries
        .iter()
        .all(|e| consent.allows(&format!("SERVICE {e}"))));
}

#[test]
fn answers_outlive_the_app_until_they_are_forgotten() {
    let directory = std::env::temp_dir().join(format!("sparq-consent-{}", std::process::id()));
    let file = directory.join("local/allowed-servers.json");
    let target = url("https://example.org/");
    let user = User::who(true);
    let started = || {
        let consent = Consent::default();
        consent.load(file.clone());
        consent
    };

    started().permit_url(&target, None, &*user.ask()).unwrap();
    started().permit_url(&target, None, &*user.ask()).unwrap();
    assert_eq!(user.questions().len(), 1);

    started().change(BTreeSet::clear).unwrap();
    assert!(!started().allows("https://example.org"));

    // A damaged file allows nothing.
    std::fs::write(&file, "[\"https://example.org\"").unwrap();
    assert!(!started().allows("https://example.org"));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_window_stays_in_the_app() {
    for own in [
        "tauri://localhost/",
        "tauri://localhost/index.html?x#y",
        "http://tauri.localhost/",
        "https://tauri.localhost/",
        "blob:tauri://localhost/0b0c",
        "about:blank",
    ] {
        assert!(is_app_page(&url(own), false), "{own}");
    }
    for other in [
        "https://example.org/?data=1",
        "http://localhost/",
        "http://localhost:3001/",
        "tauri://example.org/",
        "https://tauri.localhost.example.org/",
        "file:///etc/passwd",
        "data:text/html,x",
        "mailto:a@example.org?body=x",
    ] {
        assert!(!is_app_page(&url(other), false), "{other}");
    }
    assert!(is_app_page(&url("http://localhost:3001/"), true));
    assert!(!is_app_page(&url("http://localhost:3002/"), true));
}

/// The page is held to its own files: every other connection has to go through this module.
#[test]
fn the_page_may_connect_only_to_the_app() {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
    let csp = config["app"]["security"]["csp"].as_str().unwrap();
    let rule = |name: &str| {
        let mut rules = csp.split(';').map(str::trim);
        rules
            .find_map(|rule| rule.strip_prefix(name))
            .map(str::trim)
    };
    assert_eq!(
        rule("connect-src "),
        Some("'self' ipc: http://ipc.localhost")
    );
    assert_eq!(rule("default-src "), Some("'self'"));
    assert_eq!(rule("img-src "), Some("'self' data:"));
    assert_eq!(rule("form-action "), Some("'self'"));
}

#[cfg(not(feature = "federation"))]
#[test]
fn a_build_without_a_client_says_what_is_missing() {
    let request = HttpRequest {
        url: "https://example.org/".into(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        follow: true,
    };
    let answer = http_request("1".into(), request, tauri::ipc::Channel::new(|_| Ok(())));
    assert!(answer.unwrap_err().contains("--features federation"));
}

#[cfg(feature = "federation")]
mod requests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Duration;

    use tauri::async_runtime::block_on;
    use tauri::ipc::InvokeResponseBody;

    use super::super::exchange::run;
    use super::*;

    /// A request as the test server saw it, header names in lower case.
    #[derive(Debug)]
    struct Seen {
        line: String,
        headers: HashMap<String, String>,
        body: String,
    }

    /// A server on this machine that answers its connections one after the other with `answer`.
    struct Server {
        address: String,
        seen: Receiver<Seen>,
    }

    fn serve(answer: impl Fn(&Seen, &mut TcpStream) + Send + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (tell, seen) = channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let mut line = String::new();
                let mut next = |reader: &mut BufReader<TcpStream>| {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    line.trim_end().to_string()
                };
                let first = next(&mut reader);
                let mut headers = HashMap::new();
                while let Some((name, value)) = next(&mut reader).split_once(": ") {
                    headers.insert(name.to_ascii_lowercase(), value.to_string());
                }
                let length = headers.get("content-length");
                let mut body = vec![0; length.map_or(0, |n| n.parse().unwrap())];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let seen = Seen {
                    line: first,
                    headers,
                    body,
                };
                answer(&seen, reader.get_mut());
                if tell.send(seen).is_err() {
                    return;
                }
            }
        });
        Server { address, seen }
    }

    fn reply(stream: &mut TcpStream, head: &str, body: &[u8]) {
        let length = body.len();
        let head =
            format!("HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
        // The other side may have gone already.
        let _ = stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body));
    }

    fn get(url: String) -> HttpRequest {
        HttpRequest {
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            follow: true,
        }
    }

    fn with_headers(mut request: HttpRequest, headers: &[(&str, &str)]) -> HttpRequest {
        let owned = headers.iter().map(|(n, v)| (n.to_string(), v.to_string()));
        request.headers = owned.collect();
        request
    }

    struct Answer {
        head: HttpHead,
        body: Vec<u8>,
        pieces: usize,
        end: serde_json::Value,
    }

    fn send(request: HttpRequest, user: &User) -> Result<Answer, String> {
        send_as(&HttpRuns::default(), &Consent::default(), request, user)
    }

    fn send_as(
        runs: &HttpRuns,
        consent: &Consent,
        request: HttpRequest,
        user: &User,
    ) -> Result<Answer, String> {
        let (tell, told) = channel();
        let deliver = move |piece| tell.send(piece).is_ok();
        let deliver = Mutex::new(deliver);
        let deliver = move |piece| (lock(&deliver))(piece);
        let running = run(
            runs,
            "id".into(),
            consent.clone(),
            user.ask(),
            request,
            deliver,
        );
        let head = block_on(running)?;
        let (body, pieces, end) = collect(&told);
        Ok(Answer {
            head,
            body,
            pieces,
            end,
        })
    }

    fn collect(told: &Receiver<InvokeResponseBody>) -> (Vec<u8>, usize, serde_json::Value) {
        let (mut body, mut pieces) = (Vec::new(), 0);
        loop {
            match told.recv_timeout(Duration::from_secs(20)).unwrap() {
                InvokeResponseBody::Raw(piece) => {
                    pieces += 1;
                    body.extend(piece);
                }
                InvokeResponseBody::Json(end) => {
                    return (body, pieces, serde_json::from_str(&end).unwrap());
                }
            }
        }
    }

    #[test]
    fn a_request_arrives_as_it_was_given_and_its_answer_comes_back() {
        let server = serve(|_, stream| {
            let head =
                "201 Created\r\nContent-Type: application/n-triples\r\nX-Note: a\r\nX-Note: b";
            reply(stream, head, b"<a:b> <a:b> <a:b> .");
        });
        let mut request = with_headers(
            get(format!("{}/sparql?x=%C3%A9#part", server.address)),
            &[
                ("Authorization", "Bearer k"),
                ("Content-Type", "application/sparql-query"),
            ],
        );
        request.method = "POST".into();
        request.body = Some("ASK { ?é ?p ?o }".into());

        let answer = send(request, &User::who(true)).unwrap();
        assert_eq!(
            (answer.head.status, answer.head.status_text.as_str()),
            (201, "Created")
        );
        assert_eq!(
            answer.head.url,
            format!("{}/sparql?x=%C3%A9", server.address)
        );
        let notes = answer
            .head
            .headers
            .iter()
            .filter(|(name, _)| name == "x-note");
        assert_eq!(
            notes.map(|(_, value)| value.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(answer.body, b"<a:b> <a:b> <a:b> .");
        assert_eq!(answer.end, serde_json::json!({ "done": true }));

        let seen = server.seen.recv().unwrap();
        assert_eq!(seen.line, "POST /sparql?x=%C3%A9 HTTP/1.1");
        assert_eq!(seen.headers["authorization"], "Bearer k");
        assert_eq!(seen.headers["content-type"], "application/sparql-query");
        assert!(seen.headers["user-agent"].starts_with("sparq/"));
        assert_eq!(seen.body, "ASK { ?é ?p ?o }");
    }

    #[test]
    fn nothing_is_sent_without_the_users_consent() {
        let server = serve(|_, stream| reply(stream, "200 OK", b"x"));
        let refusal = send(get(server.address.clone()), &User::who(false))
            .err()
            .unwrap();
        assert!(refusal.starts_with("You did not allow a connection to http://127.0.0.1:"));
        assert!(server
            .seen
            .recv_timeout(Duration::from_millis(200))
            .is_err());
    }

    #[test]
    fn a_redirect_to_another_server_is_asked_about_and_takes_no_key_along() {
        let target = serve(|_, stream| reply(stream, "200 OK", b"there"));
        let to = format!("{}/data", target.address);
        let first = serve(move |seen, stream| {
            if seen.line.starts_with("GET /start ") {
                reply(stream, "302 Found\r\nLocation: next", b"");
            } else {
                reply(stream, &format!("302 Found\r\nLocation: {to}"), b"");
            }
        });
        let request = || {
            let keys = [
                ("Authorization", "Bearer k"),
                ("X-Api-Key", "k"),
                ("Accept", "text/turtle"),
            ];
            with_headers(get(format!("{}/start", first.address)), &keys)
        };
        let user = User::who(true);
        let answer = send(request(), &user).unwrap();
        assert_eq!(answer.body, b"there");
        assert_eq!(answer.head.url, format!("{}/data", target.address));
        // The same server is not asked about again, and gets everything again.
        assert_eq!(first.seen.recv().unwrap().headers["x-api-key"], "k");
        let second = first.seen.recv().unwrap();
        assert_eq!(second.line, "GET /next HTTP/1.1");
        assert_eq!(second.headers["authorization"], "Bearer k");
        let questions = user.questions();
        assert_eq!(questions.len(), 2);
        assert!(questions[1].contains(&target.address));
        assert!(questions[1].contains(&format!("{} passes the request on", first.address)));
        let seen = target.seen.recv().unwrap();
        assert_eq!(seen.headers["accept"], "text/turtle");
        assert!(!seen.headers.contains_key("authorization"));
        assert!(!seen.headers.contains_key("x-api-key"));

        // Agreeing to the first server only is not enough.
        let consent = Consent::default();
        let first_only = [first.address.clone()];
        consent
            .change(|allowed| allowed.extend(first_only))
            .unwrap();
        let refusal = send_as(&HttpRuns::default(), &consent, request(), &User::who(false));
        assert!(refusal.err().unwrap().contains(&target.address));
        assert!(target
            .seen
            .recv_timeout(Duration::from_millis(200))
            .is_err());

        // A page that forbids redirects gets an error.
        let mut strict = request();
        strict.follow = false;
        let refusal = send(strict, &User::who(true)).err().unwrap();
        assert_eq!(
            refusal,
            format!("{} answered with a redirect.", first.address)
        );
    }

    #[test]
    fn a_redirected_update_is_repeated_or_becomes_a_get_as_in_a_browser() {
        for (status, line, body) in [
            ("301 Moved Permanently", "GET /to HTTP/1.1", ""),
            ("302 Found", "GET /to HTTP/1.1", ""),
            ("303 See Other", "GET /to HTTP/1.1", ""),
            ("307 Temporary Redirect", "POST /to HTTP/1.1", "CLEAR ALL"),
            ("308 Permanent Redirect", "POST /to HTTP/1.1", "CLEAR ALL"),
        ] {
            let server = serve(move |seen, stream| {
                if seen.line.contains(" /to ") {
                    reply(stream, "204 No Content", b"");
                } else {
                    reply(stream, &format!("{status}\r\nLocation: /to"), b"");
                }
            });
            let mut request = get(server.address.clone());
            request.method = "POST".into();
            request.body = Some("CLEAR ALL".into());
            assert_eq!(send(request, &User::who(true)).unwrap().head.status, 204);
            server.seen.recv().unwrap();
            let seen = server.seen.recv().unwrap();
            assert_eq!(
                (seen.line.as_str(), seen.body.as_str()),
                (line, body),
                "{status}"
            );
        }
    }

    #[test]
    fn endless_and_broken_redirects_end() {
        let circle = serve(|_, stream| reply(stream, "302 Found\r\nLocation: /", b""));
        let problem = send(get(circle.address.clone()), &User::who(true))
            .err()
            .unwrap();
        assert_eq!(problem, format!("{} redirects too often.", circle.address));
        for (to, says) in [
            ("file:///etc/passwd", "file: addresses"),
            ("http://", "to nowhere"),
        ] {
            let server = serve(move |_, stream| {
                reply(stream, &format!("302 Found\r\nLocation: {to}"), b"");
            });
            let problem = send(get(server.address.clone()), &User::who(true))
                .err()
                .unwrap();
            assert!(problem.contains(says), "{problem}");
        }
    }

    #[test]
    fn what_a_page_may_not_ask_for_is_refused_before_the_question() {
        let request = |address: &str| get(address.to_string());
        let mut connect = request("https://example.org/");
        connect.method = "CONNECT".into();
        let mut refused = vec![
            connect,
            request("file:///etc/passwd"),
            request("ftp://example.org/"),
            request("https://name@example.org/"),
            request("https://name:secret@example.org/"),
            request("example.org"),
        ];
        for header in [
            "Host",
            "content-length",
            "Transfer-Encoding",
            "Connection",
            "Proxy-Authorization",
            "a b",
        ] {
            refused.push(with_headers(
                request("https://example.org/"),
                &[(header, "x")],
            ));
        }
        refused.push(with_headers(
            request("https://example.org/"),
            &[("X-Note", "a\r\nHost: b")],
        ));
        for request in refused {
            let user = User::who(true);
            assert!(send(request, &user).is_err());
            assert_eq!(user.questions(), Vec::<String>::new());
        }
    }

    #[test]
    fn a_compressed_answer_arrives_unpacked() {
        let server = serve(|_, stream| {
            let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            packed
                .write_all(&b"<a:b> <a:b> <a:b> .\n".repeat(1000))
                .unwrap();
            reply(
                stream,
                "200 OK\r\nContent-Encoding: gzip",
                &packed.finish().unwrap(),
            );
        });
        let answer = send(get(server.address.clone()), &User::who(true)).unwrap();
        assert_eq!(answer.body, b"<a:b> <a:b> <a:b> .\n".repeat(1000));
        // Neither would be true of the unpacked body.
        let names: Vec<&str> = answer
            .head
            .headers
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert!(!names.contains(&"content-encoding") && !names.contains(&"content-length"));
        assert_eq!(
            server.seen.recv().unwrap().headers["accept-encoding"],
            "gzip"
        );
    }

    #[test]
    fn a_large_answer_comes_in_large_pieces() {
        let large: Vec<u8> = (0..8_000_000_u32).map(|i| (i % 251) as u8).collect();
        let copy = large.clone();
        let server = serve(move |_, stream| reply(stream, "200 OK", &copy));
        let answer = send(get(server.address.clone()), &User::who(true)).unwrap();
        assert!(answer.body == large);
        assert!(answer.pieces < 1000, "{} pieces", answer.pieces);
    }

    #[test]
    fn an_answer_that_breaks_off_is_not_taken_for_a_whole_one() {
        let server = serve(|_, stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhalf")
                .unwrap();
            stream.shutdown(std::net::Shutdown::Both).unwrap();
        });
        let answer = send(get(server.address.clone()), &User::who(true)).unwrap();
        assert_eq!(answer.body, b"half");
        let error = answer.end["error"].as_str().unwrap().to_string();
        assert!(error.starts_with(&format!("The answer of {} broke off: ", server.address)));
    }

    #[test]
    fn a_server_that_is_not_there_is_named() {
        let free = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let problem = send(get(format!("http://{free}/")), &User::who(true))
            .err()
            .unwrap();
        assert!(
            problem.starts_with(&format!("http://{free} could not be reached: ")),
            "{problem}"
        );
        assert!(problem.contains("refused"), "{problem}");
    }

    /// Wait until the other side has closed the connection.
    fn closed(stream: &mut TcpStream) -> bool {
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        matches!(stream.read(&mut [0]), Ok(0))
    }

    #[test]
    fn stopping_a_request_closes_its_connection() {
        for body_has_begun in [false, true] {
            let (at, reached): (Sender<()>, _) = channel();
            let (tell, was_closed) = channel();
            let server = serve(move |_, stream| {
                if body_has_begun {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhalf")
                        .unwrap();
                }
                at.send(()).unwrap();
                tell.send(closed(stream)).unwrap();
            });
            let runs = HttpRuns::default();
            let (other, request) = (runs.clone(), get(server.address.clone()));
            let (piece, pieces) = channel();
            let piece = Mutex::new(piece);
            let running = std::thread::spawn(move || {
                let deliver = move |part| lock(&piece).send(part).is_ok();
                let ask = User::who(true).ask();
                block_on(run(
                    &other,
                    "id".into(),
                    Consent::default(),
                    ask,
                    request,
                    deliver,
                ))
            });
            reached.recv_timeout(Duration::from_secs(20)).unwrap();
            if body_has_begun {
                assert!(
                    matches!(pieces.recv().unwrap(), InvokeResponseBody::Raw(p) if p == b"half")
                );
            }
            runs.stop("unknown");
            runs.stop("id");
            assert!(was_closed.recv_timeout(Duration::from_secs(20)).unwrap());
            let answer = running.join().unwrap();
            if body_has_begun {
                assert_eq!(answer.unwrap().status, 200);
            } else {
                assert_eq!(answer.unwrap_err(), "The request was cancelled.");
            }
            assert!(pieces.recv().is_err(), "nothing may follow");
            assert!(runs.is_idle());
        }
    }

    #[test]
    fn finished_requests_leave_nothing_behind() {
        let server = serve(|_, stream| reply(stream, "200 OK", b"x"));
        let runs = HttpRuns::default();
        for user in [User::who(true), User::who(false)] {
            let _ = send_as(
                &runs,
                &Consent::default(),
                get(server.address.clone()),
                &user,
            );
            let until = Instant::now() + Duration::from_secs(20);
            while !runs.is_idle() && Instant::now() < until {
                std::thread::yield_now();
            }
            assert!(runs.is_idle());
        }
    }
}
