use super::exists_group::LIMIT;
use super::exists_join::{BATCHED, DISABLED};
use super::exists_join_tests::{
    condition, expression, group, terms_graph, Random, BIND_OUTER, PREFIX, XSD,
};
use super::exists_value::{JOINED, TESTED};
use super::*;

/// The rows in order, or the error, checked against one evaluation per solution.
fn check(g: &Graph, q: &str) -> Result<Vec<String>, String> {
    let q = format!("{XSD}{PREFIX}{q}");
    let run =
        || crate::query(g, &q).map(|r| r.rows.iter().map(|r| format!("{r:?}")).collect::<Vec<_>>());
    TESTED.set(0);
    JOINED.set(0);
    BATCHED.set(0);
    let batched = run();
    let counts = (TESTED.get(), JOINED.get(), BATCHED.get());
    DISABLED.set(true);
    let single = run();
    DISABLED.set(false);
    assert_eq!(counts, (TESTED.get(), JOINED.get(), BATCHED.get()));
    assert_eq!(batched, single, "{q}");
    batched
}

/// Queries with a test in each place that has an expression. `#` is the test.
const PLACES: &[&str] = &[
    "SELECT * { ?a :p0 ?b FILTER(# || ?b = 1) }",
    "SELECT * { ?a :p0 ?b FILTER(?b = 1 || #) }",
    "SELECT * { ?a :p0 ?b FILTER(# = (?b = 1)) }",
    "SELECT * { ?a :p0 ?b FILTER(ISIRI(?b) || !(?b = 1 && #)) FILTER(?b != 2) }",
    "SELECT * { ?a :p0 ?b FILTER(IF(ISIRI(?a), #, ?b)) }",
    "SELECT * { ?a :p0 ?b FILTER(COALESCE(?b + 1 > 2, #)) }",
    "SELECT * { ?a :p0 ?b FILTER(COALESCE(?none, ?b + 1 > 2, #)) }",
    "SELECT * { ?a :p0 ?b FILTER(# IN (false, ?b)) }",
    "SELECT * { ?a :p0 ?b FILTER(STR(#) = \"true\") }",
    "SELECT * { ?a :p0 ?b BIND(# AS ?z) }",
    "SELECT * { ?a :p0 ?b BIND(IF(#, 1, 0) + 1 AS ?z) FILTER(?z = 2) }",
    "SELECT ?a (# AS ?z) { ?a :p0 ?b }",
    "SELECT * { ?a :p0 ?b } ORDER BY # DESC(?b)",
    "SELECT * { ?a :p0 ?b } ORDER BY DESC(#) ?b LIMIT 3",
    "SELECT ?a (SUM(IF(#, 1, 0)) AS ?n) { ?a :p0 ?b } GROUP BY ?a",
    "SELECT (COUNT(DISTINCT #) AS ?n) (COUNT(*) AS ?m) (GROUP_CONCAT(IF(#, ?b, ?a)) AS ?l) { ?a :p0 ?b }",
    "SELECT ?z (COUNT(*) AS ?n) { ?a :p0 ?b } GROUP BY (# AS ?z)",
    "SELECT ?a ?b (COUNT(*) AS ?n) { ?a :p0 ?b } GROUP BY ?a ?b HAVING(# || COUNT(*) > 1)",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?a :p0 ?c FILTER(#) } }",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?a :p0 ?c FILTER(!# && ?c != 1) } }",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?t :p0 ?c FILTER(# || ?t = ?a) } }",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?a :p0 ?c FILTER(#) } } LIMIT 2",
];

/// These need one evaluation for each solution.
const DECLINED: &[&str] = &[
    // How often a call runs, and in which order, can be observed.
    "SELECT * { ?a :p0 ?b BIND(IF(#, RAND() < 2, false) AS ?z) }",
    "SELECT * { ?a :p0 ?b FILTER(# || RAND() > 2) }",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?a :p0 ?c FILTER(# && RAND() < 2) } }",
    // The aggregate compares every column.
    "SELECT (COUNT(DISTINCT *) AS ?n) (SUM(IF(#, 1, 0)) AS ?m) { ?a :p0 ?b }",
    // The key of the OPTIONAL can be unbound on either side.
    "SELECT * { ?a :p1 ?b OPTIONAL { ?b :p2 ?c } OPTIONAL { ?t :p0 ?c FILTER(#) } }",
    "SELECT * { ?a :p1 ?b OPTIONAL { ?t :p0 ?y OPTIONAL { ?y :p2 ?b } FILTER(#) } }",
    // The solutions have blank nodes that a later BNODE has to repeat.
    "SELECT ?a ?b ?same { { SELECT * { ?a :p0 ?b BIND(BNODE('x') AS ?n) } ORDER BY # } BIND(BNODE('x') = ?n AS ?same) }",
];

const TESTS: &[&str] = &[
    "EXISTS { ?a :p2 ?x }",
    "NOT EXISTS { ?x :p1 ?b }",
    "EXISTS { ?a :p1 ?x OPTIONAL { ?x :p2 ?y } FILTER(!BOUND(?y)) }",
];

#[test]
fn a_test_in_any_place_is_batched() {
    for place in PLACES {
        for test in TESTS {
            let mut used = 0;
            for seed in 0..12 {
                check(&terms_graph(seed), &place.replace('#', test)).unwrap();
                used += TESTED.get();
            }
            assert!(used > 0, "never batched: {place} {test}");
        }
    }
}

#[test]
fn other_places_keep_one_evaluation_per_solution() {
    for q in DECLINED {
        for test in TESTS {
            for seed in 0..12 {
                // RAND() is only compared with values that it cannot have.
                check(&terms_graph(seed), &q.replace('#', test)).unwrap();
                assert_eq!((TESTED.get(), JOINED.get()), (0, 0), "{q} {test}");
            }
        }
    }
}

/// Only the solutions whose value depends on a test are tested, and pairs are
/// only collected while there are few of them.
#[test]
fn the_work_is_bounded() {
    let mut ttl = String::from(PREFIX);
    for i in 0..100 {
        ttl += &format!(":s{i} :v {i} ; :w {} ; :same 1 .\n", i % 10);
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let test = "EXISTS { ?t :w ?v }";
    for (expression, tested) in [
        ("#", 100),
        ("?v < 30 || #", 70),
        ("?v < 30 && #", 30),
        ("IF(?v < 30, #, 1)", 30),
        ("IF(?v < 30, 1, #)", 70),
        ("IF(?v < 30, #, NOT #)", 100),
        ("COALESCE(IF(?v < 30, 1/0, 1), #)", 30),
        ("COALESCE(#, #)", 100),
        ("?v < 30 || (?v >= 60 && #)", 40),
        ("(?v < 30 || #) && (?v > 90 || #)", 100),
        ("?v = 5 && #", 1),
        ("?v = -5 && #", 0),
        // An error decides neither.
        ("1 / (?v - 40) < 0 && #", 41),
        ("1 / (?v - 40) < 0 || #", 60),
        // The other test needs one evaluation per solution. If it decides which
        // solutions need this one, it is not evaluated twice for that.
        (
            "NOT EXISTS { ?t :w ?w BIND(?w - ?v AS ?d) FILTER(BOUND(?d)) } || #",
            0,
        ),
        (
            "# || EXISTS { ?t :w ?w BIND(?w - ?v AS ?d) FILTER(BOUND(?d)) }",
            100,
        ),
    ] {
        check(
            &g,
            &format!(
                "SELECT * {{ ?s :v ?v BIND({} AS ?z) }}",
                expression.replace('#', test)
            ),
        )
        .unwrap();
        assert_eq!(TESTED.get(), tested, "{expression}");
    }
    // 1,000 pairs, of which 10 pass the other condition.
    let q = |test: &str| {
        format!("SELECT * {{ ?s :w ?w OPTIONAL {{ ?t :w ?w ; :v ?v FILTER({test} && ?t = ?s && ?v < 10) }} }}")
    };
    check(&g, &q("EXISTS { ?s :w ?v }")).unwrap();
    assert_eq!((TESTED.get(), JOINED.get()), (10, 1));
    let q =
        "SELECT * { ?s :same ?o OPTIONAL { ?t :same ?o FILTER EXISTS { ?s :w ?x . ?t :v ?x } } }";
    let rows = check(&g, q).unwrap();
    assert_eq!((rows.len(), TESTED.get(), JOINED.get()), (100, 10_000, 1));
    LIMIT.set(9_999);
    check(&g, q).unwrap();
    LIMIT.set(1 << 22);
    assert_eq!((TESTED.get(), JOINED.get()), (0, 0));
    // Pairs are of no use for a test that cannot be batched.
    let q = "SELECT * { ?s :v ?v OPTIONAL { ?s :w ?w FILTER EXISTS { ?t :w ?x BIND(?x - ?v AS ?d) FILTER(BOUND(?d)) } } }";
    check(&g, q).unwrap();
    assert_eq!((TESTED.get(), JOINED.get()), (0, 0));
}

/// One solution starts lookups as well. Substitution would read each pattern.
#[test]
fn one_solution_does_not_read_the_whole_pattern() {
    let mut ttl = String::from(PREFIX);
    for i in 0..3000 {
        ttl += &format!(
            ":s{i} :name \"n{i}\" ; :next :s{} ; :v {i} .\n",
            (i + 1) % 3000
        );
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let test = "EXISTS { ?s :next ?t . ?t :v ?v }";
    for q in [
        "SELECT * { ?s :name \"n7\" FILTER # }",
        "SELECT * { ?s :name \"n7\" FILTER NOT # }",
        "SELECT * { ?s :name \"n7\" FILTER(# || ?s = :s1) }",
        "SELECT * { ?s :name \"n7\" BIND(# AS ?z) }",
        "SELECT * { ?s :name \"n7\" } ORDER BY #",
        "SELECT (COUNT(IF(#, 1, 1/0)) AS ?z) { ?s :name \"n7\" }",
        "SELECT * { ?r :name \"n7\" OPTIONAL { ?r :next ?s FILTER # } }",
    ] {
        restrict::SEEDED.set(0);
        check(&g, &q.replace('#', test)).unwrap();
        assert_eq!(restrict::SEEDED.get(), 1, "{q}");
    }
}

/// Equal rows of the left side each keep their own solutions, in the same order.
#[test]
fn an_optional_keeps_each_row_without_a_match() {
    let g = Graph::load_str(
        "PREFIX : <http://ex/> :a :l 1, 2 . :b :l 1 . :c :l 3 . :d :l 4 . :a :r 10, 11 . :b :r 12 . :c :r 13 . :e :r 14 .
         :x :ok 11 . :x :ok 13 . :y :no 1 .",
        "turtle",
    )
    .unwrap();
    let rows = |left: &str, test: &str| {
        let q = format!("SELECT ?s ?v {{ {left} OPTIONAL {{ ?s :r ?v FILTER({test}) }} }}");
        let rows = check(&g, &q).unwrap();
        assert_eq!(JOINED.get(), 1, "{q}");
        let bound = rows.iter().filter(|r| !r.contains("None")).count();
        (rows.len(), bound)
    };
    let twice = "{ ?s :l ?o } UNION { ?s :l ?o }";
    assert_eq!(rows("?s :l ?o", "EXISTS { ?x :ok ?v }"), (5, 3));
    assert_eq!(rows(twice, "EXISTS { ?x :ok ?v }"), (10, 6));
    assert_eq!(rows(twice, "NOT EXISTS { ?x :ok ?v }"), (10, 6));
    assert_eq!(rows(twice, "EXISTS { ?x :no ?v }"), (10, 0));
    assert_eq!(rows(twice, "EXISTS { ?x :no ?v } || ?v = 10"), (10, 4));
    // The test reads a variable of the left side that is not in the right one.
    assert_eq!(
        rows(
            "?s :l ?o",
            "EXISTS { ?x :ok ?v ; :ok ?w FILTER(?w - 10 = ?o) }"
        ),
        (5, 2)
    );
}

#[test]
fn a_batched_value_stops_when_cancelled_or_too_late() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};
    let g = terms_graph(1);
    for place in PLACES {
        let q = format!("{XSD}{PREFIX}{}", place.replace('#', TESTS[0]));
        let prepared = crate::PreparedQuery::parse(&q).unwrap();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let expired = QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..QueryBudget::unlimited()
        };
        for (budget, cause) in [
            (
                QueryBudget::cancelled_by(cancelled),
                BudgetExceeded::Cancelled,
            ),
            (expired, BudgetExceeded::Deadline),
        ] {
            let result = crate::query_prepared_with_budget_detailed(&g, &prepared, &budget);
            assert_eq!(result.unwrap_err(), QueryFailure::Budget(cause), "{q}");
        }
    }
}

/// An expression with tests in it.
fn value(random: &mut Random, depth: usize) -> String {
    if depth == 0 || random.below(4) == 0 {
        return match random.below(6) {
            0 => expression(random, 1),
            1 => condition(random, 1),
            2 => format!("NOT EXISTS {{ {} }}", group(random, 1)),
            3 => random.pick(TESTS).to_string(),
            _ => format!("EXISTS {{ {} }}", group(random, 1)),
        };
    }
    let mut v = || value(random, depth - 1);
    let (a, b, c) = (v(), v(), v());
    match random.below(10) {
        0 | 1 => format!("({a} || {b})"),
        2 | 3 => format!("({a} && {b})"),
        4 => format!("IF({a}, {b}, {c})"),
        5 => format!("COALESCE({a}, {b}, {c})"),
        6 => format!("(!{a})"),
        7 => format!("({a} = {b})"),
        8 => format!("({a} IN ({b}, {c}))"),
        _ => format!("COALESCE(1 / IF({a}, 0, 1), {b})"),
    }
}

/// Random expressions in every place, with random groups in the tests.
#[test]
fn random_expressions_match_substitution() {
    let read =
        |name: &str, default: usize| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("EXISTS_VALUES", 1000), read("EXISTS_SEED", 0));
    let graphs: Vec<Graph> = (0..40).map(terms_graph).collect();
    let (mut valid, mut tested, mut joined) = (0, 0, 0);
    for seed in start..start + count {
        restrict::ALWAYS.set(seed % 3 == 1);
        let mut random = Random::new(seed as u64 + 5000);
        let outer = random.pick(BIND_OUTER);
        let (v, w) = (value(&mut random, 2), value(&mut random, 1));
        let q = match random.below(9) {
            0 => format!("SELECT * {{ {outer} FILTER({v}) }}"),
            1 => format!("SELECT * {{ {outer} BIND({v} AS ?z) FILTER(?z || {w}) }}"),
            2 => format!("SELECT * {{ {outer} }} ORDER BY {v} DESC({w})"),
            3 => format!("SELECT * {{ {outer} }} ORDER BY DESC({v}) LIMIT {}", random.below(5)),
            4 => format!("SELECT ?a (COUNT(DISTINCT {v}) AS ?n) (MIN({w}) AS ?m) {{ {outer} }} GROUP BY ?a"),
            5 => format!("SELECT ?z (COUNT(*) AS ?n) {{ {outer} }} GROUP BY ({v} AS ?z) HAVING(COUNT(*) > 1 || {w})"),
            _ => {
                let right = random.pick(&["?a :p0 ?x", "?a ?p ?x", "?b :p1 ?x", "?c :p2 ?x", "?t :p1 ?x"]);
                format!("SELECT * {{ {outer} OPTIONAL {{ {right} FILTER({v}) }} }}")
            }
        };
        valid += usize::from(check(&graphs[seed % graphs.len()], &q).is_ok());
        tested += usize::from(TESTED.get() > 0);
        joined += usize::from(JOINED.get() > 0);
    }
    restrict::ALWAYS.set(false);
    println!("{valid} of {count} valid, {tested} tested, {joined} joined");
    assert!(valid > count / 2 && tested > count / 4 && joined > count / 20);
}
