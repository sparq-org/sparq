//! The fast reader of RDF/XML. It interns each term straight from the document, without the events
//! and terms that `oxrdfxml` builds on the way.
//!
//! # `oxrdfxml` has the last word
//!
//! It either reads a document exactly as the `oxrdfxml` in `vendor/` does or declines it, and then
//! the loader hands the document to `oxrdfxml`. So this reader needs no error messages, and it can
//! leave out what hardly any document contains. What it must never do is accept a document that
//! `oxrdfxml` refuses, or read it differently. The tests compare the two on random documents.
//!
//! IRIs are checked and resolved by [`oxiri`], as in `oxrdfxml`, and language tags by `oxrdf`. Nodes
//! without a name get the same random labels as there. Triples come in another order, so terms can
//! get other ids.
//!
//! # Limits
//!
//! A document can stand for far more text than it has: it names a namespace, a base, an entity or a
//! language once and uses it any number of times. This reader counts all of that text and declines
//! once it comes to more than [`expansion_limit`]. The rest of what it holds is a part of the
//! document. [`check_rdfxml`](crate::untrusted::rdfxml::check_rdfxml) then decides about such a
//! document.

use crate::dict::{Dict, Id};
use memchr::{memchr, memchr2, memchr3, memmem, memrchr2};
use oxiri::Iri;
use oxrdf::vocab::{rdf, xsd};
use oxrdf::{BlankNode, Literal};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_jsonld::rdf_text::expansion_limit;
use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(feature = "parallel")]
use std::collections::HashSet;

/// How deep elements may nest. Each level uses stack.
const MAX_NESTING: usize = 128;
/// The most attributes of one element, and the most namespaces in scope. Both are searched one by
/// one.
const MAX_NAMES: usize = 256;
/// The most entries in `Parser::known`, `elements` and `attributes`. Emptying a table takes as long as
/// it once was.
const MAX_KNOWN: usize = 4096;
/// The longest start of a document, up to its first element, that each part gets a copy of.
#[cfg(feature = "parallel")]
const MAX_START: usize = 1 << 16;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const ITS: &str = "http://www.w3.org/2005/11/its";

/// Adds the triples of an RDF/XML document to `rows` and its terms to `dict`. `None` leaves the
/// document to `oxrdfxml`, and both may then hold a part of it.
pub(crate) fn parse(
    document: &[u8],
    base: Option<&str>,
    dict: &mut Dict,
    rows: &mut Vec<[Id; 3]>,
) -> Option<()> {
    Parser::new(document, base, dict, rows)?.document()
}

/// The triples of a document in about as many `parts` as given, each with its own dictionary. `None`
/// if the document can't be divided or has to be left to `oxrdfxml`.
///
/// A part starts where an element in the root element seems to start. That is right if the part
/// before it, read from a place that is right, comes to just this place between two elements. If
/// not, the elements up to the next part are read again. A part that started at a wrong place could
/// run on to the end of the document, so none goes further than two parts beyond its own.
#[cfg(feature = "parallel")]
pub(crate) fn parse_parts(
    document: &[u8],
    base: Option<&str>,
    parts: usize,
) -> Option<crate::ChunkPartials> {
    use rayon::prelude::*;
    let (mut dict, mut rows) = (Dict::new(), Vec::new());
    let mut start = Parser::new(document, base, &mut dict, &mut rows)?;
    let scope = start.start()??;
    let starts = start.places(parts)?;
    let until = |part: usize| starts.get(part + 1).copied().unwrap_or(usize::MAX);
    let end = |part: usize| starts.get(part + 3).copied().unwrap_or(document.len());
    let first = &start;
    let read: Vec<_> = (0..starts.len())
        .into_par_iter()
        .map(|part| first.part(scope, starts[part], until(part), end(part), starts.len()))
        .collect();

    let (mut partials, mut ids) = (Vec::with_capacity(read.len()), Vec::new());
    let mut place = Some(starts[0]);
    for (part, read) in read.into_iter().enumerate() {
        // Nothing follows the end of the document.
        let Some(at) = place else { break };
        let read = match read {
            Some(read) if read.place.first == at => read,
            _ => first.part(scope, at, until(part), document.len(), starts.len())?,
        };
        place = read.place.next;
        ids.extend(read.ids.iter().map(|&id| read.dict.term(id)));
        partials.push((read.dict, read.rows));
    }
    let count = ids.len();
    let different: HashSet<_> = ids.into_iter().collect();
    (place.is_none() && different.len() == count).then_some(partials)
}

/// A part of a document.
#[cfg(feature = "parallel")]
struct Part {
    dict: Dict,
    rows: Vec<[Id; 3]>,
    ids: FxHashSet<Id>,
    place: Place,
}

/// What the name of an element means.
#[derive(Clone, Copy)]
enum Element {
    Description,
    Li,
    Root,
    /// Any other class or property.
    Term(Id),
}

/// What the name of an attribute means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attribute {
    About,
    Resource,
    NodeId,
    Id,
    Datatype,
    ParseType,
    Type,
    Language,
    Base,
    Version,
    Ignored,
    Property(Id),
}

#[derive(Clone)]
struct Namespace<'a> {
    prefix: &'a str,
    iri: String,
    /// Whether an IRI that starts with it still has to be checked.
    open: bool,
}

#[derive(Clone)]
struct Base {
    iri: Iri<String>,
    /// The IRI up to its fragment, and `#`.
    hash: String,
}

/// What an element passes on to those inside of it.
#[derive(Clone, Copy)]
struct Scope {
    /// How many bases there are. The last one counts.
    bases: usize,
    /// Where the language is in `Parser::languages`.
    language: usize,
}

/// The attributes of an element, except for those that are in its [`Scope`]. Properties are in
/// `Parser::properties`.
#[derive(Default, PartialEq)]
struct Attributes<'a> {
    about: Option<&'a str>,
    resource: Option<&'a str>,
    node_id: Option<&'a str>,
    id: Option<&'a str>,
    datatype: Option<&'a str>,
    parse_type: Option<&'a str>,
    kind: Option<&'a str>,
}

/// A start tag.
struct Tag<'a> {
    name: &'a str,
    empty: bool,
    /// How many namespaces there were before it.
    namespaces: usize,
}

/// What [`Parser::children`] read.
#[cfg_attr(not(feature = "parallel"), allow(dead_code))]
struct Place {
    /// Where the first element started, or the end tag if there was none.
    first: usize,
    /// Where the next element starts, unless this was the end of the document.
    next: Option<usize>,
}

struct Parser<'a, 'd> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    entities: HashMap<&'a str, &'a str>,
    namespaces: Vec<Namespace<'a>>,
    bases: Vec<Base>,
    /// What names mean with the namespaces in scope.
    elements: FxHashMap<&'a str, Element>,
    attributes: FxHashMap<&'a str, Attribute>,
    /// The attributes of the last start tag.
    tag: Vec<(&'a str, &'a str)>,
    properties: Vec<(Id, &'a str)>,
    /// IRIs that stay as they are and that a simple name may follow. They end with `/` or `#`.
    known: FxHashSet<Box<str>>,
    /// Language tags in lower case, and where each one is. The first is empty and means none.
    languages: Vec<String>,
    language_index: HashMap<&'a str, usize>,
    /// Every `rdf:ID`, resolved.
    ids: FxHashSet<Id>,
    /// The text that may still come from elsewhere in the document.
    left: usize,
    /// A buffer for IRIs.
    iri: String,
    /// The base IRI that the document was given.
    outer_base: Option<&'a str>,
    /// `<!DOCTYPE …>`, and the start tag of the root element after its `<`.
    doctype: &'a str,
    root: &'a str,
    root_name: &'a str,
    /// How many bytes [`Parser::hand_over`] may still pass on.
    handed_over: usize,
    dict: &'d mut Dict,
    rows: &'d mut Vec<[Id; 3]>,
}

impl<'a, 'd> Parser<'a, 'd> {
    fn new(
        document: &'a [u8],
        base: Option<&'a str>,
        dict: &'d mut Dict,
        rows: &'d mut Vec<[Id; 3]>,
    ) -> Option<Self> {
        let text = std::str::from_utf8(document).ok()?;
        let mut parser = Self {
            text,
            bytes: text.as_bytes(),
            at: 0,
            entities: HashMap::new(),
            namespaces: Vec::new(),
            bases: Vec::new(),
            elements: FxHashMap::default(),
            attributes: FxHashMap::default(),
            tag: Vec::new(),
            properties: Vec::new(),
            known: FxHashSet::default(),
            languages: vec![String::new()],
            language_index: HashMap::from([("", 0)]),
            ids: FxHashSet::default(),
            left: expansion_limit(document.len()),
            iri: String::new(),
            outer_base: base,
            doctype: "",
            root: "",
            root_name: "",
            handed_over: document.len() + (1 << 16),
            dict,
            rows,
        };
        if let Some(base) = base {
            parser.push_base(Iri::parse(base.to_owned()).ok()?)?;
        }
        Some(parser)
    }

    /// Counts text that comes from elsewhere in the document.
    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.left = self.left.checked_sub(bytes)?;
        Some(())
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, token: &[u8]) -> bool {
        let found = self.bytes[self.at..].starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn expect(&mut self, token: &[u8]) -> Option<()> {
        self.eat(token).then_some(())
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
    }

    /// Goes to the end of the next `token` and returns what is before it.
    fn until(&mut self, token: &[u8]) -> Option<&'a str> {
        let start = self.at;
        let length = memmem::find(&self.bytes[start..], token)?;
        self.at += length + token.len();
        Some(&self.text[start..start + length])
    }

    // The document

    fn document(&mut self) -> Option<()> {
        if let Some(scope) = self.start()? {
            self.children(scope, usize::MAX)?;
        }
        Some(())
    }

    /// Reads the start tag of `rdf:RDF` and all before it, and returns what it passes on. If the root
    /// element is a node, this reads the whole document.
    fn start(&mut self) -> Option<Option<Scope>> {
        self.eat("\u{feff}".as_bytes());
        self.declaration()?;
        while self.next_tag()? == b'!' {
            if !self.doctype.is_empty() {
                return None;
            }
            let start = self.at - 1;
            self.doctype()?;
            self.doctype = &self.text[start..self.at];
        }
        let scope = Scope {
            bases: self.bases.len(),
            language: 0,
        };
        let start = self.at;
        let tag = self.start_tag()?;
        if !matches!(self.element(tag.name)?, Element::Root) {
            self.at = start;
            self.namespaces.truncate(tag.namespaces);
            self.node(scope, 0)?;
            self.end()?;
            return Some(None);
        }
        let (attributes, scope) = self.read_attributes(scope)?;
        if attributes != Attributes::default() || !self.properties.is_empty() {
            return None;
        }
        if tag.empty {
            self.end()?;
            return Some(None);
        }
        (self.root, self.root_name) = (&self.text[start..self.at], tag.name);
        Some(Some(scope))
    }

    /// Reads the elements in the root element, up to the first one that starts at `until` or later.
    fn children(&mut self, scope: Scope, until: usize) -> Option<Place> {
        let mut first = None;
        loop {
            let next = self.next_tag()?;
            let at = self.at - 1;
            let first = *first.get_or_insert(at);
            if next == b'/' {
                self.end_tag(self.root_name)?;
                self.end()?;
                return Some(Place { first, next: None });
            }
            if at >= until {
                return Some(Place {
                    first,
                    next: Some(at),
                });
            }
            self.child(scope)?;
        }
    }

    /// Places where the elements in the root element may start, to divide the document at. The first
    /// one is right.
    #[cfg(feature = "parallel")]
    fn places(&mut self, parts: usize) -> Option<Vec<usize>> {
        self.next_tag()?;
        let start = self.at - 1;
        let namespaces = self.namespaces.iter().map(|namespace| namespace.iri.len());
        let bases = self.bases.iter().map(|base| base.iri.as_str().len());
        if start + namespaces.sum::<usize>() + bases.sum::<usize>() > MAX_START {
            return None;
        }
        // Most elements stand as the second one does: on lines that start in the same way.
        self.skip_element()?;
        let end = self.at;
        self.skip_space();
        let space = &self.text[end..self.at];
        self.next_tag()?;
        let pattern = match space.rfind('\n') {
            Some(line) => format!("{}<", &space[line..]),
            None => format!("<{}", self.name()?),
        };
        self.at = start;
        let pattern = memmem::Finder::new(&pattern);
        let step = (self.bytes.len() - start) / parts;
        let mut places = vec![start];
        for part in 1..parts {
            let from = start + part * step;
            let window = &self.bytes[from..from + step];
            let place = pattern.find_iter(window).find_map(|at| {
                let at = from + at + memchr(b'<', &window[at..])?;
                (self.bytes.get(at + 1) != Some(&b'/')).then_some(at)
            });
            places.extend(place);
        }
        (places.len() > 1).then_some(places)
    }

    /// Reads the elements that start between two places in the root element, one of `parts` parts,
    /// and looks at nothing from `end` on.
    #[cfg(feature = "parallel")]
    fn part(
        &self,
        scope: Scope,
        start: usize,
        until: usize,
        end: usize,
        parts: usize,
    ) -> Option<Part> {
        let (mut dict, mut rows) = (Dict::new(), Vec::new());
        let mut parser = Parser {
            text: &self.text[..end],
            bytes: &self.bytes[..end],
            at: start,
            entities: self.entities.clone(),
            namespaces: self.namespaces.clone(),
            bases: self.bases.clone(),
            elements: FxHashMap::default(),
            attributes: FxHashMap::default(),
            tag: Vec::new(),
            properties: Vec::new(),
            known: FxHashSet::default(),
            languages: self.languages.clone(),
            language_index: self.language_index.clone(),
            ids: FxHashSet::default(),
            left: self.left / parts,
            iri: String::new(),
            outer_base: self.outer_base,
            doctype: self.doctype,
            root: self.root,
            root_name: self.root_name,
            handed_over: self.handed_over / parts,
            dict: &mut dict,
            rows: &mut rows,
        };
        let place = parser.children(scope, until)?;
        if place.next.is_none() && end < self.bytes.len() {
            return None;
        }
        let ids = parser.ids;
        Some(Part {
            dict,
            rows,
            ids,
            place,
        })
    }

    /// Reads the element of a node that is directly in the root element, after its `<`.
    fn child(&mut self, scope: Scope) -> Option<()> {
        let (start, rows, namespaces) = (self.at, self.rows.len(), self.namespaces.len());
        if self.node(scope, 0).is_some() {
            return Some(());
        }
        self.at = start;
        self.rows.truncate(rows);
        self.namespaces.truncate(namespaces);
        self.forget_names();
        self.bases.truncate(scope.bases);
        self.hand_over()
    }

    /// Leaves one element in the root element to `oxrdfxml`, which reads it as a document with the
    /// same start.
    fn hand_over(&mut self) -> Option<()> {
        let start = self.at - 1;
        self.skip_element()?;
        let (root, element) = (self.root, &self.text[start..self.at]);
        // `oxrdfxml` has to see every `rdf:ID` to know that no two are the same.
        if has_id(element) {
            return None;
        }
        let document = format!("{}<{root}{element}</{}>", self.doctype, self.root_name);
        self.handed_over = self.handed_over.checked_sub(document.len())?;
        for triple in crate::rdfxml_triples(document.as_bytes(), self.outer_base).ok()? {
            let triple = triple.ok()?;
            let subject = self.dict.intern(&crate::subject_term(&triple.subject));
            let predicate = self.dict.intern_iri(triple.predicate.as_str());
            let object = self.dict.intern(&triple.object);
            self.rows.push([subject, predicate, object]);
        }
        Some(())
    }

    /// Goes to the end of an element, from after its `<`.
    fn skip_element(&mut self) -> Option<()> {
        let mut depth = 0_usize;
        loop {
            if self.eat(b"![CDATA[") {
                self.until(b"]]>")?;
            } else if self.eat(b"!--") {
                self.until(b"-->")?;
            } else if self.eat(b"?") {
                self.until(b"?>")?;
            } else if self.eat(b"/") {
                self.until(b">")?;
                depth = depth.checked_sub(1)?;
            } else {
                depth += 1;
                loop {
                    self.at += memchr3(b'>', b'"', b'\'', &self.bytes[self.at..])?;
                    if self.eat(b">") {
                        break;
                    }
                    self.quoted()?;
                }
                if self.bytes[self.at - 2] == b'/' {
                    depth -= 1;
                }
            }
            if depth == 0 {
                return Some(());
            }
            self.at += memchr(b'<', &self.bytes[self.at..])? + 1;
        }
    }

    /// Nothing but white space, comments and processing instructions until the end.
    fn end(&mut self) -> Option<()> {
        loop {
            self.skip_space();
            if self.at == self.bytes.len() {
                return Some(());
            }
            self.expect(b"<")?;
            self.comment_or_instruction()?;
        }
    }

    /// Whether what comes after `<?` is an XML declaration.
    fn is_declaration(&self) -> bool {
        let name = self.bytes[self.at..].strip_prefix(b"xml");
        name.and_then(|after| after.first())
            .is_some_and(|&after| is_space(after) || after == b'?')
    }

    /// `<?xml version="1.0" encoding="UTF-8"?>`
    fn declaration(&mut self) -> Option<()> {
        let start = self.at;
        if !self.eat(b"<?") || !self.is_declaration() {
            self.at = start;
            return Some(());
        }
        self.at += b"xml".len();
        loop {
            self.skip_space();
            if self.eat(b"?>") {
                return Some(());
            }
            let (name, value) = self.attribute()?;
            match (name, value) {
                ("version", "1.0" | "1.1") | ("standalone", "yes" | "no") => {}
                ("encoding", value) if value.eq_ignore_ascii_case("utf-8") => {}
                _ => return None,
            }
        }
    }

    /// `<!DOCTYPE rdf:RDF [ <!ENTITY name "value"> ]>`, after the `<`.
    fn doctype(&mut self) -> Option<()> {
        self.expect(b"!DOCTYPE")?;
        self.peek().filter(|&byte| is_space(byte))?;
        self.skip_space();
        self.name()?;
        self.skip_space();
        if self.eat(b"[") {
            loop {
                self.skip_space();
                if self.eat(b"]") {
                    break;
                }
                self.expect(b"<!ENTITY")?;
                self.peek().filter(|&byte| is_space(byte))?;
                self.skip_space();
                let name = self.name()?;
                self.peek().filter(|&byte| is_space(byte))?;
                self.skip_space();
                let value = self.quoted()?;
                self.skip_space();
                self.expect(b">")?;
                if value
                    .bytes()
                    .any(|byte| matches!(byte, b'&' | b'%' | b'<' | b'>' | b'\n' | b'\r' | b'\t'))
                    || predefined(name).is_some()
                {
                    return None;
                }
                self.entities.entry(name).or_insert(value);
            }
            self.skip_space();
        }
        self.expect(b">")
    }

    /// Goes to the next tag, which only white space, comments and processing instructions may
    /// precede, and returns the first byte after its `<`.
    fn next_tag(&mut self) -> Option<u8> {
        loop {
            self.skip_space();
            self.expect(b"<")?;
            match self.peek()? {
                b'!' if self.bytes[self.at..].starts_with(b"!--") => {}
                b'?' => {}
                byte => return Some(byte),
            }
            self.comment_or_instruction()?;
        }
    }

    /// What starts with `<!--` or `<?`, after the `<`.
    fn comment_or_instruction(&mut self) -> Option<()> {
        if self.eat(b"!--") {
            // `<!-->` ends at another place for each parser.
            if matches!(self.peek()?, b'>' | b'-') {
                return None;
            }
            self.until(b"-->")?;
        } else {
            self.expect(b"?")?;
            // The declaration belongs to the start, and `<?>` doesn't end here for each parser.
            if self.is_declaration() || matches!(self.peek()?, b'>' | b'?') {
                return None;
            }
            self.until(b"?>")?;
        }
        Some(())
    }

    // Tags

    /// A name that starts with an ASCII character.
    fn name(&mut self) -> Option<&'a str> {
        let start = self.at;
        if !matches!(self.peek()?, b'a'..=b'z' | b'A'..=b'Z' | b'_') {
            return None;
        }
        while NAME[usize::from(*self.bytes.get(self.at)?)] {
            self.at += 1;
        }
        Some(&self.text[start..self.at])
    }

    /// What is between two quotes.
    fn quoted(&mut self) -> Option<&'a str> {
        let quote = self.peek().filter(|byte| matches!(byte, b'"' | b'\''))?;
        let start = self.at + 1;
        let end = start + memchr(quote, &self.bytes[start..])?;
        self.at = end + 1;
        Some(&self.text[start..end])
    }

    fn attribute(&mut self) -> Option<(&'a str, &'a str)> {
        let name = self.name()?;
        self.skip_space();
        self.expect(b"=")?;
        self.skip_space();
        let value = self.quoted()?;
        // Another attribute can't follow without a space.
        let next = self.peek()?;
        (is_space(next) || matches!(next, b'/' | b'>' | b'?')).then_some((name, value))
    }

    /// Reads a start tag after its `<`, with its namespaces.
    fn start_tag(&mut self) -> Option<Tag<'a>> {
        let name = self.name()?;
        let namespaces = self.namespaces.len();
        self.tag.clear();
        let empty = loop {
            match self.peek()? {
                b'>' => {
                    self.at += 1;
                    break false;
                }
                b'/' => {
                    self.expect(b"/>")?;
                    break true;
                }
                byte if is_space(byte) => self.skip_space(),
                _ => {
                    let (name, value) = self.attribute()?;
                    if self.tag.len() == MAX_NAMES
                        || self.tag.iter().any(|&(other, _)| other == name)
                    {
                        return None;
                    }
                    self.tag.push((name, value));
                    if let Some(prefix) = name.strip_prefix("xmlns") {
                        self.declare(prefix, value)?;
                    }
                }
            }
        };
        Some(Tag {
            name,
            empty,
            namespaces,
        })
    }

    /// `</name>`, after the `<`.
    fn end_tag(&mut self, name: &str) -> Option<()> {
        self.expect(b"/")?;
        self.expect(name.as_bytes())?;
        self.skip_space();
        self.expect(b">")
    }

    /// Ends the element of `tag`, whose end tag comes next unless it is empty.
    fn close(&mut self, tag: &Tag<'a>, scope: Scope) -> Option<()> {
        if !tag.empty {
            self.end_tag(tag.name)?;
        }
        if self.namespaces.len() > tag.namespaces {
            self.namespaces.truncate(tag.namespaces);
            self.forget_names();
        }
        self.bases.truncate(scope.bases);
        Some(())
    }

    fn forget_names(&mut self) {
        self.elements.clear();
        self.attributes.clear();
    }

    // Names

    /// Adds the namespace of an attribute that is `xmlns` and then `prefix`.
    fn declare(&mut self, prefix: &'a str, value: &'a str) -> Option<()> {
        let prefix = match prefix.strip_prefix(':') {
            Some("" | "xml" | "xmlns") => return None,
            Some(prefix) => prefix,
            None if prefix.is_empty() => "",
            None => return None,
        };
        if self.namespaces.len() == MAX_NAMES {
            return None;
        }
        if value.bytes().any(is_space) {
            return None;
        }
        let iri = self.unescape(value)?.into_owned();
        // `oxrdfxml` puts names together before it compares them.
        if iri.is_empty() || iri == XML || (iri.starts_with(RDF) && iri != RDF) {
            return None;
        }
        // A name after `http://example.org` belongs to the host.
        let open = Iri::parse(iri.as_str()).map_or(true, |iri| iri.path().is_empty());
        self.charge(iri.len())?;
        self.namespaces.push(Namespace { prefix, iri, open });
        self.forget_names();
        Some(())
    }

    /// The namespace of a name and its other part.
    fn split<'n>(&self, name: &'n str) -> Option<(&Namespace<'a>, &'n str)> {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        let namespace = self.namespaces.iter().rev().find(|n| n.prefix == prefix)?;
        (!local.is_empty() && !local.contains(':')).then_some((namespace, local))
    }

    /// The IRI of a name.
    fn expand(&mut self, name: &str) -> Option<Id> {
        let (namespace, local) = self.split(name)?;
        let (length, open) = (namespace.iri.len(), namespace.open);
        let mut iri = String::with_capacity(length + local.len());
        iri.push_str(&namespace.iri);
        iri.push_str(local);
        self.charge(length)?;
        if open || !local.is_ascii() {
            Iri::parse(iri.as_str()).ok()?;
        }
        Some(self.dict.intern_iri(&iri))
    }

    fn element(&mut self, name: &'a str) -> Option<Element> {
        if let Some(&element) = self.elements.get(name) {
            return Some(element);
        }
        let (namespace, local) = self.split(name)?;
        let element = match local {
            _ if namespace.iri != RDF => Element::Term(self.expand(name)?),
            "Description" => Element::Description,
            "li" => Element::Li,
            "RDF" => Element::Root,
            "about" | "aboutEach" | "aboutEachPrefix" | "bagID" | "datatype" | "ID" | "nodeID"
            | "parseType" | "resource" => return None,
            _ => Element::Term(self.expand(name)?),
        };
        if self.elements.len() < MAX_KNOWN {
            self.elements.insert(name, element);
        }
        Some(element)
    }

    fn attribute_name(&mut self, name: &'a str) -> Option<Attribute> {
        if let Some(&attribute) = self.attributes.get(name) {
            return Some(attribute);
        }
        let attribute = if let Some(local) = name.strip_prefix("xml") {
            match local {
                ":lang" => Attribute::Language,
                ":base" => Attribute::Base,
                "ns" => Attribute::Ignored,
                _ if local.starts_with(':') || local.starts_with("ns:") => Attribute::Ignored,
                _ => return None,
            }
        } else if name.contains(':') {
            let (namespace, local) = self.split(name)?;
            match local {
                _ if namespace.iri == ITS => return None,
                _ if namespace.iri != RDF => Attribute::Property(self.expand(name)?),
                "about" => Attribute::About,
                "resource" => Attribute::Resource,
                "nodeID" => Attribute::NodeId,
                "ID" => Attribute::Id,
                "datatype" => Attribute::Datatype,
                "parseType" => Attribute::ParseType,
                "type" => Attribute::Type,
                "version" => Attribute::Version,
                "annotation" | "annotationNodeID" | "aboutEach" | "aboutEachPrefix" | "bagID"
                | "Description" | "li" | "RDF" => return None,
                _ => Attribute::Property(self.expand(name)?),
            }
        } else {
            match name {
                "about" => Attribute::About,
                "resource" => Attribute::Resource,
                "ID" => Attribute::Id,
                "parseType" => Attribute::ParseType,
                "type" => Attribute::Type,
                "version" => Attribute::Version,
                _ => return None,
            }
        };
        if self.attributes.len() < MAX_KNOWN {
            self.attributes.insert(name, attribute);
        }
        Some(attribute)
    }

    /// Sorts the attributes of the last start tag, which is inside of `scope`.
    fn read_attributes(&mut self, mut scope: Scope) -> Option<(Attributes<'a>, Scope)> {
        let mut attributes = Attributes::default();
        self.properties.clear();
        for index in 0..self.tag.len() {
            let (name, value) = self.tag[index];
            let slot = match self.attribute_name(name)? {
                Attribute::About => &mut attributes.about,
                Attribute::Resource => &mut attributes.resource,
                Attribute::NodeId => &mut attributes.node_id,
                Attribute::Id => &mut attributes.id,
                Attribute::Datatype => &mut attributes.datatype,
                Attribute::ParseType => &mut attributes.parse_type,
                Attribute::Type => &mut attributes.kind,
                Attribute::Language => {
                    scope.language = self.language(value)?;
                    continue;
                }
                Attribute::Base => {
                    self.base(value)?;
                    scope.bases = self.bases.len();
                    continue;
                }
                Attribute::Version => {
                    // The forms that need a certain version are left to `oxrdfxml`.
                    if !matches!(value, "1.1" | "1.2" | "1.2-basic") {
                        return None;
                    }
                    continue;
                }
                Attribute::Ignored => continue,
                Attribute::Property(property) => {
                    self.properties.push((property, value));
                    continue;
                }
            };
            if slot.replace(value).is_some() {
                return None;
            }
        }
        Some((attributes, scope))
    }

    fn language(&mut self, tag: &'a str) -> Option<usize> {
        if let Some(&index) = self.language_index.get(tag) {
            return Some(index);
        }
        let language = tag.to_ascii_lowercase();
        Literal::new_language_tagged_literal("", language.as_str()).ok()?;
        self.languages.push(language);
        self.language_index.insert(tag, self.languages.len() - 1);
        Some(self.languages.len() - 1)
    }

    fn base(&mut self, value: &'a str) -> Option<()> {
        let value = self.unescape(value)?.into_owned();
        self.push_base(match self.bases.last() {
            Some(outer) => outer.iri.resolve(&value).ok()?,
            None => Iri::parse(value).ok()?,
        })
    }

    fn push_base(&mut self, iri: Iri<String>) -> Option<()> {
        self.charge(iri.as_str().len())?;
        let hash = iri.as_str().split('#').next()?.to_owned() + "#";
        self.bases.push(Base { iri, hash });
        Some(())
    }

    // Elements

    /// Reads the element of a node after its `<`, and returns the node.
    fn node(&mut self, outer: Scope, depth: usize) -> Option<Id> {
        let tag = self.start_tag()?;
        let class = match self.element(tag.name)? {
            Element::Description => None,
            Element::Term(class) => Some(class),
            Element::Li | Element::Root => return None,
        };
        let (attributes, scope) = self.read_attributes(outer)?;
        let Attributes {
            about,
            resource: None,
            node_id,
            id,
            datatype: None,
            parse_type: None,
            kind,
        } = attributes
        else {
            return None;
        };
        let node = match (about, node_id, id) {
            (Some(iri), None, None) => self.iri_attribute(iri)?,
            (None, Some(label), None) => self.label(label)?,
            (None, None, Some(id)) => self.id(id)?,
            (None, None, None) => self.anonymous(),
            _ => return None,
        };
        self.property_attributes(node, kind, scope)?;
        if let Some(class) = class {
            let predicate = self.dict.intern_iri(rdf::TYPE.as_str());
            self.rows.push([node, predicate, class]);
        }
        if !tag.empty {
            self.property_elements(node, scope, depth)?;
        }
        self.close(&tag, outer)?;
        Some(node)
    }

    fn property_attributes(&mut self, node: Id, kind: Option<&'a str>, scope: Scope) -> Option<()> {
        for index in 0..self.properties.len() {
            let (property, value) = self.properties[index];
            let value = self.unescape(value)?;
            let value = self.literal(&value, None, scope)?;
            self.rows.push([node, property, value]);
        }
        if let Some(kind) = kind {
            let kind = self.iri_attribute(kind)?;
            let predicate = self.dict.intern_iri(rdf::TYPE.as_str());
            self.rows.push([node, predicate, kind]);
        }
        Some(())
    }

    /// The elements inside of a node, up to its end tag.
    fn property_elements(&mut self, node: Id, scope: Scope, depth: usize) -> Option<()> {
        // Every way to nest elements comes through here.
        if depth >= MAX_NESTING {
            return None;
        }
        let mut items = 0;
        while self.next_tag()? != b'/' {
            self.property(node, &mut items, scope, depth)?;
        }
        Some(())
    }

    /// Reads the element of a property after its `<`. `items` counts the `rdf:li` before it.
    fn property(&mut self, subject: Id, items: &mut u64, outer: Scope, depth: usize) -> Option<()> {
        let tag = self.start_tag()?;
        let predicate = match self.element(tag.name)? {
            Element::Term(property) => property,
            Element::Li => {
                *items += 1;
                self.dict.intern_iri(&format!("{RDF}_{items}"))
            }
            Element::Description | Element::Root => return None,
        };
        let (attributes, scope) = self.read_attributes(outer)?;
        let Attributes {
            about: None,
            resource,
            node_id,
            id,
            datatype,
            parse_type,
            kind,
        } = attributes
        else {
            return None;
        };
        let id = match id {
            Some(id) => Some(self.id(id)?),
            None => None,
        };
        let is_node = kind.is_some() || !self.properties.is_empty();
        let object = if let Some(parse_type) = parse_type {
            if resource.is_some() || node_id.is_some() || datatype.is_some() || is_node {
                return None;
            }
            match parse_type {
                "Resource" => {
                    let node = self.anonymous();
                    if !tag.empty {
                        self.property_elements(node, scope, depth + 1)?;
                    }
                    node
                }
                "Collection" => self.collection(&tag, scope, depth)?,
                _ => return None,
            }
        } else if resource.is_some() || node_id.is_some() || is_node {
            let node = match (resource, node_id) {
                _ if datatype.is_some() => return None,
                (Some(iri), None) => self.iri_attribute(iri)?,
                (None, Some(label)) => self.label(label)?,
                (None, None) => self.anonymous(),
                _ => return None,
            };
            self.property_attributes(node, kind, scope)?;
            if !tag.empty {
                self.next_tag()?;
            }
            node
        } else if tag.empty {
            self.literal("", datatype, scope)?
        } else {
            self.text_or_node(datatype, scope, depth)?
        };
        self.close(&tag, outer)?;
        self.rows.push([subject, predicate, object]);
        if let Some(id) = id {
            for (term, value) in [
                (rdf::TYPE, None),
                (rdf::SUBJECT, Some(subject)),
                (rdf::PREDICATE, Some(predicate)),
                (rdf::OBJECT, Some(object)),
            ] {
                let term = self.dict.intern_iri(term.as_str());
                let value = value.unwrap_or_else(|| self.dict.intern_iri(rdf::STATEMENT.as_str()));
                self.rows.push([id, term, value]);
            }
        }
        Some(())
    }

    /// The nodes inside of an element with `rdf:parseType="Collection"`.
    fn collection(&mut self, tag: &Tag<'a>, scope: Scope, depth: usize) -> Option<Id> {
        let nil = self.dict.intern_iri(rdf::NIL.as_str());
        if tag.empty || self.next_tag()? == b'/' {
            return Some(nil);
        }
        let first = self.dict.intern_iri(rdf::FIRST.as_str());
        let rest = self.dict.intern_iri(rdf::REST.as_str());
        let head = self.anonymous();
        let mut cell = head;
        loop {
            let node = self.node(scope, depth + 1)?;
            self.rows.push([cell, first, node]);
            if self.next_tag()? == b'/' {
                self.rows.push([cell, rest, nil]);
                return Some(head);
            }
            let next = self.anonymous();
            self.rows.push([cell, rest, next]);
            cell = next;
        }
    }

    /// What is inside of a property without attributes that say it: one node, or else text.
    fn text_or_node(
        &mut self,
        datatype: Option<&'a str>,
        scope: Scope,
        depth: usize,
    ) -> Option<Id> {
        // Comments divide a text.
        let mut text = Cow::Borrowed("");
        loop {
            let start = self.at;
            self.at += memchr(b'<', &self.bytes[start..])?;
            let part = &self.text[start..self.at];
            let part = if memchr2(b'&', b'\r', part.as_bytes()).is_some() {
                Cow::Owned(self.unescape_text(part)?)
            } else {
                Cow::Borrowed(part)
            };
            if text.is_empty() {
                text = part;
            } else {
                text.to_mut().push_str(&part);
            }
            self.at += 1;
            match self.peek()? {
                b'/' => return self.literal(&text, datatype, scope),
                b'!' if self.eat(b"![CDATA[") => {
                    let part = self.until(b"]]>")?;
                    if memchr(b'\r', part.as_bytes()).is_some() {
                        return None;
                    }
                    text.to_mut().push_str(part);
                }
                b'!' | b'?' => self.comment_or_instruction()?,
                _ => break,
            }
        }
        if datatype.is_some() || !text.bytes().all(is_space) {
            return None;
        }
        let node = self.node(scope, depth + 1)?;
        (self.next_tag()? == b'/').then_some(node)
    }

    // Terms

    fn anonymous(&mut self) -> Id {
        self.dict.intern_blank(BlankNode::default().as_str())
    }

    /// The node of an `rdf:nodeID`.
    fn label(&mut self, label: &str) -> Option<Id> {
        is_simple_name(label).then(|| self.dict.intern_blank(label))
    }

    /// The IRI of an `rdf:ID`, which a document can use once.
    fn id(&mut self, id: &str) -> Option<Id> {
        let id = is_simple_name(id).then(|| self.fragment(id))??;
        self.ids.insert(id).then_some(id)
    }

    fn literal(&mut self, value: &str, datatype: Option<&'a str>, scope: Scope) -> Option<Id> {
        if let Some(datatype) = datatype {
            let datatype = self.unescape(datatype)?;
            if self.split_known(&datatype).is_some() {
                return self.typed(value, &datatype);
            }
            let mut iri = std::mem::take(&mut self.iri);
            self.resolve(&datatype, &mut iri)?;
            let id = self.typed(value, &iri);
            self.iri = iri;
            id
        } else if scope.language == 0 {
            Some(self.dict.intern_lit(value, xsd::STRING.as_str(), None))
        } else {
            let language = &self.languages[scope.language];
            self.left = self.left.checked_sub(language.len())?;
            Some(
                self.dict
                    .intern_lit(value, rdf::LANG_STRING.as_str(), Some(language)),
            )
        }
    }

    fn typed(&mut self, value: &str, datatype: &str) -> Option<Id> {
        // These need a language.
        if datatype == rdf::LANG_STRING.as_str() || datatype == rdf::DIR_LANG_STRING.as_str() {
            return None;
        }
        Some(self.dict.intern_lit(value, datatype, None))
    }

    /// The IRI in an attribute.
    fn iri_attribute(&mut self, value: &'a str) -> Option<Id> {
        let value = self.unescape(value)?;
        if let Some((namespace, name)) = self.split_known(&value) {
            return Some(self.dict.intern_iri_parts(namespace, name));
        }
        if let Some(name) = value.strip_prefix('#').filter(|name| is_simple(name)) {
            return self.fragment(name);
        }
        let mut iri = std::mem::take(&mut self.iri);
        self.resolve(&value, &mut iri)?;
        let id = self.dict.intern_iri(&iri);
        self.iri = iri;
        Some(id)
    }

    /// The IRI of a simple `name` in the base.
    fn fragment(&mut self, name: &str) -> Option<Id> {
        let base = self.bases.last()?;
        self.left = self.left.checked_sub(base.hash.len())?;
        Some(self.dict.intern_iri_parts(&base.hash, name))
    }

    /// Splits an IRI that is in order and stays as it is with any base, where the dictionary splits
    /// it. Only a few forms are recognised.
    fn split_known<'i>(&mut self, iri: &'i str) -> Option<(&'i str, &'i str)> {
        let cut = memrchr2(b'/', b'#', iri.as_bytes())?;
        let (namespace, name) = iri.split_at(cut + 1);
        if !is_simple(name) || name.starts_with('.') {
            return None;
        }
        if !self.known.contains(namespace) {
            let known = Iri::parse(namespace).is_ok_and(|iri| !iri.path().is_empty());
            if !known || namespace.contains("/.") {
                return None;
            }
            if self.known.len() < MAX_KNOWN {
                self.known.insert(namespace.into());
            }
        }
        Some((namespace, name))
    }

    /// Checks an IRI and puts it into `target`, resolved.
    fn resolve(&mut self, iri: &str, target: &mut String) -> Option<()> {
        target.clear();
        match self.bases.last() {
            Some(base) => {
                base.iri.resolve_into(iri, target).ok()?;
                self.charge(target.len().saturating_sub(iri.len()))
            }
            None => {
                Iri::parse(iri).ok()?;
                target.push_str(iri);
                Some(())
            }
        }
    }

    // Text

    /// The value of an attribute.
    fn unescape(&mut self, value: &'a str) -> Option<Cow<'a, str>> {
        if !value
            .bytes()
            .any(|byte| matches!(byte, b'&' | b'<' | b'\n' | b'\r' | b'\t'))
        {
            return Some(Cow::Borrowed(value));
        }
        if value.contains('<') {
            return None;
        }
        let spaces = value.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ");
        self.replace_references(&spaces).map(Cow::Owned)
    }

    fn unescape_text(&mut self, text: &str) -> Option<String> {
        if text.contains('\r') {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            self.replace_references(&text)
        } else {
            self.replace_references(text)
        }
    }

    fn replace_references(&mut self, text: &str) -> Option<String> {
        let mut result = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = memchr(b'&', rest.as_bytes()) {
            result.push_str(&rest[..start]);
            rest = &rest[start + 1..];
            let end = memchr(b';', rest.as_bytes())?;
            let name = &rest[..end];
            rest = &rest[end + 1..];
            if let Some(code) = name.strip_prefix('#') {
                let (digits, radix) = match code.strip_prefix('x') {
                    Some(digits) => (digits, 16),
                    None => (code, 10),
                };
                if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
                    return None;
                }
                let code = u32::from_str_radix(digits, radix)
                    .ok()
                    .filter(|&code| code != 0)?;
                result.push(char::from_u32(code)?);
            } else if let Some(text) = predefined(name) {
                result.push_str(text);
            } else {
                let text = self.entities.get(name)?;
                self.left = self.left.checked_sub(text.len())?;
                result.push_str(text);
            }
        }
        result.push_str(rest);
        Some(result)
    }
}

/// Whether `element` may have an `rdf:ID`.
fn has_id(element: &str) -> bool {
    element.match_indices("ID").any(|(at, _)| {
        element[..at].ends_with([':', ' ', '\t', '\r', '\n', '"', '\''])
            && element[at + 2..]
                .trim_start_matches([' ', '\t', '\r', '\n'])
                .starts_with('=')
    })
}

/// The entities that every XML document has.
fn predefined(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => return None,
    })
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// Whether `text` has only ASCII characters that can be in a name, but no colon.
fn is_simple(text: &str) -> bool {
    text.bytes().all(|byte| SIMPLE[usize::from(byte)])
}

/// Whether `name` is an XML name of ASCII characters without a colon.
fn is_simple_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && is_simple(name)
}

/// The ASCII bytes that can be in a name without a colon.
const SIMPLE: [bool; 256] = {
    let mut table = [false; 256];
    let mut byte = 0;
    while byte < 128 {
        let c = byte as u8;
        table[byte] = c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.');
        byte += 1;
    }
    table
};

/// The bytes that can be in the name of an element or attribute. IRIs with others than the ASCII ones
/// are checked.
const NAME: [bool; 256] = {
    let mut table = SIMPLE;
    table[b':' as usize] = true;
    let mut byte = 128;
    while byte < 256 {
        table[byte] = true;
        byte += 1;
    }
    table
};

#[cfg(test)]
mod tests;
