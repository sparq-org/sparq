//! sq-rt6v — **graph serialiser oracle** for the RDF *graph* writers in
//! `sparq_server::graph` (`triples_to_ntriples` / `triples_to_turtle` / `triples_to_rdfxml`).
//!
//! Mirrors the SELECT/ASK `tests/serializer_oracle.rs` but for the graph syntaxes: OUR
//! serialised output is fed back through an INDEPENDENT reference parser (oxigraph's
//! `oxttl` Turtle parser and `oxrdfxml` RDF/XML parser) and the recovered triple SET is
//! required to equal the source graph exactly. A `contains` check proves a byte is present;
//! this proves the document is well-formed AND lossless.
//!
//! The source graphs come from the REAL engine (CONSTRUCT over a random Turtle graph, the
//! same generator style as the engine's exec tests) so the hazard cells — typed/lang
//! literals, blank nodes, escapable lexical forms, IRIs that the writers must compact or
//! escape — flow through the writers as they would in production.

use oxrdf::{NamedOrBlankNode, Term, Triple};
use sparq_core::Graph;
use sparq_engine::construct_or_describe;
use sparq_server::graph::{parse_rdfxml, triples_to_ntriples, triples_to_rdfxml, triples_to_turtle};

/// An order-independent fingerprint of a triple set: each triple rendered to its canonical
/// N-Triples line, the whole list sorted. Two graphs share a fingerprint iff they are the
/// same set of triples. (Blank-node labels are compared verbatim here; the round-trips
/// below preserve labels, so that is exact for these inputs.)
fn triple_set(triples: &[Triple]) -> Vec<String> {
    let mut out: Vec<String> = triples.iter().map(|t| format!("{} {} {} .", t.subject, t.predicate, t.object)).collect();
    out.sort();
    out
}

/// Re-parses our Turtle output with the reference `oxttl` Turtle parser.
fn reparse_turtle(ttl: &str) -> Vec<Triple> {
    oxttl::TurtleParser::new()
        .for_slice(ttl.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|e| panic!("reference Turtle parser REJECTED our output: {e}\n--- output ---\n{ttl}"))
}

/// Asserts every graph writer round-trips `triples` exactly (well-formed + lossless set).
fn assert_graph_roundtrips(label: &str, triples: &[Triple]) {
    let expect = triple_set(triples);

    // N-Triples (sanity — it is the canonical form, re-parsed as Turtle since NT ⊂ Turtle).
    let nt = triples_to_ntriples(triples).unwrap();
    assert_eq!(triple_set(&reparse_turtle(&nt)), expect, "[{label}/N-Triples] set must round-trip\n{nt}");

    // Prefix-compacting Turtle.
    let ttl = triples_to_turtle(triples).unwrap();
    assert_eq!(triple_set(&reparse_turtle(&ttl)), expect, "[{label}/Turtle] set must round-trip\n{ttl}");

    // RDF/XML.
    let xml = triples_to_rdfxml(triples).unwrap();
    let back = parse_rdfxml(xml.as_bytes(), None)
        .unwrap_or_else(|e| panic!("[{label}/RDF-XML] reference parser REJECTED our output: {e}\n{xml}"));
    assert_eq!(triple_set(&back), expect, "[{label}/RDF-XML] set must round-trip\n{xml}");
}

/// Deterministic LCG → a random Turtle graph mixing IRIs (some under registered prefixes,
/// so the writers must compact them) and hazardous literals (escapable / typed / lang).
fn random_graph_ttl(seed0: u64, n_nodes: u32, n_edges: usize) -> String {
    let mut seed = seed0;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let lits = [
        r#""plain""#,
        "\"line1\\nline2\"",
        "\"q\\\"uote\"",
        r#""café"@fr"#,
        // Raw `<`, `>`, `&` in a literal value — the RDF/XML writer must XML-escape these,
        // and the Turtle writer must keep them intact. A robust escaping check.
        r#""a <angle> & ampersand""#,
        r#""99"^^<http://www.w3.org/2001/XMLSchema#integer>"#,
        r#""2020-01-02T03:04:05Z"^^<http://www.w3.org/2001/XMLSchema#dateTime>"#,
    ];
    // foaf:/rdf: predicates exercise prefix compaction in the writers.
    let mut ttl = String::from(
        "@prefix ex: <http://ex/> .\n\
         @prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
         @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n",
    );
    for _ in 0..n_edges {
        let a = next() % n_nodes;
        match next() % 4 {
            0 => {
                let b = next() % n_nodes;
                ttl.push_str(&format!("ex:n{a} foaf:knows ex:n{b} .\n"));
            }
            1 => {
                let l = lits[(next() as usize) % lits.len()];
                ttl.push_str(&format!("ex:n{a} foaf:name {l} .\n"));
            }
            2 => {
                ttl.push_str(&format!("ex:n{a} rdf:type foaf:Person .\n"));
            }
            _ => {
                ttl.push_str(&format!("ex:n{a} foaf:knows [ foaf:name \"t{}\" ] .\n", next() % 5));
            }
        }
    }
    ttl
}

#[test]
fn graph_writers_roundtrip_engine_constructs() {
    // CONSTRUCT the whole graph back out (`?s ?p ?o`), so the engine produces a real triple
    // list (with the random graph's hazards) that we push through every writer.
    for seed in [1u64, 7, 42, 1234, 98765] {
        let ttl = random_graph_ttl(seed, 20, 140);
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let triples = construct_or_describe(&g, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }").unwrap();
        assert_graph_roundtrips(&format!("seed{seed}"), &triples);
    }
}

#[test]
fn graph_writers_roundtrip_empty_graph() {
    // Zero triples: every writer must emit a valid (empty-graph) document.
    assert_graph_roundtrips("empty", &[]);
}

/// RDF/XML cannot use `rdf:about` as a predicate. The buffered writer must refuse the graph
/// with an `Err` rather than return an unterminated document that silently lacks the bad
/// triple and every triple after it. The other writers encode the same graph fine.
#[test]
fn rdfxml_refuses_a_forbidden_predicate_instead_of_truncating() {
    let ttl = "<http://ex/a> <http://ex/p> \"before\" .\n\
               <http://ex/a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#about> \"bad\" .\n\
               <http://ex/b> <http://ex/p> \"after\" .\n";
    let g = Graph::load_str(ttl, "turtle").unwrap();
    let triples = construct_or_describe(&g, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }").unwrap();
    assert_eq!(triples.len(), 3);

    let err = triples_to_rdfxml(&triples).expect_err("rdf:about as a predicate must be refused");
    assert!(err.contains("serialising the graph"), "unexpected message: {err}");

    assert_eq!(reparse_turtle(&triples_to_ntriples(&triples).unwrap()).len(), 3);
    assert_eq!(reparse_turtle(&triples_to_turtle(&triples).unwrap()).len(), 3);
}

/// What RDF/XML needs a detour for. Each graph used to come out as a document that no reader accepts,
/// or with another text.
#[test]
fn rdfxml_writes_types_labels_and_line_breaks_that_xml_restricts() {
    let read_back = |ttl: &str| {
        let triples = reparse_turtle(ttl);
        let xml = triples_to_rdfxml(&triples).unwrap_or_else(|e| panic!("{ttl}: {e}"));
        parse_rdfxml(xml.as_bytes(), None).unwrap_or_else(|e| panic!("{e}\n{xml}"))
    };
    for ttl in [
        // The end of the IRI is no XML name, so the type can't be an element.
        "<http://ex/a> a <http://ex/123> ; <http://ex/p> 1 .",
        "<http://ex/a> a <http://ex/> .",
        "<http://ex/a> a <http://www.w3.org/2000/xmlns/a> .",
        // Names that RDF/XML keeps for itself, now or in its first version.
        "<http://ex/a> a <http://www.w3.org/1999/02/22-rdf-syntax-ns#bagID> .",
        "<http://ex/a> a <http://www.w3.org/1999/02/22-rdf-syntax-ns#version> .",
        // A reader turns an unescaped carriage return into a line feed.
        "<http://ex/a> <http://ex/p> \"a\\r\\n<b>\\r\\t&\\n\", \"\\r\"@en .",
    ] {
        assert_eq!(triple_set(&read_back(ttl)), triple_set(&reparse_turtle(ttl)), "{ttl}");
    }
    // Labels that are no XML names get other ones. Two nodes never get the same.
    let labels = ["0", "_0", "__0", "0_", "0__", "0.a", "_", "a"];
    let ttl: String = labels.iter().map(|l| format!("_:{l} <http://ex/p> \"{l}\", _:{l} .\n")).collect();
    let triples = read_back(&ttl);
    assert_eq!(triples.len(), 2 * labels.len());
    let label_of = |subject: &NamedOrBlankNode| {
        let values = triples.iter().filter(|t| t.subject == *subject);
        values.filter_map(|t| if let Term::Literal(l) = &t.object { Some(l.value()) } else { None }).collect::<Vec<_>>()
    };
    for t in &triples {
        assert_eq!(label_of(&t.subject).len(), 1, "{t}");
        assert!(matches!(&t.object, Term::Literal(_)) || Term::from(t.subject.clone()) == t.object, "{t}");
    }
}

/// XML has no way to write some characters, and a predicate has to end in an XML name.
#[test]
fn rdfxml_refuses_what_xml_cannot_hold() {
    for (ttl, reason) in [
        ("<http://ex/a> <http://ex/p> \"a\\u0001\" .", "U+0001"),
        ("<http://ex/a> <http://ex/p> \"\\uFFFE\"@en .", "U+FFFE"),
        ("<http://ex/a> <http://ex/1> 1 .", "http://ex/1"),
        ("<http://ex/a> <http://xmlns.com/foaf/0.1/> 1 .", "http://xmlns.com/foaf/0.1/"),
        ("<http://ex/a> <http://www.w3.org/2000/xmlns/a> 1 .", "http://www.w3.org/2000/xmlns/a"),
        ("<http://ex/a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#aboutEach> 1 .", "reserved"),
    ] {
        let error = triples_to_rdfxml(&reparse_turtle(ttl)).expect_err(ttl);
        assert!(error.contains(reason), "{ttl}: {error}");
    }
}
