//! In-process server and result-writing trends for ci-bench.
mod check;
mod corpus;
mod writing;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{Request, StatusCode};
use oxrdf::{Literal, Term, Variable};
use sparq_engine::QueryResult;
use sparq_server::{router, AppState};
use std::time::{Duration, Instant};
use tower::ServiceExt;

const TRIPLES: usize = 40_000;
const REQUESTS: usize = 256;
const COUNT: &str = "SELECT (COUNT(*) AS ?total) WHERE { ?s ?p ?o }";

fn median(mut sample: impl FnMut() -> Duration) -> Duration {
    sample();
    let mut times: [_; 5] = std::array::from_fn(|_| sample());
    times.sort_unstable();
    times[2]
}

fn count_answer() -> QueryResult {
    QueryResult {
        vars: vec![Variable::new("total").unwrap()],
        rows: vec![vec![Some(Term::Literal(Literal::from(TRIPLES as i64)))]],
    }
}

fn count_series(graph: sparq_core::Graph) -> f64 {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let app = runtime.block_on(async { router(AppState::new(graph)) });
    let expected = count_answer();
    let elapsed = median(|| {
        let mut replies = Vec::with_capacity(REQUESTS);
        let start = Instant::now();
        runtime.block_on(async {
            for _ in 0..REQUESTS {
                let request = Request::post("/sparql")
                    .header("Content-Type", "application/sparql-query")
                    .header("Accept", "application/sparql-results+json")
                    .body(Body::from(COUNT))
                    .unwrap();
                let response = app.clone().oneshot(request).await.unwrap();
                let status = response.status();
                let body = to_bytes(response.into_body(), 4096).await.unwrap();
                replies.push((status, body));
            }
        });
        let elapsed = start.elapsed();
        check_replies(&expected, &replies);
        elapsed
    });
    elapsed.as_secs_f64() * 1e6 / REQUESTS as f64
}

fn check_replies(expected: &QueryResult, replies: &[(StatusCode, Bytes)]) {
    assert_eq!(replies.len(), REQUESTS);
    for (status, body) in replies {
        assert_eq!(*status, StatusCode::OK, "COUNT status");
        check::select(expected, sparesults::QueryResultsFormat::Json, body).expect("COUNT answer");
    }
}

fn main() {
    writing::run();
    let (graph, _) = corpus::build_corpus(TRIPLES);
    println!(
        "server_count_us_per_request\tus/request\t{}",
        count_series(graph)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_series_reads_real_documents_and_router_replies() {
        main();
    }

    #[test]
    #[should_panic(expected = "COUNT answer")]
    fn wrong_count_from_the_real_router_aborts_measurement() {
        let (graph, _) = corpus::build_corpus(4);
        count_series(graph);
    }

    fn reply(count: u64) -> (StatusCode, Bytes) {
        let doc = serde_json::json!({
            "head": {"vars": ["total"]},
            "results": {"bindings": [{"total": {
                "type": "literal", "value": count.to_string(),
                "datatype": "http://www.w3.org/2001/XMLSchema#integer"
            }}]}
        });
        (StatusCode::OK, doc.to_string().into())
    }

    #[test]
    fn accepts_a_full_batch_of_correct_counts() {
        check_replies(&count_answer(), &vec![reply(40_000); 256]);
    }

    #[test]
    #[should_panic(expected = "COUNT status")]
    fn rejects_an_error_even_with_the_right_body() {
        let mut replies = vec![reply(40_000); 256];
        replies[1].0 = StatusCode::SERVICE_UNAVAILABLE;
        check_replies(&count_answer(), &replies);
    }

    #[test]
    #[should_panic(expected = "COUNT answer")]
    fn wrong_last_count_aborts_the_batch() {
        let mut replies = vec![reply(40_000); 256];
        replies[255] = reply(40_001);
        check_replies(&count_answer(), &replies);
    }
}
