//! Random documents, drawn from the grammar: whatever a document says can be
//! written back.

mod common;
#[path = "common/random.rs"]
mod random;

use common::{descriptions, dump};
use oxrdf::Triple;
use random::RandomDocument;
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE};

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
