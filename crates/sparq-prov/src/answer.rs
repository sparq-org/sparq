//! Reads the values of an expected answer as a person writes them.

use std::collections::HashMap;

use oxrdf::{BlankNode, Term, Variable};
use spargebra::algebra::GraphPattern;
use spargebra::{Query, SparqlParser};

/// Reads the expected answer for [`explain_missing`](crate::explain_missing()) from pairs of a
/// variable and a term.
///
/// A term is written as in SPARQL, and may use the prefixes of `query`: `"Alice"@en`, `17`,
/// `ex:alice`, `<http://example.org/alice>`. `_:b0` means the blank node of the graph with
/// that label. The variable may have its `?` or not.
///
/// ```
/// let query = "PREFIX ex: <http://example.org/> SELECT * { ?s ex:age ?age }";
/// let answer = sparq_prov::parse_answer(query, [("?s", "ex:alice"), ("age", "17")])?;
/// assert_eq!(answer.len(), 2);
/// # Ok::<(), String>(())
/// ```
///
/// # Errors
/// A name is not one of a variable or comes twice, or a text is not one term.
pub fn parse_answer<'a>(
    query: &str,
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<HashMap<Variable, Term>, String> {
    let prologue = prologue(query);
    let mut answer = HashMap::new();
    for (name, text) in values {
        let name = name.trim();
        let bare = name.strip_prefix(['?', '$']).unwrap_or(name);
        let variable =
            Variable::new(bare).map_err(|_| format!("{name:?} is not the name of a variable"))?;
        let term = term(prologue, text.trim()).map_err(|e| format!("?{bare} = {text}: {e}"))?;
        if answer.insert(variable, term).is_some() {
            return Err(format!("?{bare} has two values"));
        }
    }
    Ok(answer)
}

fn term(prologue: &str, text: &str) -> Result<Term, String> {
    if let Some(label) = text.strip_prefix("_:") {
        return match BlankNode::new(label) {
            Ok(node) => Ok(node.into()),
            Err(error) => Err(error.to_string()),
        };
    }
    // A comment in the text ends at the line break.
    let query = format!("{prologue}\nASK {{ VALUES ?value {{ {text}\n}} }}");
    let parsed = SparqlParser::new().parse_query(&query);
    // Two terms or a bracket in the text give another pattern than one table with one value.
    if let Ok(Query::Ask {
        pattern: GraphPattern::Project { inner, .. },
        ..
    }) = parsed
    {
        if let GraphPattern::Values { bindings, .. } = &*inner {
            if let [row] = &bindings[..] {
                if let [Some(value)] = &row[..] {
                    return Ok(value.clone().into());
                }
            }
        }
    }
    Err("not one term as SPARQL writes it".to_owned())
}

/// The declarations at the start of a query, up to its first other keyword.
fn prologue(query: &str) -> &str {
    let mut rest = query;
    loop {
        rest = skip_ignored(rest);
        let declares = ["BASE", "PREFIX", "VERSION"].iter().any(|keyword| {
            rest.get(..keyword.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(keyword))
        });
        if !declares {
            return &query[..query.len() - rest.len()];
        }
        // Each declaration ends with an IRI or a string.
        while let Some(first) = rest.chars().next() {
            let end = match first {
                '<' => Some('>'),
                '"' | '\'' => Some(first),
                _ => None,
            };
            rest = &rest[first.len_utf8()..];
            if let Some(end) = end {
                rest = rest.split_once(end).map_or("", |(_, after)| after);
                break;
            }
            rest = skip_ignored(rest);
        }
    }
}

/// Skips white space and comments.
fn skip_ignored(text: &str) -> &str {
    let mut rest = text.trim_start();
    while rest.starts_with('#') {
        rest = rest
            .split_once(['\n', '\r'])
            .map_or("", |(_, after)| after.trim_start());
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(query: &str, text: &str) -> Result<String, String> {
        let answer = parse_answer(query, [("?v", text)])?;
        Ok(answer[&Variable::new_unchecked("v")].to_string())
    }

    #[test]
    fn a_value_is_one_term() {
        let query = "PREFIX : <http://e/> SELECT * { ?s ?p ?o }";
        for (text, term) in [
            (" :a ", "<http://e/a>"),
            ("<http://e/#b>", "<http://e/#b>"),
            ("\"a # b\"@en # why", "\"a # b\"@en"),
            ("'17'^^<http://e/t>", "\"17\"^^<http://e/t>"),
            ("17", "\"17\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
            (
                "true",
                "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>",
            ),
            ("_:b0", "_:b0"),
            (
                "<<( :a :b 'c' )>>",
                "<<( <http://e/a> <http://e/b> \"c\" )>>",
            ),
        ] {
            assert_eq!(read(query, text).as_deref(), Ok(term), "{text}");
        }
        for text in [
            "",
            "UNDEF",
            "?x",
            "a",
            ":a :b",
            "ex:a",
            "_:",
            ":a } ?s ?p ?o . VALUES ?w { :b",
            ":a } } ASK { VALUES ?value { :a",
        ] {
            let error = read(query, text).unwrap_err();
            assert!(error.starts_with(&format!("?v = {text}: ")), "{error}");
        }
    }

    #[test]
    fn names_are_variables() {
        let read = |names: &[&str]| parse_answer("ASK {}", names.iter().map(|&n| (n, "1")));
        assert_eq!(read(&["?a", "$b", " c "]).unwrap().len(), 3);
        assert_eq!(read(&["?a", "a"]).unwrap_err(), "?a has two values");
        for name in ["", "?", "??a", "a b", "a-b"] {
            let error = read(&[name]).unwrap_err();
            assert_eq!(error, format!("{name:?} is not the name of a variable"));
        }
    }

    #[test]
    fn the_prologue_ends_before_the_query() {
        for version in ["", "VERSION \"1.2\"", "version '1.2' # <"] {
            let query = format!("{version}\nSELECT * {{ ?s <http://e/p> \"o\" }}");
            assert_eq!(read(&query, "<http://e/a>").unwrap(), "<http://e/a>");
        }
    }

    #[test]
    fn the_prefixes_of_the_query_count() {
        for (query, term) in [
            ("prefix ex:<http://e/>select * {}", "<http://e/a>"),
            (
                "# PREFIX ex: <http://no/>\nBASE <http://e/>\r\n# <\nPREFIX # <\n ex: # >\n<b#> ASK {}",
                "<http://e/b#a>",
            ),
            (
                "VERSION \"1.2\" PREFIX é: <http://e/é> PREFIX ex: <http://e/> \
                 SELECT ?PREFIX { ?s ex:p \"PREFIX ex: <http://no/>\" }",
                "<http://e/a>",
            ),
            (
                "PREFIX ex: <http://no/> PREFIX ex: <http://e/> CONSTRUCT { ?s ?p ?o } WHERE { }",
                "<http://e/a>",
            ),
        ] {
            assert_eq!(read(query, "ex:a").as_deref(), Ok(term), "{query}");
        }
        for query in ["", "é", "#", "SELECT"] {
            assert_eq!(read(query, "'a'").as_deref(), Ok("\"a\""), "{query}");
        }
        for query in ["PREFIX", "PREFIX ex: <http://e/", "VERSION '1", "BASE #"] {
            assert!(read(query, "'a'").is_err(), "{query}");
        }
    }
}
