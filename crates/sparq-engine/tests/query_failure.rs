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

fn caps(rows: usize, bytes: usize) -> [QueryBudget; 2] {
    [(Some(rows), None), (None, Some(bytes))].map(|(max_rows, max_bytes)| QueryBudget {
        max_rows,
        max_bytes,
        ..QueryBudget::unlimited()
    })
}

fn checked_modes(b: QueryBudget) -> [QueryBudget; 2] {
    [
        QueryBudget {
            temporal_year_range: Some((1900, 2100)),
            ..b.clone()
        },
        QueryBudget {
            strict_numeric_capacity: true,
            ..b
        },
    ]
}

fn graphs(data: &str) -> impl Iterator<Item = Graph> + '_ {
    [false, true].into_iter().map(move |compressed| {
        let g = Graph::load_str(&format!("@prefix ex: <http://ex/> .\n{data}"), "turtle").unwrap();
        if compressed {
            g.into_compressed()
        } else {
            g
        }
    })
}

fn select(body: &str) -> PreparedQuery {
    PreparedQuery::parse(&format!("PREFIX ex: <http://ex/> SELECT {body}")).unwrap()
}

fn assert_failure(g: &Graph, q: &PreparedQuery, b: &QueryBudget, error: QueryFailure) {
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
fn grouped_slice_charges_the_whole_join_before_truncation() {
    let mut data = String::new();
    for s in 0..4 {
        data.push_str(&format!("ex:s{s} ex:featured true .\n"));
        for a in 0..10 {
            data.push_str(&format!("ex:s{s} ex:article ex:a{s}_{a} .\n"));
        }
    }
    let q = select(
        "?s ?a WHERE {
        ?s ex:featured true . { ?s ex:article ?a FILTER(isIRI(?a)) }
    } LIMIT 4",
    );
    for g in graphs(&data) {
        for b in caps(16, 128) {
            let cause = if b.max_rows.is_some() {
                BudgetExceeded::Rows
            } else {
                BudgetExceeded::Bytes
            };
            for checked in checked_modes(b) {
                assert_failure(&g, &q, &checked, QueryFailure::Budget(cause));
            }
        }
    }
}

#[test]
fn grouped_slice_preserves_late_projection_failures() {
    let mut data = String::from("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    for i in 0..10 {
        let (score, year) = if i == 9 { (i64::MAX, 3000) } else { (i, 2020) };
        data.push_str(&format!(
            "ex:s{i} ex:featured true ; ex:score {score} ; ex:date \"{year}-01-01\"^^xsd:date .\n"
        ));
    }
    let [year, numeric] = checked_modes(QueryBudget::unlimited());
    let sum = select(
        "(?n + 1 AS ?v) WHERE {
        ?s ex:featured true . { ?s ex:score ?n FILTER(?n >= 0) }
    } LIMIT 1",
    );
    let date = select(
        "(STR(?d) AS ?v) WHERE {
        ?s ex:featured true . { ?s ex:date ?d FILTER(isIRI(?s)) }
    } LIMIT 1",
    );
    for g in graphs(&data) {
        assert_failure(
            &g,
            &sum,
            &numeric,
            QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation),
        );
        assert_failure(
            &g,
            &date,
            &year,
            QueryFailure::Capacity(EvaluationCapacity::TemporalYear),
        );
    }
}

fn scores() -> String {
    (0..256)
        .map(|n| format!("ex:s{n} ex:score {n} .\n"))
        .collect()
}

#[test]
fn checked_aliases_and_stacked_projections_keep_the_scan_prefix() {
    for g in graphs(&scores()) {
        for projection in [
            "(?n AS ?id)",
            "(STR(?n) AS ?id)",
            "(STR(?s) AS ?id) (?s AS ?person)",
        ] {
            let q = select(&format!(
                "{projection} WHERE {{ ?s ex:score ?n FILTER(?n >= 0) }} LIMIT 1"
            ));
            let [year, _] = checked_modes(QueryBudget::unlimited());
            let expected = query_prepared_with_budget_detailed(&g, &q, &year).unwrap();
            assert_eq!(expected.len(), 1);
            assert!(expected.rows[0].iter().all(Option::is_some));
            for b in caps(16, 512) {
                let [checked, _] = checked_modes(b);
                assert_eq!(
                    query_prepared_with_budget_detailed(&g, &q, &checked)
                        .unwrap()
                        .rows,
                    expected.rows
                );
                checked_column(&g, &q, &checked);
            }
        }
    }
}

#[test]
fn nested_range_preserves_both_count_pushdowns() {
    let group = "{ { ?s ex:score ?n FILTER(?n >= 0) } FILTER(?n < 100) }";
    let aggregate = select(&format!("(COUNT(*) AS ?c) WHERE {group}"));
    let rows = select(&format!("?s WHERE {group}"));
    for g in graphs(&scores()) {
        for b in caps(16, 128) {
            let [year, _] = checked_modes(b);
            assert_eq!(
                checked_column(&g, &aggregate, &year),
                [oxrdf::Literal::from(100).to_string()]
            );
            assert_eq!(
                sparq_engine::count_prepared_with_budget(&g, &rows, &year).unwrap(),
                100
            );
        }
    }
}

#[test]
fn selective_sibling_and_values_keep_their_checked_lookups() {
    let mut data = String::from("ex:s1 ex:featured true .\n");
    for i in 0..256 {
        data.push_str(&format!("ex:s{i} ex:article ex:a{i} .\n"));
    }
    for g in graphs(&data) {
        for body in [
            "{ ?s ex:article ?a FILTER(isIRI(?a)) } ?s ex:featured true",
            "VALUES ?s { ex:s1 } { ?s ex:article ?a FILTER(!isLiteral(?a)) }",
            r#"VALUES ?s { ex:s1 } { ?s ex:article ?a FILTER(STRSTARTS(STR(?a), "http://ex/")) }"#,
        ] {
            let q = select(&format!("?a WHERE {{ {body} }}"));
            for b in caps(16, 128).into_iter().flat_map(checked_modes) {
                assert_eq!(checked_column(&g, &q, &b), ["<http://ex/a1>"]);
            }
        }
    }
}

#[test]
fn two_shared_variables_preserve_the_selective_filter() {
    let mut data = String::new();
    let mut expected = Vec::new();
    for n in 0..60 {
        data.push_str(&format!(
            "ex:s ex:score {n} ; ex:approved {n} ; ex:article ex:a{n} .\n"
        ));
        expected.push(format!("<http://ex/a{n}>"));
    }
    expected.sort();
    let q = select(
        "?a WHERE {
        ?s ex:score ?n . ?s ex:approved ?n . ?s ex:article ?a FILTER(?n < 1)
    }",
    );
    for g in graphs(&data) {
        for b in caps(100, 1024) {
            let [year, _] = checked_modes(b);
            assert_eq!(checked_column(&g, &q, &year), expected);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_singleton_comparison_keeps_the_selective_plan() {
    let mut data =
        String::from("ex:s ex:award ex:first . ex:first ex:points 20 . ex:gold ex:minimum 10 .\n");
    let mut expected = Vec::new();
    for n in 0..60 {
        data.push_str(&format!("ex:s ex:score {n} .\n"));
        expected.push(oxrdf::Literal::from(n).to_string());
    }
    expected.sort();
    for i in 0..20 {
        data.push_str(&format!("ex:a{i} ex:points 0, 1, 2, 3, 4 .\n"));
        for j in 0..5 {
            data.push_str(&format!("ex:p{j} ex:award ex:a{i} .\n"));
        }
    }
    let q = select(
        "?x ?p ?a ?t ?medal WHERE {
        ?p ex:score ?x . ?p ex:award ?a . ?a ex:points ?t .
        ?medal ex:minimum ?z FILTER(?t > ?z)
    }",
    );
    for g in graphs(&data) {
        for b in caps(150, 1600) {
            assert_eq!(checked_column(&g, &q, &b), expected);
        }
    }
}
