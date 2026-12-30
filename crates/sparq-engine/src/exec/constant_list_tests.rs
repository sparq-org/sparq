use super::constant_list::INDEXED;
use super::*;
use crate::QueryBudget;
use oxrdf::{BlankNode, NamedNode, Triple};

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// Values of every kind, with several spellings of the same number.
const VALUES: &str = r#":a :b :c "a" "b" "1" "" "a"@en "b"@EN 0 1 2 7 -1 -7 007 "+1"^^xsd:integer 1.0 2.50 1e0 7e0
    "NaN"^^xsd:double "INF"^^xsd:float "1"^^xsd:int "x"^^xsd:integer 1073741823 1073741824 99999999999999999999
    true false "1"^^xsd:boolean "maybe"^^xsd:boolean "2020-01-01"^^xsd:date "2020-01-01T00:00:00Z"^^xsd:dateTime
    "a"^^:own "1"^^:own <http://ex/a%20>"#;

/// Constants that a list can index: each line is one kind.
const EXACT: [&str; 3] = [
    ":a :c :none :other <http://ex/a%20>",
    r#""a" "" "1" "none""#,
    r#"1 007 -1 "+1"^^xsd:integer 1073741824 33 "-0"^^xsd:integer"#,
];

fn terms(list: &str) -> Vec<Term> {
    let q = format!("{PREFIXES}SELECT * {{ VALUES ?v {{ {list} }} }}");
    let rows = crate::query(&Graph::new(), &q).unwrap().rows;
    rows.into_iter()
        .map(|row| row[0].clone().unwrap())
        .collect()
}

fn constant(term: &Term) -> Expression {
    match term {
        Term::NamedNode(n) => Expression::NamedNode(n.clone()),
        Term::Literal(l) => Expression::Literal(l.clone()),
        _ => unreachable!(),
    }
}

/// One column with every value: from the graph if it has the term, otherwise
/// as a local term. Unbound cells, a blank node and a triple term follow.
fn column(graph: &Graph, local: &mut LocalVocab) -> Bindings {
    let mut values = terms(VALUES);
    values.extend(terms(&EXACT.join(" ")));
    let blank = BlankNode::new_unchecked("b");
    let name = NamedNode::new_unchecked("http://ex/a");
    values.push(Term::Triple(Box::new(Triple::new(
        name.clone(),
        name.clone(),
        name,
    ))));
    values.push(Term::BlankNode(blank));
    let mut ids: Vec<Id> = values
        .into_iter()
        .map(|t| graph.id_of(&t).unwrap_or_else(|| local.intern(t)))
        .collect();
    ids.push(NO_ID);
    let rows = ids
        .iter()
        .cycle()
        .take(ids.len().max(70))
        .map(|&id| std::iter::once(id).collect());
    Bindings::unsorted(vec![Variable::new_unchecked("v")], rows.collect())
}

/// Whether the values with and without the index are the same in every row.
/// Returns how many rows used it.
fn check(graph: &Graph, local: &LocalVocab, b: &Bindings, list: &[Term]) -> usize {
    let v = Expression::Variable(Variable::new_unchecked("v"));
    let e = Expression::In(Box::new(v), list.iter().map(constant).collect());
    let compiled = compile_expr(&e, b, local);
    #[cfg(feature = "scalar-program")]
    let compiled = scalar_program::compile(graph, &compiled, b.rows.len());
    INDEXED.set(0);
    for row in &b.rows {
        let expected = eval_expr(graph, local, b, row, &e).unwrap();
        #[cfg(feature = "scalar-program")]
        let found = eval_scalar(graph, local, b, row, &compiled).unwrap();
        #[cfg(not(feature = "scalar-program"))]
        let found = eval_compiled(graph, local, b, row, &compiled).unwrap();
        let term = term_of(graph, local, row[0]);
        assert_eq!(
            format!("{found:?}"),
            format!("{expected:?}"),
            "{term:?} IN {list:?}"
        );
    }
    INDEXED.get()
}

fn half_of_the_values() -> Graph {
    let triples: Vec<String> = terms(VALUES)
        .iter()
        .step_by(2)
        .map(|t| format!("<http://ex/s> <http://ex/p> {t} .\n"))
        .collect();
    Graph::load_str(&triples.concat(), "turtle").unwrap()
}

#[test]
fn an_index_finds_what_comparisons_find() {
    let graph = half_of_the_values();
    let run = || {
        let mut local = LocalVocab::for_dataset(&graph);
        let b = column(&graph, &mut local);
        let kinds = EXACT.map(terms);
        for chosen in 1..8 {
            let list: Vec<Term> = (0..3)
                .filter(|i| chosen >> i & 1 == 1)
                .flat_map(|i| kinds[i].clone())
                .collect();
            // Every single constant, and all of them.
            for n in 0..=list.len() {
                let some = list.get(n).map_or(&list[..], std::slice::from_ref);
                let long: Vec<Term> = some
                    .iter()
                    .cycle()
                    .take(16.max(some.len()))
                    .cloned()
                    .collect();
                let used = check(&graph, &local, &b, &long);
                assert!(used > 1, "{long:?}");
                if chosen == 1 {
                    assert_eq!(used, b.rows.len(), "IRIs are equal only to themselves");
                }
            }
        }
        // One other constant keeps the comparisons.
        for other in terms(VALUES) {
            let exact = match &other {
                Term::Literal(l) if l.datatype() == xsd::INTEGER => {
                    l.value().parse::<i64>().is_ok()
                }
                Term::Literal(l) => l.datatype() == xsd::STRING,
                _ => true,
            };
            let long: Vec<Term> = kinds[0]
                .iter()
                .cycle()
                .take(20)
                .cloned()
                .chain(std::iter::once(other.clone()))
                .collect();
            assert_eq!(check(&graph, &local, &b, &long) > 0, exact, "{other}");
        }
    };
    run();
    #[cfg(feature = "canonical-answers")]
    {
        let canonical_answers = true;
        #[rustfmt::skip]
        budget::with_budget(&QueryBudget { canonical_answers, ..QueryBudget::unlimited() }, run);
    }
}

#[test]
fn short_lists_few_rows_and_capacity_limits_compare_each_item() {
    let graph = half_of_the_values();
    let mut local = LocalVocab::for_dataset(&graph);
    let all = column(&graph, &mut local);
    let used = |rows: usize, items: usize| {
        let some = all.rows.iter().cycle().take(rows).cloned().collect();
        let b = Bindings::unsorted(all.vars.clone(), some);
        let iris = terms(EXACT[0]).into_iter().cycle().take(items);
        check(&graph, &local, &b, &iris.collect::<Vec<_>>()) == rows
    };
    assert!(used(64, 16) && !used(63, 100));
    assert!(!used(64, 15) && used(69, 15));
    assert!(used(342, 3) && !used(341, 3) && !used(5000, 2));
    let strict_numeric_capacity = true;
    #[rustfmt::skip]
    let strict = QueryBudget { strict_numeric_capacity, ..QueryBudget::unlimited() };
    budget::with_budget(&strict, || assert!(!used(64, 16)));
}

/// FILTER, NOT IN and BIND over rows whose terms come from three sources.
#[test]
fn queries_use_the_index() {
    use std::fmt::Write;
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..400 {
        writeln!(ttl, ":s{i} :p :o{} , {i} , \"n{i}\" .", i % 40).unwrap();
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let list = |item: &str| {
        (0..30)
            .map(|i| format!("{item}{}", i * 3))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let strings = (0..30)
        .map(|i| format!("\"n{}\"", i * 3))
        .collect::<Vec<_>>()
        .join(", ");
    let count = |pattern: &str| {
        INDEXED.set(0);
        let q = format!("{PREFIXES}SELECT * {{ {pattern} }}");
        let rows = crate::query(&graph, &q).unwrap().rows.len();
        assert!(INDEXED.get() >= 400, "{q}");
        rows
    };
    let (iris, numbers) = (list(":o"), list(""));
    // 14 of the 40 IRIs, each for 10 subjects.
    assert_eq!(
        count(&format!("?s :p ?v FILTER(ISIRI(?v) && ?v NOT IN ({iris}))")),
        260
    );
    assert_eq!(
        count(&format!("?s :p ?v FILTER(?v IN ({iris}) || false)")),
        140
    );
    assert_eq!(count(&format!("?s :p ?v FILTER(?v IN ({numbers}))")), 30);
    assert_eq!(
        count(&format!(
            "?s :p ?v FILTER(?v IN ({strings}, {iris}) || false)"
        )),
        170
    );
    assert_eq!(
        count(&format!("?s :p ?v BIND(?v IN ({iris}) AS ?b) FILTER(?b)")),
        140
    );
}

/// A chain of `parts` with the same value for every way to nest it.
fn chain(parts: &[Expression], any: bool, left: bool) -> Expression {
    let join = |a, b| match any {
        true => Expression::Or(Box::new(a), Box::new(b)),
        false => Expression::And(Box::new(a), Box::new(b)),
    };
    match left {
        true => parts.iter().cloned().reduce(join).unwrap(),
        false => {
            let mut parts = parts.iter().rev().cloned();
            let last = parts.next().unwrap();
            parts.fold(last, |rest, e| join(e, rest))
        }
    }
}

fn condition(text: &str) -> Expression {
    let q = format!("{PREFIXES}SELECT * {{ FILTER({text}) }}");
    match spargebra::SparqlParser::new().parse_query(&q).unwrap() {
        spargebra::Query::Select { pattern, .. } => match pattern {
            GraphPattern::Project { inner, .. } => match *inner {
                GraphPattern::Filter { expr, .. } => expr,
                other => panic!("{other}"),
            },
            other => panic!("{other}"),
        },
        _ => unreachable!(),
    }
}

/// Compares a condition with the same condition without an index, in every row.
/// Returns how many values an index decided.
fn indexed(graph: &Graph, local: &LocalVocab, b: &Bindings, e: &Expression) -> usize {
    let compiled = compile_expr(e, b, local);
    INDEXED.set(0);
    for row in &b.rows {
        let expected = eval_expr(graph, local, b, row, e).unwrap();
        let found = eval_compiled(graph, local, b, row, &compiled).unwrap();
        let terms: Vec<_> = row.iter().map(|id| term_of(graph, local, *id)).collect();
        assert_eq!(
            format!("{found:?}"),
            format!("{expected:?}"),
            "{terms:?} {e}"
        );
    }
    INDEXED.get()
}

/// Rows with every pair of the values that [`column`] has.
fn two_columns(graph: &Graph, local: &mut LocalVocab) -> Bindings {
    let one = column(graph, local);
    let n = one.rows.len();
    let rows = (0..n * 7).map(|i| [one.rows[i % n][0], one.rows[i * 5 % (n - 1)][0]]);
    let vars = ["v", "w"].map(Variable::new_unchecked).to_vec();
    Bindings::unsorted(vars, rows.map(|row| row.into_iter().collect()).collect())
}

#[test]
fn long_chains_become_lists() {
    let graph = half_of_the_values();
    let mut local = LocalVocab::for_dataset(&graph);
    let b = two_columns(&graph, &mut local);
    let rows = b.rows.len();
    let some = |n: usize, text: &dyn Fn(usize) -> String| -> Vec<Expression> {
        (0..n).map(|i| condition(&text(i))).collect()
    };
    let iri = |i| format!(":x{i}");
    for left in [true, false] {
        let run = |parts: &[Expression], any| indexed(&graph, &local, &b, &chain(parts, any, left));
        // `?v = c`, in both orders, and `?v != c` in a `&&`.
        assert_eq!(run(&some(16, &|i| format!("?v = {}", iri(i))), true), rows);
        assert_eq!(run(&some(16, &|i| format!("{} = ?v", iri(i))), true), rows);
        assert_eq!(
            run(&some(16, &|i| format!("?v != {}", iri(i))), false),
            rows
        );
        // Two variables and other conditions in between.
        let mixed = some(48, &|i| match i % 3 {
            0 => format!("?v = {}", iri(i)),
            1 => format!("?w = {}", iri(i)),
            _ => format!("?v > {i}"),
        });
        assert!(run(&mixed, true) > rows);
        // The other operator inside.
        for (part, inside, any) in [
            ("?v = ", "?v = :a && ?w = :b", true),
            ("?v != ", "?v = :a || ?w = :b", false),
        ] {
            let mut parts = some(20, &|i| format!("{part}{}", iri(i)));
            parts.insert(3, condition(inside));
            assert!(run(&parts, any) > 0, "{inside}");
        }
        // Too short, also for each variable.
        assert!(rows > 400);
        assert_eq!(run(&some(2, &|i| format!("?v = {}", iri(i))), true), 0);
        let halves = some(4, &|i| format!("?{} = {}", ["v", "w"][i % 2], iri(i)));
        assert_eq!(run(&halves, true), 0);
        // Not one list: the other operator, other comparisons and other constants.
        for (part, any) in [
            ("?v = :x", false),
            ("?v != :x", true),
            ("SAMETERM(?v, :x)", true),
            ("?v < 3", true),
            ("?v = ?w", true),
            ("?v = 1.5", true),
            ("?v = 99999999999999999999", true),
            ("?v = \"a\"@en", true),
            ("?v = \"2020-01-01\"^^xsd:date", true),
            ("STR(?v) = \"a\"", true),
        ] {
            assert_eq!(run(&some(20, &|_| part.to_owned()), any), 0, "{part}");
        }
        // A list would skip what stands before its later comparisons.
        for part in ["EXISTS { ?v :p ?w }", "RAND() > 2"] {
            let mut parts = some(20, &|i| format!("?v = {}", iri(i)));
            parts.insert(3, condition(part));
            let e = chain(&parts, true, left);
            let compiled = format!("{:?}", compile_expr(&e, &b, &local));
            assert!(!compiled.contains("In("), "{part}");
        }
    }
}

/// A chain needs less stack than its parts would one below the other.
#[test]
fn chains_are_not_deep() {
    fn depth(e: &CompiledExpr) -> usize {
        match e {
            CompiledExpr::Or(a, b) | CompiledExpr::And(a, b) => 1 + depth(a).max(depth(b)),
            _ => 0,
        }
    }
    let graph = half_of_the_values();
    let mut local = LocalVocab::for_dataset(&graph);
    let b = two_columns(&graph, &mut local);
    let parts: Vec<_> = (0..200).map(|i| condition(&format!("?v < {i}"))).collect();
    for (any, left) in [(true, true), (true, false), (false, true)] {
        let e = chain(&parts, any, left);
        assert_eq!(depth(&compile_expr(&e, &b, &local)), 8);
        assert_eq!(indexed(&graph, &local, &b, &e), 0);
    }
}

#[test]
fn chains_with_lists_keep_their_values() {
    let graph = half_of_the_values();
    let mut local = LocalVocab::for_dataset(&graph);
    let b = two_columns(&graph, &mut local);
    let constants: Vec<String> = VALUES.split_whitespace().map(str::to_owned).collect();
    let mut state = 0x5EED_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as usize % n
    };
    let mut decided = 0;
    for round in 0..60 {
        let any = round % 2 == 0;
        let few = below(4) > 0;
        let parts: Vec<Expression> = (0..20 + below(60))
            .map(|_| {
                let v = ["?v", "?w", "?none"][below(5) / 2];
                let c = &constants[below(if few { 14 } else { constants.len() })];
                let op = ["=", "!="][usize::from(any == (below(12) == 0))];
                condition(&match below(14) {
                    0 => format!("{v} < {c}"),
                    1 => format!("BOUND({v})"),
                    2 => format!("!({v} {op} {c})"),
                    3 => format!("{c} {op} {v}"),
                    4 => format!("({v} {op} {c} {} ?w = :a)", ["&&", "||"][below(2)]),
                    _ => format!("{v} {op} {c}"),
                })
            })
            .collect();
        decided += indexed(&graph, &local, &b, &chain(&parts, any, below(2) == 0));
    }
    assert!(decided > 5_000, "{decided}");
}
