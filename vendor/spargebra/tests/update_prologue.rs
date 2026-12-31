//! `Update ::= Prologue ( Update1 ( ';' Update )? )?`: each operation may have its own prologue.

#![cfg(test)]

use spargebra::{GraphUpdateOperation, SparqlParser, Update};

fn parse(update: &str) -> Update {
    SparqlParser::new().parse_update(update).unwrap()
}

fn algebra(update: &str) -> Vec<GraphUpdateOperation> {
    parse(update).operations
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

#[cfg(feature = "sparql-12")]
#[test]
fn a_version_may_stand_in_every_prologue() {
    for (update, labels) in [
        ("CLEAR ALL ; VERSION '1.2' CLEAR ALL", &["1.2"][..]),
        ("VERSION '1.1' CLEAR ALL ; PREFIX a: <http://a/> VERSION \"1.2\" CLEAR GRAPH a:g", &["1.1", "1.2"]),
        ("CLEAR ALL ; # VERSION 'x'\nVERSION '1.2' BASE <http://a/>", &["1.2"]),
        ("CLEAR GRAPH <http://a/;VERSION'x'> ; CLEAR ALL ;", &[]),
        ("VERSION '1.2'", &["1.2"]),
    ] {
        let (parsed, versions) = SparqlParser::new().parse_update_with_versions(update).unwrap();
        assert_eq!(versions, labels, "{update}");
        assert_eq!(parsed.operations, algebra(update), "{update}");
    }
    for update in ["CLEAR ALL VERSION '1.2'", "CLEAR ALL ; VERSION 1.2 CLEAR ALL"] {
        assert!(SparqlParser::new().parse_update(update).is_err(), "{update}");
    }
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
fn trailing_base_is_resolved_once() {
    let parsed = parse("BASE <http://a/> CLEAR ALL ; BASE <b/>");
    assert_eq!(parsed.base_iri.unwrap().as_str(), "http://a/b/");
}

#[test]
fn trailing_bases_cost_the_same_as_leading_bases() {
    let bases = "BASE <a/>\n".repeat(3_000);
    let trailing = parse(&format!("BASE <http://h/> CLEAR ALL ; {bases}"));
    let leading = parse(&format!("BASE <http://h/> {bases} CLEAR ALL"));
    assert_eq!(trailing.base_iri, leading.base_iri);
    assert_eq!(trailing.operations, leading.operations);
    assert_eq!(trailing.base_of(0).unwrap().as_str(), "http://h/");
    assert!(leading.operation_bases.is_empty());
}

#[test]
fn successive_bases_round_trip() {
    let parsed = parse(
        "BASE <http://a/> INSERT DATA { <s> <p> <o> } ; BASE <b/> CLEAR GRAPH <g> ; BASE <c/>",
    );
    assert_eq!(parsed.base_iri.as_ref().unwrap().as_str(), "http://a/b/c/");
    assert_eq!(parse(&parsed.to_string()), parsed);
}

#[test]
fn later_declarations_apply_to_every_operation_kind() {
    for op in [
        "LOAD <doc> INTO GRAPH x:g",
        "CREATE GRAPH x:g",
        "DROP GRAPH x:g",
        "MOVE <src> TO x:g",
        "COPY x:g TO <dst>",
        "DELETE DATA { x:s <p> 1 }",
        "DELETE WHERE { ?s x:p ?o }",
        "WITH x:g DELETE { ?s <p> ?o } WHERE { ?s <p> ?o }",
        "INSERT { ?s <p> ?o } USING x:g USING NAMED <n> WHERE { ?s <p> ?o }",
    ] {
        let decl = "BASE <http://a/> PREFIX x: <b/>";
        assert_eq!(
            algebra(&format!("CLEAR ALL ; {decl} {op}")),
            algebra(&format!("{decl} CLEAR ALL ; {op}")),
            "{op}",
        );
    }
}

#[test]
fn insert_data_labels_cannot_be_reused_across_prologues() {
    let text = "INSERT DATA { _:a <urn:p> 1 } ; PREFIX x: <urn:x:> INSERT DATA { _:b x:p 2 }";
    assert_eq!(algebra(text).len(), 2);
    SparqlParser::new()
        .parse_update(&text.replace("_:b", "_:a"))
        .unwrap_err();
}

#[test]
fn malformed_sequences_are_still_errors() {
    for update in [
        ";",
        "; PREFIX a: <http://a/>",
        "PREFIX a: <http://a/> ;",
        "; CLEAR ALL",
        "CLEAR ALL ;; CLEAR ALL",
        "CLEAR ALL PREFIX a: <http://a/> CLEAR ALL",
        "CLEAR ALL ; PREFIX a: <http://a/> ; CLEAR ALL",
        "CLEAR ALL ; PREFIX a: CLEAR ALL",
        "INSERT DATA { b:s b:p 1 } ; PREFIX b: <http://b/> CLEAR ALL",
    ] {
        SparqlParser::new().parse_update(update).unwrap_err();
    }
}

#[test]
fn a_long_request_may_repeat_its_prologue() {
    let item = "PREFIX a: <http://a/> BASE <http://b/> INSERT DATA { a:s a:p <o> } ;\n";
    for update in [
        item.repeat(20_000),
        format!("CLEAR ALL ;{}", "PREFIX a: <http://a/>\n".repeat(20_000)),
    ] {
        parse(&update);
    }
}

#[test]
fn graph_copies_are_told_from_written_inserts() {
    for (update, copies) in [
        ("ADD DEFAULT TO <http://a/g>", 1),
        ("COPY <http://a/g> TO DEFAULT", 1),
        ("MOVE <http://a/g> TO <http://a/h>", 1),
        ("MOVE <http://a/g> TO <http://a/g>", 0),
        ("INSERT { GRAPH <http://a/g> { ?s ?p ?o } } WHERE { ?s ?p ?o }", 0),
        ("DELETE WHERE { ?s ?p ?o }", 0),
    ] {
        let count = |u: &Update| u.operations.iter().filter(|op| op.is_graph_copy()).count();
        let parsed = parse(update);
        assert_eq!(count(&parsed), copies, "{update}");
        assert_eq!(count(&parse(&parsed.to_string())), copies, "{update}");
    }
}

#[test]
fn empty_templates_print_as_insert() {
    for input in ["INSERT {} WHERE { ?s ?p ?o }", "DELETE WHERE {}"] {
        let update = parse(input);
        let printed = update.to_string();
        assert!(printed.starts_with("INSERT { }"), "{printed}");
        assert_eq!(parse(&printed), update);
    }
}

#[test]
fn operation_bases_round_trip() {
    use rand::{Rng, SeedableRng};
    use std::fmt::Write;
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    for _ in 0..100 {
        let mut input = String::from("CLEAR DEFAULT ; ");
        let mut expected = vec![None];
        for i in 0..rng.random_range(2..10) {
            let base = format!("http://e/{i}/");
            write!(input, "BASE <{base}> PREFIX x: <ns/> ").unwrap();
            let (op, count) = match rng.random_range(0..6) {
                0 => ("ADD x:g TO DEFAULT", 1),
                1 => ("COPY DEFAULT TO x:g", 2),
                2 => ("MOVE x:g TO <h>", 3),
                3 => ("INSERT {} WHERE { ?s x:p ?o }", 1),
                4 => ("DELETE WHERE {}", 1),
                _ => ("INSERT { <s> x:p ?i } WHERE { BIND(IRI('o') AS ?i) }", 1),
            };
            input.push_str(op);
            input.push_str(" ; CLEAR GRAPH x:g ; ");
            expected.extend(std::iter::repeat_n(Some(base), count + 1));
        }
        let parsed = parse(&input);
        let printed = parsed.to_string();
        assert_eq!(
            printed.matches("BASE <").count(),
            input.matches("BASE <").count()
        );
        assert_eq!(parse(&printed), parsed);
        assert_eq!(expected.len(), parsed.operations.len());
        for (index, base) in expected.iter().enumerate() {
            assert_eq!(
                parsed.base_of(index).map(oxiri::Iri::as_str),
                base.as_deref()
            );
        }
    }
}
