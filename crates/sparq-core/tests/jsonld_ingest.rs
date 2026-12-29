//! JSON-LD loading through the native reader.
#![cfg(feature = "jsonld")]

use oxrdf::Term;
use sparq_core::Graph;
use sparq_jsonld::{DocumentLoader, JsonLdError, JsonLdErrorCode, NoopLoader, RemoteDocument};
use std::cell::Cell;
use std::collections::BTreeSet;

fn triples(graph: &Graph) -> BTreeSet<String> {
    let term = |id| graph.dict().term(id).to_string();
    graph
        .iter_ids()
        .map(|[s, p, o]| format!("{} {} {}", term(s), term(p), term(o)))
        .collect()
}

fn load(doc: &str) -> BTreeSet<String> {
    triples(&Graph::load_str(doc, "jsonld").unwrap())
}

fn error(doc: &str) -> String {
    let error = Graph::load_str(doc, "jsonld")
        .err()
        .expect("the document is refused");
    assert_eq!(
        Graph::load_dataset(doc, "jsonld").err(),
        Some(error.clone())
    );
    assert_eq!(
        Graph::load_str_with_base(doc, "jsonld", "urn:base").err(),
        Some(error.clone())
    );
    error
}

#[test]
fn literals_keep_their_datatype_language_and_direction() {
    assert_eq!(
        load(
            r#"{"@id":"urn:s","urn:p":["a",1,1.5,true,
                {"@value":"x","@language":"EN-gb"},
                {"@value":"y","@language":"he","@direction":"rtl"},
                {"@value":"z","@direction":"rtl"},
                {"@value":{"b":1,"a":[]},"@type":"@json"}]}"#
        ),
        [
            r#""a""#,
            r#""1"^^<http://www.w3.org/2001/XMLSchema#integer>"#,
            r#""1.5E0"^^<http://www.w3.org/2001/XMLSchema#double>"#,
            r#""true"^^<http://www.w3.org/2001/XMLSchema#boolean>"#,
            r#""x"@en-gb"#,
            r#""y"@he--rtl"#,
            r#""z""#,
            r#""{\"a\":[],\"b\":1}"^^<http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON>"#,
        ]
        .into_iter()
        .map(|o| format!("<urn:s> <urn:p> {o}"))
        .collect()
    );
}

#[test]
fn blank_nodes_keep_valid_labels_and_get_new_ones_otherwise() {
    let doc = r#"[{"@id":"_:a","urn:p":{"@id":"_:not a label"}},
                  {"@id":"_:not a label","urn:q":{"urn:r":1}}]"#;
    let (first, second) = (
        Graph::load_str(doc, "jsonld"),
        Graph::load_str(doc, "jsonld"),
    );
    let blanks = |graph: Result<Graph, String>| -> BTreeSet<String> {
        let graph = graph.unwrap();
        assert_eq!(graph.len(), 3);
        graph
            .dict()
            .iter()
            .filter_map(|(id, _)| match graph.dict().term(id) {
                Term::BlankNode(b) => {
                    oxrdf::BlankNode::new(b.as_str()).expect("a valid label");
                    Some(b.as_str().to_string())
                }
                _ => None,
            })
            .collect()
    };
    let (first, second) = (blanks(first), blanks(second));
    assert_eq!(
        first.len(),
        3,
        "both uses of an invalid label are one node: {first:?}"
    );
    assert_eq!(
        first.intersection(&second).collect::<Vec<_>>(),
        ["a"],
        "documents share no node that they do not label"
    );
}

#[test]
fn a_dataset_keeps_its_graphs_apart() {
    let doc = r#"[{"@id":"urn:g2","@graph":{"@id":"urn:s","urn:p":[7,"in g2"]}},
                  {"@id":"urn:g1","@graph":{"@id":"urn:s","urn:p":"in g1"},"urn:q":"default"},
                  {"@id":"urn:g2","@graph":{"@id":"urn:t","urn:p":"in g2"}}]"#;
    let dataset = Graph::load_dataset(doc, "jsonld").unwrap();
    assert_eq!(
        triples(&dataset),
        [r#"<urn:g1> <urn:q> "default""#.to_string()].into()
    );
    let named: Vec<_> = dataset
        .named()
        .iter()
        .map(|(n, g)| (n.to_string(), g.len()))
        .collect();
    assert_eq!(
        named,
        [("<urn:g2>".to_string(), 3), ("<urn:g1>".to_string(), 1)]
    );
    let g1 = &dataset.named()[1].1;
    assert_eq!(
        triples(g1),
        [r#"<urn:s> <urn:p> "in g1""#.to_string()].into()
    );
    assert_eq!(
        g1.dict().len(),
        3,
        "a graph's dictionary holds its own terms only"
    );
    assert_eq!(load(doc).len(), 5, "load_str folds the graphs");
}

#[test]
fn invalid_documents_are_errors() {
    for (doc, expected) in [
        ("{ not json", "expected"),
        (r#"{"@id":1}"#, "invalid @id value"),
        (r#"{"@context":"urn:c"}"#, "urn:c"),
        (
            r#"{"@context":{"a":"b:x","b":"a:x"}}"#,
            "cyclic IRI mapping",
        ),
    ] {
        let error = error(doc);
        assert!(error.contains(expected), "{doc}: {error}");
    }
    let error = Graph::load_str_with_base("{}", "jsonld", "not an IRI")
        .err()
        .unwrap();
    assert!(error.contains("invalid base IRI"), "{error}");
    assert_eq!(
        Graph::load_dataset_with_base("{}", "jsonld", "not an IRI").err(),
        Some(error)
    );
}

#[test]
fn large_integers_keep_every_digit() {
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    for n in ["9007199254740993", "-1050118621198921729"] {
        let expected = [format!(r#"<urn:s> <urn:p> "{n}"^^<{integer}>"#)].into();
        assert_eq!(load(&format!(r#"{{"@id":"urn:s","urn:p":{n}}}"#)), expected);
    }
}

#[test]
fn a_byte_order_mark_is_skipped() {
    let doc = "\u{feff}{\"@id\":\"urn:s\",\"urn:p\":\"o\"}";
    assert_eq!(load(doc).len(), 1);
    error(&format!("\u{feff}{doc}"));
}

/// Nesting and definition chains have a limit of their own, on a thread's default stack.
#[test]
fn nesting_and_chains_of_definitions_are_limited() {
    let nested = |depth: usize| format!("{}1{}", r#"{"urn:p":"#.repeat(depth), "}".repeat(depth));
    assert_eq!(load(&nested(60)).len(), 60);
    let lists = |depth: usize| {
        format!(
            r#"{{"urn:p":{}{}}}"#,
            r#"{"@list":["#.repeat(depth),
            "]}".repeat(depth)
        )
    };
    load(&lists(30));
    let chain = |links: usize| {
        let terms: String = (0..links)
            .map(|i| format!(r#""t{i}":"t{}:x","#, i + 1))
            .collect();
        format!(r#"{{"@context":{{{terms}"t{links}":"urn:"}},"t0":1}}"#)
    };
    assert_eq!(load(&chain(20)).len(), 1);
    for size in [1_000, 100_000] {
        for doc in [nested(size), lists(size), chain(size), "[".repeat(size)] {
            error(&doc);
        }
    }
}

/// The limits grow with the document: one whose nodes each carry a context needs more than the
/// processor's default budget, and still loads.
#[test]
fn many_embedded_contexts_load() {
    let context: String = (0..60).map(|i| format!(r#""t{i}":"urn:t{i}","#)).collect();
    let node =
        |i: usize| format!(r#"{{"@context":{{{context}"p":"urn:p"}},"@id":"urn:{i}","p":{i}}}"#);
    let n = 80_000;
    let doc = format!("[{}]", (0..n).map(node).collect::<Vec<_>>().join(","));
    assert_eq!(Graph::load_str(&doc, "jsonld").unwrap().len(), n);
}

/// A context that many nodes apply over a large one counts once, however they apply it.
#[test]
fn repeated_contexts_load() {
    let terms = |prefix: &str| -> String {
        (0..600)
            .map(|i| format!(r#""{prefix}{i}":"urn:{prefix}:{i}","#))
            .collect()
    };
    let (outer, inner) = (terms("o"), terms("i"));
    let n = 20_000;
    let nodes = |node: &dyn Fn(usize) -> String| (0..n).map(node).collect::<Vec<_>>().join(",");
    let scoped = |term: &str| {
        format!(r#"{{{outer}"{term}":{{"@id":"urn:x","@context":{{{inner}"p":"urn:p"}}}}}}"#)
    };
    let typed = nodes(&|i| format!(r#"{{"@id":"urn:{i}","@type":"T","p":{i}}}"#));
    let valued = nodes(&|i| format!(r#"{{"@id":"urn:{i}","p":{i}}}"#));
    let embedded =
        nodes(&|i| format!(r#"{{"@context":{{"@language":"en"}},"@id":"urn:{i}","o1":"{i}"}}"#));
    let own = nodes(&|i| format!(r#"{{"@context":{{"@base":"urn:{i}"}},"@id":"","o1":{i}}}"#));
    for (doc, triples) in [
        (
            format!(r#"{{"@context":{},"@graph":[{typed}]}}"#, scoped("T")),
            2 * n,
        ),
        (
            format!(
                r#"{{"@context":{},"@id":"urn:s","v":[{valued}]}}"#,
                scoped("v")
            ),
            2 * n,
        ),
        (
            format!(r#"{{"@context":{{{outer}"p":"urn:p"}},"@graph":[{embedded}]}}"#),
            n,
        ),
        (
            format!(r#"{{"@context":{{{outer}"p":"urn:p"}},"@graph":[{own}]}}"#),
            n,
        ),
    ] {
        assert_eq!(Graph::load_str(&doc, "jsonld").unwrap().len(), triples);
    }
}

/// No size limit stops a document whose terms are short, however little text its values have.
#[test]
fn many_short_values_load() {
    let values = vec!["1"; 1_500_000].join(",");
    let doc = format!(r#"{{"@id":"urn:s","urn:p":{{"@list":[{values}]}}}}"#);
    assert_eq!(Graph::load_str(&doc, "jsonld").unwrap().len(), 3_000_001);
}

/// Contexts and objects with very many members take time in proportion to them.
#[test]
fn wide_documents_load() {
    let n = 30_000;
    let doc = |context: &dyn Fn(usize) -> String, member: &dyn Fn(usize) -> String| {
        let context: Vec<_> = (0..n).map(context).collect();
        let members: Vec<_> = (0..n).map(member).collect();
        format!(
            r#"{{"@context":{{"p":"urn:p:",{}}},"@id":"urn:s","urn:q":0,{}}}"#,
            context.join(","),
            members.join(",")
        )
    };
    let plain = doc(&|i| format!(r#""t{i}":"p:{i}""#), &|i| {
        format!(r#""t{i}":1"#)
    });
    assert_eq!(load(&plain).len(), n + 1);
    let types = doc(&|i| format!(r#""t{i}":"@type""#), &|i| {
        format!(r#""t{i}":"urn:{i}""#)
    });
    assert_eq!(load(&types).len(), n + 1);
    let nests = doc(&|i| format!(r#""t{i}":"@nest""#), &|i| {
        format!(r#""t{i}":{{"p:{i}":1}}"#)
    });
    assert_eq!(load(&nests).len(), n + 1);
}

/// A short term for a long IRI must not make a small document cost a large multiple of it.
#[test]
fn expansion_far_beyond_the_document_is_refused() {
    let items = vec![r#"{"p":0}"#; 40_000].join(",");
    let doc = format!(
        r#"{{"@context":{{"p":"urn:{}/p"}},"@graph":[{items}]}}"#,
        "x".repeat(100_000)
    );
    assert_eq!(error(&doc), sparq_jsonld::rdf_text::EXPANDS_TOO_FAR);

    // Text that no part of the result shows counts too.
    let long = "x".repeat(200_000);
    let keys: Vec<_> = (0..40_000).map(|i| format!(r#""k{i}":null"#)).collect();
    let nodes = vec![r#"{"@id":"a"}"#; 40_000].join(",");
    for doc in [
        format!(
            r#"{{"@context":{{"@vocab":"urn:{long}"}},{}}}"#,
            keys.join(",")
        ),
        format!(
            r#"{{"@context":{{"@vocab":"urn:{long}"}},"@nest":{{{}}}}}"#,
            keys.join(",")
        ),
        format!(r#"{{"@context":{{"@base":"http://e/{long}/"}},"@graph":[{nodes}]}}"#),
    ] {
        let error = error(&doc);
        assert!(error.contains("work budget"), "{error}");
    }
}

/// The same through IRIs that contexts build up, or that references resolve against.
#[test]
fn long_iris_in_contexts_are_limited() {
    let n = 20_000;
    let repeat = |item: &str| vec![item; n].join(",");
    let long = "v/".repeat(100_000);
    let terms = |value: &str| {
        (0..n)
            .map(|i| format!(r#""t{i}":{value}"#))
            .collect::<Vec<_>>()
            .join(",")
    };
    let chain: Vec<_> = (1..60)
        .map(|i| {
            format!(
                r#""t{i}":{{"@id":"t{}:{}","@prefix":true}}"#,
                i - 1,
                "y".repeat(9_000)
            )
        })
        .collect();
    let chained = |i: usize| format!(r#""u{i}":"t59:a""#);
    let chained: Vec<_> = (0..n).map(chained).collect();
    for context in [
        format!(
            r#"[{{"@base":"http://e/{long}"}},{}]"#,
            repeat(r#"{"@base":"a/"}"#)
        ),
        format!(
            r#"[{{"@vocab":"http://e/{long}"}},{}]"#,
            repeat(r#"{"@vocab":"a"}"#)
        ),
        format!(r#"{{"@vocab":"urn:{long}",{}}}"#, terms(r#""b""#)),
        format!(r#"{{"@vocab":"urn:{long}",{}}}"#, terms("{}")),
        format!(r#"{{"p":"urn:{long}",{}}}"#, terms(r#""p:b""#)),
        format!(
            r#"{{"p":"urn:{long}",{}}}"#,
            terms(r#"{"@id":"urn:x","@type":"p:b"}"#)
        ),
        format!(
            r#"{{"t0":{{"@id":"urn:","@prefix":true}},{},{}}}"#,
            chain.join(","),
            chained.join(",")
        ),
    ] {
        let error = error(&format!(
            r#"{{"@context":{context},"@id":"urn:s","urn:p":1}}"#
        ));
        assert!(error.contains("work budget"), "{error}");
    }
    for (base, reference) in [
        (format!("http://e/{}", "v".repeat(200_000)), "a"),
        (format!("http://e/a?{long}"), "a"),
        (format!("http://e/{long}"), "/a"),
    ] {
        let error = error(&format!(
            r#"{{"@context":{{"@base":"{base}","p":{{"@id":"urn:p","@type":"@id"}}}},"@id":"urn:s","p":[{}]}}"#,
            repeat(&format!("{reference:?}"))
        ));
        assert!(error.contains("work budget"), "{error}");
    }
}

/// Contexts nested in one another are validated without a copy of each.
#[test]
fn nested_scoped_contexts_load() {
    let mut context = format!(r#"{{"p":"urn:{}"}}"#, "x".repeat(400_000));
    for _ in 0..30 {
        context = format!(r#"{{"t":{{"@id":"urn:t","@context":{context}}}}}"#);
    }
    assert_eq!(
        load(&format!(r#"{{"@context":{context},"@id":"urn:s","t":1}}"#)).len(),
        1
    );
}

/// Items that name the same context need it, and its size counts, only once.
#[test]
fn a_context_named_by_many_items_is_loaded_once() {
    struct Counting(String, Cell<usize>);
    impl DocumentLoader for Counting {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            self.1.set(self.1.get() + 1);
            Ok(RemoteDocument::new(self.0.as_str(), url))
        }
    }
    let terms: String = (0..600)
        .map(|i| format!(r#""t{i}":"urn:t:{i}","#))
        .collect();
    let loader = Counting(
        format!(r#"{{"@context":{{{terms}"p":"urn:p"}}}}"#),
        Cell::new(0),
    );
    let n = 20_000;
    let plain = |i: usize| format!(r#"{{"@context":"urn:c","@id":"urn:{i}","p":{i}}}"#);
    let based =
        |i: usize| format!(r#"{{"@context":["urn:c",{{"@base":"urn:{i}"}}],"@id":"","p":{i}}}"#);
    for item in [&plain as &dyn Fn(usize) -> String, &based] {
        loader.1.set(0);
        let doc = format!("[{}]", (0..n).map(item).collect::<Vec<_>>().join(","));
        let graph = Graph::load_jsonld_with_loader(&doc, None, &loader).unwrap();
        assert_eq!((graph.len(), loader.1.get()), (n, 1));
    }

    // Here each item applies it to another context.
    let after =
        |i: usize| format!(r#"{{"@context":[{{"@base":"urn:{i}"}},"urn:c"],"@id":"","p":{i}}}"#);
    let import = |i: usize| {
        format!(
            r#"{{"@context":[{{"@base":"urn:{i}"}},{{"@version":1.1,"@import":"urn:c"}}],"@id":"","p":{i}}}"#
        )
    };
    for item in [&after as &dyn Fn(usize) -> String, &import] {
        loader.1.set(0);
        let doc = format!("[{}]", (0..100).map(item).collect::<Vec<_>>().join(","));
        let graph = Graph::load_jsonld_with_loader(&doc, None, &loader).unwrap();
        assert_eq!((graph.len(), loader.1.get()), (100, 1));
    }
}

#[test]
fn a_loader_supplies_contexts_by_url() {
    struct One;
    impl DocumentLoader for One {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            match url {
                "urn:c" => Ok(RemoteDocument::new(r#"{"@context":{"p":"urn:p"}}"#, url)),
                _ => Err(JsonLdError::with_detail(
                    JsonLdErrorCode::LoadingRemoteContextFailed,
                    format!("no {url}"),
                )),
            }
        }
    }
    let load = |context: &str, loader: &dyn DocumentLoader| {
        let doc = format!(r#"{{"@context":"{context}","@id":"s","p":{{"@id":"o"}}}}"#);
        Graph::load_jsonld_with_loader(&doc, Some("http://ex/d/"), loader).map(|g| triples(&g))
    };
    assert_eq!(
        load("urn:c", &One).unwrap(),
        ["<http://ex/d/s> <urn:p> <http://ex/d/o>".to_string()].into()
    );
    assert!(load("urn:other", &One)
        .unwrap_err()
        .contains("no urn:other"));
    assert!(load("urn:c", &NoopLoader).is_err());
    // The document itself is not loaded by URL.
    let string = Graph::load_jsonld_with_loader(r#""urn:c""#, None, &One);
    assert!(string.unwrap().is_empty());
}

#[test]
fn a_dataset_of_more_graphs_than_its_size_allows_is_refused() {
    // An entry of a graph container states a named graph in a few bytes.
    let dataset = |n: usize| {
        let entries = vec![r#"{"p":1}"#; n].join(",");
        let context = r#"{"p":{"@id":"urn:p","@container":"@graph"}}"#;
        Graph::load_dataset(
            &format!(r#"{{"@context":{context},"p":[{entries}]}}"#),
            "jsonld",
        )
    };
    assert_eq!(dataset(1_000).unwrap().named().len(), 1_000);
    let error = dataset(230_000).err().unwrap();
    assert_eq!(error, sparq_jsonld::rdf_text::TOO_MUCH_MEMORY);
    assert!(sparq_jsonld::untrusted::is_limit(&error));
}

/// The processor stops at a fixed depth, however a document reaches it, and well before the stack
/// ends.
#[test]
fn nesting_ends_with_an_error() {
    struct Chain;
    impl DocumentLoader for Chain {
        fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
            let i: usize = url.strip_prefix("urn:c").unwrap().parse().unwrap();
            let next = i + 1;
            let context =
                format!(r#"{{"@context":{{"t{i}":{{"@id":"urn:t","@context":"urn:c{next}"}}}}}}"#);
            Ok(RemoteDocument::new(context, url))
        }
    }
    const NESTED: usize = 127;
    let run = || {
        let nested = |n: usize| format!("{}1{}", r#"{"urn:p":"#.repeat(n), "}".repeat(n));
        assert_eq!(load(&nested(NESTED)).len(), NESTED);
        for n in NESTED + 1..NESTED + 5 {
            let error = Graph::load_str(&nested(n), "jsonld").err().unwrap();
            assert!(sparq_jsonld::untrusted::is_limit(&error), "{n}: {error}");
        }
        // Each context has a term whose own context is the next one.
        let error = Graph::load_jsonld_with_loader(r#"{"@context":"urn:c0","t0":1}"#, None, &Chain);
        let error = error.err().unwrap();
        assert!(sparq_jsonld::untrusted::is_limit(&error), "{error}");
    };
    // An unoptimised build takes several times the stack.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// Items can each add a term of their own to a large context.
#[test]
fn a_large_context_that_many_items_add_to_loads() {
    let terms: String = (0..2_000)
        .map(|i| format!(r#""t{i}":"urn:t:{i}","#))
        .collect();
    let item = |i: usize| {
        let text = "x".repeat(250);
        format!(
            r#"{{"@context":{{"own{i}":"urn:own:{i}"}},"@id":"urn:{i}","own{i}":"{text}","p":"{text}"}}"#
        )
    };
    let n = 3_000;
    let items = (0..n).map(item).collect::<Vec<_>>().join(",");
    assert_eq!(
        load(&format!(
            r#"{{"@context":{{{terms}"p":"urn:p"}},"@graph":[{items}]}}"#
        ))
        .len(),
        2 * n
    );
}

/// Small items can each apply the large context of a term to a context of their own.
#[test]
fn a_large_scoped_context_applies_to_many_small_items() {
    let terms: String = (0..2_700)
        .map(|i| format!(r#""term{i}":"urn:t:{i}","#))
        .collect();
    let item = |i: usize| {
        format!(
            r#"{{"@context":{{"@base":"http://e/{i}/"}},"@id":"x","about":{{"term1":"hello","term2":{i}}}}}"#
        )
    };
    let n = 300;
    let items = (0..n).map(item).collect::<Vec<_>>().join(",");
    let context = format!(r#"{{"about":{{"@id":"urn:about","@context":{{{terms}"p":"urn:p"}}}}}}"#);
    assert_eq!(
        load(&format!(r#"{{"@context":{context},"@graph":[{items}]}}"#)).len(),
        3 * n
    );
}
