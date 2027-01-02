//! An N3 parser generated from a grammar (#3041).
//!
//! `raw` is generated from `grammar/n3.shuttle` by `scripts/regen-shuttle-parsers.sh`
//! and reports what it reads as events. This module builds terms from the events, with the
//! hand-written parser's own code for the base, prefixes, quantifier scopes, blank node
//! names, the nesting limit and the split into facts and rules. So the two parsers differ in
//! how they read text and in nothing else, and comparing them checks both.
//!
//! Reasoning uses the hand-written [`parser`], which also reads `@keywords` and
//! documents with some small faults, reads strict Turtle, and can limit its memory.

use super::model::Term;
use super::parser::{self, Parsed};
use rustc_hash::FxHashMap;

pub mod provenance;
// The generated file also has a push parser, and takes a base this grammar does not use.
#[allow(dead_code, unused_variables)]
mod raw;

/// Builds the statements of a document from the events of the generated parser.
struct Builder<'a> {
    /// Base, quantifier scopes, blank node counters and nesting depth.
    parser: parser::Parser<'a>,
    prefixes: FxHashMap<String, String>,
    /// The IRI read last, resolved.
    iri: String,
    /// Does the open `@forAll` / `@forSome` directive declare universals?
    universal: bool,
    /// The terms read and not yet used.
    terms: Vec<Term>,
    /// The open verbs. `true` swaps subject and object.
    verbs: Vec<(Term, bool)>,
    /// The statements of the document and of each open formula.
    graphs: Vec<Vec<[Term; 3]>>,
    /// Where the items of each open list start in `terms`.
    lists: Vec<usize>,
}

impl Builder<'_> {
    fn event(&mut self, kind: &str, a: &str, b: &str) -> Result<(), String> {
        match kind {
            "prefix" => {
                let iri = self.parser.resolved(b)?;
                self.prefixes.insert(a.to_string(), iri);
            }
            "base" => self.parser.base = self.parser.resolved(a)?,
            "all" => self.universal = true,
            "some" => self.universal = false,
            "quantify" => {
                let iri = std::mem::take(&mut self.iri);
                self.parser.quantify(self.universal, iri)?;
            }
            "iri" => self.iri = self.parser.resolved(a)?,
            "pname" => {
                self.iri = match self.prefixes.get(a) {
                    Some(ns) => parser::expand_name(ns, b),
                    None => self.parser.undeclared_name(a, b)?,
                }
            }
            "node" | "named" => {
                let iri = std::mem::take(&mut self.iri);
                let node = self.parser.iri_term(iri)?;
                if kind == "named" && !matches!(node, Term::Iri(_)) {
                    return Err("the name of a property list must be an IRI".into());
                }
                self.terms.push(node);
            }
            "blank" => self.terms.push(Term::Blank(a.to_string())),
            "var" => self.terms.push(Term::Var(a.to_string())),
            "string" => self.literal(a, parser::XSD_STRING, None),
            "lang" => self.literal(a, parser::language_datatype(b), Some(b.to_string())),
            "typed" => {
                let datatype = std::mem::take(&mut self.iri);
                self.literal(a, &datatype, None);
            }
            "integer" => self.literal(a, parser::XSD_INTEGER, None),
            "decimal" => self.literal(a, parser::XSD_DECIMAL, None),
            "double" => self.literal(a, parser::XSD_DOUBLE, None),
            "boolean" => self.literal(a, parser::XSD_BOOLEAN, None),
            "type" => self.terms.push(Term::Iri(parser::RDF_TYPE.into())),
            "same" => self.terms.push(Term::Iri(parser::OWL_SAME_AS.into())),
            "implies" => self.terms.push(Term::Iri(parser::LOG_IMPLIES.into())),
            "implied-by" => self.terms.push(Term::Iri(parser::LOG_IMPLIED_BY.into())),
            "verb" | "inverse" => {
                let verb = self.pop();
                self.verbs.push((verb, kind == "inverse"));
            }
            "object" => {
                let o = self.pop();
                let s = self.terms.last().expect("a subject is open").clone();
                let (p, swapped) = self.verbs.last().expect("a verb is open").clone();
                self.state(if swapped { [o, p, s] } else { [s, p, o] });
            }
            "end-verb" => {
                self.verbs.pop();
            }
            "end-subject" => {
                self.terms.pop();
            }
            "forward" | "backward" => {
                let (p, node) = (self.pop(), self.pop());
                let next = self.parser.fresh_pathvar()?;
                self.terms.push(next.clone());
                self.state(if kind == "forward" {
                    [node, p, next]
                } else {
                    [next, p, node]
                });
            }
            "open-list" => {
                self.parser.enter()?;
                self.lists.push(self.terms.len());
            }
            "close-list" => {
                self.parser.leave();
                let start = self.lists.pop().expect("a list is open");
                let items = self.terms.split_off(start);
                self.terms.push(Term::List(items));
            }
            "open-node" => self.parser.enter()?,
            "close-node" => self.parser.leave(),
            "fresh" => {
                let node = self.parser.fresh_bnode()?;
                self.terms.push(node);
            }
            "triple" => {
                let (o, p, s) = (self.pop(), self.pop(), self.pop());
                self.terms.push(Term::Triple(Box::new([s, p, o])));
            }
            "open-formula" => {
                self.parser.enter()?;
                self.parser.open_scope();
                self.graphs.push(Vec::new());
            }
            "close-formula" => {
                self.parser.leave();
                self.parser.close_scope();
                let graph = self.graphs.pop().expect("a formula is open");
                if graph.is_empty() {
                    self.literal("true", parser::XSD_BOOLEAN, None);
                } else {
                    self.terms.push(Term::Formula(graph));
                }
            }
            other => unreachable!("the grammar has no event '{other}'"),
        }
        Ok(())
    }

    fn pop(&mut self) -> Term {
        self.terms.pop().expect("the grammar reads a term first")
    }

    fn state(&mut self, triple: [Term; 3]) {
        self.graphs
            .last_mut()
            .expect("the document's graph is open")
            .push(triple);
    }

    fn literal(&mut self, value: &str, datatype: &str, lang: Option<String>) {
        self.terms
            .push(Term::Lit(value.to_string(), datatype.to_string(), lang));
    }
}

/// Parse an N3 document with the generated parser, like
/// [`parser::parse_with_base`]. It takes the same nesting, and no `@keywords`.
pub fn parse_with_base(src: &str, base: &str) -> Result<Parsed, String> {
    let mut parser = parser::Parser::new(src);
    parser.base = base.to_string();
    let mut builder = Builder {
        parser,
        prefixes: FxHashMap::default(),
        iri: String::new(),
        universal: false,
        terms: Vec::new(),
        verbs: Vec::new(),
        graphs: vec![Vec::new()],
        lists: Vec::new(),
    };
    // The generated parser can't be stopped by its sink: after a failure it reads on, and
    // the events are dropped.
    let mut failed = None;
    let read = raw::parse(src, None, |event| {
        if failed.is_none() {
            let [kind, a, b] = [&event.subject, &event.predicate, &event.object].map(text);
            failed = builder.event(kind, a, b).err();
        }
    });
    if let Some(e) = failed {
        return Err(e);
    }
    read.map_err(|e| e.to_string())?;
    let facts = builder.graphs.pop().expect("the document's graph is open");
    parser::classify(&mut builder.parser, base, facts, std::iter::empty(), false)
}

fn text(t: &raw::Term) -> &str {
    match t {
        raw::Term::NamedNode(s) => s,
        other => unreachable!("an event holds text, not {other:?}"),
    }
}
