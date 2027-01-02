//! Metamorphic laws for the deterministic, model-free lexical entity linker.
//!
//! sq-588cl

use std::collections::BTreeSet;

use sparq_core::Graph;
use sparq_nlq::link::EntityLinker;

const ALICE: &str = "http://example.org/alice";
const BOB: &str = "http://example.org/bob";
const ACME: &str = "http://example.org/acme";

fn fixture_graph() -> Graph {
    let ntriples = r#"
<http://example.org/alice> <http://www.w3.org/2000/01/rdf-schema#label> "Alice Smith" .
<http://example.org/bob> <http://www.w3.org/2000/01/rdf-schema#label> "Bob Jones" .
<http://example.org/acme> <http://schema.org/name> "Acme Company" .
<http://example.org/alice> <http://example.org/worksFor> <http://example.org/acme> .
<http://example.org/bob> <http://example.org/worksFor> <http://example.org/acme> .
"#;
    Graph::load_str(ntriples, "ntriples").expect("fixture N-Triples parses")
}

fn generated_questions() -> Vec<String> {
    let words = [
        "alice", "smith", "bob", "jones", "acme", "company", "works", "for", "unknown", "galaxy",
    ];
    let mut questions = vec![String::new()];
    questions.extend(words.iter().map(|word| (*word).to_owned()));
    for left in words {
        for right in words {
            questions.push(format!("{left} {right}"));
        }
    }
    questions
}

#[test]
fn repeated_links_are_identical_and_fixture_grounded() {
    let graph = fixture_graph();
    let linker = EntityLinker::build(&graph, 2, 3);
    let fixture_entities = BTreeSet::from([ALICE, BOB, ACME]);
    let fixture_labels = BTreeSet::from(["Alice Smith", "Bob Jones", "Acme Company"]);

    for question in generated_questions() {
        let first = linker.link(&question);
        assert_eq!(first, linker.link(&question), "question: {question:?}");
        assert_eq!(first, linker.link(&question), "question: {question:?}");

        for entity in &first.entities {
            assert!(
                fixture_entities.contains(entity.iri.as_str()),
                "linked IRI was not in fixture for {question:?}: {}",
                entity.iri
            );
            assert!(
                fixture_labels.contains(entity.label.as_str()),
                "linked label was not in fixture for {question:?}: {}",
                entity.label
            );
        }
    }
}

#[test]
fn max_links_caps_entities_for_generated_questions() {
    let graph = fixture_graph();
    for max_links in 0..=3 {
        let linker = EntityLinker::build(&graph, 0, max_links);
        for question in generated_questions() {
            let linked = linker.link(&question);
            assert!(
                linked.entities.len() <= max_links,
                "{} entities exceeded cap {max_links} for {question:?}",
                linked.entities.len()
            );
        }
    }
}

#[test]
fn empty_input_and_empty_graph_fail_closed() {
    let graph = fixture_graph();
    assert!(EntityLinker::build(&graph, 2, 3).link("").is_empty());

    let empty = Graph::load_str("", "ntriples").expect("empty N-Triples parses");
    let linker = EntityLinker::build(&empty, 2, 3);
    for question in generated_questions() {
        assert!(
            linker.link(&question).is_empty(),
            "empty graph fabricated a link for {question:?}"
        );
    }
}

#[test]
fn label_ties_prefer_the_smaller_iri() {
    let graph = Graph::load_str(
        r#"@prefix r: <http://www.w3.org/2000/01/rdf-schema#> .
           <urn:a> r:label "Central", "West End" .
           <urn:z> r:label "Central", "West  End" ."#,
        "turtle",
    )
    .unwrap();
    let linker = EntityLinker::build(&graph, 0, 1);
    let hits = ["Central", "West End", "Where is Central?"]
        .map(|q| linker.link(q).entities[0].iri.to_string());
    assert_eq!(hits, ["<urn:a>"; 3]);
}

#[test]
fn explicit_iris_preserve_punctuation_and_scheme() {
    let graph = Graph::load_str(
        "<mailto:owner@example.org> <urn:p> <http://ex/Paris_(Texas)> .",
        "turtle",
    )
    .unwrap();
    let linker = EntityLinker::build(&graph, 0, 2).with_values();
    let hits = linker.link("Describe <http://ex/Paris_(Texas)> and <mailto:owner@example.org>.");
    let iris: Vec<_> = hits.entities.iter().map(|e| e.iri.as_str()).collect();
    assert_eq!(
        iris,
        ["http://ex/Paris_(Texas)", "mailto:owner@example.org"]
    );
}

#[test]
fn a_value_used_outside_labels_survives_entity_linking() {
    let graph = Graph::load_str(
        r#"<urn:a> <http://www.w3.org/2000/01/rdf-schema#label> "France" .
           <urn:b> <http://ex/country> "France"@en ."#,
        "turtle",
    )
    .unwrap();
    let linked = EntityLinker::build(&graph, 0, 2)
        .with_values()
        .link("France");
    assert_eq!(linked.entities.len(), 1);
    assert_eq!(linked.values.len(), 1);
    assert_eq!(linked.values[0].literal.language(), Some("en"));
}

#[test]
fn relation_only_prompts_identify_the_link_section() {
    let graph = fixture_graph();
    let hits = EntityLinker::build(&graph, 0, 2).link("works for");
    assert!(hits.entities.is_empty());
    let section = hits.to_prompt_section().unwrap();
    assert!(section.starts_with("# Linked from the question\n"));
    assert!(section.contains("<http://example.org/worksFor>"));
}

#[test]
fn explicit_iris_lead_without_duplicating_label_matches() {
    let graph = fixture_graph();
    let linker = EntityLinker::build(&graph, 0, 5).with_values();
    let linked = linker.link("Alice Smith <http://example.org/alice> and Bob Jones");
    let iris: Vec<_> = linked.entities.iter().map(|e| e.iri.as_str()).collect();
    assert_eq!(iris, [ALICE, BOB]);
    assert_eq!(linked.entities[0].mention, ALICE);
    assert!(linked.entities[1].exact);
}

#[test]
fn substring_links_choose_a_specific_label_and_stable_mention() {
    let graph = Graph::load_str(
        r#"@prefix r: <http://www.w3.org/2000/01/rdf-schema#> .
           @prefix skos: <http://www.w3.org/2004/02/skos/core#> .
           <urn:a> r:label "East York" .
           <urn:b> skos:prefLabel "North York" .
           <urn:c> skos:prefLabel "West York" .
           <urn:d> r:label "Amber River" ."#,
        "turtle",
    )
    .unwrap();
    let linker = EntityLinker::build(&graph, 0, 3);
    let linked = linker.link("York");
    assert_eq!(linked.entities.len(), 1);
    assert_eq!(linked.entities[0].label, "North York");
    assert!(!linked.entities[0].exact);
    let repeated = linker.link("River Amber");
    assert_eq!(repeated.entities.len(), 1);
    assert_eq!(repeated.entities[0].mention, "amber");
}

#[test]
fn shared_value_keeps_distinct_predicates_and_all_uses() {
    let graph = Graph::load_str(
        r#"<urn:a> <http://www.w3.org/2000/01/rdf-schema#label> "Green" ;
                   <urn:color> "Green" ;
                   <urn:tint> "Green" ;
                   <urn:paint> "Green" .
           <urn:b> <urn:color> "Green" ."#,
        "turtle",
    )
    .unwrap();
    let hits = EntityLinker::build(&graph, 0, 2)
        .with_values()
        .link("Green");
    assert_eq!(hits.entities.len(), 1);
    assert_eq!(hits.values.len(), 1);
    assert_eq!(hits.values[0].uses, 5);
    let predicates = &hits.values[0].predicates;
    assert_eq!(predicates.len(), 3);
    assert_eq!(
        predicates
            .iter()
            .map(|p| p.as_str())
            .collect::<BTreeSet<_>>()
            .len(),
        3
    );
}

#[test]
fn exact_values_include_the_last_allowed_character() {
    let word = "é".repeat(96);
    let graph = Graph::load_str(&format!("<urn:a> <urn:p> \"{word}\" ."), "turtle").unwrap();
    let hits = EntityLinker::build(&graph, 0, 1).with_values().link(&word);
    assert_eq!(hits.values[0].literal.value(), word);
}

#[test]
fn shared_labels_respect_priority_in_either_input_order() {
    let graph = Graph::load_str(
        r#"@prefix r: <http://www.w3.org/2000/01/rdf-schema#> .
           @prefix skos: <http://www.w3.org/2004/02/skos/core#> .
           <urn:z> r:label "Museum", "North Hill" .
           <urn:a> r:label "Museum" .
           <urn:b> skos:prefLabel "North  Hill" ."#,
        "turtle",
    )
    .unwrap();
    let linker = EntityLinker::build(&graph, 0, 2);
    assert_eq!(linker.link("Museum").entities[0].iri.as_str(), "urn:a");
    assert_eq!(linker.link("North Hill").entities[0].iri.as_str(), "urn:b");
}

#[test]
fn shared_relation_names_favor_the_most_used_predicate() {
    let graph = Graph::load_str(
        r#"@prefix a: <http://a/> .
           @prefix b: <http://b/> .
           a:first a:year 1 ; b:year 2 ; a:birthPlace 3 ; b:birthPlace 4 .
           a:second b:year 5 ; a:birthPlace 6 ."#,
        "turtle",
    )
    .unwrap();
    let hits = EntityLinker::build(&graph, 0, 2).link("year and birth place");
    let relations: Vec<_> = hits
        .relations
        .iter()
        .map(|r| (r.iri.as_str(), r.triples))
        .collect();
    assert_eq!(
        relations,
        [("http://a/birthPlace", 2), ("http://b/year", 2)]
    );
}

#[test]
fn value_index_stops_at_the_documented_object_limit() {
    use std::fmt::Write;

    let mut data = String::new();
    for value in 100_000..=200_000 {
        writeln!(data, "<urn:s> <urn:p> {value} .").unwrap();
    }
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let boundary: Vec<_> = graph
        .iter_ids_sorted(2)
        .skip(99_999)
        .map(|[_, _, id]| match graph.dict().term(id) {
            oxrdf::Term::Literal(lit) => lit.value().to_owned(),
            other => panic!("expected an integer, got {other}"),
        })
        .collect();
    assert_eq!(boundary.len(), 2);
    let linker = EntityLinker::build(&graph, 0, 2).with_values();
    assert_eq!(linker.link(&boundary[0]).values.len(), 1);
    assert!(linker.link(&boundary[1]).values.is_empty());
}
