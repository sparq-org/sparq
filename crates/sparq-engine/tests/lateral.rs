//! `LATERAL`: the right side sees the solution of the left side.
#![cfg(feature = "lateral")]

#[path = "lateral/random.rs"]
mod random;
#[path = "lateral/reference.rs"]
mod reference;

use oxrdf::{NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_engine::{ask, construct, explain, explain_analyze, query, query_with_budget, update, QueryBudget};

fn text(cell: &Option<Term>) -> String {
    let text = cell.as_ref().map_or("-".into(), Term::to_string);
    let text = text.replace("^^<http://www.w3.org/2001/XMLSchema#integer>", "");
    text.replace("<http://e/", ":").replace(['>', '"'], "")
}

/// The solutions as sorted lines of `name=value`.
fn lines(vars: &[Variable], rows: &[Vec<Option<Term>>]) -> Vec<String> {
    let mut columns: Vec<usize> = (0..vars.len()).collect();
    columns.sort_by_key(|&c| vars[c].as_str());
    let line = |row: &Vec<Option<Term>>| {
        let cells: Vec<_> =
            columns.iter().map(|&c| format!("{}={}", vars[c].as_str(), text(&row[c]))).collect();
        cells.join(" ")
    };
    let mut lines: Vec<_> = rows.iter().map(line).collect();
    lines.sort();
    lines
}

const DATA: &str = "@prefix : <http://e/> .
    :a :p 1, 2, 3 ; :q :x . :b :p 4 ; :r :y . :c :p 5, 6 ; :q :z ; :r :y .
    :g1 { :a :p 10 . } :g2 { :b :p 20 . :a :p 21 . }";

fn graph() -> Graph {
    Graph::load_dataset(DATA, "trig").unwrap()
}

/// The solutions of `SELECT * { body }` over [`DATA`].
fn all(body: &str) -> Vec<String> {
    let result = query(&graph(), &format!("PREFIX : <http://e/> SELECT * {{ {body} }}"));
    let result = result.unwrap_or_else(|e| panic!("{e}\n{body}"));
    lines(&result.vars, &result.rows)
}

/// The use that a join cannot express: the first few for each solution.
#[test]
fn takes_the_first_rows_for_each_solution() {
    assert_eq!(
        all("VALUES ?s { :c :a :b :d } LATERAL { SELECT ?s ?o { ?s :p ?o } ORDER BY DESC(?o) LIMIT 2 }"),
        ["o=2 s=:a", "o=3 s=:a", "o=4 s=:b", "o=5 s=:c", "o=6 s=:c"]
    );
    // The rows of the left side keep their order.
    let q = "PREFIX : <http://e/> SELECT * { VALUES ?s { :c :a :b }
             LATERAL { SELECT ?s ?o { ?s :p ?o } ORDER BY DESC(?o) LIMIT 2 } }";
    let result = query(&graph(), q).unwrap();
    let order: Vec<_> = result.rows.iter().map(|row| lines(&result.vars, std::slice::from_ref(row)).remove(0)).collect();
    assert_eq!(order, ["o=6 s=:c", "o=5 s=:c", "o=3 s=:a", "o=2 s=:a", "o=4 s=:b"]);
}

#[test]
fn a_variable_that_a_sub_select_does_not_return_is_another_one() {
    let first = "ORDER BY ?o LIMIT 1";
    assert_eq!(all(&format!("VALUES ?s {{ :a :b }} LATERAL {{ SELECT ?o {{ ?s :p ?o }} {first} }}")), ["o=1 s=:a", "o=1 s=:b"]);
    assert_eq!(all(&format!("VALUES ?s {{ :a :b }} LATERAL {{ SELECT ?s ?o {{ ?s :p ?o }} {first} }}")), ["o=1 s=:a", "o=4 s=:b"]);
    // The same holds for grouping.
    let count = "SELECT (COUNT(*) AS ?n) { ?s :p ?o }";
    assert_eq!(all(&format!("VALUES ?s {{ :a :b }} LATERAL {{ {count} }}")), ["n=6 s=:a", "n=6 s=:b"]);
    let count = "SELECT ?s (COUNT(*) AS ?n) { ?s :p ?o } GROUP BY ?s";
    assert_eq!(all(&format!("VALUES ?s {{ :a :b :d }} LATERAL {{ {count} }}")), ["n=1 s=:b", "n=3 s=:a"]);
}

#[test]
fn expressions_read_the_left_solution() {
    assert_eq!(all("?s :p ?o LATERAL { BIND(?o * 2 AS ?d) FILTER(?d > 8) }"), ["d=10 o=5 s=:c", "d=12 o=6 s=:c"]);
    assert_eq!(all("VALUES ?x { :a } LATERAL { ?s :r ?o FILTER(BOUND(?x)) }"), ["o=:y s=:b x=:a", "o=:y s=:c x=:a"]);
    assert_eq!(all("VALUES ?n { 4 } LATERAL { ?s :p ?o FILTER(?o > ?n) }"), ["n=4 o=5 s=:c", "n=4 o=6 s=:c"]);
    // An unbound variable can get a value.
    assert_eq!(all("VALUES (?s ?o) { (UNDEF 4) (:a UNDEF) } LATERAL { ?s :p ?o FILTER(?o > 2) }"), ["o=3 s=:a", "o=4 s=:b"]);
}

/// `?x` is bound on the left, so OPTIONAL and MINUS see its value, not every `?x`.
#[test]
fn optional_and_minus_see_the_left_solution() {
    let without = "LATERAL { ?s :p ?o OPTIONAL { ?s :q ?x } FILTER(!BOUND(?x)) }";
    assert_eq!(all(&format!("VALUES ?x {{ :x }} {without}")), [] as [&str; 0]);
    let minus = "LATERAL { ?s :r ?y MINUS { ?s :q ?x } }";
    assert_eq!(all(&format!("VALUES ?x {{ :x :z }} {minus}")), ["s=:b x=:x y=:y", "s=:b x=:z y=:y", "s=:c x=:x y=:y"]);
    let optional = "LATERAL { ?s :r ?y OPTIONAL { ?s :q ?x . ?s :p ?o } }";
    assert_eq!(all(&format!("VALUES ?x {{ :z }} {optional}")), ["o=- s=:b x=:z y=:y", "o=5 s=:c x=:z y=:y", "o=6 s=:c x=:z y=:y"]);
    assert_eq!(all("?s :r ?y LATERAL { OPTIONAL { ?s :q ?x } }"), ["s=:b x=- y=:y", "s=:c x=:z y=:y"]);
}

/// Where only the definition says what the answer is.
#[test]
fn follows_the_definition_in_rare_cases() {
    // An aggregate reads `?x` too, although no pattern in the group binds it.
    let group = "SELECT ?x (MIN(?x) AS ?m) (COUNT(?x) AS ?n) { { ?s :r :y } UNION { ?x :p 1 } } GROUP BY ?x";
    assert_eq!(all(&format!("VALUES ?x {{ :a }} LATERAL {{ {group} }}")), ["m=:a n=1 x=:a", "m=:a n=2 x=:a"]);
    // The group between the braces starts with the empty pattern, which has the values of the
    // left side. So MINUS finds a common variable. It also does behind another LATERAL.
    let minus = "MINUS { ?x :p ?o }";
    assert_eq!(all(&format!("VALUES ?x {{ :a :d }} LATERAL {{ BIND(1 AS ?f) {minus} }}")), ["f=1 x=:d"]);
    let inner = "VALUES ?f { 1 } LATERAL { BIND(2 AS ?g) }";
    assert_eq!(all(&format!("VALUES ?x {{ :a :d }} LATERAL {{ {inner} {minus} }}")), ["f=1 g=2 x=:d"]);
    let nothing = "OPTIONAL { ?s :none ?o }";
    assert_eq!(all(&format!("VALUES ?x {{ :a }} LATERAL {{ {nothing} MINUS {{ {nothing} }} }}")), [] as [&str; 0]);
    // So it is another solution than one without `?x`, until both meet the left side.
    let either = "{ {} UNION { VALUES ?y { 2 } } }";
    assert_eq!(all(&format!("VALUES ?x {{ 1 }} LATERAL {{ SELECT DISTINCT ?x {either} }}")), ["x=1", "x=1"]);
    let count = format!("SELECT ?x (COUNT(*) AS ?n) {either} GROUP BY ?x");
    assert_eq!(all(&format!("VALUES ?x {{ 1 }} LATERAL {{ {count} }}")), ["n=1 x=1", "n=1 x=1"]);
    // A blank node in a pattern is not a variable that MINUS could find on both sides.
    for left in ["[] :r :y", "_:b :r :y . _:b :p 4"] {
        let found = all(&format!("{left} LATERAL {{ BIND(1 AS ?f) MINUS {{ BIND(2 AS ?g) }} }}"));
        assert_eq!(found.first().map(String::as_str), Some("f=1"), "{left}");
    }
    // A path of length zero starts at a node of the graph, as it does without LATERAL.
    let path = "{ VALUES ?x { :nowhere :b } }";
    assert_eq!(all(&format!("{path} LATERAL {{ ?x :r? ?o }}")), ["o=:b x=:b", "o=:y x=:b"]);
    assert_eq!(all(&format!("{path} ?x :r? ?o")), ["o=:b x=:b", "o=:y x=:b"]);
}

#[test]
fn works_in_and_around_other_operators() {
    let first = "LATERAL { SELECT ?s ?o { ?s :p ?o } ORDER BY ?o LIMIT 1 }";
    // GRAPH, and a graph name from the left side.
    assert_eq!(all(&format!("GRAPH ?g {{ ?s :p ?any {first} }}")), ["any=10 g=:g1 o=10 s=:a", "any=20 g=:g2 o=20 s=:b", "any=21 g=:g2 o=21 s=:a"]);
    assert_eq!(all("VALUES ?g { :g2 } LATERAL { GRAPH ?g { ?s :p ?o } }"), ["g=:g2 o=20 s=:b", "g=:g2 o=21 s=:a"]);
    // One inside another. The inner one sees both left sides.
    assert_eq!(
        all(&format!("?s :r ?y LATERAL {{ ?t :r ?y {} FILTER(?s != ?t) }}", first.replace("?s", "?t"))),
        ["o=4 s=:c t=:b y=:y", "o=5 s=:b t=:c y=:y"]
    );
    // EXISTS around it and inside it.
    let last = "LATERAL { SELECT ?s ?o { ?s :p ?o } ORDER BY DESC(?o) LIMIT 1 }";
    assert_eq!(all(&format!("?s :r ?y FILTER EXISTS {{ {{}} {last} FILTER(?o > 4) }}")), ["s=:c y=:y"]);
    assert_eq!(all("VALUES ?x { :x :z } LATERAL { ?s :p ?o FILTER EXISTS { ?s :q ?x FILTER(?o > 2) } }"), ["o=3 s=:a x=:x", "o=5 s=:c x=:z", "o=6 s=:c x=:z"]);
    assert_eq!(all("VALUES ?x { :x } LATERAL { ?s :r ?y FILTER NOT EXISTS { ?s :q ?x } }"), ["s=:b x=:x y=:y", "s=:c x=:x y=:y"]);
    // A test inside sees the terms of the EXISTS around it and of the left side, also where the
    // first solution of a part of it belongs to another term.
    for part in ["?t :r ?u", "?t :r ?u . FILTER(?u = :y)", "{ ?t :r ?u } UNION { ?t :q ?u }", "?t :r ?u . ?s :p+ ?w ."] {
        let nested = format!("{part} FILTER EXISTS {{ ?s :p ?v }}");
        for (not, expected) in [("", &["t=:b", "t=:c"][..]), ("NOT ", &["t=:d"])] {
            let right = format!("?s :p ?o FILTER {not}EXISTS {{ {nested} }}");
            let q = format!("VALUES ?t {{ :c :b :d }} FILTER EXISTS {{ ?s :q :x LATERAL {{ {right} }} }}");
            assert_eq!(all(&q), expected, "{q}");
        }
    }
}

#[test]
fn works_in_every_query_form_and_in_updates() {
    let graph = graph();
    let prefix = "PREFIX : <http://e/>";
    let body = "{ ?s :r ?y LATERAL { SELECT ?s ?o { ?s :p ?o } ORDER BY DESC(?o) LIMIT 1 } FILTER(?o > 4) }";
    assert!(ask(&graph, &format!("{prefix} ASK {body}")).unwrap());
    assert!(!ask(&graph, &format!("{prefix} ASK {}", body.replace("> 4", "> 6"))).unwrap());
    let triples = construct(&graph, &format!("{prefix} CONSTRUCT {{ ?s :max ?o }} {body}")).unwrap();
    assert_eq!(triples.len(), 1);
    let changed = update(&graph, &format!("{prefix} INSERT {{ ?s :max ?o }} WHERE {body}")).unwrap();
    assert!(ask(&changed, &format!("{prefix} ASK {{ :c :max 6 }}")).unwrap());
    let count = query(&graph, &format!("{prefix} SELECT (COUNT(*) AS ?n) {{ ?s :r ?y LATERAL {{ ?s :p ?o }} }}")).unwrap();
    assert_eq!(lines(&count.vars, &count.rows), ["n=3"]);
}

/// Computed terms that the graph does not have, long strings and triple terms among them.
#[test]
fn passes_on_terms_that_are_not_in_the_graph() {
    let long = "x".repeat(5000);
    let q = format!("VALUES ?n {{ 1 2 }} BIND(CONCAT('{long}', STR(?n)) AS ?t) LATERAL {{ BIND(STRLEN(?t) + ?n AS ?l) FILTER(?t != 'x') }}");
    let found: Vec<_> = all(&q).iter().map(|line| line[..6].to_owned()).collect();
    assert_eq!(found, ["l=5002", "l=5003"]);
    assert_eq!(all("VALUES ?s { :nowhere } LATERAL { ?s :p ?o }"), [] as [&str; 0]);
    assert_eq!(all("VALUES ?s { :nowhere } LATERAL { OPTIONAL { ?s :p ?o } }"), ["o=- s=:nowhere"]);
    let graph = Graph::load_str("PREFIX : <http://e/> :a :says <<( :b :p 1 )>> . :c :says <<( :b :p 2 )>> .", "turtle").unwrap();
    let q = "PREFIX : <http://e/> SELECT ?who { VALUES ?o { 2 } LATERAL { SELECT ?who ?o { ?who :says <<( :b :p ?o )>> } LIMIT 1 } }";
    let result = query(&graph, q).unwrap();
    assert_eq!(lines(&result.vars, &result.rows), ["who=:c"]);
}

/// Equal left solutions share one evaluation of the right side, but not of these functions.
#[test]
fn volatile_functions_run_for_each_solution() {
    for f in ["UUID()", "STRUUID()", "RAND()", "BNODE()"] {
        let found = all(&format!("VALUES (?x ?y) {{ (1 1) (1 2) (1 3) }} LATERAL {{ BIND(?x AS ?z) BIND({f} AS ?new) }}"));
        let new: std::collections::BTreeSet<_> = found.iter().map(|line| line.split(' ').next()).collect();
        assert_eq!(new.len(), 3, "{f}: {found:?}");
    }
}

/// Numbers `0..n`, each with an `:next`.
fn chain(n: usize) -> Graph {
    let line = |i| format!("<http://e/n{i}> <http://e/next> <http://e/n{}> .\n", i + 1);
    Graph::load_str(&(0..n).map(line).collect::<String>(), "nt").unwrap()
}

#[test]
fn limits_apply_in_the_right_side() {
    let graph = chain(2000);
    let q = "PREFIX : <http://e/> SELECT * { ?s :next ?o LATERAL { SELECT ?s ?a { ?s :next ?b . ?a :next ?c } LIMIT 100 } }";
    let budget = QueryBudget { max_rows: Some(5000), ..QueryBudget::unlimited() };
    let error = query_with_budget(&graph, q, &budget).unwrap_err();
    assert!(error.contains("budget"), "{error}");
    let past = QueryBudget { deadline: Some(std::time::Instant::now()), ..QueryBudget::unlimited() };
    assert!(query_with_budget(&graph, q, &past).is_err());
    // A LIMIT needs only a few evaluations of the right side.
    let few = query_with_budget(&graph, &format!("{q} LIMIT 150"), &budget).unwrap();
    assert_eq!(few.rows.len(), 150);
}

/// For many left solutions, one evaluation of the right side serves all of them, if that
/// can't change the answer. Here it would.
#[test]
fn many_solutions_get_the_same_answer() {
    let graph = chain(200);
    let count = |right: &str, limit: &str| {
        let q = format!("PREFIX : <http://e/> SELECT * {{ ?s :next ?x LATERAL {{ {right} }} }} {limit}");
        query(&graph, &q).unwrap().rows.len()
    };
    // `?x` comes after `?s`, and the node after `?b` comes after `?x`.
    assert_eq!(count("?s :next ?b MINUS { ?b :next ?x }", ""), 200);
    assert_eq!(count("?s :next ?b OPTIONAL { ?b :next ?x } FILTER(?x = ?b)", ""), 200);
    let nothing = "OPTIONAL { ?a :none ?b }";
    assert_eq!(count(&format!("{nothing} MINUS {{ {nothing} }}"), ""), 0);
    // The first solutions of the left side are not enough for these.
    assert_eq!(count("SELECT ?x { FILTER(?x = :n190) } LIMIT 1", "LIMIT 3"), 1);
}

/// The right side starts from the left solution. Otherwise each of these reads 2,000
/// triples for each of 2,000 left solutions.
#[test]
fn the_right_side_starts_from_the_left_solution() {
    let graph = chain(2000);
    for right in [
        "?s :next ?a",
        "?s :next ?a . ?a :next ?b",
        "?s :next ?a { ?a :next ?b }",
        "{ ?a :next ?b } ?s :next ?a",
        "?s :next ?a OPTIONAL { ?a :next ?b }",
        "?s :next ?a MINUS { ?a :next ?s }",
        "?s :next ?a FILTER NOT EXISTS { ?a :next ?s }",
        "?s :next ?a FILTER EXISTS { ?z :next ?a }",
        "?s :next/:next? ?a",
        "{ ?s :next ?a } UNION { ?a :next ?s }",
    ] {
        let q = format!("PREFIX : <http://e/> SELECT * {{ ?s :next ?o LATERAL {{ SELECT ?s ?a {{ {right} }} ORDER BY ?a LIMIT 1 }} }}");
        let budget = QueryBudget { max_rows: Some(20_000), ..QueryBudget::unlimited() };
        let found = query_with_budget(&graph, &q, &budget).unwrap_or_else(|e| panic!("{e}: {right}"));
        assert!(found.rows.len() >= 1999, "{right}");
    }
}

#[test]
fn explain_shows_the_operator_once() {
    let q = "PREFIX : <http://e/> SELECT * { ?s :r ?y LATERAL { SELECT ?s ?o { ?s :p ?o } LIMIT 1 } }";
    let plan = explain(&graph(), q).unwrap();
    assert_eq!(plan.matches("Lateral").count(), 1, "{plan}");
    let plan = explain_analyze(&graph(), q).unwrap();
    let (_, trace) = plan.split_once("Execution trace").unwrap();
    // One line with the sum over both evaluations.
    assert_eq!(trace.matches("Slice  rows=2 ").count(), 1, "{plan}");
    assert_eq!(trace.matches("Slice").count(), 1, "{plan}");
}

/// The right side at an endpoint gives what it gives here. The endpoint is a handler in this
/// process that evaluates the text of the request over the same data.
#[cfg(feature = "service-local")]
#[test]
fn random_queries_match_when_an_endpoint_evaluates_them() {
    use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows};
    let mut refused = 0;
    for seed in 100..110 {
        let mut r = random::Rng(seed);
        let graph = std::sync::Arc::new(Graph::load_dataset(&random::data(&mut r), "trig").unwrap());
        let mut endpoints = LocalServiceRegistry::new();
        let remote = graph.clone();
        endpoints.register("http://e/endpoint", move |request| {
            let answer = query(&remote, request.query());
            let answer = answer.map_err(|e| format!("{e}\n{}", request.query()))?;
            Ok(LocalServiceRows::new(answer.vars, answer.rows))
        });
        for _ in 0..50 {
            let (left, right) = random::Writer::new(&mut r).sides();
            let run = |right: &str| {
                let q = format!("PREFIX : <http://e/> SELECT * {{ {left} LATERAL {{ {right} }} }}");
                match with_local_services(&endpoints, || query(&graph, &q)) {
                    Ok(result) => (Some(lines(&result.vars, &result.rows)), q),
                    // The syntax has no way to say these: a LATERAL in the request whose left
                    // side only sometimes binds a variable.
                    Err(e) if e.contains(": expected") && right.contains("LATERAL") => (None, q),
                    Err(e) => panic!("seed {seed}: {e}\n{q}"),
                }
            };
            for (there, here) in [
                (format!("SERVICE :endpoint {{ {right} }}"), right.clone()),
                (format!("OPTIONAL {{ SERVICE :endpoint {{ {right} }} }}"), format!("OPTIONAL {{ {right} }}")),
                (format!("SERVICE :endpoint {{ {right} }} ?s :p ?x"), format!("{{ {right} }} ?s :p ?x")),
            ] {
                let (Some(found), q) = run(&there) else {
                    refused += 1;
                    continue;
                };
                assert_eq!(found, run(&here).0.unwrap(), "seed {seed}\n{q}");
            }
        }
    }
    assert!(refused < 30, "{refused} requests refused");
}

/// Queries of the generator give what the definition of LATERAL gives.
#[test]
fn random_queries_match_the_definition() {
    let mut with_solutions = 0;
    for seed in 0..20 {
        let mut r = random::Rng(seed);
        let graph = Graph::load_dataset(&random::data(&mut r), "trig").unwrap();
        let named = ["http://e/a", "http://e/g"].map(|n| NamedNode::new(n).unwrap()).to_vec();
        let reference = reference::Reference { graph: &graph, named };
        for _ in 0..50 {
            let (left, right) = random::Writer::new(&mut r).sides();
            let q = format!("PREFIX : <http://e/> SELECT * {{ {left} LATERAL {{ {right} }} }}");
            let result = query(&graph, &q).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{q}"));
            let (vars, rows) = reference.select(&q);
            let expected = lines(&vars, &rows);
            assert_eq!(lines(&result.vars, &result.rows), expected, "seed {seed}\n{q}");
            with_solutions += usize::from(!expected.is_empty());

            // A LIMIT stops early, but only after enough of the same solutions.
            let some = query(&graph, &format!("{q} LIMIT 2")).unwrap();
            assert_eq!(some.rows.len(), expected.len().min(2), "seed {seed}\n{q}");
            let mut left = expected;
            for line in lines(&some.vars, &some.rows) {
                let at = left.iter().position(|l| *l == line);
                left.remove(at.unwrap_or_else(|| panic!("seed {seed}: {line} is new\n{q}")));
            }
        }
    }
    assert!(with_solutions > 250, "only {with_solutions} queries have solutions");
}
