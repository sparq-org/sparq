//! Random documents, drawn from the grammar: a recorded set states the graph it always
//! did, and whatever a document says can be written back.

mod common;
#[path = "common/random.rs"]
mod random;

use common::{descriptions, dump, read_fixture, ttl_oracle};
use oxrdf::Triple;
use random::RandomDocument;
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE};

/// Two parsers that share no code returned this graph, see `recorded/strict.ttl`. The shapes
/// are those of `RandomDocument` for the seeds named in the document.
#[test]
fn the_recorded_document_states_the_recorded_graph() {
    let doc = read_fixture("recorded", "strict", "shaclc");
    let expected = ttl_oracle("recorded", "strict");
    for profile in [Profile::Strict, Profile::Extended] {
        let graph = distinct(parse(&doc, DEFAULT_BASE, profile).expect("a valid document").0);
        // The descriptions leave out blank nodes that no IRI leads to, the count does not.
        assert_eq!(graph.len(), expected.len(), "{profile:?}");
        for (got, expected) in descriptions(&graph).iter().zip(descriptions(&expected)) {
            assert_eq!(*got, expected, "{profile:?}");
        }
    }
}

/// Documents drawn within the bounds of SCE-WRITE-4 must round-trip.
#[test]
fn every_parsed_document_can_be_written_back() {
    for profile in [Profile::Strict, Profile::Extended] {
        for seed in 1..=500u64 {
            let doc = RandomDocument::new(seed).document(profile);
            let (graph, outcome) = parse(&doc, DEFAULT_BASE, profile)
                .unwrap_or_else(|e| panic!("seed {seed} ({profile:?}): {e}\n{doc}"));
            let graph = distinct(graph);
            let text = write(&graph, None, &outcome.prefixes, profile).unwrap_or_else(|e| {
                panic!(
                    "seed {seed} ({profile:?}): {e}\n{doc}\n--- residual ---\n{}",
                    dump(&e.residual)
                )
            });
            let (re, _) = parse(&text, DEFAULT_BASE, profile)
                .unwrap_or_else(|e| panic!("seed {seed} ({profile:?}): {e}\n{text}"));
            let re = distinct(re);
            assert_eq!(
                re.len(),
                graph.len(),
                "seed {seed} ({profile:?})\n{doc}\n---\n{text}"
            );
            assert_eq!(
                descriptions(&re),
                descriptions(&graph),
                "seed {seed} ({profile:?})\n{doc}\n---\n{text}"
            );
        }
    }
}

fn distinct(triples: Vec<Triple>) -> Vec<Triple> {
    let mut seen = std::collections::HashSet::new();
    triples
        .into_iter()
        .filter(|t| seen.insert(t.clone()))
        .collect()
}
