//! What a lineage record adds to a CONSTRUCT query and to an update. Prints `metric_us`
//! lines, the least of five runs each: the plain operation, the same one with its
//! lineage captured, and writing the record as PROV-O triples.
//!
//! Run: `cargo run -p sparq-prov --release --example bench_prov -- [people]`

use oxrdf::NamedNode;
use sparq_core::Graph;
use sparq_prov::{derive_construct, derive_update, ProvConfig};
use std::fmt::Write;
use std::time::Instant;

const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
const CONSTRUCT: &str = "CONSTRUCT { ?p <http://e/adult> true } \
                         WHERE { ?p <http://e/age> ?a FILTER(?a >= 18) }";
const UPDATE: &str = "INSERT { ?p <http://e/adult> true } \
                      WHERE { ?p <http://e/age> ?a FILTER(?a >= 18) }";

/// `prepare` is not timed; `run` gets a fresh result of it each time.
fn time<P, T>(name: &str, prepare: impl Fn() -> P, run: impl Fn(P) -> T) -> T {
    let mut best = u128::MAX;
    let mut result = run(prepare());
    for _ in 0..5 {
        let input = prepare();
        let start = Instant::now();
        let output = run(input);
        best = best.min(start.elapsed().as_micros());
        result = output; // drops the one before, outside the timed part
    }
    println!("{name}_us {best}");
    result
}

fn main() {
    let people: usize = std::env::args()
        .nth(1)
        .map_or(20_000, |n| n.parse().expect("the number of people"));
    let mut data = String::new();
    for i in 0..people {
        let age = i % 36;
        writeln!(data, "<http://e/p{i}> <http://e/age> \"{age}\"^^<{INTEGER}> .").unwrap();
    }
    let graph = || Graph::load_str(&data, "ntriples").unwrap();
    let adults = (0..people).filter(|i| i % 36 >= 18).count();
    let config = || ProvConfig::with_inputs([NamedNode::new("http://e/people").unwrap()]);

    let loaded = graph();
    let plain = time("construct", || (), |()| sparq_engine::construct(&loaded, CONSTRUCT).unwrap());
    let derived = time("construct_with_lineage", config, |config| {
        derive_construct(&loaded, CONSTRUCT, config).unwrap()
    });
    assert_eq!((plain.len(), derived.triples().len()), (adults, adults));
    time("construct_record", || (), |()| derived.prov_ntriples());

    time("update", graph, |mut graph| {
        sparq_engine::update_in_place(&mut graph, UPDATE).unwrap();
        graph
    });
    let (_, derived) = time(
        "update_with_lineage",
        || (graph(), config()),
        |(mut graph, config)| {
            let derived = derive_update(&mut graph, UPDATE, config).unwrap();
            (graph, derived)
        },
    );
    assert_eq!(derived.inserted().len(), adults);
    time("update_record", || (), |()| derived.prov_ntriples());
}
