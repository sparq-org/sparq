// (sq-wruhj) Mutation-witnessed RDF writer/parser round-trip properties.
#![cfg(all(feature = "serialize-rdf", feature = "streaming-serialization"))]

use std::collections::{BTreeSet, HashMap};

use oxrdf::{NamedOrBlankNode, Term, Triple};
use proptest::prelude::*;
use sparq_core::Graph;
use sparq_engine_serialize::serialize::{
    default_prefixes, graph_to_jsonld_document, graph_to_jsonld_with, graph_to_nquads,
    graph_to_trig, graph_to_trig_streaming, graph_to_turtle, graph_to_turtle_streaming,
    prefixes_from_pairs, write_nquads, write_trig, write_trig_streaming, write_turtle,
    write_turtle_streaming, JsonLdDocument, JsonLdForm, JsonLdOptions, NamedGraph, NoopLoader,
};

#[derive(Clone, Debug)]
enum Subject {
    Iri(u8),
    Blank(u8),
}

#[derive(Clone, Debug)]
enum Object {
    Iri(u8),
    Blank(u8),
    Plain(u8),
    Lang(u8),
    Typed(i16),
}

#[derive(Clone, Debug)]
struct Statement {
    subject: Subject,
    predicate: u8,
    object: Object,
    graph: Option<Subject>,
}

fn statement_strategy() -> impl Strategy<Value = Statement> {
    (
        prop_oneof![
            (0u8..5).prop_map(Subject::Iri),
            (0u8..3).prop_map(Subject::Blank)
        ],
        0u8..5,
        prop_oneof![
            (0u8..5).prop_map(Object::Iri),
            (0u8..3).prop_map(Object::Blank),
            (0u8..5).prop_map(Object::Plain),
            (0u8..5).prop_map(Object::Lang),
            any::<i16>().prop_map(Object::Typed),
        ],
        prop::option::of(prop_oneof![
            (0u8..3).prop_map(Subject::Iri),
            (0u8..2).prop_map(Subject::Blank),
        ]),
    )
        .prop_map(|(subject, predicate, object, graph)| Statement {
            subject,
            predicate,
            object,
            graph,
        })
}

fn subject(value: &Subject) -> String {
    match value {
        Subject::Iri(n) => format!("<http://example.test/s{n}>"),
        Subject::Blank(n) => format!("_:b{n}"),
    }
}

fn object(value: &Object) -> String {
    match value {
        Object::Iri(n) => format!("<http://example.test/o{n}>"),
        Object::Blank(n) => format!("_:b{n}"),
        Object::Plain(n) => {
            // Quotes, backslashes and newlines make escaping changes observable.
            const VALUES: [&str; 5] = ["plain", "quote\\\"", "slash\\\\", "line\\nfeed", "é"];
            format!("\"{}\"", VALUES[*n as usize])
        }
        Object::Lang(n) => format!("\"language-{n}\"@en"),
        Object::Typed(n) => format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
    }
}

fn source_dataset(statements: &[Statement]) -> String {
    let mut out = String::new();
    for statement in statements {
        out.push_str(&subject(&statement.subject));
        out.push_str(&format!(
            " <http://example.test/p{}> {}",
            statement.predicate,
            object(&statement.object)
        ));
        if let Some(graph) = &statement.graph {
            out.push(' ');
            out.push_str(&subject(graph));
        }
        out.push_str(" .\n");
    }
    out
}

fn term_key(term: Term, blank_map: &HashMap<String, String>) -> String {
    match term {
        Term::BlankNode(node) => blank_map
            .get(node.as_str())
            .cloned()
            .unwrap_or_else(|| format!("_:{}", node.as_str())),
        other => other.to_string(),
    }
}

fn dataset_rows(graph: &Graph, blank_map: &HashMap<String, String>) -> BTreeSet<[String; 4]> {
    let mut rows = BTreeSet::new();
    let mut collect = |name: Option<Term>, part: &Graph| {
        for [s, p, o] in part.iter_ids() {
            rows.insert([
                term_key(part.dict().term(s), blank_map),
                term_key(part.dict().term(p), blank_map),
                term_key(part.dict().term(o), blank_map),
                name.clone()
                    .map(|term| term_key(term, blank_map))
                    .unwrap_or_default(),
            ]);
        }
    };
    collect(None, graph);
    for (name, part) in graph.named() {
        collect(Some(name.clone()), part);
    }
    rows
}

fn blank_labels(graph: &Graph) -> Vec<String> {
    let rows = dataset_rows(graph, &HashMap::new());
    rows.into_iter()
        .flatten()
        .filter_map(|value| value.strip_prefix("_:").map(str::to_owned))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn permutations<T: Clone>(values: &mut [T], at: usize, output: &mut Vec<Vec<T>>) {
    if at == values.len() {
        output.push(values.to_vec());
        return;
    }
    for index in at..values.len() {
        values.swap(at, index);
        permutations(values, at + 1, output);
        values.swap(at, index);
    }
}

fn isomorphic(expected: &Graph, actual: &Graph) -> bool {
    let expected_blanks = blank_labels(expected);
    let mut actual_blanks = blank_labels(actual);
    if expected_blanks.len() != actual_blanks.len() {
        return false;
    }
    let expected_rows = dataset_rows(expected, &HashMap::new());
    let mut candidates = Vec::new();
    permutations(&mut actual_blanks, 0, &mut candidates);
    candidates.into_iter().any(|candidate| {
        let mapping: HashMap<_, _> = candidate
            .into_iter()
            .zip(expected_blanks.iter().map(|label| format!("_:{label}")))
            .collect();
        dataset_rows(actual, &mapping) == expected_rows
    })
}

fn default_only(graph: &Graph) -> Graph {
    Graph::load_str(&graph_to_turtle(graph), "turtle").expect("writer emitted invalid Turtle")
}

// (sq-zd6hq) Exercise the slice-level writers in addition to their graph wrappers.
fn graph_triples(graph: &Graph) -> Vec<Triple> {
    graph
        .iter_ids()
        .map(|[s, p, o]| Triple {
            subject: match graph.dict().term(s) {
                Term::NamedNode(node) => NamedOrBlankNode::NamedNode(node),
                Term::BlankNode(node) => NamedOrBlankNode::BlankNode(node),
                other => panic!("invalid RDF subject: {other}"),
            },
            predicate: match graph.dict().term(p) {
                Term::NamedNode(node) => node,
                other => panic!("invalid RDF predicate: {other}"),
            },
            object: graph.dict().term(o),
        })
        .collect()
}

fn dataset_parts(graph: &Graph) -> Vec<(Option<Term>, Vec<Triple>)> {
    std::iter::once((None, graph_triples(graph)))
        .chain(
            graph
                .named()
                .iter()
                .map(|(name, part)| (Some(name.clone()), graph_triples(part))),
        )
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn rdf_writers_round_trip_and_streaming_matches(
        mut statements in prop::collection::vec(statement_strategy(), 0..24)
    ) {
        // Always exercise the term-escaping seam, including in the default graph.
        statements.push(Statement {
            subject: Subject::Blank(2),
            predicate: 4,
            object: Object::Plain(1),
            graph: None,
        });
        let source = source_dataset(&statements);
        let graph = Graph::load_dataset(&source, "nquads").expect("generator emitted invalid RDF");

        let turtle = graph_to_turtle(&graph);
        let parsed_turtle = Graph::load_str(&turtle, "turtle").expect("invalid Turtle output");
        prop_assert!(isomorphic(&default_only(&graph), &parsed_turtle));

        let trig = graph_to_trig(&graph);
        let parsed_trig = Graph::load_dataset(&trig, "trig").expect("invalid TriG output");
        prop_assert!(isomorphic(&graph, &parsed_trig));

        let nquads = graph_to_nquads(&graph);
        let parsed_nquads = Graph::load_dataset(&nquads, "nquads").expect("invalid N-Quads output");
        prop_assert!(isomorphic(&graph, &parsed_nquads));

        let parts = dataset_parts(&graph);
        let view: Vec<NamedGraph<'_>> = parts
            .iter()
            .map(|(name, triples)| (name.as_ref(), triples.as_slice()))
            .collect();
        let prefixes = default_prefixes();
        prop_assert_eq!(write_turtle(&parts[0].1, &prefixes), turtle.clone());
        prop_assert_eq!(write_trig(&view, &prefixes), trig.clone());
        prop_assert_eq!(write_nquads(&view), nquads);

        let mut streamed_turtle = Vec::new();
        graph_to_turtle_streaming(&graph, &prefixes, &mut streamed_turtle).unwrap();
        prop_assert_eq!(turtle.as_bytes(), streamed_turtle.as_slice());

        let mut streamed_trig = Vec::new();
        graph_to_trig_streaming(&graph, &prefixes, &mut streamed_trig).unwrap();
        prop_assert_eq!(trig.as_bytes(), streamed_trig.as_slice());

        streamed_turtle.clear();
        write_turtle_streaming(&parts[0].1, &prefixes, &mut streamed_turtle).unwrap();
        prop_assert_eq!(turtle.as_bytes(), streamed_turtle.as_slice());

        streamed_trig.clear();
        write_trig_streaming(&view, &prefixes, &mut streamed_trig).unwrap();
        prop_assert_eq!(trig.as_bytes(), streamed_trig.as_slice());
    }
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// A `rdf:first` / `rdf:rest` cell in one of the graphs of [`graph_name`].
fn cell(n: u8, first: &str, rest: &str, graph: &str) -> String {
    format!("_:b{n} <{RDF}first> {first} {graph} .\n_:b{n} <{RDF}rest> {rest} {graph} .\n")
}

fn graph_name(n: u8) -> &'static str {
    ["", "", "<http://example.test/g>", "_:b0"][n as usize]
}

/// Asserts that every form of the direct JSON-LD writer, and the document pipeline, writes
/// `source` (N-Quads) so that it reads back as the same dataset.
fn assert_jsonld_round_trips(source: &str) {
    let graph = Graph::load_dataset(source, "nquads").expect("valid N-Quads");
    let prefixes = prefixes_from_pairs([
        ("ex", "http://example.test/"),
        ("item", "http://example.test/ns/item-"),
        ("urn", "http://example.test/urn/"),
        ("", "http://example.test/ns/"),
    ]);
    let pipeline = graph_to_jsonld_document(
        &graph,
        JsonLdDocument::Expanded,
        &JsonLdOptions::default(),
        &NoopLoader,
    );
    let forms = [JsonLdForm::Expanded, JsonLdForm::Flattened, JsonLdForm::Compacted];
    for doc in forms
        .map(|form| graph_to_jsonld_with(&graph, form, &prefixes))
        .into_iter()
        .chain([pipeline.unwrap()])
    {
        let read = Graph::load_dataset(&doc, "jsonld").expect("invalid JSON-LD output");
        assert!(isomorphic(&graph, &read), "{source}\n{doc}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// List cells in every arrangement: well formed, shared, cyclic, holding one another,
    /// spread over graphs or naming one.
    #[test]
    fn jsonld_round_trips_lists_and_odd_iris(
        cells in prop::collection::vec((0u8..4, 0usize..7, 0usize..6, 0u8..4), 0..5),
        links in prop::collection::vec((0usize..4, 0usize..5, 0usize..7, 0u8..4), 0..5),
    ) {
        let nil = format!("<{RDF}nil>");
        let objects = ["_:b0", "_:b1", "_:b2", "_:b3", "<urn:a:b>", "<http://example.test/ns/item-1>", "\"x\""];
        let rests = ["_:b1", "_:b2", "_:b3", &nil, &nil, &nil];
        let subjects = ["<http://example.test/s>", "<urn:a:b>", "_:b0", "<http://example.test/ns/x>"];
        let predicates = ["http://example.test/p", "http://example.test/ns/item-p", "urn:p", "http://example.test/ns/p", "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"];
        let mut source = String::new();
        for (n, first, rest, graph) in cells {
            source.push_str(&cell(n, objects[first], rests[rest], graph_name(graph)));
        }
        for (s, p, o, graph) in links {
            source.push_str(&format!("{} <{}> {} {} .\n", subjects[s], predicates[p], objects[o], graph_name(graph)));
        }
        assert_jsonld_round_trips(&source);
    }
}

#[test]
fn jsonld_keeps_lists_that_hold_one_another() {
    let nil = format!("<{RDF}nil>");
    assert_jsonld_round_trips(&cell(1, "_:b1", &nil, ""));
    assert_jsonld_round_trips(&(cell(1, "_:b2", &nil, "") + &cell(2, "_:b1", &nil, "")));
}

#[test]
fn jsonld_keeps_list_cells_used_by_several_graphs() {
    let nil = format!("<{RDF}nil>");
    let list = format!("<urn:s> <urn:p> _:b0 .\n{}", cell(0, "\"x\"", &nil, ""));
    assert_jsonld_round_trips(&format!("{list}<urn:s> <urn:p> <urn:o> _:b0 .\n"));
    assert_jsonld_round_trips(&format!("{list}<urn:s> <urn:p> _:b0 <urn:g> .\n"));
}

/// The bound the document pipeline keeps, which sparq's reader loads.
#[test]
fn jsonld_bounds_list_nesting() {
    let mut source = String::from("<urn:s> <urn:p> _:b0 .\n");
    for n in 0..100 {
        source.push_str(&cell(n, &format!("_:b{}", n + 1), &format!("<{RDF}nil>"), ""));
    }
    let graph = Graph::load_dataset(&source, "nquads").unwrap();
    let doc = graph_to_jsonld_with(&graph, JsonLdForm::Expanded, &default_prefixes());
    assert!(doc.contains(&r#"{"@list":["#.repeat(16)), "{doc}");
    assert!(!doc.contains(&r#"{"@list":["#.repeat(17)), "{doc}");
    let read = Graph::load_dataset(&doc, "jsonld").unwrap();
    assert_eq!(read.iter_ids().count(), graph.iter_ids().count());
}

/// A `@context` declares only prefixes that a JSON-LD processor resolves as written.
#[test]
fn jsonld_context_prefixes_resolve() {
    let source = "<urn:a:b> <http://example.test/ns/p> <http://example.test/ns/item-1> .\n\
                  <http://example.test/urn/x> <http://example.test/p> \"v\" .\n";
    assert_jsonld_round_trips(source);
    let graph = Graph::load_dataset(source, "nquads").unwrap();
    let prefixes = prefixes_from_pairs([
        ("", "http://example.test/ns/"),
        ("ex", "http://example.test/"),
        ("item", "http://example.test/ns/item-"),
        ("urn", "http://example.test/urn/"),
    ]);
    let doc = graph_to_jsonld_with(&graph, JsonLdForm::Compacted, &prefixes);
    let context = r#"{"@context":{"ex":"http://example.test/","item":{"@id":"http://example.test/ns/item-","@prefix":true}},"#;
    assert!(doc.starts_with(context), "{doc}");
}

/// Labels that a JSON-LD `@context` gives another meaning, or none.
#[test]
fn jsonld_context_leaves_out_labels_that_are_no_prefix() {
    let source = "<http://e/a> <http://e/p> <http://e/b> .\n";
    let graph = Graph::load_dataset(source, "nquads").unwrap();
    for label in ["_", "@foo", "@vocab", "@Type", "@id", "a:b", "http://e/p", "a/b", "//"] {
        let prefixes = prefixes_from_pairs([(label, "http://e/")]);
        let doc = graph_to_jsonld_with(&graph, JsonLdForm::Compacted, &prefixes);
        let read = Graph::load_dataset(&doc, "jsonld").expect("invalid JSON-LD output");
        assert!(isomorphic(&graph, &read), "{label}: {doc}");
    }
    let doc = graph_to_jsonld_with(&graph, JsonLdForm::Compacted, &prefixes_from_pairs([("e", "http://e/")]));
    assert!(doc.contains(r#""e:p""#), "{doc}");
}

/// A cell that a triple term mentions too keeps its blank node.
#[test]
fn jsonld_keeps_list_cells_used_in_a_triple_term() {
    let nil = format!("<{RDF}nil>");
    let list = format!("<urn:s> <urn:p> _:b0 .\n{}", cell(0, "\"x\"", &nil, ""));
    let write = |source: &str| {
        let graph = Graph::load_dataset(source, "nquads").expect("valid N-Quads");
        graph_to_jsonld_with(&graph, JsonLdForm::Expanded, &default_prefixes())
    };
    assert!(write(&list).contains("@list"));
    for term in ["_:b0 <urn:p> <urn:o>", "<urn:o> <urn:p> _:b0", "<urn:o> <urn:p> <<( _:b0 <urn:p> <urn:o> )>>"] {
        let doc = write(&format!("{list}<urn:s> <urn:says> <<( {term} )>> .\n"));
        assert!(!doc.contains("@list"), "{doc}");
    }
}
