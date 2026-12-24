use super::exists_join::{BATCHED, DISABLED};
use super::*;

const PREFIX: &str = "PREFIX : <http://ex/> ";

/// Small enough for every key to collide, with shared terms in all
/// positions, numeric literals that are equal but not identical, and a
/// second graph.
fn graph(seed: u64) -> Graph {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let mut nq = String::new();
    for _ in 0..60 {
        let s = next(9);
        let p = next(4);
        let o = match next(6) {
            0 => format!("\"{}\"^^<http://www.w3.org/2001/XMLSchema#integer>", next(3)),
            1 => format!("\"{}.0\"^^<http://www.w3.org/2001/XMLSchema#decimal>", next(3)),
            2 => format!("_:b{}", next(3)),
            _ => format!("<http://ex/n{}>", next(9)),
        };
        let g = if next(4) == 0 { format!("<http://ex/g{}> ", next(2)) } else { String::new() };
        nq.push_str(&format!("<http://ex/n{s}> <http://ex/p{p}> {o} {g}.\n"));
    }
    Graph::load_dataset(&nq, "nquads").unwrap()
}

fn rows(g: &Graph, q: &str) -> Vec<String> {
    let result = crate::query(g, &format!("{PREFIX}{q}")).unwrap();
    let mut rows: Vec<String> = result.rows.iter().map(|r| format!("{r:?}")).collect();
    rows.sort();
    rows
}

/// Rows with the set-at-a-time path, checked against one evaluation per
/// solution, and the number of tests that used it.
fn check(g: &Graph, q: &str) -> usize {
    BATCHED.set(0);
    let batched = rows(g, q);
    let used = BATCHED.get();
    DISABLED.set(true);
    BATCHED.set(0);
    let single = rows(g, q);
    DISABLED.set(false);
    assert_eq!(BATCHED.get(), 0);
    assert_eq!(batched, single, "{q}");
    used
}

/// Inner groups that one evaluation can answer. `?a`, `?b` and the possibly
/// unbound `?c` come from the outer group.
const BATCHES: &[&str] = &[
    "?a :p2 ?x",
    "?x :p2 ?b",
    "?a ?x ?b",
    "?a :p2 ?c",
    "?a :p2 ?x . ?x :p3 ?y",
    "?x :p0 ?a . ?x :p1 ?y . ?y :p2 ?z",
    "?x :p1 ?c . ?x :p0 ?y",
    "?a :p1 ?x FILTER(?x != ?b)",
    "?a :p1 ?x FILTER(?x = ?b)",
    "?x :p1 ?y FILTER(?y = ?b && ?x != ?a)",
    "?x :p1 ?a FILTER(BOUND(?c))",
    "?a :p1 ?c FILTER(!BOUND(?c) || ISIRI(?c))",
    "?a :p1 ?x FILTER(?x > 0) FILTER(?x >= ?b)",
    "{ ?a :p2 ?x } UNION { ?x :p3 ?a }",
    "{ ?a :p2 ?x } UNION { ?x :p3 ?b }",
    "{ ?a :p2 ?x . ?x :p1 ?y } UNION { ?a :p3 ?b }",
    "?a :p2/:p3 ?x",
    "?a :p2+ ?b",
    "?a :p2* ?b",
    "?a (:p1|^:p2)? ?x . ?x :p0 ?y",
    "?a !(:p1|:p2) ?b",
    "GRAPH ?g { ?a :p1 ?x }",
    "GRAPH ?g { ?a ?p ?x FILTER(?x != ?a) }",
    "GRAPH :g0 { ?a ?p ?x } ?x ?q ?b",
    "VALUES ?a { :n1 :n2 :absent } ?a :p0 ?x",
    "?a :p0 ?a",
    "?x :p0 ?x . ?a ?q ?x",
    "?a :p0 ?x . ?x :p1 ?y . ?y :p2 ?a",
];

/// Inner groups whose solutions depend on where substitution happens.
const DECLINED: &[&str] = &[
    "?a :p1 ?x OPTIONAL { ?x :p2 ?b }",
    "?a :p1 ?x MINUS { ?a :p2 ?x }",
    "?a :p1 ?x FILTER EXISTS { ?x :p2 ?b }",
    "{ SELECT ?a { ?a :p1 ?b } }",
    "{ ?a :p1 ?x FILTER(?x = ?b) } UNION { ?a :p2 ?x }",
    "{ ?x :p1 ?y FILTER(BOUND(?a)) } ?a :p2 ?x",
    "?a :p1 ?x . BIND(?x AS ?y)",
];

const OUTER: &[&str] = &[
    "?a :p0 ?b",
    "?a :p0 ?b OPTIONAL { ?b :p1 ?c }",
    "?a :p1 ?b OPTIONAL { ?a :p2 ?c }",
    "?a :p0 ?b BIND(CONCAT(\"x\", STR(?b)) AS ?c)",
    "?a :p1 ?z BIND(?z + 1 AS ?b)",
];

#[test]
fn batched_exists_matches_substitution() {
    let mut used = vec![0; BATCHES.len()];
    restrict::SEEDED.set(0);
    for seed in 0..16 {
        restrict::ALWAYS.set(seed % 4 != 0);
        let g = graph(seed);
        for outer in OUTER {
            for (inner, used) in BATCHES.iter().zip(&mut used) {
                for not in ["", "NOT "] {
                    *used += check(&g, &format!("SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} }} }}"));
                }
            }
        }
    }
    restrict::ALWAYS.set(false);
    assert!(restrict::SEEDED.get() > 0);
    for (inner, used) in BATCHES.iter().zip(used) {
        assert!(used > 0, "never batched: {inner}");
    }
}

#[test]
fn batched_exists_declines_substitution_sensitive_groups() {
    for seed in 0..12 {
        let g = graph(seed);
        for outer in OUTER {
            for inner in DECLINED {
                let q = format!("SELECT * {{ {outer} FILTER NOT EXISTS {{ {inner} }} }}");
                assert_eq!(check(&g, &q), 0, "{q}");
            }
        }
    }
}

#[test]
fn conjunctions_test_each_conjunct_once_per_survivor() {
    for seed in 0..12 {
        let g = graph(seed);
        let q = "SELECT * { ?a :p0 ?b OPTIONAL { ?b :p1 ?c } FILTER(ISIRI(?b) \
                 && EXISTS { ?a :p1 ?x } && !BOUND(?c) && NOT EXISTS { ?b :p2 ?x FILTER(?x != ?a) }) }";
        assert!(check(&g, q) <= 2);
        // A disjunction or an extension argument needs the value per row.
        assert_eq!(check(&g, "SELECT * { ?a :p0 ?b FILTER(ISBLANK(?b) || EXISTS { ?a :p1 ?x }) }"), 0);
        assert_eq!(check(&g, "SELECT * { ?a :p0 ?b FILTER(RAND() < 2 && EXISTS { ?a :p1 ?x }) }"), 0);
        // Substitution inside a projection still governs a nested test.
        check(&g, "SELECT * { ?a :p0 ?b FILTER EXISTS { SELECT ?a { ?a :p1 ?x FILTER EXISTS { ?x :p2 ?b } } } }");
    }
}

#[test]
fn uncorrelated_exists_has_one_verdict() {
    let g = graph(1);
    for inner in ["?x :p1 ?y", "?x :absent ?y", "SELECT ?x { ?x :p1 ?y }", "?x :p1 ?y OPTIONAL { ?y :p2 ?z }"] {
        check(&g, &format!("SELECT * {{ ?a :p0 ?b FILTER EXISTS {{ {inner} }} }}"));
    }
}

/// The keys must drive the lookups: the inner relation is far larger than
/// the row limit, while the matching part is small.
#[test]
fn few_solutions_do_not_read_the_whole_inner_relation() {
    let mut nt = String::new();
    for i in 0..5000 {
        nt.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/m{}> .\n", i % 1000));
        nt.push_str(&format!("<http://ex/m{}> <http://ex/q> <http://ex/o{i}> .\n", i % 1000));
        if i % 1000 == 0 {
            nt.push_str(&format!("<http://ex/s{i}> <http://ex/r> <http://ex/s{i}> .\n"));
        }
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let limits = crate::QueryBudget { max_rows: Some(200), ..crate::QueryBudget::unlimited() };
    let q = "SELECT ?s { ?s :r ?s FILTER EXISTS { ?s :p ?m . ?m :q ?o FILTER(?o != ?s) } }";
    let run = || crate::query_with_budget(&g, &format!("{PREFIX}{q}"), &limits);
    assert_eq!(run().unwrap().rows.len(), 5);
    DISABLED.set(true);
    assert!(run().is_err());
    DISABLED.set(false);
}

/// A solution that leaves the shared variable unbound accepts any key.
#[test]
fn unbound_keys_do_not_restrict_the_inner_pattern() {
    let g = Graph::load_str(
        "PREFIX : <http://ex/> :a :p0 :b . :b :p1 :z . :a2 :p0 :b2 . :x :p1 :w . :x :p0 :y .",
        "turtle",
    )
    .unwrap();
    restrict::ALWAYS.set(true);
    let q = "SELECT ?a { ?a :p0 ?b OPTIONAL { ?b :p1 ?c } FILTER EXISTS { ?x :p1 ?c . ?x :p0 ?y } }";
    assert_eq!(check(&g, q), 1);
    assert_eq!(rows(&g, q).len(), 2);
    restrict::ALWAYS.set(false);
}
