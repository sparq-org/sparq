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
pub const EXPANSION_LIMIT_EXCEEDED: &str =
    "RDF/XML entities expand to too much text for the size of the document";

/// The error for a document whose elements nest too deeply.
pub const ELEMENTS_TOO_DEEP: &str = "the RDF/XML document nests elements more than 2048 deep";

/// The error for a document with too many attributes or namespaces.
pub const TOO_MANY_NAMES: &str =
    "the RDF/XML document has too many attributes on an element or namespace declarations in scope";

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
    let limit = (bytes.len() as u64)
        .saturating_mul(EXPANSION_PER_INPUT_BYTE)
        .saturating_add(EXPANSION_FLOOR);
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
        comparisons: (bytes.len() as u64)
            .saturating_mul(COMPARISONS_PER_BYTE)
            .saturating_add(COMPARISONS_FLOOR),
        open: Vec::new(),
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
                entities.define(&doctype)
            }
            Ok(Event::Start(tag)) => {
                started = true;
                gathered.start(&tag, &entities)?;
                let outer = in_scope.last().copied().unwrap_or(0);
                entities
                    .tag(&tag, outer)
                    .map(|widest| in_scope.push(widest))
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

    /// Reads the definitions in a DOCTYPE as `oxrdfxml` does, and charges the text it stores.
    fn define(&mut self, doctype: &[u8]) -> Result<(), Malformed> {
        let doctype = std::str::from_utf8(doctype).map_err(|_| Malformed)?;
        for piece in doctype
            .split('<')
            .skip(1)
            .filter_map(|p| p.strip_prefix("!ENTITY"))
        {
            let (name, value) = definition(piece).ok_or(Malformed)?;
            let special = value
                .bytes()
                .filter(|b| b.is_ascii_control() || b"<>&'\"\\".contains(b))
                .count() as u64;
            // A definition can use the ones before it, itself included when it is a redefinition.
            let length = (value.len() as u64)
                .saturating_add(special.saturating_mul(LONGEST_ESCAPE - 1))
                .saturating_add(self.growth(value.as_bytes()));
            self.charge(length);
            self.longest = self.longest.max(length);
            self.lengths.insert(name.as_bytes().to_vec(), length);
        }
        Ok(())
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
            widest = widest.max(growth);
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
}

/// An open element.
#[derive(Clone, Copy, Default)]
struct Element {
    /// The longest attribute value in scope. The terms made inside the element can each repeat it.
    widest: u64,
    /// The text of all namespace declarations in scope.
    namespaces: u64,
    /// How many there are.
    declared: usize,
    /// How much of the total goes when the element closes.
    gathered: u64,
    /// How many elements around this one, itself included, may be triple terms.
    triple_terms: usize,
    /// Whether the element may be a collection, or an XML literal.
    collection: bool,
    literal: bool,
}

impl Gathered {
    fn start(&mut self, tag: &BytesStart, entities: &Entities) -> Result<(), &'static str> {
        let document = Element {
            widest: self.base,
            ..Element::default()
        };
        let outer = self.open.last().copied().unwrap_or(document);
        let mut element = Element {
            gathered: 0,
            collection: false,
            literal: false,
            ..outer
        };
        let mut names = 1u64;
        let mut ids = 0u64;
        let mut attributes = 0;
        for attribute in tag.attributes().with_checks(false).map_while(Result::ok) {
            let key = attribute.key.as_ref();
            let value =
                (attribute.value.len() as u64).saturating_add(entities.growth(&attribute.value));
            element.widest = element.widest.max(value);
            attributes += 1;
            if key.starts_with(b"xmlns") {
                element.declared += 1;
                element.namespaces = element.namespaces.saturating_add(key.len() as u64 + value);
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
                    b"Literal" => element.literal = true,
                    _ => {
                        element.literal = true;
                        element.triple_terms += 1;
                    }
                }
            }
        }
        if attributes > MAX_NAMES || element.declared > MAX_NAMES {
            return Err(TOO_MANY_NAMES);
        }
        // Each attribute with the ones before it, and each name with every namespace. An XML literal
        // compares the namespaces with each other for each element directly inside it.
        let square = |n: usize| (n * n / 2) as u64;
        let literal = self.open.last().is_some_and(|parent| parent.literal);
        let comparisons = square(attributes)
            + names.saturating_mul(element.declared as u64 + 2)
            + if literal { square(element.declared) } else { 0 };
        self.comparisons = self
            .comparisons
            .checked_sub(comparisons)
            .ok_or(TOO_MANY_NAMES)?;
        if element.triple_terms > MAX_TRIPLE_TERM_NESTING {
            return Err(NESTS_TOO_DEEPLY);
        }
        if self.open.len() == MAX_ELEMENT_NESTING {
            return Err(ELEMENTS_TOO_DEEP);
        }
        // Its own terms, and the triples that its attributes make at once.
        element.gathered = names
            .saturating_add(1)
            .saturating_mul(TERMS_PER_NAME)
            .saturating_mul(element.widest);
        // The parser remembers each `rdf:ID` for good. A collection keeps the subject of each item,
        // and a literal repeats all namespaces for each element directly inside it.
        self.total = self
            .total
            .saturating_add(element.gathered)
            .saturating_add(ids.saturating_mul(element.widest));
        if let Some(parent) = self.open.last_mut() {
            let mut kept = 0;
            if parent.collection {
                kept = element.widest;
            }
            if parent.literal {
                kept = parent.namespaces.saturating_add(kept);
            }
            parent.gathered = parent.gathered.saturating_add(kept);
            self.total = self.total.saturating_add(kept);
        }
        self.open.push(element);
        if self.total > self.limit {
            return Err(EXPANDS_TOO_FAR);
        }
        Ok(())
    }

    fn end(&mut self) {
        let Some(element) = self.open.pop() else {
            return;
        };
        match self.open.last_mut() {
            // A triple term gathers every triple inside it.
            Some(parent) if parent.triple_terms > 0 => {
                parent.gathered = parent.gathered.saturating_add(element.gathered);
            }
            _ => self.total = self.total.saturating_sub(element.gathered),
        }
    }
}

/// The name and value of a definition, read as `oxrdfxml` reads it. `piece` follows `<!ENTITY`.
fn definition(piece: &str) -> Option<(&str, &str)> {
    let piece = piece.trim_start().strip_prefix('%').unwrap_or(piece);
    let (name, rest) = piece
        .trim_start()
        .split_once(|c: char| c.is_ascii_whitespace())?;
    let (value, rest) = rest.trim_start().strip_prefix('"')?.split_once('"')?;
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
            entities += &format!(
                "<!ENTITY e{i} \"{}\">\n",
                format!("&e{};", i - 1).repeat(10)
            );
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
        assert_eq!(
            check_rdfxml(nested(1_100).as_bytes(), 0),
            Err(ELEMENTS_TOO_DEEP)
        );
    }

    #[test]
    fn nested_definitions_are_refused() {
        let entities = nested_entities(60);
        assert!(refused(&document(
            &entities,
            "",
            &node("<ex:p>&e60;</ex:p>")
        )));
        // The parser expands definitions that nothing refers to.
        assert!(refused(&document(&entities, "", "")));
        // A parameter entity goes into the same table.
        assert!(refused(&document(
            &entities.replace("<!ENTITY", "<!ENTITY %"),
            "",
            ""
        )));
    }

    #[test]
    fn an_entity_redefined_from_itself_is_refused() {
        let entities =
            "<!ENTITY a \"xxxxxxxxxx\">\n".to_owned() + &"<!ENTITY a \"&a;&a;\">\n".repeat(60);
        assert!(refused(&document(&entities, "", "")));
    }

    #[test]
    fn a_long_entity_referenced_many_times_is_refused() {
        let references = "&a;".repeat(30_000);
        let entities = long_entity(100_000);
        assert!(refused(&document(
            &entities,
            "",
            &node(&format!("<ex:p>{references}</ex:p>"))
        )));
        assert!(refused(&document(
            &entities,
            "",
            &node(&format!("<ex:p ex:q='{references}'/>"))
        )));
    }

    #[test]
    fn an_attribute_copied_to_many_names_or_triples_is_refused() {
        let value = "&a;".repeat(5_000);
        let children = |tag: &str| tag.repeat(10_000);
        for (root, body) in [
            (
                format!(" xmlns:q=\"http://q/{value}\""),
                node(&children("<q:p/>")),
            ),
            (format!(" xmlns:q = '{value}'"), node(&children("<q:p/>"))),
            (
                format!(" xml:base=\"http://b/{value}\""),
                node(&children("<ex:p rdf:resource=\"\"/>")),
            ),
            (
                format!(" xml:lang=\"{value}\""),
                node(&children("<ex:p>v</ex:p>")),
            ),
            (
                String::new(),
                format!(
                    "<rdf:Description rdf:about=\"{value}\">{}</rdf:Description>",
                    children("<ex:p/>")
                ),
            ),
        ] {
            assert!(
                refused(&document(&long_entity(100), &root, &body)),
                "{root:.40}"
            );
        }
    }

    #[test]
    fn a_reference_split_between_a_namespace_and_a_local_name_is_refused() {
        for (namespace, tag) in [("http://q/&", "<q:a;/>"), ("http://q/&a", "<q:;/>")] {
            let root = format!(" xmlns:q=\"{namespace}\"");
            assert!(refused(&document(
                &long_entity(20_000),
                &root,
                &node(&tag.repeat(20_000))
            )));
        }
    }

    #[test]
    fn text_restated_or_escaped_is_counted_as_often_as_it_is_written() {
        // Each apostrophe is written as `&apos;` in an XML literal, and each annotation attribute
        // copies the triple: 24 bytes of output for one of entity text.
        let element = |quote: &str, attributes: &str| {
            let entities = format!("<!ENTITY a \"{}\">\n", quote.repeat(50_000));
            let body = format!(
                "<ex:p {attributes} rdf:parseType=\"Literal\">{}</ex:p>",
                "&a;".repeat(67)
            );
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
            assert!(
                refused(&document(&long_entity(100_000), "", &tag)),
                "{error}"
            );
        }
        assert!(refused(&document(
            &nested,
            "",
            &node("<ex:p>&e9;</ex:p></wrong>")
        )));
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
        let Ok(lock) =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
        else {
            return;
        };
        let quick_xml = |package: &str| {
            let entry = lock
                .split("[[package]]")
                .find(|p| p.contains(&format!("\nname = \"{package}\"\n")))
                .unwrap();
            entry
                .lines()
                .find(|l| l.contains("\"quick-xml"))
                .unwrap()
                .to_owned()
        };
        assert_eq!(quick_xml("sparq-core"), quick_xml("oxrdfxml"));
    }

    #[test]
    fn a_doctype_after_the_root_element_starts_is_refused() {
        // It would redefine what an earlier namespace expands to.
        let late = format!("<!DOCTYPE x [{}]>", long_entity(20_000));
        let root = " xmlns:q=\"http://q/&a;\"";
        let text = document(
            "<!ENTITY a \"x\">",
            root,
            &format!("{late}{}", node(&"<q:p/>".repeat(1_000))),
        );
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
            assert_eq!(
                check_rdfxml(document(entities, root, &class.repeat(n)).as_bytes(), 0),
                Ok(())
            );
        }
        // Prose, comments and CDATA are not attribute values, whatever quotes they hold.
        let note = "<ex:note>The '=' sign. ='&obo;</ex:note><!-- ='&obo; --><ex:note><![CDATA[='&&obo;]]></ex:note>\n";
        let prose = document(entities, root, &format!("{note}{}", class.repeat(5_000)));
        assert_eq!(check_rdfxml(prose.as_bytes(), 0), Ok(()));
        // A base on every node, and long attributes that nothing repeats.
        let based = "<owl:Class xml:base=\"&obo;\" rdf:about=\"#C\"/>".repeat(5_000);
        let long = format!(
            "<owl:Class rdf:about=\"&obo;A\" ex:note=\"{}\"/>",
            "&obo; ".repeat(1_000)
        );
        assert_eq!(
            check_rdfxml(document(entities, root, &(based + &long)).as_bytes(), 0),
            Ok(())
        );
        // Malformed documents are left for the parser to report.
        for text in [
            "",
            "<",
            "&a;&a;",
            "<a b=\"&",
            "<!DOCTYPE a>",
            "\u{feff}<a/>",
        ] {
            assert_eq!(check_rdfxml(text.as_bytes(), 0), Ok(()));
        }
        // Malformed definitions are left for the parser to report.
        for text in [
            "<!ENTITY",
            "<!ENTITY a",
            "<!ENTITY a 'x'>",
            "<!ENTITY a \"x",
            "<!ENTITY a \"&a\"><b c=\"&",
        ] {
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
            node(&format!(
                "<ex:p><rdf:Description rdf:about=\"http://ex/{long}\">{}",
                nested("<ex:p rdf:parseType=\"Resource\">")
            )),
            format!(
                "<rdf:Description xml:base=\"http://b/{long}\">{}",
                nested("<ex:p rdf:parseType=\"Collection\"><ex:C rdf:about=\"\"/>")
            ),
            // A collection keeps its items, a literal its namespaces and a triple term its triples.
            format!(
                "<ex:C xml:base=\"http://b/{long}\"><ex:p rdf:parseType=\"Collection\">{}",
                many("<ex:C rdf:about=\"\"/>")
            ),
            format!(
                "<ex:C xmlns:q=\"http://b/{long}\"><ex:p rdf:parseType=\"Literal\">{}",
                many("<b/>")
            ),
            format!(
                "<ex:C rdf:about=\"http://b/{long}\"><ex:p rdf:parseType=\"Triple\">{}",
                many("<ex:C/>")
            ),
            // The parser remembers every rdf:ID, and yields a tag's triples together.
            format!(
                "<ex:C xml:base=\"http://b/{long}\">{}",
                (0..20_000)
                    .map(|i| format!("<ex:p rdf:ID=\"i{i}\"/>"))
                    .collect::<String>()
            ),
            format!(
                "<ex:C rdf:about=\"http://b/{long}\"{}/>",
                (0..900)
                    .map(|i| format!(" ex:a{i}=\"\""))
                    .collect::<String>()
            ),
        ];
        for body in cases {
            let text = document("", "", &body);
            assert_eq!(
                check_rdfxml(text.as_bytes(), 0),
                Err(EXPANDS_TOO_FAR),
                "{:.80}",
                body
            );
            assert_eq!(
                check_rdfxml(text.replace(&long, "x").as_bytes(), 0),
                Ok(()),
                "{:.80}",
                body
            );
        }
    }

    #[test]
    fn a_long_base_counts_like_one_in_the_document() {
        let items = |body: &str| {
            document(
                "",
                "",
                &node(&format!("<ex:p rdf:parseType=\"Collection\">{body}</ex:p>")),
            )
        };
        let text = items(&"<rdf:Description rdf:about=\"\"/>".repeat(30_000));
        assert_eq!(check_rdfxml(text.as_bytes(), 60_000), Err(EXPANDS_TOO_FAR));
        assert_eq!(check_rdfxml(text.as_bytes(), 60), Ok(()));
        // A base of the document's own replaces it in the parser, but not in the check.
        assert_eq!(
            check_rdfxml(
                items("<rdf:Description xml:base=\"http://b/\"/>").as_bytes(),
                60_000
            ),
            Ok(())
        );
    }

    #[test]
    fn many_attributes_or_namespaces_are_refused() {
        let several =
            |n: usize, write: &dyn Fn(usize) -> String| (0..n).map(write).collect::<String>();
        let attributes = |n| {
            node(&format!(
                "<ex:p{}/>",
                several(n, &|i| format!(" ex:a{i}=\"\""))
            ))
        };
        let literal = |n| {
            node(&format!(
                "<ex:p rdf:parseType=\"Literal\"><a{}/></ex:p>",
                several(n, &|i| format!(" a{i}=\"\""))
            ))
        };
        for (most, more) in [
            (attributes(1_000), attributes(1_001)),
            (literal(1_000), literal(1_001)),
        ] {
            assert_eq!(check_rdfxml(document("", "", &most).as_bytes(), 0), Ok(()));
            assert_eq!(
                check_rdfxml(document("", "", &more).as_bytes(), 0),
                Err(TOO_MANY_NAMES)
            );
        }
        let namespaces = |n| several(n, &|i| format!(" xmlns:n{i}=\"u:\""));
        // Two are declared on the root element already.
        assert_eq!(
            check_rdfxml(document("", &namespaces(998), "").as_bytes(), 0),
            Ok(())
        );
        assert_eq!(
            check_rdfxml(document("", &namespaces(999), "").as_bytes(), 0),
            Err(TOO_MANY_NAMES)
        );
        let nested = format!("<rdf:Description{}>", namespaces(600)).repeat(2);
        assert_eq!(
            check_rdfxml(document("", "", &nested).as_bytes(), 0),
            Err(TOO_MANY_NAMES)
        );
        // They go out of scope with their element.
        let siblings = format!("<rdf:Description{}/>", namespaces(600)).repeat(20);
        assert_eq!(
            check_rdfxml(document("", "", &siblings).as_bytes(), 0),
            Ok(())
        );
        // Fewer than that are too many if a large document uses them throughout.
        let children = |n, unit: &str| document("", &namespaces(n), &unit.repeat(200_000));
        assert_eq!(check_rdfxml(children(900, "<ex:C/>").as_bytes(), 0), Ok(()));
        assert_eq!(
            check_rdfxml(children(100, "<ex:C ex:a='' ex:b=''/>").as_bytes(), 0),
            Ok(())
        );
        let copies =
            children(900, "<a/>").replace("<a/>", "<ex:p rdf:parseType='Literal'><a/></ex:p>");
        assert_eq!(check_rdfxml(copies.as_bytes(), 0), Err(TOO_MANY_NAMES));
    }

    #[test]
    fn deep_triple_terms_are_refused() {
        let nested = |n: usize, attribute: &str| {
            let open =
                format!("<rdf:Description rdf:about=\"http://ex/a\"><ex:p {attribute}>").repeat(n);
            document(
                "<!ENTITY t \"Triple\">\n<!ENTITY n \"parseType\">\n",
                "",
                &(open + &"</ex:p></rdf:Description>".repeat(n)),
            )
        };
        for attribute in [
            "rdf:parseType=\"Triple\"",
            "rdf:parseType='&t;'",
            "rdf:n;=\"Triple\"",
            "rdf:parseType=\"Tri&#112;le\"",
        ] {
            assert_eq!(
                check_rdfxml(nested(128, attribute).as_bytes(), 0),
                Ok(()),
                "{attribute}"
            );
            assert_eq!(
                check_rdfxml(nested(129, attribute).as_bytes(), 0),
                Err(NESTS_TOO_DEEPLY),
                "{attribute}"
            );
        }
        assert_eq!(
            check_rdfxml(nested(1_000, "rdf:parseType=\"Resource\"").as_bytes(), 0),
            Ok(())
        );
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
                    assert!(
                        (output as u64) < 6 * limit,
                        "{entity} {references} {children}: {output}"
                    );
                }
            }
        }
        assert!((10..36).contains(&accepted), "{accepted}");
    }
}
