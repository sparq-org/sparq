//! Time to the first chunk and total time of large joins, streamed and buffered.
//!
//! ```text
//! cargo run --profile release-fast -p sparq-engine --features dp-planner \
//!     --example stream_first_solution [scale] [rounds]
//! ```

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{
    query_json_stream_with_budget, stream_pipeline_testing as streaming, QueryBudget,
};
use std::fmt::Write;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

/// Topics with documents, documents with citations, a year and a title.
fn documents(docs: usize) -> String {
    let topics = docs / 100;
    let mut nt = String::new();
    for t in 0..topics {
        if t % 10 < 7 {
            let _ = writeln!(nt, "<http://e/t{t}> <http://e/most> <http://e/yes> .");
        }
        let _ = writeln!(nt, "<http://e/t{t}> <http://e/in> <http://e/f{}> .", t % 10);
        let _ = writeln!(
            nt,
            "<http://e/t{t}> <http://e/part> <http://e/g{}> .",
            t % 50
        );
        let _ = writeln!(nt, "<http://e/t{t}> <http://e/a> <http://e/Topic> .");
    }
    let mut x = 1usize;
    for d in 0..docs {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let _ = writeln!(
            nt,
            "<http://e/d{d}> <http://e/topic> <http://e/t{}> .",
            (x >> 33) % topics
        );
        let _ = writeln!(
            nt,
            "<http://e/d{d}> <http://e/year> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            1950 + (x >> 40) % 75
        );
        let _ = writeln!(
            nt,
            "<http://e/d{d}> <http://e/title> \"Title of document {d}\" ."
        );
        for c in 0..8 {
            let _ = writeln!(
                nt,
                "<http://e/d{d}> <http://e/cites> <http://e/d{}> .",
                (x >> 20).wrapping_mul(c + 3) % docs
            );
        }
        for c in 0..6 {
            let r = (x >> 12).wrapping_mul(2 * c + 1) % (docs * 60);
            let _ = writeln!(nt, "<http://e/d{d}> <http://e/refers> <http://e/r{r}> .");
        }
        let _ = writeln!(nt, "<http://e/r{}> <http://e/known> \"{d}\"^^<http://www.w3.org/2001/XMLSchema#integer> .", d * 2 + d % 2);
    }
    nt
}

/// `(first chunk, total, chunks, bytes)`.
fn run(graph: &Graph, query: &str, budget: &QueryBudget) -> (Duration, Duration, usize, usize) {
    let start = Instant::now();
    let (mut first, mut chunks, mut bytes) = (None, 0, 0);
    query_json_stream_with_budget(graph, query, budget, |chunk| {
        first.get_or_insert_with(|| start.elapsed());
        chunks += 1;
        bytes += chunk.len();
        ControlFlow::Continue(())
    })
    .expect("query");
    (first.unwrap_or_default(), start.elapsed(), chunks, bytes)
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e3
}

/// The documents in each storage form: raw, compressed, and with pending updates.
fn stores(docs: usize) -> [(&'static str, Graph); 3] {
    let load = || Graph::load_str(&documents(docs), "ntriples").expect("load");
    let iri = |name: String| Term::NamedNode(NamedNode::new_unchecked(format!("http://e/{name}")));
    let mut updated = load();
    let new: Vec<[Term; 3]> = (0..docs / 100)
        .map(|i| {
            let topic = iri(format!("t{}", i % (docs / 100)));
            [iri(format!("new{i}")), iri("topic".into()), topic]
        })
        .collect();
    updated.apply_delta(&new, &[]).expect("update");
    [
        ("raw", load()),
        ("compressed", load().into_compressed()),
        ("updated", updated),
    ]
}

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .map(|a| a.parse::<usize>().expect("a number"));
    let docs = args.next().unwrap_or(200_000);
    let rounds = args.next().unwrap_or(7);
    println!(
        "threads: {}",
        std::thread::available_parallelism().map_or(1, |n| n.get())
    );
    for (store, graph) in stores(docs) {
        println!("\n{store}, {} triples", graph.store().len());
        measure(&graph, rounds);
    }
}

fn measure(graph: &Graph, rounds: usize) {
    let queries = [
        ("fan-out", "SELECT * { ?t :a :Topic . ?d :topic ?t }"),
        ("chain", "SELECT ?t ?d ?e { ?t :in :f1 . ?d :topic ?t . ?d :cites ?e }"),
        ("four", "SELECT ?t ?d ?y ?e { ?t :part :g1 . ?d :topic ?t . ?d :year ?y . ?d :cites ?e }"),
        ("distinct", "SELECT DISTINCT ?t ?e { ?t :in :f1 . ?d :topic ?t . ?d :cites ?e }"),
        ("filters", "SELECT ?d ?e { ?t :in :f1 . ?d :topic ?t . ?d :cites ?e FILTER(?d != ?e && !regex(str(?e), '7$')) }"),
        ("many pairs", "SELECT DISTINCT ?t ?e { ?t :most :yes . ?d :topic ?t . ?d :cites ?e }"),
        ("few match", "SELECT ?t ?d ?e { ?t :most :yes . ?d :topic ?t . ?d :cites ?e FILTER(regex(str(?e), 'd99999$')) }"),
        ("misses", "SELECT ?d ?n { ?d :refers ?r . ?r :known ?n FILTER(?n >= 0) }"),
        ("range seed", "SELECT ?d ?e { ?d :year ?y . ?d :cites ?e FILTER(?y > 2020) }"),
        ("union", "SELECT ?x ?y { { ?t :a :Topic . ?x :topic ?t } UNION { ?x :in :f1 . ?y :topic ?x } }"),
        ("limit", "SELECT ?d ?e { ?t :in :f1 . ?d :topic ?t . ?d :cites ?e } LIMIT 100000"),
        ("point", "SELECT ?t ?e { :d7 :topic ?t . :d7 :cites ?e }"),
        ("hop", "SELECT ?t ?n { :d7 :cites ?t . ?t :title ?n }"),
    ];
    let budget = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(3600)),
        ..QueryBudget::default()
    };
    println!(
        "{:<11} {:<9} {:>10} {:>10} {:>10} {:>10} {:>9} {:>10}  (ms)",
        "query", "budget", "first", "total", "first/buf", "total/buf", "streamed", "bytes"
    );
    for (name, body) in queries {
        let query = format!("PREFIX : <http://e/> {}", body);
        for (label, budget) in [("none", &QueryBudget::unlimited()), ("deadline", &budget)] {
            let (mut first, mut total) = ([vec![], vec![]], [vec![], vec![]]);
            // Point queries are too short for a single sample.
            let repeat = if matches!(name, "point" | "hop") {
                2000
            } else {
                1
            };
            let mut bytes = [0; 2];
            streaming::reset_stats();
            for _ in 0..rounds * repeat {
                for on in [0, 1] {
                    streaming::set_enabled(on == 1);
                    let (f, t, _, n) = run(graph, &query, budget);
                    first[on].push(f);
                    total[on].push(t);
                    bytes[on] = n;
                }
            }
            let streamed = streaming::stats().0 / (rounds * repeat);
            let [bf, sf] = first.map(median);
            let [bt, st] = total.map(median);
            println!(
                "{name:<11} {label:<9} {sf:>10.4} {st:>10.4} {bf:>10.4} {bt:>10.4} {streamed:>9} {:>10}",
                if bytes[0] == bytes[1] { bytes[0].to_string() } else { format!("{:?}", bytes) }
            );
        }
    }
}
