//! The fast parser of Turtle and TriG. It interns each term straight from the document, without the
//! tokens and terms that `oxttl` builds on the way.
//!
//! # `oxttl` has the last word
//!
//! It either reads a whole document exactly as `oxttl` does or declines it, and then the
//! loader hands the document to `oxttl`. So this parser needs no error messages, and it can leave
//! out what hardly any document contains. What it must never do is accept a document that `oxttl`
//! refuses, or read it differently. Where `oxttl` departs from the Turtle grammar, as it does for
//! the label `_:a..b`, it therefore declines as well. The tests compare the two on random documents.
//!
//! There are two exceptions. The grammar allows the reifier `~ []` and a long string as the object
//! of a triple term or a reified triple. `oxttl` refuses both, and this parser reads them. If it
//! declines such a document because of something else, the document is still refused.
//!
//! IRIs are checked and resolved by [`oxiri`], as in `oxttl`, and language tags by `oxrdf`.
//! Anonymous blank nodes get the same random labels as there, so they are distinct from each other
//! and from every label in the document, also across the chunks of a parallel load.
//!
//! Triples come in another order than from `oxttl` when statements contain `[…]` or `(…)`, and so
//! terms can get other ids.
//!
//! # Other readers
//!
//! [`parse_with`] uses the same grammar for a caller that reads a document in its own way. Its
//! [`Host`] resolves the references, names the nodes and keeps numbers and lists as it likes. The
//! feature `ttl-reader` brings it without a change to how [`Graph`](crate::Graph) loads.

// Without `native-ttl` no `Graph` is loaded with this parser.
#![cfg_attr(not(feature = "native-ttl"), allow(dead_code))]

use crate::dict::{Dict, Id};
use crate::nt::{GraphKey, QuadBuckets};
use memchr::{memchr, memchr2, memchr3};
use oxiri::Iri;
use oxrdf::vocab::{rdf, xsd};
use oxrdf::{BlankNode, Literal};
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::collections::HashMap;

/// How deep lists, property lists, reified triples and triple terms may nest. Each level uses stack.
const MAX_NESTING: usize = 128;

/// What the grammar leaves to the one who reads a document. The defaults are what
/// [`Graph`](crate::Graph) does.
///
/// Each `None` declines the document.
pub trait Host {
    /// Read the forms of RDF 1.2 too: triple terms, reified triples, annotations, the direction of
    /// a text and the version. Without them each of these declines the document.
    const RDF_12: bool = true;
    /// Read all objects of `s p a, b` before the triples about them are made, so that the triples
    /// inside `b` come before `s p a`. Such a host reads no RDF 1.2.
    const OBJECTS_FIRST: bool = false;
    /// Ask [`Host::list`] for the node of a list, and make no triples with `rdf:first` and
    /// `rdf:rest`.
    const LISTS: bool = false;
    #[doc(hidden)]
    const TRIG: bool = false;

    /// The IRI for `reference`, which is what stands between `<` and `>` without its escapes. It
    /// can hold characters that no IRI may have.
    fn resolve<'t>(&self, reference: Cow<'t, str>) -> Option<Cow<'t, str>>;

    /// The references after this point are relative to `iri`.
    fn set_base(&mut self, iri: String) -> Option<()>;

    /// Whether `iri` is one. Asked about names with a prefix whose part after the colon has
    /// characters that some IRIs can't have, and about each name in an open namespace.
    fn allows(&self, _iri: &str) -> bool {
        true
    }

    /// Whether what follows `namespace` can change what it means, for example become its host.
    fn is_open(&self, _namespace: &str) -> bool {
        false
    }

    /// The document gives `iri` the prefix `name`, which is written here without its colon.
    fn prefix(&mut self, _name: &str, _iri: &str) {}

    /// The term for a number without quotes.
    fn number(&mut self, written: &str, datatype: &str, dict: &mut Dict) -> Id {
        dict.intern_lit(written, datatype, None)
    }

    /// The text to keep for `true` or `false` without quotes.
    fn boolean(&self, value: bool) -> &'static str {
        if value {
            "true"
        } else {
            "false"
        }
    }

    /// The form to keep of a language tag.
    fn language<'t>(&self, tag: &'t str) -> Cow<'t, str> {
        if tag.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(tag.to_ascii_lowercase())
        } else {
            Cow::Borrowed(tag)
        }
    }

    /// The node for a list, if the host has [`Host::LISTS`].
    fn list(&mut self, _items: &[Id], _dict: &mut Dict) -> Id {
        unreachable!("a host with LISTS has its own list()")
    }

    /// The node for a `[` at byte `at`, or for another node without a name. No two are the same.
    fn anonymous(&mut self, _at: usize, dict: &mut Dict) -> Id {
        dict.intern_blank(BlankNode::default().as_str())
    }
}

/// Adds the triples of a Turtle document to `rows` and its terms to `dict`, as `host` wants them.
/// `prefixes` are names, without a colon, and IRIs that hold until the document says otherwise.
///
/// `None` means that this parser can't read the document. It may still be valid, as the grammar of
/// some rare forms is left to other parsers. `rows`, `dict` and `host` can then hold a part of it.
pub fn parse_with<'a, H: Host>(
    document: &'a str,
    prefixes: &[(&'a str, &str)],
    host: &mut H,
    dict: &mut Dict,
    rows: &mut Vec<[Id; 3]>,
) -> Option<()> {
    let mut parser = Parser::new(document, host, dict, rows);
    for &(name, iri) in prefixes {
        parser.declare(name, iri.to_owned());
    }
    parser.document()
}

/// Reads as `oxttl` does.
struct Standard {
    base: Option<Iri<String>>,
}

impl Standard {
    fn new(base: Option<&str>) -> Option<Self> {
        let base = match base {
            Some(base) => Some(Iri::parse(base.to_owned()).ok()?),
            None => None,
        };
        Some(Self { base })
    }
}

impl Host for Standard {
    const TRIG: bool = true;

    fn resolve<'t>(&self, reference: Cow<'t, str>) -> Option<Cow<'t, str>> {
        match &self.base {
            Some(base) => Some(Cow::Owned(base.resolve(&reference).ok()?.into_inner())),
            None => self.allows(&reference).then_some(reference),
        }
    }

    fn set_base(&mut self, iri: String) -> Option<()> {
        self.base = Some(Iri::parse(iri).ok()?);
        Some(())
    }

    fn allows(&self, iri: &str) -> bool {
        Iri::parse(iri).is_ok()
    }

    fn is_open(&self, namespace: &str) -> bool {
        Iri::parse(namespace).map_or(true, |iri| iri.path().is_empty())
    }
}

/// Adds the triples of a Turtle document to `rows` and its terms to `dict`. `None` leaves the
/// document to `oxttl`, and both may then hold a part of it.
pub(crate) fn parse(
    document: &[u8],
    base: Option<&str>,
    dict: &mut Dict,
    rows: &mut Vec<[Id; 3]>,
) -> Option<()> {
    let text = std::str::from_utf8(document).ok()?;
    Parser::new(text, &mut Standard::new(base)?, dict, rows).document()
}

/// [`parse`] for a TriG document, with the triples of all its graphs in `rows`.
pub(crate) fn parse_trig_folded(
    document: &[u8],
    base: Option<&str>,
    dict: &mut Dict,
    rows: &mut Vec<[Id; 3]>,
) -> Option<()> {
    let (text, mut host) = (std::str::from_utf8(document).ok()?, Standard::new(base)?);
    let mut parser = Parser::new(text, &mut host, dict, rows);
    parser.trig = true;
    parser.document()
}

/// The graphs of a TriG document: the default graph, then each named graph with a triple in the
/// order of their first triples. `None` leaves the document to `oxttl`.
pub(crate) fn parse_trig(document: &[u8], base: Option<&str>) -> Option<QuadBuckets> {
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    let (text, mut host) = (std::str::from_utf8(document).ok()?, Standard::new(base)?);
    let mut parser = Parser::new(text, &mut host, &mut dict, &mut rows);
    parser.trig = true;
    parser.named = Some(Named::default());
    parser.document()?;
    let mut graphs = parser.named.take()?.graphs;
    graphs.insert(0, (None, dict, rows));
    Some(graphs)
}

#[derive(Default)]
struct Named {
    graphs: QuadBuckets,
    index: HashMap<GraphKey, usize>,
}

/// The IRI of a prefix.
struct Namespace {
    iri: String,
    /// A local part can change what the IRI means, for example become its host.
    open: bool,
}

struct Parser<'a, 'd, H> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    host: &'d mut H,
    prefixes: FxHashMap<&'a str, Namespace>,
    /// The last IRI that had to be put together.
    expanded: String,
    /// The graph that is read at the moment.
    dict: &'d mut Dict,
    rows: &'d mut Vec<[Id; 3]>,
    trig: bool,
    /// The other graphs of a TriG document, unless their triples go to the same place.
    named: Option<Named>,
    /// The members of the lists and the objects that a host wants together, from all levels.
    pending: Vec<Id>,
}

impl<'a, 'd, H: Host> Parser<'a, 'd, H> {
    fn new(
        text: &'a str,
        host: &'d mut H,
        dict: &'d mut Dict,
        rows: &'d mut Vec<[Id; 3]>,
    ) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            at: 0,
            host,
            prefixes: FxHashMap::default(),
            expanded: String::new(),
            dict,
            rows,
            trig: false,
            named: None,
            pending: Vec::new(),
        }
    }

    fn document(&mut self) -> Option<()> {
        while self.next().is_some() {
            self.statement()?;
        }
        Some(())
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    /// Skips white space and comments and returns the byte after them.
    fn next(&mut self) -> Option<u8> {
        loop {
            match self.peek()? {
                b' ' | b'\n' | b'\t' | b'\r' => self.at += 1,
                b'#' => {
                    let rest = &self.bytes[self.at..];
                    self.at += memchr2(b'\n', b'\r', rest).unwrap_or(rest.len());
                }
                byte => return Some(byte),
            }
        }
    }

    /// Skips white space and `token`, if it is there.
    fn eat(&mut self, token: &[u8]) -> bool {
        let found = self.next().is_some() && self.bytes[self.at..].starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn expect(&mut self, token: &[u8]) -> Option<()> {
        self.eat(token).then_some(())
    }

    /// The character at `at`.
    fn char_at(&self, at: usize) -> Option<char> {
        match *self.bytes.get(at)? {
            byte @ 0..=0x7F => Some(char::from(byte)),
            _ => self.text[at..].chars().next(),
        }
    }

    // Statements

    fn statement(&mut self) -> Option<()> {
        let keyword = |word: &[u8]| {
            let rest = &self.bytes[self.at..];
            rest.len() > word.len()
                && rest[..word.len()].eq_ignore_ascii_case(word)
                && matches!(rest[word.len()], b' ' | b'\n' | b'\t' | b'\r' | b'<' | b'#')
        };
        match self.peek()? {
            b'@' => {
                let directive = if self.eat(b"@prefix") {
                    Self::prefix
                } else if self.eat(b"@base") {
                    Self::base
                } else if H::RDF_12 && self.eat(b"@version") {
                    Self::version
                } else {
                    return None;
                };
                if matches!(self.peek()?, b'-' | b'a'..=b'z' | b'A'..=b'Z') {
                    return None;
                }
                directive(self)?;
                return self.expect(b".");
            }
            b'P' | b'p' if keyword(b"prefix") => {
                self.at += 6;
                return self.prefix();
            }
            b'B' | b'b' if keyword(b"base") => {
                self.at += 4;
                return self.base();
            }
            b'V' | b'v' if H::RDF_12 && keyword(b"version") => {
                self.at += 7;
                return self.version();
            }
            b'G' | b'g' if H::TRIG && self.trig && keyword(b"graph") => {
                self.at += 5;
                self.next()?;
                let name = self.graph_name()?;
                return self.graph(Some(name));
            }
            b'{' if H::TRIG && self.trig => return self.graph(None),
            _ if H::TRIG && self.trig => {
                let start = self.at;
                let name = self.graph_name();
                if name.is_some() && self.next()? == b'{' {
                    return self.graph(name);
                }
                self.at = start;
            }
            _ => {}
        }
        self.triples()?;
        self.expect(b".")
    }

    /// The triples of a subject.
    fn triples(&mut self) -> Option<()> {
        // What can follow a subject that says something by itself.
        let (subject, ends): (_, &[u8]) = match self.peek()? {
            b'[' => match self.property_list(0)? {
                (node, true) => (node, b".}"),
                (node, false) => (node, b""),
            },
            b'(' => (self.collection(0)?, b""),
            b'<' if H::RDF_12 && self.bytes[self.at..].starts_with(b"<<") => {
                (self.reified_triple(0)?, b".")
            }
            _ => (self.name_or_label()?, b""),
        };
        if ends.contains(&self.next()?) {
            return Some(());
        }
        self.predicates(subject, 0)
    }

    // TriG

    /// The name of a graph, or else a subject.
    fn graph_name(&mut self) -> Option<GraphKey> {
        match self.peek()? {
            b'[' => {
                self.at += 1;
                self.expect(b"]")?;
                Some(GraphKey::Blank(BlankNode::default().into_string()))
            }
            b'_' => Some(GraphKey::Blank(self.label()?.to_owned())),
            _ => {
                self.iri()?;
                Some(GraphKey::Iri(self.expanded.clone()))
            }
        }
    }

    /// `{…}`, with the `name` in front of it.
    fn graph(&mut self, name: Option<GraphKey>) -> Option<()> {
        let slot = match (&mut self.named, name) {
            (Some(Named { graphs, index }), Some(name)) => {
                Some(*index.entry(name).or_insert_with_key(|name| {
                    graphs.push((Some(name.clone()), Dict::new(), Vec::new()));
                    graphs.len() - 1
                }))
            }
            _ => None,
        };
        self.switch(slot);
        self.expect(b"{")?;
        while !self.eat(b"}") {
            self.triples()?;
            if !self.eat(b".") {
                self.expect(b"}")?;
                break;
            }
        }
        self.switch(slot);
        // A graph without triples is not there. One that had some before is not the last.
        if let (Some(Named { graphs, index }), Some(slot)) = (&mut self.named, slot) {
            if graphs[slot].2.is_empty() {
                let (name, ..) = graphs.pop()?;
                index.remove(&name?);
            }
        }
        Some(())
    }

    /// Exchanges the current graph with the one in `slot`.
    fn switch(&mut self, slot: Option<usize>) {
        if let (Some(named), Some(slot)) = (&mut self.named, slot) {
            let (_, dict, rows) = &mut named.graphs[slot];
            std::mem::swap(self.dict, dict);
            std::mem::swap(self.rows, rows);
        }
    }

    fn prefix(&mut self) -> Option<()> {
        self.next()?;
        let name = self.prefix_name()?;
        self.next()?;
        let iri = self.iri_ref()?.into_owned();
        self.host.prefix(name, &iri);
        self.declare(name, iri);
        Some(())
    }

    fn declare(&mut self, name: &'a str, iri: String) {
        let open = self.host.is_open(&iri);
        self.prefixes.insert(name, Namespace { iri, open });
    }

    fn base(&mut self) -> Option<()> {
        self.next()?;
        let iri = self.iri_ref()?.into_owned();
        self.host.set_base(iri)
    }

    fn version(&mut self) -> Option<()> {
        self.next()?;
        let (_, long) = self.string()?;
        (!long).then_some(())
    }

    /// `verb objectList (';' (verb objectList)?)*`
    fn predicates(&mut self, subject: Id, depth: usize) -> Option<()> {
        loop {
            let predicate = self.verb()?;
            let start = self.pending.len();
            loop {
                let object = self.object(depth)?;
                if H::OBJECTS_FIRST {
                    self.pending.push(object);
                } else {
                    self.rows.push([subject, predicate, object]);
                    if H::RDF_12 {
                        self.annotations([subject, predicate, object], depth)?;
                    }
                }
                if !self.eat(b",") {
                    break;
                }
            }
            if H::OBJECTS_FIRST {
                let objects = self.pending.drain(start..);
                self.rows
                    .extend(objects.map(|object| [subject, predicate, object]));
            }
            if !self.eat(b";") {
                return Some(());
            }
            while self.eat(b";") {}
            if matches!(self.next()?, b'.' | b']' | b'|' | b'}') {
                return Some(());
            }
        }
    }

    fn verb(&mut self) -> Option<Id> {
        if self.next()? == b'a' && self.word_ends(1)? {
            self.at += 1;
            return Some(self.dict.intern_iri(rdf::TYPE.as_str()));
        }
        self.name()
    }

    /// Whether the word at the cursor has `length` bytes and is not the start of a longer one or of
    /// a prefix. Declines `true.b`, where the dot may belong to a prefix.
    fn word_ends(&self, length: usize) -> Option<bool> {
        let in_name = |at| matches!(self.bytes.get(at), Some(&byte) if SIMPLE[usize::from(byte)] || byte == b':' || byte >= 0x80);
        let end = self.at + length;
        match self.bytes.get(end) {
            Some(b'.') => (!in_name(end + 1)).then_some(true),
            _ => Some(!in_name(end)),
        }
    }

    // Terms

    /// An IRI, a name with a prefix or a blank node label.
    fn name_or_label(&mut self) -> Option<Id> {
        if self.peek()? == b'_' {
            let label = self.label()?;
            Some(self.dict.intern_blank(label))
        } else {
            self.name()
        }
    }

    fn object(&mut self, depth: usize) -> Option<Id> {
        match self.next()? {
            b'[' => Some(self.property_list(depth)?.0),
            b'(' => self.collection(depth),
            b'<' if H::RDF_12 && self.bytes[self.at..].starts_with(b"<<") => {
                self.quoted(true, depth)
            }
            b'"' | b'\'' => {
                let (value, _) = self.string()?;
                self.literal(&value)
            }
            _ => self.simple_object(),
        }
    }

    /// An object that is neither a string nor made of other terms.
    fn simple_object(&mut self) -> Option<Id> {
        match self.peek()? {
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number(),
            b't' if self.bytes[self.at..].starts_with(b"true") && self.word_ends(4)? => {
                Some(self.boolean(true, 4))
            }
            b'f' if self.bytes[self.at..].starts_with(b"false") && self.word_ends(5)? => {
                Some(self.boolean(false, 5))
            }
            _ => self.name_or_label(),
        }
    }

    fn boolean(&mut self, value: bool, length: usize) -> Id {
        self.at += length;
        let text = self.host.boolean(value);
        self.dict.intern_lit(text, xsd::BOOLEAN.as_str(), None)
    }

    fn anonymous(&mut self) -> Id {
        self.host.anonymous(self.at, self.dict)
    }

    /// `[…]`, and whether there is something in it.
    fn property_list(&mut self, depth: usize) -> Option<(Id, bool)> {
        let node = self.anonymous();
        self.expect(b"[")?;
        if self.eat(b"]") {
            return Some((node, false));
        }
        if depth == MAX_NESTING {
            return None;
        }
        self.predicates(node, depth + 1)?;
        self.expect(b"]")?;
        Some((node, true))
    }

    fn collection(&mut self, depth: usize) -> Option<Id> {
        self.expect(b"(")?;
        if H::LISTS {
            return self.kept_list(depth);
        }
        if self.eat(b")") {
            return Some(self.dict.intern_iri(rdf::NIL.as_str()));
        }
        if depth == MAX_NESTING {
            return None;
        }
        let first = self.dict.intern_iri(rdf::FIRST.as_str());
        let rest = self.dict.intern_iri(rdf::REST.as_str());
        let head = self.anonymous();
        let mut node = head;
        loop {
            let object = self.object(depth + 1)?;
            self.rows.push([node, first, object]);
            if self.eat(b")") {
                let nil = self.dict.intern_iri(rdf::NIL.as_str());
                self.rows.push([node, rest, nil]);
                return Some(head);
            }
            let next = self.anonymous();
            self.rows.push([node, rest, next]);
            node = next;
        }
    }

    /// The members of a list and its end, for a host that keeps lists.
    fn kept_list(&mut self, depth: usize) -> Option<Id> {
        let start = self.pending.len();
        while !self.eat(b")") {
            if depth == MAX_NESTING {
                return None;
            }
            let object = self.object(depth + 1)?;
            self.pending.push(object);
        }
        let node = self.host.list(&self.pending[start..], self.dict);
        self.pending.truncate(start);
        Some(node)
    }

    // RDF 1.2

    /// `<<(…)>>`, or `<<…>>` where `reified` triples are allowed.
    fn quoted(&mut self, reified: bool, depth: usize) -> Option<Id> {
        if self.bytes[self.at..].starts_with(b"<<(") {
            self.at += 3;
            let triple = self.triple(false, depth)?;
            self.expect(b")>>")?;
            Some(self.dict.intern_triple_ids(triple))
        } else if reified {
            self.reified_triple(depth)
        } else {
            None
        }
    }

    fn reified_triple(&mut self, depth: usize) -> Option<Id> {
        self.at += 2;
        let triple = self.triple(true, depth)?;
        let reifier = if self.eat(b"~") {
            self.reifier()?
        } else {
            self.anonymous()
        };
        self.expect(b">>")?;
        self.reify(reifier, triple);
        Some(reifier)
    }

    /// The terms between the brackets. Lists and property lists are not allowed there.
    fn triple(&mut self, reified: bool, depth: usize) -> Option<[Id; 3]> {
        if depth == MAX_NESTING {
            return None;
        }
        let subject = match self.next()? {
            b'[' => self.empty_brackets()?,
            b'<' if reified && self.bytes[self.at..].starts_with(b"<<") => {
                self.reified_triple(depth + 1)?
            }
            _ => self.name_or_label()?,
        };
        let predicate = self.verb()?;
        let object = match self.next()? {
            b'[' => self.empty_brackets()?,
            b'<' if self.bytes[self.at..].starts_with(b"<<") => self.quoted(reified, depth + 1)?,
            b'"' | b'\'' => {
                let (value, _) = self.string()?; // `oxttl` refuses a long one here.
                self.literal(&value)?
            }
            _ => self.simple_object()?,
        };
        Some([subject, predicate, object])
    }

    fn empty_brackets(&mut self) -> Option<Id> {
        self.expect(b"[")?;
        self.expect(b"]")?;
        Some(self.anonymous())
    }

    /// What follows a `~`.
    fn reifier(&mut self) -> Option<Id> {
        match self.next()? {
            b'~' | b'{' | b'>' | b',' | b';' | b'.' | b']' | b'|' | b'}' => Some(self.anonymous()),
            b'[' => self.empty_brackets(), // `oxttl` refuses these.
            _ => self.name_or_label(),
        }
    }

    fn reify(&mut self, reifier: Id, triple: [Id; 3]) {
        let reifies = self.dict.intern_iri(rdf::REIFIES.as_str());
        let triple = self.dict.intern_triple_ids(triple);
        self.rows.push([reifier, reifies, triple]);
    }

    /// `('~' reifier? | '{|' predicateObjectList '|}')*` after a triple.
    fn annotations(&mut self, triple: [Id; 3], depth: usize) -> Option<()> {
        // The reifier for the next block, and whether it already has one.
        let mut reifier: Option<(Id, bool)> = None;
        loop {
            match self.next()? {
                b'~' => {
                    self.at += 1;
                    let node = self.reifier()?;
                    self.reify(node, triple);
                    reifier = Some((node, false));
                }
                b'{' => {
                    self.expect(b"{|")?;
                    if depth == MAX_NESTING {
                        return None;
                    }
                    let node = match &mut reifier {
                        // `oxttl` does not make a new one, and can take a wrong one.
                        Some((_, true)) => return None,
                        Some((node, used)) => {
                            *used = true;
                            *node
                        }
                        None => {
                            let node = self.anonymous();
                            self.reify(node, triple);
                            node
                        }
                    };
                    self.predicates(node, depth + 1)?;
                    self.expect(b"|}")?;
                }
                _ => return Some(()),
            }
        }
    }

    // Names

    /// An IRI or a name with a prefix.
    fn name(&mut self) -> Option<Id> {
        if self.peek()? == b'<' {
            let iri = self.iri_ref()?;
            return Some(self.dict.intern_iri(&iri));
        }
        let prefix = self.prefix_name()?;
        let (local, check) = self.local_name()?;
        let namespace = self.prefixes.get(prefix)?;
        // Without a check there is no slash or number sign in the local part. So the dictionary
        // splits the IRI where the namespace ends.
        if !check && !namespace.open && namespace.iri.ends_with(['/', '#']) {
            return Some(self.dict.intern_iri_parts(&namespace.iri, &local));
        }
        expand(self.host, &mut self.expanded, namespace, &local, check)?;
        Some(self.dict.intern_iri(&self.expanded))
    }

    /// Puts the IRI or the name with a prefix at the cursor into `expanded`.
    fn iri(&mut self) -> Option<()> {
        if self.peek()? == b'<' {
            self.expanded = self.iri_ref()?.into_owned();
            return Some(());
        }
        let prefix = self.prefix_name()?;
        let (local, check) = self.local_name()?;
        let namespace = self.prefixes.get(prefix)?;
        expand(self.host, &mut self.expanded, namespace, &local, check)
    }

    /// `<…>`, resolved.
    fn iri_ref(&mut self) -> Option<Cow<'a, str>> {
        if self.peek()? != b'<' {
            return None;
        }
        self.at += 1;
        let start = self.at;
        let mut end = start + memchr2(b'>', b'\\', &self.bytes[start..])?;
        let mut iri = Cow::Borrowed(&self.text[start..end]);
        while self.bytes[end] == b'\\' {
            self.at = end;
            iri.to_mut().push(self.code_point()?);
            end = self.at + memchr2(b'>', b'\\', &self.bytes[self.at..])?;
            iri.to_mut().push_str(&self.text[self.at..end]);
        }
        self.at = end + 1;
        self.host.resolve(iri)
    }

    /// The first place from `at` on without a [`SIMPLE`] byte.
    fn skip_simple(&self, at: usize) -> usize {
        let rest = &self.bytes[at..];
        at + rest
            .iter()
            .position(|&byte| !SIMPLE[usize::from(byte)])
            .unwrap_or(rest.len())
    }

    /// The name of a prefix and its colon.
    fn prefix_name(&mut self) -> Option<&'a str> {
        let start = self.at;
        let end = self.skip_simple(start);
        if self.bytes.get(end) == Some(&b':')
            && (end == start || self.bytes[start].is_ascii_alphabetic())
        {
            self.at = end + 1;
            return Some(&self.text[start..end]);
        }
        loop {
            let c = self.char_at(self.at)?;
            if c == ':' {
                break;
            }
            let allowed = if self.at == start {
                is_name_start(c)
            } else {
                is_name_char(c) || c == '.'
            };
            if !allowed {
                return None;
            }
            self.at += c.len_utf8();
        }
        let name = &self.text[start..self.at];
        self.at += 1;
        (!name.ends_with('.')).then_some(name)
    }

    /// The part after the colon, and whether the whole IRI has to be checked.
    fn local_name(&mut self) -> Option<(Cow<'a, str>, bool)> {
        let start = self.at;
        let mut at = start;
        if self.bytes.get(start) != Some(&b'-') {
            at = self.skip_simple(start);
            if matches!(self.bytes.get(at), Some(b' ' | b'\n' | b',' | b';')) {
                self.at = at;
                return Some((Cow::Borrowed(&self.text[start..at]), false));
            }
        }
        // The end without final dots, which only belong to the name if they are escaped.
        let mut end = at;
        let mut check = false;
        let mut unescaped: Option<String> = None;
        let mut copied = start;
        while let Some(c) = self.char_at(at) {
            match c {
                '.' if at > start => {
                    at += 1;
                    continue;
                }
                ':' => at += 1,
                '%' => {
                    let digits = self.bytes.get(at + 1..at + 3)?;
                    if !digits.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    at += 3;
                }
                '\\' => {
                    match self.bytes.get(at + 1)? {
                        b'/' | b'?' | b'#' | b'@' | b'%' => check = true,
                        b'_' | b'~' | b'.' | b'-' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')'
                        | b'*' | b'+' | b',' | b';' | b'=' => {}
                        _ => return None,
                    }
                    unescaped
                        .get_or_insert_default()
                        .push_str(&self.text[copied..at]);
                    copied = at + 1;
                    at += 2;
                }
                c if is_name_char(c) && (at > start || is_name_start(c)) => {
                    check |= c >= '\u{FFF0}'; // Not all of these may be in an IRI.
                    at += c.len_utf8();
                }
                _ => break,
            }
            end = at;
        }
        self.at = end;
        let local = match unescaped {
            None => Cow::Borrowed(&self.text[start..end]),
            // `oxttl` loses a part of the name.
            Some(_) if at == self.bytes.len() => return None,
            Some(mut name) => {
                name.push_str(&self.text[copied..end]);
                Cow::Owned(name)
            }
        };
        Some((local, check))
    }

    fn label(&mut self) -> Option<&'a str> {
        self.expect(b"_:")?;
        let start = self.at;
        let first = self.char_at(start)?;
        if !(is_name_start(first) || first == '_' || first.is_ascii_digit()) {
            return None;
        }
        self.at += first.len_utf8();
        while let Some(c) = self.char_at(self.at) {
            if c == '.' {
                if !self.char_at(self.at + 1).is_some_and(is_name_char) {
                    break;
                }
            } else if !is_name_char(c) {
                break;
            }
            self.at += c.len_utf8();
        }
        Some(&self.text[start..self.at])
    }

    // Literals

    /// A string, and whether it is in triple quotes.
    fn string(&mut self) -> Option<(Cow<'a, str>, bool)> {
        let quote = self.peek().filter(|byte| matches!(byte, b'"' | b'\''))?;
        let long = self.bytes[self.at..].starts_with(&[quote; 3]);
        self.at += if long { 3 } else { 1 };
        let mut value = Cow::Borrowed("");
        // The start of what is not in `value` yet, and where to look for its end.
        let (mut start, mut from) = (self.at, self.at);
        loop {
            let rest = self.bytes.get(from..)?;
            let end = from
                + if long {
                    memchr2(quote, b'\\', rest)?
                } else {
                    memchr3(quote, b'\\', b'\n', rest)?
                };
            let byte = self.bytes[end];
            if long && byte == quote && !self.bytes[end..].starts_with(&[quote; 3]) {
                from = end + 1;
                continue;
            }
            let part = &self.text[start..end];
            if !long && (byte == b'\n' || memchr(b'\r', part.as_bytes()).is_some()) {
                return None;
            }
            if value.is_empty() {
                value = Cow::Borrowed(part);
            } else {
                value.to_mut().push_str(part);
            }
            if byte == quote {
                self.at = end + if long { 3 } else { 1 };
                return Some((value, long));
            }
            let escape = self.bytes.get(end + 1)?;
            self.at = end + 2;
            value.to_mut().push(match escape {
                b't' => '\t',
                b'b' => '\u{8}',
                b'n' => '\n',
                b'r' => '\r',
                b'f' => '\u{C}',
                &c @ (b'"' | b'\'' | b'\\') => char::from(c),
                _ => {
                    self.at = end;
                    self.code_point()?
                }
            });
            start = self.at;
            from = start;
        }
    }

    /// `\uXXXX` or `\UXXXXXXXX`.
    fn code_point(&mut self) -> Option<char> {
        let length = match self.bytes.get(self.at + 1)? {
            b'u' => 4,
            b'U' => 8,
            _ => return None,
        };
        let start = self.at + 2;
        let mut code = 0;
        for &digit in self.bytes.get(start..start + length)? {
            code = code << 4 | char::from(digit).to_digit(16)?;
        }
        self.at = start + length;
        char::from_u32(code)
    }

    /// The literal with this `value`, after its closing quote.
    fn literal(&mut self, value: &str) -> Option<Id> {
        match self.peek()? {
            b'@' => {
                self.at += 1;
                let tag = self.language()?;
                let kind = if tag.contains("--") {
                    rdf::DIR_LANG_STRING
                } else {
                    rdf::LANG_STRING
                };
                Some(self.dict.intern_lit(value, kind.as_str(), Some(&tag)))
            }
            b'^' => {
                self.expect(b"^^")?;
                self.next()?;
                self.iri()?;
                if self.expanded == rdf::LANG_STRING.as_str()
                    || self.expanded == rdf::DIR_LANG_STRING.as_str()
                {
                    return None;
                }
                Some(self.dict.intern_lit(value, &self.expanded, None))
            }
            _ => Some(self.dict.intern_lit(value, xsd::STRING.as_str(), None)),
        }
    }

    /// The language tag at the cursor in the form of the host, with its direction.
    fn language(&mut self) -> Option<Cow<'a, str>> {
        let rest = &self.bytes[self.at..];
        let length = rest
            .iter()
            .position(|&byte| !(byte.is_ascii_alphanumeric() || byte == b'-'))?;
        let tag = &self.text[self.at..self.at + length];
        self.at += length;
        let language = match tag.split_once("--") {
            Some((language, "ltr" | "rtl")) if H::RDF_12 => language,
            Some(_) => return None,
            None => tag,
        };
        // Two or three letters are always fine.
        let short = matches!(language.len(), 2 | 3)
            && language.bytes().all(|byte| byte.is_ascii_alphabetic());
        if !short && Literal::new_language_tagged_literal("", language).is_err() {
            return None;
        }
        Some(self.host.language(tag))
    }

    fn number(&mut self) -> Option<Id> {
        let start = self.at;
        if matches!(self.peek()?, b'+' | b'-') {
            self.at += 1;
        }
        let mut digits = self.digits();
        let mut kind = xsd::INTEGER;
        let exponent = |byte: Option<&u8>| matches!(byte, Some(b'e' | b'E'));
        if self.peek() == Some(b'.') {
            let next = self.bytes.get(self.at + 1);
            // Any other dot ends the statement.
            if next.is_some_and(u8::is_ascii_digit) || exponent(next) {
                self.at += 1;
                digits += self.digits();
                kind = xsd::DECIMAL;
            }
        }
        if digits == 0 {
            return None;
        }
        if exponent(self.bytes.get(self.at)) {
            self.at += 1;
            if matches!(self.peek()?, b'+' | b'-') {
                self.at += 1;
            }
            if self.digits() == 0 {
                return None;
            }
            kind = xsd::DOUBLE;
        }
        let written = &self.text[start..self.at];
        Some(self.host.number(written, kind.as_str(), self.dict))
    }

    /// Skips digits and returns how many there were.
    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }
}

/// Puts the IRI of a name with a prefix into `expanded`.
fn expand(
    host: &impl Host,
    expanded: &mut String,
    namespace: &Namespace,
    local: &str,
    check: bool,
) -> Option<()> {
    expanded.clear();
    expanded.push_str(&namespace.iri);
    expanded.push_str(local);
    (!(check || namespace.open) || host.allows(expanded)).then_some(())
}

/// The ASCII bytes that can be in any name.
const SIMPLE: [bool; 256] = {
    let mut table = [false; 256];
    let mut byte = 0;
    while byte < 128 {
        let c = byte as u8;
        table[byte] = c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
        byte += 1;
    }
    table
};

/// `PN_CHARS_BASE` of the grammar.
fn is_name_start(c: char) -> bool {
    matches!(c,
        'A'..='Z' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
        | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}'
        | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// `PN_CHARS` of the grammar.
fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '0'..='9' | '_' | '-' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

#[cfg(test)]
mod host_tests;
#[cfg(all(test, feature = "native-ttl"))]
mod tests;
