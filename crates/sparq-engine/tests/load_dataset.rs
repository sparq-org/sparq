//! `LOAD` of a document that is a dataset: its named graphs keep their names, and `INTO GRAPH`
//! refuses it (SPARQL 1.2 Update §3.1.4).

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{
    apply_effects, ask, count, parse_update_rec2013, query, update, update_in_place,
    update_in_place_algebra_with_budget, update_in_place_capturing, update_in_place_with_budget,
    with_load_base, QueryBudget, UpdateEffect,
};
use std::path::PathBuf;

/// A directory with one document, `LOAD <file://doc.{extension}>`, removed when dropped.
struct Document(PathBuf);

impl Document {
    fn new(extension: &str, text: &str) -> Self {
        let name = format!("load-dataset-{}", oxrdf::BlankNode::default().as_str());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(format!("doc.{extension}")), text).unwrap();
        Document(dir)
    }

    /// The dataset after `sparql`. Both ways to apply an update must agree.
    fn load(&self, store: &str, sparql: &str) -> Result<Graph, String> {
        let mut graph = Graph::load_dataset(store, "trig").unwrap();
        with_load_base(&self.0, || {
            let rebuilt = update(&graph, sparql).map(|g| lines(&g));
            let in_place = update_in_place(&mut graph, sparql).map(|()| lines(&graph));
            assert_eq!(rebuilt, in_place);
            in_place.map(|_| graph)
        })
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One line for each triple and each named graph, blank nodes as `_`.
fn lines(graph: &Graph) -> Vec<String> {
    let sparql =
        "SELECT ?g ?s ?p ?o {{ ?s ?p ?o } UNION { GRAPH ?g {} OPTIONAL { GRAPH ?g { ?s ?p ?o }}}}";
    let term = |term: &Term| match term {
        Term::BlankNode(_) => "_".to_owned(),
        term => term.to_string().replace("http://e/", ""),
    };
    let line = |row: &Vec<Option<Term>>| {
        let terms: Vec<_> = row.iter().flatten().map(term).collect();
        terms.join(" ")
    };
    let mut lines: Vec<_> = query(graph, sparql)
        .unwrap()
        .rows
        .iter()
        .map(line)
        .collect();
    lines.sort();
    lines
}

const TRIG: &str = "PREFIX : <http://e/>
    :a :p :o . :g { :b :p :o . _:n :p _:n } _:n { :c :p _:n } :h { :b :p :o }";
const NQUADS: &str = "<http://e/a> <http://e/p> <http://e/o> .
    <http://e/b> <http://e/p> <http://e/o> <http://e/g> .
    _:n <http://e/p> _:n <http://e/g> .
    <http://e/c> <http://e/p> _:n _:n .
    <http://e/b> <http://e/p> <http://e/o> <http://e/h> .";

#[test]
fn named_graphs_keep_their_names() {
    for (extension, text) in [("trig", TRIG), ("nq", NQUADS)] {
        let document = Document::new(extension, text);
        let load = format!("LOAD <file://doc.{extension}>");
        // `:g` exists before, and keeps what it has.
        let store = "PREFIX : <http://e/> :z :p :o . :g { :z :p :o } :other { :z :p :o }";
        let graph = document.load(store, &load).unwrap();
        assert_eq!(
            lines(&graph),
            [
                "<a> <p> <o>",
                "<g> <b> <p> <o>",
                "<g> <z> <p> <o>",
                "<g> _ <p> _",
                "<h> <b> <p> <o>",
                "<other> <z> <p> <o>",
                "<z> <p> <o>",
                "_ <c> <p> _",
            ],
            "{extension}"
        );
        // A label is one node in the whole document, as a name of a graph too.
        let same = "PREFIX : <http://e/> ASK { GRAPH :g { ?n :p ?n } GRAPH ?n { :c :p ?n } }";
        assert!(ask(&graph, same).unwrap());
    }
}

/// JSON-LD and RDF/XML need features of `sparq-core`. Without them the error names the format.
#[test]
fn the_extension_names_the_format() {
    let json = r#"{"@id": "http://e/g", "@graph": [{"@id": "http://e/s", "http://e/p": "o"}]}"#;
    let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://e/">
        <rdf:Description rdf:about="http://e/s"><p>o</p></rdf:Description></rdf:RDF>"#;
    for (extension, format, text, line) in [
        ("jsonld", "jsonld", json, "<g> <s> <p> \"o\""),
        ("rdf", "rdfxml", xml, "<s> <p> \"o\""),
        ("OWL", "rdfxml", xml, "<s> <p> \"o\""),
    ] {
        let document = Document::new(extension, text);
        let loaded = document.load("", &format!("LOAD <file://doc.{extension}>"));
        match (Graph::load_dataset(text, format), loaded) {
            (Ok(_), Ok(graph)) => assert!(lines(&graph).contains(&line.to_owned()), "{extension}"),
            (Err(known), Err(error)) => assert!(error.ends_with(&known), "{error}"),
            (parsed, loaded) => panic!("{extension}: {:?} {:?}", parsed.err(), loaded.err()),
        }
    }
}

#[test]
fn blank_nodes_are_new_in_every_load() {
    let document = Document::new("trig", TRIG);
    let twice = "LOAD <file://doc.trig> ; LOAD <file://doc.trig>";
    let graph = document
        .load("PREFIX : <http://e/> _:n { :c :p _:n }", twice)
        .unwrap();
    // One graph of the store and one of each load, each named by its own node.
    let named = "SELECT ?g { GRAPH ?g { <http://e/c> ?p ?g } }";
    assert_eq!(count(&graph, named).unwrap(), 3);
    assert_eq!(
        count(&graph, "SELECT ?n { GRAPH <http://e/g> { ?n ?p ?n } }").unwrap(),
        2
    );
}

/// `check_destination` in `update.rs` refuses them.
#[test]
fn into_graph_refuses_named_graphs() {
    for text in [TRIG, "<http://e/g> { <http://e/a> <http://e/p> _:n }"] {
        let document = Document::new("trig", text);
        let into = |silent: &str| {
            let sparql = format!("LOAD {silent} <file://doc.trig> INTO GRAPH <http://e/into>");
            document.load("", &sparql)
        };
        let error = into("").err().unwrap();
        assert_eq!(
            error,
            "LOAD <file://doc.trig> INTO GRAPH <http://e/into>: the document has named graphs \
             (LOAD without INTO GRAPH keeps them)"
        );
        assert_eq!(lines(&into("SILENT").unwrap()), [""; 0]);
    }
    // These formats can have named graphs, but these documents have none.
    for (extension, text) in [
        ("trig", "PREFIX : <http://e/> :a :p :o . { :b :p :o }"),
        (
            "nq",
            "<http://e/a> <http://e/p> <http://e/o> .\n<http://e/b> <http://e/p> <http://e/o> .",
        ),
    ] {
        let document = Document::new(extension, text);
        let sparql = format!("LOAD <file://doc.{extension}> INTO GRAPH <http://e/into>");
        let graph = document.load("", &sparql).unwrap();
        assert_eq!(lines(&graph), ["<into> <a> <p> <o>", "<into> <b> <p> <o>"]);
    }
}

#[test]
fn an_empty_document_creates_the_graph_that_the_update_names() {
    let document = Document::new("ttl", "");
    let into = "LOAD <file://doc.ttl> INTO GRAPH <http://e/into>";
    assert_eq!(lines(&document.load("", into).unwrap()), ["<into>"]);
    let empty: [&str; 0] = [];
    let graph = document.load("", "LOAD <file://doc.ttl>").unwrap();
    assert_eq!(lines(&graph), empty);

    let mut graph = Graph::new();
    let effects = with_load_base(&document.0, || {
        update_in_place_capturing(&mut graph, into, &QueryBudget::unlimited())
    });
    let mut replayed = Graph::new();
    apply_effects(&mut replayed, &effects.unwrap()).unwrap();
    assert_eq!(lines(&replayed), ["<into>"]);
}

#[test]
fn effects_carry_every_graph() {
    let document = Document::new("trig", TRIG);
    let sparql = "LOAD <file://doc.trig>";
    let mut graph = Graph::new();
    let effects = with_load_base(&document.0, || {
        update_in_place_capturing(&mut graph, sparql, &QueryBudget::unlimited())
    });
    let effects = effects.unwrap();
    let is_load =
        |e: &UpdateEffect| matches!(e, UpdateEffect::Delta { deletes, .. } if deletes.is_empty());
    assert!(
        effects.len() == 4 && effects.iter().all(is_load),
        "{effects:?}"
    );
    let mut replayed = Graph::new();
    apply_effects(&mut replayed, &effects).unwrap();
    assert_eq!(lines(&replayed), lines(&graph));
    assert_eq!(lines(&replayed).len(), 5);
}

/// The caller that checks writes sees the graphs of the document before any of them changes.
#[test]
fn every_loaded_graph_needs_permission() {
    let document = Document::new(
        "trig",
        "PREFIX : <http://e/> :g { :a :p :o } :h { :a :p :o }",
    );
    let plain = Document::new("trig", "<http://e/a> <http://e/p> <http://e/o> .");
    for (document, into, expected) in [
        (&document, "", vec!["<http://e/g>", "<http://e/h>"]),
        (&plain, "", vec!["DEFAULT"]),
        (
            &plain,
            "INTO GRAPH <http://e/into>",
            vec!["<http://e/into>"],
        ),
    ] {
        let sparql = format!("LOAD <file://doc.trig> {into}");
        let update = parse_update_rec2013(&sparql).unwrap();
        for refuse in [None, Some("<http://e/h>"), Some("DEFAULT")] {
            let mut graph = Graph::new();
            let mut calls = Vec::new();
            let mut authorize = |deletes: &[Option<Term>], inserts: &[Option<Term>]| {
                assert!(deletes.is_empty());
                let name = |g: &Option<Term>| g.as_ref().map_or("DEFAULT".into(), Term::to_string);
                calls.push(inserts.iter().map(name).collect::<Vec<_>>());
                match refuse {
                    Some(graph) if calls[0].iter().any(|g| g == graph) => Err("no".to_owned()),
                    _ => Ok(()),
                }
            };
            let budget = QueryBudget::unlimited();
            let result = with_load_base(&document.0, || {
                let authorize = Some(&mut authorize as &mut _);
                update_in_place_algebra_with_budget(&mut graph, &update, None, authorize, &budget)
            });
            assert!(calls.len() == 1 && calls[0] == expected, "{sparql}: {calls:?}");
            let refused = refuse.is_some_and(|graph| expected.contains(&graph));
            assert_eq!(result.is_err(), refused, "{sparql} {refuse:?}");
            assert_eq!(lines(&graph).is_empty(), refused, "{sparql} {refuse:?}");
        }
    }
}

#[test]
fn the_budget_counts_the_triples_of_all_graphs() {
    let document = Document::new("trig", TRIG);
    for (max_rows, fits) in [(5, true), (4, false)] {
        let mut graph = Graph::new();
        let budget = QueryBudget {
            max_rows: Some(max_rows),
            ..QueryBudget::unlimited()
        };
        let result = with_load_base(&document.0, || {
            update_in_place_with_budget(&mut graph, "LOAD <file://doc.trig>", &budget)
        });
        assert_eq!(result.is_ok(), fits, "{result:?}");
        assert_eq!(lines(&graph).len(), if fits { 5 } else { 0 });
    }
}
