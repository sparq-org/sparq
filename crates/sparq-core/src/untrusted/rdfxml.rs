//! Bounds on what `oxrdfxml` holds while it reads an RDF/XML document, checked before it does.
//!
//! `oxrdfxml` expands every `<!ENTITY>` a document defines, with no limit on the result. A few
//! hundred bytes of nested definitions, or one long entity referenced many times, expand to
//! gigabytes and abort the process. The request-body cap does not help, because it counts the bytes
//! sent. [`check_rdfxml`] works out how much text entities would add to the parser's output, without
//! producing any of it, and refuses a document that is out of proportion to its size.
//!
//! Entities aside, the parser yields a triple as soon as it can, so a caller can bound the output as
//! it arrives with a [`TextBudget`](sparq_jsonld::rdf_text::TextBudget). What the parser gathers
//! before it yields has to be bounded here: the terms of open elements, collections and triple terms,
//! the namespaces that an XML literal repeats, and every `rdf:ID`. Triple terms may nest only so far,
//! because dropping one recurses. The parser also compares each attribute with the others of its tag,
//! and each name with the namespaces in scope, so those are bounded too.
//!
//! The check reads the document with the tokenizer `oxrdfxml` itself uses, at the same version, so
//! the two agree about where tags, text and the DOCTYPE begin and end.

use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use sparq_jsonld::rdf_text::{expansion_limit, EXPANDS_TOO_FAR, NESTS_TOO_DEEPLY};
use std::collections::HashMap;

/// The deepest that `rdf:parseType="Triple"` may nest.
const MAX_TRIPLE_TERM_NESTING: usize = 128;

/// The deepest that elements may nest. The parser searches all the open ones to resolve each name.
const MAX_ELEMENT_NESTING: usize = 2048;

/// The most attributes on one tag, and the most namespace declarations in scope.
const MAX_NAMES: usize = 1000;
/// Comparisons of names that the parser may make per byte of input, and for any document.
const COMPARISONS_PER_BYTE: u64 = 256;
const COMPARISONS_FLOOR: u64 = 1 << 26;

/// Text that entities may add per byte of input.
const EXPANSION_PER_INPUT_BYTE: u64 = 32;
/// Text that entities may add whatever the input size, so that small documents are not held to the
/// ratio.
const EXPANSION_FLOOR: u64 = 1 << 20;

/// Copies of one element's text: its triple, and one more each for `rdf:ID`, `rdf:annotation` and
/// `rdf:annotationNodeID`, which restate the triple.
const TEXT_COPIES: u64 = 4;
/// Terms that one element or attribute name puts in the output, each of which can repeat a value
/// in scope: a namespace, base, language or subject.
const TERMS_PER_NAME: u64 = 4;
/// The most bytes one character is written as later: `&apos;` in an XML literal, or `\u0001` when
/// the server writes N-Triples.
const LONGEST_ESCAPE: u64 = 6;

/// The error for a document whose entities expand too far. It quotes nothing from the document.
pub const EXPANSION_LIMIT_EXCEEDED: &str = "RDF/XML entities expand to too much text for the size of the document";

/// The error for a document whose elements nest too deeply.
pub const ELEMENTS_TOO_DEEP: &str = "the RDF/XML document nests elements more than 2048 deep";

/// The error for a document with too many attributes or namespaces.
pub const TOO_MANY_NAMES: &str = "the RDF/XML document has too many attributes on an element or namespace declarations in scope";

/// Refuses an RDF/XML document whose entities would add far more text than the document contains, or
/// that would make the parser gather far more before it yields a triple. Relative IRIs resolve against
/// a base of `base_length` bytes. No element may have more than 1000 attributes, or more than 1000
/// namespace declarations in scope.
///
/// Call it on untrusted RDF/XML before handing the bytes to `oxrdfxml`. It runs in time linear in
/// `bytes`. `Ok(())` says nothing about whether the document is well formed.
///
/// # Errors
///
/// [`EXPANSION_LIMIT_EXCEEDED`], [`EXPANDS_TOO_FAR`], [`NESTS_TOO_DEEPLY`], [`ELEMENTS_TOO_DEEP`]
/// or [`TOO_MANY_NAMES`].
pub fn check_rdfxml(bytes: &[u8], base_length: usize) -> Result<(), &'static str> {
    let limit = (bytes.len() as u64).saturating_mul(EXPANSION_PER_INPUT_BYTE).saturating_add(EXPANSION_FLOOR);
    if added_text(bytes, base_length)? > limit {
        return Err(EXPANSION_LIMIT_EXCEEDED);
    }
    Ok(())
}

/// Estimates the text that entities add to the parser's output, to within a small factor.
///
/// Stops at the first error, where the parser stops too. What the parser expanded before the error
/// still counts. Fails if what the parser gathers passes a limit of its own.
fn added_text(bytes: &[u8], base_length: usize) -> Result<u64, &'static str> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().expand_empty_elements = true;
    let mut entities = Entities::default();
    // Per open element: the most that entities add to any one value in scope. Later names and
    // triples inside the element can repeat that value.
    let mut in_scope: Vec<u64> = Vec::new();
    let mut gathered = Gathered {
        limit: expansion_limit(bytes.len()) as u64,
        base: base_length as u64,
        total: 0,
        comparisons: (bytes.len() as u64).saturating_mul(COMPARISONS_PER_BYTE).saturating_add(COMPARISONS_FLOOR),
        open: Vec::new(),
        namespaces: Vec::new(),
        repeated: Vec::new(),
    };
    let mut started = false;
    loop {
        let read = match reader.read_event() {
            Ok(Event::DocType(doctype)) => {
                // Not well formed after the root element starts, but the parser accepts it, and it
                // would change what a namespace already read expands to.
                if started && doctype.windows(ENTITY.len()).any(|w| w == ENTITY) {
                    return Ok(u64::MAX);
                }
                entities.define(&doctype);
                Ok(())
            }
            Ok(Event::Start(tag)) => {
                started = true;
                gathered.start(&tag, &entities)?;
                let outer = in_scope.last().copied().unwrap_or(0);
                entities.tag(&tag, outer).map(|widest| in_scope.push(widest))
            }
            Ok(Event::End(_)) => {
                in_scope.pop();
                gathered.end();
                Ok(())
            }
            Ok(Event::Text(text)) => {
                let growth = entities.growth(&text);
                entities.charge(growth.saturating_mul(TEXT_COPIES));
                Ok(())
            }
            Ok(Event::Eof) | Err(_) => Err(Malformed),
            Ok(_) => Ok(()),
        };
        if read.is_err() {
            return Ok(entities.added);
        }
    }
}

/// `<!ENTITY` without its `<`, on which the parser splits a DOCTYPE.
const ENTITY: &[u8] = b"!ENTITY";

/// The parser reads no further. Everything it expanded up to here is already charged.
struct Malformed;

/// The entities defined so far, and the text they have added so far. No entity text is ever built.
#[derive(Default)]
struct Entities {
    /// The expanded length of each entity, with characters that may be escaped counted as such.
    lengths: HashMap<Vec<u8>, u64>,
    longest: u64,
    added: u64,
}

impl Entities {
    fn charge(&mut self, text: u64) {
        self.added = self.added.saturating_add(text);
    }

    /// Reads at least the definitions in a DOCTYPE that `oxrdfxml` reads, and charges the text it
    /// stores: once as text and once as the value of an attribute.
    ///
    /// The parser skips comments and uses the first definition of a name, the published release of
    /// it reads definitions in comments and uses the last one. The longest is a bound for both.
    fn define(&mut self, doctype: &[u8]) {
        let Ok(doctype) = std::str::from_utf8(doctype) else { return };
        for piece in doctype.split('<').skip(1).filter_map(|p| p.strip_prefix("!ENTITY")) {
            let Some((name, value)) = definition(piece) else { continue };
            // A definition can use the ones before it, itself included when it is a redefinition.
            let length = (value.len() as u64)
                .saturating_add(special(value.as_bytes()).saturating_mul(LONGEST_ESCAPE - 1))
                .saturating_add(self.growth(value.as_bytes()));
            self.charge(length.saturating_mul(2));
            self.longest = self.longest.max(length);
            let longest = self.lengths.entry(name.as_bytes().to_vec()).or_default();
            *longest = length.max(*longest);
        }
    }

    /// How many bytes expanding the references in `raw` adds.
    fn growth(&self, raw: &[u8]) -> u64 {
        let mut added = 0u64;
        let mut amp = None;
        for (i, &b) in raw.iter().enumerate() {
            match b {
                b'&' => amp = Some(i),
                b';' => {
                    if let Some(start) = amp.take() {
                        let name = &raw[start + 1..i];
                        let length = self.lengths.get(name).copied().unwrap_or(0);
                        added = added.saturating_add(length.saturating_sub(name.len() as u64 + 2));
                    }
                }
                _ => {}
            }
        }
        added
    }

    /// Charges a tag's names, values and the terms made from them, where a value around the tag has
    /// already grown by `outer`. Returns the most that any value in scope inside the tag has grown.
    fn tag(&mut self, tag: &BytesStart, outer: u64) -> Result<u64, Malformed> {
        let mut names = 1u64;
        let mut widest = outer.max(self.growth(tag.name().as_ref()));
        let mut read = Ok(());
        for attribute in tag.attributes().with_checks(false) {
            let Ok(attribute) = attribute else {
                read = Err(Malformed);
                break;
            };
            let key = attribute.key.as_ref();
            let mut growth = self.growth(&attribute.value);
            if key.starts_with(b"xmlns") {
                // The parser joins a namespace to a local name before it expands either, so
                // `xmlns:q="&"` with `<q:name;>` is a reference to any entity.
                if attribute.value.iter().rev().find(|b| b"&;".contains(b)) == Some(&b'&') {
                    growth = growth.saturating_add(self.longest);
                }
            } else {
                growth = growth.max(self.growth(key));
                names += 1;
            }
            widest = widest.max(if is_base(&attribute) { outer.saturating_add(growth) } else { growth });
        }
        self.charge(names.saturating_mul(TERMS_PER_NAME).saturating_mul(widest));
        read.map(|()| widest)
    }
}

/// What the parser has gathered and not yet yielded.
struct Gathered {
    limit: u64,
    /// The length of the base IRI that the document starts with.
    base: u64,
    total: u64,
    /// Comparisons of names that the parser may still make.
    comparisons: u64,
    open: Vec<Element>,
    /// The namespace declarations in scope.
    namespaces: Vec<Namespace>,
    /// The places in `namespaces` of those that the open elements of an XML literal repeat, with the
    /// number of elements around the one that does.
    repeated: Vec<(usize, usize)>,
}

struct Namespace {
    /// How many elements are around the one that declares it.
    depth: usize,
    /// Empty for the default namespace.
    prefix: Vec<u8>,
    length: u64,
    /// The length of the declaration in an XML literal, with quotation marks and so on escaped.
    written: u64,
}

/// An open element.
#[derive(Clone, Copy, Default)]
struct Element {
    /// The longest attribute value in scope. The terms made inside the element can each repeat it.
    widest: u64,
    /// How much of the total goes when the element closes.
    gathered: u64,
    /// How many elements around this one, itself included, may be triple terms.
    triple_terms: usize,
    /// Whether the element may be a collection.
    collection: bool,
    /// The places in `open` of the outermost and the innermost element that may be an XML literal,
    /// this one included.
    literals: Option<(usize, usize)>,
}

impl Gathered {
    fn start(&mut self, tag: &BytesStart, entities: &Entities) -> Result<(), &'static str> {
        let document = Element { widest: self.base, ..Element::default() };
        let outer = self.open.last().copied().unwrap_or(document);
        let mut element = Element { gathered: 0, collection: false, ..outer };
        let mut names = 1u64;
        let mut ids = 0u64;
        let mut attributes = 0;
        let mut literal = false;
        for attribute in tag.attributes().with_checks(false).map_while(Result::ok) {
            let key = attribute.key.as_ref();
            let value = (attribute.value.len() as u64).saturating_add(entities.growth(&attribute.value));
            // A relative `xml:base` can extend the one around it.
            let value = if is_base(&attribute) { outer.widest.saturating_add(value) } else { value };
            element.widest = element.widest.max(value);
            attributes += 1;
            if let Some(prefix) = key.strip_prefix(b"xmlns") {
                let escaped = (LONGEST_ESCAPE - 1).saturating_mul(special(&attribute.value));
                self.namespaces.push(Namespace {
                    depth: self.open.len(),
                    prefix: prefix.strip_prefix(b":").unwrap_or(prefix).to_vec(),
                    length: value,
                    written: value.saturating_add(escaped).saturating_add(key.len() as u64),
                });
                continue;
            }
            names += 1;
            // An entity in a name can spell any other name.
            let local = attribute.key.local_name();
            let named = |name: &[u8]| local.as_ref() == name || key.contains(&b';');
            ids += u64::from(named(b"ID"));
            if named(b"parseType") {
                match attribute.value.as_ref() {
                    b"Resource" => {}
                    b"Collection" => element.collection = true,
                    b"Literal" => literal = true,
                    _ => {
                        literal = true;
                        element.triple_terms += 1;
                    }
                }
            }
        }
        if literal {
            let here = self.open.len();
            element.literals = Some((outer.literals.map_or(here, |(outermost, _)| outermost), here));
        }
        let declared = self.namespaces.len();
        if attributes > MAX_NAMES || declared > MAX_NAMES {
            return Err(TOO_MANY_NAMES);
        }
        // Each attribute with the ones before it, and each name with every namespace. For an element
        // directly inside an XML literal, the published `oxrdfxml` compares the namespaces with each other.
        let square = |n: usize| (n * n / 2) as u64;
        let directly_inside = outer.literals.is_some_and(|(_, innermost)| innermost + 1 == self.open.len());
        let compared = square(attributes) + if directly_inside { square(declared) } else { 0 };
        self.compare(compared.saturating_add(names.saturating_mul(declared as u64 + 2)))?;
        if element.triple_terms > MAX_TRIPLE_TERM_NESTING {
            return Err(NESTS_TOO_DEEPLY);
        }
        if self.open.len() == MAX_ELEMENT_NESTING {
            return Err(ELEMENTS_TOO_DEEP);
        }
        // Its own terms, and the triples that its attributes make at once.
        element.gathered = names.saturating_add(1).saturating_mul(TERMS_PER_NAME).saturating_mul(element.widest);
        // The parser remembers each `rdf:ID` for good. A collection keeps the subject of each item.
        self.total = self.total.saturating_add(element.gathered).saturating_add(ids.saturating_mul(element.widest));
        if let Some(parent) = self.open.last_mut().filter(|parent| parent.collection) {
            parent.gathered = parent.gathered.saturating_add(element.widest);
            self.total = self.total.saturating_add(element.widest);
        }
        if let Some((outermost, innermost)) = outer.literals {
            let mut kept = self.repeated_namespaces(tag, innermost)?;
            if directly_inside {
                // The published `oxrdfxml` repeats every namespace there.
                kept = self.namespaces.iter().fold(0, |sum, namespace| sum.saturating_add(namespace.written));
            }
            self.open[outermost].gathered = self.open[outermost].gathered.saturating_add(kept);
            self.total = self.total.saturating_add(kept);
        }
        self.open.push(element);
        if self.total > self.limit {
            return Err(EXPANDS_TOO_FAR);
        }
        Ok(())
    }

    fn compare(&mut self, comparisons: u64) -> Result<(), &'static str> {
        self.comparisons = self.comparisons.checked_sub(comparisons).ok_or(TOO_MANY_NAMES)?;
        Ok(())
    }

    /// The length of the namespace declarations that an element of an XML literal repeats: those that
    /// its names use, unless an element of the literal around it has them already. The parser reads
    /// the namespace of each name to find out. `literal` is the place in `open` of the innermost
    /// element that may be the literal. If one further out is, this counts too much, never too little.
    fn repeated_namespaces(&mut self, tag: &BytesStart, literal: usize) -> Result<u64, &'static str> {
        let mut kept = 0u64;
        let mut attributes = tag.attributes();
        let attributes = attributes.with_checks(false).map_while(Result::ok);
        let attributes = attributes.filter(|attribute| attribute.key.as_namespace_binding().is_none());
        let attributes = attributes.filter_map(|attribute| attribute.key.prefix());
        let element = tag.name().prefix().map_or(&b""[..], |prefix| prefix.into_inner());
        for prefix in std::iter::once(element).chain(attributes.map(|prefix| prefix.into_inner())) {
            let Some(place) = self.namespaces.iter().rposition(|namespace| namespace.prefix == prefix) else {
                continue;
            };
            self.compare(self.namespaces[place].length.saturating_add(self.repeated.len() as u64))?;
            let mut around = self.repeated.iter().rev().take_while(|(depth, _)| *depth > literal);
            let around = around.find(|(_, place)| self.namespaces[*place].prefix == prefix);
            if around.is_none_or(|(_, around)| *around != place) {
                self.repeated.push((self.open.len(), place));
                kept = kept.saturating_add(self.namespaces[place].written);
            }
        }
        Ok(kept)
    }

    fn end(&mut self) {
        let Some(element) = self.open.pop() else { return };
        let depth = self.open.len();
        self.namespaces.truncate(self.namespaces.partition_point(|namespace| namespace.depth < depth));
        self.repeated.truncate(self.repeated.partition_point(|(repeats, _)| *repeats < depth));
        match self.open.last_mut() {
            // A triple term gathers every triple inside it.
            Some(parent) if parent.triple_terms > 0 => {
                parent.gathered = parent.gathered.saturating_add(element.gathered);
            }
            _ => self.total = self.total.saturating_sub(element.gathered),
        }
    }
}

/// Whether an attribute may be `xml:base`, by whatever prefix.
fn is_base(attribute: &Attribute) -> bool {
    attribute.key.local_name().as_ref() == b"base"
}

/// How many characters may be written as an escape later.
fn special(text: &[u8]) -> u64 {
    text.iter().filter(|b| b.is_ascii_control() || b"<>&'\"\\".contains(b)).count() as u64
}

/// The name and value of a definition, read as `oxrdfxml` reads it. `piece` follows `<!ENTITY`.
fn definition(piece: &str) -> Option<(&str, &str)> {
    let piece = piece.trim_start();
    let piece = piece.strip_prefix('%').unwrap_or(piece);
    let (name, rest) = piece.trim_start().split_once(|c: char| c.is_ascii_whitespace())?;
    let rest = rest.trim_start();
    let quote = if rest.starts_with('\'') { '\'' } else { '"' };
    let (value, rest) = rest.strip_prefix(quote)?.split_once(quote)?;
    rest.trim_start().starts_with('>').then_some((name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

    fn document(entities: &str, root: &str, body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n{entities}]>\n\
             <rdf:RDF xmlns:rdf=\"{RDF}\" xmlns:ex=\"http://ex/\"{root}>{body}</rdf:RDF>"
        )
    }

    fn node(body: &str) -> String {
        format!("<rdf:Description rdf:about=\"http://ex/a\">{body}</rdf:Description>")
    }

    fn long_entity(len: usize) -> String {
        format!("<!ENTITY a \"{}\">\n", "x".repeat(len))
    }

    /// Each entity refers to the one before it ten times.
    fn nested_entities(levels: usize) -> String {
        let mut entities = String::from("<!ENTITY e0 \"xxxxxxxxxx\">\n");
        for i in 1..=levels {
            entities += &format!("<!ENTITY e{i} \"{}\">\n", format!("&e{};", i - 1).repeat(10));
        }
        entities
    }

    fn refused(document: &str) -> bool {
        check_rdfxml(document.as_bytes(), 0).is_err()
    }

    #[test]
    fn deep_elements_are_refused() {
        let nested = |n: usize| {
            let (open, close) = ("<rdf:Description><ex:p>", "</ex:p></rdf:Description>");
            document("", "", &format!("{}{}", open.repeat(n), close.repeat(n)))
        };
        assert!(!refused(&nested(1_000)));
        assert_eq!(check_rdfxml(nested(1_100).as_bytes(), 0), Err(ELEMENTS_TOO_DEEP));
    }

    #[test]
    fn nested_definitions_are_refused() {
        let entities = nested_entities(60);
        assert!(refused(&document(&entities, "", &node("<ex:p>&e60;</ex:p>"))));
        // The parser expands definitions that nothing refers to.
        assert!(refused(&document(&entities, "", "")));
        // A parameter entity goes into the same table.
        assert!(refused(&document(&entities.replace("<!ENTITY", "<!ENTITY %"), "", "")));
    }

    #[test]
    fn every_definition_counts_that_the_parser_may_use() {
        let use_it = node(&format!("<ex:p>{}</ex:p>", "&a;".repeat(5_000)));
        let long = long_entity(20_000);
        let short = "<!ENTITY a \"x\">\n";
        assert!(!refused(&document(short, "", &use_it)));
        let single = long.replace('"', "'");
        for entities in [
            single.clone(),
            format!("{short}{long}"),
            format!("{long}{short}"),
            format!("<!ENTITY z>{long}"),
            format!("<!-- <!ENTITY z> -->{single}"),
            format!("<!-- {long} -->{short}"),
        ] {
            assert!(refused(&document(&entities, "", &use_it)), "{entities:.40}");
        }
    }

    #[test]
    fn an_entity_redefined_from_itself_is_refused() {
        let entities = "<!ENTITY a \"xxxxxxxxxx\">\n".to_owned() + &"<!ENTITY a \"&a;&a;\">\n".repeat(60);
        assert!(refused(&document(&entities, "", "")));
    }

    #[test]
    fn a_long_entity_referenced_many_times_is_refused() {
        let references = "&a;".repeat(30_000);
        let entities = long_entity(100_000);
        assert!(refused(&document(&entities, "", &node(&format!("<ex:p>{references}</ex:p>")))));
        assert!(refused(&document(&entities, "", &node(&format!("<ex:p ex:q='{references}'/>")))));
    }

    #[test]
    fn an_attribute_copied_to_many_names_or_triples_is_refused() {
        let value = "&a;".repeat(5_000);
        let children = |tag: &str| tag.repeat(10_000);
        for (root, body) in [
            (format!(" xmlns:q=\"http://q/{value}\""), node(&children("<q:p/>"))),
            (format!(" xmlns:q = '{value}'"), node(&children("<q:p/>"))),
            (format!(" xml:base=\"http://b/{value}\""), node(&children("<ex:p rdf:resource=\"\"/>"))),
            (format!(" xml:lang=\"{value}\""), node(&children("<ex:p>v</ex:p>"))),
            (
                String::new(),
                format!("<rdf:Description rdf:about=\"{value}\">{}</rdf:Description>", children("<ex:p/>")),
            ),
        ] {
            assert!(refused(&document(&long_entity(100), &root, &body)), "{root:.40}");
        }
    }

    #[test]
    fn a_reference_split_between_a_namespace_and_a_local_name_is_refused() {
        for (namespace, tag) in [("http://q/&", "<q:a;/>"), ("http://q/&a", "<q:;/>")] {
            let root = format!(" xmlns:q=\"{namespace}\"");
            assert!(refused(&document(&long_entity(20_000), &root, &node(&tag.repeat(20_000)))));
        }
    }

    #[test]
    fn text_restated_or_escaped_is_counted_as_often_as_it_is_written() {
        // Each apostrophe is written as `&apos;` in an XML literal, and each annotation attribute
        // copies the triple: 24 bytes of output for one of entity text.
        let element = |quote: &str, attributes: &str| {
            let entities = format!("<!ENTITY a \"{}\">\n", quote.repeat(50_000));
            let body = format!("<ex:p {attributes} rdf:parseType=\"Literal\">{}</ex:p>", "&a;".repeat(67));
            document(&entities, "", &node(&body))
        };
        let all = "rdf:ID=\"i\" rdf:annotation=\"http://ex/n\" rdf:annotationNodeID=\"b\"";
        assert!(refused(&element("'", all)));
        assert!(refused(&element("&#39;", all)));
        assert!(refused(&element("'", "")));
    }

    #[test]
    fn an_error_does_not_hide_what_was_expanded_before_it() {
        let nested = nested_entities(9);
        assert!(refused(&document(&format!("{nested}<!ENTITY z>"), "", "")));
        let attributes: String = (0..9_000).map(|i| format!(" ex:a{i}=\"&a;\"")).collect();
        for error in ["bad", "bad=", "bad=x", "bad=\"&\""] {
            let tag = format!("<rdf:Description{attributes} {error}/>");
            assert!(refused(&document(&long_entity(100_000), "", &tag)), "{error}");
        }
        assert!(refused(&document(&nested, "", &node("<ex:p>&e9;</ex:p></wrong>"))));
    }

    #[test]
    fn control_characters_count_as_the_server_writes_them() {
        let entity = format!("<!ENTITY a \"{}\">\n", "\u{1}".repeat(50_000));
        let text = |n: usize| node(&format!("<ex:p>{}</ex:p>", "&a;".repeat(n)));
        assert!(refused(&document(&entity, "", &text(4))));
        assert!(!refused(&document(&long_entity(50_000), "", &text(4))));
    }

    /// Tokenizing exactly as `oxrdfxml` does needs the same `quick-xml`.
    #[test]
    fn the_tokenizer_is_the_version_oxrdfxml_uses() {
        // The published crate has no workspace lock file to read.
        let Ok(lock) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")) else { return };
        let quick_xml = |package: &str| {
            let entry = lock.split("[[package]]").find(|p| p.contains(&format!("\nname = \"{package}\"\n"))).unwrap();
            entry.lines().find(|l| l.contains("\"quick-xml")).unwrap().to_owned()
        };
        assert_eq!(quick_xml("sparq-core"), quick_xml("oxrdfxml"));
    }

    #[test]
    fn a_doctype_after_the_root_element_starts_is_refused() {
        // It would redefine what an earlier namespace expands to.
        let late = format!("<!DOCTYPE x [{}]>", long_entity(20_000));
        let root = " xmlns:q=\"http://q/&a;\"";
        let text = document("<!ENTITY a \"x\">", root, &format!("{late}{}", node(&"<q:p/>".repeat(1_000))));
        assert!(refused(&text));
    }

    #[test]
    fn ordinary_documents_are_accepted() {
        // The usual OWL layout: namespace entities, one built from another, used throughout.
        let entities = "<!ENTITY obo \"http://purl.obolibrary.org/obo/\">\n\
                        <!ENTITY owl \"http://www.w3.org/2002/07/owl#\">\n\
                        <!ENTITY go \"&obo;go#\">\n<!ENTITY lt \"&#38;#60;\">\n";
        let class = "<owl:Class rdf:about=\"&obo;GO_1\"><go:id rdf:resource=\"&go;x\"/>\
                     <ex:note>1 &lt; 2 &amp; x = 'y'</ex:note></owl:Class>\n";
        let root = " xmlns:owl=\"&owl;\" xmlns:go=\"&go;\" xml:base=\"&obo;go.owl\"";
        for n in [1, 100, 50_000] {
            assert_eq!(check_rdfxml(document(entities, root, &class.repeat(n)).as_bytes(), 0), Ok(()));
        }
        // Prose, comments and CDATA are not attribute values, whatever quotes they hold.
        let note = "<ex:note>The '=' sign. ='&obo;</ex:note><!-- ='&obo; --><ex:note><![CDATA[='&&obo;]]></ex:note>\n";
        let prose = document(entities, root, &format!("{note}{}", class.repeat(5_000)));
        assert_eq!(check_rdfxml(prose.as_bytes(), 0), Ok(()));
        // A base on every node, and long attributes that nothing repeats.
        let based = "<owl:Class xml:base=\"&obo;\" rdf:about=\"#C\"/>".repeat(5_000);
        let long = format!("<owl:Class rdf:about=\"&obo;A\" ex:note=\"{}\"/>", "&obo; ".repeat(1_000));
        assert_eq!(check_rdfxml(document(entities, root, &(based + &long)).as_bytes(), 0), Ok(()));
        // Malformed documents are left for the parser to report.
        for text in ["", "<", "&a;&a;", "<a b=\"&", "<!DOCTYPE a>", "\u{feff}<a/>"] {
            assert_eq!(check_rdfxml(text.as_bytes(), 0), Ok(()));
        }
        // Malformed definitions are left for the parser to report.
        for text in ["<!ENTITY", "<!ENTITY a", "<!ENTITY a 'x'>", "<!ENTITY a \"x", "<!ENTITY a \"&a\"><b c=\"&"] {
            assert_eq!(check_rdfxml(text.as_bytes(), 0), Ok(()));
        }
    }

    #[test]
    fn long_values_the_parser_gathers_are_refused() {
        let long = "x".repeat(20_000);
        let many = |text: &str| text.repeat(20_000);
        let nested = |text: &str| text.repeat(2_000);
        let cases = [
            // Each element holds its own copy of the subject.
            node(&format!("<ex:p><rdf:Description rdf:about=\"http://ex/{long}\">{}", nested("<ex:p rdf:parseType=\"Resource\">"))),
            format!("<rdf:Description xml:base=\"http://b/{long}\">{}", nested("<ex:p rdf:parseType=\"Collection\"><ex:C rdf:about=\"\"/>")),
            // A collection keeps its items, a literal repeats namespaces and a triple term keeps its triples.
            format!("<ex:C xml:base=\"http://b/{long}\"><ex:p rdf:parseType=\"Collection\">{}", many("<ex:C rdf:about=\"\"/>")),
            format!("<ex:C xmlns:q=\"http://b/{long}\"><ex:p rdf:parseType=\"Literal\">{}", many("<b/>")),
            format!("<ex:C xmlns:q=\"http://b/{long}\"><ex:p rdf:parseType=\"Literal\"><b>{}", many("<b q:a=\"\"/>")),
            format!("<ex:C xmlns=\"http://b/{long}\"><ex:p rdf:parseType=\"Other\"><ex:b>{}", many("<b/>")),
            format!("<ex:C rdf:about=\"http://b/{long}\"><ex:p rdf:parseType=\"Triple\">{}", many("<ex:C/>")),
            // The parser remembers every rdf:ID, and yields a tag's triples together.
            format!("<ex:C xml:base=\"http://b/{long}\">{}", (0..20_000).map(|i| format!("<ex:p rdf:ID=\"i{i}\"/>")).collect::<String>()),
            format!("<ex:C rdf:about=\"http://b/{long}\"{}/>", (0..900).map(|i| format!(" ex:a{i}=\"\"")).collect::<String>()),
        ];
        for body in cases {
            let text = document("", "", &body);
            assert_eq!(check_rdfxml(text.as_bytes(), 0), Err(EXPANDS_TOO_FAR), "{:.80}", body);
            assert_eq!(check_rdfxml(text.replace(&long, "x").as_bytes(), 0), Ok(()), "{:.80}", body);
        }
    }

    #[test]
    fn a_relative_base_extends_the_one_around_it() {
        let nested = |depth: usize, step: &str| {
            let open = format!("<ex:C xml:base=\"{step}/\"><ex:p>").repeat(depth);
            document(&long_entity(30), " xml:base=\"http://b/\"", &(open + &"</ex:p></ex:C>".repeat(depth)))
        };
        assert_eq!(check_rdfxml(nested(200, "sub").as_bytes(), 0), Ok(()));
        assert_eq!(check_rdfxml(nested(1_000, &"x".repeat(1_000)).as_bytes(), 0), Err(EXPANDS_TOO_FAR));
        assert!(refused(&nested(1_000, &"&a;".repeat(30))));
    }

    #[test]
    fn a_long_base_counts_like_one_in_the_document() {
        let items = |body: &str| document("", "", &node(&format!("<ex:p rdf:parseType=\"Collection\">{body}</ex:p>")));
        let text = items(&"<rdf:Description rdf:about=\"\"/>".repeat(30_000));
        assert_eq!(check_rdfxml(text.as_bytes(), 60_000), Err(EXPANDS_TOO_FAR));
        assert_eq!(check_rdfxml(text.as_bytes(), 60), Ok(()));
        // A base of the document's own replaces it in the parser, but not in the check.
        assert_eq!(check_rdfxml(items("<rdf:Description xml:base=\"http://b/\"/>").as_bytes(), 60_000), Ok(()));
    }

    #[test]
    fn many_attributes_or_namespaces_are_refused() {
        let several = |n: usize, write: &dyn Fn(usize) -> String| (0..n).map(write).collect::<String>();
        let attributes = |n| node(&format!("<ex:p{}/>", several(n, &|i| format!(" ex:a{i}=\"\""))));
        let literal = |n| node(&format!("<ex:p rdf:parseType=\"Literal\"><a{}/></ex:p>", several(n, &|i| format!(" a{i}=\"\""))));
        for (most, more) in [(attributes(1_000), attributes(1_001)), (literal(1_000), literal(1_001))] {
            assert_eq!(check_rdfxml(document("", "", &most).as_bytes(), 0), Ok(()));
            assert_eq!(check_rdfxml(document("", "", &more).as_bytes(), 0), Err(TOO_MANY_NAMES));
        }
        let namespaces = |n| several(n, &|i| format!(" xmlns:n{i}=\"u:\""));
        // Two are declared on the root element already.
        assert_eq!(check_rdfxml(document("", &namespaces(998), "").as_bytes(), 0), Ok(()));
        assert_eq!(check_rdfxml(document("", &namespaces(999), "").as_bytes(), 0), Err(TOO_MANY_NAMES));
        let nested = format!("<rdf:Description{}>", namespaces(600)).repeat(2);
        assert_eq!(check_rdfxml(document("", "", &nested).as_bytes(), 0), Err(TOO_MANY_NAMES));
        // They go out of scope with their element.
        let siblings = format!("<rdf:Description{}/>", namespaces(600)).repeat(20);
        assert_eq!(check_rdfxml(document("", "", &siblings).as_bytes(), 0), Ok(()));
        // A large document may use them throughout.
        let children = |n, unit: &str| document("", &namespaces(n), &unit.repeat(200_000));
        assert_eq!(check_rdfxml(children(900, "<ex:C/>").as_bytes(), 0), Ok(()));
        assert_eq!(check_rdfxml(children(100, "<ex:C ex:a='' ex:b=''/>").as_bytes(), 0), Ok(()));
        assert_eq!(check_rdfxml(children(900, "<ex:C ex:a='' ex:b=''/>").as_bytes(), 0), Ok(()));
        // The published `oxrdfxml` compares all of them for each element directly inside an XML literal.
        let direct = children(900, "<ex:p rdf:parseType='Literal'><a/></ex:p>");
        assert_eq!(check_rdfxml(direct.as_bytes(), 0), Err(TOO_MANY_NAMES));
        let triple = direct.replace("<ex:p rdf", "<ex:p rdf:parseType='Triple'><ex:C><ex:p rdf").replace("</ex:p>", "</ex:p></ex:C></ex:p>");
        assert_eq!(check_rdfxml(triple.as_bytes(), 0), Err(TOO_MANY_NAMES));
        let nested = document("", &namespaces(900), &node(&format!("<ex:p rdf:parseType='Literal'><a>{}</a></ex:p>", "<a/>".repeat(200_000))));
        assert_eq!(check_rdfxml(nested.as_bytes(), 0), Ok(()));
        // The namespace of each name in an XML literal is compared with the one around it.
        let long = |n: usize| {
            let literal = format!("<ex:p rdf:parseType='Literal'><q:a>{}</q:a></ex:p>", "<q:a/>".repeat(200_000));
            document("", &format!(" xmlns:q='u:{}'", "x".repeat(n)), &node(&literal))
        };
        assert_eq!(check_rdfxml(long(1_000).as_bytes(), 0), Ok(()));
        assert_eq!(check_rdfxml(long(100_000).as_bytes(), 0), Err(TOO_MANY_NAMES));
    }

    #[test]
    fn deep_triple_terms_are_refused() {
        let nested = |n: usize, attribute: &str| {
            let open = format!("<rdf:Description rdf:about=\"http://ex/a\"><ex:p {attribute}>").repeat(n);
            document("<!ENTITY t \"Triple\">\n<!ENTITY n \"parseType\">\n", "", &(open + &"</ex:p></rdf:Description>".repeat(n)))
        };
        for attribute in ["rdf:parseType=\"Triple\"", "rdf:parseType='&t;'", "rdf:n;=\"Triple\"", "rdf:parseType=\"Tri&#112;le\""] {
            assert_eq!(check_rdfxml(nested(128, attribute).as_bytes(), 0), Ok(()), "{attribute}");
            assert_eq!(check_rdfxml(nested(129, attribute).as_bytes(), 0), Err(NESTS_TOO_DEEPLY), "{attribute}");
        }
        assert_eq!(check_rdfxml(nested(1_000, "rdf:parseType=\"Resource\"").as_bytes(), 0), Ok(()));
    }

    /// Calls a function with the state of the check after each start tag.
    fn after_each_tag(text: &str, mut f: impl FnMut(&Gathered)) {
        let mut gathered = Gathered {
            limit: u64::MAX,
            base: 0,
            total: 0,
            comparisons: u64::MAX,
            open: Vec::new(),
            namespaces: Vec::new(),
            repeated: Vec::new(),
        };
        let mut reader = Reader::from_str(text);
        reader.config_mut().expand_empty_elements = true;
        loop {
            match reader.read_event().unwrap() {
                Event::Start(tag) => {
                    gathered.start(&tag, &Entities::default()).unwrap();
                    f(&gathered);
                }
                Event::End(_) => gathered.end(),
                Event::Eof => break,
                _ => {}
            }
        }
        assert!(gathered.namespaces.is_empty() && gathered.repeated.is_empty());
    }

    /// The check counts every namespace that the parser repeats in an XML literal. Only for an element
    /// directly inside the literal does it count all in scope.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn a_literal_repeats_the_namespaces_that_the_check_counts() {
        let long = "x".repeat(1_000);
        let declared = format!(" xmlns=\"u:d{long}\" xmlns:q=\"u:q{long}\" xmlns:r=\"u:r{long}\"");
        for (literal, repeated) in [
            ("a", 0),
            ("<a/>", 1),
            ("<q:a/><q:a/><r:a/>", 3),
            ("<q:a><q:a/><r:a/><r:a/></q:a>", 3),
            ("<q:a r:a='' r:b='' q:a='' a=''><b r:a=''/></q:a>", 3),
            ("<q:a><q:a xmlns:q='u:'><q:a/></q:a><q:a/></q:a>", 1),
            ("<a><a xmlns=''><b/></a><b/></a>", 1),
        ] {
            let body = format!("<ex:p rdf:parseType=\"Literal\"><z:o xmlns:z=\"z:\">{literal}</z:o></ex:p>");
            let text = document("", &declared, &format!("<rdf:Description>{body}</rdf:Description>"));
            let triple = oxrdfxml::RdfXmlParser::new().for_slice(text.as_bytes()).next().unwrap().unwrap();
            assert_eq!(triple.object.to_string().matches(&long).count(), repeated, "{literal}");

            let mut kept = 0;
            after_each_tag(&text, |gathered| {
                let property = gathered.open.iter().find(|element| element.literals.is_some());
                kept = property.map_or(kept, |element| element.gathered);
            });
            // The rest is what the terms of the property itself can take.
            let own = 3 * TERMS_PER_NAME as usize * (long.len() + 3);
            assert_eq!((kept as usize - own) / long.len(), 3 + repeated, "{literal}: {kept}");
        }
    }

    /// A literal inside a triple term doesn't have the namespaces that are used outside the literal.
    #[test]
    fn a_literal_in_a_triple_term_repeats_namespaces_itself() {
        let long = "x".repeat(1_000);
        let most = |outer: &str, property: &str| {
            let literal = format!("<{property}:p rdf:parseType='Literal'><a><q:a/></a></{property}:p>");
            let inner = format!("<ex:C><ex:p><{outer}:C>{literal}</{outer}:C></ex:p></ex:C>");
            let term = format!("<ex:p rdf:parseType='Triple'>{inner}</ex:p>");
            let mut most = 0;
            let text = document("", &format!(" xmlns:q='u:{long}'"), &node(&term));
            after_each_tag(&text, |gathered| most = most.max(gathered.total));
            most as usize
        };
        assert_eq!((most("q", "ex") - most("ex", "ex")) / long.len(), 1);
        assert_eq!((most("ex", "q") - most("ex", "ex")) / long.len(), 1);
    }

    /// Whatever the check accepts, the parser turns into a bounded amount of text.
    #[cfg(feature = "rdfxml")]
    #[test]
    fn accepted_documents_stay_within_the_bound_when_parsed() {
        let mut accepted = 0;
        for entity in [1, 40, 400, 4_000] {
            for references in [1, 10, 100] {
                for children in [1, 30, 300] {
                    let value = "&a;".repeat(references);
                    let text = document(
                        &long_entity(entity),
                        &format!(" xmlns:q=\"http://q/{value}\" xml:base=\"http://b/{value}\""),
                        &format!(
                            "<rdf:Description rdf:about=\"{value}\">{}</rdf:Description>",
                            format!("<q:p rdf:resource=\"\"/><q:p>{value}</q:p>").repeat(children)
                        ),
                    );
                    if refused(&text) {
                        continue;
                    }
                    accepted += 1;
                    let output: usize = oxrdfxml::RdfXmlParser::new()
                        .for_slice(text.as_bytes())
                        .map(|t| t.unwrap().to_string().len())
                        .sum();
                    // A triple holds a few copies: subject, predicate and object, each with a base.
                    let limit = text.len() as u64 * EXPANSION_PER_INPUT_BYTE + EXPANSION_FLOOR;
                    assert!((output as u64) < 6 * limit, "{entity} {references} {children}: {output}");
                }
            }
        }
        assert!((10..36).contains(&accepted), "{accepted}");
    }
}
