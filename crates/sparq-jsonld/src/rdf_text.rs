//! Bounds for Turtle, TriG, N-Triples, N-Quads and N3 from an untrusted source.
//!
//! RDF text names a long IRI once, as a prefix, a base or a subject, and uses it any number of
//! times. A parser writes it out at every use, so a document of N bytes can stand for about N²
//! bytes of terms: a megabyte for gigabytes. RDF 1.2 triple terms also nest, and everything that
//! drops or prints one recurses, so a deep one overflows the stack. Neither shows in the size of
//! the document, which is all that a request-body limit sees.
//!
//! Three checks cover this, and a reader of untrusted text needs all three:
//!
//! 1. [`check_turtle`] or [`check_n3`] before parsing, for what the parser holds or copies without
//!    yielding it: prefixes, bases, open brackets, and names in no triple.
//! 2. [`TextBudget`] while parsing, for what it yields. It sees nothing else.
//! 3. For JSON-LD, [`check_untrusted_jsonld`](crate::untrusted::check_untrusted_jsonld) in place
//!    of the first.
//!
//! A reader that parses a document while it arrives can check the nesting alone with
//! [`TripleTermNesting`].

mod nesting;

use std::collections::HashMap;
use std::fmt;

pub use nesting::TripleTermNesting;

/// Text that terms may expand to per byte of the document.
const EXPANSION_PER_BYTE: usize = 64;
/// Text that terms may expand to whatever the size of the document.
const EXPANSION_FLOOR: usize = 16 << 20;
/// Text that prefixes and bases may expand to, per byte and for any document. It is less than for
/// terms, because a loader that reads a document in parts reads them again for each part.
const NAMESPACES_PER_BYTE: usize = 8;
const NAMESPACES_FLOOR: usize = 1 << 20;
/// The deepest that triple terms may nest.
const MAX_TRIPLE_TERM_NESTING: usize = 128;

/// The error for a document whose terms expand too far. It quotes nothing from the document.
pub const EXPANDS_TOO_FAR: &str =
    "the terms in the RDF document expand to too much text for its size";
/// The error for a JSON-LD document whose values or graphs take too much memory for its size.
pub const TOO_MUCH_MEMORY: &str = "the JSON-LD document takes too much memory to expand for its size";
/// The error for a document whose triple terms nest too deeply.
pub const NESTS_TOO_DEEPLY: &str = "the RDF document nests triple terms more than 128 deep";
/// The error for N3 that this module cannot read as the parser would.
pub const UNSUPPORTED_N3: &str = "the N3 document uses `<=` or `<-`, which is not supported";

/// The most text that the terms of a document of `length` bytes may expand to.
#[must_use]
pub fn expansion_limit(length: usize) -> usize {
    length
        .saturating_mul(EXPANSION_PER_BYTE)
        .saturating_add(EXPANSION_FLOOR)
}

/// Counts the text of parsed terms against [`expansion_limit`].
///
/// Write each triple or quad to it as it is parsed. The write fails once the budget is spent.
///
/// ```
/// use sparq_jsonld::rdf_text::TextBudget;
/// use std::fmt::Write;
///
/// let mut budget = TextBudget::for_document(10);
/// assert!(write!(budget, "<http://ex/s> <http://ex/p> {}", 1).is_ok());
/// assert!(write!(budget, "{}", "x".repeat(100 << 20)).is_err());
/// ```
#[derive(Debug)]
pub struct TextBudget {
    left: usize,
}

impl TextBudget {
    /// The budget for a document of `length` bytes.
    #[must_use]
    pub fn for_document(length: usize) -> Self {
        Self {
            left: expansion_limit(length),
        }
    }

    /// Counts `bytes` of text that is copied, but is in no statement.
    ///
    /// # Errors
    ///
    /// [`EXPANDS_TOO_FAR`] once the budget is spent.
    pub fn charge(&mut self, bytes: usize) -> Result<(), &'static str> {
        self.left = self.left.checked_sub(bytes).ok_or(EXPANDS_TOO_FAR)?;
        Ok(())
    }

    /// Counts the text of `statement`.
    ///
    /// # Errors
    ///
    /// [`EXPANDS_TOO_FAR`] once the budget is spent.
    pub fn count(&mut self, statement: &impl fmt::Display) -> Result<(), &'static str> {
        fmt::Write::write_fmt(self, format_args!("{statement}")).map_err(|_| EXPANDS_TOO_FAR)
    }

    /// Adds the budget of `bytes` more of a document that arrives in chunks.
    pub fn extend(&mut self, bytes: usize) {
        self.left = self.left.saturating_add(bytes.saturating_mul(EXPANSION_PER_BYTE));
    }
}

impl fmt::Write for TextBudget {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.charge(text.len()).map_err(|_| fmt::Error)
    }
}

/// What [`check_turtle`] and [`check_n3`] learned about a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurtleShape {
    /// Whether the terms could expand past [`expansion_limit`]. If not, there is no need to count
    /// them with a [`TextBudget`].
    pub may_expand_too_far: bool,
}

/// Checks Turtle, TriG, N-Triples or N-Quads before a parser reads it, resolving relative IRIs
/// against a base of `base_length` bytes.
///
/// It refuses triple terms nested more than 128 deep, names whose text comes to more than
/// [`expansion_limit`], which a parser can read without yielding a triple, and prefixes, bases and
/// nesting that would make it hold too much. It takes time linear in the length of the document,
/// and says nothing about whether it is well formed.
///
/// It splits the document into tokens as `oxttl` does up to the first syntax error, where a reader
/// must stop. Where it cannot tell what a token means, it takes the longest text that it could
/// stand for.
///
/// # Errors
///
/// [`NESTS_TOO_DEEPLY`] or [`EXPANDS_TOO_FAR`].
pub fn check_turtle(document: &[u8], base_length: usize) -> Result<TurtleShape, &'static str> {
    check(document, base_length, false)
}

/// [`check_turtle`] for whole statements out of a longer document, whose bases and namespaces have
/// at most `namespace` bytes. The terms have to fit into the share that this part has of the
/// document's [`expansion_limit`], so that those of all parts fit into the whole.
///
/// # Errors
///
/// As for [`check_turtle`].
pub fn check_turtle_part(part: &[u8], namespace: usize) -> Result<TurtleShape, &'static str> {
    let mut scan = Scan::new(part, namespace, false, false);
    scan.limit = part_limit(part.len());
    scan.run().map_err(|refused| match refused {
        Refused::Names => EXPANDS_TOO_FAR,
        Refused::For(limit) => limit,
    })
}

/// The share that `length` bytes of a document have of its [`expansion_limit`].
#[must_use]
pub fn part_limit(length: usize) -> usize {
    length.saturating_mul(EXPANSION_PER_BYTE)
}

/// At most the text that the reifiers and annotations of a Turtle or TriG document repeat, if no
/// name in it is longer than `longest_name`. Each of them repeats its whole triple, with the literal
/// and every triple term in it, whatever the length of those.
///
/// # Errors
///
/// As for [`check_turtle`].
pub fn repeated_text(document: &[u8], longest_name: usize) -> Result<usize, &'static str> {
    let mut scan = Scan::new(document, 0, false, false);
    scan.tokens().map_err(|refused| match refused {
        Refused::Names => EXPANDS_TOO_FAR,
        Refused::For(limit) => limit,
    })?;
    // A graph name, and three names for each level, with the datatype of the literal.
    let names = scan.most_nested.saturating_add(1).saturating_mul(4).saturating_mul(longest_name);
    Ok(scan.reifiers.saturating_mul(names.saturating_add(scan.longest_string)))
}

/// [`check_turtle`] for N3.
///
/// # Errors
///
/// As for [`check_turtle`], and [`UNSUPPORTED_N3`].
pub fn check_n3(document: &[u8], base_length: usize) -> Result<TurtleShape, &'static str> {
    check(document, base_length, true)
}

fn check(document: &[u8], base: usize, n3: bool) -> Result<TurtleShape, &'static str> {
    let shape = match Scan::new(document, base, n3, false).run() {
        // Look up the length of each prefix before refusing the names.
        Err(Refused::Names) => Scan::new(document, base, n3, true).run(),
        checked => checked,
    };
    shape.map_err(|refused| match refused {
        Refused::Names => EXPANDS_TOO_FAR,
        Refused::For(limit) => limit,
    })
}

/// Why a scan refuses a document.
enum Refused {
    /// The names expand too far, if each has the longest prefix.
    Names,
    For(&'static str),
}

/// Whether an IRI reference starts with a scheme. Anything else is resolved against the base, even
/// if it holds a colon.
fn is_absolute(iri: &[u8]) -> bool {
    iri.first().is_some_and(u8::is_ascii_alphabetic)
        && iri
            .iter()
            .find(|b| !(b.is_ascii_alphanumeric() || b"+-.".contains(b)))
            == Some(&b':')
}

/// Which IRI comes next, when a directive has started.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Directive {
    None,
    Base,
    Prefix,
}

struct Scan<'a> {
    document: &'a [u8],
    n3: bool,
    limit: usize,
    /// The length of the base IRI in force.
    base: usize,
    /// The longest base or namespace so far, and the longest IRI or name written.
    widest_namespace: usize,
    longest_name: usize,
    /// Namespaces and bases expanded so far, all together.
    namespaces: usize,
    /// How many names have a namespace or a base put before them, and the text that adds, if
    /// `prefixes` is there to tell.
    names: usize,
    resolved: usize,
    /// The longest namespace declared for each prefix.
    prefixes: Option<HashMap<&'a [u8], usize>>,
    /// The prefix that a directive declares.
    declared: &'a [u8],
    open: usize,
    deepest: usize,
    triple_terms: usize,
    /// The deepest that triple terms nest, and what [`repeated_text`] needs besides: how many
    /// reifiers and annotations there are, and the longest string as written.
    most_nested: usize,
    reifiers: usize,
    longest_string: usize,
    /// The bytes that can end a triple, and the tokens in collections.
    separators: usize,
    listed: usize,
    collections: usize,
    /// Whether a triple may be in a named graph, with its name.
    graphs: bool,
    /// Whether `most` cannot bound the document: a reifier, an annotation or a triple term repeats
    /// a whole triple, and a parser that takes the document in parts reads on past a malformed
    /// token, where this scan may see the inside of a string.
    unbounded: bool,
    directive: Directive,
}

impl<'a> Scan<'a> {
    fn new(document: &'a [u8], base: usize, n3: bool, look_up: bool) -> Self {
        Self {
            document,
            n3,
            limit: expansion_limit(document.len()),
            base,
            widest_namespace: base,
            longest_name: 0,
            namespaces: 0,
            names: 0,
            resolved: 0,
            prefixes: look_up.then(HashMap::new),
            declared: b"",
            open: 0,
            deepest: 0,
            triple_terms: 0,
            most_nested: 0,
            reifiers: 0,
            longest_string: 0,
            separators: 0,
            listed: 0,
            collections: 0,
            graphs: false,
            unbounded: n3,
            directive: Directive::None,
        }
    }

    /// Reads all tokens.
    fn tokens(&mut self) -> Result<(), Refused> {
        let mut at = 0;
        while let Some(&byte) = self.document.get(at) {
            if self.collections > 0 && !byte.is_ascii_whitespace() {
                self.listed += 1;
            }
            at = match byte {
                b'#' => self.find(at, |b| matches!(b, b'\n' | b'\r')),
                b'"' | b'\'' => {
                    let end = self.string(at, byte);
                    self.longest_string = self.longest_string.max(end - at);
                    end
                }
                b'<' if self.document.get(at + 1) == Some(&b'<') => {
                    self.triple_terms += 1;
                    self.unbounded = true;
                    if self.triple_terms > MAX_TRIPLE_TERM_NESTING {
                        return Err(Refused::For(NESTS_TOO_DEEPLY));
                    }
                    self.most_nested = self.most_nested.max(self.triple_terms);
                    self.opened();
                    at + 2
                }
                b'<' => self.iri(at)?,
                b'>' if self.document.get(at + 1) == Some(&b'>') => {
                    self.triple_terms = self.triple_terms.saturating_sub(1);
                    self.open = self.open.saturating_sub(1);
                    at + 2
                }
                b'[' | b'(' | b'{' => {
                    if self.document.get(at + 1) == Some(&b'|') {
                        self.unbounded = true;
                        self.reifiers += 1;
                    }
                    self.collections += usize::from(byte == b'(');
                    self.graphs |= byte == b'{';
                    self.opened();
                    at + 1
                }
                b']' | b')' | b'}' => {
                    if byte == b')' {
                        self.collections = self.collections.saturating_sub(1);
                    }
                    self.separators += 1;
                    self.open = self.open.saturating_sub(1);
                    at + 1
                }
                b',' | b';' => {
                    self.separators += 1;
                    at + 1
                }
                b'~' => {
                    self.unbounded = true;
                    self.reifiers += 1;
                    at + 1
                }
                b if is_name(b) => self.name(at),
                _ => at + 1,
            };
        }
        Ok(())
    }

    fn run(mut self) -> Result<TurtleShape, Refused> {
        self.tokens()?;
        let widest = self.widest_namespace.saturating_add(self.longest_name);
        // For every level open, the parser holds a subject and a predicate, or a graph name.
        let held = self.deepest.saturating_mul(widest).saturating_mul(2);
        let namespace_limit = self
            .document
            .len()
            .saturating_mul(NAMESPACES_PER_BYTE)
            .saturating_add(NAMESPACES_FLOOR);
        if self.namespaces > namespace_limit || held.saturating_add(self.namespaces) > self.limit {
            return Err(Refused::For(EXPANDS_TOO_FAR));
        }
        let resolved = match self.prefixes {
            Some(_) => self.resolved,
            None => self.names.saturating_mul(self.widest_namespace),
        };
        if resolved > self.limit {
            return Err(Refused::Names);
        }
        // A name, a number or the datatype of a literal takes `term` with its punctuation. The text
        // of a literal is written once, and takes six bytes for one at most, as an escape.
        let term = widest.saturating_add(64);
        // A triple is four terms at most, with the graph name.
        let triples = self.separators.saturating_add(2).saturating_mul(term.saturating_mul(4));
        // An item of a collection takes two triples, but all their terms are short except the item
        // and the graph name.
        let item = term.saturating_mul(if self.graphs { 3 } else { 1 }).saturating_add(256);
        let most = triples
            .saturating_add(self.listed.saturating_mul(item))
            .saturating_add(self.document.len().saturating_mul(6));
        Ok(TurtleShape {
            may_expand_too_far: self.unbounded || most > self.limit,
        })
    }

    fn opened(&mut self) {
        self.open += 1;
        self.deepest = self.deepest.max(self.open);
    }

    /// The first offset from `at` whose byte satisfies `stop`, or the end.
    fn find(&self, at: usize, stop: impl Fn(u8) -> bool) -> usize {
        self.document[at..]
            .iter()
            .position(|&b| stop(b))
            .map_or(self.document.len(), |n| at + n)
    }

    /// The offset past the string that starts at `at`.
    fn string(&mut self, at: usize, quote: u8) -> usize {
        let long = self.document[at..].starts_with(&[quote; 3]);
        let mut at = at + if long { 3 } else { 1 };
        loop {
            at = self.find(at, |b| {
                b == quote || b == b'\\' || (!long && matches!(b, b'\n' | b'\r'))
            });
            match self.document.get(at) {
                None => {
                    self.unbounded = true;
                    return at;
                }
                Some(b'\\') => at += 2,
                Some(b'\n' | b'\r') if !long => {
                    self.unbounded = true;
                    at += 1;
                }
                Some(_) if !long => return at + 1,
                Some(_) if self.document[at..].starts_with(&[quote; 3]) => return at + 3,
                Some(_) => at += 1,
            }
            if at >= self.document.len() {
                self.unbounded = true;
                return self.document.len();
            }
        }
    }

    /// The offset past the IRI that starts at `at`.
    fn iri(&mut self, at: usize) -> Result<usize, Refused> {
        let start = at + 1;
        let mut end = start;
        loop {
            end = self.find(end, |b| b == b'>' || b == b'\\');
            if self.document.get(end) != Some(&b'\\') {
                break;
            }
            end = (end + 2).min(self.document.len());
        }
        let iri = &self.document[start..end];
        // N3 also has the operators `<=` and `<-`. The parser reads one only if what follows is not
        // an IRI, so a document that leaves it in doubt is refused.
        if self.n3
            && matches!(iri.first(), Some(b'=' | b'-'))
            && iri
                .iter()
                .any(|&b| b <= b' ' || b"'\"<{}|^`\\[]#%".contains(&b))
        {
            return Err(Refused::For(UNSUPPORTED_N3));
        }
        self.unbounded |= end == self.document.len()
            || iri.iter().any(|&b| b <= b' ' || b"<{}\"|^`".contains(&b));
        // The parser makes room for the base in every IRI, and an absolute one keeps that room.
        let held = self.base.saturating_add(iri.len());
        let expanded = if is_absolute(iri) { iri.len() } else { held };
        match self.directive {
            Directive::None => {
                self.longest_name = self.longest_name.max(iri.len());
                self.names += usize::from(self.base > 0);
                self.resolved = self.resolved.saturating_add(self.base);
            }
            directive => {
                if directive == Directive::Base {
                    // A name can look like the keyword, so never go below the base in force.
                    self.base = self.base.max(expanded);
                } else if let Some(prefixes) = &mut self.prefixes {
                    let longest = prefixes.entry(self.declared).or_insert(0);
                    *longest = expanded.max(*longest);
                }
                self.namespaces = self.namespaces.saturating_add(held);
                self.widest_namespace = self.widest_namespace.max(expanded);
                self.directive = Directive::None;
            }
        }
        Ok((end + 1).min(self.document.len()))
    }

    /// The offset past the name, number or keyword that starts at `at`.
    fn name(&mut self, at: usize) -> usize {
        let mut end = at;
        while let Some(&b) = self.document.get(end) {
            match b {
                b'\\' => end += 2,
                b if is_name(b) => end += 1,
                _ => break,
            }
        }
        let end = end.min(self.document.len());
        let name = &self.document[at..end];
        self.separators += name.iter().filter(|&&b| b == b'.').count();
        if self.collections > 0 {
            // Numbers and names need no space between them.
            self.listed += name.iter().filter(|b| b".:-@".contains(b)).count();
        }
        // A name can follow a full stop with no space.
        let mut prefixed = &name[name.iter().take_while(|&&b| b == b'.').count()..];
        let colons = prefixed.iter().filter(|&&b| b == b':').count();
        let keyword = directive(name);
        if let Some((directive, after)) = keyword {
            self.directive = directive;
            prefixed = after;
        }
        if colons > 0 {
            let prefix = prefixed.split(|&b| b == b':').next().unwrap_or_default();
            if self.directive == Directive::Prefix {
                self.declared = prefix;
            }
            self.names += colons;
            // More colons can be more names, with nothing between them but full stops. The parser
            // can also end a token inside one that does not start as a prefix does: `1.p:a`.
            let one = colons == 1 && keyword.is_none();
            let added = match &self.prefixes {
                Some(_) if one && prefix == b"_" => 0,
                Some(prefixes) if one && is_prefix(prefix) && prefixes.contains_key(prefix) => {
                    prefixes[prefix]
                }
                _ => self.widest_namespace.saturating_mul(colons),
            };
            self.resolved = self.resolved.saturating_add(added);
        }
        self.longest_name = self.longest_name.max(name.len());
        end
    }
}

/// The directive that ends in `name`, or declares a prefix there, and what follows its keyword.
fn directive(name: &[u8]) -> Option<(Directive, &[u8])> {
    let mut found = None;
    let mut start = 0;
    // The colons in the token so far, and how many of them a full stop or a minus sign follows,
    // which ends the name there. Otherwise the name goes on: `ex:1base` and `ex:a.base` are names.
    let (mut colons, mut ended) = (0, 0);
    for word in name.split(|b| !b.is_ascii_alphabetic()) {
        let (before, after) = (name[..start].last(), &name[start + word.len()..]);
        start += word.len() + 1;
        // A keyword can follow a full stop or a number with no space. Another word that ends in one,
        // such as `ex:my_base`, is a name.
        if (colons == 0 || ended > 0)
            && before.is_none_or(|b| b"@.".contains(b) || b.is_ascii_digit())
        {
            if word.eq_ignore_ascii_case(b"base") && after.is_empty() {
                found = Some((Directive::Base, after));
            // `prefix:` is a name, but `@prefix:` declares the empty prefix.
            } else if word.eq_ignore_ascii_case(b"prefix")
                && (after.is_empty() || before == Some(&b'@'))
            {
                found = Some((Directive::Prefix, after));
            }
        }
        match after {
            [b'@', ..] => (colons, ended) = (0, 0),
            [b':', next, ..] => {
                colons += 1;
                ended += usize::from(b".-".contains(next));
            }
            _ => {}
        }
    }
    found
}

/// Whether the parser reads `prefix` and the colon after it as one token.
fn is_prefix(prefix: &[u8]) -> bool {
    prefix.first().is_none_or(|b| b.is_ascii_alphabetic() || *b >= 0x80)
        && !prefix.iter().any(|b| b"@%\\".contains(b))
}

/// Whether `b` can be part of a prefixed name, a blank node label, a number or a keyword.
fn is_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b >= 0x80 || b"_-.:%@\\".contains(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turtle(document: &str) -> Result<TurtleShape, &'static str> {
        check_turtle(document.as_bytes(), 20)
    }

    fn nested(n: usize) -> String {
        format!(
            "<a:s> <a:p> {}1{} .",
            "<<( <a:s> <a:p> ".repeat(n),
            " )>>".repeat(n)
        )
    }

    #[test]
    fn deep_triple_terms_are_refused() {
        assert!(turtle(&nested(128)).is_ok());
        assert_eq!(turtle(&nested(129)), Err(NESTS_TOO_DEEPLY));
        let reified = format!(
            "{}<a:s>{} <a:p> 1 .",
            "<< ".repeat(200),
            " <a:p> 1 >>".repeat(200)
        );
        assert_eq!(turtle(&reified), Err(NESTS_TOO_DEEPLY));
        assert!(turtle(&nested(2).repeat(10_000)).is_ok());
    }

    #[test]
    fn nesting_cannot_be_hidden_by_closing_it_elsewhere() {
        for decoy in [
            "# >>\n",
            "\">>\"",
            "'>>'",
            "\"\"\">> \" >>\"\"\"",
            "''' ' >>'''",
            "\"\\\">>\"",
            "<a:%3E%3E>",
            "a:\\'\\#",
        ] {
            let open = format!("<<( <a:s> <a:p> {decoy} ");
            assert_eq!(turtle(&open.repeat(200)), Err(NESTS_TOO_DEEPLY), "{decoy}");
        }
        // An escaped delimiter does not start a string or a comment.
        for name in ["a:\\'", "a:\\#", "a:b\\'c"] {
            assert_eq!(
                turtle(&format!("{name} <a:p> {} ' ", nested(200))),
                Err(NESTS_TOO_DEEPLY),
                "{name}"
            );
        }
    }

    #[test]
    fn delimiters_inside_tokens_do_not_count() {
        let text = "\"<<\" , '<<' , \"\"\"<< \" <<\"\"\" , <a:b> # <<\n , ".repeat(1_000);
        assert!(turtle(&format!("<a:s> <a:p> {text} 1 .")).is_ok());
        let brackets = "\"[[[[\" , ".repeat(10_000);
        assert!(turtle(&format!(
            "@prefix q: <http://q/{}> . <a:s> <a:p> {brackets} 1 .",
            "x".repeat(5_000)
        ))
        .is_ok());
    }

    #[test]
    fn a_long_name_held_at_every_level_is_refused() {
        let long = "x".repeat(50_000);
        for open in ["[ q:p ", "( ", "[ <a:p> ( "] {
            let document = format!(
                "@prefix q: <http://q/{long}> . <a:s> q:p {}",
                open.repeat(50_000)
            );
            assert_eq!(turtle(&document), Err(EXPANDS_TOO_FAR), "{open}");
        }
        let based = format!(
            "BASE <http://q/{long}/> <a:s> <a:p> {}",
            "[ <p> ".repeat(50_000)
        );
        assert_eq!(turtle(&based), Err(EXPANDS_TOO_FAR));
        assert!(turtle(&format!(
            "<a:s> <a:p> {}1{} .",
            "[ <a:p> ".repeat(50_000),
            " ]".repeat(50_000)
        ))
        .is_ok());
    }

    #[test]
    fn declarations_that_extend_each_other_are_refused() {
        assert_eq!(
            turtle(&"@base <aaaaaaaa/> . ".repeat(50_000)),
            Err(EXPANDS_TOO_FAR)
        );
        let prefixes = (0..50_000)
            .map(|i| format!("PREFIX p{i}: <{i}> "))
            .collect::<String>();
        assert_eq!(
            turtle(&format!(
                "base <http://q/{}/> {prefixes}",
                "x".repeat(50_000)
            )),
            Err(EXPANDS_TOO_FAR)
        );
        // A colon does not make an IRI absolute.
        for relative in ["x/:", "/:k", "1:k", "?a:b", "\\u0078:", ":"] {
            let prefixes = format!("@prefix p: <{relative}> .\n").repeat(30_000);
            let document = format!("@base <http://h/{}/> .\n{prefixes}", "a".repeat(300_000));
            assert_eq!(turtle(&document), Err(EXPANDS_TOO_FAR), "{relative}");
            assert_eq!(check_n3(document.as_bytes(), 20), Err(EXPANDS_TOO_FAR), "{relative}");
        }
        assert_eq!(turtle(&"@base <aaaaaaaa/:/> .\n".repeat(20_000)), Err(EXPANDS_TOO_FAR));
        let long = format!("@base <a{}/:/> .\n", "a".repeat(300)).repeat(1_000);
        assert_eq!(
            turtle(&format!("{long}{}", "<s> <p> 1 .\n".repeat(20_000))),
            Err(EXPANDS_TOO_FAR)
        );
        for declare in [".@prefix p", "@prefix:", "1.PREFIX p", "@en.prefix p", ".prefix "] {
            let glued = (0..50_000).map(|i| format!("{declare}{i}:<{i}>")).collect::<String>();
            let document = format!("@base <http://q/{}/> {glued}", "x".repeat(50_000));
            assert_eq!(turtle(&document), Err(EXPANDS_TOO_FAR), "{declare}");
        }
        let glued = format!("base <http://q/{}/> <a:b> a:base <a:c> . {prefixes}", "x".repeat(50_000));
        assert_eq!(turtle(&glued), Err(EXPANDS_TOO_FAR));
        assert!(turtle(&prefixes).is_ok());
        assert!(turtle(&"@base <http://ex/a/> . ".repeat(50_000)).is_ok());
    }

    /// A parser reads these, and in N3 holds them, without yielding a triple.
    #[test]
    fn long_names_in_no_triple_are_refused() {
        let long = "a".repeat(400_000);
        for (prologue, name) in [
            (format!("@base <http://h/{long}> ."), "<>"),
            (format!("@prefix p: <http://h/{long}> ."), "p:"),
        ] {
            let graphs = format!("{prologue}{}", format!("{name}{{}}").repeat(100_000));
            assert_eq!(turtle(&graphs), Err(EXPANDS_TOO_FAR), "{name}");
            for end in [".", ".\n"] {
                let subjects = format!("{prologue}{}", format!("{name}{end}").repeat(100_000));
                assert_eq!(check_n3(subjects.as_bytes(), 20), Err(EXPANDS_TOO_FAR), "{name}");
            }
        }
    }

    #[test]
    fn names_that_hold_a_keyword_or_follow_a_number_are_counted() {
        let long = "a".repeat(100_000);
        let refused = |document: &str| {
            assert_eq!(turtle(document), Err(EXPANDS_TOO_FAR), "{:.40}", &document[document.len() - 60..]);
            assert_eq!(check_n3(document.as_bytes(), 20), Err(EXPANDS_TOO_FAR));
        };
        for name in ["p:1base .", "p:a.prefix .", "p:.base <x> .", "p:a@prefix .", ".p:a ", "5.p:a "] {
            refused(&format!("@prefix p: <u:{long}> .{}", name.repeat(20_000)));
        }
        // A short prefix that is declared nowhere must not stand for the long one.
        for decoy in [":a1prefix :b 1.p:a <u:b> .", "\"x\"@en-1prefix , 1.p:a <u:b> ."] {
            refused(&format!("@prefix : <u:> . @prefix p: <u:{long}> . {decoy}{}", "1.p:a ".repeat(20_000)));
        }
        // These end in the keyword, so the namespace after it counts.
        for before in ["p:-1.", "p:.5.", "p:.", "_:a:-1.", "1.", "."] {
            let document = format!("{before}base <u:{long}/> {}", "<> , ".repeat(20_000));
            refused(&document);
        }
    }

    #[test]
    fn an_absolute_iri_counts_the_room_for_the_base() {
        let document = format!("@base <http://b/{}/> .\n<u:s> <u:p> {} <u:o> .", "a".repeat(4_000), "<u:>,".repeat(200_000));
        assert_eq!(check_n3(document.as_bytes(), 20), Err(EXPANDS_TOO_FAR));
        assert_eq!(turtle(&document), Err(EXPANDS_TOO_FAR));
        let prefixes = (0..50_000).map(|i| format!("PREFIX p{i}: <u:> ")).collect::<String>();
        assert_eq!(check_turtle(prefixes.as_bytes(), 4_000), Err(EXPANDS_TOO_FAR));
        assert!(check_turtle(prefixes.as_bytes(), 100).is_ok());
        let ordinary = "<http://example.org/a> <http://example.org/b> <http://example.org/c> .\n".repeat(50_000);
        assert!(check_n3(ordinary.as_bytes(), 1_000).is_ok());
    }

    #[test]
    fn long_and_short_prefixes_together_are_accepted() {
        // One long prefix used a few times, beside a short one used throughout.
        let document = format!(
            "@prefix query: <http://example.org/sparql?query={}> .\n\
             @prefix ex: <http://example.org/> .\n{}query:1 a ex:Query .\n",
            "x".repeat(5_000),
            "ex:s ex:p ex:o , 'ex:' .\n".repeat(20_000),
        );
        assert!(turtle(&document).is_ok());
        assert!(check_n3(document.as_bytes(), 60).is_ok());
    }

    #[test]
    fn names_that_look_like_keywords_are_not_directives() {
        for name in [
            "base:is", "ex:base", "ex:knowledge_base", "ex:data-base", "prefix:is", "ex:prefix",
            "ex:offset_1base", "ex:1base", "ex:a.base", "ex:1.2.prefix", "_:b1.base", "ex:a:1base",
        ] {
            let document = format!("<http://ex/s> {name} <some/thing/relative> .\n").repeat(20_000);
            assert_eq!(
                turtle(&document),
                Ok(TurtleShape {
                    may_expand_too_far: false
                }),
                "{name}"
            );
        }
        // Many small documents joined together, each with its own header.
        let joined = (0..5_000)
            .map(|i| {
                format!(
                    "@base <http://example.org/doc/{i}> .\n@prefix : <#> .\n\
                     @prefix ex: <http://example.org/ns#> .\n:it a ex:Thing ; ex:in <./> .\n"
                )
            })
            .collect::<String>();
        assert!(turtle(&joined).is_ok());
    }

    /// The floor is for a whole document, so a part does not get it.
    #[test]
    fn a_part_has_only_its_share_of_the_limit() {
        let part = format!("<a:s> <a:{}> 1, 2, 3 .\n", "p".repeat(5_000)).repeat(20);
        for (namespace, fits) in [(10, true), (40_000, false)] {
            let whole = check_turtle(part.as_bytes(), namespace);
            assert_eq!(whole.map(|shape| shape.may_expand_too_far), Ok(false));
            let shape = check_turtle_part(part.as_bytes(), namespace);
            assert_eq!(shape.is_ok_and(|shape| !shape.may_expand_too_far), fits);
        }
        assert!(part_limit(part.len()) < expansion_limit(part.len()));
        let document = part.repeat(3);
        assert!(3 * part_limit(part.len()) <= expansion_limit(document.len()));
    }

    #[test]
    fn only_a_document_that_could_expand_too_far_needs_counting() {
        let small = "@prefix ex: <http://example.org/> . ex:a ex:p ex:b, ex:c .";
        assert_eq!(
            turtle(small),
            Ok(TurtleShape {
                may_expand_too_far: false
            })
        );
        let ordinary = (0..100_000)
            .map(|i| format!("<http://example.org/item/{i}> a ex:Item ; ex:size {i} ; ex:list ( {i} ex:b ) .\n"))
            .collect::<String>();
        assert_eq!(
            turtle(&format!("@prefix ex: <http://example.org/> .\n{ordinary}")),
            Ok(TurtleShape {
                may_expand_too_far: false
            })
        );
        let objects = "ex:b,".repeat(100_000);
        let large = format!(
            "@prefix ex: <http://example.org/{}> . ex:a ex:p {objects} 1 .",
            "x".repeat(200)
        );
        assert_eq!(
            turtle(&large),
            Ok(TurtleShape {
                may_expand_too_far: true
            })
        );
        assert_eq!(
            turtle("<a:s> <a:p> \"long\" ~ <a:r> ."),
            Ok(TurtleShape {
                may_expand_too_far: true
            })
        );
        assert_eq!(
            turtle("<a:s> <a:p> 1 {| <a:q> 2 |} ."),
            Ok(TurtleShape {
                may_expand_too_far: true
            })
        );
    }

    #[test]
    fn a_document_that_the_scan_may_misread_needs_counting() {
        for text in [
            "<a:s> <a:p> \"a\n b\" .",
            "<a:s> <a:p> 'a\r b' .",
            "<a:s> <a:p> <a b> .",
            "<a:s> <a:p> <a\n> .",
            "<a:s> <a:p> \"a",
            "<a:s> <a:p> \"\"\"a\"\"",
            "<a:s> <a:p> <a",
            "<a:s> <a:p> <<( <a:s> <a:p> 1 )>> .",
        ] {
            assert!(turtle(text).unwrap().may_expand_too_far, "{text}");
        }
        assert!(!turtle("<a:s> <a:p> \"\"\"a\nb\"\"\" .").unwrap().may_expand_too_far);
    }

    #[test]
    fn n3_that_could_be_read_two_ways_is_refused() {
        let n3 = |text: &str| check_n3(text.as_bytes(), 20);
        assert_eq!(
            n3("{ ?a ?b ?c } <= { ?d ?e ?f } . <a:b>"),
            Err(UNSUPPORTED_N3)
        );
        assert_eq!(n3("<a:s> <='> <a:o> ."), Err(UNSUPPORTED_N3));
        assert!(n3("<-relative> <a:p> <=other> .").is_ok());
        assert!(n3("@prefix solid: <http://www.w3.org/ns/solid/terms#>. _:p a solid:InsertDeletePatch; solid:inserts { <a:s> <a:p> <a:o> }.").is_ok());
    }

    #[test]
    fn unfinished_tokens_end_the_scan() {
        for text in [
            "<", "<a", "<a\\", "\"", "\"a\\", "'''a''", "\"\"\"", "a:\\", "#", "<<", ">", "@",
        ] {
            let _ = turtle(text);
            let _ = check_n3(text.as_bytes(), 0);
        }
    }
}
