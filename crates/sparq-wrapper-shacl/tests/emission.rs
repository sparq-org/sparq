//! The text of a generated module.

use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_wrapper_shacl::{generate, Options};

const PEOPLE: &str = include_str!("fixtures/people.ttl");

fn people() -> String {
    generate(&Graph::load_str(PEOPLE, "turtle").unwrap(), Options::default()).unwrap()
}

/// The files `fixtures/*.rs` are compiled by the other tests. To write them again after a
/// change of the generator, run this test with `UPDATE_GENERATED=1`.
#[test]
fn the_generated_files_are_up_to_date() {
    for name in ["people", "values"] {
        let path = |end: &str| format!("{}/tests/fixtures/{name}.{end}", env!("CARGO_MANIFEST_DIR"));
        let shapes = std::fs::read_to_string(path("ttl")).unwrap();
        let shapes = Graph::load_str(&shapes, "turtle").unwrap();
        let text = generate(&shapes, Options::default()).unwrap();
        if std::env::var_os("UPDATE_GENERATED").is_some() {
            std::fs::write(path("rs"), &text).unwrap();
        }
        assert!(text == std::fs::read_to_string(path("rs")).unwrap(), "{} is out of date", path("rs"));
    }
}

#[test]
fn the_order_of_the_statements_does_not_matter() {
    let graph = Graph::load_str(PEOPLE, "turtle").unwrap();
    let mut statements = GraphView::new(&graph).triples(None, None, None);
    for turn in 0..3 {
        statements.reverse();
        statements.rotate_left(turn * 7);
        let mut other = Graph::new();
        for [s, p, o] in &statements {
            other.insert_triple(s.clone(), p.clone(), o.clone()).unwrap();
        }
        assert_eq!(generate(&other, Options::default()).unwrap(), people());
    }
}

/// Text from a shapes graph stays inside its comment or string.
#[test]
fn text_of_the_shapes_graph_cannot_become_code() {
    let shapes = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> .
        ex:S a sh:NodeShape ; sh:targetClass ex:C ;
          sh:property [ sh:path ex:p ; sh:pattern \"a\" ;
            sh:in ( \"\\\"\\n}\\\\\" \"\\u202E\"@en \"x\"@ar--rtl ex:a ) ] .";
    let graph = Graph::load_str(shapes, "turtle").unwrap();
    assert!(generate(&graph, Options::default()).is_err());
    let text = generate(&graph, Options { allow_unchecked: true }).unwrap();
    assert!(text.contains("///\n    /// Not checked: `sh:pattern`.\n    pub p: Vec<m::Term>,"), "{text}");
    for constant in [
        r#"m::Constant::Typed("\"\n}\\", "#,
        r#"m::Constant::Tagged("\u{202e}", "en", None)"#,
        r#"m::Constant::Tagged("x", "ar", Some(m::BaseDirection::Rtl))"#,
        r#"m::Constant::Iri("http://example.org/a")"#,
    ] {
        assert!(text.contains(constant), "{constant} in {text}");
    }
    let line = "http://example.org/a`\n//! b";
    let mut graph = Graph::new();
    let iri = |iri: &str| oxrdf::NamedNode::new_unchecked(iri);
    let sh = |name: &str| iri(&format!("http://www.w3.org/ns/shacl#{name}"));
    let shape = iri("http://example.org/S");
    graph.insert_triple(shape.clone(), oxrdf::vocab::rdf::TYPE, sh("NodeShape")).unwrap();
    graph.insert_triple(shape, sh("property"), iri("http://example.org/P")).unwrap();
    graph.insert_triple(iri("http://example.org/P"), sh("path"), iri(line)).unwrap();
    let text = generate(&graph, Options::default()).unwrap();
    assert!(text.contains("/// `<http://example.org/a' //! b>`"), "{text}");
}
