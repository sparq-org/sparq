#![cfg(feature = "rank")]

use sparq_core::Graph;
use sparq_text::{importance, CandidateKind, CompletionIndex};

/// `berlin-wall` sorts after `berlin-bear` but is linked far more often.
const DATA: &str = r#"
    @prefix ex: <http://ex/> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    ex:a ex:berlinPart ex:berlin-wall . ex:b ex:berlinPart ex:berlin-wall .
    ex:c ex:berlinPart ex:berlin-wall , ex:berlin-bear .
    ex:berlin-wall rdfs:label "Berlin Wall" .
    ex:berlin-bear rdfs:label "Berlin Bear" .
"#;

#[test]
fn importance_orders_candidates_by_how_linked_they_are() {
    let graph = Graph::load_str(DATA, "turtle").unwrap();
    let index = CompletionIndex::build(&graph);
    let scores = importance(&graph);
    let labels = |scores| -> Vec<String> {
        index
            .complete("berlin", 10, scores)
            .into_iter()
            .filter(|c| matches!(c.kind, CandidateKind::Label(_)))
            .map(|c| c.key.to_string())
            .collect()
    };
    assert_eq!(labels(None), ["berlin bear", "berlin wall"]);
    assert_eq!(labels(Some(&scores)), ["berlin wall", "berlin bear"]);

    // The limit applies after ranking, and predicates, which are not entities, come last.
    let ranked = index.complete("berlin", 10, Some(&scores));
    let top = index.complete("berlin", 1, Some(&scores));
    assert_eq!(top, ranked[..1]);
    let last = ranked.last().unwrap();
    assert_eq!((last.key.as_ref(), last.score), ("berlinpart", 0.0));
    assert!(ranked[..ranked.len() - 1].iter().all(|c| c.score > 0.0));
}

#[test]
fn an_empty_graph_has_no_scores() {
    assert!(importance(&Graph::load_str("", "turtle").unwrap()).is_empty());
}
