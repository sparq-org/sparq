//! RDF 1.2 that the W3C tests don't cover: an anonymous blank node as the reifier (`~ []`), long
//! strings as the object of a triple term or a reified triple, more than one annotation block
//! after a reifier, some names with dots, a reified triple at the end of a graph in TriG, and
//! `VERSION` in N-Triples and N-Quads. Every loader has to read them, and refuse what only looks
//! similar.

use oxrdf::dataset::CanonicalizationAlgorithm;
use oxrdf::{Dataset, GraphName, NamedNode};
use sparq_conformance::quadset::dataset_quads;
use sparq_core::Graph;

/// A document and its triples, up to the names of the blank nodes.
const FORMS: &[(&str, &str)] = &[
    // An anonymous reifier, `reifier ::= '~' (iri | BlankNode)?` and `ANON ::= '[' WS* ']'`.
    ("<e:s> <e:p> <e:o> ~ [] .", "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> ."),
    ("<e:s> <e:p> <e:o>~[].", "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> ."),
    ("<e:s> <e:p> <e:o> ~ [ \t\r\n ] .", "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> ."),
    // An annotation block belongs to the reifier right before it.
    (
        "<e:s> <e:p> <e:o> ~ [] {| <e:q> 'a' |} .",
        "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> . _:r <e:q> \"a\" .",
    ),
    // The end of a block clears the reifier, so the next block has a blank node of its own.
    (
        "<e:s> <e:p> <e:o> ~ [ ] {| <e:q> 'a' |} {| <e:q> 'b' |} .",
        "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> . _:r <e:q> \"a\" . \
         _:t REIFIES <<( <e:s> <e:p> <e:o> )>> . _:t <e:q> \"b\" .",
    ),
    (
        "<e:s> <e:p> <e:o> ~ <e:r> {| <e:q> 'a' |} {| <e:q> 'b' |} {| <e:q> 'c' |}, <e:o2> .",
        "<e:s> <e:p> <e:o> . <e:r> REIFIES <<( <e:s> <e:p> <e:o> )>> . <e:r> <e:q> \"a\" . \
         _:t REIFIES <<( <e:s> <e:p> <e:o> )>> . _:t <e:q> \"b\" . \
         _:u REIFIES <<( <e:s> <e:p> <e:o> )>> . _:u <e:q> \"c\" . <e:s> <e:p> <e:o2> .",
    ),
    (
        "<e:s> <e:p> <e:o> ~ <e:r> {| <e:q> <e:x> ~ <e:r2> ~ <e:r3> |} {| <e:q> 'b' |} .",
        "<e:s> <e:p> <e:o> . <e:r> REIFIES <<( <e:s> <e:p> <e:o> )>> . <e:r> <e:q> <e:x> . \
         <e:r2> REIFIES <<( <e:r> <e:q> <e:x> )>> . <e:r3> REIFIES <<( <e:r> <e:q> <e:x> )>> . \
         _:t REIFIES <<( <e:s> <e:p> <e:o> )>> . _:t <e:q> \"b\" .",
    ),
    // Each `[]` is another node, also next to other reifiers.
    (
        "<e:s> <e:p> <e:o> ~ [] {| <e:q> 'a' |} ~ <e:r> ~ [] {| <e:q> 'b' |} .",
        "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> . _:r <e:q> \"a\" . \
         <e:r> REIFIES <<( <e:s> <e:p> <e:o> )>> . \
         _:t REIFIES <<( <e:s> <e:p> <e:o> )>> . _:t <e:q> \"b\" .",
    ),
    // The statement goes on after it.
    (
        "<e:s> <e:p> <e:o> ~ [], <e:o2> ; <e:q> [] ~ [] .",
        "<e:s> <e:p> <e:o> . _:r REIFIES <<( <e:s> <e:p> <e:o> )>> . <e:s> <e:p> <e:o2> . \
         <e:s> <e:q> _:o . _:t REIFIES <<( <e:s> <e:q> _:o )>> .",
    ),
    // In a reified triple, as subject, as object and nested.
    (
        "<< <e:s> <e:p> <e:o> ~ [] >> <e:q> 'a' .",
        "_:r REIFIES <<( <e:s> <e:p> <e:o> )>> . _:r <e:q> \"a\" .",
    ),
    (
        "<e:x> <e:q> << <e:s> <e:p> <e:o> ~ [ ] >> .",
        "_:r REIFIES <<( <e:s> <e:p> <e:o> )>> . <e:x> <e:q> _:r .",
    ),
    (
        "<< << <e:s> <e:p> <e:o> ~ [] >> <e:q> <e:x> ~ [] >> <e:q> 'a' .",
        "_:r REIFIES <<( <e:s> <e:p> <e:o> )>> . _:t REIFIES <<( _:r <e:q> <e:x> )>> . \
         _:t <e:q> \"a\" .",
    ),
    // Long strings in a triple term, with everything that a string can have.
    ("<e:s> <e:p> <<( <e:a> <e:b> \"\"\"x\"\"\" )>> .", "<e:s> <e:p> <<( <e:a> <e:b> \"x\" )>> ."),
    ("<e:s> <e:p> <<(<e:a> <e:b> '''x''')>> .", "<e:s> <e:p> <<( <e:a> <e:b> \"x\" )>> ."),
    (
        "<e:s> <e:p> <<( <e:a> <e:b> '''it's \"\" )>> .\n\\u00e9''' )>> .",
        "<e:s> <e:p> <<( <e:a> <e:b> \"it's \\\"\\\" )>> .\\n\u{e9}\" )>> .",
    ),
    ("<e:s> <e:p> <<( <e:a> <e:b> '''x'''@en )>> .", "<e:s> <e:p> <<( <e:a> <e:b> \"x\"@en )>> ."),
    (
        "<e:s> <e:p> <<( <e:a> <e:b> \"\"\"x\"\"\"@ar--rtl )>> .",
        "<e:s> <e:p> <<( <e:a> <e:b> \"x\"@ar--rtl )>> .",
    ),
    (
        "<e:s> <e:p> <<( <e:a> <e:b> \"\"\"x\"\"\"^^<e:d> )>> .",
        "<e:s> <e:p> <<( <e:a> <e:b> \"x\"^^<e:d> )>> .",
    ),
    (
        "<e:s> <e:p> <<( <e:a> <e:b> <<( <e:a> <e:b> '''x''' )>> )>> .",
        "<e:s> <e:p> <<( <e:a> <e:b> <<( <e:a> <e:b> \"x\" )>> )>> .",
    ),
    // And in a reified triple.
    (
        "<< <e:s> <e:p> \"\"\"x\"\"\" >> <e:q> '''y''' .",
        "_:r REIFIES <<( <e:s> <e:p> \"x\" )>> . _:r <e:q> \"y\" .",
    ),
    (
        "<e:x> <e:q> << <e:s> <e:p> '''x'''@en ~ <e:r> >> .",
        "<e:r> REIFIES <<( <e:s> <e:p> \"x\"@en )>> . <e:x> <e:q> <e:r> .",
    ),
    // Names with an escape or with dots, right before the last dot of the document.
    ("<e:s> <e:p> p:a\\~b.", "<e:s> <e:p> <e:a~b> ."),
    ("<e:s> <e:p> p:a\\~b.c\\..", "<e:s> <e:p> <e:a~b.c.> ."),
    ("_:a..b <e:p> _:a..b .", "_:a <e:p> _:a ."),
    // Both, with an annotation.
    (
        "<e:s> <e:p> '''x''' ~ [] {| <e:q> << <e:s> <e:p> '''y''' ~ [] >> |} .",
        "<e:s> <e:p> \"x\" . _:r REIFIES <<( <e:s> <e:p> \"x\" )>> . _:r <e:q> _:t . \
         _:t REIFIES <<( <e:s> <e:p> \"y\" )>> .",
    ),
];

/// Documents that no loader may read.
const REFUSED: &[&str] = &[
    "<e:s> <e:p> <e:o> ~ [ <e:q> <e:x> ] .",
    "<< <e:s> <e:p> <e:o> ~ [ <e:q> <e:x> ] >> <e:q> <e:x> .",
    "<e:s> <e:p> <e:o> ~ [ .",
    "<e:s> <e:p> <e:o> ~ ] .",
    "<e:s> <e:p> <e:o> ~ () .",
    "<e:s> <e:p> <e:o> ~ '''x''' .",
    "<e:s> <e:p> <<( '''x''' <e:b> <e:c> )>> .",
    "<e:s> <e:p> <<( <e:a> '''x''' <e:c> )>> .",
    "<e:s> <e:p> <<( <e:a> <e:b> '''x'' )>> .",
    "<e:s> <e:p> <<( <e:a> <e:b> '''x''' '''y''' )>> .",
    "<< <e:s> <e:p> '''x''' '''y''' >> <e:q> <e:x> .",
];

type Load = fn(&str) -> Result<Dataset, String>;

const BASE: &str = "http://example.org/";

/// The content of a graph of sparq, as a type that can compare blank nodes in triple terms.
fn quads(graph: Result<Graph, String>) -> Result<Dataset, String> {
    let lines: String = dataset_quads(&graph?)
        .iter()
        .map(|[s, p, o, g]| format!("{s} {p} {o} {g} .\n"))
        .collect();
    let quads = oxttl::NQuadsParser::new().for_slice(lines.as_bytes());
    Ok(quads.map(|q| q.unwrap_or_else(|e| panic!("{lines}: {e}"))).collect())
}

/// The same spelling works in Turtle, TriG and SPARQL.
const PREFIX: &str = "PREFIX p: <e:>\n";

fn in_graph(doc: &str) -> String {
    format!("<e:g> {{ {doc} }}")
}

/// Every way into sparq for a Turtle document.
const TURTLE: &[(&str, Load)] = &[
    ("Turtle", |d| quads(Graph::load_str(d, "turtle"))),
    ("Turtle with a base", |d| quads(Graph::load_str_with_base(d, "turtle", BASE))),
    ("Turtle from a reader", |d| quads(Graph::load_reader(d.as_bytes(), "turtle"))),
    ("Turtle, compressed", |d| quads(Graph::load_str_compressed(d, "turtle"))),
    ("oxttl", |d| {
        let triples = oxttl::TurtleParser::new().for_slice(d.as_bytes());
        triples
            .map(|t| t.map(|t| t.in_graph(GraphName::DefaultGraph)))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }),
];

/// Every way into sparq for a TriG document that keeps its graphs.
const TRIG: &[(&str, Load)] = &[
    ("TriG", |d| quads(Graph::load_dataset(d, "trig"))),
    ("TriG with a base", |d| quads(Graph::load_dataset_with_base(d, "trig", BASE))),
];

fn insert(data: &str) -> Result<Dataset, String> {
    let empty = Graph::load_str("", "turtle")?;
    let update = format!("{PREFIX}INSERT DATA {{ {data} }}");
    quads(sparq_engine::update(&empty, &update))
}

/// Reads the expected triples with the N-Triples parser, which shares no grammar with the Turtle
/// parsers.
fn expected(triples: &str, graph: GraphName) -> Dataset {
    let lines = triples
        .replace("REIFIES", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>")
        .replace(" . ", " .\n");
    oxttl::NTriplesParser::new()
        .for_slice(lines.as_bytes())
        .map(|t| t.unwrap_or_else(|e| panic!("{lines}: {e}")))
        .map(|t| t.in_graph(graph.clone()))
        .collect()
}

fn check(loader: &str, doc: &str, actual: Result<Dataset, String>, expected: &Dataset) {
    let actual = actual.unwrap_or_else(|e| panic!("{loader} refuses {doc}: {e}"));
    let [mut left, mut right] = [actual.clone(), expected.clone()];
    left.canonicalize(CanonicalizationAlgorithm::Unstable);
    right.canonicalize(CanonicalizationAlgorithm::Unstable);
    assert!(left == right, "{loader}: {doc}\nactual:\n{actual}\nexpected:\n{expected}");
}

#[test]
fn every_loader_reads_the_forms() {
    for (doc, triples) in FORMS {
        let default = expected(triples, GraphName::DefaultGraph);
        let text = format!("{PREFIX}{doc}");
        for (loader, load) in TURTLE.iter().chain(TRIG) {
            check(loader, doc, load(&text), &default);
        }
        // This one puts every triple into the default graph.
        let from_reader = quads(Graph::load_reader(text.as_bytes(), "trig"));
        check("TriG from a reader", doc, from_reader, &default);
        check("INSERT DATA", doc, insert(doc), &default);

        let named = expected(triples, NamedNode::new_unchecked("e:g").into());
        let text = format!("{PREFIX}{}", in_graph(doc));
        for (loader, load) in TRIG {
            check(loader, doc, load(&text), &named);
        }
        let data = format!("GRAPH {}", in_graph(doc));
        check("INSERT DATA, named graph", doc, insert(&data), &named);
    }
}

#[test]
fn every_loader_refuses_what_only_looks_similar() {
    for doc in REFUSED {
        for (loader, load) in TURTLE.iter().chain(TRIG) {
            let result = load(doc);
            assert!(result.is_err(), "{loader} reads {doc}: {result:?}");
        }
        for (loader, load) in TRIG {
            let result = load(&in_graph(doc));
            assert!(result.is_err(), "{loader} reads {doc} in a graph: {result:?}");
        }
    }
}

/// The loaders cut a large document into parts and read them at the same time. A long string may
/// hold what looks like the end of a statement.
#[test]
fn large_documents_keep_every_statement() {
    const STATEMENTS: usize = 4000;
    let doc: String = (0..STATEMENTS)
        .map(|i| {
            format!(
                "<e:s{i}> <e:p> <<( <e:a> <e:b> \"\"\"{i} .\n<e:x> <e:y> <e:z> .\n\"\"\" )>> .\n\
                 <e:s{i}> <e:q> <e:o> ~ [ ] {{| <e:r> '''{i} .\n@prefix e: <f:> .\n''' |}} .\n"
            )
        })
        .collect();
    for (loader, load) in TURTLE.iter().chain(TRIG) {
        assert_eq!(load(&doc).unwrap().len(), 4 * STATEMENTS, "{loader}");
    }
    for (loader, load) in TRIG {
        let actual = load(&in_graph(&doc)).unwrap().len();
        assert_eq!(actual, 4 * STATEMENTS, "{loader}, in a graph");
    }
}

/// `triplesBlock ::= triples ('.' triplesBlock?)?`, and `triples` can be a reified triple alone.
#[test]
fn a_reified_triple_needs_no_dot_at_the_end_of_a_graph() {
    for (doc, triples) in [
        ("<< <e:s> <e:p> <e:o> >>", "_:r REIFIES <<( <e:s> <e:p> <e:o> )>> ."),
        ("<< <e:s> <e:p> 'a' ~ <e:r> >>", "<e:r> REIFIES <<( <e:s> <e:p> \"a\" )>> ."),
        (
            "<e:s> <e:p> <e:o> . << << <e:s> <e:p> <e:o> ~ <e:r> >> <e:p> 1 >>",
            "<e:s> <e:p> <e:o> . <e:r> REIFIES <<( <e:s> <e:p> <e:o> )>> . \
             _:r REIFIES <<( <e:r> <e:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> )>> .",
        ),
    ] {
        let named = expected(triples, NamedNode::new_unchecked("e:g").into());
        let default = expected(triples, GraphName::DefaultGraph);
        for (loader, load) in TRIG {
            check(loader, doc, load(&in_graph(doc)), &named);
            check(loader, doc, load(&format!("GRAPH {}", in_graph(doc))), &named);
            check(loader, doc, load(&format!("{{{doc}}}")), &default);
            // Outside of a graph the dot is still needed.
            for text in [doc.to_owned(), format!("{doc} }}"), format!("{doc} <e:g> {{ }}")] {
                assert!(load(&text).is_err(), "{loader} reads {text}");
            }
        }
        let from_reader = quads(Graph::load_reader(in_graph(doc).as_bytes(), "trig"));
        check("TriG from a reader", doc, from_reader, &default);
        check("INSERT DATA", doc, insert(&format!("GRAPH {}", in_graph(doc))), &named);
    }
    for (loader, load) in TURTLE {
        assert!(load("<< <e:s> <e:p> <e:o> >>").is_err(), "{loader}");
    }
}

/// The ways into sparq for N-Triples and N-Quads. `crates/sparq-core/tests/version_lines.rs` has
/// those that write to disk.
const LINES: &[(&str, Load)] = &[
    ("N-Triples", |d| quads(Graph::load_str(d, "ntriples"))),
    ("N-Triples from a reader", |d| quads(Graph::load_reader(d.as_bytes(), "ntriples"))),
    ("N-Triples in parallel", |d| quads(Graph::load_reader_parallel(d.as_bytes(), "ntriples"))),
    ("N-Triples, compressed", |d| quads(Graph::load_str_compressed(d, "ntriples"))),
    ("N-Quads", |d| quads(Graph::load_str(d, "nquads"))),
    ("N-Quads as a dataset", |d| quads(Graph::load_dataset(d, "nquads"))),
    ("N-Quads from a reader", |d| quads(Graph::load_reader(d.as_bytes(), "nquads"))),
    ("a change in N-Quads", |d| {
        let mut graph = Graph::load_str("", "nquads")?;
        graph.apply_delta_nquads(d, "")?;
        quads(Ok(graph))
    }),
];

/// `versionDirective ::= 'VERSION' STRING_LITERAL_QUOTE`, on a line of its own.
#[test]
fn every_loader_reads_the_version_of_line_formats() {
    let one = "<e:s> <e:p> <e:o> .";
    let triple = expected(one, GraphName::DefaultGraph);
    for doc in [
        format!("VERSION \"1.2\"\n{one}\n"),
        format!("{one}\nVERSION \"1.2\"\n"),
        format!("{one}\nVERSION \"1.2\""),
        format!("# a comment\n\tVERSION\t\"1.2-basic\" # another\r\n\r\nVERSION \"\"\n{one}"),
    ] {
        for (loader, load) in LINES {
            check(loader, &doc, load(&doc), &triple);
        }
    }
    for doc in [
        format!("VERSION \"1.2\" {one}\n"),
        format!("{one} VERSION \"1.2\"\n"),
        format!("version \"1.2\"\n{one}\n"),
        format!("VERSION '1.2'\n{one}\n"),
        format!("VERSION 1.2\n{one}\n"),
        format!("VERSION <e:v>\n{one}\n"),
        format!("VERSION \"1.2\" .\n{one}\n"),
        format!("VERSION\n\"1.2\"\n{one}\n"),
        format!("{one}\nVERSION"),
        "<e:s> <e:p> <<( VERSION \"1.2\" <e:s> <e:p> <e:o> )>> .".to_owned(),
        "<e:s> <e:p> <<( VERSION \"1.2\"\n<e:s> <e:p> <e:o> )>> .".to_owned(),
    ] {
        for (loader, load) in LINES {
            let result = load(&doc);
            assert!(result.is_err(), "{loader} reads {doc:?}: {result:?}");
        }
    }
}
