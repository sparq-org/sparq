//! Where syntax errors are, and what they expect there (SPARQ-PATCHES.md §28).

#![cfg(all(feature = "sparql-12", feature = "sep-0006"))]
#![allow(clippy::tests_outside_test_module, clippy::expect_used)]

use spargebra::SparqlParser;

#[test]
fn errors_stand_where_the_text_is_wrong() {
    let after_triple = r#"expected one of ",", ".", ";", "{", "{|", "}", "~", BIND, FILTER, GRAPH, LATERAL, MINUS, OPTIONAL, SERVICE, VALUES"#;
    let expression = r#"expected one of "!", "$", "'", "'''", "(", "+", "-", ".", ":", "<", "<<(", "?", "\"", "\"\"\"", AVG, BOUND, COUNT, EXISTS, GROUP_CONCAT, MAX, MIN, NOT, SAMPLE, SUM, a digit, a function, a letter, false, true"#;
    // The bar marks the place of the error.
    for (query, expected) in [
        (
            "|SELEC ?x { }",
            "expected one of ASK, BASE, CONSTRUCT, DESCRIBE, PREFIX, SELECT, VERSION",
        ),
        (
            "SELECT |x { }",
            r#"expected one of "$", "(", "*", "?", DISTINCT, REDUCED"#,
        ),
        (
            "SELECT ?x |WHER { }",
            r#"expected one of "$", "(", "?", "{", FROM, WHERE"#,
        ),
        ("SELECT * { ?x ?y ?z |OPTONAL { } }", after_triple),
        ("SELECT * { ?x ?y ?z|", after_triple),
        (
            "SELECT * { ?x foo| ?z }",
            r#"expected one of ".", ":", a letter"#,
        ),
        ("SELECT * { } ORDER |?x", "expected BY"),
        (
            "SELECT * { } |LIMT 3",
            "expected one of EOF, GROUP, HAVING, LIMIT, OFFSET, ORDER, VALUES",
        ),
        ("SELECT * { } LIMIT |", "expected a digit"),
        ("SELECT * { FILTER(?x = |) }", expression),
        ("SELECT * { BIND(1 AS |x) }", r#"expected one of "$", "?""#),
        (
            "SELECT * { FILTER(IF(?x, 1)| > 3) }",
            "expected another number of arguments",
        ),
        (
            "SELECT * { FILTER(LENGTH|(?x) > 3) }",
            r#"expected one of ".", ":", a function, a letter"#,
        ),
    ] {
        let column = query.find('|').expect("a mark") + 1;
        let error = SparqlParser::new().parse_query(&query.replacen('|', "", 1));
        let error = error.expect_err(query).to_string();
        assert_eq!(error, format!("error at 1:{column}: {expected}"), "{query}");
    }
}
