//! One ranking over many collections of documents.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use sparq_core::Graph;
use sparq_text::{merge_ranked, Analyzer, Collection, OtherWords, Ranked, TextIndex, WordCounts};
use std::collections::BTreeMap;

const WORDS: [&str; 7] = ["cat", "cats", "dog", "Rain", "rain", "東京", "a"];
const QUERIES: [&str; 8] = [
    "cat",
    "cat*",
    "dog rain",
    "cat cat* dog",
    "rain dog rain",
    "bird",
    "bird cat",
    "",
];

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(&WORDS[..]), 0..6).prop_map(|words| words.join(" "))
}

/// Changes to some collections: a document gets these texts, or goes.
type Change = (usize, u8, Option<Vec<String>>);

fn changes() -> impl Strategy<Value = Vec<Change>> {
    let texts = prop::option::weighted(0.7, prop::collection::vec(text(), 0..3));
    prop::collection::vec((0..4usize, 0..12u8, texts), 0..60)
}

fn counts(of: &[Collection<(usize, u8)>], query: &str) -> WordCounts {
    let mut all = of[0].count(query);
    for collection in &of[1..] {
        all.add(&collection.count(query)).unwrap();
    }
    all
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 300,
        rng_seed: RngSeed::Fixed(2948),
        ..ProptestConfig::default()
    })]

    /// Documents in four collections, with changes, are ranked like the documents that are left
    /// in a new collection that has them all.
    #[test]
    fn many_collections_rank_like_one(changes in changes(), limit in 0..12usize) {
        let mut parts = vec![Collection::new(); 4];
        let mut left = BTreeMap::new();
        for (part, n, texts) in changes {
            let key = (part, n);
            if let Some(texts) = texts {
                parts[part].insert(key, &texts);
                left.insert(key, texts);
            } else {
                prop_assert_eq!(parts[part].remove(&key), left.remove(&key).is_some());
            }
        }
        let mut one = Collection::new();
        for (key, texts) in &left {
            one.insert(*key, texts);
        }
        prop_assert_eq!(parts.iter().map(Collection::len).sum::<usize>(), one.len());
        prop_assert_eq!(one.is_empty(), left.is_empty());
        for query in QUERIES {
            let all = counts(&parts, query);
            prop_assert_eq!(&all, &one.count(query));
            let found = parts.iter().map(|part| part.search(&all, limit).unwrap());
            prop_assert_eq!(merge_ranked(found, limit), one.search(&all, limit).unwrap());
            let found = parts.iter().map(|part| part.search_any(&all, limit).unwrap());
            let any = one.search_any(&all, usize::MAX).unwrap();
            let best = &any[..limit.min(any.len())];
            prop_assert_eq!(&merge_ranked(found, limit)[..], best);
            prop_assert_eq!(&one.search_any(&all, limit).unwrap()[..], best);
        }
    }

    /// One collection with the literals of a graph gives the scores of `TextIndex`.
    #[test]
    fn a_collection_scores_like_the_text_index(texts in prop::collection::btree_set(text(), 0..12)) {
        let triples = texts.iter().map(|text| format!("<urn:s> <urn:p> \"{text}\" .\n"));
        let graph = Graph::load_str(&triples.collect::<String>(), "ntriples").unwrap();
        let index = TextIndex::build(&graph);
        let mut collection = Collection::new();
        for text in &texts {
            let literal = oxrdf::Literal::from(text.as_str()).into();
            collection.insert(graph.id_of(&literal).unwrap(), [text]);
        }
        for query in QUERIES {
            let counts = collection.count(query);
            for (got, want) in [
                (collection.search(&counts, usize::MAX), index.search(query)),
                (collection.search_any(&counts, usize::MAX), index.search_any(query)),
            ] {
                let got: Vec<_> = got.unwrap().iter().map(|hit| (hit.key, hit.score)).collect();
                let want: Vec<_> = want.iter().map(|hit| (hit.id, hit.score)).collect();
                prop_assert_eq!(got, want, "{}", query);
            }
        }
    }
}

#[test]
fn a_removed_document_leaves_no_trace() {
    let mut collection = Collection::new();
    collection.insert(1, ["secret plan", "plan"]);
    collection.insert(2, ["public plan"]);
    assert!(collection.remove(&1));
    assert!(!collection.remove(&1));
    let mut never = Collection::new();
    never.insert(2, ["public plan"]);
    for query in ["secret", "sec*", "plan", "public plan"] {
        assert_eq!(collection.count(query), never.count(query));
    }
    collection.insert(3, ["plan"]);
    assert_eq!(
        collection
            .search(&collection.count("plan"), 9)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn the_words_of_a_query_are_counted() {
    let mut collection = Collection::new();
    collection.insert(1, ["the cat", "the dog"]);
    collection.insert(2, ["cats"]);
    let counts = collection.count("Cat* the bird the");
    let words: Vec<_> = counts.words().collect();
    let want = [("cat*", 2), ("the", 1), ("bird", 0)];
    assert_eq!(words, want.map(|(word, n)| (word.to_owned(), n)));
    assert_eq!(counts.documents(), 2);
}

#[test]
fn texts_of_a_document_stay_apart() {
    let mut collection = Collection::with_analyzer(Analyzer::CjkNgram);
    collection.insert(1, ["東京", "都"]);
    collection.insert(2, ["東京都"]);
    let found = collection.search(&collection.count("京都"), 9).unwrap();
    assert_eq!(found.iter().map(|hit| hit.key).collect::<Vec<_>>(), [2]);
}

#[test]
fn counts_for_other_words_are_refused() {
    let mut collection = Collection::new();
    collection.insert(1, ["cat"]);
    let bigrams: Collection<i32> = Collection::with_analyzer(Analyzer::CjkNgram);
    let mut counts = collection.count("cat");
    for other in [
        collection.count("dog"),
        collection.count("cat*"),
        bigrams.count("cat"),
    ] {
        assert_eq!(counts.add(&other), Err(OtherWords));
    }
    assert_eq!(counts, collection.count("cat"));
    assert_eq!(bigrams.search(&counts, 9), Err(OtherWords));
    assert_eq!(bigrams.search_any(&counts, 9), Err(OtherWords));
    assert!(OtherWords.to_string().contains("other words"));
}

#[test]
fn the_best_score_of_a_key_counts() {
    let hit = |key, score| Ranked { key, score };
    let lists = [
        vec![hit("b", 3.0), hit("a", 1.0)],
        vec![hit("a", 2.0), hit("c", 2.0)],
    ];
    let best = merge_ranked(lists.clone(), 9);
    assert_eq!(best, [hit("b", 3.0), hit("a", 2.0), hit("c", 2.0)]);
    assert_eq!(merge_ranked(lists, 2), best[..2]);
}
