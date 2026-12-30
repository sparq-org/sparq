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
    let mut b = column(&graph, &mut local);
    let list: Vec<Term> = terms(EXACT[0]).into_iter().cycle().take(16).collect();
    assert_eq!(check(&graph, &local, &b, &list), b.rows.len());
    assert_eq!(check(&graph, &local, &b, &list[..15]), 0);
    let strict_numeric_capacity = true;
    #[rustfmt::skip]
    let strict = QueryBudget { strict_numeric_capacity, ..QueryBudget::unlimited() };
    budget::with_budget(&strict, || assert_eq!(check(&graph, &local, &b, &list), 0));
    b.rows.truncate(63);
    assert_eq!(check(&graph, &local, &b, &list), 0);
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
