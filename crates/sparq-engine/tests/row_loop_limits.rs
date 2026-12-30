//! A loop that evaluates an expression for each row must notice a cancellation or a deadline after
//! a bounded number of rows. The tests count evaluations, so they do not depend on speed.
#![cfg(feature = "parallel")]

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::{query_with_budget, query_with_functions_and_budget, FunctionRegistry, QueryBudget};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const THREADS: usize = 4;
/// Rows that one thread may still evaluate after the query must stop.
const ROWS_PER_CHECK: usize = 256;
/// The evaluation in which the query must stop.
const TRIGGER: usize = 100;
/// Below and above the threshold for parallel evaluation.
const SIZES: [usize; 2] = [5_000, 50_100];

fn graph(rows: usize) -> Graph {
    let mut nt = "<http://e/t> <http://e/one> \"x\" .\n".to_owned();
    for i in 0..rows {
        nt += &format!("<http://e/s{i}> <http://e/p> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
    }
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// `f` returns its first argument. Each query calls it once for each row of `<http://e/p>`.
const QUERIES: &[(&str, &str)] = &[
    ("filter", "SELECT ?s { ?s <http://e/p> ?o FILTER(<http://e/f>(?o) < 0) }"),
    ("bind", "SELECT ?x { ?s <http://e/p> ?o BIND(<http://e/f>(?o) AS ?x) }"),
    ("order", "SELECT ?s { ?s <http://e/p> ?o } ORDER BY (<http://e/f>(?o))"),
    ("top", "SELECT ?s { ?s <http://e/p> ?o } ORDER BY (<http://e/f>(?o)) LIMIT 3"),
    ("sum", "SELECT (SUM(<http://e/f>(?o)) AS ?n) { ?s <http://e/p> ?o }"),
    ("count distinct", "SELECT (COUNT(DISTINCT <http://e/f>(?o)) AS ?n) { ?s <http://e/p> ?o }"),
    ("multiplicity", "SELECT (SUM(<http://e/f>(?o) * MULTIPLICITY()) AS ?n) { ?s <http://e/p> ?o }"),
    ("group", "SELECT ?s (MAX(<http://e/f>(?o)) AS ?n) { ?s <http://e/p> ?o } GROUP BY ?s"),
    (
        "optional",
        "SELECT ?s { ?t <http://e/one> ?q OPTIONAL { ?s <http://e/p> ?o FILTER(<http://e/f>(?o) < 0 && ?q = \"x\") } }",
    ),
    (
        "not exists",
        "SELECT ?t { ?t <http://e/one> ?q FILTER NOT EXISTS { ?s <http://e/p> ?o FILTER(<http://e/f>(?o) < 0 && ?q != ?o) } }",
    ),
];

/// Runs `query` with an `f` that calls `stop` in its [`TRIGGER`]th evaluation. Returns the error
/// and the evaluations that began once `stopped` was true.
fn run(
    graph: &Graph,
    query: &str,
    budget: &QueryBudget,
    stop: impl Fn() + Send + Sync + 'static,
    stopped: impl Fn() -> bool + Send + Sync + 'static,
) -> (String, usize) {
    let late = Arc::new(AtomicUsize::new(0));
    let (calls, counted) = (AtomicUsize::new(0), late.clone());
    let mut functions = FunctionRegistry::new();
    functions.register("http://e/f", move |args: &[Term]| {
        if stopped() {
            counted.fetch_add(1, Ordering::Relaxed);
        } else if calls.fetch_add(1, Ordering::Relaxed) + 1 == TRIGGER {
            stop();
        }
        Ok(args.first().cloned().unwrap_or_else(|| Literal::from(0).into()))
    });
    let result = query_with_functions_and_budget(graph, query, &functions, budget);
    (result.unwrap_err(), late.load(Ordering::Relaxed))
}

#[test]
fn cancellation_stops_each_row_loop() {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS).build().unwrap();
    for rows in SIZES {
        let graph = graph(rows);
        for (name, query) in QUERIES {
            let flag = Arc::new(AtomicBool::new(false));
            let budget = QueryBudget::cancelled_by(flag.clone());
            let (set, get) = (flag.clone(), flag);
            let stop = move || set.store(true, Ordering::SeqCst);
            let stopped = move || get.load(Ordering::SeqCst);
            let (error, late) = pool.install(|| run(&graph, query, &budget, stop, stopped));
            assert_eq!(error, "query budget exceeded (cancelled)", "{name}, {rows} rows");
            assert!(late <= THREADS * ROWS_PER_CHECK, "{name}, {rows} rows: {late} late evaluations");
        }
    }
}

#[test]
fn a_deadline_stops_each_serial_row_loop() {
    let graph = graph(SIZES[0]);
    for (name, query) in QUERIES {
        let deadline = Instant::now() + Duration::from_millis(300);
        let budget = QueryBudget { deadline: Some(deadline), ..QueryBudget::unlimited() };
        let stop = move || std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        let (error, late) = run(&graph, query, &budget, stop, move || Instant::now() >= deadline);
        assert_eq!(error, "query budget exceeded (timeout)", "{name}");
        assert!(late <= ROWS_PER_CHECK, "{name}: {late} late evaluations");
    }
}

/// A row whose expression is very large is not worth one row, but many.
#[test]
fn a_large_expression_counts_as_work() {
    let items = |item: &str| vec![item; 16_000].join(",");
    let f = "<http://e/f>(?o)";
    let mut tree = vec![format!("{f} < 0")];
    tree.extend((1..8_192).map(|i| format!("?o = -{i}")));
    while tree.len() > 1 {
        tree = tree.chunks(2).map(|pair| format!("({})", pair.join("||"))).collect();
    }
    let tree = &tree[0];
    let queries = [
        format!("SELECT ?s {{ ?s <http://e/p> ?o FILTER(<http://e/f>(?o) IN ({})) }}", items("-1")),
        format!("SELECT ?x {{ ?s <http://e/p> ?o BIND(COALESCE({}, <http://e/f>(?o)) AS ?x) }}", items("?u")),
        format!("SELECT ?s {{ ?s <http://e/p> ?o FILTER({tree}) }}"),
        format!("SELECT ?x {{ ?s <http://e/p> ?o BIND({tree} AS ?x) }}"),
        format!("SELECT ?s {{ ?s <http://e/p> ?o }} ORDER BY ({tree})"),
        format!("SELECT (SUM({tree}) AS ?n) {{ ?s <http://e/p> ?o }}"),
        format!("SELECT ?s {{ ?t <http://e/one> ?q OPTIONAL {{ ?s <http://e/p> ?o FILTER({tree}) }} }}"),
        format!("SELECT ?t {{ ?t <http://e/one> ?q FILTER NOT EXISTS {{ ?s <http://e/p> ?o FILTER(({tree}) && ?q != ?o) }} }}"),
        // Short patterns that take long to compile.
        format!("SELECT ?s {{ ?s <http://e/p> ?o FILTER(REGEX(\"x\", CONCAT(\"(a{{50}}){{9}}|\", STR({f})))) }}"),
        format!("SELECT ?s {{ ?s <http://e/p> ?o BIND(REPLACE(\"x\", CONCAT(\"(a{{50}}){{9}}|b\", STR({f})), \"\") AS ?x) }}"),
        format!("SELECT ?x {{ ?s <http://e/p> ?o BIND(CONCAT(<http://e/f>(STR(?o)),{}) AS ?x) }}", items("\"\"")),
    ];
    let pool = rayon::ThreadPoolBuilder::new().num_threads(THREADS).build().unwrap();
    let graph = graph(SIZES[0]);
    for query in queries {
        let flag = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget::cancelled_by(flag.clone());
        let (set, seen) = (flag.clone(), flag);
        let (error, late) = pool.install(|| {
            run(&graph, &query, &budget, move || set.store(true, Ordering::Relaxed), move || seen.load(Ordering::Relaxed))
        });
        assert!(error.contains("cancelled"), "{error}");
        assert!(late <= 2 * THREADS, "{late}: {}", &query[..60]);
    }
}

/// Nor is a very wide row.
#[test]
fn wide_rows_count_as_work() {
    let wide = (0..50_000).map(|i| format!("?u{i}")).collect::<Vec<_>>().join(" ");
    let graph = graph(SIZES[0]);
    for query in [
        format!("SELECT {wide} {{ ?s <http://e/p> ?o }}"),
        format!("SELECT DISTINCT ?s {wide} {{ ?s <http://e/p> ?o }}"),
        format!("SELECT (COUNT(*) AS ?n) {{ ?s <http://e/p> ?o }} GROUP BY ?s {wide}"),
        format!("SELECT (COUNT(DISTINCT *) AS ?n) {{ {{ SELECT ?s {wide} {{ ?s <http://e/p> ?o }} }} }}"),
    ] {
        let start = Instant::now();
        let limit = Duration::from_millis(100);
        let budget = QueryBudget { deadline: Some(start + limit), ..QueryBudget::unlimited() };
        let error = query_with_budget(&graph, &query, &budget).unwrap_err();
        assert_eq!(error, "query budget exceeded (timeout)");
        // Unoptimised code gets a wide margin. Without the count each takes many times this.
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}: {}", start.elapsed(), &query[..60]);
    }
}

/// Sort keys and aggregate arguments that are evaluated in blocks count like any other.
#[test]
fn large_computed_keys_and_arguments_count_as_work() {
    let text = format!("CONCAT(STR(?o), {})", vec!["\"\""; 60_000].join(","));
    for rows in SIZES {
        let graph = graph(rows);
        for query in [
            format!("SELECT ?s {{ ?s <http://e/p> ?o }} ORDER BY {text}"),
            format!("SELECT (MAX({text}) AS ?n) {{ ?s <http://e/p> ?o }}"),
            format!("SELECT (COUNT(DISTINCT {text}) AS ?n) {{ ?s <http://e/p> ?o }}"),
        ] {
            let start = Instant::now();
            let limit = Duration::from_millis(500);
            let budget = QueryBudget { deadline: Some(start + limit), ..QueryBudget::unlimited() };
            let error = query_with_budget(&graph, &query, &budget).unwrap_err();
            assert_eq!(error, "query budget exceeded (timeout)");
            assert!(start.elapsed() < Duration::from_secs(3), "{:?}: {}", start.elapsed(), &query[..60]);
        }
    }
}

/// The rows of all graphs count together, also when a FILTER selects the graphs by a prefix.
#[test]
fn rows_of_many_graphs_count_together() {
    let mut nq = String::new();
    for i in 0..5_000 {
        nq += &format!("<http://e/s{i}> <http://e/p> \"{i}\" <http://e/g{}> .\n", i / 100);
    }
    let graph = Graph::load_dataset(&nq, "nquads").unwrap();
    let small = [
        QueryBudget { max_rows: Some(1_000), ..QueryBudget::unlimited() },
        QueryBudget { max_bytes: Some(20_000), ..QueryBudget::unlimited() },
    ];
    let enough = QueryBudget { max_rows: Some(5_000), ..QueryBudget::unlimited() };
    // It reads the graph too, so no graph can test it alone.
    const ONE: &str = "CONCAT(STR(?g), ?o) = \"http://e/g01\"";
    for filter in [ONE, &format!("STRSTARTS(STR(?g), \"\") && {ONE}"), &format!("STRSTARTS(STR(?g), \"http://e/\") && {ONE}")] {
        let query = format!("SELECT * {{ GRAPH ?g {{ ?s <http://e/p> ?o }} FILTER({filter}) }}");
        for budget in &small {
            let error = query_with_budget(&graph, &query, budget).expect_err(filter);
            assert!(error.contains("max-"), "{filter}: {error}");
        }
        assert_eq!(query_with_budget(&graph, &query, &enough).unwrap().rows.len(), 1, "{filter}");
    }
    // One graph within the limit is not charged for the others.
    let query = "SELECT * { GRAPH ?g { ?s <http://e/p> ?o } FILTER(STRSTARTS(STR(?g), \"http://e/g7\")) }";
    assert_eq!(query_with_budget(&graph, query, &small[0]).unwrap().rows.len(), 100);
}

/// Every subject reaches every other one through one hub: few triples, and hundreds of millions
/// of pairs.
#[test]
fn a_path_through_a_hub_stops_at_the_limits() {
    let nt: String = (0..20_000).map(|i| format!("<http://e/s{i}> <http://e/p> <http://e/hub> .\n")).collect();
    let graph = Graph::load_str(&nt, "ntriples").unwrap();
    let hop = "(<http://e/p>/^<http://e/p>)";
    for path in [format!("{hop}+"), format!("{hop}*"), format!("{hop}?"), format!("({hop}/{hop})+"), format!("{hop}|{hop}+")] {
        for (from, to) in [("?x", "?y"), ("?x", "?x"), ("<http://e/s0>", "?y")] {
            let start = Instant::now();
            let budget = QueryBudget { deadline: Some(start + Duration::from_millis(200)), ..QueryBudget::unlimited() };
            let error = query_with_budget(&graph, &format!("SELECT * {{ {from} {path} {to} }}"), &budget);
            let took = start.elapsed();
            assert!(took < Duration::from_secs(5), "{from} {path} {to}: {took:?}");
            // Without a bound end, no computer finds them all in time.
            if from == "?x" && to == "?y" {
                assert_eq!(error.unwrap_err(), "query budget exceeded (timeout)", "{path}");
            }
        }
        let budget = QueryBudget { max_rows: Some(100_000), ..QueryBudget::unlimited() };
        let error = query_with_budget(&graph, &format!("SELECT * {{ ?x {path} ?y }}"), &budget).unwrap_err();
        assert_eq!(error, "query budget exceeded (max-rows)", "{path}");
    }
}
