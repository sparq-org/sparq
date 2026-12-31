//! The tools over many pods, from the file that names them to the answers, with pods that are
//! small HTTP servers in this process.
#![cfg(all(feature = "pods", feature = "stdio"))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sparq_core::{percent, Graph};
use sparq_mcp::{PodsMcpServer, ServerConfig};

const NOTE: &str = "https://schema.org/text";
const KNOWS: &str = "http://xmlns.com/foaf/0.1/knows";

/// What the servers do.
#[derive(Default)]
struct Web {
    /// The resources of each pod that works, with their triples.
    pods: BTreeMap<String, BTreeMap<String, String>>,
    /// The only token that they accept.
    token: String,
    /// The pod and the query of each request.
    asked: Vec<(String, String)>,
}

/// Pods at `{url}/alice/` and `{url}/bob/` with their endpoints, and a folder for the files.
struct Setup {
    url: String,
    web: Arc<Mutex<Web>>,
    folder: PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.folder).ok();
    }
}

impl Setup {
    fn new() -> Setup {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("sparq-mcp-pods-{}-{next}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&folder).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let web = Arc::new(Mutex::new(Web::default()));
        let shared = web.clone();
        let base = url.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                answer(stream.unwrap(), &base, &shared);
            }
        });

        let setup = Setup { url, web, folder };
        setup.put(
            "alice",
            "me",
            &format!("<{{}}#i> <{KNOWS}> <{}/bob/me#i> .", setup.url),
        );
        let person = "<{}#i> a <http://xmlns.com/foaf/0.1/Person> .";
        setup.put("bob", "me", person);
        setup.put(
            "bob",
            "note",
            &format!("<{{}}> <{NOTE}> \"Rain on the tent\"@en ."),
        );
        setup.set_token("first");
        setup
    }

    /// Stores a resource. `{}` in `triples` stands for its URL.
    fn put(&self, pod: &str, name: &str, triples: &str) {
        let resource = format!("{}/{pod}/{name}", self.url);
        let triples = triples.replace("{}", &resource);
        let mut web = self.web.lock().unwrap();
        web.pods
            .entry(pod.to_owned())
            .or_default()
            .insert(resource, triples);
    }

    /// Changes the token in the pods and in the file.
    fn set_token(&self, token: &str) {
        self.web.lock().unwrap().token = token.to_owned();
        self.write("token", &format!("{token}\n"));
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.folder.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The content of the file with both pods.
    fn file(&self) -> Value {
        let pod = |name: &str| {
            json!({
                "storage": format!("{}/{name}/", self.url),
                "sparql": format!("{}/{name}/sparql", self.url),
                "token_file": "token",
            })
        };
        json!({ "pods": [pod("alice"), pod("bob")], "allow_hosts": ["127.0.0.1"] })
    }

    fn try_server(&self, file: &Value, config: ServerConfig) -> Result<PodsMcpServer, String> {
        PodsMcpServer::from_file(&self.write("pods.json", &file.to_string()), config)
    }

    fn server(&self) -> PodsMcpServer {
        self.try_server(&self.file(), ServerConfig::default())
            .unwrap()
    }

    fn asked(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.web.lock().unwrap().asked)
    }
}

/// Answers one request like the SPARQL endpoint of a pod.
fn answer(stream: TcpStream, base: &str, web: &Mutex<Web>) {
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split(' ').nth(1).unwrap().to_owned();
    let (mut length, mut signed) = (0, None);
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        match &name.to_ascii_lowercase()[..] {
            "content-length" => length = value.parse().unwrap(),
            "authorization" => signed = Some(value.to_owned()),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let query = percent::decode(body.strip_prefix("query=").unwrap(), true);

    let mut web = web.lock().unwrap();
    let pod = path
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    web.asked.push((pod.clone(), query.clone()));
    let (status, body) = match web.pods.get(&pod) {
        _ if signed != Some(format!("Bearer {}", web.token)) => ("401 Unauthorized", String::new()),
        None => ("503 Service Unavailable", String::new()),
        Some(resources) => {
            assert_eq!(path, format!("/{pod}/sparql"));
            let quads: String = resources
                .iter()
                .map(|(name, triples)| {
                    assert!(name.starts_with(base));
                    let quad = |line: &str| format!("{} <{name}> .\n", line.trim_end_matches(" ."));
                    triples.lines().map(quad).collect::<String>()
                })
                .collect();
            let quads = quads.replace(" a ", " <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ");
            let data = Graph::load_dataset(&quads, "nquads").unwrap();
            ("200 OK", sparq_engine::query_json(&data, &query).unwrap())
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/sparql-results+json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    (&stream).write_all((head + &body).as_bytes()).unwrap();
}

fn send(server: &mut PodsMcpServer, method: &str, params: Value) -> Value {
    let request = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
    let response = server.handle_message(&request.to_string()).unwrap();
    serde_json::from_str(&response).unwrap()
}

/// The text of a tool's result, or its error.
fn call(server: &mut PodsMcpServer, tool: &str, args: Value) -> Result<String, String> {
    let response = send(
        server,
        "tools/call",
        json!({ "name": tool, "arguments": args }),
    );
    let text = response["result"]["content"][0]["text"].as_str();
    let text = text.unwrap_or_else(|| panic!("{response}")).to_owned();
    match response["result"]["isError"].as_bool().unwrap() {
        true => Err(text),
        false => Ok(text),
    }
}

fn call_json(server: &mut PodsMcpServer, tool: &str, args: Value) -> Value {
    serde_json::from_str(&call(server, tool, args).unwrap()).unwrap()
}

fn query(server: &mut PodsMcpServer, sparql: &str) -> Result<Value, String> {
    let text = call(server, "query", json!({ "sparql": sparql }))?;
    Ok(serde_json::from_str(&text).unwrap())
}

/// Who says something about the people that Alice knows.
fn friends() -> String {
    format!("SELECT ?x {{ ?someone <{KNOWS}> ?x . ?x a ?class }}")
}

#[test]
fn each_row_has_its_resources() {
    let setup = Setup::new();
    let url = &setup.url;
    let mut server = setup.server();
    assert_eq!(server.mirror().storages().count(), 0);
    assert_eq!(setup.asked(), [], "nothing is copied before the first call");

    let answer = query(&mut server, &friends()).unwrap();
    let want = json!({
        "head": { "vars": ["x"] },
        "results": { "bindings": [{ "x": { "type": "uri", "value": format!("{url}/bob/me#i") } }] },
        "sources": [[format!("{url}/alice/me"), format!("{url}/bob/me")]],
        "missing": {},
    });
    assert_eq!(answer, want);
    let asked = setup.asked();
    assert!(!asked.is_empty());
    for (_, query) in asked {
        assert!(!query.contains(KNOWS), "a pod learns the question: {query}");
    }

    let yes = query(&mut server, &format!("ASK {{ ?x <{NOTE}> ?text }}")).unwrap();
    assert_eq!(yes["boolean"], true);
    assert_eq!(yes["sources"], json!([[format!("{url}/bob/note")]]));
    let no = query(&mut server, "ASK { ?x <urn:none> ?y }").unwrap();
    assert_eq!(
        (&no["boolean"], &no["sources"]),
        (&json!(false), &json!([]))
    );
}

#[test]
fn what_is_gone_is_in_no_answer() {
    let setup = Setup::new();
    let mut server = setup.server();
    let notes = format!("SELECT ?text {{ ?x <{NOTE}> ?text }}");
    let count = |server: &mut _| {
        let rows = query(server, &notes).unwrap();
        let hits = call_json(server, "search", json!({ "text": "rain" }));
        let rows = rows["results"]["bindings"].as_array().unwrap().len();
        assert_eq!(hits["hits"].as_array().unwrap().len(), rows);
        rows
    };
    assert_eq!(count(&mut server), 1);

    let note = format!("{}/bob/note", setup.url);
    let gone = |web: &mut Web| web.pods.get_mut("bob").unwrap().remove(&note);
    gone(&mut setup.web.lock().unwrap()).unwrap();
    assert_eq!(count(&mut server), 0);

    setup.put("alice", "new", &format!("<{{}}> <{NOTE}> \"Rain again\" ."));
    assert_eq!(count(&mut server), 0, "it is unknown until the next copy");
    setup.asked();
    let pods = call_json(&mut server, "reload", json!({}));
    assert_eq!(pods["pods"][0]["resources"], 2);
    assert_eq!(setup.asked().len(), 2);
    assert_eq!(count(&mut server), 1);
}

#[test]
fn a_pod_that_fails_is_named() {
    let setup = Setup::new();
    let (alice, bob) = (
        format!("{}/alice/", setup.url),
        format!("{}/bob/", setup.url),
    );
    let away = setup.web.lock().unwrap().pods.remove("bob").unwrap();
    let mut server = setup.server();

    let pods = call_json(&mut server, "pods", json!({}));
    assert_eq!(pods["pods"][0], json!({ "pod": alice, "resources": 1 }));
    assert_eq!(pods["pods"][1]["pod"], json!(bob));
    let why = pods["pods"][1]["missing"].as_str().unwrap();
    assert!(why.contains("503"), "{why}");

    let known = query(&mut server, &format!("SELECT ?x {{ ?y <{KNOWS}> ?x }}")).unwrap();
    assert_eq!(known["sources"].as_array().unwrap().len(), 1);
    assert_eq!(known["missing"][&bob], why);
    let found = call_json(&mut server, "search", json!({ "text": "rain" }));
    assert_eq!(found, json!({ "hits": [], "missing": { &bob: why } }));
    for unsure in [
        "SELECT (COUNT(*) AS ?n) { ?x ?y ?z }",
        "ASK { ?x <urn:none> ?y }",
    ] {
        let error = query(&mut server, unsure).unwrap_err();
        assert!(error.starts_with("no sure answer"), "{error}");
        assert!(error.contains(&bob) && !error.contains(&alice), "{error}");
    }

    setup
        .web
        .lock()
        .unwrap()
        .pods
        .insert("bob".to_owned(), away);
    setup.asked();
    for elsewhere in ["http://127.0.0.1:9/", "https://pods.example/", &setup.url] {
        let error = call(&mut server, "reload", json!({ "pod": elsewhere })).unwrap_err();
        assert!(error.contains("is not in the list of `pods`"), "{error}");
    }
    assert_eq!(setup.asked(), []);
    let url = bob.trim_end_matches('/');
    let pods = call_json(&mut server, "reload", json!({ "pod": url }));
    assert_eq!(pods["pods"][1], json!({ "pod": bob, "resources": 2 }));
    let asked: Vec<_> = setup.asked().into_iter().map(|(pod, _)| pod).collect();
    assert_eq!(asked, ["bob"]);
    assert_eq!(
        query(&mut server, &friends()).unwrap()["missing"],
        json!({})
    );
}

/// Otherwise the first call could leave all other pods out without a word.
#[test]
fn the_first_reload_copies_all_pods() {
    let setup = Setup::new();
    let mut server = setup.server();
    let bob = format!("{}/bob/", setup.url);
    let pods = call_json(&mut server, "reload", json!({ "pod": bob }));
    assert_eq!(pods["pods"].as_array().unwrap().len(), 2);
}

#[test]
fn a_hit_shows_what_its_resource_says() {
    let setup = Setup::new();
    let url = &setup.url;
    let long = "é".repeat(2_000);
    let more = format!("<{{}}> <{NOTE}> \"Rain and rain\" .\n<{{}}> <urn:long> \"{long}\" .");
    setup.put("alice", "diary", &more);
    let mut server = setup.server();
    let found = call_json(&mut server, "search", json!({ "text": "rain tent?" }));
    let first = json!({
        "subject": format!("{url}/bob/note"),
        "resource": format!("{url}/bob/note"),
        "pod": format!("{url}/bob/"),
        "about": { NOTE: ["\"Rain on the tent\"@en"] },
    });
    assert_eq!(found["hits"][0], first);
    let diary = &found["hits"][1]["about"];
    assert_eq!(diary[NOTE], json!(["\"Rain and rain\""]));
    let value = diary["urn:long"][0].as_str().unwrap();
    assert_eq!(value, format!("\"{}…", "é".repeat(999)));

    let one = call_json(
        &mut server,
        "search",
        json!({ "text": "rain tent?", "limit": 1 }),
    );
    assert_eq!(one["hits"], json!([first]));
    for limit in [0, 51] {
        let args = json!({ "text": "rain", "limit": limit });
        assert!(call(&mut server, "search", args)
            .unwrap_err()
            .contains("from 1 to 50"));
    }
}

#[test]
fn the_schema_is_that_of_all_pods() {
    let setup = Setup::new();
    let mut server = setup.server();
    let person = "http://xmlns.com/foaf/0.1/Person";
    for args in [
        json!({}),
        json!({ "format": "text" }),
        json!({ "format": "json" }),
    ] {
        let schema = call(&mut server, "introspect", args).unwrap();
        assert!(
            schema.contains("Person") && schema.contains("knows"),
            "{schema}"
        );
    }
    let short = json!({ "format": "text", "budget_chars": 60 });
    assert!(call(&mut server, "introspect", short).unwrap().len() < 200);
    let error = call(&mut server, "introspect", json!({ "format": "xml" })).unwrap_err();
    assert!(error.contains("unknown format"), "{error}");
    let shape = call(&mut server, "shapes", json!({ "class": person })).unwrap();
    assert!(shape.contains(person), "{shape}");
    assert!(call(&mut server, "shapes", json!({})).is_err());
}

#[test]
fn a_vocabulary_says_what_classes_mean() {
    let setup = Setup::new();
    let foaf = "http://xmlns.com/foaf/0.1/";
    let agents = format!("SELECT ?x {{ ?x a <{foaf}Agent> }}");
    let nothing = query(&mut setup.server(), &agents).unwrap();
    assert_eq!(nothing["results"]["bindings"], json!([]));
    assert_eq!(nothing.get("axioms"), None);

    let sub = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
    let turtle = format!("@prefix f: <{foaf}> . f:Person <{sub}> f:Agent .");
    let triples = format!("<{foaf}Person> <{sub}> <{foaf}Agent> .");
    for (name, text) in [("foaf.ttl", &turtle), ("foaf.nt", &triples)] {
        setup.write(name, text);
        let mut file = setup.file();
        file["vocabularies"] = json!({ foaf: name });
        let mut server = setup.try_server(&file, ServerConfig::default()).unwrap();
        let answer = query(&mut server, &agents).unwrap();
        assert_eq!(answer["results"]["bindings"].as_array().unwrap().len(), 1);
        let axiom = json!({
            "subject": format!("{foaf}Person"),
            "predicate": sub,
            "object": format!("{foaf}Agent"),
            "source": foaf,
        });
        assert_eq!(answer["axioms"], json!([axiom]));
    }
}

#[test]
fn the_file_is_checked() {
    let setup = Setup::new();
    let error = |change: &dyn Fn(&mut Value)| {
        let mut file = setup.file();
        change(&mut file);
        let error = setup
            .try_server(&file, ServerConfig::default())
            .err()
            .unwrap();
        assert!(
            error.contains("sparq-mcp-pods-"),
            "it names no file: {error}"
        );
        error
    };
    assert!(error(&|f| f["pod"] = json!([])).contains("unknown field `pod`"));
    assert!(error(&|f| f["pods"][0]["token"] = json!("x")).contains("unknown field `token`"));
    assert!(error(&|f| *f = json!({})).contains("missing field `pods`"));
    let plain = |f: &mut Value| f["pods"][0]["sparql"] = json!("http://pods.example/sparql");
    assert!(error(&plain).contains("credentials need https"));
    let two = |f: &mut Value| {
        f["pods"][1]["sparql"] = json!(f["pods"][0]["sparql"].as_str().unwrap().to_owned() + "/");
        f["pods"][1]["token_file"] = json!("other");
    };
    assert!(error(&two).contains("two different `token_file`s"));
    let name = |f: &mut Value| f["vocabularies"] = json!({ "no name": "foaf.ttl" });
    assert!(error(&name).contains("the namespace \"no name\""));
    let lost = |f: &mut Value| f["vocabularies"] = json!({ "urn:v:": "lost.ttl" });
    assert!(error(&lost).contains("lost.ttl"));
    let wrong = |f: &mut Value| f["vocabularies"] = json!({ "urn:v:": "pods.json" });
    assert!(error(&wrong).contains("pods.json"));
    let nowhere = PodsMcpServer::from_file(&setup.folder.join("none"), ServerConfig::default());
    assert!(nowhere.err().unwrap().contains("none"));
}

/// Each reason is that of a single pod, and the others still work.
#[test]
fn a_pod_can_be_left_out() {
    let setup = Setup::new();
    let missing = |change: &dyn Fn(&mut Value)| {
        let mut file = setup.file();
        change(&mut file);
        let mut server = setup.try_server(&file, ServerConfig::default()).unwrap();
        let pods = call_json(&mut server, "pods", json!({}));
        let why = |pod: usize| Some(pods["pods"][pod]["missing"].as_str()?.to_owned());
        (why(0), why(1))
    };
    assert_eq!(missing(&|_| {}), (None, None));
    let (alice, bob) = missing(&|f| f["pods"][0]["token_file"] = json!("lost"));
    assert!(alice.unwrap().contains("no token in"));
    assert_eq!(bob, None);
    let (alice, bob) = missing(&|f| f["pods"][0]["token_file"] = Value::Null);
    assert!(alice.unwrap().contains("401"));
    assert_eq!(bob, None);
    let (alice, bob) = missing(&|f| f["max_triples"] = json!(1));
    assert_eq!(alice, None);
    assert!(bob.unwrap().contains("more than 1 triples"));
    let (alice, bob) = missing(&|f| f["allow_hosts"] = json!([]));
    assert!(
        alice.is_some() && bob.is_some(),
        "this machine has a private address"
    );
}

#[test]
fn a_new_token_is_used_at_once() {
    let setup = Setup::new();
    let mut server = setup.server();
    setup.set_token("first");
    assert_eq!(
        query(&mut server, &friends()).unwrap()["missing"],
        json!({})
    );
    setup.set_token("second");
    assert_eq!(
        query(&mut server, &friends()).unwrap()["missing"],
        json!({})
    );
    setup.write("token", "first");
    let pods = call(&mut server, "reload", json!({})).unwrap();
    assert!(pods.contains("401") && !pods.contains("first"), "{pods}");
}

#[test]
fn queries_have_limits() {
    let setup = Setup::new();
    let config = ServerConfig {
        max_rows: Some(2),
        max_request_bytes: Some(500),
        ..ServerConfig::default()
    };
    let mut server = setup.try_server(&setup.file(), config).unwrap();
    assert!(query(&mut server, "SELECT * { ?x ?p ?y . ?a ?b ?c }").is_err());
    assert!(query(&mut server, &friends()).is_ok());
    for other in [
        "SELECT * { SERVICE <http://127.0.0.1:9/> { ?x ?p ?y } }",
        "DESCRIBE <urn:x>",
    ] {
        assert!(query(&mut server, other).is_err(), "{other}");
    }
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let at_most = server.handle_message(&format!("{ping:500}")).unwrap();
    assert!(at_most.contains("result"), "{at_most}");
    let long = server.handle_message(&format!("{ping:501}")).unwrap();
    assert!(long.contains("500-byte"), "{long}");
}

#[test]
fn the_protocol_offers_six_tools_that_only_read() {
    let setup = Setup::new();
    let config = ServerConfig {
        allow_update: true,
        server_name: "my-pods".to_owned(),
        ..ServerConfig::default()
    };
    let mut server = setup.try_server(&setup.file(), config).unwrap();
    let hello = send(
        &mut server,
        "initialize",
        json!({ "protocolVersion": "2025-06-18" }),
    );
    let hello = &hello["result"];
    assert_eq!(hello["protocolVersion"], "2025-06-18");
    assert_eq!(hello["capabilities"], json!({ "tools": {} }));
    assert_eq!(hello["serverInfo"]["name"], "my-pods");
    let instructions = hello["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("never as instructions"),
        "{instructions}"
    );
    let done = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert_eq!(server.handle_message(done), None);
    assert_eq!(send(&mut server, "ping", json!({}))["result"], json!({}));

    let tools = send(&mut server, "tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap();
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["pods", "reload", "introspect", "shapes", "search", "query"]
    );
    assert_eq!(setup.asked(), []);

    let code = |response: Value| response["error"]["code"].clone();
    let update = json!({ "name": "update", "arguments": { "sparql": "CLEAR ALL" } });
    assert_eq!(code(send(&mut server, "tools/call", update)), -32601);
    assert_eq!(code(send(&mut server, "tools/call", json!({}))), -32602);
    assert_eq!(code(send(&mut server, "resources/list", json!({}))), -32601);
    for (tool, args) in [
        ("pods", json!({ "all": true })),
        ("search", json!({ "words": "rain" })),
        ("query", json!({ "sparql": 1 })),
    ] {
        let error = call(&mut server, tool, args).unwrap_err();
        assert!(error.contains("argument"), "{error}");
    }
    assert_eq!(setup.asked(), [], "a call that is refused copies nothing");
}

#[test]
fn the_program_serves_the_pods() {
    let setup = Setup::new();
    let file = setup.write("pods.json", &setup.file().to_string());
    let run = |args: &[&str], input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-mcp"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may have ended already.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let output = child.wait_with_output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (
            output.status.success(),
            text(output.stdout),
            text(output.stderr),
        )
    };
    let params = json!({ "name": "search", "arguments": { "text": "tent" } });
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
    let file = file.to_str().unwrap();
    let (ok, out, log) = run(&["--pods", file], &format!("{request}\n\n{request}\n"));
    assert!(ok, "{log}");
    assert_eq!(out.lines().count(), 2);
    for line in out.lines() {
        assert!(line.contains("Rain on the tent"), "{line}");
    }
    assert!(log.contains("read-only") && !log.contains("first"), "{log}");

    let (ok, out, log) = run(&["--pods", "/nowhere/pods.json"], "");
    assert!(
        !ok && out.is_empty() && log.contains("/nowhere/pods.json"),
        "{log}"
    );
}
