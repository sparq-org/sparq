use super::*;
use sparq_engine_service::service::Transport;

/// Parse a query to its top-level `GraphPattern` (Select), ready for `eval_select`.
fn pattern(sparql: &str) -> spargebra::algebra::GraphPattern {
    use spargebra::SparqlParser;
    let q = SparqlParser::new().parse_query(sparql).unwrap();
    let spargebra::Query::Select { pattern, .. } = q else { panic!("not a SELECT") };
    pattern
}

struct Canned(&'static str);
impl Transport for Canned {
    fn fetch(&self, _e: &str, _q: &str) -> Result<String, String> {
        Ok(self.0.to_string())
    }
}
/// Returns an owned body, so a test can build a valid-rows-then-malformed document
/// at runtime to drive the SILENT-error-mid-stream path. (sq-my8wd.4)
struct CannedOwned(String);
impl Transport for CannedOwned {
    fn fetch(&self, _e: &str, _q: &str) -> Result<String, String> {
        Ok(self.0.clone())
    }
}
/// An SRJ document that streams ONE valid binding for `vars` (a long literal on the
/// last var, so interning it charges the byte budget) then a MALFORMED second
/// binding, so the streaming parser delivers row 0 to the sink and then errors —
/// the exact adversarial shape the SILENT-rollback fix must neutralise.
fn valid_then_malformed_srj(head_and_first_row: &str, big_literal: &str) -> String {
    let mut body = String::from(head_and_first_row);
    body.push_str(big_literal);
    // Close the first (valid) binding, comma, then a malformed second binding whose
    // value is an invalid JSON token (`%`), then close results.
    body.push_str(r#""}},{"o":{"type":"literal","value":%}}]}}"#);
    body
}
struct Boom;
impl Transport for Boom {
    fn fetch(&self, _e: &str, _q: &str) -> Result<String, String> {
        Err("transport boom".into())
    }
}

#[test]
fn service_joins_remote_into_local_via_mock() {
    let g = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:alice a ex:Person . ex:bob a ex:Person .",
        "turtle",
    )
    .unwrap();
    let body = r#"{"head":{"vars":["s","name"]},"results":{"bindings":[
            {"s":{"type":"uri","value":"http://ex/alice"},"name":{"type":"literal","value":"Alice"}}
        ]}}"#;
    let _g = service_transport::install(Box::new(Canned(body)));
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
             { ?s a ex:Person . SERVICE <http://remote/> { ?s ex:name ?name } }",
    );
    let res = eval_select(&g, &p).unwrap();
    // Only alice has a remote name -> the join keeps one row.
    assert_eq!(res.rows.len(), 1);
}

/// A results document may omit a binding. The algebra rewrite must keep the outer
/// row whose remote solution has none.
#[test]
fn optional_service_with_an_omitted_binding_is_not_an_antijoin() {
    let g = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:a a ex:T . ex:b a ex:T . ex:c a ex:T .",
        "turtle",
    )
    .unwrap();
    let body = r#"{"head":{"vars":["s","x"]},"results":{"bindings":[
            {"s":{"type":"uri","value":"http://ex/a"},"x":{"type":"literal","value":"A"}},
            {"s":{"type":"uri","value":"http://ex/b"}}
        ]}}"#;
    let _g = service_transport::install(Box::new(Canned(body)));
    let result = crate::query(
        &g,
        "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s a ex:T
             OPTIONAL { SERVICE <http://remote/> { ?s ex:name ?x } } FILTER(!BOUND(?x)) } ORDER BY ?s",
    )
    .unwrap();
    let rows: Vec<_> = result.rows.iter().map(|r| r[0].as_ref().unwrap().to_string()).collect();
    assert_eq!(rows, ["<http://ex/b>", "<http://ex/c>"]);
}

#[test]
fn service_silent_swallows_mock_error() {
    let g = Graph::load_str("@prefix ex: <http://ex/> . ex:a a ex:T .", "turtle").unwrap();
    let _g = service_transport::install(Box::new(Boom));
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s WHERE \
             { ?s a ex:T . SERVICE SILENT <http://remote/> { ?s ex:p ?o } }",
    );
    let res = eval_select(&g, &p).unwrap();
    assert_eq!(res.rows.len(), 1, "SILENT -> identity -> local row survives");
}

// -------------------------------------------------------------------------
// (sq-my8wd.4) SILENT-error-MID-STREAM behaviour-neutrality (Copilot
// review of PR #1424, threads on eval_service + bound_join_to_endpoint).
//
// The streaming path interns each remote row AS IT PARSES, which charges the
// `LocalVocab` byte budget (`intern` -> `budget::add_bytes`). The pre-streaming
// collect-then-intern-on-success path interned NOTHING on a swallowed (SILENT)
// error, so it charged 0 bytes. Without the rollback these tests pin, a SILENT
// SERVICE whose response streams a row then errors would RETAIN that row's intern
// and its byte charge — tripping a `max_bytes` budget the SILENT fallback (join
// identity) otherwise fits, turning a query the old path ANSWERED into a
// "query budget exceeded" error. That is an observable, non-neutral result
// difference — hence a fix, not just documentation. The budget is deliberately
// tight so the single discarded remote row's charge alone would trip it.
// -------------------------------------------------------------------------

#[test]
fn service_silent_midstream_rollback_verbatim_neutral_under_byte_budget() {
    let g = Graph::load_str("@prefix ex: <http://ex/> . ex:a a ex:T .", "turtle").unwrap();
    let big = "A".repeat(120);
    let body = valid_then_malformed_srj(
        r#"{"head":{"vars":["o"]},"results":{"bindings":[{"o":{"type":"literal","value":""#,
        &big,
    );
    let _t = service_transport::install(Box::new(CannedOwned(body)));
    // Standalone SERVICE (no left bindings to push) -> verbatim `eval_service`.
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?o WHERE \
             { SERVICE SILENT <http://remote/> { ?o ex:p ?x } }",
    );
    // A cap the ONE discarded remote literal (interned twice) blows, but the SILENT
    // fallback's own working set (one identity row) fits well under.
    let b = crate::QueryBudget { max_bytes: Some(64), ..crate::QueryBudget::unlimited() };
    budget::with_budget(&b, || {
        let res = eval_select(&g, &p)
            .expect("SILENT mid-stream error must roll back the discarded row's byte charge");
        assert_eq!(res.rows.len(), 1, "SILENT verbatim -> identity -> one (unbound ?o) row");
    })
}

#[test]
fn service_silent_midstream_rollback_boundjoin_neutral_under_byte_budget() {
    let g = Graph::load_str("@prefix ex: <http://ex/> . ex:a a ex:T .", "turtle").unwrap();
    let big = "A".repeat(120);
    let body = valid_then_malformed_srj(
        r#"{"head":{"vars":["s","o"]},"results":{"bindings":[{"s":{"type":"uri","value":"http://ex/a"},"o":{"type":"literal","value":""#,
        &big,
    );
    let _t = service_transport::install(Box::new(CannedOwned(body)));
    // `?s` is bound by the left BGP and shared with the SERVICE -> bind-join pushdown,
    // so this exercises the `bound_join_to_endpoint` SILENT arm.
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s ?o WHERE \
             { ?s a ex:T . SERVICE SILENT <http://remote/> { ?s ex:p ?o } }",
    );
    let b = crate::QueryBudget { max_bytes: Some(64), ..crate::QueryBudget::unlimited() };
    budget::with_budget(&b, || {
        let res = eval_select(&g, &p)
            .expect("bind-join SILENT mid-stream error must roll back the discarded row's byte charge");
        assert_eq!(res.rows.len(), 1, "SILENT block failure -> identity -> local ?s=ex:a row survives");
    })
}

#[test]
fn service_nonsilent_propagates_mock_error() {
    let g = Graph::load_str("@prefix ex: <http://ex/> . ex:a a ex:T .", "turtle").unwrap();
    let _g = service_transport::install(Box::new(Boom));
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s WHERE \
             { ?s a ex:T . SERVICE <http://remote/> { ?s ex:p ?o } }",
    );
    assert!(eval_select(&g, &p).is_err());
}

// ---------------------------------------------------------------------
// Bind-join (VALUES pushdown) differential: bound == verbatim.
// (bead sq-sjkj). A mock transport that evaluates the RECEIVED query (VALUES
// and all) against a real remote `Graph`, so the injected pushdown is
// genuinely executed and we can assert the bound path's results are IDENTICAL
// to the verbatim path's — plus count remote requests.
// ---------------------------------------------------------------------

use std::cell::RefCell;
use std::rc::Rc;

/// A transport backed by a remote `Graph`: it runs each received query through
/// the engine (`query_json`) and records the query strings it served.
struct RemoteGraph {
    remote: Graph,
    seen: Rc<RefCell<Vec<String>>>,
}
impl Transport for RemoteGraph {
    fn fetch(&self, _e: &str, q: &str) -> Result<String, String> {
        self.seen.borrow_mut().push(q.to_string());
        crate::query_json(&self.remote, q)
    }
}

/// Sort a result's rows into a canonical multiset for order-independent equality.
fn canon(res: &QueryResult) -> Vec<Vec<Option<String>>> {
    let mut rows: Vec<Vec<Option<String>>> = res
        .rows
        .iter()
        .map(|r| r.iter().map(|c| c.as_ref().map(|t| t.to_string())).collect())
        .collect();
    rows.sort();
    rows
}

fn three_persons() -> Graph {
    Graph::load_str(
        "@prefix ex: <http://ex/> . \
             ex:alice a ex:Person . ex:bob a ex:Person . ex:carol a ex:Person .",
        "turtle",
    )
    .unwrap()
}

fn remote_names() -> Graph {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    ttl.push_str("ex:alice ex:name \"Alice\" . ex:bob ex:name \"Bob\" .\n");
    for i in 0..60 {
        ttl.push_str(&format!("ex:noise{i} ex:name \"N{i}\" .\n"));
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

/// Run a federated query with a remote-graph mock, returning (result, n_requests).
fn run_fed(local: &Graph, q: &str, remote: Graph) -> (QueryResult, usize) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteGraph { remote, seen: Rc::clone(&seen) }));
    let p = pattern(q);
    let res = eval_select(local, &p).unwrap();
    let n = seen.borrow().len();
    (res, n)
}

#[test]
fn bound_join_equals_verbatim_basic() {
    // Same query, same mock: the bound-join path (default, ON) must match the
    // verbatim path (forced by a single-tuple block can't disable it, so we
    // compare against an explicit local-join reconstruction via VALUES-free mock).
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s a ex:Person . SERVICE <http://r/> { ?s ex:name ?name } }";
    let (bound, n) = run_fed(&three_persons(), q, remote_names());
    // alice + bob match; carol + 60 noise do not contribute to the join.
    assert_eq!(bound.rows.len(), 2, "only alice/bob have remote names");
    assert_eq!(n, 1, "3 distinct subjects < block 50 => one request");
    let got = canon(&bound);
    // The verbatim equivalent: no SERVICE, just the remote relation joined.
    // Reconstruct it locally to pin the expected multiset.
    let expect: Vec<Vec<Option<String>>> = {
        let mut v = vec![
            vec![Some("<http://ex/alice>".to_string()), Some("\"Alice\"".to_string())],
            vec![Some("<http://ex/bob>".to_string()), Some("\"Bob\"".to_string())],
        ];
        v.sort();
        v
    };
    assert_eq!(got, expect, "bound-join result multiset");
}

#[test]
fn bound_join_block_boundary_unions_all_blocks() {
    // Block size 1 => one request per distinct subject; the union must still be
    // the SAME result as a single block. Proves block-boundary correctness.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteGraph {
        remote: remote_names(),
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s a ex:Person . SERVICE <http://r/> { ?s ex:name ?name } }";
    let res = sparq_engine_service::service::with_service_bound_join_block_size(1, || {
        eval_select(&three_persons(), &pattern(q)).unwrap()
    });
    assert_eq!(res.rows.len(), 2);
    assert_eq!(seen.borrow().len(), 3, "block size 1 over 3 subjects => 3 requests");
}

/// An endpoint that returns at most `most` solutions.
struct Limited {
    endpoint: RemoteGraph,
    most: usize,
}
impl Transport for Limited {
    fn fetch(&self, e: &str, q: &str) -> Result<String, String> {
        let answer = self.endpoint.fetch(e, q)?;
        if crate::query(&self.endpoint.remote, q)?.rows.len() < self.most {
            return Ok(answer);
        }
        Err(sparq_engine_service::service::SERVICE_CUT_MARKER.into())
    }
}

/// A block of bindings with too many solutions is sent again in halves, down to one binding.
#[test]
fn a_cut_answer_is_asked_for_in_halves() {
    let mut names = String::from("@prefix ex: <http://ex/> .\n");
    for (person, count) in [("alice", 1), ("bob", 2), ("carol", 3)] {
        (0..count).for_each(|n| names += &format!("ex:{person} ex:name \"{person} {n}\" .\n"));
    }
    let ask = |most, silent| {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let remote = Graph::load_str(&names, "turtle").unwrap();
        let endpoint = RemoteGraph { remote, seen: Rc::clone(&seen) };
        let _g = service_transport::install(Box::new(Limited { endpoint, most }));
        let q = format!(
            "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
             {{ ?s a ex:Person . SERVICE {silent} <http://r/> {{ ?s ex:name ?name }} }}"
        );
        let res = eval_select(&three_persons(), &pattern(&q));
        let requests = seen.borrow().len();
        (res.map(|res| canon(&res)), requests)
    };
    let (whole, requests) = ask(100, "");
    let whole = whole.unwrap();
    assert_eq!((whole.len(), requests), (6, 1));
    // All three, the first person, the other two, and each of those.
    assert_eq!(ask(4, ""), (Ok(whole), 5));
    let (res, requests) = ask(3, "");
    assert!(res.unwrap_err().contains(sparq_engine_service::service::SERVICE_CUT_MARKER));
    assert_eq!(requests, 5);
    // The last request fails. Nothing of the halves that came before stays.
    let (rows, requests) = ask(3, "SILENT");
    let rows = rows.unwrap();
    assert_eq!((rows.len(), requests), (3, 5));
    assert!(rows.iter().all(|row| row[1].is_none()));
}

/// Answers each request with the next of its documents.
struct InTurn(RefCell<std::vec::IntoIter<String>>);
impl Transport for InTurn {
    fn fetch(&self, _e: &str, _q: &str) -> Result<String, String> {
        Ok(self.0.borrow_mut().next().expect("one document for each request"))
    }
}

/// An answer that is broken after its first solution isn't taken for one that was cut off, whatever
/// words are in it. The solutions before would come twice.
#[test]
fn a_broken_answer_is_not_asked_for_in_halves() {
    let marker = sparq_engine_service::service::SERVICE_CUT_MARKER;
    let person = r#""s":{"type":"uri","value":"http://ex/alice"}"#;
    let broken = format!(
        r#"{{"head":{{"vars":["s","name"]}},"results":{{"bindings":[
           {{{person}}},{{{person},"name":{{"type":"{marker}","value":"x"}}}}]}}}}"#
    );
    // There is no second document.
    let _g = service_transport::install(Box::new(InTurn(RefCell::new(vec![broken].into_iter()))));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
             { ?s a ex:Person . SERVICE <http://r/> { ?s ex:name ?name } }";
    let error = eval_select(&three_persons(), &pattern(q)).map(|_| ()).unwrap_err();
    assert!(error.contains(marker), "{error}");
}

#[test]
fn bound_join_matches_a_changed_header_by_name() {
    let people = ["alice", "bob", "carol"];
    // The variables that the endpoint names for the block of each person.
    let cases: [[&[&str]; 3]; 4] = [
        [&["s", "name"], &["name", "s"], &["s", "name"]],
        [&["s", "name", "x"], &["s"], &["x", "s"]],
        [&["s"], &["s", "name"], &["name", "x", "s"]],
        [&["x", "name", "s"], &["s", "x"], &["s", "name", "x"]],
    ];
    for heads in cases {
        let document = |(head, person): (&&[&str], &str)| {
            let cells: Vec<_> = head
                .iter()
                .map(|&var| match var {
                    "s" => format!(r#""s":{{"type":"uri","value":"http://ex/{person}"}}"#),
                    _ => format!(r#""{var}":{{"type":"literal","value":"{var} of {person}"}}"#),
                })
                .collect();
            format!(r#"{{"head":{{"vars":{head:?}}},"results":{{"bindings":[{{{}}}]}}}}"#, cells.join(","))
        };
        let documents: Vec<_> = heads.iter().zip(people).map(document).collect();
        let _g = service_transport::install(Box::new(InTurn(RefCell::new(documents.into_iter()))));
        let q = "PREFIX ex: <http://ex/> SELECT ?s ?name ?x WHERE \
                 { ?s a ex:Person . SERVICE <http://r/> { ?s ex:name ?name ; ex:x ?x } } ";
        let res = sparq_engine_service::service::with_service_bound_join_block_size(1, || {
            eval_select(&three_persons(), &pattern(q)).unwrap()
        });
        let mut want: Vec<_> = heads
            .iter()
            .zip(people)
            .map(|(head, person)| {
                let literal = |var| head.contains(&var).then(|| format!("\"{var} of {person}\""));
                vec![Some(format!("<http://ex/{person}>")), literal("name"), literal("x")]
            })
            .collect();
        want.sort();
        assert_eq!(canon(&res), want, "{heads:?}");
    }
}

#[test]
fn a_changed_header_adds_no_variables_of_its_own() {
    let documents: Vec<_> = (0..3)
        .map(|block| {
            let others: String = (0..20_000).map(|i| format!(r#","x{block}_{i}""#)).collect();
            let person = ["alice", "bob", "carol"][block];
            format!(r#"{{"head":{{"vars":["s"{others}]}},"results":{{"bindings":[{{"s":{{"type":"uri","value":"http://ex/{person}"}}}}]}}}}"#)
        })
        .collect();
    let _g = service_transport::install(Box::new(InTurn(RefCell::new(documents.into_iter()))));
    let graph = three_persons();
    let GraphPattern::Project { inner, .. } =
        pattern("SELECT * WHERE { ?s a <http://ex/Person> . SERVICE <http://r/> { ?s <http://ex/name> ?name } }")
    else {
        unreachable!()
    };
    let GraphPattern::Join { left, right } = *inner else { unreachable!() };
    let mut local = LocalVocab::default();
    let left = eval_graph_pattern(&graph, &mut local, &left).unwrap();
    let rows = sparq_engine_service::service::with_service_bound_join_block_size(1, || {
        try_bound_join_service(&graph, &mut local, &left, &right).unwrap().unwrap().bindings
    });
    let names: Vec<_> = rows.vars.iter().map(|v| v.as_str()).collect();
    assert_eq!(names, ["s", "name"]);
    assert_eq!(rows.rows.len(), 3);
}

#[test]
fn bound_join_optional_keeps_unmatched() {
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s a ex:Person . OPTIONAL { SERVICE <http://r/> { ?s ex:name ?name } } }";
    let (res, _n) = run_fed(&three_persons(), q, remote_names());
    assert_eq!(res.rows.len(), 3, "left-join: carol survives with an unbound name");
    let name_i = res.vars.iter().position(|v| v.as_str() == "name").unwrap();
    let bound_names = res.rows.iter().filter(|r| r[name_i].is_some()).count();
    assert_eq!(bound_names, 2, "only alice/bob got a name");
}

#[test]
fn bound_join_silent_block_failure_keeps_left() {
    // A transport that fails => under SILENT, the bound-join degrades to the join
    // identity (empty remote relation), so the local rows survive unchanged —
    // identical to the verbatim SILENT path.
    let _g = service_transport::install(Box::new(Boom));
    let q = "PREFIX ex: <http://ex/> SELECT ?s WHERE \
                 { ?s a ex:Person . SERVICE SILENT <http://r/> { ?s ex:name ?name } }";
    let res = eval_select(&three_persons(), &pattern(q)).unwrap();
    assert_eq!(res.rows.len(), 3, "SILENT remote failure keeps all local persons");
}

#[test]
fn bound_join_unbound_join_var_falls_back_to_verbatim() {
    // Here ?s is NOT bound on the left of the SERVICE (the left binds only ?p),
    // so there is no bound join var to push — the verbatim path runs. The remote
    // returns its whole relation, joined locally. Still correct.
    let local = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:alice ex:knows ex:bob .",
        "turtle",
    )
    .unwrap();
    let remote = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:bob ex:name \"Bob\" . ex:zzz ex:name \"Z\" .",
        "turtle",
    )
    .unwrap();
    // The SERVICE binds ?o/?name; the left binds ?s/?o (via ex:knows). ?o is shared
    // and bound => this actually DOES bind-join on ?o. Use a genuinely unshared var.
    let q = "PREFIX ex: <http://ex/> SELECT ?name WHERE \
                 { ex:alice ex:knows ?x . SERVICE <http://r/> { ?y ex:name ?name } }";
    let (res, _n) = run_fed(&local, q, remote);
    // No shared var => cross product of {?x=bob} with remote {bob,zzz} => 2 rows.
    assert_eq!(res.rows.len(), 2, "no bound join var => verbatim cross-join");
}

#[test]
fn variable_endpoint_unbound_top_level_errors() {
    // A variable endpoint with NOTHING to bind it has no endpoint to call: the verbatim
    // path errors (non-SILENT) / yields the identity (SILENT). (sq-d4p)
    let g = Graph::load_str("@prefix ex: <http://ex/> . ex:a a ex:T .", "turtle").unwrap();
    let p = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s WHERE \
             { ?s a ex:T . SERVICE ?e { ?s ex:p ?o } }",
    );
    let err = eval_select(&g, &p).unwrap_err();
    assert!(err.contains("variable endpoint"), "got: {err}");

    // SILENT variable endpoint -> identity, no error.
    let p2 = pattern(
        "PREFIX ex: <http://ex/> SELECT ?s WHERE \
             { ?s a ex:T . SERVICE SILENT ?e { ?s ex:p ?o } }",
    );
    assert_eq!(eval_select(&g, &p2).unwrap().rows.len(), 1);
}

// ---------------------------------------------------------------------
// SERVICE ?var — variable endpoint, per-endpoint dispatch. (sq-d4p)
// ---------------------------------------------------------------------

/// A transport that routes each query to a distinct remote `Graph` keyed by the
/// endpoint IRI, recording the (endpoint, query) pairs it served. Lets a test prove
/// that `SERVICE ?ep` dials the RIGHT endpoint per left binding of `?ep`.
struct RemoteByEndpoint {
    graphs: std::collections::HashMap<String, Graph>,
    seen: Rc<RefCell<Vec<(String, String)>>>,
}
impl Transport for RemoteByEndpoint {
    fn fetch(&self, e: &str, q: &str) -> Result<String, String> {
        self.seen.borrow_mut().push((e.to_string(), q.to_string()));
        match self.graphs.get(e) {
            Some(g) => crate::query_json(g, q),
            None => Err(format!("no such endpoint {e}")),
        }
    }
}

/// `local` data binds each person to the endpoint that knows their name.
fn persons_with_endpoints() -> Graph {
    Graph::load_str(
        "@prefix ex: <http://ex/> . \
             ex:alice ex:ep <http://r1/> . \
             ex:bob   ex:ep <http://r2/> . \
             ex:carol ex:ep <http://r1/> .",
        "turtle",
    )
    .unwrap()
}

#[test]
fn variable_endpoint_dispatches_per_endpoint() {
    // alice & carol -> r1 ; bob -> r2. Each remote knows only its own names.
    let r1 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:alice ex:name \"Alice\" . ex:carol ex:name \"Carol\" .",
        "turtle",
    )
    .unwrap();
    let r2 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:bob ex:name \"Bob\" .",
        "turtle",
    )
    .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut graphs = std::collections::HashMap::new();
    graphs.insert("http://r1/".to_string(), r1);
    graphs.insert("http://r2/".to_string(), r2);
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs,
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE ?e { ?s ex:name ?name } }";
    let res = eval_select(&persons_with_endpoints(), &pattern(q)).unwrap();
    let mut got = canon(&res);
    got.sort();
    let mut expect = vec![
        vec![Some("<http://ex/alice>".to_string()), Some("\"Alice\"".to_string())],
        vec![Some("<http://ex/bob>".to_string()), Some("\"Bob\"".to_string())],
        vec![Some("<http://ex/carol>".to_string()), Some("\"Carol\"".to_string())],
    ];
    expect.sort();
    assert_eq!(got, expect, "each person resolved against its own endpoint");
    // Two distinct endpoints => exactly two remote requests (one bind-join each).
    let endpoints: std::collections::HashSet<String> =
        seen.borrow().iter().map(|(e, _)| e.clone()).collect();
    assert_eq!(endpoints.len(), 2, "dialled both r1 and r2, and only those");
}

#[test]
fn variable_endpoint_optional_keeps_unmatched() {
    // carol's endpoint r1 does NOT know her name -> under OPTIONAL she survives
    // unbound; alice (r1) and bob (r2) get names.
    let r1 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:alice ex:name \"Alice\" .",
        "turtle",
    )
    .unwrap();
    let r2 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:bob ex:name \"Bob\" .",
        "turtle",
    )
    .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut graphs = std::collections::HashMap::new();
    graphs.insert("http://r1/".to_string(), r1);
    graphs.insert("http://r2/".to_string(), r2);
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs,
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . OPTIONAL { SERVICE ?e { ?s ex:name ?name } } }";
    let res = eval_select(&persons_with_endpoints(), &pattern(q)).unwrap();
    assert_eq!(res.rows.len(), 3, "all three persons survive the left join");
    let name_i = res.vars.iter().position(|v| v.as_str() == "name").unwrap();
    let named = res.rows.iter().filter(|r| r[name_i].is_some()).count();
    assert_eq!(named, 2, "only alice/bob got a name; carol's endpoint lacked it");
}

#[test]
fn variable_endpoint_silent_failure_keeps_left() {
    // A failing transport under SILENT must keep the left rows unchanged (identity),
    // exactly like the concrete-endpoint SILENT path.
    let _g = service_transport::install(Box::new(Boom));
    let q = "PREFIX ex: <http://ex/> SELECT ?s WHERE \
                 { ?s ex:ep ?e . SERVICE SILENT ?e { ?s ex:name ?name } }";
    let res = eval_select(&persons_with_endpoints(), &pattern(q)).unwrap();
    assert_eq!(res.rows.len(), 3, "SILENT remote failure keeps all three persons");
}

#[test]
fn variable_endpoint_non_iri_binding_yields_no_remote_row() {
    // A literal-valued `?e` is not a valid endpoint -> that solution contributes no
    // remote row (inner join drops it). alice (valid r1) survives; dave (literal) does not.
    let local = Graph::load_str(
        "@prefix ex: <http://ex/> . \
             ex:alice ex:ep <http://r1/> . \
             ex:dave  ex:ep \"not-an-iri\" .",
        "turtle",
    )
    .unwrap();
    let r1 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:alice ex:name \"Alice\" .",
        "turtle",
    )
    .unwrap();
    let mut graphs = std::collections::HashMap::new();
    graphs.insert("http://r1/".to_string(), r1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs,
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE ?e { ?s ex:name ?name } }";
    let res = eval_select(&local, &pattern(q)).unwrap();
    assert_eq!(res.rows.len(), 1, "only the valid-IRI endpoint produced a row");
    // The literal endpoint was never dialled.
    assert!(
        seen.borrow().iter().all(|(e, _)| e == "http://r1/"),
        "only the valid IRI endpoint was contacted"
    );
}

// ---------------------------------------------------------------------
// Per-query remote-request cap for high-cardinality SERVICE ?ep.
// (sq-b93pv). The cap bounds the number of DISTINCT endpoints a single
// `SERVICE ?ep` may dial, enforced PRE-HTTP: when the cap fires, the mock
// transport must record ZERO requests (proof the bound is before dispatch, not
// a post-HTTP cancellation).
// ---------------------------------------------------------------------

/// `local` data binding `n` distinct persons each to a DISTINCT endpoint IRI
/// (`http://r0/`, `http://r1/`, …) — i.e. a high-cardinality `?ep`.
fn persons_with_distinct_endpoints(n: usize) -> Graph {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..n {
        ttl.push_str(&format!("ex:p{i} ex:ep <http://r{i}/> .\n"));
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

#[test]
fn remote_request_cap_fires_before_dispatch() {
    // 5 distinct endpoints, cap 3 => the query is REFUSED, and the mock records
    // NO requests (the bound is enforced pre-HTTP, before any socket is opened).
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs: std::collections::HashMap::new(),
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE ?e { ?s ex:name ?name } }";
    let p = pattern(q);
    let err = sparq_engine_service::service::with_service_remote_request_cap(3, || {
        eval_select(&persons_with_distinct_endpoints(5), &p)
    })
    .unwrap_err();
    // Typed refusal: carries the stable marker the server classifies on.
    assert!(
        err.contains(sparq_engine_service::service::SERVICE_REMOTE_CAP_MARKER),
        "cap error must carry the marker, got: {err}"
    );
    // PRE-DISPATCH: not one remote request was made.
    assert!(
        seen.borrow().is_empty(),
        "cap must fire BEFORE any HTTP dispatch; mock saw: {:?}",
        seen.borrow()
    );
}

#[test]
fn remote_request_cap_not_swallowed_by_silent() {
    // The cap is a resource-policy refusal, not a remote failure: SERVICE SILENT
    // must NOT mask it (SILENT only masks an endpoint being unreachable).
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs: std::collections::HashMap::new(),
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE SILENT ?e { ?s ex:name ?name } }";
    let p = pattern(q);
    let err = sparq_engine_service::service::with_service_remote_request_cap(2, || {
        eval_select(&persons_with_distinct_endpoints(5), &p)
    })
    .unwrap_err();
    assert!(
        err.contains(sparq_engine_service::service::SERVICE_REMOTE_CAP_MARKER),
        "SILENT must not swallow the cap refusal, got: {err}"
    );
    assert!(seen.borrow().is_empty(), "cap fires before dispatch even under SILENT");
}

#[test]
fn remote_request_cap_at_or_under_limit_passes() {
    // 2 distinct endpoints, cap 2 (the boundary: > cap fires, == cap is allowed).
    // Each endpoint knows its own person's name; the query must succeed normally.
    let r0 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:p0 ex:name \"P0\" .",
        "turtle",
    )
    .unwrap();
    let r1 = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:p1 ex:name \"P1\" .",
        "turtle",
    )
    .unwrap();
    let mut graphs = std::collections::HashMap::new();
    graphs.insert("http://r0/".to_string(), r0);
    graphs.insert("http://r1/".to_string(), r1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs,
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE ?e { ?s ex:name ?name } }";
    let p = pattern(q);
    let res = sparq_engine_service::service::with_service_remote_request_cap(2, || {
        eval_select(&persons_with_distinct_endpoints(2), &p)
    })
    .expect("at-cap query is allowed");
    assert_eq!(res.rows.len(), 2, "both persons resolved against their own endpoint");
    // Exactly the two distinct endpoints were dialled.
    let dialled: std::collections::HashSet<String> =
        seen.borrow().iter().map(|(e, _)| e.clone()).collect();
    assert_eq!(dialled.len(), 2, "dialled exactly the two permitted endpoints");
}

#[test]
fn remote_request_cap_default_off_is_unchanged() {
    // DEFAULT (no cap installed): a high-cardinality SERVICE ?ep dispatches to ALL
    // distinct endpoints exactly as before — the cap adds nothing to normal queries.
    let mut graphs = std::collections::HashMap::new();
    for i in 0..5 {
        graphs.insert(
            format!("http://r{i}/"),
            Graph::load_str(
                &format!("@prefix ex: <http://ex/> . ex:p{i} ex:name \"P{i}\" ."),
                "turtle",
            )
            .unwrap(),
        );
    }
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteByEndpoint {
        graphs,
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s ex:ep ?e . SERVICE ?e { ?s ex:name ?name } }";
    // No `with_service_remote_request_cap` scope => uncapped (the default).
    let res = eval_select(&persons_with_distinct_endpoints(5), &pattern(q)).unwrap();
    assert_eq!(res.rows.len(), 5, "all five persons resolved (no cap by default)");
    let dialled: std::collections::HashSet<String> =
        seen.borrow().iter().map(|(e, _)| e.clone()).collect();
    assert_eq!(dialled.len(), 5, "all five distinct endpoints dialled by default");
}

#[test]
fn remote_request_cap_does_not_bound_concrete_endpoint() {
    // A concrete-IRI SERVICE is a SINGLE endpoint; even cap 0 (refuse any variable
    // dispatch) must not touch it — the cap is scoped to the variable-endpoint
    // fan-out, not the per-block request count of a single endpoint.
    let g = three_persons();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _g = service_transport::install(Box::new(RemoteGraph {
        remote: remote_names(),
        seen: Rc::clone(&seen),
    }));
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?name WHERE \
                 { ?s a ex:Person . SERVICE <http://r/> { ?s ex:name ?name } }";
    let res = sparq_engine_service::service::with_service_remote_request_cap(0, || {
        eval_select(&g, &pattern(q))
    })
    .expect("concrete-IRI SERVICE is unaffected by the variable-endpoint cap");
    assert_eq!(res.rows.len(), 2, "alice + bob matched, cap did not interfere");
}

// ---------------------------------------------------------------------
// Per-query timeout wired to the QueryBudget deadline. (sq-d4p)
// (The HttpTransport timeout-math test `http_transport_timeout_tracks_budget`
// MOVED with the transport to `sparq-engine-service`, seam A2 / sq-6vshe.4 — its
// `timeout_for_test` accessor is `#[cfg(test)]` there. The caller side —
// `budget::remaining_timeout` feeding `with_budget` — stays tested below.)
// ---------------------------------------------------------------------

#[test]
fn budget_remaining_timeout_reflects_deadline() {
    use std::time::{Duration, Instant};
    // No budget installed -> None.
    assert!(budget::remaining_timeout().is_none());
    // A future deadline -> Some(positive), bounded by the deadline.
    let b = crate::QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(10)),
        ..crate::QueryBudget::unlimited()
    };
    budget::with_budget(&b, || {
        let r = budget::remaining_timeout().expect("deadline installed");
        assert!(
            r <= Duration::from_secs(10) && r > Duration::from_secs(8),
            "got {r:?}"
        );
        // An expired deadline saturates to ZERO (never panics / underflows).
        let b2 = crate::QueryBudget {
            deadline: Some(Instant::now() - Duration::from_millis(1)),
            ..crate::QueryBudget::unlimited()
        };
        budget::with_budget(&b2, || {
            assert_eq!(budget::remaining_timeout(), Some(Duration::ZERO));
        })
    })
}

/// `SERVICE <graph>` over two endpoints means what `GRAPH <graph>` means in a dataset that holds
/// their data.
/// Runs `run` with `<http://r1/>` answering from `remote`; returns the queries it was sent too.
fn with_remote<R>(remote: &str, run: impl FnOnce() -> R) -> (R, Vec<String>) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let graph = Graph::load_str(remote, "turtle").unwrap();
    let _guard = service_transport::install(Box::new(RemoteByEndpoint {
        graphs: [("http://r1/".to_owned(), graph)].into(),
        seen: Rc::clone(&seen),
    }));
    let result = run();
    let sent = seen
        .borrow()
        .iter()
        .map(|(_, query)| query.clone())
        .collect();
    (result, sent)
}

#[test]
fn nothing_to_join_sends_no_request() {
    let local = Graph::load_str("<e:a> <e:ep> <http://r1/> ; <e:p> _:b .", "turtle").unwrap();
    for query in [
        "SELECT * { ?s <e:none> ?o . SERVICE <http://r1/> { ?x <e:p> ?y } }",
        "SELECT * { ?s <e:none> ?o . SERVICE <http://r1/> { ?s <e:p> ?y } }",
        "SELECT * { ?s <e:none> ?e . SERVICE ?e { ?s <e:p> ?y } }",
        // The endpoint cannot know a local blank node.
        "SELECT * { ?s <e:p> ?b . SERVICE <http://r1/> { ?b <e:p> ?y } }",
    ] {
        let (result, sent) = with_remote("_:b <e:p> 1 .", || crate::query(&local, query));
        assert_eq!((result.unwrap().rows.len(), sent), (0, vec![]), "{query}");
    }
}

#[test]
fn silent_keeps_solutions_whose_endpoint_is_no_iri() {
    let local = Graph::load_str("<e:a> <e:ep> <http://r1/>, \"r1\", 1 .", "turtle").unwrap();
    let query = "SELECT * { <e:a> <e:ep> ?e . SERVICE SILENT ?e { <e:a> <e:p> ?x } }";
    let (result, sent) = with_remote("<e:a> <e:p> 1, 2 .", || crate::query(&local, query));
    assert_eq!((result.unwrap().rows.len(), sent.len()), (4, 1));
}

#[test]
fn remote_blank_nodes_stay_apart_from_local_ones() {
    let local = Graph::load_str("_:b0 <e:local> 1 .", "turtle").unwrap();
    let insert = "INSERT { ?s <e:p> ?o } WHERE { SERVICE <http://r1/> { ?s <e:p> ?o } }";
    let (updated, _) = with_remote("_:b0 <e:p> 1, 2 .", || crate::update(&local, insert));
    let updated = updated.unwrap();
    let count = |query| crate::query(&updated, query).unwrap().rows.len();
    assert_eq!(count("SELECT DISTINCT ?s { ?s ?p ?o }"), 2);
    assert_eq!(count("SELECT * { ?s <e:p> 1, 2 }"), 1);
}

#[test]
fn literals_with_a_direction_are_compared_here() {
    let data = "<e:a> <e:p> \"x\"@en--ltr . <e:b> <e:p> \"y\"@en--ltr .";
    let local = Graph::load_str("<e:l> <e:p> \"x\"@en--ltr .", "turtle").unwrap();
    for query in [
        "SELECT * { <e:l> <e:p> ?x . SERVICE <http://r1/> { ?s <e:p> ?x } }",
        "SELECT * { <e:l> <e:p> ?x . BIND(<e:a> AS ?s) FILTER EXISTS { SERVICE <http://r1/> { ?s <e:p> ?x } } }",
    ] {
        let (result, sent) = with_remote(data, || crate::query(&local, query));
        assert_eq!(result.unwrap().rows.len(), 1, "{query}");
        assert!(sent.iter().all(|query| !query.contains("ltr")), "{sent:?}");
    }
}

#[test]
fn a_limit_on_endpoints_refuses_them_in_exists() {
    let local = Graph::load_str("<e:a> <e:ep> <http://r1/> .", "turtle").unwrap();
    let query = "SELECT * { ?s <e:ep> ?e . FILTER EXISTS { SERVICE ?e { ?s <e:p> 1 } } }";
    let ask = || crate::query(&local, query);
    let (result, sent) = with_remote("<e:a> <e:p> 1 .", ask);
    assert_eq!((result.unwrap().rows.len(), sent.len()), (1, 1));
    let (result, sent) = with_remote("<e:a> <e:p> 1 .", || {
        sparq_engine_service::service::with_service_remote_request_cap(1, ask)
    });
    assert!(result.unwrap_err().contains("variable endpoint"));
    assert!(sent.is_empty());
}

/// `SERVICE <iri> { P }` over some data equals `GRAPH <iri> { P }` over a dataset that holds it.
mod like_named_graphs {
    use super::*;

    const LOCAL: &str = "
        <e:1> <e:p> <e:2>, 1 ; <e:q> 2 ; <e:ep> <http://r1/> .
        <e:2> <e:p> <e:3> ; <e:q> 1, \"a\"@en ; <e:ep> <http://r2/> .
        <e:3> <e:q> _:b0 ; <e:ep> <http://r1/>, <http://r2/> .
        _:b0 <e:p> <e:1> ; <e:q> 3 .";
    const FIRST: &str = "
        <e:1> <e:p> 1 ; <e:q> 2 .
        <e:2> <e:p> <e:1>, 2 ; <e:q> _:b0 .
        _:b0 <e:q> 3 ; <e:p> <e:3> .
        <e:4> <e:p> <e:2> .";
    const SECOND: &str = "
        <e:1> <e:p> <e:2> ; <e:q> 1 .
        <e:3> <e:p> \"a\"@en ; <e:q> 2, 3 .
        _:b0 <e:q> 3 ; <e:p> <e:3> .";

    struct Random {
        state: u64,
        /// Whether groups may give variables values, which has no agreed meaning in `EXISTS`.
        assigns: bool,
    }
    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.state = self
                .state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.state >> 33) % n
        }
        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.below(from.len() as u64) as usize]
        }
        fn var(&mut self) -> &'static str {
            self.pick(&["?x", "?y", "?z", "?w"])
        }
        fn triple(&mut self) -> String {
            let s = self.pick(&["?x", "?x", "?y", "?z", "<e:1>", "<e:2>"]);
            let p = [
                "<e:p>",
                "<e:q>",
                "<e:p>|<e:q>",
                "<e:p>+",
                "<e:p>/<e:q>",
                "^<e:p>",
                "?v",
                "<e:p>?",
            ];
            let p = self.pick(&p[..if self.assigns { 8 } else { 7 }]);
            let o = self.pick(&["?y", "?y", "?z", "?w", "?x", "1", "<e:2>", "[]"]);
            format!("{s} {p} {o} .")
        }
        fn condition(&mut self, depth: u64) -> String {
            let (a, b) = (self.var(), self.var());
            match self.below(if depth > 0 { 8 } else { 6 }) {
                0 => format!("BOUND({a})"),
                1 => format!("!BOUND({a})"),
                2 => format!("{a} = {b}"),
                3 => format!("{a} != {b}"),
                4 => format!("isLiteral({a}) || {b} < 3"),
                5 => format!("COALESCE({a}, 2) = 2"),
                6 => format!("EXISTS {{ {} }}", self.group(depth - 1)),
                _ => format!("NOT EXISTS {{ {} }}", self.group(depth - 1)),
            }
        }
        fn group(&mut self, depth: u64) -> String {
            let mut out = String::new();
            for _ in 0..=self.below(2) {
                let kind = match (depth, self.assigns) {
                    (0, true) => self.below(5),
                    (0, false) => self.below(4),
                    (_, true) => self.below(13),
                    (_, false) => [0, 1, 2, 3, 5, 6, 7, 9][self.below(8) as usize],
                };
                out += &match kind {
                    0..=2 => self.triple(),
                    3 => format!("FILTER({})", self.condition(depth)),
                    4 => match self.below(3) {
                        0 => format!("VALUES {} {{ 1 <e:1> UNDEF }}", self.var()),
                        1 => format!("BIND({} AS {})", self.var(), self.var()),
                        _ => format!("BIND(1 AS {})", self.var()),
                    },
                    5 | 6 => format!("OPTIONAL {{ {} }}", self.group(depth - 1)),
                    7 => format!(
                        "{{ {} }} UNION {{ {} }}",
                        self.group(depth - 1),
                        self.group(depth - 1)
                    ),
                    8 => format!("MINUS {{ {} }}", self.group(depth - 1)),
                    9 => format!("{{ {} }}", self.group(depth - 1)),
                    10 => format!(
                        "{{ SELECT {} {} {{ {} }} }}",
                        self.pick(&["", "DISTINCT"]),
                        self.var(),
                        self.group(depth - 1)
                    ),
                    11 => format!(
                        "{{ SELECT {0} (COUNT(*) AS ?n) {{ {1} }} GROUP BY {0} }}",
                        self.var(),
                        self.group(depth - 1)
                    ),
                    _ => format!("{} {}", self.triple(), self.triple()),
                };
                out.push(' ');
            }
            out
        }
        fn service(&mut self, depth: u64) -> String {
            let endpoint = self.pick(&["<http://r1/>", "<http://r1/>", "<http://r2/>", "?e"]);
            format!("SERVICE {endpoint} {{ {} }}", self.group(depth))
        }
        fn query(&mut self) -> String {
            let left = format!("{} {}", self.pick(&["", "?x <e:ep> ?e ."]), self.triple());
            let shape = self.below(12);
            self.assigns = shape != 10;
            let service = self.service(2);
            let body = match shape {
                0..=3 => format!("{left} {service}"),
                4 => format!("{service} {left}"),
                5 | 6 => format!("{left} OPTIONAL {{ {service} }}"),
                7 => format!(
                    "{left} OPTIONAL {{ {service} FILTER({}) }}",
                    self.condition(0)
                ),
                8 => format!("{left} MINUS {{ {service} }}"),
                9 => format!(
                    "{left} SERVICE <http://r1/> {{ {} }} SERVICE <http://r2/> {{ {} }}",
                    self.group(1),
                    self.group(1)
                ),
                10 => format!(
                    "{left} FILTER({}EXISTS {{ {service} }})",
                    self.pick(&["", "NOT "])
                ),
                _ => format!(
                    "{{ {left} }} UNION {{ {left} {service} }} {}",
                    self.triple()
                ),
            };
            format!("SELECT * WHERE {{ {body} }}")
        }
    }

    fn rows(result: &QueryResult) -> Vec<String> {
        let mut order: Vec<_> = (0..result.vars.len()).collect();
        order.sort_by_key(|&i| result.vars[i].as_str().to_owned());
        let cell = |t: &Option<Term>| match t {
            None => "-".into(),
            Some(Term::BlankNode(_)) => "[]".into(),
            Some(t) => t.to_string(),
        };
        let mut rows: Vec<String> = result
            .rows
            .iter()
            .map(|row| {
                order
                    .iter()
                    .map(|&i| format!("{}={}", result.vars[i], cell(&row[i])))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        rows.sort();
        rows
    }

    #[test]
    fn a_service_answers_like_a_named_graph() {
        let local = Graph::load_str(LOCAL, "turtle").unwrap();
        let named = |iri: &str, text: &str, label: &str| {
            format!("GRAPH <{iri}> {{ {} }}\n", text.replace("_:b0", label))
        };
        let (first, second) = (
            named("http://r1/", FIRST, "_:one"),
            named("http://r2/", SECOND, "_:two"),
        );
        let dataset = Graph::load_dataset(&format!("{LOCAL}\n{first}{second}"), "trig").unwrap();
        let graphs = [("http://r1/", FIRST), ("http://r2/", SECOND)]
            .map(|(iri, text)| (iri.to_owned(), Graph::load_str(text, "turtle").unwrap()));
        let _guard = service_transport::install(Box::new(RemoteByEndpoint {
            graphs: graphs.into(),
            seen: Rc::default(),
        }));
        let mut with_rows = 0;
        for seed in 0..2000_u64 {
            let mut random = Random {
                state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15),
                assigns: true,
            };
            let query = random.query();
            // The endpoint of `SERVICE ?e` must have a value where it stands.
            let unbound = query.contains("SERVICE ?e")
                && (!query.contains("<e:ep>") || query.contains("MINUS { SERVICE ?e"));
            if unbound || spargebra::SparqlParser::new().parse_query(&query).is_err() {
                continue;
            }
            let expected = crate::query(&dataset, &query.replace("SERVICE", "GRAPH")).unwrap();
            let block = 1 + random.below(3) as usize;
            let found =
                sparq_engine_service::service::with_service_bound_join_block_size(block, || {
                    crate::query(&local, &query).unwrap_or_else(|e| panic!("{e}: {query}"))
                });
            with_rows += usize::from(!expected.rows.is_empty());
            assert_eq!(rows(&found), rows(&expected), "{query}");
        }
        assert!(with_rows > 500, "{with_rows}");
    }
}

#[test]
fn variable_endpoint_undef_does_not_borrow_another_rows_answer() {
    let local = Graph::load_str("", "turtle").unwrap();
    // Two genuine occurrences must survive. The middle row names no endpoint.
    let inputs = "VALUES ?ep { <http://r1/> UNDEF <http://r1/> }";
    for key in ["", "VALUES ?s { <e:a> }"] {
        for mode in ["", "SILENT"] {
            for optional in [false, true] {
                let service = format!("SERVICE {mode} ?ep {{ ?s <e:p> ?o }}");
                let right = if optional {
                    format!("OPTIONAL {{ {service} }}")
                } else {
                    service
                };
                let q = format!("SELECT ?ep ?s ?o WHERE {{ {inputs} {key} {right} }}");
                let (result, sent) =
                    with_remote("<e:a> <e:p> <e:b> .", || crate::query(&local, &q));
                assert_eq!(sent.len(), 1, "{q}");
                let hit = vec![
                    Some("<http://r1/>".into()),
                    Some("<e:a>".into()),
                    Some("<e:b>".into()),
                ];
                let mut expected = vec![hit; 2];
                if optional {
                    expected.insert(
                        0,
                        vec![None, (!key.is_empty()).then(|| "<e:a>".into()), None],
                    );
                }
                assert_eq!(canon(&result.unwrap()), expected, "{q}");
            }
        }
    }
}

#[test]
fn variable_endpoint_undef_cannot_claim_a_silent_failure() {
    let local = Graph::load_str("", "turtle").unwrap();
    // Only r1 has a graph. The identity from r2 belongs to its caller alone.
    let q = "SELECT ?tag ?ep ?o WHERE {
        SERVICE SILENT ?ep { <e:a> <e:p> ?o }
        VALUES (?tag ?ep) {
            (<e:one> <http://r1/>) (<e:two> <http://r2/>) (<e:none> UNDEF)
        }
    }";
    let (result, sent) = with_remote("<e:a> <e:p> <e:b> .", || crate::query(&local, q));
    assert_eq!(sent.len(), 2);
    assert_eq!(
        canon(&result.unwrap()),
        vec![
            vec![
                Some("<e:one>".into()),
                Some("<http://r1/>".into()),
                Some("<e:b>".into())
            ],
            vec![Some("<e:two>".into()), Some("<http://r2/>".into()), None],
        ]
    );
}
