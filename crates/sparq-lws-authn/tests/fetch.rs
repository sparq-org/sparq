//! What a fetch of a document follows, reads and refuses, against a server on this machine.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sparq_lws_authn::fetch::{
    check_url, check_url_static, fetch, fetch_client, Policy, PublicOnlyResolver, MAX_DOC,
    MAX_REDIRECTS,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const INSECURE: Policy = Policy {
    allow_insecure_fetch: true,
};

/// A server that answers each path with the bytes given for it, and the requests it got.
struct Server {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn new(answers: Vec<(String, Vec<u8>)>) -> Self {
        let answers: Arc<HashMap<_, _>> = Arc::new(answers.into_iter().collect());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (answers, seen) = (answers.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(socket.read_u8().await.unwrap());
                    }
                    let request = String::from_utf8(request).unwrap();
                    let path = request.split(' ').nth(1).unwrap();
                    let answer = answers.get(path).cloned();
                    seen.lock().unwrap().push(request.to_lowercase());
                    let answer = answer.unwrap_or_else(|| head("404 Not Found", "", 0));
                    // A client that has read enough closes the connection.
                    let _ = socket.write_all(&answer).await;
                });
            }
        });
        Self { base, requests }
    }

    async fn get(&self, path: &str) -> Result<(String, Vec<u8>), String> {
        let http = fetch_client(&INSECURE).unwrap();
        fetch(&INSECURE, &http, &format!("{}{path}", self.base), "text/x").await
    }
}

fn head(status: &str, headers: &str, length: usize) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n")
        .into_bytes()
}

fn document(length: usize) -> Vec<u8> {
    [head("200 OK", "", length), vec![b'x'; length]].concat()
}

/// A document that doesn't say its length.
fn streamed(length: usize) -> Vec<u8> {
    let head = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
    [head, vec![b'x'; length]].concat()
}

fn redirect(to: &str) -> Vec<u8> {
    head("302 Found", &format!("location: {to}\r\n"), 0)
}

#[tokio::test]
async fn a_document_is_read_up_to_the_limit() {
    assert_eq!(MAX_DOC, 1 << 20);
    let server = Server::new(vec![
        ("/said".into(), document(MAX_DOC)),
        ("/streamed".into(), streamed(MAX_DOC)),
        ("/said-larger".into(), document(MAX_DOC + 1)),
        ("/streamed-larger".into(), streamed(MAX_DOC + 1)),
    ])
    .await;
    for path in ["/said", "/streamed"] {
        let (_, body) = server.get(path).await.unwrap();
        assert_eq!(body.len(), MAX_DOC, "{path}");
    }
    for path in ["/said-larger", "/streamed-larger"] {
        let refused = server.get(path).await.unwrap_err();
        assert_eq!(refused, format!("{}{path} is too large", server.base));
    }
}

#[tokio::test]
async fn a_fetch_asks_for_a_type_and_says_which_it_got() {
    let typed = [
        head("200 OK", "content-type: text/x; a=b\r\n", 2),
        b"{}".to_vec(),
    ];
    let server = Server::new(vec![
        ("/typed?q".into(), typed.concat()),
        ("/untyped".into(), document(1)),
        ("/created".into(), head("201 Created", "", 0)),
    ])
    .await;
    let (kind, body) = server.get("/typed?q#fragment").await.unwrap();
    assert_eq!(
        (kind.as_str(), body.as_slice()),
        ("text/x; a=b", &b"{}"[..])
    );
    let request = server.requests.lock().unwrap().pop().unwrap();
    assert!(
        request.starts_with("get /typed?q http/1.1\r\n"),
        "{request}"
    );
    assert!(request.contains("\r\naccept: text/x\r\n"), "{request}");
    assert_eq!(server.get("/untyped").await.unwrap().0, "");
    for (path, status) in [("/created", 201), ("/missing", 404)] {
        let refused = server.get(path).await.unwrap_err();
        assert_eq!(
            refused,
            format!("GET {}{path} answered {status}", server.base)
        );
    }
}

#[tokio::test]
async fn a_fetch_follows_a_few_redirects() {
    let mut answers = vec![
        ("/0".to_owned(), document(1)),
        ("/nowhere".to_owned(), head("302 Found", "", 0)),
        ("/file".to_owned(), redirect("file:///etc/passwd")),
        ("/bad".to_owned(), redirect("http://[")),
    ];
    for left in 1..=MAX_REDIRECTS + 1 {
        // The fragment of a redirect stays on this side as well.
        let next = redirect(&format!("{}#x", left - 1));
        answers.push((format!("/{left}"), next));
    }
    let server = Server::new(answers).await;
    let (_, body) = server.get(&format!("/{MAX_REDIRECTS}")).await.unwrap();
    assert_eq!(body, b"x");
    assert_eq!(server.requests.lock().unwrap().len(), MAX_REDIRECTS + 1);
    let base = &server.base;
    let more = format!("/{}", MAX_REDIRECTS + 1);
    for (path, reason) in [
        (
            more.as_str(),
            format!("{base}{more} redirects too many times"),
        ),
        (
            "/nowhere",
            format!("{base}/nowhere redirects without a Location"),
        ),
        (
            "/bad",
            format!("{base}/bad redirects to an invalid location"),
        ),
        (
            "/file",
            "refusing to fetch file:///etc/passwd: only https URLs are dereferenced".into(),
        ),
    ] {
        assert_eq!(server.get(path).await.unwrap_err(), reason);
    }
    let requests = server.requests.lock().unwrap();
    assert!(requests.iter().all(|r| !r.contains('#')), "{requests:?}");
}

#[tokio::test]
async fn only_public_names_and_addresses_are_reached() {
    let safe = Policy::default();
    for good in [
        "https://example.org/a#b",
        "https://8.8.8.8/",
        "https://[2606:4700:4700::1111]/",
        "https://notlocalhost/",
    ] {
        assert_eq!(check_url_static(&safe, good).unwrap().as_str(), good);
    }
    for (bad, reason) in [
        ("example.org", "not a URL"),
        ("http://example.org/", "only https URLs"),
        ("ftp://example.org/", "only https URLs"),
        ("https://LOCALHOST/", "non-public address"),
        ("https://a.LocalHost/", "non-public address"),
        ("https://127.1/", "non-public address"),
        ("https://[fe80::1]/", "non-public address"),
        ("https://[::ffff:10.0.0.1]/", "non-public address"),
    ] {
        let refused = check_url_static(&safe, bad).unwrap_err();
        assert!(refused.contains(reason), "{bad}: {refused}");
        assert_eq!(check_url(&safe, bad).await.unwrap_err(), refused);
    }
    // An address needs no name server, and a name that no server knows is refused.
    assert!(check_url(&safe, "https://8.8.8.8/").await.is_ok());
    let unknown = check_url(&safe, "https://nobody.invalid/").await;
    assert_eq!(unknown.unwrap_err(), "cannot resolve nobody.invalid");
    assert!(check_url(&INSECURE, "http://nobody.invalid/").await.is_ok());
}

/// The client checks again where a name leads when it connects.
#[tokio::test]
async fn the_client_itself_reaches_nothing_on_this_machine() {
    use reqwest::dns::{Name, Resolve};
    let name: Name = "localhost".parse().unwrap();
    let refused = PublicOnlyResolver.resolve(name).await.err().unwrap();
    assert_eq!(refused.to_string(), "localhost has no public address");
    let server = Server::new(vec![("/".into(), document(1))]).await;
    let port = server.base.rsplit_once(':').unwrap().1;
    let safe = fetch_client(&Policy::default()).unwrap();
    for url in [
        format!("http://localhost:{port}/"),
        format!("https://localhost:{port}/"),
        format!("{}/", server.base),
    ] {
        assert!(safe.get(&url).send().await.is_err(), "{url}");
    }
    assert!(server.requests.lock().unwrap().is_empty());
    let open = fetch_client(&INSECURE).unwrap();
    let url = format!("http://localhost:{port}/");
    assert!(open.get(url).send().await.is_ok());
}
