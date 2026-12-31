//! The dots between the triples of an update (SPARQ-PATCHES.md §28).

#![allow(clippy::tests_outside_test_module)]

use spargebra::{GraphUpdateOperation, SparqlParser};

/// `Quads ::= TriplesTemplate? ( QuadsNotTriples '.'? TriplesTemplate? )*`, and the number of
/// triples in each.
const VALID: [(&str, usize); 13] = [
    ("", 0),
    ("<e:a> <e:b> <e:c>", 1),
    ("<e:a> <e:b> <e:c> .", 1),
    ("<e:a> <e:b> <e:c>.<e:d> <e:e> <e:f>", 2),
    ("<e:a> <e:b> <e:c>, <e:d>; <e:e> <e:f> . <e:d> <e:e> <e:f> .", 4),
    ("GRAPH <e:g> { <e:a> <e:b> <e:c> }", 1),
    ("GRAPH <e:g> { } GRAPH <e:h> { <e:a> <e:b> <e:c> . } .", 1),
    ("GRAPH <e:g> { }.GRAPH <e:h> { }", 0),
    ("<e:a> <e:b> <e:c> GRAPH <e:g> { <e:a> <e:b> <e:c> } <e:a> <e:b> <e:c>", 3),
    ("<e:a> <e:b> <e:c> . GRAPH <e:g> { <e:a> <e:b> <e:c> } . <e:a> <e:b> <e:c> .", 3),
    ("GRAPH <e:g> { } <e:a> <e:b> <e:c> GRAPH <e:h> { } . <e:a> <e:b> <e:c>", 2),
    ("# a comment\n<e:a> <e:b> <e:c># a comment\n. # a comment\n", 1),
    ("GRAPH <e:g> { <e:a> <e:b> <e:c> . <e:d> <e:e> <e:f> }", 2),
];

const INVALID: [&str; 11] = [
    ".",
    "<e:a> <e:b> <e:c> <e:d> <e:e> <e:f>",
    "<e:a> <e:b> <e:c> . <e:d> <e:e> <e:f> <e:a> <e:b> <e:c> .",
    "<e:a> <e:b> 1 <e:d> <e:e> 2",
    "<e:a> <e:b> <e:c>\n\n<e:d> <e:e> <e:f>",
    "<e:a> <e:b> <e:c> . . <e:d> <e:e> <e:f>",
    "GRAPH <e:g> { } . .",
    "GRAPH <e:g> { <e:a> <e:b> <e:c> <e:d> <e:e> <e:f> }",
    "GRAPH <e:g> { } <e:a> <e:b> <e:c> <e:d> <e:e> <e:f>",
    "<e:a> <e:b> <e:c> <e:d> <e:e> <e:f> GRAPH <e:g> { }",
    "GRAPH <e:g> { <e:a> <e:b> <e:c> GRAPH <e:h> { } }",
];

/// The five forms of an update that take quads.
fn updates(quads: &str) -> [String; 5] {
    [
        format!("INSERT DATA {{ {quads} }}"),
        format!("DELETE DATA {{ {quads} }}"),
        format!("DELETE WHERE {{ {quads} }}"),
        format!("DELETE {{ {quads} }} WHERE {{ }}"),
        format!("INSERT {{ {quads} }} WHERE {{ }}"),
    ]
}

#[test]
fn triples_are_separated_by_dots() {
    for (quads, count) in VALID {
        for text in updates(quads) {
            let update = SparqlParser::new().parse_update(&text);
            assert!(update.is_ok(), "{text}: {update:?}");
            let actual = match update.unwrap().operations.as_slice() {
                [GraphUpdateOperation::InsertData { data }] => data.len(),
                [GraphUpdateOperation::DeleteData { data }] => data.len(),
                [GraphUpdateOperation::DeleteInsert { delete, insert, .. }] => {
                    delete.len() + insert.len()
                }
                other => unreachable!("{text}: {other:?}"),
            };
            assert_eq!(actual, count, "{text}");
        }
    }
    for quads in INVALID {
        for text in updates(quads) {
            let update = SparqlParser::new().parse_update(&text);
            assert!(update.is_err(), "{text}: {update:?}");
        }
    }
}

#[test]
fn a_reifier_with_a_property_list_is_no_new_statement() {
    let text = "INSERT DATA { <e:a> <e:b> <e:c> ~ [ <e:d> <e:e> ] }";
    SparqlParser::new().parse_update(text).unwrap_err();
}
