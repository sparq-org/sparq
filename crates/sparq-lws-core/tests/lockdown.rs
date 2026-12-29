//! The server's part of the network-lockdown posture in `deploy/lws-network-lockdown.md`: no
//! operator route of the real executable returns resource bytes or index rows, and an operator
//! credential opens neither a resource nor the query endpoint.
#![cfg(all(
    unix,
    feature = "embedded-sparq",
    feature = "blob-fs",
    feature = "sparql-endpoint"
))]

mod common;
#[path = "common/durable.rs"]
#[allow(dead_code)]
mod durable;

use std::path::Path;

use durable::{Fixture, Mode, LWS_JSON};
use reqwest::{Method, RequestBuilder, Response, StatusCode};

const OPERATOR: &str = "lockdown-operator";
const PRIVATE: &str = "/private/canary-name.ttl";
const TRIPLE: &str = "<urn:canary:subject> <urn:canary:predicate> \"canary-object\" .\n";
const QUERY: &str = "SELECT ?s ?o WHERE { GRAPH ?g { ?s <urn:canary:predicate> ?o } }";

/// One server at a time, also under a plain `cargo test`: each test restarts its server on the
/// port it just released, which the other test could take in between.
static ONE_SERVER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SNAPSHOT: &str = "/admin/snapshot";
const ROTATE: &str = "/admin/crypt/rotate-dek";
const REWRAP: &str = "/admin/crypt/rewrap";
const REENCRYPT: &str = "/admin/crypt/reencrypt";

/// Every operator and probe route the executable serves. A new route adds itself here, with
/// its operator token in `operator_routes_expose_nothing` if it has one, or it stays disabled
/// and untested. Its success then needs an assertion beside the snapshot's.
/// Builds without `crypt` leave its paths to the resource router.
const ROUTES: &[&str] = &[SNAPSHOT, ROTATE, REWRAP, REENCRYPT, "/livez", "/readyz"];

/// The answer to an accepted key-maintenance call. None of these routes has a token of its
/// own: they accept a signed-in caller that may write the storage root.
fn maintenance(path: &str) -> Option<StatusCode> {
    match path {
        _ if cfg!(not(feature = "crypt")) => None,
        ROTATE | REWRAP => Some(StatusCode::NO_CONTENT),
        REENCRYPT => Some(StatusCode::ACCEPTED),
        _ => None,
    }
}

/// The path as an operator would call it, naming a pod that has stored data.
fn target(f: &Fixture, path: &str) -> String {
    let pod = match f.mode {
        Mode::Solid => "private/",
        Mode::Lws => "",
    };
    match path {
        ROTATE | REENCRYPT => format!("{path}?pod={}/{pod}", f.base),
        _ => path.to_owned(),
    }
}

/// Encrypt the stored bodies, so that the key-maintenance routes have work to do.
#[cfg(feature = "crypt")]
fn encrypt(f: &mut Fixture) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let kek = f.directory.0.join("kek");
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&kek)
        .unwrap();
    file.write_all(&[7; 32]).unwrap();
    f.settings.extend([
        ("SOLID_SERVER_CRYPT_PROVIDER".into(), "local".into()),
        (
            "SOLID_SERVER_CRYPT_LOCAL_KEK_FILE".into(),
            kek.to_str().unwrap().into(),
        ),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Caller {
    Anonymous,
    Operator,
    Owner,
}

fn call(f: &Fixture, caller: Caller, method: &Method, path: &str) -> RequestBuilder {
    match caller {
        Caller::Anonymous => f.request_as(method.clone(), path, None),
        Caller::Operator => f
            .request_as(method.clone(), path, None)
            .bearer_auth(OPERATOR),
        Caller::Owner => f.request(method.clone(), path),
    }
}

/// Status, headers and body as one text, so a leak in any of them is found.
async fn whole(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let headers = format!("{:?}", response.headers());
    let body = response.bytes().await.unwrap();
    (
        status,
        format!("{headers}\n{}", String::from_utf8_lossy(&body)),
    )
}

fn blob_names(directory: &Path, names: &mut Vec<String>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            blob_names(&entry.path(), names);
        } else {
            names.push(entry.file_name().into_string().unwrap());
        }
    }
}

async fn query(f: &Fixture, caller: Caller) -> (StatusCode, String) {
    let path = match f.mode {
        Mode::Solid => "/sparql",
        Mode::Lws => "/.lws/sparql",
    };
    let request = call(f, caller, &Method::POST, path)
        .header("Content-Type", "application/sparql-query")
        .body(QUERY);
    whole(request.send().await.unwrap()).await
}

async fn operator_routes_expose_nothing(mode: Mode) {
    let _one_server = ONE_SERVER.lock().await;
    let mut f = Fixture::new(mode).await;
    f.settings
        .push(("SOLID_SERVER_SNAPSHOT_TOKEN".into(), OPERATOR.into()));
    #[cfg(feature = "crypt")]
    encrypt(&mut f);
    let server = f.boot().await;
    f.container("/private/").await;
    f.put(PRIVATE, TRIPLE.into(), "text/turtle").await;
    let etag = f.snapshot(PRIVATE).await.etag.unwrap();
    // The query finds the row for a caller that may read it.
    assert!(query(&f, Caller::Owner).await.1.contains("canary-object"));
    if mode == Mode::Solid {
        // The fixture's root is public. Close this container to everyone the test can speak for.
        let acl = format!(
            "<#owner> a <http://www.w3.org/ns/auth/acl#Authorization>;\n\
             <http://www.w3.org/ns/auth/acl#agent> <{0}>;\n\
             <http://www.w3.org/ns/auth/acl#accessTo> <{1}/private/>;\n\
             <http://www.w3.org/ns/auth/acl#default> <{1}/private/>;\n\
             <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Control>.\n",
            durable::OWNER,
            f.base
        );
        f.put("/private/.acl", acl.into(), "text/turtle").await;
    }

    let mut secrets: Vec<String> = ["canary", etag.trim_matches('"'), "x-sparq-lws"]
        .map(String::from)
        .into();
    blob_names(&f.data().join("blobs"), &mut secrets);
    assert!(secrets.len() > 3, "the corpus must have stored bodies");
    // In Solid mode the fixture signs no request, so the owner would repeat the anonymous caller.
    let callers: &[Caller] = match mode {
        Mode::Solid => &[Caller::Anonymous, Caller::Operator],
        Mode::Lws => &[Caller::Anonymous, Caller::Operator, Caller::Owner],
    };
    let mut snapshots = 0;
    let mut maintained = 0;
    for path in ROUTES {
        for method in [Method::GET, Method::HEAD, Method::POST, Method::OPTIONS] {
            for &caller in callers {
                let request =
                    call(&f, caller, &method, &target(&f, path)).header("Accept", LWS_JSON);
                let response = request.send().await.unwrap();
                let status = response.status();
                if !path.starts_with("/admin/") && method == Method::GET {
                    assert_eq!(status, StatusCode::OK, "{path} as {caller:?}");
                }
                if *path == SNAPSHOT && method == Method::POST {
                    let allowed = caller == Caller::Operator;
                    assert_eq!(status == StatusCode::CREATED, allowed, "{caller:?}");
                    if allowed {
                        // The one success names the snapshot and nothing else.
                        let body: serde_json::Value = response.json().await.unwrap();
                        let fields = body.as_object().unwrap();
                        assert_eq!(fields.len(), 1, "{body}");
                        assert!(fields["timestamp"]
                            .as_str()
                            .unwrap()
                            .parse::<u128>()
                            .is_ok());
                        snapshots += 1;
                        continue;
                    }
                }
                if let Some(accepted) = maintenance(path).filter(|_| method == Method::POST) {
                    // A snapshot token is no key-maintenance credential either.
                    let allowed = caller == Caller::Owner;
                    // A public storage root does not let an anonymous caller in: 403.
                    let refused = [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN];
                    assert!(
                        status == accepted && allowed || refused.contains(&status) && !allowed,
                        "{path} as {caller:?} answered {status}"
                    );
                    if allowed {
                        // Accepted calls answer with a status and nothing else.
                        assert!(response.bytes().await.unwrap().is_empty(), "{path}");
                        maintained += 1;
                        continue;
                    }
                }
                let (_, text) = whole(response).await;
                for secret in &secrets {
                    assert!(
                        !text.contains(secret.as_str()),
                        "{method} {path} as {caller:?} answered {status} with {secret}: {text}"
                    );
                }
            }
        }
    }
    assert_eq!(snapshots, 1);
    let served = ROUTES.iter().filter(|path| maintenance(path).is_some());
    let expected = if mode == Mode::Lws { served.count() } else { 0 };
    assert_eq!(maintained, expected);

    for caller in [Caller::Anonymous, Caller::Operator] {
        for path in [PRIVATE, "/private/"] {
            let response = call(&f, caller, &Method::GET, path).send().await.unwrap();
            let (status, text) = whole(response).await;
            assert!(
                status.is_client_error(),
                "{path} as {caller:?} answered {status}"
            );
            assert!(!text.contains("canary-object"), "{path} as {caller:?}");
        }
        let (status, text) = query(&f, caller).await;
        assert!(!text.contains("canary"), "query as {caller:?}: {status}");
    }
    server.stop();
}

#[tokio::test]
async fn operator_routes_expose_no_bytes_or_rows_solid() {
    operator_routes_expose_nothing(Mode::Solid).await;
}

#[tokio::test]
async fn operator_routes_expose_no_bytes_or_rows_lws() {
    operator_routes_expose_nothing(Mode::Lws).await;
}
