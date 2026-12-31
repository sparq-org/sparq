//! sq-jxjgr: the opt-in server-side NL `ask` tool, exercised through the REAL
//! MCP dispatch (`McpServer::handle_message`). This suite ONLY compiles/runs with the
//! `nlq` feature (`#![cfg(feature = "nlq")]`), so it covers the feature-ON state.
//!
//! NO live network call: one test answers for the model on a local port. The details of the
//! NL→SPARQL loop are covered by the `nlq::tests` unit suite in src/nlq.rs, which can
//! inject a stub `Llm`. The load-bearing fail-closed invariant is the **clean degrade**
//! path. Here we assert that with the feature ON but NO backend configured:
//!   - the `ask` tool is NOT advertised in `tools/list` (degrade by absence); and
//!   - a direct `tools/call` for `ask` returns a clear "not configured" TOOL error
//!     (`isError: true`) — never a fabricated answer, never a panic / protocol error.
#![cfg(feature = "nlq")]

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_mcp::McpServer;

const TTL: &str = r#"@prefix ex: <http://ex/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
ex:alice rdf:type ex:Person ; ex:name "Alice" .
ex:bob   rdf:type ex:Person ; ex:name "Bob" .
"#;

fn graph() -> Graph {
    Graph::load_str(TTL, "turtle").expect("load turtle")
}

fn call(server: &mut McpServer, raw: &str) -> Value {
    serde_json::from_str(&server.handle_message(raw).expect("request gets a response"))
        .expect("response is valid JSON")
}

/// Serializes the tests that mutate the process-global backend env vars.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Clear every backend-selecting env var so the test is hermetic, run `f`, then restore.
fn with_no_backend(f: impl FnOnce()) {
    with_env(&[], f)
}

/// Clear every backend-selecting env var, apply `set`, run `f`, then restore.
fn with_env(set: &[(&str, &str)], f: impl FnOnce()) {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let vars = [
        "SPARQ_NLQ_ENDPOINT_URL",
        "SPARQ_NLQ_ENDPOINT_MODEL",
        "SPARQ_NLQ_ENDPOINT_KEY",
        "ANTHROPIC_API_KEY",
    ];
    let saved: Vec<(&str, Option<String>)> =
        vars.iter().map(|v| (*v, std::env::var(v).ok())).collect();
    for v in vars {
        std::env::remove_var(v);
    }
    for (k, v) in set {
        std::env::set_var(k, v);
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    for (v, val) in saved {
        match val {
            Some(val) => std::env::set_var(v, val),
            None => std::env::remove_var(v),
        }
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn ask_is_not_advertised_when_no_backend_is_configured() {
    with_no_backend(|| {
        let mut server = McpServer::new(graph());
        let resp = call(
            &mut server,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        );
        let names: Vec<&str> = resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        // The structured tools are always present; `ask` is hidden until a backend is set.
        assert!(names.contains(&"shapes"), "{names:?}");
        assert!(
            !names.contains(&"ask"),
            "ask must NOT be advertised with no backend configured: {names:?}"
        );
    });
}

#[test]
fn ask_call_with_no_backend_returns_a_clean_not_configured_error_not_an_answer() {
    with_no_backend(|| {
        let mut server = McpServer::new(graph());
        let req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"ask",
            "arguments":{"question":"how many people are there?"}
        }}"#;
        let resp = call(&mut server, req);
        // Fail-closed: a TOOL error the client can read, NOT a JSON-RPC protocol error and
        // NOT a (fabricated) answer.
        assert!(resp["error"].is_null(), "{resp}");
        assert!(resp["result"]["isError"].as_bool().unwrap(), "{resp}");
        let msg = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("not configured"), "{msg}");
        // It names both backends so the operator can fix it.
        assert!(msg.contains("SPARQ_NLQ_ENDPOINT_URL"), "{msg}");
        assert!(msg.contains("ANTHROPIC_API_KEY"), "{msg}");
        // CRUCIAL: never a fabricated answer (no executed SPARQL, no result rows).
        assert!(
            !msg.contains("\"sparql\""),
            "an unconfigured ask must NEVER return a fabricated answer: {msg}"
        );
    });
}

/// Answers every chat completion with `sparql` until the test ends, and gives its base URL.
fn model_that_writes(sparql: &'static str) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap() > 2 {
                let header = line.to_ascii_lowercase();
                if let Some(value) = header.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                line.clear();
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let content = format!("```sparql\n{sparql}\n```");
            let body = json!({"choices": [{"message": {"content": content}}]}).to_string();
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    url
}

#[test]
fn both_tools_are_advertised_and_use_the_configured_backend() {
    const SPARQL: &str = "SELECT ?name WHERE { <http://ex/alice> <http://ex/name> ?name }";
    let url = model_that_writes(SPARQL);
    with_env(
        &[
            ("SPARQ_NLQ_ENDPOINT_URL", &url),
            ("SPARQ_NLQ_ENDPOINT_MODEL", "test-model"),
        ],
        || {
            let mut server = McpServer::new(graph());
            let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
            let list = call(&mut server, list);
            let tools = list["result"]["tools"].as_array().unwrap();
            let mut use_tool = |name: &str| -> Value {
                assert!(tools.iter().any(|tool| tool["name"] == name), "{list}");
                let request = json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {"name": name, "arguments": {"question": "What is Alice's name?"}}
                });
                let answer = call(&mut server, &request.to_string());
                assert_eq!(answer["result"]["isError"], false, "{answer}");
                let text = answer["result"]["content"][0]["text"].as_str().unwrap();
                serde_json::from_str(text).unwrap()
            };
            let answer = use_tool("ask");
            assert_eq!(answer["sparql"], SPARQL);
            assert_eq!(answer["result"]["rows"], json!([{"name": "\"Alice\""}]));
            let translation = use_tool("nl_query");
            assert_eq!(translation["sparql"], SPARQL);
            assert_eq!(translation["executed"], false);
            assert_eq!(translation["result"], Value::Null);
        },
    );
}

#[test]
fn a_backend_is_configured_by_its_whole_set_of_variables() {
    let url = ("SPARQ_NLQ_ENDPOINT_URL", "http://127.0.0.1:1/v1");
    let model = ("SPARQ_NLQ_ENDPOINT_MODEL", "test-model");
    let key = ("ANTHROPIC_API_KEY", "test-key");
    let cases: [(&[_], bool); 6] = [
        (&[url, model], true),
        (&[key], true),
        (&[url], false),
        (&[model], false),
        (&[url, ("SPARQ_NLQ_ENDPOINT_MODEL", "")], false),
        (&[("ANTHROPIC_API_KEY", "")], false),
    ];
    for (set, configured) in cases {
        with_env(set, || {
            let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
            let list = call(&mut McpServer::new(graph()), list);
            let offered = list.to_string().contains(r#""name":"nl_query""#);
            assert_eq!(offered, configured, "{set:?}");
        });
    }
}

#[test]
fn ask_with_a_zero_ms_timeout_is_a_timeout_not_a_ten_second_fallback() {
    // A backend IS configured (an OpenAI-compatible endpoint on a port nothing listens
    // on), and query_timeout_ms = Some(0). The expired deadline must surface as a timeout
    // before the model is contacted. Before the fix the adapter fell back to the
    // NlqConfig 10 s default and went on to call the endpoint (a connection error).
    with_env(
        &[
            ("SPARQ_NLQ_ENDPOINT_URL", "http://127.0.0.1:1/v1"),
            ("SPARQ_NLQ_ENDPOINT_MODEL", "test-model"),
        ],
        || {
            let config = sparq_mcp::ServerConfig {
                query_timeout_ms: Some(0),
                ..sparq_mcp::ServerConfig::default()
            };
            let mut server = McpServer::with_config(graph(), config);
            let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"ask",
                "arguments":{"question":"how many people are there?"}
            }}"#;
            let resp = call(&mut server, req);
            assert!(resp["error"].is_null(), "{resp}");
            assert!(resp["result"]["isError"].as_bool().unwrap(), "{resp}");
            let msg = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(msg.contains("timeout"), "{msg}");
            assert!(!msg.contains("\"sparql\""), "{msg}");
        },
    );
}
