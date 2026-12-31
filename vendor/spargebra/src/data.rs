//! A fast reader for the data of `INSERT DATA` and `DELETE DATA` (SPARQ-PATCHES.md §31).
//!
//! It reads IRIs, prefixed names, labelled blank nodes, literals, `;`, `,` and `GRAPH` in one pass
//! over the bytes. For everything else, also for every error, it returns `None`, and then the
//! grammar reads the block from its start. What it returns is what the grammar returns.

use super::{ParserState, unescape_string};
use crate::term::{GraphName, GroundQuad, GroundTerm, Quad};
use oxilangtag::LanguageTag;
use oxiri::Iri;
use oxrdf::vocab::{rdf, xsd};
use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term};

/// The quads of a data block.
pub(super) trait DataQuad: Sized {
    fn new(
        subject: NamedOrBlankNode,
        predicate: NamedNode,
        object: Term,
        graph_name: GraphName,
    ) -> Option<Self>;
}

impl DataQuad for Quad {
    fn new(
        subject: NamedOrBlankNode,
        predicate: NamedNode,
        object: Term,
        graph_name: GraphName,
    ) -> Option<Self> {
        Some(Self { subject, predicate, object, graph_name })
    }
}

impl DataQuad for GroundQuad {
    fn new(
        subject: NamedOrBlankNode,
        predicate: NamedNode,
        object: Term,
        graph_name: GraphName,
    ) -> Option<Self> {
        let NamedOrBlankNode::NamedNode(subject) = subject else {
            return None;
        };
        let object = match object {
            Term::NamedNode(object) => GroundTerm::NamedNode(object),
            Term::Literal(object) => GroundTerm::Literal(object),
            _ => return None,
        };
        Some(Self { subject, predicate, object, graph_name })
    }
}

/// Reads the block that starts with the brace at `start`. Returns its quads and where it ends.
pub(super) fn read<Q: DataQuad>(
    text: &str,
    start: usize,
    state: &mut ParserState,
) -> Option<(Vec<Q>, usize)> {
    #[cfg(test)]
    if tests::GRAMMAR_ONLY.get() {
        return None;
    }
    let left = state.expansion_left;
    if state.hit_expansion_limit || state.bgp_start.is_some() {
        return None;
    }
    let mut reader = Reader { text, bytes: text.as_bytes(), at: start, state, prefixes: Vec::new() };
    let quads = reader.block();
    let end = reader.at;
    if quads.is_none() {
        // The grammar counts, and reports, everything again.
        state.expansion_left = left;
        state.hit_expansion_limit = false;
    }
    Some((quads?, end))
}

struct Reader<'a, 's> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    state: &'s mut ParserState,
    /// The prefixes used so far.
    prefixes: Vec<Prefix<'a>>,
}

struct Prefix<'a> {
    name: &'a str,
    iri: String,
    /// The IRI stays valid with letters and digits after it.
    open: bool,
}

impl<'a> Reader<'a, '_> {
    /// `"{" TriplesTemplate? ( QuadsNotTriples "."? TriplesTemplate? )* "}"`
    fn block<Q: DataQuad>(&mut self) -> Option<Vec<Q>> {
        let mut quads = Vec::new();
        self.expect(b'{')?;
        loop {
            self.triples(&GraphName::DefaultGraph, &mut quads)?;
            if self.eat(b'}') {
                return Some(quads);
            }
            // `GRAPH` and then an IRI, which `triples` has left alone.
            self.at += 5;
            self.skip_space();
            let graph_name = self.iri()?;
            let length = graph_name.as_str().len();
            let graph_name = GraphName::NamedNode(graph_name);
            self.skip_space();
            self.expect(b'{')?;
            let before = quads.len();
            self.triples(&graph_name, &mut quads)?;
            self.expect(b'}')?;
            self.state.charge(length.saturating_mul(quads.len() - before)).ok()?;
            self.skip_space();
            self.eat(b'.');
        }
    }

    /// `TriplesTemplate?`, up to the brace or the `GRAPH` after it.
    fn triples<Q: DataQuad>(&mut self, graph_name: &GraphName, quads: &mut Vec<Q>) -> Option<()> {
        loop {
            self.skip_space();
            if self.peek() == Some(b'}') || self.graph_keyword() {
                return Some(());
            }
            self.triples_of_subject(graph_name, quads)?;
            if !self.eat(b'.') {
                return (self.peek() == Some(b'}') || self.graph_keyword()).then_some(());
            }
        }
    }

    fn triples_of_subject<Q: DataQuad>(
        &mut self,
        graph_name: &GraphName,
        quads: &mut Vec<Q>,
    ) -> Option<()> {
        let subject: NamedOrBlankNode = if self.peek()? == b'_' {
            self.blank_node()?.into()
        } else {
            self.iri()?.into()
        };
        let length = match &subject {
            NamedOrBlankNode::NamedNode(subject) => subject.as_str().len(),
            NamedOrBlankNode::BlankNode(subject) => subject.as_str().len(),
        };
        loop {
            self.skip_space();
            let predicate = self.verb()?;
            let copied = length + predicate.as_str().len();
            loop {
                self.skip_space();
                let object = self.object()?;
                self.state.charge(copied).ok()?;
                self.skip_space();
                match self.peek()? {
                    b',' => {
                        self.at += 1;
                        quads.push(Q::new(
                            subject.clone(),
                            predicate.clone(),
                            object,
                            graph_name.clone(),
                        )?);
                    }
                    b';' => {
                        quads.push(Q::new(subject.clone(), predicate, object, graph_name.clone())?);
                        break;
                    }
                    _ => {
                        quads.push(Q::new(subject, predicate, object, graph_name.clone())?);
                        return Some(());
                    }
                }
            }
            while self.eat(b';') {
                self.skip_space();
            }
            if matches!(self.peek()?, b'.' | b'}') {
                return Some(());
            }
        }
    }

    fn verb(&mut self) -> Option<NamedNode> {
        let after = self.bytes.get(self.at + 1)?;
        if self.peek() == Some(b'a') && matches!(after, b' ' | b'\t' | b'\r' | b'\n' | b'<' | b'"') {
            self.at += 1;
            return Some(rdf::TYPE.into_owned());
        }
        self.iri()
    }

    fn object(&mut self) -> Option<Term> {
        Some(match self.peek()? {
            quote @ (b'"' | b'\'') => self.string_literal(quote)?.into(),
            b'0'..=b'9' | b'+' | b'-' | b'.' => self.number()?.into(),
            b'_' => self.blank_node()?.into(),
            b't' | b'T' | b'f' | b'F' => match self.boolean() {
                Some(literal) => literal.into(),
                None => self.iri()?.into(),
            },
            _ => self.iri()?.into(),
        })
    }

    /// An IRI in angle brackets or a prefixed name.
    fn iri(&mut self) -> Option<NamedNode> {
        if !self.eat(b'<') {
            return self.prefixed_name();
        }
        let start = self.at;
        let rest = &self.bytes[start..];
        let length = rest.iter().position(|b| *b == b'>')?;
        let raw = &self.text[start..start + length];
        self.at += length + 1;
        if is_plain_iri(raw.as_bytes()) {
            return Some(NamedNode::new_unchecked(raw));
        }
        self.state.iri_reference(raw).ok().map(NamedNode::from)
    }

    fn prefixed_name(&mut self) -> Option<NamedNode> {
        let start = self.at;
        let mut end = start;
        while matches!(self.bytes.get(end)?, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | 0x80..)
        {
            end += 1;
        }
        if self.bytes[end] != b':' {
            return None;
        }
        let prefix = self.prefix(&self.text[start..end])?;
        self.state.charge(self.prefixes[prefix].iri.len()).ok()?;
        self.at = end + 1;
        let (local, plain) = self.local_name();
        let Prefix { iri: base, open, .. } = &self.prefixes[prefix];
        let mut iri = String::with_capacity(base.len() + local.len());
        iri.push_str(base);
        for chunk in local.split('\\') {
            iri.push_str(chunk);
        }
        if plain && *open {
            return Some(NamedNode::new_unchecked(iri));
        }
        Iri::parse(iri).ok().map(NamedNode::from)
    }

    /// The place of a declared prefix in `self.prefixes`.
    fn prefix(&mut self, name: &'a str) -> Option<usize> {
        if let Some(place) = self.prefixes.iter().rposition(|prefix| prefix.name == name) {
            return Some(place);
        }
        // A prefix that the caller of the parser has set can have any name.
        let named_well = name.is_empty()
            || name.starts_with(|c| c != '_' && is_name_start(c))
                && !name.ends_with('.')
                && name.chars().all(|c| c == '.' || is_name_char(c));
        if !named_well {
            return None;
        }
        let iri = self.state.prefixes.get(name)?.clone();
        let after_scheme = &iri[iri.find(':')? + 1..];
        // Letters could become part of a port or of a host in brackets.
        let open = match after_scheme.strip_prefix("//") {
            Some(authority) => authority.contains(['/', '?', '#']),
            None => true,
        };
        // With many prefixes the map is faster than this list.
        if self.prefixes.len() == 32 {
            self.prefixes.clear();
        }
        self.prefixes.push(Prefix { name, iri, open });
        Some(self.prefixes.len() - 1)
    }

    /// `PN_LOCAL?`, and whether it is made of ASCII letters, digits, `_`, `-`, `.`, `:` and percent
    /// escapes alone.
    fn local_name(&mut self) -> (&'a str, bool) {
        let start = self.at;
        let mut end = start;
        let mut plain = true;
        // `end` is after the last character that is not a dot.
        let mut at = start;
        while let Some(&byte) = self.bytes.get(at) {
            let hex = |place: usize| self.bytes.get(place).is_some_and(u8::is_ascii_hexdigit);
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b':' => at += 1,
                b'-' if at > start => at += 1,
                b'.' if at > start => {
                    at += 1;
                    continue;
                }
                b'%' if hex(at + 1) && hex(at + 2) => at += 3,
                b'\\' if self.bytes.get(at + 1).is_some_and(|b| b"_~.-!$&'()*+,;=/?#@%".contains(b)) => {
                    plain = false;
                    at += 2;
                }
                0x80.. => {
                    plain = false;
                    match self.text[at..].chars().next() {
                        Some(c) if is_name_start(c) || at > start && is_name_char(c) => {
                            at += c.len_utf8();
                        }
                        _ => break,
                    }
                }
                _ => break,
            }
            end = at;
        }
        self.at = end;
        (&self.text[start..end], plain)
    }

    fn blank_node(&mut self) -> Option<BlankNode> {
        let start = self.at + 2;
        if self.bytes.get(self.at + 1) != Some(&b':') {
            return None;
        }
        let mut end = start;
        for (place, c) in self.text[start..].char_indices() {
            let valid = c.is_ascii_digit() || is_name_start(c) || place > 0 && is_name_char(c);
            if valid {
                end = start + place + c.len_utf8();
            } else if c != '.' || place == 0 {
                break;
            }
        }
        self.at = end;
        (end > start).then(|| BlankNode::new_unchecked(&self.text[start..end]))
    }

    fn string_literal(&mut self, quote: u8) -> Option<Literal> {
        let value = self.string(quote)?;
        let after_string = self.at;
        self.skip_space();
        if self.eat(b'@') {
            return self.language_literal(value);
        }
        if self.bytes[self.at..].starts_with(b"^^") {
            self.at += 2;
            self.skip_space();
            return Some(Literal::new_typed_literal(value, self.iri()?));
        }
        self.at = after_string;
        Some(Literal::new_simple_literal(value))
    }

    fn string(&mut self, quote: u8) -> Option<String> {
        let long = self.bytes[self.at..].starts_with(&[quote; 3]);
        let quotes = if long { 3 } else { 1 };
        let start = self.at + quotes;
        let mut end = start;
        let mut escaped = false;
        loop {
            match *self.bytes.get(end)? {
                b'\\' => {
                    let digits = match self.bytes.get(end + 1)? {
                        b't' | b'b' | b'n' | b'r' | b'f' | b'"' | b'\'' | b'\\' => 0,
                        b'u' => 4,
                        b'U' => 8,
                        _ => return None,
                    };
                    let digits = self.bytes.get(end + 2..end + 2 + digits)?;
                    if !digits.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    escaped = true;
                    end += 2 + digits.len();
                }
                b'\n' | b'\r' if !long => return None,
                b if b == quote && self.bytes[end..].starts_with(&[quote; 3][..quotes]) => break,
                _ => end += 1,
            }
        }
        self.at = end + quotes;
        let value = &self.text[start..end];
        if escaped { unescape_string(value).ok() } else { Some(value.to_owned()) }
    }

    /// The rest of a literal after the `@`.
    fn language_literal(&mut self, value: String) -> Option<Literal> {
        let start = self.at;
        let letters = |bytes: &[u8]| bytes.iter().take_while(|b| b.is_ascii_alphabetic()).count();
        let first = letters(&self.bytes[start..]);
        let mut end = start + first;
        while self.bytes.get(end) == Some(&b'-') {
            let rest = &self.bytes[end + 1..];
            let length = rest.iter().take_while(|b| b.is_ascii_alphanumeric()).count();
            if length == 0 {
                break;
            }
            end += 1 + length;
        }
        self.at = end;
        let language = self.text[start..end].to_ascii_lowercase();
        // A language of two or three letters without subtags is always well-formed.
        if !(matches!(first, 2 | 3) && end == start + first) {
            LanguageTag::parse(language.as_str()).ok()?;
        }
        if !self.bytes[end..].starts_with(b"--") {
            return Some(Literal::new_language_tagged_literal_unchecked(value, language));
        }
        #[cfg(feature = "sparql-12")]
        {
            let length = letters(&self.bytes[end + 2..]);
            let direction = match &self.bytes[end + 2..end + 2 + length] {
                b"ltr" => oxrdf::BaseDirection::Ltr,
                b"rtl" => oxrdf::BaseDirection::Rtl,
                _ => return None,
            };
            self.at += 2 + length;
            Some(Literal::new_directional_language_tagged_literal_unchecked(value, language, direction))
        }
        #[cfg(not(feature = "sparql-12"))]
        None
    }

    fn number(&mut self) -> Option<Literal> {
        let digits = |at: usize| self.bytes[at..].iter().take_while(|b| b.is_ascii_digit()).count();
        let start = self.at;
        let whole = start + usize::from(matches!(self.bytes[start], b'+' | b'-'));
        let mut end = whole + digits(whole);
        let mut datatype = xsd::INTEGER;
        let mut mantissa = end;
        if self.bytes.get(end) == Some(&b'.') {
            let fraction = digits(end + 1);
            if fraction > 0 {
                end += 1 + fraction;
                datatype = xsd::DECIMAL;
                mantissa = end;
            } else if end > whole {
                // `1.e5` is a number, but in `1.` the dot ends the triple.
                mantissa = end + 1;
            }
        }
        if matches!(self.bytes.get(mantissa), Some(b'e' | b'E')) && mantissa > whole {
            let sign = usize::from(matches!(self.bytes.get(mantissa + 1), Some(b'+' | b'-')));
            let exponent = digits(mantissa + 1 + sign);
            if exponent > 0 {
                end = mantissa + 1 + sign + exponent;
                datatype = xsd::DOUBLE;
            }
        }
        self.at = end;
        (end > whole).then(|| Literal::new_typed_literal(&self.text[start..end], datatype))
    }

    fn boolean(&mut self) -> Option<Literal> {
        let rest = &self.bytes[self.at..];
        let length = rest.iter().take_while(|b| b.is_ascii_alphabetic()).count();
        let word = &rest[..length];
        let value = ["true", "false"].into_iter().find(|v| word.eq_ignore_ascii_case(v.as_bytes()))?;
        // Else it is the start of a longer name.
        if matches!(rest.get(length)?, b':' | b'-' | b'_' | b'.' | b'0'..=b'9' | 0x80..)
            && !self.ends_triple(self.at + length)
        {
            return None;
        }
        self.at += length;
        Some(Literal::new_typed_literal(value, xsd::BOOLEAN))
    }

    /// Whether a dot stands at `at` that can only be the end of a triple.
    fn ends_triple(&self, at: usize) -> bool {
        self.bytes[at] == b'.'
            && matches!(self.bytes.get(at + 1), None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'}'))
    }

    fn graph_keyword(&self) -> bool {
        self.bytes.get(self.at..self.at + 5).is_some_and(|word| word.eq_ignore_ascii_case(b"GRAPH"))
            && matches!(self.bytes.get(self.at + 5), Some(b' ' | b'\t' | b'\r' | b'\n' | b'<'))
    }

    /// White space and comments.
    fn skip_space(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => self.at += 1,
                b'#' => {
                    let rest = &self.bytes[self.at..];
                    self.at += rest.iter().take_while(|b| !matches!(b, b'\r' | b'\n')).count();
                }
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        self.eat(byte).then_some(())
    }
}

/// Whether this is certainly a valid absolute IRI, which no base changes (SPARQ-PATCHES.md §20).
/// `false` only means that it has to be looked at more closely.
fn is_plain_iri(iri: &[u8]) -> bool {
    let Some(colon) = iri.iter().position(|b| !b.is_ascii_alphanumeric()) else {
        return false;
    };
    if iri[colon] != b':' || !iri[0].is_ascii_alphabetic() {
        return false;
    }
    let mut rest = &iri[colon + 1..];
    if let Some(authority) = rest.strip_prefix(b"//") {
        let host = authority
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            .count();
        rest = &authority[host..];
        if host == 0 || !matches!(rest.first(), None | Some(b'/' | b'?' | b'#')) {
            return false;
        }
    }
    let mut fragment = false;
    for (place, &byte) in rest.iter().enumerate() {
        let plain = match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'~' | b'!' | b'$' | b'&' | b'\''
            | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@' | b'/' | b'?' | b'.' => true,
            b'%' => rest.get(place + 1..place + 3).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)),
            b'#' => !std::mem::replace(&mut fragment, true),
            _ => false,
        };
        if !plain {
            return false;
        }
    }
    true
}

/// `PN_CHARS_U`
fn is_name_start(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '_' | '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00F6}'
        | '\u{00F8}'..='\u{02FF}' | '\u{0370}'..='\u{037D}' | '\u{037F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

/// `PN_CHARS`
fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '0'..='9' | '-' | '\u{00B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
}

#[cfg(test)]
mod tests {
    use super::super::SparqlParser;
    use super::is_plain_iri;
    use crate::update::{GraphUpdateOperation, Update};
    use oxiri::Iri;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    thread_local! {
        /// Leaves every block to the grammar.
        pub(super) static GRAMMAR_ONLY: Cell<bool> = const { Cell::new(false) };
    }

    fn parse(text: &str, grammar_only: bool) -> Result<Update, String> {
        GRAMMAR_ONLY.set(grammar_only);
        let parser = SparqlParser::new().with_prefix("1", "http://e/").unwrap();
        let parser = parser.with_prefix("_1", "http://e/").unwrap();
        parser.parse_update(text).map_err(|e| e.to_string())
    }

    /// Reads `text` in both ways. Returns whether it is valid.
    fn compare(text: &str) -> bool {
        let expected = parse(text, true);
        let found = parse(text, false);
        // An error after a block can have another message.
        let same = found == expected || found.is_err() && expected.is_err();
        assert!(same, "{text:.2000}\n{found:?}\n{expected:?}");
        expected.is_ok()
    }

    /// Whether the fast reader alone reads the block.
    fn is_fast(block: &str) -> bool {
        let prefixes = [("e".to_owned(), "http://e/".to_owned())].into();
        let mut state = super::ParserState::new(None, prefixes, <_>::default(), block.len());
        GRAMMAR_ONLY.set(false);
        super::read::<crate::term::Quad>(block, 0, &mut state)
            .is_some_and(|(_, end)| end == block.len())
    }

    const PROLOGUE: &str = "PREFIX e: <http://e/> PREFIX : <http://e/#> PREFIX p: <http://e:80> \
        PREFIX v6: <http://[::1]> PREFIX u: <urn:> PREFIX é.é: <http://e/x?> PREFIX true: <urn:t:> \
        PREFIX true.e: <urn:t.e:> \
        PREFIX graph: <urn:g:> PREFIX a: <urn:a:>";

    /// Without the forms that make a blank node with a random label, such as `[]`.
    const TERMS: &[&str] = &[
        "<http://e/a>", "<http://e/a/../b>", "<http://e/./b>", "<http://e/.b>", "<http://e/a#b#c>",
        "<http://e/%4>", "<http://e/%4f>", "<http://e:80/x>", "<http://e:x/>", "<http://u@e/>",
        "<http://[::1]/>", "<http://e>", "<http://e?q#f>", "<urn:x:y>", "<urn:/x/../y>",
        "<urn:a/../b>", "<a:>", "<x>", "<../x>", "<>", "<#x>", "<http://e/é>", r"<http://e/\u00e9>",
        "<http://e/ >", "<http://e/{>", "<1a:b>", "<//e/x>", "<http:///x>", "<e", "<e:a", "e:a", "e:",
        ":a", ":", "e:a.b.c", "e:a..b", "e:-a", "e:a-", "e:1", "e::", "e:%4f", "e:%4", r"e:a\~b",
        r"e:a\/..\/b", r"e:\#a\#", r"e:\a", r"e:a\", "e:é", "e:\u{B7}a", "e:a\u{B7}", "e:\u{10400}",
        "e:a\u{FFFD}", "e:\u{D7}", "p:a", "p:1", "p:é", "v6:a", "u:a", r"u:\/\/a", "é.é:x", "e.:x",
        "1:x", "none:x", "true:x", "graph:x", "GRAPH", "a", "a:b", "A", "_:a", "_:a.b", "_:1", "_:é",
        "_:-", "_:", "_a", "_1:x", "()", "( )", "<<( e:a e:b e:c )>>",
        "<< e:a e:b e:c ~ e:r >>", "?x", "~x", "e:a ~ e:r", "x", "1a", "\0", "\u{A0}",
        "e", "e:a#b", "e:a # c\n", "e:a#c\re:b",
    ];

    const LITERALS: &[&str] = &[
        "'a'", r#""a""#, "''", r#""""#, "'''a'''", r#""""a"b""c""""#, "''''''", r#""""a"""""#,
        "'''a", "'a\"b'", "'a\nb'", "'a\rb'", "'''a\nb'''", r"'\n\t\'\\'", r"'''\''''", r"'\u0041'",
        r"'\U0001F600'", r"'\uD83D'", r"'\u00'", r"'\u+041'", r"'\U00110000'", r"'\x'", r"'\'",
        "'é\u{1F600}'", "'a", "'a'@en", "'a'@EN-gb", "'a'@en-", "'a'@", "'a'@en--ltr", "'a'@en--rtl",
        "'a'@en--LTR", "'a'@en-gb--rtl", "'a'@en--", "'a'@en--ltrx", "'a' @en", "'a'@abcdefghi",
        "'a'@x-a", "'a'@1", "'a'@en-abcdefghi", "'a'@a", "'a'^^e:d", "'a' ^^ <http://e/d>",
        "'a'^^none:x", "'a'^^", "'a'^e:d", "'a'^^<http://www.w3.org/2001/XMLSchema#string>",
        "'a'# c\n@en", "'a'^^'b'", "'a''b'", "1", "01", "+1", "-1", "1.5", ".5", "1.", "1.5.", "1.e5",
        "1.5e5", ".5E-5", "1e+5", "1e", "1.5e", "1.e", "+", "+.5", "-.", ".", ".e5", "+e5", "1.2.3", "1 .5", "true",
        "false", "TRUE", "False", "truex", "true.x", "true-", "TRUE1:a", "true:", "f",
    ];

    const MARKS: &[&str] = &[
        ";", ",", ".", "}", "{", "GRAPH", "graph <http://e/g> {", "GRAPH e:g{", "GRAPHe:g{",
        "GRAPH ?g {", ";;", "\u{A0}", "# c\r", "a", "]",
    ];

    const SPACES: &[&str] = &[" ", "", "\n", "\t\r\n ", "# <c> .\n", " #\r", "  "];

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            usize::try_from(self.0 >> 33).unwrap() % n
        }

        fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.below(of.len())]
        }
    }

    fn update(random: &mut Random) -> String {
        // How often one of the rarer things comes.
        let odd = [3, 12, 40][random.below(3)];
        let base = random.one(&["", "BASE <http://b/c/d> ", "BASE <urn:b> ", "BASE <http://b> "]);
        let start = random.one(&["INSERT DATA {", "INSERT DATA {", "insert data{", "DELETE DATA {"]);
        let mut text = format!("{base}{PROLOGUE} {start}");
        let mut open = false;
        for _ in 0..random.below(6) {
            if random.below(5) == 0 {
                text += random.one(&["GRAPH <http://e/g> {", "graph e:g{", "Graph <g> {"]);
                open = true;
            }
            for place in 0..3 {
                text += random.one(SPACES);
                text += match place {
                    _ if random.below(odd) == 0 => random.one(TERMS),
                    0 => random.one(&["<http://e/a>", "e:b", "_:c", "<urn:d>"]),
                    1 => random.one(&["<http://e/a>", "e:b", "a", "<urn:d>"]),
                    _ if random.below(2) == 0 => random.one(LITERALS),
                    _ => random.one(&["<http://e/a>", "e:b", "_:c", "<urn:d>"]),
                };
                if random.below(6) > 0 {
                    text.push(' ');
                }
            }
            while random.below(3) == 0 {
                text += random.one(&[", ", "; e:p ", ";a"]);
                let objects = if random.below(2) == 0 { LITERALS } else { TERMS };
                text += random.one(objects);
                text += random.one(SPACES);
            }
            text += if open && random.below(2) == 0 {
                open = false;
                random.one(&["}", " . }", "}.", "} ."])
            } else {
                random.one(&[".", " . ", " ; . ", "\n.\n"])
            };
            if random.below(odd) == 0 {
                text += random.one(MARKS);
            }
        }
        if open {
            text.push('}');
        }
        text += random.one(&["}", " }", "\n} ; ", "}; INSERT DATA { e:x e:y _:c }", ""]);
        text
    }

    /// `SPARQ_RANDOM_SEED` and `SPARQ_RANDOM_UPDATES` choose other and more updates.
    #[test]
    fn random_updates_read_the_same() {
        let number =
            |name: &str, default| std::env::var(name).map_or(default, |n| n.parse().unwrap());
        let mut random = Random(number("SPARQ_RANDOM_SEED", 1));
        let all = number("SPARQ_RANDOM_UPDATES", 20_000);
        let valid = (0..all).filter(|_| compare(&update(&mut random))).count();
        assert!(valid as u64 > all / 8, "{valid} of {all} are valid");
    }

    #[test]
    fn every_term_reads_the_same_everywhere() {
        let mut valid = 0;
        for term in TERMS.iter().chain(LITERALS) {
            for end in [" ", "", ".", " .", ";", ",e:o", "\n; e:p e:o", ".e:a e:b e:c", "GRAPH e:g{}", ")"] {
                for triple in [
                    format!("{term}{end}"),
                    format!("{term} e:b e:c{end}"),
                    format!("e:a {term} e:c{end}"),
                    format!("e:a {term}{end}"),
                    format!("e:a e:b {term}{end}"),
                    format!("e:a e:b{term}{end}"),
                    format!("GRAPH {term}{{ e:a e:b e:c }}{end}"),
                    format!("GRAPH e:g {{ e:a e:b {term}{end}}}"),
                ] {
                    for operation in ["INSERT", "DELETE"] {
                        let text = format!("BASE <http://b/c/> {PROLOGUE} {operation} DATA {{ {triple}}}");
                        valid += usize::from(compare(&text));
                    }
                }
            }
        }
        assert!(valid > 5_000, "{valid}");
    }

    #[test]
    fn plain_iris_are_valid_and_resolved() {
        let base = Iri::parse("http://b/c/d?e".to_owned()).unwrap();
        let parts = [
            "a", ":", "/", "//", ".", "..", "?", "#", "%", "%41", "@", "-", "1", "é", "[", "|",
        ];
        let mut plain = 0;
        for i in 0..parts.len().pow(5) {
            let mut iri = String::from("a:");
            let mut rest = i;
            for _ in 0..5 {
                iri += parts[rest % parts.len()];
                rest /= parts.len();
            }
            if is_plain_iri(iri.as_bytes()) {
                plain += 1;
                assert!(Iri::parse(iri.as_str()).is_ok(), "{iri}");
                assert_eq!(crate::resolve_iri_reference(&base, &iri).unwrap().as_str(), iri);
            }
        }
        assert!(plain > 10_000, "{plain}");
    }

    #[test]
    fn usual_iris_are_plain() {
        for iri in [
            "http://e", "http://a-b.example.org/", "https://e/a/b.c?d=e&f#g", "http://e/%C3%A9",
            "urn:isbn:0-1", "mailto:a@e", "http://e#a", "http://e?a", "x:",
        ] {
            assert!(is_plain_iri(iri.as_bytes()), "{iri}");
        }
    }

    #[cfg(feature = "sparql-12")]
    #[test]
    fn the_usual_forms_need_no_grammar() {
        for block in [
            "{}",
            "{ <http://e/a> <http://e/b#c> <http://e/d?x=1&y=%41> . }",
            "{ e:a a e:B ; e:p 1, -1.5, 2e5, true, \"x\", 'y'@en-GB, 'z'^^e:t ;\n e:q e:x.y.z . _:a e:p _:b.c }",
            r#"{ e:a e:b '''long''', """\"""" ; . GRAPH e:g { e:a e:b e:c } . graph <urn:g>{} e:a e:b e:c }"#,
            "{ e:é e:p \"é\", <http://e/é>, 'r'@ar--rtl # comment\n }",
            "{ e:a e:b \"\"\"a\nb\rc\"\"\", '\\u00e9\\U0001F600\\n', 'l'@ar--ltr, e:a%4f, e:ae\u{B7} }",
            r"{ e:%4f e:x\~y _:b-c, .5, 1.e5, -1.5e+3, +2, <x:a/../b> . e:a e:b tRue. e:a e:b false.}",
        ] {
            assert!(is_fast(block), "{block}");
        }
        for block in [
            "{ e:a e:b ( 1 ) }", "{ [] e:a e:b }", "{ e:a e:b ?x }", "{ e:a e:b e:c", "{ 1 e:b e:c }",
        ] {
            assert!(!is_fast(block), "{block}");
        }
    }

    /// Both count what the names add to the text, also when the grammar has to read a block again.
    #[test]
    fn names_count_the_same() {
        let prefixes: super::super::HashMap<_, _> =
            [("e".to_owned(), "http://e/".to_owned())].into();
        for (block, fast) in [
            ("{ e:s <http://p> 1, 2 ; e:p <e:x> . _:b e:p e:o GRAPH e:g { e:s e:p 1, 2 } }", true),
            ("{ e:s <http://p> 1, 2 ; e:p <e:x> . _:b e:p e:o GRAPH e:g { e:s e:p 1, () } }", false),
        ] {
            assert_eq!(is_fast(block), fast, "{block}");
            let text = format!("INSERT DATA {block}");
            let read = |left, grammar_only| {
                GRAMMAR_ONLY.set(grammar_only);
                let base = Iri::parse("http://b/c".to_owned()).ok();
                let mut state = super::ParserState::new(base, prefixes.clone(), <_>::default(), 0);
                state.expansion_left = left;
                let valid = super::super::parser::UpdateInit(&text, &mut state).is_ok();
                (valid, state.hit_expansion_limit, valid.then_some(state.expansion_left))
            };
            for left in (0..500).chain([1_000, 10_000]) {
                assert_eq!(read(left, false), read(left, true), "{left} {block}");
            }
            assert!(!read(50, false).0, "{block}");
            assert!(read(499, false).0, "{block}");
        }
    }

    #[test]
    fn many_prefixes_read_the_same() {
        let prologue: String =
            (0..200).map(|i| format!("PREFIX e{i}: <http://e/{i}/> ")).collect();
        let triples: String =
            (0..2_000).map(|i| format!("e{}:a e1:b e{}:c . ", i % 200, i % 33)).collect();
        let text = format!("{prologue} INSERT DATA {{ {triples} }}");
        assert!(compare(&text));
        let update = parse(&text, false).unwrap();
        let [GraphUpdateOperation::InsertData { data }] = &*update.operations else { panic!() };
        assert_eq!(data[199].subject.to_string(), "<http://e/199/a>");
        assert_eq!(data[199].object.to_string(), "<http://e/1/c>");
    }

    /// Reading a token again for each of its characters would take hours here.
    #[test]
    fn large_tokens_take_linear_time() {
        let start = Instant::now();
        let long = "x".repeat(1 << 21);
        for block in [
            format!("e:a e:b '{long}"),
            format!("e:a e:b '{}'", r"\n".repeat(1 << 20)),
            format!("e:a e:b '''{}'''", "''x".repeat(1 << 19)),
            format!("e:a e:b _:{}", ".".repeat(1 << 21)),
            format!("e:a e:b e:x{}", ".".repeat(1 << 21)),
            format!("e:a e:b e:c {}", ";".repeat(1 << 20)),
            format!("{long} e:b e:c"),
            format!("e:a e:b {long}"),
        ] {
            is_fast(&format!("{{ {block} }}"));
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    }
}
