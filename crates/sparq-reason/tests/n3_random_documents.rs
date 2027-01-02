//! Random N3 documents, each written together with the statements it makes. The parser has
//! to read these statements, and the writer has to write them so that they read the same.
//!
//! `n3_shuttle.rs` compares two parsers on the text. They share the code for the base,
//! prefixes, quantifiers and blank node names, so only a test like this one checks that.
//!
//! `SPARQ_RANDOM_DOCUMENTS` sets how many documents are read, `SPARQ_RANDOM_SEED` which.

use sparq_reason::n3::parser::{self, Parsed};
use sparq_reason::n3::serialize::{serialize_facts, write_rule, NotRepresentable};
use sparq_reason::n3::{Rule, RuleKind, RuleVars, Term};
use std::collections::{BTreeMap, BTreeSet};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const LOG: &str = "http://www.w3.org/2000/10/swap/log#";
const SAME_AS: &str = "http://www.w3.org/2002/07/owl#sameAs";

/// What a term of the document means.
#[derive(Clone, Debug, PartialEq)]
enum Meaning {
    Iri(String),
    Literal(String, String, Option<String>),
    /// A blank node with the label that the document gives it.
    Labelled(String),
    /// A blank node without a label in the document.
    Fresh(usize),
    Variable(String),
    /// An IRI under `@forAll`, declared in the formula with this number (0: the document).
    Universal(usize, String),
    List(Vec<Meaning>),
    Formula(usize, Vec<[Meaning; 3]>),
    Triple(Box<[Meaning; 3]>),
}

use Meaning::*;

fn boolean(value: &str) -> Meaning {
    Literal(value.into(), format!("{XSD}boolean"), None)
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn of<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.below(choices.len())]
    }
}

/// The IRIs that a document mentions. Some have the same local name, and some can be written
/// relative to one of the `BASES`.
const IRIS: [&str; 19] = [
    "http://h/d/f",
    "http://h/d/f#x",
    "http://h/d/x",
    "http://h/d/f?q",
    "http://h/y",
    "http://g/d/x",
    "http://g/d/f#x.2",
    "http://n/a",
    "http://n/x",
    "http://n/a.b",
    "http://n/-a:b.",
    "http://n/a%20b",
    "http://n/é·",
    "http://n/q?a=b&c='d',(e);f!$*+@~",
    "http://m#x",
    "http://m#",
    "http://m#1_a-",
    "urn:x:y",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
];
const BASES: [&str; 3] = ["http://h/d/f", "http://g/d/f", "http://h/d/x"];
const NAMESPACES: [&str; 6] = ["http://n/", "http://m#", "http://h/d/", "http://h/d/f#", "urn:x:", "http://g/d/f#"];
const PREFIXES: [&str; 8] = ["", "p", "a.b", "é", "base", "is", "true", "p-1"];
/// Labels, among them those that the parser gives to nodes without one.
const LABELS: [&str; 14] = [
    "b", "b.c", "0", "é", "x-", "_b1", "_b2", "_b3", "_b1.x", "__path1", "__path2", "__ex_x", "__ex_x.2", "__ex_a_b",
];

/// Writes a document and keeps what it says.
struct Writer {
    rng: Rng,
    text: String,
    base: String,
    prefixes: BTreeMap<&'static str, String>,
    /// What each open formula and the document declare: the number of the formula, and what
    /// an IRI stands for.
    scopes: Vec<(usize, BTreeMap<String, Meaning>)>,
    /// The statements of the document and of each open formula.
    rows: Vec<Vec<[Meaning; 3]>>,
    labels: BTreeSet<String>,
    numbers: usize,
    /// Where the last string without a tag or datatype ends.
    string: usize,
    /// How much white space stands behind it.
    spaces: usize,
}

impl Writer {
    fn number(&mut self) -> usize {
        self.numbers += 1;
        self.numbers
    }

    fn state(&mut self, row: [Meaning; 3]) {
        self.rows.last_mut().unwrap().push(row);
    }

    /// White space or a comment, at least one character.
    fn space(&mut self) {
        let space = self.rng.of(&[" ", " ", " ", "\n", "\t", "\r", "\r\n", " # :a :b :c .\n", "#'\r", "#\"{[(\r\n"]);
        self.text.push_str(space);
        self.spaces += space.len();
    }

    /// The same, or nothing.
    fn gap(&mut self) {
        if self.rng.one_in(2) {
            self.space();
        }
    }

    /// One of `choices`, of which the first has no `@`: behind a string, `@a` is its language.
    fn choice(&mut self, choices: &[&'static str]) -> &'static str {
        let string = self.string + self.spaces == self.text.len();
        let word = if string { choices[0] } else { self.rng.of(choices) };
        self.text.push_str(word);
        word
    }

    fn word(&mut self, choices: &[&'static str]) {
        self.choice(choices);
        self.space();
    }

    /// A sign that ends the token before it.
    fn sign(&mut self, sign: &str) {
        self.gap();
        self.text.push_str(sign);
    }

    fn escaped(&mut self, c: char) {
        let c = c as u32;
        let escape = match self.rng.below(3) {
            0 if c < 0x1_0000 => format!("\\u{c:04X}"),
            1 if c < 0x1_0000 => format!("\\u{c:04x}"),
            _ => format!("\\U{c:08X}"),
        };
        self.text.push_str(&escape);
    }

    /// `iri` between angle brackets.
    fn bracketed(&mut self, iri: &str) {
        self.text.push('<');
        for c in iri.chars() {
            if c == '\\' || self.rng.one_in(40) {
                self.escaped(c);
            } else {
                self.text.push(c);
            }
        }
        self.text.push('>');
    }

    /// A reference that means `iri` against the base, if a short one does.
    fn relative(&mut self, iri: &str) -> Option<String> {
        if self.base.is_empty() {
            return None;
        }
        if iri == self.base {
            return Some(String::new());
        }
        if let Some(rest) = iri.strip_prefix(&self.base).filter(|r| r.starts_with(['#', '?'])) {
            return Some(rest.to_string());
        }
        let host = &self.base[.."http://h/".len()];
        let folder = &self.base[.."http://h/d/".len()];
        if let Some(rest) = iri.strip_prefix(folder) {
            return Some(match self.rng.below(3) {
                0 => format!("./{rest}"),
                1 if !rest.is_empty() => rest.to_string(),
                _ => format!("/d/{rest}"),
            });
        }
        let rest = iri.strip_prefix(host)?;
        Some(match self.rng.below(3) {
            0 => format!("../{rest}"),
            1 => format!("./../../{rest}"),
            _ => format!("/{rest}"),
        })
    }

    /// The local name `local` of a prefixed name, with the escapes that it needs and others.
    fn local(&mut self, local: &str) {
        let last = local.chars().count().saturating_sub(1);
        let mut hex = 0;
        for (i, c) in local.chars().enumerate() {
            let raw = match c {
                _ if hex > 0 => true,
                '%' => true,
                '.' => i > 0 && i < last,
                '-' => i > 0,
                '_' | ':' => true,
                c => c.is_alphanumeric() || c == '·',
            };
            hex = if c == '%' { 2 } else { hex.max(1) - 1 };
            if !raw || (matches!(c, '_' | '-' | '.') && self.rng.one_in(3)) {
                self.text.push('\\');
            }
            self.text.push(c);
        }
    }

    fn iri(&mut self, iri: &str) {
        let named: Vec<_> = self
            .prefixes
            .iter()
            .filter_map(|(p, ns)| Some((*p, iri.strip_prefix(ns.as_str())?.to_string())))
            .collect();
        if !named.is_empty() && !self.rng.one_in(4) {
            let (prefix, local) = &named[self.rng.below(named.len())];
            self.text.push_str(prefix);
            self.text.push(':');
            return self.local(local);
        }
        if self.rng.one_in(2) {
            if let Some(reference) = self.relative(iri) {
                return self.bracketed(&reference);
            }
        }
        self.bracketed(iri);
    }

    /// An IRI in the place of a term, and what it means there.
    fn node(&mut self) -> Meaning {
        let iri = self.rng.of(&IRIS);
        self.iri(iri);
        let declared = self.scopes.iter().rev().find_map(|(_, names)| names.get(iri));
        declared.cloned().unwrap_or_else(|| Iri(iri.into()))
    }

    fn string(&mut self) -> String {
        const PARTS: [&str; 18] = [
            "a", "b c", "é", "𝒳", "\n", "\r", "\t", "\\", "\"", "'", "\"\"", "''", "#", "\u{8}", "\u{c}", "{", "\u{0}", "\u{feff}",
        ];
        let value: String = (0..self.rng.below(6)).map(|_| self.rng.of(&PARTS)).collect();
        let quote = self.rng.of(&['"', '\'']);
        let long = self.rng.one_in(2);
        let marks = if long { 3 } else { 1 };
        self.text.extend(std::iter::repeat_n(quote, marks));
        let last = value.chars().count().saturating_sub(1);
        let mut run = 0;
        for (i, c) in value.chars().enumerate() {
            // A long string may hold one or two of its quotes, but not at its end.
            let must = match c {
                '\\' => true,
                '\n' | '\r' => !long,
                c if c == quote => !long || run == 2 || value.chars().skip(i).all(|c| c == quote) || i == last,
                _ => false,
            };
            let short = match c {
                '\n' => Some('n'),
                '\r' => Some('r'),
                '\t' => Some('t'),
                '\u{8}' => Some('b'),
                '\u{c}' => Some('f'),
                '\\' | '"' | '\'' => Some(c),
                _ => None,
            };
            let escape = must || self.rng.one_in(6);
            run = if c == quote && !escape { run + 1 } else { 0 };
            match short.filter(|_| !self.rng.one_in(4)) {
                _ if !escape => self.text.push(c),
                Some(e) => self.text.extend(['\\', e]),
                None => self.escaped(c),
            }
        }
        self.text.extend(std::iter::repeat_n(quote, marks));
        value
    }

    fn literal(&mut self) -> Meaning {
        match self.rng.below(4) {
            0 => {
                let (dt, number) = self.rng.of(&[
                    ("integer", "1"),
                    ("integer", "-02"),
                    ("decimal", "+1.5"),
                    ("decimal", ".5"),
                    ("double", "1e3"),
                    ("double", "-1.E-3"),
                    ("double", ".5e+1"),
                ]);
                self.text.push_str(number);
                Literal(number.into(), format!("{XSD}{dt}"), None)
            }
            1 => {
                let value = self.rng.one_in(2);
                let word = self.choice(if value { &["true", "@true"] } else { &["false", "@false"] });
                boolean(word.trim_start_matches('@'))
            }
            _ => {
                let value = self.string();
                match self.rng.below(3) {
                    0 => {
                        self.gap();
                        let tag = self.rng.of(&["en", "en-GB", "DE-1a", "is", "prefix", "ar--rtl", "is--ltr", "AR-eg--rtl"]);
                        self.text.push('@');
                        self.text.push_str(tag);
                        let datatype = if tag.contains("--") { "dirLangString" } else { "langString" };
                        Literal(value, format!("{RDF}{datatype}"), Some(tag.to_lowercase()))
                    }
                    1 => {
                        self.gap();
                        self.text.push_str("^^");
                        self.gap();
                        let datatype = self.rng.of(&IRIS);
                        self.iri(datatype);
                        Literal(value, datatype.into(), None)
                    }
                    _ => {
                        (self.string, self.spaces) = (self.text.len(), 0);
                        Literal(value, format!("{XSD}string"), None)
                    }
                }
            }
        }
    }

    fn path(&mut self, depth: usize) -> Meaning {
        let mut node = self.item(depth);
        while self.rng.one_in(8) {
            let forward = self.rng.one_in(2);
            self.sign(if forward { "!" } else { "^" });
            self.gap();
            let verb = self.item(depth.saturating_sub(1));
            let next = Fresh(self.number());
            self.state(if forward { [node, verb, next.clone()] } else { [next.clone(), verb, node] });
            node = next;
        }
        node
    }

    fn item(&mut self, depth: usize) -> Meaning {
        match self.rng.below(if depth == 0 { 12 } else { 18 }) {
            0..=5 => self.node(),
            6 | 7 => self.literal(),
            8 => {
                let name = self.rng.of(&["x", "y1", "é", "_b1", "__bn0_x", "a-b"]);
                self.text.push('?');
                self.text.push_str(name);
                Variable(name.into())
            }
            9 | 10 => {
                let label = self.rng.of(&LABELS);
                self.text.push_str("_:");
                self.text.push_str(label);
                self.labels.insert(label.into());
                Labelled(label.into())
            }
            11 => {
                self.text.push('[');
                self.sign("]");
                Fresh(self.number())
            }
            12 | 13 => {
                self.text.push('(');
                self.gap();
                let mut items = Vec::new();
                for i in 0..self.rng.below(4) {
                    if i > 0 {
                        self.space();
                    }
                    items.push(self.path(depth - 1));
                }
                self.sign(")");
                List(items)
            }
            14 => {
                self.text.push('[');
                self.gap();
                let node = if self.rng.one_in(4) {
                    self.word(&["id"]);
                    // A plain IRI, whatever the document quantifies.
                    self.bracketed("http://node/1");
                    self.space();
                    Iri("http://node/1".into())
                } else {
                    Fresh(self.number())
                };
                self.verbs(&node, depth - 1);
                self.sign("]");
                node
            }
            15 => {
                let bracketed = self.rng.one_in(2);
                self.text.push_str(if bracketed { "<<(" } else { "<<" });
                self.space();
                let mut term = || {
                    let term = self.path(depth - 1);
                    self.space();
                    term
                };
                let triple = Triple(Box::new([term(), term(), term()]));
                self.text.push_str(if bracketed { ")>>" } else { ">>" });
                triple
            }
            _ => self.formula(depth - 1),
        }
    }

    fn formula(&mut self, depth: usize) -> Meaning {
        let number = self.number();
        self.text.push('{');
        self.gap();
        self.scopes.push((number, BTreeMap::new()));
        self.rows.push(Vec::new());
        self.statements(depth, 3, false);
        self.scopes.pop();
        let rows = self.rows.pop().unwrap();
        self.text.push('}');
        if rows.is_empty() {
            boolean("true")
        } else {
            Formula(number, rows)
        }
    }

    /// The verbs and objects of `subject`.
    fn verbs(&mut self, subject: &Meaning, depth: usize) {
        loop {
            let mut swapped = false;
            let verb = match self.rng.below(12) {
                0 => {
                    self.word(&["a", "@a"]);
                    Iri(format!("{RDF}type"))
                }
                1 => {
                    self.text.push('=');
                    self.space();
                    Iri(SAME_AS.into())
                }
                2 => {
                    self.word(&["=>"]);
                    Iri(format!("{LOG}implies"))
                }
                3 => {
                    self.word(&["<="]);
                    Iri(format!("{LOG}isImpliedBy"))
                }
                4 => {
                    self.word(&["<-"]);
                    swapped = true;
                    self.path(depth)
                }
                5 => {
                    self.word(&["is", "@is"]);
                    swapped = true;
                    let verb = self.path(depth);
                    self.space();
                    self.word(&["of", "@of"]);
                    verb
                }
                6 => {
                    self.word(&["has", "@has"]);
                    self.path(depth)
                }
                _ => self.path(depth),
            };
            self.space();
            loop {
                let object = self.path(depth);
                let (s, o) = if swapped { (object, subject.clone()) } else { (subject.clone(), object) };
                self.state([s, verb.clone(), o]);
                if !self.rng.one_in(4) {
                    break;
                }
                self.sign(",");
                self.gap();
            }
            if !self.rng.one_in(3) {
                break;
            }
            self.sign(";");
            self.gap();
            if self.rng.one_in(4) {
                break; // a semicolon that nothing follows
            }
        }
    }

    /// Up to `most` statements and directives.
    fn statements(&mut self, depth: usize, most: usize, document: bool) {
        let n = self.rng.below(most + 1);
        for i in 0..n {
            let mut dot = true;
            match self.rng.below(16) {
                0 | 1 => {
                    let prefix = self.rng.of(&PREFIXES);
                    let namespace = self.rng.of(&NAMESPACES);
                    dot = !self.rng.one_in(3);
                    self.word(if dot { &["@prefix"] } else { &["PREFIX", "prefix", "Prefix"] });
                    self.text.push_str(prefix);
                    self.text.push(':');
                    self.gap();
                    let relative = self.relative(namespace).filter(|_| self.rng.one_in(2));
                    self.bracketed(relative.as_deref().unwrap_or(namespace));
                    self.prefixes.insert(prefix, namespace.into());
                }
                2 => {
                    let base = self.rng.of(&BASES);
                    dot = !self.rng.one_in(3);
                    self.word(if dot { &["@base"] } else { &["BASE", "base", "Base"] });
                    let relative = self.relative(base).filter(|_| self.rng.one_in(2));
                    self.bracketed(relative.as_deref().unwrap_or(base));
                    self.base = base.into();
                }
                3 => {
                    let universal = self.rng.one_in(2);
                    self.word(if universal { &["@forAll"] } else { &["@forSome"] });
                    loop {
                        let iri = self.rng.of(&IRIS);
                        self.iri(iri);
                        let number = self.number();
                        let (scope, names) = self.scopes.last_mut().unwrap();
                        let meaning = match names.get(iri) {
                            Some(Fresh(n)) if !universal => Fresh(*n),
                            _ if universal => Universal(*scope, iri.into()),
                            _ => Fresh(number),
                        };
                        names.insert(iri.into(), meaning);
                        if !self.rng.one_in(3) {
                            break;
                        }
                        self.sign(",");
                        self.gap();
                    }
                }
                4 => {
                    // A term alone states what is inside it.
                    self.path(depth);
                }
                5 | 6 if document && depth > 0 => self.rule(depth),
                _ => {
                    let subject = self.path(depth);
                    self.space();
                    self.verbs(&subject, depth);
                }
            }
            if dot && (document || i + 1 < n || self.rng.one_in(2)) {
                self.sign(".");
            }
            self.space();
        }
    }

    fn rule(&mut self, depth: usize) {
        let side = |w: &mut Writer| {
            if w.rng.one_in(6) {
                w.text.push_str("true");
                boolean("true")
            } else {
                w.formula(depth - 1)
            }
        };
        let left = side(self);
        self.space();
        let forward = self.rng.one_in(2);
        self.word(if forward { &["=>"] } else { &["<="] });
        let right = side(self);
        let verb = if forward { "implies" } else { "isImpliedBy" };
        self.state([left, Iri(format!("{LOG}{verb}")), right]);
    }
}

/// What a document says: its facts, and its rules as premise and conclusion.
#[derive(Default)]
struct Expected {
    facts: Vec<[Meaning; 3]>,
    forward: Vec<[Meaning; 2]>,
    backward: Vec<[Meaning; 2]>,
}

/// A rule relates two formulas. Its premise may also be `true`.
fn classify(rows: Vec<[Meaning; 3]>) -> Expected {
    let mut out = Expected::default();
    for [s, p, o] in rows {
        let formula = |m: &Meaning| matches!(m, Formula(..));
        let premise = |m: &Meaning| formula(m) || *m == boolean("true");
        match &p {
            Iri(i) if *i == format!("{LOG}implies") && premise(&s) && formula(&o) => out.forward.push([s, o]),
            Iri(i) if *i == format!("{LOG}isImpliedBy") && formula(&s) && premise(&o) => out.backward.push([o, s]),
            _ => out.facts.push([s, p, o]),
        }
    }
    out
}

/// Compares what the parser read with what was written.
#[derive(Default)]
struct Reader {
    /// The label that the parser gave to each node without one.
    fresh: BTreeMap<usize, String>,
    given: BTreeSet<String>,
    labels: BTreeSet<String>,
}

/// Where a term stands: the formulas around it, and the side of a rule it belongs to.
#[derive(Clone, Default)]
struct Place<'a> {
    formulas: Vec<usize>,
    /// The prefix of this side's own universals.
    side: Option<&'static str>,
    /// The blank nodes of the rule's premise, which the parser makes variables.
    bound: &'a [Meaning],
}

fn blanks(row: &[Meaning], out: &mut Vec<Meaning>) {
    for m in row {
        match m {
            Labelled(_) | Fresh(_) => out.push(m.clone()),
            List(ms) => blanks(ms, out),
            Triple(t) => blanks(&t[..], out),
            _ => {}
        }
    }
}

impl Reader {
    /// The label of a blank node, from a variable if a rule made it one.
    fn label<'t>(&self, want: &Meaning, got: &'t Term, place: &Place) -> Option<&'t str> {
        let bound = place.side.is_some() && place.formulas.len() == 1 && place.bound.contains(want);
        match got {
            Term::Blank(label) if !bound => Some(label),
            Term::Var(name) if bound => Some(name.strip_prefix("__bn.")?.split_once('.')?.1),
            _ => None,
        }
    }

    fn same(&mut self, want: &Meaning, got: &Term, place: &Place) -> bool {
        match (want, got) {
            (Iri(w), Term::Iri(g)) => w == g,
            (Literal(v, d, l), Term::Lit(gv, gd, gl)) => (v, d, l) == (gv, gd, gl),
            (Variable(w), Term::Var(g)) => w == g,
            (Labelled(w), _) => self.label(want, got, place) == Some(w),
            (Fresh(n), _) => {
                let Some(label) = self.label(want, got, place) else { return false };
                match self.fresh.get(n) {
                    Some(known) => known == label,
                    None => {
                        self.fresh.insert(*n, label.into());
                        !self.labels.contains(label) && self.given.insert(label.into())
                    }
                }
            }
            (Universal(0, iri), Term::Var(g)) => *g == format!("__ua.{iri}"),
            (Universal(scope, iri), Term::Var(g)) => {
                let Some(at) = place.formulas.iter().position(|f| f == scope) else { return false };
                match place.side {
                    Some(prefix) if at == 0 => *g == format!("{prefix}{iri}"),
                    _ => *g == format!("__uf.{}.{iri}", place.formulas.len() - 1 - at),
                }
            }
            (List(w), Term::List(g)) => w.len() == g.len() && w.iter().zip(g).all(|(w, g)| self.same(w, g, place)),
            (Triple(w), Term::Triple(g)) => w.iter().zip(g.iter()).all(|(w, g)| self.same(w, g, place)),
            (Formula(n, w), Term::Formula(g)) => {
                let mut place = place.clone();
                place.formulas.push(*n);
                self.rows(w, g, &place)
            }
            _ => false,
        }
    }

    fn rows(&mut self, want: &[[Meaning; 3]], got: &[[Term; 3]], place: &Place) -> bool {
        want.len() == got.len()
            && want.iter().zip(got).all(|(w, g)| w.iter().zip(g).all(|(w, g)| self.same(w, g, place)))
    }

    fn rules(&mut self, want: &[[Meaning; 2]], got: &[Rule]) -> bool {
        want.len() == got.len()
            && want.iter().zip(got).all(|([premise, conclusion], got)| {
                let mut bound = Vec::new();
                if let Formula(_, rows) = premise {
                    rows.iter().for_each(|row| blanks(row, &mut bound));
                }
                let mut side = |want: &Meaning, got: &[[Term; 3]], side| match want {
                    Formula(n, rows) => {
                        let place = Place { formulas: vec![*n], side: Some(side), bound: &bound };
                        self.rows(rows, got, &place)
                    }
                    _ => got.is_empty(), // `true`
                };
                side(premise, &got.premise, "__up.") && side(conclusion, &got.conclusion, "__uc.")
            })
    }

    fn document(&mut self, want: &Expected, got: &Parsed) -> bool {
        self.rows(&want.facts, &got.facts, &Place::default())
            && self.rules(&want.forward, &got.rules)
            && self.rules(&want.backward, &got.backward_rules)
    }
}

/// The statements and rules `parsed`, written and read again, are the same ones. Counts what
/// was written.
fn written_and_read_again(parsed: &Parsed, written: &mut [usize; 2]) -> Result<(), String> {
    // An IRI can stand for itself and, after a later `@forAll`, for a variable. The writer
    // can't always find a place for the declaration, and says so.
    let refused = |e: NotRepresentable| match e {
        NotRepresentable::UnrepresentableScope(_) => Ok(()),
        e => Err(format!("not written: {e}")),
    };
    match serialize_facts(parsed.facts.iter()) {
        Ok(out) => {
            let again = parser::parse(&out).map_err(|e| format!("{e} in what was written:\n{out}"))?;
            if again.facts != parsed.facts || !again.rules.is_empty() || !again.backward_rules.is_empty() {
                return Err(format!("written as something else:\n{out}"));
            }
            written[0] += usize::from(!parsed.facts.is_empty());
        }
        Err(e) => refused(e)?,
    }
    let forward = parsed.rules.iter().map(|r| (r, RuleKind::Forward));
    let backward = parsed.backward_rules.iter().map(|r| (r, RuleKind::Backward));
    for (rule, kind) in forward.chain(backward) {
        let mut out = String::new();
        match write_rule(rule, kind, RuleVars::N3, &mut out) {
            Ok(()) => {
                let again = parser::parse(&out).map_err(|e| format!("{e} in the rule:\n{out}"))?;
                if again.rules.len() + again.backward_rules.len() != 1 {
                    return Err(format!("no rule any more:\n{out}"));
                }
                written[1] += 1;
            }
            Err(e) => refused(e)?,
        }
    }
    Ok(())
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |v| v.parse().unwrap_or_else(|_| panic!("{name}={v}")))
}

#[test]
fn a_document_is_read_and_written_as_it_was_meant() {
    let seed = setting("SPARQ_RANDOM_SEED", 0x3041);
    let documents = setting("SPARQ_RANDOM_DOCUMENTS", 4_000);
    let mut read = [0; 2];
    let mut written = [0; 2];
    // The shortest document with a fault, and the fault.
    let mut fault: Option<(String, String)> = None;
    for i in 0..documents {
        let mut rng = Rng(seed.wrapping_add(i).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let base = rng.of(&["", BASES[0], BASES[1]]);
        let mut w = Writer {
            rng,
            text: String::new(),
            base: base.into(),
            prefixes: BTreeMap::new(),
            scopes: vec![(0, BTreeMap::new())],
            rows: vec![Vec::new()],
            labels: BTreeSet::new(),
            numbers: 0,
            string: usize::MAX / 2,
            spaces: 0,
        };
        w.gap();
        w.statements(i as usize % 4, 1 + i as usize % 6, true);
        let want = classify(w.rows.pop().unwrap());
        let check = |parsed: Result<Parsed, String>| {
            let parsed = parsed?;
            let mut reader = Reader { labels: w.labels.clone(), ..Reader::default() };
            if !reader.document(&want, &parsed) {
                return Err(format!(
                    "facts {:#?}\nforward {:#?}\nbackward {:#?}\nmeant {:#?}\n{:#?}\n{:#?}",
                    parsed.facts, parsed.rules, parsed.backward_rules, want.facts, want.forward, want.backward
                ));
            }
            Ok(parsed)
        };
        let mut both = || {
            #[cfg(feature = "n3-shuttle")]
            check(sparq_reason::n3::generated::parse_with_base(&w.text, base))
                .map_err(|e| format!("generated parser: {e}"))?;
            let parsed = check(parser::parse_with_base(&w.text, base))?;
            read[0] += usize::from(!parsed.facts.is_empty());
            read[1] += parsed.rules.len() + parsed.backward_rules.len();
            written_and_read_again(&parsed, &mut written)
        };
        if let Err(e) = both() {
            if fault.as_ref().is_none_or(|(text, _)| w.text.len() < text.len()) {
                fault = Some((format!("base <{base}>\n{}", w.text), e));
            }
        }
    }
    if let Some((text, e)) = fault {
        panic!("{text}\n\n{text:?}\n\n{e}");
    }
    // Most of what was read could be written.
    assert!(written[0] * 10 > read[0] * 8 && written[1] * 10 > read[1] * 6, "{read:?} {written:?}");
    println!("{documents} documents, {read:?} with facts and rules, {written:?} written");
}
