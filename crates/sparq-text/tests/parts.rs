//! An index that grew in small steps has its texts in several parts. No search may show that.

use oxrdf::{Literal, NamedNode, Term};
use rand::prelude::*;
use sparq_core::Graph;
use sparq_text::tokenize::Analyzer;
use sparq_text::TextIndex;

const WORDS: [&str; 8] = [
    "ant",
    "bee",
    "beetle",
    "cat",
    "東京都",
    "dog",
    "京都",
    "eel",
];

/// Up to 8 words, so that some texts are empty and some have a word more than once.
fn text(random: &mut StdRng) -> String {
    let words = (0..random.random_range(0..9)).map(|_| *WORDS.choose(random).unwrap());
    words.collect::<Vec<_>>().join(" ")
}

fn triple(text: &str) -> [Term; 3] {
    let name = |iri| Term::from(NamedNode::new_unchecked(iri));
    [name("urn:s"), name("urn:p"), Literal::from(text).into()]
}

/// The results of all kinds of search, with the scores to the last bit.
fn results(index: &TextIndex) -> Vec<String> {
    let mut found = vec![format!(
        "{} documents, {} tokens, {} rows",
        index.len(),
        index.token_count(),
        index.total_postings()
    )];
    for query in [
        "ant",
        "bee*",
        "b* cat",
        "ant dog ant",
        "beetle a*",
        "none",
        "dog none",
        "東京都",
        "",
    ] {
        found.push(format!("{query} all {:?}", index.search(query)));
        found.push(format!("{query} any {:?}", index.search_any(query)));
        found.push(format!("{query} phrase {:?}", index.phrase(query)));
        found.push(format!("{query} near {:?}", index.phrase_near(query, 2)));
        found.push(format!("{query} counts {:?}", index.term_stats(query)));
        #[cfg(feature = "fuzzy")]
        found.push(format!("{query} fuzzy {:?}", index.fuzzy(query, 2)));
    }
    found
}

/// Compares an index that got its texts in steps with one that got them at once.
fn assert_same(grown: &TextIndex, at_once: &TextIndex) {
    assert_eq!(results(grown), results(at_once));
    assert_eq!(grown, at_once);
}

#[test]
fn an_index_that_grows_answers_like_a_new_one() {
    let mut random = StdRng::seed_from_u64(8369);
    for analyzer in [Analyzer::Unicode, Analyzer::CjkNgram] {
        for _ in 0..20 {
            let mut graph = Graph::load_str("", "ntriples").unwrap();
            let mut index = TextIndex::with_positions_analyzer(analyzer);
            for _ in 0..12 {
                let older = (index.clone(), results(&index));
                let few = [1, 1, 2, 30].choose(&mut random).copied().unwrap();
                let new: Vec<_> = (0..few).map(|_| triple(&text(&mut random))).collect();
                graph.apply_delta(&new, &[]).unwrap();
                if random.random() {
                    index.reconcile(&graph);
                } else {
                    index.apply_delta(&graph, &new, &[]);
                }
                assert_same(
                    &index,
                    &TextIndex::build_with_positions_analyzer(&graph, analyzer),
                );
                // The clone shares parts with it and still has only its own texts.
                assert_eq!(results(&older.0), older.1);
            }
        }
    }
}

/// The texts of a graph come to the index in another order than to the graph.
#[test]
fn texts_can_come_in_any_order() {
    let mut random = StdRng::seed_from_u64(8233);
    for _ in 0..40 {
        let mut triples: Vec<_> = (0..40).map(|_| triple(&text(&mut random))).collect();
        let mut graph = Graph::load_str("", "ntriples").unwrap();
        graph.apply_delta(&triples, &[]).unwrap();
        triples.shuffle(&mut random);
        let mut index = TextIndex::with_positions();
        let mut rest = &triples[..];
        while !rest.is_empty() {
            let (now, later) = rest.split_at(random.random_range(1..=rest.len().min(9)));
            index.apply_delta(&graph, now, &[]);
            rest = later;
        }
        assert_same(&index, &TextIndex::build_with_positions(&graph));
    }
}
