//! SELECT JSON must make progress when the Rayon pool is busy.
#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]

use sparq_core::Graph;
use sparq_engine::{
    count_with_budget, query_json, query_json_stream_with_budget, query_json_with_budget,
    query_with_budget, QueryBudget,
};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

// Only one test at a time may submit jobs to the global pool.
static POOL: LazyLock<Mutex<()>> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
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

// Use a multi-worker pool so parallel modifiers are eligible. Keep the
// spare occupied even when the other worker may run one submission.
fn occupy_pool_after(jobs: usize) -> impl FnOnce() {
    let workers = [occupy_worker_after(0), occupy_worker_after(jobs)];
    move || {
        for worker in workers {
            worker
                .send(())
                .expect("request waited for unrelated Rayon work");
        }
    }
}

fn expired_budget() -> QueryBudget {
    QueryBudget {
        deadline: Some(Instant::now() - Duration::from_millis(1)),
        ..QueryBudget::unlimited()
    }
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

    let release = occupy_pool_after(0);
    let budget = expired_budget();
    let mut emitted = 0;
    let result = query_json_stream_with_budget(&graph, query, &budget, |_| {
        emitted += 1;
        ControlFlow::Continue(())
    });
    release();
    assert_eq!(result.unwrap_err(), "query budget exceeded (timeout)");
    assert_eq!(
        emitted, 0,
        "an expired request must not emit even a JSON header"
    );
}

#[test]
fn expired_select_does_not_wait_for_busy_rayon_pool() {
    let _pool = POOL.lock().unwrap();
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..60_000 {
        ttl.push_str(&format!(
            "ex:s{i} ex:p \"value-{i}\" ; ex:q \"value-{i}\" ; ex:r ex:v .\n"
        ));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let release = occupy_pool_after(0);
    let budget = expired_budget();
    // Multi-key and disconnected groups enter the plain SELECT path
    // but decline indexed joins. Neither fallback should queue a scan.
    for body in ["?s :p ?x ; :q ?x ; :r ?z", "?s :p ?x ; :q ?y . ?t :r ?z"] {
        let q = format!("PREFIX : <http://ex/> SELECT * WHERE {{ {body} }}");
        for err in [
            query_with_budget(&graph, &q, &budget).unwrap_err(),
            count_with_budget(&graph, &q, &budget).unwrap_err(),
        ] {
            assert_eq!(err, "query budget exceeded (timeout)", "{body}");
        }
    }
    release();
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

#[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
#[test]
fn interruptible_indexed_star_finishes_while_the_pool_is_busy() {
    let _pool = POOL.lock().unwrap();
    let star = "PREFIX : <urn:> SELECT * WHERE { ?s :follows ?x ; :likes ?y ; :active true";
    // The inactive account expands the first join beyond the parallel
    // threshold. In the sparse cases, enough active accounts keep the
    // follows/likes bind first. The parallel-sized case needs a selective
    // key to qualify for indexed execution. Include the inactive account
    // among the candidates so the large product still has to be filtered.
    for (active, follows, filter) in [
        (25_000, 1000, ""),
        (48_000, 100, ""),
        (60_000, 100, "; :candidate true"),
    ] {
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for i in 0..active {
            ttl.push_str(&format!(":s{i} :active true .\n"));
            if i < 12_000 {
                ttl.push_str(&format!(":s{i} :likes :post{i} .\n"));
            }
            if i < follows {
                ttl.push_str(&format!(":s{i} :follows :other{i} ; :candidate true .\n"));
            }
        }
        for i in 0..256 {
            ttl.push_str(&format!(
                ":retired :likes :post{i} ; :follows :other{i} .\n"
            ));
        }
        ttl.push_str(":retired :candidate true .\n");
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let bag = |q: &str, budget: &QueryBudget| {
            let mut rows = query_with_budget(&graph, q, budget).unwrap().rows;
            rows.sort_by_cached_key(|row| format!("{row:?}"));
            rows
        };
        let broad = format!("{star} }}");
        let indexed = format!("{star} {filter} }}");
        let capped = QueryBudget {
            max_rows: Some(100_000),
            ..Default::default()
        };
        let expected = sparq_engine::with_ordinary_plans(|| bag(&broad, &capped));
        assert_eq!(expected.len(), follows);
        for budget in [live_budget(), QueryBudget::cancelled_by(Arc::default())] {
            if !filter.is_empty() {
                // The broad star uses the generic executor and its parallel scan.
                assert_eq!(bag(&broad, &budget), expected);
            }
            let release = occupy_pool_after(0);
            let got = bag(&indexed, &budget);
            release();
            assert_eq!(got, expected);
        }
    }
}

#[test]
fn buffered_json_finishes_with_one_rayon_submission() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = materialised_query();
    let expected =
        sparq_engine::json::to_sparql_json(&sparq_engine::query(&graph, &query).unwrap());

    let release = occupy_pool_after(1);
    let result = query_json_with_budget(&graph, &query, &live_budget());
    release();
    assert!(result.unwrap() == expected, "buffered output changed");
}

#[test]
fn live_hash_probe_finishes_with_one_rayon_submission() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    // The product probes a four-row posting. OFFSET leaves only the last
    // probe's matches, so writing the answer needs no pool submission.
    let query = format!(
        "SELECT ?v ?b WHERE {{
            VALUES ?k {{ {} }} VALUES ?v {{ {} }}
            VALUES (?k ?b) {{ (1 2) (1 3) (1 4) (1 5) }}
        }} OFFSET 262140",
        "1 ".repeat(256),
        (0..256).map(|v| format!(" {v}")).collect::<String>()
    );
    let expected = query_json(
        &graph,
        "SELECT ?v ?b WHERE { VALUES (?v ?b) { (255 2) (255 3) (255 4) (255 5) } }",
    )
    .unwrap();

    let release = occupy_pool_after(1);
    let result = query_json_with_budget(&graph, &query, &live_budget());
    release();
    assert_eq!(result.unwrap(), expected);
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
            release = Some(occupy_pool_after(0));
        }
        ControlFlow::Continue(())
    });
    release.unwrap()();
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
            release = Some(occupy_pool_after(0));
            cancel.store(true, Ordering::Relaxed);
        }
        ControlFlow::Continue(())
    });
    release.unwrap()();
    assert_eq!(result.unwrap_err(), "query budget exceeded (cancelled)");
}

#[test]
fn live_modifiers_finish_while_both_workers_are_busy() {
    let _pool = POOL.lock().unwrap();
    let mut ttl = String::new();
    for s in 0..256 {
        for i in 0..16 {
            ttl.push_str(&format!(
                "<urn:s{s}> <urn:tag> {i} ; <urn:category> {i} .\n"
            ));
        }
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    // Both scans and both final answers are small. Only the joined rows
    // cross the parallel threshold, before DISTINCT or OFFSET takes effect.
    for query in [
        "SELECT ?t ?c WHERE { ?s <urn:tag> ?t ; <urn:category> ?c } OFFSET 65535",
        "SELECT DISTINCT ?t ?c WHERE { ?s <urn:tag> ?t ; <urn:category> ?c }",
    ] {
        let expected = query_json(&graph, query).unwrap();
        let release = occupy_pool_after(0);
        let result = query_json_with_budget(&graph, query, &live_budget());
        release();
        assert_eq!(result.unwrap(), expected);
    }
}

#[test]
fn duplicate_heavy_distinct_needs_no_pool_even_without_a_budget() {
    let _pool = POOL.lock().unwrap();
    let graph = Graph::load_str("", "turtle").unwrap();
    // Identity projection isolates DISTINCT. The small product contains
    // the same pairs once each, in order of first occurrence.
    let values = (0..16).map(|i| format!(" {i}")).collect::<String>();
    let query = |v: &str| {
        format!("SELECT DISTINCT ?x ?y WHERE {{ VALUES ?x {{ {v} }} VALUES ?y {{ {v} }} }}")
    };
    let expected = query_json(&graph, &query(&values)).unwrap();
    let repeated = query(&values.repeat(16));
    let release = occupy_pool_after(0);
    let result = query_json(&graph, &repeated);
    release();
    assert_eq!(result.unwrap(), expected);
}

/// The joined blocks of a stream may use the pool, but must not depend on it.
#[cfg(feature = "stream-joins")]
#[test]
fn a_streamed_join_finishes_while_the_pool_is_busy() {
    use sparq_engine::stream_pipeline_testing as streaming;
    let _pool = POOL.lock().unwrap();
    let mut nt = String::new();
    // The output needs several blocks, but neither input needs a parallel scan.
    for i in 0..3000 {
        for f in 0..4 {
            nt.push_str(&format!("<urn:t{i}> <urn:in> <urn:f{f}> .\n"));
        }
        for d in 0..10 {
            nt.push_str(&format!("<urn:d{i}-{d}> <urn:topic> <urn:t{i}> .\n"));
        }
    }
    let query = "SELECT ?t ?d WHERE { ?t <urn:in> ?f . ?d <urn:topic> ?t FILTER(?f != ?d) }";
    let raw = Graph::load_str(&nt, "ntriples").unwrap();
    let compressed = Graph::load_str_compressed(&nt, "ntriples").unwrap();
    for graph in [raw, compressed] {
        let run = |budget: &QueryBudget, busy_from: usize| {
            streaming::reset_stats();
            let mut body = String::new();
            let mut chunks = 0;
            let mut release = (busy_from == 0).then(|| occupy_pool_after(0));
            let result = query_json_stream_with_budget(&graph, query, budget, |chunk| {
                body.push_str(&chunk);
                chunks += 1;
                if chunks == busy_from {
                    release = Some(occupy_pool_after(0));
                }
                ControlFlow::Continue(())
            });
            release.expect("the pool was busy")();
            result.unwrap();
            assert_eq!(streaming::stats().0, 1, "not streamed");
            (body, streaming::parallel_steps())
        };
        let (expected, steps) = run(&QueryBudget::unlimited(), 0);
        assert_eq!(expected.matches("\"t\":").count(), 120_000);
        assert_eq!(steps, 0, "used a busy pool");
        for busy_from in [0, 1, 4] {
            assert!(run(&live_budget(), busy_from).0 == expected);
        }
    }
}
