use super::exists_join::{probe, BATCHED, CANCEL_AT, DECIDED, DISABLED, HASHED, LOOKUPS, PAIRS, POLLED};
use super::*;

pub(super) const PREFIX: &str = "PREFIX : <http://ex/> ";

/// Small enough for every key to collide, with shared terms in all
/// positions, numeric literals that are equal but not identical, and a
/// second graph.
pub(super) fn graph(seed: u64) -> Graph {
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

pub(super) fn rows(g: &Graph, q: &str) -> Vec<String> {
    let result = crate::query(g, &format!("{PREFIX}{q}")).unwrap();
    let mut rows: Vec<String> = result.rows.iter().map(|r| format!("{r:?}")).collect();
    rows.sort();
    rows
}

/// Rows with the set-at-a-time path, checked against one evaluation per
/// solution, and the number of tests that used it.
pub(super) fn check(g: &Graph, q: &str) -> usize {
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
    "?b :p0 ?a",
    "?a ?x ?b",
    "?a :p2 ?c",
    "?a :p2 ?x . ?x :p3 ?y",
    "?x :p0 ?a . ?x :p1 ?y . ?y :p2 ?z",
    "?x :p1 ?c . ?x :p0 ?y",
    "?x :p1 ?a . ?x :p0 :n1",
    "?a :p1 ?x FILTER(?x != ?b)",
    "?a :p1 ?x FILTER(?x = ?b)",
    "?x :p1 ?y FILTER(?y = ?b && ?x != ?a)",
    "?x :p1 ?y FILTER(?a = ?x)",
    "?x :p1 ?y FILTER(?y = ?b)",
    "?x :p1 ?y FILTER(sameTerm(?b, ?y))",
    "?x :p1 ?y FILTER(sameTerm(?y, ?c) && ?x = ?a)",
    "?x :p1 ?y FILTER(?x = ?c || ?y = ?b)",
    "?x :p1 ?y FILTER(!(?y = ?b))",
    "?a :p1 ?y FILTER(?y = ?c)",
    "?x :p1 ?c FILTER(?c = ?b)",
    "?x :p1 ?c FILTER(?c != ?b)",
    "{ ?x ?p ?c } UNION { ?x :absent ?y } FILTER(?x = ?c)",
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

pub(super) const OUTER: &[&str] = &[
    "?a :p0 ?b",
    "?a :p0 ?b OPTIONAL { ?b :p1 ?c }",
    "?a :p1 ?b OPTIONAL { ?a :p2 ?c }",
    "?a :p0 ?b BIND(CONCAT(\"x\", STR(?b)) AS ?c)",
    "?a :p1 ?z BIND(?z + 1 AS ?b)",
    // A single solution, another one for each graph.
    "{ SELECT ?a ?b { ?a :p0 ?b } ORDER BY ?b ?a LIMIT 1 }",
];

#[test]
fn batched_exists_matches_substitution() {
    let mut used = vec![0; BATCHES.len()];
    restrict::SEEDED.set(0);
    for seed in 0..16 {
        restrict::ALWAYS.set(seed % 4 == 1);
        restrict::OPTIMISTIC.set(seed % 4 == 2);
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
    restrict::OPTIMISTIC.set(false);
    assert!(restrict::SEEDED.get() > 0);
    for (inner, used) in BATCHES.iter().zip(used) {
        assert!(used > 0, "never batched: {inner}");
    }
}

#[test]
fn conjunctions_test_each_conjunct_once_per_survivor() {
    for seed in 0..12 {
        let g = graph(seed);
        let q = "SELECT * { ?a :p0 ?b OPTIONAL { ?b :p1 ?c } FILTER(ISIRI(?b) \
                 && EXISTS { ?a :p1 ?x } && !BOUND(?c) && NOT EXISTS { ?b :p2 ?x FILTER(?x != ?a) }) }";
        assert!(check(&g, q) <= 2);
        assert!(check(&g, "SELECT * { ?a :p0 ?b FILTER(ISBLANK(?b) || EXISTS { ?a :p1 ?x }) }") <= 1);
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

/// Completed and abandoned lookups from the outer keys during a checked query.
fn seeds(g: &Graph, q: &str) -> (usize, usize) {
    restrict::SEEDED.set(0);
    restrict::ABANDONED.set(0);
    assert_eq!(check(g, q), 1, "{q}");
    (restrict::SEEDED.get(), restrict::ABANDONED.get())
}

#[test]
fn few_keys_with_few_matches_drive_the_inner_pattern() {
    let mut nt = String::new();
    for i in 0..5000 {
        nt.push_str(&format!("<http://ex/s{i}> <http://ex/p> <http://ex/m{}> .\n", i % 1000));
        nt.push_str(&format!("<http://ex/m{}> <http://ex/q> <http://ex/o{i}> .\n", i % 1000));
        if i % 1000 == 0 {
            nt.push_str(&format!("<http://ex/s{i}> <http://ex/r> <http://ex/s{i}> .\n"));
        }
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let q = "SELECT ?s { ?s :r ?s FILTER EXISTS { ?s :p ?m . ?m :q ?o FILTER(?o != ?s) } }";
    assert_eq!(seeds(&g, q), (1, 0));
    assert_eq!(rows(&g, q).len(), 5);
}

/// A key that matches a large part of the graph must not start the plan if
/// another pattern is selective, whether the statistics show it or not.
#[test]
fn keys_with_many_matches_do_not_drive_the_inner_pattern() {
    let mut nt = String::new();
    for i in 0..4000 {
        nt.push_str(&format!("<http://ex/m{i}> <http://ex/type> <http://ex/T{}> .\n", i % 4));
        nt.push_str(&format!("<http://ex/m{i}> <http://ex/skew> <http://ex/U{}> .\n", i.max(2000) % 2001));
        if i % 20 == 0 {
            nt.push_str(&format!("<http://ex/m{i}> <http://ex/status> <http://ex/flagged> .\n"));
        }
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let q = "SELECT ?t { VALUES ?t { :T0 :T1 } FILTER EXISTS { ?y :type ?t . ?y :status :flagged } }";
    assert_eq!(seeds(&g, q), (0, 0));
    // Average fan-out is small here, but one key has half of the triples.
    let q = "SELECT ?t { VALUES ?t { :U0 :U2000 } FILTER EXISTS { ?y :skew ?t . ?y :type ?u } }";
    assert_eq!(seeds(&g, q), (0, 1));
}

/// The greedy order starts at the smallest pattern and expands every city, but
/// another plan starts at the award and reads little. The estimate for the
/// keys looks good only against the first of them.
#[test]
fn lookups_stop_soon_if_a_cheaper_plan_may_exist() {
    let mut nt = String::new();
    for i in 0..20000 {
        nt.push_str(&format!("<http://ex/m{i}> <http://ex/livesIn> <http://ex/c{}> .\n", i % 4));
    }
    for i in 0..400 {
        nt.push_str(&format!("<http://ex/m{}> <http://ex/award> <http://ex/w{}> .\n", i * 47, i % 4));
    }
    for i in 0..100 {
        nt.push_str(&format!("<http://ex/a{i}> <http://ex/locatedIn> <http://ex/c{}> .\n", i % 4));
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let q = "SELECT ?a { VALUES ?a { :a1 :a2 } FILTER EXISTS { ?a :locatedIn ?c . ?z :livesIn ?c . ?z :award :w3 } }";
    assert_eq!(seeds(&g, q), (0, 1));
}

/// Under a row or byte limit the same queries fail as with one evaluation
/// per solution.
#[test]
fn a_limited_working_set_keeps_one_evaluation_per_solution() {
    let g = graph(5);
    let q = format!("{PREFIX}SELECT * {{ ?a :p0 ?b FILTER EXISTS {{ ?a :p1 ?x . ?x :p2 ?y }} }}");
    for max in 1..80 {
        for limits in [
            crate::QueryBudget { max_rows: Some(max), ..crate::QueryBudget::unlimited() },
            crate::QueryBudget { max_bytes: Some(16 * max), ..crate::QueryBudget::unlimited() },
        ] {
            let run = || crate::query_with_budget(&g, &q, &limits).map(|r| format!("{:?}", r.rows));
            BATCHED.set(0);
            let limited = run();
            assert_eq!(BATCHED.get(), 0);
            DISABLED.set(true);
            assert_eq!(limited, run());
            DISABLED.set(false);
        }
    }
}

#[test]
fn an_equality_condition_narrows_the_candidates() {
    let mut nt = String::new();
    for i in 0..300 {
        nt.push_str(&format!("<http://ex/a{i}> <http://ex/p> \"{}\" .\n", i % 7));
        nt.push_str(&format!("<http://ex/b{i}> <http://ex/q> <http://ex/a{}> .\n", i * 2));
        nt.push_str(&format!("<http://ex/b{i}> <http://ex/r> \"{}\" .\n", i % 5));
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    for (inner, most) in [
        ("?x :q ?y FILTER(?y = ?a)", 300),
        ("?x :q ?y FILTER(sameTerm(?a, ?y))", 300),
        ("?x :r ?y FILTER(sameTerm(?y, ?v))", 300),
        ("?a :p ?y . ?x :r ?y FILTER(?y = ?v)", 300),
        // Literals can be equal without being the same term.
        ("?x :r ?y FILTER(?y = ?v)", 0),
        // `?none` is unbound, which is an error in a comparison.
        ("?x :q ?y FILTER(?y = ?none)", 0),
        ("?x :r ?y FILTER(sameTerm(?y, ?none))", 0),
    ] {
        PAIRS.set(0);
        let q = format!("SELECT * {{ ?a :p ?v OPTIONAL {{ ?a :absent ?none }} FILTER NOT EXISTS {{ {inner} }} }}");
        // Literals alone show before the evaluation that it would be useless.
        assert_eq!(check(&g, &q), usize::from(most > 0 || inner.contains("?none")), "{q}");
        assert!(PAIRS.get() <= most, "{} pairs for {inner}", PAIRS.get());
    }
}

/// Terms computed inside the group are not in the vocabulary of the outer
/// solutions, so the group is evaluated for each of those.
#[test]
fn terms_computed_inside_the_group_are_not_join_keys() {
    let g = Graph::load_dataset(
        "<http://ex/a> <http://ex/p> <http://ex/b> .\n<http://ex/a2> <http://ex/p> <http://ex/b2> .\n\
         <http://ex/x> <http://ex/q> <http://ex/b> <http://ex/g1> .\n<http://ex/x> <http://ex/q> <http://ex/only> <http://ex/g1> .\n",
        "nquads",
    )
    .unwrap();
    for (inner, expected) in [
        ("VALUES ?y { :b :absent } FILTER(?y = ?b)", 1),
        ("VALUES ?y { :b :absent } FILTER(sameTerm(?b, ?y))", 1),
        ("VALUES ?y { :b :absent } FILTER(?y != ?b)", 2),
        ("VALUES (?b ?y) { (:b :absent) }", 1),
        ("GRAPH ?g { ?x :q ?y } FILTER(?y = ?b)", 1),
        ("GRAPH :g1 { ?x :q ?y } FILTER(?y = ?b)", 1),
        (":absent :q* ?y FILTER(?y = ?b)", 0),
        (":absent :q* ?y FILTER(?y != ?b)", 2),
    ] {
        let q = format!("SELECT * {{ ?a :p ?b FILTER EXISTS {{ {inner} }} }}");
        check(&g, &q);
        assert_eq!(rows(&g, &q).len(), expected, "{q}");
    }
}

/// A few solutions keep only the inner ones that they can join.
#[test]
fn few_solutions_do_not_hash_a_large_inner_result() {
    let mut nt = String::new();
    for i in 0..3000 {
        nt.push_str(&format!("<http://ex/m{i}> <http://ex/p> <http://ex/c{}> .\n", i % 4));
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    for (inner, expected) in [("?m (:p|:absent) ?x", 2), ("?m (:p|:absent) ?x FILTER(?x != ?m && ?x != ?c)", 1)] {
        HASHED.set(0);
        let q = format!("SELECT * {{ VALUES (?m ?c) {{ (:m1 :c1) (:m2 :c1) (:none :c1) }} FILTER EXISTS {{ {inner} }} }}");
        assert_eq!(check(&g, &q), 1);
        assert_eq!(rows(&g, &q).len(), expected);
        assert!(HASHED.get() <= 4, "{} hashed for {inner}", HASHED.get());
    }
}

/// Both loops over candidates see a cancel request soon and report its cause,
/// also if no candidate is compatible.
#[test]
fn loops_over_candidates_can_be_cancelled() {
    let mut nt = String::new();
    for i in 0..5000 {
        nt.push_str(&format!("<http://ex/m{i}> <http://ex/p> <http://ex/c> .\n"));
    }
    nt.push_str("<http://ex/s1> <http://ex/r> <http://ex/c> .\n<http://ex/s2> <http://ex/r> <http://ex/c> .\n");
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    for q in [
        // `?h` is unbound, and no `?z` is an object of `:p`.
        "?z :r ?w OPTIONAL { ?z :nop ?h } FILTER NOT EXISTS { ?q (:p|:nop) ?h . ?q :p ?z }",
        "?z :r ?w FILTER NOT EXISTS { ?q :p ?w FILTER(?q = ?z || ?q = ?w) }",
    ] {
        let q = format!("{PREFIX}SELECT * {{ {q} }}");
        POLLED.set(0);
        crate::query(&g, &q).unwrap();
        assert_eq!(POLLED.get(), 10000, "{q}");
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        CANCEL_AT.set(Some((100, flag.clone())));
        POLLED.set(0);
        let prepared = crate::PreparedQuery::parse(&q).unwrap();
        let result = crate::query_prepared_with_budget_detailed(&g, &prepared, &crate::QueryBudget::cancelled_by(flag));
        CANCEL_AT.set(None);
        assert_eq!(result.unwrap_err(), crate::QueryFailure::Budget(crate::BudgetExceeded::Cancelled), "{q}");
        assert!(POLLED.get() <= 1200, "{} {q}", POLLED.get());
    }
}

/// Each query is wrong, or fails, without one of the guards.
#[test]
fn guards_keep_the_answers_of_one_evaluation_per_solution() {
    let mut ttl = String::from(
        "PREFIX : <http://ex/> :n1 :p :n2 . :n2 :p :n3 . :self :self :self . :self :p :n1 . :n1 :says <<( :n1 :p :n2 )>> .\n\
         :n2 :t <<( :n2 :p :n3 )>> .\n\
         PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> :x :num \"2.50\"^^xsd:decimal ; :at \"2026-01-01T00:00:00Z\"^^xsd:dateTime .\n",
    );
    for i in 0..40 {
        ttl.push_str(&format!("PREFIX : <http://ex/> :n1 :r :k{i} . :k{i} :q :n1 . :k{i} :t <<( :n{i} :p :n2 )>> .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let queries = [
        ("VALUES ?q { UNDEF UNDEF } FILTER EXISTS { SELECT ?x { VALUES ?x { :absent1 :absent2 } FILTER EXISTS { ?x :p* ?y } } }", 2),
        ("VALUES ?a { :self :p } FILTER EXISTS { ?x ?a ?x }", 1),
        ("VALUES ?a { :n1 :n2 } FILTER EXISTS { ?a :says <<( ?z :p ?w )>> }", 1),
        ("VALUES ?a { :n1 :n2 } FILTER EXISTS { ?a :nop ?x }", 0),
        ("VALUES ?b { \"aa\" \"bb\" } FILTER EXISTS { VALUES ?y { \"bb\" \"cc\" } FILTER(?y = ?b) }", 1),
        ("VALUES ?b { \"aa\" \"bb\" } FILTER EXISTS { VALUES ?y { \"bb\" \"cc\" } FILTER(?y <= ?b) }", 1),
        ("VALUES ?b { :new1 :new2 } FILTER EXISTS { VALUES ?b { :new2 :new3 } }", 1),
        ("VALUES ?a { :n1 :n2 } FILTER EXISTS { ?a :r ?k . ?k :t <<( ?z :p ?w )>> }", 1),
        // Equal values that are not the same term.
        ("VALUES ?b { \"2.5\"^^xsd:decimal \"7.5\"^^xsd:decimal } FILTER EXISTS { ?x :num ?y FILTER(?y = ?b) }", 1),
        ("VALUES ?b { \"2026-01-01T01:00:00+01:00\"^^xsd:dateTime \"2026-01-01T01:00:00Z\"^^xsd:dateTime }
          FILTER EXISTS { ?x :at ?y FILTER(?y = ?b) }", 1),
    ];
    for always in [false, true] {
        restrict::ALWAYS.set(always);
        for (q, expected) in queries {
            let q = format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT * {{ {q} }}");
            check(&g, &q);
            assert_eq!(rows(&g, &q).len(), expected, "{q}");
        }
        // The default graph of this view is empty.
        let view = crate::DatasetView {
            base: &g,
            named: Default::default(),
            default: crate::DefaultGraphMode::Empty,
        };
        for inner in ["?a :p ?x", "?a :r ?x . ?x :q ?y"] {
            let q = format!("{PREFIX}SELECT * {{ VALUES ?a {{ :n1 :n2 }} FILTER EXISTS {{ {inner} }} }}");
            assert_eq!(crate::query_view(&view, &q).unwrap().rows.len(), 0, "{q}");
            assert!(!crate::query(&g, &q).unwrap().rows.is_empty(), "{q}");
        }
    }
    restrict::ALWAYS.set(false);
}

#[cfg(feature = "parallel")]
#[test]
fn many_solutions_are_tested_in_order_on_several_threads() {
    let n = PAR_THRESHOLD + 1500;
    let mut nt = String::from("<http://ex/x> <http://ex/q> <http://ex/s3> .\n<http://ex/x> <http://ex/m> \"3\" .\n");
    for i in 0..n {
        nt.push_str(&format!("<http://ex/s{i}> <http://ex/p> \"{}\" .\n", i % 5));
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let count = |inner: &str| {
        let q = format!("BASE <http://ex/> SELECT ?s {{ ?s <p> ?v FILTER EXISTS {{ {inner} }} }}");
        check(&g, &q);
        rows(&g, &q).len()
    };
    BATCHED.set(0);
    assert_eq!(count("?x <q> ?y FILTER(?y = ?s)"), 1);
    assert_eq!(count("?x <m> ?y FILTER(?y < ?v)"), n / 5);
    // A relative IRI needs the BASE of the query on each thread.
    assert_eq!(count("?x <q> ?y FILTER(IRI(CONCAT(\"s\", ?v)) = ?y)"), n / 5);
    assert!(BATCHED.get() > 0);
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

#[test]
fn probe_finds_the_first_live_batch_after_updates() {
    use std::fmt::Write;

    let mut data = String::new();
    let mut deleted = String::new();
    for i in 0..1024 {
        writeln!(data, "<urn:many> <urn:p> <urn:o{i}> .").unwrap();
        writeln!(deleted, "<urn:gone> <urn:p> <urn:o{i}> .").unwrap();
    }
    data.push_str(&deleted);
    let mut graph = Graph::load_str_compressed(&data, "ntriples").unwrap();
    graph
        .apply_delta_nquads("<urn:new> <urn:p> <urn:added> .", &deleted)
        .unwrap();
    assert!(graph.store().is_compressed());
    assert_eq!(graph.store().overlay_len(), 1025);
    let outer = Bindings::unsorted(
        vec![Variable::new_unchecked("s")],
        ["urn:gone", "urn:many", "urn:many", "urn:new", "urn:gone"]
            .map(|s| Row::from_slice(&[graph.dict().lookup_iri(s)]))
            .into(),
    );
    let pattern = wcoj_tests::bgp("SELECT * { ?s <urn:p> ?o }");
    super::exists_join::PROBE_ROWS.set(0);
    let found = probe(&graph, &LocalVocab::default(), &outer, &pattern[0])
        .unwrap()
        .unwrap();
    assert_eq!(found, [false, true, true, true, false]);
    assert_eq!(
        LOOKUPS.with(|n| n.swap(0, std::sync::atomic::Ordering::Relaxed)),
        4
    );
    // One wide hit and one inserted row should leave the later blocks unread.
    assert!((2..1024).contains(&super::exists_join::PROBE_ROWS.take()));
}

#[test]
fn pending_exists_and_order_match_scalar_evaluation_in_each_graph() {
    use super::order_keys::READS;
    use std::fmt::Write;

    let name = Term::NamedNode(oxrdf::NamedNode::new("urn:g").unwrap());
    let data = |prefix: &str, compressed: bool| {
        let mut ttl = String::from("@prefix : <urn:> . :yes :kind :ok .\n");
        for i in 0..640 {
            writeln!(ttl, ":{prefix}{i} :score {} .", 640 - i).unwrap();
            if i % 2 == 0 {
                writeln!(ttl, ":{prefix}{i} :tag :yes .").unwrap();
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        if compressed {
            g.into_compressed()
        } else {
            g
        }
    };
    let dataset = |compressed| {
        let mut g = data("d", compressed);
        g.add_named(name.clone(), data("n", compressed)).unwrap();
        g
    };
    let base = dataset(false);
    let root = std::env::temp_dir().join(oxrdf::BlankNode::default().as_str());
    let raw = root.join("raw");
    let packed = root.join("compressed");
    base.save(&raw).unwrap();
    base.save_compressed(&packed).unwrap();

    for (g, compressed) in [
        (base, false),
        (dataset(true), true),
        (Graph::open(&raw).unwrap(), false),
        (Graph::open(&packed).unwrap(), true),
    ] {
        for (insert, delete) in [(true, false), (false, true), (true, true)] {
            let mut pending = g.fork();
            if delete {
                crate::update_in_place(
                    &mut pending,
                    "PREFIX : <urn:> DELETE DATA {
                        :d0 :tag :yes . :d1 :score 639 .
                        GRAPH :g { :n0 :tag :yes . :n1 :score 639 . }
                    }",
                )
                .unwrap();
            }
            if insert {
                crate::update_in_place(
                    &mut pending,
                    "PREFIX : <urn:> INSERT DATA {
                        :dnew :score 999 ; :tag :yes . :d3 :tag :yes .
                        GRAPH :g { :nnew :score 998 ; :tag :yes . :n3 :tag :yes . }
                    }",
                )
                .unwrap();
            }
            for graph in [&pending, pending.named_graph(&name).unwrap()] {
                assert_eq!(graph.store().is_compressed(), compressed);
                assert_eq!(
                    graph.store().overlay_len(),
                    3 * usize::from(insert) + 2 * usize::from(delete)
                );
            }
            let mut fresh = pending.fork();
            fresh.compact().unwrap();
            assert!(!fresh.store().has_overlay());
            assert!(!fresh.named_graph(&name).unwrap().store().has_overlay());
            for named in [false, true] {
                for (condition, slice) in [
                    ("EXISTS { ?s :tag ?t }", ""),
                    ("NOT EXISTS { ?s :tag ?t }", ""),
                    ("EXISTS { ?s :tag ?t . ?t :kind :ok }", "LIMIT 17"),
                ] {
                    let body = format!("?s :score ?v FILTER {condition}");
                    let body = if named {
                        format!("GRAPH :g {{ {body} }}")
                    } else {
                        body
                    };
                    let run = |graph: &Graph, key: &str| {
                        let q = format!(
                            "PREFIX : <urn:> SELECT ?s ?v {{ {body} }} ORDER BY DESC({key}) ?s {slice}"
                        );
                        crate::query(graph, &q).unwrap().rows
                    };
                    BATCHED.set(0);
                    READS.set(0);
                    let actual = run(&pending, "?v");
                    assert_eq!(BATCHED.take(), 1, "{body}");
                    assert!(READS.take() >= 256, "{body}");
                    // The scores are bound, but a possible boolean result forces the general sort.
                    DISABLED.set(true);
                    let ordinary = run(&pending, "COALESCE(?v, false)");
                    let rebuilt = run(&fresh, "COALESCE(?v, false)");
                    DISABLED.set(false);
                    assert_eq!(READS.take(), 0);
                    assert_eq!(BATCHED.take(), 0);
                    assert_eq!(actual, ordinary, "{body}");
                    assert_eq!(actual, rebuilt, "{body}");
                }
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// The lookups of a single triple pattern stop at the query's limits, on whichever thread they run.
#[test]
fn lookups_stop_at_the_deadline_and_when_cancelled() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};
    let mut nt = String::new();
    // Enough triples that lookups are chosen over reading them all.
    for i in 0..13_000 {
        nt += &format!("<http://e/s{i}> <http://e/q> <http://e/o{i}> .\n");
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let pattern = TriplePattern {
        subject: Variable::new_unchecked("s").into(),
        predicate: oxrdf::NamedNode::new_unchecked("http://e/q").into(),
        object: Variable::new_unchecked("o").into(),
    };
    let id = |i: usize| g.id_of(&oxrdf::NamedNode::new_unchecked(format!("http://e/s{i}")).into()).unwrap();
    // The second size is shared out over threads.
    const MANY: usize = 50_000;
    #[cfg(feature = "parallel")]
    const {
        assert!(MANY >= PAR_THRESHOLD)
    };
    for rows in [100, MANY] {
        let outer = Bindings {
            vars: vec![Variable::new_unchecked("s")],
            rows: (0..rows).map(|i| std::iter::once(id(i % 13_000)).collect()).collect(),
            sorted_by: None,
            bnode_scope: Default::default(),
        };
        let run = |budget: &QueryBudget| {
            budget::with_budget(budget, || {
                let found = probe(&g, &LocalVocab::default(), &outer, &pattern);
                (found, budget::failure())
            })
        };
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let expired = QueryBudget { deadline: Some(std::time::Instant::now()), ..QueryBudget::unlimited() };
        for (budget, cause) in [
            (QueryBudget::cancelled_by(cancelled), BudgetExceeded::Cancelled),
            (expired, BudgetExceeded::Deadline),
        ] {
            let (found, failure) = run(&budget);
            assert!(found.is_err(), "{rows} {cause}");
            assert_eq!(failure, Some(QueryFailure::Budget(cause)), "{rows}");
            // Not after all the work.
            assert_eq!(LOOKUPS.with(|n| n.load(std::sync::atomic::Ordering::Relaxed)), 0, "{rows} {cause}");
        }
        assert_eq!(run(&QueryBudget::unlimited()).0, Ok(Some(vec![true; rows])));
        assert_eq!(LOOKUPS.with(|n| n.swap(0, std::sync::atomic::Ordering::Relaxed)), rows);
    }
}

/// A small random number generator for repeatable test data.
pub(super) struct Random(u64);

impl Random {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub(super) fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    pub(super) fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

pub(super) const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// Terms that compute to each other, that are equal but not identical, or that make a function fail.
const TERMS: &[&str] = &[
    "1", "2", "3", "1.0", "2.50", "\"01\"^^xsd:integer", "1.0E0", "\"NaN\"^^xsd:double", "\"2\"^^xsd:float", "-1",
    "9223372036854775807", "\"x\"^^xsd:integer", "\"1\"", "\"x\"", "\"x\"@en", "\"http://ex/n1\"", "true",
    "\"2026-01-01\"^^xsd:date", "\"2026-01-01T00:00:00Z\"^^xsd:dateTime", "\"2026-01-01T01:00:00+01:00\"^^xsd:dateTime",
    ":n1", ":n2", ":n3", ":n4",
];

pub(super) fn terms_graph(seed: u64) -> Graph {
    let mut random = Random::new(seed);
    let mut trig = format!("{XSD}{PREFIX}");
    for _ in 0..70 {
        let triple = format!(":n{} :p{} {} .", random.below(5), random.below(4), random.pick(TERMS));
        trig += &match random.below(4) {
            0 => format!("GRAPH :g{} {{ {triple} }}\n", random.below(2)),
            _ => triple + "\n",
        };
    }
    Graph::load_dataset(&trig, "trig").unwrap()
}

/// The rows in order, or the error, checked against one evaluation per solution.
/// Also the number of tests that the set-at-a-time path answered.
fn compare(g: &Graph, q: &str) -> (Result<Vec<String>, String>, usize) {
    let q = format!("{XSD}{PREFIX}{q}");
    let run = || {
        DECIDED.set(0);
        let rows = crate::query(g, &q).map(|r| r.rows.iter().map(|r| format!("{r:?}")).collect::<Vec<_>>());
        (rows, DECIDED.get())
    };
    let (batched, used) = run();
    DISABLED.set(true);
    let (single, none) = run();
    DISABLED.set(false);
    assert_eq!(none, 0);
    assert_eq!(batched, single, "{q}");
    (batched, used)
}

pub(super) const BIND_OUTER: &[&str] = &[
    "?a :p0 ?b",
    "?a :p0 ?b OPTIONAL { ?a :p1 ?c }",
    "?a :p1 ?b OPTIONAL { ?b :p2 ?c }",
    "?a :p0 ?b BIND(CONCAT(\"x\", STR(?b)) AS ?c)",
    "{ ?a :p1 ?b } UNION { ?a :p1 ?b } UNION { ?a :p2 ?c }",
    // A single solution, another one for each graph.
    "{ SELECT ?a ?b { ?a :p0 ?b } ORDER BY ?b ?a LIMIT 1 }",
];

/// Groups with a BIND that one evaluation can answer.
const BIND_BATCHES: &[&str] = &[
    // The value reads only the outer solution, or nothing.
    "BIND(?b + 1 AS ?z) ?t :p0 ?z",
    "BIND(?b + 0 AS ?z) ?t :p0 ?z",
    "BIND(?b * 1.0 AS ?z) ?t :p0 ?z",
    "BIND(STR(?b) AS ?z) ?t ?p ?z",
    "BIND(IRI(STR(?b)) AS ?z) ?z ?p ?y . ?y ?q ?t",
    "BIND(?c AS ?z) ?t :p1 ?z",
    "BIND(1 AS ?z) ?a :p1 ?z",
    "BIND(1.0 AS ?z) ?t :p0 ?y FILTER(?y = ?z && ?t != ?a)",
    "BIND(?b + 1 AS ?z) FILTER(?z > 1)",
    "BIND(?b + 1 AS ?z) FILTER(!BOUND(?z))",
    "BIND(?b + 1 AS ?z) ?t :p0 ?y FILTER(?y = ?z)",
    "BIND(?b + 1 AS ?z) ?t :p0 ?y FILTER(sameTerm(?y, ?z))",
    "BIND(?b - ?c AS ?z) ?t :p0 ?y FILTER(?z + ?y > 0)",
    "?a :p0 ?y BIND(?b + 1 AS ?z) FILTER(?y >= ?z)",
    "?a :p0 ?y BIND(DATATYPE(?b) AS ?z) FILTER(DATATYPE(?y) = ?z)",
    "BIND(STR(?a) AS ?z) BIND(CONCAT(?z, \"\") AS ?w) ?t ?p ?w",
    "{ BIND(?b + 1 AS ?z) } ?t :p0 ?z FILTER(?z != 2)",
    "{ ?t :p1 ?y { BIND(?b + 1 AS ?z) ?t :p0 ?z } } ?t ?p ?y",
    "GRAPH ?g { BIND(?b + 1 AS ?z) ?t ?p ?z }",
    "GRAPH :g0 { ?t ?p ?y BIND(STR(?b) AS ?z) } FILTER(STR(?y) = ?z)",
    "BIND(?b + 1 AS ?z) { ?t :p0 ?z } UNION { ?t :p1 ?z }",
    "?a :p0 ?y BIND(CONCAT(STR(?a), \"\") AS ?z) FILTER(STRLEN(?z) > 3)",
    // The value reads both sides.
    "?t :p1 ?y BIND(?y - ?b AS ?z) FILTER(?z > 0)",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(?z = 2)",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(sameTerm(?z, 2.0))",
    "?t :p1 ?y BIND(?y * ?b AS ?z) FILTER(STR(?z) = \"2.5\")",
    "?t :p1 ?y BIND(?y / ?b AS ?z) FILTER(DATATYPE(?z) = xsd:decimal)",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(LANG(?z) = \"\" && ISNUMERIC(?z))",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(?z IN (2, 3.5, ?b))",
    "?t :p1 ?y BIND(?y = ?b AS ?z) FILTER(!?z)",
    "?t :p1 ?y BIND(CONCAT(STR(?y), STR(?b)) AS ?z) FILTER(STRLEN(?z) > 3 || ?z = \"11\")",
    "?t :p1 ?y BIND(STRDT(STR(?y), DATATYPE(?b)) AS ?z) FILTER(?z = ?b)",
    "?t :p1 ?y BIND(STRLANG(STR(?y), \"en\") AS ?z) BIND(?z = ?b AS ?w) FILTER(?w)",
    "?t :p1 ?y BIND(?y - ?b AS ?z) BIND(ABS(?z) AS ?w) FILTER(?w >= 1 && -?z < 2)",
    "?a :p1 ?y BIND(IF(BOUND(?c), ?c, ?y) AS ?z) FILTER(?z != ?b)",
    "?t :p1 ?y BIND(COALESCE(?y + ?b, ?b) AS ?z) FILTER(COALESCE(?z, ?y) = ?b)",
    "GRAPH ?g { ?t ?p ?y } BIND(?y - ?b AS ?z) FILTER(?z > 0)",
    "{ ?t :p1 ?y } UNION { ?t :p2 ?y } BIND(?y - ?b AS ?z) FILTER(?z > 0)",
    // The value reads only the inner solution.
    "?a :p1 ?y BIND(?y * 2 AS ?w) FILTER(?w = ?b)",
    "?t :p1 ?y BIND(?t AS ?w) FILTER(?w = ?a)",
    "?t :p1 ?y BIND(?y AS ?w) FILTER(?w + 1 > ?b)",
    "?a :p1 ?y BIND(?y * 2 AS ?w) FILTER(?w > 2)",
    "?a :p1 ?y BIND(?y * 2 AS ?w) FILTER(?w + 1 > 2)",
    "?a :p1 ?y BIND(?y * 2 AS ?w) FILTER(BOUND(?w))",
    "?a :p1 ?y . BIND(?y AS ?w)",
    "?t :p1 ?c BIND(STR(?c) AS ?w) FILTER(?w != STR(?b))",
    "{ ?a :p1 ?y BIND(CONCAT(STR(?y), \"!\") AS ?w) } UNION { ?a :p2 ?y BIND(3 AS ?w) }",
    "{ ?a :p1 ?y BIND(CONCAT(STR(?y), \"!\") AS ?w) FILTER(?w != \"1!\") } ?a ?p ?b",
];

/// Groups with a BIND that keep one evaluation per solution.
const BIND_DECLINED: &[&str] = &[
    // An error and an unbound variable differ.
    "?t :p1 ?y BIND(?y - ?b AS ?z) FILTER(BOUND(?z))",
    "?t :p1 ?y BIND(?y - ?b AS ?z) FILTER(!BOUND(?z))",
    "?a :p1 ?y BIND(?y * 2 AS ?z) FILTER(BOUND(?z) && ?z > ?b)",
    // Arithmetic on the value can overflow differently.
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(?z + 1 > 2)",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(?z = ?y + 1)",
    "?t :p1 ?y BIND(?y + ?b AS ?z) FILTER(STR(?z + 1) = \"3\")",
    // The value joins with the rest of the group.
    "?t :p1 ?y BIND(?y - ?b AS ?z) ?t :p0 ?z",
    "?a :p1 ?y BIND(?y + 1 AS ?z) ?a :p0 ?z",
    "{ ?t :p1 ?y BIND(?y - ?b AS ?z) FILTER(?z > 0) } ?a :p0 ?t",
    // A column would restrict the other branch.
    "{ BIND(?b + 1 AS ?z) ?t :p0 ?z } UNION { ?a :p1 ?z }",
    // Two values that must agree.
    "{ BIND(?b AS ?z) } { BIND(?c AS ?z) } ?a ?p ?y",
    // Only some solutions of the first part bind the variable.
    "{ ?t :p1 ?b } UNION { ?t :p2 ?a } BIND(STR(?b) AS ?z) FILTER(?z != \"x\")",
    "{ ?t :p1 ?b } UNION { ?t :absent ?y } BIND(STR(?b) AS ?z) FILTER(?z != \"x\")",
    // Read where it is not in scope.
    "{ ?a :p1 ?y FILTER(!BOUND(?z)) } BIND(?b AS ?z)",
    "{ ?a :p1 ?y BIND(COALESCE(?z, 5) AS ?w) } BIND(?b AS ?z) FILTER(?w = 5)",
    // Calls that must not be moved, and nested tests.
    "?a :p1 ?y BIND(RAND() AS ?z) FILTER(?z < 2)",
    "BIND(BNODE() AS ?z) ?a :p1 ?y",
    "BIND(xsd:integer(?b) AS ?z) ?t :p0 ?z",
    "BIND(?b + 1 AS ?z) ?t :p0 ?y FILTER EXISTS { ?t :p1 ?z }",
    "BIND(EXISTS { ?a :p1 ?b } AS ?z) ?t :p0 ?y FILTER(?z)",
    "?a :p1 ?y BIND(EXISTS { ?t :p0 ?b } AS ?z) FILTER(?z)",
];

#[test]
fn batched_exists_with_bind_matches_substitution() {
    let mut used = vec![0; BIND_BATCHES.len()];
    for seed in 0..8 {
        restrict::ALWAYS.set(seed % 4 == 1);
        let g = terms_graph(seed);
        for outer in BIND_OUTER {
            for (inner, used) in BIND_BATCHES.iter().zip(&mut used) {
                for not in ["", "NOT "] {
                    let (rows, n) = compare(&g, &format!("SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} }} }}"));
                    rows.unwrap();
                    *used += n;
                }
            }
            for inner in BIND_DECLINED {
                let (rows, n) = compare(&g, &format!("SELECT * {{ {outer} FILTER NOT EXISTS {{ {inner} }} }}"));
                rows.unwrap();
                assert_eq!(n, 0, "{inner}");
            }
        }
    }
    restrict::ALWAYS.set(false);
    for (inner, used) in BIND_BATCHES.iter().zip(used) {
        assert!(used > 0, "never batched: {inner}");
    }
}

/// An expression over the variables of a random query.
pub(super) fn expression(random: &mut Random, depth: usize) -> String {
    if depth == 0 || random.below(4) == 0 {
        return match random.below(3) {
            0 => random.pick(TERMS).to_string(),
            _ => random.pick(&["?a", "?b", "?c", "?x", "?y", "?u", "?w", "?g"]).to_string(),
        };
    }
    let mut e = || expression(random, depth - 1);
    let (a, b, c) = (e(), e(), e());
    match random.below(20) {
        0..=2 => format!("({a} + {b})"),
        3 => format!("({a} - {b})"),
        4 => format!("({a} * {b})"),
        5 => format!("({a} / {b})"),
        6 => format!("(- {a})"),
        7 | 8 => format!("STR({a})"),
        9 => format!("DATATYPE({a})"),
        10 => format!("CONCAT(STR({a}), STR({b}))"),
        11 => format!("COALESCE({a}, {b})"),
        12 => format!("IF({}, {b}, {c})", condition(random, depth - 1)),
        13 => format!("IRI(STR({a}))"),
        14 => format!("STRDT(STR({a}), DATATYPE({b}))"),
        15 => format!("ABS({a})"),
        16 => format!("LANG({a})"),
        17 => format!("STRLANG(STR({a}), \"en\")"),
        _ => a,
    }
}

pub(super) fn condition(random: &mut Random, depth: usize) -> String {
    let a = expression(random, depth);
    let b = expression(random, depth);
    match random.below(12) {
        0..=2 => format!("({a} = {b})"),
        3 => format!("({a} != {b})"),
        4 | 5 => format!("({a} < {b})"),
        6 => format!("({a} >= {b})"),
        7 => format!("sameTerm({a}, {b})"),
        8 => format!("({a} IN ({b}, 1))"),
        9 => format!("{}BOUND({})", random.pick(&["", "!"]), random.pick(&["?a", "?c", "?y", "?u", "?w"])),
        10 if depth > 0 => {
            let (a, b) = (condition(random, depth - 1), condition(random, depth - 1));
            format!("({a} {} {b})", random.pick(&["&&", "||"]))
        }
        _ => format!("({a})"),
    }
}

pub(super) fn group(random: &mut Random, depth: usize) -> String {
    let mut out = String::new();
    for _ in 0..=random.below(3) + usize::from(depth > 0) {
        out += &match random.below(if depth > 0 { 16 } else { 12 }) {
            0..=4 => format!(
                "{} {} {} . ",
                random.pick(&["?a", "?x", "?t", "?y", "?u"]),
                random.pick(&[":p0", ":p1", ":p2", "?p"]),
                random.pick(&["?b", "?x", "?y", "?u", "?w", "?c", "1"]),
            ),
            5..=8 => format!("BIND({} AS {}) ", expression(random, 2), random.pick(&["?u", "?w"])),
            9 | 10 => format!("FILTER({}) ", condition(random, 2)),
            11 => format!(
                "VALUES {} {{ {} {} }} ",
                random.pick(&["?b", "?x", "?y", "?u"]),
                random.pick(TERMS),
                random.pick(&["UNDEF", "1", "\"new\"", ":n1"]),
            ),
            12 | 13 => format!("{{ {} }} ", group(random, depth - 1)),
            14 => format!("{{ {} }} UNION {{ {} }} ", group(random, depth - 1), group(random, depth - 1)),
            _ => format!("GRAPH {} {{ {} }} ", random.pick(&["?g", ":g0"]), group(random, depth - 1)),
        };
    }
    out
}

/// Random groups, most of them with BINDs that depend on each other.
#[test]
fn random_groups_with_bind_match_substitution() {
    let (mut valid, mut batched) = (0, 0);
    let graphs: Vec<Graph> = (0..40).map(terms_graph).collect();
    for seed in 0..3000 {
        let g = &graphs[seed % graphs.len()];
        let mut random = Random::new(seed as u64 + 1000);
        let (outer, inner) = (random.pick(BIND_OUTER), group(&mut random, 2));
        let not = random.pick(&["", "NOT "]);
        let (rows, used) = compare(g, &format!("SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} }} }}"));
        // Some of them give a value to a variable that already has one.
        valid += usize::from(rows.is_ok());
        batched += usize::from(used > 0 && inner.contains("BIND"));
    }
    assert!(valid > 1500, "{valid}");
    assert!(batched > 250, "{batched}");
}

/// Numbers, dates and strings behave as the terms that a BIND would store, also where
/// 64-bit integers overflow. Each query is wrong without one of the guards.
#[test]
fn a_value_in_place_of_a_variable_behaves_as_its_term() {
    let g = Graph::load_str(
        "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
         :a :o 9223372036854775807, 1 . :i :v 1, 2 . :d :v 1.10, 0.90 . :e :v 1.0E0 .
         :s :v \"b\", \"b\"@en . :t :v \"2026-01-01T00:00:00Z\"^^xsd:dateTime .",
        "turtle",
    )
    .unwrap();
    // The outer solutions, the group, and how many solutions pass.
    let (numbers, strings) = ("VALUES ?b { 1 2.0 1.0E0 }", "VALUES ?b { \"a\" \"a\"@en }");
    let max = "VALUES ?b { 9223372036854775807 1 }";
    for (outer, inner, expected, batched) in [
        (numbers, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(STR(?z) = \"3\")", 2, true),
        (numbers, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(STR(?z) = \"3.0\")", 1, true),
        (numbers, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(DATATYPE(?z) = xsd:decimal)", 1, true),
        (numbers, ":d :v ?v BIND(?v * ?b AS ?z) FILTER(sameTerm(?z, 2.2))", 1, true),
        (numbers, ":d :v ?v BIND(?v * ?b AS ?z) FILTER(sameTerm(?z, 2.20))", 0, true),
        (numbers, ":i :v ?v BIND(?v / ?b AS ?z) FILTER(sameTerm(?z, 1.0))", 2, true),
        (numbers, ":i :v ?v BIND(?v = ?b AS ?z) FILTER(sameTerm(?z, true) && STR(?z) = \"true\")", 3, true),
        (numbers, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(LANG(?z) = \"\")", 3, true),
        (numbers, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(ISLITERAL(?z) && !ISIRI(?z) && !HASLANG(?z))", 3, true),
        (strings, ":s :v ?v BIND(CONCAT(?v, ?b) AS ?z) FILTER(LANG(?z) = \"en\")", 1, true),
        (strings, ":s :v ?v BIND(CONCAT(?v, ?b) AS ?z) FILTER(sameTerm(?z, \"ba\"))", 2, true),
        (strings, ":s :v ?v BIND(CONCAT(?v, ?b) AS ?z) FILTER(DATATYPE(?z) = xsd:string)", 2, true),
        (
            "VALUES ?b { \"2026-01-01T01:00:00+01:00\" \"2027-01-01T01:00:00+01:00\" }",
            ":t :v ?v BIND(STRDT(?b, DATATYPE(?v)) AS ?z) FILTER(?z = ?v && STR(?z) != STR(?v) && !sameTerm(?z, ?v))",
            1,
            true,
        ),
        // The sum of the largest integer and 1 is a double, which equals the integers next to it.
        (max, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(?z = 9223372036854775810)", 1, true),
        (max, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(DATATYPE(?z) = xsd:double)", 1, true),
        ("?s :o ?b", ":i :v ?v BIND(?v + 0 AS ?z) FILTER(?z + ?b = 9223372036854775809)", 1, false),
        (max, ":i :v ?v BIND(?v + ?b AS ?z) FILTER(?z + 1 = 3)", 1, false),
        ("VALUES ?b { \"x\" 1 }", ":i :v ?v BIND(?v + ?b AS ?z) FILTER(!BOUND(?z))", 1, false),
        // The inner solution has the value of an unbound outer variable.
        ("VALUES (?s ?b) { (1 UNDEF) (2 1) }", ":i :v ?b BIND(STR(?b) AS ?z) FILTER(?z = \"1\")", 2, true),
        ("VALUES (?s ?b) { (1 UNDEF) (2 1) }", ":i :v ?b BIND(?b + ?s AS ?z) FILTER(?z = 3)", 2, true),
        // `01` and `1` are different terms, and 1 + 0 is the second one.
        ("VALUES ?b { \"01\"^^xsd:integer 7 }", "BIND(?b + 0 AS ?z) :i :v ?z", 1, true),
        ("VALUES ?b { \"01\"^^xsd:integer 1 }", "BIND(?b AS ?z) :i :v ?z", 1, true),
        ("VALUES ?b { \"01\"^^xsd:integer 7 }", ":i :v ?v BIND(?b AS ?z) FILTER(?v = ?z)", 1, true),
        // A failed value is compatible with everything.
        ("VALUES ?b { \"x\" 7 }", "BIND(?b + 1 AS ?z) :i :v ?z", 1, true),
        ("VALUES ?b { \"x\" 7 }", "BIND(?b + 1 AS ?z) :i :v ?z FILTER(?z = 2)", 1, true),
        ("VALUES ?b { \"x\" 7 }", "BIND(?b + 1 AS ?z) :i :v ?z BIND(STR(?z) AS ?w) FILTER(?w = \"1\")", 1, true),
    ] {
        let (rows, used) = compare(&g, &format!("SELECT * {{ {outer} FILTER EXISTS {{ {inner} }} }}"));
        let rows = rows.unwrap();
        assert_eq!(rows.len(), expected, "{outer} {inner} {rows:?}");
        assert_eq!(used > 0, batched, "{outer} {inner}");
    }
}

/// One evaluation answers each form, and the first needs only an index lookup per solution.
#[test]
fn exists_with_a_computed_value_reads_the_inner_pattern_once() {
    let mut nt = String::new();
    let integer = "<http://www.w3.org/2001/XMLSchema#integer>";
    for i in 0..400 {
        nt += &format!("<http://ex/s{i}> <http://ex/p> \"{i}\"^^{integer} .\n");
        nt += &format!("<http://ex/s{i}> <http://ex/q> \"{}\"^^{integer} .\n", if i % 2 == 0 { i / 2 } else { 0 });
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    LOOKUPS.with(|n| n.store(0, std::sync::atomic::Ordering::Relaxed));
    for (q, expected, lookups) in [
        ("?s :p ?o FILTER NOT EXISTS { BIND(?o + 1 AS ?z) ?t :p ?z }", 1, 400),
        ("?s :p ?o FILTER EXISTS { ?t :q ?v BIND(?v - ?o AS ?d) FILTER(?d > 0) }", 199, 0),
        ("?s :p ?o FILTER EXISTS { ?s :q ?v BIND(?v * 2 AS ?w) FILTER(?w = ?o) }", 200, 0),
    ] {
        let (rows, used) = compare(&g, &format!("SELECT * {{ {q} }}"));
        assert_eq!((rows.unwrap().len(), used), (expected, 1), "{q}");
        assert_eq!(LOOKUPS.with(|n| n.swap(0, std::sync::atomic::Ordering::Relaxed)), lookups, "{q}");
    }
}

/// Each value mentions the one before it three times.
#[test]
fn a_chain_of_values_does_not_grow_without_a_bound() {
    let nt = "<http://ex/s> <http://ex/p> \"4\" .\n<http://ex/s> <http://ex/q> \"4\" .\n\
              <http://ex/t> <http://ex/p> \"5\" .\n<http://ex/t> <http://ex/q> \"4\" .\n";
    let g = Graph::load_str(nt, "ntriples").unwrap();
    for (length, expected) in [(3, 1), (50, 0)] {
        let mut chain = String::from("?s :q ?v0 ");
        for i in 1..=length {
            let v = format!("?v{}", i - 1);
            chain += &format!("BIND(IF({v} = \"4\", {v}, {v}) AS ?v{i}) ");
        }
        let q = format!("SELECT ?s {{ ?s :p ?o FILTER EXISTS {{ {chain} FILTER(?v{length} = ?o) }} }}");
        let (rows, used) = compare(&g, &q);
        assert_eq!((rows.unwrap().len(), used), (1, expected), "{length}");
    }
}

#[test]
fn a_new_column_can_be_cancelled() {
    let mut nt = String::new();
    for i in 0..5000 {
        nt += &format!("<http://ex/m{i}> <http://ex/p> \"{i}\" .\n");
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let q = format!("{PREFIX}SELECT * {{ ?s :p ?o FILTER EXISTS {{ BIND(CONCAT(?o, \"0\") AS ?z) ?t :p ?z }} }}");
    POLLED.set(0);
    assert_eq!(crate::query(&g, &q).unwrap().rows.len(), 499);
    assert_eq!(POLLED.get(), 5);
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    CANCEL_AT.set(Some((2, flag.clone())));
    POLLED.set(0);
    let prepared = crate::PreparedQuery::parse(&q).unwrap();
    let result = crate::query_prepared_with_budget_detailed(&g, &prepared, &crate::QueryBudget::cancelled_by(flag));
    CANCEL_AT.set(None);
    assert_eq!(result.unwrap_err(), crate::QueryFailure::Budget(crate::BudgetExceeded::Cancelled));
    assert_eq!(POLLED.get(), 2);
}

#[cfg(feature = "parallel")]
#[test]
fn a_new_column_over_many_solutions_keeps_their_order() {
    let mut nt = String::from("<http://ex/x> <http://ex/q> \"3!\" .\n<http://ex/x> <http://ex/q> \"4!\" .\n");
    for i in 0..PAR_THRESHOLD + 1500 {
        nt += &format!("<http://ex/s{i}> <http://ex/p> \"{}\" .\n", i % 7);
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    for inner in ["BIND(CONCAT(?v, \"!\") AS ?z) ?x :q ?z", "?x :q ?y BIND(CONCAT(?v, \"!\") AS ?z) FILTER(?y = ?z)"] {
        let (rows, used) = compare(&g, &format!("SELECT ?s {{ ?s :p ?v FILTER EXISTS {{ {inner} }} }}"));
        assert_eq!(rows.unwrap().len(), (0..PAR_THRESHOLD + 1500).filter(|i| matches!(i % 7, 3 | 4)).count());
        assert_eq!(used, 1);
    }
}
