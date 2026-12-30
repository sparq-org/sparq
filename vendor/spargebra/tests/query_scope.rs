use spargebra::SparqlParser;

#[test]
fn group_keys_follow_bind_scope() {
    let parse = |keys: &str| {
        SparqlParser::new().parse_query(&format!(
            "SELECT (COUNT(*) AS ?n) {{ VALUES (?x ?y) {{ (1 1) (2 1) }} }} GROUP BY {keys}"
        ))
    };
    assert!(parse("(?x AS ?k) (?k + 1 AS ?next)").is_ok());
    assert!(parse("?x ?x").is_ok());
    assert!(parse("(?x AS ?k) ?k").is_ok());
    assert!(parse("(?x AS ?k) ?k (?k AS ?next)").is_ok());
    for keys in [
        "(?x AS ?y)",
        "(?x AS ?k) (?y AS ?k)",
        "(STR(?x) AS ?y)",
        "?k (?x AS ?k)",
    ] {
        assert!(parse(keys).is_err(), "{keys}");
    }
}

#[test]
fn adjust_syntax_requires_explicit_opt_in() {
    for query in [
        "SELECT (ADJUST(1,2) AS ?v) {}",
        "SELECT * { FILTER(true || ADJUST(1,2)) }",
    ] {
        assert_eq!(
            SparqlParser::new().parse_query(query).is_ok(),
            cfg!(feature = "sep-0002"),
            "{query}"
        );
    }
}
