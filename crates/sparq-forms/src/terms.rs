//! [`TermRef`] to RDF term conversion and SPARQL term rendering.
//!
//! Every component is validated by the matching `oxrdf` constructor, so a
//! deserialized [`TermRef`] can never splice syntax into an update.

use crate::TermRef;
use oxrdf::{BaseDirection, BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};

const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
const RDF_DIR_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString";

pub(crate) fn triple_from_terms([subject, predicate, object]: [Term; 3]) -> Option<Triple> {
    let subject = match subject {
        Term::NamedNode(iri) => NamedOrBlankNode::from(iri),
        Term::BlankNode(node) => node.into(),
        Term::Literal(_) | Term::Triple(_) => return None,
    };
    let Term::NamedNode(predicate) = predicate else {
        return None;
    };
    Some(Triple::new(subject, predicate, object))
}

impl TermRef {
    /// The RDF term this reference names, or a message saying why it names none:
    /// an invalid IRI (term or datatype), blank-node label, language tag or direction,
    /// triple-term text that is not exactly one RDF 1.2 triple term, or an
    /// unknown `kind`.
    pub fn to_term(&self) -> Result<Term, String> {
        if self.kind != "literal"
            && (self.language.is_some() || self.direction.is_some() || self.datatype.is_some())
        {
            return Err("Only literals can have a language, direction or datatype".into());
        }
        match self.kind.as_str() {
            "iri" => NamedNode::new(&self.value)
                .map(Term::from)
                .map_err(|_| format!("<{}> is not an absolute IRI", self.value)),
            "bnode" => blank_node(&self.value)
                .map(Term::from)
                .ok_or_else(|| format!("_:{} is not a blank-node label", self.value)),
            "literal" => self.to_literal().map(Term::from),
            "triple" => parse_triple_term(&self.value)
                .map(Term::from)
                .ok_or_else(|| "The text is not one RDF 1.2 triple term".to_string()),
            other => Err(format!("Unknown term kind {other:?}")),
        }
    }

    /// A reified triple can mention the very same nodes as the rest of the form.
    pub(crate) fn map_blank_nodes(&mut self, mut map: impl FnMut(&str) -> String) {
        if self.kind == "bnode" {
            self.value = map(&self.value);
        } else if self.kind == "triple" && self.value.contains("_:") {
            let Ok(mut term) = self.to_term() else { return };
            let mut current = &mut term;
            while let Term::Triple(triple) = current {
                if let NamedOrBlankNode::BlankNode(node) = &mut triple.subject {
                    *node = BlankNode::new_unchecked(map(node.as_str()));
                }
                current = &mut triple.object;
            }
            if let Term::BlankNode(node) = current {
                *node = BlankNode::new_unchecked(map(node.as_str()));
            }
            self.value = term.to_string();
        }
    }

    fn to_literal(&self) -> Result<Literal, String> {
        if let Some(language) = &self.language {
            let expected = if self.direction.is_some() {
                RDF_DIR_LANG_STRING
            } else {
                RDF_LANG_STRING
            };
            if self.datatype.as_deref().is_some_and(|dt| dt != expected) {
                return Err("The datatype does not match the language and direction".into());
            }
            let direction = match self.direction.as_deref() {
                None => {
                    return Literal::new_language_tagged_literal(&self.value, language)
                        .map_err(|_| format!("{language:?} is not a language tag"))
                }
                Some("ltr") => BaseDirection::Ltr,
                Some("rtl") => BaseDirection::Rtl,
                Some(other) => return Err(format!("{other:?} is not a text direction")),
            };
            return Literal::new_directional_language_tagged_literal(
                &self.value,
                language,
                direction,
            )
            .map_err(|_| format!("{language:?} is not a language tag"));
        }
        if self.direction.is_some() {
            return Err("A text direction needs a language tag".to_string());
        }
        match self.datatype.as_deref() {
            None => Ok(Literal::new_simple_literal(&self.value)),
            Some(RDF_LANG_STRING | RDF_DIR_LANG_STRING) => {
                Err("This text needs a language tag".to_string())
            }
            Some(datatype) => NamedNode::new(datatype)
                .map(|datatype| Literal::new_typed_literal(&self.value, datatype))
                .map_err(|_| format!("<{datatype}> is not an absolute datatype IRI")),
        }
    }
}

/// Renders a term for a SPARQL template or pattern. `blank` names each blank
/// node, also inside triple terms: `_:label`, or the variable bound to it.
#[cfg(feature = "review")]
pub(crate) fn render_term(term: &Term, blank: &impl Fn(&BlankNode) -> String) -> String {
    match term {
        Term::NamedNode(iri) => iri.to_string(),
        Term::BlankNode(node) => blank(node),
        Term::Literal(literal) => render_literal(literal),
        Term::Triple(triple) => format!(
            "<<( {} {} {} )>>",
            render_subject(&triple.subject, blank),
            triple.predicate,
            render_term(&triple.object, blank)
        ),
    }
}

#[cfg(feature = "review")]
pub(crate) fn render_subject(
    subject: &NamedOrBlankNode,
    blank: &impl Fn(&BlankNode) -> String,
) -> String {
    match subject {
        NamedOrBlankNode::NamedNode(iri) => iri.to_string(),
        NamedOrBlankNode::BlankNode(node) => blank(node),
    }
}

/// Collects the blank nodes of a term, also inside triple terms.
#[cfg(feature = "review")]
pub(crate) fn blank_nodes_of<'a>(term: &'a Term, out: &mut Vec<&'a BlankNode>) {
    match term {
        Term::BlankNode(node) => out.push(node),
        Term::Triple(triple) => {
            if let NamedOrBlankNode::BlankNode(node) = &triple.subject {
                out.push(node);
            }
            blank_nodes_of(&triple.object, out);
        }
        Term::NamedNode(_) | Term::Literal(_) => {}
    }
}

#[cfg(feature = "review")]
fn render_literal(literal: &Literal) -> String {
    let text = format!("\"{}\"", escape_literal(literal.value()));
    if let Some(language) = literal.language() {
        let direction = match literal.direction() {
            Some(BaseDirection::Ltr) => "--ltr",
            Some(BaseDirection::Rtl) => "--rtl",
            None => "",
        };
        format!("{text}@{language}{direction}")
    } else if literal.datatype() == oxrdf::vocab::xsd::STRING {
        text
    } else {
        format!("{text}^^{}", literal.datatype())
    }
}

/// Parses N-Triples text holding exactly one RDF 1.2 triple term.
///
/// Hand-written rather than `oxrdf::Term::from_str`, which rejects valid
/// blank-node labels with internal dots (`_:a..b`). Every component is still
/// validated by the matching `oxrdf` constructor, so anything that is not one
/// well-formed triple term (and nothing else) yields `None`.
fn parse_triple_term(text: &str) -> Option<Triple> {
    let mut parser = TermParser {
        rest: text,
        depth: 0,
    };
    let triple = parser.triple_term()?;
    skip_ws(parser.rest).is_empty().then_some(triple)
}

/// Maximum `<<(` nesting, matching `MAX_TRIPLE_TERM_DEPTH` in sparq-core's
/// N-Triples parser, so deep input fails closed instead of overflowing the stack.
pub(crate) const MAX_TRIPLE_TERM_DEPTH: usize = 128;

struct TermParser<'a> {
    rest: &'a str,
    depth: usize,
}

impl TermParser<'_> {
    fn eat(&mut self, token: &str) -> Option<()> {
        self.rest = skip_ws(self.rest).strip_prefix(token)?;
        Some(())
    }

    fn triple_term(&mut self) -> Option<Triple> {
        self.eat("<<(")?;
        self.depth += 1;
        if self.depth > MAX_TRIPLE_TERM_DEPTH {
            return None;
        }
        let subject: NamedOrBlankNode = match skip_ws(self.rest).chars().next()? {
            '<' => self.iri()?.into(),
            '_' => self.blank_node()?.into(),
            _ => return None,
        };
        let predicate = self.iri()?;
        let object = self.object()?;
        self.eat(")>>")?;
        self.depth -= 1;
        Some(Triple::new(subject, predicate, object))
    }

    fn object(&mut self) -> Option<Term> {
        let rest = skip_ws(self.rest);
        Some(if rest.starts_with("<<(") {
            self.triple_term()?.into()
        } else if rest.starts_with('<') {
            self.iri()?.into()
        } else if rest.starts_with('_') {
            self.blank_node()?.into()
        } else if rest.starts_with('"') {
            self.literal()?.into()
        } else {
            return None;
        })
    }

    fn iri(&mut self) -> Option<NamedNode> {
        self.eat("<")?;
        let end = self.rest.find('>')?;
        let raw = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        NamedNode::new(unescape(raw, false)?).ok()
    }

    fn blank_node(&mut self) -> Option<BlankNode> {
        self.eat("_:")?;
        // The label token ends at the first character BLANK_NODE_LABEL cannot
        // contain; `blank_node` then checks the full production.
        let end = self
            .rest
            .find(|c: char| !(is_pn_chars(c) || c == '.'))
            .unwrap_or(self.rest.len());
        let label = &self.rest[..end];
        self.rest = &self.rest[end..];
        blank_node(label)
    }

    fn literal(&mut self) -> Option<Literal> {
        self.eat("\"")?;
        let mut end = None;
        let mut escaped = false;
        for (i, c) in self.rest.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => {
                    end = Some(i);
                    break;
                }
                // STRING_LITERAL_QUOTE forbids raw line breaks.
                '\n' | '\r' => return None,
                _ => {}
            }
        }
        let end = end?;
        let value = unescape(&self.rest[..end], true)?;
        // N-Triples allows whitespace between the string and its suffix.
        self.rest = skip_ws(&self.rest[end + 1..]);
        if let Some(tagged) = self.rest.strip_prefix('@') {
            let end = tagged
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .unwrap_or(tagged.len());
            let tag = &tagged[..end];
            self.rest = &tagged[end..];
            match tag.split_once("--") {
                Some((language, "ltr")) => Literal::new_directional_language_tagged_literal(
                    value,
                    language,
                    BaseDirection::Ltr,
                )
                .ok(),
                Some((language, "rtl")) => Literal::new_directional_language_tagged_literal(
                    value,
                    language,
                    BaseDirection::Rtl,
                )
                .ok(),
                Some(_) => None,
                None => Literal::new_language_tagged_literal(value, tag).ok(),
            }
        } else if let Some(datatype) = self.rest.strip_prefix("^^") {
            self.rest = skip_ws(datatype);
            if !self.rest.starts_with('<') {
                return None;
            }
            Some(Literal::new_typed_literal(value, self.iri()?))
        } else {
            Some(Literal::new_simple_literal(value))
        }
    }
}

/// Skips N-Triples whitespace (`WS ::= #x20 | #x9`), and nothing else.
fn skip_ws(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// Builds a blank node whose label matches the N-Triples / SPARQL
/// `BLANK_NODE_LABEL` production. `oxrdf::BlankNode::new` is more lenient
/// (it accepts `a:b`, which SPARQL rejects), so the grammar is checked here
/// first, for direct and nested terms alike. Internal dots stay valid.
fn blank_node(label: &str) -> Option<BlankNode> {
    let mut chars = label.chars();
    let first = chars.next()?;
    let valid = (is_pn_chars_u(first) || first.is_ascii_digit())
        && chars.all(|c| is_pn_chars(c) || c == '.')
        && !label.ends_with('.');
    valid.then(|| BlankNode::new(label).ok())?
}

fn is_pn_chars_u(c: char) -> bool {
    c == '_'
        || c.is_ascii_alphabetic()
        || matches!(c,
            '\u{C0}'..='\u{D6}'
            | '\u{D8}'..='\u{F6}'
            | '\u{F8}'..='\u{2FF}'
            | '\u{370}'..='\u{37D}'
            | '\u{37F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}'
            | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}'
            | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}'
            | '\u{FDF0}'..='\u{FFFD}'
            | '\u{10000}'..='\u{EFFFF}')
}

fn is_pn_chars(c: char) -> bool {
    is_pn_chars_u(c)
        || c == '-'
        || c.is_ascii_digit()
        || matches!(c, '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// Decodes `\uXXXX` / `\UXXXXXXXX` (and, in strings, ECHAR) escapes.
fn unescape(raw: &str, string: bool) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits = match chars.next()? {
            'u' => 4,
            'U' => 8,
            e if string => {
                out.push(match e {
                    't' => '\t',
                    'b' => '\u{8}',
                    'n' => '\n',
                    'r' => '\r',
                    'f' => '\u{c}',
                    '"' | '\'' | '\\' => e,
                    _ => return None,
                });
                continue;
            }
            _ => return None,
        };
        let hex: String = chars.by_ref().take(digits).collect();
        if hex.len() != digits || !hex.chars().all(|h| h.is_ascii_hexdigit()) {
            return None;
        }
        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
    }
    Some(out)
}

#[cfg(feature = "review")]
fn escape_literal(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '\\' => "\\\\".to_string(),
            '"' => "\\\"".to_string(),
            '\n' => "\\n".to_string(),
            '\r' => "\\r".to_string(),
            '\t' => "\\t".to_string(),
            '\u{8}' => "\\b".to_string(),
            '\u{c}' => "\\f".to_string(),
            c if c < '\u{20}' => unicode_escape(c),
            c => c.to_string(),
        })
        .collect()
}

#[cfg(feature = "review")]
fn unicode_escape(c: char) -> String {
    let n = c as u32;
    if n <= 0xffff {
        format!("\\u{n:04X}")
    } else {
        format!("\\U{n:08X}")
    }
}
