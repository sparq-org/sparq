use super::*;

#[test]
fn visible_group_targets_refuse_before_any_layout() {
    for alias in [
        "?k (?x AS ?k)",
        "(?x AS ?y)",
        "(STR(?x) AS ?y)",
        "(?x AS ?k) (?y AS ?k)",
    ] {
        let q =
            format!("SELECT (COUNT(*) AS ?n) {{ VALUES (?x ?y) {{(1 1)(2 1)}} }} GROUP BY {alias}");
        assert!(query(&Graph::new(), &q).is_err());
        refuse_live(&q);
    }
    // The parser accepts a later read. v11 deliberately excludes a
    // repeated key introduced by an Extend, even inside a subquery.
    let later = "SELECT ?k (COUNT(*) AS ?n) { VALUES ?x {1 1 2} } GROUP BY (?x AS ?k) ?k";
    assert_eq!(query(&Graph::new(), later).unwrap().rows.len(), 2);
    refuse_live(later);
    refuse_live(&format!("ASK {{ {{ {later} }} }}"));
    for q in [
        "SELECT ?k (COUNT(*) AS ?n) { VALUES (?x ?k) { (1 10) (1 11) (2 11) } } GROUP BY (?x AS ?k)",
        "SELECT ?k { VALUES (?x ?k) { (1 UNDEF) } } GROUP BY (?x AS ?k)",
    ] {
        refuse_live(q);
    }
}

#[test]
fn extrema_need_a_unique_identity_or_an_authenticated_tie_order() {
    let prefix = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    for agg in ["MIN", "MAX"] {
        for values in ["false '0'^^xsd:boolean", "'0'^^xsd:boolean false"] {
            for filter in [
                "",
                "FILTER EXISTS {}",
                "FILTER(true || EXISTS { ?a <urn:p> ?s })",
            ] {
                let inner = format!(
                    "{{ VALUES ?raw {{ {values} }} BIND(?raw AS ?s) {filter} }} HAVING (sameTerm({agg}(?s),false))"
                );
                let select = format!("SELECT (1 AS ?x) {inner}");
                for form in ["ASK", "CONSTRUCT { <urn:s> <urn:p> 1 } WHERE"] {
                    refuse_live(&format!("{prefix} {form} {inner}"));
                    let nested = format!("{prefix} {form} {{ {{ {select} }} }}");
                    syntax(&nested);
                    assert!(ExactQuery::parse(&nested).is_err());
                    refuse_live(&nested);
                }
                let q = format!("{prefix} {select}");
                syntax(&q);
                assert!(ExactQuery::parse(&q).is_err());
                refuse_live(&q);
            }
        }
        for source in [
            "?s <urn:payments:category> ?v",
            "?s ?p ?v",
            "?s <urn:payments:amount> ?v . ?s <urn:payments:p> ?x",
            "GRAPH ?g { ?s <urn:payments:amount> ?v }",
            "VALUES ?v { false '0'^^xsd:boolean } BIND(?v AS ?k)",
        ] {
            let q = format!("{prefix} SELECT ({agg}(?v) AS ?m) {{ {source} }}");
            syntax(&q);
            refuse_live(&q);
        }
        use crate::Condition::{NoBlankKey, ShortIri};
        let subject = format!("SELECT ({agg}(?v) AS ?m) {{ ?v <urn:payments:p> ?o }}");
        for slots in [1, 4] {
            for schema in SCHEMAS {
                let plan = Plan::with_schema(&subject, slots, 64, schema).unwrap();
                let expected: &[_] = if schema == columns::NUMERIC_SCHEMA {
                    &[ShortIri]
                } else {
                    &[NoBlankKey, ShortIri]
                };
                assert_eq!(plan.conditions(), expected);
            }
        }
        let page = "?s <urn:payments:amount> ?v";
        let q = format!("SELECT ({agg}(?v) AS ?m) {{ {page} }}");
        take_preparation_count();
        for slots in [1, 4] {
            for schema in SCHEMAS {
                let plan = Plan::with_schema(&q, slots, 64, schema);
                let rebuilt =
                    Program::compile(&q, slots, 64, schema, &mut ResourceReport::default());
                if schema == columns::NUMERIC_SCHEMA {
                    assert_eq!(plan.unwrap().program.as_deref(), Some(&rebuilt.unwrap()));
                } else {
                    assert!(matches!(plan, Err(Error::UnsupportedQuery)));
                    assert!(matches!(rebuilt, Err(Error::UnsupportedQuery)));
                }
            }
        }
        assert_eq!(take_preparation_count(), 0);
        refuse_live(&format!("SELECT ({agg}(?v + 0) AS ?m) {{ {page} }}"));
        refuse_live(&format!("SELECT ?m {{ GRAPH ?g {{ {{ {q} }} }} }}"));
        let both = format!("SELECT ({agg}(?v) AS ?m) ({agg}(?s) AS ?n) {{ {page} }}");
        for schema in SCHEMAS {
            let plan = Plan::with_schema(&both, 1, 64, schema);
            if schema == columns::NUMERIC_SCHEMA {
                assert_eq!(plan.unwrap().conditions(), [ShortIri]);
            } else {
                assert!(matches!(plan, Err(Error::UnsupportedQuery)));
            }
        }
    }
    // EXISTS is still a read. No evaluation on the empty graph is allowed.
    let q = "SELECT (MIN(?v) AS ?x) { VALUES ?v {2 1} FILTER EXISTS {} }";
    take_preparation_count();
    let p = ExactQuery::parse(q).unwrap();
    assert!(!p.inspect);
    assert_eq!(take_preparation_count(), 0);
}

#[test]
fn algebra_depth_covers_flat_chains_across_forms_and_paths() {
    let sum = |n| format!("?v{}", "+1".repeat(n));
    let ask = |n| format!("ASK {{ VALUES ?v {{ 1 }} FILTER({} > 0) }}", sum(n));
    // Project, Filter, comparison and the final variable also count.
    let near = DEPTH - 4;
    ExactQuery::parse(&ask(near)).unwrap();
    let path = vec!["<urn:p>"; DEPTH + 2].join("/");
    let expr = sum(DEPTH + 1);
    for q in [
        ask(near + 1),
        format!("SELECT ?v {{ ?s <https://schema.org/name> ?v FILTER({expr}>0) }}"),
        format!("ASK {{ FILTER EXISTS {{ VALUES ?v {{1}} FILTER({expr}>0) }} }}"),
        format!(
            "CONSTRUCT {{ <urn:s> <urn:p> ?v }} WHERE {{ VALUES ?v {{ 1 }} FILTER({expr}>0) }}"
        ),
        format!("ASK {{ {} }}", "VALUES ?v { 1 } ".repeat(DEPTH + 1)),
    ] {
        nesting::check(&q).unwrap();
        syntax(&q);
        assert!(ExactQuery::parse(&q).is_err(), "{q}");
        refuse_live(&q);
    }
    // The parser balances a long sequence, so only its size is refused.
    let q = format!("ASK {{ ?s {path} ?o }}");
    ExactQuery::parse(&q).unwrap();
    for slots in [1, 4] {
        for schema in SCHEMAS {
            assert!(matches!(
                Plan::with_schema(&q, slots, 64, schema),
                Err(Error::Capacity)
            ));
        }
    }
}

#[test]
fn adjacent_iri_and_escaped_backslash_are_not_delimiters() {
    for q in [
        "ASK { VALUES ?o {<urn:a>} FILTER(?o<<urn:x>) }",
        r#"SELECT ("C:\\users" AS ?v) {}"#,
        "# \\unknown\nASK {}",
    ] {
        assert_eq!(
            ExactQuery::parse(q).unwrap().query,
            SparqlParser::new().parse_query(q).unwrap()
        );
    }
    // UCHAR can produce the characters of another escape. The engine
    // consumes them once, as data, including when the first is a slash.
    for q in [
        r#"SELECT ("\u005c\u00750031" AS ?v) {}"#,
        r"SELECT ('\u005cu0031' AS ?v) {}",
    ] {
        let parsed = ExactQuery::parse(q).unwrap();
        assert_eq!(parsed.source, q);
        assert_eq!(
            query(&Graph::new(), q).unwrap().rows,
            [vec![Some(Term::from(oxrdf::Literal::from(r"\u0031")))]]
        );
    }
}

#[test]
fn mixed_bound_projection_prepares_the_original_once() {
    for direction in ["ASC", "DESC"] {
        for input in ["'A1' 'B2' 'A2' 'B1' UNDEF", "UNDEF 'a2' UNDEF 'a1'"] {
            let q = format!("SELECT (REPLACE(?s,'[0-9]','x') AS ?v) {{ VALUES ?s {{ {input} }} }} ORDER BY {direction}(?v)");
            let expected = query(&Graph::new(), &q).unwrap();
            take_preparation_count();
            let mut report = ResourceReport::default();
            let p = Program::compile(&q, 1, 64, columns::WIDE_SCHEMA, &mut report).unwrap();
            assert!(report.public_projection);
            let release = p.evaluate_public().unwrap().1;
            assert_eq!(release.select.as_ref().unwrap().rows, expected.rows);
            assert_eq!(take_preparation_count(), 1);
            let parsed = ExactQuery::parse(&q).unwrap();
            let native = super::super::super::inspect(
                &parsed.query,
                &parsed.versions,
                &mut ResourceReport::default(),
            )
            .unwrap();
            assert!(native.confirm((p.clone(), Some(release.clone()))).is_err());
            assert!(native.check_fold((p, Some(release))).is_ok());
        }
    }
}

#[test]
fn slice_error_retains_the_work_limit_and_preceding_step() {
    let q = format!(
        "SELECT ?x {{ VALUES ?x {{ {} }} }} ORDER BY ?x LIMIT 1",
        "1 ".repeat(80)
    );
    let report = Plan::explain(&q, 1, 64, columns::WIDE_SCHEMA);
    // Keep the native scan charge as well as the ordinary lowering.
    assert_eq!(
        report.first_failure.as_deref(),
        Some("work 102560 > 100000")
    );
    assert_eq!(report.work, 102480 + 80);
    assert_eq!(report.steps.len(), 1);
    assert_eq!(report.steps[0].operator, "values");
    assert_eq!(report.setup_bytes, 0);
}

#[test]
fn keyed_fold_needs_an_independent_lowering_even_for_one_output() {
    // A fold alone sees one answer row. Checking the original group
    // requires comparing every key to every input before folding.
    let q = format!(
        "SELECT (COUNT(*) AS ?n) {{ VALUES ?x {{ {} }} }} GROUP BY (?x AS ?k)",
        "1 ".repeat(256)
    );
    let answer = query(&Graph::new(), &q).unwrap();
    assert_eq!(
        answer.rows,
        vec![vec![Some(Term::from(oxrdf::Literal::from(256_i64)))]]
    );
    for slots in [1, 4] {
        let report = Plan::explain(&q, slots, 64, columns::WIDE_SCHEMA);
        assert_eq!(
            report.first_failure.as_deref(),
            Some("work 133888 > 100000")
        );
        assert_eq!(report.comparison_bits, 2 * 256 * 256);
        assert!(!report.public_projection);
        assert_eq!(report.setup_bytes, 0);
    }
}
