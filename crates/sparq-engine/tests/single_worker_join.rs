//! This binary owns a single-worker global pool. The query runs outside Rayon.
#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]

use sparq_core::Graph;
use sparq_engine::{query_with_budget, QueryBudget};
use std::fmt::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn budgeted_union_probe_finishes_while_the_only_worker_is_busy() {
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build_global()
        .unwrap();
    // Each scan fits below the parallel threshold. Together they reach it.
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..25_000 {
        writeln!(ttl, ":s{i} :p :k{i} ; :q :other{i} .").unwrap();
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX : <urn:> SELECT ?s WHERE {
        { ?s :p ?k } UNION { ?s :q ?k } VALUES ?k { :k5 }
    }";

    let (ready, occupied) = mpsc::channel();
    let (release, wait) = mpsc::sync_channel(0);
    rayon::spawn(move || {
        ready.send(()).unwrap();
        // Watchdog so a regression fails instead of deadlocking the test.
        let _ = wait.recv_timeout(Duration::from_secs(10));
    });
    occupied.recv().unwrap();
    let deadline = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(5)),
        ..QueryBudget::unlimited()
    };
    let subject = oxrdf::NamedNode::new("urn:s5").unwrap();
    let expected = [[Some(oxrdf::Term::from(subject))]];
    for budget in [deadline, QueryBudget::cancelled_by(Default::default())] {
        let result = query_with_budget(&graph, query, &budget).unwrap();
        assert_eq!(result.rows, expected);
    }
    release.send(()).expect("join waited for the busy worker");
}
