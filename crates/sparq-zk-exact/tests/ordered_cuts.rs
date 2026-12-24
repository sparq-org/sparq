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
        "FILTER(?x>5)",
        "FILTER(?x < -10)",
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

#[test]
fn fixed_sources_must_meet_the_entire_filter() {
    for source in [
        "?s :p ?x",
        "VALUES (?s ?x) { (<urn:a> 1) (<urn:b> 1.0) (<urn:c> 01) } FILTER EXISTS { ?s :p ?n }",
    ] {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let query = |test: &str, key: &str| {
                format!("SELECT ?s {{ {source} FILTER({test}) }} ORDER BY {key} {cut}")
            };
            for condition in [
                "?x=1 && !sameTerm(?x,1)",
                "!sameTerm(1,?x) && ?x IN (1,1.0)",
                "?x>=1 && ?x<=1 && !sameTerm(1,?x)",
            ] {
                check_cut(&query(condition, "(sameTerm(?x,1))"), FIXED);
                check_cut(&query(condition, "(sameTerm(?x,1)) ?s"), None);
            }
            check_cut(&query("?x=1", "(sameTerm(?x,1))"), None);
            for conflict in [
                "?x>=2",
                "2<=?x",
                "?x<=0",
                "0>=?x",
                "1<?x",
                "?x<1",
                "?x>1",
                "1>?x",
                "!(?x<=1)",
                "!(?x>=1)",
                "?x!=1.0",
                "?x NOT IN (1,2)",
                "!(?x>'z')",
            ] {
                check_cut(&query(&format!("?x=1 && {conflict}"), "?s"), FIXED);
            }
            check_cut(
                &query("?x=1 && 2>?x && ?x<=1 && ?x NOT IN (0,2)", "?s"),
                None,
            );
        }
    }
}

#[test]
fn discarded_arms_are_checked_recursively() {
    let wide = sparq_merkle_suite::columns::WIDE_SCHEMA;
    for dead in [
        "IF(true,0,RAND())",
        "IF(false,<urn:fn>(?v),0)",
        "IF(true,0,EXISTS { { SELECT ?s { ?s :p ?y } } })",
        "true || RAND()",
        "false && RAND()",
        "IF(true,0,true || RAND())",
        "false && EXISTS { { SELECT ?s { ?s :p ?y } } }",
    ] {
        for q in [
            format!("SELECT ?v {{ ?s schema:name ?v }} ORDER BY (COALESCE(?v,{dead}))"),
            format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT (COALESCE(?s,{dead}) AS ?u) {{ ?s schema:name ?v }} }} }}"),
            format!("SELECT ?v {{ ?s schema:name ?v FILTER(true || ({dead})) }}"),
        ] {
            let q=format!("{PREFIX}{q}");
            assert!(Plan::with_schema(&q,1,64,wide).is_err(),"{q}");
        }
    }
}

#[test]
fn qualifying_spellings_and_both_unknown_anchors_are_available() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (a, b, key) in [
            ("1", "1.00", "(sameTerm(?x,1)||sameTerm(?x,1.0))"),
            (
                "0.123456789012345678",
                "00.123456789012345678",
                "(sameTerm(?x,0.123456789012345678))",
            ),
        ] {
            for test in [
                format!("?x IN ({a},{b})"),
                format!("?x IN ({b},{a})"),
                format!("?x={a} || ?x={b}"),
                format!("?x>={a} && ?x<={b}"),
            ] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY");
                check_cut(&format!("{q} {key} {cut}"), None);
                check_cut(&format!("{q} ?x {cut}"), FIXED);
            }
        }
        for x in ["0.123456789012345678", "-0.123456789012345678"] {
            check_cut(
                &format!(
                    "SELECT ?s {{ ?s :p ?x FILTER(?x={x}) }} ORDER BY (sameTerm(?x,{x})) {cut}"
                ),
                None,
            );
        }
        for (unknown, marked) in [(0, 1), (1, 0)] {
            check_cut(&format!("SELECT ?x {{ <urn:a> :p ?x }} ORDER BY (IF(EXISTS {{ ?t :p {unknown} }}, EXISTS {{ ?t :q ?v }}, ?x={marked})) {cut}"),None);
        }
    }
}

#[test]
fn boolean_restrictions_use_value_and_identity_separately() {
    let other = r#""1"^^<http://www.w3.org/2001/XMLSchema#boolean>"#;
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for condition in [
            "?b",
            "?b=true",
            "true=?b",
            "?b IN (true)",
            "?b!=false",
            "sameTerm(?b,true)",
            "?b NOT IN (false)",
            &format!("?b IN (true,{other})"),
        ] {
            let q =
                format!("SELECT ?s {{ ?s :p ?x BIND(?x=1 AS ?b) FILTER({condition}) }} ORDER BY");
            check_cut(&format!("{q} ?x {cut}"), FIXED);
            check_cut(&format!("{q} ?x ?s {cut}"), None);
        }
        let q = format!(
            "SELECT ?s {{ ?s :p ?x BIND(?x!=1 AS ?b) FILTER(?b=false) }} ORDER BY ?x {cut}"
        );
        check_cut(&q, FIXED);
        let vals=format!("VALUES (?s ?b) {{ (<urn:a> true) (<urn:b> {other}) (<urn:c> false) }} FILTER EXISTS {{ ?s :p ?n }}");
        let q = format!("SELECT ?s {{ {vals} FILTER(?b IN (true,{other})) }} ORDER BY");
        check_cut(&format!("{q} ?b {cut}"), FIXED);
        check_cut(&format!("{q} (sameTerm(?b,true)) {cut}"), None);
    }
}

#[test]
fn joint_rows_respect_computed_and_temporal_restrictions() {
    let rows = "VALUES (?x ?s ?k) { (5 <urn:a> 0) (5 <urn:b> 1) (6 <urn:c> 2) (6 <urn:d> 2) }";
    let date = |t: &str| format!(r#""{t}"^^<http://www.w3.org/2001/XMLSchema#dateTime>"#);
    let a = date("2024-01-01T00:00:00Z");
    let b = date("2024-01-01T01:00:00+01:00");
    let c = date("2025-01-01T00:00:00Z");
    let times = format!("VALUES (?x ?s ?k) {{ ({a} <urn:a> 0) ({b} <urn:b> 0) ({c} <urn:c> 1) }}");
    for cut in ["LIMIT 1", "OFFSET 1"] {
        let check = |source: &str, condition: &str, key: &str, expected| {
            let q = format!("SELECT ?s {{ {source} {condition} FILTER EXISTS {{ ?s :p ?n }} }} ORDER BY {key} {cut}");
            check_cut(&q, expected);
        };
        for condition in [
            "BIND(?x+0 AS ?y) FILTER(?y=6)",
            "BIND(?x+0 AS ?y) BIND(?y AS ?z) FILTER(?z=6)",
            "BIND(?x=5 AS ?b) FILTER(!?b)",
            "BIND(?x=5 AS ?b) FILTER(?b=false)",
        ] {
            check(rows, condition, "?k", FIXED);
            check(rows, condition, "?k ?s", None);
        }
        check(rows, "BIND(?x!=5 AS ?b) FILTER(!?b)", "?x", FIXED);
        check(rows, "BIND(?x!=5 AS ?b) FILTER(!?b)", "?k", None);
        for condition in [
            format!("FILTER(?x IN ({a},{b}))"),
            format!("FILTER(?x={a} || ?x={b})"),
            format!("FILTER(?x>={a} && ?x<={b})"),
        ] {
            check(&times, &condition, "?k", FIXED);
            check(&times, &condition, &format!("(sameTerm(?x,{a}))"), None);
        }
        let identity = "(sameTerm(?x,1.0)||sameTerm(?x,1.00))";
        let q = format!("SELECT ?s {{ ?s :p ?x FILTER{identity} }} ORDER BY");
        check_cut(&format!("{q} {identity} {cut}"), FIXED);
        check_cut(&format!("{q} (sameTerm(?x,1.0)) {cut}"), None);
    }
}

#[test]
fn guaranteed_aliases_preserve_scope_and_demand() {
    let wide = sparq_merkle_suite::columns::WIDE_SCHEMA;
    let report = |q: &str, slots, schema| {
        let query = format!("{PREFIX}{q}");
        let r = Plan::explain(&query, slots, 64, schema);
        assert_eq!(r.first_failure, None, "{query}");
        (r.work, r.comparison_bits)
    };
    for q in [
        "SELECT (COALESCE(?v,'') AS ?out) { ?s schema:name ?v } ORDER BY ?out",
        "SELECT ?out { ?s schema:name ?v BIND(COALESCE(?v,'') AS ?out) } ORDER BY ?out",
        "SELECT (COALESCE(?a,'') AS ?out) { ?s schema:name ?v BIND(COALESCE(?v,'') AS ?a) } ORDER BY ?out",
        "SELECT (COALESCE(?v,'') AS ?out) { ?s schema:name ?v } ORDER BY DESC(COALESCE(?v,''))",
    ] {
        assert_eq!(report(q,1,wide),report(&q.replace("COALESCE(?a,'')","?a").replace("COALESCE(?v,'')","?v"),1,wide));
    }
    let count = "SELECT (COUNT(*) AS ?n) { { SELECT (COALESCE(?v,<urn:empty>) AS ?out) { { SELECT ?s ?x { ?s :p ?x } ORDER BY ABS(?x) LIMIT 1 } BIND(?s AS ?v) } } }";
    let twice = count.replace("?s AS ?v", "COALESCE(?s,<urn:empty>) AS ?v");
    assert_eq!(
        report(count, 4, NUMERIC_SCHEMA),
        report(&twice, 4, NUMERIC_SCHEMA)
    );
    for cut in ["LIMIT 1", "OFFSET 1"] {
        check_cut(
            &format!("SELECT ?s {{ ?s :p ?x FILTER(COALESCE(?x,0)=1) }} ORDER BY ?x {cut}"),
            FIXED,
        );
        check_cut(&format!("SELECT ?s {{ ?s :p ?x BIND(COALESCE(?x,0) AS ?y) FILTER(COALESCE(?y,0)=1) }} ORDER BY ?x {cut}"),FIXED);
        for body in [
            "{ SELECT ?s { ?s :p ?x } } BIND(COALESCE(?x,0) AS ?k)",
            "VALUES (?s ?x) { (<urn:a> UNDEF) (<urn:b> 0) } FILTER EXISTS { ?s :p ?n } BIND(COALESCE(?x,0) AS ?k)",
        ] {
            check_cut(&format!("SELECT ?s {{ {body} }} ORDER BY ?k {cut}"),FIXED);
        }
    }
}

#[test]
fn empty_coalesce_is_an_expression_error() {
    for query in [
        "SELECT ?s { ?s :p ?x FILTER(true || COALESCE()) } ORDER BY ?s",
        "SELECT (IF(true,?s,COALESCE()) AS ?v) { ?s :p ?x } ORDER BY ?v",
        "SELECT (IF(false,COALESCE(),?s) AS ?v) { ?s :p ?x } ORDER BY ?v",
        "SELECT ?s { ?s :p ?x FILTER(COALESCE()) } ORDER BY ?s",
        "SELECT ?v { ?s :p ?x BIND(COALESCE() AS ?v) } ORDER BY ?s",
        "SELECT (COALESCE(COALESCE(),?s) AS ?v) { ?s :p ?x } ORDER BY ?s",
    ] {
        check_cut(query, None);
    }
}

#[test]
fn scan_examples_must_fit_the_issued_page_before_counting() {
    use sparq_merkle_suite::columns::WIDE_TEXT_BYTES;
    let at = format!("{}1", "0".repeat(WIDE_TEXT_BYTES - 1));
    let over = format!("0{at}");
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (value, expected) in [(&at, None), (&over, FIXED)] {
            let q = format!(
                "SELECT ?s {{ ?s :p ?x FILTER(sameTerm(?x,+1) || sameTerm(?x,{value})) }}
                 ORDER BY (sameTerm(?x,+1) || sameTerm(?x,+1.0)) {cut}"
            );
            check_cut(&q, expected);
            check_cut(
                &format!("SELECT ?s {{ ?s :p {value} }} ORDER BY ?s {cut}"),
                expected,
            );
        }
        // Overlong spellings in a value class cannot crowd out legal ones.
        let list = (1..=6)
            .map(|i| format!("{}1", "0".repeat(WIDE_TEXT_BYTES + i)))
            .collect::<Vec<_>>()
            .join(",");
        check_cut(&format!("SELECT ?s {{ ?s :p ?x FILTER(?x IN ({list},1,1.00)) }} ORDER BY (sameTerm(?x,1)) {cut}"),None);
    }
}

#[test]
fn scan_examples_try_additional_legal_spellings_after_exclusions() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (a, b) in [
            ("1", "1.0"),
            ("-1", "-1.0"),
            ("+1", "+1.0"),
            ("0.1", "0.10"),
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER(?x={a} && !sameTerm(?x,{a}) && !sameTerm(?x,{b})) }} ORDER BY");
            check_cut(&format!("{q} ?s {cut}"), None);
            check_cut(&format!("{q} (sameTerm(?x,{a})) {cut}"), FIXED);
            check_cut(&format!("{q} (sameTerm(?x,{b})) {cut}"), FIXED);
        }
        let q =
            "SELECT ?s { ?s :p ?x FILTER(?x=1 && !sameTerm(?x,1) && !sameTerm(?x,1.0)) } ORDER BY";
        for peer in ["01", "1.00"] {
            check_cut(&format!("{q} (sameTerm(?x,{peer})) {cut}"), None);
        }
    }
}

#[test]
fn known_filters_apply_to_the_whole_scan_row() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for condition in [
            "FILTER(?x=5 || false)",
            "FILTER(?x=5 || (EXISTS { ?s :q ?v } && !EXISTS { ?s :q ?v }))",
            "FILTER(IF(EXISTS { ?s :q ?v },?x+0=5,?x+0=5))",
            "FILTER(sameTerm(EXISTS { ?s :q ?v } && ?x+0=5,true))",
            "FILTER(?x=5 || sameTerm(EXISTS { ?s :q ?v },5))",
            "FILTER(?x=5 || (EXISTS { ?s :q 1 } && !EXISTS { ?s :q ?v }))",
            "FILTER(?x=5 || EXISTS { ?s :q <urn:invalid> })",
            "FILTER(COALESCE(EXISTS { ?s :q ?v } && ?x+0=5,true))",
            "BIND(EXISTS { ?s :q ?v } AS ?e) FILTER(?x=5 || !BOUND(?e))",
            "BIND(EXISTS { ?s :q ?v } AS ?e) FILTER(?x=5 || (?e && !?e))",
            "FILTER(IF(?x+0=0, EXISTS { ?t :q 1 }, ?x+0=5 && !EXISTS { ?t :q 1 }))",
            "FILTER(1=2 || ?x=5)",
            "FILTER(?x=5 || ?missing=1)",
            "FILTER(?x+0=5)",
            "BIND(?x+0 AS ?y) FILTER(?y=5)",
            "BIND(?x=5 AS ?b) FILTER(?b || false)",
            "BIND(?x=5 AS ?b) FILTER(COALESCE(?b,false))",
            "BIND(?x=5 AS ?b) FILTER(IF(?b,true,false))",
            "FILTER(?x > 0.999999999999999999 && ?x < 1.000000000000000001)",
            "FILTER(EXISTS { ?s :q ?v } && ?x+0=5)",
            "FILTER(?x+0=5 && EXISTS { ?s :q ?v })",
            "FILTER(!(!(?x+0=5) || !EXISTS { ?s :q ?v }))",
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY");
            check_cut(&format!("{q} ?x {cut}"), FIXED);
            check_cut(&format!("{q} ?x ?s {cut}"), None);
        }
        let pred = "(sameTerm(?x,1) || sameTerm(?x,1.0))";
        let other = r#""1"^^<http://www.w3.org/2001/XMLSchema#boolean>"#;
        for condition in [
            format!("sameTerm(?b,true) || sameTerm(?b,{other})"),
            format!("sameTerm({other},?b) || sameTerm(true,?b)"),
            format!("!(!sameTerm(?b,true) && !sameTerm(?b,{other}))"),
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x BIND({pred} AS ?b) FILTER(?x IN (1,1.00) && ({condition})) }} ORDER BY");
            for key in [pred, "?b"] {
                check_cut(&format!("{q} {key} {cut}"), FIXED);
                check_cut(&format!("{q} {key} ?s {cut}"), None);
            }
        }
        let q=format!("SELECT ?s {{ ?s :p ?x BIND({pred} AS ?b) FILTER(?x IN (1,1.00) && !sameTerm(?b,{other})) }} ORDER BY");
        check_cut(&format!("{q} {pred} {cut}"), None);
    }
}

#[test]
fn joint_filters_distinguish_missing_lookups_from_known_failures() {
    let table = "VALUES (?x ?s ?k) { (1 <urn:a> 0) (2 <urn:b> 0) (3 <urn:c> 1) }";
    let lookup = "EXISTS { ?s :p ?n }";
    for cut in ["LIMIT 1", "OFFSET 1"] {
        let rows = "VALUES (?x ?s ?k) { (1 <urn:a> 0) (1 <urn:b> 0) (2 <urn:c> 1) }";
        for binding in [format!("{lookup} && ?x=1"), format!("?x=1 && {lookup}")] {
            for condition in ["?ok", "?ok=true", "?ok IN (true)", "?copy"] {
                let q = format!("SELECT ?s {{ {rows} BIND({binding} AS ?ok) BIND(?ok AS ?copy) FILTER({condition}) }} ORDER BY");
                check_cut(&format!("{q} ?x {cut}"), FIXED);
                check_cut(&format!("{q} ?x ?s {cut}"), None);
            }
        }
        let q = format!("SELECT ?s {{ {rows} BIND({lookup} AS ?ok) FILTER(?ok=true && ?ok=false) }} ORDER BY ?s {cut}");
        check_cut(&q, FIXED);
        let q = format!("SELECT ?s {{ {rows} FILTER(IF({lookup},?x+0=1,?x+0=1)) }} ORDER BY");
        check_cut(&format!("{q} ?k {cut}"), FIXED);
        check_cut(&format!("{q} ?k ?s {cut}"), None);
        let direct = format!("SELECT ?s {{ VALUES (?x ?s ?k) {{ (1 <urn:a> 0) (1 <urn:b> 0) (2 <urn:c> 1) }} FILTER(?x+0=1) FILTER {lookup} }} ORDER BY");
        check_cut(&format!("{direct} ?k {cut}"), FIXED);
        check_cut(&format!("{direct} ?k ?s {cut}"), None);
        let other = r#""1"^^<http://www.w3.org/2001/XMLSchema#boolean>"#;
        let prefix = format!("SELECT ?s {{ {table} BIND({lookup} AS ?found)");
        check_cut(
            &format!("{prefix} FILTER(sameTerm(?found,{other})) }} ORDER BY ?s {cut}"),
            FIXED,
        );
        check_cut(&format!("{prefix} FILTER(sameTerm(?found,true) || sameTerm(?found,{other})) }} ORDER BY ?s {cut}"), None);
        let q = format!("{prefix} FILTER(?found = true) }} ORDER BY");
        for key in ["?found", "BOUND(?found)", "COALESCE(?found,?x=1)"] {
            check_cut(&format!("{q} {key} {cut}"), FIXED);
        }
        check_cut(&format!("{q} ?s {cut}"), None);
        for test in [
            "?x IN (1,2)",
            "?x=1 || ?x=2",
            "!(?x!=1 && ?x!=2)",
            "sameTerm(?x,1) || sameTerm(?x,2)",
            "?x+0<=2",
            "IF(?x=3,false,true)",
        ] {
            let q = format!("SELECT ?s {{ {table} FILTER({lookup} && ({test})) }} ORDER BY");
            check_cut(&format!("{q} ?k {cut}"), FIXED);
            check_cut(&format!("{q} ?k ?s {cut}"), None);
        }
        let q =
            format!("SELECT ?s {{ {table} FILTER({lookup} && ?missing+0=1) }} ORDER BY ?s {cut}");
        check_cut(&q, FIXED);
    }
}

#[test]
fn a_tie_and_an_unknown_pair_retain_the_new_candidate() {
    let key = "IF(EXISTS { ?t :p 1 }, EXISTS { ?t :q ?v }, EXISTS { ?t :p 0 } || ?x=-1)";
    for cut in ["LIMIT 1", "OFFSET 1"] {
        check_cut(
            &format!("SELECT ?x {{ ?s :p ?x }} ORDER BY ({key}) {cut}"),
            None,
        );
    }
}

#[test]
fn signed_subject_examples_use_all_words() {
    for n in [30, 31, 256] {
        let prefix = format!("urn:{}", "a".repeat(n - 5));
        for cut in ["LIMIT 1", "OFFSET 1"] {
            for key in ["?s", "DESC(?s)", "DESC(?copy)"] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER(?s IN (<{prefix}a>,<{prefix}b>)) BIND(?s AS ?copy) }} ORDER BY {key} {cut}");
                check_cut(&q, None);
                if n > 30 {
                    let query = format!("{PREFIX}{q}");
                    assert!(Plan::with_schema(&query, 1, 64, SCHEMA).is_err(), "{query}");
                }
            }
        }
    }
}

#[test]
fn strict_bounds_and_exclusions_leave_room_for_key_terms() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for test in [
            "?x>5 && ?x<10",
            "?x<10 && ?x>5",
            "-10 < ?x && -5 > ?x",
            "?x > 5 && ?x < 5.000000000000000003",
        ] {
            check_cut(
                &format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY ?x {cut}"),
                None,
            );
        }
        let q = "SELECT ?s { ?s :p ?x FILTER(?x>5 && ?x<5.000000000000000002) } ORDER BY";
        check_cut(&format!("{q} ?x {cut}"), FIXED);
        check_cut(&format!("{q} ?x ?s {cut}"), None);
        for test in ["?x NOT IN (2,3,4,5)", "?x+0 NOT IN (2,3,4,5)"] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY");
            check_cut(&format!("{q} (sameTerm(?x,6)) {cut}"), None);
            check_cut(&format!("{q} (sameTerm(?x,5)) {cut}"), FIXED);
        }
    }
}

#[test]
fn correlated_lookups_can_require_the_same_object_twice() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        let q = "SELECT ?s { ?s :p ?x FILTER EXISTS { ?s :p 5 }";
        check_cut(&format!("{q} }} ORDER BY ?s {cut}"), None);
        check_cut(
            &format!("{q} FILTER(?s=<urn:a>) }} ORDER BY ?s {cut}"),
            FIXED,
        );
        let q = "SELECT ?s { ?s :p ?x FILTER EXISTS { ?s :q 1 } FILTER NOT EXISTS { ?s :q 2 } } ORDER BY ?s";
        check_cut(&format!("{q} {cut}"), None);
    }
}

#[test]
fn a_filter_binding_keeps_direct_key_priority() {
    let keys = (0..16).map(|i| format!("({i}) ")).collect::<String>();
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for filter in ["BIND(?x+0 AS ?y) FILTER(?y!=0)", "FILTER(?x+0!=0)"] {
            check_cut(
                &format!("SELECT ?s {{ ?s :p ?x {filter} }} ORDER BY {keys}?s {cut}"),
                None,
            );
        }
    }
}

#[test]
fn auxiliary_pages_obey_substitution_and_issuer_limits() {
    let too_long = format!(
        "{}1",
        "0".repeat(sparq_merkle_suite::columns::WIDE_TEXT_BYTES)
    );
    for cut in ["LIMIT 1", "OFFSET 1"] {
        let values = "VALUES ?s { <urn:c> <urn:d> } BIND(?s AS ?alias) BIND(?alias AS ?copy)";
        for (pattern, expected) in [
            ("?copy :p 5", None),
            ("?copy :p ?copy", FIXED),
            ("?copy :p <urn:i>", FIXED),
            (&*format!("?copy :p {too_long}"), FIXED),
        ] {
            let q =
                format!("SELECT ?s {{ {values} FILTER EXISTS {{ {pattern} }} }} ORDER BY ?s {cut}");
            check_cut(&q, expected);
        }
        // Only a page that contains one of these subjects can keep both rows.
        let q = format!("SELECT ?s {{ VALUES (?s ?x) {{ (<urn:c> 0) (<urn:d> 1) }} FILTER(IF(?x=0,EXISTS {{ ?s :p 1 }},!EXISTS {{ ?s :p 1 }})) }} ORDER BY ?s {cut}");
        check_cut(&q, None);
    }
}

#[test]
fn a_missing_predicate_can_filter_but_cannot_supply_a_key() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        let request = |condition: &str, key: &str| {
            format!("SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY {key} {cut}")
        };
        let absent = "FILTER NOT EXISTS { ?s <urn:other> ?v }";
        for condition in [
            absent,
            "FILTER NOT EXISTS { ?s <urn:other> 1 FILTER(BOUND(?s)) }",
            "BIND(EXISTS { ?s <urn:other> ?v } AS ?e) FILTER(!?e)",
            "FILTER(NOT EXISTS { ?s <urn:other> ?v } && EXISTS { ?s :q 1 })",
        ] {
            check_cut(&request(condition, "?x"), None);
        }
        for condition in [
            "FILTER EXISTS { ?s <urn:other> ?v }",
            "FILTER(?x=5 || EXISTS { ?s <urn:other> ?v })",
            "FILTER(NOT EXISTS { ?s <urn:other> ?v } && ?x=5)",
            "FILTER NOT EXISTS { ?s :p ?v }",
            "FILTER NOT EXISTS { GRAPH ?g { ?s :q ?v } }",
            "FILTER NOT EXISTS { ?s :q ?v FILTER(?v=1) }",
        ] {
            check_cut(&request(condition, "?x"), FIXED);
        }
        // The empty predicate in the filter must not make the IF
        // expression usable as a key, even indirectly through a binding.
        check_cut(
            &request(absent, "(IF(EXISTS { ?s <urn:other> ?v },0,?x))"),
            FIXED,
        );
        check_cut(
            &request(
                "BIND(EXISTS { ?s <urn:other> ?v } AS ?e) FILTER(!?e)",
                "(IF(?e,0,?x))",
            ),
            FIXED,
        );
    }
}

#[test]
fn auxiliary_examples_obey_each_signed_capacity() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (page, expected) in [("category", None), ("q", FIXED)] {
            let condition = format!("EXISTS {{ ?s :{page} 1 }} && EXISTS {{ ?s :{page} 2 }}");
            let query =
                |test: &str| format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY ?s {cut}");
            check_cut(&query(&condition), expected);
            check_cut(
                &query(&format!("{condition} && NOT EXISTS {{ ?s :{page} 1 }}")),
                FIXED,
            );
            check_cut(
                &query(&format!(
                    "{condition} && NOT EXISTS {{ ?s <urn:other> ?v }}"
                )),
                expected,
            );
        }
    }
}

#[test]
fn required_credential_facts_cannot_be_assumed_absent() {
    for predicate in [
        "https://www.w3.org/2018/credentials#issuer",
        "https://www.w3.org/2018/credentials#credentialSubject",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    ] {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let request =
                |test: &str| format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY ?x {cut}");
            let absent = format!("NOT EXISTS {{ ?d <{predicate}> ?i }}");
            check_cut(&request(&format!("?x=1 || {absent}")), FIXED);
            check_cut(&request(&format!("EXISTS {{ ?d <{predicate}> ?i }}")), None);
            // The predicate is required, but its exact subject is unknown.
            for op in ["EXISTS", "NOT EXISTS"] {
                check_cut(
                    &request(&format!("?x=1 || {op} {{ ?s <{predicate}> ?i }}")),
                    FIXED,
                );
            }
            check_cut(&request(&format!("BOUND(?s) || {absent}")), None);
            check_cut(
                &request(&format!(
                    "(BOUND(?s) || {absent}) && NOT EXISTS {{ ?s <urn:other> ?v }}"
                )),
                None,
            );
        }
    }
}

#[test]
fn positive_conjuncts_share_a_page_without_the_excluded_object() {
    for source in ["?s :p ?x", "VALUES ?s { <urn:a> <urn:b> }"] {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let a = "EXISTS { ?s :category 1 }";
            let b = "EXISTS { ?s :q 2 }";
            let c = "NOT EXISTS { ?s :category 3 }";
            for parts in [
                [a, b, c],
                [a, c, b],
                [c, b, a],
                [b, c, a],
                [b, a, c],
                [c, a, b],
            ] {
                let test = parts.join(" && ");
                let query = format!("SELECT ?s {{ {source} FILTER({test}) }} ORDER BY ?s {cut}");
                check_cut(&query, None);
                for dead in [
                    "(BOUND(?s) || EXISTS { ?s :category 3 })",
                    "(BOUND(?s) || EXISTS { ?s :q 2 })",
                ] {
                    for combined in [format!("{dead} && {test}"), format!("{test} && {dead}")] {
                        check_cut(&query.replace(&test, &combined), None);
                    }
                }
                let impossible = query.replace("category 3", "category 1");
                let q = format!("{PREFIX}{impossible}");
                let report = Plan::explain(&q, 1, 64, NUMERIC_SCHEMA);
                assert!(
                    matches!(
                        report.first_failure.as_deref(),
                        FIXED | Some("private slice ORDER BY example budget exceeded")
                    ),
                    "{q}"
                );
                assert!(Plan::with_schema(&q, 1, 64, NUMERIC_SCHEMA).is_err(), "{q}");
            }
        }
    }
}

#[test]
fn indexed_example_groups_include_every_predicate() {
    use sparq_merkle_suite::columns::{directory::GROUP, INDEXED_SCHEMA, WIDE_SCHEMA};
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for last in ["category", "q"] {
            for size in [GROUP, GROUP + 1] {
                let terms = (1..=size)
                    .map(|n| {
                        let p = if n == size { last } else { "category" };
                        format!("EXISTS {{ <urn:b> :{p} {n} }}")
                    })
                    .collect::<Vec<_>>()
                    .join(" && ");
                let q = format!("{PREFIX}SELECT ?s {{ VALUES ?s {{ <urn:a> <urn:b> }} FILTER(?s=<urn:a> || ({terms})) }} ORDER BY ?s {cut}");
                for schema in [WIDE_SCHEMA, INDEXED_SCHEMA] {
                    let expected = if schema == INDEXED_SCHEMA && size > GROUP {
                        FIXED
                    } else {
                        None
                    };
                    let report = Plan::explain(&q, 1, 64, schema);
                    assert_eq!(report.first_failure.as_deref(), expected, "{q}");
                    assert_eq!(
                        Plan::with_schema(&q, 1, 64, schema).is_ok(),
                        expected.is_none(),
                        "{q}"
                    );
                    assert_eq!(Plan::explain(&q, 2, 64, schema).first_failure, None, "{q}");
                    assert!(Plan::with_schema(&q, 2, 64, schema).is_ok(), "{q}");
                }
            }
        }
    }
}

#[test]
fn inactive_lookups_leave_room_for_source_restrictions() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for p in ["<urn:other>", ":category"] {
            let guard = format!("(BOUND(?s) || EXISTS {{ <urn:u> {p} <urn:v> }})");
            let restriction = "?s IN (<urn:c>, <urn:d>)";
            for test in [
                format!("{guard} && {restriction}"),
                format!("{restriction} && {guard}"),
            ] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY ?s {cut}");
                check_cut(&q, None);
                check_cut(&q.replace("urn:d", "urn:c"), FIXED);
            }
        }
    }
}

#[test]
fn source_lookup_terms_survive_crowded_membership_lists() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for list in ["1,3,4,5,6,2", "1,2,3,4,5,6"] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER(?x IN ({list})) }} ORDER BY (EXISTS {{ ?s :p 2 }}) {cut}");
            check_cut(&q, None);
            check_cut(&q.replace(":p 2", ":p 7"), FIXED);
        }
        for list in ["2,3,4,5,6", "6,5,4,3,2"] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER(EXISTS {{ ?s :p 6 }} && ?x IN ({list})) }} ORDER BY ?s {cut}");
            check_cut(&q, None);
            check_cut(&q.replace(":p 6", ":p 7"), FIXED);
        }
    }
}

#[test]
fn mandatory_lookups_respect_term_kinds_and_bound_guards() {
    let vc = "https://www.w3.org/2018/credentials#";
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for pattern in [
            format!("?d <{vc}issuer> ?x"),
            format!("?x <{vc}issuer> ?v"),
            format!("?x <{vc}credentialSubject> ?v"),
        ] {
            let q = format!(
                "SELECT ?s {{ ?s :p ?x FILTER NOT EXISTS {{ {pattern} }} }} ORDER BY ?s {cut}"
            );
            check_cut(&q, None);
            check_cut(&q.replace("NOT EXISTS", "EXISTS"), FIXED);
        }
        for class in [
            format!("{vc}VerifiableCredential"),
            sparq_merkle_suite::columns::LICENCE.into(),
        ] {
            for guard in ["", "FILTER BOUND(?d)", "FILTER BOUND(?s)"] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER EXISTS {{ ?d a <{class}> {guard} }} }} ORDER BY ?s {cut}");
                check_cut(&q, None);
                check_cut(&q.replace("FILTER EXISTS", "FILTER NOT EXISTS"), FIXED);
                check_cut(&q.replace(&class, "urn:unknown"), FIXED);
            }
        }
        let guard = format!("SELECT ?s {{ ?s :p ?x FILTER EXISTS {{ ?d <{vc}issuer> ?v FILTER BOUND(?v) }} }} ORDER BY ?s {cut}");
        check_cut(&guard, None);
        check_cut(&guard.replace("?d <", "?s <"), FIXED);
    }
}
