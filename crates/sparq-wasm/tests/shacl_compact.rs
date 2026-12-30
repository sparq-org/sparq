//! `Store.parseShaclCompact` returns, for the fixtures of `sparq-shaclc`, the graph that
//! the Turtle file beside each of them states. Both are read with `oxttl`.

#![cfg(all(feature = "scs", not(target_arch = "wasm32")))]

#[path = "../../sparq-shaclc/tests/common/mod.rs"]
mod common;

use common::{dump, fixture_names, is_isomorphic, read_fixture, ttl_oracle};
use oxrdf::Triple;
use sparq_wasm::Store;

/// What the binding returns, read with `oxttl`.
fn through_the_binding(doc: &str) -> Vec<Triple> {
    let turtle = Store::load("", "turtle")
        .unwrap()
        .parse_shacl_compact(doc, None)
        .unwrap();
    oxttl::TurtleParser::new()
        .for_slice(&turtle)
        .collect::<Result<_, _>>()
        .unwrap_or_else(|e| panic!("{e}\n{turtle}"))
}

/// The RDF 1.2 fixtures show that triple terms and base directions survive the way
/// through the Turtle writer.
#[test]
fn the_binding_returns_the_graph_of_every_fixture() {
    for (sub, at_least) in [("valid", 47), ("rdf12", 8)] {
        let names = fixture_names(sub);
        assert!(names.len() >= at_least, "{sub}: {}", names.len());
        for name in names {
            let new = through_the_binding(&read_fixture(sub, &name, "shaclc"));
            let expected = ttl_oracle(sub, &name);
            assert!(
                is_isomorphic(&new, &expected),
                "{sub}/{name}\n--- binding ---\n{}\n--- expected ---\n{}",
                dump(&new),
                dump(&expected)
            );
        }
    }
}
