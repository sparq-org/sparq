use super::graph_keys_tests::graphs;
use super::graph_modifiers::PUSHED;
use super::restrict_tests::{check, Random, PREFIX};
use super::*;

const NAMES: &[&str] = &["?g", "?g", "?g", "?g", ":g1", ":g2", ":none"];

const INNER: &[&str] = &[
    "?a :p1 ?b",
    "?a ?p ?b",
    "?a :p1 ?b . ?b :p2 ?c",
    "?a :p1 ?b OPTIONAL { ?b :p2 ?c }",
    "{ ?a :p1 ?b } UNION { ?b :p2 ?c }",
    "?a :p1 ?b BIND(STR(?b) AS ?c)",
    "?a :p1 ?b FILTER(?b != :n1)",
    "?a :p1 ?b MINUS { ?a :p2 ?b }",
    "SELECT ?a (COUNT(*) AS ?b) { ?a :p1 ?c } GROUP BY ?a",
    "SELECT (COUNT(*) AS ?b) { ?a :p1 ?c }",
    "SELECT DISTINCT ?b { ?a :p1 ?b }",
    "SELECT ?a { ?g :p1 ?a }",
    // The name of the graph is needed inside.
    "?g ?p ?b",
    "?a ?p ?g",
    "?a :p1 ?b FILTER(?g != :g0)",
    "VALUES (?a ?b) { (1 2) (UNDEF :n1) }",
    "",
];

const STEPS: &[&str] = &[
    "",
    "",
    "",
    "FILTER(?b != :n2)",
    "FILTER(?g != :g0)",
    "FILTER(?b != :n2 && ?g != :g0)",
    "FILTER(?b != ?g)",
    "FILTER(!BOUND(?c))",
    "FILTER(?zz = 1)",
    "BIND(STR(?b) AS ?x)",
    "BIND(STR(?g) AS ?x)",
    "BIND(CONCAT(STR(?g), STR(?b)) AS ?x) FILTER(CONTAINS(?x, \"n1\"))",
    "BIND(STR(?b) AS ?x) FILTER(STRLEN(?x) > 1)",
    "BIND(ISBLANK(BNODE()) AS ?y)",
    "FILTER EXISTS { ?a :p0 ?d }",
    "FILTER NOT EXISTS { GRAPH ?g { ?a :p0 ?d } }",
];

/// Around `G`, a GRAPH pattern and its steps.
const SHAPES: &[&str] = &[
    "SELECT * { G }",
    "SELECT ?a { G }",
    "SELECT ?g ?b { G }",
    "SELECT ?x ?a { G }",
    "SELECT ?zz { G }",
    "SELECT ?a { G } ORDER BY ?b",
    "SELECT DISTINCT ?g { G }",
    "SELECT DISTINCT ?a { G }",
    "SELECT DISTINCT ?g ?a { G }",
    "SELECT DISTINCT ?g ?x { G }",
    "SELECT DISTINCT ?x { G }",
    "SELECT DISTINCT ?zz { G }",
    "SELECT DISTINCT ?a { G } ORDER BY ?b ?g",
    "SELECT REDUCED ?a { G }",
    "SELECT (COUNT(*) AS ?n) { G }",
    "SELECT (COUNT(?b) AS ?n) (COUNT(*) AS ?m) (COUNT(?zz) AS ?z) { G }",
    "SELECT (COUNT(?g) AS ?n) { G }",
    "SELECT (COUNT(DISTINCT ?a) AS ?n) { G }",
    "SELECT (COUNT(DISTINCT *) AS ?n) { G }",
    "SELECT (MIN(?b) AS ?n) (MAX(?b) AS ?m) { G }",
    "SELECT (SUM(?b) AS ?n) { G }",
    "SELECT ?g (COUNT(*) AS ?n) { G } GROUP BY ?g",
    "SELECT ?g (COUNT(?c) AS ?n) { G } GROUP BY ?g",
    "SELECT ?g (COUNT(DISTINCT ?b) AS ?n) (MIN(?a) AS ?m) { G } GROUP BY ?g",
    "SELECT ?g ?a (COUNT(*) AS ?n) { G } GROUP BY ?g ?a",
    "SELECT ?g { G } GROUP BY ?g HAVING(COUNT(*) > 2)",
    "SELECT ?a (COUNT(*) AS ?n) { G } GROUP BY ?a",
    "SELECT ?a (MAX(?b) AS ?n) { G } GROUP BY ?a",
    "SELECT ?x (COUNT(*) AS ?n) { G } GROUP BY ?x",
    "SELECT ?g ?x (COUNT(*) AS ?n) { G } GROUP BY ?g ?x",
    "SELECT ?g (COUNT(?x) AS ?n) { G } GROUP BY ?g",
    "SELECT ?zz (COUNT(*) AS ?n) { G } GROUP BY ?zz",
    "SELECT ?g (COUNT(IF(?b = ?g, 1, 1/0)) AS ?n) { G } GROUP BY ?g",
    "SELECT ?g { G } GROUP BY ?g",
    "SELECT ?a ?n { ?a :p1 ?z { SELECT ?a (COUNT(*) AS ?n) { G } GROUP BY ?a } }",
    "SELECT ?g ?n { ?g :p0 ?z { SELECT ?g (COUNT(*) AS ?n) { G } GROUP BY ?g } }",
    "SELECT * { ?a :p1 ?z FILTER EXISTS { SELECT ?a { G } GROUP BY ?a HAVING(COUNT(*) > 1) } }",
];

fn setting(name: &str, default: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
fn modifiers_inside_a_graph_do_not_change_the_answer() {
    let (seed, count) = (setting("MODIFIERS_SEED", 1), setting("MODIFIERS", 4000));
    let mut random = Random::new(seed);
    let (mut pushed, mut data) = (0, graphs(seed, true));
    for i in 0..count {
        if i % 50 == 0 {
            // Two graphs with one name have to be combined.
            data = graphs(seed + i, i % 100 == 0);
        }
        let operand = format!(
            "GRAPH {} {{ {} }} {}",
            random.pick(NAMES),
            random.pick(INNER),
            random.pick(STEPS)
        );
        let q = random
            .pick(SHAPES)
            .replacen("G }", &format!("{operand} }}"), 1);
        let q = match random.below(5) {
            0 => q.replacen(" {", " FROM :none FROM NAMED :g1 FROM NAMED :g2 {", 1),
            _ => q,
        };
        PUSHED.set(0);
        check(&data, &q);
        pushed += u64::from(PUSHED.get() > 0);
    }
    println!("{pushed} of {count} queries with modifiers inside a graph");
    assert!(pushed > count / 3);
}

/// Solutions with an equal key can be left out as long as another one is not.
#[test]
fn each_graph_supplies_its_first_solutions() {
    let (seed, count) = (setting("MODIFIERS_SEED", 1), setting("MODIFIERS", 4000) / 4);
    let mut random = Random::new(seed);
    let (mut pushed, mut data) = (0, graphs(seed, true));
    for i in 0..count {
        if i % 50 == 0 {
            data = graphs(seed + i, i % 100 == 0);
        }
        let operand = format!(
            "GRAPH {} {{ {} }} {}",
            random.pick(NAMES),
            random.pick(INNER),
            random.pick(STEPS)
        );
        let order = random.pick(&[
            "SELECT ?b ?a ?c { G } ORDER BY ?b DESC(?a) ?c",
            "SELECT ?a ?b { G } ORDER BY DESC(?b) ?a",
            "SELECT ?a ?x { G } ORDER BY ?x ?a",
            "SELECT ?a ?g { G } ORDER BY ?a ?g",
            "SELECT ?a ?g { G } ORDER BY DESC(?g) ?a",
            "SELECT ?a ?b ?g { G } ORDER BY IF(?g = :g1, ?b, ?a) ?a ?b ?g",
            "SELECT DISTINCT ?a { G } ORDER BY ?a",
            "SELECT DISTINCT ?a ?b { G } ORDER BY DESC(STR(?b)) ?b ?a",
            "SELECT DISTINCT ?a { G } ORDER BY DESC(?b) ?a",
            "SELECT ?b { G } ORDER BY STRLEN(STR(?b)) ?b",
            "SELECT ?b (COUNT(*) AS ?n) { G } GROUP BY ?b ORDER BY DESC(?n) ?b",
        ]);
        let q = format!(
            "{PREFIX}{}",
            order.replacen("G }", &format!("{operand} }}"), 1)
        );
        let rows = |q: &str| {
            let result = crate::query(&data, q).unwrap_or_else(|e| panic!("{e}: {q}"));
            // `1` and `1.0` have no order.
            let row = |r: &Vec<Option<Term>>| {
                format!("{r:?}")
                    .replace("1.0", "1")
                    .replace("decimal", "integer")
            };
            result.rows.iter().map(row).collect::<Vec<_>>()
        };
        let enabled = sip::set_enabled(false);
        let all = rows(&q);
        sip::set_enabled(enabled);
        let (offset, limit) = (random.below(3), random.below(6));
        PUSHED.set(0);
        let q = format!("{q} OFFSET {offset} LIMIT {limit}");
        let expected: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
        assert_eq!(rows(&q), expected, "{q}");
        pushed += u64::from(PUSHED.get() > 0);
    }
    println!("{pushed} of {count} slices with a part inside a graph");
    assert!(pushed > count / 3);
}

#[test]
fn a_view_hides_graphs_from_modifiers() {
    let visible = [":g1", ":g3"].map(|g| {
        Term::from(oxrdf::NamedNode::new_unchecked(
            g.replace(':', "http://ex/"),
        ))
    });
    for seed in 0..4 {
        let data = graphs(seed, true);
        let mut rest = data.fork();
        rest.retain_named(|name, _| visible.contains(name)).unwrap();
        let view = crate::DatasetView {
            base: &data,
            named: std::sync::Arc::new(visible.iter().cloned().collect()),
            default: crate::DefaultGraphMode::StoreDefault,
        };
        for shape in SHAPES {
            for name in ["?g", ":g0", ":g1"] {
                let q = shape.replacen("G }", &format!("GRAPH {name} {{ ?a ?p ?b }} }}"), 1);
                let hidden = crate::with_view(&view, || check(&data, &q));
                assert_eq!(hidden.0, check(&rest, &q).0, "{q}");
            }
        }
    }
}

/// Which modifiers have a part inside the graph.
#[test]
fn modifiers_move_inside_if_the_answer_allows_it() {
    let (single, repeated) = (graphs(3, false), graphs(3, true));
    let pushed = |data: &Graph, q: &str| {
        PUSHED.set(0);
        check(data, q);
        PUSHED.get() > 0
    };
    for (q, moves) in [
        ("SELECT ?g (SAMPLE(?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } } GROUP BY ?g", false),
        ("SELECT ?g (GROUP_CONCAT(?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } } GROUP BY ?g", false),
        ("SELECT * { GRAPH ?g { ?a ?p ?b } }", false),
        ("SELECT ?a ?p ?b { GRAPH ?g { ?a ?p ?b } }", false),
        ("SELECT ?a { GRAPH ?g { ?a ?p ?b } }", true),
        ("SELECT ?a { GRAPH ?g { SELECT ?a { ?a ?p ?b } } }", false),
        ("SELECT * { GRAPH ?g { ?a ?p ?b } FILTER(?a != ?b) }", true),
        ("SELECT * { GRAPH ?g { ?a ?p ?b } FILTER(?a != ?g) }", false),
        (
            "SELECT * { GRAPH ?g { ?a ?p ?b } FILTER(RAND() < 2) }",
            false,
        ),
        (
            "SELECT ?a { GRAPH ?g { ?a ?p ?b } FILTER(RAND() < 2) }",
            false,
        ),
        (
            "SELECT ?a { GRAPH ?g { ?a ?p ?b } BIND(RAND() < 2 AS ?c) }",
            false,
        ),
        (
            "SELECT ?a { GRAPH ?g { ?a ?p ?b } FILTER EXISTS { ?b :p0 ?c } }",
            false,
        ),
        (
            "SELECT * { GRAPH ?g { ?a ?p ?b } BIND(STR(?b) AS ?c) }",
            true,
        ),
        (
            "SELECT * { GRAPH ?g { ?a ?p ?b } BIND(STR(?g) AS ?c) }",
            false,
        ),
        ("SELECT * { GRAPH ?g { ?a ?p ?b } } ORDER BY ?b", false),
        (
            "SELECT (SUM(RAND() * 0) AS ?n) { GRAPH ?g { ?a ?p ?b } }",
            false,
        ),
        ("SELECT (MAX(?b) AS ?n) { GRAPH ?g { ?a ?p ?b } }", true),
        (
            "SELECT (MAX(?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } }",
            false,
        ),
        (
            "SELECT (MAX(?b) AS ?n) { GRAPH :g1 { SELECT ?b { ?a ?p ?b } } }",
            true,
        ),
        (
            "SELECT (MAX(?b) AS ?n) { GRAPH :none { SELECT ?b { ?a ?p ?b } } }",
            false,
        ),
        (
            "SELECT (COUNT(?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } }",
            true,
        ),
        (
            "SELECT (COUNT(DISTINCT ?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } }",
            false,
        ),
    ] {
        assert_eq!(pushed(&single, q), moves, "{q}");
    }
    PUSHED.set(0);
    let random = "SELECT * { GRAPH ?g { ?a ?p ?b } } ORDER BY RAND() LIMIT 1";
    crate::query(&single, random).unwrap();
    assert_eq!(PUSHED.get(), 0);
    // The groups of two graphs with one name belong together.
    let q = "SELECT ?g (MAX(?b) AS ?n) { GRAPH ?g { SELECT ?b { ?a ?p ?b } } } GROUP BY ?g";
    assert!(pushed(&single, q) && !pushed(&repeated, q));
    // Others see how the query is evaluated.
    let q = format!("{PREFIX}SELECT ?a {{ GRAPH ?g {{ ?a ?p ?b }} }}");
    let run = |budget: crate::QueryBudget| {
        PUSHED.set(0);
        crate::query_with_budget(&single, &q, &budget).unwrap();
        PUSHED.get() > 0
    };
    let rows = crate::QueryBudget {
        max_rows: Some(1000),
        ..crate::QueryBudget::unlimited()
    };
    let strict = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..rows.clone()
    };
    assert!(run(rows.clone()) && !run(strict));
    // A query without enough space is tried again as it is written.
    assert!(!budget::with_ordinary_plans(|| run(rows)));
}
