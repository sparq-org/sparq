//! `EXISTS` by the rule of SPARQL 1.2: each group inside starts with the tested solution.

#[path = "lateral/random.rs"]
mod random;
#[path = "exists_context/reference.rs"]
mod reference;

use oxrdf::{NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_engine::{ask, construct, explain_analyze, query, query_with_budget, ExistsSemantics, PreparedQuery, QueryBudget};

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
    :a :p 1, 2 ; :q 1 . :b :p 3 ; :r :c . :c :p 4 ; :q 5 ; :r :c .
    :g1 { :a :p 10 . } :g2 { :b :p 20 ; :q 20 . }";

fn graph() -> Graph {
    Graph::load_dataset(DATA, "trig").unwrap()
}

fn all(version: &str, body: &str) -> Vec<String> {
    let q = format!("{version} PREFIX : <http://e/> SELECT * {{ {body} }}");
    let result = query(&graph(), &q).unwrap_or_else(|e| panic!("{e}\n{q}"));
    lines(&result.vars, &result.rows)
}

/// The solutions of `SELECT * { body }` over [`DATA`] by the rules of 2013 and of the draft.
fn both(body: &str) -> [Vec<String>; 2] {
    ["", "VERSION '1.2'"].map(|version| all(version, body))
}

const NONE: [&str; 0] = [];

/// With one solution and with several, alone and as a part of a condition.
#[test]
fn both_sides_of_minus_have_the_tested_solution() {
    let minus = "{ ?s :p ?m MINUS { ?s :q ?z } }";
    assert_eq!(both(&format!("?s :r ?o FILTER EXISTS {minus}")), [vec!["o=:c s=:b", "o=:c s=:c"], vec!["o=:c s=:b"]]);
    assert_eq!(both(&format!("?s :r ?o FILTER NOT EXISTS {minus}")), [vec![], vec!["o=:c s=:c"]]);
    assert_eq!(both(&format!("VALUES ?s {{ :a }} FILTER EXISTS {minus}")), [vec!["s=:a"], vec![]]);
    assert_eq!(both(&format!("VALUES ?s {{ :b }} FILTER EXISTS {minus}")), [["s=:b"], ["s=:b"]]);
    let part = format!("?s :r ?o FILTER(?s != :b && !EXISTS {minus} && EXISTS {{ ?s :p ?any }})");
    assert_eq!(both(&part), [vec![], vec!["o=:c s=:c"]]);
    let value = format!("VALUES ?s {{ :a :b }} BIND(EXISTS {minus} AS ?e)");
    let found = both(&value).map(|lines| lines.iter().map(|l| l.starts_with("e=true")).collect::<Vec<_>>());
    assert_eq!(found, [[true, true], [false, true]]);
}

/// They also have a variable that they don't mention.
#[test]
fn minus_depends_on_whether_there_is_a_tested_solution() {
    let minus = "FILTER EXISTS { ?a :r ?b MINUS { ?c :q ?d } }";
    assert_eq!(both(&format!("VALUES ?x {{ 1 2 }} {minus}")), [vec!["x=1", "x=2"], vec![]]);
    assert_eq!(both(&format!("VALUES ?x {{ 1 UNDEF 2 UNDEF }} {minus}")), [vec!["x=-", "x=-", "x=1", "x=2"], vec!["x=-", "x=-"]]);
    assert_eq!(both(&format!("VALUES ?x {{ UNDEF 1 }} {minus}")), [vec!["x=-", "x=1"], vec!["x=-"]]);
    assert_eq!(both(minus), [[""], [""]]);
    let select = "FILTER EXISTS { SELECT ?a { ?a :r ?b MINUS { ?c :q ?d } } GROUP BY ?a }";
    assert_eq!(both(&format!("VALUES ?x {{ 1 UNDEF }} {select}")), [vec!["x=-", "x=1"], vec!["x=-"]]);
    // A MINUS deeper inside.
    let deeper = "FILTER EXISTS { :b :r ?b FILTER EXISTS { ?a :r ?e MINUS { ?c :q ?d } } }";
    assert_eq!(both(&format!("VALUES ?x {{ 1 2 }} {deeper}")), [vec!["x=1", "x=2"], vec![]]);
    let constant = "FILTER EXISTS { :b :r :c FILTER EXISTS { ?a :r ?e MINUS { ?c :q ?d } } }";
    assert_eq!(both(&format!("VALUES ?x {{ 1 UNDEF 2 }} {constant}")), [vec!["x=-", "x=1", "x=2"], vec!["x=-"]]);
}

/// Between the braces of a sub-SELECT alone, only the variables that it returns are common.
#[test]
fn minus_with_a_sub_select() {
    let test = |select: &str| both(&format!("?s :r ?o FILTER EXISTS {{ ?s :p ?m MINUS {{ {select} }} }}"));
    let (every, only_b) = (vec!["o=:c s=:b", "o=:c s=:c"], vec!["o=:c s=:b"]);
    assert_eq!(test("SELECT ?z { ?s :q ?z }"), [every.clone(), every.clone()]);
    assert_eq!(test("SELECT ?s { ?s :q ?z }"), [every.clone(), only_b.clone()]);
    assert_eq!(test("SELECT DISTINCT ?s { ?s :q ?z } LIMIT 1"), [every.clone(), only_b.clone()]);
    // `?o` has its value in the sub-SELECT, although nothing mentions it there.
    assert_eq!(test("SELECT ?o { ?s :q ?z }"), [every.clone(), only_b.clone()]);
    assert_eq!(test("SELECT ?o { :a :q ?z }"), [every.clone(), vec![]]);
    assert_eq!(test("SELECT ?z { ?s :q ?z } GROUP BY ?z"), [every.clone(), every]);
    assert_eq!(test("{ SELECT ?z { ?s :q ?z } } ?s :q ?z"), [vec!["o=:c s=:b", "o=:c s=:c"], only_b]);
    // A sum that fails returns no variable. Then one with a value removes the solution.
    let sum = |values: &str| format!("SELECT ?k (SUM(?v) AS ?x) {{ VALUES (?k ?v) {{ {values} }} }} GROUP BY ?k");
    let test = |select: &str| all("VERSION '1.2'", &format!("VALUES ?x {{ 1 2 }} FILTER EXISTS {{ :a :q ?q MINUS {{ {select} }} }}"));
    assert_eq!(test(&sum("(1 'bad')")), ["x=1", "x=2"]);
    assert_eq!(test(&sum("(1 'bad') (2 2)")), ["x=1"]);
    // `?k` is common in both rows, and `?x` in the second one.
    let test_k = |values: &str| all("VERSION '1.2'", &format!("VALUES ?x {{ 1 2 }} FILTER EXISTS {{ VALUES ?k {{ 1 }} MINUS {{ {} }} }}", sum(values)));
    assert_eq!(test_k("(1 'bad') (2 2)"), NONE);
    assert_eq!(test_k("(2 'bad') (1 2)"), ["x=1"]);
    // A group around the sub-SELECT has the outer value.
    assert_eq!(test(&format!("{{ {} }} FILTER(true)", sum("(1 'bad')"))), NONE);
}

/// The blank node of a pattern is no variable, so this solution has none.
#[test]
fn a_blank_node_is_not_part_of_the_tested_solution() {
    let inner = "VALUES ?a { 1 } MINUS { VALUES ?b { 2 } }";
    let count = |outer: &str| all("VERSION '1.2'", &format!("{outer} FILTER EXISTS {{ {inner} }}")).len();
    assert_eq!(count("[] :q 5"), 1);
    assert_eq!(count("[] :p 3 . [] :q 5"), 1);
    assert_eq!(count("[] :q ?any"), 0);
}

#[test]
fn a_sub_select_sees_the_tested_solution() {
    let same = |body: &str, expected: &[&str]| assert_eq!(both(body), [expected, expected], "{body}");
    // It sees also a variable that it does not return.
    same("?s :r ?o FILTER EXISTS { SELECT ?z { ?s :q ?z } }", &["o=:c s=:c"]);
    same("?s :r ?o FILTER EXISTS { { SELECT ?z { ?s :p ?z } ORDER BY ?z LIMIT 1 } FILTER(?z = 3) }", &["o=:c s=:b"]);
    same("VALUES ?s { :a :b :c } FILTER EXISTS { { SELECT (COUNT(*) AS ?n) { ?s :p ?z } } FILTER(?n = 2) }", &["s=:a"]);
    same("VALUES ?s { :a :b :d } FILTER EXISTS { { SELECT (COUNT(?s) AS ?n) { ?s :p ?z } } FILTER(?n = 0) }", &["s=:d"]);
    // A cell that nothing binds has the outer value, so there is one distinct solution.
    let distinct = "{ SELECT DISTINCT ?s { { ?s :p ?z } UNION { ?a :q ?z } } OFFSET 1 }";
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?s {{ :a :b }} FILTER EXISTS {{ {distinct} }}")), NONE);
    let grouped = "{ SELECT ?s (COUNT(*) AS ?n) { { ?s :p ?z } UNION { ?a :q ?z } } GROUP BY ?s } FILTER(?n = 4)";
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?s {{ :a :b }} FILTER EXISTS {{ {grouped} }}")), ["s=:a"]);
    // The name of an aggregate can be the one of an outer variable. Then they have to agree,
    // but only after the LIMIT.
    let count = "SELECT ?t (COUNT(*) AS ?n) { ?t :p ?z } GROUP BY ?t ORDER BY DESC(?n) LIMIT 1";
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?n {{ 1 2 }} FILTER EXISTS {{ {{ {count} }} FILTER(?n > 0) }}")), ["n=2"]);
    // The groups still see the outer value: 3, 2 and 1 numbers are above 1, 2 and 3.
    let least = "SELECT (COUNT(*) AS ?n) { ?t :p ?z FILTER(?z > ?n) }";
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?n {{ 1 2 3 4 }} FILTER EXISTS {{ {{ {least} }} FILTER(?n > 0) }}")), ["n=2"]);
    // MINUS compares the values too, unless the count is of another variable.
    let minus = |select: &str| all("VERSION '1.2'", &format!("VALUES ?n {{ 1 2 }} FILTER EXISTS {{ :a :q ?q MINUS {{ {select} }} }}"));
    assert_eq!(minus(count), ["n=1"]);
    assert_eq!(minus(&count.replace("?n", "?m")), ["n=1", "n=2"]);
    // A sub-SELECT alone is not joined with the solution.
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?n {{ 1 2 }} FILTER EXISTS {{ {count} }}")), ["n=1", "n=2"]);
}

/// A path of length zero starts at a node of the graph.
#[test]
fn an_empty_path_does_not_start_outside_the_graph() {
    let start = "VALUES ?x { :nowhere :b }";
    for path in ["?x :r* ?z", "?x :r? ?z OPTIONAL { ?z :r ?y }", "{ SELECT ?z { ?z ^:r* ?x } }"] {
        assert_eq!(all("VERSION '1.2'", &format!("{start} FILTER EXISTS {{ {path} }}")), ["x=:b"], "{path}");
    }
}

#[test]
fn works_with_other_operators() {
    let draft = |body: &str| all("VERSION '1.2'", body);
    // GRAPH, also with a name from the outside.
    assert_eq!(draft("VALUES ?g { :g1 :g2 } FILTER EXISTS { GRAPH ?g { ?s :p ?o MINUS { ?s :q ?o } } }"), ["g=:g1"]);
    assert_eq!(draft("GRAPH ?g { ?s :p ?o FILTER EXISTS { ?s :p ?o MINUS { ?s :q ?o } } }"), ["g=:g1 o=10 s=:a"]);
    // In the condition of OPTIONAL.
    let optional = "?s :r ?o OPTIONAL { ?s :p ?n FILTER EXISTS { ?o :p ?m MINUS { ?s :q ?z } } }";
    assert_eq!(draft(optional), ["n=- o=:c s=:c", "n=3 o=:c s=:b"]);
    // BOUND, VALUES and BIND.
    assert_eq!(draft("VALUES (?x ?y) { (1 UNDEF) (UNDEF 1) } FILTER EXISTS { ?s :r ?o MINUS { :a :q 1 FILTER(BOUND(?x)) } }"), ["x=- y=1"]);
    assert_eq!(draft("VALUES ?x { 1 2 } FILTER EXISTS { VALUES ?x { 2 3 } OPTIONAL { ?s :none ?x } }"), ["x=2"]);
    assert_eq!(draft("VALUES ?x { 1 2 } FILTER EXISTS { :a :p ?n MINUS { VALUES ?x { 2 3 } } }"), ["x=1"]);
    assert_eq!(draft("VALUES ?x { 1 2 } FILTER EXISTS { :a :p ?n MINUS { :a :q 7 } BIND(2 AS ?x) }"), ["x=2"]);
}

/// The three rules that read a solution from the outside, inside each other.
#[cfg(feature = "lateral")]
#[test]
fn works_with_lateral() {
    let minus = "{ ?s :p ?m MINUS { ?s :q ?z } }";
    assert_eq!(both(&format!("?s :r ?o LATERAL {{ ?o :r ?t FILTER EXISTS {minus} }}")), [vec!["o=:c s=:b t=:c", "o=:c s=:c t=:c"], vec!["o=:c s=:b t=:c"]]);
    // A LATERAL inside an EXISTS. All of `:c` has a `:q`.
    let right = "?t :p ?n OPTIONAL { ?t :q ?q } FILTER(?n > 3)";
    for minus in ["", "MINUS { ?t :q ?q }"] {
        let inside = format!("?s :r ?o FILTER EXISTS {{ ?s :r ?t LATERAL {{ {right} }} {minus} }}");
        let expected = if minus.is_empty() { vec!["o=:c s=:b", "o=:c s=:c"] } else { vec![] };
        assert_eq!(both(&inside), [expected.clone(), expected], "{minus}");
    }
    let last = "LATERAL { SELECT ?s ?n { ?s :p ?n MINUS { ?x :q ?n } } ORDER BY DESC(?n) LIMIT 1 }";
    // By the draft, MINUS finds `?x` on both sides. LATERAL alone hides it in the sub-SELECT.
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?x {{ :a }} FILTER EXISTS {{ ?s :r :c {last} FILTER(?n = 3) }}")), ["x=:a"]);
    assert_eq!(all("VERSION '1.2'", "VALUES ?x { :a :b } FILTER EXISTS { VALUES ?y { 1 } LATERAL { ?s :r ?o MINUS { ?x :q ?any } } }"), ["x=:b"]);
    // The sub-SELECT hides `?o`, which comes from the left of the LATERAL, but not `?x`.
    let hidden = "?x :q ?o LATERAL { { SELECT ?n { ?o :p ?n MINUS { ?x :r ?n } } } FILTER(?o = 1) }";
    assert_eq!(all("VERSION '1.2'", &format!("VALUES ?x {{ :a :b }} FILTER EXISTS {{ {hidden} }}")), ["x=:a"]);
}

/// An endpoint gets the pattern as it stands, and its answers have to agree with the solution.
#[cfg(feature = "service-local")]
#[test]
fn works_with_service() {
    use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows};
    let mut endpoints = LocalServiceRegistry::new();
    endpoints.register("http://e/endpoint", |request| {
        assert!(!request.query().contains("VALUES"), "{}", request.query());
        let answer = query(&graph(), request.query())?;
        Ok(LocalServiceRows::new(answer.vars, answer.rows))
    });
    let q = |pattern: &str| {
        let q = format!("VERSION '1.2' PREFIX : <http://e/> SELECT ?s {{ VALUES ?s {{ :a :b :c }} FILTER EXISTS {{ {pattern} }} }}");
        let result = with_local_services(&endpoints, || query(&graph(), &q)).unwrap();
        lines(&result.vars, &result.rows)
    };
    assert_eq!(q("SERVICE :endpoint { ?s :r ?o } OPTIONAL { ?s :none ?n }"), ["s=:b", "s=:c"]);
    assert_eq!(q("?s :p ?n MINUS { SERVICE :endpoint { ?s :q ?z } }"), ["s=:b"]);
    // The MINUS inside is evaluated there, where `?s` is any subject.
    assert_eq!(q("SERVICE :endpoint { ?s :p ?n MINUS { :a :q ?z } } MINUS { ?s :q ?z }"), ["s=:b"]);
}

/// A blank node, a computed term and a long string can be in the tested solution.
#[test]
fn every_kind_of_term_can_be_outside() {
    let graph = Graph::load_str("PREFIX : <http://e/> [] :p 1 ; :q 1 . [] :p 2 . [] :p 3 ; :q 1 .", "turtle").unwrap();
    let count = |body: &str| {
        let q = format!("VERSION '1.2' PREFIX : <http://e/> SELECT * {{ {body} }}");
        query(&graph, &q).unwrap().rows.len()
    };
    assert_eq!(count("?s :p ?o FILTER EXISTS { ?s :p ?m MINUS { ?s :q ?z } }"), 1);
    let long = "x".repeat(5000);
    let computed = format!("?s :p ?o BIND(CONCAT('{long}', STR(?o)) AS ?t)");
    assert_eq!(count(&format!("{computed} FILTER EXISTS {{ ?s :p ?o MINUS {{ ?s :q ?z FILTER(STRLEN(?t) = 5001) }} }}")), 1);
    assert_eq!(count(&format!("{computed} FILTER EXISTS {{ ?s :p ?o MINUS {{ ?s :p ?t }} }}")), 3);
}

#[test]
fn the_option_and_the_announcement_select_the_rule() {
    let graph = graph();
    let body = "PREFIX : <http://e/> SELECT * { ?s :r ?o FILTER EXISTS { ?s :p ?m MINUS { ?s :q ?z } } }";
    let budget = |rule| QueryBudget { exists_semantics: Some(rule), ..QueryBudget::unlimited() };
    let count = |q: &str, rule| query_with_budget(&graph, q, &budget(rule)).map(|r| r.rows.len());
    assert_eq!(count(body, ExistsSemantics::Rec2013), Ok(2));
    assert_eq!(count(body, ExistsSemantics::Draft20261222), Ok(1));
    for (label, rows, wrong) in [
        ("1.1", 2, ExistsSemantics::Draft20261222),
        ("1.2", 1, ExistsSemantics::Rec2013),
        ("1.2-basic", 1, ExistsSemantics::Rec2013),
    ] {
        let q = format!("VERSION '{label}' {body}");
        assert_eq!(query(&graph, &q).unwrap().rows.len(), rows, "{label}");
        assert!(count(&q, wrong).unwrap_err().contains("EXISTS"), "{label}");
        let prepared = PreparedQuery::parse(&q).unwrap();
        assert!(prepared.resolve_exists_semantics(Some(wrong)).is_err());
        assert_eq!(count(&q, prepared.resolve_exists_semantics(None).unwrap()), Ok(rows));
    }
    // It reaches every form of query.
    let pattern = body.split_once('{').unwrap().1;
    let pattern = pattern.replace("?s :r ?o", "VALUES ?s { :c }");
    let prefix = "PREFIX : <http://e/>";
    for (version, found) in [("", true), ("VERSION '1.2'", false)] {
        assert_eq!(ask(&graph, &format!("{version} {prefix} ASK {{ {pattern}")).unwrap(), found);
        let triples = construct(&graph, &format!("{version} {prefix} CONSTRUCT {{ ?s :is :here }} {{ {pattern}")).unwrap();
        assert_eq!(triples.len(), usize::from(found));
        let count = query(&graph, &format!("{version} {prefix} SELECT (COUNT(*) AS ?n) {{ {pattern}")).unwrap();
        assert_eq!(lines(&count.vars, &count.rows), [format!("n={}", u8::from(found))]);
        let plan = explain_analyze(&graph, &format!("{version} {prefix} SELECT * {{ {pattern}")).unwrap();
        assert_eq!(plan.contains("rows=0"), !found, "{plan}");
    }
    // As with the rule for boolean values, an update can't choose.
    let update = "PREFIX : <http://e/> INSERT DATA { :a :p 7 }";
    let mut copy = graph.fork();
    let draft = budget(ExistsSemantics::Draft20261222);
    assert!(sparq_engine::update_in_place_with_budget(&mut copy, update, &draft).unwrap_err().contains("EXISTS"));
    sparq_engine::update_in_place_with_budget(&mut copy, update, &budget(ExistsSemantics::Rec2013)).unwrap();
}

#[cfg(feature = "result-cache")]
#[test]
fn cached_results_keep_the_rules_apart() {
    let graph = graph();
    let cache = sparq_engine::ResultCache::new(8);
    let body = "PREFIX : <http://e/> SELECT * { ?s :r ?o FILTER EXISTS { ?s :p ?m MINUS { ?s :q ?z } } }";
    for (version, rows) in [("", 2), ("VERSION '1.2'", 1), ("VERSION '1.1'", 2), ("VERSION '1.2'", 1)] {
        let prepared = PreparedQuery::parse(&format!("{version} {body}")).unwrap();
        let found = cache.get_or_eval_prepared(&graph, &prepared, 1, &QueryBudget::unlimited()).unwrap();
        assert_eq!(found.rows.len(), rows, "{version}");
    }
}

/// The pattern starts from the tested solution. A plan that reads all of the graph for it
/// exceeds the limit of rows.
#[test]
fn starts_from_the_tested_solution() {
    let line = |i| format!("<http://e/n{i}> <http://e/next> <http://e/n{}> .\n", i + 1);
    let graph = Graph::load_str(&(0..2000).map(line).collect::<String>(), "nt").unwrap();
    for inner in [
        "?s :next ?a MINUS { ?a :next ?s }",
        "?s :next ?a OPTIONAL { ?a :next ?b }",
        "SELECT ?a { ?s :next ?a . ?a :next ?b } ORDER BY ?a LIMIT 1",
        "{ SELECT ?a { ?s :next ?a . ?a :next ?b } } ?a :next ?b",
        "SELECT (COUNT(*) AS ?n) { ?s :next ?a }",
        "?s :next? ?a MINUS { ?a :next ?s }",
        "?s :next ?a MINUS { ?b :next ?s }",
    ] {
        let q = format!("VERSION '1.2' PREFIX : <http://e/> SELECT * {{ VALUES ?s {{ :n5 :n6 :n7 }} FILTER EXISTS {{ {inner} }} }}");
        let budget = QueryBudget { max_rows: Some(20), ..QueryBudget::unlimited() };
        let found = query_with_budget(&graph, &q, &budget).unwrap_or_else(|e| panic!("{e}: {inner}"));
        let expected = if inner.contains("?b :next ?s") { 0 } else { 3 };
        assert_eq!(found.rows.len(), expected, "{inner}");
    }
}

/// Queries of the generator give what the definition gives.
#[test]
fn random_queries_match_the_definition() {
    let (mut tested, mut with_solutions, mut differ) = (0, 0, 0);
    for seed in 0..12 {
        let mut r = random::Rng(seed);
        let graph = Graph::load_dataset(&random::data(&mut r), "trig").unwrap();
        let named = ["http://e/a", "http://e/g"].map(|n| NamedNode::new(n).unwrap()).to_vec();
        let reference = reference::Reference { graph: &graph, named };
        let mut writer = random::Writer::new(&mut r);
        for i in 0..50 {
            let ((left, right), (_, deeper)) = (writer.sides(), writer.sides());
            let inner = match i % 5 {
                0 => format!("{{ {right} }} FILTER NOT EXISTS {{ {deeper} }}"),
                1 => format!("{{ {right} }} OPTIONAL {{ {deeper} }} MINUS {{ ?s ?any ?x }}"),
                2 => format!("{{ {right} }} MINUS {{ {deeper} }}"),
                3 => format!("?s ?any ?z OPTIONAL {{ {right} FILTER EXISTS {{ {deeper} }} }}"),
                _ => right,
            };
            // A sub-SELECT that computes a variable with the name of an outer one.
            let (left, inner) = match i % 6 {
                5 => (
                    format!("{{ {left} }} VALUES ?count {{ 1 2 3 }}"),
                    format!("?s ?any ?z {{ SELECT ?key (COUNT(*) AS ?count) {{ ?s ?key ?z {{ {inner} }} }} GROUP BY ?key ORDER BY ?count ?key LIMIT 1 }}"),
                ),
                // One that computes nothing where a value is no number.
                4 => (
                    format!("{{ {left} }} VALUES ?sum {{ 1 2 3 }}"),
                    format!("{{ {inner} }} MINUS {{ SELECT (SUM(?z) AS ?sum) {{ ?s ?key ?z }} GROUP BY ?s ?key }}"),
                ),
                _ => (left, inner),
            };
            let not = if i % 3 == 0 { "NOT" } else { "" };
            let q = format!("PREFIX : <http://e/> SELECT * {{ {{ {left} }} FILTER {not} EXISTS {{ {inner} }} }}");
            // The definition says nothing about LATERAL.
            if q.contains("LATERAL") {
                continue;
            }
            let budget = QueryBudget { exists_semantics: Some(ExistsSemantics::Draft20261222), ..QueryBudget::unlimited() };
            let result = query_with_budget(&graph, &q, &budget).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{q}"));
            let (vars, rows) = reference.select(&q);
            let expected = lines(&vars, &rows);
            assert_eq!(lines(&result.vars, &result.rows), expected, "seed {seed}\n{q}");
            tested += 1;
            with_solutions += usize::from(!expected.is_empty());
            let older = query(&graph, &q).unwrap();
            differ += usize::from(lines(&older.vars, &older.rows) != expected);
        }
    }
    assert!(tested > 350 && with_solutions > 120 && differ > 20, "{tested} {with_solutions} {differ}");
}
