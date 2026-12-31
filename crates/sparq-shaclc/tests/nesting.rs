//! Nesting is bounded in the parsers and in the writer.

mod common;

use common::descriptions;
use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_shaclc::{parse, parse_extended, write, Profile, DEFAULT_BASE, MAX_NESTING};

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
        ("path", MAX_NESTING),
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
}

/// The bound is on what is open at once: a long document may open and close each construct
/// more often.
#[test]
fn what_is_closed_again_does_not_count() {
    let strict = "(<p>|^<q>)/<r>* <C>|!<D>|@<S> hasValue=<<( <a> <b> <c> )>> { in=[1 2] . } . \
        closed=true|!in=1 . ";
    let extended = "<p> % <q> 1, [ <r> 2 ; <s> 3 ], (1 (2)) ; <t> 4 % . ";
    for (profile, line) in [
        (Profile::Strict, strict.to_owned()),
        (Profile::Extended, format!("{strict}{extended}")),
    ] {
        let doc = |n| format!("shape <x> {{ {} }}", line.repeat(n));
        let (once, _) = parse(&doc(1), DEFAULT_BASE, profile).expect("one line");
        let (often, _) = parse(&doc(600), DEFAULT_BASE, profile).expect("600 lines");
        // The ontology and the shape are stated once.
        assert_eq!(often.len() - 2, 600 * (once.len() - 2));
    }
}

/// Every way in which the description of one blank node can contain that of the
/// next: `S` and `N` are the two nodes, `A` to `E` helpers.
const LINKS: [&str; 17] = [
    "S e:p N .",
    "S rdf:rest N .",
    "S rdf:first 1 ; rdf:rest N .",
    "S rdf:first N ; rdf:rest rdf:nil .",
    "S rdf:first e:p ; rdf:rest A . A rdf:first N ; rdf:rest rdf:nil .",
    "S sh:inversePath N .",
    "S sh:zeroOrMorePath N .",
    "S sh:oneOrMorePath N .",
    "S sh:zeroOrOnePath N .",
    "S sh:alternativePath A . A rdf:first N ; rdf:rest B . B rdf:first e:p ; rdf:rest rdf:nil .",
    "S sh:property A . A sh:path e:p ; sh:node N .",
    "S sh:property A . A sh:path e:p ; sh:not B . B sh:node N .",
    "S sh:property A . A sh:path e:p ; sh:or B . B rdf:first C ; rdf:rest D . \
     C sh:node N . D rdf:first E ; rdf:rest rdf:nil . E sh:class e:p .",
    "S sh:property A . A sh:path e:p ; e:note N .",
    "S sh:property A . A sh:path N .",
    "S sh:in N .",
    "S sh:node N .",
];

/// What the last node of a chain is: an IRI in its place, or its own triple.
const ENDS: [&str; 3] = ["e:p", "rdf:nil", "S e:p 1 ."];

/// A chain of links that starts at a shape.
struct Chain {
    graph: Vec<Triple>,
    node: Term,
    links: usize,
}

impl Chain {
    fn new() -> Self {
        let mut chain = Self {
            graph: Vec::new(),
            node: NamedNode::new_unchecked("http://e/S").into(),
            links: 0,
        };
        chain.add("e:doc rdf:type owl:Ontology . S rdf:type sh:NodeShape .");
        chain
    }

    fn term(&self, word: &str) -> Term {
        let (prefix, local) = match word {
            "S" => return self.node.clone(),
            "1" => return Literal::from(1).into(),
            _ => word.split_once(':').unwrap_or(("_", word)),
        };
        let namespace = match prefix {
            "sh" => "http://www.w3.org/ns/shacl#",
            "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
            "owl" => "http://www.w3.org/2002/07/owl#",
            "e" => "http://e/",
            _ => return BlankNode::new_unchecked(format!("{local}{}", self.links)).into(),
        };
        NamedNode::new_unchecked(format!("{namespace}{local}")).into()
    }

    /// Adds triples in the notation of [`LINKS`].
    fn add(&mut self, text: &str) {
        for group in text.split(" .") {
            let Some((subject, pairs)) = group.trim().split_once(' ') else {
                continue;
            };
            let subject: NamedOrBlankNode = match self.term(subject) {
                Term::NamedNode(n) => n.into(),
                Term::BlankNode(b) => b.into(),
                other => panic!("subject {other}"),
            };
            for pair in pairs.split(" ; ") {
                let (predicate, object) = pair.trim().split_once(' ').expect(text);
                let Term::NamedNode(predicate) = self.term(predicate) else {
                    panic!("{text}")
                };
                let triple = Triple::new(subject.clone(), predicate, self.term(object));
                self.graph.push(triple);
            }
        }
    }

    fn link(&mut self, link: &str) {
        self.links += 1;
        self.add(link);
        self.node = self.term("N");
    }

    fn end(mut self, end: &str) -> Vec<Triple> {
        if end.contains(' ') {
            self.add(end);
            return self.graph;
        }
        let (last, end) = (self.term("S"), self.term(end));
        for t in self.graph.iter_mut().filter(|t| t.object == last) {
            t.object = end.clone();
        }
        self.graph
    }
}

/// Writes `graph`: a document parses back to it, a refusal names some of it.
fn is_written(graph: &[Triple], profile: Profile, what: &str) -> bool {
    match write(graph, None, &[], profile) {
        Ok(text) => {
            let (again, _) = parse(&text, DEFAULT_BASE, profile)
                .unwrap_or_else(|e| panic!("{what}, {profile:?}: {e}"));
            assert_eq!(again.len(), graph.len(), "{what}, {profile:?}");
            // a long list is flat text but deep in `descriptions`
            if graph.len() < 1000 {
                assert_eq!(descriptions(&again), descriptions(graph), "{what}");
            }
            true
        }
        Err(e) => {
            assert!(!e.residual.is_empty() && !e.missing_ontology, "{what}: {e}");
            false
        }
    }
}

/// Runs `test` on the stack size that Rust gives to a thread by default.
fn on_a_small_stack(test: fn()) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(test)
        .expect("thread")
        .join()
        .expect("no panic");
}

/// The bound must hold for whatever the writer follows: each kind of link is
/// repeated far beyond it.
#[test]
fn the_writer_bounds_a_chain_of_any_link() {
    on_a_small_stack(|| {
        for link in LINKS {
            for (start, end) in [None, Some("S sh:property A . A sh:path N .")]
                .into_iter()
                .flat_map(|start| ENDS.map(|end| (start, end)))
            {
                for profile in [Profile::Strict, Profile::Extended] {
                    let written = |n: usize| {
                        let mut chain = Chain::new();
                        start.into_iter().for_each(|start| chain.link(start));
                        (0..n).for_each(|_| chain.link(link));
                        let what = format!("{link} x {n}, start {start:?}, end {end}");
                        is_written(&chain.end(end), profile, &what)
                    };
                    // only a proper list can be longer than the bound
                    let flat = link == LINKS[2] && end == "rdf:nil";
                    // twelve links need at most 62 brackets
                    assert_eq!(written(12), written(2), "{link} {start:?} {end}");
                    for n in [62, 63, 64] {
                        written(n);
                    }
                    for n in [65, 1_000] {
                        assert!(!written(n) || flat, "{link} x {n} {start:?} {end}");
                    }
                }
            }
        }
    });
}

/// Chains of several kinds of link, some of whose nodes also have a reference that
/// the writer refuses.
#[test]
fn the_writer_bounds_a_chain_of_mixed_links() {
    on_a_small_stack(|| {
        let mut written = 0;
        for seed in 1..=150u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut below = |n: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 33) as usize % n
            };
            // a few kinds at a time, so that some chains can be written
            let kinds: Vec<&str> = (0..=below(3)).map(|_| LINKS[below(LINKS.len())]).collect();
            let length = match below(4) {
                0 => 1_000,
                1 => 100,
                _ => below(70),
            };
            let mut chain = Chain::new();
            (0..=length).for_each(|_| chain.link(kinds[below(kinds.len())]));
            let mut graph = chain.end(ENDS[below(ENDS.len())]);
            if below(3) == 0 {
                let from = NamedNode::new_unchecked("http://e/x/../y");
                for t in graph.clone() {
                    if t.object.is_blank_node() && below(8) > 0 {
                        graph.push(Triple::new(from.clone(), from.clone(), t.object));
                    }
                }
            }
            for profile in [Profile::Strict, Profile::Extended] {
                written += usize::from(is_written(&graph, profile, &format!("seed {seed}")));
            }
        }
        assert!(written > 25, "{written}");
    });
}

/// Refused before anything recurses into them.
#[test]
fn deep_triple_terms_are_refused() {
    let p = NamedNode::new_unchecked("http://e/p");
    for (depth, copied) in [(100, 1), (1_500, 0)] {
        let mut graph = Chain::new().graph;
        let mut term: Term = p.clone().into();
        for _ in 0..depth {
            term = Triple::new(p.clone(), p.clone(), term).into();
        }
        graph.push(Triple::new(p.clone(), p.clone(), term));
        let err = write(&graph, None, &[], Profile::Extended).expect_err("deep");
        assert_eq!(err.residual.len(), copied);
        assert!(err.message.contains(": 1 triple(s)"), "{err}");
    }
}
