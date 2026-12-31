//! What rdflib.js 2.4.2 keeps of the same documents was read off its own parser. The package's
//! JavaScript tests compare the two parsers on many more.

use super::{join, plain_number, turtle};
use crate::table::{kind, Table};

const DOCUMENT: &str = "https://pod.example/notes/today.ttl";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// A term as it stands in the table, lists included.
fn show(table: &Table, term: u32) -> String {
    let word = table.terms()[term as usize];
    let (what, rest) = (word & 7, word >> 3);
    let text = table.text(term);
    match what {
        kind::IRI => format!("<{text}>"),
        kind::BLANK => format!("_:{text}"),
        kind::TYPED => format!("{text:?}^^{}", table.text(rest).replace(XSD, "xsd:")),
        kind::TAGGED => format!("{text:?}@{}", table.text(rest)),
        kind::DOUBLE => format!("double {text}"),
        kind::LIST => {
            let lists = table.lists();
            let (start, length) = (rest as usize + 1, lists[rest as usize] as usize);
            let items: Vec<String> = lists[start..start + length]
                .iter()
                .map(|&item| show(table, item))
                .collect();
            format!("({})", items.join(" "))
        }
        other => panic!("unknown kind {other}"),
    }
}

fn statements(text: &str) -> Vec<String> {
    let table = turtle(text, DOCUMENT).unwrap_or_else(|| panic!("{text}"));
    let rows = table.statements();
    rows.chunks(3)
        .map(|row| {
            row.iter()
                .map(|&t| show(&table, t))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// The objects of the statements, for documents about terms.
fn objects(list: &str) -> Vec<String> {
    let all = statements(&format!("<#s> <#p> {list} ."));
    let start = format!("<{DOCUMENT}#s> <{DOCUMENT}#p> ");
    all.iter()
        .map(|row| row.strip_prefix(&start).unwrap().to_string())
        .collect()
}

#[test]
fn numbers_and_booleans_are_kept_as_javascript_prints_them() {
    assert_eq!(
        objects("1, 007, +5, -0, 1.0, 1.50, -2.250, 0.10, .5, true, false, 1.0e3, 1E3"),
        [
            r#""1"^^xsd:integer"#,
            r#""7"^^xsd:integer"#,
            r#""5"^^xsd:integer"#,
            r#""0"^^xsd:integer"#,
            r#""1"^^xsd:decimal"#,
            r#""1.5"^^xsd:decimal"#,
            r#""-2.25"^^xsd:decimal"#,
            r#""0.1"^^xsd:decimal"#,
            r#""0.5"^^xsd:decimal"#,
            r#""1"^^xsd:boolean"#,
            r#""0"^^xsd:boolean"#,
            "double 1.0e3",
            "double 1E3",
        ]
    );
    // Written with quotes they are any other literal.
    assert_eq!(
        objects(
            r#""1.50"^^<http://www.w3.org/2001/XMLSchema#decimal>, "1e3"^^<http://www.w3.org/2001/XMLSchema#double>"#
        ),
        [r#""1.50"^^xsd:decimal"#, r#""1e3"^^xsd:double"#]
    );
}

#[test]
fn digits_that_a_javascript_number_would_lose_stay() {
    for (written, kept) in [
        ("12345678901234567890", "12345678901234567890"),
        ("+000123456789012345678901", "123456789012345678901"),
        ("-0.12345678901234567890", "-0.1234567890123456789"),
        ("0.0000001", "0.0000001"),
        ("-00.0", "0"),
        ("10", "10"),
        ("100.0", "100"),
    ] {
        assert_eq!(plain_number(written), kept, "{written}");
    }
}

#[test]
fn lists_stay_lists_with_the_inner_ones_first() {
    let text = r#"<#s> <#p> (1 (<#a> ()) "x"@en-GB). () <#p> <#o>."#;
    assert_eq!(
        statements(text),
        [
            format!(
                r#"<{DOCUMENT}#s> <{DOCUMENT}#p> ("1"^^xsd:integer (<{DOCUMENT}#a> ()) "x"@en-GB)"#
            ),
            format!("() <{DOCUMENT}#p> <{DOCUMENT}#o>"),
        ]
    );
    let table = turtle(text, DOCUMENT).unwrap();
    let lists = table.lists();
    let mut lengths = Vec::new();
    let mut at = 0;
    while at < lists.len() {
        lengths.push(lists[at]);
        at += lists[at] as usize + 1;
    }
    assert_eq!(lengths, [0, 2, 3, 0]);
}

#[test]
fn an_anonymous_node_is_named_by_its_place() {
    // Line from 0, and column counted from the start of the text in UTF-16 units from 1.
    assert_eq!(
        statements("<#é𝄞> <#p> [ <#q> [] ],\n [ ] ."),
        [
            format!("_:_g_L0C13 <{DOCUMENT}#q> _:_g_L0C20"),
            format!("<{DOCUMENT}#é𝄞> <{DOCUMENT}#p> _:_g_L0C13"),
            format!("<{DOCUMENT}#é𝄞> <{DOCUMENT}#p> _:_g_L1C27"),
        ]
    );
}

#[test]
fn all_objects_are_read_before_their_statements() {
    let rows = statements("<#s> <#p> [ <#q> 1 ], [ <#q> 2 ]; <#r> 3.");
    let predicates: Vec<&str> = rows
        .iter()
        .map(|row| &row[row.find("#").unwrap()..])
        .collect();
    assert_eq!(rows.len(), 5);
    assert!(
        rows[0].ends_with(r#"#q> "1"^^xsd:integer"#)
            && rows[1].ends_with(r#"#q> "2"^^xsd:integer"#),
        "{predicates:?}"
    );
    assert!(
        rows[2].contains("#s> ") && rows[3].contains("#s> ") && rows[4].contains("#r> "),
        "{predicates:?}"
    );
}

#[test]
fn a_repeated_statement_is_there_once() {
    assert_eq!(statements("<#s> <#p> 1, 1, 01, 2 . <#s> <#p> 2 .").len(), 2);
}

#[test]
fn prefixes_come_in_the_order_of_the_document_and_the_empty_one_is_there_from_the_start() {
    let table = turtle(
        "PREFIX b: <http://b/>\n:s b:p :o . @prefix a: <../a#> . @prefix b: <http://b2/> . @prefix : <http://c/> . :s a:p b:o .",
        DOCUMENT,
    )
    .unwrap();
    let names: Vec<String> = table.prefixes().iter().map(|&t| table.text(t)).collect();
    assert_eq!(
        names,
        [
            "b",
            "http://b/",
            "a",
            "https://pod.example/a#",
            "b",
            "http://b2/",
            "",
            "http://c/"
        ]
    );
    let rows = table.statements();
    let shown: Vec<String> = rows.iter().map(|&t| show(&table, t)).collect();
    assert_eq!(shown[0], format!("<{DOCUMENT}#s>"));
    assert_eq!(
        shown[3..],
        ["<http://c/s>", "<https://pod.example/a#p>", "<http://b2/o>"]
    );
}

#[test]
fn what_is_not_strict_turtle_is_left_to_the_other_parser() {
    for text in [
        "{ <#a> <#b> <#c> } => { <#d> <#e> <#f> } .",
        "<#a> <#b> 2020-01-01 .",
        "<#a> = <#b> .",
        "<#a> <#b> x:y .",
        "<#a> <#b> <<( <#a> <#b> <#c> )>> .",
        "<#a> <#b> <#c> {| <#d> <#e> |} .",
        "<#a> <#b> <#c> ~ <#d> .",
        "<#a> <#b> \"x\"@en--ltr .",
        "<#a> <#b> <#c>",
        "@base <relative",
        "<#a> <#b> <#c d> .",
        r"<#a> <#b> <#c\u0020d> .",
        "<#a> <#b> <#c{}> .",
        "<#a> <#b> \"x\"^^<<#c>> .",
        "VERSION \"1.2\"",
    ] {
        assert!(turtle(text, DOCUMENT).is_none(), "{text}");
    }
    assert!(turtle("<a> <b> <c> .", "relative").is_none());
}

#[test]
fn references_are_joined_as_rdflib_joins_them() {
    let base = "https://pod.example/notes/today.ttl?v=1#it";
    for (given, joined) in [
        ("", "https://pod.example/notes/today.ttl?v=1"),
        ("#me", "https://pod.example/notes/today.ttl?v=1#me"),
        ("mailto:a@b", "mailto:a@b"),
        ("//other/x", "https://other/x"),
        ("/card", "https://pod.example/card"),
        ("a/b", "https://pod.example/notes/a/b"),
        ("./a", "https://pod.example/notes/a"),
        ("../a", "https://pod.example/a"),
        (".", "https://pod.example/notes/"),
        ("a/../../b/../c", "https://pod.example/c"),
    ] {
        assert_eq!(join(given, base).unwrap(), joined, "{given}");
    }
    assert_eq!(
        join("a", "https://pod.example").unwrap(),
        "https://pod.example/a"
    );
    assert_eq!(join("a", "urn:x").unwrap(), "urn:x/a");
    assert!(join("a", "nothing").is_none());
}
