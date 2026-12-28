//! End-to-end host checks for the released SELECT suffix.
#[path = "support/fixture.rs"]
mod fixture;

use oxrdf::{Literal, Term};
use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    codegen::generate,
    credential::SuiteEncoder,
    interp::{evaluate, ResultValue},
    lower::lower,
    plan::{Expr, Operator, Plan, Slot},
    plan_closed::ClosedOperator,
    Error,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 4,
};

fn release(query: &str, rdf: &str) -> (Plan, Answer) {
    let plan = lower(query, B).unwrap();
    let (data, terms) = fixture::dataset(rdf);
    let trace = sparq_zk_query::interp::evaluate_with_vocabulary(
        &plan,
        &data,
        &SuiteEncoder,
        terms.clone(),
    )
    .unwrap();
    // REDUCED removes every duplicate.
    let expected = query.replace("REDUCED", "DISTINCT");
    fixture::assert_engine(&expected, rdf, &trace.result);
    let answer = Answer::release(&trace.result, &plan, &terms, &SuiteEncoder).unwrap();
    let ResultValue::Select { variables, rows } = answer.encode_for_plan(&plan).unwrap() else {
        panic!()
    };
    assert_eq!(variables.len(), plan.result_schema().variables.len());
    assert_eq!(trace.witness_result(&plan), answer.encode_for_plan(&plan));
    assert_eq!(
        rows.len(),
        trace.tables[plan.result_node() as usize].rows.len()
    );
    (plan, answer)
}

fn rows(answer: &mut Answer) -> &mut Vec<Vec<Option<Term>>> {
    let Answer::Select { rows, .. } = answer else {
        panic!()
    };
    rows
}

#[test]
fn released_ordering_uses_the_proved_lexical_value() {
    let query = "SELECT ?x (?x > 0 AS ?positive) WHERE { ?s <urn:p> ?x }";
    let rdf =
        r#"<urn:a> <urn:p> "0.0000000000000000001"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#;
    let (plan, mut answer) = release(query, rdf);
    assert_eq!(plan.result_schema().variables.len(), 1);
    assert_eq!(rows(&mut answer)[0][1], Some(Literal::from(true).into()));
    rows(&mut answer)[0][1] = Some(Literal::from(false).into());
    assert_eq!(
        answer.encode_for_plan(&plan),
        Err(Error::Invalid("released expression".into()))
    );
}

#[test]
fn released_bindings_use_proved_operands_and_propagate_error() {
    let query = "SELECT ?alias ?ok ?x ?neg WHERE {
        VALUES ?x { 19 17 UNDEF 19 }
        BIND(?x AS ?alias) BIND((?alias >= 18) AS ?ok) BIND(!?ok AS ?neg)
    }";
    let (plan, mut answer) = release(query, "");
    assert_eq!(plan.result_schema().variables.len(), 1);
    let pkg = generate(&plan).unwrap();
    let src = &pkg.files[&format!("{}/src/main.nr", pkg.name)];
    assert!(!src.contains("closed_reads_"));
    let unbound = rows(&mut answer)
        .iter_mut()
        .find(|r| r[2].is_none())
        .unwrap();
    assert!(unbound.iter().all(Option::is_none));
    unbound[1] = Some(Literal::from(false).into());
    assert_eq!(
        answer.encode_for_plan(&plan),
        Err(Error::Invalid("released expression".into()))
    );

    let (plan, mut answer) = release("SELECT (1 < 2 AS ?yes) WHERE {VALUES ?x {1 1}}", "");
    assert!(plan.result_schema().variables.is_empty());
    assert_eq!(rows(&mut answer).len(), 2);
    rows(&mut answer)[1][0] = Some(Literal::from(false).into());
    assert!(answer.encode_for_plan(&plan).is_err());
}

#[test]
fn order_is_total_on_released_rows_and_the_statement_is_a_bag() {
    let (plan, mut answer) = release(
        "SELECT ?x ?s WHERE { VALUES (?x ?s) {(10 <urn:c>) (2 <urn:b>) (10 <urn:a>) (2 <urn:b>)} } ORDER BY DESC(?x) ?s",
        "",
    );
    let ordered = rows(&mut answer);
    assert_eq!(
        ordered[0],
        [Some(fixture::integer(10)), Some(fixture::iri("urn:a"))]
    );
    assert_eq!(ordered[2], ordered[3]);
    ordered.swap(0, 1);
    assert_eq!(
        answer.encode_for_plan(&plan),
        Err(Error::Invalid("result order".into()))
    );

    let (tie, mut tied) = release(
        "SELECT ?x ?s WHERE { VALUES (?x ?s) {(1 <urn:a>) (1 <urn:b>)} } ORDER BY ?x",
        "",
    );
    rows(&mut tied).reverse();
    assert!(tied.encode_for_plan(&tie).is_err());
    let (lexical, mut ordered) = release("SELECT ?s WHERE { VALUES ?s { 'a long lexical value with the same prefix B' 'a long lexical value with the same prefix A' } } ORDER BY ?s","");
    rows(&mut ordered).reverse();
    assert!(ordered.encode_for_plan(&lexical).is_err());
}

#[test]
fn set_semantics_apply_only_at_release() {
    {
        let query = "SELECT DISTINCT ?x WHERE { VALUES ?x { 2 1 } }";
        let (plan, mut answer) = release(query, "");
        assert!(plan.released_set());
        let table = rows(&mut answer);
        table.push(table[1].clone());
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("duplicate released binding".into()))
        );
        // The circuit proves DISTINCT below a slice. The release still says so.
        let sliced = lower(&format!("{query} LIMIT 1"), B).unwrap();
        assert!(!sliced.released_set() && sliced.released_distinct());
    }
    let (plan, mut answer) = release(
        "SELECT DISTINCT ?s (?s AS ?again) WHERE { ?s <urn:p> ?o }",
        "_:a <urn:p> <urn:a> .\n_:a <urn:p> <urn:b> .\n_:b <urn:p> <urn:b> .",
    );
    assert_eq!(rows(&mut answer).len(), 2);
    let other = rows(&mut answer)[1][0].clone();
    rows(&mut answer)[0][1] = other;
    assert!(answer.encode_for_plan(&plan).is_err());
}

#[test]
fn private_consumers_and_windows_are_barriers() {
    for q in [
        "SELECT ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)}",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y) FILTER(?y)}",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y) ?s <urn:q> ?y}",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)} ORDER BY ?y",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)} ORDER BY ?y LIMIT 1",
        "SELECT ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)} ORDER BY ?x LIMIT 1",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(EXISTS {?s <urn:q> ?x} AS ?y)}",
        "ASK {?s ?p ?x BIND(?x >= 18 AS ?y)}",
    ] {
        let p = lower(q, B).unwrap();
        assert!(
            p.nodes().iter().any(|n| matches!(
                n.operator,
                Operator::Closed(ClosedOperator::BindBoolean { .. })
            )),
            "{q}"
        );
    }
    for q in [
        "SELECT ?x WHERE {?s ?p ?x} ORDER BY ?s",
        "SELECT ?x WHERE {?s ?p ?x} ORDER BY ?x OFFSET 1",
    ] {
        let plan = lower(q, B).unwrap();
        assert!(matches!(
            plan.nodes().last().unwrap().operator,
            Operator::Ordered { .. }
        ));
    }
    for q in [
        "SELECT ?x WHERE { VALUES ?x {17 18 UNDEF} FILTER((?x >= 18 && true) || false) }",
        "SELECT ?x WHERE { VALUES (?x ?y) {(1 2) (2 0)} FILTER(?x >= ?y) }",
        "SELECT ?g (COUNT(*) AS ?n) WHERE { VALUES ?g {1 1 2} } GROUP BY ?g HAVING(COUNT(*) > 1)",
    ] {
        let (p, _) = release(q, "");
        assert!(p.nodes().iter().any(|n| matches!(
            n.operator,
            Operator::Filter(..) | Operator::Closed(ClosedOperator::Filter { .. })
        )));
    }
}

#[test]
fn folded_ebv_is_a_request_parameter_and_never_masks_error() {
    let (yes, mut a) = release("SELECT ?x WHERE { VALUES ?x { 1 } FILTER(1 < 2) }", "");
    let (no, mut b) = release("SELECT ?x WHERE { VALUES ?x { 1 } FILTER(2 < 1) }", "");
    assert_eq!(yes.hash(), no.hash());
    assert_eq!(generate(&yes).unwrap(), generate(&no).unwrap());
    assert_ne!(yes.parameters(), no.parameters());
    assert_eq!(rows(&mut a).len(), 1);
    assert!(rows(&mut b).is_empty());
    assert!(yes.nodes().iter().any(|n| matches!(
        n.operator,
        Operator::Filter(_, Expr::Term(Slot::Parameter(_)))
    )));
    release(
        "SELECT ?x WHERE { VALUES ?x { 1 2 } FILTER(?x = 1 || (2 > 3)) }",
        "",
    );
    release(
        "SELECT ?x WHERE { VALUES ?x { 1 2 } FILTER(!(1 < 'bad')) }",
        "",
    );
}

#[test]
fn hashes_commit_to_residuals_even_when_the_proved_columns_match() {
    let query = |op: &str, order: &str| {
        lower(
            &format!("SELECT ?x (?x {op} 2 AS ?y) WHERE {{ ?s <urn:p> ?x }} {order}"),
            B,
        )
        .unwrap()
    };
    let a = query(">", "ORDER BY ?x");
    for b in [
        query("<", "ORDER BY ?x"),
        query(">", "ORDER BY DESC(?x)"),
        query(">", ""),
    ] {
        assert_eq!(a.nodes(), b.nodes());
        assert_ne!(a.canonical_bytes(), b.canonical_bytes());
    }
    assert!(a
        .canonical_bytes()
        .starts_with(b"sparq.noir-query.plan\0\x12\0\0\0\0"));
    let untouched = lower("SELECT ?s WHERE {?s ?p ?x FILTER(?x>3)}", B).unwrap();
    assert!(untouched
        .canonical_bytes()
        .starts_with(b"sparq.noir-query.plan\0\x12\0\0\0\0"));
}

#[test]
fn hidden_numeric_keys_bind_the_private_comparator() {
    let direct = lower("SELECT ?s {?s <urn:p> ?v} ORDER BY ?v", B).unwrap();
    let absolute = lower("SELECT ?s {?s <urn:p> ?v} ORDER BY ABS(?v)", B).unwrap();
    let inline = lower("SELECT ?s {VALUES (?s ?v) {(1 2) (2 1)}} ORDER BY ?v", B).unwrap();
    for plan in [&direct, &absolute, &inline] {
        assert!(plan
            .canonical_bytes()
            .starts_with(b"sparq.noir-query.plan\0\x12"));
    }
    assert_ne!(direct.canonical_bytes(), absolute.canonical_bytes());
}

#[test]
fn released_boolean_connectives_preserve_sparql_errors() {
    let (plan, mut answer) = release(
        "SELECT ?x (?x >= 18 || true AS ?yes) (?x >= 18 && false AS ?no)
         WHERE { VALUES ?x { UNDEF 17 19 } }",
        "",
    );
    assert_eq!(plan.result_schema().variables.len(), 1);
    let table = rows(&mut answer);
    for row in table.iter() {
        assert_eq!(row[1], Some(Literal::from(true).into()));
        assert_eq!(row[2], Some(Literal::from(false).into()));
    }
    table[0][2] = None;
    assert_eq!(
        answer.encode_for_plan(&plan),
        Err(Error::Invalid("released expression".into()))
    );
}

#[test]
fn check_release() {
    let (plan, answer) = release(
        "SELECT DISTINCT ?x (?x AS ?copy) WHERE { VALUES ?x { 1 1 2 } }",
        "",
    );
    assert_eq!(plan.result_schema().variables.len(), 1);
    let mut wide = answer.clone();
    rows(&mut wide)[0].push(None);
    assert_eq!(
        wide.encode_for_plan(&plan),
        Err(Error::Invalid("result row width".into()))
    );
    let mut many = answer.clone();
    rows(&mut many).resize(5, vec![None; 2]);
    assert!(matches!(
        many.encode_for_plan(&plan),
        Err(Error::Capacity(_))
    ));
    let mut renamed = answer;
    let Answer::Select { variables, .. } = &mut renamed else {
        unreachable!()
    };
    variables.swap(0, 1);
    assert_eq!(
        renamed.encode_for_plan(&plan),
        Err(Error::Invalid("result variables".into()))
    );
    // Five private matches fit the scan. Only distinct released bindings
    // count against the four-row result bound.
    let facts = |objects: &str| {
        objects
            .chars()
            .enumerate()
            .map(|(i, o)| format!("<urn:{i}> <urn:p> <urn:{o}> .\n"))
            .collect::<String>()
    };
    let query = "SELECT DISTINCT ?x (?x AS ?copy) WHERE { ?s <urn:p> ?x }";
    let (plan, mut answer) = release(query, &facts("xxxxx"));
    let x = Some(fixture::iri("urn:x"));
    assert_eq!(*rows(&mut answer), vec![vec![x.clone(), x]]);
    let (data, _) = fixture::dataset(&facts("abcde"));
    assert!(matches!(
        evaluate(&plan, &data, &SuiteEncoder),
        Err(Error::Capacity(_))
    ));
}

#[test]
fn hidden_columns_do_not_break_ties_or_order_concat_members() {
    for query in [
        "SELECT ?x { ?hidden <urn:p> ?x } ORDER BY ('a'@fr)",
        "SELECT ?x { ?hidden <urn:p> ?x } ORDER BY ('a'@fr) LIMIT 1 OFFSET 1",
        "SELECT DISTINCT ?x { ?hidden <urn:p> ?x } ORDER BY ('a'@fr) LIMIT 1",
        "CONSTRUCT { <urn:s> <urn:q> ?x } WHERE { ?hidden <urn:p> ?x } ORDER BY ('a'@fr) LIMIT 1",
        "SELECT (GROUP_CONCAT(?x) AS ?v) { ?hidden <urn:p> ?x }",
    ] {
        let plan = lower(query, B).unwrap();
        let answers = [["a", "b"], ["b", "a"]].map(|[a, b]| {
            let rdf = format!("<urn:{a}> <urn:p> \"z\" .\n<urn:{b}> <urn:p> \"a\" .\n");
            let (data, terms) = fixture::dataset(&rdf);
            let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
            trace.release(&plan, &terms, &SuiteEncoder).unwrap()
        });
        assert_eq!(answers[0], answers[1], "{query}");
        if query.contains("GROUP_CONCAT") {
            assert_eq!(
                rows(&mut answers[0].clone())[0][0],
                Some(Literal::new_simple_literal("a z").into())
            );
        }
    }
}

#[test]
fn a_window_or_a_sort_keeps_the_computed_columns_in_the_circuit() {
    let rdf = [("a", 19), ("b", 17), ("c", 19), ("d", 3)]
        .map(|(s, n)| {
            format!("<urn:{s}> <urn:p> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
        })
        .concat();
    let columns = "?ok ?x ?again";
    let body = "{ ?s <urn:p> ?x BIND(?x >= 18 AS ?ok) BIND(?x AS ?again) }";
    for (query, distinct, sequence) in [
        (format!("SELECT {columns} {body} LIMIT 4"), false, false),
        (
            format!("SELECT DISTINCT {columns} {body} LIMIT 4"),
            true,
            false,
        ),
        (
            format!("SELECT REDUCED {columns} {body} LIMIT 4"),
            true,
            false,
        ),
        (
            format!("SELECT {columns} {body} ORDER BY ?x LIMIT 3"),
            false,
            true,
        ),
        (format!("SELECT {columns} {body} ORDER BY ?s"), false, true),
        (
            format!("SELECT {columns} {body} ORDER BY ?s OFFSET 1"),
            false,
            true,
        ),
        (
            format!("SELECT DISTINCT {columns} {body} ORDER BY DESC(?x) LIMIT 2"),
            true,
            true,
        ),
        (
            format!("SELECT DISTINCT {columns} {body} ORDER BY DESC(?x) OFFSET 1"),
            true,
            true,
        ),
    ] {
        let expected = query.replace("REDUCED", "DISTINCT");
        let (plan, mut answer) = release(&query, &rdf);
        assert_eq!(plan.released_distinct(), distinct, "{query}");
        assert_eq!(plan.result_schema().variables.len(), 3, "{query}");
        assert!(plan.nodes().iter().any(|n| matches!(
            n.operator,
            Operator::Closed(ClosedOperator::BindBoolean { .. })
        )));
        if sequence {
            fixture::assert_engine_sequence(&expected, &rdf, &answer);
        }
        generate(&plan).unwrap();
        let table = rows(&mut answer);
        table[1] = table[0].clone();
        assert_eq!(
            answer.encode_for_plan(&plan).err(),
            distinct.then(|| Error::Invalid("duplicate released binding".into())),
            "{query}"
        );
    }
    // A blank node keeps its label in a released alias.
    let (_, mut answer) = release(
        "SELECT ?copy ?o ?s { ?s <urn:p> ?o BIND(?s AS ?copy) } ORDER BY ?o LIMIT 2",
        "_:a <urn:p> <urn:2> .\n_:b <urn:p> <urn:1> .\n_:b <urn:p> <urn:3> .\n",
    );
    assert!(rows(&mut answer).iter().all(|row| row[0] == row[2]));
}

#[test]
fn private_scan_size_is_independent_of_the_released_window() {
    let query = "SELECT ?s WHERE { ?s <urn:p> ?k } ORDER BY ?k LIMIT 2 OFFSET 2";
    let rdf = (0..6)
        .map(|i| format!("<urn:s{i}> <urn:p> <urn:key{}> .\n", 5 - i))
        .collect::<String>();
    let (plan, answer) = release(query, &rdf);
    fixture::assert_engine_sequence(query, &rdf, &answer);
    let explicit = sparq_zk_query::plan_closed::with_row_bounds(
        plan.clone(),
        B,
        &vec![B.rows_per_table; plan.nodes().len()],
    )
    .unwrap();
    // The policy already covers the released window. It cannot shrink
    // the hidden scan or choose a different program from the same shape.
    assert_eq!(plan.hash(), explicit.hash());
    assert_eq!(generate(&plan).unwrap(), generate(&explicit).unwrap());
}

#[test]
fn explicit_buckets_preserve_private_reduction_inputs() {
    let rdf = (0..6)
        .map(|i| format!("<urn:s{i}> <urn:p> \"k\" .\n"))
        .collect::<String>();
    let (data, _) = fixture::dataset(&rdf);
    for query in [
        "SELECT ?s { ?s <urn:p> ?k } ORDER BY ?k LIMIT 1",
        "SELECT (GROUP_CONCAT(?k) AS ?out) { ?s <urn:p> ?k }",
        "ASK { _:blank <urn:p> ?k }",
        "ASK { <urn:s0> <urn:p>+ ?o }",
    ] {
        for ceiling in [4, 16] {
            let bounds = Bounds {
                rows_per_table: ceiling,
                ..B
            };
            let plan = lower(query, bounds).unwrap();
            let buckets = vec![2; plan.nodes().len()];
            let explicit =
                sparq_zk_query::plan_closed::with_row_bounds(plan, bounds, &buckets).unwrap();
            let trace = evaluate(&explicit, &data, &SuiteEncoder).unwrap();
            assert_eq!(trace.tables[0].rows.len(), 6, "{query}");
            assert_eq!(explicit.nodes()[0].output.capacity, 8);
            if matches!(trace.result, ResultValue::Select { .. }) {
                assert_eq!(explicit.result_schema().capacity, 2);
            }
        }
    }
}

#[test]
fn disclosed_order_compares_the_full_lexical_value() {
    let common = "é".repeat(128);
    let query =
        format!("SELECT ?k {{ VALUES ?k {{ '{common}c' '{common}b' '{common}a' }} }} ORDER BY ?k");
    let (plan, mut answer) = release(&query, "");
    fixture::assert_engine_sequence(&query, "", &answer);
    rows(&mut answer).swap(1, 2);
    assert_eq!(
        answer.encode_for_plan(&plan),
        Err(Error::Invalid("result order".into()))
    );
}

#[test]
fn released_order_matches_the_engine_sequence() {
    for query in [
        "SELECT ?k WHERE { VALUES ?k { 'a'@en 'b'@en } } ORDER BY DESC(?k)",
        "SELECT ?k WHERE { VALUES ?k { 'z'@fr 'a'@en 'y' 1 } } ORDER BY ?k",
        "SELECT ?k ?v WHERE { VALUES (?k ?v) { ('x'@fr 1) ('x'@en 2) } } ORDER BY ?k DESC(?v)",
        "SELECT ?k WHERE { VALUES ?k { 1.000000000000000002 1.000000000000000001 } } ORDER BY ?k",
    ] {
        let (plan, mut answer) = release(query, "");
        fixture::assert_engine_sequence(query, "", &answer);
        rows(&mut answer).swap(0, 1);
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("result order".into()))
        );
    }
}

/// Values of unlike kinds follow the canonical result's group order, numbers
/// before strings before booleans, whatever a presentation sent.
#[test]
fn released_order_of_unlike_values_follows_the_canonical_groups() {
    for (direction, expected) in [
        ("ASC", ["2", "10", "0", "true"]),
        ("DESC", ["true", "0", "10", "2"]),
    ] {
        let query =
            format!("SELECT ?k WHERE {{ VALUES ?k {{ '0' 10 2 true }} }} ORDER BY {direction}(?k)");
        let (plan, mut answer) = release(&query, "");
        let values: Vec<_> = rows(&mut answer)
            .iter()
            .map(|r| match &r[0] {
                Some(Term::Literal(l)) => l.value().to_owned(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(values, expected);
        answer.encode_for_plan(&plan).unwrap();
        rows(&mut answer).swap(0, 1);
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("result order".into()))
        );
    }
}

#[test]
fn released_language_comparisons_bind_true_for_negated_unequal_terms() {
    for expr in fixture::LANGUAGE_FILTERS {
        let query = format!("SELECT ?x ({expr} AS ?ok) WHERE {{ VALUES ?x {{ 'a'@en }} }}");
        let (plan, mut answer) = release(&query, "");
        assert_eq!(plan.result_schema().variables.len(), 1);
        assert_eq!(rows(&mut answer)[0][1], Some(Literal::from(true).into()));
        rows(&mut answer)[0][1] = None;
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("released expression".into()))
        );
    }
}

#[test]
fn released_language_equality_binds_false_and_preserves_unbound_errors() {
    for expression in ["?k = 'a'@en", "'a'@en = ?k", "?k IN ('a'@en, 'z'@fr)"] {
        let query = format!("SELECT ?k ({expression} AS ?same) WHERE {{ VALUES ?k {{ 'b'@en 'a'@fr 'a'@en UNDEF }} }}");
        let (plan, mut answer) = release(&query, "");
        assert_eq!(plan.result_schema().variables.len(), 1);
        for row in rows(&mut answer) {
            let expected = row[0].as_ref().map(|t| {
                Literal::from(
                    t == &Term::from(Literal::new_language_tagged_literal("a", "en").unwrap()),
                )
                .into()
            });
            assert_eq!(row[1], expected);
        }
        let changed = rows(&mut answer)
            .iter_mut()
            .find(|r| r[1] == Some(Literal::from(false).into()))
            .unwrap();
        changed[1] = None;
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("released expression".into()))
        );
    }
}

#[test]
fn closed_filter_folds_only_successful_public_arithmetic() {
    use sparq_zk_query::{closed_arith::Integer, plan_closed::Predicate};
    let filter = |expr: &str| {
        let query = format!("SELECT ?x WHERE {{ VALUES ?x {{ 1 3 UNDEF }} FILTER({expr}) }}");
        let (plan, mut answer) = release(&query, "");
        let predicate = plan
            .nodes()
            .iter()
            .find_map(|n| match &n.operator {
                Operator::Closed(ClosedOperator::Filter { predicate, .. }) => {
                    Some(predicate.clone())
                }
                _ => None,
            })
            .unwrap();
        (plan, predicate, rows(&mut answer).len())
    };
    let (yes, predicate, n) = filter("1 + 2 = 3");
    assert_eq!(n, 3);
    assert!(matches!(
        predicate,
        Predicate::Expression(Expr::Term(Slot::Parameter(_)))
    ));
    let (no, _, n) = filter("1 + 2 = 4");
    assert_eq!(n, 0);
    assert_eq!(yes.hash(), no.hash());
    assert_ne!(yes.parameters(), no.parameters());
    for expr in [
        "?x + 0 < 1 + 2",
        "?x + 0 < (0.25 - 1.5) * -2",
        "?x + (1 + 2) < 5",
    ] {
        let (plan, predicate, n) = filter(expr);
        assert_eq!(n, 1);
        let Predicate::Arithmetic(cmp) = predicate else {
            panic!("{expr}")
        };
        assert!(matches!(cmp.right, Integer::Term(Slot::Parameter(_))));
        assert!(
            matches!(cmp.left, Integer::Add(_, ref b) if matches!(**b, Integer::Term(Slot::Parameter(_))))
        );
        assert_ne!(yes.hash(), plan.hash());
    }
    let (three, _, _) = filter("?x + 0 < 1 + 2");
    let (four, _, _) = filter("?x + 0 < 1 + 3");
    assert_eq!(three.hash(), four.hash());
    assert_eq!(generate(&three).unwrap(), generate(&four).unwrap());
    assert_ne!(three.parameters(), four.parameters());
    let (wide, _, n) = filter("?x + 0 < 9000000000000000 + 2");
    assert_eq!(n, 2);
    assert_eq!(three.hash(), wide.hash());
    assert_ne!(three.parameters(), wide.parameters());
    // This larger decimal exceeds the scaled arithmetic range even with
    // the expanded integer profile. The public fallback binds its results.
    let (overflow, mut answer) = release(
        "SELECT ?x WHERE { VALUES ?x { 1 3 UNDEF } FILTER(?x + 0 < 90000000000000000000.0 + 2) }",
        "",
    );
    assert_ne!(three.hash(), overflow.hash());
    assert_eq!(rows(&mut answer).len(), 2);
    let (_, predicate, n) = filter("!(1 + 2 = 3 && 4 - 1 = 2)");
    assert_eq!(n, 3);
    assert!(matches!(
        predicate,
        Predicate::Expression(Expr::Term(Slot::Parameter(_)))
    ));
    for (expr, count) in [
        ("9000000000000000 + 1 = 0", 0),
        ("?x + 0 < 0.000000000000000001 * 0.1", 0),
        ("?x * 5000000000000000 < 1 + 2", 0),
        ("1 + 2 = 3 || ?x * 5000000000000000 < 3", 1),
    ] {
        let q = format!("SELECT ?x WHERE {{ VALUES ?x {{ 3 }} FILTER({expr}) }}");
        let (_, mut answer) = release(&q, "");
        assert_eq!(rows(&mut answer).len(), count, "{q}");
    }
}

#[test]
fn closed_folding_covers_graph_and_bind_but_preserves_table_reads() {
    use sparq_zk_query::plan_closed::Predicate;
    for query in [
        "SELECT ?x WHERE { GRAPH <urn:g> { ?s ?p ?x FILTER(1 + 2 = 3) } }",
        "SELECT ?x WHERE { VALUES ?x { 1 } BIND(1 + 2 = 3 AS ?ok) FILTER(?ok) }",
    ] {
        let plan = lower(query, B).unwrap();
        assert!(plan.nodes().iter().any(|node| matches!(&node.operator,
            Operator::Closed(ClosedOperator::Filter { predicate, .. } | ClosedOperator::BindBoolean { predicate, .. })
                if matches!(predicate, Predicate::Expression(Expr::Term(Slot::Parameter(_))))
        )), "{query}");
    }
    let query = "SELECT ?x WHERE { VALUES ?x { 1 } FILTER(EXISTS { <urn:s> <urn:p> <urn:o> } && 1 + 2 = 3) }";
    for (rdf, count) in [("", 0), ("<urn:s> <urn:p> <urn:o> .", 1)] {
        let (_, mut answer) = release(query, rdf);
        assert_eq!(rows(&mut answer).len(), count);
    }
}

#[test]
fn released_order_of_language_tagged_strings_has_no_value() {
    let query = "SELECT ?k WHERE { VALUES ?k { 'opaque'^^<urn:type> } } ORDER BY ?k";
    let plan = lower(query, B).unwrap();
    let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = Answer::release(&trace.result, &plan, &[], &SuiteEncoder).unwrap();
    assert_eq!(answer.encode_for_plan(&plan).unwrap(), trace.result);
    for later in ["'a'@en", "'c'@en", "'a'@fr", "'a'"] {
        let query =
            format!("SELECT ?k (?k > {later} AS ?later) WHERE {{ VALUES ?k {{ 'b'@en }} }}");
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
        let mut answer = Answer::release(&trace.result, &plan, &[], &SuiteEncoder).unwrap();
        // The operator table orders no such pair. The engine compares the text.
        assert_eq!(rows(&mut answer)[0][1], None, "{query}");
        rows(&mut answer)[0][1] = Some(Literal::from(true).into());
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("released expression".into()))
        );
    }
}

#[test]
fn disclosed_temporal_order_rechecks_offsets_and_complete_fractions() {
    let query = r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?v { VALUES ?v {
            "2000-01-01T00:00:00.0010000000000000001Z"^^xsd:dateTime
            "1999-12-31T20:30:00.001-03:30"^^xsd:dateTimeStamp
            "2000-01-01T00:00:00.001"^^xsd:dateTime
            "1999-12-31T24:00:00Z"^^xsd:dateTime
        } } ORDER BY ?v"#;
    let (plan, mut answer) = release(query, "");
    // The engine compares a dateTimeStamp by its instant. Here it follows the
    // dateTimes, and a dateTime without a zone is read in UTC.
    let order: Vec<_> = rows(&mut answer)
        .iter()
        .map(|row| match &row[0] {
            Some(Term::Literal(l)) => l.value().to_owned(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        order,
        [
            "1999-12-31T24:00:00Z",
            "2000-01-01T00:00:00.001",
            "2000-01-01T00:00:00.0010000000000000001Z",
            "1999-12-31T20:30:00.001-03:30",
        ]
    );
    for i in 0..3 {
        rows(&mut answer).swap(i, i + 1);
        assert_eq!(
            answer.encode_for_plan(&plan),
            Err(Error::Invalid("result order".into()))
        );
        rows(&mut answer).swap(i, i + 1);
    }
}

/// The labels are b0, b1, ... by first appearance in the presented rows,
/// whatever order the private table has.
#[test]
fn released_blank_nodes_are_numbered_as_presented() {
    let rdf = "<urn:d> <urn:p> _:n .\n<urn:c> <urn:p> _:m .\n<urn:b> <urn:p> _:n .\n\
               <urn:a> <urn:p> _:k .\n_:k <urn:q> _:m .\n";
    let label = |term: &Option<Term>| match term {
        Some(Term::BlankNode(b)) => b.as_str().to_owned(),
        other => panic!("{other:?}"),
    };
    for (query, column, expected) in [
        (
            "SELECT ?s ?o { ?s <urn:p> ?o }",
            1,
            vec!["b0", "b1", "b2", "b1"],
        ),
        (
            "SELECT ?s ?o { ?s <urn:p> ?o } ORDER BY DESC(?s)",
            1,
            vec!["b0", "b1", "b0", "b2"],
        ),
        (
            "SELECT DISTINCT ?o { ?s <urn:p> ?o }",
            0,
            vec!["b0", "b1", "b2"],
        ),
        (
            "SELECT ?o ?s { ?s <urn:p> ?o } ORDER BY ?s LIMIT 2",
            0,
            vec!["b0", "b1"],
        ),
        (
            "SELECT ?s ?o (isBlank(?o) AS ?b) { ?s <urn:p> ?o }",
            1,
            vec!["b0", "b1", "b2", "b1"],
        ),
    ] {
        let plan = lower(query, B).unwrap();
        let (data, terms) = fixture::dataset(rdf);
        let mut trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let mut answer = trace.release(&plan, &terms, &SuiteEncoder).unwrap();
        fixture::assert_engine(query, rdf, &trace.result);
        assert_eq!(
            trace.witness_result(&plan),
            answer.encode_for_plan(&plan),
            "{query}"
        );
        let labels: Vec<_> = rows(&mut answer)
            .iter()
            .map(|row| label(&row[column]))
            .collect();
        assert_eq!(labels, expected, "{query}");
        // Any other numbering of the same rows is refused.
        for rename in [["b1", "b0"], ["b0", "b3"]] {
            let mut altered = answer.clone();
            for term in rows(&mut altered).iter_mut().flatten() {
                if let Some(Term::BlankNode(b)) = term {
                    let name = match b.as_str() {
                        "b0" => rename[0],
                        "b1" => rename[1],
                        other => other,
                    };
                    *b = oxrdf::BlankNode::new_unchecked(name);
                }
            }
            assert_eq!(
                altered.encode_for_plan(&plan),
                Err(Error::Invalid("result blank-node label".into())),
                "{query}"
            );
        }
    }
}
