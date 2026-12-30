mod closed_native;
#[path = "support/fixture.rs"]
mod fixtures;
mod support;
use closed_native::Workspace;
use fixtures::FixtureEncoder;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    codegen::generate_operator_fixture as generate,
    interp::{Cell, CredentialCells, ResultValue},
    lower::lower,
    plan::Operator,
    plan_closed::{ClosedOperator, Predicate},
    witness::prover_toml,
};
fn evaluate(
    plan: &sparq_zk_query::plan::Plan,
    data: &[CredentialCells],
    encoder: &impl sparq_zk_query::interp::EncodeTerm,
) -> Result<sparq_zk_query::interp::Trace, sparq_zk_query::Error> {
    sparq_zk_query::credential_graphs::evaluate_cells_for_request(plan, data, encoder, [7; 32])
}
const B: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 4,
    rows_per_table: 4,
};
const QUERIES: &[&str] = &[
    "SELECT ?s ?y WHERE {?s <urn:p> ?x OPTIONAL {?s <urn:p> ?y FILTER(?y > ?x)}}",
    "SELECT ?s WHERE {?s <urn:p> ?x MINUS {VALUES ?x {1}}}",
    "SELECT ?s WHERE {?s <urn:p> ?x MINUS {VALUES ?z {1}}}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER EXISTS {FILTER(?x = 1)}}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER NOT EXISTS {?s <urn:p> ?y FILTER(?y > 1)}}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER EXISTS {?s <urn:p> ?m MINUS {?s <urn:q> ?m}}}",
    "SELECT ?s WHERE {{SELECT DISTINCT ?s WHERE {?s <urn:p> ?x}} ?s <urn:p> ?y}",
    "SELECT ?x ?y WHERE {{VALUES ?x {1 UNDEF}} UNION {VALUES ?x {2}} BIND(?x AS ?y)}",
    "SELECT ?x WHERE {VALUES ?x {1 2} FILTER(EXISTS {FILTER(?x = 1)} || ?x = 2)}",
    "SELECT ?s WHERE {?s <urn:p> ?x FILTER EXISTS {FILTER NOT EXISTS {?s <urn:q> ?y}}}",
];
#[test]
fn closed_shapes_are_canonical_and_inputs_topological() {
    for query in QUERIES {
        let p = lower(query, B).unwrap();
        for (i, n) in p.nodes().iter().enumerate() {
            for id in n.operator.inputs() {
                assert!((id as usize) < i);
            }
        }
        assert_eq!(generate(&p).unwrap(), generate(&p).unwrap());
        assert_eq!(p.hash(), lower(query, B).unwrap().hash());
    }
    let a = lower("SELECT ?x WHERE {{VALUES ?x {1}} UNION {VALUES ?x {2}}}", B).unwrap();
    let b = lower("SELECT ?y WHERE {{VALUES ?y {8}} UNION {VALUES ?y {9}}}", B).unwrap();
    let c = lower("SELECT ?x WHERE {VALUES ?x {1 2}}", B).unwrap();
    assert_eq!(a.hash(), b.hash());
    assert_ne!(a.hash(), c.hash());
}
#[test]
fn seeded_closed_interpreter_agrees_with_engine() {
    for seed in [0, 1, 7, 41, 893, 1201] {
        let (rdf, data, _) = fixtures::generated_dataset(seed);
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 8,
        };
        for query in QUERIES {
            let plan = lower(query, bounds).unwrap();
            let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
            fixtures::assert_engine(query, &rdf, &trace.result);
        }
    }
}
#[test]
fn optional_errors_preserve_left_and_minus_observes_dynamic_domains() {
    let query =
        "SELECT ?x ?y WHERE {VALUES ?x {1 2} OPTIONAL {VALUES ?y {3} FILTER(?missing > ?x)}}";
    let p = lower(query, B).unwrap();
    let trace = evaluate(&p, &[], &FixtureEncoder).unwrap();
    if let ResultValue::Select { rows, .. } = trace.result {
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| !r[1].bound));
    } else {
        panic!("SELECT");
    }
    let p = lower(
        "SELECT ?x WHERE {VALUES ?x {1 UNDEF} MINUS {VALUES ?x {UNDEF}}}",
        B,
    )
    .unwrap();
    let trace = evaluate(&p, &[], &FixtureEncoder).unwrap();
    if let ResultValue::Select { rows, .. } = trace.result {
        assert_eq!(rows.len(), 2);
    } else {
        panic!("SELECT");
    }
}
#[test]
fn correlated_exists_sizes_captures_and_optional_from_public_rows() {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 16,
        rows_per_table: 16,
    };
    let rdf = "<urn:g> <urn:p> <urn:issuer> .";
    let (data, _) = fixtures::dataset(rdf);
    for (values, count) in [
        ("<urn:other>", 1),
        ("<urn:issuer> UNDEF <urn:issuer> <urn:other>", 4),
    ] {
        let query = format!(
            "SELECT ?i {{ VALUES ?i {{ {values} }} FILTER EXISTS {{
                OPTIONAL {{ ?g <urn:p> ?issuer FILTER(?i = ?issuer) }}
                FILTER(?g = <urn:g>)
            }} }}"
        );
        let plan = lower(&query, bounds).unwrap();
        let bucket = |rows_per_table| {
            Bounds {
                rows_per_table,
                ..bounds
            }
            .capacity()
            .unwrap()
            .rows_per_table
        };
        let slots = bucket(count);
        let mut captures = vec![];
        let mut joins = 0;
        for node in plan.nodes() {
            match node.operator {
                Operator::Closed(ClosedOperator::Capture { input, row, .. }) => {
                    assert_eq!(plan.nodes()[input as usize].output.capacity, slots);
                    captures.push(row);
                }
                Operator::Closed(ClosedOperator::LeftJoin {
                    left,
                    right,
                    ref condition,
                    context,
                }) => {
                    joins += 1;
                    assert_eq!(plan.nodes()[left as usize].output.capacity, bucket(1));
                    assert!(condition.is_none());
                    let right = &plan.nodes()[right as usize];
                    assert_eq!(right.output.capacity, bounds.rows_per_table);
                    assert!(matches!(
                        right.operator,
                        Operator::Closed(ClosedOperator::Filter {
                            predicate: Predicate::Expression(_),
                            context: Some(capture),
                            ..
                        }) if Some(capture) == context
                    ));
                }
                _ => {}
            }
        }
        assert_eq!(captures, (0..slots).collect::<Vec<_>>());
        assert_eq!(joins, slots);
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        fixtures::assert_engine(&query, rdf, &trace.result);
    }
}

#[test]
fn correlated_optional_error_keeps_only_the_live_unit() {
    let rdf = "<urn:g> <urn:p> <urn:issuer> .";
    let (data, _) = fixtures::dataset(rdf);
    let query = "ASK { VALUES ?i { UNDEF } FILTER EXISTS {
        OPTIONAL { ?s <urn:p> ?o FILTER(?o = ?i) }
    } }";
    let plan = lower(query, B).unwrap();
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    fixtures::assert_engine(query, rdf, &trace.result);

    let mut joins = plan
        .nodes()
        .iter()
        .zip(&trace.tables)
        .filter_map(|(node, table)| {
            matches!(
                node.operator,
                Operator::Closed(ClosedOperator::LeftJoin { .. })
            )
            .then_some(&table.rows)
        });
    // The comparison errors, so the live unit survives with both columns unbound.
    assert_eq!(joins.next().unwrap(), &[vec![Cell::default(); 2]]);
    assert!(joins.next().unwrap().is_empty());
    assert!(joins.next().is_none());
}

#[test]
fn exists_with_values_shares_a_scan_only_when_the_full_table_fits() {
    use sparq_zk_query::interp::EncodeTerm;

    let rdf = "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .\n<urn:c> <urn:p> <urn:z> .";
    let (mut data, _) = fixtures::dataset(rdf);
    // Only one result matches the bound value. A full scan would overflow
    // the smaller request, even though substitution fits.
    let query = "SELECT ?i { VALUES ?i { <urn:x> <urn:other> } FILTER EXISTS { ?s <urn:p> ?i } }";
    let partial = query.replace("<urn:other>", "UNDEF");
    for (query, rows_per_table, shared) in
        [(query, 2, false), (query, 4, true), (&partial, 4, true)]
    {
        let bounds = Bounds {
            credentials: 1,
            rows_per_table,
            ..B
        };
        let plan = lower(query, bounds).unwrap();
        assert_eq!(
            plan.nodes().iter().any(|n| matches!(
                n.operator,
                Operator::Closed(ClosedOperator::Filter {
                    predicate: Predicate::SemiJoin(_),
                    ..
                })
            )),
            shared
        );
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, rdf, &trace.result);
    }

    // Each credential fits individually, but a scan of their merge does not.
    let quads = data[0].quads.split_off(2);
    data.push(CredentialCells::supplied(quads));
    let bounds = Bounds {
        credentials: 2,
        quads_per_credential: 2,
        rows_per_table: 2,
    };
    let plan = lower(query, bounds).unwrap();
    assert!(plan.nodes().iter().any(|node| matches!(
        node.operator,
        Operator::Closed(ClosedOperator::Capture { .. })
    )));
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    fixtures::assert_engine(query, rdf, &trace.result);
    let ResultValue::Select { rows, .. } = trace.result else {
        panic!("SELECT");
    };
    let x = FixtureEncoder.encode(&fixtures::iri("urn:x")).unwrap();
    assert_eq!(rows, [vec![x]]);
}

#[test]
fn optional_exists_checks_each_merge_before_fallback() {
    let rdf = "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .";
    let (data, _) = fixtures::dataset(rdf);
    for query in [
        // A disjunction can mask an error on just one compatible pair.
        "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?y <urn:p> ?z
            FILTER (EXISTS { ?s <urn:p> ?z } || ?missing > 0) } }",
        // The body reads both sides of the merge through its own FILTER.
        "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?y <urn:p> ?z
            FILTER NOT EXISTS { FILTER (?x = ?z) } } }",
        // One unbound left occurrence can extend to a binding compatible
        // with a different left occurrence that must fall back.
        "SELECT ?s ?y { VALUES ?s { UNDEF <urn:a> } OPTIONAL {
            VALUES (?s ?y) { (UNDEF <urn:ok>) }
            FILTER EXISTS { ?s <urn:p> <urn:y> } } }",
        "SELECT ?s ?y { ?s <urn:absent> ?x OPTIONAL {
            ?y <urn:p> ?z FILTER NOT EXISTS {} } }",
        "SELECT ?s ?y { VALUES ?s { <urn:a> } OPTIONAL {
            VALUES (?s ?y) { (<urn:b> <urn:ok>) } FILTER EXISTS {} } }",
        "ASK { FILTER EXISTS { OPTIONAL { FILTER NOT EXISTS {} } } }",
    ] {
        let plan = lower(query, B).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, rdf, &trace.result);
    }
}

#[test]
fn optional_exists_polarity_and_correlation_determine_the_program() {
    let bounds = Bounds {
        rows_per_table: 32,
        ..B
    };
    let plan = |condition| {
        let query = format!(
            "SELECT ?s ?y {{ ?s <urn:p> ?x OPTIONAL {{ ?y <urn:q> ?z FILTER {condition} }} }}"
        );
        lower(&query, bounds)
    };
    let positive = plan("EXISTS { ?x <urn:r> ?z }").unwrap();
    let renamed = plan("EXISTS { ?x <urn:other> ?z }").unwrap();
    let negative = plan("NOT EXISTS { ?x <urn:r> ?z }").unwrap();
    assert_eq!(positive.hash(), renamed.hash());
    assert_eq!(generate(&positive).unwrap(), generate(&renamed).unwrap());
    assert_ne!(positive.hash(), negative.hash());
    assert_ne!(generate(&positive).unwrap(), generate(&negative).unwrap());
    // A condition on the merged row is one test of every pair, so this query
    // fits the public plan limit.
    let merged = plan("EXISTS { FILTER (?x = ?z) }").unwrap();
    let joins = merged
        .nodes()
        .iter()
        .filter(|n| matches!(n.operator, Operator::Join(..)))
        .count();
    assert_eq!(joins, 1);
    assert_eq!(
        plan("(EXISTS {} = true)").unwrap_err(),
        sparq_zk_query::Error::Unsupported("EXISTS in a value expression".into())
    );
}

#[test]
fn optional_exists_condition_inherits_the_outer_capture() {
    let rdf = "<urn:a> <urn:p> <urn:x> .";
    let (data, _) = fixtures::dataset(rdf);
    // Make the difference between a passing merge and fallback observable.
    for (value, matches) in [("<urn:x>", true), ("<urn:y>", false)] {
        for (test, expected) in [("EXISTS", matches), ("NOT EXISTS", !matches)] {
            let query = format!(
                "ASK {{ VALUES ?outer {{ {value} }} FILTER EXISTS {{
                    OPTIONAL {{ VALUES ?s {{ <urn:a> }} FILTER {test} {{ ?s <urn:p> ?outer }} }}
                    FILTER(?s = <urn:a>)
                }} }}"
            );
            let plan = lower(&query, B).unwrap();
            let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
            assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
            fixtures::assert_engine(&query, rdf, &trace.result);
        }
    }
}

#[test]
fn optional_exists_refuses_overflow_before_projection_or_slice() {
    let plan = lower(
        "SELECT DISTINCT ?x { VALUES ?x { 1 1 1 } OPTIONAL {
            VALUES ?y { 2 2 } FILTER EXISTS {} } } LIMIT 1",
        B,
    )
    .unwrap();
    assert_eq!(
        evaluate(&plan, &[], &FixtureEncoder).unwrap_err(),
        sparq_zk_query::Error::Capacity("operator output".into())
    );
}

#[test]
fn subqueries_project_scope_distinct_and_canonical_slice() {
    let p=lower("SELECT ?x ?y WHERE {{SELECT DISTINCT ?x WHERE {VALUES (?x ?y) {(1 7) (1 8) (2 9)}} LIMIT 1} VALUES ?y {3}}",B).unwrap();
    let trace = evaluate(&p, &[], &FixtureEncoder).unwrap();
    if let ResultValue::Select { rows, .. } = trace.result {
        assert_eq!(rows.len(), 1);
        assert!(rows[0].iter().all(|c| c.bound));
    } else {
        panic!("SELECT");
    }
    let rdf = "<urn:c> <urn:p> <urn:z> .\n<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .";
    let (cells, _) = fixtures::dataset(rdf);
    for suffix in ["", " LIMIT 1 OFFSET 1"] {
        let query =
            format!("SELECT * WHERE {{{{SELECT * WHERE {{?s ?p ?o}} ORDER BY ?s{suffix}}}}}");
        let plan = lower(&query, B).unwrap();
        let nested = evaluate(&plan, &cells, &FixtureEncoder).unwrap();
        fixtures::assert_engine(&query, rdf, &nested.result);
    }
}

#[test]
fn scalar_bind_preserves_mapping_on_type_error() {
    for operand in ["1", "-1", r#""bad""#] {
        let query = format!("SELECT ?x WHERE {{BIND(ABS({operand}) AS ?x)}}");
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        fixtures::assert_engine(&query, "", &trace.result);
    }
}

#[test]
fn sliced_capture_is_observable_by_correlated_filters_and_binds() {
    let scan = "GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i }";
    for values in ["<urn:issuer> <urn:other>", "<urn:other> <urn:issuer>"] {
        for (slice, body) in [
            ("LIMIT 1", format!("{{ SELECT ?g WHERE {{ {scan} }} }}")),
            (
                "LIMIT 1",
                format!("{{ SELECT ?i WHERE {{ {scan} MINUS {{ ?x <urn:p> ?i }} }} }}"),
            ),
            ("OFFSET 1", "FILTER(?i = <urn:issuer>)".into()),
            (
                "LIMIT 1",
                "FILTER EXISTS { GRAPH ?i { ?s <urn:p> ?o } }".into(),
            ),
            ("LIMIT 1", "VALUES ?i { <urn:issuer> }".into()),
        ] {
            for test in ["EXISTS", "NOT EXISTS"] {
                let input = format!("{{ SELECT ?i WHERE {{ VALUES ?i {{ {values} }} }} {slice} }}");
                let predicate = format!("{test} {{ {body} }}");
                for query in [
                    format!("ASK {{ {input} FILTER {predicate} }}"),
                    format!("SELECT ?ok WHERE {{ {input} BIND({predicate} AS ?ok) }}"),
                ] {
                    let query = format!("PREFIX vcq: <https://w3id.org/sparq/vcq#> {query}");
                    assert_observable_slice_refused(&query);
                }
            }
        }
    }

    // A BIND between the slice and the test can rename the captured column.
    assert_observable_slice_refused(
        "ASK {
        { SELECT ?v WHERE { VALUES ?v { <urn:issuer> <urn:other> } } LIMIT 1 }
        BIND(?v AS ?i) FILTER EXISTS { ?g <urn:p> ?i }
    }",
    );

    let rdf = "<urn:a> <urn:p> <urn:issuer> .";
    let (data, _) = fixtures::dataset(rdf);
    for (query, expected) in [
        (
            "ASK {
            { SELECT ?i WHERE { VALUES ?i { <urn:issuer> <urn:other> } } LIMIT 1 }
            FILTER EXISTS { ?g <urn:p> ?other }
        }",
            true,
        ),
        (
            "ASK {
            { SELECT ?i WHERE {
                { SELECT ?i WHERE { VALUES ?i { <urn:issuer> <urn:other> } } LIMIT 1 }
            } LIMIT 0 }
            FILTER EXISTS { ?g <urn:p> ?i }
        }",
            false,
        ),
        (
            "ASK { ?g <urn:p>+ ?i FILTER EXISTS { ?x <urn:p> ?i } }",
            true,
        ),
    ] {
        let plan = lower(query, B).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
        fixtures::assert_engine(query, rdf, &trace.result);
    }
}

fn assert_observable_slice_refused(query: &str) {
    assert_eq!(
        lower(query, B).unwrap_err(),
        sparq_zk_query::Error::Unsupported(
            "LIMIT/OFFSET with observable bindings in EXISTS".into()
        ),
        "{query}"
    );
}

#[test]
fn optional_slice_outside_exists_must_be_able_to_affect_the_capture() {
    let input = "GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i }
        OPTIONAL {
            { SELECT ?g ?label WHERE { GRAPH ?g { ?s <urn:label> ?label } } LIMIT 1 }
        }";
    let ask =
        |body: &str| format!("PREFIX vcq: <https://w3id.org/sparq/vcq#> ASK {{ {input} {body} }}");
    for body in [
        "FILTER EXISTS { ?x <urn:p> ?i }",
        "BIND(?i AS ?v) FILTER NOT EXISTS { ?x <urn:p> ?v }",
        "BIND(EXISTS { ?x <urn:p> ?i } AS ?ok) FILTER(?ok)",
    ] {
        let query = ask(body);
        lower(&query, B).unwrap_or_else(|e| panic!("{query}: {e}"));
    }
    for body in [
        "FILTER EXISTS { ?x <urn:label> ?label }",
        "BIND(?label AS ?v) FILTER NOT EXISTS { ?x <urn:label> ?v }",
        "BIND(EXISTS { ?x <urn:label> ?label } AS ?ok)",
        "FILTER(?label = \"A\") FILTER EXISTS { ?x <urn:p> ?i }",
        "VALUES ?label { \"A\" } FILTER EXISTS { ?x <urn:p> ?i }",
    ] {
        assert_observable_slice_refused(&ask(body));
    }
    // A larger slice can multiply the mandatory row, and a slice on the
    // left can choose the issuer even with a single unrelated right row.
    let issuer_test = ask("FILTER EXISTS { ?x <urn:p> ?i }");
    assert_observable_slice_refused(&issuer_test.replace("LIMIT 1", "LIMIT 2"));
    assert_observable_slice_refused(
        "ASK { { SELECT ?i WHERE { ?s <urn:p> ?i } LIMIT 1 }
         OPTIONAL { { SELECT ?label WHERE { ?s <urn:label> ?label } LIMIT 1 } }
         FILTER EXISTS { ?x <urn:p> ?i } }",
    );
}

#[test]
fn optional_condition_can_capture_either_input_before_projection() {
    let sliced = "{ SELECT ?i WHERE { VALUES ?i { <urn:a> <urn:b> } } LIMIT 1 }";
    let marker = "VALUES ?y { <urn:hit> }";
    for (left, right) in [(sliced, marker), (marker, sliced)] {
        let query = format!(
            "SELECT ?i ?y {{ {left} OPTIONAL {{ {right}
                FILTER EXISTS {{ SELECT ?x WHERE {{ ?x <urn:p> ?i }} }}
            }} }}"
        );
        assert_observable_slice_refused(&query);
        // The test no longer reads the sliced binding.
        lower(&query.replace("<urn:p> ?i", "<urn:p> ?other"), B).unwrap();
    }
}

#[test]
fn optional_condition_and_later_bind_need_different_captures() {
    for values in ["<urn:issuer> <urn:other>", "<urn:other> <urn:issuer>"] {
        for test in ["EXISTS", "NOT EXISTS"] {
            let query = format!(
                "ASK {{
                    VALUES ?s {{ <urn:a> }}
                    OPTIONAL {{
                        {{ SELECT ?i ?ok WHERE {{
                            VALUES ?i {{ {values} }} BIND(true AS ?ok)
                        }} LIMIT 1 }}
                        FILTER {test} {{ {{ SELECT ?x WHERE {{ ?x <urn:p> ?i }} }} }}
                    }}
                    BIND(EXISTS {{ ?s <urn:p> ?v }} AS ?known)
                    FILTER(?ok && ?known)
                }}"
            );
            assert_observable_slice_refused(&query);
            // The lifted condition must count even without a later read of ?ok.
            let without_filter = query.replace("FILTER(?ok && ?known)", "");
            assert_observable_slice_refused(&without_filter);
            // Only the mandatory subject supplies either test now.
            lower(&without_filter.replace("?x <urn:p> ?i", "?s <urn:p> ?x"), B).unwrap();
        }
    }
}

#[test]
fn reduced_subqueries_remove_duplicates_before_offset_and_count() {
    let rdf = "<urn:a> <urn:p> <urn:issuer> .";
    let (data, _) = fixtures::dataset(rdf);
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    for (modifier, duplicates) in [("REDUCED", false), ("DISTINCT", false), ("", true)] {
        let projected =
            format!("SELECT {modifier} ?g WHERE {{ ?g <urn:p> ?i VALUES ?x {{ 1 2 }} }}");
        for (test, expected) in [("EXISTS", duplicates), ("NOT EXISTS", !duplicates)] {
            for query in [
                format!(
                    "ASK {{ VALUES ?i {{ <urn:issuer> }} FILTER {test} {{
                    {{ {projected} OFFSET 1 }}
                }} }}"
                ),
                format!(
                    "ASK {{ {{ SELECT (COUNT(*) AS ?n) WHERE {{ {{ {projected} }} }} }}
                    FILTER {test} {{ VALUES ?n {{ 2 }} }}
                }}"
                ),
            ] {
                let plan = lower(&query, B).unwrap();
                let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
                assert_eq!(trace.result, ResultValue::Ask(expected), "{query}");
                // The engine keeps the duplicates of REDUCED.
                let engine = query.replace("REDUCED", "DISTINCT");
                assert_eq!(sparq_engine::ask(&graph, &engine), Ok(expected), "{query}");
                fixtures::assert_engine(&engine, rdf, &trace.result);
            }
        }
    }
}

#[test]
fn reduced_select_is_distinct_at_every_scope() {
    let body = "?g WHERE { VALUES (?g ?x) { (1 1) (1 2) } }";
    for (scope, count) in [
        (format!("SELECT REDUCED {body}"), 1),
        (
            format!("SELECT ?g WHERE {{ {{ SELECT REDUCED {body} }} }}"),
            1,
        ),
        (format!("SELECT REDUCED {body} OFFSET 1"), 0),
    ] {
        let plan = lower(&scope, B).unwrap();
        let distinct = lower(&scope.replace("REDUCED", "DISTINCT"), B).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        let ResultValue::Select { rows, .. } = trace.result else {
            panic!("expected SELECT");
        };
        assert_eq!(rows.len(), count, "{scope}");
        assert_eq!(
            plan.canonical_bytes(),
            distinct.canonical_bytes(),
            "{scope}"
        );
        assert_eq!(generate(&plan).unwrap(), generate(&distinct).unwrap());
    }
}

#[test]
fn captured_aggregate_choices_are_refused_but_counts_remain_available() {
    for (agg, values) in [
        (
            "SAMPLE",
            ["<urn:issuer> <urn:other>", "<urn:other> <urn:issuer>"],
        ),
        ("MIN", ["1 1.0", "1.0 1"]),
        ("MAX", ["1 1.0", "1.0 1"]),
    ] {
        for order in values {
            let input =
                format!("{{ SELECT ({agg}(?v) AS ?i) WHERE {{ VALUES ?v {{ {order} }} }} }}");
            for body in [
                "FILTER EXISTS { { SELECT ?x WHERE { ?x <urn:p> ?i } } }",
                "FILTER EXISTS { { SELECT ?i WHERE {
                    GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i }
                    MINUS { ?x <urn:p> ?i }
                } } }",
                // A join can also eliminate the row supplying a different capture.
                "VALUES (?i ?j) { (<urn:issuer> 1) (1 2) } FILTER EXISTS { ?x <urn:p> ?j }",
                "VALUES ?j { 1 } BIND(EXISTS { ?x <urn:p> ?j } AS ?ok) FILTER(?ok && ?i = 1)",
                "BIND(?i AS ?j) FILTER NOT EXISTS { ?x <urn:p> ?j }",
                "BIND(EXISTS { ?x <urn:p> ?i } AS ?ok)",
                "OPTIONAL { VALUES ?y { 1 } FILTER NOT EXISTS { ?x <urn:p> ?i } } FILTER(?y = 1)",
            ] {
                let query =
                    format!("PREFIX vcq: <https://w3id.org/sparq/vcq#> ASK {{ {input} {body} }}");
                assert_eq!(
                    lower(&query, B).err(),
                    Some(sparq_zk_query::Error::Unsupported(
                        "SAMPLE/MIN/MAX with observable bindings in EXISTS".into()
                    )),
                    "{query}"
                );
            }
        }
    }
    for count in ["COUNT(?v)", "COUNT(*)"] {
        let query = format!(
            "ASK {{
            {{ SELECT ({count} AS ?n) (SAMPLE(?v) AS ?unused) WHERE {{ VALUES ?v {{ 1 1.0 }} }} }}
            FILTER EXISTS {{ {{ SELECT ?x WHERE {{ VALUES (?x ?n) {{ (<urn:a> 2) }} }} }} }}
        }}"
        );
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        fixtures::assert_engine(&query, "", &trace.result);
    }
}

#[test]
fn optional_slices_preserve_existence_but_can_change_bindings_and_counts() {
    let scan = "?g <urn:p> ?i";
    let labels = "{ SELECT ?g ?label WHERE { ?g <urn:label> ?label } LIMIT 1 }";
    let optional = format!("{scan} OPTIONAL {{ {labels} }}");
    let ask =
        |body: &str| format!("ASK {{ VALUES ?i {{ <urn:issuer> }} FILTER EXISTS {{ {body} }} }}");
    for body in [
        format!("{optional} FILTER(?label = \"A\")"),
        format!("{optional} VALUES ?label {{ \"A\" }}"),
        format!("{{ SELECT ?g WHERE {{ {optional} }} OFFSET 1 }}"),
    ] {
        assert_observable_slice_refused(&ask(&body));
    }
    let rdf =
        "<urn:a> <urn:p> <urn:issuer> .\n<urn:a> <urn:label> \"A\" .\n<urn:b> <urn:label> \"B\" .";
    let (data, _) = fixtures::dataset(rdf);
    for body in [optional, format!("{labels} OPTIONAL {{ {scan} }}")] {
        let query = ask(&body);
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        fixtures::assert_engine(&query, rdf, &trace.result);

        // Both labels must fit before LIMIT can select one.
        let small = lower(
            &query,
            Bounds {
                rows_per_table: 1,
                ..B
            },
        )
        .unwrap();
        assert_eq!(
            evaluate(&small, &data, &FixtureEncoder),
            Err(sparq_zk_query::Error::Capacity("operator output".into()))
        );
    }
}

#[test]
fn variable_graph_inside_exists_observes_sliced_bindings() {
    let query = "ASK { VALUES ?i { <urn:issuer> } FILTER EXISTS {
        GRAPH ?g { { SELECT ?g WHERE { ?g <urn:p> ?i } LIMIT 1 } }
    } }";
    assert_observable_slice_refused(query);
}

#[test]
fn limit_zero_inside_exists_can_discard_a_nested_slice() {
    let query = "ASK { VALUES ?i { <urn:issuer> } FILTER EXISTS {
        { SELECT ?g WHERE { { SELECT ?g WHERE { ?g <urn:p> ?i } LIMIT 1 } } LIMIT 0 }
        FILTER(?g = <urn:a>)
    } }";
    let plan = lower(query, B).unwrap();
    let rdf = "<urn:a> <urn:p> <urn:issuer> .\n<urn:b> <urn:p> <urn:issuer> .";
    let (data, _) = fixtures::dataset(rdf);
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(false));
    fixtures::assert_engine(query, rdf, &trace.result);
}

#[test]
fn closed_capacity_never_truncates_before_limit() {
    let p = lower(
        "SELECT ?x WHERE {{VALUES ?x {1 2 3}} UNION {VALUES ?x {4 5 6}}} LIMIT 1",
        B,
    )
    .unwrap();
    assert!(matches!(
        evaluate(&p, &[], &FixtureEncoder),
        Err(sparq_zk_query::Error::Capacity(_))
    ));
}
#[test]
fn generated_closed_circuits_execute_and_reject_altered_tables_and_results() {
    let Some(gate) = support::gate(
        "generated_closed_circuits_execute_and_reject_altered_tables_and_results",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let data = fixtures::fixture();
    for query in QUERIES {
        let plan = lower(query, B).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        let package = generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
        let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        driver
            .execute(&input, "closed_honest")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        for (i, n) in plan.nodes().iter().enumerate() {
            if !matches!(n.operator, Operator::Closed(_)) {
                continue;
            }
            let mut changed = trace.clone();
            if let Some(row) = changed.tables[i].rows.first_mut() {
                if let Some(c) = row.first_mut() {
                    c.enc[31] ^= 1;
                } else {
                    changed.tables[i].rows.clear();
                }
            } else {
                changed.tables[i]
                    .rows
                    .push(vec![Cell::default(); n.output.variables.len()]);
            }
            let changed =
                prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
            assert!(
                driver.execute(&changed, "closed_altered").is_err(),
                "{query}: node {i}"
            );
        }
        let mut changed = trace.clone();
        if let ResultValue::Select { rows, .. } = &mut changed.result {
            if !rows.is_empty() {
                rows.pop();
            } else {
                rows.push(vec![Cell::default(); plan.result_schema().variables.len()]);
            }
        }
        let changed =
            prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
        assert!(
            driver.execute(&changed, "closed_result").is_err(),
            "{query}"
        );
    }
    support::complete(gate);
}
#[test]
fn credential_graphs_are_separate_and_default_merge_deduplicates() {
    let Some(gate) = support::gate(
        "credential_graphs_are_separate_and_default_merge_deduplicates",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let mut data = fixtures::fixture();
    data.push(data[0].clone());
    let queries = [
        ("SELECT ?g ?s WHERE {GRAPH ?g {?s <urn:p> ?x}}", 4),
        (
            "SELECT ?s WHERE {GRAPH <urn:sparq:credential:0> {?s <urn:p> ?x}}",
            0,
        ),
        ("SELECT ?s WHERE {GRAPH <urn:absent> {?s <urn:p> ?x}}", 0),
        ("SELECT ?s WHERE {?s <urn:p> ?x}", 2),
    ];
    for (q, count) in queries {
        let plan = lower(q, B).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        if let ResultValue::Select { rows, .. } = &trace.result {
            assert_eq!(rows.len(), count);
        } else {
            panic!("SELECT");
        }
        if plan.nodes().iter().any(|n| {
            matches!(
                n.operator,
                Operator::Closed(ClosedOperator::Graph { .. } | ClosedOperator::GraphScan { .. })
            )
        }) {
            let package = generate(&plan).unwrap();
            let workspace = Workspace::new(&package);
            let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
            let input =
                prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
            driver
                .execute(&input, "graph_honest")
                .unwrap_or_else(|e| panic!("{q}: {e}"));
        }
    }
    support::complete(gate);
}

#[test]
fn closed_corpus_admission_inventory() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("../../zk/sparql-evaluator/fixtures/conformance/cases.json"))
            .unwrap(),
    )
    .unwrap();
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 16,
        rows_per_table: 16,
    };
    let entries = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            let result = lower(case["query"].as_str().unwrap(), bounds);
            match result {
                Ok(_) => serde_json::json!({"id":case["id"],"status":"admitted"}),
                Err(e) => {
                    serde_json::json!({"id":case["id"],"status":"refused","refusal":e.to_string()})
                }
            }
        })
        .collect::<Vec<_>>();
    std::fs::write(
        "/tmp/lane-c1-admissions.json",
        serde_json::to_vec_pretty(&entries).unwrap(),
    )
    .unwrap();
}

#[test]
fn seeded_generated_closed_circuits_agree_and_reject_hidden_right_rows() {
    let Some(gate) = support::gate(
        "seeded_generated_closed_circuits_agree_and_reject_hidden_right_rows",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let queries=[
        "SELECT ?s ?y WHERE {?s <urn:p> ?x OPTIONAL {?s <urn:q> ?y} FILTER NOT EXISTS {?s <urn:p> ?z FILTER(?z < 0)}}",
        "SELECT ?s ?y WHERE {{SELECT DISTINCT ?s WHERE {?s <urn:p> ?x}} ?s <urn:q> ?v BIND(?v AS ?y) MINUS {?s <urn:p> ?z FILTER(?z < 0)}}",
    ];
    for seed in [7, 41] {
        let (rdf, data, _) = fixtures::generated_dataset(seed);
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 16,
            rows_per_table: 8,
        };
        for query in queries {
            let plan = lower(query, bounds).unwrap();
            let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
            fixtures::assert_engine(query, &rdf, &trace.result);
            let package = generate(&plan).unwrap();
            let workspace = Workspace::new(&package);
            let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
            let input =
                prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
            driver
                .execute(&input, "seeded_closed")
                .unwrap_or_else(|e| panic!("seed={seed}, {query}: {e}"));
            let mut changed = trace.clone();
            let right = plan
                .nodes()
                .iter()
                .find_map(|node| match node.operator {
                    Operator::Closed(ClosedOperator::LeftJoin { right, .. })
                    | Operator::Closed(ClosedOperator::Minus { right, .. }) => Some(right as usize),
                    _ => None,
                })
                .expect("mixed query has a right input");
            assert!(!changed.tables[right].rows.is_empty());
            changed.tables[right].rows.pop();
            let changed =
                prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
            assert!(
                driver.execute(&changed, "hidden_input_row").is_err(),
                "seed={seed}, {query}"
            );
            let mut changed = trace.clone();
            if let ResultValue::Select { rows, .. } = &mut changed.result {
                if rows.is_empty() {
                    rows.push(vec![Cell::default(); plan.result_schema().variables.len()]);
                } else {
                    rows.pop();
                }
            }
            let changed =
                prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
            assert!(
                driver.execute(&changed, "seeded_altered_result").is_err(),
                "seed={seed}, {query}"
            );
        }
    }
    support::complete(gate);
}

// Each query tests a merged row, so its plan holds every compatible pair once.
const MERGED_ROW_QUERIES: &[&str] = &[
    "SELECT ?s ?x ?y {?s <urn:p> ?x OPTIONAL {?s <urn:q> ?y FILTER(?y > ?x)}}",
    // The projected left rows and the hidden matches both have duplicates.
    "SELECT ?x ?y {?s <urn:p> ?x OPTIONAL {?t <urn:q> ?y FILTER(?x = ?y)}}",
    "SELECT ?x {?s <urn:p> ?x FILTER EXISTS {?t <urn:q> ?y FILTER(?y > ?x)}}",
    "SELECT ?x {?s <urn:p> ?x FILTER NOT EXISTS {?t <urn:q> ?y FILTER(?y > ?x)}}",
    // ?u can be unbound, and neither the merge nor the test reads it.
    "SELECT ?x ?u {?s <urn:p> ?x OPTIONAL {?s <urn:r> ?u}
        FILTER NOT EXISTS {?t <urn:q> ?y FILTER(?y > ?x)}}",
    // Here the test does read a variable that can be unbound.
    "SELECT ?x ?u {?s <urn:p> ?x OPTIONAL {?s <urn:r> ?u}
        FILTER EXISTS {?t <urn:q> ?y FILTER(?y > ?u)}}",
];

fn merged_row_data(rows: &[(&str, &str, i64)]) -> String {
    rows.iter()
        .map(|(s, p, n)| {
            format!("<urn:{s}> <urn:{p}> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
        })
        .collect()
}

#[test]
fn tests_of_merged_rows_agree_with_the_engine() {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 16,
        rows_per_table: 8,
    };
    for rows in [
        &[][..],
        &[("a", "p", 1), ("b", "p", 1)],
        &[
            ("a", "p", 1),
            ("b", "p", 1),
            ("a", "q", 1),
            ("b", "q", 2),
            ("c", "q", 2),
        ],
        &[
            ("a", "p", 3),
            ("a", "p", 1),
            ("b", "p", 2),
            ("a", "q", 2),
            ("a", "q", 0),
            ("a", "r", 1),
            ("a", "r", 5),
        ],
    ] {
        let rdf = merged_row_data(rows);
        let (data, _) = fixtures::dataset(&rdf);
        for query in MERGED_ROW_QUERIES {
            let plan = lower(query, bounds).unwrap();
            let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
            fixtures::assert_engine(query, &rdf, &trace.result);
        }
    }
}

#[test]
fn too_many_merged_rows_are_refused() {
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 32,
        rows_per_table: 16,
    };
    let query = MERGED_ROW_QUERIES[2];
    let plan = lower(query, bounds).unwrap();
    for (right, fits) in [(8, true), (9, false)] {
        let names: Vec<_> = (0..9).map(|i| format!("s{i}")).collect();
        let left = names[..8].iter().map(|s| (s.as_str(), "p", 1));
        let rows: Vec<_> = left
            .chain(names[..right].iter().map(|s| (s.as_str(), "q", 2)))
            .collect();
        let rdf = merged_row_data(&rows);
        let (data, _) = fixtures::dataset(&rdf);
        match evaluate(&plan, &data, &FixtureEncoder) {
            Ok(trace) => {
                assert!(fits, "72 pairs");
                fixtures::assert_engine(query, &rdf, &trace.result);
            }
            Err(error) => {
                assert!(!fits, "{error}");
                assert!(matches!(error, sparq_zk_query::Error::Capacity(_)));
            }
        }
    }
}

#[test]
fn circuits_for_merged_rows_reject_a_row_left_out_of_any_table() {
    let Some(gate) = support::gate(
        "circuits_for_merged_rows_reject_a_row_left_out_of_any_table",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let rdf = merged_row_data(&[
        ("a", "p", 1),
        ("b", "p", 1),
        ("b", "p", 7),
        ("a", "q", 1),
        ("b", "q", 2),
        ("c", "q", 2),
        ("a", "r", 1),
    ]);
    let (data, _) = fixtures::dataset(&rdf);
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 8,
        rows_per_table: 4,
    };
    // The last one tests every left row on its own.
    for query in &MERGED_ROW_QUERIES[..5] {
        let plan = lower(query, bounds).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, &rdf, &trace.result);
        let package = generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
        let inputs = |trace: &sparq_zk_query::interp::Trace| {
            prover_toml(&plan, &data, &FixtureEncoder, trace, [7; 32], [3; 32]).unwrap()
        };
        let honest = inputs(&trace);
        driver
            .execute(&honest, "merged_rows")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut checked = 0;
        for node in 0..=trace.tables.len() {
            let mut changed = trace.clone();
            if let Some(table) = changed.tables.get_mut(node) {
                table.rows.pop();
            } else if let ResultValue::Select { rows, .. } = &mut changed.result {
                rows.pop().expect("every query has a result");
            }
            // A table with the rows of its input is no input of the circuit.
            let changed = inputs(&changed);
            if changed == honest {
                continue;
            }
            checked += 1;
            assert!(
                driver.execute(&changed, "merged_row_left_out").is_err(),
                "table {node} of {query}"
            );
        }
        // The scans, the join, its test, what passes, what is kept, the result.
        assert!(checked >= 7, "{checked} tables of {query}");
    }
    support::complete(gate);
}

#[test]
fn closed_positive_corpus_executes_with_expected_engine_result_and_controls() {
    let Some(gate) = support::gate(
        "closed_positive_corpus_executes_with_expected_engine_result_and_controls",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("../../zk/sparql-evaluator/fixtures/conformance/cases.json"))
            .unwrap(),
    )
    .unwrap();
    let rdf = std::fs::read_to_string(
        root.join("../../zk/sparql-evaluator/fixtures/conformance/core.nt"),
    )
    .unwrap();
    let admitted = [
        "union-keeps-duplicates",
        "optional-unbound-versus-empty",
        "minus-removes-compatible",
        "minus-disjoint-domains-keeps-left",
        "not-exists-correlated",
        "not-exists-fixed-pattern-removes-all",
        "exists-filter-only-outer-variable",
        "subquery-project-scope",
    ];
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 16,
        rows_per_table: 4,
    };
    let mut executed = vec![];
    for id in admitted {
        let case = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        let source = case["dataset"].as_str().unwrap_or(&rdf);
        let (data, _) = fixtures::dataset(source);
        let query = case["query"].as_str().unwrap();
        let plan = lower(query, bounds).unwrap();
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, source, &trace.result);
        if let ResultValue::Select { rows, variables } = &trace.result {
            let expected = &case["expected"]["result"]["Select"];
            assert_eq!(
                variables,
                &expected["variables"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            );
            let mut expected_rows = vec![];
            for row in expected["rows"].as_array().unwrap() {
                let mut result = vec![];
                for term in row.as_array().unwrap() {
                    if let Some(term) = term.as_str() {
                        let (_, terms) = fixtures::dataset(&format!("<urn:s> <urn:p> {term} ."));
                        use sparq_zk_query::interp::EncodeTerm;
                        result.push(Some(FixtureEncoder.encode(&terms[2]).unwrap().enc));
                    } else {
                        result.push(None);
                    }
                }
                expected_rows.push(result);
            }
            let mut actual = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| c.bound.then_some(c.enc))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            actual.sort();
            expected_rows.sort();
            assert_eq!(actual, expected_rows, "{id}");
        }
        let package = generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
        let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        driver
            .execute(&input, "corpus_closed")
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        for i in 0..trace.tables.len() {
            let mut changed = trace.clone();
            if changed.tables[i].rows.is_empty() {
                changed.tables[i].rows.push(vec![
                    Cell::default();
                    plan.nodes()[i].output.variables.len()
                ]);
            } else {
                changed.tables[i].rows.pop();
            }
            let changed =
                prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
            // A projection to all columns shares the table of its input.
            if plan.table_of(i as u32) != i as u32 {
                assert_eq!(changed, input, "{id}: {i}");
                continue;
            }
            assert!(
                driver.execute(&changed, "corpus_closed_changed").is_err(),
                "{id}: {i}"
            );
        }
        let mut changed = trace.clone();
        if let ResultValue::Select { rows, .. } = &mut changed.result {
            if rows.is_empty() {
                rows.push(vec![Cell::default(); plan.result_schema().variables.len()]);
            } else {
                rows.pop();
            }
        }
        let changed =
            prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
        assert!(
            driver.execute(&changed, "corpus_closed_result").is_err(),
            "{id}"
        );
        executed.push(id);
    }
    std::fs::write(
        "/tmp/lane-c1-corpus-executed.json",
        serde_json::to_vec_pretty(&executed).unwrap(),
    )
    .unwrap();
    support::complete(gate);
}

#[test]
fn nested_select_distinct_slice_executes_with_the_core_slice_relation() {
    let Some(gate) = support::gate(
        "nested_select_distinct_slice_executes_with_the_core_slice_relation",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let data = fixtures::fixture();
    let query = "SELECT ?s WHERE {{SELECT DISTINCT ?s WHERE {?s <urn:p> ?x} LIMIT 1 OFFSET 1}}";
    let plan = lower(query, B).unwrap();
    let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    let flat = lower(
        "SELECT DISTINCT ?s WHERE {?s <urn:p> ?x} LIMIT 1 OFFSET 1",
        B,
    )
    .unwrap();
    assert_eq!(
        trace.result,
        evaluate(&flat, &data, &FixtureEncoder).unwrap().result
    );
    let package = generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let driver = ProgramProver::new(workspace.0.path(), &package.name).unwrap();
    let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
    driver.execute(&input, "nested_slice").unwrap();
    // The outer projection shares the table of the slice.
    let slice = plan.table_of(plan.result_node());
    let mut changed = trace.clone();
    changed.tables[slice as usize].rows.clear();
    let changed = prover_toml(&plan, &data, &FixtureEncoder, &changed, [7; 32], [3; 32]).unwrap();
    assert!(driver.execute(&changed, "nested_slice_missing").is_err());
    support::complete(gate);
}

#[test]
fn named_graph_engine_interpreter_and_circuit_differential() {
    let Some(gate) = support::gate(
        "named_graph_engine_interpreter_and_circuit_differential",
        &["nargo", "bb"],
    ) else {
        return;
    };
    use sparq_zk_query::interp::EncodeTerm;
    let mut data = fixtures::fixture();
    data.push(data[0].clone());
    let mut rdf = String::new();
    for graph in [None, Some(0), Some(1)] {
        for (s, n) in [("urn:a", 1), ("urn:b", 2)] {
            let suffix = graph.map(|g| format!(" _:g{g}")).unwrap_or_default();
            rdf.push_str(&format!(
                "<{s}> <urn:p> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>{suffix} .\n"
            ));
        }
    }
    let engine = sparq_core::Graph::load_dataset(&rdf, "nquads").unwrap();
    for query in [
        "SELECT ?g ?s ?y WHERE {GRAPH ?g {?s <urn:p> ?x OPTIONAL {?s <urn:p> ?y FILTER(?y > 1)} FILTER EXISTS {?s <urn:p> ?z}}}",
        "SELECT ?s WHERE {GRAPH <urn:sparq:credential:0> {?s <urn:p> ?x} MINUS {GRAPH <urn:sparq:credential:1> {?s <urn:p> ?y FILTER(?y > 1)}}}",
        "SELECT ?g ?v WHERE {GRAPH ?g {VALUES ?x {1} BIND(?x AS ?v)}}",
        "SELECT ?g WHERE {GRAPH ?g {{SELECT DISTINCT ?s WHERE {?s <urn:p> ?x}}}}",
        "SELECT ?g ?x WHERE {GRAPH ?g {?s <urn:p> ?x FILTER EXISTS {?t <urn:p> ?y FILTER(?y > ?x)}}}",
        "SELECT ?s ?x WHERE {?s <urn:p> ?x FILTER NOT EXISTS {GRAPH ?g {?t <urn:p> ?y FILTER(?y > ?x)}}}",
    ] {
        let plan=lower(query,B).unwrap();let trace=evaluate(&plan,&data,&FixtureEncoder).unwrap();
        let expected=sparq_engine::query(&engine,query).unwrap();
        if let ResultValue::Select {variables,rows}=&trace.result {
            assert_eq!(variables,&expected.vars.iter().map(|v|v.as_str().to_owned()).collect::<Vec<_>>());
            let mut actual=rows.iter().map(|r|r.iter().map(|c|c.bound.then_some(c.enc)).collect::<Vec<_>>()).collect::<Vec<_>>();
            let mut expected=expected.rows.iter().map(|r|r.iter().map(|t|t.as_ref().map(|t|if let oxrdf::Term::BlankNode(n)=t {{let mut word=[0;32];let label=n.as_str().trim_start_matches('g').parse::<u32>().unwrap()+1;word[28..].copy_from_slice(&label.to_be_bytes());word}} else {FixtureEncoder.encode(t).unwrap().enc})).collect::<Vec<_>>()).collect::<Vec<_>>();
            actual.sort();expected.sort();assert_eq!(actual,expected,"{query}");
        }else{panic!("SELECT");}
        let package=generate(&plan).unwrap();let workspace=Workspace::new(&package);
        let driver=ProgramProver::new(workspace.0.path(),&package.name).unwrap();
        let input=prover_toml(&plan,&data,&FixtureEncoder,&trace,[7;32],[3;32]).unwrap();
        driver.execute(&input,"graph_differential").unwrap_or_else(|e|panic!("{query}: {e}"));
        let right=plan.nodes().iter().enumerate().find_map(|(i,n)|matches!(n.operator,Operator::Closed(ClosedOperator::Graph {..} | ClosedOperator::GraphScan {..})).then_some(i)).unwrap();
        let mut changed=trace.clone();
        if changed.tables[right].rows.pop().is_none() {changed.tables[right].rows.push(vec![Cell::default();plan.nodes()[right].output.variables.len()]);}
        let changed=prover_toml(&plan,&data,&FixtureEncoder,&changed,[7;32],[3;32]).unwrap();
        assert!(driver.execute(&changed,"graph_hidden_row").is_err(),"{query}");
    }
    support::complete(gate);
}
#[test]
fn check_issuer_registry() {
    use sparq_zk_query::{credential::Credential, credential_graphs as graphs};
    let key = sparq_zk::sig::SecretKey::from_seed(7);
    let credential = sparq_merkle_suite::poseidon::issue(
        "<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n",
        &sparq_merkle_suite::configuration(
            sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
            &oxrdf::NamedNode::new_unchecked("urn:method"),
            None,
        ),
        &key,
        sparq_merkle_suite::Fr::from(19u64),
    )
    .unwrap();
    let c = Credential {
        credential,
        issuer: key.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![sparq_merkle_suite::Fr::from(0u64); 4],
    };
    let p = graphs::bind_issuer_registry(
        graphs::lower("ASK {}", B).unwrap(),
        &[(
            oxrdf::NamedNode::new_unchecked("urn:issuer"),
            sparq_zk::sig::SecretKey::from_seed(8).public_key(),
        )],
    )
    .unwrap();
    assert!(graphs::evaluate(&p, &[c])
        .unwrap_err()
        .to_string()
        .contains("verified issuer registry"));
}

#[test]
fn check_literal_types() {
    use sparq_zk_query::{credential::Credential, credential_graphs as graphs};
    let key = sparq_zk::sig::SecretKey::from_seed(7);
    let credential = sparq_merkle_suite::poseidon::issue(
        "<urn:credential> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n<urn:s> <urn:p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
        &sparq_merkle_suite::configuration(
            sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
            &oxrdf::NamedNode::new_unchecked("urn:method"),
            None,
        ),
        &key,
        sparq_merkle_suite::Fr::from(19u64),
    ).unwrap();
    let c = Credential {
        credential,
        issuer: key.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![sparq_merkle_suite::Fr::from(0u64); 4],
    };
    let p = graphs::bind_issuer_registry(
        graphs::lower("ASK {}", B).unwrap(),
        &[(
            oxrdf::NamedNode::new_unchecked("urn:issuer"),
            key.public_key(),
        )],
    )
    .unwrap();
    assert_eq!(
        graphs::evaluate(&p, std::slice::from_ref(&c))
            .unwrap()
            .result,
        ResultValue::Ask(true)
    );
    let p = graphs::with_literal_types(p, 1).unwrap();
    assert!(graphs::evaluate(&p, &[c])
        .unwrap_err()
        .to_string()
        .contains("closed credential literal profile"));
}

#[test]
fn graph_evaluation_refuses_a_lost_credential_boundary() {
    let p = lower("SELECT ?g {?s <urn:p> ?x GRAPH ?g {?s <urn:p> ?x}}", B).unwrap();
    let error =
        sparq_zk_query::interp::evaluate(&p, &fixtures::fixture(), &FixtureEncoder).unwrap_err();
    assert!(error.to_string().contains("complete credential graph view"));
}

/// In SPARQL 1.2 every group beneath EXISTS starts from the outer solution, so
/// both operands of MINUS bind its variables. The engine substitutes them away
/// and compares the remaining domains.
#[test]
fn minus_beneath_exists_shares_the_outer_solution() {
    let rdf = "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:x> .\n\
               <urn:a> <urn:q> <urn:y> .\n<urn:b> <urn:q> <urn:y> .\n\
               <urn:b> <urn:r> <urn:z> .\n<urn:x> <urn:q> <urn:x> .\n";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 8,
        rows_per_table: 8,
    };
    let subjects = |query: &str| {
        let (data, vocabulary) = fixtures::dataset(rdf);
        let plan = lower(query, bounds).map_err(|e| format!("{e:?}"))?;
        let trace = evaluate(&plan, &data, &FixtureEncoder).unwrap();
        let answer = Answer::release(&trace.result, &plan, &vocabulary, &FixtureEncoder).unwrap();
        let Answer::Select { rows, .. } = answer else {
            unreachable!()
        };
        let terms = rows.into_iter().map(|row| row[0].clone().unwrap());
        Ok::<_, String>(terms.map(|t| t.to_string()).collect::<Vec<_>>())
    };
    let (a, b) = ("<urn:a>", "<urn:b>");
    for (body, expected) in [
        // The outer subject is a term of both patterns.
        ("?s <urn:q> ?y MINUS { ?s <urn:r> ?z }", vec![a]),
        // It also belongs to a group that does not name it.
        ("?s <urn:q> ?y MINUS { ?t <urn:r> ?z }", vec![]),
        ("?s <urn:q> ?y MINUS { ?t <urn:r> ?y }", vec![a, b]),
        ("?s <urn:q> ?y MINUS { VALUES ?s { <urn:b> } }", vec![a]),
        (
            "{ SELECT ?y { ?s <urn:q> ?y MINUS { ?s <urn:r> ?z } } }",
            vec![a],
        ),
        (
            "GRAPH ?g { ?s <urn:q> ?y MINUS { ?s <urn:r> ?z } }",
            vec![a],
        ),
    ] {
        let query = format!("SELECT ?s {{ ?s <urn:p> ?x FILTER EXISTS {{ {body} }} }}");
        assert_eq!(subjects(&query).unwrap(), expected, "{query}");
        let query = query.replace("FILTER EXISTS", "FILTER NOT EXISTS");
        let rest: Vec<_> = [a, b]
            .into_iter()
            .filter(|s| !expected.contains(s))
            .collect();
        assert_eq!(subjects(&query).unwrap(), rest, "{query}");
    }
    // An outer solution without variables leaves the ordinary domains.
    assert_eq!(
        subjects("SELECT ?s { ?s <urn:q> ?y MINUS { ?t <urn:r> ?z } }")
            .unwrap()
            .len(),
        3
    );
    // A GRAPH name is no outer binding, unless both operands use it.
    let graph = "SELECT ?s { GRAPH ?g { ?s <urn:p> ?y MINUS { ?t <urn:r> ?z } } }";
    assert_eq!(subjects(graph).unwrap(), [a, b]);
    // Whether the domains overlap would depend on the hidden outer row.
    let query = "SELECT ?u { OPTIONAL { ?u <urn:absent> ?v } \
                 FILTER EXISTS { ?s <urn:q> ?y MINUS { ?t <urn:r> ?z } } }";
    assert!(subjects(query).unwrap_err().contains("MINUS"));
}
