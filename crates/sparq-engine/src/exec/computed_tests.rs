use super::borrowed::{Computed, CASE_CHANGES};
#[cfg(feature = "parallel")]
use super::computed::parallel_block;
use super::computed::{evaluate, BLOCK};
use super::*;
use crate::{BudgetExceeded, PreparedQuery, QueryBudget, QueryFailure};
use spargebra::algebra::Function;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

/// A unary constructor takes precedence over a registered function. At other arities a
/// call with the same name can invoke the callback, so neither plan may speculate on it.
pub(super) fn with_registered_calls(graph: &Graph, check: impl FnOnce()) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = crate::FunctionRegistry::new();
    for name in ["urn:registered", xsd::INTEGER.as_str()] {
        let counter = calls.clone();
        registry.register(name, move |args| {
            counter.fetch_add(1, Relaxed);
            Ok(args[0].clone())
        });
    }
    crate::with_functions(&registry, || {
        check();
        assert_eq!(calls.load(Relaxed), 0);
        // The ordinary evaluator must actually dispatch both calls in this scope.
        let query = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
            SELECT (<urn:registered>(1) AS ?a) (xsd:integer(1, 2) AS ?b) WHERE {}";
        crate::query_json(graph, query).unwrap();
        assert_eq!(calls.load(Relaxed), 2);
    });
}

/// No small group needs a buffer. A large group can use workers, but the next block must
/// wait until the consumer has seen every result of the preceding one in order.
#[test]
fn bounded_pieces_preserve_member_order_and_worker_state() {
    for n in [7191, 51_234] {
        let rows: Vec<_> = (0..n).collect();
        let _scope = query_now::worker_install(Some(1234567));
        let pending = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let eval = |&r: &usize| {
            assert_eq!(query_now::snapshot(), Some(1234567));
            peak.fetch_max(pending.fetch_add(1, Relaxed) + 1, Relaxed);
            Ok(Computed::Value(Value::Num(Num::Int(r as i64))))
        };
        let mut seen = Vec::new();
        let ok = evaluate(&rows, 1, eval, &Default::default(), &mut None, |v, _| {
            let Computed::Value(Value::Num(Num::Int(r))) = v else {
                panic!("lost the member")
            };
            pending.fetch_sub(1, Relaxed);
            seen.push(r as usize);
            Ok(true)
        })
        .unwrap();
        assert!(ok);
        assert_eq!(seen, rows);
        assert_eq!(pending.load(Relaxed), 0);
        let parallel = cfg!(feature = "parallel") && n == 51_234;
        assert_eq!(peak.load(Relaxed), if parallel { 2048 } else { 1 });
    }
}

/// Cancel from the first evaluation and observe the typed reason before the next piece.
/// A deadline that has already expired prevents even the first evaluation.
#[test]
fn interruptions_stop_within_one_piece() {
    for n in [7191, 51_234] {
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = QueryBudget::cancelled_by(Arc::clone(&flag));
        let expired = QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..Default::default()
        };
        for (limit, why, expected) in [
            (expired, BudgetExceeded::Deadline, 0..=0),
            (cancel, BudgetExceeded::Cancelled, 1..=BLOCK),
        ] {
            let calls = AtomicUsize::new(0);
            budget::with_budget(&limit, || {
                let eval = |_: &()| {
                    flag.store(true, Relaxed);
                    calls.fetch_add(1, Relaxed);
                    Ok(Computed::Value(Value::Unbound))
                };
                assert!(evaluate(&vec![(); n], 1, eval, &Default::default(), &mut None, |_, _| Ok(true)).is_err());
                assert_eq!(budget::failure(), Some(QueryFailure::Budget(why)));
            });
            assert!(expected.contains(&calls.load(Relaxed)));
        }
    }
}

/// A large group can start workers of its own from within a worker.
#[cfg(feature = "parallel")]
#[test]
fn a_cancelled_nested_fold_reports_its_cause() {
    let flag = Arc::new(AtomicBool::new(false));
    let calls = AtomicUsize::new(0);
    budget::with_budget(&QueryBudget::cancelled_by(Arc::clone(&flag)), || {
        let group = |_| {
            let eval = |_: &()| {
                flag.store(true, Relaxed);
                calls.fetch_add(1, Relaxed);
                Ok(Computed::Value(Value::Unbound))
            };
            evaluate(&[(); PAR_THRESHOLD + 1], 1, eval, &Default::default(), &mut None, |_, _| Ok(true))
        };
        assert!(parallel_block(0..2, group).is_err());
        assert_eq!(
            budget::failure(),
            Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
        );
    });
}

/// An ordinary query can succeed at a cap below the fast plan's working set. Compare full
/// ordered rows and typed failures at both ends and across that boundary.
#[test]
fn computed_queries_respect_the_ordinary_limits() {
    let data: String = (0..520)
        .map(|n| format!("<urn:s{n}> <urn:p> 'name {n}' ; <urn:g> {} .\n", n % 13))
        .collect();
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let mut retried = false;
    for query in [
        "SELECT ?s ?v { ?s <urn:p> ?v } ORDER BY DESC(UCASE(?v)) (STRLEN(?v) + 1) LIMIT 37",
        "SELECT (COUNT(DISTINCT UCASE(?v)) AS ?c) (GROUP_CONCAT(STR(?v)) AS ?a) { ?s <urn:p> ?v }",
        "SELECT ?g (SUM(STRLEN(?v) * 2) AS ?n) (MIN(?s) AS ?a) (COUNT(DISTINCT ?v) AS ?d)
            (GROUP_CONCAT(?v) AS ?t) { ?s <urn:p> ?v ; <urn:g> ?g } GROUP BY ?g ORDER BY ?g",
        "SELECT ?s { ?s <urn:g> ?v FILTER(?v * 3 + 1 >= 5) } ORDER BY ?s",
    ] {
        let q = PreparedQuery::parse(query).unwrap();
        let run = |cap: &QueryBudget| {
            crate::query_prepared_with_budget_detailed(&graph, &q, cap).map(|r| (r.vars, r.rows))
        };
        let reference = run(&QueryBudget::unlimited()).unwrap();
        assert!(!reference.1.is_empty());
        for rows in [true, false] {
            let mut failed = false;
            let mut passed = false;
            for n in [0, 1, 37, 519, 520, 521, 4096, 8192, 16384, 65536, 1 << 20] {
                let cap = QueryBudget {
                    max_rows: rows.then_some(n),
                    max_bytes: (!rows).then_some(n),
                    ..Default::default()
                };
                let ordinary = crate::with_ordinary_plans(|| run(&cap));
                budget::RESTARTS.set(0);
                budget::COMPUTED_FALLBACK.set(None);
                let actual = run(&cap);
                let tries = budget::RESTARTS.take();
                assert!(tries <= 1);
                retried |= budget::COMPUTED_FALLBACK.take().is_some() && ordinary.is_ok();
                if let Ok(answer) = &actual {
                    assert_eq!(answer, &reference, "{query} {rows} {n}");
                    passed = true;
                } else {
                    assert_eq!(actual, ordinary, "{query} {rows} {n}");
                    let why = if rows {
                        BudgetExceeded::Rows
                    } else {
                        BudgetExceeded::Bytes
                    };
                    assert_eq!(actual.as_ref().unwrap_err(), &QueryFailure::Budget(why));
                    failed = true;
                }
                if ordinary.is_ok() || tries == 1 {
                    assert_eq!(actual, ordinary, "{query} {rows} {n}");
                }
            }
            assert!(failed && passed, "{query}");
        }
    }
    assert!(retried);
}

/// The index scan fits because it holds only group counts. A full retry would have to
/// materialize the input of that scan and would reject a query the original plan admits.
#[cfg(not(feature = "vectorized"))]
#[test]
fn a_computed_fallback_keeps_an_earlier_scan() {
    let data: String = (0..1800)
        .map(|n| format!("<urn:s{n}> <urn:g> {} .\n", n % 311))
        .collect();
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let cap = QueryBudget {
        max_bytes: Some(8192),
        ..Default::default()
    };
    for query in [
        "SELECT ?g (COUNT(*) AS ?n) WHERE { ?s <urn:g> ?g }
         GROUP BY ?g ORDER BY DESC(?n + 1) ?g LIMIT 17",
        "SELECT (COUNT(DISTINCT STR(?g)) AS ?total) WHERE {
            { SELECT ?g (COUNT(*) AS ?n) WHERE { ?s <urn:g> ?g } GROUP BY ?g }
         }",
    ] {
        let q = PreparedQuery::parse(query).unwrap();
        let run = |cap: &QueryBudget| {
            crate::query_prepared_with_budget_detailed(&graph, &q, cap).map(|r| (r.vars, r.rows))
        };
        let expected = run(&QueryBudget::unlimited()).unwrap();
        assert_eq!(
            crate::with_ordinary_plans(|| run(&cap)),
            Err(QueryFailure::Budget(BudgetExceeded::Bytes))
        );
        budget::RESTARTS.set(0);
        budget::COMPUTED_FALLBACK.set(None);
        assert_eq!(run(&cap), Ok(expected), "{query}");
        assert_eq!(
            budget::COMPUTED_FALLBACK.take(),
            Some(BudgetExceeded::Bytes)
        );
        assert_eq!(budget::RESTARTS.take(), 0);
    }
}

/// Only a new row or byte failure belongs to the speculative computation.
#[test]
fn computed_scratch_preserves_other_failures() {
    let flag = Arc::new(AtomicBool::new(false));
    let cap = QueryBudget {
        max_bytes: Some(100),
        cancel: Some(Arc::clone(&flag)),
        ..Default::default()
    };
    budget::with_query_budget(&cap, Default::default(), true, || {
        let err = "query budget exceeded (max-bytes)".to_owned();
        let result = budget::with_computed_scratch::<()>(true, || Err(err.clone()));
        assert_eq!(result, Err(err));
        assert_eq!(budget::failure(), None);
        budget::add_bytes(101);
        let mut entered = false;
        let result = budget::with_computed_scratch(true, || {
            entered = true;
            Ok(Some(()))
        });
        assert!(!entered);
        assert!(result.is_err());
        assert_eq!(
            budget::failure(),
            Some(QueryFailure::Budget(BudgetExceeded::Bytes))
        );
    });
    for over in [false, true] {
        budget::with_query_budget(&cap, Default::default(), true, || {
            let result = budget::with_computed_scratch(true, || {
                if over {
                    budget::charge_scratch(101);
                }
                flag.store(true, Relaxed);
                let check = budget::check(0);
                if !over {
                    // Cancellation already observed must survive a subsequent reset of the flag.
                    flag.store(false, Relaxed);
                }
                check?;
                Ok(Some(()))
            });
            flag.store(false, Relaxed);
            assert!(result.is_err());
            assert_eq!(
                budget::failure(),
                Some(QueryFailure::Budget(BudgetExceeded::Cancelled))
            );
        });
    }
}

fn strings() -> (Graph, Bindings) {
    let word = "abcdefgh".repeat(16);
    let data: String = (0..7000)
        .map(|i| format!("<urn:s> <urn:p> '{word}{i}' .\n"))
        .collect();
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let rows = graph.iter_ids().map(|t| Row::from_slice(&[t[2]])).collect();
    let b = Bindings::unsorted(vec![Variable::new_unchecked("v")], rows);
    (graph, b)
}

fn uppercase() -> Expression {
    Expression::FunctionCall(
        Function::UCase,
        vec![Expression::Variable(Variable::new_unchecked("v"))],
    )
}

/// The first group interns an answer before the second needs more space than is available.
/// The ordinary fold must start at the original vocabulary position and byte count.
#[cfg(not(feature = "vectorized"))]
#[test]
fn a_late_decline_restores_the_vocabulary() {
    let graph = Graph::load_str("<urn:s> <urn:p> 'abcdefgh' .", "turtle").unwrap();
    let id = graph.iter_ids().next().unwrap()[2];
    let g = Variable::new_unchecked("g");
    let rows = (0..300)
        .map(|i| Row::from_slice(&[dict::INLINE_BASE + u32::from(i != 0), id]))
        .collect();
    let b = Bindings::unsorted(vec![g.clone(), Variable::new_unchecked("v")], rows);
    let agg = AggregateExpression::FunctionCall {
        name: AggregateFunction::GroupConcat { separator: None },
        expr: uppercase(),
        distinct: false,
    };
    let aggs = [(Variable::new_unchecked("a"), agg)];
    let cap = QueryBudget {
        max_bytes: Some(3000),
        ..Default::default()
    };
    budget::with_query_budget(&cap, Default::default(), true, || {
        let mut local = LocalVocab::for_dataset(&graph);
        let seed = Term::Literal(Literal::new_simple_literal("existing"));
        let before = local.intern(seed.clone());
        let remaining = 3000 - 2 * local_term_bytes(&seed);
        CASE_CHANGES.set(0);
        let result =
            id_groups::try_group_rows(&graph, &mut local, &b, std::slice::from_ref(&g), &aggs);
        assert_eq!(result, Ok(None));
        assert_eq!(CASE_CHANGES.take(), 300);
        assert_eq!(budget::failure(), None);
        assert!(budget::scratch_fits(remaining));
        assert!(!budget::scratch_fits(remaining + 1));
        assert_eq!(local.ids.len(), 1);
        assert_eq!(local.ids.get(&seed), Some(&before));
        assert_eq!(local.terms, [seed]);
        assert_eq!(local.nums.len(), 1);
    });
}

/// Count the calls before the operator falls back. The original input and the rest of the
/// query's budget must still be available to the ordinary operator.
fn check_attempts(
    cap: QueryBudget,
    why: Option<BudgetExceeded>,
    calls: usize,
    mut try_plan: impl FnMut() -> Result<bool, String>,
) {
    CASE_CHANGES.set(0);
    budget::with_budget(&cap, || {
        assert_eq!(try_plan(), Ok(false));
        assert!(!budget::replanned());
        assert_eq!(budget::failure(), None);
    });
    assert_eq!(CASE_CHANGES.take(), 0);
    budget::COMPUTED_FALLBACK.set(None);
    budget::RESTARTS.set(0);
    budget::with_query_budget(&cap, Default::default(), true, || {
        assert_eq!(try_plan(), Ok(why.is_none()));
        assert_eq!(budget::COMPUTED_FALLBACK.take(), why);
        assert_eq!(budget::failure(), None);
        assert!(!budget::replanned());
    });
    assert_eq!(budget::RESTARTS.take(), 0);
    assert_eq!(CASE_CHANGES.take(), calls);
}

#[test]
fn sort_charges_all_slots_then_owned_text() {
    let (graph, b) = strings();
    let local = LocalVocab::for_dataset(&graph);
    let order = [
        (false, compile_expr(&uppercase(), &b, &local)),
        (true, compile_expr(&uppercase(), &b, &local)),
    ];
    let run = || {
        let mut input = Bindings::unsorted(b.vars.clone(), b.rows.clone());
        order_keys::try_order_ids(&graph, &local, &mut input, &order, 1, Some(1))
    };
    let n = b.rows.len();
    let slots = n * 2 * size_of::<Computed>();
    let bytes = |cap| QueryBudget {
        max_bytes: Some(cap),
        ..Default::default()
    };
    check_attempts(
        QueryBudget {
            max_rows: Some(n - 1),
            ..Default::default()
        },
        Some(BudgetExceeded::Rows),
        0,
        run,
    );
    check_attempts(bytes(slots - 1), Some(BudgetExceeded::Bytes), 0, run);
    check_attempts(bytes(slots), Some(BudgetExceeded::Bytes), BLOCK, run);
    check_attempts(
        bytes(slots + n * 150),
        Some(BudgetExceeded::Bytes),
        n + BLOCK,
        run,
    );
    check_attempts(bytes(slots + n * 300), None, 2 * n, run);

    // The compiled cast returns an owned literal. Its heap must count as well.
    let cast = Expression::FunctionCall(
        Function::Custom(xsd::STRING.into_owned()),
        vec![Expression::Variable(Variable::new_unchecked("v"))],
    );
    let order = [(false, compile_expr(&cast, &b, &local))];
    check_attempts(bytes(slots / 2), Some(BudgetExceeded::Bytes), 0, || {
        let mut input = Bindings::unsorted(b.vars.clone(), b.rows.clone());
        order_keys::try_order_ids(&graph, &local, &mut input, &order, 1, None)
    });
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn groups_charge_only_retained_values_and_count_every_member_once() {
    let (graph, mut b) = strings();
    let n = b.rows.len();
    let check = |input: &Bindings, name, distinct, cap, why, calls| {
        let agg = AggregateExpression::FunctionCall {
            name,
            expr: uppercase(),
            distinct,
        };
        let aggs = [(Variable::new_unchecked("a"), agg)];
        check_attempts(cap, why, calls, || {
            let mut local = LocalVocab::for_dataset(&graph);
            id_groups::try_group_rows(&graph, &mut local, input, &[], &aggs).map(|r| r.is_some())
        });
    };
    // The group numbers are still live when the member layout is allocated.
    let layout = QueryBudget {
        max_bytes: Some(2 * n * size_of::<u32>() - 1),
        ..Default::default()
    };
    check(
        &b,
        AggregateFunction::Count,
        false,
        layout,
        Some(BudgetExceeded::Bytes),
        0,
    );
    let cap = QueryBudget {
        max_bytes: Some(150_000),
        ..Default::default()
    };
    for name in [
        AggregateFunction::Count,
        AggregateFunction::Min,
        AggregateFunction::Max,
        AggregateFunction::Sample,
    ] {
        check(&b, name, false, cap.clone(), None, n);
    }
    let rows = QueryBudget {
        max_rows: Some(n - 1),
        ..Default::default()
    };
    check(
        &b,
        AggregateFunction::Count,
        false,
        rows,
        Some(BudgetExceeded::Rows),
        0,
    );
    check(
        &b,
        AggregateFunction::Count,
        true,
        cap.clone(),
        Some(BudgetExceeded::Bytes),
        BLOCK,
    );
    let concat = AggregateFunction::GroupConcat {
        separator: Some(".".into()),
    };
    // The text is refused at the member that would take it beyond the cap.
    let mut text = 0;
    let within = b.rows.iter().take_while(|row| {
        let member = graph.dict().term(row[0]);
        let Term::Literal(l) = member else { panic!("{member}") };
        text += l.value().len() + usize::from(text > 0);
        text <= 150_000
    });
    let calls = within.count() + 1;
    assert!(calls < BLOCK);
    #[cfg(feature = "parallel")]
    assert!(n < PAR_THRESHOLD);
    check(
        &b,
        concat,
        false,
        cap.clone(),
        Some(BudgetExceeded::Bytes),
        calls,
    );
    let repeated = b.rows[0].clone();
    b.rows.fill(repeated);
    check(&b, AggregateFunction::Count, true, cap, None, n);
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn distinct_keys_count_even_when_the_concat_has_no_answer() {
    let data: String = (0..16)
        .map(|i| format!("<urn:s> <urn:p> <<( <urn:x> <urn:y> {i} )>> .\n"))
        .collect();
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let rows = graph.iter_ids().map(|t| Row::from_slice(&[t[2]])).collect();
    let var = Variable::new_unchecked("v");
    let b = Bindings::unsorted(vec![var.clone()], rows);
    for distinct in [false, true] {
        let agg = AggregateExpression::FunctionCall {
            name: AggregateFunction::GroupConcat { separator: None },
            expr: Expression::Coalesce(vec![Expression::Variable(var.clone())]),
            distinct,
        };
        let aggs = [(Variable::new_unchecked("a"), agg)];
        let cap = QueryBudget {
            max_bytes: Some(512),
            ..Default::default()
        };
        check_attempts(cap, distinct.then_some(BudgetExceeded::Bytes), 0, || {
            let mut local = LocalVocab::for_dataset(&graph);
            let result = id_groups::try_group_rows(&graph, &mut local, &b, &[], &aggs)?;
            if let Some(rows) = &result {
                assert_eq!(rows[0][0], NO_ID);
            }
            Ok(result.is_some())
        });
    }
}

/// Eligibility checks must leave the retry available to later operators in the same query.
#[test]
fn a_declined_expression_does_not_select_a_plan() {
    let graph = Graph::load_str("<urn:s> <urn:p> true .", "turtle").unwrap();
    let id = graph.iter_ids().next().unwrap()[2];
    let var = Variable::new_unchecked("v");
    let mut b = Bindings::unsorted(vec![var.clone()], vec![Row::from_slice(&[id]); 300]);
    for (strict, temporal) in [(false, None), (false, Some((-5, 5))), (true, None)] {
        let cap = QueryBudget {
            max_rows: Some(500),
            strict_numeric_capacity: strict,
            temporal_year_range: temporal,
            ..Default::default()
        };
        budget::with_query_budget(&cap, Default::default(), true, || {
            let local = LocalVocab::for_dataset(&graph);
            let mut order = vec![(false, compile_expr(&uppercase(), &b, &local))];
            if !strict && temporal.is_none() {
                order.push((true, CompiledExpr::Var(Some(0))));
            }
            assert!(!order_keys::try_order_ids(&graph, &local, &mut b, &order, 1, None).unwrap());
            assert!(!budget::replanned());
            #[cfg(not(feature = "vectorized"))]
            {
                let mut local = local;
                let expr = if !strict && temporal.is_none() {
                    Expression::FunctionCall(Function::Rand, vec![])
                } else {
                    uppercase()
                };
                let agg = AggregateExpression::FunctionCall {
                    name: AggregateFunction::Count,
                    expr,
                    distinct: false,
                };
                let aggs = [(var.clone(), agg)];
                assert!(
                    id_groups::try_group_rows(&graph, &mut local, &b, &[], &aggs)
                        .unwrap()
                        .is_none()
                );
                assert!(!budget::replanned());
            }
        });
    }
}

/// Borrowed text stays borrowed through the operator. Only a selected string or IRI needs a
/// term when its result enters the vocabulary.
#[test]
fn text_results_only_materialize_for_selected_answers() {
    let graph = Graph::load_str_compressed(
        r#"<urn:s> <urn:p> "a", "a"@en, "a"@en--rtl, "a"@en--ltr, "a"@fr ."#,
        "turtle",
    )
    .unwrap();
    let local = LocalVocab::for_dataset(&graph);
    let ids: Vec<_> = graph.iter_ids().map(|t| t[2]).collect();
    let vars = vec![Variable::new_unchecked("v")];
    let rows = ids
        .iter()
        .cycle()
        .take(512)
        .map(|&id| Row::from_slice(&[id]))
        .collect();
    let mut b = Bindings::unsorted(vars, rows);
    let expr =
        |f| Expression::FunctionCall(f, vec![Expression::Variable(Variable::new_unchecked("v"))]);
    let order = [Function::UCase, Function::Datatype, Function::Str]
        .map(|f| (false, compile_expr(&expr(f), &b, &local)));
    borrowed::MATERIALIZED.set(0);
    assert!(order_keys::try_order_ids(&graph, &local, &mut b, &order, 1, None).unwrap());
    assert_eq!(borrowed::MATERIALIZED.take(), 0);
    #[cfg(not(feature = "vectorized"))]
    {
        let mut local = local;
        for (function, distinct_count) in [(Function::UCase, 5), (Function::Datatype, 3)] {
            let aggs: Vec<_> = [
                AggregateFunction::Count,
                AggregateFunction::Min,
                AggregateFunction::Max,
                AggregateFunction::Sample,
                AggregateFunction::GroupConcat { separator: None },
            ]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let agg = AggregateExpression::FunctionCall {
                    name,
                    expr: expr(function.clone()),
                    distinct: true,
                };
                (Variable::new_unchecked(format!("a{i}")), agg)
            })
            .collect();
            let got = id_groups::try_group_rows(&graph, &mut local, &b, &[], &aggs)
                .unwrap()
                .unwrap();
            assert_eq!(borrowed::MATERIALIZED.take(), 3);
            assert_eq!(got[0][0], dict::INLINE_BASE + distinct_count);
            let input = Bindings::unsorted(b.vars.clone(), b.rows.clone());
            let expected = group_aggregate_general(&graph, &mut local, input, &[], &aggs).unwrap();
            assert_eq!(got, expected.rows);
        }
    }
}

/// A capped worker must count the values waiting for the fold alongside previously retained
/// bytes. A failure at that point discards the block without consuming it.
#[cfg(feature = "parallel")]
#[test]
fn pending_worker_values_share_the_byte_cap() {
    let rows = vec![(); 51_234];
    let before = 90_000;
    let fixed = BLOCK * size_of::<Computed>();
    let text = 32;
    let bytes = before + fixed + BLOCK * text;
    let cap = QueryBudget {
        max_bytes: Some(bytes - 1),
        ..Default::default()
    };
    let calls = AtomicUsize::new(0);
    let mut consumed = 0;
    budget::RESTARTS.set(0);
    budget::with_query_budget(&cap, Default::default(), true, || {
        if budget::keep_ordinary_plan() {
            return;
        }
        let eval = |_: &()| {
            calls.fetch_add(1, Relaxed);
            Ok(Computed::Text("a".repeat(text).into(), None))
        };
        let result = evaluate(&rows, 1, eval, &Default::default(), &mut Some(before), |_, _| {
            consumed += 1;
            Ok(true)
        });
        assert!(result.is_err());
        assert_eq!(
            budget::failure(),
            Some(QueryFailure::Budget(BudgetExceeded::Bytes))
        );
    });
    assert_eq!(budget::RESTARTS.take(), 1);
    assert_eq!(calls.load(Relaxed), BLOCK);
    assert_eq!(consumed, 0);

    // With exactly enough space, every piece reuses the same temporary allowance.
    let fits = QueryBudget {
        max_bytes: Some(bytes),
        ..Default::default()
    };
    budget::with_query_budget(&fits, Default::default(), true, || {
        assert!(!budget::keep_ordinary_plan());
        let eval = |_: &()| Ok(Computed::Text("a".repeat(text).into(), None));
        let ok = evaluate(&rows, 1, eval, &Default::default(), &mut Some(before), |_, _| {
            consumed += 1;
            Ok(true)
        });
        assert_eq!(ok, Ok(true));
    });
    assert_eq!(consumed, rows.len());

    // Moving each value into the first block's retained results frees its pending text.
    // Keeping one extra byte per value must stop before a second block is evaluated.
    let numbered: Vec<_> = (0..rows.len()).collect();
    for extra in [0, 1] {
        calls.store(0, Relaxed);
        budget::with_query_budget(&fits, Default::default(), true, || {
            if budget::keep_ordinary_plan() {
                return;
            }
            let eval = |&r: &usize| {
                calls.fetch_add(1, Relaxed);
                Ok(if r < BLOCK {
                    Computed::Text("a".repeat(text).into(), None)
                } else {
                    Computed::Value(Value::Unbound)
                })
            };
            let result = evaluate(&numbered, 1, eval, &Default::default(), &mut Some(before), |v, live| {
                if matches!(v, Computed::Text(..)) {
                    *live.as_mut().unwrap() += text + extra;
                }
                Ok(true)
            });
            assert_eq!(result.is_err(), extra == 1);
            let why = QueryFailure::Budget(BudgetExceeded::Bytes);
            assert_eq!(budget::failure(), (extra == 1).then_some(why));
        });
        assert_eq!(
            calls.load(Relaxed),
            if extra == 0 { rows.len() } else { BLOCK }
        );
    }
}
