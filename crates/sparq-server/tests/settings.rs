//! The program's command line and environment: what it can't read stops the start.
#![cfg(feature = "server")]

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};

fn program(args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-server"));
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("SPARQ_")) {
        command.env_remove(name);
    }
    command.args(args).envs(env.iter().copied());
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    command
}

/// The error with which the program ends.
#[track_caller]
fn error(args: &[&str], env: &[(&str, &str)]) -> String {
    let mut child = program(args, env).spawn().unwrap();
    let mut message = String::new();
    for line in BufReader::new(child.stderr.take().unwrap()).lines() {
        let line = line.unwrap();
        if line.contains("listening on http://") {
            child.kill().unwrap();
            panic!("{args:?} {env:?} started");
        }
        message += &line;
        message.push('\n');
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "{args:?} {env:?}: {message}");
    message
}

struct Server {
    child: Child,
    addr: String,
    log: Vec<String>,
}

impl Server {
    fn start(args: &[&str], env: &[(&str, &str)]) -> Self {
        let args = [&["--addr", "127.0.0.1:0"], args].concat();
        let mut child = program(&args, env).spawn().unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let mut log = Vec::new();
        let addr = loop {
            let line = lines
                .next()
                .unwrap_or_else(|| panic!("{args:?} {env:?} ended: {log:?}"));
            let line = line.unwrap();
            if let Some((_, rest)) = line.split_once("listening on http://") {
                break rest.split(' ').next().unwrap().to_string();
            }
            log.push(line);
        };
        // Read on, or the server would block or fail when it writes more.
        std::thread::spawn(move || lines.for_each(drop));
        Self { child, addr, log }
    }

    /// The response to a query, as text.
    fn ask(&self, query: &str, headers: &str) -> String {
        let mut socket = std::net::TcpStream::connect(&self.addr).unwrap();
        let length = query.len();
        write!(
            socket,
            "POST /sparql HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\
             Content-Type: application/sparql-query\r\nContent-Length: {length}\r\n\r\n{query}"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn file(name: &str, text: &str) -> String {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("settings");
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn a_mistake_on_the_command_line_stops_the_start() {
    let data = file("one.ttl", "<urn:a> <urn:b> <urn:c> .");
    let data = data.as_str();
    for (args, message) in [
        (
            vec!["--auth-tokn", "secret", data],
            "unknown option '--auth-tokn'",
        ),
        (
            vec!["--read-only=yes", data],
            "unknown option '--read-only'",
        ),
        (vec![data, "-x"], "unknown option '-x'"),
        (vec![data, "more.ttl"], "two data files, "),
        (vec![""], "the data file has an empty name"),
        (vec!["--verbose=no", data], "--verbose takes no value"),
        (vec!["--allow-remote=0"], "--allow-remote takes no value"),
        (
            vec![data, "--query-timeout"],
            "--query-timeout requires a value",
        ),
        (
            vec!["--query-timeout=", data],
            "--query-timeout: invalid value ''",
        ),
        (vec!["--persist=", data], "--persist must not be empty"),
        (
            vec!["--auth-token-read", data],
            "--auth-token-read needs a token",
        ),
        (
            vec!["--format", "n3"],
            "--format: unknown RDF format \"n3\"",
        ),
        (
            vec!["--addr", "localhost:3030", data],
            "--addr: 'localhost:3030' is not an IP address",
        ),
        (
            vec!["--health-probe-addr", "127.0.0.1:1"],
            "--health-probe-addr needs --health-probe",
        ),
        // The address is checked before anything is loaded.
        (
            vec!["--addr", "0.0.0.0:0", "missing.ttl"],
            "refusing to bind non-loopback address",
        ),
        #[cfg(feature = "backup")]
        (
            vec![
                "--addr=x",
                "--persist=p",
                "--restore=missing",
                "--restore-persist",
            ],
            "--addr: 'x' is not an IP address",
        ),
        #[cfg(feature = "templates")]
        (
            vec!["--templates-file", "", data],
            "--templates-file must not be empty",
        ),
        #[cfg(feature = "templates")]
        (
            vec!["--templates-file", "no/such/file", data],
            "there is no directory no/such",
        ),
        #[cfg(feature = "access-audit")]
        (
            vec!["--audit-webid-header", "a b", data],
            "'a b' is not a header name",
        ),
    ] {
        let error = error(&args, &[]);
        assert!(error.contains(message), "{args:?}: {error}");
    }
}

#[test]
fn a_variable_that_cannot_be_read_stops_the_start() {
    for (name, value, message) in [
        (
            "SPARQ_QUERY_TIMEOUT",
            "30s",
            "invalid value '30s', expected a whole number",
        ),
        ("SPARQ_MAX_QUERY_ROWS", "1e6", "invalid value '1e6'"),
        ("SPARQ_MAX_RESULTS", "-1", "invalid value '-1'"),
        (
            "SPARQ_AUTH_TOKEN_READ",
            "enabled",
            "invalid value 'enabled', expected 1 or 0",
        ),
        ("SPARQ_ADAPTIVE_COMMIT", "2", "invalid value '2'"),
        #[cfg(feature = "explain-json")]
        ("SPARQ_SLOW_QUERY_MS", "1s", "invalid value '1s'"),
        #[cfg(feature = "n3-patch")]
        ("SPARQ_N3_PATCH", "y", "invalid value 'y'"),
    ] {
        let error = error(&["missing.ttl"], &[(name, value)]);
        assert!(error.contains(&format!("{name}: {message}")), "{error}");
    }
    let read_without_token = [("SPARQ_AUTH_TOKEN_READ", "1"), ("SPARQ_AUTH_TOKEN", "")];
    assert!(error(&[], &read_without_token).contains("needs a token"));
}

#[cfg(unix)]
#[test]
fn a_setting_that_is_not_text_stops_the_start() {
    use std::os::unix::ffi::OsStrExt;
    let bytes = std::ffi::OsStr::from_bytes(b"\xff");
    let output = program(&[], &[]).env("SPARQ_AUTH_TOKEN", bytes).output();
    let error = String::from_utf8(output.unwrap().stderr).unwrap();
    assert!(
        error.contains("SPARQ_AUTH_TOKEN: not valid UTF-8"),
        "{error}"
    );
    let output = program(&[], &[]).arg(bytes).output();
    let error = String::from_utf8(output.unwrap().stderr).unwrap();
    assert!(
        error.contains(r#"argument "\xFF" is not valid UTF-8"#),
        "{error}"
    );
}

#[test]
fn an_empty_variable_counts_as_unset() {
    let empty = [
        "SPARQ_QUERY_TIMEOUT",
        "SPARQ_MAX_RESULTS",
        "SPARQ_AUTH_TOKEN",
    ];
    let empty = [
        &empty[..],
        &[
            "SPARQ_AUTH_TOKEN_READ",
            "SPARQ_SHACL_SHAPES",
            "SPARQ_PERSIST_DIR",
        ],
    ];
    let env: Vec<_> = empty.concat().iter().map(|name| (*name, "")).collect();
    let server = Server::start(&[], &env);
    assert!(server.ask("ASK {}", "").starts_with("HTTP/1.1 200"));
    assert!(server.log.iter().any(|l| l.contains("query-timeout=30s")));
}

#[test]
fn an_option_takes_its_value_after_an_equals_sign_too() {
    let server = Server::start(
        &["--auth-token=a=b", "--auth-token-read", "--query-timeout=7"],
        &[],
    );
    assert!(server.ask("ASK {}", "").starts_with("HTTP/1.1 401"));
    let answer = server.ask("ASK {}", "Authorization: Bearer a=b\r\n");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(server.log.iter().any(|l| l.contains("query-timeout=7s")));
}

/// More than a clock or a semaphore can hold.
#[test]
fn a_very_large_limit_is_as_good_as_none() {
    let most = u64::MAX.to_string();
    let mut args = Vec::new();
    for option in [
        "--query-timeout",
        "--update-where-timeout",
        "--header-read-timeout",
        "--body-read-timeout",
        "--stale-stream-timeout",
        "--max-stale-streams",
        "--max-concurrent",
        "--max-body-bytes",
        "--max-results",
        "--max-query-rows",
        "--max-query-bytes",
        "--max-decompress-ratio",
        "--max-subscriptions",
        "--max-subscriptions-per-conn",
        #[cfg(feature = "time-travel")]
        "--time-travel-generations",
        #[cfg(feature = "time-travel")]
        "--time-travel-max-age",
    ] {
        args.extend([option, most.as_str()]);
    }
    let server = Server::start(&args, &[]);
    for query in [
        "SELECT * { VALUES ?x { 1 2 } }",
        "ASK {}",
        "CONSTRUCT { <urn:a> <urn:b> 1 } {}",
    ] {
        let answer = server.ask(query, "");
        assert!(answer.starts_with("HTTP/1.1 200"), "{query}: {answer}");
    }
}

#[test]
fn the_extension_of_the_data_file_decides_its_format() {
    let ask = "ASK { <urn:a> <urn:b> <urn:c> }";
    let triple = "<urn:a> <urn:b> <urn:c> .";
    let trig = "@prefix u: <urn:> . { u:a u:b u:c }";
    for (name, text) in [
        ("d.ttl", "@prefix u: <urn:> . u:a u:b u:c ."),
        ("d", "@prefix u: <urn:> . u:a u:b u:c ."),
        ("d.nt", triple),
        ("D.NQ", triple),
        ("d.trig", trig),
        #[cfg(feature = "jsonld")]
        ("d.jsonld", r#"{"@id": "urn:a", "urn:b": {"@id": "urn:c"}}"#),
    ] {
        let server = Server::start(&[&file(name, text)], &[]);
        assert!(
            server.ask(ask, "").ends_with(r#""boolean":true}"#),
            "{name}"
        );
    }
    let other = file("other.nt", trig);
    let server = Server::start(&["--format", "trig", &other], &[]);
    assert!(server.ask(ask, "").ends_with(r#""boolean":true}"#));
}

/// A compaction would delete them.
#[cfg(any(
    feature = "change-stream",
    feature = "templates",
    feature = "access-audit"
))]
#[test]
fn nothing_else_is_kept_inside_the_store() {
    let store = &file("nested", "").replace("nested", "store");
    let _ = std::fs::remove_dir_all(store);
    std::fs::create_dir(store).unwrap();
    let link = format!("{store}-link");
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(store, &link);
    for option in [
        #[cfg(feature = "change-stream")]
        "--change-stream",
        #[cfg(feature = "templates")]
        "--templates-file",
        #[cfg(feature = "access-audit")]
        "--access-audit",
    ] {
        let inside = [
            format!("{store}/x"),
            format!("{store}/../store/x"),
            store.clone(),
        ];
        let inside = inside
            .into_iter()
            .chain(cfg!(unix).then(|| format!("{link}/x")));
        for path in inside {
            let error = error(&["--persist", store, option, &path], &[]);
            let message = format!("{option} {path} is inside the --persist directory");
            assert!(error.contains(&message), "{error}");
        }
        let beside = format!("{store}{option}");
        drop(Server::start(&["--persist", store, option, &beside], &[]));
    }
}

/// The container calls the probe with the options of its server in front.
#[test]
fn the_health_probe_passes_over_other_options() {
    let server = Server::start(&[], &[]);
    let probe = |addr: &str| {
        let addr = format!("--health-probe-addr={addr}");
        let args = ["--addr", "x", "--auth-token=x", "--health-probe", &addr];
        program(&args, &[]).status().unwrap().code()
    };
    assert_eq!(probe(&server.addr), Some(0));
    assert_eq!(probe("127.0.0.1:1"), Some(1));
}

#[test]
fn the_help_names_every_option() {
    let help = program(&["--help"], &[]).output().unwrap();
    assert!(help.status.success() && help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    let source = include_str!("../src/main.rs");
    let options = source.lines().filter_map(|line| {
        let (option, _) = line
            .trim_start()
            .strip_prefix("\"--")?
            .split_once("\" =>")?;
        Some(format!("--{option}"))
    });
    let mut known = 0;
    for option in options.filter(|option| option != "--version") {
        // Ends at the latest with the second one.
        let given = format!("{option}=x");
        let error = error(&[&given, "--no-such-option"], &[]);
        if !error.contains(&format!("unknown option '{option}'")) {
            assert!(help.contains(&option), "{option} is not in the help");
            known += 1;
        }
    }
    assert!(known > 20, "{known}");
}
