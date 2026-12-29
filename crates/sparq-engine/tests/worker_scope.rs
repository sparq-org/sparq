//! A query over enough rows evaluates its expressions on Rayon workers. Its limits and settings
//! must hold there as they do on the calling thread.
#![cfg(feature = "parallel")]

use oxrdf::Literal;
use sparq_core::Graph;
use sparq_engine::{
    query_prepared_with_budget_detailed, with_functions, BudgetExceeded, FunctionRegistry,
    PreparedQuery, QueryBudget, QueryFailure, QueryResult,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Above the engine's threshold for parallel expression evaluation.
const ROWS: usize = 50_100;

fn graph(extra: &str) -> Graph {
    let mut nt = extra.to_owned();
    for i in 0..ROWS {
        nt += &format!("<http://e/s{i}> <http://e/p> \"{i}\" .\n");
    }
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// `EXISTS { body }` in every place that evaluates it for each row, on workers.
fn placements(body: &str) -> Vec<(&'static str, String)> {
    let exists = format!("EXISTS {{ {body} }}");
    vec![
        ("filter", format!("SELECT ?s {{ ?s <http://e/p> ?o FILTER(STRLEN(?o) > 0 && {exists}) }}")),
        ("bind", format!("SELECT ?s ?b {{ ?s <http://e/p> ?o BIND({exists} AS ?b) }}")),
        ("order", format!("SELECT ?s {{ ?s <http://e/p> ?o }} ORDER BY ({exists})")),
        ("top", format!("SELECT ?s {{ ?s <http://e/p> ?o }} ORDER BY ({exists}) LIMIT 5")),
        ("group", format!("SELECT ?s (SUM(IF({exists}, 1, 0)) AS ?n) {{ ?s <http://e/p> ?o }} GROUP BY ?s")),
        (
            "optional",
            format!("SELECT ?s {{ ?s <http://e/p> ?o OPTIONAL {{ ?t <http://e/one> ?q FILTER(?q != ?o && {exists}) }} }}"),
        ),
        (
            "minus",
            format!("SELECT ?s {{ ?s <http://e/p> ?o FILTER NOT EXISTS {{ ?t <http://e/one> ?q FILTER(?q != ?o && {exists}) }} }}"),
        ),
    ]
}

/// A body whose evaluation, once per row, takes far longer than the deadlines below.
const SLOW: &str = "?a <http://e/q> ?x . ?b <http://e/q> ?y . ?c <http://e/q> ?z FILTER(?x + ?y + ?z + STRLEN(?o) < 0)";

fn slow_graph() -> Graph {
    let integer = "<http://www.w3.org/2001/XMLSchema#integer>";
    let numbers: String = (0..60)
        .map(|i| format!("<http://e/q{i}> <http://e/q> \"{i}\"^^{integer} .\n"))
        .collect();
    graph(&(numbers + "<http://e/t> <http://e/one> \"x\" .\n"))
}

fn run(graph: &Graph, query: &str, budget: &QueryBudget) -> Result<QueryResult, QueryFailure> {
    query_prepared_with_budget_detailed(graph, &PreparedQuery::parse(query).unwrap(), budget)
}

#[test]
fn a_deadline_ends_work_on_every_thread() {
    let graph = slow_graph();
    for (place, query) in placements(SLOW) {
        let start = Instant::now();
        let budget = QueryBudget {
            deadline: Some(start + Duration::from_millis(300)),
            ..QueryBudget::unlimited()
        };
        let result = run(&graph, &query, &budget);
        assert_eq!(
            result.unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Deadline),
            "{place}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{place}: {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn a_cancellation_ends_work_on_every_thread() {
    let graph = slow_graph();
    for (place, query) in placements(SLOW) {
        let cancel = Arc::new(AtomicBool::new(false));
        let budget = QueryBudget {
            cancel: Some(cancel.clone()),
            ..QueryBudget::unlimited()
        };
        let start = Instant::now();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::Relaxed);
        });
        let result = run(&graph, &query, &budget);
        stopper.join().unwrap();
        assert_eq!(
            result.unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Cancelled),
            "{place}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{place}: {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn a_row_limit_holds_on_every_thread() {
    // The three patterns make 216,000 rows for each outer row.
    let graph = slow_graph();
    let budget = QueryBudget {
        max_rows: Some(100_000),
        ..QueryBudget::unlimited()
    };
    for (place, query) in placements(SLOW) {
        let result = run(&graph, &query, &budget);
        assert_eq!(
            result.unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Rows),
            "{place}"
        );
    }
}

/// Computed terms add up over the query, however its rows are shared out.
#[test]
fn a_byte_limit_counts_what_all_threads_add() {
    let graph = graph("");
    let query = "SELECT ?s { ?s <http://e/p> ?o FILTER EXISTS { BIND(CONCAT(?o, STR(?s)) AS ?k) FILTER(STRLEN(?k) > 1) } }";
    // Each row computes a term of over 10 bytes. The rows alone take far less than the limit.
    let budget = |bytes| QueryBudget {
        max_bytes: Some(bytes),
        ..QueryBudget::unlimited()
    };
    for threads in [1, 2, 7] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let result = pool.install(|| run(&graph, query, &budget(ROWS * 2 * 4 + ROWS * 5)));
        assert_eq!(
            result.unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Bytes),
            "{threads} threads"
        );
        let result = pool.install(|| run(&graph, query, &budget(ROWS * 1000)));
        assert_eq!(result.unwrap().rows.len(), ROWS, "{threads} threads");
    }
}

/// A thread that waits inside one query may take over rows of another.
#[test]
fn queries_that_share_threads_keep_their_own_state() {
    let graph = graph("<http://e/t> <http://e/one> \"x\" .\n");
    // Some rows start a loop of their own, whose end the worker waits for.
    let nested = |inner: &str| {
        format!(
            "SELECT ?s ?b {{ ?s <http://e/p> ?o
               BIND(IF(REGEX(?o, \"^[0-9]*7777$\"),
                       EXISTS {{ ?n <http://e/p> ?m FILTER(IF(REGEX(?m, \"^[0-9]*77$\"), {inner}, STRLEN(?o) < 0)) }},
                       true) AS ?b) }}"
        )
    };
    let mine = |tag: &'static str| {
        let mut functions = FunctionRegistry::new();
        functions.register("http://e/tag", move |_| {
            Ok(Literal::new_simple_literal(tag).into())
        });
        functions
    };
    std::thread::scope(|scope| {
        for tag in ["a", "b", "c"] {
            let (graph, query) = (&graph, nested(&format!("<http://e/tag>() = \"{tag}\"")));
            scope.spawn(move || {
                let functions = mine(tag);
                for _ in 0..2 {
                    let result = with_functions(&functions, || {
                        run(graph, &query, &QueryBudget::unlimited())
                    });
                    let result = result.unwrap();
                    let yes = Some(Literal::from(true).into());
                    assert!(result.rows.iter().all(|row| row[1] == yes), "{tag}");
                }
            });
        }
        let (graph, query) = (&graph, nested("<http://e/tag>() = \"a\""));
        scope.spawn(move || {
            for _ in 0..2 {
                let result = run(graph, &query, &QueryBudget::unlimited());
                assert!(
                    matches!(result, Err(QueryFailure::Evaluation(_))),
                    "the function is not registered here"
                );
            }
        });
    });
}

/// Every worker refuses a host for the reason that the installed policy gives. The default policy,
/// which a worker without the installed one would apply, also refuses this address, but because it
/// is private. A public host would be reached.
#[cfg(feature = "service")]
#[test]
fn a_strict_service_allowlist_holds_on_every_thread() {
    let graph = graph("<http://e/t> <http://e/one> \"x\" .\n");
    let service = "SERVICE <http://127.0.0.1:9/x> { ?s ?p ?q }";
    let mut queries = placements(service);
    queries.push((
        "direct",
        format!("SELECT ?s {{ ?s <http://e/p> ?o OPTIONAL {{ {service} FILTER(?q > 3) }} }}"),
    ));
    queries.push((
        "lone",
        format!("SELECT (COUNT(*) AS ?n) {{ ?s <http://e/p> ?o FILTER EXISTS {{ {service} }} }}"),
    ));
    for (place, query) in queries {
        let error = sparq_engine::with_service_egress_policy(true, [], || {
            run(&graph, &query, &QueryBudget::unlimited()).unwrap_err()
        });
        let QueryFailure::Evaluation(error) = error else {
            panic!("{place}: {error:?}")
        };
        assert!(
            error.contains("not on the SERVICE allowlist"),
            "{place}: {error}"
        );
    }
}

/// The cap on the endpoints of one `SERVICE ?variable` holds on workers. Nothing is contacted.
#[cfg(feature = "service")]
#[test]
fn a_remote_request_cap_holds_on_every_thread() {
    let graph = graph("<http://e/t> <http://e/one> \"x\" .\n");
    let endpoints =
        "VALUES ?e { <http://127.0.0.1:9/a> <http://127.0.0.1:9/b> <http://127.0.0.1:9/c> }";
    let query = format!(
        "SELECT ?s {{ ?s <http://e/p> ?o FILTER EXISTS {{ {endpoints} ?t <http://e/one> ?k SERVICE ?e {{ ?t ?p ?v }} }} }}"
    );
    let result = sparq_engine::with_service_egress_policy(true, ["127.0.0.1:9".to_owned()], || {
        sparq_engine::with_service_remote_request_cap(2, || {
            run(&graph, &query, &QueryBudget::unlimited())
        })
    });
    assert!(
        format!("{result:?}").contains(sparq_engine::SERVICE_REMOTE_CAP_MARKER),
        "{result:?}"
    );
}
