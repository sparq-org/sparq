//! `INSERT DATA` and `DELETE DATA` have a fast reader for the usual forms and the SPARQL grammar
//! for the rest (`fast-data`). Both read the same quads. An empty list is one of the rarer forms,
//! so a block that ends with one is read by the grammar as a whole.

use spargebra::term::{GroundQuad, Quad};
use spargebra::{GraphUpdateOperation, SparqlParser, SparqlSyntaxError};

const PROLOGUE: &str = "BASE <http://b/c/d> PREFIX e: <http://e/> PREFIX : <http://e/#> ";

const IRIS: &[&str] = &[
    "<http://e/a>", "<http://e/a/../b>", "<http://e/a/./b?c=/../d#/./e>", "<http://e/%C3%A9>", "<http://e>",
    "<http://e:80/>", "<http://u@e/>", "<http://[::1]/>", "<urn:x:y>", "<urn:a/../b>", "<>", "<x>",
    "<../x>", "<?x>", "<#x>", "<//f/x>", "<http://e/é>", r"<http://e/\u00e9>", "e:a", "e:", ":", ":a",
    "e:a.b..c", "e:1-2", "e:%4f", r"e:a\~b\/c", r"e:\.\.\/x", "e:é", "e:a:b",
];

const OBJECTS: &[&str] = &[
    "'a'", "\"a\"", "''", "\"\"", "'''a'b\n'''", "\"\"\"a\"\"b\"\"\"", "''''''", r"'\t\n\\\'\u00e9\U0001F600'",
    "'é😀'", "'a\"b'", "'a'@en", "'a'@EN-gb", "'a'@ar--rtl", "'1'^^e:d", "'1' ^^ <http://e/d>",
    "'a'^^<http://www.w3.org/2001/XMLSchema#string>", "1", "+01", "-1", "1.5", ".5", "-.5", "1e5",
    "1.e5", "1.5E-5", ".5e+5", "true", "false", "TRUE", "False", "_:a", "_:a.b", "_:1", "_:é",
];

type Data = (Vec<Quad>, Vec<GroundQuad>);

fn read(text: &str) -> Result<Data, SparqlSyntaxError> {
    let update = SparqlParser::new().parse_update(text)?;
    match update.operations.into_iter().next() {
        Some(GraphUpdateOperation::InsertData { data }) => Ok((data, Vec::new())),
        Some(GraphUpdateOperation::DeleteData { data }) => Ok((Vec::new(), data)),
        other => panic!("{other:?}"),
    }
}

/// Reads the block alone, then with an empty list behind it. Returns whether it is valid.
fn compare(operation: &str, block: &str) -> bool {
    let alone = read(&format!("{PROLOGUE}{operation} DATA {{ {block} }}"));
    let with_list = read(&format!("{PROLOGUE}{operation} DATA {{ {block} . e:s e:p () }}"));
    let Ok((mut inserted, mut deleted)) = with_list else {
        assert!(alone.is_err(), "{operation} {block}: {alone:?}");
        return false;
    };
    inserted.pop();
    deleted.pop();
    let alone = alone.unwrap_or_else(|e| panic!("{operation} {block}: {e}"));
    assert_eq!(alone, (inserted, deleted), "{operation} {block}");
    true
}

#[test]
fn every_term_in_every_place() {
    for operation in ["INSERT", "DELETE"] {
        for object in IRIS.iter().chain(OBJECTS) {
            let ground = !object.starts_with("_:");
            for block in [
                format!("e:s e:p {object}"),
                format!("e:s e:p {object}, {object};a {object};"),
                format!("e:s e:p {object}#c\n.e:s\te:p\r\n{object}"),
                format!("e:s e:p 1 . GRAPH e:g {{ e:s e:p {object} }}"),
            ] {
                assert_eq!(compare(operation, &block), ground || operation == "INSERT", "{block}");
            }
        }
        for iri in IRIS {
            assert!(compare(operation, &format!("{iri} e:p e:o ; {iri} {iri}")), "{iri}");
            assert!(compare(operation, &format!("graph {iri}{{{iri} a {iri}.}}e:s e:p e:o")), "{iri}");
        }
    }
}

#[test]
fn errors_stay_errors() {
    for block in [
        "e:s e:p", "e:s e:p ?x", "e:s 'p' e:o", "'s' e:p e:o", "_:s _:p e:o", "e:s e:p none:o", "e:s e:p <a b>",
        "e:s e:p <http://e/%4>", "e:s e:p <http://e:x/>", r"e:s e:p e:\a", "e:s e:p 'a", "e:s e:p 'a\nb'",
        r"e:s e:p '\x'", r"e:s e:p '\uD800'", "e:s e:p 'a'@", "e:s e:p 'a'@en-", "e:s e:p 'a'@en--up",
        "e:s e:p 'a'^^'b'", "e:s e:p 1.2.3", "e:s e:p +", "e:s e:p yes", "e:s e:p e:o e:s e:p e:o",
        "e:s e:p e:o,", ". e:s e:p e:o", "GRAPH _:g { e:s e:p e:o }", "GRAPH e:g { GRAPH e:g {} }",
        "GRAPH e:g { e:s e:p e:o",
    ] {
        for operation in ["INSERT", "DELETE"] {
            assert!(!compare(operation, block), "{operation} {block}");
        }
    }
}
