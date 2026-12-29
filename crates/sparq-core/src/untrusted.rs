//! Bounds for RDF from an untrusted source, such as a request body.
//!
//! A cap on the size of a document does not bound the memory it takes to read. One long prefix can
//! be used thousands of times, XML entities and JSON-LD contexts multiply, and nested triple terms
//! overflow the stack. The JSON-LD and RDF/XML loaders have limits of their own on all of these.
//! For the other syntaxes, call [`check_untrusted`] before
//! [`Graph::load_str`](crate::Graph::load_str).

pub mod rdfxml;

use oxttl::{TriGParser, TurtleParser};
pub use sparq_jsonld::rdf_text::{check_n3, TextBudget};
use sparq_jsonld::rdf_text::{check_turtle, EXPANDS_TOO_FAR, NESTS_TOO_DEEPLY};

/// Refuses a document in `format`, a name that [`Graph::load_str`](crate::Graph::load_str) takes,
/// that would take memory out of proportion to its size, or stack, to parse. Relative IRIs resolve
/// against `base`. A format that this does not check passes.
///
/// Most documents cost a linear scan or two. Turtle and TriG that could expand too far are parsed as a
/// stream first, to count the text. `Ok(())` does not say that the document is well formed.
///
/// # Errors
///
/// The limit that was passed ([`is_limit`] tells), or the syntax error met first.
pub fn check_untrusted(document: &[u8], format: &str, base: Option<&str>) -> Result<(), String> {
    let Some(mut budget) = check_shape(document, format, base)? else {
        return Ok(());
    };
    let invalid = |e: &dyn std::fmt::Display| e.to_string();
    if crate::is_turtle_format(format) {
        let mut parser = TurtleParser::new();
        if let Some(base) = base {
            parser = parser.with_base_iri(base).map_err(|e| invalid(&e))?;
        }
        for triple in parser.for_slice(document) {
            budget.count(&triple.map_err(|e| invalid(&e))?)?;
        }
    } else {
        let mut parser = TriGParser::new();
        if let Some(base) = base {
            parser = parser.with_base_iri(base).map_err(|e| invalid(&e))?;
        }
        for quad in parser.for_slice(document) {
            budget.count(&quad.map_err(|e| invalid(&e))?)?;
        }
    }
    Ok(())
}

/// The part of [`check_untrusted`] that only scans the document. A budget says that its terms could
/// expand too far, so the caller has to count each statement as it parses it.
pub(crate) fn check_shape(
    document: &[u8],
    format: &str,
    base: Option<&str>,
) -> Result<Option<TextBudget>, &'static str> {
    let line_based = matches!(
        format,
        "ntriples"
            | "n-triples"
            | "nt"
            | "application/n-triples"
            | "nquads"
            | "n-quads"
            | "nq"
            | "application/n-quads"
    );
    if !(line_based || crate::is_turtle_format(format) || crate::is_trig_format(format)) {
        return Ok(None);
    }
    // The line-based syntaxes write every term out in full, so there is no base.
    let base_length = base.filter(|_| !line_based).map_or(0, str::len);
    let shape = check_turtle(document, base_length)?;
    Ok((shape.may_expand_too_far && !line_based).then(|| TextBudget::for_document(document.len())))
}

/// Whether `error` says that a document passed a limit, and not that it is malformed. Such a message
/// quotes nothing from the document.
#[must_use]
pub fn is_limit(error: &str) -> bool {
    [
        EXPANDS_TOO_FAR,
        NESTS_TOO_DEEPLY,
        rdfxml::EXPANSION_LIMIT_EXCEEDED,
        rdfxml::ELEMENTS_TOO_DEEP,
        rdfxml::TOO_MANY_NAMES,
    ]
    .contains(&error)
        || sparq_jsonld::untrusted::is_limit(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_jsonld::rdf_text::expansion_limit;

    /// Whatever the scan calls small is small, for documents made of tokens in any order.
    #[test]
    fn a_document_that_needs_no_counting_expands_within_the_limit() {
        let prefix = format!("@prefix q: <http://q/{}> . ", "x".repeat(30_000));
        let mut large = 0;
        for unit in [
            "q:a,",
            "q:a;q:a q:a,",
            "q:a q:a q:a.",
            "[q:a q:a],",
            "(q:a),",
            "()",
            "(1)(1),",
            "((1)),",
            "(1 q:a),",
            "(-1-1-1),",
            "(1.1.1),",
            "(_:a_:b),",
            "(1q:a),",
            "('a''b'),",
            "(<a:b><a:c>),",
            "[q:a[q:a 1]],",
        ] {
            let body = unit.repeat(1_000);
            for document in [
                format!("{prefix} q:s q:p {body} 1 ."),
                format!("{prefix} q:s q:p ({body}) ."),
                format!("{prefix} q:g {{ q:s q:p {body} 1 }}"),
                format!("{prefix} q:g {{ q:s q:p ({body}) }}"),
                format!("{prefix} {body}"),
            ] {
                let shape = check_turtle(document.as_bytes(), 0);
                let mut written = 0;
                for quad in TriGParser::new().for_slice(&document) {
                    let Ok(quad) = quad else { break };
                    written += quad.to_string().len();
                }
                if written > expansion_limit(document.len()) {
                    large += 1;
                    assert!(
                        shape.map_or(true, |s| s.may_expand_too_far),
                        "{unit}: {written}"
                    );
                }
            }
        }
        assert!(large >= 10, "{large}");
    }

    #[test]
    fn a_long_name_used_many_times_is_refused() {
        let body = format!(
            "@prefix q: <http://q/{}> . <a:s> <a:p> {} 1 .",
            "x".repeat(20_000),
            "q:a,".repeat(10_000)
        );
        for format in ["turtle", "trig"] {
            let refused = check_untrusted(body.as_bytes(), format, None).unwrap_err();
            assert!(is_limit(&refused), "{format}: {refused}");
        }
        assert!(check_untrusted(b"<a> <p> <b> .", "turtle", Some("http://ex/")).is_ok());
    }
}
