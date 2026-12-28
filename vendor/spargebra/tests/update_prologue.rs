//! `Update ::= Prologue ( Update1 ( ';' Update )? )?`: each operation may have its own prologue.

use spargebra::SparqlParser;

fn algebra(update: &str) -> String {
    let parsed = SparqlParser::new()
        .parse_update(update)
        .unwrap_or_else(|e| panic!("{update}: {e}"));
    format!("{:?}", parsed.operations)
}

#[test]
fn each_operation_may_have_its_own_prologue() {
    let expected = algebra(
        "INSERT DATA { <http://a/s> <http://a/p> 1 } ; INSERT DATA { <http://b/s> <http://b/p> 2 }",
    );
    for update in [
        "INSERT DATA { <http://a/s> <http://a/p> 1 } ; PREFIX b: <http://b/> INSERT DATA { b:s b:p 2 }",
        "PREFIX x: <http://a/> INSERT DATA { x:s x:p 1 };PREFIX x: <http://b/> INSERT DATA { x:s x:p 2 }",
        "BASE <http://a/> INSERT DATA { <s> <p> 1 } ; BASE <http://b/> INSERT DATA { <s> <p> 2 } ;",
        "BASE <http://a/> INSERT DATA { <s> <p> 1 } ;\n# comment\nBASE <http://b/x/>\nPREFIX b: <../>\nINSERT DATA { b:s b:p 2 }",
    ] {
        assert_eq!(algebra(update), expected, "{update}");
    }
}

#[test]
fn a_prefix_stays_in_force_for_later_operations() {
    assert_eq!(
        algebra("PREFIX a: <http://a/> CLEAR GRAPH a:g ; PREFIX b: <http://b/> ADD a:g TO b:g"),
        algebra("CLEAR GRAPH <http://a/g> ; ADD <http://a/g> TO <http://b/g>"),
    );
}

#[test]
fn a_request_may_end_in_a_prologue() {
    let expected = algebra("CLEAR ALL");
    for update in ["CLEAR ALL ;", "CLEAR ALL ; PREFIX a: <http://a/>", "CLEAR ALL ; BASE <http://a/> PREFIX a: <b/>"] {
        assert_eq!(algebra(update), expected, "{update}");
    }
    assert_eq!(algebra("PREFIX a: <http://a/>"), algebra(""));
}

#[test]
fn malformed_sequences_are_still_errors() {
    for update in [
        "; CLEAR ALL",
        "CLEAR ALL ;; CLEAR ALL",
        "CLEAR ALL PREFIX a: <http://a/> CLEAR ALL",
        "CLEAR ALL ; PREFIX a: <http://a/> ; CLEAR ALL",
        "CLEAR ALL ; PREFIX a: CLEAR ALL",
        "INSERT DATA { b:s b:p 1 } ; PREFIX b: <http://b/> CLEAR ALL",
        "CLEAR ALL ; VERSION \"1.2\" CLEAR ALL",
    ] {
        assert!(SparqlParser::new().parse_update(update).is_err(), "{update}");
    }
}

#[test]
fn a_long_request_may_repeat_its_prologue() {
    let item = "PREFIX a: <http://a/> BASE <http://b/> INSERT DATA { a:s a:p <o> } ;\n";
    for update in [
        item.repeat(20_000),
        format!("CLEAR ALL ;{}", "PREFIX a: <http://a/>\n".repeat(20_000)),
    ] {
        assert!(SparqlParser::new().parse_update(&update).is_ok());
    }
}
