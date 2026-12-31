//! sq-u16eq — end-to-end tests for the pod-backed MCP server (feature
//! `solid`): LDP resource/container CRUD tools over a real `PodStore` with a real
//! materialized WAC view, driven through the actual JSON-RPC dispatch core.
//!
//! Load-bearing invariants (each would flip red under the matching mutation):
//! - **Existence non-disclosure (ERR-3)**: the error for an EXISTING document the
//!   session may not read is byte-identical to the error for a NONEXISTENT one.
//! - **Data-derived containment (READ-3)**: `container_list` returns exactly the
//!   stored `ldp:contains` members — including one whose IRI lives OUTSIDE the
//!   container's path — and omits a stored document that has no containment triple
//!   (an IRI-path-guessing implementation would get both wrong).
//! - **Shared dataset (READ-4)**: a `resource_put` is immediately visible to the
//!   SPARQL `query` tool, and vice-versa surfaces cannot disagree.
//! - **Write gating (WRITE-1)**: with `allow_update = false` the mutating tools are
//!   neither advertised nor callable.
//! - **ACL write-through (WRITE-7)**: a `resource_put`/`resource_delete` of an
//!   `.acl` re-derives authorization atomically (grant appears/disappears with no
//!   separate materialize call), and a malformed ACL body changes nothing.
//! - **Content negotiation (READ-2, sq-wbsf5)**: `accept: text/turtle` yields REAL
//!   prefix-compacted Turtle carrying the same triples as the N-Triples body (N-Triples
//!   relabelled `text/turtle` fails); absent `accept` is unchanged; ERR-3 non-disclosure
//!   holds in the Turtle path; and an unservable `accept` answers identically whether
//!   the resource exists, is unreadable, or is absent. Non-RDF bodies are REFUSED with
//!   the scope-out named, never stored.

#![cfg(feature = "solid")]

use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_mcp::{SolidMcpServer, SolidServerConfig};
use sparq_solid::PodStore;

const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";

/// A small WAC pod: a root container; `notes/` (one doc, one out-of-path member stored
/// at `shared/doc`, one UNLISTED doc); a `secret/` subtree governed by its own ACL
/// (bob-only); and a root ACL granting alice Read/Write/Control on the root and by
/// default.
fn pod() -> PodStore {
    PodStore::new(Graph::load_dataset(POD_NQ, "nquads").expect("fixture parses"))
}

/// The N-Quads behind [`pod`].
const POD_NQ: &str = r#"
<https://pod.ex/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/notes/> <https://pod.ex/> .
<https://pod.ex/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/secret/> <https://pod.ex/> .
<https://pod.ex/notes/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/notes/n1> <https://pod.ex/notes/> .
<https://pod.ex/notes/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/shared/doc> <https://pod.ex/notes/> .
<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
<https://pod.ex/shared/doc#it> <https://ex.dev/ns#title> "shared" <https://pod.ex/shared/doc> .
<https://pod.ex/notes/unlisted#it> <https://ex.dev/ns#title> "orphan" <https://pod.ex/notes/unlisted> .
<https://pod.ex/secret/s1#it> <https://ex.dev/ns#title> "classified" <https://pod.ex/secret/s1> .
<https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Control> <https://pod.ex/.acl> .
<https://pod.ex/secret/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/secret/.acl> .
<https://pod.ex/secret/.acl#a> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/secret/> <https://pod.ex/secret/.acl> .
<https://pod.ex/secret/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> <https://pod.ex/secret/.acl> .
<https://pod.ex/secret/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/secret/.acl> .
"#;

fn server_for(agent: &str, allow_update: bool) -> SolidMcpServer {
    let config = SolidServerConfig {
        agent: Some(agent.to_string()),
        allow_update,
        ..SolidServerConfig::default()
    };
    SolidMcpServer::with_config(pod(), config).expect("materializes")
}

fn parse(resp: &str) -> Value {
    serde_json::from_str(resp).expect("response is valid JSON")
}

fn rpc(server: &mut SolidMcpServer, raw: &str) -> Value {
    parse(&server.handle_message(raw).expect("request gets a response"))
}

/// Call one tool, returning `(text, is_error)` from the MCP `CallToolResult`.
fn tool(server: &mut SolidMcpServer, name: &str, args: Value) -> (String, bool) {
    let req = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let resp = rpc(server, &req.to_string());
    let result = &resp["result"];
    assert!(
        result.is_object(),
        "tools/call must yield a tool result (got protocol error: {resp})"
    );
    (
        result["content"][0]["text"]
            .as_str()
            .expect("text content")
            .to_string(),
        result["isError"].as_bool().unwrap_or(false),
    )
}

fn tool_names(server: &mut SolidMcpServer) -> Vec<String> {
    let resp = rpc(server, r#"{"jsonrpc":"2.0","id":9,"method":"tools/list"}"#);
    resp["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|t| t["name"].as_str().expect("name").to_string())
        .collect()
}

// ───────────────────────── `Read` class ─────────────────────────

#[test]
fn read_only_pod_server_advertises_read_tools_only() {
    let mut s = server_for(ALICE, false);
    let names = tool_names(&mut s);
    assert_eq!(
        names,
        [
            "query",
            "resource_get",
            "container_list",
            "introspect",
            "shapes",
            "stats"
        ]
    );
}

/// They count or list over the whole store, so a session could learn about documents that it
/// may not read.
#[test]
fn whole_store_discovery_tools_are_refused() {
    let mut s = server_for(ALICE, false);
    for (name, arguments) in [("facets", json!({})), ("complete", json!({"prefix": "a"}))] {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        });
        let reply = rpc(&mut s, &request.to_string());
        assert_eq!(reply["error"]["code"], -32601, "{reply}");
    }
}

#[test]
fn write_enabled_pod_server_advertises_the_mutating_tools() {
    let mut s = server_for(ALICE, true);
    let names = tool_names(&mut s);
    assert_eq!(
        names,
        [
            "query",
            "resource_get",
            "container_list",
            "introspect",
            "shapes",
            "stats",
            "update",
            "resource_put",
            "resource_delete",
            "container_create"
        ]
    );
}

#[test]
fn a_writable_pod_does_not_offer_form_edits() {
    let mut server = server_for(ALICE, true);
    assert!(!tool_names(&mut server)
        .iter()
        .any(|name| name == "apply_form_edit"));
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "apply_form_edit", "arguments": {}}
    });
    let reply = rpc(&mut server, &request.to_string());
    assert_eq!(reply["error"]["code"], -32601, "{reply}");
}

#[test]
fn resource_get_serves_the_document_as_ntriples() {
    let mut s = server_for(ALICE, false);
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(!is_err, "authorized read must succeed: {text}");
    let v: Value = serde_json::from_str(&text).expect("result is JSON");
    assert_eq!(v["url"], "https://pod.ex/notes/n1");
    assert_eq!(v["content_type"], "application/n-triples");
    let content = v["content"].as_str().expect("content");
    assert!(
        content.contains("\"hello\""),
        "the document body is served: {content}"
    );
    assert!(
        !content.contains("classified"),
        "resource_get must serve ONE document, not the dataset"
    );
}

#[test]
fn resource_get_rejects_an_unservable_accept_instead_of_coercing() {
    let mut s = server_for(ALICE, false);
    for accept in ["application/ld+json", "application/rdf+xml", "image/png"] {
        let (text, is_err) = tool(
            &mut s,
            "resource_get",
            json!({"url": "https://pod.ex/notes/n1", "accept": accept}),
        );
        assert!(
            is_err,
            "unsupported accept must be a tool error, not silent coercion: {text}"
        );
        assert!(text.contains("unsupported accept"), "honest error: {text}");
        assert!(
            text.contains("application/n-triples") && text.contains("text/turtle"),
            "the refusal must name what IS served: {text}"
        );
    }
}

// ── sq-wbsf5: `accept` content negotiation (READ-2) ──

#[test]
fn resource_get_serves_turtle_when_accept_asks_for_it() {
    // The negotiated body must be REAL Turtle (prefix-compacted, so N-Triples returned
    // under a `text/turtle` label would not pass), and must parse back to the very same
    // triples the default N-Triples body carries — negotiation changes syntax, not content.
    let mut s = server_for(ALICE, false);
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/", "accept": "text/turtle"}),
    );
    assert!(!is_err, "authorized read must succeed: {text}");
    let v: Value = serde_json::from_str(&text).expect("result is JSON");
    assert_eq!(v["content_type"], "text/turtle");
    let ttl = v["content"].as_str().expect("content");
    assert!(
        ttl.contains("@prefix ldp:") && ttl.contains("ldp:contains"),
        "the body must be prefix-compacted Turtle, not N-Triples relabelled: {ttl}"
    );

    let (nt_text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/"}),
    );
    let nt = serde_json::from_str::<Value>(&nt_text).expect("result is JSON");
    let from_ttl = Graph::load_str(ttl, "turtle").expect("the served Turtle parses");
    let from_nt = Graph::load_str(nt["content"].as_str().expect("content"), "ntriples")
        .expect("the served N-Triples parses");
    assert_eq!(
        from_ttl.len(),
        from_nt.len(),
        "both representations carry the same triples"
    );
    assert!(sparq_engine::ask(
        &from_ttl,
        "ASK { <https://pod.ex/notes/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/notes/n1> }"
    )
    .expect("ASK evaluates"));
}

#[test]
fn resource_get_defaults_to_ntriples_when_accept_is_absent() {
    // The v1 default is load-bearing: a caller that never sent `accept` must not silently
    // change syntax now that a second representation exists.
    let mut s = server_for(ALICE, false);
    let (text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    let v: Value = serde_json::from_str(&text).expect("result is JSON");
    assert_eq!(v["content_type"], "application/n-triples");
    let (explicit, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1", "accept": "application/n-triples"}),
    );
    assert_eq!(
        text, explicit,
        "absent `accept` must serve exactly the N-Triples body"
    );
}

#[test]
fn turtle_negotiation_does_not_weaken_existence_non_disclosure() {
    // ERR-3 must hold in EVERY representation: a Turtle read of an existing-but-unreadable
    // document is byte-identical to a Turtle read of a nonexistent one.
    let mut s = server_for(ALICE, false);
    let (denied, is_err_denied) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/secret/s1", "accept": "text/turtle"}),
    );
    let (absent, is_err_absent) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/secret/nope", "accept": "text/turtle"}),
    );
    assert!(is_err_denied && is_err_absent);
    assert_eq!(
        denied.replace("secret/s1", "X"),
        absent.replace("secret/nope", "X"),
        "the Turtle path must not disclose existence"
    );
    // The message is the SAME template the N-Triples path uses — not a Turtle-specific one.
    let (nt_denied, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/secret/s1"}),
    );
    assert_eq!(denied, nt_denied);
}

#[test]
fn an_unservable_accept_answers_the_same_whether_the_resource_exists_or_not() {
    // Negotiation runs BEFORE the read gate and depends only on the `accept` string, so
    // it cannot be turned into an existence oracle by probing with a bad media type.
    let mut s = server_for(ALICE, false);
    let probe = |s: &mut SolidMcpServer, url: &str| {
        tool(
            s,
            "resource_get",
            json!({"url": url, "accept": "application/rdf+xml"}),
        )
        .0
    };
    let readable = probe(&mut s, "https://pod.ex/notes/n1");
    let unreadable = probe(&mut s, "https://pod.ex/secret/s1");
    let nonexistent = probe(&mut s, "https://pod.ex/notes/nope");
    assert_eq!(readable, unreadable);
    assert_eq!(readable, nonexistent);
}

#[test]
fn resource_put_refuses_a_non_rdf_body_and_names_the_scope_out() {
    // sq-wbsf5 — the DECIDED non-RDF story: binary resources are scoped out,
    // and the refusal says so rather than looking like a missing parser. If a blob path is
    // ever added this test is the one that must be rewritten, deliberately.
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/photo.png",
            "content": "\u{89}PNG not-really-a-png",
            "content_type": "image/png"
        }),
    );
    assert!(
        is_err,
        "a non-RDF body must be refused, never stored: {text}"
    );
    assert!(text.contains("RDF sources only"), "honest error: {text}");
    assert!(
        text.contains("out of scope"),
        "the refusal names the scope-out: {text}"
    );
    // And nothing was created — the refusal is total, not partial.
    let (probe, denied) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/photo.png"}),
    );
    assert!(denied, "the refused resource must not exist: {probe}");
}

#[test]
fn unauthorized_read_is_byte_identical_to_nonexistent() {
    // ERR-3: alice may NOT read the (existing) secret doc; the error must be
    // byte-identical to the error for a document that does not exist, so existence is
    // never disclosed. This test fails if denial gets its own message.
    let mut s = server_for(ALICE, false);
    let (denied, e1) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/secret/s1"}),
    );
    let (absent, e2) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/secret/nope"}),
    );
    assert!(e1 && e2, "both must be tool errors");
    assert_eq!(
        denied.replace("secret/s1", "X"),
        absent.replace("secret/nope", "X"),
        "unauthorized-read and nonexistent errors must be indistinguishable"
    );
    // And the same template covers a readable-but-absent target.
    let (readable_absent, e3) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/nope"}),
    );
    assert!(e3);
    assert_eq!(
        readable_absent,
        "resource not found: <https://pod.ex/notes/nope>"
    );
    assert_eq!(denied, "resource not found: <https://pod.ex/secret/s1>");
}

#[test]
fn container_list_derives_members_from_stored_containment_only() {
    let mut s = server_for(ALICE, false);
    let (text, is_err) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).expect("JSON");
    let members: Vec<(&str, bool)> = v["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|m| {
            (
                m["url"].as_str().unwrap(),
                m["container"].as_bool().unwrap(),
            )
        })
        .collect();
    // The out-of-path member IS listed (containment is data, not IRI prefixes)…
    assert!(members.contains(&("https://pod.ex/shared/doc", false)));
    assert!(members.contains(&("https://pod.ex/notes/n1", false)));
    // …and the stored-but-unlisted document is NOT (no ldp:contains triple).
    assert!(
        !members.iter().any(|(u, _)| u.contains("unlisted")),
        "a document without a containment triple must not be listed: {members:?}"
    );
    assert_eq!(members.len(), 2);

    // The root lists its readable child container with the container flag set (the
    // unreadable `secret/` is omitted — see the gh #5287 test below).
    let (text, _) = tool(&mut s, "container_list", json!({"url": "https://pod.ex/"}));
    let v: Value = serde_json::from_str(&text).expect("JSON");
    let flags: Vec<bool> = v["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["container"].as_bool().unwrap())
        .collect();
    assert_eq!(flags, [true]);
}

/// gh #5287: a member the session may not read is NOT listed — the same existence
/// non-disclosure `resource_get` gives it. Alice can read the root but not `secret/`, so
/// the root listing must not name `secret/`.
#[test]
fn container_list_omits_members_the_session_may_not_read() {
    let mut alice = server_for(ALICE, false);
    let (text, is_err) = tool(
        &mut alice,
        "container_list",
        json!({"url": "https://pod.ex/"}),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).expect("JSON");
    let urls: Vec<&str> = v["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["url"].as_str().unwrap())
        .collect();
    assert_eq!(
        urls,
        ["https://pod.ex/notes/"],
        "the unreadable `secret/` is not listed"
    );
    assert!(!text.contains("secret"), "{text}");
}

/// The same for a member that is a stored document, which only its rules keep off the list.
#[test]
fn container_list_omits_a_stored_document_the_session_may_not_read() {
    let link = "<https://pod.ex/notes/> <http://www.w3.org/ns/ldp#contains> \
                <https://pod.ex/secret/s1> <https://pod.ex/notes/> .";
    let pod = Graph::load_dataset(&format!("{POD_NQ}{link}"), "nquads").unwrap();
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        ..SolidServerConfig::default()
    };
    let mut alice = SolidMcpServer::with_config(PodStore::new(pod), config).unwrap();
    let notes = json!({"url": "https://pod.ex/notes/"});
    let (text, is_err) = tool(&mut alice, "container_list", notes);
    assert!(
        !is_err && text.contains("https://pod.ex/notes/n1"),
        "{text}"
    );
    assert!(!text.contains("secret"), "{text}");
}

/// gh #5287 review: a STRUCTURAL container (no stored document, but granted inherited
/// modes by the authorization view) must not be listed either. Here the readable root
/// links to `hidden/`, which has no document of its own, and the only thing beneath it is
/// a bob-only document. Listing `hidden/` would reveal that something exists there while
/// `resource_get` reports `hidden/` absent.
#[test]
fn container_list_omits_a_structural_container_without_a_document() {
    let extra = r#"
<https://pod.ex/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/hidden/> <https://pod.ex/> .
<https://pod.ex/hidden/x#it> <https://ex.dev/ns#title> "deep" <https://pod.ex/hidden/x> .
<https://pod.ex/hidden/x.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/hidden/x.acl> .
<https://pod.ex/hidden/x.acl#a> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/hidden/x> <https://pod.ex/hidden/x.acl> .
<https://pod.ex/hidden/x.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> <https://pod.ex/hidden/x.acl> .
<https://pod.ex/hidden/x.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/hidden/x.acl> .
"#;
    let store = PodStore::new(
        Graph::load_dataset(&format!("{POD_NQ}{extra}"), "nquads").expect("fixture parses"),
    );
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        ..SolidServerConfig::default()
    };
    let mut alice = SolidMcpServer::with_config(store, config).expect("materializes");

    // `resource_get` reports the structural container absent…
    let (text, is_err) = tool(
        &mut alice,
        "resource_get",
        json!({"url": "https://pod.ex/hidden/"}),
    );
    assert!(is_err, "{text}");
    assert_eq!(text, "resource not found: <https://pod.ex/hidden/>");
    // …so the listing must not name it.
    let (text, is_err) = tool(
        &mut alice,
        "container_list",
        json!({"url": "https://pod.ex/"}),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).expect("JSON");
    let urls: Vec<&str> = v["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["url"].as_str().unwrap())
        .collect();
    assert_eq!(urls, ["https://pod.ex/notes/"], "{text}");
}

#[test]
fn container_list_non_disclosure_matches_resource_get() {
    let mut s = server_for(ALICE, false);
    let (denied, e1) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/secret/"}),
    );
    assert!(e1);
    assert_eq!(denied, "resource not found: <https://pod.ex/secret/>");
}

#[test]
fn query_tool_is_session_scoped() {
    // The same query under two sessions: alice sees notes, not secrets; bob sees
    // secrets, not notes. Unauthorized data contributes nothing and raises no error.
    let q = json!({
        "sparql": "SELECT ?t WHERE { GRAPH ?g { ?s <https://ex.dev/ns#title> ?t } } ORDER BY ?t"
    });
    let mut alice = server_for(ALICE, false);
    let (text, is_err) = tool(&mut alice, "query", q.clone());
    assert!(!is_err, "{text}");
    assert!(
        text.contains("hello") && !text.contains("classified"),
        "{text}"
    );

    let mut bob = server_for(BOB, false);
    let (text, is_err) = tool(&mut bob, "query", q);
    assert!(!is_err, "{text}");
    assert!(
        text.contains("classified") && !text.contains("hello"),
        "{text}"
    );
}

/// The graph variables that the union opt-in adds stay out of columns and counts. Here one
/// triple is in two readable documents.
#[test]
fn query_tool_answers_the_query_as_written() {
    const UNION: &str = "FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>";
    let copy = r#"<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/shared/doc> ."#;
    let nq = format!("{POD_NQ}{copy}\n");
    let store = PodStore::new(Graph::load_dataset(&nq, "nquads").unwrap());
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).unwrap();
    let mut run = |head: &str, body: &str| {
        let q = format!("SELECT {head} {UNION} {{ {body} }}");
        let (text, err) = tool(&mut s, "query", json!({ "sparql": q }));
        assert!(!err, "{q}: {text}");
        parse(&text)
    };
    let hello = r#"<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello""#;
    let ground = run("DISTINCT *", hello);
    assert_eq!(ground["head"]["vars"], json!([]));
    assert_eq!(ground["results"]["bindings"], json!([{}]));
    let count = run("(COUNT(DISTINCT *) AS ?n)", r#"?s <https://ex.dev/ns#title> "hello""#);
    assert_eq!(count["results"]["bindings"][0]["n"]["value"], "1");
}

/// The union IRI with other dataset clauses (QUERY-1): the default graph stays the union of
/// all readable documents, and `FROM NAMED` limits only `GRAPH`.
#[test]
fn query_tool_combines_the_union_iri_with_other_dataset_clauses() {
    const UNION: &str = "FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>";
    let mut s = server_for(ALICE, false);
    let mut graphs = |clauses: &str, pattern: &str| {
        let q = format!("SELECT DISTINCT ?s ?g {clauses} WHERE {{ {pattern} }}");
        let (text, err) = tool(&mut s, "query", json!({ "sparql": q }));
        assert!(!err, "{q}: {text}");
        parse(&text)["results"]["bindings"]
            .as_array()
            .expect("bindings")
            .len()
    };
    let default = "?s ?p ?o";
    let named = "GRAPH ?g { ?s ?p ?o }";
    let (all, all_named) = (graphs(UNION, default), graphs(UNION, named));
    let (n1, secret) = ("<https://pod.ex/notes/n1>", "<https://pod.ex/secret/s1>");
    let only_n1 = graphs(&format!("FROM NAMED {n1}"), named);
    assert!(0 < only_n1 && only_n1 < all_named);
    for from in [n1, secret] {
        for clauses in [
            format!("{UNION} FROM {from}"),
            format!("FROM {from} {UNION}"),
        ] {
            assert_eq!(graphs(&clauses, default), all, "{clauses}");
            assert_eq!(graphs(&clauses, named), all_named, "{clauses}");
        }
        for clauses in [
            format!("{UNION} FROM NAMED {n1} FROM {from}"),
            format!("FROM {from} FROM NAMED {n1} {UNION}"),
        ] {
            assert_eq!(graphs(&clauses, default), all, "{clauses}");
            assert_eq!(graphs(&clauses, named), only_n1, "{clauses}");
        }
    }
    let clauses = format!("{UNION} FROM NAMED {secret}");
    assert_eq!(graphs(&clauses, default), all, "{clauses}");
    assert_eq!(graphs(&clauses, named), 0, "{clauses}");
}

/// sq-8n6iv — the aggregate tools are session-scoped exactly as `query` is.
/// The base server's `stats` counts the WHOLE graph; if the pod server's did, alice's
/// totals would include bob's `secret/` documents — an aggregate leak that no
/// per-resource check catches, because no resource was read.
#[test]
fn stats_counts_only_the_documents_the_session_may_read() {
    let mut alice = server_for(ALICE, false);
    let (text, is_err) = tool(&mut alice, "stats", json!({}));
    assert!(!is_err, "{text}");
    let alice_stats: Value = serde_json::from_str(&text).expect("stats is JSON");

    let mut bob = server_for(BOB, false);
    let (text, is_err) = tool(&mut bob, "stats", json!({}));
    assert!(!is_err, "{text}");
    let bob_stats: Value = serde_json::from_str(&text).expect("stats is JSON");

    // Two sessions, two different totals — neither is the pod's total.
    let (a, b) = (
        alice_stats["triples"].as_u64().unwrap(),
        bob_stats["triples"].as_u64().unwrap(),
    );
    assert!(a > 0 && b > 0, "each session sees its own data: {a} / {b}");
    assert_ne!(a, b, "a whole-pod count would make these equal");
    // The pod holds strictly more than either session can read.
    let whole_pod: u64 = alice
        .store()
        .graph()
        .named()
        .iter()
        .filter(|(name, _)| !name.to_string().starts_with("<urn:sparq:"))
        .map(|(_, g)| g.len() as u64)
        .sum();
    assert!(
        a < whole_pod && b < whole_pod,
        "{a} / {b} must both be under {whole_pod}"
    );
}

#[test]
fn introspect_mines_only_the_authorized_documents() {
    // Alice's authorized documents use ldp:contains and ex:title; bob's `secret/s1`
    // is invisible to her, so nothing OF THAT DOCUMENT may reach her schema.
    //
    // What legitimately DOES appear is the `https://pod.ex/secret/` container IRI: the
    // root container — which alice may read — stores `<pod.ex/> ldp:contains
    // <pod.ex/secret/>`, so the name is part of a document she is authorized to read
    // (`container_list`, by contrast, omits it: gh #5287). The boundary this test pins
    // is the unreadable document's own subjects and terms, not the mention of its
    // container's name in a readable one.
    let mut alice = server_for(ALICE, false);
    let (text, is_err) = tool(&mut alice, "introspect", json!({}));
    assert!(!is_err, "{text}");
    assert!(
        text.contains("https://ex.dev/ns#title"),
        "the readable predicate is mined: {text}"
    );
    assert!(
        !text.contains("secret/s1"),
        "no trace of the unreadable document: {text}"
    );
    // The materialized authorization view lives in the reserved graph space and is not
    // pod content: mining it would hand the agent the pod's policy vocabulary.
    assert!(
        !text.contains("urn:sparq:"),
        "the reserved auth view is not pod data: {text}"
    );

    // The text summary is the same projection, so it cannot disagree.
    let (text, is_err) = tool(&mut alice, "introspect", json!({"format": "text"}));
    assert!(!is_err, "{text}");
    assert!(!text.contains("secret/s1"), "{text}");
}

#[test]
fn aggregate_tools_fail_closed_for_a_session_with_no_grants() {
    // An anonymous session reads nothing, so it must learn nothing in aggregate either
    // — zeros, not the pod's real totals.
    let config = SolidServerConfig::default();
    let mut anon = SolidMcpServer::with_config(pod(), config).expect("materializes");
    let (text, is_err) = tool(&mut anon, "stats", json!({}));
    assert!(!is_err, "{text}");
    let stats: Value = serde_json::from_str(&text).expect("stats is JSON");
    assert_eq!(stats["triples"], 0);
    assert_eq!(stats["classes"], 0);
    assert_eq!(stats["predicates"], 0);

    let (text, is_err) = tool(&mut anon, "introspect", json!({}));
    assert!(!is_err, "{text}");
    assert!(!text.contains("https://ex.dev/ns#title"), "{text}");
}

#[test]
fn a_write_is_reflected_in_the_next_aggregate() {
    // The aggregate is derived per call from the live authorized view, so it can never
    // serve a stale schema after a mutation (or after an ACL change).
    let mut alice = server_for(ALICE, true);
    let (text, _) = tool(&mut alice, "stats", json!({}));
    let before: Value = serde_json::from_str(&text).expect("stats is JSON");

    let (text, is_err) = tool(
        &mut alice,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n2",
            "content_type": "text/turtle",
            "content": "<https://pod.ex/notes/n2#it> <https://ex.dev/ns#tag> \"fresh\" .",
        }),
    );
    assert!(!is_err, "{text}");

    let (text, _) = tool(&mut alice, "stats", json!({}));
    let after: Value = serde_json::from_str(&text).expect("stats is JSON");
    assert!(
        after["triples"].as_u64().unwrap() > before["triples"].as_u64().unwrap(),
        "the new document must be counted: {before} -> {after}"
    );
    let (text, _) = tool(&mut alice, "introspect", json!({}));
    assert!(
        text.contains("https://ex.dev/ns#tag"),
        "the new predicate is mined: {text}"
    );
}

// ───────────────────────── `Write` and `Update` classes (gated) ─────────────────────────

#[test]
fn mutating_tools_are_refused_when_updates_are_disabled() {
    let mut s = server_for(ALICE, false);
    for name in [
        "update",
        "resource_put",
        "resource_delete",
        "container_create",
    ] {
        let req = json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": name, "arguments": {"url": "https://pod.ex/x"} }
        });
        let resp = rpc(&mut s, &req.to_string());
        assert!(
            resp["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("read-only"),
            "`{name}` must be refused at the protocol level: {resp}"
        );
    }
}

#[test]
fn resource_put_create_links_containment_and_is_visible_to_query() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n2",
            "content": "<https://pod.ex/notes/n2#it> <https://ex.dev/ns#title> \"second\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["created"], true);
    assert_eq!(v["triples"], 1);

    // Containment: the parent listing now includes n2.
    let (text, _) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(
        text.contains("https://pod.ex/notes/n2"),
        "created doc must be contained: {text}"
    );

    // Shared dataset (READ-4): the SPARQL tool sees the new document immediately.
    let (text, is_err) = tool(
        &mut s,
        "query",
        json!({"sparql":
            "ASK { GRAPH <https://pod.ex/notes/n2> { ?s <https://ex.dev/ns#title> \"second\" } }"}),
    );
    assert!(
        !is_err && text.contains("true"),
        "query must see the put: {text}"
    );

    // And resource_get round-trips it.
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n2"}),
    );
    assert!(!is_err && text.contains("second"), "{text}");
}

#[test]
fn resource_put_replace_swaps_the_named_graph_atomically() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> \"rewritten\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["created"], false,
        "replacing an existing doc is not a create"
    );
    let (text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(text.contains("rewritten"), "{text}");
    assert!(
        !text.contains("hello"),
        "PUT is a full replacement, not a merge: {text}"
    );
}

#[test]
fn resource_put_refuses_content_that_expands_far_beyond_its_size() {
    let mut s = server_for(ALICE, true);
    let long = "a".repeat(50_000);
    let content = format!("@prefix p: <http://e/{long}/> .\n{}", "p:s p:p p:o .\n".repeat(20_000));
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/notes/n1", "content": content, "content_type": "text/turtle"}),
    );
    assert!(is_err && text.contains("expand"), "{text}");
    let (text, _) = tool(&mut s, "resource_get", json!({"url": "https://pod.ex/notes/n1"}));
    assert!(text.contains("hello"), "the prior content survives: {text}");
}

#[test]
fn resource_put_malformed_body_mutates_nothing() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "this is not turtle @@@",
            "content_type": "text/turtle"
        }),
    );
    assert!(is_err, "malformed content must be rejected: {text}");
    let (text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(
        text.contains("hello"),
        "parse-first: the prior content survives: {text}"
    );
}

#[test]
fn resource_put_write_gates_follow_non_disclosure() {
    let mut s = server_for(ALICE, true);
    // No read on the secret subtree → the not-found error, never a write-denied one.
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/secret/s1",
            "content": "<https://pod.ex/secret/s1#it> <https://ex.dev/ns#title> \"pwned\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(is_err);
    assert_eq!(text, "resource not found: <https://pod.ex/secret/s1>");

    // Bob CAN read secret/ but has no Write → the distinguishable denied error.
    let mut bob = server_for(BOB, true);
    let (text, is_err) = tool(
        &mut bob,
        "resource_put",
        json!({
            "url": "https://pod.ex/secret/s1",
            "content": "<https://pod.ex/secret/s1#it> <https://ex.dev/ns#title> \"mine\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(is_err);
    assert_eq!(text, "write access denied: <https://pod.ex/secret/s1>");
}

#[test]
fn resource_delete_removes_doc_and_containment() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(!is_err, "{text}");
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(is_err);
    assert_eq!(text, "resource not found: <https://pod.ex/notes/n1>");
    let (text, _) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(
        !text.contains("notes/n1"),
        "containment link must be gone: {text}"
    );
}

#[test]
fn resource_delete_rejects_a_non_empty_container() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(is_err);
    assert!(text.contains("not empty"), "{text}");
    // Still listable afterwards — nothing was deleted.
    let (text, is_err) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(!is_err && text.contains("notes/n1"), "{text}");
}

#[test]
fn container_create_creates_a_typed_linked_empty_container() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/projects/"}),
    );
    assert!(!is_err, "{text}");
    // Linked into the root listing, flagged as a container.
    let (text, _) = tool(&mut s, "container_list", json!({"url": "https://pod.ex/"}));
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["url"] == "https://pod.ex/projects/" && m["container"] == true));
    // Typed, empty, and listable.
    let (text, is_err) = tool(
        &mut s,
        "container_list",
        json!({"url": "https://pod.ex/projects/"}),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["members"].as_array().unwrap().len(), 0);
    let (text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/projects/"}),
    );
    assert!(text.contains("BasicContainer"), "{text}");
    // Slash discipline + duplicate rejection.
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/x"}),
    );
    assert!(is_err && text.contains("slash-terminated"), "{text}");
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/projects/"}),
    );
    assert!(is_err && text.contains("already exists"), "{text}");
}

/// Put a Turtle document.
fn put_turtle(server: &mut SolidMcpServer, url: &str, content: &str) -> (String, bool) {
    let args = json!({"url": url, "content": content, "content_type": "text/turtle"});
    tool(server, "resource_put", args)
}

/// Every one of these would be stored under a name that no request for it can reach, or beside
/// a resource that the Solid Protocol says cannot exist at the same time.
#[test]
fn a_name_that_cannot_be_a_resource_is_not_created() {
    let mut s = server_for(ALICE, true);
    for (url, reason) in [
        ("https://pod.ex/doc#it", "it has a fragment"),
        ("https://pod.ex/x/../y", "it has a `.` or `..` segment"),
        ("https://pod.ex/x/.", "it has a `.` or `..` segment"),
        ("https://pod.ex/%2E%2e/y", "it has a `.` or `..` segment"),
        ("https://pod.ex/notes", "<https://pod.ex/notes/> exists"),
        // It would need the container notes/n1/.
        (
            "https://pod.ex/notes/n1/part",
            "<https://pod.ex/notes/n1> exists",
        ),
    ] {
        let (text, is_err) = put_turtle(&mut s, url, "<#it> <http://ex/p> 1 .");
        assert!(is_err, "{url}: {text}");
        assert!(
            text.starts_with(&format!("<{url}> cannot be created: ")),
            "{text}"
        );
        assert!(text.contains(reason), "{text}");
    }
    let url = "https://pod.ex/notes/n1/";
    let (text, is_err) = tool(&mut s, "container_create", json!({"url": url}));
    assert!(
        is_err && text.contains("<https://pod.ex/notes/n1> exists"),
        "{text}"
    );
    let (root, _) = tool(&mut s, "container_list", json!({"url": "https://pod.ex/"}));
    let root = parse(&root);
    assert_eq!(root["members"].as_array().unwrap().len(), 1, "{root}");
    // Dots inside a name, and a slash in a query, are nothing special.
    for url in [
        "https://pod.ex/v1..2/.hidden",
        "https://pod.ex/q?path=../notes",
    ] {
        let (text, is_err) = put_turtle(&mut s, url, "<#it> <http://ex/p> 1 .");
        assert!(!is_err, "{url}: {text}");
    }
}

/// The refusal must not tell that a resource exists which the session cannot read.
#[test]
fn an_unreadable_twin_answers_like_a_missing_resource() {
    let nq = format!(
        "{POD_NQ}
<https://pod.ex/hidden#it> <https://ex.dev/ns#title> \"x\" <https://pod.ex/hidden> .
<https://pod.ex/hidden.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/hidden.acl> .
<https://pod.ex/hidden.acl#a> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/hidden> <https://pod.ex/hidden.acl> .
<https://pod.ex/hidden.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> <https://pod.ex/hidden.acl> .
<https://pod.ex/hidden.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/hidden.acl> .
"
    );
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let url = "https://pod.ex/hidden/";
    let (text, is_err) = tool(&mut s, "container_create", json!({"url": url}));
    assert!(is_err, "{text}");
    assert_eq!(text, format!("resource not found: <{url}>"));
}

/// The same label in two documents means two nodes, in queries over both as well.
#[test]
fn documents_do_not_share_blank_nodes() {
    let mut s = server_for(ALICE, true);
    let content = "_:x a <http://ex/T> ; <http://ex/in> <> . \
                   <> <http://ex/says> <<( _:x <http://ex/in> <> )>> .";
    for url in ["https://pod.ex/one", "https://pod.ex/two"] {
        let (text, is_err) = put_turtle(&mut s, url, content);
        assert!(!is_err, "{text}");
    }
    let mut count = |sparql: &str| {
        let (text, is_err) = tool(&mut s, "query", json!({"sparql": sparql}));
        assert!(!is_err, "{text}");
        parse(&text)["results"]["bindings"][0]["n"]["value"].take()
    };
    let nodes = "SELECT (COUNT(DISTINCT ?x) AS ?n) { GRAPH ?g { ?x a <http://ex/T> } }";
    assert_eq!(count(nodes), "2");
    // Within one document, a triple term still names the same node.
    let same = "SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?x a <http://ex/T> . \
                ?doc <http://ex/says> <<( ?x <http://ex/in> ?doc )>> } }";
    assert_eq!(count(same), "2");
}

/// Writing the same content again must not look like a change to the subscribers.
#[test]
fn the_same_content_with_blank_nodes_is_no_change() {
    let mut s = server_for(ALICE, true);
    let url = "https://pod.ex/notes/n1";
    let content = "[] a <http://ex/T> . _:x <http://ex/p> [ <http://ex/q> _:x ] .";
    put_turtle(&mut s, url, content);
    let subscribe = json!({
        "jsonrpc": "2.0", "id": 1, "method": "resources/subscribe", "params": {"uri": url}
    });
    rpc(&mut s, &subscribe.to_string());
    let (text, is_err) = put_turtle(&mut s, url, content);
    assert!(!is_err, "{text}");
    assert_eq!(s.take_notifications(), Vec::<String>::new());
}

/// A resource is one graph. The names of the others would be lost.
#[cfg(feature = "jsonld")]
#[test]
fn a_document_with_named_graphs_is_refused() {
    let mut s = server_for(ALICE, true);
    let content = r#"{"@id": "http://ex/g", "@graph": [{"@id": "http://ex/a", "http://ex/p": 1}]}"#;
    let url = "https://pod.ex/dataset";
    let args = json!({"url": url, "content": content, "content_type": "application/ld+json"});
    let (text, is_err) = tool(&mut s, "resource_put", args);
    assert!(is_err && text.contains("has named graphs"), "{text}");
    let (text, _) = tool(&mut s, "resource_get", json!({"url": url}));
    assert_eq!(text, format!("resource not found: <{url}>"));
}

/// An option of the wrong kind is an error, not the default.
#[test]
fn arguments_that_do_not_fit_the_schema_are_refused() {
    let mut s = server_for(ALICE, true);
    let url = "https://pod.ex/notes/n1";
    for (name, args, message) in [
        (
            "resource_get",
            json!({"url": url, "accept": 5}),
            "argument `accept` must be a string",
        ),
        (
            "resource_get",
            json!({"url": url, "acept": "x"}),
            "`resource_get` has no argument `acept`",
        ),
        (
            "introspect",
            json!({"format": 5}),
            "argument `format` must be a string",
        ),
        (
            "stats",
            json!("x"),
            "the `arguments` of a tool must be an object",
        ),
    ] {
        let (text, is_err) = tool(&mut s, name, args);
        assert!(is_err, "{text}");
        assert_eq!(text, message);
    }
}

#[test]
fn update_tool_enforces_session_write_authorization() {
    let mut bob = server_for(BOB, true);
    // Bob has Read-only on secret/ — a write there must be DENIED atomically.
    let (text, is_err) = tool(
        &mut bob,
        "update",
        json!({"sparql":
            "INSERT DATA { GRAPH <https://pod.ex/secret/s1> { <urn:x> <urn:y> \"z\" } }"}),
    );
    assert!(
        is_err,
        "unwritable target must reject the whole update: {text}"
    );
    // Alice CAN write under notes/.
    let mut alice = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut alice,
        "update",
        json!({"sparql":
            "INSERT DATA { GRAPH <https://pod.ex/notes/n1> { <urn:x> <urn:y> \"z\" } }"}),
    );
    assert!(!is_err, "{text}");
}

/// LIMIT-1: EVERY tool-issued evaluation MUST be bounded. Until sq-yhlf0 the `update`
/// tool was the one hole — the read tools threaded `SolidServerConfig`'s deadline/row cap
/// into the engine, while `update` delegated to the unbudgeted `PodStore::update_as`, so a
/// pathological `DELETE`/`INSERT … WHERE` could run the server's writer unbounded.
///
/// The pathological shape here is a self-cross-product WHERE — the shape that blows up on
/// a real pod. Two limits are exercised:
///
/// - the ROW CAP, which trips on the actual size of the intermediate result with a clock
///   that has NOT run out (the non-degenerate case);
/// - the DEADLINE, set to zero seconds so the abort is deterministic and instant in CI
///   rather than racing a genuine blow-up. It is the same cooperative check a real blow-up
///   trips at, just reached on the first poll.
///
/// Both must surface as a tool ERROR (`isError: true`), not a protocol error and not a
/// silent truncation.
#[test]
fn a_pathological_update_trips_the_tool_budget() {
    let pathological = "INSERT { GRAPH <https://pod.ex/notes/n1> \
                        { <urn:x> <urn:y> \"z\" } } \
                        WHERE { GRAPH <https://pod.ex/notes/n1> { ?s ?p ?o } \
                                GRAPH <https://pod.ex/> { ?s2 ?p2 ?o2 } }";

    let budgeted = |timeout: Option<u64>, max_rows: Option<usize>| SolidServerConfig {
        agent: Some(ALICE.to_string()),
        allow_update: true,
        query_timeout_secs: timeout,
        max_rows,
        ..SolidServerConfig::default()
    };

    // Row cap: the cross-product's intermediate result exceeds it.
    let mut capped =
        SolidMcpServer::with_config(pod(), budgeted(None, Some(1))).expect("materializes");
    let (text, is_err) = tool(&mut capped, "update", json!({"sparql": pathological}));
    assert!(is_err, "an over-budget update must be a tool error: {text}");
    assert!(
        text.contains("query budget exceeded"),
        "the error must name the budget, not a denial: {text}"
    );

    // Deadline: exhausted before the update is issued.
    let mut timed =
        SolidMcpServer::with_config(pod(), budgeted(Some(0), None)).expect("materializes");
    let (text, is_err) = tool(&mut timed, "update", json!({"sparql": pathological}));
    assert!(
        is_err,
        "an over-deadline update must be a tool error: {text}"
    );
    assert!(text.contains("query budget exceeded (timeout)"), "{text}");

    // gh #5696: the millisecond field is honoured and overrides a generous seconds bound.
    let ms = SolidServerConfig {
        query_timeout_ms: Some(0),
        ..budgeted(Some(3600), None)
    };
    let mut timed = SolidMcpServer::with_config(pod(), ms).expect("materializes");
    let (text, is_err) = tool(&mut timed, "update", json!({"sparql": pathological}));
    assert!(
        is_err && text.contains("query budget exceeded (timeout)"),
        "{text}"
    );

    // Positive control: alice IS authorized for this exact update, and under the DEFAULT
    // budget it applies — so the two aborts above are the budget biting, not a denial or a
    // malformed update. The inserted triple is visible afterwards.
    let mut alice = server_for(ALICE, true);
    let (text, is_err) = tool(&mut alice, "update", json!({"sparql": pathological}));
    assert!(
        !is_err,
        "the same update succeeds under the default budget: {text}"
    );
    let (doc, is_err) = tool(
        &mut alice,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(
        !is_err && doc.contains("urn:x"),
        "the write really landed: {doc}"
    );
}

// ───────────────────────── ACL write-through (WRITE-7) ─────────────────────────

#[test]
fn acl_put_and_delete_rederive_authorization_atomically() {
    let mut alice = server_for(ALICE, true);

    // Before: bob cannot see notes/n1 (non-disclosure not-found).
    let mut bob = server_for(BOB, false);
    let (text, is_err) = tool(
        &mut bob,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(is_err && text == "resource not found: <https://pod.ex/notes/n1>");

    // Alice (Control via the root ACL) PUTs notes/.acl granting alice full + bob Read.
    // Absolute IRIs: the storage layer parses the body with no base IRI.
    let acl_body = r#"
@prefix acl: <http://www.w3.org/ns/auth/acl#> .
<https://pod.ex/notes/.acl#owner> a acl:Authorization ;
  acl:accessTo <https://pod.ex/notes/> ;
  acl:default <https://pod.ex/notes/> ;
  acl:agent <https://alice.ex/card#me> ;
  acl:mode acl:Read, acl:Write, acl:Control .
<https://pod.ex/notes/.acl#reader> a acl:Authorization ;
  acl:default <https://pod.ex/notes/> ;
  acl:agent <https://bob.ex/card#me> ;
  acl:mode acl:Read .
"#;
    let (text, is_err) = tool(
        &mut alice,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/.acl",
            "content": acl_body,
            "content_type": "text/turtle"
        }),
    );
    assert!(!is_err, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["access_control"], true);
    assert_eq!(v["created"], true);

    // The grant took effect on ALICE'S OWN STORE immediately (no separate
    // materialize call): bob's session against that store now reads n1. We check on
    // alice's server by asking its store directly.
    let bob_session = sparq_solid::Session {
        agent: Some(BOB),
        client: None,
        issuer: None,
        now: None,
    };
    let d = alice.store().decide(
        &bob_session,
        "https://pod.ex/notes/n1",
        sparq_solid::Mode::Read,
    );
    assert!(
        d.allow,
        "the ACL write-through must re-derive authorization atomically"
    );

    // A malformed ACL body is rejected parse-first and changes nothing.
    let (text, is_err) = tool(
        &mut alice,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/.acl",
            "content": "@@@ not turtle",
            "content_type": "text/turtle"
        }),
    );
    assert!(is_err, "{text}");
    let d = alice.store().decide(
        &bob_session,
        "https://pod.ex/notes/n1",
        sparq_solid::Mode::Read,
    );
    assert!(
        d.allow,
        "a failed ACL write must leave the prior policy in force"
    );

    // DELETE the ACL: bob's grant disappears with it (delete narrows, atomically).
    let (text, is_err) = tool(
        &mut alice,
        "resource_delete",
        json!({"url": "https://pod.ex/notes/.acl"}),
    );
    assert!(!is_err, "{text}");
    let d = alice.store().decide(
        &bob_session,
        "https://pod.ex/notes/n1",
        sparq_solid::Mode::Read,
    );
    assert!(
        !d.allow,
        "deleting the ACL must revoke its grants immediately"
    );
}

#[test]
fn acl_write_requires_control_and_non_discloses_without_it() {
    // Bob has Read on secret/ but NOT Control → writing secret/.acl must yield the
    // not-found error (never a distinguishable denied), and the policy must survive.
    let mut bob = server_for(BOB, true);
    let (text, is_err) = tool(
        &mut bob,
        "resource_put",
        json!({
            "url": "https://pod.ex/secret/.acl",
            "content": "<https://pod.ex/secret/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(is_err);
    assert_eq!(text, "resource not found: <https://pod.ex/secret/.acl>");
    let (text, is_err) = tool(
        &mut bob,
        "resource_delete",
        json!({"url": "https://pod.ex/secret/.acl"}),
    );
    assert!(is_err);
    assert_eq!(text, "resource not found: <https://pod.ex/secret/.acl>");
    // Bob still reads s1 — the policy was not touched.
    let (text, is_err) = tool(
        &mut bob,
        "resource_get",
        json!({"url": "https://pod.ex/secret/s1"}),
    );
    assert!(!is_err && text.contains("classified"), "{text}");
}

// ───────────────────────── misc hardening ─────────────────────────

#[test]
fn reserved_graph_space_is_never_a_write_target() {
    let mut s = server_for(ALICE, true);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "urn:sparq:auth",
            "content": "<urn:a> <urn:b> <urn:c> .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(is_err && text.contains("reserved"), "{text}");
    let (text, is_err) = tool(&mut s, "resource_delete", json!({"url": "urn:sparq:auth"}));
    assert!(is_err && text.contains("reserved"), "{text}");
}

#[test]
fn anonymous_session_fails_closed_everywhere() {
    let mut anon =
        SolidMcpServer::with_config(pod(), SolidServerConfig::default()).expect("materializes");
    assert!(!anon.allow_update(), "default config must be read-only");
    let (text, is_err) = tool(
        &mut anon,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(is_err && text == "resource not found: <https://pod.ex/notes/n1>");
    let (text, is_err) = tool(
        &mut anon,
        "container_list",
        json!({"url": "https://pod.ex/"}),
    );
    assert!(is_err && text == "resource not found: <https://pod.ex/>");
    let (text, is_err) = tool(
        &mut anon,
        "query",
        json!({"sparql": "SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }"}),
    );
    assert!(!is_err, "query never errors on authorization: {text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["results"]["bindings"].as_array().unwrap().len(), 0);
}

#[test]
fn a_request_may_be_as_long_as_the_cap() {
    let mut s = server_for(ALICE, false);
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    s.set_max_request_bytes(Some(ping.len()));
    assert_eq!(rpc(&mut s, ping)["result"], json!({}));
    s.set_max_request_bytes(Some(ping.len() - 1));
    assert_eq!(rpc(&mut s, ping)["error"]["code"], -32600);
}

#[test]
fn initialize_reports_the_pod_server_name() {
    let mut s = server_for(ALICE, false);
    let resp = rpc(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert_eq!(resp["result"]["serverInfo"]["name"], "sparq-mcp-solid");
    assert!(resp["result"]["protocolVersion"].is_string());
}

// sq-bvnqm: the pod server negotiates the protocol version exactly
// like the base server — accept a supported proposal, offer the latest otherwise.
#[test]
fn pod_initialize_negotiates_the_protocol_version() {
    let mut s = server_for(ALICE, false);
    let resp = rpc(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
    );
    assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");

    let resp = rpc(
        &mut s,
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    );
    assert_eq!(
        resp["result"]["protocolVersion"],
        sparq_mcp::PROTOCOL_VERSION
    );
}

// gh #2497: the pod server shares the base server's framing core, so it
// receives JSON-RPC 2.0 §6 batches too — the precondition for negotiating 2025-03-26,
// the one revision that requires them. Authorization is unchanged inside a batch: a
// batched read of a forbidden document is refused exactly as a single one is.
#[test]
fn pod_receives_a_jsonrpc_batch_and_still_enforces_authorization() {
    let mut s = server_for(ALICE, false);
    let resp = rpc(
        &mut s,
        r#"[{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}},
            {"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"resource_get","arguments":{"uri":"https://pod.ex/secret/s1"}}}]"#,
    );

    let batch = resp.as_array().expect("a batch is answered with an array");
    assert_eq!(batch.len(), 2, "the notification element gets no entry");
    assert_eq!(batch[0]["id"], 1);
    assert_eq!(
        batch[0]["result"]["protocolVersion"], "2025-03-26",
        "the batch-requiring revision is negotiated verbatim now that batches are received"
    );
    assert_eq!(batch[1]["id"], 2);
    assert!(
        batch[1]["result"]["isError"].as_bool().unwrap_or(false),
        "alice may not read bob's secret, batched or not: {}",
        batch[1]
    );
}

#[test]
fn pod_all_notification_batch_gets_no_response() {
    let mut s = server_for(ALICE, false);
    let out = s.handle_message(
        r#"[{"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","method":"ping"}]"#,
    );
    assert!(out.is_none(), "a batch of only notifications stays silent");
}

// ───────── `Notify` class: the resources surface + notifications ─────────
// sq-cmjmr. Load-bearing invariants, each red under the matching mutation:
// - the `resources` capability is declared WITH `subscribe: true`;
// - `resources/list` shows exactly the documents this session may read;
// - `resources/subscribe` is authorized and non-disclosing (probe-proof);
// - a state change on a subscribed topic yields a CONTENT-FREE notification;
// - authorization is re-checked at EVERY delivery, and a revoked session goes SILENT
//   (no notification at all — least of all a "your access was revoked" one).

/// The `uri`s of `resources/list` for this session.
fn resource_uris(server: &mut SolidMcpServer) -> Vec<String> {
    let resp = rpc(
        server,
        r#"{"jsonrpc":"2.0","id":7,"method":"resources/list"}"#,
    );
    resp["result"]["resources"]
        .as_array()
        .expect("resources array")
        .iter()
        .map(|r| r["uri"].as_str().expect("uri").to_string())
        .collect()
}

/// Send one `resources/*` request with a `uri` param, returning the whole response.
fn resources_rpc(server: &mut SolidMcpServer, method: &str, uri: &str) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 8, "method": method, "params": {"uri": uri}});
    rpc(server, &req.to_string())
}

/// Drain the queued notifications as parsed JSON.
fn drain(server: &mut SolidMcpServer) -> Vec<Value> {
    server
        .take_notifications()
        .iter()
        .map(|m| parse(m))
        .collect()
}

#[test]
fn initialize_declares_the_resources_capability_with_subscribe() {
    let mut s = server_for(ALICE, false);
    let resp = rpc(
        &mut s,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    let caps = &resp["result"]["capabilities"];
    assert!(
        caps["tools"].is_object(),
        "the tools capability is still declared"
    );
    assert_eq!(
        caps["resources"]["subscribe"], true,
        "the Notify class requires subscribe:true"
    );
    // No overclaim: this server never pushes an unsolicited list-changed notification.
    assert_eq!(caps["resources"]["listChanged"], false);
}

#[test]
fn resources_list_exposes_only_the_documents_this_session_may_read() {
    let mut alice = server_for(ALICE, false);
    let uris = resource_uris(&mut alice);
    assert!(uris.contains(&"https://pod.ex/notes/n1".to_string()));
    assert!(uris.contains(&"https://pod.ex/notes/unlisted".to_string()));
    assert!(
        !uris.iter().any(|u| u.contains("secret/s1")),
        "a document alice cannot read must be ABSENT, not an error: {uris:?}"
    );
    // The reserved graph space is server machinery, not pod content.
    assert!(
        !uris.iter().any(|u| u.starts_with("urn:sparq:")),
        "{uris:?}"
    );
    assert!(
        uris.windows(2).all(|w| w[0] <= w[1]),
        "listing is deterministic: {uris:?}"
    );

    // The complement: bob sees the secret subtree and none of alice's documents.
    let mut bob = server_for(BOB, false);
    let bob_uris = resource_uris(&mut bob);
    assert!(bob_uris.contains(&"https://pod.ex/secret/s1".to_string()));
    assert!(
        !bob_uris.iter().any(|u| u.contains("notes/")),
        "{bob_uris:?}"
    );
}

#[test]
fn resources_read_serves_the_same_bytes_as_resource_get_and_non_discloses() {
    let mut s = server_for(ALICE, false);
    let resp = resources_rpc(&mut s, "resources/read", "https://pod.ex/notes/n1");
    let contents = &resp["result"]["contents"][0];
    assert_eq!(contents["uri"], "https://pod.ex/notes/n1");
    assert_eq!(contents["mimeType"], "application/n-triples");
    let via_resource = contents["text"].as_str().expect("text").to_string();
    let (tool_text, _) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    let via_tool: Value = serde_json::from_str(&tool_text).expect("JSON");
    assert_eq!(
        via_resource,
        via_tool["content"].as_str().expect("content"),
        "the resource and tool read surfaces cannot disagree"
    );

    // ERR-3 carries over: unreadable and nonexistent are the SAME error.
    let denied = resources_rpc(&mut s, "resources/read", "https://pod.ex/secret/s1");
    let absent = resources_rpc(&mut s, "resources/read", "https://pod.ex/secret/nope");
    assert_eq!(denied["error"]["code"], absent["error"]["code"]);
    assert_eq!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .replace("s1", "X"),
        absent["error"]["message"]
            .as_str()
            .unwrap()
            .replace("nope", "X")
    );
}

#[test]
fn subscribe_is_authorized_at_subscribe_time_and_cannot_probe_for_resources() {
    let mut s = server_for(ALICE, false);
    let ok = resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/notes/n1");
    assert!(
        ok["error"].is_null(),
        "an authorized subscribe succeeds: {ok}"
    );
    assert_eq!(
        s.subscribed_topics(),
        vec!["https://pod.ex/notes/n1".to_string()]
    );

    // An EXISTING document alice may not read, and one that does not exist, must be
    // indistinguishable — otherwise subscribe becomes an existence oracle.
    let denied = resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/secret/s1");
    let absent = resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/secret/nope");
    assert_eq!(denied["error"]["code"], absent["error"]["code"]);
    assert_eq!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .replace("s1", "X"),
        absent["error"]["message"]
            .as_str()
            .unwrap()
            .replace("nope", "X")
    );
    assert_eq!(
        s.subscribed_topics(),
        vec!["https://pod.ex/notes/n1".to_string()],
        "a refused subscribe registers nothing"
    );

    // Unsubscribe is idempotent and uniform: an unknown topic gets the same empty result.
    let known = resources_rpc(&mut s, "resources/unsubscribe", "https://pod.ex/notes/n1");
    let unknown = resources_rpc(&mut s, "resources/unsubscribe", "https://pod.ex/secret/s1");
    assert_eq!(known["result"], unknown["result"]);
    assert!(s.subscribed_topics().is_empty());
}

#[test]
fn a_change_to_a_subscribed_topic_emits_one_content_free_notification() {
    let mut s = server_for(ALICE, true);
    resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/notes/n1");
    assert!(drain(&mut s).is_empty(), "subscribing alone emits nothing");

    let (_, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> \"rewritten\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(!is_err, "alice may write notes/n1");

    let notes = drain(&mut s);
    assert_eq!(notes.len(), 1, "one change, one notification: {notes:?}");
    assert_eq!(notes[0]["jsonrpc"], "2.0");
    assert_eq!(notes[0]["method"], "notifications/resources/updated");
    assert!(notes[0]["id"].is_null(), "a notification carries no id");
    assert_eq!(notes[0]["params"]["uri"], "https://pod.ex/notes/n1");
    assert_eq!(notes[0]["params"]["activity"], "Update");
    // CONTENT-FREE (NOTIFY-4): topic + activity type, and nothing else. A leak of the
    // changed triples would flip this red.
    let params = notes[0]["params"].as_object().expect("params");
    assert_eq!(
        params.len(),
        2,
        "payload must stay content-free: {params:?}"
    );
    assert!(!notes[0].to_string().contains("rewritten"));

    assert!(drain(&mut s).is_empty(), "draining is destructive");

    // An UNSUBSCRIBED topic never produces a notification, however loud the change.
    resources_rpc(&mut s, "resources/unsubscribe", "https://pod.ex/notes/n1");
    tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> \"again\" .",
            "content_type": "application/n-triples"
        }),
    );
    assert!(drain(&mut s).is_empty(), "no subscription, no notification");
}

#[test]
fn membership_and_lifecycle_changes_carry_their_activitystreams_verb() {
    let mut s = server_for(ALICE, true);
    for topic in ["https://pod.ex/notes/", "https://pod.ex/notes/n1"] {
        let resp = resources_rpc(&mut s, "resources/subscribe", topic);
        assert!(resp["error"].is_null(), "{resp}");
    }

    // Creating a member grows the container's stored ldp:contains ⇒ Add on the container.
    tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n2",
            "content": "<https://pod.ex/notes/n2#it> <https://ex.dev/ns#title> \"two\" .",
            "content_type": "application/n-triples"
        }),
    );
    let notes = drain(&mut s);
    assert_eq!(notes.len(), 1, "only subscribed topics notify: {notes:?}");
    assert_eq!(notes[0]["params"]["uri"], "https://pod.ex/notes/");
    assert_eq!(notes[0]["params"]["activity"], "Add");

    // Deleting a subscribed document ⇒ Delete on it, Remove on its container.
    let (_, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(!is_err);
    let mut verbs: Vec<(String, String)> = drain(&mut s)
        .iter()
        .map(|n| {
            (
                n["params"]["uri"].as_str().unwrap().to_string(),
                n["params"]["activity"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    verbs.sort();
    assert_eq!(
        verbs,
        vec![
            ("https://pod.ex/notes/".to_string(), "Remove".to_string()),
            ("https://pod.ex/notes/n1".to_string(), "Delete".to_string()),
        ]
    );

    // Re-creating it ⇒ Create (the subscription survived the delete).
    tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> \"back\" .",
            "content_type": "application/n-triples"
        }),
    );
    let verbs: Vec<String> = drain(&mut s)
        .iter()
        .map(|n| format!("{} {}", n["params"]["uri"], n["params"]["activity"]))
        .collect();
    assert!(
        verbs.contains(&"\"https://pod.ex/notes/n1\" \"Create\"".to_string()),
        "{verbs:?}"
    );
}

#[test]
fn a_failed_mutation_emits_nothing() {
    let mut s = server_for(ALICE, true);
    resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/notes/n1");
    let (_, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1",
            "content": "this is not RDF at all",
            "content_type": "text/turtle"
        }),
    );
    assert!(is_err, "a malformed body is rejected");
    assert!(
        drain(&mut s).is_empty(),
        "nothing changed ⇒ nothing is signalled"
    );
}

#[test]
fn delivery_re_checks_read_access_and_a_revoked_session_goes_silent() {
    // NOTIFY-5: authorization is checked at subscribe time AND again at every delivery. When
    // alice's own read access to the topic is revoked mid-session, deliveries stop —
    // with NO revocation notification, which would itself disclose the change.
    let mut s = server_for(ALICE, true);
    let resp = resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/notes/");
    assert!(resp["error"].is_null(), "{resp}");

    // Positive control: while readable, a change to the topic IS delivered.
    let (_, is_err) = tool(
        &mut s,
        "update",
        json!({"sparql": "INSERT DATA { GRAPH <https://pod.ex/notes/> \
                          { <https://pod.ex/notes/#c> <https://ex.dev/ns#note> \"one\" } }"}),
    );
    assert!(!is_err, "alice may write the notes container");
    let notes = drain(&mut s);
    assert_eq!(
        notes.len(),
        1,
        "the control delivery must happen: {notes:?}"
    );
    assert_eq!(notes[0]["params"]["activity"], "Update");

    // Revoke alice's READ on notes/ while keeping Write (so she can still change it).
    let acl = r#"
<https://pod.ex/notes/.acl#w> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> .
<https://pod.ex/notes/.acl#w> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/notes/> .
<https://pod.ex/notes/.acl#w> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/notes/> .
<https://pod.ex/notes/.acl#w> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> .
<https://pod.ex/notes/.acl#w> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> .
"#;
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/.acl",
            "content": acl,
            "content_type": "application/n-triples"
        }),
    );
    assert!(
        !is_err,
        "alice holds Control on the root by default: {text}"
    );
    let (probe, denied) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(denied, "read access really is gone now: {probe}");
    assert!(
        drain(&mut s).is_empty(),
        "the ACL swap itself changed no subscribed topic"
    );

    // The topic changes again — and this time the session hears NOTHING.
    let (_, is_err) = tool(
        &mut s,
        "update",
        json!({"sparql": "INSERT DATA { GRAPH <https://pod.ex/notes/> \
                          { <https://pod.ex/notes/#c> <https://ex.dev/ns#note> \"two\" } }"}),
    );
    assert!(!is_err, "write access survived the revocation");
    assert!(
        drain(&mut s).is_empty(),
        "a session that may no longer read the topic gets NOTHING — not even a \
         revocation notice, which would itself disclose the change"
    );
    assert_eq!(
        s.subscribed_topics(),
        vec!["https://pod.ex/notes/".to_string()],
        "the subscription survives revocation; it is silenced, not torn down"
    );
}

#[test]
fn a_delete_cannot_bypass_a_resource_specific_read_revocation() {
    // NOTIFY-5 again, on the ONE transition whose delivery check cannot use the topic's own
    // policy: a `Delete` is authorized at the nearest surviving ancestor, because the
    // deleted resource has no policy left. That fallback must not RE-GRANT read that a
    // resource-specific ACL had taken away — otherwise deleting the child announces its
    // deletion to a session that could no longer read it.
    let mut s = server_for(ALICE, true);
    let resp = resources_rpc(&mut s, "resources/subscribe", "https://pod.ex/notes/n1");
    assert!(resp["error"].is_null(), "{resp}");

    // A CHILD-specific ACL revokes alice's Read on notes/n1 and keeps Write. The PARENT
    // container keeps its inherited Read — that asymmetry is what the anchor fallback
    // would otherwise launder into a delivery.
    let acl = r#"
<https://pod.ex/notes/n1.acl#w> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> .
<https://pod.ex/notes/n1.acl#w> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/notes/n1> .
<https://pod.ex/notes/n1.acl#w> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> .
<https://pod.ex/notes/n1.acl#w> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> .
"#;
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": "https://pod.ex/notes/n1.acl",
            "content": acl,
            "content_type": "application/n-triples"
        }),
    );
    assert!(
        !is_err,
        "alice holds Control on notes/n1 by default: {text}"
    );
    let (probe, denied) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(denied, "read on the CHILD really is revoked: {probe}");
    let (parent, parent_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/"}),
    );
    assert!(
        !parent_err,
        "the PARENT stays readable — the anchor is not fail-closed: {parent}"
    );
    assert!(
        drain(&mut s).is_empty(),
        "the ACL swap itself changed no subscribed topic"
    );

    // Delete the child through the SPARQL path, which needs Write only — so the deletion
    // is reachable by a session that may no longer READ what it deletes.
    let (text, is_err) = tool(
        &mut s,
        "update",
        json!({"sparql": "DROP GRAPH <https://pod.ex/notes/n1>"}),
    );
    assert!(!is_err, "write access survived the revocation: {text}");
    let denied_read = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    )
    .1;
    assert!(denied_read, "the topic really is gone");
    assert!(
        drain(&mut s).is_empty(),
        "the deletion of a resource this session may no longer read must NOT be \
         announced via its parent container's read grant"
    );
    assert_eq!(
        s.subscribed_topics(),
        vec!["https://pod.ex/notes/n1".to_string()],
        "the subscription survives; it is silenced, not torn down"
    );
}

#[test]
fn resources_requests_reject_a_missing_uri_parameter() {
    let mut s = server_for(ALICE, false);
    for method in [
        "resources/read",
        "resources/subscribe",
        "resources/unsubscribe",
    ] {
        let req = json!({"jsonrpc": "2.0", "id": 3, "method": method, "params": {}});
        let resp = rpc(&mut s, &req.to_string());
        assert_eq!(
            resp["error"]["code"], -32602,
            "{method} must be invalid-params"
        );
        assert!(resp["error"]["message"].as_str().unwrap().contains(method));
    }
}

/// An `.acl` written through `resource_put` speaks only for its own nodes: one that also
/// states something about the root ACL's authorization grants nothing at all, while the
/// same document without that statement takes effect.
#[test]
fn acl_put_cannot_extend_another_documents_authorization() {
    const MALLORY: &str = "https://mallory.ex/card#me";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    // Mallory controls `m/` through its own ACL, and nothing else.
    let control = format!(
        "{POD_NQ}\
<https://pod.ex/m/x#it> <https://ex.dev/ns#title> \"m\" <https://pod.ex/m/x> .
<https://pod.ex/m/.acl#c> <{TYPE}> <{ACL}Authorization> <https://pod.ex/m/.acl> .
<https://pod.ex/m/.acl#c> <{ACL}accessTo> <https://pod.ex/m/> <https://pod.ex/m/.acl> .
<https://pod.ex/m/.acl#c> <{ACL}agent> <{MALLORY}> <https://pod.ex/m/.acl> .
<https://pod.ex/m/.acl#c> <{ACL}mode> <{ACL}Control> <https://pod.ex/m/.acl> .
"
    );
    let config = SolidServerConfig {
        agent: Some(MALLORY.to_string()),
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let store = PodStore::new(Graph::load_dataset(&control, "nquads").expect("fixture parses"));
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let own = format!(
        "<https://pod.ex/m/.acl#own> <{TYPE}> <{ACL}Authorization> .
<https://pod.ex/m/.acl#own> <{ACL}accessTo> <https://pod.ex/m/> .
<https://pod.ex/m/.acl#own> <{ACL}default> <https://pod.ex/m/> .
<https://pod.ex/m/.acl#own> <{ACL}agent> <{MALLORY}> .
<https://pod.ex/m/.acl#own> <{ACL}mode> <{ACL}Read> .
<https://pod.ex/m/.acl#own> <{ACL}mode> <{ACL}Control> .
"
    );
    let put = |s: &mut SolidMcpServer, body: &str| {
        let args = json!({"url": "https://pod.ex/m/.acl", "content": body,
                          "content_type": "application/n-triples"});
        let (text, is_err) = tool(s, "resource_put", args);
        assert!(!is_err, "mallory holds Control on m/: {text}");
    };
    put(&mut s, &own);
    let (text, is_err) = tool(&mut s, "resource_get", json!({"url": "https://pod.ex/m/x"}));
    assert!(!is_err, "the document's own authorization applies: {text}");
    let args = json!({"url": "https://pod.ex/m/.acl",
                      "content": format!("{own}<https://pod.ex/.acl#owner> <{ACL}agent> <{MALLORY}> .\n"),
                      "content_type": "application/n-triples"});
    let (text, is_err) = tool(&mut s, "resource_put", args);
    assert!(
        is_err && text.contains("may not state"),
        "the write is refused: {text}"
    );
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/notes/n1"}),
    );
    assert!(
        is_err,
        "a statement about the root authorization granted access: {text}"
    );
    let (text, is_err) = tool(&mut s, "resource_get", json!({"url": "https://pod.ex/m/x"}));
    assert!(!is_err, "mallory's own ACL is unchanged: {text}");
}

/// The trusted ACP context the embedder materialized the store with stays in force after
/// a write through the server: a credential-keyed deny still applies once another
/// session's authorized `.acr` update has rebuilt the view.
#[test]
fn acp_trusted_context_survives_a_write_through_the_server() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const CAROL: &str = "https://carol.ex/card#me";
    const FLAGGED: &str = "https://issuer.ex/req#Flagged";
    let (docs, meta) = ("https://pod.ex/docs/.acr", "https://pod.ex/other.acr.acr");
    let nq = format!(
        "<https://pod.ex/docs/d0#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/docs/d0> .
<https://pod.ex/other#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/other> .
<{docs}> <{ACP}memberAccessControl> <{docs}#c> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#everyone> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#flagged> <{docs}> .
<{docs}#everyone> <{ACP}allow> <{ACL}Read> <{docs}> .
<{docs}#everyone> <{ACP}anyOf> <{docs}#public> <{docs}> .
<{docs}#public> <{ACP}agent> <{ACP}PublicAgent> <{docs}> .
<{docs}#flagged> <{ACP}deny> <{ACL}Read> <{docs}> .
<{docs}#flagged> <{ACP}allOf> <{docs}#mf> <{docs}> .
<{docs}#mf> <{ACP}vc> <{FLAGGED}> <{docs}> .
<{meta}> <{ACP}accessControl> <{meta}#c> <{meta}> .
<{meta}#c> <{ACP}apply> <{meta}#p> <{meta}> .
<{meta}#p> <{ACP}allow> <{ACL}Write> <{meta}> .
<{meta}#p> <{ACP}anyOf> <{meta}#m> <{meta}> .
<{meta}#m> <{ACP}agent> <{ALICE}> <{meta}> .
"
    );
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut creds = sparq_solid::VerifiedCredentials::new();
    creds.hold(CAROL, FLAGGED);
    store
        .materialize_acp_with_credentials(&sparq_solid::AccessProvenance::new(), &creds)
        .expect("acp materializes");
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let carol_reads = |s: &SolidMcpServer| {
        let carol = sparq_solid::Session {
            agent: Some(CAROL),
            client: None,
            issuer: None,
            now: None,
        };
        s.store()
            .decide(&carol, "https://pod.ex/docs/d0", sparq_solid::Mode::Read)
            .allow
    };
    assert!(!carol_reads(&s), "the credential deny applies");
    let (text, is_err) = tool(
        &mut s,
        "update",
        json!({"sparql": "INSERT DATA { GRAPH <https://pod.ex/other.acr> { \
            <https://pod.ex/other.acr> <http://www.w3.org/ns/solid/acp#accessControl> \
            <https://pod.ex/other.acr#c> } }"}),
    );
    assert!(!is_err, "alice holds Write on the .acr: {text}");
    assert!(
        !carol_reads(&s),
        "the credential deny still applies after the write"
    );
}

/// A document the server creates records its session agent as the creator, so a
/// `CreatorAgent` rule above it answers for that agent on what it created — and for nobody
/// else on what it did not.
#[test]
fn acp_a_document_created_through_the_server_records_the_session_agent() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const BOB: &str = "https://bob.ex/card#me";
    let docs = "https://pod.ex/docs/.acr";
    let (d0, d1) = ("https://pod.ex/docs/d0", "https://pod.ex/docs/d1");
    let nq = format!(
        "<{d0}#it> <https://ex.dev/ns#k> \"v\" <{d0}> .
<{docs}> <{ACP}accessControl> <{docs}#own> <{docs}> .
<{docs}#own> <{ACP}apply> <{docs}#writer> <{docs}> .
<{docs}#own> <{ACP}apply> <{docs}#lister> <{docs}> .
<{docs}#lister> <{ACP}allow> <{ACL}Read> <{docs}> .
<{docs}#lister> <{ACP}anyOf> <{docs}#mb> <{docs}> .
<{docs}> <{ACP}memberAccessControl> <{docs}#c> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#writer> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#creator> <{docs}> .
<{docs}#writer> <{ACP}allow> <{ACL}Write> <{docs}> .
<{docs}#writer> <{ACP}anyOf> <{docs}#mb> <{docs}> .
<{docs}#mb> <{ACP}agent> <{BOB}> <{docs}> .
<{docs}#creator> <{ACP}allow> <{ACL}Read> <{docs}> .
<{docs}#creator> <{ACP}allOf> <{docs}#mc> <{docs}> .
<{docs}#mc> <{ACP}agent> <{ACP}CreatorAgent> <{docs}> .
"
    );
    let store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let config = SolidServerConfig {
        agent: Some(BOB.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    // bob lists and writes in /docs/ and reads only what he created.
    let (_, is_err) = tool(&mut s, "resource_get", json!({"url": d0}));
    assert!(is_err, "bob did not create d0, so he cannot read it");
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": d1, "content": "<https://pod.ex/docs/d1#it> <https://ex.dev/ns#k> \"b\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes in /docs/: {text}");
    let (text, is_err) = tool(&mut s, "resource_get", json!({"url": d1}));
    assert!(!is_err, "bob created d1, so the creator rule reads it: {text}");
    assert_eq!(s.store().acp_provenance().creator(d1), Some(BOB));
    let (_, is_err) = tool(&mut s, "resource_get", json!({"url": d0}));
    assert!(is_err, "d0 is still not his");
}

/// A container with a graph stored below it cannot be deleted through the server, whatever
/// its containment listing says. A container the server was ASKED to create records its
/// session agent; one that comes into being only because a document was stored below it
/// records none.
#[test]
fn acp_a_container_with_a_graph_below_it_is_not_deleted() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const BOB: &str = "https://bob.ex/card#me";
    let docs = "https://pod.ex/docs/.acr";
    let d0 = "https://pod.ex/docs/d0";
    let nq = format!(
        "<{d0}#it> <https://ex.dev/ns#k> \"v\" <{d0}> .
<{docs}> <{ACP}accessControl> <{docs}#own> <{docs}> .
<{docs}#own> <{ACP}apply> <{docs}#writer> <{docs}> .
<{docs}#own> <{ACP}apply> <{docs}#lister> <{docs}> .
<{docs}#lister> <{ACP}allow> <{ACL}Read> <{docs}> .
<{docs}#lister> <{ACP}anyOf> <{docs}#mb> <{docs}> .
<{docs}> <{ACP}memberAccessControl> <{docs}#c> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#writer> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#creator> <{docs}> .
<{docs}#c> <{ACP}apply> <{docs}#lister> <{docs}> .
<{docs}#writer> <{ACP}allow> <{ACL}Write> <{docs}> .
<{docs}#writer> <{ACP}anyOf> <{docs}#mb> <{docs}> .
<{docs}#mb> <{ACP}agent> <{BOB}> <{docs}> .
<{docs}#creator> <{ACP}allow> <{ACL}Read> <{docs}> .
<{docs}#creator> <{ACP}allOf> <{docs}#mc> <{docs}> .
<{docs}#mc> <{ACP}agent> <{ACP}CreatorAgent> <{docs}> .
"
    );
    let store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let config = SolidServerConfig {
        agent: Some(BOB.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/docs/c/"}),
    );
    assert!(!is_err, "bob creates /docs/c/: {text}");
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/docs/c/"),
        Some(BOB),
        "bob was asked to create /docs/c/"
    );
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/docs/a/b", "content": "<https://pod.ex/docs/a/b#it> <https://ex.dev/ns#k> \"b\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /docs/a/b: {text}");
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/docs/a/"),
        None,
        "/docs/a/ came into being only by holding /docs/a/b"
    );
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/docs/a/b"),
        Some(BOB),
        "the document he wrote"
    );

    // A graph stored under /docs/c/ keeps it from being deleted, whatever its containment
    // listing says, and it keeps its creator.
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/docs/c/x", "content": "<https://pod.ex/docs/c/x#it> <https://ex.dev/ns#k> \"x\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /docs/c/x: {text}");
    let (text, is_err) = tool(
        &mut s,
        "update",
        json!({"sparql": "DELETE DATA { GRAPH <https://pod.ex/docs/c/> { <https://pod.ex/docs/c/> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/docs/c/x> } }"}),
    );
    assert!(!is_err, "bob edits the listing of /docs/c/: {text}");
    let (text, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/docs/c/"}),
    );
    assert!(
        is_err && text.contains("not empty"),
        "/docs/c/ holds x: {text}"
    );
    let listed = s
        .store()
        .graph()
        .named()
        .iter()
        .any(|(n, _)| n.to_string() == "<https://pod.ex/docs/c/>");
    assert!(listed, "/docs/c/ is still stored");
}

/// A write below a container that already exists (here as the anchor of a graph someone
/// else stored) leaves the container's creator as it was, and records none for what it
/// creates.
#[test]
fn acp_an_existing_container_gets_no_creator_from_a_write_below_it() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const BOB: &str = "https://bob.ex/card#me";
    let root = "https://pod.ex/.acr";
    let nq = format!(
        "<https://pod.ex/e/z#it> <https://ex.dev/ns#k> \"z\" <https://pod.ex/e/z> .
<{root}> <{ACP}accessControl> <{root}#c> <{root}> .
<{root}> <{ACP}memberAccessControl> <{root}#c> <{root}> .
<{root}#c> <{ACP}apply> <{root}#p> <{root}> .
<{root}#p> <{ACP}allow> <{ACL}Read> <{root}> .
<{root}#p> <{ACP}allow> <{ACL}Write> <{root}> .
<{root}#p> <{ACP}anyOf> <{root}#m> <{root}> .
<{root}#m> <{ACP}agent> <{BOB}> <{root}> .
"
    );
    const CAROL: &str = "https://carol.ex/card#me";
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut trusted = sparq_solid::AccessProvenance::new();
    trusted.set_creator("https://pod.ex/e/", CAROL);
    store.materialize_acp_with(&trusted).expect("materializes");
    let config = SolidServerConfig {
        agent: Some(BOB.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/e/"}),
    );
    assert!(
        !is_err,
        "bob gives the structural /e/ a graph of its own: {text}"
    );
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/e/"),
        Some(CAROL),
        "/e/ keeps its creator"
    );
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/e/mine", "content": "<https://pod.ex/e/mine#it> <https://ex.dev/ns#k> \"m\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /e/mine: {text}");
    let prov = s.store().acp_provenance();
    assert_eq!(
        prov.creator("https://pod.ex/e/mine"),
        Some(BOB),
        "the document he wrote"
    );
    assert_eq!(
        prov.creator("https://pod.ex/e/"),
        Some(CAROL),
        "/e/ already existed"
    );
    let (text, is_err) = tool(
        &mut s,
        "container_create",
        json!({"url": "https://pod.ex/f/"}),
    );
    assert!(!is_err, "bob creates /f/: {text}");
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/f/"),
        Some(BOB),
        "he was asked to create /f/"
    );
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/n//odd", "content": "<https://pod.ex/n//odd#it> <https://ex.dev/ns#k> \"o\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /n//odd: {text}");
    let prov = s.store().acp_provenance();
    assert_eq!(
        prov.creator("https://pod.ex/n//odd"),
        Some(BOB),
        "the document he wrote"
    );
    for r in ["https://pod.ex/n//", "https://pod.ex/n/"] {
        assert_eq!(
            prov.creator(r),
            None,
            "a container that came along with the write: {r}"
        );
    }
    assert_eq!(
        prov.creator("https://pod.ex/e/"),
        Some(CAROL),
        "/e/ still keeps its creator"
    );
}

/// A writer who empties a container whose access-control resource outlives it, and then
/// writes into it again, is not the container's creator: its creator is kept with that
/// resource, and keeps the Control its rules give the creator. A DOCUMENT the writer removed
/// and wrote again is a resource it created, so the same rules answer for it there.
#[test]
fn acp_a_container_brought_back_under_its_surviving_rules_keeps_its_creator() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const ALICE: &str = "https://alice.ex/card#me";
    const BOB: &str = "https://bob.ex/card#me";
    let acr = "https://pod.ex/a/.acr";
    let nq = format!(
        "<https://pod.ex/a/x#it> <https://ex.dev/ns#k> \"x\" <https://pod.ex/a/x> .
<{acr}> <{ACP}accessControl> <{acr}#c> <{acr}> .
<{acr}> <{ACP}memberAccessControl> <{acr}#c> <{acr}> .
<{acr}#c> <{ACP}apply> <{acr}#owner> <{acr}> .
<{acr}#owner> <{ACP}allow> <{ACL}Control> <{acr}> .
<{acr}#owner> <{ACP}anyOf> <{acr}#mo> <{acr}> .
<{acr}#mo> <{ACP}agent> <{ACP}CreatorAgent> <{acr}> .
<{acr}#c> <{ACP}apply> <{acr}#bob> <{acr}> .
<{acr}#bob> <{ACP}allow> <{ACL}Read> <{acr}> .
<{acr}#bob> <{ACP}allow> <{ACL}Write> <{acr}> .
<{acr}#bob> <{ACP}anyOf> <{acr}#mb> <{acr}> .
<{acr}#mb> <{ACP}agent> <{BOB}> <{acr}> .
"
    );
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut trusted = sparq_solid::AccessProvenance::new();
    trusted.set_creator("https://pod.ex/a/", ALICE);
    trusted.set_creator("https://pod.ex/a/x", ALICE);
    store.materialize_acp_with(&trusted).expect("materializes");
    let config = SolidServerConfig {
        agent: Some(BOB.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let bob = sparq_solid::Session {
        agent: Some(BOB),
        client: None,
        issuer: None,
        now: None,
    };
    assert!(
        !s.store()
            .decide(&bob, "https://pod.ex/a/", sparq_solid::Mode::Control)
            .allow,
        "control: bob has no Control on /a/"
    );
    let (text, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/a/x"}),
    );
    assert!(!is_err, "bob deletes /a/x: {text}");
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/a/y", "content": "<https://pod.ex/a/y#it> <https://ex.dev/ns#k> \"y\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /a/y: {text}");
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/a/x", "content": "<https://pod.ex/a/x#it> <https://ex.dev/ns#k> \"b\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /a/x again: {text}");
    for r in ["https://pod.ex/a/x", "https://pod.ex/a/y"] {
        assert_eq!(
            s.store().acp_provenance().creator(r),
            Some(BOB),
            "bob wrote {r}"
        );
        assert!(
            s.store().decide(&bob, r, sparq_solid::Mode::Control).allow,
            "the creator rule of /a/.acr answers for him on {r}"
        );
    }
    assert_eq!(
        s.store().acp_provenance().creator("https://pod.ex/a/"),
        Some(ALICE),
        "/a/ keeps its creator with its access-control resource"
    );
    assert!(
        !s.store()
            .decide(&bob, "https://pod.ex/a/", sparq_solid::Mode::Control)
            .allow,
        "bob gains no Control on /a/"
    );
    let alice = sparq_solid::Session {
        agent: Some(ALICE),
        client: None,
        issuer: None,
        now: None,
    };
    assert!(
        s.store()
            .decide(&alice, "https://pod.ex/a/", sparq_solid::Mode::Control)
            .allow,
        "alice keeps Control on /a/"
    );
}

/// Under rules inherited from an ancestor only, a container a writer empties ends like any
/// resource, and the writer who fills it again gains nothing from the creator rule.
#[test]
fn acp_an_emptied_container_under_inherited_rules_gives_its_writer_nothing() {
    const ACP: &str = "http://www.w3.org/ns/solid/acp#";
    const ACL: &str = "http://www.w3.org/ns/auth/acl#";
    const ALICE: &str = "https://alice.ex/card#me";
    const BOB: &str = "https://bob.ex/card#me";
    let acr = "https://pod.ex/a/.acr";
    let nq = format!(
        "<https://pod.ex/a/b/doc#it> <https://ex.dev/ns#k> \"x\" <https://pod.ex/a/b/doc> .
<{acr}> <{ACP}memberAccessControl> <{acr}#c> <{acr}> .
<{acr}> <{ACP}accessControl> <{acr}#own> <{acr}> .
<{acr}#own> <{ACP}apply> <{acr}#bob> <{acr}> .
<{acr}#c> <{ACP}apply> <{acr}#owner> <{acr}> .
<{acr}#owner> <{ACP}allow> <{ACL}Control> <{acr}> .
<{acr}#owner> <{ACP}anyOf> <{acr}#mo> <{acr}> .
<{acr}#mo> <{ACP}agent> <{ACP}CreatorAgent> <{acr}> .
<{acr}#c> <{ACP}apply> <{acr}#bob> <{acr}> .
<{acr}#bob> <{ACP}allow> <{ACL}Read> <{acr}> .
<{acr}#bob> <{ACP}allow> <{ACL}Write> <{acr}> .
<{acr}#bob> <{ACP}anyOf> <{acr}#mb> <{acr}> .
<{acr}#mb> <{ACP}agent> <{BOB}> <{acr}> .
"
    );
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut trusted = sparq_solid::AccessProvenance::new();
    trusted.set_creator("https://pod.ex/a/b/", ALICE);
    trusted.set_creator("https://pod.ex/a/b/doc", ALICE);
    store.materialize_acp_with(&trusted).expect("materializes");
    let config = SolidServerConfig {
        agent: Some(BOB.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");
    let bob = sparq_solid::Session {
        agent: Some(BOB),
        client: None,
        issuer: None,
        now: None,
    };
    let (text, is_err) = tool(
        &mut s,
        "resource_delete",
        json!({"url": "https://pod.ex/a/b/doc"}),
    );
    assert!(!is_err, "bob deletes /a/b/doc: {text}");
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({"url": "https://pod.ex/a/b/new", "content": "<https://pod.ex/a/b/new#it> <https://ex.dev/ns#k> \"n\" .", "content_type": "text/turtle"}),
    );
    assert!(!is_err, "bob writes /a/b/new: {text}");
    let prov = s.store().acp_provenance();
    assert_eq!(
        prov.creator("https://pod.ex/a/b/"),
        None,
        "/a/b/ ended when emptied, and filling it again records no creator for it"
    );
    assert_eq!(
        prov.creator("https://pod.ex/a/b/new"),
        Some(BOB),
        "the document he wrote"
    );
    assert!(
        !s.store()
            .decide(&bob, "https://pod.ex/a/b/", sparq_solid::Mode::Control)
            .allow,
        "bob gains no Control on /a/b/"
    );
}

// ───────────── Class P (provenance, context and anchor) ─────────────

const ACP_NS: &str = "http://www.w3.org/ns/solid/acp#";
const ACL_NS: &str = "http://www.w3.org/ns/auth/acl#";

/// An ACP pod: `/a/x` under `/a/.acr`, whose member policies give everyone Read and Write
/// and give a member's CREATOR Control.
fn acp_creator_pod() -> String {
    let acr = "https://pod.ex/a/.acr";
    format!(
        "<https://pod.ex/a/x#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/a/x> .
<{acr}> <{ACP_NS}memberAccessControl> <{acr}#c> <{acr}> .
<{acr}> <{ACP_NS}accessControl> <{acr}#c> <{acr}> .
<{acr}#c> <{ACP_NS}apply> <{acr}#pub> <{acr}> .
<{acr}#c> <{ACP_NS}apply> <{acr}#creator> <{acr}> .
<{acr}#pub> <{ACP_NS}allow> <{ACL_NS}Read> <{acr}> .
<{acr}#pub> <{ACP_NS}allow> <{ACL_NS}Write> <{acr}> .
<{acr}#pub> <{ACP_NS}anyOf> <{acr}#mp> <{acr}> .
<{acr}#mp> <{ACP_NS}agent> <{ACP_NS}PublicAgent> <{acr}> .
<{acr}#creator> <{ACP_NS}allow> <{ACL_NS}Control> <{acr}> .
<{acr}#creator> <{ACP_NS}anyOf> <{acr}#mc> <{acr}> .
<{acr}#mc> <{ACP_NS}agent> <{ACP_NS}CreatorAgent> <{acr}> .
"
    )
}

fn acp_server(nq: &str, agent: &str) -> SolidMcpServer {
    let mut store = PodStore::new(Graph::load_dataset(nq, "nquads").expect("fixture parses"));
    store.materialize_acp().expect("acp materializes");
    let config = SolidServerConfig {
        agent: Some(agent.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    SolidMcpServer::with_config(store, config).expect("materializes")
}

/// A document the server creates for a session is recorded as created BY that session's
/// agent, so a `.acr` above it that gives creators `acl:Control` answers for them: the agent
/// can write the new document's own access-control document, which nobody else can.
#[test]
fn a_document_the_server_creates_is_recorded_as_created_by_the_session_agent() {
    let new = "https://pod.ex/a/new";
    let mut s = acp_server(&acp_creator_pod(), ALICE);
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": new,
            "content": format!("<{new}#it> <https://ex.dev/ns#k> \"v\" .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(!is_err, "everyone may write a member of /a/: {text}");
    assert_eq!(
        s.store().acp_provenance().creator(new),
        Some(ALICE),
        "the session agent created it"
    );

    // The creator policy now answers for alice on the new document: she holds Control, so
    // she may write its own access-control document.
    let acr = format!("{new}.acr");
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": acr,
            "content": format!(
                "<{acr}> <{ACP_NS}accessControl> <{acr}#c> .\n\
                 <{acr}#c> <{ACP_NS}apply> <{acr}#p> .\n\
                 <{acr}#p> <{ACP_NS}allow> <{ACL_NS}Read> .\n\
                 <{acr}#p> <{ACP_NS}anyOf> <{acr}#m> .\n\
                 <{acr}#m> <{ACP_NS}agent> <{ALICE}> .\n"
            ),
            "content_type": "application/n-triples",
        }),
    );
    assert!(!is_err, "the creator holds Control of what it created: {text}");

    // Bob, who created nothing, does not.
    let mut bob = acp_server(&acp_creator_pod(), BOB);
    let (_, is_err) = tool(
        &mut bob,
        "resource_put",
        json!({
            "url": "https://pod.ex/a/x.acr",
            "content": format!("<https://pod.ex/a/x.acr> <{ACP_NS}accessControl> \
                 <https://pod.ex/a/x.acr#c> .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(is_err, "bob created nothing, so he holds no Control");
}

/// The trusted ACP context is the embedder's to assert, and the server can supply it again —
/// the only way an ACP pod recovers the grants that context decides after the store has
/// refused to rebuild from facts that may no longer describe it.
#[test]
fn the_server_can_supply_the_trusted_acp_context_again() {
    let acr = "https://pod.ex/a/.acr";
    let nq = format!(
        "<https://pod.ex/a/x#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/a/x> .
<{acr}> <{ACP_NS}memberAccessControl> <{acr}#c> <{acr}> .
<{acr}#c> <{ACP_NS}apply> <{acr}#creator> <{acr}> .
<{acr}#creator> <{ACP_NS}allow> <{ACL_NS}Read> <{acr}> .
<{acr}#creator> <{ACP_NS}anyOf> <{acr}#mc> <{acr}> .
<{acr}#mc> <{ACP_NS}agent> <{ACP_NS}CreatorAgent> <{acr}> .
"
    );
    let mut s = acp_server(&nq, ALICE);
    let (_, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/a/x"}),
    );
    assert!(is_err, "with no creator asserted the policy grants nobody");

    let mut prov = sparq_solid::AccessProvenance::new();
    prov.set_creator("https://pod.ex/a/x", ALICE);
    s.supply_acp_context(&prov, &sparq_solid::VerifiedCredentials::new())
        .expect("the context installs");
    let (text, is_err) = tool(
        &mut s,
        "resource_get",
        json!({"url": "https://pod.ex/a/x"}),
    );
    assert!(!is_err, "the supplied context decides the grant: {text}");

    // A WAC server holds no such context and says so rather than rebuilding under ACP.
    let mut wac = server_for(ALICE, true);
    assert!(wac
        .supply_acp_context(
            &sparq_solid::AccessProvenance::new(),
            &sparq_solid::VerifiedCredentials::new()
        )
        .is_err());
}

/// A write to a not-yet-existing resource is authorized at the nearest EXISTING container —
/// the one the authorization view holds as a resource, or whose own access-control document is
/// stored. A container that holds nothing but the access-control document of a resource that
/// does not exist is neither, so the write is judged where the view can decide it: the same
/// answer as for a write directly under that container's nearest existing ancestor. A textual
/// prefix scan of the stored graph names instead stops at that container, about which the
/// view holds nothing, and refuses.
#[test]
fn the_write_anchor_is_the_nearest_container_the_view_can_decide() {
    let nq = format!(
        "<https://pod.ex/root#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/root> .
<https://pod.ex/ok/m#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/ok/m> .
<https://pod.ex/.acl#d> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{ACL_NS}Authorization> <https://pod.ex/.acl> .
<https://pod.ex/.acl#d> <{ACL_NS}accessTo> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#d> <{ACL_NS}default> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#d> <{ACL_NS}agent> <{ALICE}> <https://pod.ex/.acl> .
<https://pod.ex/.acl#d> <{ACL_NS}mode> <{ACL_NS}Read> <https://pod.ex/.acl> .
<https://pod.ex/.acl#d> <{ACL_NS}mode> <{ACL_NS}Write> <https://pod.ex/.acl> .
<https://pod.ex/c/d.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{ACL_NS}Authorization> <https://pod.ex/c/d.acl> .
<https://pod.ex/c/d.acl#a> <{ACL_NS}accessTo> <https://pod.ex/c/d> <https://pod.ex/c/d.acl> .
<https://pod.ex/c/d.acl#a> <{ACL_NS}agent> <{BOB}> <https://pod.ex/c/d.acl> .
<https://pod.ex/c/d.acl#a> <{ACL_NS}mode> <{ACL_NS}Read> <https://pod.ex/c/d.acl> .
<https://pod.ex/b/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{ACL_NS}Authorization> <https://pod.ex/b/.acl> .
<https://pod.ex/b/.acl#a> <{ACL_NS}accessTo> <https://pod.ex/b/> <https://pod.ex/b/.acl> .
<https://pod.ex/b/.acl#a> <{ACL_NS}default> <https://pod.ex/b/> <https://pod.ex/b/.acl> .
<https://pod.ex/b/.acl#a> <{ACL_NS}agent> <{BOB}> <https://pod.ex/b/.acl> .
<https://pod.ex/b/.acl#a> <{ACL_NS}mode> <{ACL_NS}Read> <https://pod.ex/b/.acl> .
<https://pod.ex/b/.acl#a> <{ACL_NS}mode> <{ACL_NS}Write> <https://pod.ex/b/.acl> .
"
    );
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    store.materialize_wac().expect("wac materializes");
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut s = SolidMcpServer::with_config(store, config).expect("materializes");

    // /ok/ holds a member, so it is a resource and alice's default grant answers there.
    let ok = "https://pod.ex/ok/fresh";
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": ok,
            "content": format!("<{ok}#it> <https://ex.dev/ns#k> \"v\" .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(!is_err, "/ok/ is a resource of the view: {text}");

    // /c/ holds only the access-control document of /c/d, which does not exist, so /c/ is
    // neither a resource nor a name with its own access-control document: the write is judged
    // at the root, which is alice's, exactly as a write directly under the root is.
    let under_c = "https://pod.ex/c/fresh";
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": under_c,
            "content": format!("<{under_c}#it> <https://ex.dev/ns#k> \"v\" .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(
        !is_err,
        "judged at the nearest existing container, the root alice holds: {text}"
    );
    let direct = "https://pod.ex/fresh";
    let (text, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": direct,
            "content": format!("<{direct}#it> <https://ex.dev/ns#k> \"v\" .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(!is_err, "the same answer directly under the root: {text}");

    // A container whose OWN access-control document is stored still governs what is written
    // below it: bob's grant there is not alice's.
    let bobs = "https://pod.ex/b/fresh";
    let (_, is_err) = tool(
        &mut s,
        "resource_put",
        json!({
            "url": bobs,
            "content": format!("<{bobs}#it> <https://ex.dev/ns#k> \"v\" .\n"),
            "content_type": "application/n-triples",
        }),
    );
    assert!(is_err, "/b/ has its own access-control document, and it is bob's");
}

#[test]
fn write_names_observe_store_caps_before_content_or_containment() {
    let mut store = pod();
    let mut budget = sparq_solid::default_auth_budget();
    budget.max_resource_iri_bytes = 96;
    budget.max_resource_path_depth = 6;
    store.set_auth_budget(budget);
    let mut server = SolidMcpServer::with_config(
        store,
        SolidServerConfig {
            agent: Some(ALICE.into()),
            allow_update: true,
            ..SolidServerConfig::default()
        },
    )
    .unwrap();
    let snapshot = |s: &SolidMcpServer| {
        sparq_engine::query_json(
            s.store().graph(),
            "SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } } ORDER BY ?g ?s ?p ?o",
        )
        .unwrap()
    };
    let before = snapshot(&server);
    let too_long = format!("https://pod.ex/{}", "x".repeat(82));
    let too_deep = "https://pod.ex/a/b/c/d/e/f/g";
    for (url, cap) in [
        (too_long.as_str(), "max_resource_iri_bytes"),
        (too_deep, "max_resource_path_depth"),
    ] {
        // Valid content exercises refusal of the name itself. Malformed content
        // also distinguishes validation before parsing from a later rollback.
        for content in ["<urn:s> <urn:p> <urn:o> .", "not turtle"] {
            let (text, error) = tool(
                &mut server,
                "resource_put",
                json!({
                    "url": url, "content_type": "text/turtle", "content": content
                }),
            );
            assert!(error && text.contains(cap) && text.contains("invalid target <"), "{text}");
            assert!(text.contains("write refused"), "{text}");
            assert!(!text.contains("authorization view is not built"), "{text}");
            assert_eq!(snapshot(&server), before);
        }
        let (text, error) = tool(
            &mut server,
            "container_create",
            json!({"url": format!("{url}/")}),
        );
        assert!(error && text.contains(cap), "{text}");
        assert_eq!(snapshot(&server), before);
    }
    let at_length = format!("https://pod.ex/{}", "x".repeat(81));
    let at_depth = "https://pod.ex/a/b/c/d/e/f";
    for url in [at_length.as_str(), at_depth] {
        let (text, error) = tool(
            &mut server,
            "resource_put",
            json!({
                "url": url, "content_type": "text/turtle", "content": "<urn:s> <urn:p> <urn:o> ."
            }),
        );
        assert!(!error, "at-cap resource accepted: {text}");
    }
    for url in [
        format!("https://pod.ex/{}/", "x".repeat(80)),
        "https://pod.ex/a/b/c/d/e/g/".into(),
    ] {
        let (text, error) = tool(&mut server, "container_create", json!({"url": url}));
        assert!(!error, "at-cap container accepted: {text}");
    }
}

// ───────────────────────── refused writes ─────────────────────────

const CAROL: &str = "https://carol.ex/card#me";
const DAVE: &str = "https://dave.ex/card#me";
const ERIN: &str = "https://erin.ex/card#me";
const FAYE: &str = "https://faye.ex/card#me";
const GINA: &str = "https://gina.ex/card#me";

/// `agent`'s WAC authorization over `target` (and, for a container, by default below it),
/// stated in `target`'s own access-control document.
fn grant(target: &str, agent: &str, modes: &[&str]) -> String {
    let (acl, name) = (
        format!("{target}.acl"),
        agent.replace(|c: char| !c.is_alphanumeric(), ""),
    );
    let mut nq = format!(
        "<{acl}#{name}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{ACL_NS}Authorization> <{acl}> .\n\
         <{acl}#{name}> <{ACL_NS}accessTo> <{target}> <{acl}> .\n\
         <{acl}#{name}> <{ACL_NS}agent> <{agent}> <{acl}> .\n"
    );
    if target.ends_with('/') {
        nq += &format!("<{acl}#{name}> <{ACL_NS}default> <{target}> <{acl}> .\n");
    }
    for mode in modes {
        nq += &format!("<{acl}#{name}> <{ACL_NS}mode> <{ACL_NS}{mode}> <{acl}> .\n");
    }
    nq
}

/// `agent`'s ACP access under the control document `acr`, attached by `via`
/// (`accessControl` for the resource itself, `memberAccessControl` for what is below it).
fn acp_grant(acr: &str, via: &str, agent: &str, modes: &[&str]) -> String {
    let name = agent.replace(|c: char| !c.is_alphanumeric(), "");
    let mut nq = format!(
        "<{acr}> <{ACP_NS}{via}> <{acr}#c{name}> <{acr}> .\n\
         <{acr}#c{name}> <{ACP_NS}apply> <{acr}#p{name}> <{acr}> .\n\
         <{acr}#p{name}> <{ACP_NS}anyOf> <{acr}#m{name}> <{acr}> .\n\
         <{acr}#m{name}> <{ACP_NS}agent> <{agent}> <{acr}> .\n"
    );
    for mode in modes {
        nq += &format!("<{acr}#p{name}> <{ACP_NS}allow> <{ACL_NS}{mode}> <{acr}> .\n");
    }
    nq
}

/// Raw JSON-RPC responses of `agent` to `calls`, which change nothing, made in turn on one
/// pod: `/` and `/open` that carol reads, dave reads and controls, erin reads and writes, faye holds
/// every mode on and gina only controls, plus, when `with_bobs`, bob's own `/x`, `/box/`
/// (with `/box/in`) and `/deep/in`, and `/plain` without rules of its own. `/deep/` has no
/// document of its own. WAC rules on `/` reach what is below it; the ACP ones do not.
fn refusals(acp: bool, agent: &str, with_bobs: bool, calls: &[(&str, Value)]) -> Vec<String> {
    let doc = |iri: &str| format!("<{iri}#it> <https://ex.dev/ns#k> \"v\" <{iri}> .\n");
    let grant = |iri: &str, agent: &str, modes: &[&str]| {
        if acp {
            acp_grant(&format!("{iri}.acr"), "accessControl", agent, modes)
        } else {
            grant(iri, agent, modes)
        }
    };
    let mut nq = doc("https://pod.ex/") + &doc("https://pod.ex/open");
    let ruled = ["https://pod.ex/", "https://pod.ex/open"];
    for iri in &ruled[..if acp { 2 } else { 1 }] {
        nq += &grant(iri, CAROL, &["Read"]);
        nq += &grant(iri, DAVE, &["Read", "Control"]);
        nq += &grant(iri, ERIN, &["Read", "Write"]);
        nq += &grant(iri, FAYE, &["Read", "Write", "Control"]);
        nq += &grant(iri, GINA, &["Control"]);
    }
    if with_bobs {
        nq += &doc("https://pod.ex/plain");
        for iri in [
            "https://pod.ex/x",
            "https://pod.ex/box/",
            "https://pod.ex/deep/in",
        ] {
            nq += &doc(iri);
            nq += &grant(iri, BOB, &["Read", "Write", "Control"]);
        }
        nq += &doc("https://pod.ex/box/in");
    }
    let config = SolidServerConfig {
        agent: Some(agent.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut server = SolidMcpServer::with_config(store, config).expect("materializes");
    calls
        .iter()
        .map(|(name, args)| {
            let req = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            server.handle_message(&req.to_string()).expect("response")
        })
        .collect()
}

fn put(url: &str, content: &str, content_type: &str) -> (&'static str, Value) {
    (
        "resource_put",
        json!({"url": url, "content": content, "content_type": content_type}),
    )
}

/// Every write tool answers a refused write with the same bytes whether or not the target is
/// stored, unless the session may read it.
#[test]
fn write_tools_answer_refused_writes_uniformly() {
    answers_refused_writes_uniformly(false);
}

#[test]
fn acp_write_tools_answer_refused_writes_uniformly() {
    answers_refused_writes_uniformly(true);
}

fn answers_refused_writes_uniformly(acp: bool) {
    let url = |path: &str| format!("https://pod.ex/{path}");
    let on = |tool, path: &str| (tool, json!({"url": url(path)}));
    let update = |sparql: &str| ("update", json!({"sparql": sparql}));

    let mut puts = Vec::new();
    for path in ["x", "box/in", "box/new", "deep/in", "deep/new"] {
        puts.push(put(&url(path), "", "text/turtle"));
        puts.push(put(&url(path), "not turtle", "text/turtle"));
        puts.push(put(&url(path), "AAAA", "image/png"));
    }
    let creates = ["x/", "box/", "box/new/", "deep/"].map(|p| on("container_create", p));
    let deletes =
        ["x", "x/", "box/", "box/in", "deep/", "deep/in"].map(|p| on("resource_delete", p));
    let control_puts: Vec<_> = ["x.acl", "x.acr", "box/.acl", "box/in.acl", "deep/.acl"]
        .iter()
        .map(|p| put(&url(p), "", "text/turtle"))
        .collect();
    let control_deletes = [
        "x.acl",
        "x.acr",
        "box/.acl",
        "box/in.acl",
        "deep/.acl",
        "deep/in.acl",
        "x.acl.acl",
        "x.acl.acr",
        "x.acr.acl",
        "x.acr.acr",
        "deep/in.acl.acl",
    ]
    .map(|p| on("resource_delete", p));
    let updates = [
        "INSERT DATA { GRAPH <https://pod.ex/x> { <urn:s> <urn:p> 1 } }",
        "DELETE DATA { GRAPH <https://pod.ex/x> { <urn:s> <urn:p> 1 } }",
        "INSERT { GRAPH <https://pod.ex/open> { ?s ?p ?o } } WHERE { GRAPH <https://pod.ex/x> { ?s ?p ?o } }",
        "INSERT { GRAPH ?g { <urn:s> <urn:p> 1 } } WHERE { VALUES ?g { <https://pod.ex/x> } }",
        "CREATE GRAPH <https://pod.ex/x>",
        "CLEAR GRAPH <https://pod.ex/x>",
        "DROP GRAPH <https://pod.ex/x>",
        "COPY <https://pod.ex/x> TO <https://pod.ex/open>",
        "CLEAR NAMED",
        "DROP NAMED",
        "CLEAR ALL",
        "DROP ALL",
    ]
    .map(update);
    let wipes = ["CLEAR ALL", "DROP ALL"].map(update);

    let everything: Vec<_> = [
        &puts[..],
        &creates,
        &deletes,
        &control_puts,
        &control_deletes,
        &updates,
    ]
    .concat();
    // A session that may create below `/`, or control what it creates, is not refused there.
    let controller: Vec<_> = [&puts[..], &creates, &deletes, &control_deletes, &updates].concat();
    let writer: Vec<_> = [&deletes[..], &control_puts, &control_deletes, &updates].concat();
    let owner: Vec<_> = [&deletes[..], &control_deletes, &updates[..8], &wipes].concat();
    let mut controls_only = controller.clone();
    controls_only.push(on("resource_delete", "plain"));
    controls_only.push(on("resource_delete", "plain.acl"));
    controls_only.push(on("resource_delete", "plain.acr"));
    let stranger = "https://nobody.ex/card#me";
    let sessions = [
        (stranger, &everything),
        (CAROL, &everything),
        (DAVE, &controller),
        (ERIN, &writer),
        (FAYE, &owner),
        (GINA, &controls_only),
    ];
    for (agent, calls) in sessions {
        let stored = refusals(acp, agent, true, calls);
        let absent = refusals(acp, agent, false, calls);
        for ((call, stored), absent) in calls.iter().zip(&stored).zip(&absent) {
            assert_eq!(stored, absent, "{agent} {call:?}");
            assert_eq!(
                parse(stored)["result"]["isError"],
                true,
                "{agent} {call:?}: {stored}"
            );
        }
    }
}

/// A session that may read the target is told that it is the write it lacks.
#[test]
fn a_refused_write_to_a_readable_target_says_so() {
    for acp in [false, true] {
        a_refused_write_says_so(acp);
    }
}

fn a_refused_write_says_so(acp: bool) {
    let open = json!({"url": "https://pod.ex/open"});
    let calls = [
        put("https://pod.ex/open", "", "text/turtle"),
        ("resource_delete", open),
        ("container_create", json!({"url": "https://pod.ex/"})),
    ];
    for ((_, args), answer) in calls.iter().zip(refusals(acp, CAROL, true, &calls)) {
        let url = args["url"].as_str().unwrap();
        assert_eq!(
            parse(&answer)["result"]["content"][0]["text"],
            format!("write access denied: <{url}>")
        );
    }
    // Deleting the rules of a stored resource that has none of its own is still a no-op.
    let none = [("resource_delete", json!({"url": "https://pod.ex/open.acl"}))];
    let answer = parse(&refusals(acp, DAVE, true, &none)[0]);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
}

/// A write whose rules no longer fit the store's input budget is refused without naming
/// another document.
#[test]
fn an_over_budget_write_names_no_other_document() {
    let mine = "https://pod.ex/mine/";
    let mut nq = format!("<{mine}> <https://ex.dev/ns#k> \"v\" <{mine}> .\n");
    nq += &grant(mine, ALICE, &["Read", "Write", "Control"]);
    nq += "<https://pod.ex/theirs> <https://ex.dev/ns#k> \"v\" <https://pod.ex/theirs> .\n";
    nq += &grant("https://pod.ex/theirs", BOB, &["Read"]);
    let store = |max_input_bytes| {
        let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("parses"));
        let mut budget = sparq_solid::default_auth_budget();
        budget.max_input_bytes = max_input_bytes;
        store.set_auth_budget(budget);
        store
    };
    // The smallest budget the stored rules fit.
    let (mut refused, mut fits) = (0, 1 << 20);
    while fits - refused > 1 {
        let mid = (refused + fits) / 2;
        match store(mid).materialize_wac() {
            Ok(_) => fits = mid,
            Err(_) => refused = mid,
        }
    }
    let acl = "https://pod.ex/mine/doc.acl";
    let rules =
        grant("https://pod.ex/mine/doc", ALICE, &["Read"]).replace(&format!(" <{acl}> ."), " .");
    let calls = [
        put("https://pod.ex/mine/doc", "", "text/turtle"),
        put(acl, &rules, "text/turtle"),
        (
            "container_create",
            json!({"url": "https://pod.ex/mine/box/"}),
        ),
        (
            "update",
            json!({"sparql": format!(
                "INSERT DATA {{ GRAPH <{mine}.acl> {{ <{mine}.acl#x> <{ACL_NS}mode> <{ACL_NS}Read> }} }}"
            )}),
        ),
    ];
    for (name, args) in calls {
        let config = SolidServerConfig {
            agent: Some(ALICE.to_string()),
            allow_update: true,
            ..SolidServerConfig::default()
        };
        let mut server = SolidMcpServer::with_config(store(fits), config).expect("fits");
        let (text, is_err) = tool(&mut server, name, args);
        assert!(
            is_err && text.contains("allowance=input-bytes"),
            "{name}: {text}"
        );
        assert!(!text.contains("theirs"), "{name}: {text}");
    }
}

/// Rules that make the view read a document past its budget are refused in terms of the
/// request.
#[test]
fn rules_naming_an_over_budget_group_document_say_nothing_of_it() {
    let mine = "https://pod.ex/mine/";
    let mut nq = format!("<{mine}> <https://ex.dev/ns#k> \"v\" <{mine}> .\n");
    nq += &grant(mine, ALICE, &["Read", "Write", "Control"]);
    let has_member = "http://www.w3.org/2006/vcard/ns#hasMember";
    for i in 0..200 {
        nq += &format!(
            "<https://pod.ex/theirs#us> <{has_member}> <https://m{i}.ex/card#me> <https://pod.ex/theirs> .\n"
        );
    }
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("parses"));
    let mut budget = sparq_solid::default_auth_budget();
    budget.max_document_bytes = 8 << 10;
    store.set_auth_budget(budget);
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut server = SolidMcpServer::with_config(store, config).expect("nothing reads theirs yet");
    let rules = format!(
        "<#g> a <{ACL_NS}Authorization> ; <{ACL_NS}accessTo> <{mine}doc> ; \
         <{ACL_NS}mode> <{ACL_NS}Read> ; <{ACL_NS}agentGroup> <https://pod.ex/theirs#us> ."
    );
    let (name, args) = put("https://pod.ex/mine/doc.acl", &rules, "text/turtle");
    let (text, is_err) = tool(&mut server, name, args);
    assert!(is_err && text.contains("allowance=input-bytes"), "{text}");
    assert!(
        !text.contains("theirs") && !text.contains("contributes"),
        "{text}"
    );
}

// ───────────────────────── deletes and drains ─────────────────────────

/// A write-enabled WAC server for `agent` over `nq`.
fn wac_server(nq: &str, agent: &str) -> SolidMcpServer {
    let config = SolidServerConfig {
        agent: Some(agent.to_string()),
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let store = PodStore::new(Graph::load_dataset(nq, "nquads").expect("fixture parses"));
    SolidMcpServer::with_config(store, config).expect("materializes")
}

/// The names of the graphs `server` stores, sorted, and what the root container lists.
fn stored(server: &SolidMcpServer) -> (Vec<String>, String) {
    let graph = server.store().graph();
    let mut names: Vec<String> = graph.named().iter().map(|(n, _)| n.to_string()).collect();
    names.sort();
    let listed = "SELECT ?m WHERE { GRAPH <https://pod.ex/> { ?c <http://www.w3.org/ns/ldp#contains> ?m } } ORDER BY ?m";
    (names, sparq_engine::query_json(graph, listed).unwrap())
}

/// A delete changes the parent container's listing, so it needs Write there as well as on
/// the resource itself.
#[test]
fn a_delete_needs_write_on_the_parent_container_too() {
    let mut nq = String::new();
    for member in ["n1", "box/", "open/"] {
        let iri = format!("https://pod.ex/{member}");
        nq += &format!(
            "<https://pod.ex/> <http://www.w3.org/ns/ldp#contains> <{iri}> <https://pod.ex/> .\n\
             <{iri}> <https://ex.dev/ns#k> \"v\" <{iri}> .\n"
        );
        nq += &grant(&iri, BOB, &["Read", "Write"]);
    }
    nq += "<https://pod.ex/open/in> <https://ex.dev/ns#k> \"v\" <https://pod.ex/open/in> .\n";
    nq += &grant("https://pod.ex/", BOB, &["Read"]);
    let mut server = wac_server(&nq, BOB);
    let before = stored(&server);
    for member in ["n1", "box/"] {
        let url = format!("https://pod.ex/{member}");
        let (text, is_err) = tool(&mut server, "resource_delete", json!({"url": url}));
        assert!(is_err, "{text}");
        assert_eq!(text, format!("write access denied: <{url}>"));
        assert_eq!(stored(&server), before);
    }
    let inside = json!({"url": "https://pod.ex/open/in"});
    let (text, is_err) = tool(&mut server, "resource_delete", inside);
    assert!(!is_err, "bob may write /open/ and what is in it: {text}");
}

/// The root container has no parent to inherit rules from, so it stays, and so do its rules.
#[test]
fn the_root_container_is_not_deleted() {
    let root = "<https://pod.ex/> <https://ex.dev/ns#k> \"v\" <https://pod.ex/> .\n";
    let modes = &["Read", "Write"];
    let wac = root.to_owned() + &grant("https://pod.ex/", BOB, modes);
    let acp = root.to_owned() + &acp_grant("https://pod.ex/.acr", "accessControl", BOB, modes);
    for mut server in [wac_server(&wac, BOB), acp_server(&acp, BOB)] {
        let before = stored(&server);
        let delete = json!({"url": "https://pod.ex/"});
        let (text, is_err) = tool(&mut server, "resource_delete", delete);
        assert!(is_err, "{text}");
        assert!(text.contains("has no parent container"), "{text}");
        assert_eq!(stored(&server), before);
    }
}

/// The access-control documents of a deleted resource go with it, so a resource created at
/// that name later starts from the rules it inherits.
#[test]
fn a_delete_takes_the_resources_own_rules_with_it() {
    let doc = |iri: &str| format!("<{iri}> <https://ex.dev/ns#k> \"v\" <{iri}> .\n");
    let all = &["Read", "Write", "Control"];
    let mut nq = doc("https://pod.ex/") + &grant("https://pod.ex/", ALICE, all);
    for iri in [
        "https://pod.ex/n1",
        "https://pod.ex/n12",
        "https://pod.ex/c/",
    ] {
        nq += &doc(iri);
        nq += &grant(iri, ALICE, all);
        nq += &grant(iri, BOB, &["Read"]);
        nq += &doc(&format!("{iri}.acr"));
    }
    let mut server = wac_server(&nq, ALICE);
    let bob = sparq_solid::Session {
        agent: Some(BOB),
        ..Default::default()
    };
    let bob_reads =
        |s: &SolidMcpServer, iri: &str| s.store().decide(&bob, iri, sparq_solid::Mode::Read).allow;
    for (iri, create) in [
        (
            "https://pod.ex/n1",
            put("https://pod.ex/n1", "", "text/turtle"),
        ),
        (
            "https://pod.ex/c/",
            ("container_create", json!({"url": "https://pod.ex/c/"})),
        ),
    ] {
        assert!(bob_reads(&server, iri), "control: {iri} grants bob");
        let (text, is_err) = tool(&mut server, "resource_delete", json!({"url": iri}));
        assert!(!is_err, "{text}");
        let left = stored(&server).0;
        assert!(
            !left
                .iter()
                .any(|n| n.starts_with(&format!("<{iri}")) && !n.contains("n12")),
            "{left:?}"
        );
        let (text, is_err) = tool(&mut server, create.0, create.1);
        assert!(!is_err, "{text}");
        assert!(
            !bob_reads(&server, iri),
            "{iri} starts from the rules it inherits"
        );
    }
    assert!(
        bob_reads(&server, "https://pod.ex/n12"),
        "another resource keeps its rules"
    );
}

/// The same in an ACP pod, where the deleted resource's creator goes with its rules too.
#[test]
fn acp_a_delete_takes_the_resources_own_rules_with_it() {
    let mut nq =
        "<https://pod.ex/n1> <https://ex.dev/ns#k> \"v\" <https://pod.ex/n1> .\n".to_owned();
    for via in ["accessControl", "memberAccessControl"] {
        nq += &acp_grant("https://pod.ex/.acr", via, ALICE, &["Read", "Write"]);
    }
    nq += &acp_grant("https://pod.ex/n1.acr", "accessControl", BOB, &["Read"]);
    let mut store = PodStore::new(Graph::load_dataset(&nq, "nquads").expect("fixture parses"));
    let mut trusted = sparq_solid::AccessProvenance::new();
    trusted.set_creator("https://pod.ex/n1", BOB);
    store.materialize_acp_with(&trusted).expect("materializes");
    let config = SolidServerConfig {
        agent: Some(ALICE.to_string()),
        client: Some("https://app.ex".to_string()),
        issuer: Some("https://idp.ex".to_string()),
        acp: true,
        allow_update: true,
        ..SolidServerConfig::default()
    };
    let mut server = SolidMcpServer::with_config(store, config).expect("materializes");
    let bob = sparq_solid::Session {
        agent: Some(BOB),
        ..Default::default()
    };
    let bob_reads = |s: &SolidMcpServer| {
        s.store()
            .decide(&bob, "https://pod.ex/n1", sparq_solid::Mode::Read)
            .allow
    };
    assert!(
        bob_reads(&server),
        "control: the document's own rules grant bob"
    );
    let (text, is_err) = tool(
        &mut server,
        "resource_delete",
        json!({"url": "https://pod.ex/n1"}),
    );
    assert!(!is_err, "{text}");
    assert_eq!(
        server.store().acp_provenance().creator("https://pod.ex/n1"),
        None
    );
    let (name, args) = put("https://pod.ex/n1", "", "text/turtle");
    let (text, is_err) = tool(&mut server, name, args);
    assert!(!is_err, "{text}");
    assert!(
        !bob_reads(&server),
        "the new document starts from the rules it inherits"
    );
    assert_eq!(
        server.store().acp_provenance().creator("https://pod.ex/n1"),
        Some(ALICE)
    );
}

/// A notification waiting for the drain is dropped once the session may not read its topic,
/// also when the topic is gone by then.
#[test]
fn a_drain_checks_read_access_again() {
    let topic = "https://pod.ex/notes/n1";
    let revoke = put(
        "https://pod.ex/notes/n1.acl",
        &grant(topic, ALICE, &["Write", "Control"])
            .replace(" <https://pod.ex/notes/n1.acl> .", " ."),
        "text/turtle",
    );
    let update = |sparql: &str| ("update", json!({"sparql": sparql}));
    let gone =
        update("DROP GRAPH <https://pod.ex/notes/n1> ; DROP GRAPH <https://pod.ex/notes/n1.acl>");
    for (then, delivered) in [
        (vec![], 1),
        (vec![revoke.clone()], 0),
        (vec![revoke, gone], 0),
    ] {
        let mut server = server_for(ALICE, true);
        let resp = resources_rpc(&mut server, "resources/subscribe", topic);
        assert!(resp["error"].is_null(), "{resp}");
        let change =
            update("INSERT DATA { GRAPH <https://pod.ex/notes/n1> { <urn:s> <urn:p> 1 } }");
        let calls = then.len();
        for (name, args) in std::iter::once(change).chain(then) {
            let (text, is_err) = tool(&mut server, name, args);
            assert!(!is_err, "{name}: {text}");
        }
        assert_eq!(
            drain(&mut server).len(),
            delivered,
            "after {calls} more calls"
        );
    }
}

/// The same when the embedder supplies an ACP context that no longer grants the read.
#[test]
fn acp_a_drain_checks_read_access_again() {
    let topic = "https://pod.ex/a/x";
    // Only the creator reads; anyone writes.
    let nq = acp_creator_pod().replace(
        &format!("#pub> <{ACP_NS}allow> <{ACL_NS}Read>"),
        &format!("#creator> <{ACP_NS}allow> <{ACL_NS}Read>"),
    );
    let mut trusted = sparq_solid::AccessProvenance::new();
    trusted.set_creator(topic, ALICE);
    let credentials = sparq_solid::VerifiedCredentials::new();
    for (then, delivered) in [
        (trusted.clone(), 1),
        (sparq_solid::AccessProvenance::new(), 0),
    ] {
        let mut server = acp_server(&nq, ALICE);
        server.supply_acp_context(&trusted, &credentials).unwrap();
        let resp = resources_rpc(&mut server, "resources/subscribe", topic);
        assert!(resp["error"].is_null(), "{resp}");
        let change = format!("INSERT DATA {{ GRAPH <{topic}> {{ <urn:s> <urn:p> 1 }} }}");
        let (text, is_err) = tool(&mut server, "update", json!({ "sparql": change }));
        assert!(!is_err, "{text}");
        server.supply_acp_context(&then, &credentials).unwrap();
        assert_eq!(drain(&mut server).len(), delivered);
    }
}

/// ACP rules can exclude a client or an issuer by name, so an ACP server for an agent
/// starts only when it knows both.
#[test]
fn acp_an_agents_client_and_issuer_must_be_stated() {
    let topic = "https://pod.ex/a/x";
    let acr = "https://pod.ex/a/.acr";
    for (dimension, excluded) in [
        ("client", "https://bad-app.ex"),
        ("issuer", "https://bad-idp.ex"),
    ] {
        let nq = acp_creator_pod()
            + &format!(
                "<{acr}#pub> <{ACP_NS}noneOf> <{acr}#not> <{acr}> .\n\
                 <{acr}#not> <{ACP_NS}{dimension}> <{excluded}> <{acr}> .\n"
            );
        let server = |agent: Option<&str>, client: Option<&str>, issuer: Option<&str>, acp| {
            let config = SolidServerConfig {
                agent: agent.map(str::to_owned),
                client: client.map(str::to_owned),
                issuer: issuer.map(str::to_owned),
                acp,
                ..SolidServerConfig::default()
            };
            SolidMcpServer::with_config(
                PodStore::new(Graph::load_dataset(&nq, "nquads").expect("parses")),
                config,
            )
        };
        let (app, idp) = ("https://app.ex", "https://idp.ex");
        for (client, issuer) in [
            (None, None),
            (Some(app), None),
            (None, Some(idp)),
            (Some(""), Some(idp)),
            (Some(app), Some(" ")),
        ] {
            let refused = server(Some(ALICE), client, issuer, true).err();
            assert!(refused.is_some_and(|e| e.contains("`client` and `issuer`")));
        }
        let reads = |client, issuer| {
            let mut server = server(Some(ALICE), Some(client), Some(issuer), true).unwrap();
            !tool(&mut server, "resource_get", json!({ "url": topic })).1
        };
        assert!(reads(app, idp), "{dimension}: another one is granted");
        let named = if dimension == "client" {
            reads(excluded, idp)
        } else {
            reads(app, excluded)
        };
        assert!(!named, "{dimension}: the excluded one is not");
        assert!(
            server(None, None, None, true).is_ok(),
            "no agent, so nothing vouched for it"
        );
        assert!(
            server(Some(ALICE), None, None, false).is_ok(),
            "WAC has no such exclusion"
        );
    }
}
