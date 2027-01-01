//! `integers` against the ordinary evaluation, which a call to `BOUND` around the same
//! expression brings back.
use super::*;
use crate::QueryBudget;

const VARS: [&str; 3] = ["a", "b", "c"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

fn var(i: usize) -> Expression {
    Expression::Variable(Variable::new_unchecked(VARS[i]))
}

fn literal(value: &str, datatype: oxrdf::NamedNodeRef) -> Expression {
    Expression::Literal(Literal::new_typed_literal(value, datatype))
}

fn integer(n: i64) -> Expression {
    literal(&n.to_string(), xsd::INTEGER)
}

/// The same values, never from a program.
fn ordinary(e: &Expression) -> Expression {
    let bound = || Box::new(Expression::Bound(Variable::new_unchecked("a")));
    let test = Expression::Or(bound(), Box::new(Expression::Not(bound())));
    Expression::If(Box::new(test), Box::new(e.clone()), Box::new(e.clone()))
}

fn number(rng: &mut Rng, depth: usize) -> Expression {
    let two = |rng: &mut Rng| (Box::new(number(rng, depth - 1)), Box::new(number(rng, depth - 1)));
    match if depth == 0 { rng.below(6) } else { rng.below(12) } {
        0..=3 => var(rng.below(3)),
        4 => integer([0, 1, 2, 7, 100, -1, -3, 1 << 40, i64::MAX, i64::MIN][rng.below(10)]),
        5 => integer(rng.below(12) as i64),
        6 => Expression::UnaryMinus(two(rng).0),
        7 => Expression::UnaryPlus(two(rng).0),
        8 => {
            let (a, b) = two(rng);
            Expression::Add(a, b)
        }
        9 => {
            let (a, b) = two(rng);
            Expression::Subtract(a, b)
        }
        10 => {
            let (a, b) = two(rng);
            Expression::Multiply(a, b)
        }
        _ => {
            let (a, b) = two(rng);
            Expression::If(Box::new(truth(rng, depth - 1)), a, b)
        }
    }
}

fn truth(rng: &mut Rng, depth: usize) -> Expression {
    if depth > 0 && rng.below(3) == 0 {
        let (a, b) = (Box::new(truth(rng, depth - 1)), Box::new(truth(rng, depth - 1)));
        return match rng.below(4) {
            0 => Expression::And(a, b),
            1 => Expression::Or(a, b),
            2 => Expression::Not(a),
            _ => Expression::If(Box::new(truth(rng, depth - 1)), a, b),
        };
    }
    let depth = depth.saturating_sub(1);
    let (a, b) = (Box::new(number(rng, depth)), Box::new(number(rng, depth)));
    match rng.below(6) {
        0 => Expression::Less(a, b),
        1 => Expression::LessOrEqual(a, b),
        2 => Expression::Greater(a, b),
        3 => Expression::GreaterOrEqual(a, b),
        4 => Expression::Equal(a, b),
        _ => Expression::Not(Box::new(Expression::Equal(a, b))),
    }
}

/// Numbers that a program cannot read, and other terms.
fn others() -> Graph {
    let values = [
        "-1", "-7", "1073741824", "9223372036854775807", "-9223372036854775808",
        "92233720368547758070", "2.0", "2.5", "1e0", "'3'", "'01'^^xsd:integer", "'2'^^xsd:int",
        "'1'^^xsd:float", "'x'^^xsd:integer", "true", "<urn:o>", "_:b",
    ];
    let data = format!(
        "@prefix xsd: <http://www.w3.org/2001/XMLSchema#> . <urn:s> <urn:p> {} .",
        values.join(", ")
    );
    Graph::load_str(&data, "turtle").unwrap()
}

/// A table whose cells are small integers, but for one in `rare` cells.
fn table(graph: &Graph, rng: &mut Rng, rows: usize, rare: Option<usize>) -> Bindings {
    let others: Vec<Id> = graph.iter_ids().map(|t| t[2]).chain([NO_ID]).collect();
    let cell = |rng: &mut Rng| {
        if rare.is_some_and(|rare| rng.below(rare) == 0) {
            return others[rng.below(others.len())];
        }
        let limit = if rng.below(20) == 0 { 1 << 30 } else { 12 };
        dict::INLINE_BASE + rng.below(limit) as Id
    };
    let rows = (0..rows).map(|_| Row::from_iter([cell(rng), cell(rng), cell(rng)])).collect();
    Bindings::unsorted(VARS.map(Variable::new_unchecked).to_vec(), rows)
}

/// Terms do not depend on the order in which new ones got their IDs.
fn terms(graph: &Graph, local: &LocalVocab, rows: &[Row]) -> Vec<Vec<Option<Term>>> {
    rows.iter().map(|row| row.iter().map(|&id| term_of(graph, local, id)).collect()).collect()
}

fn filtered(graph: &Graph, b: &Bindings, e: &Expression) -> Vec<Row> {
    let mut b = Bindings::unsorted(b.vars.clone(), b.rows.clone());
    apply_filter(graph, &LocalVocab::for_dataset(graph), &mut b, e).unwrap();
    b.rows
}

fn bound(graph: &Graph, b: &Bindings, e: &Expression) -> Vec<Vec<Option<Term>>> {
    let mut local = LocalVocab::for_dataset(graph);
    let b = Bindings::unsorted(b.vars.clone(), b.rows.clone());
    let b = extend_bindings(graph, &mut local, b, &Variable::new_unchecked("new"), e).unwrap();
    terms(graph, &local, &b.rows)
}

/// How many programs were built, and how many expressions were tried.
fn compare(seed: u64, runs: usize, rows: usize, rare: Option<usize>) -> (usize, usize) {
    let graph = others();
    let local = LocalVocab::for_dataset(&graph);
    let mut rng = Rng(seed);
    let mut built = 0;
    for run in 0..runs {
        let b = table(&graph, &mut rng, rows, rare);
        let depth = 1 + rng.below(4);
        let small = |row: &Row| row.iter().all(|&id| dict::is_inline(id));

        let e = truth(&mut rng, depth);
        let compiled = compile_expr(&e, &b, &local);
        let decided = integers::verdicts(&compiled, &b.rows, 1).unwrap();
        if !decided.is_empty() {
            built += 1;
            assert_eq!(decided.len(), rows);
            assert!(b.rows.iter().zip(&decided).all(|(row, d)| d.is_some() || !small(row)));
        }
        assert_eq!(filtered(&graph, &b, &e), filtered(&graph, &b, &ordinary(&e)), "{run}: {e}");

        let e = number(&mut rng, depth);
        let ids = integers::ids(&compile_expr(&e, &b, &local), &b.rows, 1).unwrap();
        built += usize::from(!ids.is_empty());
        assert_eq!(bound(&graph, &b, &e), bound(&graph, &b, &ordinary(&e)), "{run}: {e}");
    }
    (built, 2 * runs)
}

#[test]
fn filters_and_bind_match_the_ordinary_evaluation() {
    for (seed, rows, rare) in [(1, 16, None), (2, 700, None), (3, 700, Some(400)), (4, 60, Some(4)), (5, 257, Some(40))] {
        let (built, tried) = compare(seed, 150, rows, rare);
        assert!(built > tried / 3, "only {built} programs for {tried} expressions");
    }
}

#[cfg(feature = "parallel")]
#[test]
fn several_threads_keep_the_order_of_rows() {
    for rare in [None, Some(5000)] {
        let (built, _) = compare(6, 3, PAR_THRESHOLD + 700, rare);
        assert!(built > 0);
    }
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn aggregates_match_the_ordinary_evaluation() {
    use AggregateFunction as F;
    let graph = others();
    let mut rng = Rng(7);
    for run in 0..200 {
        let rare = [None, Some(2000), Some(10)][rng.below(3)];
        let rows = [1, 15, 16, 300, 2500][rng.below(5)];
        let b = table(&graph, &mut rng, rows, rare);
        let depth = 1 + rng.below(3);
        let e = number(&mut rng, depth);
        let distinct = rng.below(4) == 0;
        let results = |e: &Expression| {
            let aggregates: Vec<_> = [F::Count, F::Sum, F::Avg, F::Min, F::Max, F::Sample, F::GroupConcat { separator: None }]
                .into_iter()
                .enumerate()
                .map(|(i, name)| {
                    let agg = AggregateExpression::FunctionCall { name, expr: e.clone(), distinct };
                    (Variable::new_unchecked(format!("r{i}")), agg)
                })
                .collect();
            let by: &[Variable] = if run % 2 == 0 { &b.vars[..1] } else { &[] };
            let mut results = Vec::new();
            // Together, and each on its own: a list that needs every member's value keeps the others.
            for aggregates in aggregates.chunks(1).chain([&aggregates[..]]) {
                let mut local = LocalVocab::for_dataset(&graph);
                let rows = id_groups::try_group_rows(&graph, &mut local, &b, by, aggregates).unwrap().unwrap();
                results.push(terms(&graph, &local, &rows));
            }
            results
        };
        assert_eq!(results(&e), results(&ordinary(&e)), "{run}: {e}, distinct {distinct}");
    }
}

fn builds(e: &Expression, rows: usize) -> bool {
    let graph = others();
    let b = table(&graph, &mut Rng(1), rows, None);
    let compiled = compile_expr(e, &b, &LocalVocab::for_dataset(&graph));
    !integers::verdicts(&compiled, &b.rows, 1).unwrap().is_empty()
        || !integers::ids(&compiled, &b.rows, 1).unwrap().is_empty()
}

#[test]
fn what_declines() {
    let add = |a, b| Expression::Add(Box::new(a), Box::new(b));
    let times = |a, b| Expression::Multiply(Box::new(a), Box::new(b));
    let less = |a, b| Expression::Less(Box::new(a), Box::new(b));
    let half = || literal("0.5", xsd::DECIMAL);
    let square = || times(var(0), var(1));

    for e in [
        add(var(0), integer(1)),
        less(var(0), var(1)),
        less(square(), integer(-5)),
        // 2^60 * 7 fits, and so does the least value.
        times(square(), integer(7)),
        times(square(), integer(-8)),
        Expression::Equal(Box::new(var(0)), Box::new(literal("007", xsd::INTEGER))),
    ] {
        assert!(builds(&e, 16), "{e}");
        assert!(!builds(&e, 15), "too few rows for {e}");
        assert!(!builds(&ordinary(&e), 16));
    }
    let deep = |n| (0..n).fold(var(0), |e, _| add(e, integer(1)));
    assert!(builds(&deep(31), 16));
    let either = |a, b| Expression::If(Box::new(less(var(0), var(1))), Box::new(a), Box::new(b));
    let large = || integer(1 << 40);
    for e in [
        deep(32),
        times(either(integer(1), large()), large()),
        times(either(large(), integer(1)), large()),
        times(either(integer(1), integer(-1 << 40)), large()),
        var(0),
        integer(3),
        add(var(0), half()),
        less(var(0), literal("5", xsd::DOUBLE)),
        less(var(0), literal("x", xsd::INTEGER)),
        less(var(0), literal("5", xsd::STRING)),
        // The greatest value does not fit.
        times(square(), integer(9)),
        times(square(), square()),
        add(integer(i64::MAX), var(0)),
        Expression::UnaryMinus(Box::new(integer(i64::MIN))),
        Expression::Divide(Box::new(var(0)), Box::new(integer(2))),
        Expression::SameTerm(Box::new(var(0)), Box::new(var(1))),
        Expression::FunctionCall(spargebra::algebra::Function::Abs, vec![var(0)]),
        Expression::Variable(Variable::new_unchecked("unknown")),
        less(var(0), Expression::Variable(Variable::new_unchecked("unknown"))),
        // Integers and truth values don't mix.
        Expression::Not(Box::new(var(0))),
        Expression::UnaryPlus(Box::new(less(var(0), var(1)))),
        add(less(var(0), var(1)), integer(1)),
        Expression::Equal(Box::new(less(var(0), var(1))), Box::new(less(var(1), var(2)))),
        Expression::And(Box::new(less(var(0), var(1))), Box::new(var(2))),
        Expression::If(Box::new(var(0)), Box::new(var(1)), Box::new(var(2))),
        Expression::If(Box::new(less(var(0), var(1))), Box::new(var(1)), Box::new(less(var(1), var(2)))),
    ] {
        assert!(!builds(&e, 16), "{e}");
    }
}

/// Comparing nodes should not take a second pass.
#[test]
fn columns_that_start_with_other_terms_decline() {
    let graph = others();
    let mut b = table(&graph, &mut Rng(1), 300, None);
    let e = Expression::Equal(Box::new(var(0)), Box::new(var(1)));
    let e = compile_expr(&e, &b, &LocalVocab::for_dataset(&graph));
    for row in &mut b.rows[..15] {
        row[1] = NO_ID;
    }
    assert_eq!(integers::verdicts(&e, &b.rows, 1).unwrap().len(), 300);
    b.rows[15][1] = NO_ID;
    assert!(integers::verdicts(&e, &b.rows, 1).unwrap().is_empty());
}

#[test]
fn modes_that_look_at_every_term_decline() {
    let e = Expression::Add(Box::new(var(0)), Box::new(integer(1)));
    let strict = QueryBudget { strict_numeric_capacity: true, ..Default::default() };
    budget::with_budget(&strict, || assert!(!builds(&e, 16)));
    budget::with_budget(&QueryBudget::default(), || assert!(builds(&e, 16)));
}

#[test]
fn a_program_stops_with_the_query() {
    let graph = others();
    let b = table(&graph, &mut Rng(1), 5000, None);
    let local = LocalVocab::for_dataset(&graph);
    let e = compile_expr(&Expression::Less(Box::new(var(0)), Box::new(var(1))), &b, &local);
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let budget = QueryBudget { cancel: Some(cancelled), ..Default::default() };
    budget::with_budget(&budget, || assert!(integers::verdicts(&e, &b.rows, 1).is_err()));
}
