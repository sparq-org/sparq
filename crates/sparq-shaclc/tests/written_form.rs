//! What a written document looks like, and what happens to graphs that differ from a written
//! one in a single triple.

mod common;

use common::descriptions;
use oxrdf::{Literal, NamedNode, Term, Triple};
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE};
use std::collections::HashSet;

/// Every construct of the strict syntax.
const STRICT: &str = r#"BASE <http://example.org/shapes>
IMPORTS <http://example.org/other>
PREFIX ex: <http://example.org/ns#>
PREFIX a.b-c: <http://example.org/abc/>
PREFIX : <http://example.org/a#>

shape ex:Person -> ex:Human :Agent {
  ex:name [1..2] xsd:string minLength=1 pattern="^\\w\"'\t\u0001\b\f\r" .
  ex:note hasValue="""one
two "three" "\"" \\	four\r\u0007\"""" .
  ex:tag in=[ "a"@en "b"@ar--rtl "2020-01-01"^^xsd:date 1 -2.50 1.5e3 true false ] .
  ex:odd in=[ "x"^^xsd:integer "1"^^xsd:decimal "1"^^xsd:double "TRUE"^^xsd:boolean ] .
  ^ex:child/(ex:a | ^ex:b)*/ex:c+/ex:d? [0..3] IRI ex:C @ex:S @<http://example.org/other/T> .
  ex:address [1..*] ! BlankNode | @ex:S {
    a.b-c:street [1..1] {
      :deep IRI | Literal .
      targetNode=:x .
    } .
    :plain .
  } .
  ex:stated hasValue=<<( ex:a ex:b <<( ex:c ex:d "e" )>> )>> .
  closed=true .
  ignoredProperties=[ rdf:type ex:a\~b ] .
  targetNode=ex:x | targetObjectsOf=ex:p | ! class=<http://example.org/not/named/> .
}
shapeClass <http://example.org/Empty> {}
"#;

const EXTENDED: &str = r#"BASE <http://example.org/shapes>
PREFIX ex: <http://example.org/ns#>

shape ex:Person ; rdfs:label "Person"@en, "Persoon"@nl ; ex:order 1 {
  ex:name [0..1] % ex:hint [ ex:list ( 1 ( 2 ) rdf:nil ) ] ; rdfs:label "name" % .
}
ex:a rdf:type ex:B ; ex:p ex:c .
"#;

/// Asserts that writing what `doc` says gives `doc`.
fn is_written_as(doc: &str, profile: Profile) {
    let (graph, outcome) = parse(doc, DEFAULT_BASE, profile).unwrap_or_else(|e| panic!("{e}"));
    let written = write(&graph, None, &outcome.prefixes, profile).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(written.trim_end(), doc.trim_end(), "{profile:?}");
}

#[test]
fn a_document_in_the_style_of_the_writer_comes_back_unchanged() {
    is_written_as(STRICT, Profile::Strict);
    is_written_as(STRICT, Profile::Extended);
}

#[test]
fn the_extended_syntax_holds_what_the_strict_one_cannot() {
    is_written_as(EXTENDED, Profile::Extended);
}

/// Nothing in the syntax can name a blank node, so each one can be referred to once only.
#[test]
fn a_blank_node_with_two_references_is_refused() {
    for (doc, profile) in [(STRICT, Profile::Strict), (EXTENDED, Profile::Extended)] {
        let (graph, _) = parse(doc, DEFAULT_BASE, profile).expect("parse");
        let references: Vec<usize> = (0..graph.len())
            .filter(|&i| graph[i].object.is_blank_node())
            .collect();
        assert!(references.len() > 4);
        for &i in &references {
            for &j in references.iter().filter(|&&j| j != i) {
                let mut shared = graph.clone();
                shared[j].object = graph[i].object.clone();
                let written = write(&shared, None, &[], profile);
                assert!(
                    written.is_err(),
                    "{} and {}\n{written:?}",
                    graph[i],
                    graph[j]
                );
            }
        }
    }
}

/// Without one of its triples, or with one more, a graph is refused or written in full.
#[test]
fn one_triple_more_or_less_is_never_lost() {
    let others: [Term; 3] = [
        NamedNode::new_unchecked("http://example.org/other").into(),
        Literal::from("7").into(),
        oxrdf::vocab::rdf::NIL.into_owned().into(),
    ];
    for (doc, profile) in [(STRICT, Profile::Strict), (EXTENDED, Profile::Extended)] {
        let (graph, _) = parse(doc, DEFAULT_BASE, profile).expect("parse");
        let mut changed: Vec<Vec<Triple>> = Vec::new();
        for i in 0..graph.len() {
            let mut fewer = graph.clone();
            fewer.remove(i);
            changed.push(fewer);
            for other in &others {
                let mut replaced = graph.clone();
                replaced[i].object = other.clone();
                let mut more = graph.clone();
                more.push(replaced[i].clone());
                changed.extend([replaced, more]);
            }
        }
        let mut written = 0;
        for graph in changed {
            let mut seen = HashSet::new();
            let graph: Vec<Triple> = graph
                .into_iter()
                .filter(|t| seen.insert(t.clone()))
                .collect();
            let Ok(text) = write(&graph, None, &[], profile) else {
                continue;
            };
            written += 1;
            let (again, _) = parse(&text, DEFAULT_BASE, profile).expect("a written document");
            assert_eq!(again.len(), graph.len(), "{text}");
            assert_eq!(descriptions(&again), descriptions(&graph), "{text}");
        }
        assert!(written > 50, "{written}");
    }
}

/// A caller may pass any strings as prefixes.
#[test]
fn only_usable_prefixes_are_declared() {
    let (graph, _) = parse(
        "shape <http://example.org/a#S> { class=<http://www.w3.org/ns/shacl#Shape> . }",
        DEFAULT_BASE,
        Profile::Strict,
    )
    .expect("parse");
    let declared = |prefixes: &[(&str, &str)]| {
        let prefixes: Vec<(String, String)> = prefixes
            .iter()
            .map(|(label, iri)| ((*label).to_owned(), (*iri).to_owned()))
            .collect();
        let text = write(&graph, None, &prefixes, Profile::Strict).expect("printable");
        let (again, _) = parse(&text, DEFAULT_BASE, Profile::Strict).expect("a written document");
        assert_eq!(again, graph, "{text}");
        text.lines()
            .filter(|line| !line.is_empty() && !line.starts_with("BASE"))
            .map(str::to_owned)
            .collect::<Vec<String>>()
    };
    let a = "http://example.org/a#";
    let sh = "http://www.w3.org/ns/shacl#";
    for unusable in ["1", "a b", "a.", "-", "a:"] {
        assert_eq!(
            declared(&[(unusable, a)]),
            [
                "shape <http://example.org/a#S> {",
                "  class=sh:Shape .",
                "}"
            ]
        );
    }
    // `sh` stands for this already, until it stands for something else.
    assert_eq!(
        declared(&[("sh", sh), ("", a), ("", a)]),
        [
            "PREFIX : <http://example.org/a#>",
            "shape :S {",
            "  class=sh:Shape .",
            "}"
        ]
    );
    assert_eq!(
        declared(&[("sh", a)]),
        [
            "PREFIX sh: <http://example.org/a#>",
            "shape sh:S {",
            "  class=<http://www.w3.org/ns/shacl#Shape> .",
            "}"
        ]
    );
}

/// The base decides between several ontologies, if it names one of them.
#[test]
fn the_document_is_the_ontology_that_the_base_names() {
    let ontology = |name: &str| {
        Triple::new(
            NamedNode::new_unchecked(format!("http://example.org/{name}")),
            oxrdf::vocab::rdf::TYPE,
            NamedNode::new_unchecked("http://www.w3.org/2002/07/owl#Ontology"),
        )
    };
    let graph = [ontology("a"), ontology("b"), ontology("c")];
    for (base, expected) in [
        (None, "a"),
        (Some("http://example.org/b"), "b"),
        (Some("http://example.org/c#S"), "c"),
        (Some("http://example.org/d"), "a"),
    ] {
        let text = write(&graph, base, &[], Profile::Extended).expect("printable");
        assert!(
            text.starts_with(&format!("BASE <http://example.org/{expected}>\n")),
            "{text}"
        );
        let (again, _) = parse(&text, DEFAULT_BASE, Profile::Extended).expect("written");
        assert_eq!(descriptions(&again), descriptions(&graph));
    }
}
