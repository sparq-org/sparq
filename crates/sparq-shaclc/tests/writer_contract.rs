//! The writer's contract, on graphs drawn at random: a returned
//! document re-parses to the graph it was written from, and a refusal names what
//! stands in the way.

mod common;

use common::{descriptions, dump, is_isomorphic, read_fixture};
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE};

/// A written document names its own base, so what the reader supplies is irrelevant.
const ANOTHER_BASE: &str = "http://another.example/dir/";

fn base_graph() -> (Vec<Triple>, Vec<(String, String)>) {
    let doc = read_fixture("valid", "basic-shape-with-target", "shaclc");
    let (triples, outcome) = parse(&doc, DEFAULT_BASE, Profile::Strict).expect("parse");
    (triples, outcome.prefixes)
}

/// The writer's contract on graphs no parse produced: a returned document
/// re-parses to the same graph, and a refusal names what stands in the way.
/// Graphs are random mixes of printable and unprintable constructs.
#[test]
fn a_written_document_reparses_to_the_graph_it_was_written_from() {
    let (mut written, mut refused) = ([0u32; 2], [0u32; 2]);
    for seed in 1..=2000u64 {
        let graph = RandomShapes::new(seed).graph();
        for (i, profile) in [Profile::Strict, Profile::Extended].into_iter().enumerate() {
            let prefixes = [
                ("ex".to_string(), "http://e/".to_string()),
                ("up".to_string(), "http://e/x/../".to_string()),
            ];
            match write(&graph, Some(DEFAULT_BASE), &prefixes, profile) {
                Ok(text) => {
                    written[i] += 1;
                    let (re, _) = parse(&text, ANOTHER_BASE, profile)
                        .unwrap_or_else(|e| panic!("seed {seed} ({profile:?}): {e}\n{text}"));
                    assert!(
                        re.len() == graph.len() && descriptions(&re) == descriptions(&graph),
                        "seed {seed} ({profile:?}) drifted\n--- printed ---\n{text}\n--- graph ---\n{}\n--- reparsed ---\n{}",
                        dump(&graph),
                        dump(&re)
                    );
                }
                Err(e) => {
                    refused[i] += 1;
                    assert!(
                        !e.residual.is_empty(),
                        "seed {seed} ({profile:?}): empty residual"
                    );
                    assert!(
                        e.residual.iter().all(|t| graph.contains(t)),
                        "seed {seed}: foreign residual"
                    );
                }
            }
        }
    }
    // the generator must exercise both verdicts, and extended must reach further
    assert!(
        written[0] > 200 && refused[1] > 200,
        "written {written:?}, refused {refused:?}"
    );
    assert!(written[1] > written[0] + 200, "written {written:?}");
}

struct RandomShapes {
    state: u64,
    blanks: usize,
    out: Vec<Triple>,
}

impl RandomShapes {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            blanks: 0,
            out: Vec::new(),
        }
    }

    fn pick<'a, T: ?Sized>(&mut self, options: &[&'a T]) -> &'a T {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        options[(self.state >> 33) as usize % options.len()]
    }

    fn chance(&mut self, percent: u32) -> bool {
        let hundred: Vec<u32> = (0..100).collect();
        *self.pick(&hundred.iter().collect::<Vec<_>>()) < percent
    }

    fn iri(&mut self) -> NamedNode {
        let iri = if self.chance(1) {
            self.pick(&["http://e/x/../q", "http://e/./q", "urn:a/../b"])
        } else {
            self.pick(&[
                "http://e/a",
                "http://e/b.",
                "http://e/%41-~",
                "http://e/a.b/",
                "urn:x:y",
                "http://e?q=..",
                "http://e/..a",
            ])
        };
        NamedNode::new_unchecked(iri)
    }

    fn blank(&mut self) -> NamedOrBlankNode {
        self.blanks += 1;
        BlankNode::new_unchecked(format!("n{}", self.blanks)).into()
    }

    fn emit(&mut self, s: &NamedOrBlankNode, p: &str, o: impl Into<Term>) {
        let t = Triple::new(s.clone(), NamedNode::new_unchecked(p), o);
        if !self.out.contains(&t) {
            self.out.push(t);
        }
    }

    fn sh(&mut self, s: &NamedOrBlankNode, p: &str, o: impl Into<Term>) {
        self.emit(s, &format!("http://www.w3.org/ns/shacl#{p}"), o);
    }

    fn list(&mut self, items: Vec<Term>) -> Term {
        let mut rest: Term = oxrdf::vocab::rdf::NIL.into_owned().into();
        for item in items.into_iter().rev() {
            let cell = self.blank();
            self.emit(&cell, oxrdf::vocab::rdf::FIRST.as_str(), item);
            self.emit(&cell, oxrdf::vocab::rdf::REST.as_str(), rest);
            rest = cell.into();
        }
        rest
    }

    fn value(&mut self) -> Term {
        let xsd =
            |n: &str| NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{n}"));
        match *self.pick(&[&0, &1, &2, &3, &4, &5, &6, &7]) {
            0 | 1 => self.iri().into(),
            2 => Literal::new_simple_literal(self.pick(&[
                "",
                "a\"b\\",
                "l1\nl2\r\"\"\"",
                "\u{0}\t'",
                "%{.#",
            ]))
            .into(),
            3 => {
                let (lex, dt) = *self.pick(&[
                    &("1", "integer"),
                    &("+01", "integer"),
                    &("x", "integer"),
                    &("1.", "decimal"),
                    &(".5", "decimal"),
                    &("1E5", "double"),
                    &("INF", "double"),
                    &("true", "boolean"),
                    &("1", "boolean"),
                    &("2026-01-01", "date"),
                ]);
                Literal::new_typed_literal(lex, xsd(dt)).into()
            }
            4 => Literal::new_language_tagged_literal_unchecked("x", self.pick(&["en", "en-gb"]))
                .into(),
            5 => Literal::new_directional_language_tagged_literal_unchecked(
                "x",
                "ar",
                BaseDirection::Rtl,
            )
            .into(),
            6 => {
                let inner = if self.chance(5) {
                    self.blank().into()
                } else {
                    self.value()
                };
                Triple::new(self.iri(), self.iri(), inner).into()
            }
            _ => {
                let items = (0..*self.pick(&[&0, &1, &2]))
                    .map(|_| self.value())
                    .collect();
                self.list(items)
            }
        }
    }

    fn path(&mut self, depth: u32) -> Term {
        if depth == 0 || self.chance(50) {
            return self.iri().into();
        }
        let len = *self.pick(&[&2, &2, &3, &1]);
        let kind = self.pick(&[
            "inversePath",
            "zeroOrMorePath",
            "oneOrMorePath",
            "zeroOrOnePath",
            "alternativePath",
            "sequence",
        ]);
        if !matches!(kind, "alternativePath" | "sequence") {
            let inner = self.path(depth - 1);
            let b = self.blank();
            self.sh(&b, kind, inner);
            return b.into();
        }
        let items = (0..len).map(|_| self.path(depth - 1)).collect();
        let list = self.list(items);
        if kind == "sequence" {
            return list;
        }
        let b = self.blank();
        self.sh(&b, kind, list);
        b.into()
    }

    fn constraint(&mut self, s: &NamedOrBlankNode, depth: u32) {
        let dt = NamedNode::new_unchecked(self.pick(&[
            "http://www.w3.org/2001/XMLSchema#date",
            "http://www.w3.org/2001/XMLSchema#QName",
            "http://e/a",
        ]));
        match *self.pick(&[&0, &1, &2, &3, &4, &5, &6, &7, &8, &9]) {
            0 => self.sh(s, "class", dt),
            1 => self.sh(s, "datatype", dt),
            2 => {
                let kind = self.pick(&["IRI", "TripleTerm", "Other"]);
                self.sh(
                    s,
                    "nodeKind",
                    NamedNode::new_unchecked(format!("http://www.w3.org/ns/shacl#{kind}")),
                );
            }
            3 => {
                let p = self.pick(&[
                    "hasValue",
                    "in",
                    "message",
                    "lessThan",
                    "targetNode",
                    "reifierShape",
                    "node",
                    "property",
                    "name",
                ]);
                let v = self.value();
                self.sh(s, p, v);
            }
            4 | 5 if depth > 0 => {
                let p = self.pick(&["or", "or", "or", "xone"]);
                let items = (0..*self.pick(&[&2, &3, &1]))
                    .map(|_| {
                        let b = self.blank();
                        self.constraint(&b, depth - 1);
                        b.into()
                    })
                    .collect();
                let list = self.list(items);
                self.sh(s, p, list);
            }
            6 if depth > 0 => {
                let b = self.blank();
                self.constraint(&b, depth - 1);
                self.sh(s, "not", Term::from(b));
            }
            7 if depth > 0 => {
                let b = self.blank();
                self.body(&b, depth - 1);
                self.sh(s, "node", Term::from(b));
            }
            8 if self.chance(20) => {
                let v = self.value();
                self.emit(s, "http://e/note", v);
            }
            _ => self.sh(s, "deactivated", Literal::from(true)),
        }
    }

    fn body(&mut self, s: &NamedOrBlankNode, depth: u32) {
        for _ in 0..*self.pick(&[&0, &1, &2]) {
            self.constraint(s, depth);
        }
        for _ in 0..*self.pick(&[&0, &1, &1]) {
            let ps = self.blank();
            self.sh(s, "property", Term::from(ps.clone()));
            let path = self.path(2);
            self.sh(&ps, "path", path);
            for p in ["minCount", "maxCount"] {
                if self.chance(30) {
                    let n = *self.pick(&[&"1", &"2", &"0", &"03"]);
                    self.sh(
                        &ps,
                        p,
                        Literal::new_typed_literal(n, oxrdf::vocab::xsd::INTEGER),
                    );
                }
            }
            for _ in 0..*self.pick(&[&0, &1, &2]) {
                self.constraint(&ps, depth);
            }
        }
    }

    fn graph(mut self) -> Vec<Triple> {
        let ontology = "http://www.w3.org/2002/07/owl#Ontology";
        let ty = oxrdf::vocab::rdf::TYPE.as_str();
        let doc = NamedNode::new_unchecked(if self.chance(3) {
            "http://e/doc#frag"
        } else {
            "http://e/doc"
        });
        self.emit(&doc.clone().into(), ty, NamedNode::new_unchecked(ontology));
        if self.chance(20) {
            let i = self.iri();
            self.emit(&doc.into(), "http://www.w3.org/2002/07/owl#imports", i);
        }
        for name in ["http://e/S", "http://e/T"] {
            let s = NamedNode::new_unchecked(name).into();
            self.emit(
                &s,
                ty,
                NamedNode::new_unchecked("http://www.w3.org/ns/shacl#NodeShape"),
            );
            if self.chance(20) {
                self.emit(
                    &s,
                    ty,
                    NamedNode::new_unchecked("http://www.w3.org/2000/01/rdf-schema#Class"),
                );
            }
            if self.chance(20) {
                let c = self.iri();
                self.sh(&s, "targetClass", c);
            }
            self.body(&s, 2);
        }
        self.out
    }
}

#[test]
fn writer_refuses_terms_that_would_not_parse_back() {
    let ontology = "<http://e/doc> a <http://www.w3.org/2002/07/owl#Ontology> .";
    let shape = |object: &str| {
        let ttl = format!(
            "{ontology} <http://e/S> a <http://www.w3.org/ns/shacl#NodeShape> ; <http://www.w3.org/ns/shacl#hasValue> {object} ."
        );
        oxttl::TurtleParser::new()
            .for_slice(ttl.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .expect("turtle")
    };
    for object in [
        "<http://e/a/../b>",
        "<http://e/.>",
        "'x'^^<http://e/./dt>",
        "<<( <http://e/s> <http://e/../p> 1 )>>",
    ] {
        let graph = shape(object);
        let err = write(&graph, None, &[], Profile::Extended).expect_err(object);
        assert_eq!(err.residual, graph[2..], "{object}");
    }
    for object in [
        "<http://e/a?x=/../b>",
        "<http://e/a#/./b>",
        "<http://e/..b>",
        "<urn:a.b>",
    ] {
        write(&shape(object), None, &[], Profile::Strict).expect(object);
    }
    // not IRIs, but `NamedNode::new_unchecked` lets them in
    for iri in [
        "http://e/a b",
        "http://e/a>b",
        "http://e/\\",
        ":b",
        "b",
        "1a:b",
        "a_b:c",
        "é:x",
    ] {
        let mut graph = shape("1");
        graph[2].object = NamedNode::new_unchecked(iri).into();
        let err = write(&graph, None, &[], Profile::Strict).expect_err(iri);
        assert_eq!(err.residual, graph[2..], "{iri}");
    }
    // the parsers lower-case language tags
    let mut graph = shape("1");
    graph[2].object = Literal::new_language_tagged_literal_unchecked("x", "EN").into();
    let err = write(&graph, None, &[], Profile::Extended).expect_err("EN");
    assert_eq!(err.residual, graph[2..]);
}

/// A string with a line break is written between triple quotation marks, where only some
/// quotation marks need an escape.
#[test]
fn every_mix_of_quotes_backslashes_and_line_breaks_parses_back() {
    let (graph, prefixes) = base_graph();
    let mut strings = vec![String::new()];
    let mut from = 0;
    for _ in 0..5 {
        let to = strings.len();
        for i in from..to {
            for c in ['"', '\\', '\n', '\r', 'a'] {
                strings.push(format!("{}{c}", strings[i]));
            }
        }
        from = to;
    }
    let shape = NamedNode::new_unchecked("http://e/S");
    let has_value = NamedNode::new_unchecked("http://www.w3.org/ns/shacl#hasValue");
    for string in strings {
        let mut graph = graph.clone();
        graph.push(Triple::new(
            shape.clone(),
            oxrdf::vocab::rdf::TYPE,
            node_shape(),
        ));
        graph.push(Triple::new(
            shape.clone(),
            has_value.clone(),
            Literal::from(string.as_str()),
        ));
        let text = write(&graph, None, &prefixes, Profile::Strict).expect(&string);
        let (re, _) = parse(&text, ANOTHER_BASE, Profile::Strict)
            .unwrap_or_else(|e| panic!("{string:?}: {e}\n{text}"));
        assert!(re.contains(&graph[graph.len() - 1]), "{string:?}\n{text}");
    }
}

fn node_shape() -> NamedNode {
    NamedNode::new_unchecked("http://www.w3.org/ns/shacl#NodeShape")
}

#[test]
fn an_unresolved_ontology_iri_is_refused_but_not_missing() {
    let (mut graph, _) = base_graph();
    let is_ontology = |t: &Triple| t.object.to_string().ends_with("owl#Ontology>");
    let i = graph.iter().position(is_ontology).expect("ontology");
    graph[i].subject = NamedNode::new_unchecked("http://e/a/../doc").into();
    let err = write(&graph, None, &[], Profile::Strict).expect_err("unresolved");
    assert!(!err.missing_ontology, "{err}");
    assert_eq!(err.residual, graph[i..=i]);
}

#[test]
fn the_message_counts_the_whole_residual() {
    let (mut graph, _) = base_graph();
    let e = |iri: &str| NamedNode::new_unchecked(iri);
    // one triple the strict profile has no form for, one that no profile can state
    graph.push(Triple::new(
        e("http://e/s"),
        e("http://e/p"),
        e("http://e/o"),
    ));
    graph.push(Triple::new(
        e("http://e/s"),
        e("http://e/p"),
        e("http://e/./o"),
    ));
    let err = write(&graph, None, &[], Profile::Strict).expect_err("two triples");
    assert_eq!(err.residual, graph[graph.len() - 2..]);
    assert!(err.message.contains(": 2 triple(s)"), "{err}");
}

#[test]
fn a_base_argument_with_an_excluded_character_is_an_error() {
    for profile in [Profile::Strict, Profile::Extended] {
        let err = parse("", "http://e/> <x", profile).expect_err("base");
        assert_eq!(err.code, Some("INVALID_CODEPOINT"));
    }
}

#[test]
fn an_ontology_iri_with_a_fragment_cannot_be_the_document_iri() {
    let (graph, prefixes) = base_graph();
    let with_fragment: Vec<Triple> = graph
        .iter()
        .cloned()
        .map(|mut t| {
            if matches!(&t.object, Term::NamedNode(n) if n.as_str().ends_with("Ontology")) {
                t.subject = NamedNode::new_unchecked("http://e/doc#shapes").into();
            }
            t
        })
        .collect();
    let err = write(&with_fragment, None, &prefixes, Profile::Extended).expect_err("fragment");
    assert!(err.missing_ontology, "{err}");

    // beside a usable one it is an ordinary triple: extended only
    let both: Vec<Triple> =
        with_fragment
            .iter()
            .chain(&graph)
            .cloned()
            .fold(Vec::new(), |mut v, t| {
                if !v.contains(&t) {
                    v.push(t);
                }
                v
            });
    assert!(write(&both, None, &prefixes, Profile::Strict).is_err());
    let text = write(&both, None, &prefixes, Profile::Extended).expect("trailing statement");
    let (re, _) = parse(&text, DEFAULT_BASE, Profile::Extended).expect("reparse");
    assert!(is_isomorphic(&re, &both), "{text}");
}
