//! `SERVICE` in the right side of `LATERAL`, with endpoints that this file answers for.
use super::*;
use sparq_engine_service::service::{
    with_service_remote_request_cap, Transport, SERVICE_REMOTE_CAP_MARKER,
};
use std::cell::RefCell;
use std::rc::Rc;

/// The endpoint and the query of each request.
type Requests = Vec<(String, String)>;

/// `http://one/` and `http://two/` have different data, and no other endpoint answers.
struct Endpoints(Graph, Graph, Rc<RefCell<Requests>>);

impl Transport for Endpoints {
    fn fetch(&self, endpoint: &str, query: &str) -> Result<String, String> {
        self.2.borrow_mut().push((endpoint.into(), query.into()));
        match endpoint {
            "http://one/" => crate::query_json(&self.0, query),
            "http://two/" => crate::query_json(&self.1, query),
            _ => Err(format!("no answer from {endpoint}")),
        }
    }
}

/// The sorted solutions of `SELECT * { body }`, and the requests.
fn run(body: &str) -> (Result<Vec<String>, String>, Requests) {
    run_after("", body)
}

fn run_after(version: &str, body: &str) -> (Result<Vec<String>, String>, Requests) {
    let load = |data: &str| {
        Graph::load_str(&format!("PREFIX : <http://e/> {data}"), "turtle").unwrap()
    };
    let requests = Rc::<RefCell<Requests>>::default();
    let one = load(":a :name 'A1', 'A2', 'A3' . :b :name 'B1', 'B2' . _:x :name 'X' .");
    let two = load(":a :name 'other' . :b :name 'B9' .");
    let _guard = service_transport::install(Box::new(Endpoints(one, two, requests.clone())));
    let local = load(":a :at <http://one/> . :b :at <http://two/> . :c :at 'nowhere' . :d :at <http://down/> .");
    let result = crate::query(&local, &format!("{version} PREFIX : <http://e/> SELECT * {{ {body} }}"));
    let result = result.map(|result| {
        let line = |row: &Vec<Option<Term>>| {
            let cell = |(v, t): (&Variable, &Option<Term>)| Some(format!("{}={}", v.as_str(), t.as_ref()?));
            result.vars.iter().zip(row).filter_map(cell).collect::<Vec<_>>().join(" ").replace("http://e/", "")
        };
        let mut lines: Vec<_> = result.rows.iter().map(line).collect();
        lines.sort();
        lines
    });
    let requests = requests.borrow().clone();
    (result, requests)
}

#[test]
fn an_endpoint_gets_the_values_of_each_solution() {
    let first = "SERVICE <http://one/> { SELECT ?s ?n { ?s :name ?n } ORDER BY DESC(?n) LIMIT 1 }";
    let (found, requests) = run(&format!("VALUES ?s {{ :a :b }} LATERAL {{ {first} }}"));
    assert_eq!(found.unwrap(), ["n=\"A3\" s=<a>", "n=\"B2\" s=<b>"]);
    assert_eq!(requests.len(), 2);
    for ((_, query), value) in requests.iter().zip(["http://e/a", "http://e/b"]) {
        assert!(query.contains(value), "{query}");
    }
    // Equal values need one request.
    let (found, requests) = run(&format!("VALUES (?s ?x) {{ (:a 1) (:a 2) (:a 3) }} LATERAL {{ {first} }}"));
    assert_eq!((found.unwrap().len(), requests.len()), (3, 1));
    // Without a LIMIT, this is a join, which sends many values at once.
    let (found, requests) = run("VALUES ?s { :a :b } LATERAL { SERVICE <http://one/> { ?s :name ?n } }");
    assert_eq!((found.unwrap().len(), requests.len()), (5, 1));
}

#[test]
fn the_left_side_can_name_the_endpoint() {
    let at = "VALUES ?s { :a :b } ?s :at ?e";
    let (found, requests) = run(&format!("{at} LATERAL {{ SERVICE ?e {{ ?s :name ?n }} }}"));
    assert_eq!(
        found.unwrap(),
        [
            "e=<http://one/> n=\"A1\" s=<a>",
            "e=<http://one/> n=\"A2\" s=<a>",
            "e=<http://one/> n=\"A3\" s=<a>",
            "e=<http://two/> n=\"B9\" s=<b>",
        ]
    );
    assert_eq!(requests.len(), 2);
    // Only an IRI names an endpoint.
    let (found, requests) = run(":c :at ?e LATERAL { SERVICE ?e { ?s :name ?n } }");
    assert_eq!((found.unwrap().len(), requests.len()), (0, 0));
}

#[test]
fn a_failure_is_an_error_unless_silent() {
    let (found, _) = run("?s :at ?e FILTER(isIRI(?e)) LATERAL { SERVICE ?e { ?s :name ?n } }");
    assert!(found.unwrap_err().contains("http://down/"));
    let (found, _) = run(":d :at ?e LATERAL { SERVICE SILENT ?e { ?s :name ?n } }");
    assert_eq!(found.unwrap(), ["e=<http://down/>"]);
}

/// The limit holds before the first request, not after some of them.
#[test]
fn the_limit_on_requests_counts_each_solution() {
    let body = "VALUES ?s { :a :b :c } LATERAL { SERVICE <http://one/> { SELECT ?s ?n { ?s :name ?n } LIMIT 1 } }";
    let (found, requests) = with_service_remote_request_cap(2, || run(body));
    assert!(found.unwrap_err().contains(SERVICE_REMOTE_CAP_MARKER));
    assert_eq!(requests.len(), 0);
    let (found, requests) = with_service_remote_request_cap(3, || run(body));
    assert_eq!((found.unwrap().len(), requests.len()), (2, 3));
}

/// The name of a blank node means nothing at another endpoint.
#[test]
fn a_blank_node_matches_nothing_at_an_endpoint() {
    let ask = |inner: &str| run(&format!("BIND(BNODE() AS ?s) LATERAL {{ SERVICE <http://one/> {{ {inner} }} }}")).0;
    assert_eq!(ask("SELECT ?s ?n { ?s :name ?n } LIMIT 5").unwrap().len(), 0);
    assert_eq!(ask("SELECT ?s ?n { ?t :name ?n FILTER(isBlank(?s)) } LIMIT 5").unwrap().len(), 5);
    // It is the same one in all places.
    for (condition, found) in [
        ("sameTerm(?s, ?s)", 6),
        ("?s = ?s", 6),
        ("?s = ?copy && !sameTerm(?s, ?other)", 6),
        ("?s != ?copy || ?s = ?other || ?s = :a", 0),
        ("?s IN (:a, ?copy)", 6),
        ("?s NOT IN (:a, ?other)", 6),
    ] {
        let service = format!("SERVICE <http://one/> {{ SELECT ?s ?copy ?other ?n {{ ?t :name ?n FILTER({condition}) }} LIMIT 9 }}");
        let q = format!("BIND(BNODE() AS ?s) BIND(?s AS ?copy) BIND(BNODE() AS ?other) LATERAL {{ {service} }}");
        assert_eq!(run(&q).0.unwrap().len(), found, "{condition}");
    }
}

/// By `VERSION "1.2"`, an answer has to agree with the solution that EXISTS tests, also if the
/// request has values for other variables only.
#[test]
fn an_answer_agrees_with_the_tested_solution() {
    let ask = |inner: &str| run_after("VERSION '1.2'", &format!("VALUES ?s {{ :a :b }} FILTER EXISTS {{ {inner} }}")).0.unwrap();
    let service = "VALUES ?n { 'B1' } SERVICE <http://one/> { ?s :name ?n }";
    assert_eq!(ask(service), ["s=<b>"]);
    assert_eq!(ask(&format!("{service} MINUS {{ VALUES ?n {{ 'other' }} }}")), ["s=<b>"]);
    assert_eq!(ask(&format!("{service} MINUS {{ VALUES ?s {{ :b }} }}")), [""; 0]);
    assert_eq!(ask(&format!("VALUES ?x {{ 1 }} OPTIONAL {{ {service} }} FILTER(!BOUND(?n))")), ["s=<a>"]);
    let optional = "VALUES ?n { 'B1' } OPTIONAL { SERVICE <http://one/> { ?s :name ?n, ?z } }";
    assert_eq!(ask(&format!("{optional} FILTER(!BOUND(?z))")), ["s=<a>"]);
    assert_eq!(ask(&format!("{optional} FILTER(BOUND(?z))")), ["s=<b>"]);
}

#[test]
fn an_answer_agrees_with_the_left_side() {
    let find = |inner: &str| run(&format!("VALUES ?s {{ :a :b }} LATERAL {{ {inner} }}")).0.unwrap();
    let service = "SERVICE <http://one/> { ?s :name ?n, ?z }";
    let both = ["n=\"B1\" s=<b> z=\"B1\"", "n=\"B1\" s=<b> z=\"B2\""];
    assert_eq!(find(&format!("VALUES ?n {{ 'B1' }} {service}")), both);
    let with_a = ["n=\"B1\" s=<a>", both[0], both[1]];
    assert_eq!(find(&format!("VALUES ?n {{ 'B1' }} OPTIONAL {{ {service} }}")), with_a);
    assert_eq!(find(&format!("{{ VALUES ?n {{ 'B1' }} {service} }} UNION {{ VALUES ?n {{ 'B1' }} FILTER(?s = :a) }}")), with_a);
}
