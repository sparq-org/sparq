#![cfg(feature = "regex")]
//! The flags of `REGEX` and `REPLACE`, alone and together, and the ends of lines.

use sparq_core::Graph;

/// Asks with constants and with stored values.
fn value(function: &str, arguments: &[&str]) -> Option<String> {
    let quoted: Vec<String> = arguments
        .iter()
        .map(|a| format!("\"{}\"", a.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")))
        .collect();
    let ask = |graph: &Graph, query: &str| {
        let result = sparq_engine::query(graph, query).unwrap_or_else(|e| panic!("{query}: {e}"));
        result.rows[0][0].as_ref().map(|term| match term {
            oxrdf::Term::Literal(l) => l.value().to_owned(),
            other => panic!("{other}"),
        })
    };
    let empty = Graph::load_str("", "ttl").unwrap();
    let constant = ask(&empty, &format!("SELECT ({function}({}) AS ?r) {{}}", quoted.join(", ")));
    let turtle: String = (0..).zip(&quoted).map(|(i, a)| format!("<urn:s> <urn:p{i}> {a} .\n")).collect();
    let pattern: String = (0..quoted.len()).map(|i| format!("?s <urn:p{i}> ?v{i} . ")).collect();
    let names: Vec<String> = (0..quoted.len()).map(|i| format!("?v{i}")).collect();
    let query = format!("SELECT ({function}({}) AS ?r) {{ {pattern} }}", names.join(", "));
    let stored = ask(&Graph::load_str(&turtle, "ttl").unwrap(), &query);
    assert_eq!(constant, stored, "{function} {arguments:?}");
    constant
}

/// The flags for which `pattern` matches `text`, among all sets of `s`, `m`, `i`, `x` and `q`.
fn flags(text: &str, pattern: &str) -> Vec<String> {
    let all = (0..32).map(|set: u32| {
        "smixq".chars().enumerate().filter(|(i, _)| set & (1 << i) != 0).map(|(_, f)| f).collect::<String>()
    });
    all.filter(|flags| match value("REGEX", &[text, pattern, flags]).as_deref() {
        Some("true") => true,
        Some("false") => false,
        other => panic!("{pattern} {flags}: {other:?}"),
    })
    .collect()
}

#[test]
fn each_flag_has_its_own_effect() {
    let all = flags("", "");
    assert_eq!(all.len(), 32);
    // Text, pattern, flags that it needs, and flags that it can't have.
    for (text, pattern, yes, no) in [
        ("a.b", "a.b", "", ""),
        ("a-b", "a.b", "", "q"),
        // Without `s` the dot stops at both characters that end lines.
        ("a\nb", "a.b", "s", "q"),
        ("a\rb", "a.b", "s", "q"),
        ("a\n\rb", "^a.*b$", "s", "q"),
        ("a\nb", "a[^x]b", "", "q"),
        // Without `m`, `^` and `$` are the ends of the text.
        ("a\nb\nc", "^b$", "m", "q"),
        ("a\nb", "a$", "m", "q"),
        ("a\nb", "^b", "m", "q"),
        ("a\nb", "^a", "", "q"),
        ("a\n", "a$", "m", "q"),
        ("ab", "^ab$", "", "q"),
        ("^ab$", "^ab$", "q", ""),
        ("AB", "ab", "i", ""),
        ("A.B", "a.b", "i", ""),
        ("ab", "a b", "x", "q"),
        ("a b", "a b", "", ""),
    ] {
        let expected: Vec<_> = all
            .iter()
            // `x` removes the space of the pattern unless `q` keeps it.
            .filter(|flags| !(text == "a b" && flags.contains('x') && !flags.contains('q')))
            .filter(|flags| yes.chars().all(|f| flags.contains(f)) && !flags.chars().any(|f| no.contains(f)))
            .cloned()
            .collect();
        assert_eq!(flags(text, pattern), expected, "{text:?} {pattern:?}");
    }
}

#[test]
fn replace_takes_the_same_flags() {
    for (arguments, expected) in [
        (&["a\nb\rc", ".", "-"][..], Some("-\n-\r-")),
        (&["a\nb\rc", ".", "-", "s"], Some("-----")),
        (&["a\nb", "^.", "-"], Some("-\nb")),
        (&["a\nb", "^.", "-", "m"], Some("-\n-")),
        (&["a.b", ".", "-", "q"], Some("a-b")),
        (&["a.b", ".", "$1\\", "q"], Some("a$1\\b")),
        (&["aAb", "a", "-", "i"], Some("--b")),
        (&["ab", "a b", "-", "x"], Some("-")),
        (&["ab", "a", "-", "u"], None),
        (&["ab", "a", "-", "g"], None),
    ] {
        assert_eq!(value("REPLACE", arguments).as_deref(), expected, "{arguments:?}");
    }
    assert_eq!(value("REGEX", &["ab", "a", "u"]), None);
}

/// `$` takes as many digits as there are groups.
#[test]
fn a_replacement_names_groups_that_exist() {
    let nine = "(a)(b)(c)(d)(e)(f)(g)(h)(i)";
    for (pattern, replacement, expected) in [
        (nine, "$9$1", Some("iaj")),
        (nine, "$10", Some("a0j")),
        (nine, "$19", Some("a9j")),
        ("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)", "$10", Some("j")),
        ("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)", "$11", Some("a1")),
        ("(a)bcdefghi", "$2", Some("j")),
        ("abcdefghi", "$0", Some("abcdefghij")),
        ("abcdefghi", "$1", Some("j")),
    ] {
        assert_eq!(value("REPLACE", &["abcdefghij", pattern, replacement]).as_deref(), expected, "{pattern} {replacement}");
    }
}
