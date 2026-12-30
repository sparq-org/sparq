//! Parsing an N3 Patch and resolving it against a graph of growing size. Prints
//! `metric_us` lines, the least of five runs each. `view` is the index that
//! [`Triples`] builds on first use; `resolve` then uses it.
//!
//! Run: `cargo run -p sparq-n3-patch --release --example bench_n3_patch -- [people]`

use oxrdf::{Literal, NamedNode, Triple};
use sparq_n3_patch::{parse, Changes, GraphView, Limits, Triples};
use std::time::Instant;

const PATCH: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#>. @prefix : <#>.
_:p a solid:InsertDeletePatch;
  solid:where { ?p :family 'Family 7'. ?p :given ?old };
  solid:deletes { ?p :given ?old };
  solid:inserts { ?p :given 'New' }.";
const LIMITS: Limits = Limits { steps: 1_000_000, copied_text: 1_000_000 };

fn time<T>(name: &str, mut run: impl FnMut() -> T) -> T {
    let mut best = f64::MAX;
    let mut result = run();
    for _ in 0..5 {
        let start = Instant::now();
        let output = run();
        best = best.min(start.elapsed().as_secs_f64() * 1e6);
        result = output; // drops the one before, outside the timed part
    }
    println!("{name}_us {best:.1}");
    result
}

fn main() {
    let people: usize = std::env::args()
        .nth(1)
        .map_or(100_000, |n| n.parse().expect("the number of people"));
    let base = "http://example.org/card";
    let iri = |n: &str| NamedNode::new(format!("{base}#{n}")).unwrap();
    let (family, given) = (iri("family"), iri("given"));
    let graph: Vec<Triple> = (0..people.max(8))
        .flat_map(|i| {
            let person = iri(&format!("p{i}"));
            let name = |kind| Literal::new_simple_literal(format!("{kind} {i}"));
            [
                Triple::new(person.clone(), family.clone(), name("Family")),
                Triple::new(person, given.clone(), name("Given")),
            ]
        })
        .collect();

    let patch = time("parse", || parse(PATCH.as_bytes(), Some(base)).unwrap());
    // `estimate` needs the index, so it is there when `resolve` starts.
    time("view", || Triples::new(&graph).estimate([None; 3]));
    let view = Triples::new(&graph);
    assert_eq!(view.estimate([None; 3]), graph.len());
    let Changes { deletes, inserts } = time("resolve", || patch.resolve(&view, LIMITS).unwrap());
    assert_eq!(deletes, [graph[15].clone()]);
    assert_eq!(inserts.len(), 1);
}
