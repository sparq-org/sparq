//! `with_read_trace`: the graphs it lists are the ones that the answer depends on.
#![cfg(feature = "read-trace")]

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{
    ask, construct, count, describe, query, query_json_stream_with_budget, with_read_trace,
    with_view, DatasetView, DefaultGraphMode, GraphReads, QueryBudget, QueryResult, ReadTrace,
};
use std::ops::ControlFlow;
use std::sync::Arc;

const DATA: &str = "<urn:d> <urn:p> <urn:e> .
<urn:a> <urn:p> <urn:b> <urn:g1> .
<urn:b> <urn:p> <urn:c> <urn:g2> .
<urn:x> <urn:q> <urn:y> <http://other/g3> .";

fn store() -> Graph {
    Graph::load_dataset(DATA, "nquads").unwrap()
}

fn traced<T>(f: impl FnOnce() -> T) -> (T, GraphReads) {
    let trace = ReadTrace::new(100);
    let answer = with_read_trace(&trace, f);
    (answer, trace.reads())
}

fn iri(s: &str) -> Term {
    NamedNode::new(s).unwrap().into()
}

/// The default graph as `-`, then the named graphs.
fn names(reads: &GraphReads) -> Vec<String> {
    let mut out: Vec<String> = reads
        .default_graph
        .then(|| "-".to_string())
        .into_iter()
        .collect();
    out.extend(
        reads
            .named
            .iter()
            .map(|t| t.to_string().trim_matches(['<', '>']).to_string()),
    );
    out
}

#[track_caller]
fn check(sparql: &str, want: &[&str]) {
    let store = store();
    let (answer, reads) = traced(|| query(&store, sparql));
    answer.unwrap();
    assert_eq!(names(&reads), want, "{sparql}");
    assert!(!reads.truncated);
}

#[test]
fn lists_the_graphs_that_patterns_read() {
    let all = ["http://other/g3", "urn:g1", "urn:g2"];
    check("SELECT * { ?s ?p ?o }", &["-"]);
    check("SELECT * { ?s <urn:p>+ ?o }", &["-"]);
    check("SELECT * { GRAPH <urn:g1> { ?s ?p ?o } }", &["urn:g1"]);
    check(
        "SELECT * { ?s ?p ?o GRAPH <urn:g2> { ?a ?b ?c } }",
        &["-", "urn:g2"],
    );
    check("SELECT * { GRAPH ?g { ?s ?p ?o } }", &all);
    check(
        "SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), 'urn:')) }",
        &["urn:g1", "urn:g2"],
    );
    check(
        "SELECT * { ?s ?p ?o FILTER NOT EXISTS { GRAPH <urn:g1> { ?s <urn:p> ?z } } }",
        &["-", "urn:g1"],
    );
    check(
        "SELECT * { { SELECT ?s { GRAPH <urn:g1> { ?s ?p ?o } } } }",
        &["urn:g1"],
    );
    // Nothing is read for data in the query itself, or for a graph that does not exist.
    check("SELECT * { VALUES ?x { 1 2 } }", &[]);
    check("SELECT * { BIND(1 AS ?x) }", &[]);
    check("SELECT * { GRAPH <urn:absent> { ?s ?p ?o } }", &[]);
}

#[test]
fn a_dataset_clause_replaces_the_default_graph() {
    check("SELECT * FROM <urn:g1> { ?s ?p ?o }", &["urn:g1"]);
    check(
        "SELECT * FROM <urn:g1> FROM NAMED <urn:g2> FROM NAMED <urn:absent> { ?s ?p ?o GRAPH ?g { ?a ?b ?c } }",
        &["urn:g1", "urn:g2"],
    );
}

#[test]
fn every_entry_point_is_traced() {
    let g = store();
    let q = "{ GRAPH <urn:g1> { ?s ?p ?o } }";
    let select = format!("SELECT * {q}");
    let mut stream = |_: String| ControlFlow::Continue(());
    let unlimited = QueryBudget::unlimited();
    for (what, reads) in [
        ("ask", traced(|| ask(&g, &format!("ASK {q}")).unwrap()).1),
        ("count", traced(|| count(&g, &select).unwrap()).1),
        (
            "construct",
            traced(|| construct(&g, &format!("CONSTRUCT {{ ?s ?p ?o }} {q}")).unwrap()).1,
        ),
        (
            "stream",
            traced(|| query_json_stream_with_budget(&g, &select, &unlimited, &mut stream).unwrap())
                .1,
        ),
    ] {
        assert_eq!(names(&reads), ["urn:g1"], "{what}");
    }
    // The description of a resource comes from the default graph.
    let (_, reads) = traced(|| describe(&g, &format!("DESCRIBE ?s {q}")).unwrap());
    assert_eq!(names(&reads), ["-", "urn:g1"]);
}

#[test]
fn a_view_hides_graphs_from_the_trace() {
    let g = store();
    let everything = "SELECT * { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } UNION { GRAPH <urn:g2> { ?s ?p ?o } } }";
    for (default, want) in [
        (DefaultGraphMode::StoreDefault, vec!["-", "urn:g1"]),
        (DefaultGraphMode::Empty, vec!["urn:g1"]),
    ] {
        let named = Arc::new([iri("urn:g1")].into_iter().collect());
        let view = DatasetView {
            base: &g,
            named,
            default,
        };
        // In either nesting order.
        let (_, inside) = traced(|| with_view(&view, || query(&g, everything).unwrap()));
        let (_, outside) = with_view(&view, || traced(|| query(&g, everything).unwrap()));
        assert_eq!(names(&inside), want);
        assert_eq!(names(&outside), want);
    }
}

#[test]
fn a_trace_ends_with_its_scope_and_nests() {
    let g = store();
    let outer = ReadTrace::new(100);
    let inner = with_read_trace(&outer, || {
        query(&g, "SELECT * { GRAPH <urn:g1> { ?s ?p ?o } }").unwrap();
        traced(|| query(&g, "SELECT * { GRAPH <urn:g2> { ?s ?p ?o } }").unwrap()).1
    });
    query(&g, "SELECT * { GRAPH ?g { ?s ?p ?o } }").unwrap();
    assert_eq!(names(&inner), ["urn:g2"]);
    assert_eq!(names(&outer.reads()), ["urn:g1"]);
}

#[test]
fn keeps_no_more_names_than_asked() {
    let g = store();
    let trace = ReadTrace::new(2);
    let run = |q: &str| with_read_trace(&trace, || query(&g, q).map(drop)).unwrap();
    run("SELECT * { GRAPH <urn:g1> { ?s ?p ?o } }");
    run("SELECT * { GRAPH <urn:g2> { ?s ?p ?o } }");
    run("SELECT * { GRAPH <urn:g1> { ?s ?p ?o } }");
    assert!(
        !trace.reads().truncated,
        "a name that is already kept does not count twice"
    );
    run("SELECT * { GRAPH ?g { ?s ?p ?o } }");
    let reads = trace.reads();
    assert_eq!(names(&reads), ["urn:g1", "urn:g2"]);
    assert!(reads.truncated);
}

/// Worker threads evaluate `EXISTS` over many rows. Each run of rows reads another graph, so the
/// graphs that the first thread happens to read are not enough.
#[test]
fn worker_threads_report_what_they_read() {
    const GRAPHS: usize = 32;
    // Above the engine's threshold for parallel expression evaluation.
    const ROWS: usize = GRAPHS * 1600;
    let mut data: String = (0..ROWS)
        .map(|i| format!("<urn:s{i:05}> <urn:n> \"{i}\" .\n"))
        .collect();
    let mut filter = String::from("false");
    // One row reads each graph, so no thread reads them all.
    for g in 0..GRAPHS {
        let row = g * ROWS / GRAPHS;
        data.push_str(&format!(
            "<urn:s{row:05}> <urn:in> <urn:x> <urn:g{g:02}> .\n"
        ));
        filter.push_str(&format!(
            " || (?s = <urn:s{row:05}> && EXISTS {{ GRAPH <urn:g{g:02}> {{ ?s <urn:in> ?x }} }})"
        ));
    }
    let g = Graph::load_dataset(&data, "nquads").unwrap();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    let q = format!("SELECT ?s {{ ?s <urn:n> ?n FILTER({filter}) }}");
    let (answer, reads) = pool.install(|| traced(|| query(&g, &q).unwrap()));
    assert_eq!(answer.len(), GRAPHS);
    let mut want = vec!["-".to_string()];
    want.extend((0..GRAPHS).map(|g| format!("urn:g{g:02}")));
    assert_eq!(names(&reads), want);
}

/// Removing every graph that the trace does not list must not change the answer.
#[test]
fn unlisted_graphs_do_not_influence_the_answer() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut dropped = 0;
    for case in 0..600 {
        let quads: Vec<(Option<usize>, String)> = (0..24)
            .map(|_| {
                let triple = format!(
                    "<urn:n{}> <urn:p{}> <urn:n{}>",
                    rng.below(4),
                    rng.below(2),
                    rng.below(4)
                );
                (rng.below(5).checked_sub(1), triple)
            })
            .collect();
        let load = |keep: &dyn Fn(Option<usize>) -> bool| {
            let lines: String = quads
                .iter()
                .filter(|(g, _)| keep(*g))
                .map(|(g, t)| match g {
                    Some(g) => format!("{t} <urn:g{g}> .\n"),
                    None => format!("{t} .\n"),
                })
                .collect();
            Graph::load_dataset(&lines, "nquads").unwrap()
        };
        let clause = match rng.below(6) {
            0 => format!(
                "FROM <urn:g{}> FROM NAMED <urn:g{}>",
                rng.below(4),
                rng.below(4)
            ),
            _ => String::new(),
        };
        let sparql = format!("SELECT * {clause} {{ {} }}", rng.pattern(3, false));
        let (full, reads) = traced(|| query(&load(&|_| true), &sparql).unwrap());
        let listed = |g: Option<usize>| match g {
            Some(g) => reads.named.contains(&iri(&format!("urn:g{g}"))),
            None => reads.default_graph,
        };
        dropped += (0..5).filter(|g: &usize| !listed(g.checked_sub(1))).count();
        let reduced = query(&load(&listed), &sparql).unwrap();
        assert_eq!(
            bag(&full),
            bag(&reduced),
            "case {case}: {sparql}\nreads {reads:?}"
        );
    }
    assert!(dropped > 600, "the cases must leave graphs out: {dropped}");
}

fn bag(r: &QueryResult) -> Vec<String> {
    let mut order: Vec<usize> = (0..r.vars.len()).collect();
    order.sort_by_key(|&i| r.vars[i].as_str().to_string());
    let mut rows: Vec<String> = r
        .rows
        .iter()
        .map(|row| {
            order
                .iter()
                .filter_map(|&i| row[i].as_ref().map(|t| format!("{}={t} ", r.vars[i])))
                .collect()
        })
        .collect();
    rows.sort();
    rows
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n) as usize
    }

    fn triple(&mut self) -> String {
        let predicate = ["<urn:p0>", "<urn:p1>", "?p", "<urn:p0>+", "<urn:p1>*"][self.below(5)];
        format!("?v{} {predicate} ?v{} .", self.below(3), self.below(3))
    }

    fn pattern(&mut self, depth: usize, in_graph: bool) -> String {
        if depth == 0 {
            return self.triple();
        }
        let d = depth - 1;
        match self.below(9) {
            0 | 1 => self.triple(),
            2 | 3 if !in_graph => {
                let name = match self.below(3) {
                    0 => "?g".to_string(),
                    _ => format!("<urn:g{}>", self.below(5)),
                };
                format!("GRAPH {name} {{ {} }}", self.pattern(d, true))
            }
            4 => format!(
                "{{ {} }} UNION {{ {} }}",
                self.pattern(d, in_graph),
                self.pattern(d, in_graph)
            ),
            5 => format!(
                "{} OPTIONAL {{ {} }}",
                self.pattern(d, in_graph),
                self.pattern(d, in_graph)
            ),
            6 => format!(
                "{} MINUS {{ {} }}",
                self.pattern(d, in_graph),
                self.pattern(d, in_graph)
            ),
            7 => format!(
                "{} FILTER EXISTS {{ {} }}",
                self.triple(),
                self.pattern(d, in_graph)
            ),
            _ => format!(
                "{} {}",
                self.pattern(d, in_graph),
                self.pattern(d, in_graph)
            ),
        }
    }
}

#[cfg(feature = "window-functions")]
#[test]
fn a_window_reads_what_is_below_it() {
    for (group, want) in [
        ("?s ?p ?o", vec!["-"]),
        ("GRAPH <urn:g1> { ?s ?p ?o }", vec!["urn:g1"]),
    ] {
        let q = format!("SELECT ?s (ROW_NUMBER() OVER (ORDER BY ?s) AS ?n) {{ {group} }}");
        let store = store();
        let (answer, reads) = traced(|| sparq_engine::query_over(&store, &q));
        answer.unwrap();
        assert_eq!(names(&reads), want, "{q}");
    }
}
