//! The writer's contract, on graphs and documents drawn at random: a returned
//! document re-parses to the graph it was written from, a refusal names what
//! stands in the way, and whatever a document says can be written back.

mod common;

use common::{dump, is_isomorphic, read_fixture};
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_shaclc::{parse, parse_extended, write, Profile, DEFAULT_BASE, MAX_NESTING};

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
                    let (re, _) = parse(&text, DEFAULT_BASE, profile)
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

/// One line per IRI-subject triple, blank objects spelled out recursively. Equal
/// lines and equal triple counts mean isomorphic when, as in a written document,
/// each blank node is the object of one triple; the search in `common` is
/// exponential on the repeated blanks random graphs contain.
fn descriptions(triples: &[Triple]) -> Vec<String> {
    fn describe(subject: &NamedOrBlankNode, triples: &[Triple]) -> Vec<String> {
        let mut lines: Vec<String> = triples
            .iter()
            .filter(|t| t.subject == *subject)
            .map(|t| match &t.object {
                Term::BlankNode(b) => {
                    format!(
                        "{} [{}]",
                        t.predicate,
                        describe(&b.clone().into(), triples).join(" ; ")
                    )
                }
                o => format!("{} {o}", t.predicate),
            })
            .collect();
        lines.sort();
        lines
    }
    let subjects: std::collections::BTreeSet<String> = triples
        .iter()
        .filter(|t| t.subject.is_named_node())
        .map(|t| t.subject.to_string())
        .collect();
    subjects
        .iter()
        .map(|s| {
            let node = triples
                .iter()
                .find(|t| t.subject.to_string() == *s)
                .expect("subject")
                .subject
                .clone();
            format!("{s} {}", describe(&node, triples).join(" ; "))
        })
        .collect()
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

/// What a document says can be written back: any parsed graph, when the document
/// declares each shape once and gives a property shape at most one count.
#[test]
fn every_parsed_document_can_be_written_back() {
    for profile in [Profile::Strict, Profile::Extended] {
        for seed in 1..=500u64 {
            let doc = RandomShapes::new(seed).document(profile);
            let (graph, outcome) = parse(&doc, DEFAULT_BASE, profile)
                .unwrap_or_else(|e| panic!("seed {seed} ({profile:?}): {e}\n{doc}"));
            let graph = distinct(graph);
            let text = write(&graph, None, &outcome.prefixes, profile).unwrap_or_else(|e| {
                panic!(
                    "seed {seed} ({profile:?}): {e}\n{doc}\n--- residual ---\n{}",
                    dump(&e.residual)
                )
            });
            let (re, _) = parse(&text, DEFAULT_BASE, profile)
                .unwrap_or_else(|e| panic!("seed {seed} ({profile:?}): {e}\n{text}"));
            let re = distinct(re);
            assert_eq!(
                re.len(),
                graph.len(),
                "seed {seed} ({profile:?})\n{doc}\n---\n{text}"
            );
            assert_eq!(
                descriptions(&re),
                descriptions(&graph),
                "seed {seed} ({profile:?})\n{doc}\n---\n{text}"
            );
        }
    }
}

fn distinct(triples: Vec<Triple>) -> Vec<Triple> {
    let mut seen = std::collections::HashSet::new();
    triples
        .into_iter()
        .filter(|t| seen.insert(t.clone()))
        .collect()
}

/// Documents drawn from the grammar.
impl RandomShapes {
    fn repeat(&mut self, max: u32, sep: &str, mut f: impl FnMut(&mut Self) -> String) -> String {
        let n = (0..max).filter(|_| self.chance(45)).count();
        (0..n).map(|_| f(self)).collect::<Vec<_>>().join(sep)
    }

    fn doc_iri(&mut self, ext: bool) -> String {
        if ext && self.chance(10) {
            return "a".into();
        }
        self.pick(&[
            "ex:a",
            "ex:b",
            "ex:",
            r"ex:a\.b",
            "<http://e/x/../y>",
            "<rel#f>",
            "rdf:nil",
            "sh:IRI",
            "xsd:date",
            "ex:%25",
        ])
        .into()
    }

    fn doc_literal(&mut self) -> String {
        self.pick(&[
            "1",
            "-2.5",
            "1.e3",
            "true",
            "''",
            "'''a'b\n'''",
            r#""q\"\u0041""#,
            "'x'@EN-gb",
            "'x'@ar--rtl",
            "'1'^^xsd:integer",
        ])
        .into()
    }

    fn doc_value(&mut self, ext: bool) -> String {
        match *self.pick(&[&0, &1, &2]) {
            0 => self.doc_iri(ext),
            1 => self.doc_literal(),
            _ => format!(
                "<<( {} {} {} )>>",
                self.doc_iri(ext),
                self.doc_iri(ext),
                self.doc_value(ext)
            ),
        }
    }

    fn doc_param(&mut self, ext: bool, names: &[&str]) -> String {
        let name = self.pick(names);
        let value = if self.chance(30) {
            format!("[{}]", self.repeat(3, " ", |r| r.doc_value(ext)))
        } else {
            self.doc_value(ext)
        };
        format!("{name}={value}")
    }

    fn doc_or(&mut self, mut atom: impl FnMut(&mut Self) -> String) -> String {
        let n = if self.chance(30) {
            *self.pick(&[&2, &3])
        } else {
            1
        };
        (0..n)
            .map(|_| format!("{}{}", if self.chance(20) { "!" } else { "" }, atom(self)))
            .collect::<Vec<_>>()
            .join("|")
    }

    fn doc_path(&mut self, ext: bool, depth: u32) -> String {
        let n = if depth > 0 && self.chance(30) { 2 } else { 1 };
        let sep = self.pick(&["|", "/", " | ", " / "]);
        (0..n)
            .map(|_| {
                let inverse = if self.chance(15) { "^" } else { "" };
                let primary = if depth > 0 && self.chance(25) {
                    format!("({})", self.doc_path(ext, depth - 1))
                } else {
                    self.doc_iri(ext)
                };
                format!(
                    "{inverse}{primary}{}",
                    self.pick(&["", "", "", "?", "*", "+"])
                )
            })
            .collect::<Vec<_>>()
            .join(sep)
    }

    fn doc_object(&mut self, depth: u32) -> String {
        match *self.pick(&[&0, &0, &1, &2]) {
            1 if depth > 0 => format!("[ {} ]", self.doc_predicates(depth - 1)),
            2 if depth > 0 => format!("({})", self.repeat(3, " ", |r| r.doc_object(depth - 1))),
            _ => self.doc_value(true),
        }
    }

    fn doc_predicates(&mut self, depth: u32) -> String {
        let n = if self.chance(30) { 2 } else { 1 };
        (0..n)
            .map(|_| {
                // terms the shape productions also state, in shapes they cannot
                let predicate = if self.chance(40) {
                    self.pick(&[
                        "sh:property",
                        "sh:path",
                        "sh:or",
                        "sh:not",
                        "sh:node",
                        "sh:minCount",
                        "sh:maxCount",
                        "sh:targetClass",
                        "sh:in",
                        "rdf:first",
                        "rdf:rest",
                        "owl:imports",
                    ])
                    .to_string()
                } else {
                    self.doc_iri(true)
                };
                format!(
                    "{predicate} {} , {}",
                    self.doc_object(depth),
                    self.doc_object(depth)
                )
            })
            .collect::<Vec<_>>()
            .join(" ; ")
    }

    fn doc_body(&mut self, ext: bool, depth: u32) -> String {
        const SHARED: [&str; 6] = ["class", "datatype", "nodeKind", "in", "hasValue", "message"];
        let constraints = self.repeat(4, "\n", |r| {
            if r.chance(40) {
                let first =
                    r.doc_or(|r| r.doc_param(ext, &[&SHARED[..], &["targetNode"]].concat()));
                let more = r.repeat(1, " ", |r| r.doc_or(|r| r.doc_param(ext, &SHARED)));
                return format!("{first} {more} .");
            }
            let path = r.doc_path(ext, 2);
            let count = r.pick(&["", "", "[0..1]", "[1..*]", "[2..03]", "[0..*]"]);
            let atoms = r.repeat(3, " ", |r| {
                r.doc_or(|r| match *r.pick(&[&0, &1, &2, &3, &4]) {
                    0 => r.doc_iri(ext),
                    1 => r.pick(&["IRI", "TripleTerm", "BlankNodeOrLiteral"]).into(),
                    2 => r.pick(&["@ex:a", "@<rel>", "@ex:"]).into(),
                    3 if depth > 0 => r.doc_body(ext, depth - 1),
                    _ => r.doc_param(ext, &[&SHARED[..], &["lessThan", "reifierShape"]].concat()),
                })
            });
            let escape = if ext && r.chance(30) {
                format!("% {} %", r.doc_predicates(2))
            } else {
                String::new()
            };
            format!("{path} {count} {atoms} {escape} .")
        });
        format!("{{ {constraints} }}")
    }

    fn document(&mut self, profile: Profile) -> String {
        let ext = profile == Profile::Extended;
        let mut doc = String::from("BASE <http://e/dir/doc#frag>\nPREFIX ex: <http://e/>\n");
        if self.chance(30) {
            doc += "IMPORTS <../lib>\n";
        }
        for name in ["ex:S", "<T>"] {
            let head = match *self.pick(&[&0, &1, &2]) {
                0 => format!("shapeClass {name}"),
                1 => format!(
                    "shape {name} -> {} {}",
                    self.doc_iri(ext),
                    self.doc_iri(ext)
                ),
                _ => format!("shape {name}"),
            };
            let annotation = if ext && self.chance(40) {
                format!("; {}", self.doc_predicates(2))
            } else {
                String::new()
            };
            doc += &format!("{head} {annotation} {}\n", self.doc_body(ext, 2));
        }
        if ext && self.chance(40) {
            let subject = self.pick(&["ex:other", "ex:S", "<>", "rdf:nil"]);
            doc += &format!("{subject} {} .\n", self.doc_predicates(2));
        }
        doc
    }
}

/// Nesting is bounded in both directions, and the bound is the same one.
#[test]
fn nesting_beyond_the_bound_is_an_error_never_a_crash() {
    let p = "<http://e/p>";
    // `in_shape`: brackets the construct needs around it
    let build = |kind: &str, n: usize| match kind {
        "body" => format!(
            "shape <http://e/S> {{ {}{} }}",
            format!("{p} ! {p} | {{ ").repeat(n - 1),
            "} . ".repeat(n - 1)
        ),
        "path" => format!(
            "shape <http://e/S> {{ {}{p}{} . }}",
            "^(".repeat(n - 1),
            ")".repeat(n - 1)
        ),
        "triple term" => format!(
            "shape <http://e/S> {{ hasValue={}{p}{} . }}",
            format!("<<( {p} {p} ").repeat(n - 1),
            ")>> ".repeat(n - 1)
        ),
        "section" => format!(
            "{p} {p} {}1{} .",
            format!("[ {p} ").repeat(n),
            "]".repeat(n)
        ),
        _ => format!("{p} {p} {}1{} .", "( ".repeat(n), ")".repeat(n)),
    };
    for kind in ["body", "path", "triple term", "section", "list"] {
        let doc = build(kind, MAX_NESTING);
        if let Err(e) = parse_extended(&doc, DEFAULT_BASE) {
            panic!("{kind}: {MAX_NESTING} brackets must parse: {e}");
        }
        let err = parse_extended(&build(kind, 100_000), DEFAULT_BASE).expect_err(kind);
        assert_eq!(err.code, Some("MAXDEPTH"), "{kind}: {err}");
    }

    // the deepest graph the writer has to write, and the next one
    for (kind, deepest) in [
        ("path", MAX_NESTING - 1),
        ("triple term", MAX_NESTING),
        ("section", MAX_NESTING - 1),
        ("list", MAX_NESTING - 1),
    ] {
        for (n, written) in [(deepest, true), (deepest + 1, false)] {
            let (graph, _) = parse_extended(&build(kind, n), DEFAULT_BASE).expect(kind);
            let text = write(&graph, None, &[], Profile::Extended);
            assert_eq!(text.is_ok(), written, "{kind}, {n}: {:?}", text.err());
            if let Ok(text) = text {
                let (again, _) = parse_extended(&text, DEFAULT_BASE).expect(kind);
                assert_eq!(descriptions(&again), descriptions(&graph), "{kind}");
            }
        }
    }

    // a chain of blank nodes and one of nested lists, as deep as another syntax can state them
    for predicate in ["http://e/p", oxrdf::vocab::rdf::FIRST.as_str()] {
        let chain = |n: usize| {
            let (mut graph, _) = base_graph();
            let mut subject: NamedOrBlankNode = NamedNode::new_unchecked("http://e/s").into();
            for i in 0..n {
                let next = BlankNode::new_unchecked(format!("d{i}"));
                graph.push(Triple::new(
                    subject.clone(),
                    NamedNode::new_unchecked(predicate),
                    next.clone(),
                ));
                if i > 0 && predicate != "http://e/p" {
                    graph.push(Triple::new(
                        subject,
                        oxrdf::vocab::rdf::REST,
                        oxrdf::vocab::rdf::NIL,
                    ));
                }
                subject = next.into();
            }
            // `[ sh:node [] ]` has no extended form, so every level above it is refused too
            graph.push(Triple::new(
                subject,
                NamedNode::new_unchecked("http://www.w3.org/ns/shacl#node"),
                BlankNode::new_unchecked("empty"),
            ));
            graph
        };
        for n in [40, 50_000] {
            let err = write(&chain(n), None, &[], Profile::Extended).expect_err("dangling blank");
            assert!(!err.residual.is_empty() && !err.missing_ontology);
        }
    }
}

#[test]
fn writer_refuses_iris_that_would_not_parse_back() {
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
    for iri in ["http://e/a b", "http://e/a>b", "http://e/\\", ":b", "b"] {
        let mut graph = shape("1");
        graph[2].object = NamedNode::new_unchecked(iri).into();
        let err = write(&graph, None, &[], Profile::Strict).expect_err(iri);
        assert_eq!(err.residual, graph[2..], "{iri}");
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
