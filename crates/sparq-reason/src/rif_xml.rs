//! Reads RIF-Core documents in their XML syntax (`rif-xml`).
//!
//! [`import`] turns a document into the rules of [`crate::rif::Document`], and
//! [`import_condition`] reads a condition to ask of it.
//!
//! ```rust
//! # #[cfg(feature = "rif-xml")] {
//! use sparq_reason::rif_xml::import;
//! let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
//!   <payload><Group><sentence>
//!     <Forall>
//!       <declare><Var>x</Var></declare>
//!       <formula><Implies>
//!         <if><Frame>
//!           <object><Var>x</Var></object>
//!           <slot ordered="yes"><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
//!                 <Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
//!         </Frame></if>
//!         <then><Atom>
//!           <op><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const></op>
//!           <args ordered="yes"><Var>x</Var></args>
//!         </Atom></then>
//!       </Implies></formula>
//!     </Forall>
//!   </sentence></Group></payload>
//! </Document>"#;
//! let doc = import(xml).expect("valid RIF-Core XML");
//! assert_eq!(doc.rules.len(), 1);
//! # }
//! ```
//!
//! # What becomes of each form
//!
//! * `Or` in a condition splits the rule into one rule for each alternative.
//! * `Exists` disappears. Its variables get new names (`__ex0`, `__ex1`, …), so that they
//!   meet neither the variables of the rule nor those of another `Exists`.
//! * A `Frame` with several slots is the conjunction of its slots.
//! * An `Atom` is an [`Atom::Relation`] with any number of arguments.
//! * An `External` is a function in the place of a term and a predicate in the place of a
//!   formula. sparq also reads a function there, whose last argument is then its result.
//! * `<id>` and `<meta>` are checked and dropped, because annotations have no meaning.
//!
//! # What is refused
//!
//! Everything else is an [`ImportError`]. Nothing is skipped: a condition that is dropped
//! would let a rule conclude too much. So an element with a child that it can't have, two
//! elements where one is allowed, and a variable that nothing declares are all errors. So is
//! a constant that names a predicate and is an individual as well.

use crate::rif::{
    relation_iri, Atom, Builtin, Combination, Condition, Document, GraphError, Regime, RifError, Rule, Term,
};
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use std::collections::{BTreeSet, HashSet, VecDeque};

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Error returned by `import()` when a RIF/XML document cannot be parsed or is
/// not within the supported RIF-Core subset.
///
/// Each variant corresponds to a distinct rejection category in the fail-closed
/// taxonomy documented in the module doc comment.
#[derive(Debug)]
pub enum ImportError {
    /// Malformed or invalid XML that quick-xml could not parse, or structural
    /// violations (duplicate single-cardinality wrappers, missing required children).
    MalformedXml(String),
    /// An `<Import>` of a document that nothing provides. [`import`] never does.
    ImportDirective {
        /// The location IRI of the import.
        location: String,
    },
    /// The profiles of the imports contradict the standard: one of them is not the profile of
    /// an RDF graph, or none is stronger than all others.
    InconsistentImport {
        /// The location IRI of the offending import.
        location: String,
        /// A human-readable description of why the import is inconsistent.
        reason: String,
    },
    /// The graphs mean what their strongest profile says, and `sparq` has no rules for this
    /// one: the datatypes of RDFS (`D`) and the semantics of OWL.
    UnsupportedProfile {
        /// The location of a graph with that profile.
        location: String,
    },
    /// An imported RDF graph that cannot be read.
    MalformedGraph {
        /// Its location.
        location: String,
        /// What the parser says.
        reason: String,
    },
    /// An imported RDF graph that cannot be combined with rules.
    Graph {
        /// Its location.
        location: String,
        /// Why.
        error: GraphError,
    },
    /// A non-Core dialect element was found (e.g. RIF-BLD-only constructs, PRD actions).
    NonCoreElement {
        /// The element name.
        element: String,
        /// The reason it is excluded.
        reason: String,
    },
    /// An `External` call with an IRI not recognized as a supported builtin.
    UnknownExternal {
        /// The unrecognized IRI.
        iri: String,
    },
    /// A named-argument uniterm (not supported in Core; fail-closed).
    NamedArgUniterm {
        /// The named slot name that triggered this error.
        name: String,
    },
    /// A variable that no `<Forall>` or `<Exists>` around it declares.
    UndeclaredVariable {
        /// The name of the variable.
        name: String,
    },
    /// A constant that is the name of a predicate in one place and an individual in another.
    /// RIF gives each constant one context, for a document and all its imports together.
    TwoContexts {
        /// The constant.
        constant: Term,
    },
    /// An unrecognized XML element that is not in the supported Core grammar, or an
    /// unexpected child element where only `<formula>` is permitted.
    UnrecognizedElement {
        /// The tag name.
        tag: String,
    },
    /// A `Document` was imported but `Document::validate()` rejected it.
    ValidationFailed(RifError),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::MalformedXml(msg) => {
                write!(f, "RIF/XML: malformed XML: {}", msg)
            }
            ImportError::ImportDirective { location } => {
                write!(f, "RIF/XML: the imported document <{}> is not available", location)
            }
            ImportError::InconsistentImport { location, reason } => {
                write!(
                    f,
                    "RIF/XML: imports-closure inconsistency detected at <{}>: {}",
                    location, reason
                )
            }
            ImportError::UnsupportedProfile { location } => {
                write!(f, "RIF/XML: the profile of the import <{}> is not supported", location)
            }
            ImportError::MalformedGraph { location, reason } => {
                write!(f, "RIF/XML: the RDF graph <{}> cannot be read: {}", location, reason)
            }
            ImportError::Graph { location, error } => {
                write!(f, "RIF/XML: the RDF graph <{}> cannot be imported: {}", location, error)
            }
            ImportError::NonCoreElement { element, reason } => {
                write!(
                    f,
                    "RIF/XML: non-Core element <{}> rejected: {}",
                    element, reason
                )
            }
            ImportError::UnknownExternal { iri } => {
                write!(
                    f,
                    "RIF/XML: External call with unrecognized builtin IRI: {}",
                    iri
                )
            }
            ImportError::NamedArgUniterm { name } => {
                write!(
                    f,
                    "RIF/XML: named-argument uniterm slot '{}' is not supported in RIF-Core",
                    name
                )
            }
            ImportError::UndeclaredVariable { name } => {
                write!(f, "RIF/XML: nothing declares the variable ?{}", name)
            }
            ImportError::TwoContexts { constant } => {
                write!(f, "RIF/XML: a predicate and an individual have the same name: {constant:?}")
            }
            ImportError::UnrecognizedElement { tag } => {
                write!(
                    f,
                    "RIF/XML: unrecognized element <{}> (not in the supported Core grammar)",
                    tag
                )
            }
            ImportError::ValidationFailed(e) => {
                write!(f, "RIF/XML: document failed validation: {}", e)
            }
        }
    }
}

impl std::error::Error for ImportError {}

// ---------------------------------------------------------------------------
// Internal XML tree
// ---------------------------------------------------------------------------

/// A node in the parsed XML tree. We build this from quick-xml events before
/// interpreting — keeps the interpretation code recursive and clean.
struct XmlNode {
    /// The local name (no namespace prefix).
    tag: String,
    /// Accumulated character data content. NOT globally trimmed — whitespace
    /// may be semantically significant (e.g. xsd:string lexical values).
    /// [`constant`] trims it where the datatype says so.
    text: String,
    /// Attributes as `(local_key, value)` pairs.
    attrs: Vec<(String, String)>,
    /// Child elements.
    children: Vec<XmlNode>,
}

impl XmlNode {
    /// Return the value of the first attribute with the given local name.
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// Return the first child with the given tag name, if any.
    fn child(&self, tag: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.tag == tag)
    }

    /// Return all children with the given tag name.
    fn children_named<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |c| c.tag == tag)
    }

    /// The child `tag`, of which there may be only one.
    fn role(&self, tag: &str) -> Result<Option<&XmlNode>, ImportError> {
        let mut matching = self.children.iter().filter(|c| c.tag == tag);
        let first = matching.next();
        if matching.next().is_some() {
            return Err(ImportError::MalformedXml(format!("<{}> has duplicate <{}> elements", self.tag, tag)));
        }
        Ok(first)
    }

    /// The child `tag`, of which there has to be one.
    fn required(&self, tag: &str) -> Result<&XmlNode, ImportError> {
        self.role(tag)?
            .ok_or_else(|| ImportError::MalformedXml(format!("<{}> is missing <{}>", self.tag, tag)))
    }

    /// The child of an element that holds exactly one.
    fn only_child(&self) -> Result<&XmlNode, ImportError> {
        match self.children.as_slice() {
            [one] => Ok(one),
            children => Err(ImportError::MalformedXml(format!(
                "<{}> must have exactly one child element, found {}",
                self.tag,
                children.len()
            ))),
        }
    }

    /// Refuses a child other than `tags`.
    fn only_roles(&self, tags: &[&str]) -> Result<(), ImportError> {
        match self.children.iter().find(|c| !tags.contains(&c.tag.as_str())) {
            Some(other) => Err(unknown(&other.tag)),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// XML tree builder
// ---------------------------------------------------------------------------

/// The RIF namespace IRI every RIF/XML `<Document>` root must be in.
const RIF_NS: &str = "http://www.w3.org/2007/rif#";

/// Maximum element nesting depth accepted by [`parse_xml_tree`].
///
/// The tree builder itself is iterative, but the interpretation that follows
/// ([`Reader`] and the recursive `Drop` of the tree) recurses once per
/// nesting level, so an adversarial document of deeply nested `<And>`/`<Or>`/
/// `<Exists>` would overflow the stack and abort the process. Conformant RIF-Core
/// documents nest a few dozen levels at most; anything deeper is refused
/// fail-closed with [`ImportError::MalformedXml`]. #3359.
const MAX_XML_DEPTH: usize = 256;

/// Fail closed unless an element resolves to the RIF namespace. Every element is
/// checked, not just the root: a descendant that re-declares a foreign default
/// namespace (`<payload xmlns="urn:foreign">`), undeclares it (`xmlns=""`) or
/// rebinds the RIF prefix (`<rif:Group xmlns:rif="urn:foreign">`) leaves RIF, and
/// its local names must not be interpreted with RIF semantics. Resolution (scoping,
/// inheritance, rebinding) is quick-xml's `NsReader`. #3360.
///
/// quick-xml returns the declared namespace value raw, without expanding character
/// or predefined entity references, so `xmlns="http://www.w3.org/2007/rif&#35;"`
/// arrives as the literal `rif&#35;`. The value is unescaped with quick-xml's own
/// `unescape` before comparison (an attribute value's normalized form is what names
/// the namespace); a value that is not UTF-8 or does not unescape is refused.
fn check_rif_namespace(ns: &ResolveResult<'_>, local: &str) -> Result<(), ImportError> {
    match ns {
        ResolveResult::Bound(n) => {
            let raw = std::str::from_utf8(n.as_ref()).map_err(|_| {
                ImportError::MalformedXml(format!(
                    "element <{}> has a namespace that is not valid UTF-8",
                    local
                ))
            })?;
            let resolved = quick_xml::escape::unescape(raw).map_err(|e| {
                ImportError::MalformedXml(format!(
                    "element <{}> has an undecodable namespace <{}>: {}",
                    local, raw, e
                ))
            })?;
            if resolved == RIF_NS {
                Ok(())
            } else {
                Err(ImportError::MalformedXml(format!(
                    "element <{}> is in namespace <{}>, not the RIF namespace <{}>",
                    local, resolved, RIF_NS
                )))
            }
        }
        ResolveResult::Unbound => Err(ImportError::MalformedXml(format!(
            "element <{}> is in no namespace; RIF/XML requires the RIF namespace <{}>",
            local, RIF_NS
        ))),
        ResolveResult::Unknown(p) => Err(ImportError::MalformedXml(format!(
            "element <{}> uses undeclared namespace prefix `{}`",
            local,
            String::from_utf8_lossy(p)
        ))),
    }
}

/// Parse `xml_bytes` into a tree of `XmlNode`s.
///
/// Every element must resolve to the RIF namespace ([`check_rif_namespace`]) and
/// element nesting is capped at [`MAX_XML_DEPTH`]; both fail closed.
///
/// # Whitespace handling
///
/// `trim_text` is NOT enabled globally — whitespace in `<Const>` string literals
/// is semantically significant. [`constant`] trims by the datatype.
fn parse_xml_tree(xml_bytes: &[u8]) -> Result<XmlNode, ImportError> {
    let mut reader = NsReader::from_reader(xml_bytes);
    // Do NOT set trim_text(true): whitespace in xsd:string Consts is preserved.
    // `constant` trims by the datatype.

    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root = None;
    // Puts a whole element into its parent.
    let mut place = |stack: &mut Vec<XmlNode>, node: XmlNode| {
        let node = finished(node)?;
        match stack.last_mut() {
            Some(parent) => parent.children.push(node),
            None if root.is_none() => root = Some(node),
            None => return Err(ImportError::MalformedXml(format!("<{}> comes after the root element", node.tag))),
        }
        Ok(())
    };
    // Adds text to the element that is open.
    let write = |stack: &mut Vec<XmlNode>, text: &str| match stack.last_mut() {
        Some(top) => {
            // Preserve text exactly — do NOT trim here.
            top.text.push_str(text);
            Ok(())
        }
        None if blank(text) => Ok(()),
        None => Err(ImportError::MalformedXml(format!("the text {text:?} is outside the root element"))),
    };

    loop {
        let (ns, event) = reader
            .read_resolved_event()
            .map_err(|e| ImportError::MalformedXml(format!("{}", e)))?;
        match event {
            Event::Start(e) => {
                let local = local_name_str(e.local_name().as_ref());
                check_rif_namespace(&ns, &local)?;
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(ImportError::MalformedXml(format!(
                        "element nesting exceeds the maximum depth of {}",
                        MAX_XML_DEPTH
                    )));
                }
                let attrs = read_attrs(&e)?;
                stack.push(XmlNode { tag: local, text: String::new(), attrs, children: Vec::new() });
            }
            Event::Empty(e) => {
                // Self-closing element — push and immediately pop.
                let local = local_name_str(e.local_name().as_ref());
                check_rif_namespace(&ns, &local)?;
                let attrs = read_attrs(&e)?;
                let node = XmlNode { tag: local, text: String::new(), attrs, children: Vec::new() };
                place(&mut stack, node)?;
            }
            Event::Text(t) => {
                let text = t.decode().map_err(|e| ImportError::MalformedXml(format!("{}", e)))?;
                write(&mut stack, &text)?;
            }
            Event::CData(t) => write(&mut stack, &String::from_utf8_lossy(&t))?,
            Event::End(_) => {
                if let Some(node) = stack.pop() {
                    place(&mut stack, node)?;
                }
            }
            // Entity references (&amp;, &lt;, &#x26;, &#38;, etc.) are surfaced as
            // Event::GeneralRef in quick-xml 0.40+.  Resolve the five predefined XML
            // entities and numeric character references (decimal + hex); unknown general
            // entities are fail-closed (MalformedXml) — we never silently drop bytes.
            //
            Event::GeneralRef(r) => {
                let name =
                    r.decode().map_err(|e| ImportError::MalformedXml(format!("{}", e)))?;
                write(&mut stack, &resolve_xml_entity(&name)?)?;
            }
            Event::Eof => {
                break;
            }
            // Ignore comments, processing instructions, declarations.
            _ => {}
        }
    }

    root.filter(|_| stack.is_empty())
        .ok_or_else(|| ImportError::MalformedXml("unexpected end of document".to_string()))
}

/// Whether `text` is only the white space of XML.
fn blank(text: &str) -> bool {
    text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

/// Checks a whole element: its annotation, and that it has no text beside elements or in a
/// place where RIF has none.
fn finished(node: XmlNode) -> Result<XmlNode, ImportError> {
    let node = without_annotation(node)?;
    let holds_text = ["Const", "Var", "Name", "location", "profile"].contains(&node.tag.as_str());
    if !blank(&node.text) && !(holds_text && node.children.is_empty()) {
        return Err(ImportError::MalformedXml(format!("<{}> can't hold the text {:?}", node.tag, node.text)));
    }
    Ok(node)
}

/// Checks the annotation at the start of an element, `<id>` and `<meta>`, and takes it away.
/// Only the elements for formulas, terms and documents have one; their names start with a
/// capital letter.
fn without_annotation(mut node: XmlNode) -> Result<XmlNode, ImportError> {
    if !node.tag.starts_with(|c: char| c.is_ascii_uppercase()) {
        return Ok(node);
    }
    if node.children.first().is_some_and(|c| c.tag == "id") {
        iri_in(&node.children.remove(0))?;
    }
    if node.children.first().is_some_and(|c| c.tag == "meta") {
        let meta = node.children.remove(0);
        let facts = meta.only_child()?;
        let frames = |all: &Vec<Atom>| all.iter().all(|a| matches!(a, Atom::Frame { .. }));
        if !matches!(facts.tag.as_str(), "Frame" | "And")
            || !Reader::default().condition(facts)?.iter().all(frames)
        {
            return Err(ImportError::MalformedXml("<meta> may only hold frames".to_string()));
        }
    }
    Ok(node)
}

fn local_name_str(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes).unwrap_or("").to_string()
}

/// Resolve one XML entity reference name (as quick-xml 0.40+ hands it out in
/// `Event::GeneralRef`, WITHOUT the surrounding `&`/`;`) to its replacement text.
///
/// Handles:
/// - Five predefined named entities: `amp` → `&`, `lt` → `<`, `gt` → `>`,
///   `quot` → `"`, `apos` → `'`.
/// - Decimal numeric character references: `#38` → `&`.
/// - Hexadecimal numeric character references: `#x26` / `#X26` → `&`.
///
/// Unknown general entities (e.g. `foo` for `&foo;`) → `MalformedXml` (fail-closed;
/// we never silently drop a character).
fn resolve_xml_entity(name: &str) -> Result<String, ImportError> {
    if let Some(rep) = quick_xml::escape::resolve_predefined_entity(name) {
        return Ok(rep.to_string());
    }
    if let Some(rest) = name.strip_prefix('#') {
        let cp = if let Some(hex) = rest.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16)
        } else {
            rest.parse::<u32>()
        }
        .map_err(|_| {
            ImportError::MalformedXml(format!(
                "bad numeric character reference &{};",
                name
            ))
        })?;
        return char::from_u32(cp)
            .map(|c| c.to_string())
            .ok_or_else(|| {
                ImportError::MalformedXml(format!(
                    "numeric character reference &{}; out of Unicode range",
                    name
                ))
            });
    }
    Err(ImportError::MalformedXml(format!(
        "unknown XML entity reference &{};  (RIF/XML fail-closed: only predefined entities \
         and numeric character references are supported)",
        name
    )))
}

fn read_attrs(e: &quick_xml::events::BytesStart<'_>) -> Result<Vec<(String, String)>, ImportError> {
    let mut out = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(|err| ImportError::MalformedXml(format!("{}", err)))?;
        // RIF/XML attributes (`type`, `ordered`, ...) are unqualified. A prefixed
        // attribute (`x:type`) is in some other namespace and a namespace
        // declaration is not content, so neither may be read by its local name.
        let key = match a.key.as_ref() {
            b"xml:lang" => "xml:lang".to_string(),
            _ if a.key.prefix().is_some() || a.key.as_ref() == b"xmlns" => continue,
            _ => local_name_str(a.key.local_name().as_ref()),
        };
        // Unescape the attribute value so that e.g. `type="http://ex/?a=1&amp;b=2"`
        // produces `"http://ex/?a=1&b=2"` rather than the literal `"&amp;"` text.
        // quick_xml::escape::unescape resolves the five predefined XML entities +
        // numeric character references, and returns Err for unknown entities.
        //
        let raw = std::str::from_utf8(&a.value)
            .map_err(|err| ImportError::MalformedXml(format!("{}", err)))?;
        let val = quick_xml::escape::unescape(raw)
            .map(|c| c.into_owned())
            .map_err(|err| ImportError::MalformedXml(format!("{}", err)))?;
        out.push((key, val));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Non-Core element guard
// ---------------------------------------------------------------------------

/// Non-Core / non-monotonic elements that must be rejected immediately.
const NON_CORE_TAGS: &[(&str, &str)] = &[
    ("Naf", "negation-as-failure is not in RIF-Core (monotone)"),
    ("NAF", "negation-as-failure is not in RIF-Core (monotone)"),
    ("Neg", "strong negation is not in RIF-Core"),
    ("Assert", "PRD Assert action is not in RIF-Core"),
    ("Retract", "PRD Retract action is not in RIF-Core"),
    ("Modify", "PRD Modify action is not in RIF-Core"),
    ("Do", "PRD Do action block is not in RIF-Core"),
    ("Act", "PRD Act block is not in RIF-Core"),
];

/// The error for an element that can't stand where it does.
fn unknown(tag: &str) -> ImportError {
    match NON_CORE_TAGS.iter().find(|(t, _)| *t == tag) {
        Some((element, reason)) => {
            ImportError::NonCoreElement { element: element.to_string(), reason: reason.to_string() }
        }
        None => ImportError::UnrecognizedElement { tag: tag.to_string() },
    }
}

// ---------------------------------------------------------------------------
// Terms
// ---------------------------------------------------------------------------

/// The `type` of a `<Const>` that holds an IRI.
const RIF_IRI: &str = "http://www.w3.org/2007/rif#iri";

/// Whether white space around a written form is no part of it: in every datatype of XML
/// Schema except the two that keep it.
fn collapses(datatype: &str) -> bool {
    datatype
        .strip_prefix("http://www.w3.org/2001/XMLSchema#")
        .is_some_and(|name| !matches!(name, "string" | "normalizedString"))
}

fn constant(node: &XmlNode) -> Result<Term, ImportError> {
    node.only_roles(&[])?;
    if node.attr("xml:lang").is_some() {
        // A string with a language is written `abc@en`, of type `rdf:PlainLiteral`.
        return Err(ImportError::MalformedXml("<Const> with an xml:lang attribute".to_string()));
    }
    let text = &node.text;
    Ok(match node.attr("type").unwrap_or("") {
        RIF_IRI => Term::Iri(text.trim().to_string()),
        // Without a type the constant is a string.
        "" => Term::string(text),
        datatype if collapses(datatype) => {
            Term::Lit { lex: text.trim().to_string(), datatype: datatype.to_string() }
        }
        datatype => Term::Lit { lex: text.clone(), datatype: datatype.to_string() },
    })
}

fn variable(node: &XmlNode) -> Result<&str, ImportError> {
    node.only_roles(&[])?;
    Ok(node.text.trim())
}

/// The one `<Const>` in `wrapper`, which has to be an IRI.
fn iri_in(wrapper: &XmlNode) -> Result<String, ImportError> {
    let inner = wrapper.only_child()?;
    match (inner.tag.as_str(), constant(inner)) {
        ("Const", Ok(Term::Iri(iri))) => Ok(iri),
        _ => Err(ImportError::MalformedXml(format!("<{}> does not hold an IRI", wrapper.tag))),
    }
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

/// Reads one rule or condition.
#[derive(Default)]
struct Reader {
    /// The quantified variables around the current element, the innermost last, each with
    /// its name in the rule.
    scope: Vec<(String, String)>,
    /// Every name of a variable in the rule.
    taken: BTreeSet<String>,
    fresh: u32,
}

impl Reader {
    fn new(node: &XmlNode) -> Self {
        fn names(node: &XmlNode, out: &mut BTreeSet<String>) {
            if node.tag == "Var" {
                out.insert(node.text.trim().to_string());
            }
            node.children.iter().for_each(|c| names(c, out));
        }
        let mut reader = Reader::default();
        names(node, &mut reader.taken);
        reader
    }

    /// The names in the `<declare>` children of a quantifier.
    fn declared(node: &XmlNode) -> Result<Vec<String>, ImportError> {
        node.only_roles(&["declare", "formula"])?;
        node.children_named("declare")
            .map(|d| match d.children.as_slice() {
                [var] if var.tag == "Var" => variable(var).map(str::to_string),
                _ => Err(ImportError::MalformedXml(format!(
                    "<declare> in <{}> must hold exactly one <Var>, found {} elements",
                    node.tag,
                    d.children.len()
                ))),
            })
            .collect()
    }

    fn fresh_name(&mut self) -> String {
        loop {
            let name = format!("__ex{}", self.fresh);
            self.fresh += 1;
            if self.taken.insert(name.clone()) {
                return name;
            }
        }
    }

    fn term(&self, node: &XmlNode) -> Result<Term, ImportError> {
        match node.tag.as_str() {
            "Const" => constant(node),
            "Var" => {
                let name = variable(node)?;
                match self.scope.iter().rev().find(|(declared, _)| declared == name) {
                    Some((_, name)) => Ok(Term::Var(name.clone())),
                    None => Err(ImportError::UndeclaredVariable { name: name.to_string() }),
                }
            }
            "List" => {
                node.only_roles(&["items"])?;
                node.role("items")?.map_or(Ok(Vec::new()), |items| self.terms(items)).map(Term::List)
            }
            "External" => {
                let (op, args) = self.call(node, &["Expr"])?;
                Ok(Term::External { op, args })
            }
            other => Err(unknown(other)),
        }
    }

    fn terms(&self, wrapper: &XmlNode) -> Result<Vec<Term>, ImportError> {
        wrapper.children.iter().map(|c| self.term(c)).collect()
    }

    /// The term in the role `tag` of `node`.
    fn term_in(&self, node: &XmlNode, tag: &str) -> Result<Term, ImportError> {
        self.term(node.required(tag)?.only_child()?)
    }

    /// The function or predicate of an `<External>` with its arguments.
    fn call(&self, node: &XmlNode, contents: &[&str]) -> Result<(Builtin, Vec<Term>), ImportError> {
        node.only_roles(&["content"])?;
        let inner = node.required("content")?.only_child()?;
        if !contents.contains(&inner.tag.as_str()) {
            return Err(unknown(&inner.tag));
        }
        let iri = iri_in(inner.required("op")?)?;
        let op = Builtin::from_iri(&iri).ok_or(ImportError::UnknownExternal { iri })?;
        Ok((op, self.args(inner)?))
    }

    /// The arguments of an `<Atom>` or an `<Expr>`.
    fn args(&self, node: &XmlNode) -> Result<Vec<Term>, ImportError> {
        no_named_argument(node.children_named("slot"))?;
        node.only_roles(&["op", "args"])?;
        node.role("args")?.map_or(Ok(Vec::new()), |args| self.terms(args))
    }

    /// The atoms of an atomic formula: one, or one for each slot of a frame.
    fn atoms(&self, node: &XmlNode) -> Result<Vec<Atom>, ImportError> {
        Ok(vec![match node.tag.as_str() {
            "Frame" => return self.frame(node),
            "Atom" => {
                let args = self.args(node)?;
                let op = node.required("op")?.only_child()?;
                match (op.tag.as_str(), constant(op)?) {
                    ("Const", name) if relation_iri(&name, args.len()).is_some() => {
                        Atom::Relation { name, args }
                    }
                    _ => {
                        return Err(ImportError::MalformedXml(
                            "the <op> of an <Atom> must be a constant of type rif:iri or rif:local"
                                .to_string(),
                        ))
                    }
                }
            }
            "Member" => {
                node.only_roles(&["instance", "class"])?;
                Atom::Member { obj: self.term_in(node, "instance")?, class: self.term_in(node, "class")? }
            }
            "Subclass" => {
                node.only_roles(&["sub", "sup"])?;
                Atom::Subclass { sub: self.term_in(node, "sub")?, sup: self.term_in(node, "sup")? }
            }
            "Equal" => {
                node.only_roles(&["left", "right"])?;
                Atom::Equal { left: self.term_in(node, "left")?, right: self.term_in(node, "right")? }
            }
            other => return Err(unknown(other)),
        }])
    }

    /// `o[p1 -> v1 p2 -> v2 …]` is the conjunction of its slots.
    fn frame(&self, node: &XmlNode) -> Result<Vec<Atom>, ImportError> {
        no_named_argument(node.children_named("slot"))?;
        node.only_roles(&["object", "slot"])?;
        let obj = self.term_in(node, "object")?;
        let slots: Vec<Atom> = node
            .children_named("slot")
            .map(|slot| match self.terms(slot)?.as_slice() {
                [pred, val] => {
                    Ok(Atom::Frame { obj: obj.clone(), pred: pred.clone(), val: val.clone() })
                }
                terms => Err(ImportError::MalformedXml(format!(
                    "Frame <slot> must have exactly 2 term children, got {}",
                    terms.len()
                ))),
            })
            .collect::<Result<_, _>>()?;
        if slots.is_empty() {
            return Err(ImportError::MalformedXml("<Frame> is missing <slot>".to_string()));
        }
        Ok(slots)
    }

    /// The conjunctions of which one has to hold. `Or` splits a rule into one for each of
    /// them, and `Exists` disappears because its variables get names of their own.
    fn condition(&mut self, node: &XmlNode) -> Result<Vec<Vec<Atom>>, ImportError> {
        match node.tag.as_str() {
            "And" => {
                node.only_roles(&["formula"])?;
                let mut all = vec![Vec::new()];
                for formula in &node.children {
                    let next = self.condition(formula.only_child()?)?;
                    all = product(&all, &next);
                }
                Ok(all)
            }
            "Or" => {
                node.only_roles(&["formula"])?;
                let mut any = Vec::new();
                for formula in &node.children {
                    any.append(&mut self.condition(formula.only_child()?)?);
                }
                Ok(any)
            }
            "Exists" => {
                let outside = self.scope.len();
                for name in Self::declared(node)? {
                    let fresh = self.fresh_name();
                    self.scope.push((name, fresh));
                }
                let inner = self.condition(node.required("formula")?.only_child()?);
                self.scope.truncate(outside);
                inner
            }
            "External" => {
                let (op, args) = self.call(node, &["Atom", "Expr"])?;
                Ok(vec![vec![Atom::Builtin { op, args }]])
            }
            _ => Ok(vec![self.atoms(node)?]),
        }
    }

    fn sentence(&mut self, node: &XmlNode) -> Result<Vec<Rule>, ImportError> {
        if node.tag != "Forall" {
            return self.clause(node);
        }
        self.scope = Self::declared(node)?.into_iter().map(|name| (name.clone(), name)).collect();
        self.clause(node.required("formula")?.only_child()?)
    }

    fn clause(&mut self, node: &XmlNode) -> Result<Vec<Rule>, ImportError> {
        if node.tag != "Implies" {
            return Ok(self.atoms(node)?.into_iter().map(Rule::fact).collect());
        }
        node.only_roles(&["if", "then"])?;
        let bodies = self.condition(node.required("if")?.only_child()?)?;
        let then = node.required("then")?.only_child()?;
        let head = if then.tag == "And" {
            then.only_roles(&["formula"])?;
            let mut head = Vec::new();
            for formula in &then.children {
                head.append(&mut self.atoms(formula.only_child()?)?);
            }
            head
        } else {
            self.atoms(then)?
        };
        Ok(bodies.into_iter().map(|body| Rule::implies(head.clone(), body)).collect())
    }
}

/// Refuses `p(name -> value …)`.
fn no_named_argument<'a>(mut slots: impl Iterator<Item = &'a XmlNode>) -> Result<(), ImportError> {
    match slots.find_map(|slot| slot.child("Name")) {
        Some(name) => {
            let inner = name.children.first().unwrap_or(name);
            Err(ImportError::NamedArgUniterm { name: inner.text.trim().to_string() })
        }
        None => Ok(()),
    }
}

/// Each conjunction of `a` with each of `b`.
fn product(a: &[Vec<Atom>], b: &[Vec<Atom>]) -> Vec<Vec<Atom>> {
    a.iter().flat_map(|x| b.iter().map(move |y| [x.as_slice(), y].concat())).collect()
}

// ---------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------

/// An `<Import>`.
struct Import {
    location: String,
    /// What an imported graph means, or `None` for a RIF document.
    profile: Option<Profile>,
}

/// What the RDF graphs of a document mean, in the order of the standard, except that
/// `OwlDirect` is only below `OwlRdfBased`. `Generic` leaves the meaning open.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Profile {
    Generic,
    Simple,
    Rdf,
    Rdfs,
    D,
    OwlDirect,
    OwlRdfBased,
}

impl Profile {
    /// The profile with an IRI of today or one of those in the W3C test cases, which are from
    /// an earlier draft.
    fn from_iri(iri: &str) -> Option<Profile> {
        let name = iri
            .strip_prefix("http://www.w3.org/ns/entailment/")
            .or_else(|| iri.strip_prefix("http://www.w3.org/2007/rif-import-profile#"))?;
        Some(match name {
            "Generic" => Profile::Generic,
            "Simple" => Profile::Simple,
            "RDF" => Profile::Rdf,
            "RDFS" => Profile::Rdfs,
            "D" => Profile::D,
            "OWL-Direct" | "OWL-DL" => Profile::OwlDirect,
            "OWL-RDF-Based" | "OWL-Full" => Profile::OwlRdfBased,
            _ => return None,
        })
    }

    /// The semantics that `sparq` has for the profile.
    fn regime(self) -> Option<Regime> {
        match self {
            Profile::Generic | Profile::Simple => Some(Regime::Simple),
            Profile::Rdf => Some(Regime::Rdf),
            Profile::Rdfs => Some(Regime::Rdfs),
            Profile::D | Profile::OwlDirect | Profile::OwlRdfBased => None,
        }
    }
}

/// The rules of one document and its imports.
fn interpret_document(root: &XmlNode) -> Result<(Document, Vec<Import>), ImportError> {
    if root.tag != "Document" {
        return Err(unknown(&root.tag));
    }
    root.only_roles(&["directive", "payload"])?;
    let mut doc = Document::new();
    for payload in root.children_named("payload") {
        payload.only_roles(&["Group"])?;
        for group in &payload.children {
            interpret_group(group, &mut doc)?;
        }
    }
    let mut imports = Vec::new();
    for directive in root.children_named("directive") {
        directive.only_roles(&["Import"])?;
        for import in &directive.children {
            imports.push(interpret_import(import)?);
        }
    }
    Ok((doc, imports))
}

fn interpret_import(node: &XmlNode) -> Result<Import, ImportError> {
    node.only_roles(&["location", "profile"])?;
    // The text itself, or a constant.
    let iri = |wrapper: &XmlNode| match wrapper.children.is_empty() {
        true => Ok(wrapper.text.trim().to_string()),
        false => iri_in(wrapper),
    };
    let location = iri(node.required("location")?)?;
    // Some documents name the dialect of the imported rules.
    let profile = match node.role("profile")?.map(iri).transpose()?.as_deref() {
        None | Some("" | "http://www.w3.org/2007/rif#Core") => None,
        Some(profile) => Some(Profile::from_iri(profile).ok_or_else(|| ImportError::InconsistentImport {
            location: location.clone(),
            reason: format!("<{profile}> is not the profile of an RDF graph"),
        })?),
    };
    Ok(Import { location, profile })
}

/// The document of `xml_bytes` with all that it imports.
fn interpret_closure(
    xml_bytes: &[u8],
    load: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Combination, ImportError> {
    let loaded = |location: &str| {
        load(location).ok_or_else(|| ImportError::ImportDirective { location: location.to_string() })
    };
    let (mut rules, mut taken) = (Document::new(), BTreeSet::new());
    let mut graphs: Vec<(String, Profile)> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut waiting = VecDeque::from([parse_xml_tree(xml_bytes)?]);
    while let Some(root) = waiting.pop_front() {
        let (mut doc, imports) = interpret_document(&root)?;
        // Two documents that use one name for a local constant mean two things.
        doc.rename_locals(&mut taken);
        rules.rules.append(&mut doc.rules);
        for Import { location, profile } in imports {
            match profile {
                Some(profile) => graphs.push((location, profile)),
                None if seen.insert(location.clone()) => waiting.push_back(parse_xml_tree(&loaded(&location)?)?),
                None => {}
            }
        }
    }
    let mut all = Combination::from(rules);
    let Some((location, highest)) = graphs.iter().max_by_key(|(_, p)| *p).cloned() else { return Ok(all) };
    // The strongest profile holds for all graphs.
    if highest == Profile::OwlDirect {
        if let Some((location, _)) = graphs.iter().find(|(_, p)| (Profile::Simple..=Profile::D).contains(p)) {
            return Err(ImportError::InconsistentImport {
                location: location.clone(),
                reason: "no profile is stronger than this one and OWL-Direct".to_string(),
            });
        }
    }
    let Some(regime) = highest.regime() else { return Err(ImportError::UnsupportedProfile { location }) };
    graphs.sort();
    graphs.dedup_by(|a, b| a.0 == b.0);
    for (location, _) in graphs {
        let (dict, triples) = parse_graph(&location, &loaded(&location)?)
            .map_err(|reason| ImportError::MalformedGraph { location: location.clone(), reason })?;
        all.add_graph(regime, &dict, &triples).map_err(|error| ImportError::Graph { location, error })?;
    }
    Ok(all)
}

/// Parses RDF/XML or Turtle, of which N-Triples is a part.
fn parse_graph(location: &str, bytes: &[u8]) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // XML starts with a declaration, a comment or an element with a namespace. The first thing
    // in angle brackets in Turtle is an IRI, which has no space.
    let start = text.trim_start();
    let tag = start.strip_prefix('<').and_then(|rest| rest.split('>').next());
    let xml = tag.is_some_and(|tag| tag.starts_with(['?', '!']) || tag.contains(char::is_whitespace));
    let format = if xml { "rdfxml" } else { "turtle" };
    if oxrdf::NamedNode::new(location).is_ok() {
        Graph::parse_to_triples_with_base(text, format, location)
    } else {
        Graph::parse_to_triples(text, format)
    }
}

fn interpret_group(group: &XmlNode, doc: &mut Document) -> Result<(), ImportError> {
    let sentence = |node: &XmlNode, doc: &mut Document| -> Result<(), ImportError> {
        if node.tag == "Group" {
            return interpret_group(node, doc);
        }
        doc.rules.append(&mut Reader::new(node).sentence(node)?);
        Ok(())
    };
    group.only_roles(&["sentence", "sentences", "Group"])?;
    for child in &group.children {
        match child.tag.as_str() {
            "sentence" => sentence(child.only_child()?, doc)?,
            // Also seen: all sentences in one element, and a group without `<sentence>`.
            "sentences" => child.children.iter().try_for_each(|c| sentence(c, doc))?,
            _ => interpret_group(child, doc)?,
        }
    }
    Ok(())
}

/// Reads a RIF-Core document and checks it with [`Document::validate`].
///
/// An `<Import>` is refused with [`ImportError::ImportDirective`]; [`import_with_closure`]
/// can follow it. The module documentation says what else is refused.
pub fn import(xml_bytes: &[u8]) -> Result<Document, ImportError> {
    let (doc, mut imports) = interpret_document(&parse_xml_tree(xml_bytes)?)?;
    if !imports.is_empty() {
        return Err(ImportError::ImportDirective { location: imports.swap_remove(0).location });
    }
    one_context_each(doc.atoms())?;
    doc.validate().map_err(ImportError::ValidationFailed)?;
    Ok(doc)
}

/// Reads a RIF-Core document together with the documents and the RDF graphs that it imports,
/// directly or through others.
///
/// `resolver` returns the document at a location. An `<Import>` with a `<profile>` is that
/// of an RDF graph, in Turtle, N-Triples or RDF/XML, and the profile says what the graph
/// means. These are the profiles `Simple`, `RDF` and `RDFS` under
/// `http://www.w3.org/ns/entailment/`; the strongest one of all imports holds for all graphs.
/// The profile `Generic`, which leaves the meaning open, is read as `Simple`.
///
/// Local constants and blank nodes of different documents stay apart. An import is refused
///
/// * with [`ImportError::ImportDirective`] when `resolver` doesn't have the document,
/// * with [`ImportError::UnsupportedProfile`] when the strongest profile is one of the
///   datatypes or of OWL,
/// * with [`ImportError::InconsistentImport`] when a profile is not that of an RDF graph, or
///   no profile is the strongest, and
/// * with [`ImportError::Graph`] or [`ImportError::MalformedGraph`] for a graph that
///   cannot be combined with rules or not be read.
///
/// ```rust
/// # #[cfg(feature = "rif-xml")] {
/// use sparq_reason::rif_xml::{import_condition, import_with_closure};
///
/// let document = br#"<Document xmlns="http://www.w3.org/2007/rif#">
///   <directive><Import>
///     <location>http://ex/graph</location>
///     <profile>http://www.w3.org/ns/entailment/RDFS</profile>
///   </Import></directive>
/// </Document>"#;
/// let graph = "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
///              <http://ex/Woman> rdfs:subClassOf <http://ex/Person> .
///              <http://ex/ann> a <http://ex/Woman> .";
/// let all = import_with_closure(document, |_location| Some(graph.into())).unwrap();
/// let person = br#"<Member xmlns="http://www.w3.org/2007/rif#">
///   <instance><Const type="http://www.w3.org/2007/rif#iri">http://ex/ann</Const></instance>
///   <class><Const type="http://www.w3.org/2007/rif#iri">http://ex/Person</Const></class>
/// </Member>"#;
/// assert_eq!(all.entails(&import_condition(person).unwrap()), Ok(Some(true)));
/// # }
/// ```
pub fn import_with_closure<F>(xml_bytes: &[u8], resolver: F) -> Result<Combination, ImportError>
where
    F: Fn(&str) -> Option<Vec<u8>>,
{
    let all = interpret_closure(xml_bytes, &resolver)?;
    one_context_each(all.rules().atoms())?;
    all.document().validate().map_err(ImportError::ValidationFailed)?;
    Ok(all)
}

/// Reads a condition, such as the conclusion of a W3C entailment test, to ask it of a
/// document with [`Document::entails`]. The root is the formula itself, for example an
/// `<And>`, an `<Exists>` or a `<Frame>`.
///
/// ```rust
/// # #[cfg(feature = "rif-xml")] {
/// use sparq_reason::rif_xml::{import, import_condition};
///
/// let atom = |args: &str| format!(
///     r#"<Atom><op><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const></op>
///        <args ordered="yes">{args}</args></Atom>"#
/// );
/// let ns = r#"xmlns="http://www.w3.org/2007/rif#""#;
/// let fact = atom("<Const>a</Const><Const>b</Const><Const>c</Const>");
/// let document = format!(
///     "<Document {ns}><payload><Group><sentence>{fact}</sentence></Group></payload></Document>"
/// );
/// let some = atom("<Const>a</Const><Var>x</Var><Var>y</Var>");
/// let condition = format!(
///     "<Exists {ns}><declare><Var>x</Var></declare><declare><Var>y</Var></declare>
///      <formula>{some}</formula></Exists>"
/// );
/// let document = import(document.as_bytes()).unwrap();
/// let condition = import_condition(condition.as_bytes()).unwrap();
/// assert_eq!(document.entails(&condition), Ok(Some(true)));
/// # }
/// ```
pub fn import_condition(xml_bytes: &[u8]) -> Result<Condition, ImportError> {
    let root = parse_xml_tree(xml_bytes)?;
    let any = Reader::new(&root).condition(&root)?;
    one_context_each(any.iter().flatten())?;
    Ok(Condition { any })
}

/// Refuses a constant that names a predicate and is an individual too. The number of arguments
/// doesn't matter, and a property or a class is an individual.
fn one_context_each<'a>(atoms: impl Iterator<Item = &'a Atom>) -> Result<(), ImportError> {
    let (mut predicates, mut individuals) = (Vec::new(), HashSet::new());
    for atom in atoms {
        let mut each = |term: &Term| {
            term.map_leaves(&mut |leaf| {
                individuals.insert(leaf.clone());
                leaf.clone()
            });
        };
        if let Atom::Relation { name, args } = atom {
            predicates.push(name);
            args.iter().for_each(each);
        } else {
            atom.each_term(&mut each);
        }
    }
    match predicates.into_iter().find(|&name| individuals.contains(name)) {
        Some(constant) => Err(ImportError::TwoContexts { constant: constant.clone() }),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// #3359 — a hostile document of deeply nested `<And>` must be REFUSED
    /// (`MalformedXml`), not overflow the stack and abort the process. Run on the
    /// default test-thread stack.
    #[test]
    fn deeply_nested_and_is_refused_not_stack_overflow() {
        let depth = 200_000;
        let mut xml = String::from(
            "<Document xmlns=\"http://www.w3.org/2007/rif#\"><payload><Group><sentence>\
             <Implies><if>",
        );
        for _ in 0..depth {
            xml.push_str("<And><formula>");
        }
        for _ in 0..depth {
            xml.push_str("</formula></And>");
        }
        xml.push_str("</if><then/></Implies></sentence></Group></payload></Document>");
        match import(xml.as_bytes()) {
            Err(ImportError::MalformedXml(msg)) => {
                assert!(msg.contains("maximum depth"), "unexpected message: {msg}")
            }
            other => panic!("expected a depth refusal, got {other:?}"),
        }
    }

    /// The same guard covers `<Or>` and `<Exists>` (and self-closing leaves).
    #[test]
    fn deeply_nested_or_exists_is_refused() {
        for (open, close) in [
            ("<Or><formula>", "</formula></Or>"),
            (
                "<Exists><declare><Var>z</Var></declare><formula>",
                "</formula></Exists>",
            ),
        ] {
            let depth = 100_000;
            let mut xml = String::from(
                "<Document xmlns=\"http://www.w3.org/2007/rif#\"><payload><Group><sentence>\
                 <Implies><if>",
            );
            for _ in 0..depth {
                xml.push_str(open);
            }
            xml.push_str("<Atom/>");
            for _ in 0..depth {
                xml.push_str(close);
            }
            xml.push_str("</if><then/></Implies></sentence></Group></payload></Document>");
            let res = import(xml.as_bytes());
            assert!(
                matches!(res, Err(ImportError::MalformedXml(ref m)) if m.contains("maximum depth")),
                "{open}: deep nesting must be refused"
            );
        }
    }

    /// A nested body just under the cap (~250 element levels) still imports — and
    /// does not itself overflow the default test-thread stack in a debug build.
    #[test]
    fn near_cap_nested_and_still_imports() {
        let depth = 120;
        let mut xml = String::from(
            "<Document xmlns=\"http://www.w3.org/2007/rif#\"><payload><Group><sentence>\
             <Forall><declare><Var>x</Var></declare><formula><Implies><if>",
        );
        for _ in 0..depth {
            xml.push_str("<And><formula>");
        }
        xml.push_str(
            "<Atom><op><Const type=\"http://www.w3.org/2007/rif#iri\">http://ex/p</Const></op>\
             <args ordered=\"yes\"><Var>x</Var></args></Atom>",
        );
        for _ in 0..depth {
            xml.push_str("</formula></And>");
        }
        xml.push_str(
            "</if><then><Atom><op><Const type=\"http://www.w3.org/2007/rif#iri\">http://ex/q</Const></op>\
             <args ordered=\"yes\"><Var>x</Var></args></Atom></then></Implies></formula></Forall>\
             </sentence></Group></payload></Document>",
        );
        import(xml.as_bytes()).expect("a body just under the depth cap must import");
    }

    /// #3360 — a `<Document>` root with no namespace, or a foreign one, is not
    /// RIF/XML and is refused fail-closed.
    #[test]
    fn non_rif_namespace_root_is_refused() {
        for xml in [
            "<Document><payload><Group></Group></payload></Document>",
            "<Document xmlns=\"http://example.org/not-rif#\"><payload><Group></Group></payload></Document>",
            "<x:Document xmlns:x=\"http://example.org/not-rif#\" xmlns=\"http://www.w3.org/2007/rif#\"><payload><Group></Group></payload></x:Document>",
            "<Document xmlns=\"http://example.org/not-rif#\"/>",
        ] {
            let res = import(xml.as_bytes());
            assert!(
                matches!(res, Err(ImportError::MalformedXml(ref m)) if m.contains("namespace")),
                "a non-RIF-namespace root must be refused: {xml}"
            );
        }
    }

    /// A prefixed root bound to the RIF namespace is accepted.
    #[test]
    fn prefixed_rif_namespace_root_is_accepted() {
        let xml = "<rif:Document xmlns:rif=\"http://www.w3.org/2007/rif#\">\
                   <rif:payload><rif:Group></rif:Group></rif:payload></rif:Document>";
        import(xml.as_bytes()).expect("a prefixed RIF-namespace root must import");
    }

    /// quick-xml hands back namespace declaration values without expanding character
    /// or predefined entity references, so an escaped spelling of the RIF namespace
    /// must be unescaped before comparison (XML namespace normalization).
    #[test]
    fn escaped_rif_namespace_declarations_are_accepted() {
        for xml in [
            "<Document xmlns=\"http://www.w3.org/2007/rif&#35;\"><payload><Group/></payload></Document>",
            "<Document xmlns=\"http://www.w3.org/2007/rif&#x23;\"><payload><Group/></payload></Document>",
            "<rif:Document xmlns:rif=\"http&#58;//www.w3.org/2007/rif&#35;\">\
             <rif:payload><rif:Group/></rif:payload></rif:Document>",
            "<Document xmlns=\"http://www.w3.org/2007/rif#\">\
             <payload xmlns=\"http://www.w3.org/2007/rif&#35;\"><Group/></payload></Document>",
        ] {
            import(xml.as_bytes()).unwrap_or_else(|e| panic!("escaped RIF namespace must import: {xml}: {e:?}"));
        }
    }

    /// An escape that decodes to a namespace other than RIF is still refused, as is
    /// an escape that does not decode at all.
    #[test]
    fn escaped_foreign_namespace_declarations_are_refused() {
        assert_namespace_refused(
            "<Document xmlns=\"http://www.w3.org/2007/rif&#36;\"><payload><Group/></payload></Document>",
            "an escape decoding to `rif$` is not the RIF namespace",
        );
        assert_namespace_refused(
            "<rif:Document xmlns:rif=\"http://www.w3.org/2007/rif#&#35;\">\
             <rif:payload><rif:Group/></rif:payload></rif:Document>",
            "an escape decoding to `rif##` is not the RIF namespace",
        );
        assert_namespace_refused(
            "<Document xmlns=\"http://www.w3.org/2007/rif#\">\
             <payload xmlns=\"http://www.w3.org/2007/rif&amp;\"><Group/></payload></Document>",
            "a predefined entity decoding to `rif&` is not the RIF namespace",
        );
        assert!(
            import(b"<Document xmlns=\"http://www.w3.org/2007/rif&bogus;\"><payload><Group/></payload></Document>")
                .is_err(),
            "an undecodable escape in a namespace must be refused"
        );
    }

    fn assert_namespace_refused(xml: &str, why: &str) {
        let res = import(xml.as_bytes());
        assert!(
            matches!(res, Err(ImportError::MalformedXml(ref m)) if m.contains("namespace")),
            "{why}: got {res:?}"
        );
    }

    /// A descendant that re-declares a FOREIGN default namespace takes its whole
    /// subtree out of RIF; those elements must not be read as RIF syntax even
    /// though the root is in the RIF namespace.
    #[test]
    fn foreign_default_namespace_on_descendant_is_refused() {
        let base = std::str::from_utf8(MINIMAL_RULE_XML).unwrap();
        assert!(import(base.as_bytes()).is_ok(), "control document must import");
        for (from, to) in [
            ("<payload>", "<payload xmlns=\"urn:foreign\">"),
            ("<Group>", "<Group xmlns=\"urn:foreign\">"),
            ("<then>", "<then xmlns=\"urn:foreign\">"),
        ] {
            assert_namespace_refused(
                &base.replacen(from, to, 1),
                &format!("foreign default namespace via {to} must be refused"),
            );
        }
        // Undeclaring the default namespace (xmlns="") also leaves RIF.
        assert_namespace_refused(
            &base.replacen("<Group>", "<Group xmlns=\"\">", 1),
            "an undeclared default namespace must be refused",
        );
    }

    /// A RIF prefix rebound to a foreign namespace below the root must be refused;
    /// rebinding to the RIF namespace itself (or another prefix bound to RIF) is fine.
    #[test]
    fn rebound_prefix_on_descendant_is_refused() {
        let rebound = "<rif:Document xmlns:rif=\"http://www.w3.org/2007/rif#\">\
                       <rif:payload><rif:Group xmlns:rif=\"urn:foreign\"></rif:Group>\
                       </rif:payload></rif:Document>";
        assert_namespace_refused(rebound, "a rebound rif: prefix must be refused");
        let unbound_prefix = "<rif:Document xmlns:rif=\"http://www.w3.org/2007/rif#\">\
                              <x:payload></x:payload></rif:Document>";
        assert!(import(unbound_prefix.as_bytes()).is_err(), "an undeclared prefix must be refused");
        let rebound_to_rif = "<rif:Document xmlns:rif=\"http://www.w3.org/2007/rif#\">\
                              <r:payload xmlns:r=\"http://www.w3.org/2007/rif#\">\
                              <Group xmlns=\"http://www.w3.org/2007/rif#\"></Group>\
                              </r:payload></rif:Document>";
        import(rebound_to_rif.as_bytes()).expect("any binding that resolves to RIF imports");
    }

    /// The full finding: a foreign `<payload>` subtree carrying a rule must not
    /// produce any rule (and hence no conclusions).
    #[test]
    fn foreign_namespace_subtree_produces_no_rules() {
        let base = std::str::from_utf8(MINIMAL_RULE_XML).unwrap();
        let xml = base.replacen("<payload>", "<payload xmlns=\"urn:foreign\">", 1);
        assert!(import(xml.as_bytes()).is_err());
    }

    // ---- XML fixtures -------------------------------------------------------

    const MINIMAL_RULE_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload>
    <Group>
      <sentences>
        <Forall>
          <declare><Var>x</Var></declare>
          <declare><Var>y</Var></declare>
          <formula>
            <Implies>
              <if>
                <Frame>
                  <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Var>y</Var></slot>
                </Frame>
              </if>
              <then>
                <Frame>
                  <object><Var>y</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
                </Frame>
              </then>
            </Implies>
          </formula>
        </Forall>
      </sentences>
    </Group>
  </payload>
</Document>"#;

    const OR_SPLIT_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload>
    <Group>
      <sentences>
        <Forall>
          <declare><Var>x</Var></declare>
          <formula>
            <Implies>
              <if>
                <Or>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/type</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/A</Const></slot>
                    </Frame>
                  </formula>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/type</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/B</Const></slot>
                    </Frame>
                  </formula>
                </Or>
              </if>
              <then>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/type</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/C</Const></slot>
                </Frame>
              </then>
            </Implies>
          </formula>
        </Forall>
      </sentences>
    </Group>
  </payload>
</Document>"#;

    // EXISTS_FLATTEN_XML — used by test_exists_flatten (updated for alpha-rename behavior).
    const EXISTS_FLATTEN_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload>
    <Group>
      <sentences>
        <Forall>
          <declare><Var>x</Var></declare>
          <formula>
            <Implies>
              <if>
                <Exists>
                  <declare><Var>z</Var></declare>
                  <formula>
                    <And>
                      <formula>
                        <Frame>
                          <object><Var>x</Var></object>
                          <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Var>z</Var></slot>
                        </Frame>
                      </formula>
                      <formula>
                        <Frame>
                          <object><Var>z</Var></object>
                          <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/val</Const></slot>
                        </Frame>
                      </formula>
                    </And>
                  </formula>
                </Exists>
              </if>
              <then>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/yes</Const></slot>
                </Frame>
              </then>
            </Implies>
          </formula>
        </Forall>
      </sentences>
    </Group>
  </payload>
</Document>"#;

    const IMPORT_DIRECTIVE_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive>
    <Import>
      <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/rules.rif</Const></location>
    </Import>
  </directive>
  <payload><Group><sentences></sentences></Group></payload>
</Document>"#;

    const NAF_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload>
    <Group>
      <sentences>
        <Forall>
          <declare><Var>x</Var></declare>
          <formula>
            <Implies>
              <if><Naf><formula><Frame><object><Var>x</Var></object><slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/v</Const></slot></Frame></formula></Naf></if>
              <then><Frame><object><Var>x</Var></object><slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/v</Const></slot></Frame></then>
            </Implies>
          </formula>
        </Forall>
      </sentences>
    </Group>
  </payload>
</Document>"#;

    const UNKNOWN_EXTERNAL_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload>
    <Group>
      <sentences>
        <Forall>
          <declare><Var>x</Var></declare>
          <declare><Var>y</Var></declare>
          <formula>
            <Implies>
              <if>
                <And>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Var>y</Var></slot>
                    </Frame>
                  </formula>
                  <formula>
                    <External>
                      <content><Atom>
                        <op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#resembles</Const></op>
                        <args><Var>y</Var><Const type="http://www.w3.org/2001/XMLSchema#string">.*</Const></args>
                      </Atom></content>
                    </External>
                  </formula>
                </And>
              </if>
              <then>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/yes</Const></slot>
                </Frame>
              </then>
            </Implies>
          </formula>
        </Forall>
      </sentences>
    </Group>
  </payload>
</Document>"#;

    // ---- Alpha-rename test fixtures (Fix-1) ---------------------------------

    /// Shadow: Forall ?x: head(?x) :- And(p(?x, v), Exists ?x(q(?x, v)))
    /// The existential ?x shadows the universal ?x — must produce distinct body vars.
    const SHADOW_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <And>
              <formula>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
                </Frame>
              </formula>
              <formula>
                <Exists>
                  <declare><Var>x</Var></declare>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
                    </Frame>
                  </formula>
                </Exists>
              </formula>
            </And>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/h</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Sibling Exists: Forall ?x: head(?x) :- And(Exists ?y(p(?x,?y)), Exists ?y(q(?x,?y)))
    /// Two sibling Exists nodes each declare ?y — must produce TWO distinct fresh vars.
    const SIBLING_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <And>
              <formula>
                <Exists>
                  <declare><Var>y</Var></declare>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>y</Var></slot>
                    </Frame>
                  </formula>
                </Exists>
              </formula>
              <formula>
                <Exists>
                  <declare><Var>y</Var></declare>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Var>y</Var></slot>
                    </Frame>
                  </formula>
                </Exists>
              </formula>
            </And>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Nested Exists: Forall ?x: head(?x) :- Exists ?z(Exists ?z(p(?x,?z)))
    /// Inner Exists ?z must win; outer Exists ?z has no remaining ?z occurrences to rename.
    const NESTED_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Exists>
              <declare><Var>z</Var></declare>
              <formula>
                <Exists>
                  <declare><Var>z</Var></declare>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>z</Var></slot>
                    </Frame>
                  </formula>
                </Exists>
              </formula>
            </Exists>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Non-colliding Exists: Forall ?x: head(?x) :- Exists ?w(p(?x,?w))
    /// ?w does not collide with any other var, but MUST still be renamed unconditionally.
    const NON_COLLIDING_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Exists>
              <declare><Var>w</Var></declare>
              <formula>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>w</Var></slot>
                </Frame>
              </formula>
            </Exists>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Duplicate <if>: Implies with two <if> children — must be rejected (Fix-2).
    const DUPLICATE_IF_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </if>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    // ---- Fix-6 fixtures (multi-Var/empty declare rejection) -----------------

    /// Demonstrated capture case (Opus re-verify): Exists with a single <declare> that
    /// holds TWO <Var> children (?a and ?b). The old filter_map(.first()) silently
    /// dropped ?b, leaving it unrenamed and conflated with the universal ?b.
    /// Fix-6 rejects this with MalformedXml.
    ///
    /// Mutation check: removing the count guard in `parse_condition`'s Exists arm
    /// causes this test to fail — `import` returns `Ok` (accepting the malformed
    /// document and silently dropping the second Var) instead of `Err`.
    const MULTI_VAR_DECLARE_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>b</Var></declare>
      <formula>
        <Implies>
          <if>
            <Exists>
              <declare><Var>a</Var><Var>b</Var></declare>
              <formula>
                <And>
                  <formula>
                    <Frame>
                      <object><Var>b</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/f</Const><Var>a</Var></slot>
                    </Frame>
                  </formula>
                  <formula>
                    <Frame>
                      <object><Var>b</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/g</Const><Var>b</Var></slot>
                    </Frame>
                  </formula>
                </And>
              </formula>
            </Exists>
          </if>
          <then>
            <Frame>
              <object><Var>b</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/h</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Empty <declare/> in an Exists — no <Var> children → Fix-6 rejects with MalformedXml.
    const EMPTY_DECLARE_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Exists>
              <declare/>
              <formula>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
                </Frame>
              </formula>
            </Exists>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    /// Valid multi-declare Exists: two <declare> elements each with exactly one <Var>.
    /// Regression guard: Fix-6 must NOT reject this; both vars must be alpha-renamed
    /// to distinct fresh names (one-Var-per-declare is schema-valid RIF-XML).
    const MULTI_DECLARE_VALID_EXISTS_XML: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Exists>
              <declare><Var>a</Var></declare>
              <declare><Var>b</Var></declare>
              <formula>
                <And>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>a</Var></slot>
                    </Frame>
                  </formula>
                  <formula>
                    <Frame>
                      <object><Var>x</Var></object>
                      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Var>b</Var></slot>
                    </Frame>
                  </formula>
                </And>
              </formula>
            </Exists>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;

    // ---- Tests --------------------------------------------------------------

    /// Minimal document: one rule (Frame body → Frame head). Parse succeeds.
    #[test]
    fn test_minimal_core_doc() {
        let doc = import(MINIMAL_RULE_XML).expect("valid RIF-Core XML");
        assert_eq!(doc.rules.len(), 1, "one rule in the document");
        let rule = &doc.rules[0];
        assert_eq!(rule.head.len(), 1, "one head atom");
        assert_eq!(rule.body.len(), 1, "one body atom");
        // Head: y[q->b]
        assert!(
            matches!(&rule.head[0], Atom::Frame { obj: Term::Var(v), .. } if v == "y"),
            "head object is variable y"
        );
        // Body: a[p->y]
        assert!(
            matches!(&rule.body[0], Atom::Frame { obj: Term::Iri(i), .. } if i == "http://example.org/a"),
            "body object is IRI a"
        );
    }

    /// Or-body with 2 disjuncts → document has TWO rules after Or-split.
    #[test]
    fn test_or_split_into_two_rules() {
        let doc = import(OR_SPLIT_XML).expect("valid RIF-Core XML with Or body");
        assert_eq!(doc.rules.len(), 2, "Or-split must produce one rule per disjunct");
        // Both rules have the same head.
        let head0 = &doc.rules[0].head;
        let head1 = &doc.rules[1].head;
        assert_eq!(head0, head1, "both split rules share the same head");
    }

    /// Exists in body: existential var is alpha-renamed to a fresh name; validation passes.
    ///
    /// After Fix-1 the original var name "z" does NOT appear in the body — it has been
    /// unconditionally renamed to a fresh `__ex` name.
    #[test]
    fn test_exists_flatten() {
        let doc = import(EXISTS_FLATTEN_XML).expect("Exists-flatten with alpha-rename should succeed");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        // Body should have 2 atoms (the And inside the Exists was flattened).
        assert_eq!(rule.body.len(), 2, "both atoms from the Exists body are present");

        // The variable of the `Exists` has a new name.
        let mut names = BTreeSet::new();
        for atom in &rule.body {
            atom.each_term(&mut |t| {
                if let Term::Var(v) = t {
                    names.insert(v.clone());
                }
            });
        }
        assert!(!names.contains("z") && names.iter().any(|v| v.starts_with("__ex")), "{names:?}");
    }

    /// Round-trip: parse minimal XML and verify structural equality with hand-built Document.
    #[test]
    fn test_round_trip_structural_equality() {
        let doc = import(MINIMAL_RULE_XML).expect("minimal doc parses");
        // Compare against hand-built rule. The body has no Exists so alpha-rename is a no-op.
        let expected_head = Atom::Frame {
            obj: Term::Var("y".to_string()),
            pred: Term::Iri("http://example.org/q".to_string()),
            val: Term::Iri("http://example.org/b".to_string()),
        };
        let expected_body = Atom::Frame {
            obj: Term::Iri("http://example.org/a".to_string()),
            pred: Term::Iri("http://example.org/p".to_string()),
            val: Term::Var("y".to_string()),
        };
        assert_eq!(doc.rules.len(), 1);
        assert_eq!(doc.rules[0].head, vec![expected_head]);
        assert_eq!(doc.rules[0].body, vec![expected_body]);
    }

    /// Import directive → ImportError::ImportDirective.
    #[test]
    fn test_reject_import_directive() {
        let err = import(IMPORT_DIRECTIVE_XML).expect_err("Import directive must be rejected");
        assert!(
            matches!(err, ImportError::ImportDirective { .. }),
            "expected ImportDirective, got: {}",
            err
        );
    }

    /// Naf element → ImportError::NonCoreElement.
    #[test]
    fn test_reject_naf() {
        let err = import(NAF_XML).expect_err("Naf must be rejected");
        assert!(
            matches!(err, ImportError::NonCoreElement { ref element, .. } if element == "Naf"),
            "expected NonCoreElement(Naf), got: {}",
            err
        );
    }

    /// External with unknown IRI → ImportError::UnknownExternal.
    #[test]
    fn test_reject_unknown_external() {
        let err = import(UNKNOWN_EXTERNAL_XML).expect_err("unknown External IRI must be rejected");
        assert!(
            matches!(err, ImportError::UnknownExternal { .. }),
            "expected UnknownExternal, got: {}",
            err
        );
    }

    /// Malformed XML → ImportError::MalformedXml.
    #[test]
    fn test_reject_malformed_xml() {
        let err = import(b"not xml <<<").expect_err("malformed XML must be rejected");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml, got: {}",
            err
        );
    }

    /// Or-split mutation spot-check: two rules produce distinct body conditions,
    /// and together entail what we'd expect (verifies the real dispatch path).
    #[test]
    fn test_or_split_mutation_check() {
        let doc = import(OR_SPLIT_XML).expect("or-split doc");
        assert_eq!(doc.rules.len(), 2, "Or produces exactly 2 rules");
        // Rule 0 body: x[type->A]
        let body0 = &doc.rules[0].body;
        let body1 = &doc.rules[1].body;
        // Verify they are DIFFERENT (each disjunct produces a different body).
        assert_ne!(body0, body1, "each disjunct gives a distinct rule body");
        // Verify one body contains A and the other B.
        let has_iri = |body: &Vec<Atom>, iri: &str| {
            body.iter().any(|a| {
                if let Atom::Frame { val: Term::Iri(v), .. } = a { v == iri } else { false }
            })
        };
        let has_a = has_iri(body0, "http://example.org/A")
            || has_iri(body1, "http://example.org/A");
        let has_b = has_iri(body0, "http://example.org/B")
            || has_iri(body1, "http://example.org/B");
        assert!(has_a, "one rule body corresponds to disjunct A");
        assert!(has_b, "one rule body corresponds to disjunct B");
    }

    /// Named-argument uniterm → ImportError::NamedArgUniterm.
    #[test]
    fn test_reject_named_arg_uniterm() {
        // Construct XML with a <slot><Name>...</Name>...</slot> pattern.
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot>
                <Name><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const></Name>
                <Var>x</Var>
              </slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("named-arg uniterm must be rejected");
        assert!(
            matches!(err, ImportError::NamedArgUniterm { .. }),
            "expected NamedArgUniterm, got: {}",
            err
        );
    }

    /// Display impl: each ImportError variant must produce a non-empty string.
    #[test]
    fn test_display_import_error() {
        use crate::rif::RifError;

        let cases: Vec<ImportError> = vec![
            ImportError::MalformedXml("bad".to_string()),
            ImportError::ImportDirective { location: "http://ex/r".to_string() },
            ImportError::NonCoreElement {
                element: "Naf".to_string(),
                reason: "monotone".to_string(),
            },
            ImportError::UnknownExternal { iri: "http://ex/f".to_string() },
            ImportError::NamedArgUniterm { name: "foo".to_string() },
            ImportError::UnrecognizedElement { tag: "Bogus".to_string() },
            ImportError::ValidationFailed(RifError::UnboundHeadVar { var: "x".to_string() }),
        ];
        for e in &cases {
            let s = e.to_string();
            assert!(!s.is_empty(), "Display must be non-empty for {:?}", e);
        }
    }

    /// ValidationFailed: a syntactically valid XML doc that fails range-restriction.
    #[test]
    fn test_reject_validation_failed() {
        // Rule: head var ?y not bound by body.
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <declare><Var>y</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>y</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("unbound head var must be caught by validate");
        assert!(
            matches!(err, ImportError::ValidationFailed(RifError::UnboundHeadVar { .. })),
            "expected ValidationFailed(UnboundHeadVar), got: {}",
            err
        );
    }

    /// A known builtin IRI round-trips correctly.
    #[test]
    fn test_builtin_numeric_add_parses() {
        let b = Builtin::from_iri(
            "http://www.w3.org/2007/rif-builtin-function#numeric-add",
        )
        .expect("numeric-add must map to Builtin::NumericAdd");
        assert_eq!(b, Builtin::NumericAdd);
    }

    // ---- Alpha-rename tests (Fix-1 mandatory) --------------------------------

    /// Test (a): shadow document — Forall ?x: h(?x) :- And(p(?x), Exists ?x(q(?x))).
    /// The existential ?x must be renamed to a fresh name; body vars must be DISTINCT
    /// (NOT [x, x]).
    #[test]
    fn test_alpha_rename_shadow() {
        let doc = import(SHADOW_XML).expect("shadow doc must import with alpha-rename");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.body.len(), 2, "body has two atoms");

        // Collect all variable names from body object positions.
        let body_obj_vars: Vec<String> = rule.body.iter().filter_map(|a| {
            if let Atom::Frame { obj: Term::Var(v), .. } = a { Some(v.clone()) } else { None }
        }).collect();
        assert_eq!(body_obj_vars.len(), 2, "both body atoms have a Var object");

        // The two object vars must be DISTINCT (not both "x").
        let distinct: BTreeSet<_> = body_obj_vars.iter().cloned().collect();
        assert_eq!(distinct.len(), 2,
            "Fix-1: shadow capture — body vars must be distinct after alpha-rename; \
             got {:?} (both are the same var, indicating capture)", body_obj_vars);

        // One must be the universal "x", the other a fresh __ex name.
        assert!(distinct.contains("x"), "universal ?x must still appear in body");
        let has_fresh = distinct.iter().any(|v| v.starts_with("__ex"));
        assert!(has_fresh, "existential ?x must be renamed to a __ex fresh var");
    }

    /// Test (b): sibling Exists — Forall ?x: head :- And(Exists ?y(p(?x,?y)), Exists ?y(q(?x,?y))).
    /// Two sibling Exists each declare ?y — must produce TWO DISTINCT fresh vars.
    #[test]
    fn test_alpha_rename_sibling() {
        let doc = import(SIBLING_EXISTS_XML).expect("sibling exists doc must import");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.body.len(), 2, "body has two atoms (one per sibling Exists)");

        // The val of each body Frame should be a distinct fresh var.
        let fresh_vals: Vec<String> = rule.body.iter().filter_map(|a| {
            if let Atom::Frame { val: Term::Var(v), .. } = a { Some(v.clone()) } else { None }
        }).collect();
        assert_eq!(fresh_vals.len(), 2, "both body atoms have a Var value");

        let distinct: BTreeSet<_> = fresh_vals.iter().cloned().collect();
        assert_eq!(distinct.len(), 2,
            "Fix-1: sibling reuse — two sibling Exists ?y must produce TWO distinct fresh vars; \
             got {:?}", fresh_vals);

        // Both must be fresh __ex names.
        assert!(fresh_vals.iter().all(|v| v.starts_with("__ex")),
            "all existential vars from sibling Exists must be renamed to __ex names");
    }

    /// Test (c): nested Exists — the innermost binder wins.
    /// Exists ?z(Exists ?z(p(?x,?z))): inner Exists ?z is renamed; outer rename has no effect.
    #[test]
    fn test_alpha_rename_nested() {
        let doc = import(NESTED_EXISTS_XML).expect("nested exists doc must import");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        // Only one body atom (the And has been flattened; the nested Exists both removed).
        assert_eq!(rule.body.len(), 1, "single body atom from innermost Exists");

        // The body atom must use a fresh var (not the original "z").
        let z_var = Term::Var("z".to_string());
        let has_z = matches!(&rule.body[0], Atom::Frame { val, .. } if val == &z_var);
        assert!(!has_z, "original 'z' must not appear — innermost Exists renamed it");

        let has_fresh = matches!(&rule.body[0],
            Atom::Frame { val: Term::Var(v), .. } if v.starts_with("__ex"));
        assert!(has_fresh, "innermost ?z must be renamed to a __ex fresh var");
    }

    /// Test (d): non-colliding existential var is UNCONDITIONALLY renamed; validate() passes.
    /// The original ?w does not collide with any other var, but must still be renamed.
    #[test]
    fn test_alpha_rename_non_colliding() {
        let doc = import(NON_COLLIDING_EXISTS_XML)
            .expect("non-colliding exists must import and pass validation");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        assert_eq!(rule.body.len(), 1);

        // ?w must NOT appear under its original name.
        let w_var = Term::Var("w".to_string());
        let has_original_w = matches!(&rule.body[0], Atom::Frame { val, .. } if val == &w_var);
        assert!(!has_original_w,
            "non-colliding existential ?w must be renamed unconditionally (Fix-1)");

        // A fresh __ex var must appear instead.
        let has_fresh = matches!(&rule.body[0],
            Atom::Frame { val: Term::Var(v), .. } if v.starts_with("__ex"));
        assert!(has_fresh, "renamed ?w must appear as a __ex fresh var");

        // Document must still validate (range-restriction holds: head ?x bound by body).
        // The import() call itself called validate(); the fact it returned Ok proves this.
    }

    // ---- Silent-drop / fail-closed tests (Fix-2) ----------------------------

    /// <And> with a non-<formula> child → UnrecognizedElement (not silent drop).
    #[test]
    fn test_silent_drop_stray_child_and() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <And>
              <formula>
                <Frame>
                  <object><Var>x</Var></object>
                  <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
                </Frame>
              </formula>
              <StrayChild/>
            </And>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("stray non-formula child in And must be rejected");
        assert!(
            matches!(err, ImportError::UnrecognizedElement { ref tag } if tag == "StrayChild"),
            "expected UnrecognizedElement(StrayChild), got: {}",
            err
        );
    }

    /// Duplicate <if> in Implies → MalformedXml (fail-closed for single-cardinality).
    #[test]
    fn test_duplicate_if_rejected() {
        let err = import(DUPLICATE_IF_XML).expect_err("duplicate <if> must be rejected");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for duplicate <if>, got: {}",
            err
        );
    }

    // ---- sq-anuo9: surplus-child rejection on single-cardinality wrappers ----
    //
    // On NON-schema-valid input, single-cardinality wrappers reached via the old
    // `.children.first()` silently DROPPED surplus siblings, contradicting the module
    // doc's universal "nothing is silently skipped or dropped". The `<if>` case is the
    // soundness-relevant one — a dropped conjunct WEAKENS the guard → OVER-derivation.
    // Each test is a mutation-check: reverting the corresponding `only_child` call to
    // `.children.first()` makes `import` return `Ok` (silently dropping the surplus),
    // turning the `expect_err`/`unwrap_err` RED. Conformant RIF-XML (exactly one child
    // per wrapper) is unaffected: the paired control in the `<if>` test imports fine, and
    // the full existing suite (MINIMAL_RULE_XML, OR_SPLIT_XML, EXISTS_FLATTEN_XML, …)
    // stays green.

    /// Assert `xml` is rejected with `MalformedXml` whose message mentions `needle`.
    fn assert_surplus_rejected(xml: &[u8], needle: &str) {
        let err = import(xml).unwrap_err();
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml (surplus single-cardinality child), got: {}",
            err
        );
        let msg = err.to_string();
        assert!(
            msg.contains(needle),
            "MalformedXml message must mention {}: {}",
            needle,
            msg
        );
    }

    /// SOUNDNESS (over-derivation): an `<if>` holding TWO condition children must be
    /// rejected. The old `.children.first()` kept only the first `<Frame>` and dropped
    /// the second conjunct, so the imported rule had a strictly WEAKER body (fires on
    /// more inputs) → unsound over-derivation. Fail-closed rejection is correct. The
    /// paired control proves the surplus sibling is the SOLE cause of the rejection.
    #[test]
    fn test_surplus_if_child_rejected_over_derivation() {
        // Malformed: <if> directly contains TWO <Frame> conjuncts (no <And> wrapper).
        let malformed = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w</Const></slot></Frame>
      </if>
      <then>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
      </then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(malformed, "<if>");

        // Control: the SAME rule with a single <if> child imports cleanly — the surplus
        // sibling above is the sole cause of the rejection, not some unrelated defect.
        let control = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
      </if>
      <then>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
      </then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        let doc = import(control).expect("single-child <if> is conformant and must import");
        assert_eq!(doc.rules.len(), 1, "control rule must import as exactly one rule");
    }

    /// `<then>` holding TWO head atoms drops the second (under-derivation) → rejected.
    /// A conjunctive head must be expressed as `<then><And>…</And></then>`, so two bare
    /// `<Frame>` children directly under `<then>` are malformed.
    #[test]
    fn test_surplus_then_child_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
        <Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
      </then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<then>");
    }

    /// A body `<formula>` inside `<And>` holding TWO condition children → rejected
    /// (`parse_formula_child`).
    #[test]
    fn test_surplus_formula_child_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><And>
        <formula>
          <Frame><object><Var>x</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
          <Frame><object><Var>x</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w</Const></slot></Frame>
        </formula>
      </And></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<formula>");
    }

    /// The `<formula>` directly under a `<Forall>` holding a surplus sibling (an
    /// `<Implies>` plus a stray `<Frame>`) → rejected (`parse_sentence` Forall arm).
    #[test]
    fn test_surplus_forall_formula_child_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula>
      <Implies>
        <if><Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
        <then><Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
      </Implies>
      <Frame><object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/t</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/u</Const></slot></Frame>
    </formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<formula>");
    }

    /// A `<formula>` inside a conjunctive HEAD `<And>` holding two head atoms → rejected
    /// (`parse_head`).
    #[test]
    fn test_surplus_head_formula_child_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then><And>
        <formula>
          <Frame><object><Var>x</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
          <Frame><object><Var>x</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
        </formula>
      </And></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<formula>");
    }

    /// A term wrapper `<object>` holding TWO term children → rejected (`parse_first_term`).
    /// Representative of the `<object>/<instance>/<class>/<sub>/<sup>/<left>/<right>` class.
    #[test]
    fn test_surplus_object_term_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/extra</Const>
      </object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<object>");
    }

    /// A term wrapper `<instance>` (Member) holding TWO term children → rejected. Confirms
    /// `parse_first_term` names the ACTUAL wrapper tag, not a hard-coded one.
    #[test]
    fn test_surplus_instance_term_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Member>
      <instance>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/i</Const>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/extra</Const>
      </instance>
      <class><Const type="http://www.w3.org/2007/rif#iri">http://ex/C</Const></class>
    </Member>
  </sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<instance>");
    }

    /// An `<External><content>` holding TWO children → rejected (`parse_external`).
    #[test]
    fn test_surplus_external_content_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><External>
        <content>
          <Atom><op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#is-literal-integer</Const></op>
            <args><Var>x</Var></args></Atom>
          <Atom><op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#is-literal-integer</Const></op>
            <args><Var>x</Var></args></Atom>
        </content>
      </External></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<content>");
    }

    /// An `<External>` `<op>` wrapper holding TWO `<Const>` children → rejected
    /// (`parse_external`).
    #[test]
    fn test_surplus_external_op_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><External>
        <content><Atom>
          <op>
            <Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#is-literal-integer</Const>
            <Const type="http://www.w3.org/2007/rif#iri">http://ex/extra</Const>
          </op>
          <args><Var>x</Var></args>
        </Atom></content>
      </External></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<op>");
    }

    /// A `<sentence>` wrapper holding TWO sentence elements → rejected (`interpret_group`).
    #[test]
    fn test_surplus_sentence_wrapper_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence>
      <Frame><object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s1</Const></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
      <Frame><object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s2</Const></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame>
    </sentence>
  </Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "<sentence>");
    }

    /// A `<declare>` holding a stray NON-`<Var>` sibling → rejected. The earlier Fix-6
    /// filter-to-`<Var>` guard TOLERATED this (it silently ignored the stray `<Const>`);
    /// sq-anuo9 tightens it to "exactly one child, and it must be a `<Var>`". (Forall arm.)
    #[test]
    fn test_declare_stray_nonvar_child_rejected_forall() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var><Const type="http://www.w3.org/2007/rif#iri">http://ex/junk</Const></declare>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "declare");
    }

    /// Same stray-non-`<Var>` tolerance fix in the `<Exists>` (`parse_condition`) arm.
    #[test]
    fn test_declare_stray_nonvar_child_rejected_exists() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Exists>
        <declare><Var>a</Var><Const type="http://www.w3.org/2007/rif#iri">http://ex/junk</Const></declare>
        <formula><Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>a</Var></slot></Frame></formula>
      </Exists></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_surplus_rejected(xml, "declare");
    }

    // ---- Const whitespace round-trip (Fix-3) ---------------------------------

    /// xsd:string lexical value with surrounding whitespace must round-trip exactly.
    /// The old trim_text(true) was stripping leading/trailing spaces from string literals.
    #[test]
    fn test_const_string_whitespace_roundtrip() {
        // Bare Frame fact: object, slot pred (IRI), slot val (xsd:string with whitespace).
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <Const type="http://www.w3.org/2001/XMLSchema#string"> a  b </Const>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("valid doc with xsd:string whitespace value");
        assert_eq!(doc.rules.len(), 1);
        // The fact's head atom contains the string Const in the val position.
        let atom = &doc.rules[0].head[0];
        if let Atom::Frame { val, .. } = atom {
            assert_eq!(
                val,
                &Term::Lit {
                    lex: " a  b ".to_string(),
                    datatype: "http://www.w3.org/2001/XMLSchema#string".to_string(),
                },
                "xsd:string lexical value must be preserved exactly (Fix-3)"
            );
        } else {
            panic!("expected Frame atom, got {:?}", atom);
        }
    }

    // ---- func:count (ListLength) mapping (Fix-4) ----------------------------

    /// func:count → Builtin::ListLength (was wrongly rejected as UnknownExternal).
    #[test]
    fn test_list_length_func_count_parses() {
        let b = Builtin::from_iri("http://www.w3.org/2007/rif-builtin-function#count")
            .expect("func:count must map to Builtin::ListLength (Fix-4)");
        assert_eq!(b, Builtin::ListLength);
    }

    // ---- Fix-6 tests: <declare> cardinality guard ---------------------------

    /// Test (a) — demonstrated capture case: Exists with a single <declare> holding
    /// TWO <Var> children (?a and ?b) must be rejected (MalformedXml).
    ///
    /// Mutation-check annotation: without the count guard (`var_children.len() != 1`
    /// check removed, reverting to the old `filter_map(.first())` path), `import`
    /// returns `Ok` — it silently accepts the document and drops the second Var,
    /// leaving ?b unrenamed. With the guard this test returns `Err(MalformedXml)`
    /// and the assertion passes; removing the guard causes the `expect_err` to panic
    /// (import returns `Ok`), making the test RED.
    #[test]
    fn test_reject_multi_var_declare_exists() {
        let err = import(MULTI_VAR_DECLARE_EXISTS_XML)
            .expect_err("multi-Var <declare> in Exists must be rejected (Fix-6)");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for multi-Var <declare>, got: {}",
            err
        );
        // Verify the error message names the element for debuggability.
        let msg = err.to_string();
        assert!(
            msg.contains("declare"),
            "error message must mention <declare>: {}",
            msg
        );
    }

    /// Test (b): empty <declare/> in Exists (zero <Var> children) must be rejected.
    #[test]
    fn test_reject_empty_declare_exists() {
        let err = import(EMPTY_DECLARE_EXISTS_XML)
            .expect_err("empty <declare/> in Exists must be rejected (Fix-6)");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for empty <declare/>, got: {}",
            err
        );
        let msg = err.to_string();
        assert!(
            msg.contains("declare"),
            "error message must mention <declare>: {}",
            msg
        );
    }

    /// Test (c): valid one-Var-per-declare multi-declare Exists imports successfully.
    /// Both declared vars must be alpha-renamed to DISTINCT fresh names.
    /// This is the regression guard: Fix-6 must not break schema-valid multi-declare.
    #[test]
    fn test_multi_declare_valid_exists() {
        let doc = import(MULTI_DECLARE_VALID_EXISTS_XML)
            .expect("valid multi-declare Exists (one Var per declare) must import (Fix-6 regression guard)");
        assert_eq!(doc.rules.len(), 1);
        let rule = &doc.rules[0];
        // Body has two atoms (one per declared var in the multi-declare Exists).
        assert_eq!(rule.body.len(), 2, "both atoms from the multi-declare Exists body are present");

        // Neither original var name "a" nor "b" must appear (both unconditionally renamed).
        let a_var = Term::Var("a".to_string());
        let b_var = Term::Var("b".to_string());
        let has_original = rule.body.iter().any(|atom| match atom {
            Atom::Frame { obj, pred, val } => {
                [obj, pred, val].iter().any(|t| *t == &a_var || *t == &b_var)
            }
            Atom::Builtin { args, .. } => args.iter().any(|t| t == &a_var || t == &b_var),
            _ => false,
        });
        assert!(
            !has_original,
            "original vars 'a' and 'b' must be alpha-renamed (Fix-6 regression guard)"
        );

        // Collect all fresh vars from body val positions.
        let fresh_vals: Vec<String> = rule.body.iter().filter_map(|a| {
            if let Atom::Frame { val: Term::Var(v), .. } = a {
                Some(v.clone())
            } else {
                None
            }
        }).collect();
        assert_eq!(fresh_vals.len(), 2, "both body atoms have a Var value (the renamed existentials)");

        // Both must be fresh __ex names AND must be DISTINCT.
        assert!(
            fresh_vals.iter().all(|v| v.starts_with("__ex")),
            "all existential vars must be renamed to __ex fresh names; got {:?}",
            fresh_vals
        );
        let distinct: BTreeSet<_> = fresh_vals.iter().cloned().collect();
        assert_eq!(
            distinct.len(),
            2,
            "the two declared vars must produce TWO distinct fresh names; got {:?}",
            fresh_vals
        );
    }

    // ---- Entity-reference round-trip tests (Fix: GeneralRef + attr unescape) ----
    //
    // These tests cover the three blockers identified by the Opus re-verify:
    //
    //  A. Text entity references in element content:
    //     quick-xml 0.40+ emits &amp;/&lt;/&gt;/&#x26; as Event::GeneralRef, not
    //     part of the adjacent Event::Text.  Before this fix they were silently
    //     dropped (caught by the wildcard `_ => {}` arm), corrupting literal values.
    //
    //  B. Attribute values containing entity references:
    //     `type="http://ex/?a=1&amp;b=2"` kept the literal `"&amp;"` text instead of
    //     the decoded `"&"` because the old read_attrs used `str::from_utf8(&a.value)`
    //     without calling `quick_xml::escape::unescape`.
    //
    //  C. Unknown general entities (&undefined;) must be fail-closed (MalformedXml),
    //     not silently dropped.
    //
    //

    /// Entity references in text content must be decoded correctly.
    ///
    /// Input XML contains `a&amp;b &lt;c&gt; &#x26;d` as the lexical value of an
    /// xsd:string Const.  The decoded value must be exactly `a&b <c> &d`.
    ///
    /// Mutation check annotation: if the `Event::GeneralRef` arm is removed (reverted
    /// to the wildcard `_ => {}`), the GeneralRef events are silently discarded and
    /// the text node accumulates only the adjacent text (`a`, `b `, `c`, ` `, `d`),
    /// producing `"ab c d"` instead of `"a&b <c> &d"`.  The `assert_eq!` below then
    /// fails, turning this test RED.  Restore the `Event::GeneralRef` arm to make it
    /// GREEN again.
    #[test]
    fn test_entity_text_roundtrip() {
        // RIF Document with a bare Frame fact whose val Const is an xsd:string
        // containing &amp;, &lt;, &gt;, and &#x26; (numeric hex char ref).
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <Const type="http://www.w3.org/2001/XMLSchema#string">a&amp;b &lt;c&gt; &#x26;d</Const>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("valid doc with entity references in xsd:string");
        assert_eq!(doc.rules.len(), 1, "one fact rule");
        let atom = &doc.rules[0].head[0];
        if let Atom::Frame { val, .. } = atom {
            assert_eq!(
                val,
                &Term::Lit {
                    lex: "a&b <c> &d".to_string(),
                    datatype: "http://www.w3.org/2001/XMLSchema#string".to_string(),
                },
                "entity references must be decoded: &amp;→& &lt;→< &gt;→> &#x26;→& (Fix: GeneralRef)"
            );
        } else {
            panic!("expected Frame atom, got {:?}", atom);
        }
    }

    /// Attribute values containing entity references must be unescaped.
    ///
    /// A Const with `type="http://ex/dt?a=1&amp;b=2"` (the `&amp;` is an XML entity
    /// reference in the attribute value) must import with datatype IRI
    /// `"http://ex/dt?a=1&b=2"`, not the literal `"&amp;"` text.
    ///
    /// Mutation check annotation: if `read_attrs` is reverted to use
    /// `str::from_utf8(&a.value).to_string()` (without `quick_xml::escape::unescape`),
    /// the datatype will contain the literal `"&amp;"` and the `assert_eq!` will fail.
    #[test]
    fn test_entity_attr_roundtrip() {
        // Bare Frame fact with a typed literal whose datatype IRI contains &amp; in the
        // XML attribute (a query-string separator: `?a=1&amp;b=2`).
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <Const type="http://ex/dt?a=1&amp;b=2">val</Const>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("valid doc with entity in type attribute");
        assert_eq!(doc.rules.len(), 1, "one fact rule");
        let atom = &doc.rules[0].head[0];
        if let Atom::Frame { val, .. } = atom {
            assert_eq!(
                val,
                &Term::Lit {
                    lex: "val".to_string(),
                    datatype: "http://ex/dt?a=1&b=2".to_string(),
                },
                "entity in type attribute must be unescaped: &amp; → & (Fix: attr unescape)"
            );
        } else {
            panic!("expected Frame atom, got {:?}", atom);
        }
    }

    /// An unknown general entity reference (&undefined;) must produce MalformedXml,
    /// never silently drop the reference text.
    #[test]
    fn test_reject_unknown_entity() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <Const type="http://www.w3.org/2001/XMLSchema#string">a&undefined;b</Const>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("unknown entity &undefined; must be rejected (fail-closed)");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for unknown entity, got: {}",
            err
        );
        let msg = err.to_string();
        assert!(
            msg.contains("undefined") || msg.contains("entity"),
            "error message must name the bad entity: {}",
            msg
        );
    }

    /// resolve_xml_entity unit tests — covers predefined entities and numeric refs.
    #[test]
    fn test_resolve_xml_entity_predefined() {
        // Five predefined XML entities.
        assert_eq!(resolve_xml_entity("amp").unwrap(), "&");
        assert_eq!(resolve_xml_entity("lt").unwrap(), "<");
        assert_eq!(resolve_xml_entity("gt").unwrap(), ">");
        assert_eq!(resolve_xml_entity("quot").unwrap(), "\"");
        assert_eq!(resolve_xml_entity("apos").unwrap(), "'");
        // Decimal numeric character reference: &#38; = '&'.
        assert_eq!(resolve_xml_entity("#38").unwrap(), "&");
        // Hexadecimal numeric character reference: &#x26; = '&' (0x26).
        assert_eq!(resolve_xml_entity("#x26").unwrap(), "&");
        // Upper-case X prefix (non-standard but handled defensively).
        assert_eq!(resolve_xml_entity("#X26").unwrap(), "&");
        // Unknown general entity → fail-closed.
        assert!(
            matches!(resolve_xml_entity("undefined"), Err(ImportError::MalformedXml(_))),
            "unknown entity must produce MalformedXml"
        );
    }

    // ---- sq-4l1fj: fail-closed on a DUPLICATE single-cardinality WRAPPER under a parent ----
    //
    // sq-anuo9 (`only_child`) closed the SURPLUS-GRANDCHILDREN class — one wrapper holding two
    // element children. A distinct twin remained: TWO copies of the SAME single-cardinality
    // wrapper under one parent, read via `child()` (find-first), silently took the first and
    // DROPPED the second. A dropped `<formula>` under a `<Forall>` loses a WHOLE RULE; a dropped
    // `<object>`/`<slot>` changes the atom. `unique_child` now rejects the duplicate fail-closed
    // (the parent-level twin of the `<if>`/`<then>` guard already inlined in `parse_implies`).
    //
    // Each test is a MUTATION-CHECK: reverting `unique_child`'s body to the pre-fix first-wins
    // (`Ok(self.children.iter().find(|c| c.tag == tag))`) makes every `import` below return `Ok`
    // (silently taking the first wrapper), flipping the `unwrap_err`/`expect_err` RED. Conformant
    // RIF-XML has at most one of each wrapper, so every valid-document test stays green (the
    // paired controls below import cleanly).

    /// Assert `xml` is rejected with a `MalformedXml` DUPLICATE-wrapper diagnostic naming `tag`.
    /// Asserts the word "duplicate" so the test pins the `unique_child` path specifically (the
    /// `only_child` surplus path says "must have exactly one child element" instead).
    fn assert_duplicate_wrapper_rejected(xml: &[u8], tag: &str) {
        let err = import(xml).unwrap_err();
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml (duplicate single-cardinality wrapper), got: {}",
            err
        );
        let msg = err.to_string();
        assert!(
            msg.contains("duplicate") && msg.contains(tag),
            "MalformedXml must be a DUPLICATE-wrapper diagnostic naming {}: {}",
            tag,
            msg
        );
    }

    /// Parent `<Frame>` — a duplicate `<object>` is rejected; multiple `<slot>` children
    /// are NOW VALID (multi-slot frame desugaring, sq-jsgyn). Paired control: the
    /// single-slot Frame fact imports as exactly one rule.
    ///
    /// Note: the pre-sq-jsgyn behaviour rejected two `<slot>` elements with a
    /// `MalformedXml("Frame has duplicate <slot>…")` error via `unique_child`.
    /// That guard is removed; `<slot>` is now multi-cardinality under `<Frame>`.
    /// `<object>` remains single-cardinality and its duplicate rejection is unchanged.
    #[test]
    fn test_duplicate_frame_object_rejected_multislot_accepted() {
        // Duplicate <object> — STILL rejected (single-cardinality unchanged).
        let dup_object = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s2</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_object, "<object>");

        // Two <slot> children — NOW ACCEPTED as a 2-slot frame (sq-jsgyn).
        // Mutation-check: if parse_frame_atoms is reverted to unique_child("slot",…),
        // this import fails instead of succeeding → expect() panics → test RED.
        let two_slot = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w</Const></slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(two_slot).expect("2-slot Frame bare fact must now import (sq-jsgyn)");
        // A bare 2-slot Frame produces 2 Rule::fact atoms (one per slot).
        assert_eq!(doc.rules.len(), 2, "2-slot bare Frame desugars to 2 facts");

        // Control: single-slot Frame fact imports as exactly one rule.
        let control = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(control).expect("single-slot Frame fact is conformant and must import");
        assert_eq!(doc.rules.len(), 1, "control Frame fact must import as exactly one rule");
    }

    // ---- sq-jsgyn: multi-slot Frame desugaring tests --------------------------
    //
    // These tests cover the multi-slot Frame desugaring introduced by sq-jsgyn.
    // The RIF-Core semantic is: obj[p1->v1 p2->v2] ≡ obj[p1->v1] AND obj[p2->v2].
    // Each test has a mutation-check annotation demonstrating what goes red if the
    // desugaring is reverted (e.g., reverting to unique_child("slot",…) or failing
    // to split into multiple atoms).

    /// **Bare-fact position** — a 2-slot Frame produces 2 `Rule::fact` atoms.
    /// The per-slot atoms share the same `obj` and carry distinct `pred`/`val`.
    ///
    /// Mutation-check: reverting `parse_sentence` bare-Frame arm from
    /// `parse_positive_atoms` back to `parse_positive_atom` (single-atom) breaks
    /// compilation OR causes the test to fail if a single-atom shim is inserted
    /// (it returns one rule with only the first slot → `doc.rules.len() == 1` →
    /// assertion `2` fails → RED). sq-jsgyn
    #[test]
    fn test_multislot_bare_fact_desugars_to_per_slot_facts() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/obj</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p1</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v1</Const></slot>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p2</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v2</Const></slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("2-slot bare Frame must import (sq-jsgyn)");
        // 2 slots → 2 Rule::fact entries.
        assert_eq!(doc.rules.len(), 2, "2-slot Frame desugars to 2 facts");

        // Both rules are ground facts (empty body).
        for rule in &doc.rules {
            assert!(rule.body.is_empty(), "each per-slot fact has an empty body");
        }
        // Both rules have exactly one head atom.
        for rule in &doc.rules {
            assert_eq!(rule.head.len(), 1, "each per-slot fact has one head atom");
        }
        // Collect head atoms and verify they are the expected per-slot frames.
        let heads: Vec<&Atom> = doc.rules.iter().map(|r| &r.head[0]).collect();
        let has_p1 = heads.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/p1" && v == "http://ex/v1")
        });
        let has_p2 = heads.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/p2" && v == "http://ex/v2")
        });
        assert!(has_p1, "per-slot fact for p1->v1 must be present");
        assert!(has_p2, "per-slot fact for p2->v2 must be present");
        // Both share the same object IRI.
        let all_same_obj = heads.iter().all(|a| {
            matches!(a, Atom::Frame { obj: Term::Iri(o), .. } if o == "http://ex/obj")
        });
        assert!(all_same_obj, "all per-slot atoms must share the same obj");
    }

    /// **Body position** — a 2-slot Frame in the body of a rule desugars to a
    /// conjunction of 2 `Atom::Frame` in the rule body (one per slot).
    ///
    /// Mutation-check: reverting the `"Frame"` arm in `parse_condition` from
    /// `parse_frame_atoms` + `BodyCond::And` back to `parse_frame` (single atom)
    /// causes the rule body to contain only 1 atom → `rule.body.len() == 1` →
    /// assertion `2` fails → RED. sq-jsgyn
    #[test]
    fn test_multislot_body_desugars_to_conjunction() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p1</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v1</Const></slot>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p2</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v2</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/yes</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("2-slot Frame in body must import (sq-jsgyn)");
        // Single rule (no Or-split, single head).
        assert_eq!(doc.rules.len(), 1, "2-slot body Frame → 1 rule (no Or-split)");
        let rule = &doc.rules[0];
        // Body: 2 atoms (one per slot).
        assert_eq!(rule.body.len(), 2, "2-slot body Frame desugars to 2 body atoms");
        // Head: 1 atom (the head frame has a single slot).
        assert_eq!(rule.head.len(), 1, "single-slot head produces 1 head atom");
        // Verify the body contains both per-slot atoms.
        let has_p1 = rule.body.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/p1" && v == "http://ex/v1")
        });
        let has_p2 = rule.body.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/p2" && v == "http://ex/v2")
        });
        assert!(has_p1, "body must contain the p1->v1 per-slot atom");
        assert!(has_p2, "body must contain the p2->v2 per-slot atom");
        // Both share the same object variable ?x.
        let all_same_obj = rule.body.iter().all(|a| {
            matches!(a, Atom::Frame { obj: Term::Var(v), .. } if v == "x")
        });
        assert!(all_same_obj, "all per-slot body atoms share obj=?x");
    }

    /// **Head position** — a 2-slot Frame in the head of a rule desugars to 2 head atoms.
    ///
    /// Mutation-check: reverting `parse_head` from `extend(parse_positive_atoms(…))`
    /// back to `push(parse_positive_atom(…))` causes the head to contain only 1 atom
    /// → `rule.head.len() == 1` → assertion `2` fails → RED. sq-jsgyn
    #[test]
    fn test_multislot_head_desugars_to_multiple_head_atoms() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q1</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w1</Const></slot>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q2</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w2</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("2-slot Frame in head must import (sq-jsgyn)");
        assert_eq!(doc.rules.len(), 1, "single rule (single-slot body, no Or-split)");
        let rule = &doc.rules[0];
        // Head: 2 atoms (one per slot).
        assert_eq!(rule.head.len(), 2, "2-slot head Frame desugars to 2 head atoms");
        // Body: 1 atom (single-slot body Frame).
        assert_eq!(rule.body.len(), 1, "single-slot body produces 1 body atom");
        // Verify both head atoms are present with correct pred/val.
        let has_q1 = rule.head.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/q1" && v == "http://ex/w1")
        });
        let has_q2 = rule.head.iter().any(|a| {
            matches!(a, Atom::Frame { pred: Term::Iri(p), val: Term::Iri(v), .. }
                if p == "http://ex/q2" && v == "http://ex/w2")
        });
        assert!(has_q1, "head must contain the q1->w1 per-slot atom");
        assert!(has_q2, "head must contain the q2->w2 per-slot atom");
    }

    /// **Three-slot frame** — regression guard for N>2 slots.
    ///
    /// The desugaring is not limited to exactly 2 slots; a 3-slot frame in a rule
    /// body must produce 3 body atoms. This test prevents a "only handle 2 slots"
    /// regression. sq-jsgyn
    #[test]
    fn test_multislot_three_slots_in_body() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/1</Const></slot>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/b</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/2</Const></slot>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/c</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/3</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/yes</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("3-slot Frame in body must import (sq-jsgyn)");
        assert_eq!(doc.rules.len(), 1, "single rule");
        let rule = &doc.rules[0];
        assert_eq!(rule.body.len(), 3, "3-slot body Frame desugars to 3 body atoms");
        assert_eq!(rule.head.len(), 1, "single-slot head produces 1 head atom");
    }

    /// **Fail-closed: Frame with zero slots** — must be rejected (MalformedXml).
    ///
    /// A `<Frame>` with an `<object>` but no `<slot>` is syntactically malformed
    /// (a frame without slots is meaningless in RIF-Core). Fail-closed rejection.
    ///
    /// Mutation-check: removing the `slots.is_empty()` guard from `parse_frame_atoms`
    /// causes this to return `Ok(vec![])` → a rule with an empty head atom list →
    /// the `expect_err` panics → RED. sq-jsgyn
    #[test]
    fn test_multislot_frame_zero_slots_rejected() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/obj</Const></object>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("Frame with zero slots must be rejected (fail-closed)");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for zero-slot Frame, got: {}",
            err
        );
        let msg = err.to_string();
        assert!(
            msg.contains("slot"),
            "error message must mention <slot>: {}",
            msg
        );
    }

    /// **Fail-closed: named-argument slot in a multi-slot Frame** — the whole Frame is
    /// rejected when ANY slot is a named-argument uniterm, not just the bad slot.
    ///
    /// Mutation-check: removing the `slot.child("Name").is_some()` guard in
    /// `parse_frame_atoms` would allow the named-arg slot to pass through as
    /// a malformed term, corrupting the import silently → `expect_err` panics →
    /// RED. sq-jsgyn
    #[test]
    fn test_multislot_named_arg_slot_rejected() {
        // A 2-slot Frame where the second slot is a named-argument uniterm.
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p1</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v1</Const></slot>
              <slot>
                <Name><Const type="http://www.w3.org/2007/rif#iri">http://ex/named</Const></Name>
                <Var>x</Var>
              </slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/yes</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml)
            .expect_err("named-arg slot in multi-slot Frame must be rejected (fail-closed)");
        assert!(
            matches!(err, ImportError::NamedArgUniterm { .. }),
            "expected NamedArgUniterm for named-arg slot, got: {}",
            err
        );
    }

    /// **Mutation-check (per-slot split is load-bearing):** verifies the desugaring
    /// split is not bypassed by checking that the body atoms carry DIFFERENT predicates.
    /// If the split collapsed to a single atom (e.g., returning only the last slot),
    /// the `pred` distinctness assertion would fail → RED.
    ///
    /// This directly tests the per-slot `atoms.push(…)` loop in `parse_frame_atoms`
    /// is called for EVERY slot, not just one. sq-jsgyn
    #[test]
    fn test_multislot_split_mutation_per_slot_distinctness() {
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Forall>
      <declare><Var>x</Var></declare>
      <formula>
        <Implies>
          <if>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/PRED_A</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/VAL_A</Const></slot>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/PRED_B</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/VAL_B</Const></slot>
            </Frame>
          </if>
          <then>
            <Frame>
              <object><Var>x</Var></object>
              <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/yes</Const></slot>
            </Frame>
          </then>
        </Implies>
      </formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("mutation-check: 2-slot body must import");
        let rule = &doc.rules[0];
        assert_eq!(rule.body.len(), 2, "must have 2 body atoms (per-slot split)");
        // Collect the pred IRIs from body atoms.
        let preds: Vec<String> = rule.body.iter().filter_map(|a| {
            if let Atom::Frame { pred: Term::Iri(p), .. } = a { Some(p.clone()) } else { None }
        }).collect();
        assert_eq!(preds.len(), 2, "both body atoms must be Frame atoms with IRI predicates");
        // The two predicates must be DISTINCT — the per-slot split is the load-bearing mechanism.
        // If the loop was collapsed to a single atom, both preds would be the same → assertion fails.
        assert_ne!(preds[0], preds[1],
            "per-slot split mutation: predicates must differ (PRED_A vs PRED_B); \
             a single-atom collapse would produce identical preds → this assertion fails → RED");
        // Specifically the two expected predicates.
        assert!(preds.contains(&"http://ex/PRED_A".to_string()), "PRED_A must be present");
        assert!(preds.contains(&"http://ex/PRED_B".to_string()), "PRED_B must be present");
    }

    /// Parent `<Member>` — a duplicate `<instance>` OR a duplicate `<class>` is rejected.
    #[test]
    fn test_duplicate_member_wrappers_rejected() {
        let dup_instance = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Member>
      <instance><Const type="http://www.w3.org/2007/rif#iri">http://ex/i</Const></instance>
      <instance><Const type="http://www.w3.org/2007/rif#iri">http://ex/i2</Const></instance>
      <class><Const type="http://www.w3.org/2007/rif#iri">http://ex/C</Const></class>
    </Member>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_instance, "<instance>");

        let dup_class = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Member>
      <instance><Const type="http://www.w3.org/2007/rif#iri">http://ex/i</Const></instance>
      <class><Const type="http://www.w3.org/2007/rif#iri">http://ex/C</Const></class>
      <class><Const type="http://www.w3.org/2007/rif#iri">http://ex/D</Const></class>
    </Member>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_class, "<class>");
    }

    /// Parent `<Subclass>` — a duplicate `<sub>` OR a duplicate `<sup>` is rejected.
    #[test]
    fn test_duplicate_subclass_wrappers_rejected() {
        let dup_sub = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Subclass>
      <sub><Const type="http://www.w3.org/2007/rif#iri">http://ex/A</Const></sub>
      <sub><Const type="http://www.w3.org/2007/rif#iri">http://ex/A2</Const></sub>
      <sup><Const type="http://www.w3.org/2007/rif#iri">http://ex/B</Const></sup>
    </Subclass>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_sub, "<sub>");

        let dup_sup = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Subclass>
      <sub><Const type="http://www.w3.org/2007/rif#iri">http://ex/A</Const></sub>
      <sup><Const type="http://www.w3.org/2007/rif#iri">http://ex/B</Const></sup>
      <sup><Const type="http://www.w3.org/2007/rif#iri">http://ex/C</Const></sup>
    </Subclass>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_sup, "<sup>");
    }

    /// Parent `<Equal>` (in a rule body) — a duplicate `<left>` OR `<right>` is rejected. The
    /// duplicate guard fires at PARSE time, before `Document::validate()` runs, so it is the
    /// error surfaced even though a bare Equal would also fail range/equality validation.
    #[test]
    fn test_duplicate_equal_wrappers_rejected() {
        let dup_left = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Equal>
        <left><Var>x</Var></left>
        <left><Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const></left>
        <right><Const type="http://www.w3.org/2007/rif#iri">http://ex/b</Const></right>
      </Equal></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_left, "<left>");

        let dup_right = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Equal>
        <left><Var>x</Var></left>
        <right><Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const></right>
        <right><Const type="http://www.w3.org/2007/rif#iri">http://ex/b</Const></right>
      </Equal></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_right, "<right>");
    }

    /// Parent `<External>` call — a duplicate `<content>`, `<op>`, OR `<args>` is rejected. The
    /// `<args>` case uses a recognised builtin (`pred:numeric-equal`) so parsing reaches the
    /// args lookup past operator resolution.
    #[test]
    fn test_duplicate_external_wrappers_rejected() {
        let dup_content = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><External>
        <content><Atom><op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#numeric-equal</Const></op><args><Var>x</Var><Var>x</Var></args></Atom></content>
        <content><Atom><op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#numeric-equal</Const></op><args><Var>x</Var><Var>x</Var></args></Atom></content>
      </External></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_content, "<content>");

        let dup_op = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><External>
        <content><Atom>
          <op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#numeric-equal</Const></op>
          <op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#numeric-less-than</Const></op>
          <args><Var>x</Var><Var>x</Var></args>
        </Atom></content>
      </External></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_op, "<op>");

        let dup_args = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><External>
        <content><Atom>
          <op><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif-builtin-predicate#numeric-equal</Const></op>
          <args><Var>x</Var><Var>x</Var></args>
          <args><Var>x</Var><Var>x</Var></args>
        </Atom></content>
      </External></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup_args, "<args>");
    }

    /// Parent `<Forall>` — a duplicate `<formula>` is rejected. This is the highest-severity
    /// case: `child("formula")` first-wins silently DROPPED the second whole rule. Paired
    /// control: a single-`<formula>` Forall imports as exactly one rule.
    #[test]
    fn test_duplicate_forall_formula_rejected_whole_rule_loss() {
        let dup = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup, "<formula>");

        let control = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        let doc = import(control).expect("single-<formula> Forall is conformant and must import");
        assert_eq!(doc.rules.len(), 1, "control Forall must import as exactly one rule");
    }

    /// Parent `<Exists>` (in a rule body) — a duplicate `<formula>` is rejected. A dropped
    /// second `<formula>` silently loses a conjunct of the existential body.
    #[test]
    fn test_duplicate_exists_formula_rejected() {
        let dup = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences><Forall>
    <declare><Var>x</Var></declare>
    <formula><Implies>
      <if><Exists>
        <declare><Var>z</Var></declare>
        <formula><Frame><object><Var>x</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Var>z</Var></slot></Frame></formula>
        <formula><Frame><object><Var>z</Var></object>
          <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Var>x</Var></slot></Frame></formula>
      </Exists></if>
      <then><Frame><object><Var>x</Var></object>
        <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/r</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot></Frame></then>
    </Implies></formula>
  </Forall></sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup, "<formula>");
    }

    /// Parent `<List>` term — a duplicate `<items>` wrapper is rejected (`parse_term`). Not one
    /// of the bead's originally-enumerated seven parents, but the IDENTICAL residual class
    /// (`child("items")` first-wins would silently drop a second `<items>`, changing the list
    /// term); closed here to keep the module-doc universal claim airtight. The `<List>` sits in a
    /// Frame slot value position so `parse_term` reaches it.
    #[test]
    fn test_duplicate_list_items_rejected() {
        let dup = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <List>
          <items><Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const></items>
          <items><Const type="http://www.w3.org/2007/rif#iri">http://ex/b</Const></items>
        </List>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        assert_duplicate_wrapper_rejected(dup, "<items>");

        // Control: a single-<items> List value imports cleanly (List term is supported).
        let control = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://ex/s</Const></object>
      <slot>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const>
        <List>
          <items><Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const></items>
        </List>
      </slot>
    </Frame>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(control).expect("single-<items> List value is conformant and must import");
        assert_eq!(doc.rules.len(), 1, "control List-valued Frame fact must import as one rule");
    }

    // ---- Positional Atom tests (sq-n7y15) -----------------------------------

    /// Non-IRI operator in a positional Atom is rejected fail-closed. sq-n7y15
    #[test]
    fn test_positional_atom_non_iri_op_rejected() {
        // Literal-typed Const (xsd:string) is not a valid predicate IRI.
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Atom>
      <op><Const type="http://www.w3.org/2001/XMLSchema#string">not-an-iri</Const></op>
      <args ordered="yes">
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const>
      </args>
    </Atom>
  </sentences></Group></payload>
</Document>"#;
        let err = import(xml).expect_err("non-IRI Atom operator must be rejected fail-closed");
        assert!(
            matches!(err, ImportError::MalformedXml(_)),
            "expected MalformedXml for non-IRI Atom operator, got: {}",
            err
        );
    }

    /// Positional Atom with variables round-trips through the rule engine (fact + rule).
    /// Proves the REAL path works end-to-end: binary Atom fact asserted, binary Atom rule
    /// body matches it, Frame head derived. sq-n7y15
    #[test]
    fn test_positional_atom_end_to_end_rule_engine() {
        use sparq_core::dict::Dict;
        // Fact: Atom(http://ex/R, http://ex/a, http://ex/b) (binary predicate R(a,b))
        // Rule: Forall ?x ?y: Frame{x relatedTo y} :- Atom(R, x, y)
        // Expected: Frame{a relatedTo b} is derived.
        let xml = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group><sentences>
    <Atom>
      <op><Const type="http://www.w3.org/2007/rif#iri">http://ex/R</Const></op>
      <args ordered="yes">
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/a</Const>
        <Const type="http://www.w3.org/2007/rif#iri">http://ex/b</Const>
      </args>
    </Atom>
    <Forall>
      <declare><Var>x</Var></declare>
      <declare><Var>y</Var></declare>
      <formula><Implies>
        <if>
          <Atom>
            <op><Const type="http://www.w3.org/2007/rif#iri">http://ex/R</Const></op>
            <args ordered="yes"><Var>x</Var><Var>y</Var></args>
          </Atom>
        </if>
        <then>
          <Frame>
            <object><Var>x</Var></object>
            <slot>
              <Const type="http://www.w3.org/2007/rif#iri">http://ex/relatedTo</Const>
              <Var>y</Var>
            </slot>
          </Frame>
        </then>
      </Implies></formula>
    </Forall>
  </sentences></Group></payload>
</Document>"#;
        let doc = import(xml).expect("end-to-end positional Atom document must import");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure must succeed");

        // The triple (http://ex/a, http://ex/relatedTo, http://ex/b) must be in the closure.
        // Use intern_iri — the IRIs are now in the dict after the closure run, so intern
        // returns the existing Id (no new allocation needed). A closure triple [s,p,o]
        // with all three Ids present proves the derivation fired. sq-n7y15
        let s_id = dict.intern_iri("http://ex/a");
        let p_id = dict.intern_iri("http://ex/relatedTo");
        let o_id = dict.intern_iri("http://ex/b");

        assert!(
            closure.iter().any(|t| t[0] == s_id && t[1] == p_id && t[2] == o_id),
            "end-to-end: the derived triple (a, relatedTo, b) must appear in the closure; \
             this proves positional Atom R(a,b) was matched by the rule body and the \
             conclusion Frame was derived"
        );
    }

    /// Direct unit test of the `role` helper — covers all three branches (zero → `None`,
    /// one → `Some`, more-than-one → `Err`) without routing through `import`, so the new code is
    /// directly (not only integration-) covered.
    #[test]
    fn test_role_helper_branches() {
        fn leaf(tag: &str) -> XmlNode {
            XmlNode { tag: tag.to_string(), text: String::new(), attrs: Vec::new(), children: Vec::new() }
        }
        // Children: two <a>, one <b>, zero <c>.
        let parent = XmlNode {
            tag: "Parent".to_string(),
            text: String::new(),
            attrs: Vec::new(),
            children: vec![leaf("a"), leaf("b"), leaf("a")],
        };
        // Exactly one <b> → Ok(Some(<b>)).
        assert!(
            matches!(parent.role("b"), Ok(Some(n)) if n.tag == "b"),
            "exactly one <b> must return Ok(Some)"
        );
        // Zero <c> → Ok(None) (caller keeps its own "missing" diagnostic).
        assert!(
            matches!(parent.role("c"), Ok(None)),
            "absent <c> must return Ok(None), not an error"
        );
        // Two <a> → Err(MalformedXml) naming the tag + "duplicate".
        match parent.role("a") {
            Err(ImportError::MalformedXml(msg)) => {
                assert!(msg.contains("duplicate"), "message must say 'duplicate': {}", msg);
                assert!(msg.contains("<a>"), "message must name <a>: {}", msg);
                assert!(msg.contains("Parent"), "message must name the parent ctx: {}", msg);
            }
            Err(e) => panic!("expected MalformedXml, got a different error: {}", e),
            Ok(_) => panic!("two <a> must be rejected, got Ok"),
        }
    }

    // ---- sq-wbql1: imports-closure consistency check tests ----

    const EMPTY_GROUP_DOC: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group></Group></payload>
</Document>"#;

    const FRAME_FACT_DOC: &[u8] = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence><Frame>
      <object><Const type="http://www.w3.org/2007/rif#iri">http://example.org/a</Const></object>
      <slot><Const type="http://www.w3.org/2007/rif#iri">http://example.org/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://example.org/b</Const></slot>
    </Frame></sentence>
  </Group></payload>
</Document>"#;

    /// A document with no imports imports cleanly via `import_with_closure`.
    #[test]
    fn import_with_closure_no_imports_passes() {
        let result = import_with_closure(FRAME_FACT_DOC, |_| None);
        assert!(result.is_ok(), "no-import doc must pass, got: {:?}", result.err());
    }

    /// A blanket-refused import (resolver returns None) → `ImportDirective` fail-closed.
    /// The import is NOT silently accepted even though the profile check passes.
    #[test]
    fn import_with_closure_unresolvable_import_is_fail_closed() {
        let importing = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/unavailable</Const></location>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        let result = import_with_closure(importing, |_| None);
        assert!(
            matches!(result, Err(ImportError::ImportDirective { .. })),
            "an unresolvable import (resolver returns None) MUST be fail-closed as \
             ImportDirective, got: {:?}",
            result
        );
    }

    /// A non-Core profile import → `InconsistentImport` (genuine detection).
    /// This is the load-bearing invariant for sq-wbql1.
    #[test]
    fn import_with_closure_non_core_profile_is_inconsistent_import() {
        // BLD profile — incompatible with RIF-Core.
        let importing = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/bld</Const></location>
    <profile><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif#BLD</Const></profile>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        // Even with a resolver that provides valid bytes, the profile check fires first.
        let result = import_with_closure(importing, |_| Some(EMPTY_GROUP_DOC.to_vec()));
        assert!(
            matches!(result, Err(ImportError::InconsistentImport { .. })),
            "a BLD-profile import MUST be InconsistentImport (genuine detection), got: {:?}",
            result
        );
    }

    /// A Core-profile import that resolves to a valid RIF-Core document → ACCEPTED.
    /// This is the positive invariant: a consistent import is not spuriously rejected.
    #[test]
    fn import_with_closure_core_profile_consistent_import_is_accepted() {
        let importing = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/ext</Const></location>
    <profile><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif#Core</Const></profile>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        let result = import_with_closure(importing, |loc| {
            if loc == "http://example.org/ext" {
                Some(FRAME_FACT_DOC.to_vec())
            } else {
                None
            }
        });
        assert!(
            result.is_ok(),
            "a Core-profile import resolving to a valid RIF-Core doc MUST be accepted, got: {:?}",
            result.err()
        );
    }

    /// An import resolving to an INVALID RIF-Core document (the imported rules fail
    /// `validate()`) → `ValidationFailed` or `InconsistentImport`. The combined rules
    /// must not silently pass. This exercises the combined-validate path.
    #[test]
    fn import_with_closure_imported_invalid_rules_rejected() {
        // Importing document (no imports, just wraps the import logic).
        let importing = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/bad</Const></location>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        // Imported document: contains a rule with an UNSAFE head variable (UnboundHeadVar).
        // The variable ?y appears in the head but not in the body — range-restriction fails.
        let unsafe_imported = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <payload><Group>
    <sentence>
      <Forall>
        <declare><Var>x</Var></declare>
        <declare><Var>y</Var></declare>
        <formula><Implies>
          <if><Frame>
            <object><Var>x</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/p</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/v</Const></slot>
          </Frame></if>
          <then><Frame>
            <object><Var>y</Var></object>
            <slot><Const type="http://www.w3.org/2007/rif#iri">http://ex/q</Const><Const type="http://www.w3.org/2007/rif#iri">http://ex/w</Const></slot>
          </Frame></then>
        </Implies></formula>
      </Forall>
    </sentence>
  </Group></payload>
</Document>"#;
        let result = import_with_closure(importing, |_| Some(unsafe_imported.to_vec()));
        assert!(
            result.is_err(),
            "importing an unsafe (invalid RIF-Core) document MUST be rejected, got Ok"
        );
    }

    /// MUTATION VERIFY (sq-wbql1): the profile check is NON-VACUOUS — a Core-profile
    /// import is accepted while a BLD-profile import is rejected, proving the check
    /// distinguishes them rather than accepting or rejecting both.
    #[test]
    fn import_with_closure_profile_check_is_non_vacuous_mutation() {
        // ACCEPTED: no profile (absent = Core-compatible).
        let no_profile = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/ext</Const></location>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        let ok = import_with_closure(no_profile, |_| Some(EMPTY_GROUP_DOC.to_vec()));
        assert!(ok.is_ok(), "no-profile import MUST be accepted (mutation check — ok side)");

        // REJECTED: BLD profile.
        let bld_profile = br#"<Document xmlns="http://www.w3.org/2007/rif#">
  <directive><Import>
    <location><Const type="http://www.w3.org/2007/rif#iri">http://example.org/ext</Const></location>
    <profile><Const type="http://www.w3.org/2007/rif#iri">http://www.w3.org/2007/rif#BLD</Const></profile>
  </Import></directive>
  <payload><Group></Group></payload>
</Document>"#;
        let err = import_with_closure(bld_profile, |_| Some(EMPTY_GROUP_DOC.to_vec()));
        assert!(
            matches!(err, Err(ImportError::InconsistentImport { .. })),
            "BLD-profile import MUST be InconsistentImport (mutation check — reject side), got: {:?}",
            err
        );
    }
}
