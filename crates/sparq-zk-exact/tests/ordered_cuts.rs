//! Public admission checks for private pages. No wallet or setup is required.
use sparq_merkle_suite::columns::{NUMERIC_SCHEMA, SCHEMA};
use sparq_zk_exact::{Condition, Error, Plan};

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
fn proven_copies_keep_the_direct_work() {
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
fn equal_values_leave_their_spelling_free() {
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
        // The subquery hides ?x, so the copy only ever holds zero.
        check_cut(
            &format!("SELECT ?s {{ {{ SELECT ?s {{ ?s :p ?x }} }} BIND(COALESCE(?x,0) AS ?k) }} ORDER BY ?k {cut}"),
            FIXED,
        );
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

// The rule looks at the operands of a key. It does not ask whether a
// filter can match, how many facts fit in a credential or what the
// request requires. A filter that no wallet can meet gives an empty page.
#[test]
fn filters_on_other_facts_leave_the_key_free() {
    use sparq_merkle_suite::columns::{INDEXED_SCHEMA, WIDE_TEXT_BYTES};
    let vc = "https://www.w3.org/2018/credentials#";
    let long = format!("{}1", "0".repeat(WIDE_TEXT_BYTES));
    let crowded = (1..=40)
        .map(|n| format!("EXISTS {{ <urn:b> :category {n} }}"))
        .collect::<Vec<_>>()
        .join(" && ");
    for test in [
        "?x+0=5",
        "?x=5 || false",
        "?x=5 || EXISTS { ?s :q ?v }",
        "?x>5 && ?x<5.000000000000000002",
        "?x+0 NOT IN (2,3,4,5)",
        "?x NOT IN (2,3,4,5)",
        "?x IN (1,3,4,5,6,2)",
        "?missing+0=1",
        &format!("?x=2 || sameTerm(?x,{long})"),
        "EXISTS { ?s :p 5 }",
        "EXISTS { ?s :p <urn:i> }",
        "EXISTS { ?s :q 1 } && NOT EXISTS { ?s :q 2 }",
        "EXISTS { ?s :q 1 } && NOT EXISTS { ?s :q 1 }",
        "EXISTS { ?s :q 1 } && EXISTS { ?s :q 2 } && EXISTS { ?s :q 3 }",
        "NOT EXISTS { ?s :p ?v }",
        "EXISTS { ?s <urn:other> ?v }",
        "NOT EXISTS { ?s <urn:other> ?v }",
        "NOT EXISTS { GRAPH ?g { ?s :q ?v } }",
        "NOT EXISTS { ?s :q ?v FILTER(?v=1) }",
        "BOUND(?s) || EXISTS { <urn:u> :category <urn:v> }",
        "EXISTS { ?s :category 1 } && EXISTS { ?s :q 2 } && NOT EXISTS { ?s :category 3 }",
        &format!("EXISTS {{ ?d <{vc}issuer> ?i }}"),
        &format!("NOT EXISTS {{ ?d <{vc}issuer> ?i }}"),
        &format!("NOT EXISTS {{ ?d <{vc}issuer> ?x }}"),
        &format!("EXISTS {{ ?d a <{vc}VerifiableCredential> FILTER BOUND(?d) }}"),
        "EXISTS { ?d a <urn:unknown> }",
        &crowded,
    ] {
        for (source, keys) in [
            ("?s :p ?x", ["?x", "?s", "(0) (1) DESC(?s)"]),
            (
                "VALUES (?s ?x) { (<urn:a> 1) (<urn:b> 2) } FILTER EXISTS { ?s :p ?n }",
                ["?s", "DESC(?s)", "?x ?s"],
            ),
        ] {
            for key in keys {
                for cut in ["LIMIT 1", "OFFSET 1"] {
                    check_cut(
                        &format!("SELECT ?s {{ {source} FILTER({test}) }} ORDER BY {key} {cut}"),
                        None,
                    );
                }
            }
        }
    }
    // A contradiction still pins ?x, but says nothing about ?s.
    for test in ["?x=1 && ?x>1", "sameTerm(?x,1) && sameTerm(?x,1.0)"] {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY");
            check_cut(&format!("{q} ?x {cut}"), FIXED);
            check_cut(&format!("{q} ?x ?s {cut}"), None);
        }
    }
    let q = format!("{PREFIX}SELECT ?s {{ VALUES ?s {{ <urn:a> <urn:b> }} FILTER(?s=<urn:a> || ({crowded})) }} ORDER BY ?s LIMIT 1");
    for schema in [NUMERIC_SCHEMA, INDEXED_SCHEMA] {
        assert_eq!(Plan::explain(&q, 1, 64, schema).first_failure, None);
    }
}

#[test]
fn a_signed_subject_key_can_use_every_word() {
    for n in [30, 31, 256] {
        let prefix = format!("urn:{}", "a".repeat(n - 5));
        for cut in ["LIMIT 1", "OFFSET 1"] {
            for key in ["?s", "DESC(?s)", "DESC(?copy)"] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER(?s IN (<{prefix}a>,<{prefix}b>)) BIND(?s AS ?copy) }} ORDER BY {key} {cut}");
                check_cut(&q, None);
                check_cut(&q.replace(&format!(",<{prefix}b>"), ""), FIXED);
                let query = format!("{PREFIX}{q}");
                // The signed key can sort every matching subject. The base
                // schema must check the live term, including a direct copy.
                let signed = Plan::with_schema(&query, 1, 64, NUMERIC_SCHEMA).unwrap();
                assert!(signed.conditions().is_empty(), "{query}");
                let base = Plan::with_schema(&query, 1, 64, SCHEMA).unwrap();
                assert_eq!(
                    base.conditions(),
                    [Condition::NoBlankKey, Condition::ShortIri],
                    "{query}"
                );
            }
        }
    }
}

#[test]
fn one_varying_key_among_many_is_enough() {
    let fixed = (0..64).map(|i| format!("({i}) ")).collect::<String>();
    let q = "SELECT ?x { ?s :p ?x } ORDER BY";
    for cut in ["LIMIT 1", "OFFSET 1"] {
        check_cut(&format!("{q} {fixed} {cut}"), FIXED);
        for key in ["?s", "(?x+1.0)", "(IF(?x IN (2,3),1,1))"] {
            check_cut(&format!("{q} {fixed}{key} {cut}"), None);
        }
    }
}

#[test]
fn boolean_and_temporal_pins_follow_their_bindings() {
    let date = |t: &str| format!(r#""{t}"^^<http://www.w3.org/2001/XMLSchema#dateTime>"#);
    let a = date("2024-01-01T00:00:00Z");
    let b = date("2024-01-01T01:00:00+01:00");
    let local = date("2024-01-01T00:00:00");
    let times = format!(
        "VALUES (?s ?x) {{ (<urn:a> {a}) (<urn:b> {b}) (<urn:c> 1) (<urn:d> {local}) }} FILTER EXISTS {{ ?s :p ?n }}"
    );
    let test = "BIND(?x=5 AS ?b)";
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (body, key, expected) in [
            (format!("?s :p ?x {test} FILTER(?b)"), "?b", FIXED),
            (format!("?s :p ?x {test} FILTER(!?b)"), "?b", FIXED),
            (
                format!("?s :p ?x {test} FILTER(!?b)"),
                "(IF(?b,?x,0))",
                FIXED,
            ),
            (
                format!("?s :p ?x {test} FILTER(!?b)"),
                "(IF(?b,0,?x))",
                None,
            ),
            (
                format!("?s :p ?x {test} FILTER(?b || ?s=<urn:a>)"),
                "?b",
                None,
            ),
            (format!("{times} FILTER(?x IN ({a},{b}))"), "?x", FIXED),
            (format!("{times} FILTER(?x>={a} && ?x<={b})"), "?x", FIXED),
            (format!("{times} FILTER(?x={a} || ?x={b})"), "?x", FIXED),
            (format!("{times} FILTER(?x IN ({b},{local}))"), "?x", FIXED),
            (
                format!("{times} FILTER(?x>={local} && ?x<={a})"),
                "?x",
                FIXED,
            ),
            (format!("{times} FILTER(?x={local} || ?x={b})"), "?x", FIXED),
            (format!("{times} FILTER(?x={local})"), "(TZ(?x))", None),
        ] {
            let q = format!("SELECT ?s {{ {body} }} ORDER BY {key} {cut}");
            check_cut(&q, expected);
            check_cut(&q.replace(cut, &format!("?s {cut}")), None);
        }
        let q = format!("SELECT ?s {{ {times} FILTER(?x={a}) }} ORDER BY (sameTerm(?x,{a})) {cut}");
        check_cut(&q, None);
    }
}
