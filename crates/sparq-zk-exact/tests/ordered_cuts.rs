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
        "FILTER(!(?x<5) && !(?x>5))",
        "FILTER(!(5<?x) && !(5>?x))",
        "FILTER(!(?x!=5 || ?x!=5))",
        "FILTER(?x IN (5,5.0))",
        "FILTER(?x=5 || ?x=5.0)",
        "FILTER(?x>=5 && ?x<=5.0)",
        "BIND(?x=5 AS ?b) FILTER(?b)",
        "BIND(COALESCE(5) AS ?f) FILTER(?x=?f)",
        "BIND(IF(true,5,6) AS ?f) FILTER(?x=?f)",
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
        "FILTER(!(?x<5 || ?x>6))",
        "FILTER(!(?x!=5 && ?x!=6))",
        "FILTER(?x NOT IN (5,5.0))",
        "BIND(?x AS ?f) FILTER(?x=?f)",
        "BIND(5 AS ?f) FILTER(?x=?f || ?x=6)",
    ] {
        let q = format!("{PREFIX}SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY ?x LIMIT 1");
        assert!(Plan::with_schema(&q, 1, 64, NUMERIC_SCHEMA).is_ok(), "{q}");
    }
}

fn check_cut(q: &str, expected: Option<&str>) {
    let query = format!("{PREFIX}{q}");
    let report = Plan::explain(&query, 1, 64, NUMERIC_SCHEMA);
    assert_eq!(report.first_failure.as_deref(), expected, "{q}");
    assert_eq!(
        Plan::with_schema(&query, 1, 64, NUMERIC_SCHEMA).is_ok(),
        expected.is_none(),
        "{q}"
    );
}

const FIXED: Option<&str> = Some("private slice ORDER BY key variation not established");

#[test]
fn identity_and_value_restrictions_survive_copies_in_either_order() {
    for condition in [
        "FILTER(sameTerm(?x,1) && ?x=1.0)",
        "FILTER(?x=1.0 && sameTerm(?x,1))",
        "BIND(?x AS ?y) FILTER(?y IN (1.0) && sameTerm(?x,1))",
        "BIND(?x AS ?y) FILTER(?x=1.0) FILTER(sameTerm(?y,1))",
        "FILTER(sameTerm(?x,1)) BIND(?x AS ?y) FILTER(?y=1.0)",
    ] {
        let q = format!("SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY");
        for page in ["LIMIT 1", "OFFSET 1"] {
            check_cut(
                &format!("{q} (IF(sameTerm(?x,1),0,IF(?s=<urn:a>,1,2))) {page}"),
                FIXED,
            );
            check_cut(
                &format!("{q} (IF(sameTerm(?x,1),IF(?s=<urn:a>,2,1),0)) {page}"),
                None,
            );
        }
    }
    for condition in [
        "sameTerm(?x,1) && sameTerm(?x,1.0)",
        "sameTerm(?x,1) && ?x=2",
        "?x=1 && ?x IN (2)",
    ] {
        check_cut(
            &format!("SELECT ?s {{ ?s :p ?x FILTER({condition}) }} ORDER BY ?s LIMIT 1"),
            FIXED,
        );
    }
}

#[test]
fn examples_keep_other_source_columns() {
    for (body,key) in [
        ("?s :p ?x FILTER(sameTerm(?x,1))", "(EXISTS { ?s :p 1 })"),
        ("VALUES (?x ?s ?k) { (1 <urn:a> 0) (1 <urn:b> 0) (2 <urn:c> 1) } FILTER(?x=1) FILTER EXISTS { ?s :p ?n }", "?k"),
    ] {
        for page in ["LIMIT 1", "OFFSET 1"] {
            let q = format!("SELECT ?s {{ {body} }} ORDER BY {key}");
            check_cut(&format!("{q} {page}"), FIXED);
            check_cut(&format!("{q} ?s {page}"), None);
        }
    }
    // Value equality admits a decimal spelling of the integer. Identity does not.
    let q = "SELECT ?s { VALUES (?x ?s) { (1 <urn:a>) (1.0 <urn:b>) } FILTER(?x=1) FILTER EXISTS { ?s :p ?n } } ORDER BY ?s LIMIT 1";
    check_cut(q, None);
    check_cut(&q.replace("?x=1", "sameTerm(?x,1)"), FIXED);
}

#[test]
fn order_budgets_count_term_identity_once() {
    let check = |order: &str, reason| {
        check_cut(
            &format!("SELECT ?x {{ ?s :p ?x }} ORDER BY {order} LIMIT 1"),
            reason,
        )
    };
    check(&"(?x+1) ".repeat(33), None);
    let slow = "(IF(?x IN (2,3,4,5) && ?s IN (<urn:c>,<urn:d>,<urn:e>,<urn:f>),1,1)) ";
    check(&format!("{}(?x+1)", slow.repeat(5)), None);
    let keys: String = (1..=32).map(|i| format!("(?x+{i}) ")).collect();
    check(&keys, None);
    check(&format!("{keys} DESC(?x+1)"), None);
    check(
        &format!("{keys} (?x+1.0)"),
        Some("private slice ORDER BY distinct key budget exceeded"),
    );
    let distinct: String = (1..=5)
        .map(|i| slow.replace(",1,1)", &format!(",{i},{i})")))
        .collect();
    check(
        &format!("{distinct} (?x+1)"),
        Some("private slice ORDER BY example budget exceeded"),
    );
}

#[test]
fn empty_columns_do_not_break_a_complete_order() {
    for suffix in ["", "LIMIT 1", "OFFSET 1"] {
        check_cut(
            &format!("SELECT ?s ?unused {{ ?s :account ?x }} ORDER BY ?s {suffix}"),
            None,
        );
        let q = format!("{PREFIX} SELECT ?s ?unused {{ VALUES ?unused {{ UNDEF }} ?s :category ?x }} ORDER BY ?s {suffix}");
        for query in [
            &q,
            &q.replace(
                "VALUES ?unused { UNDEF } ?s :category ?x",
                "?s :category ?x VALUES ?unused { UNDEF }",
            ),
        ] {
            assert!(
                Plan::with_schema(query, 1, 64, SCHEMA).is_ok(),
                "{query} {:?}",
                Plan::explain(query, 1, 64, SCHEMA).first_failure
            );
        }
        let mixed = q.replace("{ UNDEF }", "{ UNDEF 1 }");
        assert!(Plan::with_schema(&mixed, 1, 64, SCHEMA).is_err(), "{mixed}");
    }
}

#[test]
fn equal_values_can_still_have_distinct_identities() {
    for condition in [
        "sameTerm(?x,1) && ?x IN (1.0,1.0)",
        "?x IN (1.0,1.0) && sameTerm(?x,1)",
    ] {
        for unused in ["", "BIND(1.0 AS ?unused)"] {
            let body = format!("SELECT ?s {{ ?s :p ?x {unused} FILTER({condition}) }} ORDER BY");
            for cut in ["LIMIT 1", "OFFSET 1"] {
                check_cut(
                    &format!("{body} (sameTerm(?x,1) || ?s=<urn:a>) {cut}"),
                    FIXED,
                );
                check_cut(
                    &format!("{body} (sameTerm(?x,1) && ?s=<urn:a>) {cut}"),
                    None,
                );
            }
        }
    }
    for source in [
        "?s :p ?x",
        "VALUES (?s ?x) { (<urn:a> 1) (<urn:b> 1.0) } FILTER EXISTS { ?s :p ?n }",
    ] {
        for condition in ["?x=1", "?x IN (1,1)", "?x IN (1,1.0)", "?x>=1 && ?x<=1.0"] {
            let q = format!("SELECT ?s {{ {source} FILTER({condition}) }} ORDER BY");
            for cut in ["LIMIT 1", "OFFSET 1"] {
                check_cut(&format!("{q} (sameTerm(?x,1)) {cut}"), None);
                check_cut(&format!("{q} ?x {cut}"), FIXED);
            }
        }
    }
}

#[test]
fn copies_resolve_before_alternatives_and_bounds() {
    for (source, key) in [
        ("?s :p ?x BIND(?x AS ?y)", "?x"),
        ("{ SELECT ?x ?s (?x AS ?y) { ?s :p ?x } }", "?y"),
    ] {
        for test in ["?x=1 || ?y=1", "?x=1 || ?y=1.0", "?y<=1 && 1<=?x"] {
            for page in ["LIMIT 1", "OFFSET 1"] {
                let q = format!("SELECT ?s {{ {source} FILTER({test}) }} ORDER BY {key}");
                check_cut(&format!("{q} {page}"), FIXED);
                check_cut(&format!("{q} ?s {page}"), None);
            }
        }
    }
    let q = "SELECT ?s { { SELECT ?s (?x AS ?y) { ?s :p ?x } } BIND(?s AS ?x) FILTER(?x=<urn:a>) } ORDER BY ?y LIMIT 1";
    check_cut(q, None);
    check_cut(&q.replace("ORDER BY ?y", "ORDER BY ?s"), FIXED);
}

#[test]
fn proven_copies_keep_the_direct_work_and_retry_unknown_pairs() {
    let report = |query: &str, slots, schema| {
        let result = Plan::explain(&format!("{PREFIX}{query}"), slots, 64, schema);
        assert_eq!(result.first_failure, None, "{query}");
        (result.work, result.comparison_bits)
    };
    let name = "SELECT ?v { ?s schema:name ?v } ORDER BY ?v";
    let wide = sparq_merkle_suite::columns::WIDE_SCHEMA;
    let fallback = name.replace("BY ?v", r#"BY (COALESCE(?v,""))"#);
    assert_eq!(report(name, 1, wide), report(&fallback, 1, wide));
    let count = "SELECT (COUNT(*) AS ?n) { { SELECT (?s AS ?t) { { SELECT ?s ?x { ?s :p ?x } ORDER BY ABS(?x) LIMIT 1 } } } }";
    let simplified = count.replace("?s AS ?t", "COALESCE(?s,<urn:never>) AS ?t");
    assert_eq!(
        report(count, 4, NUMERIC_SCHEMA),
        report(&simplified, 4, NUMERIC_SCHEMA)
    );
    let pair = "SELECT ?x { ?s :p ?x } ORDER BY (IF(EXISTS { ?t :p 0 },IF(EXISTS { ?s :q ?v },0,1),?x)) LIMIT 1";
    check_cut(pair, None);
    check_cut(
        "SELECT ?x { ?s :p ?x } ORDER BY (EXISTS { <urn:b> :p ?v }) LIMIT 1",
        FIXED,
    );
}
