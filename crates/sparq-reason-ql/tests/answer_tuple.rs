//! Evaluate the complete projected rows, including the columns restored by BIND.
#![cfg(feature = "experimental")]

use oxrdf::Triple;
use spargebra::SparqlParser;
use sparq_core::Graph;
use sparq_engine::{query_prepared, PreparedQuery};
use sparq_reason_ql::{rewrite, rewrite_production, TBox};

const ONTOLOGY: &str = "
    @prefix : <urn:ex:> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    :A rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom owl:Thing ] .
    :q owl:inverseOf :p .
";

fn check(data: &str, query: &str, expected: &[&str]) {
    let doc = format!("{ONTOLOGY} {data}");
    let triples: Vec<Triple> = oxttl::TurtleParser::new()
        .for_slice(doc.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(TBox::extract(&triples).fully_captured());
    let graph = Graph::load_str(&doc, "turtle").unwrap();
    let parsed = SparqlParser::new()
        .parse_query(&format!("PREFIX : <urn:ex:> {query}"))
        .unwrap();
    for rewrite in [rewrite, rewrite_production] {
        let rewritten = rewrite(&parsed, &triples).unwrap().query;
        let text = rewritten.to_string();
        for prepared in [
            PreparedQuery::from(rewritten),
            PreparedQuery::parse(&text).unwrap(),
        ] {
            let result = query_prepared(&graph, &prepared).unwrap();
            let mut rows: Vec<_> = result
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|term| term.as_ref().expect("unbound answer").to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            rows.sort();
            assert_eq!(rows, expected, "{text}");
        }
    }
}

#[test]
fn shared_witness_adds_the_diagonal_and_keeps_the_product() {
    check(
        ":a a :A . :b a :A ; :p :z . :c :p :z .",
        "SELECT ?x ?y WHERE { ?x :p ?z . ?y :p ?z }",
        &[
            "<urn:ex:a> <urn:ex:a>",
            "<urn:ex:b> <urn:ex:b>",
            "<urn:ex:b> <urn:ex:c>",
            "<urn:ex:c> <urn:ex:b>",
            "<urn:ex:c> <urn:ex:c>",
        ],
    );
}

#[test]
fn inverse_and_constant_bind_before_the_branch_modifiers() {
    check(
        ":a a :A . :b a :A . :c a :A .",
        "SELECT DISTINCT ?x ?y WHERE {
            { ?z :q ?x . ?y :p ?z . :a :p ?z
              VALUES ?x { :a :b } FILTER(sameTerm(?y, :a)) }
            UNION
            { ?z :q ?x . ?z :q ?y
              VALUES ?y { :b :c } FILTER(?x = :b && ?x = ?y) }
        }",
        &["<urn:ex:a> <urn:ex:a>", "<urn:ex:b> <urn:ex:b>"],
    );
}

#[test]
fn distinct_constant_heads_over_the_same_body_survive_minimisation() {
    check(
        ":a a :A . :b a :A .",
        "SELECT ?x WHERE {
           { ?x :p ?z . :a :p ?z . :b a :A }
           UNION
           { ?x :p ?z . :b :p ?z . :a a :A }
        }",
        &["<urn:ex:a>", "<urn:ex:b>"],
    );
}

#[test]
fn a_lost_name_cannot_capture_an_existential() {
    check(
        ":a a :A . :b a :A . :a :s :v .",
        "SELECT ?x ?__ql0 WHERE {
            ?x :p _:w . ?__ql0 :p _:w . ?x :s [] .
            VALUES ?__ql0 { :a } FILTER(sameTerm(?x, ?__ql0))
        }",
        &["<urn:ex:a> <urn:ex:a>"],
    );
}

#[test]
fn literals_are_rigid_and_cannot_fill_a_subject_position() {
    check(
        ":a :name \"Alice\"@en . :b :name \"Bob\"@en . :w :q \"Alice\"@en . :a a :A .",
        "SELECT ?name WHERE { ?x :name ?name . ?x :name \"Alice\"@en . ?name :p ?z }",
        &[],
    );
}

#[test]
fn a_guarded_inverse_must_not_cover_an_unguarded_object() {
    let data = ":w :q \"Alice\"@en, :b .";
    check(data, "SELECT ?x { ?x :p ?z }", &["<urn:ex:b>"]);
    check(
        data,
        "SELECT ?x { { ?x :p ?z } UNION { ?z :q ?x } }",
        &["\"Alice\"@en", "<urn:ex:b>"],
    );
}

#[test]
fn displaced_blank_subjects_still_require_resources() {
    check(
        ":a :name \"Alice\" . :w :q \"Alice\" . :b :name :i . :v :q :i .",
        "SELECT ?x { ?x :name _:n . _:n :p ?z }",
        &["<urn:ex:b>"],
    );
}

#[test]
fn an_inverse_path_with_a_literal_subject_cannot_supply_an_answer() {
    check(":a :p \"Alice\" .", "SELECT ?x { ?x ^:q \"Alice\" }", &[]);
}

#[test]
fn thing_allows_generated_witnesses_but_excludes_literal_objects() {
    let prefix = "PREFIX owl: <http://www.w3.org/2002/07/owl#>";
    check(
        ":a a :A . :b :p :c . :d :p 'literal' .",
        &format!("{prefix} SELECT ?x {{ ?x :p _:w . _:w a owl:Thing }}"),
        &["<urn:ex:a>", "<urn:ex:b>"],
    );
    check(
        ":a :name :b, 'literal' .",
        &format!("{prefix} SELECT ?v {{ ?v a owl:Thing . :a :name ?v }}"),
        &["<urn:ex:b>"],
    );
}

#[test]
fn star_without_columns_keeps_witnesses_private_after_serialization() {
    check(":a :p :b, :c .", "SELECT * { :a :p [] }", &[""]);
    check(":a a :A .", "SELECT * { :a :p [] }", &[""]);
    check(":a a :B .", "SELECT * { :a :p [] }", &[]);
}

#[test]
fn independent_witnesses_do_not_join_each_other_or_hidden_variables() {
    let data = ":a :u :b ; :v :c ; :w :d .";
    check(data, "SELECT ?x { ?x :u [] ; :v [] }", &["<urn:ex:a>"]);
    check(
        data,
        "SELECT ?x { ?x :u ?__ql0 ; :v [] ; :w [] }",
        &["<urn:ex:a>"],
    );
}

#[test]
fn reduction_can_restore_a_language_tagged_literal() {
    check(
        ":a :name 'Alice'@en, 'Alice'@fr .",
        "SELECT ?name { ?s :name ?name, 'Alice'@en }",
        &["\"Alice\"@en", "\"Alice\"@fr"],
    );
}

#[test]
fn blank_class_error_identifies_the_blank_node() {
    let q = SparqlParser::new().parse_query("ASK { ?x a _:c }").unwrap();
    assert!(rewrite(&q, &[])
        .unwrap_err()
        .to_string()
        .contains("blank node"));
}

#[test]
fn a_domain_witness_is_independent_of_an_existing_blank_node() {
    check(
        "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         :r rdfs:domain :D . :a :r :b ; :s :c .",
        "SELECT ?x { ?x a :D ; :s [] }",
        &["<urn:ex:a>"],
    );
}
