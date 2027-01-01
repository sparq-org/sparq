//! The `ask` subcommand of the built binary, without a network. The replies of the model come from
//! a server on this machine that speaks the chat-completions protocol, or from a recorded file.
#![cfg(feature = "ask")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};

use serde_json::{json, Value};

const KEY: &str = "sk-test-0123456789";
const DATA: &str = r#"
@prefix ex: <http://example.org/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
ex:ada a ex:Person ; rdfs:label "Ada" ; ex:worksAt ex:acme .
ex:bob a ex:Person ; rdfs:label "Bob" ; ex:worksAt ex:acme .
ex:eve a ex:Person ; rdfs:label "Eve" ; ex:worksAt ex:initech .
ex:acme a ex:Company ; rdfs:label "Acme" ; ex:founded "1994" .
"#;
const QUESTION: &str = "Who works at Acme, founded in 1994?";
const WORKERS: &str = "PREFIX ex: <http://example.org/>\n\
    SELECT ?name WHERE { ?p ex:worksAt ex:acme ; <http://www.w3.org/2000/01/rdf-schema#label> ?name }\n\
    ORDER BY ?name";
const EMPLOYEES: &str = "SELECT ?p WHERE { ?p <http://example.org/employer> ?c }";
const BROKEN: &str = "SELECT ?p WHERE { ?p";
const ANYONE: &str = "ASK { ?p a <http://example.org/Person> }";

/// A directory with the data, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-ask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("data.ttl"), DATA).unwrap();
        Dir(dir)
    }
    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An endpoint that gives one reply to each request, and then stops. The receiver gets the head
/// and the body of the requests.
fn endpoint(replies: Vec<(u16, Value)>) -> (String, Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (requests, received) = channel();
    std::thread::spawn(move || {
        for (status, reply) in replies {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                stream.read_line(&mut head).unwrap();
            }
            head = head.to_ascii_lowercase();
            let length = head.split("content-length: ").nth(1).unwrap();
            let length = length.lines().next().unwrap().parse().unwrap();
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let _ = requests.send((head, serde_json::from_slice(&body).unwrap()));
            let reply = reply.to_string();
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (address, received)
}

fn says(sparql: &str) -> (u16, Value) {
    let content = format!("```sparql\n{sparql}\n```");
    (
        200,
        json!({"choices": [{"message": {"role": "assistant", "content": content}}]}),
    )
}

/// Exit code, standard output and standard error. The endpoint's key is in none of them.
fn run(address: Option<&str>, args: &[&str]) -> (i32, String, String) {
    let (code, out, err) = run_with_key(KEY, address, args);
    assert!(!out.contains(KEY) && !err.contains(KEY), "{out}\n{err}");
    (code, out, err)
}

fn run_with_key(key: &str, address: Option<&str>, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-cli"));
    for name in ["URL", "MODEL", "KEY"] {
        command.env_remove(format!("SPARQ_NLQ_ENDPOINT_{name}"));
    }
    if let Some(address) = address {
        command
            .env("SPARQ_NLQ_ENDPOINT_URL", format!("http://{address}/v1"))
            .env("SPARQ_NLQ_ENDPOINT_MODEL", "small-model")
            .env("SPARQ_NLQ_ENDPOINT_KEY", key)
            .env("NO_PROXY", "127.0.0.1");
    }
    let output = command.args(args).output().unwrap();
    let (out, err) = [output.stdout, output.stderr]
        .map(|bytes| String::from_utf8(bytes).unwrap())
        .into();
    (output.status.code().unwrap(), out, err)
}

/// Asks once with these replies and returns the file that holds them.
fn record(dir: &Dir, replies: &[&str]) -> String {
    let (address, _requests) = endpoint(replies.iter().map(|q| says(q)).collect());
    let file = dir.path("replies.json");
    let args = [
        "ask",
        &dir.path("data.ttl"),
        "turtle",
        QUESTION,
        "--record",
        &file,
    ];
    run(Some(&address), &args);
    assert!(Path::new(&file).exists());
    file
}

#[test]
fn shows_the_answer_with_its_query_and_replays_it() {
    let dir = Dir::new("answer");
    let (data, file) = (dir.path("data.ttl"), dir.path("replies.json"));
    let (address, requests) = endpoint(vec![says(EMPLOYEES), says(WORKERS)]);
    let args = ["ask", &data, "turtle", QUESTION];
    let (code, out, err) = run(Some(&address), &[&args[..], &["--record", &file]].concat());
    assert_eq!(code, 0, "{err}");
    let (query, table) = out.split_once("\n\n").unwrap();
    assert_eq!(query, WORKERS);
    assert!(table.contains("| \"Ada\" |\n| \"Bob\" |"), "{table}");
    assert!(table.contains("(2 row(s))"), "{table}");
    // A query with a term that is not in the data goes back to the model, and the person hears it.
    assert!(
        err.contains("does not contain <http://example.org/employer>"),
        "{err}"
    );

    let (head, body) = requests.recv().unwrap();
    assert!(head.starts_with("post /v1/chat/completions "), "{head}");
    assert!(
        head.contains(&format!("authorization: bearer {KEY}")),
        "{head}"
    );
    assert_eq!(body["model"], "small-model");
    let prompt = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        prompt.ends_with(&format!("Question: {QUESTION}")),
        "{prompt}"
    );
    // The entity and the value that the question names.
    for part in [
        "\"acme\" (exact) -> <http://example.org/acme>",
        "\"1994\" -> \"1994\"",
    ] {
        assert!(prompt.contains(part), "no {part}: {prompt}");
    }
    let (_, body) = requests.recv().unwrap();
    assert!(
        body.to_string().contains("Your previous query failed"),
        "{body}"
    );

    let replay = run(None, &[&args[..], &["--replay", &file]].concat());
    assert_eq!((replay.0, &replay.1), (0, &out), "{}", replay.2);
    let other = ["ask", &data, "turtle", "Who is Eve?", "--replay", &file];
    let (code, out, err) = run(None, &other);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("no recorded completion"), "{err}");
}

#[test]
fn reads_an_index_directory() {
    let dir = Dir::new("index");
    let (data, index) = (dir.path("data.ttl"), dir.path("index"));
    let file = record(&dir, &[WORKERS]);
    let (code, _, err) = run(None, &["save", &data, "turtle", &index]);
    assert_eq!(code, 0, "{err}");
    let args = [
        "ask", &index, QUESTION, "--replay", &file, "--format", "tsv",
    ];
    let (code, out, err) = run(None, &args);
    assert_eq!(
        (code, out.as_str()),
        (0, "?name\n\"Ada\"\n\"Bob\"\n"),
        "{err}"
    );
    assert!(err.contains(WORKERS), "{err}");
}

#[test]
fn formats_the_answer() {
    let dir = Dir::new("formats");
    let data = dir.path("data.ttl");
    let file = record(&dir, &[WORKERS]);
    let ask = |more: &[&str]| {
        let args = ["ask", &data, "turtle", QUESTION, "--replay", &file];
        let (code, out, err) = run(None, &[&args[..], more].concat());
        assert_eq!(code, 0, "{more:?}: {err}");
        (out, err)
    };
    let (out, err) = ask(&["--format", "csv"]);
    assert_eq!(out, "name\r\nAda\r\nBob\r\n");
    assert!(err.contains(WORKERS), "{err}");

    let json = |more: &[&str]| -> Value {
        serde_json::from_str(&ask(&[&["--format", "json"], more].concat()).0).unwrap()
    };
    let answer = json(&[]);
    assert_eq!(answer["question"], QUESTION);
    assert_eq!(answer["sparql"], WORKERS);
    assert_eq!(answer["repairs"], 0);
    assert_eq!(
        answer["result"]["results"]["bindings"][1]["name"]["value"],
        "Bob"
    );
    assert!(answer.get("transcript").is_none());

    // Without a run there is a query and no result.
    assert_eq!(ask(&["--no-run"]).0, format!("{WORKERS}\n"));
    let answer = json(&["--no-run", "--transcript"]);
    assert_eq!(answer["sparql"], WORKERS);
    assert!(answer.get("result").is_none());
    assert_eq!(answer["transcript"][0]["outcome"], "accepted, not run");

    let file = record(&dir, &[ANYONE]);
    let args = [
        "ask", &data, "turtle", QUESTION, "--replay", &file, "--format",
    ];
    let (_, out, _) = run(None, &[&args[..], &["table"]].concat());
    assert_eq!(out, format!("{ANYONE}\n\ntrue\n"));
    let (_, out, _) = run(None, &[&args[..], &["json"]].concat());
    let answer: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(answer["result"], json!({"head": {}, "boolean": true}));
}

#[test]
fn shows_the_transcript() {
    let dir = Dir::new("transcript");
    let file = record(&dir, &[BROKEN, WORKERS]);
    let data = dir.path("data.ttl");
    let args = [
        "ask",
        &data,
        "turtle",
        QUESTION,
        "--replay",
        &file,
        "--transcript",
    ];
    let (code, out, err) = run(None, &args);
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("prompt"), "{out}");
    let mut rest = err.as_str();
    for part in [
        "--- prompt 1\nYou are a SPARQL query writer",
        BROKEN,
        "--- outcome 1\nnot valid SPARQL",
        "--- prompt 2",
        "Your previous query failed",
        "--- reply 2",
        "--- outcome 2\naccepted, 2 row(s)",
    ] {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("no {part}: {err}"))
            .1;
    }
}

#[test]
fn missing_settings_are_reported_before_the_data_is_read() {
    let (code, out, err) = run(None, &["ask", "/nonexistent.ttl", "turtle", QUESTION]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("SPARQ_NLQ_ENDPOINT_URL is not set"), "{err}");
    assert!(err.contains("SPARQ_NLQ_ENDPOINT_MODEL"), "{err}");
}

#[test]
fn an_error_of_the_endpoint_does_not_show_the_key() {
    let dir = Dir::new("endpoint-error");
    let data = dir.path("data.ttl");
    let args = ["ask", &data, "turtle", QUESTION];
    let refusal = json!({"error": {"message": format!("Incorrect API key provided: {KEY}")}});
    let (address, _requests) = endpoint(vec![(401, refusal)]);
    let (code, out, err) = run(Some(&address), &args);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("(401"), "{err}");
    assert!(
        err.contains("Incorrect API key provided: [hidden]"),
        "{err}"
    );

    // The endpoint has stopped now. A password in its URL is a secret too. Without a reply there
    // is nothing to save.
    let file = dir.path("replies.json");
    let url = format!("me:pass@{address}");
    let (code, _, err) = run(Some(&url), &[&args[..], &["--record", &file]].concat());
    assert_eq!((code, Path::new(&file).exists()), (1, false));
    assert!(err.contains(&format!("//[hidden]@{address}/v1")), "{err}");

    // A reply that repeats the key.
    let (address, _requests) = endpoint(vec![says(&format!("# {KEY}\n{ANYONE}"))]);
    let more = ["--transcript", "--record", &file];
    let (code, out, _) = run(Some(&address), &[&args[..], &more].concat());
    assert_eq!((code, out), (0, format!("# [hidden]\n{ANYONE}\n\ntrue\n")));
    assert!(!std::fs::read_to_string(&file).unwrap().contains(KEY));

    // Servers without keys get placeholders, which are ordinary words.
    let (address, _requests) = endpoint(vec![says(ANYONE)]);
    let (code, out, err) = run_with_key("Person", Some(&address), &args);
    assert_eq!((code, out), (0, format!("{ANYONE}\n\ntrue\n")), "{err}");
}

#[test]
fn gives_up_when_every_query_is_invalid() {
    let dir = Dir::new("invalid");
    let data = dir.path("data.ttl");
    let service = "SELECT * WHERE { SERVICE <http://example.org/> { ?s ?p ?o } }";
    let replies = || [says("no query"), says(service), says(BROKEN), says(WORKERS)].to_vec();
    let args = ["ask", &data, "turtle", QUESTION];
    let (address, requests) = endpoint(replies());
    let (code, out, err) = run(Some(&address), &args);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(
        err.contains("ask: no valid query after 2 repair round(s)"),
        "{err}"
    );
    assert!(
        err.contains(&format!("the last query was\n{BROKEN}\n")),
        "{err}"
    );
    assert_eq!(requests.try_iter().count(), 3);

    let (address, _requests) = endpoint(replies());
    let more = ["--format", "json", "--transcript"];
    let (code, out, _) = run(Some(&address), &[&args[..], &more].concat());
    assert_eq!(code, 1);
    let answer: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(answer["sparql"], BROKEN);
    assert!(answer["error"].as_str().unwrap().contains("no valid query"));
    assert!(answer.get("result").is_none());
    let refused = answer["transcript"][1]["outcome"].as_str().unwrap();
    assert!(
        refused.contains("SERVICE <http://example.org/>"),
        "{refused}"
    );
}

#[test]
fn shows_characters_that_could_hide_a_part_of_the_query() {
    let dir = Dir::new("escapes");
    let file = record(&dir, &[&format!("{ANYONE} # \u{1b}[2K\u{202e}")]);
    let args = [
        "ask",
        &dir.path("data.ttl"),
        "turtle",
        QUESTION,
        "--replay",
        &file,
    ];
    let (_, out, err) = run(None, &[&args[..], &["--transcript"]].concat());
    assert!(
        out.starts_with(&format!("{ANYONE} # \\u001B[2K\\u202E\n")),
        "{out}"
    );
    assert!(!err.contains(['\u{1b}', '\u{202e}']), "{err}");
}

#[test]
fn named_graphs_can_be_queried_but_the_model_does_not_know_them() {
    let dir = Dir::new("named");
    let data = dir.path("data.trig");
    std::fs::write(&data, "<http://e/g> { <http://e/s> <http://e/p> 1 }").unwrap();
    let (address, _requests) = endpoint(vec![says("ASK { GRAPH ?g { ?s <http://e/p> 1 } }")]);
    let (code, out, err) = run(Some(&address), &["ask", &data, "trig", QUESTION]);
    assert_eq!(code, 0, "{err}");
    assert!(out.ends_with("\ntrue\n"), "{out}");
    assert!(err.contains("not the 1 named graph(s)"), "{err}");
}

#[test]
fn wrong_arguments_are_usage_errors() {
    let dir = Dir::new("usage");
    let data = dir.path("data.ttl");
    for (args, problem) in [
        (&[&data, "turtle"][..], "one question"),
        (
            &[&data, "turtle", "Who", "works", "at", "Acme?"],
            "one question",
        ),
        (&[&data, "turtle", " "], "the question is empty"),
        (
            &[&data, "turtle", QUESTION, "--replay"],
            "--replay needs a file",
        ),
        (
            &[&data, "turtle", QUESTION, "--dry"],
            "unknown option --dry",
        ),
        (
            &[&data, "turtle", QUESTION, "--format", "rdf"],
            "unknown --format 'rdf'",
        ),
    ] {
        let (code, out, err) = run(None, &[&["ask"], args].concat());
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        assert!(err.contains(problem), "{args:?}: {err}");
    }
}
