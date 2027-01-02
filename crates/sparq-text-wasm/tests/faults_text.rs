use sparq_text_wasm::{TermCompletion, TextSearch};

#[test]
fn ask_returns_a_boolean() {
    let data = r#"<urn:s> <urn:p> "red fox" ."#;
    for (word, expected) in [("fox", true), ("dog", false)] {
        let query = format!(r#"ASK {{ ?o <http://sparq.dev/text#matches> "{word}" }}"#);
        let answer = TextSearch::query(data, "turtle", &query).unwrap();
        assert_eq!(answer, format!(r#"{{"head":{{}},"boolean":{expected}}}"#));
    }
    let empty = TextSearch::query(data, "turtle", "SELECT * WHERE {}").unwrap();
    assert!(empty.contains(r#""bindings":[{}]"#));
}

#[test]
fn completion_counts_triples_mentioning_each_entity() {
    let terms = TermCompletion::new(
        "<urn:itemA> <urn:itemA> <urn:itemA> .
         <urn:itemB> <urn:p> 1, 2 .",
        "turtle",
    )
    .unwrap();
    assert_eq!(
        terms.complete("urn:item", 1, vec![], 0),
        r#"[{"iri":"urn:itemB","kind":"iri","edits":0}]"#
    );
}

#[test]
fn named_graph_stats_and_directional_search() {
    let data = r#"_:s <urn:p> "hello"@en--ltr <urn:g> ."#;
    let stats = TextSearch::index_stats(data, "nquads").unwrap();
    assert!(stats.starts_with(r#"{"docs":1,"tokens":1,"heapBytes":"#));
    assert!(stats.ends_with(r#","hasPositions":true}"#));
    let answer = TextSearch::query(
        data,
        "nquads",
        r#"SELECT ?s ?o { ?s <urn:p> ?o . ?o <http://sparq.dev/text#matches> "hello" }"#,
    )
    .unwrap();
    assert!(answer.contains(r#""type":"bnode""#), "{answer}");
    assert!(
        answer.contains(r#""xml:lang":"en","its:dir":"ltr""#),
        "{answer}"
    );
}

#[test]
fn completion_filters_label_languages() {
    let terms = TermCompletion::new(
        r#"<urn:x> <https://schema.org/name> "Blue"@en, "Bleu"@fr ."#,
        "turtle",
    )
    .unwrap();
    assert_eq!(terms.complete("blu", 1, vec!["fr".into()], 0), "[]");
    assert!(terms
        .complete("bl", 1, vec!["fr".into()], 0)
        .contains("Bleu"));
}
