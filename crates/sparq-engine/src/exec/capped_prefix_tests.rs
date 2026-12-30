use super::capped_prefix::{ENOUGH, FIRST, SHORT};
use super::graph_keys::VISITED;
use super::restrict_tests::{dataset, group, sorted, Random, PREFIX};
use super::*;
use std::fmt::Write;

/// Operators above a group `#` that can drop its rows, or none.
const ABOVE: &[&str] = &[
    "SELECT * { # }",
    "SELECT * { # FILTER EXISTS { ?a :p1 ?b } }",
    "SELECT * { # FILTER NOT EXISTS { ?a :p1 ?z . ?z :p2 ?b } }",
    "SELECT * { # FILTER(?a = ?b || EXISTS { ?b :p0 ?a }) }",
    "SELECT * { { # } FILTER(?a != :n1) BIND(STR(?a) AS ?s) }",
    "SELECT * { GRAPH ?g { # } FILTER(?g != :g0) }",
    "SELECT * { GRAPH ?g { # } }",
    "SELECT * { GRAPH ?a { # } }",
    "SELECT * { GRAPH :g1 { # } FILTER EXISTS { ?a :p0 ?b } }",
    "SELECT ?a { GRAPH ?g { # } }",
    "SELECT DISTINCT ?a { # }",
    "SELECT DISTINCT ?a ?b { # }",
    "SELECT DISTINCT ?g { GRAPH ?g { # } }",
    "SELECT DISTINCT * { # FILTER EXISTS { ?a :p1 ?b } }",
    "SELECT * { { SELECT DISTINCT ?a ?b { # } } ?a :p2 ?c }",
];

/// A slice has as many solutions as it should, and each is one of the whole
/// answer.
#[test]
fn random_slices_are_parts_of_the_whole_answer() {
    let read =
        |name: &str, default: usize| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("SLICES", 4000), read("SLICES_SEED", 0));
    let graphs: Vec<Graph> = (0..16).map(dataset).collect();
    ENOUGH.set(0);
    SHORT.set(0);
    let mut asked = 0;
    for seed in start..start + count {
        let mut random = Random::new(seed as u64 + 1);
        let q = random.pick(ABOVE).replace('#', &group(&mut random, 2));
        // A random subquery can name one variable twice, which is an error.
        if crate::PreparedQuery::parse(&format!("{PREFIX}{q}")).is_err() {
            continue;
        }
        let graph = &graphs[seed % graphs.len()];
        let mut rows = sorted(graph, &format!("{PREFIX}{q}"));
        FIRST.set(1 + random.below(6));
        let (limit, offset) = (random.below(9), random.below(3) * random.below(6));
        let sliced = format!("{PREFIX}{q} LIMIT {limit} OFFSET {offset}");
        let few = sorted(graph, &sliced);
        let expected = limit.min(rows.len().saturating_sub(offset));
        assert_eq!(few.len(), expected, "{sliced}");
        let any = !rows.is_empty();
        for row in &few {
            let at = rows.binary_search(row);
            rows.remove(at.unwrap_or_else(|_| panic!("{row}: {sliced}")));
        }
        if let Some(pattern) = q.strip_prefix("SELECT * ") {
            asked += 1;
            let ask = format!("{PREFIX}ASK {pattern}");
            assert_eq!(crate::ask(graph, &ask).unwrap(), any, "{ask}");
        }
        FIRST.set(CAPPED_SEED_BLOCK);
    }
    println!(
        "{asked} ASK, {} prefixes enough, {} short",
        ENOUGH.get(),
        SHORT.get()
    );
    assert!(asked * 4 > count && ENOUGH.get() * 4 > count && SHORT.get() * 20 > count);
}

fn numbered(count: usize) -> Graph {
    let mut trig = PREFIX.to_owned();
    for i in 0..count {
        writeln!(trig, ":s{i} :p :o{i} ; :q {i} ; :r :c{} .", i % 7).unwrap();
        writeln!(trig, "GRAPH :g{} {{ :s{i} :p :o{i} ; :q {i} . }}", i % 40).unwrap();
    }
    Graph::load_dataset(&trig, "trig").unwrap()
}

#[test]
fn a_prefix_is_as_long_as_it_has_to_be() {
    let g = numbered(5_000);
    for (q, rows, enough, short) in [
        ("SELECT * { ?s :p ?o FILTER EXISTS { ?s :r ?c } } LIMIT 5", 5, 1, 0),
        // One of 50 solutions, so the first prefix has too few.
        ("SELECT * { ?s :q ?o FILTER EXISTS { ?s :q ?n FILTER(?n / 50 = FLOOR(?n / 50)) } } LIMIT 90", 90, 1, 1),
        ("SELECT * { ?s :p ?o FILTER EXISTS { ?s :none ?c } } LIMIT 5", 0, 0, 1),
        ("SELECT DISTINCT ?s ?o { ?s :p ?o ; :q ?n } LIMIT 5", 5, 1, 0),
        // Only seven values exist, and more input would hardly add another.
        ("SELECT DISTINCT ?c ?x { ?s :r ?c OPTIONAL { ?s :none ?x } } LIMIT 9", 7, 0, 1),
        // Better streamed, and longer than any prefix.
        ("SELECT * { ?s :p ?o FILTER EXISTS { ?s :r ?c } } LIMIT 9000", 5_000, 0, 0),
        ("SELECT * { ?s :p ?o FILTER EXISTS { ?s :r ?c } } LIMIT 40000", 5_000, 0, 0),
        // An unknown number of calls would be missing.
        ("SELECT * { ?s :p ?o FILTER(EXISTS { ?s :r ?c } && RAND() < 2) } LIMIT 5", 5, 0, 0),
        ("SELECT * { ?s :p ?o FILTER EXISTS { ?s :r ?c } } ORDER BY ?s LIMIT 5", 5, 0, 0),
    ] {
        ENOUGH.set(0);
        SHORT.set(0);
        assert_eq!(crate::query(&g, &format!("{PREFIX}{q}")).unwrap().rows.len(), rows, "{q}");
        assert_eq!((ENOUGH.get(), SHORT.get()), (enough, short), "{q}");
    }
}

/// A limit on numbers can fail on a solution after the prefix.
#[test]
fn a_strict_evaluation_reads_everything() {
    let g = numbered(100);
    let strict = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..crate::QueryBudget::unlimited()
    };
    let q = format!("{PREFIX}SELECT * {{ ?s :p ?o FILTER EXISTS {{ ?s :r ?c }} }} LIMIT 5");
    for (budget, enough) in [(crate::QueryBudget::unlimited(), 1), (strict, 0)] {
        ENOUGH.set(0);
        let rows = crate::query_with_budget(&g, &q, &budget).unwrap().rows;
        assert_eq!((rows.len(), ENOUGH.get()), (5, enough));
    }
}

#[test]
fn a_limit_visits_no_more_graphs_than_it_needs() {
    let g = numbered(2_000);
    for (q, visited) in [
        ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 5", 1),
        ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 50", 1),
        ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 51", 2),
        ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 5 OFFSET 100", 3),
        (
            "SELECT ?o { { GRAPH ?g { ?s :p ?o } } UNION { ?s :p ?o } } LIMIT 5",
            1,
        ),
        (
            "SELECT * { GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?n } } } LIMIT 5",
            1,
        ),
        ("SELECT * { GRAPH ?g { ?s :none ?o } } LIMIT 5", 40),
        ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 0", 1),
        ("ASK { GRAPH ?g { ?s :p ?o } }", 1),
        ("ASK { GRAPH ?g { ?s :p :o7 } }", 8),
        // Counted after the rows that name another graph are gone.
        (
            "SELECT * { GRAPH ?g { VALUES (?g ?x) { (:g3 1) (:g3 2) (:g5 1) } } } LIMIT 3",
            6,
        ),
        ("SELECT * { GRAPH ?g { ?s :p ?o } } ORDER BY ?o LIMIT 5", 40),
    ] {
        VISITED.set(0);
        let q = format!("{PREFIX}{q}");
        crate::query_json(&g, &q).unwrap();
        assert_eq!(VISITED.get(), visited, "{q}");
    }
}

/// The named graphs of a view, also if it has no default graph.
#[test]
fn a_limit_only_counts_what_a_view_shows() {
    let g = numbered(400);
    let name = |n: usize| Term::from(oxrdf::NamedNode::new_unchecked(format!("http://ex/g{n}")));
    let named = std::sync::Arc::new([name(7), name(9)].into_iter().collect());
    for default in [
        crate::DefaultGraphMode::Empty,
        crate::DefaultGraphMode::StoreDefault,
    ] {
        let empty = matches!(default, crate::DefaultGraphMode::Empty);
        let view = crate::DatasetView {
            base: &g,
            named: std::sync::Arc::clone(&named),
            default,
        };
        for (q, all, without_default) in [
            ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 15", 15, 15),
            ("SELECT * { GRAPH ?g { ?s :p ?o } } LIMIT 50", 20, 20),
            ("SELECT * { GRAPH :g1 { ?s :p ?o } } LIMIT 5", 0, 0),
            (
                "SELECT * { { ?s :p ?o } UNION { GRAPH ?g { ?s :p ?o } } } LIMIT 500",
                420,
                20,
            ),
            ("SELECT * { ?s :p ?o } LIMIT 5", 5, 0),
            ("SELECT DISTINCT ?s { ?s :p ?o ; :q ?n } LIMIT 5", 5, 0),
            (
                "SELECT * { GRAPH ?g { ?s :p ?o } FILTER EXISTS { ?s :q ?n } } LIMIT 5",
                5,
                0,
            ),
            (
                "SELECT * { GRAPH ?g { ?s :p ?o FILTER EXISTS { ?s :q ?n } } } LIMIT 5",
                5,
                5,
            ),
        ] {
            VISITED.set(0);
            let rows = crate::query_view(&view, &format!("{PREFIX}{q}"))
                .unwrap()
                .rows
                .len();
            assert_eq!(rows, if empty { without_default } else { all }, "{q}");
            assert!(VISITED.get() <= 4, "{q}");
        }
    }
}

#[test]
fn distinct_values_of_a_pattern_stop_at_the_limit() {
    let g = numbered(3_000);
    for g in [&g, &g.fork().into_compressed()] {
        for (q, rows) in [
            ("SELECT DISTINCT ?s { ?s :p ?o } LIMIT 5", 5),
            ("SELECT DISTINCT ?c { ?s :r ?c } LIMIT 5", 5),
            ("SELECT DISTINCT ?c { ?s :r ?c } LIMIT 7", 7),
            ("SELECT DISTINCT ?c { ?s :r ?c } LIMIT 8", 7),
            ("SELECT DISTINCT ?c { ?s :r ?c } LIMIT 5 OFFSET 4", 3),
            ("SELECT DISTINCT ?p { ?s ?p ?o } LIMIT 2", 2),
            ("SELECT DISTINCT ?p { :s7 ?p ?o } LIMIT 9", 3),
            ("SELECT DISTINCT ?c { ?s :r ?c } LIMIT 0", 0),
            // No triple has the same term twice, or a triple term.
            ("SELECT DISTINCT ?p { ?x ?p ?x } LIMIT 2", 0),
            ("SELECT DISTINCT ?s { ?s :p <<( ?x ?y ?z )>> } LIMIT 2", 0),
        ] {
            let q = format!("{PREFIX}{q}");
            let few = sorted(g, &q);
            assert_eq!(few.len(), rows, "{q}");
            assert!(few.windows(2).all(|two| two[0] != two[1]), "{q}: {few:?}");
        }
    }
    distinct_pushdown::reset_stats();
    crate::query(&g, &format!("{PREFIX}SELECT DISTINCT ?s {{ ?s :p ?o }} LIMIT 5")).unwrap();
    assert_eq!(distinct_pushdown::stats(), (true, 5, 5));
}

/// The seed of a join is only read as far as needed.
#[test]
fn a_limit_does_not_scan_all_seeds_of_a_join() {
    let g = numbered(20_000);
    let budget = crate::QueryBudget {
        max_bytes: Some(100_000),
        ..crate::QueryBudget::unlimited()
    };
    for q in [
        "SELECT * { ?s :p ?o ; :q ?n } LIMIT 5",
        "SELECT * { ?s :p ?o ; :q ?n ; :r ?c FILTER(?n + 1 > 5) } LIMIT 5",
        "SELECT DISTINCT ?s ?n { ?s :p ?o ; :q ?n } LIMIT 5",
    ] {
        let q = format!("{PREFIX}{q}");
        let run = |q: &str| crate::query_with_budget(&g, q, &budget);
        assert_eq!(run(&q).unwrap().rows.len(), 5, "{q}");
        assert!(run(&q.replace(" LIMIT 5", "")).is_err(), "{q}");
    }
}
