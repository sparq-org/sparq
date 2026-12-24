//! #6479 — a query run re-entrantly on the same thread (here from an extension
//! function) must not leak its BASE IRI, or its lack of one, into the enclosing query.
//! The base is a thread-local installed by each query entry point; it is now restored
//! when the nested query returns, errors, or unwinds.

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::{FunctionRegistry, query, query_with_functions};

const NESTED: &str = "http://ex/nested";

fn graph() -> Graph {
    Graph::load_str("<http://ex/s> <http://ex/p> <http://ex/o> .", "turtle").unwrap()
}

/// A registry whose `ex:nested(q)` runs the SPARQL text `q` against `g` on the calling
/// thread and returns a fixed literal (or an expression error when the inner query fails).
fn nesting_registry(g: Graph) -> FunctionRegistry {
    let g = std::sync::Arc::new(g);
    let mut reg = FunctionRegistry::new();
    reg.register(NESTED, move |args: &[Term]| {
        let Some(Term::Literal(q)) = args.first() else {
            return Err("expected a query string".into());
        };
        query(&g, q.value()).map(|_| Term::Literal(Literal::new_simple_literal("ran")))
    });
    reg
}

/// Runs `outer` (which calls `ex:nested(...)` before resolving a relative IRI) and
/// returns the projected `?r` cell.
fn resolved(outer: &str) -> Option<String> {
    let g = graph();
    let reg = nesting_registry(graph());
    let r = query_with_functions(&g, outer, &reg).expect("outer query");
    assert_eq!(r.rows.len(), 1, "one row expected for: {outer}");
    r.rows[0][0].as_ref().map(|t| t.to_string())
}

fn outer_query(inner: &str) -> String {
    format!(
        r#"BASE <https://outer.example/>
           SELECT ?r WHERE {{
             BIND(<{NESTED}>("{inner}") AS ?n)
             BIND(IRI("resource") AS ?r)
           }}"#
    )
}

#[test]
fn nested_query_with_its_own_base_does_not_replace_the_outer_base() {
    let r = resolved(&outer_query(
        "BASE <https://inner.example/> SELECT * WHERE { ?s ?p ?o }",
    ));
    assert_eq!(r.as_deref(), Some("<https://outer.example/resource>"));
}

#[test]
fn nested_query_without_a_base_does_not_clear_the_outer_base() {
    let r = resolved(&outer_query("SELECT * WHERE { ?s ?p ?o }"));
    assert_eq!(r.as_deref(), Some("<https://outer.example/resource>"));
}

#[test]
fn nested_query_that_fails_after_installing_its_base_still_restores_the_outer_base() {
    // Parses (so the inner entry point installs its BASE) but is rejected as an
    // unsupported form by the SELECT/ASK entry point.
    let r = resolved(&outer_query(
        "BASE <https://inner.example/> CONSTRUCT WHERE { ?s ?p ?o }",
    ));
    assert_eq!(r.as_deref(), Some("<https://outer.example/resource>"));
}

#[test]
fn base_does_not_persist_into_a_later_top_level_query() {
    let g = graph();
    query(
        &g,
        "BASE <https://first.example/> SELECT * WHERE { ?s ?p ?o }",
    )
    .unwrap();
    // No BASE: a relative IRI() is a type error, so ?r is unbound.
    let r = query(&g, r#"SELECT ?r WHERE { BIND(IRI("resource") AS ?r) }"#).unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], None);
}

/// CONSTRUCT and DESCRIBE install the query's BASE too: `IRI("rel")` in their WHERE
/// clause resolves against it (it was an error, so an unbound slot, before).
#[test]
fn construct_and_describe_resolve_relative_iris_against_the_query_base() {
    let g = graph();
    let q = r#"BASE <https://base.example/>
               CONSTRUCT { ?s <http://ex/q> ?r } WHERE { ?s ?p ?o BIND(IRI("rel") AS ?r) }"#;
    for triples in [
        sparq_engine::construct(&g, q).expect("construct"),
        sparq_engine::construct_or_describe(&g, q).expect("construct_or_describe"),
    ] {
        assert_eq!(triples.len(), 1);
        assert_eq!(triples[0].object.to_string(), "<https://base.example/rel>");
    }
    let d = r#"BASE <http://ex/> DESCRIBE ?x WHERE { BIND(IRI("s") AS ?x) }"#;
    assert_eq!(sparq_engine::describe(&g, d).expect("describe").len(), 1);
}

/// Above the parallel-evaluation threshold, BIND runs on rayon workers: each worker must
/// see the query's BASE, or relative IRI() results go unbound and rows silently vanish.
#[test]
fn base_reaches_parallel_bind_workers() {
    let n = 60_000;
    let nt: String = (0..n).map(|i| format!("<http://ex/s{i}> <http://ex/p> \"{i}\" .\n")).collect();
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let sel = "BASE <https://base.example/> SELECT ?r WHERE { ?s ?p ?o BIND(IRI(\"rel\") AS ?r) }";
    let r = query(&g, sel).unwrap();
    assert_eq!(r.rows.len(), n);
    assert!(r.rows.iter().all(|row| row[0].as_ref().map(|t| t.to_string()).as_deref()
        == Some("<https://base.example/rel>")));
    let c = "BASE <https://base.example/> CONSTRUCT { ?s <http://ex/q> ?r } \
             WHERE { ?s ?p ?o BIND(IRI(\"rel\") AS ?r) }";
    assert_eq!(sparq_engine::construct_or_describe(&g, c).unwrap().len(), n);
}

#[test]
fn iri_and_uri_resolve_only_relative_paths() {
    let g = graph();
    for function in ["IRI", "URI"] {
        let q = format!(
            r#"BASE <https://h/a/../b/c>
               SELECT ({function}(?ref) AS ?iri) WHERE {{
                   VALUES ?ref {{ "//other/a/../b" "//other/b" "x" "%2e/x"
                                 "//other/./c?q/../d#f/." "https://other/a/../b" }}
               }}"#
        );
        let mut actual: Vec<_> = query(&g, &q)
            .unwrap()
            .rows
            .into_iter()
            .map(|row| match &row[0] {
                Some(Term::NamedNode(iri)) => iri.as_str().to_owned(),
                other => panic!("expected IRI, got {other:?}"),
            })
            .collect();
        actual.sort();
        assert_eq!(
            actual,
            [
                "https://h/b/%2e/x",
                "https://h/b/x",
                "https://other/a/../b",
                "https://other/b",
                "https://other/b",
                "https://other/c?q/../d#f/.",
            ]
        );
    }
}

#[test]
fn parser_and_functions_resolve_against_the_same_base() {
    let g = graph();
    for (q, terms) in [
        (
            r#"BASE <https://h/a/b>
               SELECT (sameTerm(IRI("//other/a/../b"), <//other/a/../b>) AS ?same)
                      (<//other/a/../b> AS ?iri) {}"#,
            vec![Literal::from(true).into(), iri("https://other/b")],
        ),
        (
            r##"BASE <https://h/a/b> BASE <//other/a/../b>
                SELECT (<> AS ?a) (IRI("") AS ?b) (URI("?q") AS ?c)
                       (IRI("#frag") AS ?d) (<x> AS ?e) {}"##,
            vec![
                iri("https://other/b"),
                iri("https://other/b"),
                iri("https://other/b?q"),
                iri("https://other/b#frag"),
                iri("https://other/x"),
            ],
        ),
        (
            r#"BASE <https://h/a/b> PREFIX p: <//other/a/../dir/>
               SELECT (p:x AS ?a) (IRI("//other/dir/x") AS ?b) {}"#,
            vec![iri("https://other/dir/x"); 2],
        ),
        (
            r#"BASE <https://h/a/../b/c>
               SELECT (IRI("x") AS ?a) (<x> AS ?b) (<https://h/a/../b/c> AS ?c) {}"#,
            vec![
                iri("https://h/b/x"),
                iri("https://h/b/x"),
                iri("https://h/a/../b/c"),
            ],
        ),
    ] {
        let expected = terms.into_iter().map(Some).collect::<Vec<_>>();
        assert_eq!(query(&g, q).unwrap().rows, vec![expected], "{q}");
    }
}

fn iri(s: &str) -> Term {
    oxrdf::NamedNode::new(s).unwrap().into()
}

#[test]
fn merging_a_path_cannot_turn_it_into_an_authority() {
    let g = graph();
    let result = query(
        &g,
        r#"BASE <urn:/x>
           SELECT (IRI(".//y") AS ?a) (URI(".//y") AS ?b)
                  (<//y> AS ?c) (IRI("urn://y") AS ?d)
                  (URI("./a:b") AS ?e) (IRI("1:bad") AS ?f) {}"#,
    )
    .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            None,
            None,
            Some(iri("urn://y")),
            Some(iri("urn://y")),
            Some(iri("urn:/a:b")),
            None,
        ]]
    );
    assert!(query(&g, "BASE <urn:/x> SELECT (<.//y> AS ?v) {}").is_err());
}

#[test]
fn parsed_update_terms_preserve_explicit_absolute_paths() {
    let g = sparq_engine::update(
        &Graph::new(),
        r#"BASE <https://h/a/b> INSERT DATA {
            <//other/a/../b> <urn:p> <https://other/a/../b>
        }"#,
    )
    .unwrap();
    let results = query(&g, "SELECT ?s ?o { ?s <urn:p> ?o }").unwrap();
    assert_eq!(
        results.rows,
        vec![vec![
            Some(iri("https://other/b")),
            Some(iri("https://other/a/../b")),
        ]]
    );
}
