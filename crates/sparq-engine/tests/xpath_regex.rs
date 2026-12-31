//! `REGEX` and `REPLACE` take the regular expressions of XPath, not those of the regex crate.
//! Most cases come from the W3C test suite for XPath (<https://github.com/w3c/qt3tests>, `fn-matches`
//! and `fn-replace`). `sparq_substrate::xpath_regex` tests the translation itself.
#![cfg(feature = "regex")]

use sparq_core::Graph;

fn answers(graph: &Graph, query: &str) -> Vec<Option<String>> {
    sparq_engine::query(graph, query)
        .unwrap()
        .rows
        .iter()
        .map(|row| row[0].as_ref().map(ToString::to_string))
        .collect()
}

/// `text` as a SPARQL and N-Triples string.
fn quote(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('\t', "\\t");
    format!("\"{escaped}\"")
}

/// The value of a function whose arguments are strings, computed twice: with the strings
/// written in the query, and with the first one read from the data.
fn value(function: &str, arguments: &[&str]) -> Option<String> {
    let quoted: Vec<String> = arguments.iter().map(|a| quote(a)).collect();
    let (text, rest) = (&quoted[0], quoted[1..].join(", "));
    let empty = Graph::load_str("", "turtle").unwrap();
    let written = answers(&empty, &format!("SELECT ({function}({text}, {rest}) AS ?r) {{}}"));
    let data = Graph::load_str(&format!("<urn:s> <urn:p> {text} ."), "turtle").unwrap();
    let read = answers(&data, &format!("SELECT ({function}(?o, {rest}) AS ?r) {{ ?s ?p ?o }}"));
    assert_eq!(written, read, "{function} {arguments:?}");
    if function == "REGEX" {
        let kept = answers(&data, &format!("SELECT ?o {{ ?s ?p ?o FILTER(REGEX(?o, {rest})) }}"));
        let yes = read[0].as_deref().is_some_and(|r| r.starts_with("\"true"));
        assert_eq!(kept.len(), usize::from(yes), "{arguments:?}");
    }
    read.into_iter().next().unwrap()
}

#[test]
fn regex_reads_the_pattern_as_xpath_does() {
    for (arguments, expected) in [
        // A class can take characters away, also with the flag `i`.
        (&["o", "^[a-z-[aeiou]]$"][..], Some(false)),
        (&["O", "[A-Z-[OI]]", "i"], Some(false)),
        (&["x", "[A-Z-[OI]]", "i"], Some(true)),
        // `&&` is no operator.
        (&["&", "[a&&b]"], Some(true)),
        // White space has four characters.
        (&["a\u{A0}b", "a\\sb"], Some(false)),
        (&["a\tb", "a\\sb"], Some(true)),
        // The characters of XML names.
        (&["a_:", "^\\i+$"], Some(true)),
        (&["1.0", "\\i"], Some(false)),
        (&["abc", "\\C"], Some(false)),
        // The flag `x` removes white space, keeps it in a class, and has no comments.
        (&["hello world", "he ll o[ ]worl d", "x"], Some(true)),
        (&["hello world", "hello\\ sworld", "x"], Some(true)),
        (&["a", "a # b", "x"], Some(false)),
        // A category ignores the flag `i`.
        (&["m", "\\p{Lu}", "i"], Some(false)),
        (&["m", "\\P{Lu}", "i"], Some(true)),
        // Not supported, or not a regular expression.
        (&["aa", "(a)\\1"], None),
        (&["a", "\\p{IsBasicLatin}"], None),
        (&["a", "[a--b]"], None),
        // Literal.
        (&["a[b", "a[b", "q"], Some(true)),
    ] {
        let expected =
            expected.map(|e| format!("\"{e}\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        assert_eq!(value("REGEX", arguments), expected, "{arguments:?}");
    }
}

#[test]
fn replace_reads_the_replacement_as_xpath_does() {
    for (arguments, expected) in [
        (&["darted", "^(.*?)d(.*)$", "$1c$2"][..], Some("carted")),
        (&["abc", "(b)", "[$12]"], Some("a[b2]c")),
        (&["abc", "(b)", "[$2]"], Some("a[]c")),
        (&["abc", "b", "[$0]"], Some("a[b]c")),
        (&["abracadabra", "(a)", "\\$$1"], Some("$abr$ac$ad$abr$a")),
        (&["abracadabra", "a", "\\\\"], Some("\\br\\c\\d\\br\\")),
        (&["a b", "\\s", "-", "x"], Some("a-b")),
        // The flag `q` makes the replacement literal too.
        (&["a?b", "a?", "\\$1", "q"], Some("\\$1b")),
        // Errors.
        (&["abc", "b", "$"], None),
        (&["abc", "b", "$y"], None),
        (&["abc", "b", "${0}"], None),
        (&["abc", "b", "\\"], None),
        (&["abc", "b", "\\1"], None),
    ] {
        assert_eq!(value("REPLACE", arguments), expected.map(quote), "{arguments:?}");
    }
}

/// A text of more than 1 MiB goes through the replacement in pieces.
#[test]
fn replace_treats_a_long_text_the_same() {
    let long = "ab".repeat(600_000);
    let graph = Graph::load_str(&format!("<urn:s> <urn:p> \"{long}\" ."), "turtle").unwrap();
    let query = r#"SELECT (REPLACE(?o, "(a)b", "$12\\$") AS ?r) { ?s ?p ?o }"#;
    assert_eq!(answers(&graph, query), [Some(quote(&"a2$".repeat(600_000)))]);
}
