//! Completion results on small fixtures, and against a naive scan of generated data.
use oxrdf::{NamedNode, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::TermParts;
use sparq_core::Graph;
use sparq_text::{Candidate, CandidateKind, CompletionConfig, CompletionIndex, CompletionQuery};

const PREFIXES: &str = "@prefix ex: <http://example.com/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix skos: <http://www.w3.org/2004/02/skos/core#> .
";

fn load(body: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{body}"), "turtle").unwrap()
}

fn fixture() -> Graph {
    load(
        r#"ex:AlphaOne ex:related ex:AlphaTwo .
        ex:labelledOne rdfs:label "Alpine"@en .
        ex:labelledTwo skos:prefLabel "Albatross" ."#,
    )
}

fn id(graph: &Graph, iri: &str) -> u32 {
    graph
        .id_of(&NamedNode::new_unchecked(iri).into())
        .unwrap_or_else(|| panic!("{iri} is not in the graph"))
}

/// The matched entities as `(IRI without the example namespace, original label if any)`.
fn found(graph: &Graph, query: &CompletionQuery<'_>) -> Vec<(String, Option<String>)> {
    let index = CompletionIndex::build(graph);
    index
        .complete(graph, query)
        .iter()
        .map(|c| {
            let Term::NamedNode(iri) = graph.dict().term(c.id) else {
                panic!("a completion must be an IRI")
            };
            let label = match c.kind {
                CandidateKind::Label { literal, .. } => match graph.dict().term(literal) {
                    Term::Literal(l) => Some(l.value().to_owned()),
                    other => panic!("{other} is not a label"),
                },
                _ => None,
            };
            (iri.as_str().replace("http://example.com/", ""), label)
        })
        .collect()
}

fn iris(graph: &Graph, query: &CompletionQuery<'_>) -> Vec<String> {
    found(graph, query)
        .into_iter()
        .map(|(iri, _)| iri)
        .collect()
}

#[test]
fn ranks_local_names_and_labels_together() {
    let graph = fixture();
    let index = CompletionIndex::build(&graph);
    let local = |iri: &str, key: &str| Candidate {
        id: id(&graph, iri),
        key: key.into(),
        kind: CandidateKind::LocalName,
        score: 0.0,
        edits: 0,
    };
    let label = |iri: &str, key: &str, predicate: &str, literal: oxrdf::Literal| Candidate {
        kind: CandidateKind::Label {
            predicate: id(&graph, predicate),
            literal: graph.id_of(&literal.into()).unwrap(),
        },
        ..local(iri, key)
    };
    let expected = vec![
        label(
            "http://example.com/labelledTwo",
            "albatross",
            "http://www.w3.org/2004/02/skos/core#prefLabel",
            oxrdf::Literal::new_simple_literal("Albatross"),
        ),
        local("http://example.com/AlphaOne", "alphaone"),
        local("http://example.com/AlphaTwo", "alphatwo"),
        label(
            "http://example.com/labelledOne",
            "alpine",
            "http://www.w3.org/2000/01/rdf-schema#label",
            oxrdf::Literal::new_language_tagged_literal_unchecked("Alpine", "en"),
        ),
    ];
    for typed in ["al", "AL"] {
        assert_eq!(
            index.complete(&graph, &CompletionQuery::new(typed, 10)),
            expected
        );
    }
    assert_eq!(
        index.complete(&graph, &CompletionQuery::new("al", 2)),
        expected[..2]
    );
    assert!(index
        .complete(&graph, &CompletionQuery::new("al", 0))
        .is_empty());
    // Seven IRIs under two keys each, and two labels.
    assert_eq!(index.len(), 16);
    assert!(!index.is_empty());
    assert!(index.heap_bytes() > 0);
}

#[test]
fn an_empty_graph_has_no_candidates() {
    let graph = load("");
    let index = CompletionIndex::build(&graph);
    assert!(index.is_empty());
    assert_eq!((index.len(), index.heap_bytes()), (0, 0));
    assert!(index
        .complete(&graph, &CompletionQuery::new("", 10))
        .is_empty());
}

#[test]
fn scores_reorder_and_nan_counts_as_zero() {
    let graph = fixture();
    let scores = FxHashMap::from_iter([
        (id(&graph, "http://example.com/AlphaTwo"), 2.5),
        (id(&graph, "http://example.com/AlphaOne"), f64::NAN),
    ]);
    let query = CompletionQuery {
        scores: Some(&scores),
        ..CompletionQuery::new("al", 10)
    };
    assert_eq!(
        iris(&graph, &query),
        ["AlphaTwo", "labelledTwo", "AlphaOne", "labelledOne"]
    );
}

#[test]
fn compares_case_folded_and_canonically_composed_text() {
    let graph = load(
        "ex:a rdfs:label \"Stra\u{df}e\" . ex:b rdfs:label \"\u{39f}\u{3b4}\u{3cc}\u{3c2}\" .
        ex:c rdfs:label \"Cafe\u{301} Noir\" . ex:d rdfs:label \"x\u{302}y\" .
        ex:e rdfs:label \"\u{390}\" . ex:f rdfs:label \"\u{1fb4}\" .",
    );
    for (typed, expected) in [
        ("STRASSE", "a"),
        ("stra\u{df}", "a"),
        // A sigma is final only at the end of a word, so what is typed so far may differ.
        ("\u{39f}\u{394}\u{38c}\u{3a3}", "b"),
        ("\u{3bf}\u{3b4}\u{3cc}\u{3c3}", "b"),
        ("CAF\u{c9}", "c"),
        ("cafe\u{301} n", "c"),
        ("X\u{302}", "d"),
        ("\u{3b1}\u{345}\u{301}", "f"),
        // Changing the case can leave a composed letter in pieces.
        ("\u{3aa}\u{301}", "e"),
    ] {
        assert_eq!(
            iris(&graph, &CompletionQuery::new(typed, 10)),
            [expected],
            "{typed}"
        );
    }
    // The accent belongs to the letter before it.
    for typed in ["cafe", "x"] {
        assert!(
            iris(&graph, &CompletionQuery::new(typed, 10)).is_empty(),
            "{typed}"
        );
    }
    let typo = CompletionQuery {
        max_edits: 1,
        ..CompletionQuery::new("cafe", 10)
    };
    assert_eq!(iris(&graph, &typo), ["c"]);
}

#[test]
fn finds_percent_encoded_and_colon_separated_local_names() {
    let graph = load(
        "<http://example.com/Caf%C3%A9> ex:p <http://example.com/bad%FFbytes> .
        <urn:isbn:0451450523> ex:p ex:o .",
    );
    for typed in ["caf\u{e9}", "caf%c3", "http://example.com/caf%C3"] {
        assert_eq!(
            iris(&graph, &CompletionQuery::new(typed, 10)),
            ["Caf%C3%A9"],
            "{typed}"
        );
    }
    assert_eq!(
        iris(&graph, &CompletionQuery::new("bad", 10)),
        ["bad%FFbytes"]
    );
    assert_eq!(
        iris(&graph, &CompletionQuery::new("0451", 10)),
        ["urn:isbn:0451450523"]
    );
}

#[test]
fn blank_nodes_and_values_that_are_not_text_are_left_out() {
    let graph = load(
        r#"_:hidden rdfs:label "Hidden" ; ex:p ex:visible .
        ex:visible rdfs:label 42 , "" , [] , ex:other ; ex:q "Not a label" ."#,
    );
    let index = CompletionIndex::build(&graph);
    let all = index.complete(&graph, &CompletionQuery::new("", usize::MAX));
    assert!(!all.is_empty());
    for candidate in all {
        assert!(matches!(
            graph.dict().term_parts(candidate.id),
            TermParts::Iri { .. }
        ));
        assert!(!matches!(candidate.kind, CandidateKind::Label { .. }));
    }
}

#[test]
fn languages_filter_labels_and_order_what_is_left() {
    let graph = load(
        r#"ex:e1 rdfs:label "Rot"@de . ex:e2 rdfs:label "Rota"@en-GB .
        ex:e3 rdfs:label "Rotate" . ex:rotor ex:p "Rotten"@en .
        ex:e4 rdfs:label "Roti"@eng ."#,
    );
    let ask = |languages: &[&str]| {
        iris(
            &graph,
            &CompletionQuery {
                languages,
                ..CompletionQuery::new("rot", 10)
            },
        )
    };
    assert_eq!(ask(&[]), ["e1", "e2", "e3", "e4", "rotor"]);
    // `en` covers `en-GB` but not `eng`; what has no language is kept, after the preferred ones.
    assert_eq!(ask(&["EN"]), ["e2", "e3", "rotor"]);
    assert_eq!(ask(&["en", "de"]), ["e2", "e1", "e3", "rotor"]);
    assert_eq!(ask(&["de", "*"]), ["e1", "e2", "e4", "e3", "rotor"]);
}

#[test]
fn distinct_entities_keep_their_best_candidate() {
    let graph = load(
        r#"ex:alice rdfs:label "Alice"@fr , "Alice Smith"@en ; skos:prefLabel "Alice"@en .
        ex:alina ex:p ex:o ."#,
    );
    let mut query = CompletionQuery {
        languages: &["en"],
        ..CompletionQuery::new("ali", 2)
    };
    assert_eq!(iris(&graph, &query), ["alice", "alice"]);
    query.distinct_entities = true;
    assert_eq!(
        found(&graph, &query),
        [
            ("alice".into(), Some("Alice".into())),
            ("alina".into(), None)
        ]
    );
}

#[test]
fn a_candidate_found_by_its_iri_can_show_a_label() {
    let graph = load(
        r#"ex:tree skos:prefLabel "Baum"@de , "tree"@en ; rdfs:label "Arbre"@fr , "a"@en .
        ex:trek ex:p 1 ."#,
    );
    let index = CompletionIndex::build(&graph);
    let shown = |typed: &str, languages: &[&str]| {
        let query = CompletionQuery {
            distinct_entities: true,
            ..CompletionQuery::new(typed, 1)
        };
        let candidate = index.complete(&graph, &query).remove(0);
        let label = index.label(&graph, &candidate, languages)?;
        Some(graph.dict().term(label).to_string())
    };
    assert_eq!(
        shown("http://example.com/tree", &["de"]).unwrap(),
        "\"Baum\"@de"
    );
    // Among equally good languages the first predicate's label wins, then the smaller text.
    assert_eq!(
        shown("http://example.com/tree", &["en"]).unwrap(),
        "\"a\"@en"
    );
    assert_eq!(
        shown("http://example.com/tree", &[]).unwrap(),
        "\"Arbre\"@fr"
    );
    assert_eq!(shown("http://example.com/tree", &["it"]), None);
    assert_eq!(shown("trek", &[]), None);
    // A label that matched is shown even when another would be preferred.
    assert_eq!(shown("bau", &["en"]).unwrap(), "\"Baum\"@de");
}

#[test]
fn label_predicates_are_configurable() {
    let graph = load(r#"ex:x ex:name "Zanzibar" ; rdfs:label "Zebra" ."#);
    let name = NamedNode::new_unchecked("http://example.com/name");
    let index = CompletionIndex::build_with(
        &graph,
        CompletionConfig {
            label_predicates: vec![name.clone(), name.clone()],
        },
    );
    assert_eq!(index.config().label_predicates, [name]);
    let hits = index.complete(&graph, &CompletionQuery::new("z", 10));
    assert_eq!(hits.len(), 1);
    assert_eq!(&*hits[0].key, "zanzibar");
}

#[test]
fn typos_rank_after_exact_matches_and_need_enough_text() {
    let graph = load(
        r#"ex:e1 rdfs:label "Berlin Mitte" . ex:e2 rdfs:label "Merlin" . ex:e3 rdfs:label "Brolin" ."#,
    );
    let scores = FxHashMap::from_iter([(id(&graph, "http://example.com/e2"), 9.0)]);
    let ask = |prefix, max_edits| {
        iris(
            &graph,
            &CompletionQuery {
                max_edits,
                scores: Some(&scores),
                ..CompletionQuery::new(prefix, 10)
            },
        )
    };
    assert_eq!(ask("berlin", 0), ["e1"]);
    assert_eq!(ask("berlin", 1), ["e1", "e2"]);
    assert_eq!(ask("brelin", 1), ["e3"]);
    assert_eq!(ask("brelin", 2), ["e3", "e1"]);
    assert_eq!(ask("brelin", 200), ["e3", "e1"]);
    // A namespace does not make a short name long enough.
    assert_eq!(ask("http://example.com/e4", 2), [""; 0]);
    // Two characters are too few for one typo, five too few for two.
    assert_eq!(ask("xe", 2), [""; 0]);
    assert_eq!(ask("brlen", 2), [""; 0]);
}

/// The order of results must not depend on dictionary ids, which follow load order.
#[test]
fn ties_do_not_depend_on_load_order() {
    let mut lines: Vec<String> = (0..40)
        .flat_map(|i| {
            ["Same", "SAME", "same"]
                .map(|label| format!("<http://example.com/{i}/same> rdfs:label \"{label}\"@en ."))
        })
        .collect();
    let query = CompletionQuery::new("same", 200);
    let forward = found(&load(&lines.join("\n")), &query);
    lines.reverse();
    // Each IRI is found by its local name and by three labels, in code point order.
    assert_eq!(forward.len(), 160);
    let labels: Vec<Option<&str>> = forward[..4].iter().map(|(_, l)| l.as_deref()).collect();
    assert_eq!(labels, [None, Some("SAME"), Some("Same"), Some("same")]);
    assert_eq!(found(&load(&lines.join("\n")), &query), forward);
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % n
    }

    /// Short words over a small alphabet, so that beginnings and typos collide often.
    fn word(&mut self, max: usize) -> String {
        const LETTERS: [&str; 8] = [
            "a", "b", "c", "A", "\u{e9}", "e\u{301}", "\u{df}", "\u{302}",
        ];
        (0..1 + self.below(max))
            .map(|_| LETTERS[self.below(8)])
            .collect()
    }
}

/// Textbook edit distance between whole strings.
fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let replace = previous + usize::from(x != y);
            previous = row[j + 1];
            row[j + 1] = replace.min(previous + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// Looks at every key, and at every beginning of it that does not split an accented letter.
/// The keys themselves are read through an unrestricted request.
#[test]
fn agrees_with_a_naive_scan() {
    let mut rng = Lcg(0x5eed_c0de);
    let mut body = String::new();
    for i in 0..400 {
        body += &format!(
            "<http://e/{}> rdfs:label \"{}\"@en .\n",
            i % 90,
            rng.word(9)
        );
    }
    // More matches than the ranking buffer holds.
    for i in 0..5000 {
        body += &format!("<http://e/abc{i}> ex:p \"v\" .\n");
    }
    let graph = load(&body);
    let index = CompletionIndex::build(&graph);
    let scores: FxHashMap<u32, f64> = (1..=graph.dict().len() as u32)
        .filter(|id| id % 3 == 0)
        .map(|id| (id, f64::from(id % 7)))
        .collect();
    let everything = index.complete(
        &graph,
        &CompletionQuery {
            scores: Some(&scores),
            ..CompletionQuery::new("", usize::MAX)
        },
    );
    assert_eq!(everything.len(), index.len());

    let mut non_exact = 0;
    for round in 0..150 {
        let typed = rng.word(9);
        // The folded form of what was typed, by asking an index that holds only that.
        let single = load(&format!("ex:x rdfs:label \"{typed}\" ."));
        let folded: Vec<char> = CompletionIndex::build(&single)
            .complete(&single, &CompletionQuery::new(&typed, 1))[0]
            .key
            .chars()
            .collect();
        let max_edits = (round % 3) as u8;
        let budget = usize::from(max_edits).min(folded.len() / 3);
        let distinct = round % 2 == 0;
        let limit = [1, 10, usize::MAX][rng.below(3)];

        let mut expected: Vec<Candidate> = everything
            .iter()
            .filter_map(|candidate| {
                let key: Vec<char> = candidate.key.chars().collect();
                let edits = (0..=key.len())
                    // Lengths this far apart are that many typos apart already.
                    .filter(|end| end.abs_diff(folded.len()) <= budget)
                    .filter(|&end| !matches!(key.get(end), Some('\u{300}'..='\u{36f}')))
                    .map(|end| distance(&folded, &key[..end]))
                    .min()?;
                (edits <= budget).then(|| Candidate {
                    edits: edits as u8,
                    ..candidate.clone()
                })
            })
            .collect();
        // Stable, so the order within one distance stays the one `everything` came in.
        expected.sort_by_key(|c| c.edits);
        if distinct {
            let mut seen = FxHashSet::default();
            expected.retain(|c| seen.insert(c.id));
        }
        expected.truncate(limit);
        non_exact += expected.iter().filter(|c| c.edits > 0).count();

        let actual = index.complete(
            &graph,
            &CompletionQuery {
                prefix: &typed,
                limit,
                scores: Some(&scores),
                languages: &[],
                max_edits,
                distinct_entities: distinct,
            },
        );
        assert_eq!(actual, expected, "{typed:?} with {max_edits} edits");
    }
    assert!(non_exact > 100, "the generated data must exercise typos");
}

#[test]
fn candidate_kinds_have_stable_names() {
    assert_eq!(CandidateKind::Iri.name(), "iri");
    assert_eq!(CandidateKind::LocalName.name(), "localName");
    assert_eq!(
        CandidateKind::Label {
            predicate: 1,
            literal: 2
        }
        .name(),
        "label"
    );
}

#[test]
fn a_percent_sign_that_decodes_to_itself_is_offered_once() {
    let graph = Graph::load_str("<http://e/a%zz> <http://e/p> <http://e/o> .", "ntriples").unwrap();
    let query = CompletionQuery::new("a%", 10);
    assert_eq!(iris(&graph, &query), ["http://e/a%zz"]);
}
