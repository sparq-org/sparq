//! `Store.parseShaclCompact` uses the generated parser of `sparq-shaclc` (#3709). These
//! tests compare what it returns with the graph the deprecated hand-written parser of
//! `sparq-shacl` (feature `scs`) builds, over the fixtures of `sparq-shaclc`, and fail if
//! the feature `scs` is wired back to that parser.

/// The feature `scs` of this crate must not reach `sparq-shacl/scs`. Without the feature
/// the comparisons below are compiled out, so this test is outside of their module.
#[test]
fn the_scs_feature_uses_only_the_generated_parser() {
    // Comments may name the old parser.
    let manifest: Vec<&str> = include_str!("../Cargo.toml")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    let scs = manifest
        .iter()
        .find(|line| line.starts_with("scs = ["))
        .unwrap();
    assert!(scs.contains("\"dep:sparq-shaclc\""), "{scs}");
    let shipped = manifest
        .iter()
        .take_while(|line| **line != "[dev-dependencies]");
    let sparq_shacl = shipped
        .clone()
        .find(|line| line.starts_with("sparq-shacl = "))
        .unwrap();
    assert!(!sparq_shacl.contains("\"scs\""), "{sparq_shacl}");
    for line in shipped {
        assert!(!line.contains("sparq-shacl/scs"), "{line}");
        assert!(!line.contains("sparq-shacl?/scs"), "{line}");
    }
}

#[cfg(all(feature = "scs", not(target_arch = "wasm32")))]
#[path = "../../sparq-shaclc/tests/common/mod.rs"]
mod common;

#[cfg(all(feature = "scs", not(target_arch = "wasm32")))]
mod fixtures {
    // The hand-written parser is the oracle here.
    #![allow(deprecated)]

    use super::common::{dump, fixture_names, is_isomorphic, read_fixture, ttl_oracle};
    use oxrdf::{Term, Triple};
    use sparq_core::Graph;
    use sparq_shacl::{parse_scs_to_graph, view::GraphView, DEFAULT_BASE};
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

    fn triples(graph: &Graph) -> Vec<Triple> {
        GraphView::new(graph)
            .triples(None, None, None)
            .into_iter()
            .map(|[s, p, o]| {
                let Term::NamedNode(p) = p else {
                    panic!("predicate {p}")
                };
                match s {
                    Term::NamedNode(s) => Triple::new(s, p, o),
                    Term::BlankNode(s) => Triple::new(s, p, o),
                    s => panic!("subject {s}"),
                }
            })
            .collect()
    }

    #[test]
    fn the_binding_returns_the_graph_of_the_hand_written_parser() {
        let mut compared = 0;
        let mut refused = Vec::new();
        for name in fixture_names("valid") {
            let doc = read_fixture("valid", &name, "shaclc");
            let old = match parse_scs_to_graph(&doc, DEFAULT_BASE) {
                Ok(graph) => triples(&graph),
                Err(e) => {
                    refused.push(format!("{name} ({e})"));
                    continue;
                }
            };
            let new = through_the_binding(&doc);
            assert!(
                is_isomorphic(&new, &old),
                "valid/{name}\n--- binding ---\n{}\n--- hand-written parser ---\n{}",
                dump(&new),
                dump(&old)
            );
            compared += 1;
        }
        assert!(
            compared >= 47,
            "only {compared} fixtures compared; refused: {refused:?}"
        );
    }

    /// The hand-written parser refuses these documents, so this fails if the binding calls
    /// it, and it shows that RDF 1.2 terms survive the way through the Turtle writer.
    #[test]
    fn the_binding_reads_the_rdf_1_2_fixtures() {
        let names = fixture_names("rdf12");
        assert!(names.len() >= 8);
        for name in names {
            let doc = read_fixture("rdf12", &name, "shaclc");
            assert!(
                parse_scs_to_graph(&doc, DEFAULT_BASE).is_err(),
                "rdf12/{name}"
            );
            let new = through_the_binding(&doc);
            let expected = ttl_oracle("rdf12", &name);
            assert!(
                is_isomorphic(&new, &expected),
                "rdf12/{name}\n--- binding ---\n{}\n--- expected ---\n{}",
                dump(&new),
                dump(&expected)
            );
        }
    }
}
