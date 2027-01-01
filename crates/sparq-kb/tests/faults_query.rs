#![cfg(feature = "query")]

use sparq_core::Graph;
use sparq_kb::query::{ask_pkg, canned, load_pkg_with_tree, nl_tool};

#[test]
fn nested_predicates_affect_grounding() {
    let graph = Graph::load_str("<urn:a> <urn:p> <urn:b> .", "turtle").unwrap();
    let results = [
        "SELECT ?s WHERE { ?s <urn:p> ?o } ORDER BY DESC(EXISTS { ?s <urn:missing> ?v })",
        "SELECT (COUNT(EXISTS { ?s <urn:missing> ?v }) AS ?n) WHERE { ?s <urn:p> ?o }",
    ]
    .map(|query| nl_tool::run_raw(&graph, query).unwrap());
    for result in results {
        assert_eq!(
            result.ungrounded_iris,
            ["urn:missing"],
            "{}",
            result.executed_sparql
        );
        assert_eq!(result.confidence, nl_tool::Confidence::Ungrounded);
    }
}

#[test]
fn multiline_argument_matches_one_literal() {
    let graph = Graph::load_str(
        r#"<urn:t> a <https://sparq.dev/ns/pkg#Task> ;
            <http://purl.org/dc/terms/identifier> "one\r\ntwo" .
           <urn:u> <https://sparq.dev/ns/pkg#dependsOn> <urn:t> ;
            <http://purl.org/dc/terms/identifier> "other" ;
            <https://sparq.dev/ns/pkg#status> <urn:open> ."#,
        "turtle",
    )
    .unwrap();
    let query = canned::TASK_BLOCKS.render(Some("one\r\ntwo"));
    assert_eq!(ask_pkg(&graph, &query).unwrap().len(), 1);
}

#[test]
fn a_new_title_preserves_the_existing_abstract() {
    let tree = r#"<https://sparq.dev/ns/pkg/kb#skill-http-server>
        <http://purl.org/dc/terms/title> "Updated" ."#;
    let graph = load_pkg_with_tree(Some(tree), &[]).unwrap();
    let result = ask_pkg(
        &graph,
        r#"PREFIX dc: <http://purl.org/dc/terms/>
        SELECT ?title ?text WHERE {
          <https://sparq.dev/ns/pkg/kb#skill-http-server> dc:title ?title ; dc:abstract ?text
        }"#,
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(
        result.rows[0][0].as_ref().unwrap().to_string(),
        r#""Updated""#
    );
}

#[test]
fn empty_local_name_keeps_the_iri_visible() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let query = "SELECT ?label ?source WHERE { VALUES (?label ?source) { (\"Name\" <https://example.org/>) } }";
    let result = nl_tool::run_raw(&graph, query).unwrap();
    let rows = ask_pkg(&graph, query).unwrap();
    let report = sparq_kb::query::citations::render_citations(&graph, &rows);
    assert!(report
        .rendered_text
        .contains("[source: https://example.org/]"));
    assert!(result.answer.contains("https://example.org/"));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pkg-query"))
        .args(["--no-tree", "--sparql", query])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("Name  |  https://example.org/"));
}

#[test]
fn nested_expressions_and_paths_report_only_local_vocabulary() {
    let query = spargebra::SparqlParser::new().parse_query(
        "SELECT ?s WHERE {
            ?s (<urn:p>|^<urn:q>)+ <urn:object> .
            FILTER(COALESCE(IF(!EXISTS { ?s <urn:negative> ?z } || STR(EXISTS { ?s <urn:flag> ?x }) IN ('true'),
                               EXISTS { ?s <urn:yes> ?y }, false), false))
            SERVICE <https://example.org/> { ?s <urn:remote> ?z }
        }"
    ).unwrap();
    let mut iris = nl_tool::resolved_iris(&query);
    iris.sort();
    assert_eq!(
        iris,
        ["urn:flag", "urn:negative", "urn:p", "urn:q", "urn:yes"]
    );
}

#[test]
fn summaries_limit_rows_and_characters() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let full = "é".repeat(110);
    for (extra, suffix) in [("", ""), ("6 7", "\n… and 2 more row(s).")] {
        let query =
            format!(r#"SELECT ?v WHERE {{ VALUES ?v {{ "{full}" "{full}x" 3 4 5 {extra} }} }}"#);
        let result = nl_tool::run_raw(&graph, &query).unwrap();
        assert!(
            result
                .answer
                .ends_with(&format!("\n- {full}\n- {full}…\n- 3\n- 4\n- 5{suffix}")),
            "{}",
            result.answer
        );
    }
}

#[test]
fn hints_exclude_the_term_and_merge_overlapping_suggestions() {
    let graph = Graph::load_str(
        "<http://ex/cat> <http://ex/mat> <http://ex/hat> .",
        "turtle",
    )
    .unwrap();
    assert_eq!(
        nl_tool::nearest_known(&graph, "http://ex/cat"),
        ["http://ex/hat", "http://ex/mat"]
    );
    let result = nl_tool::run_raw(
        &graph,
        "SELECT ?s WHERE { ?s <http://ex/rat> ?x ; <http://ex/bat> ?y }",
    )
    .unwrap();
    assert_eq!(
        result.hints,
        ["http://ex/cat", "http://ex/hat", "http://ex/mat"]
    );
}

#[test]
fn missing_canned_vocabulary_remains_visible() {
    let graph = Graph::load_str("<urn:a> a <https://sparq.dev/ns/pkg#Task> .", "turtle").unwrap();
    let result = nl_tool::run_canned(&graph, "task-blocks", None).unwrap();
    assert_eq!(result.confidence, nl_tool::Confidence::Canned);
    assert!(!result
        .ungrounded_iris
        .iter()
        .any(|iri| iri.ends_with("#Task")));
    assert!(result
        .ungrounded_iris
        .iter()
        .any(|iri| iri.ends_with("#dependsOn")));
}

#[test]
fn exactly_the_tree_queries_require_the_graph() {
    for query in canned::ALL {
        let expected = matches!(
            query.name,
            "skills-covering" | "crate-dependents" | "conformance-floors" | "records-citing"
        );
        assert_eq!(query.needs_tree(), expected, "{}", query.name);
    }
}
