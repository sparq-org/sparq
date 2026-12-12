// Typed causes come from emitters, not messages or prior query state.
use sparq_core::Graph;
use sparq_engine::{
    BudgetExceeded, EvaluationCapacity, PreparedQuery, QueryBudget, QueryFailure,
    query_prepared_with_budget, query_prepared_with_budget_detailed,
};
use std::sync::{Arc, atomic::AtomicBool};

fn empty() -> Graph {
    Graph::load_str("", "n-triples").unwrap()
}

#[test]
fn resources_cancellation_and_domain_capacity_keep_distinct_causes() {
    let graph = empty();
    let prepared = PreparedQuery::parse("SELECT ?v { VALUES ?v {1 2} }").unwrap();
    for (budget, cause) in [
        (
            QueryBudget {
                max_rows: Some(1),
                ..QueryBudget::unlimited()
            },
            BudgetExceeded::Rows,
        ),
        (
            QueryBudget {
                max_bytes: Some(0),
                ..QueryBudget::unlimited()
            },
            BudgetExceeded::Bytes,
        ),
        (
            QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true))),
            BudgetExceeded::Cancelled,
        ),
    ] {
        let error = query_prepared_with_budget_detailed(&graph, &prepared, &budget).unwrap_err();
        assert_eq!(error, QueryFailure::Budget(cause));
        assert_eq!(
            query_prepared_with_budget(&graph, &prepared, &budget).unwrap_err(),
            error.to_string()
        );
        assert_eq!(
            query_prepared_with_budget_detailed(&graph, &prepared, &QueryBudget::unlimited())
                .unwrap()
                .rows
                .len(),
            2
        );
    }
    let numeric = PreparedQuery::parse("SELECT (9223372036854775807 + 1 AS ?v) {}").unwrap();
    assert_eq!(
        query_prepared_with_budget_detailed(
            &graph,
            &numeric,
            &QueryBudget {
                strict_numeric_capacity: true,
                ..QueryBudget::unlimited()
            }
        )
        .unwrap_err(),
        QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation)
    );
    let temporal = PreparedQuery::parse("PREFIX xsd:<http://www.w3.org/2001/XMLSchema#> ASK { BIND(STRDT(\"0000-01-01T00:00:00Z\", xsd:dateTime) AS ?v) }").unwrap();
    assert_eq!(
        query_prepared_with_budget_detailed(
            &graph,
            &temporal,
            &QueryBudget {
                temporal_year_range: Some((1, 1_000_000_000)),
                ..QueryBudget::unlimited()
            }
        )
        .unwrap_err(),
        QueryFailure::Capacity(EvaluationCapacity::TemporalYear)
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn deadline_is_not_a_capacity_cause() {
    let prepared = PreparedQuery::parse("ASK {}").unwrap();
    let budget = QueryBudget {
        deadline: Some(std::time::Instant::now()),
        ..QueryBudget::unlimited()
    };
    assert_eq!(
        query_prepared_with_budget_detailed(&empty(), &prepared, &budget).unwrap_err(),
        QueryFailure::Budget(BudgetExceeded::Deadline)
    );
}

#[test]
fn ordinary_expression_errors_and_whole_query_failures_are_not_capacity() {
    let graph = empty();
    let budget = QueryBudget {
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    };
    let expression = PreparedQuery::parse("SELECT (1/0 AS ?v) {}").unwrap();
    let result = query_prepared_with_budget_detailed(&graph, &expression, &budget).unwrap();
    assert_eq!(result.rows, vec![vec![None]]);
    let unsupported = PreparedQuery::parse("CONSTRUCT {} WHERE {}").unwrap();
    assert!(matches!(
        query_prepared_with_budget_detailed(&graph, &unsupported, &budget),
        Err(QueryFailure::Evaluation(_))
    ));
    let prepared = PreparedQuery::parse("ASK {}").unwrap();
    assert_eq!(
        query_prepared_with_budget_detailed(&graph, &prepared, &budget)
            .unwrap()
            .rows,
        vec![vec![]]
    );
}

#[test]
fn reentrant_function_failure_does_not_poison_the_outer_query() {
    let mut registry = sparq_engine::FunctionRegistry::new();
    registry.register("urn:nested", |_| {
        let child = PreparedQuery::parse("SELECT (9223372036854775807 + 1 AS ?v) {}").unwrap();
        assert_eq!(
            query_prepared_with_budget_detailed(
                &empty(),
                &child,
                &QueryBudget {
                    strict_numeric_capacity: true,
                    ..QueryBudget::unlimited()
                }
            )
            .unwrap_err(),
            QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation)
        );
        Ok(oxrdf::Term::Literal(oxrdf::Literal::from(true)))
    });
    let outer = PreparedQuery::parse("SELECT (<urn:nested>() AS ?v) {}").unwrap();
    let budget = QueryBudget {
        max_rows: Some(1),
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    };
    let result = sparq_engine::with_functions(&registry, || {
        query_prepared_with_budget_detailed(&empty(), &outer, &budget)
    })
    .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Some(oxrdf::Term::Literal(oxrdf::Literal::from(true)))]]
    );
}

#[test]
fn local_filter_checks_temporal_capacity_before_join_reduction() {
    let budget = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let error = QueryFailure::Capacity(EvaluationCapacity::TemporalYear);
    let prefixes = "PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    let group = r#"{ ?s ex:p ?d FILTER(?d > "2010-01-01"^^xsd:date) }"#;
    let siblings = "?s ex:seed ?a . ?s ex:tag ?b .";
    // A wide filtered leaf invites a bind probe, a narrow one a bitmap,
    // and a disjoint seed makes the whole sibling join empty.
    for (extra, seed) in [(10, "s"), (0, "s"), (10, "other")] {
        let mut ttl = format!(
            r#"{prefixes} ex:s ex:p "2021-01-01"^^xsd:date ; ex:tag 2 .
            ex:{seed} ex:seed 1 . ex:z ex:p "3000-01-01"^^xsd:date ."#
        );
        for i in 0..extra {
            ttl.push_str(&format!(r#" ex:n{i} ex:p "2000-01-01"^^xsd:date ."#));
        }
        for compressed in [false, true] {
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let g = if compressed { g.into_compressed() } else { g };
            for body in [format!("{group} {siblings}"), format!("{siblings} {group}")] {
                for form in [
                    format!("SELECT ?s WHERE {{ {body} }}"),
                    format!("SELECT ?s WHERE {{ {body} }} LIMIT 1"),
                    format!("ASK {{ {body} }}"),
                ] {
                    let q = PreparedQuery::parse(&format!("{prefixes} {form}")).unwrap();
                    let rows = query_prepared_with_budget(&g, &q, &QueryBudget::unlimited())
                        .unwrap()
                        .rows;
                    assert_eq!(rows.len(), usize::from(seed == "s"));
                    if form.starts_with("ASK") {
                        assert_eq!(
                            sparq_engine::ask_prepared_with_budget(&g, &q, &budget).unwrap_err(),
                            error.to_string()
                        );
                    } else if seed == "s" {
                        assert_eq!(rows[0][0].as_ref().unwrap().to_string(), "<http://ex/s>");
                    }
                    assert_eq!(
                        query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err(),
                        error,
                        "{form}"
                    );
                    assert_eq!(
                        sparq_engine::count_prepared_with_budget(&g, &q, &budget).unwrap_err(),
                        error.to_string()
                    );
                    assert_eq!(
                        sparq_engine::query_json_prepared_with_budget(&g, &q, &budget).unwrap_err(),
                        error.to_string()
                    );
                }
            }
        }
    }
}

fn check_selective_lookup(body: &str, budget: QueryBudget, expected: &[&str]) {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..5000 {
        ttl.push_str(&format!("ex:s{i} ex:p {i} .\n"));
    }
    let q = PreparedQuery::parse(&format!("PREFIX ex: <http://ex/> {body}")).unwrap();
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        assert_eq!(checked_column(&g, &q, &budget), expected);
    }
}

fn checked_column(g: &Graph, q: &PreparedQuery, budget: &QueryBudget) -> Vec<String> {
    let result = query_prepared_with_budget_detailed(g, q, budget).unwrap();
    let mut actual: Vec<_> = result
        .rows
        .iter()
        .map(|r| r[0].as_ref().unwrap().to_string())
        .collect();
    actual.sort();
    let count = sparq_engine::count_prepared_with_budget(g, q, budget).unwrap();
    assert_eq!(count, actual.len());
    let json = sparq_engine::query_json_prepared_with_budget(g, q, budget).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["results"]["bindings"].as_array().unwrap().len(), count);
    actual
}

#[test]
fn temporal_capacity_keeps_single_pattern_filter_selective() {
    check_selective_lookup(
        "SELECT ?s WHERE { ?s ex:p ?n FILTER(?n < 2) }",
        QueryBudget {
            max_rows: Some(16),
            temporal_year_range: Some((1900, 2100)),
            ..QueryBudget::unlimited()
        },
        &["<http://ex/s0>", "<http://ex/s1>"],
    );
}

#[test]
fn capacity_checks_allow_expression_free_values_lookup() {
    let one = r#""1"^^<http://www.w3.org/2001/XMLSchema#integer>"#;
    for strict_numeric_capacity in [false, true] {
        let budget = QueryBudget {
            max_rows: Some(16),
            temporal_year_range: (!strict_numeric_capacity).then_some((1900, 2100)),
            strict_numeric_capacity,
            ..QueryBudget::unlimited()
        };
        check_selective_lookup(
            "SELECT ?n WHERE { VALUES ?s { ex:s1 } ?s ex:p ?n }",
            budget.clone(),
            &[one],
        );
        check_selective_lookup(
            "SELECT ?n WHERE { VALUES ?s { ex:s1 } { ?s ex:p ?n } UNION { ?s ex:p ?n } }",
            budget,
            &[one, one],
        );
    }
}

#[test]
fn checked_scan_matches_residual_filter_and_checks_late_operands() {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    let mut state = 2918_u64;
    for i in 0..2048 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        ttl.push_str(&format!("ex:s{i} ex:p {} .\n", (state >> 32) % 512));
    }
    ttl.push_str(r#"ex:z ex:date "3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date> ."#);
    let budget = QueryBudget {
        max_rows: Some(32),
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        let select = |predicate: &str, expr: &str, budget: &QueryBudget| {
            let q = PreparedQuery::parse(&format!(
                "PREFIX ex: <http://ex/> SELECT ?n ?s WHERE {{ ?s {predicate} ?n FILTER({expr}) }}"
            ))
            .unwrap();
            query_prepared_with_budget_detailed(&g, &q, budget).map(|r| r.rows)
        };
        for expr in ["?n < 3", "509 <= ?n", "?n = 200"] {
            // The extra conjunct keeps the reference on the residual path.
            let residual = format!("({expr}) && true");
            let expected = select("ex:p", &residual, &QueryBudget::unlimited()).unwrap();
            assert!(!expected.is_empty() && expected.len() < 32);
            assert_eq!(select("ex:p", expr, &budget).unwrap(), expected);
            assert_eq!(
                select("ex:p", &residual, &budget).unwrap_err(),
                QueryFailure::Budget(BudgetExceeded::Rows)
            );
        }
        assert_eq!(
            select("ex:p", "?n >= 0", &budget).unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Rows)
        );
        // Even a numeric comparison must check the date on the mixed column.
        assert_eq!(
            select("?p", "?n < 3", &budget).unwrap_err(),
            QueryFailure::Capacity(EvaluationCapacity::TemporalYear)
        );
    }
}

#[test]
fn checked_filter_before_star_fanout_requires_a_complete_match() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:person ex:r true .\n");
    for i in 0..60 {
        ttl.push_str(&format!("ex:person ex:p {i} ; ex:q ex:a{i} .\n"));
    }
    let budget = QueryBudget {
        max_rows: Some(100),
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let q = PreparedQuery::parse(
        "PREFIX ex: <http://ex/> SELECT ?a WHERE {
            ?s ex:p ?n . ?s ex:q ?a . ?s ex:r true FILTER(?n < 1)
        }",
    )
    .unwrap();
    let mut expected: Vec<_> = (0..60).map(|i| format!("<http://ex/a{i}>")).collect();
    expected.sort();
    // The checked literal becomes observable only when all three patterns join.
    let date = r#""3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#;
    for (extra, should_fail) in [
        (String::new(), false),
        (format!("ex:other ex:p {date} ; ex:q ex:a0 ."), false),
        (format!("ex:person ex:p {date} ."), true),
    ] {
        for compressed in [false, true] {
            let g = Graph::load_str(&format!("{ttl}{extra}"), "turtle").unwrap();
            let g = if compressed { g.into_compressed() } else { g };
            if should_fail {
                assert_eq!(
                    query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err(),
                    QueryFailure::Capacity(EvaluationCapacity::TemporalYear)
                );
            } else {
                assert_eq!(checked_column(&g, &q, &budget), expected);
            }
        }
    }
}

#[test]
fn checked_scan_limits_storage_but_checks_operands_past_the_slice() {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..256 {
        ttl.push_str(&format!("ex:s{i} ex:p {i} .\n"));
    }
    let budget = QueryBudget {
        max_rows: Some(16),
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let parse = |form: &str, slice: &str| {
        PreparedQuery::parse(&format!(
            "PREFIX ex: <http://ex/> {form} {{ ?s ex:p ?n FILTER(?n >= 0) }} {slice}"
        ))
        .unwrap()
    };
    let ask = parse("ASK", "");
    let select = |slice| parse("SELECT ?s WHERE", slice);
    for compressed in [false, true] {
        let graph = |data: &str| {
            let g = Graph::load_str(data, "turtle").unwrap();
            if compressed {
                g.into_compressed()
            } else {
                g
            }
        };
        let g = graph(&ttl);
        let mixed = graph(&format!(
            r#"{ttl} ex:z ex:p "3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date> ."#
        ));
        let error = QueryFailure::Capacity(EvaluationCapacity::TemporalYear);
        assert!(sparq_engine::ask_prepared_with_budget(&g, &ask, &budget).unwrap());
        assert_eq!(
            sparq_engine::ask_prepared_with_budget(&mixed, &ask, &budget).unwrap_err(),
            error.to_string()
        );
        let full = query_prepared_with_budget(
            &g,
            &select(""),
            &QueryBudget {
                max_rows: None,
                ..budget.clone()
            },
        )
        .unwrap();
        for (slice, expected) in [
            ("LIMIT 1", &full.rows[..1]),
            ("LIMIT 3 OFFSET 13", &full.rows[13..16]),
            ("LIMIT 0", &full.rows[..0]),
        ] {
            let q = select(slice);
            let mut subjects: Vec<_> = expected
                .iter()
                .map(|row| row[0].as_ref().unwrap().to_string())
                .collect();
            subjects.sort();
            assert_eq!(checked_column(&g, &q, &budget), subjects);
            assert_eq!(
                query_prepared_with_budget_detailed(&mixed, &q, &budget).unwrap_err(),
                error
            );
        }
        // A later projection can itself fail. A checked scan beneath it
        // must not discard bindings before that expression sees them.
        let projection = parse(
            "SELECT (IF(?n = 255, 9223372036854775807 + 1, 0) AS ?v) WHERE",
            "LIMIT 1",
        );
        let strict = QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        };
        assert_eq!(
            query_prepared_with_budget_detailed(&g, &projection, &strict).unwrap_err(),
            QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation)
        );
        let q = select("LIMIT 1 OFFSET 16");
        assert_eq!(
            query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Rows)
        );
    }
}

#[test]
fn capacity_checks_keep_single_source_path_traversal() {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..120 {
        ttl.push_str(&format!("ex:s{i} ex:follows ex:s{} .\n", i + 1));
    }
    let q = PreparedQuery::parse(
        "PREFIX ex: <http://ex/> SELECT ?n WHERE { ex:s118 ex:follows ?s . ?s ex:follows+ ?n }",
    )
    .unwrap();
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        for strict_numeric_capacity in [false, true] {
            let budget = QueryBudget {
                max_rows: Some(32),
                strict_numeric_capacity,
                temporal_year_range: (!strict_numeric_capacity).then_some((1900, 2100)),
                ..QueryBudget::unlimited()
            };
            assert_eq!(checked_column(&g, &q, &budget), ["<http://ex/s120>"]);
        }
    }
}

#[test]
fn checked_star_matches_randomized_nested_loops_and_declines_a_second_key() {
    let mut state = 2918_u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state >> 16
    };
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    let mut expected = Vec::new();
    for s in 0..24 {
        let values = 10 + next() % 6;
        let articles = next() % 5;
        let tags = next() % 4;
        for n in 0..values {
            ttl.push_str(&format!("ex:s{s} ex:p {n} .\n"));
        }
        for a in 0..articles {
            ttl.push_str(&format!("ex:a{a} ex:q ex:s{s} .\n"));
            for n in 0..values {
                if n < 2 {
                    for _ in 0..tags {
                        expected.push(format!("<http://ex/a{a}>"));
                    }
                }
            }
        }
        for t in 0..tags {
            ttl.push_str(&format!("ex:s{s} ex:r {t} .\n"));
        }
    }
    expected.sort();
    assert!(!expected.is_empty());
    let budget = QueryBudget {
        max_rows: Some(expected.len()),
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let parse = |body| {
        PreparedQuery::parse(&format!(
            "PREFIX ex: <http://ex/> SELECT ?a WHERE {{ {body} FILTER(2 > ?n) }}"
        ))
        .unwrap()
    };
    let star = parse("{ ?a ex:q ?s } { ?s ex:r ?t . ?s ex:p ?n }");
    // Both arms have the same subject, but the second shared key cannot
    // match. The date must never be evaluated as a FILTER operand.
    ttl.push_str(r#"ex:z ex:p "3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date> ; ex:r 1 ."#);
    let two_keys = parse("?a ex:p ?n . ?a ex:r ?n");
    for compressed in [false, true] {
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        assert_eq!(checked_column(&g, &star, &budget), expected);
        let residual = checked_column(&g, &two_keys, &QueryBudget::unlimited());
        assert!(!residual.is_empty());
        assert_eq!(checked_column(&g, &two_keys, &budget), residual);
    }
}

const LATE_DATE: &str = r#""3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#;

fn checked_budgets(rows: usize, bytes: usize) -> [QueryBudget; 2] {
    [(Some(rows), None), (None, Some(bytes))].map(|(max_rows, max_bytes)| QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        max_rows,
        max_bytes,
        ..QueryBudget::unlimited()
    })
}

fn checked_graphs(data: &str) -> impl Iterator<Item = Graph> + '_ {
    [false, true].into_iter().map(move |compressed| {
        let g = Graph::load_str(&format!("@prefix ex: <http://ex/> .\n{data}"), "turtle").unwrap();
        if compressed {
            g.into_compressed()
        } else {
            g
        }
    })
}

fn checked_query(body: &str) -> PreparedQuery {
    PreparedQuery::parse(&format!("PREFIX ex: <http://ex/> SELECT {body}")).unwrap()
}

fn assert_late_date(g: &Graph, q: &PreparedQuery, b: &QueryBudget) {
    let error = QueryFailure::Capacity(EvaluationCapacity::TemporalYear);
    assert_eq!(
        query_prepared_with_budget_detailed(g, q, b).unwrap_err(),
        error
    );
    assert_eq!(
        sparq_engine::count_prepared_with_budget(g, q, b).unwrap_err(),
        error.to_string()
    );
    assert_eq!(
        sparq_engine::query_json_prepared_with_budget(g, q, b).unwrap_err(),
        error.to_string()
    );
}

#[test]
fn checked_chain_requires_a_complete_match_before_testing_the_operand() {
    let mut ttl = format!("ex:other ex:p {LATE_DATE} ; ex:q ex:missing .\n");
    for i in 0..60 {
        ttl.push_str(&format!(
            "ex:person ex:p {i} ; ex:q ex:a{i} . ex:a{i} ex:r true .\n"
        ));
    }
    let mut expected: Vec<_> = (0..60).map(|i| format!("<http://ex/a{i}>")).collect();
    expected.sort();
    let q = checked_query("?a WHERE { ?s ex:p ?n . ?s ex:q ?a . ?a ex:r true FILTER(?n < 1) }");
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(100, 1024) {
            assert_eq!(checked_column(&g, &q, &b), expected);
        }
    }
    ttl.push_str("ex:missing ex:r true .");
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(100, 1024) {
            assert_late_date(&g, &q, &b);
        }
    }
}

#[test]
fn checked_star_counts_complete_solutions_toward_the_slice() {
    let mut ttl = String::new();
    for i in 0..500 {
        ttl.push_str(&format!(
            "ex:s{i} ex:score 0,1,2,3 ; ex:article ex:a0,ex:a1,ex:a2,ex:a3 .\n"
        ));
    }
    let q = checked_query("?s ?n ?a WHERE { ?s ex:score ?n . ?s ex:article ?a FILTER(?n >= 0) } LIMIT 100 OFFSET 1000");
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(4100, 50000) {
            assert_eq!(checked_column(&g, &q, &b).len(), 100);
            let rows = query_prepared_with_budget(&g, &q, &b).unwrap().rows;
            assert_eq!(
                rows.iter().collect::<std::collections::HashSet<_>>().len(),
                100
            );
        }
    }
    ttl.push_str(&format!("ex:z ex:score {LATE_DATE} ; ex:article ex:late ."));
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(4100, 50000) {
            assert_late_date(&g, &q, &b);
        }
    }
}

fn integer_scores() -> String {
    (0..256).map(|i| format!("ex:s{i} ex:p {i} .\n")).collect()
}

#[test]
fn checked_subject_projections_keep_the_filter_prefix() {
    let mut ttl = integer_scores();
    for (projection, prefix) in [("STR(?s)", "\"http://ex/s"), ("?s", "<http://ex/s")] {
        let q = checked_query(&format!(
            "({projection} AS ?id) WHERE {{ ?s ex:p ?n FILTER(?n >= 0) }} LIMIT 1"
        ));
        for g in checked_graphs(&ttl) {
            for b in checked_budgets(16, 512) {
                let rows = checked_column(&g, &q, &b);
                assert_eq!(rows.len(), 1);
                assert!(rows[0].starts_with(prefix));
            }
        }
    }
    ttl.push_str(&format!("ex:z ex:p {LATE_DATE} ."));
    for g in checked_graphs(&ttl) {
        let q = checked_query("(STR(?s) AS ?id) WHERE { ?s ex:p ?n FILTER(?n >= 0) } LIMIT 1");
        assert_late_date(&g, &q, &checked_budgets(16, 512)[0]);
        // A different object column is not proven safe by the filter.
        let object =
            checked_query("(STR(?n) AS ?id) WHERE { ?s ex:p ?n FILTER(isIRI(?s)) } LIMIT 1");
        let year_only = QueryBudget {
            temporal_year_range: Some((1900, 2100)),
            ..QueryBudget::unlimited()
        };
        assert_late_date(&g, &object, &year_only);
    }
}

#[test]
fn checked_filtered_counts_do_not_store_passing_rows() {
    let mut ttl = integer_scores();
    let count = checked_query("(COUNT(*) AS ?c) WHERE { ?s ex:p ?n FILTER(?n >= 0) }");
    let plain = checked_query("?s WHERE { ?s ex:p ?n FILTER(?n >= 0) }");
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(16, 128) {
            assert_eq!(
                checked_column(&g, &count, &b),
                [r#""256"^^<http://www.w3.org/2001/XMLSchema#integer>"#]
            );
            assert_eq!(
                sparq_engine::count_prepared_with_budget(&g, &plain, &b).unwrap(),
                256
            );
        }
    }
    ttl.push_str(&format!("ex:z ex:p {LATE_DATE} ."));
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(16, 128) {
            assert_late_date(&g, &count, &b);
            assert_eq!(
                sparq_engine::count_prepared_with_budget(&g, &plain, &b).unwrap_err(),
                QueryFailure::Capacity(EvaluationCapacity::TemporalYear).to_string()
            );
        }
    }
}

#[test]
fn checked_iri_test_keeps_values_lookup_and_checks_unmatched_dates() {
    let mut ttl: String = (0..256)
        .map(|i| format!("ex:s{i} ex:article ex:a{i} .\n"))
        .collect();
    ttl.push_str("ex:s1 ex:article 0 .");
    let q =
        checked_query("?a WHERE { VALUES ?s { ex:s1 } { ?s ex:article ?a FILTER(isIRI(?a)) } }");
    for g in checked_graphs(&ttl) {
        for mut b in checked_budgets(16, 128) {
            assert_eq!(checked_column(&g, &q, &b), ["<http://ex/a1>"]);
            b.temporal_year_range = None;
            b.strict_numeric_capacity = true;
            assert_eq!(checked_column(&g, &q, &b), ["<http://ex/a1>"]);
        }
    }
    ttl.push_str(&format!("ex:z ex:article {LATE_DATE} ."));
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(16, 128) {
            assert_late_date(&g, &q, &b);
        }
    }
}

#[test]
fn checked_chain_matches_randomized_nested_loops_with_duplicates() {
    let mut state = 2918_u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state >> 16
    };
    let mut ttl = String::new();
    let mut expected = Vec::new();
    for i in 0..24 {
        let scores = 10 + next() % 8;
        for n in 0..scores {
            ttl.push_str(&format!("ex:p{i} ex:score {n} .\n"));
        }
        for j in 0..next() % 5 {
            ttl.push_str(&format!("ex:a{i}_{j} ex:author ex:p{i} .\n"));
            let tags = next() % 4;
            for t in 0..tags {
                ttl.push_str(&format!("ex:a{i}_{j} ex:tag {t} .\n"));
                for n in 0..scores {
                    if n < 2 {
                        expected.push(format!("<http://ex/a{i}_{j}>"));
                    }
                }
            }
        }
    }
    expected.sort();
    assert!(!expected.is_empty());
    let q = checked_query(
        "?a WHERE { { ?a ex:tag ?t } { ?p ex:score ?n . ?a ex:author ?p } FILTER(2 > ?n) }",
    );
    for g in checked_graphs(&ttl) {
        for b in checked_budgets(
            expected.len(),
            expected.len() * 4 * std::mem::size_of::<sparq_core::dict::Id>(),
        ) {
            assert_eq!(checked_column(&g, &q, &b), expected);
        }
    }
}
