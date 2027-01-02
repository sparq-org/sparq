//! (epic sq-tonhr, child sq-tonhr.6) SHACL Compact Syntax
//! (1.2 + extended) parser for sparq — **rdf-shuttle-generated**.
//!
//! Two checked-in parsers generated from ONE Shuttle grammar
//! (`grammar/shaclc12ext.shuttle`; provenance in [`provenance`]):
//!
//! * **strict** ([`Profile::Strict`], `src/raw/shaclc12.rs`): the W3C CG
//!   SHACL Compact Syntax surface plus the RDF 1.2 layer (triple terms in
//!   value positions, directional language tags, `TripleTerm` nodeKind,
//!   `reifierShape` / `reificationRequired`). The four shaclc-js extensions
//!   are absent from its parse tables, so strict mode provably rejects them
//!   — fixing shaclc-js's strict-mode enforcement leak by construction.
//! * **extended** ([`Profile::Extended`], `src/raw/shaclc12ext.rs`): strict
//!   plus the shaclc-js extensions (turtle-style node-shape annotation
//!   lists, `% … %` property-shape escapes, trailing arbitrary Turtle
//!   statements, the `a` keyword).
//!
//! The language is specified in `site/specs/shacl-compact-extended.typ`;
//! `tests/spec_examples.rs` runs every example of that document.
//! Both profiles accept valid documents with up to 64 open brackets
//! ([`MAX_NESTING`]). Deeper input can fail with `MAXDEPTH`.
//!
//! The crate-root API converts the generated term model into
//! [`oxrdf::Triple`] shapes triples — the same model `sparq-shacl` consumes
//! — so an SCS document feeds SHACL validation exactly like a Turtle shapes
//! graph would. The raw generated modules (streaming callback + chunked
//! push parsing on the zero-dependency generated term model) stay public in
//! [`raw`].
//!
//! With `scs` enabled, `sparq-wasm`'s `Store.parseShaclCompact` calls
//! [`parse_strict`]. The deprecated `sparq-shacl` parser (feature `scs`)
//! serves as the oracle in `tests/differential_scs.rs` for shared fixtures.
//!
//! Both directions ship: parsing (above) and the derived
//! **residual-consumption printer** — [`write()`] starts with the whole graph
//! as a residual, each printed construct consumes the triples it re-emits
//! on parse, and a non-empty residual is the typed
//! "not compact-expressible" verdict ([`ShaclcWriteError`]), never a lossy
//! document. This is the first Rust-side SHACL-CS writer.

#![forbid(unsafe_code)]

pub mod provenance;
pub mod raw;

use oxrdf::{Literal, NamedOrBlankNode, Term, Triple};

/// Pass this base IRI to [`parse`] to use the corpus convention in the absence
/// of a `BASE` directive. It matches `sparq-shacl`’s `scs::DEFAULT_BASE`.
pub const DEFAULT_BASE: &str = "urn:x-base:default";

/// Both parsers accept 64 open brackets in a valid document. Each `{`, `(`,
/// `[` or `<<(` token counts once. Deeper input can end in a [`ShaclcError`]
/// with code `"MAXDEPTH"` because the parsers count recursive productions.
/// [`write()`] reserves one level for the shape body. It does not count an array
/// around triple terms, so its documents have at most 65 open brackets.
pub const MAX_NESTING: usize = 1 + raw::shaclc12ext::MAX_PRINT_DEPTH;

/// At this depth copying a triple term into a residual would recurse too far.
const MAX_COPIED_NESTING: usize = 1000;

/// Which generated parser to use. See the crate docs for the exact split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    /// SHACL Compact Syntax 1.2, W3C CG surface + RDF 1.2 layer only.
    Strict,
    /// [`Profile::Strict`] plus the four shaclc-js extensions.
    Extended,
}

/// A SHACL Compact Syntax error. Source positions start at one. Both coordinates
/// are zero for an invalid `base` or when no position is available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaclcError {
    /// Line of the offending token, or zero if unavailable.
    pub line: usize,
    /// 1-based byte column of the offending token, or zero if unavailable.
    pub column: usize,
    /// Machine-readable code from the parser or the conversion and validation steps.
    pub code: Option<&'static str>,
    /// Human-readable message.
    pub message: String,
}

impl std::fmt::Display for ShaclcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SHACL-CS parse error (line {}:{}): {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for ShaclcError {}

/// What a parse leaves behind besides the triples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Final binding of each prefix in first declaration order. The predeclared
    /// `rdf`, `rdfs`, `sh`, `xsd` and `owl` come first, even if rebound.
    pub prefixes: Vec<(String, String)>,
    /// The final base IRI (the `BASE` directive if declared, else the
    /// `base` argument).
    pub base: String,
}

/// Bridges one generated module's term model to `oxrdf` (each artifact has
/// its own nominal types, so the bridge is stamped per module).
macro_rules! oxrdf_bridge {
    ($m:path, $modname:ident) => {
        mod $modname {
            use super::{Outcome, ShaclcError, ShaclcWriteError};
            use oxrdf::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Term, Triple};
            use $m as m;

            fn internal(what: &str) -> ShaclcError {
                ShaclcError {
                    line: 0,
                    column: 0,
                    code: Some("INTERNAL"),
                    message: format!("generated parser emitted {what} in an impossible position"),
                }
            }

            fn term(t: &m::Term) -> Result<Term, ShaclcError> {
                Ok(match t {
                    // IRIs are grammar-validated (IRIREF charset) and RFC-3986
                    // resolved by the generated parser; blank-node labels are
                    // parser-allocated (`b0`, `b1`, ...).
                    m::Term::NamedNode(v) => Term::NamedNode(NamedNode::new_unchecked(v.as_ref())),
                    m::Term::BlankNode(v) => Term::BlankNode(BlankNode::new_unchecked(v.as_ref())),
                    m::Term::Literal(l) => {
                        let lit = if l.language.is_empty() {
                            let m::Term::NamedNode(dt) = &l.datatype else {
                                return Err(internal("a non-IRI literal datatype"));
                            };
                            Literal::new_typed_literal(
                                l.value.as_ref(),
                                NamedNode::new_unchecked(dt.as_ref()),
                            )
                        } else if let Some(dir) = &l.direction {
                            let dir = match dir.as_ref() {
                                "ltr" => oxrdf::BaseDirection::Ltr,
                                "rtl" => oxrdf::BaseDirection::Rtl,
                                other => return Err(internal(&format!("base direction '{other}'"))),
                            };
                            Literal::new_directional_language_tagged_literal_unchecked(
                                l.value.as_ref(),
                                l.language.as_ref(),
                                dir,
                            )
                        } else {
                            Literal::new_language_tagged_literal_unchecked(
                                l.value.as_ref(),
                                l.language.as_ref(),
                            )
                        };
                        Term::Literal(lit)
                    }
                    m::Term::Triple(q) => Term::Triple(Box::new(triple(q)?)),
                })
            }

            fn triple(t: &m::Triple) -> Result<Triple, ShaclcError> {
                let subject = match term(&t.subject)? {
                    Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n),
                    Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b),
                    _ => return Err(internal("a non-resource subject")),
                };
                let Term::NamedNode(predicate) = term(&t.predicate)? else {
                    return Err(internal("a non-IRI predicate"));
                };
                Ok(Triple { subject, predicate, object: term(&t.object)? })
            }

            fn from_ox_term(t: &Term) -> Result<m::Term, ShaclcWriteError> {
                Ok(match t {
                    Term::NamedNode(n) => m::Term::NamedNode(std::rc::Rc::from(n.as_str())),
                    Term::BlankNode(b) => m::Term::BlankNode(std::rc::Rc::from(b.as_str())),
                    Term::Literal(l) => {
                        let (language, direction): (std::rc::Rc<str>, Option<std::rc::Rc<str>>) =
                            match (l.language(), l.direction()) {
                                (Some(lang), Some(d)) => (
                                    std::rc::Rc::from(lang),
                                    Some(std::rc::Rc::from(match d {
                                        oxrdf::BaseDirection::Ltr => "ltr",
                                        oxrdf::BaseDirection::Rtl => "rtl",
                                    })),
                                ),
                                (Some(lang), None) => (std::rc::Rc::from(lang), None),
                                (None, _) => (std::rc::Rc::from(""), None),
                            };
                        m::Term::Literal(std::rc::Rc::new(m::LiteralData {
                            value: std::rc::Rc::from(l.value()),
                            language,
                            direction,
                            datatype: m::Term::NamedNode(std::rc::Rc::from(l.datatype().as_str())),
                        }))
                    }
                    Term::Triple(q) => m::Term::Triple(std::rc::Rc::new(from_ox_triple(q)?)),
                })
            }

            fn from_ox_triple(t: &Triple) -> Result<m::Triple, ShaclcWriteError> {
                let subject = match &t.subject {
                    NamedOrBlankNode::NamedNode(n) => m::Term::NamedNode(std::rc::Rc::from(n.as_str())),
                    NamedOrBlankNode::BlankNode(b) => m::Term::BlankNode(std::rc::Rc::from(b.as_str())),
                };
                Ok(m::Triple {
                    subject,
                    predicate: m::Term::NamedNode(std::rc::Rc::from(t.predicate.as_str())),
                    object: from_ox_term(&t.object)?,
                })
            }

            pub(super) fn write(
                triples: &[&Triple],
                base_iri: Option<&str>,
                prefixes: &[(String, String)],
            ) -> Result<String, ShaclcWriteError> {
                let mut raw: Vec<m::Triple> = Vec::with_capacity(triples.len());
                for t in triples {
                    raw.push(from_ox_triple(t)?);
                }
                m::write_triples(&raw, base_iri, prefixes).map_err(|e| {
                    let mut residual = Vec::with_capacity(e.residual.len());
                    for t in &e.residual {
                        // the residual came FROM our conversion of valid
                        // oxrdf terms, so converting back cannot fail
                        if let Ok(ox) = triple(t) {
                            residual.push(ox);
                        }
                    }
                    ShaclcWriteError {
                        message: e.message,
                        residual,
                        missing_ontology: e.missing.is_some(),
                    }
                })
            }

            pub(super) fn parse(text: &str, base: &str) -> Result<(Vec<Triple>, Outcome), ShaclcError> {
                let mut raw_triples: Vec<m::Triple> = Vec::new();
                let outcome = m::parse(text, Some(base), |t| raw_triples.push(t)).map_err(|e| {
                    ShaclcError { line: e.line, column: e.column, code: e.code, message: e.message }
                })?;
                let mut triples = Vec::with_capacity(raw_triples.len());
                for t in &raw_triples {
                    triples.push(triple(t)?);
                }
                Ok((triples, Outcome { prefixes: outcome.prefixes, base: outcome.base }))
            }
        }
    };
}

oxrdf_bridge!(crate::raw::shaclc12, bridge_strict);
oxrdf_bridge!(crate::raw::shaclc12ext, bridge_ext);

/// Parses a SHACL Compact Syntax document into `oxrdf` shapes triples with
/// the chosen [`Profile`]. Relative IRIs resolve against `base` (pass
/// [`DEFAULT_BASE`] to mirror the no-`BASE` convention); a document-level
/// `BASE` directive overrides it for subsequent IRIs. Supply an absolute IRI
/// for `base`. The parser checks only that its characters are allowed in an
/// `IRIREF`. Resolution removes dot segments from reference paths.
///
/// Triples retain emission order and duplicates. Even empty input emits the
/// document’s `owl:Ontology` triple last. Blank node labels start at `b0` on
/// each call. Keep them separate when combining documents.
///
/// # Errors
///
/// Returns [`ShaclcError`] for excluded base characters, syntax or nesting
/// errors, invalid generated terms or ill-formed language tags.
///
/// A language tag that is not well-formed ([BCP 47], for example `@e` or
/// `@en-b`) is an error with code `"INVALID_LANGUAGE_TAG"`, as in Turtle. The
/// generated parsers in [`raw`] do not check this.
///
/// [BCP 47]: https://www.rfc-editor.org/rfc/rfc5646#section-2.2.9
pub fn parse(text: &str, base: &str, profile: Profile) -> Result<(Vec<Triple>, Outcome), ShaclcError> {
    if base.contains(excluded_from_iris) {
        return Err(ShaclcError {
            line: 0,
            column: 0,
            code: Some("INVALID_CODEPOINT"),
            message: "the base IRI holds a character that IRIs exclude".into(),
        });
    }
    let parsed = match profile {
        Profile::Strict => bridge_strict::parse(text, base),
        Profile::Extended => bridge_ext::parse(text, base),
    }?;
    if parsed.0.iter().all(has_well_formed_tags) {
        Ok(parsed)
    } else {
        Err(invalid_language_tag(text))
    }
}

/// [`parse`] with [`Profile::Strict`].
pub fn parse_strict(text: &str, base: &str) -> Result<(Vec<Triple>, Outcome), ShaclcError> {
    parse(text, base, Profile::Strict)
}

/// [`parse`] with [`Profile::Extended`].
pub fn parse_extended(text: &str, base: &str) -> Result<(Vec<Triple>, Outcome), ShaclcError> {
    parse(text, base, Profile::Extended)
}

/// The graph could not be printed faithfully in the chosen profile. No partial
/// document is returned. See [`Self::residual`] for the limits on copying triples.
#[derive(Debug, Clone)]
pub struct ShaclcWriteError {
    /// Human-readable verdict.
    pub message: String,
    /// The triples no printable construct could consume. Triples containing
    /// 1,000 or more nested triple terms are too deep to copy. The refusal
    /// counts them in the message or identifies the entire graph as unwritable
    /// when [`Self::missing_ontology`] is true.
    pub residual: Vec<Triple>,
    /// True when no IRI without a fragment is typed `owl:Ontology` (the
    /// document clause re-emits that triple from the base IRI, so no
    /// faithful print exists without it).
    pub missing_ontology: bool,
}

impl std::fmt::Display for ShaclcWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ShaclcWriteError {}

/// Prints shapes triples as a SHACL Compact Syntax document with the chosen
/// [`Profile`]. The document IRI is the first printable fragment-free IRI typed
/// `owl:Ontology`, preferring a match for `base_iri` without its fragment.
/// Repeated triples count once in the printed graph. Unusable prefix labels and
/// unresolved namespace IRIs are skipped. The document re-parses to a graph
/// isomorphic to `triples`.
///
/// # Errors
///
/// Returns [`ShaclcWriteError`] if the ontology triple is missing (including
/// empty input) or any triple cannot be printed in the chosen profile.
///
/// Both profiles refuse IRIs that would change on parsing (`http://e/a/../b`) and
/// language tags that are not well-formed.
/// The writer may refuse a graph at triple depth 64 ([`MAX_NESTING`]) or
/// greater. Count blank nodes on the path from an IRI to the triple's subject
/// (one per list), then add the nested triple terms in its object.
pub fn write(
    triples: &[Triple],
    base_iri: Option<&str>,
    prefixes: &[(String, String)],
    profile: Profile,
) -> Result<String, ShaclcWriteError> {
    // set aside before anything is copied: the rest nests no deeper than MAX_NESTING
    let (kept, held): (Vec<&Triple>, Vec<&Triple>) = triples.iter().partition(|t| survives_parsing(t));
    if document_iri(triples.iter(), base_iri).is_none() {
        return Err(ShaclcWriteError {
            message: "not printable: no IRI without a fragment is typed owl:Ontology".into(),
            residual: copies(triples),
            missing_ontology: true,
        });
    }
    let mut residual = Vec::new();
    if let Some(document) = document_iri(kept.iter().copied(), base_iri) {
        let prefixes: Vec<(String, String)> = prefixes
            .iter()
            .filter(|(_, iri)| iri_is_resolved(iri))
            .cloned()
            .collect();
        let written = match profile {
            Profile::Strict => bridge_strict::write(&kept, Some(document), &prefixes),
            Profile::Extended => bridge_ext::write(&kept, Some(document), &prefixes),
        };
        match written {
            Ok(text) if held.is_empty() => return Ok(text),
            Ok(_) => {}
            Err(e) => residual = e.residual,
        }
    }
    let mut message = format!(
        "graph is not compact-expressible in this profile: {} triple(s) cannot be written",
        residual.len() + held.len()
    );
    if !held.is_empty() {
        message += &format!(
            ", {} of them with an unresolved IRI, an ill-formed language tag or a triple term nested deeper than {MAX_NESTING}",
            held.len()
        );
    }
    residual.extend(copies(held));
    Err(ShaclcWriteError {
        message,
        residual,
        missing_ontology: false,
    })
}

/// The base IRI to print: a base with a fragment would name the ontology without it.
fn document_iri<'a>(
    triples: impl Iterator<Item = &'a Triple>,
    preferred: Option<&str>,
) -> Option<&'a str> {
    let mut candidates = triples.filter_map(|t| match (&t.subject, &t.object) {
        (NamedOrBlankNode::NamedNode(s), Term::NamedNode(o))
            if t.predicate == oxrdf::vocab::rdf::TYPE
                && o.as_str() == "http://www.w3.org/2002/07/owl#Ontology"
                && !s.as_str().contains('#') =>
        {
            Some(s.as_str())
        }
        _ => None,
    });
    let first = candidates.next()?;
    let preferred = preferred.map(|p| p.split('#').next().unwrap_or(p));
    Some(
        preferred
            .and_then(|p| std::iter::once(first).chain(candidates).find(|c| *c == p))
            .unwrap_or(first),
    )
}

fn excluded_from_iris(c: char) -> bool {
    c <= ' ' || "<>\"{}|^`\\".contains(c)
}

/// Whether `iri`, written as an IRIREF, parses back to itself: every character is
/// allowed there and resolution (RFC 3986, section 5.2) changes nothing, because
/// it has a scheme and no path segment is `.` or `..`.
fn iri_is_resolved(iri: &str) -> bool {
    if iri.contains(excluded_from_iris) {
        return false;
    }
    let hier = &iri[..iri.find(['?', '#']).unwrap_or(iri.len())];
    let Some((scheme, rest)) = hier.split_once(':') else {
        return false;
    };
    let path = rest
        .strip_prefix("//")
        .map_or(rest, |r| r.find('/').map_or("", |i| &r[i..]));
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        && !path.split('/').any(|segment| matches!(segment, "." | ".."))
}

fn is_well_formed_tag(tag: &str) -> bool {
    Literal::new_language_tagged_literal("", tag).is_ok()
}

fn has_well_formed_tags(t: &Triple) -> bool {
    triple_terms(t).all(|t| match &t.object {
        Term::Literal(l) => l.language().is_none_or(is_well_formed_tag),
        _ => true,
    })
}

/// The error for the first ill-formed language tag of `text`, a document that the
/// generated parser accepted. That parser reports no position for a literal, so this
/// reads the document again, only as far as needed to know what is a string.
fn invalid_language_tag(text: &str) -> ShaclcError {
    let bytes = text.as_bytes();
    let run = |from: usize, belongs: fn(u8) -> bool| {
        bytes[from..].iter().position(|&b| !belongs(b)).map_or(bytes.len(), |n| from + n)
    };
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'#' => i = run(i, |b| b != b'\n' && b != b'\r'),
            quote @ (b'"' | b'\'') => {
                let long = [quote; 3];
                let end: &[u8] = if bytes[i..].starts_with(&long) { &long } else { &long[..1] };
                i += end.len();
                while i < bytes.len() && !bytes[i..].starts_with(end) {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += end.len();
            }
            // an escape in a name, such as `ex:a\#b`
            b'\\' => i += 2,
            b'<' => {
                let end = run(i + 1, |b| !excluded_from_iris(char::from(b)));
                i = if bytes.get(end) == Some(&b'>') { end + 1 } else { i + 1 };
            }
            b'@' => {
                i = run(i + 1, |b| b.is_ascii_alphanumeric() || b == b'-');
                let name_end = run(i, |b| b.is_ascii_alphanumeric() || b"-_.".contains(&b) || b >= 128);
                let tag = text[start + 1..i].split("--").next().unwrap_or_default();
                // `@en:S` and `@<IRI>` are references to a shape
                if !tag.is_empty() && bytes.get(name_end) != Some(&b':') && !is_well_formed_tag(tag) {
                    let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
                    return ShaclcError {
                        line: text[..start].matches('\n').count() + 1,
                        column: start - line_start + 1,
                        code: Some("INVALID_LANGUAGE_TAG"),
                        message: format!("the language tag '{tag}' is not well-formed"),
                    };
                }
            }
            _ => i += 1,
        }
    }
    ShaclcError {
        line: 0,
        column: 0,
        code: Some("INVALID_LANGUAGE_TAG"),
        message: "a language tag is not well-formed".into(),
    }
}

/// `t`, the triple in its object, the one in that object, and so on.
fn triple_terms(t: &Triple) -> impl Iterator<Item = &Triple> {
    std::iter::successors(Some(t), |t| match &t.object {
        Term::Triple(inner) => Some(inner),
        _ => None,
    })
}

/// Whether every IRI of `t` survives resolution, its language tags are well-formed
/// and its triple terms nest no deeper than [`MAX_NESTING`].
fn survives_parsing(t: &Triple) -> bool {
    has_well_formed_tags(t) && triple_terms(t).enumerate().all(|(depth, t)| {
        depth <= MAX_NESTING
            && match &t.subject {
                NamedOrBlankNode::NamedNode(n) => iri_is_resolved(n.as_str()),
                NamedOrBlankNode::BlankNode(_) => true,
            }
            && iri_is_resolved(t.predicate.as_str())
            && match &t.object {
                Term::NamedNode(n) => iri_is_resolved(n.as_str()),
                Term::Literal(l) => iri_is_resolved(l.datatype().as_str()),
                Term::BlankNode(_) | Term::Triple(_) => true,
            }
    })
}

fn copies<'a>(triples: impl IntoIterator<Item = &'a Triple>) -> Vec<Triple> {
    triples
        .into_iter()
        .filter(|t| triple_terms(t).nth(MAX_COPIED_NESTING).is_none())
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::Term;

    const DOC: &str =
        "BASE <http://example.org/b>\nPREFIX ex: <http://example.org/test#>\nshape ex:S -> ex:C {\n}\n";

    #[test]
    fn parse_strict_emits_shape_triples() {
        let (triples, outcome) = parse_strict(DOC, DEFAULT_BASE).expect("parse");
        assert!(!triples.is_empty());
        assert_eq!(outcome.base, "http://example.org/b");
        let types: Vec<String> = triples
            .iter()
            .filter(|t| t.predicate.as_str() == "http://www.w3.org/1999/02/22-rdf-syntax-ns#type")
            .map(|t| t.object.to_string())
            .collect();
        assert!(
            types.iter().any(|o| o.contains("http://www.w3.org/ns/shacl#NodeShape")),
            "expected a sh:NodeShape typing, got {types:?}"
        );
    }

    #[test]
    fn parse_dispatches_on_profile() {
        let s = parse(DOC, DEFAULT_BASE, Profile::Strict).expect("strict");
        let e = parse(DOC, DEFAULT_BASE, Profile::Extended).expect("extended");
        assert_eq!(s.0, e.0);
        assert_eq!(s.1, e.1);
    }

    #[test]
    fn predeclared_prefixes_come_first_in_declaration_order() {
        let (_, outcome) = parse_strict("shape <http://e/S> {\n}\n", DEFAULT_BASE).expect("parse");
        let names: Vec<&str> = outcome.prefixes.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["rdf", "rdfs", "sh", "xsd", "owl"]);
        assert_eq!(outcome.base, DEFAULT_BASE);
    }

    #[test]
    fn declared_prefix_appends_after_predeclared() {
        let doc = "PREFIX ex: <http://example.org/x#>\nshape ex:S {\n}\n";
        let (_, outcome) = parse_strict(doc, DEFAULT_BASE).expect("parse");
        assert_eq!(
            outcome.prefixes.last().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("ex", "http://example.org/x#"))
        );
    }

    #[test]
    fn strict_rejects_the_annotation_list_extension_with_position() {
        // The turtle-style node-shape annotation list is a shaclc-js
        // EXTENSION: extended accepts, strict rejects — the enforcement-leak
        // fix, observable at the API level.
        let doc = "PREFIX ex: <http://example.org/test#>\nshape ex:S ;\n  ex:myProperty 1\n{\n}\n";
        let err = parse_strict(doc, DEFAULT_BASE).expect_err("strict must reject");
        assert!(err.line >= 2, "error should point at the extension, got {err}");
        assert!(err.code.is_some(), "stable code expected, got {err:?}");
        assert!(parse_extended(doc, DEFAULT_BASE).is_ok(), "extended must accept");
    }

    #[test]
    fn undeclared_prefix_is_a_stable_code() {
        let err = parse_strict("shape nope:S {\n}\n", DEFAULT_BASE).expect_err("must reject");
        assert_eq!(err.code, Some("UNDECLARED_PREFIX"));
        let shown = err.to_string();
        assert!(shown.contains("line 1"), "display carries the position: {shown}");
    }

    #[test]
    fn dir_lang_literal_converts_to_directional_oxrdf_literal() {
        let doc =
            "PREFIX ex: <http://example.org/test#>\nshape ex:S {\n  ex:greeting hasValue=\"x\"@en--ltr .\n}\n";
        let (triples, _) = parse_strict(doc, DEFAULT_BASE).expect("parse");
        let lit = triples
            .iter()
            .find_map(|t| match &t.object {
                Term::Literal(l) if l.value() == "x" => Some(l.clone()),
                _ => None,
            })
            .expect("dir-lang literal present");
        assert_eq!(lit.language(), Some("en"));
        assert_eq!(lit.direction(), Some(oxrdf::BaseDirection::Ltr));
    }

    #[test]
    fn triple_term_value_converts_to_oxrdf_triple_term() {
        let doc =
            "PREFIX ex: <http://example.org/test#>\nshape ex:S {\n  ex:statement hasValue=<<( ex:s ex:p ex:o )>> .\n}\n";
        let (triples, _) = parse_strict(doc, DEFAULT_BASE).expect("parse");
        assert!(
            triples.iter().any(|t| matches!(&t.object, Term::Triple(_))),
            "expected an embedded triple term object"
        );
    }

    #[test]
    fn profile_and_error_types_behave_like_values() {
        assert_eq!(Profile::Strict, Profile::Strict);
        assert_ne!(Profile::Strict, Profile::Extended);
        let e = ShaclcError { line: 2, column: 5, code: None, message: "m".into() };
        assert_eq!(e.clone(), e);
        assert!(format!("{e:?}").contains("ShaclcError"));
    }
}
