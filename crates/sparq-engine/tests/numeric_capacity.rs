// Capacity exhaustion must not masquerade as a completed SPARQL answer.
use sparq_core::Graph;
use sparq_engine::QueryBudget;

fn bounded() -> QueryBudget {
    QueryBudget {
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    }
}

fn query(expression: &str) -> String {
    format!("PREFIX xsd:<http://www.w3.org/2001/XMLSchema#> SELECT ({expression} AS ?v) {{}}")
}

#[test]
fn numeric_filter_preserves_temporal_operand_capacity_error() {
    let graph = Graph::load_str(
        r#"<urn:date> <urn:p> "3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date> .
           <urn:decimal> <urn:p> 1.000000000000000001 ."#,
        "turtle",
    )
    .unwrap();
    let years = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let select = "SELECT ?s { ?s <urn:p> ?v FILTER(?v = 1) }";
    let ask = "ASK { ?s <urn:p> ?v FILTER(?v = 1) }";
    let aggregate = "SELECT (COUNT(*) AS ?n) { ?s <urn:p> ?v FILTER(?v = 1) }";
    for g in [&graph, &graph.fork().into_compressed()] {
        assert_eq!(sparq_engine::count(g, select).unwrap(), 0);
        for error in [
            sparq_engine::query_with_budget(g, select, &years).unwrap_err(),
            sparq_engine::query_json_with_budget(g, select, &years).unwrap_err(),
            sparq_engine::ask_with_budget(g, ask, &years).unwrap_err(),
            sparq_engine::count_with_budget(g, select, &years).unwrap_err(),
            sparq_engine::query_with_budget(g, aggregate, &years).unwrap_err(),
        ] {
            assert_eq!(error, "query evaluation capacity exceeded (temporal-year)");
        }
    }
}

#[test]
fn numeric_capacity_survives_expression_error_handling() {
    let graph = Graph::load_str("", "n-triples").unwrap();
    let expressions = [
        "9223372036854775807 + 1",
        "(-9223372036854775807 - 1) - 1",
        "9223372036854775807 * 2",
        "-(xsd:integer(\"-9223372036854775808\"))",
        "ABS(xsd:integer(\"-9223372036854775808\"))",
        "\"170141183460469231731687303715884105727\"^^xsd:decimal + 1.0",
        "\"100000000000000000000\"^^xsd:decimal * \"100000000000000000000\"^^xsd:decimal",
        "\"340282366920938463463374607431768211456000\"^^xsd:integer < 1e0",
        "xsd:integer(\"9223372036854775808\")",
        "xsd:integer(\"9223372036854775808\"^^xsd:double)",
        "xsd:decimal(\"100000000000000000000000000000000000000000000\")",
        "SUBSTR(\"abcd\", 1, \"100000000000000000000000000000000000000000000\"^^xsd:integer)",
        "SUBSTR(\"abcd\", \"-100000000000000000000000000000000000000000000\"^^xsd:integer, \"100000000000000000000000000000000000000000002\"^^xsd:integer)",
    ];
    for expression in expressions {
        for wrapper in [
            expression.to_owned(),
            format!("COALESCE({expression}, 0)"),
            format!("IF(true, {expression}, 0)"),
            format!("({expression}) = 0"),
        ] {
            let q = query(&wrapper);
            let error = sparq_engine::query_with_budget(&graph, &q, &bounded()).unwrap_err();
            assert!(
                error.contains("evaluation capacity exceeded"),
                "{q}: {error}"
            );
        }
    }
    // Prior failed calls do not poison unrelated ordinary or bounded evaluations.
    for expression in [
        "COALESCE(1/0, 7)",
        "COALESCE(xsd:integer(\"invalid\"), 7)",
        "xsd:integer(\"0.0000000000000000000000000000000000000001\"^^xsd:decimal)",
        "ROUND(\"0.99999999999999999999999999999999999999\"^^xsd:decimal)",
        "\"0.0000000000000000000000000000000000000001\"^^xsd:decimal < 1",
        "SECONDS(\"2024-01-01T00:00:00.1234567890123456789012345678901234567890123Z\"^^xsd:dateTime) = 0.0",
        "1 + 2",
        "0.1 + 0.2",
        "1 / 3",
    ] {
        let q = query(expression);
        let ordinary = sparq_engine::query(&graph, &q).unwrap();
        let strict = sparq_engine::query_with_budget(&graph, &q, &bounded()).unwrap();
        assert_eq!(ordinary.rows, strict.rows, "{q}");
        assert!(strict.rows[0][0].is_some(), "{q}");
    }
}

#[test]
fn stored_aggregates_cannot_return_partial_results() {
    for literal in ["\"9223372036854775808\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                    "\"0.1234567890123456789012345678901234567890123\"^^<http://www.w3.org/2001/XMLSchema#decimal>"] {
        for compressed in [false, true] {
            let graph = Graph::load_str(&format!("<http://ex/s> <http://ex/p> {literal} ."), "n-triples").unwrap();
            let graph = if compressed { graph.into_compressed() } else { graph };
            for q in ["SELECT (SUM(?n) AS ?c) {?s ?p ?n}", "SELECT (AVG(?n) AS ?c) {?s ?p ?n}",
                      "SELECT (MIN(?n) AS ?c) {?s ?p ?n}", "SELECT (MAX(?n) AS ?c) {?s ?p ?n}"] {
                let result = sparq_engine::query_with_budget(&graph, q, &bounded());
                assert!(result.is_err(), "{q}: {literal}, compressed={compressed}: {result:?}");
                assert!(result.unwrap_err().contains("evaluation capacity exceeded"));
            }
            for q in ["SELECT ?n {?s ?p ?n}", "SELECT (+?n AS ?v) {?s ?p ?n}",
                      "SELECT (isNumeric(?n) AS ?v) {?s ?p ?n}", "SELECT (sameTerm(+?n, ?n) AS ?v) {?s ?p ?n}"] {
                assert!(sparq_engine::query_with_budget(&graph, q, &bounded()).is_ok(), "{q}");
            }
        }
    }
}

#[test]
fn exact_comparisons_past_i128() {
    let low = "340282366920938463463374607431768211456000";
    let high = "340282366920938463463374607431768211456001";
    for datatype in ["integer", "decimal", "nonNegativeInteger"] {
        let literal = |s: &str| format!("\"{s}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}>");
        let lo = literal(low);
        let hi = literal(high);
        let data = format!("<http://ex/s> <http://ex/p> {hi} .");
        let graph = Graph::load_str(&data, "n-triples").unwrap();
        let compressed = Graph::load_str(&data, "n-triples")
            .unwrap()
            .into_compressed();
        for graph in [&graph, &compressed] {
            for budget in [QueryBudget::unlimited(), bounded()] {
                for (op, expected) in [
                    ("=", false),
                    ("!=", true),
                    ("<", false),
                    ("<=", false),
                    (">", true),
                    (">=", true),
                ] {
                    for (left, right, expect) in [
                        ("?v".to_owned(), lo.clone(), expected),
                        (
                            lo.clone(),
                            "?v".to_owned(),
                            match op {
                                "=" | "!=" => expected,
                                _ => !expected,
                            },
                        ),
                    ] {
                        let expr = format!("{left} {op} {right}");
                        let q = format!("SELECT ?v {{?s ?p ?v FILTER({expr})}}");
                        let result = sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
                        assert_eq!(result.rows.len(), usize::from(expect), "{q}");
                        // VALUES uses local terms; BIND exercises materialised value comparison.
                        let q = format!("SELECT ?b {{VALUES ?v {{{hi}}} BIND(({expr}) AS ?b)}}");
                        let result = sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
                        assert_eq!(
                            result.rows,
                            vec![vec![Some(oxrdf::Literal::from(expect).into())]],
                            "{q}"
                        );
                    }
                }
                // Numeric equality crosses datatype, leading-zero and scale spellings.
                let q = format!("SELECT (\"+0{high}.00\"^^<http://www.w3.org/2001/XMLSchema#decimal> = {hi} AS ?b) {{}}");
                let result = sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
                assert_eq!(
                    result.rows,
                    vec![vec![Some(oxrdf::Literal::from(true).into())]],
                    "{q}"
                );
            }
        }
    }
    let graph = Graph::load_str("", "n-triples").unwrap();
    for budget in [QueryBudget::unlimited(), bounded()] {
        for (a, b) in [
            (
                "\"-340282366920938463463374607431768211456001\"^^xsd:integer",
                "\"-340282366920938463463374607431768211456000.0\"^^xsd:decimal",
            ),
            (
                "\"0.1234567890123456789012345678901234567890\"^^xsd:decimal",
                "\"0.1234567890123456789012345678901234567891\"^^xsd:decimal",
            ),
            (
                "1",
                "\"340282366920938463463374607431768211456000\"^^xsd:integer",
            ),
            (
                "\"17014118346046923173168730371588410572.7\"^^xsd:decimal",
                "\"170141183460469231731687303715884105727\"^^xsd:decimal",
            ),
        ] {
            let q = query(&format!("{a} < {b}"));
            let result = sparq_engine::query_with_budget(&graph, &q, &budget).unwrap();
            assert_eq!(
                result.rows,
                vec![vec![Some(oxrdf::Literal::from(true).into())]],
                "{q}"
            );
        }
        for bad in [
            "\"340282366920938463463374607431768211456000.5\"^^xsd:integer",
            "\" 340282366920938463463374607431768211456000\"^^xsd:decimal",
            "\"340282366920938463463374607431768211456000\"^^xsd:byte",
            "\"340282366920938463463374607431768211456000\"^^xsd:negativeInteger",
        ] {
            for op in ["=", "!=", "<", "<=", ">", ">="] {
                let q = query(&format!("{bad} {op} 1"));
                let result = sparq_engine::query_with_budget(&graph, &q, &budget).unwrap();
                assert_eq!(result.rows, vec![vec![None]], "ill-typed operand: {q}");
            }
        }
    }
}

// Short constants must exercise the numeric scan eligibility decision, rather than
// declining solely because the constant itself exceeds floating precision.
#[test]
fn small_constant_filters_match_bind_for_uncached_exact_values() {
    use std::cmp::Ordering;
    let huge = "340282366920938463463374607431768211456001";
    for datatype in ["integer", "decimal"] {
        // Written fractional zeros can overflow the mantissa while the value
        // still equals a short constant; equality must retain those rows too.
        let seven = if datatype == "decimal" {
            format!("7.{}", "0".repeat(50))
        } else {
            "7".to_owned()
        };
        let values = [
            format!("-{huge}"),
            format!("-{seven}"),
            "0".into(),
            seven,
            huge.into(),
        ];
        let data = values.iter().enumerate().map(|(i, value)| {
            format!("<http://ex/{i}> <http://ex/p> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .\n")
        }).collect::<String>();
        let graph = Graph::load_str(&data, "n-triples").unwrap();
        let compressed = Graph::load_str(&data, "n-triples")
            .unwrap()
            .into_compressed();
        for graph in [&graph, &compressed] {
            for budget in [QueryBudget::unlimited(), bounded()] {
                for (constant, rank) in [
                    ("-7", 1),
                    ("0", 2),
                    ("7", 3),
                    ("-7.0", 1),
                    ("0.0", 2),
                    ("7.0", 3),
                ] {
                    for op in ["<", "<=", ">", ">=", "=", "!="] {
                        for reversed in [false, true] {
                            let expr = if reversed {
                                format!("{constant} {op} ?v")
                            } else {
                                format!("?v {op} {constant}")
                            };
                            let expected: Vec<_> = values
                                .iter()
                                .enumerate()
                                .filter_map(|(i, value)| {
                                    let order = if reversed { rank.cmp(&i) } else { i.cmp(&rank) };
                                    let pass = match op {
                                        "<" => order == Ordering::Less,
                                        "<=" => order != Ordering::Greater,
                                        ">" => order == Ordering::Greater,
                                        ">=" => order != Ordering::Less,
                                        "=" => order == Ordering::Equal,
                                        "!=" => order != Ordering::Equal,
                                        _ => unreachable!(),
                                    };
                                    pass.then(|| {
                                        vec![Some(
                                            oxrdf::Literal::new_typed_literal(
                                                value.clone(),
                                                oxrdf::NamedNode::new_unchecked(format!(
                                                    "http://www.w3.org/2001/XMLSchema#{datatype}"
                                                )),
                                            )
                                            .into(),
                                        )]
                                    })
                                })
                                .collect();
                            let q = format!(
                                "SELECT ?v {{?s <http://ex/p> ?v FILTER({expr})}} ORDER BY ?v"
                            );
                            let bind = format!("SELECT ?v {{?s <http://ex/p> ?v BIND(({expr}) AS ?b) FILTER(?b)}} ORDER BY ?v");
                            let result =
                                sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
                            let oracle =
                                sparq_engine::query_with_budget(graph, &bind, &budget).unwrap();
                            assert_eq!(oracle.rows, expected, "BIND oracle: {bind}");
                            assert_eq!(result.rows, expected, "{datatype}: {q}");
                            // COUNT and streaming have independent cache-only scan shortcuts.
                            let q = format!("SELECT ?v {{?s <http://ex/p> ?v FILTER({expr})}}");
                            assert_eq!(
                                sparq_engine::count_with_budget(graph, &q, &budget).unwrap(),
                                expected.len(),
                                "COUNT: {q}"
                            );
                            let mut json = String::new();
                            sparq_engine::query_json_stream_with_budget(
                                graph,
                                &q,
                                &budget,
                                |chunk| {
                                    json.push_str(&chunk);
                                    std::ops::ControlFlow::Continue(())
                                },
                            )
                            .unwrap();
                            let json: serde_json::Value = serde_json::from_str(&json).unwrap();
                            let mut actual: Vec<_> = json["results"]["bindings"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|row| {
                                    (
                                        row["v"]["value"].as_str().unwrap().to_owned(),
                                        row["v"]["datatype"].as_str().unwrap().to_owned(),
                                    )
                                })
                                .collect();
                            let mut expected: Vec<_> = expected
                                .iter()
                                .map(|row| match row[0].as_ref().unwrap() {
                                    oxrdf::Term::Literal(l) => {
                                        (l.value().to_owned(), l.datatype().as_str().to_owned())
                                    }
                                    _ => unreachable!(),
                                })
                                .collect();
                            actual.sort();
                            expected.sort();
                            assert_eq!(actual, expected, "stream: {q}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn small_constant_filters_see_uncached_values_after_dictionary_growth() {
    let mut parent = Graph::load_str("<http://ex/s> <http://ex/p> 7 .", "turtle").unwrap();
    let q = "SELECT ?v {?s <http://ex/p> ?v FILTER(?v > 7)}";
    assert!(sparq_engine::query(&parent, q).unwrap().rows.is_empty());
    let snapshot = parent.fork();
    let value = oxrdf::Literal::new_typed_literal(
        "340282366920938463463374607431768211456001",
        oxrdf::vocab::xsd::INTEGER,
    );
    parent
        .insert_triple(
            oxrdf::NamedNode::new_unchecked("http://ex/big"),
            oxrdf::NamedNode::new_unchecked("http://ex/p"),
            value.clone(),
        )
        .unwrap();
    assert_eq!(
        sparq_engine::query(&parent, q).unwrap().rows,
        vec![vec![Some(value.into())]]
    );
    assert!(sparq_engine::query(&snapshot, q).unwrap().rows.is_empty());
}

#[test]
fn uncached_exact_values_after_update_transaction_and_fork_match_bind() {
    let huge = "340282366920938463463374607431768211456001";
    for compressed in [false, true] {
        let paths = ["update", "fork"].into_iter();
        #[cfg(feature = "txn")]
        let paths = paths.chain(["transaction"]);
        for path in paths {
            let mut graph = Graph::load_str("<urn:s> <urn:p> 7 .", "turtle").unwrap();
            if compressed {
                graph = graph.into_compressed();
            }
            assert!(!graph.has_high_precision_decimal());
            let before = graph.snapshot();
            let insert = format!(
                "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> INSERT DATA {{
                    <urn:pos> <urn:p> \"{huge}\"^^xsd:integer .
                    <urn:neg> <urn:p> \"-{huge}.5\"^^xsd:decimal .
                }}"
            );
            match path {
                "update" => {
                    sparq_engine::update_in_place_atomic(&mut graph, &insert).unwrap();
                }
                #[cfg(feature = "txn")]
                "transaction" => {
                    let manager = sparq_engine::txn::TransactionManager::new(graph);
                    let mut txn = manager.begin_write();
                    txn.update(&insert).unwrap();
                    txn.commit().unwrap();
                    graph = manager.into_inner();
                }
                "fork" => {
                    graph = graph.fork();
                    let triples = [
                        ("urn:pos", huge.to_owned(), oxrdf::vocab::xsd::INTEGER),
                        ("urn:neg", format!("-{huge}.5"), oxrdf::vocab::xsd::DECIMAL),
                    ]
                    .map(|(subject, value, datatype)| {
                        [
                            oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(subject)),
                            oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:p")),
                            oxrdf::Term::Literal(oxrdf::Literal::new_typed_literal(
                                value, datatype,
                            )),
                        ]
                    });
                    graph.apply_delta(&triples, &[]).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(!before.has_high_precision_decimal());
            assert_eq!(before.len(), 1);
            for expr in ["?v > 7", "7 < ?v", "?v < 0", "0 > ?v"] {
                for budget in [QueryBudget::unlimited(), bounded()] {
                    let filter = format!("SELECT ?v {{ ?s <urn:p> ?v FILTER({expr}) }}");
                    let bind =
                        format!("SELECT ?v {{ ?s <urn:p> ?v BIND({expr} AS ?ok) FILTER(?ok) }}");
                    let actual = sparq_engine::query_with_budget(&graph, &filter, &budget).unwrap();
                    let exact = sparq_engine::query_with_budget(&graph, &bind, &budget).unwrap();
                    assert_eq!(actual.rows.len(), 1, "{path}: {expr}");
                    assert_eq!(actual.rows, exact.rows, "{path}: {expr}");
                }
            }
            assert!(
                graph.has_high_precision_decimal(),
                "{path}, compressed={compressed}"
            );
        }
    }
}

#[test]
fn order_by_past_i128_is_exact_in_both_sort_paths() {
    let mut ordered: Vec<String> = [
        "-340282366920938463463374607431768211456001",
        "-340282366920938463463374607431768211456000",
        "-0.00000000000000000000000000000000000000001",
        "0",
        "0.00000000000000000000000000000000000000001",
        "340282366920938463463374607431768211456000",
        "340282366920938463463374607431768211456001",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let low_infinite_image = format!("{}0", "8".repeat(399));
    let high_infinite_image = format!("{}1", "8".repeat(399));
    ordered.insert(0, format!("-{low_infinite_image}"));
    ordered.insert(0, format!("-{high_infinite_image}"));
    ordered.extend([low_infinite_image, high_infinite_image]);
    let data = ordered
        .iter()
        .rev()
        .enumerate()
        .map(|(i, v)| {
            format!(
        "<http://ex/{i}> <http://ex/p> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n"
    )
        })
        .collect::<String>();
    let graph = Graph::load_str(&data, "n-triples").unwrap();
    let compressed = Graph::load_str(&data, "n-triples")
        .unwrap()
        .into_compressed();
    for graph in [&graph, &compressed] {
        for budget in [QueryBudget::unlimited(), bounded()] {
            for key in ["?v", "COALESCE(?v)"] {
                for desc in [false, true] {
                    let order = if desc {
                        format!("DESC({key})")
                    } else {
                        key.to_string()
                    };
                    let q = format!("SELECT ?v {{?s ?p ?v}} ORDER BY {order}");
                    let result = sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
                    let actual: Vec<_> = result
                        .rows
                        .iter()
                        .map(|row| match row[0].as_ref().unwrap() {
                            oxrdf::Term::Literal(l) => l.value(),
                            other => panic!("expected literal: {other}"),
                        })
                        .collect();
                    let mut expected: Vec<_> = ordered.iter().map(String::as_str).collect();
                    if desc {
                        expected.reverse();
                    }
                    assert_eq!(actual, expected, "{q}");
                }
            }
        }
    }
}

#[test]
fn strict_mixed_comparisons_keep_capacity_failures() {
    for exact in [
        "\"9223372036854775808\"^^xsd:integer",
        "\"340282366920938463463374607431768211456000\"^^xsd:integer",
        "\"340282366920938463463374607431768211456000.1\"^^xsd:decimal",
    ] {
        let graph = Graph::load_str(
            &format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> <http://ex/s> <http://ex/p> {exact} ."),
            "turtle",
        ).unwrap();
        for other in [
            "\"text\"",
            "<http://ex/iri>",
            "true",
            "1e0",
            "\"NaN\"^^xsd:double",
        ] {
            for op in ["=", "!=", "<", "<=", ">", ">="] {
                for expression in [
                    format!("{exact} {op} {other}"),
                    format!("{other} {op} {exact}"),
                ] {
                    for expression in [expression.clone(), format!("COALESCE({expression}, false)")]
                    {
                        for scalar in [expression.clone(), format!("MAX({expression})")] {
                            let q = query(&scalar);
                            let error = sparq_engine::query_with_budget(&graph, &q, &bounded())
                                .unwrap_err();
                            assert!(error.contains("numeric-representation"), "{q}: {error}");
                        }
                        let filter = expression.replace(exact, "?v");
                        let q = format!("PREFIX xsd:<http://www.w3.org/2001/XMLSchema#> ASK {{?s ?p ?v FILTER({filter})}}");
                        let error =
                            sparq_engine::ask_with_budget(&graph, &q, &bounded()).unwrap_err();
                        assert!(error.contains("numeric-representation"), "{q}: {error}");
                    }
                }
            }
        }
    }
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_threshold_cannot_hide_numeric_capacity() {
    let mut data = String::new();
    for i in 0..50_010 {
        data.push_str(&format!("<http://ex/{i}> <http://ex/p> {i} .\n"));
    }
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let q = "SELECT ?s (COALESCE(9223372036854775807 + ?n, 0) AS ?v) {?s ?p ?n}";
    let error = sparq_engine::query_with_budget(&graph, q, &bounded()).unwrap_err();
    assert!(error.contains("numeric-representation"), "{error}");
    assert_eq!(sparq_engine::query(&graph, q).unwrap().rows.len(), 50_010);
}

#[cfg(feature = "result-cache")]
#[test]
fn result_cache_keys_on_semantic_capacity_limits() {
    let graph = Graph::load_str("", "n-triples").unwrap();
    let prepared = sparq_engine::PreparedQuery::parse(&query("9223372036854775807 + 1")).unwrap();
    let cache = sparq_engine::ResultCache::new(4);
    cache
        .get_or_eval(&graph, prepared.query(), 0, &QueryBudget::unlimited())
        .unwrap();
    assert!(cache
        .get_or_eval(&graph, prepared.query(), 0, &bounded())
        .is_err());
    let years = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let dated = sparq_engine::PreparedQuery::parse(
        "PREFIX xsd:<http://www.w3.org/2001/XMLSchema#> SELECT (YEAR(\"3000-01-01T00:00:00Z\"^^xsd:dateTime) AS ?v) {}",
    )
    .unwrap();
    cache
        .get_or_eval(&graph, dated.query(), 0, &QueryBudget::unlimited())
        .unwrap();
    assert!(cache.get_or_eval(&graph, dated.query(), 0, &years).is_err());
}

const PREFIXES: &str = "PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

#[test]
fn second_filter_checks_year_before_limit_and_ask() {
    use std::fmt::Write;
    let mut data = String::from("@prefix : <urn:> .\n");
    for i in 0..50 {
        writeln!(data, ":x{i} :year 9999 .").unwrap();
    }
    // Cross the capped evaluator's block boundary. Sorting on the inner
    // comparison would move every failing year past the first block.
    for i in 0..1500 {
        writeln!(data, ":s{i} :year 2024 .").unwrap();
    }
    data.push_str(":s3 :amount 1.000000000000000001 .");
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let years = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    let body = r#"{
        { ?s :year ?v FILTER(?v > 0) }
        FILTER(STRDT(CONCAT(STR(?v), "-01-01"), xsd:date) < "2030-01-01"^^xsd:date)
    }"#;
    let select = format!("{PREFIXES}SELECT ?s {body} LIMIT 1");
    let ask = format!("{PREFIXES}ASK {body}");
    for g in [&graph, &graph.fork().into_compressed()] {
        for error in [
            sparq_engine::query_with_budget(g, &select, &years).unwrap_err(),
            sparq_engine::query_json_with_budget(g, &select, &years).unwrap_err(),
            sparq_engine::count_with_budget(g, &select, &years).unwrap_err(),
            sparq_engine::ask_with_budget(g, &ask, &years).unwrap_err(),
        ] {
            assert_eq!(error, "query evaluation capacity exceeded (temporal-year)");
        }
    }
}

fn one_match(
    g: &Graph,
    limits: &QueryBudget,
    projection: &str,
    body: &str,
    slice: &str,
) -> Vec<Option<oxrdf::Term>> {
    let q = format!("{PREFIXES}SELECT {projection} {{ {body} }} {slice}");
    let mut rows = sparq_engine::query_with_budget(g, &q, limits).unwrap().rows;
    assert_eq!(rows.len(), 1, "{q}");
    assert_eq!(
        sparq_engine::count_with_budget(g, &q, limits).unwrap(),
        1,
        "{q}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&sparq_engine::query_json_with_budget(g, &q, limits).unwrap())
            .unwrap();
    assert_eq!(
        json["results"]["bindings"].as_array().unwrap().len(),
        1,
        "{q}"
    );
    let ask = format!("{PREFIXES}ASK {{ {body} }}");
    assert!(
        sparq_engine::ask_with_budget(g, &ask, limits).unwrap(),
        "{ask}"
    );
    rows.pop().unwrap()
}

#[test]
fn working_set_limits_keep_bounded_scans_joins_and_captures() {
    use std::fmt::Write;
    let mut data = String::from("@prefix : <urn:> .\n");
    for i in 0..5000 {
        writeln!(data, ":s{i} :amount {i}.25 .").unwrap();
    }
    for i in 0..300 {
        writeln!(data, ":s{i} :listed true .").unwrap();
    }
    data.push_str(":watch :target 1.25 .");
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let expected = Some(oxrdf::NamedNode::new("urn:s123").unwrap().into());
    for g in [&graph, &graph.fork().into_compressed()] {
        for (max_rows, max_bytes) in [(Some(100), None), (None, Some(1024))] {
            let limits = QueryBudget {
                max_rows,
                max_bytes,
                ..QueryBudget::unlimited()
            };
            let cast = "{ ?s :amount ?v FILTER(?v > 0) } BIND(xsd:decimal(?v) AS ?k)";
            let row = one_match(g, &limits, "?s ?k", cast, "LIMIT 1");
            let Some(oxrdf::Term::NamedNode(subject)) = &row[0] else {
                panic!("missing subject")
            };
            let amount = format!("{}.25", subject.as_str().strip_prefix("urn:s").unwrap());
            assert_eq!(
                row[1],
                Some(oxrdf::Literal::new_typed_literal(amount, oxrdf::vocab::xsd::DECIMAL).into())
            );

            let nested = "{ ?s :amount ?v FILTER(xsd:decimal(?v) > 0) } FILTER(?v = 123.25)";
            assert_eq!(
                one_match(g, &limits, "?s", nested, ""),
                std::slice::from_ref(&expected)
            );
            for inner in [
                "{ SELECT (COUNT(*) AS ?n) { ?s :amount ?v } } FILTER(?n > 0)",
                "?s :amount ?v FILTER(?v < 10)",
            ] {
                let body = format!(":watch :target ?v FILTER EXISTS {{ {inner} }}");
                let row = one_match(g, &limits, "?v", &body, "");
                assert_eq!(
                    row[0],
                    Some(
                        oxrdf::Literal::new_typed_literal("1.25", oxrdf::vocab::xsd::DECIMAL)
                            .into()
                    )
                );
            }
            let years = QueryBudget {
                temporal_year_range: Some((1900, 2100)),
                ..limits.clone()
            };
            let strict = QueryBudget {
                strict_numeric_capacity: true,
                ..limits
            };
            for budget in [&years, &strict] {
                let row = one_match(
                    g,
                    budget,
                    "?s ?k",
                    "?s :amount ?v BIND(STR(?s) AS ?k)",
                    "LIMIT 1",
                );
                assert!(row[1].is_some());
            }
            for body in [
                "?s :amount ?v FILTER(?v = 123.25)",
                "?s :amount ?v ; :listed true FILTER(?v = 123.25)",
                "{ ?s :amount ?v FILTER(isNumeric(?v)) } FILTER(?v = 123.25)",
            ] {
                for slice in ["", "LIMIT 1"] {
                    assert_eq!(
                        one_match(g, &years, "?s", body, slice),
                        std::slice::from_ref(&expected)
                    );
                }
                let agg = format!("{PREFIXES}SELECT (COUNT(*) AS ?n) {{ {body} }}");
                let result = sparq_engine::query_with_budget(g, &agg, &years).unwrap();
                assert_eq!(result.rows, [vec![Some(oxrdf::Literal::from(1).into())]]);
            }
        }
    }
}
