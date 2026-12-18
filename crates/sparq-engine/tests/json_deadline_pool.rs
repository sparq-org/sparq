//! SELECT JSON must make progress when the Rayon pool is busy.
#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]

use sparq_core::Graph;
use sparq_engine::{
    query_json, query_json_stream_with_budget, query_json_with_budget, QueryBudget,
};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

// Only one test at a time may submit jobs to this process's single worker.
static POOL: LazyLock<Mutex<()>> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build_global()
        .unwrap();
    Mutex::new(())
});

fn occupy_worker_after(jobs: usize) -> mpsc::SyncSender<()> {
    let (occupied_tx, occupied_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::sync_channel(0);
    rayon::spawn(move || {
        occupied_tx.send(()).unwrap();
        // Each yield executes one submission, including all its nested work.
        // This lets us occupy the worker immediately after the first fan-out.
        for _ in 0..jobs {
            let until = Instant::now() + Duration::from_secs(10);
            while rayon::yield_now() == Some(rayon::Yield::Idle) {
                if Instant::now() >= until {
                    return;
                }
                std::thread::yield_now();
            }
        }
        // Deadlock watchdog. If a request needs this worker to finish, the
        // receiver will be gone before the caller can send the release.
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
    });
    occupied_rx.recv().unwrap();
    release_tx
}

#[test]
fn expired_json_does_not_wait_for_busy_rayon_pool() {
    let _pool = POOL.lock().unwrap();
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

    let release = occupy_worker_after(0);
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

fn materialised_query() -> String {
    let values = (0..257).map(|i| format!(" {i}")).collect::<String>();
    format!("SELECT ?x ?y WHERE {{ VALUES ?x {{ {values} }} VALUES ?y {{ {values} }} }}")
}

fn live_budget() -> QueryBudget {
    QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(5)),
        ..QueryBudget::unlimited()
    }
}

#[test]
fn buffered_json_finishes_with_one_rayon_submission() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = materialised_query();
    let expected =
        sparq_engine::json::to_sparql_json(&sparq_engine::query(&graph, &query).unwrap());

    let release = occupy_worker_after(1);
    let result = query_json_with_budget(&graph, &query, &live_budget());
    release
        .send(())
        .expect("buffered request waited for another Rayon submission");
    assert!(result.unwrap() == expected, "buffered output changed");
}

#[test]
fn live_json_finishes_while_the_pool_is_busy_during_delivery() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = materialised_query();
    let expected =
        sparq_engine::json::to_sparql_json(&sparq_engine::query(&graph, &query).unwrap());
    let budget = live_budget();
    let mut release = None;
    let mut emitted = 0;
    let mut body = String::new();
    let result = query_json_stream_with_budget(&graph, &query, &budget, |chunk| {
        body.push_str(&chunk);
        emitted += 1;
        if emitted == 2 {
            // Hold the worker until the entire document has been delivered.
            release = Some(occupy_worker_after(0));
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
fn cancelled_json_does_not_wait_for_the_pool_or_close_the_document() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = materialised_query();
    let cancel = Arc::new(AtomicBool::new(false));
    let budget = QueryBudget::cancelled_by(cancel.clone());
    let mut release = None;
    let mut emitted = 0;
    let result = query_json_stream_with_budget(&graph, &query, &budget, |chunk| {
        assert!(!chunk.ends_with("]}}"), "closed a cancelled result");
        emitted += 1;
        if emitted == 2 {
            release = Some(occupy_worker_after(0));
            cancel.store(true, Ordering::Relaxed);
        }
        ControlFlow::Continue(())
    });
    release
        .unwrap()
        .send(())
        .expect("cancelled request queued another batch");
    assert_eq!(result.unwrap_err(), "query budget exceeded (cancelled)");
}
