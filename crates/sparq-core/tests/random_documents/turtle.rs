//! Turtle, TriG, N-Triples and N-Quads.

use crate::{check, for_each_document, for_each_large_document, Load, Random, BASE};
use oxrdf::vocab::{rdf, xsd};
use oxrdf::{
    BaseDirection, BlankNode, GraphName, Literal, NamedNode, NamedOrBlankNode, Quad, Term, Triple,
};
use sparq_core::Graph;

const TURTLE: &[(&str, Load)] = &[
    ("load_str", |d| Graph::load_str(d, "turtle")),
    ("load_str_with_base", |d| {
        Graph::load_str_with_base(d, "turtle", BASE)
    }),
    ("load_str_compressed", |d| {
        Graph::load_str_compressed(d, "turtle")
    }),
    ("load_reader", |d| {
        Graph::load_reader(d.as_bytes(), "turtle")
    }),
    ("load_dataset", |d| Graph::load_dataset(d, "turtle")),
];

const TRIG: &[(&str, Load)] = &[
    ("load_dataset", |d| Graph::load_dataset(d, "trig")),
    ("load_dataset_with_base", |d| {
        Graph::load_dataset_with_base(d, "trig", BASE)
    }),
];

const N_TRIPLES: &[(&str, Load)] = &[
    ("load_str", |d| Graph::load_str(d, "ntriples")),
    ("load_str_compressed", |d| {
        Graph::load_str_compressed(d, "ntriples")
    }),
    ("load_reader", |d| {
        Graph::load_reader(d.as_bytes(), "ntriples")
    }),
    #[cfg(feature = "parallel")]
    ("load_reader_parallel", |d| {
        Graph::load_reader_parallel(d.as_bytes(), "ntriples")
    }),
];

const N_QUADS: &[(&str, Load)] = &[
    ("load_dataset", |d| Graph::load_dataset(d, "nquads")),
    ("apply_delta_nquads", |d| {
        let mut graph = Graph::load_str("", "nquads")?;
        graph.apply_delta_nquads(d, "")?;
        Ok(graph)
    }),
];

#[test]
fn random_turtle_and_n_triples() {
    for_each_document(|seed, random| {
        let (document, quads, random) = Writer::document(random, false, false);
        check(seed, &document, &quads, TURTLE);
        check(seed, &lines(random, &quads), &quads, N_TRIPLES);
    });
}

#[test]
fn random_trig_and_n_quads() {
    for_each_document(|seed, random| {
        let (document, quads, random) = Writer::document(random, true, false);
        check(seed, &document, &quads, TRIG);
        check(seed, &lines(random, &quads), &quads, N_QUADS);
    });
}

#[test]
fn large_random_documents() {
    for_each_large_document(|seed, random| {
        let (document, quads, random) = Writer::document(random, false, true);
        check(seed, &document, &quads, TURTLE);
        check(seed, &lines(random, &quads), &quads, N_TRIPLES);
        let random = Random(!seed);
        let (document, quads, random) = Writer::document(random, true, true);
        check(seed, &document, &quads, TRIG);
        check(seed, &lines(random, &quads), &quads, N_QUADS);
    });
}

/// Base IRIs, with references and what they mean there.
const BASES: &[(&str, &[(&str, &str)])] = &[
    (
        BASE,
        &[
            ("", BASE),
            ("a", "http://example.org/dir/a"),
            ("#a", "http://example.org/dir/doc#a"),
            ("../a", "http://example.org/a"),
        ],
    ),
    (
        "http://b.org/x/y?z",
        &[
            ("", "http://b.org/x/y?z"),
            ("?a", "http://b.org/x/y?a"),
            ("./a:b", "http://b.org/x/a:b"),
            ("//c.org", "http://c.org"),
        ],
    ),
    (
        "e:",
        &[
            ("e:a", "e:a"),
            ("http://a.org/\\u00E9\\U0001F600", "http://a.org/é😀"),
            ("e:é%20", "e:é%20"),
        ],
    ),
];

const NAMESPACES: &[&str] = &["http://example.org/ns#", "e:", "http://example.org/dir/a"];

/// Names after `p:` or `:`, and what they add to the namespace. Large documents leave out the first.
const NAMES: &[(&str, &str)] = &[
    ("a\\.", "a."),
    ("", ""),
    ("a", "a"),
    ("b.c", "b.c"),
    ("b..c", "b..c"),
    ("0", "0"),
    ("a:b", "a:b"),
    (":", ":"),
    ("é-1", "é-1"),
    ("%41b", "%41b"),
    ("a\\~b", "a~b"),
    ("\\-", "-"),
    ("a.\\,b", "a.,b"),
];

const LABELS: &[&str] = &["a", "0", "b.c", "b..c", "é_1", "a-b"];

const NUMBERS: &[(&str, &str)] = &[
    ("1", "integer"),
    ("-01", "integer"),
    ("+0", "integer"),
    ("1.0", "decimal"),
    ("-.5", "decimal"),
    ("1e0", "double"),
    ("+1.E-1", "double"),
    (".5e+3", "double"),
    ("true", "boolean"),
    ("false", "boolean"),
];

const CHARACTERS: &[char] = &[
    'a', 'b', ' ', '"', '\'', '\\', '\n', '\r', '\t', '\u{8}', '\u{c}', '\u{1}', 'é', '😀', '.',
    '#', '@', '<', '}',
];

/// Writes a document of Turtle or TriG and collects its quads.
struct Writer {
    random: Random,
    text: String,
    quads: Vec<Quad>,
    graph: GraphName,
    base: usize,
    /// The namespaces of `p:` and `:`.
    namespaces: [usize; 2],
    nodes: usize,
    /// A large document leaves out some forms, because a loader reads a document with these forms
    /// in one part, and not in several at the same time.
    large: bool,
    /// Whether most statements get a line of their own.
    lines: bool,
    /// Whether `<<` can stand in the document.
    triple_terms: bool,
}

impl Writer {
    /// A document of a few statements or directives, or a large one.
    fn document(random: Random, trig: bool, large: bool) -> (String, Vec<Quad>, Random) {
        let mut w = Writer {
            random,
            text: String::new(),
            quads: Vec::new(),
            graph: GraphName::DefaultGraph,
            base: 0,
            namespaces: [0, 1],
            nodes: 0,
            large,
            lines: false,
            triple_terms: true,
        };
        w.base(0);
        w.prefix(0, 0);
        w.prefix(1, 1);
        let statements = if large {
            1_000
        } else {
            w.random.below(4) * w.random.pick(&[1, 1, 4])
        };
        if large {
            (w.lines, w.triple_terms) = (w.random.percent(50), w.random.percent(20));
        }
        for i in 0..statements {
            if w.lines {
                w.text.push('\n');
            }
            let directive = if large {
                i % 100 == 50
            } else {
                w.random.percent(20)
            };
            if directive {
                w.directive();
            } else if trig && w.random.percent(60) {
                w.graph();
            } else {
                w.triples();
                w.dot();
            }
        }
        w.space();
        (w.text, w.quads, w.random)
    }

    // ---- Tokens ----

    fn space(&mut self) -> bool {
        let space = if self.lines {
            self.random.pick(&["", " ", " ", "\t", "  "])
        } else {
            let last = if self.large { "\n\n" } else { "#\r" };
            self.random.pick(&[
                "",
                "",
                "",
                " ",
                " ",
                "\n",
                "\t",
                "\r\n",
                "  ",
                " # . \"> '''\n",
                last,
            ])
        };
        self.text.push_str(space);
        !space.is_empty()
    }

    /// Writes a token, with white space before it where the grammar needs some, and else at random.
    fn token(&mut self, token: &str) {
        let in_name = |c: char| c.is_alphanumeric() || "_:.-+%\\\"'@".contains(c);
        let after_name = self.text.ends_with(in_name);
        let spaced = self.space();
        // A dot can end a name, but not go on to the next one.
        if !spaced && after_name && token.starts_with(in_name) && token != "." {
            self.text.push(' ');
        }
        self.text.push_str(token);
    }

    fn keyword(&mut self, keyword: &str) {
        let lower = self.random.percent(30);
        self.token(&if lower {
            keyword.to_lowercase()
        } else {
            keyword.to_owned()
        });
    }

    fn dot(&mut self) {
        self.token(".");
        if self.large {
            self.text.push(' ');
        }
    }

    // ---- Directives ----

    fn directive(&mut self) {
        match self.random.below(if self.large { 2 } else { 3 }) {
            0 => {
                let base = self.random.below(BASES.len());
                self.base(base);
            }
            1 => {
                let [prefix, namespace] =
                    [self.random.below(2), self.random.below(NAMESPACES.len())];
                self.prefix(prefix, namespace);
            }
            _ => {
                let version = self.random.pick(&["\"1.2\"", "'1.2-basic'", "\"\""]);
                self.declare("version", &[version]);
            }
        }
    }

    fn base(&mut self, base: usize) {
        self.declare("base", &[&format!("<{}>", BASES[base].0)]);
        self.base = base;
    }

    fn prefix(&mut self, prefix: usize, namespace: usize) {
        self.declare(
            "prefix",
            &[["p:", ":"][prefix], &format!("<{}>", NAMESPACES[namespace])],
        );
        self.namespaces[prefix] = namespace;
    }

    fn declare(&mut self, name: &str, values: &[&str]) {
        let sparql = self.random.percent(50);
        if sparql {
            self.keyword(&name.to_uppercase());
        } else {
            self.token(&format!("@{name}"));
        }
        for value in values {
            self.token(value);
        }
        if !sparql {
            self.token(".");
        }
    }

    // ---- Statements ----

    fn graph(&mut self) {
        let named = self.random.percent(80);
        if named {
            if self.random.percent(50) {
                self.keyword("GRAPH");
            }
            let blank = !self.large && self.random.percent(30);
            self.graph = if blank {
                self.blank_node().into()
            } else {
                self.iri().into()
            };
        }
        self.token("{");
        let triples = self.random.below(3) + usize::from(self.large);
        for i in 0..triples {
            self.triples();
            if i + 1 < triples || self.large || self.random.percent(50) {
                self.dot();
            }
        }
        self.token("}");
        self.graph = GraphName::DefaultGraph;
    }

    fn triples(&mut self) {
        let (subject, alone) = match self.random.below(if self.triple_terms { 10 } else { 8 }) {
            0..=3 => (self.iri().into(), false),
            4..=5 => (self.blank_node().into(), false),
            6 => (self.collection(2), false),
            7 => (self.property_list(2), true),
            _ => (self.reified_triple(2), true),
        };
        if !alone || self.random.percent(60) {
            self.predicates_and_objects(&subject, 3);
        }
    }

    fn predicates_and_objects(&mut self, subject: &NamedOrBlankNode, depth: usize) {
        loop {
            let predicate = self.verb();
            loop {
                let object = self.object(depth);
                self.add(subject, &predicate, &object);
                self.annotations(
                    &Triple::new(subject.clone(), predicate.clone(), object),
                    depth,
                );
                if self.random.percent(75) {
                    break;
                }
                self.token(",");
            }
            let mut last = true;
            while self.random.percent(30) {
                self.token(";");
                last = false;
            }
            // A semicolon can stand at the end as well.
            if last || self.random.percent(30) {
                return;
            }
        }
    }

    /// `(reifier | annotationBlock)*`. A block belongs to the reifier right before it, or to a new
    /// blank node.
    fn annotations(&mut self, triple: &Triple, depth: usize) {
        let mut reifier = None;
        while depth > 0 && self.random.percent(20) {
            if self.random.percent(50) {
                reifier = Some(self.reifier(triple));
            } else {
                let node = reifier.take().unwrap_or_else(|| self.reify(None, triple));
                self.token("{|");
                self.predicates_and_objects(&node, depth - 1);
                self.token("|}");
            }
        }
    }

    /// `'~' (iri | BlankNode)?`
    fn reifier(&mut self, triple: &Triple) -> NamedOrBlankNode {
        self.token("~");
        let name = match self.random.below(3) {
            0 => None,
            1 => Some(self.iri().into()),
            _ => Some(self.blank_node().into()),
        };
        self.reify(name, triple)
    }

    fn reify(&mut self, name: Option<NamedOrBlankNode>, triple: &Triple) -> NamedOrBlankNode {
        let reifier = name.unwrap_or_else(|| self.new_node().into());
        self.add(&reifier, &rdf::REIFIES.into_owned(), &triple.clone().into());
        reifier
    }

    fn add(&mut self, subject: &NamedOrBlankNode, predicate: &NamedNode, object: &Term) {
        self.quads.push(Quad::new(
            subject.clone(),
            predicate.clone(),
            object.clone(),
            self.graph.clone(),
        ));
    }

    // ---- Terms ----

    fn verb(&mut self) -> NamedNode {
        if self.random.percent(20) {
            self.token("a");
            return rdf::TYPE.into_owned();
        }
        self.iri()
    }

    fn object(&mut self, depth: usize) -> Term {
        let forms = match depth {
            0 => 7,
            _ if self.triple_terms => 11,
            _ => 9,
        };
        match self.random.below(forms) {
            0..=1 => self.iri().into(),
            2 => self.blank_node().into(),
            3..=6 => self.literal().into(),
            7 => self.collection(depth - 1).into(),
            8 => self.property_list(depth - 1).into(),
            9 => self.triple_term(depth - 1).into(),
            _ => self.reified_triple(depth - 1).into(),
        }
    }

    fn iri(&mut self) -> NamedNode {
        let i = self.random.below(4);
        let (token, iri) = if let Some(namespace) = self.namespaces.get(i) {
            let (name, added) = self.random.pick(&NAMES[usize::from(self.large)..]);
            (
                format!("{}{name}", ["p:", ":"][i]),
                format!("{}{added}", NAMESPACES[*namespace]),
            )
        } else {
            let (reference, iri) = self.random.pick(BASES[self.base].1);
            (format!("<{reference}>"), iri.to_owned())
        };
        self.token(&token);
        NamedNode::new(iri).unwrap()
    }

    fn new_node(&mut self) -> BlankNode {
        self.nodes += 1;
        BlankNode::new(format!("new{}", self.nodes)).unwrap()
    }

    fn blank_node(&mut self) -> BlankNode {
        if self.random.percent(30) {
            let empty = self.random.pick(&["[]", "[ ]", "[\r\n\t]"]);
            self.token(empty);
            return self.new_node();
        }
        let label = self.random.below(LABELS.len());
        self.token(&format!("_:{}", LABELS[label]));
        BlankNode::new(format!("label{label}")).unwrap()
    }

    fn property_list(&mut self, depth: usize) -> NamedOrBlankNode {
        let node = self.new_node().into();
        self.token("[");
        self.predicates_and_objects(&node, depth);
        self.token("]");
        node
    }

    fn collection(&mut self, depth: usize) -> NamedOrBlankNode {
        self.token("(");
        let mut nodes = Vec::new();
        while self.random.percent(50) {
            let node = self.new_node();
            let object = self.object(depth.saturating_sub(1));
            self.add(&node.clone().into(), &rdf::FIRST.into_owned(), &object);
            nodes.push(node);
        }
        self.token(")");
        let mut list = NamedOrBlankNode::from(rdf::NIL.into_owned());
        for node in nodes.into_iter().rev() {
            let node = node.into();
            self.add(&node, &rdf::REST.into_owned(), &list.into());
            list = node;
        }
        list
    }

    fn iri_or_blank_node(&mut self) -> NamedOrBlankNode {
        if self.random.percent(60) {
            self.iri().into()
        } else {
            self.blank_node().into()
        }
    }

    fn triple_term(&mut self, depth: usize) -> Triple {
        self.token("<<(");
        let subject = self.iri_or_blank_node();
        let predicate = self.verb();
        let object: Term = match self.random.below(3) {
            0 if depth > 0 => self.triple_term(depth - 1).into(),
            1 => self.iri_or_blank_node().into(),
            _ => self.literal().into(),
        };
        self.token(")>>");
        Triple::new(subject, predicate, object)
    }

    fn reified_triple(&mut self, depth: usize) -> NamedOrBlankNode {
        self.token("<<");
        let nested = depth > 0 && self.random.percent(20);
        let subject = if nested {
            self.reified_triple(depth - 1)
        } else {
            self.iri_or_blank_node()
        };
        let predicate = self.verb();
        let object: Term = match self.random.below(4) {
            0 if depth > 0 => self.triple_term(depth - 1).into(),
            1 if depth > 0 => self.reified_triple(depth - 1).into(),
            2 => self.iri_or_blank_node().into(),
            _ => self.literal().into(),
        };
        let triple = Triple::new(subject, predicate, object);
        let reifier = if self.random.percent(50) {
            self.reifier(&triple)
        } else {
            self.reify(None, &triple)
        };
        self.token(">>");
        reifier
    }

    fn literal(&mut self) -> Literal {
        if self.random.percent(30) {
            let (number, datatype) = self.random.pick(NUMBERS);
            self.token(number);
            let datatype =
                NamedNode::new(format!("http://www.w3.org/2001/XMLSchema#{datatype}")).unwrap();
            return Literal::new_typed_literal(number, datatype);
        }
        let value: String = (0..self.random.below(5))
            .map(|_| self.random.pick(CHARACTERS))
            .collect();
        let long = !(self.large && value.contains('\r')) && self.random.percent(50);
        let quotes = self.random.pick(if long {
            &["\"\"\"", "'''"]
        } else {
            &["\"", "'"]
        });
        let string = string(&mut self.random, &value, quotes);
        self.token(&string);
        match self.random.below(6) {
            0 => {
                self.text.push_str("@en-gb");
                Literal::new_language_tagged_literal(value, "en-gb").unwrap()
            }
            1 => {
                self.text.push_str("@ar--rtl");
                Literal::new_directional_language_tagged_literal(value, "ar", BaseDirection::Rtl)
                    .unwrap()
            }
            2 => {
                self.space();
                self.text.push_str("^^");
                Literal::new_typed_literal(value, self.iri())
            }
            _ => Literal::new_simple_literal(value),
        }
    }
}

/// A string between `quotes`, with escapes where they are needed and sometimes where not.
fn string(random: &mut Random, value: &str, quotes: &str) -> String {
    let long = quotes.len() == 3;
    let mut text = quotes.to_owned();
    for (i, c) in value.char_indices() {
        let raw = match c {
            '\\' => false,
            '\n' | '\r' => long,
            // Not at the end, and not next to another one.
            c if quotes.starts_with(c) => long && i + 1 < value.len() && !text.ends_with(c),
            _ => true,
        };
        let short = "tbnrf\"'\\"
            .chars()
            .zip("\t\u{8}\n\r\u{c}\"'\\".chars())
            .find(|(_, meaning)| *meaning == c);
        match short {
            _ if raw && random.percent(70) => text.push(c),
            Some((letter, _)) if random.percent(70) => text.extend(['\\', letter]),
            _ if u32::from(c) > 0xffff || random.percent(30) => {
                text.push_str(&format!("\\U{:08x}", u32::from(c)))
            }
            _ => text.push_str(&format!("\\u{:04X}", u32::from(c))),
        }
    }
    text + quotes
}

/// Writes quads as N-Triples or N-Quads.
fn lines(mut random: Random, quads: &[Quad]) -> String {
    let mut text = String::new();
    let line_ends: &[&str] = random.pick(&[&["\n"], &["\n", "\r\n"], &["\n", "\r\n", "\r"]]);
    for quad in quads {
        while random.percent(20) {
            let line = random.pick(&[
                "VERSION \"1.2\"",
                " VERSION\t\"\" # a",
                "",
                " \t",
                "# <a> . \"",
                "#",
            ]);
            text.push_str(line);
            text.push_str(random.pick(line_ends));
        }
        let mut terms: Vec<Term> = vec![
            quad.subject.clone().into(),
            quad.predicate.clone().into(),
            quad.object.clone(),
        ];
        match &quad.graph_name {
            GraphName::NamedNode(name) => terms.push(name.clone().into()),
            GraphName::BlankNode(name) => terms.push(name.clone().into()),
            GraphName::DefaultGraph => (),
        }
        for term in &terms {
            space(&mut random, &mut text);
            line_term(&mut random, &mut text, term);
        }
        space(&mut random, &mut text);
        text.push('.');
        text.push_str(random.pick(&["", " ", "\t", "# a", " # <a> ."]));
        text.push_str(random.pick(line_ends));
    }
    // The last line needs no end.
    if random.percent(50) {
        text.truncate(text.trim_end_matches(['\r', '\n']).len());
    }
    text
}

/// White space, which has to be there only after the label of a blank node.
fn space(random: &mut Random, text: &mut String) {
    let needed = !text.ends_with(['>', '"', '\n', '\r']) && !text.is_empty();
    text.push_str(random.pick(&[if needed { " " } else { "" }, " ", " ", "\t", "  "]));
}

fn line_term(random: &mut Random, text: &mut String, term: &Term) {
    match term {
        Term::NamedNode(iri) => line_iri(random, text, iri),
        Term::BlankNode(node) => text.push_str(&node.to_string()),
        Term::Literal(literal) => {
            text.push_str(&string(random, literal.value(), "\""));
            if let Some(language) = literal.language() {
                text.push('@');
                text.push_str(language);
                if literal.direction().is_some() {
                    text.push_str("--rtl");
                }
            } else if literal.datatype() != xsd::STRING || random.percent(20) {
                text.push_str("^^");
                line_iri(random, text, &literal.datatype().into_owned());
            }
        }
        Term::Triple(triple) => {
            text.push_str("<<(");
            for term in [
                &triple.subject.clone().into(),
                &triple.predicate.clone().into(),
                &triple.object,
            ] {
                space(random, text);
                line_term(random, text, term);
            }
            space(random, text);
            text.push_str(")>>");
        }
    }
}

fn line_iri(random: &mut Random, text: &mut String, iri: &NamedNode) {
    text.push('<');
    for c in iri.as_str().chars() {
        if c.is_alphanumeric() && random.percent(5) {
            text.push_str(&format!("\\U{:08X}", u32::from(c)));
        } else {
            text.push(c);
        }
    }
    text.push('>');
}
