//! SELECT JSON streaming must make progress when the Rayon pool is busy.
#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]

use sparq_core::Graph;
use sparq_engine::{query_json, query_json_stream_with_budget, QueryBudget};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Once};
use std::time::{Duration, Instant};

fn single_worker_pool() {
    // This integration-test process owns its global pool; unit tests cannot share it.
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build_global()
            .unwrap();
    });
}

fn occupy_worker() -> mpsc::Sender<()> {
    let (occupied_tx, occupied_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    rayon::spawn(move || {
        occupied_tx.send(()).unwrap();
        // Deadlock watchdog. If a request needs this worker to finish, the
        // receiver will be gone before the caller can send the release.
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
    });
    occupied_rx.recv().unwrap();
    release_tx
}

#[test]
fn expired_json_does_not_wait_for_busy_rayon_pool() {
    single_worker_pool();
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..60_000 {
        ttl.push_str(&format!("ex:s{i} ex:p \"value-{i}\" .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "SELECT * WHERE { ?s ?p ?o }";
    assert_eq!(
        query_json(&graph, query).unwrap().matches("\"s\":").count(),
        60_000
    );

    let release = occupy_worker();
    let budget = QueryBudget {
        deadline: Some(Instant::now() - Duration::from_millis(1)),
        ..QueryBudget::unlimited()
    };
    let mut emitted = 0;
    let result = query_json_stream_with_budget(&graph, query, &budget, |_| {
        emitted += 1;
        ControlFlow::Continue(())
    });
    release
        .send(())
        .expect("expired request waited for unrelated Rayon work");
    assert_eq!(result.unwrap_err(), "query budget exceeded (timeout)");
    assert_eq!(
        emitted, 0,
        "an expired request must not emit even a JSON header"
    );
}

fn multi_batch_query() -> String {
    let values = (0..257).map(|i| format!(" {i}")).collect::<String>();
    format!("SELECT ?x ?y WHERE {{ VALUES ?x {{ {values} }} VALUES ?y {{ {values} }} }}")
}

#[test]
fn live_json_finishes_while_the_pool_is_busy_between_batches() {
    single_worker_pool();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = multi_batch_query();
    let expected =
        sparq_engine::json::to_sparql_json(&sparq_engine::query(&graph, &query).unwrap());
    let budget = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(5)),
        ..QueryBudget::unlimited()
    };
    let mut release = None;
    let mut emitted = 0;
    let mut body = String::new();
    let result = query_json_stream_with_budget(&graph, &query, &budget, |chunk| {
        body.push_str(&chunk);
        emitted += 1;
        if emitted == 2 {
            // Hold the worker until the entire document has been delivered.
            release = Some(occupy_worker());
        }
        ControlFlow::Continue(())
    });
    release
        .unwrap()
        .send(())
        .expect("stream waited for the pool to resume");
    result.unwrap();
    assert!(emitted > 2);
    assert!(
        body == expected,
        "stream changed the JSON bytes or row order"
    );
}

#[test]
fn cancelled_json_does_not_queue_another_batch() {
    single_worker_pool();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = multi_batch_query();
    let cancel = Arc::new(AtomicBool::new(false));
    let budget = QueryBudget::cancelled_by(cancel.clone());
    let mut release = None;
    let mut emitted = 0;
    let result = query_json_stream_with_budget(&graph, &query, &budget, |_| {
        emitted += 1;
        // With one worker each batch emits two full fragments. Cancel from
        // the caller thread while the pool is busy with unrelated work.
        if emitted == 2 {
            release = Some(occupy_worker());
            cancel.store(true, Ordering::Relaxed);
        }
        ControlFlow::Continue(())
    });
    release
        .unwrap()
        .send(())
        .expect("cancelled request queued another batch");
    assert_eq!(result.unwrap_err(), "query budget exceeded (cancelled)");
    assert_eq!(emitted, 2);
}
