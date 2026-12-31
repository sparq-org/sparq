//! Mutation-witnessed fuzzy lookup acceptance tests. Removing the deletion
//! signatures, exact-distance verifier, distance ordering, or rewrite arm makes
//! at least one concrete assertion fail. sq-lsp7k.14
#![cfg(feature = "fuzzy")]

use sparq_core::Graph;
use sparq_text::{FuzzyError, TextIndex};

const DATA: &str = r#"
    <http://ex/a> <http://ex/title> "quickly" .
    <http://ex/b> <http://ex/title> "quote" .
    <http://ex/c> <http://ex/title> "quick" .
    <http://ex/d> <http://ex/title> "quaxly" .
"#;

#[test]
fn bounded_candidates_and_zero_distance_exact_invariant() {
    let graph = Graph::load_str(DATA, "ntriples").unwrap();
    let index = TextIndex::build(&graph);

    let one = index.fuzzy("quikly", 1).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!((&*one[0].term, one[0].distance), ("quickly", 1));

    let two = index.fuzzy("quikly", 2).unwrap();
    assert_eq!(
        two.iter()
            .map(|hit| (&*hit.term, hit.distance))
            .collect::<Vec<_>>(),
        [("quickly", 1), ("quaxly", 2)]
    );
    assert!(two
        .iter()
        .all(|hit| &*hit.term != "quote" && &*hit.term != "quick"));

    let fuzzy_exact = index.fuzzy("quick", 0).unwrap();
    let exact = index.search("quick");
    assert_eq!(
        fuzzy_exact
            .iter()
            .map(|hit| (hit.id, hit.score.to_bits()))
            .collect::<Vec<_>>(),
        exact
            .iter()
            .map(|hit| (hit.id, hit.score.to_bits()))
            .collect::<Vec<_>>()
    );
    assert!(index.fuzzy("quikly", 0).unwrap().is_empty());
}

#[test]
fn many_tied_terms_in_one_literal_keep_one_hit_without_retaining_every_posting() {
    let words: Vec<_> = ('a'..='z').map(|c| format!("ca{c}")).collect();
    let data = format!("<urn:s> <urn:p> \"{}\" .\n", words.join(" "));
    let graph = Graph::load_str(&data, "ntriples").unwrap();
    let hits = TextIndex::build(&graph).fuzzy("ca", 1).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!((&*hits[0].term, hits[0].distance), ("caa", 1));
    // Sorting all matches then retaining only the winner keeps the full allocation.
    assert!(
        hits.capacity() < words.len(),
        "capacity: {}",
        hits.capacity()
    );
}

#[test]
fn validates_bound_and_single_term_contract() {
    let graph = Graph::load_str(DATA, "ntriples").unwrap();
    let index = TextIndex::build(&graph);
    assert_eq!(
        index.fuzzy("quick", 3),
        Err(FuzzyError::DistanceTooLarge { requested: 3 })
    );
    assert_eq!(
        index.fuzzy("quick fox", 1),
        Err(FuzzyError::ExpectedSingleToken { found: 2 })
    );
    assert_eq!(index.fuzzy("quick*", 1), Err(FuzzyError::PrefixNotSupported));
}

/// Random literals over words that are close to each other, against a slow search: look at
/// each word of the corpus, rank it with the exact search, and keep the best word of each
/// literal.
#[test]
fn agrees_with_a_naive_search_over_every_word() {
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};

    const WORDS: [&str; 12] = [
        "quit", "quid", "quick", "quack", "quiet", "quite", "cat", "cart", "chart", "cafe", "café",
        "care",
    ];
    fn distance(a: &[char], b: &[char]) -> usize {
        match (a, b) {
            ([], rest) | (rest, []) => rest.len(),
            ([x, a_rest @ ..], [y, b_rest @ ..]) if x == y => distance(a_rest, b_rest),
            ([_, a_rest @ ..], [_, b_rest @ ..]) => {
                1 + distance(a_rest, b_rest)
                    .min(distance(a_rest, b))
                    .min(distance(a, b_rest))
            }
        }
    }

    let mut rng = StdRng::seed_from_u64(2625);
    for _ in 0..20 {
        let data: String = (0..30)
            .map(|i| {
                let text: Vec<&str> = (0..rng.random_range(1..6))
                    .map(|_| WORDS[rng.random_range(0..WORDS.len())])
                    .collect();
                format!(
                    "<http://ex/{i}> <http://ex/title> \"{}\" .\n",
                    text.join(" ")
                )
            })
            .collect();
        let graph = Graph::load_str(&data, "ntriples").unwrap();
        let index = TextIndex::build(&graph);
        for query in ["quit", "cart", "quik", "caf", "xyz"] {
            for max_distance in 0..=2 {
                let mut expected = Vec::new();
                for word in WORDS {
                    let chars = |word: &str| word.chars().collect::<Vec<_>>();
                    let edits = distance(&chars(query), &chars(word)) as u8;
                    if edits <= max_distance {
                        let hits = index.search(word).into_iter();
                        expected.extend(hits.map(|hit| (edits, hit.score, word, hit.id)));
                    }
                }
                expected.sort_by(|a, b| {
                    (a.0.cmp(&b.0))
                        .then(b.1.total_cmp(&a.1))
                        .then(a.2.cmp(b.2))
                        .then(a.3.cmp(&b.3))
                });
                let mut seen = std::collections::HashSet::new();
                expected.retain(|hit| seen.insert(hit.3));
                let found = index.fuzzy(query, max_distance).unwrap();
                let found: Vec<(u8, f32, &str, u32)> = found
                    .iter()
                    .map(|hit| (hit.distance, hit.score, &*hit.term, hit.id))
                    .collect();
                assert_eq!(found, expected, "{query} within {max_distance}");
            }
        }
    }
}

#[cfg(feature = "engine")]
#[test]
fn fuzzy_magic_predicate_uses_default_and_explicit_distance() {
    use oxrdf::Term;
    use sparq_text::query_text;

    let graph = Graph::load_str(DATA, "ntriples").unwrap();
    let index = TextIndex::build(&graph);
    let query = |distance: Option<u8>| {
        let companion = distance
            .map(|n| format!("?title text:maxDistance {n} ."))
            .unwrap_or_default();
        query_text(
            &graph,
            &format!(
                "PREFIX text: <http://sparq.dev/text#>\n\
                 SELECT ?post WHERE {{\n\
                   ?post <http://ex/title> ?title .\n\
                   ?title text:fuzzy \"quikly\" .\n\
                   {companion}\n\
                 }}"
            ),
            &index,
        )
        .unwrap()
    };

    let default = query(None);
    assert_eq!(default.rows.len(), 1);
    assert!(matches!(
        &default.rows[0][0],
        Some(Term::NamedNode(node)) if node.as_str() == "http://ex/a"
    ));

    let widened = query(Some(2));
    let mut iris: Vec<&str> = widened
        .rows
        .iter()
        .map(|row| match &row[0] {
            Some(Term::NamedNode(node)) => node.as_str(),
            other => panic!("expected IRI, got {other:?}"),
        })
        .collect();
    iris.sort_unstable();
    assert_eq!(iris, ["http://ex/a", "http://ex/d"]);

    let exact = query(Some(0));
    assert!(exact.rows.is_empty());
}
