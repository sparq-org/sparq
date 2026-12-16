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
    let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
    fixture::assert_engine(query, rdf, &trace.result);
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
        let sliced = lower(&format!("{query} LIMIT 1"), B).unwrap();
        assert!(!sliced.released_set());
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
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)} LIMIT 1",
        "SELECT ?x ?y WHERE {?s ?p ?x BIND(?x >= 18 AS ?y)} ORDER BY ?y",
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
        .starts_with(b"sparq.noir-query.plan\0\x07"));
    let untouched = lower("SELECT ?s WHERE {?s ?p ?x FILTER(?x>3)}", B).unwrap();
    assert!(untouched
        .canonical_bytes()
        .starts_with(b"sparq.noir-query.plan\0\x06"));
}

#[test]
fn hidden_numeric_keys_bind_the_private_comparator() {
    let direct = lower("SELECT ?s {?s <urn:p> ?v} ORDER BY ?v", B).unwrap();
    let absolute = lower("SELECT ?s {?s <urn:p> ?v} ORDER BY ABS(?v)", B).unwrap();
    let inline = lower("SELECT ?s {VALUES (?s ?v) {(1 2) (2 1)}} ORDER BY ?v", B).unwrap();
    for plan in [&direct, &absolute, &inline] {
        assert!(plan
            .canonical_bytes()
            .starts_with(b"sparq.noir-query.plan\0\x0c"));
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
    let (data, _) = fixture::dataset(
        "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:x> .\n<urn:c> <urn:p> <urn:x> .\n<urn:d> <urn:p> <urn:x> .\n<urn:e> <urn:p> <urn:x> .",
    );
    let plan = lower(
        "SELECT DISTINCT ?x (?x AS ?copy) WHERE { ?s <urn:p> ?x }",
        B,
    )
    .unwrap();
    assert!(matches!(
        evaluate(&plan, &data, &SuiteEncoder),
        Err(Error::Capacity(_))
    ));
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
    assert_ne!(plan.hash(), explicit.hash());
    assert_ne!(generate(&plan).unwrap(), generate(&explicit).unwrap());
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
        "SELECT ?k WHERE { VALUES ?k { '0' 10 2 true } } ORDER BY DESC(?k)",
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
    let overflow = lower(
        "SELECT ?x WHERE { VALUES ?x { 1 3 UNDEF } FILTER(?x + 0 < 9000000000000000 + 2) }",
        B,
    )
    .unwrap();
    assert_ne!(three.hash(), overflow.hash());
    assert!(matches!(
        evaluate(&overflow, &[], &SuiteEncoder),
        Err(Error::Capacity(_))
    ));
    let (_, predicate, n) = filter("!(1 + 2 = 3 && 4 - 1 = 2)");
    assert_eq!(n, 3);
    assert!(matches!(
        predicate,
        Predicate::Expression(Expr::Term(Slot::Parameter(_)))
    ));
    for expr in [
        "9000000000000000 + 1 = 0",
        "?x + 0 < 0.000000000000000001 * 0.1",
        "?x * 5000000000000000 < 1 + 2",
        "1 + 2 = 3 || ?x * 5000000000000000 < 3",
    ] {
        let q = format!("SELECT ?x WHERE {{ VALUES ?x {{ 3 }} FILTER({expr}) }}");
        let plan = lower(&q, B).unwrap();
        assert!(
            matches!(evaluate(&plan, &[], &SuiteEncoder), Err(Error::Capacity(_))),
            "{q}"
        );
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
fn released_comparisons_use_lexical_fallback_for_opaque_terms() {
    let query = "SELECT ?k WHERE { VALUES ?k { 'opaque'^^<urn:type> } } ORDER BY ?k";
    let plan = lower(query, B).unwrap();
    let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
    let answer = Answer::release(&trace.result, &plan, &[], &SuiteEncoder).unwrap();
    assert_eq!(answer.encode_for_plan(&plan).unwrap(), trace.result);
    let query = "SELECT ?k (?k > 'a'@en AS ?later) WHERE { VALUES ?k { 'b'@en } }";
    let plan = lower(query, B).unwrap();
    assert!(matches!(evaluate(&plan, &[], &SuiteEncoder),
        Err(Error::Unsupported(reason)) if reason.contains("language-tagged")));
}
