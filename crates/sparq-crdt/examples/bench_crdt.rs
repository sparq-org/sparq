//! Micro-benchmark for sparq-crdt. Prints `metric_us` lines, the least of three
//! runs each. The data is generated, so runs with the same argument compare.
//!
//! `commit`, `receive` and `where_update` sync the journal once per envelope,
//! so they measure the disk under the temporary directory as much as the crate.
//!
//! Run: `cargo run -p sparq-crdt --release --features origin-update --example bench_crdt -- [quads]`

use sparq_crdt::{
    Admission, DatasetId, DatasetState, DeltaEnvelope, Limits, OriginEvaluator, ReplicaId,
    SkolemBase,
};
use sparq_engine::QueryBudget;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Instant;

/// Quads in one envelope.
const BATCH: usize = 1_000;

fn open(dir: &tempfile::TempDir, id: &[u8]) -> OriginEvaluator {
    OriginEvaluator::open(
        dir.path(),
        ReplicaId::new(id).unwrap(),
        Admission::new(DatasetId::new("https://example.org/bench").unwrap(), 0),
        Limits::default(),
        SkolemBase::new("https://example.org/genid/").unwrap(),
    )
    .unwrap()
}

fn update(origin: &mut OriginEvaluator, request: &str) -> DeltaEnvelope {
    let budget = QueryBudget::unlimited();
    origin.update(request, None, &budget).unwrap().unwrap()
}

fn main() {
    let quads: usize = std::env::args()
        .nth(1)
        .map_or(20_000, |n| n.parse().expect("the number of quads"));
    let requests: Vec<String> = (0..quads.div_ceil(BATCH))
        .map(|batch| {
            let mut request = String::from("INSERT DATA {");
            for i in batch * BATCH..quads.min((batch + 1) * BATCH) {
                write!(request, " <http://e/{i}> <http://e/p{}> {i} .", i % 10).unwrap();
            }
            request + " }"
        })
        .collect();

    let mut best = BTreeMap::new();
    let mut record = |name: &'static str, start: Instant| {
        let us = start.elapsed().as_micros();
        let least = best.entry(name).or_insert(us);
        *least = us.min(*least);
    };
    for _ in 0..3 {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut a, mut b) = (open(&dir_a, b"a"), open(&dir_b, b"b"));

        let start = Instant::now();
        let envelopes: Vec<_> = requests.iter().map(|r| update(&mut a, r)).collect();
        record("commit", start);

        let bytes: Vec<_> = envelopes.iter().map(DeltaEnvelope::encode).collect();
        let start = Instant::now();
        for bytes in &bytes {
            b.receive(bytes).unwrap();
        }
        record("receive", start);

        // Without the journal and the query view.
        let mut state = DatasetState::new();
        let start = Instant::now();
        for envelope in &envelopes {
            state.apply(envelope).unwrap();
        }
        record("apply", start);

        let mut joined = state.clone();
        let start = Instant::now();
        joined.join(&state).unwrap();
        record("join", start);

        let request = "DELETE { ?s <http://e/p1> ?o } INSERT { ?s <http://e/q> ?o }
                       WHERE { ?s <http://e/p1> ?o FILTER(?o < 5000) }";
        let start = Instant::now();
        let envelope = update(&mut b, request);
        record("where_update", start);

        a.receive(&envelope.encode()).unwrap();
        assert_eq!(a.replica().state().store(), b.replica().state().store());

        drop(b);
        let start = Instant::now();
        let b = open(&dir_b, b"b");
        record("recover", start);
        assert_eq!(b.graph().len(), quads);
    }
    println!("quads={quads} envelopes={}", requests.len());
    for (name, us) in best {
        println!("metric_us {name}={us}");
    }
}
