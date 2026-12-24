//! Random documents, drawn from the grammar: whatever a document says can be
//! written back.

mod common;

use common::dump;
use oxrdf::{NamedOrBlankNode, Term, Triple};
use sparq_shaclc::{parse, write, Profile, DEFAULT_BASE};

/// What a document says can be written back: any parsed graph, when the document
/// declares each shape once and gives a property shape at most one count.
#[test]
fn every_parsed_document_can_be_written_back() {
    for profile in [Profile::Strict, Profile::Extended] {
        for seed in 1..=500u64 {
            let doc = RandomDocument::new(seed).document(profile);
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

/// One line per IRI-subject triple, blank objects spelled out recursively. Equal
/// lines and equal triple counts mean isomorphic when, as in a written document,
/// each blank node is the object of one triple; the search in `common` is
/// exponential on the repeated blanks random documents contain.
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

/// Documents drawn from the grammar.
struct RandomDocument {
    state: u64,
}

impl RandomDocument {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15),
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
            "<http://e/x/y>",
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
        let mut doc = String::from("BASE <http://e/dir/doc>\nPREFIX ex: <http://e/>\n");
        if self.chance(30) {
            doc += "IMPORTS <lib>\n";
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
