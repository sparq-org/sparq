//! SPARQL `VERSION` announcements beside the algebra, which has no place for them.
//!
//! The caller's configured [`SparqlParser`] parses the unchanged text and returns every
//! label with the algebra: from the prologue of a query, and from the prologue before each
//! operation of an update. A `VERSION` in a comment, IRI, prefixed name or literal is none.
//!
//! # Errors
//!
//! A rejected request yields the parser's own syntax error, displayed unchanged.

use std::fmt;

use spargebra::{Query, SparqlParser, SparqlSyntaxError, Update};

/// Parses a SPARQL query and returns its `VERSION` labels in source order.
///
/// The configured `parser` (base IRI, prefixes, custom aggregates) parses the
/// unchanged `query`. Labels are decoded
/// but not validated: supported-label and EBV compatibility checks belong to
/// [`crate::PreparedQuery::from_query_with_versions`].
///
/// # Examples
///
/// ```
/// use spargebra::SparqlParser;
///
/// let (query, versions) = sparq_engine::parse_versioned_query(
///     SparqlParser::new(),
///     "# VERSION '1.1'\nVERSION '1.2' ASK { <urn:s> <urn:p> \"VERSION '1.1'\" }",
/// )?;
/// assert_eq!(versions, ["1.2"]);
/// let prepared = sparq_engine::PreparedQuery::from_query_with_versions(query, versions)?;
/// assert_eq!(prepared.versions(), ["1.2"]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns a syntax error, with the parser's diagnostic text unchanged, when
/// the parser rejects `query`.
pub fn parse_versioned_query(
    parser: SparqlParser,
    query: &str,
) -> Result<(Query, Vec<String>), VersionedParseError> {
    parser.parse_query_with_versions(query).map_err(VersionedParseError)
}

/// Parses a SPARQL update and returns its `VERSION` labels in source order.
///
/// Behaves like [`parse_versioned_query`] for the update grammar, where a prologue can stand
/// before each operation and after the last `;`. Labels are not validated:
/// [`crate::parse_update`] does that.
///
/// # Examples
///
/// ```
/// use spargebra::SparqlParser;
///
/// let (update, versions) = sparq_engine::parse_versioned_update(
///     SparqlParser::new(),
///     "PREFIX ex: <http://ex/> VERSION \"1.1\" INSERT DATA { ex:s ex:p ex:o }",
/// )?;
/// assert_eq!(versions, ["1.1"]);
/// assert_eq!(update.operations.len(), 1);
/// # Ok::<(), sparq_engine::VersionedParseError>(())
/// ```
///
/// # Errors
///
/// Returns a syntax error, with the parser's diagnostic text unchanged, when
/// the parser rejects `update`.
pub fn parse_versioned_update(
    parser: SparqlParser,
    update: &str,
) -> Result<(Update, Vec<String>), VersionedParseError> {
    parser.parse_update_with_versions(update).map_err(VersionedParseError)
}

/// The text of a parsed request with its `VERSION` labels, which its algebra has lost.
///
/// For a caller that rewrites the algebra and hands text on:
/// [`parse_versioned_query`] and [`parse_versioned_update`] return the same labels for it.
///
/// ```
/// use spargebra::SparqlParser;
///
/// let (query, versions) = sparq_engine::parse_versioned_query(
///     SparqlParser::new(),
///     "PREFIX ex: <http://ex/> VERSION \"1.2\" ASK { ex:s ex:p ex:o }",
/// )?;
/// assert_eq!(
///     sparq_engine::versioned_text(&versions, &query),
///     "VERSION \"1.2\"\nASK WHERE { <http://ex/s> <http://ex/p> <http://ex/o> . }",
/// );
/// # Ok::<(), sparq_engine::VersionedParseError>(())
/// ```
pub fn versioned_text(versions: &[String], request: &impl fmt::Display) -> String {
    use fmt::Write;
    let mut text = String::new();
    for label in versions {
        // Written as a literal, which escapes it.
        let label = oxrdf::Literal::new_simple_literal(label);
        writeln!(text, "VERSION {label}").expect("writing to a String");
    }
    write!(text, "{request}").expect("writing to a String");
    text
}

/// Error from [`parse_versioned_query`] or [`parse_versioned_update`].
///
/// It displays exactly as the parser's own error, so callers that
/// report `to_string()` keep their existing diagnostics.
#[derive(Debug)]
pub struct VersionedParseError(SparqlSyntaxError);

impl VersionedParseError {
    /// Returns `true` when the parser rejected the request's syntax.
    pub fn is_syntax(&self) -> bool {
        true
    }

    /// Returns `true` when an accepted prologue could not be accounted for.
    #[deprecated(note = "the parser returns the labels itself, so this is always false")]
    pub fn is_prologue(&self) -> bool {
        false
    }
}

impl fmt::Display for VersionedParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for VersionedParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
