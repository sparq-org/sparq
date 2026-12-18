//! Public admission checks for private pages. No wallet or setup is required.
use sparq_merkle_suite::columns::{NUMERIC_SCHEMA, SCHEMA};
use sparq_zk_exact::{Error, Plan};

const PREFIX: &str = "PREFIX : <urn:payments:> PREFIX schema: <https://schema.org/> ";

#[test]
fn equality_filters_fix_iri_and_string_branches() {
    for (profile, predicate, fixed, condition) in [
        (SCHEMA, ":category", "?c=<urn:books>", "?c=<urn:food>"),
        (
            SCHEMA,
            ":category",
            "?c IN (<urn:books>, <urn:books>)",
            "?c=<urn:food>",
        ),
        (
            SCHEMA,
            "schema:name",
            r#"sameTerm("Ann",?c)"#,
            r#"?c="Bob""#,
        ),
        (SCHEMA, "schema:name", r#"?c="Ann""#, r#"STRSTARTS(?c,"B")"#),
        (
            NUMERIC_SCHEMA,
            ":account",
            "sameTerm(?c,<urn:b>)",
            "?c=<urn:a>",
        ),
    ] {
        let key = format!(r#"IF({condition},"Y","N")"#);
        for page in ["LIMIT 1", "OFFSET 1"] {
            for q in [
                format!("SELECT ?k {{ ?s {predicate} ?c FILTER({fixed}) BIND({key} AS ?k) }}"),
                format!("SELECT ({key} AS ?k) {{ ?s {predicate} ?c FILTER({fixed}) }}"),
            ] {
                let query = format!("{PREFIX}{q} ORDER BY ?k {page}");
                let report = Plan::explain(&query, 1, 64, profile);
                assert_eq!(
                    report.first_failure.as_deref(),
                    Some("private slice ORDER BY key variation not established"),
                    "{query}"
                );
                assert!(matches!(
                    Plan::with_schema(&query, 1, 64, profile),
                    Err(Error::UnsupportedQuery)
                ));
                let free = query.replace(&format!("FILTER({fixed})"), "");
                assert!(Plan::with_schema(&free, 1, 64, profile).is_ok(), "{free}");
            }
        }
    }
}

#[test]
fn duplicate_terms_leave_room_for_distinct_lexical_peers() {
    for key in [
        "IF(?s IN (<urn:a>,<urn:a>,<urn:b>,<urn:b>),0,IF(?s=<urn:target>,?x,0))",
        r#"IF(?x IN (0,0,0,0),0,IF(sameTerm(?x,"01"^^<http://www.w3.org/2001/XMLSchema#integer>),1,0))"#,
    ] {
        let query = format!("{PREFIX}SELECT ?x {{ ?s :p ?x }} ORDER BY ({key}) LIMIT 1");
        assert!(
            Plan::with_schema(&query, 1, 64, NUMERIC_SCHEMA).is_ok(),
            "{query}"
        );
    }
}

#[test]
fn equivalent_filters_cannot_make_a_fixed_key_vary() {
    let mut missed = vec![];
    for condition in [
        "FILTER(?x IN (5,5))",
        "BIND(5 AS ?f) FILTER(?x=?f)",
        "BIND(5 AS ?f) BIND(?f AS ?g) FILTER(sameTerm(?g,?x))",
        "FILTER(?x>=5 && ?x<=5)",
        "FILTER(5>=?x && 5<=?x)",
        "FILTER(!(?x!=5))",
        "FILTER(?x=5 || ?x=5)",
        "FILTER((?x=5 && ?s=<urn:a>) || ?x IN (5,5))",
    ] {
        let body = format!("{PREFIX}SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY ?x");
        for page in ["LIMIT 1", "OFFSET 1"] {
            let q = format!("{body} {page}");
            let report = Plan::explain(&q, 1, 64, NUMERIC_SCHEMA);
            if report.first_failure.as_deref()
                != Some("private slice ORDER BY key variation not established")
                || !matches!(
                    Plan::with_schema(&q, 1, 64, NUMERIC_SCHEMA),
                    Err(Error::UnsupportedQuery)
                )
            {
                missed.push((condition, page, report.first_failure));
            }
            // A different operand can still supply the requested order.
            let sibling = format!("{body} ?s {page}");
            assert!(
                Plan::with_schema(&sibling, 1, 64, NUMERIC_SCHEMA).is_ok(),
                "{sibling}"
            );
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn distinct_constants_and_inequalities_leave_room_for_variation() {
    for condition in [
        "FILTER(?x IN (5,5,6))",
        "FILTER(?x=5 || ?x=6)",
        "FILTER(?x=5 || ?s=<urn:a>)",
        "FILTER(?x>=5 && ?x<=6)",
        "FILTER(5<=?x && ?x>=5)",
        "FILTER(?x!=5)",
        "FILTER(!(?x=5))",
        "BIND(?x AS ?f) FILTER(?x=?f)",
        "BIND(5 AS ?f) FILTER(?x=?f || ?x=6)",
    ] {
        let q = format!("{PREFIX}SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY ?x LIMIT 1");
        assert!(Plan::with_schema(&q, 1, 64, NUMERIC_SCHEMA).is_ok(), "{q}");
    }
}
