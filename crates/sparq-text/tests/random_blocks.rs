//! `text:` patterns in blocks of triple patterns and property paths, in any order, and with
//! language tags, on random data.
#![cfg(feature = "engine")]

use rand::prelude::*;
use sparq_core::Graph;
use sparq_text::{query_text, DatasetIndex, TextIndex};

const WORDS: [&str; 4] = ["ant", "bee", "cat", "dog"];

/// Texts of some subjects, with links between the subjects, in two graphs.
fn random_data(random: &mut StdRng) -> Graph {
    let mut data = String::new();
    for _ in 0..random.random_range(6..16) {
        let graph = ["", "<urn:g>"].choose(random).unwrap();
        let [subject, other] = [0; 2].map(|_| random.random_range(0..4));
        if random.random_bool(0.3) {
            data += &format!("<urn:s{subject}> <urn:link> <urn:s{other}> {graph} .\n");
        } else {
            let count = random.random_range(1..5);
            let words: Vec<&str> = (0..count).map(|_| *WORDS.choose(random).unwrap()).collect();
            let tag = ["", "@en", "@en-GB", "@eng", "@fr"].choose(random).unwrap();
            let text = words.join(" ");
            data += &format!("<urn:s{subject}> <urn:text> \"{text}\"{tag} {graph} .\n");
        }
    }
    Graph::load_dataset(&data, "nquads").unwrap()
}

/// The rows of a query, sorted. The columns are in the order of `SELECT`.
fn rows(graph: &Graph, query: &str) -> Result<Vec<String>, String> {
    let query = format!("PREFIX text: <http://sparq.dev/text#> SELECT {query}");
    let result = query_text(graph, &query, &DatasetIndex::build(graph))?;
    let mut rows: Vec<String> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort_unstable();
    Ok(rows)
}

/// A property path splits a block into several basic graph patterns. Wherever it stands, a
/// score and a slop belong to their match.
#[test]
fn the_order_in_a_block_changes_nothing() {
    let mut random = StdRng::seed_from_u64(2874);
    let mut found = 0;
    for _ in 0..300 {
        let graph = random_data(&mut random);
        let words: Vec<&str> = WORDS.sample(&mut random, 2).copied().collect();
        let mut block = [
            "?a <urn:link>* ?b".to_owned(),
            "?b <urn:link>? ?c".to_owned(),
            "?a <urn:text> ?t".to_owned(),
            "?c <urn:text> ?u".to_owned(),
            format!("?t text:matches \"{}\"", words[0]),
            "?t text:score ?score".to_owned(),
            format!("?u text:near \"{} {}\"", words[0], words[1]),
            "?u text:slop 1".to_owned(),
            "?u text:score ?near".to_owned(),
        ];
        // Each match and its companions one after the other.
        let expected = [("{", "}"), ("{ GRAPH ?g {", "} }")].map(|(open, close)| {
            let query = move |block: &[String]| {
                let block = block.join(" . ");
                format!("?g ?a ?b ?c ?t ?u ?score ?near {open} {block} {close}")
            };
            let expected = rows(&graph, &query(&block)).unwrap();
            found += expected.len();
            (query, expected)
        });
        for _ in 0..4 {
            block.shuffle(&mut random);
            for (query, expected) in &expected {
                assert_eq!(
                    rows(&graph, &query(&block)).as_ref(),
                    Ok(expected),
                    "{block:?}"
                );
            }
        }
    }
    assert!(found > 300, "{found}");
}

/// A query string with a language tag finds what the same search with `LANGMATCHES` finds.
#[test]
fn a_language_tag_searches_in_that_language() {
    let mut random = StdRng::seed_from_u64(2874);
    let mut found = [0; 4];
    for _ in 0..300 {
        let graph = random_data(&mut random);
        let words: Vec<&str> = WORDS.sample(&mut random, 2).copied().collect();
        for (tag, found) in ["en", "EN-gb", "eng", "de"].iter().zip(&mut found) {
            for search in [
                format!("?t text:matches \"{}\"TAG ; text:score ?score", words[0]),
                format!(
                    "?t text:matchesAny \"{} {}*\"TAG ; text:score ?score",
                    words[0], words[1]
                ),
                format!("?t text:phrase \"{} {}\"TAG", words[0], words[1]),
                format!(
                    "?t text:near \"{} {}\"TAG ; text:slop 2",
                    words[0], words[1]
                ),
                #[cfg(feature = "fuzzy")]
                format!("?t text:fuzzy \"{}s\"TAG ; text:score ?score", words[0]),
            ] {
                let tagged = search.replace("TAG", &format!("@{tag}"));
                let plain = search.replace("TAG", "");
                for (open, close) in [("", ""), ("GRAPH ?g {", "}")] {
                    let tagged = rows(
                        &graph,
                        &format!("?g ?t ?score {{ {open} {tagged} {close} }}"),
                    )
                    .unwrap();
                    let filter = format!("FILTER(LANGMATCHES(LANG(?t), \"{tag}\"))");
                    let query = format!("?g ?t ?score {{ {open} {plain} {filter} {close} }}");
                    assert_eq!(Ok(&tagged), rows(&graph, &query).as_ref(), "{tag} {search}");
                    *found += tagged.len();
                }
            }
        }
    }
    assert!(
        found[..3].iter().all(|&found| found > 300) && found[3] == 0,
        "{found:?}"
    );
}

#[test]
fn a_companion_needs_one_match_that_it_can_belong_to() {
    let data = "<urn:a> <urn:text> \"ant bee\" .\n<urn:a> <urn:link> <urn:a> .\n";
    let graph = Graph::load_dataset(data, "nquads").unwrap();
    let path = "?a <urn:link>+ ?a";
    let [ant, bee] = ["ant", "bee"].map(|word| format!("?t text:matches \"{word}\""));
    for (pattern, expected) in [
        // Each score stands beside its own match.
        (
            format!("{ant} ; text:score ?r . {path} . {bee} ; text:score ?s"),
            Ok(1),
        ),
        (format!("{ant} . {path} . {bee} ; text:score ?s"), Ok(1)),
        (
            format!("{ant} . {path} . {bee} . {path} . ?t text:score ?s"),
            Err("ambiguous"),
        ),
        (
            format!("{ant} . {path} . ?u text:score ?s"),
            Err("?u has no text:matches"),
        ),
        (
            format!("{path} . ?t text:score ?s"),
            Err("?t has no text:matches"),
        ),
        // Something else than a path ends the block.
        (
            format!("{ant} OPTIONAL {{ {path} }} ?t text:score ?s"),
            Err("?t has no text:matches"),
        ),
        (
            format!("{ant} . {path} . VALUES ?x {{ 1 }} ?t text:score ?s"),
            Err("?t has no text:matches"),
        ),
        (
            format!("{ant} . VALUES ?x {{ 1 }} {bee} . {path} . ?t text:score ?s"),
            Ok(1),
        ),
        (
            format!("{ant} . {path} . ?t text:scores ?s"),
            Err("unknown magic predicate"),
        ),
        // A text is not a score.
        (
            format!("{ant} ; text:score ?t"),
            Err("?t needs another variable"),
        ),
    ] {
        let query = format!("PREFIX text: <http://sparq.dev/text#> SELECT * {{ {pattern} }}");
        let index = TextIndex::build(&graph);
        match (query_text(&graph, &query, &index), expected) {
            (Ok(result), Ok(expected)) => assert_eq!(result.len(), expected, "{query}"),
            (Err(error), Err(expected)) => assert!(error.contains(expected), "{query}: {error}"),
            (result, _) => panic!("{query}: {:?}", result.map(|result| result.len())),
        }
    }
}
