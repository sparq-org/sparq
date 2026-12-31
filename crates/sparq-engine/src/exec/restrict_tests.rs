use super::restrict::{count, look_up, operand, repeatable, ABANDONED, ALWAYS, OPTIMISTIC, SEEDED};
use super::*;
use std::fmt::Write;

pub(super) const PREFIX: &str = "PREFIX : <http://ex/> ";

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
        ((self.0 >> 16) % n as u64) as usize
    }
    pub(super) fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// Four predicates between a few nodes and values, some of them in named graphs.
pub(super) fn dataset(seed: u64) -> Graph {
    let mut random = Random::new(seed);
    let mut trig = PREFIX.to_owned();
    for _ in 0..80 {
        let object = match random.below(4) {
            0 => random.pick(&["1", "1.0", "2", "\"x\"", "_:b0"]).to_owned(),
            _ => format!(":n{}", random.below(9)),
        };
        let triple = format!(":n{} :p{} {object} .", random.below(9), random.below(4));
        writeln!(
            trig,
            "{}",
            match random.below(4) {
                0 => format!("GRAPH :g{} {{ {triple} }}", random.below(2)),
                _ => triple,
            }
        )
        .unwrap();
    }
    Graph::load_dataset(&trig, "trig").unwrap()
}

pub(super) fn sorted(g: &Graph, q: &str) -> Vec<String> {
    let result = crate::query(g, q).unwrap_or_else(|e| panic!("{e}: {q}"));
    let mut names: Vec<usize> = (0..result.vars.len()).collect();
    names.sort_by_key(|&c| result.vars[c].as_str().to_owned());
    let row =
        |r: &Vec<Option<Term>>| format!("{:?}", names.iter().map(|&c| &r[c]).collect::<Vec<_>>());
    let mut rows: Vec<String> = result.rows.iter().map(row).collect();
    rows.sort();
    rows
}

/// The rows, checked against joins of two complete operands. Also how many
/// patterns started from known keys.
pub(super) fn check(g: &Graph, q: &str) -> (Vec<String>, usize) {
    let q = format!("{PREFIX}{q}");
    let always = ALWAYS.replace(false);
    let enabled = sip::set_enabled(false);
    let optimistic = OPTIMISTIC.replace(false);
    SEEDED.set(0);
    let expected = sorted(g, &q);
    // Only an EXISTS starts from keys then, and has its own tests.
    assert!(SEEDED.get() == 0 || q.contains("EXISTS"), "{q}");
    sip::set_enabled(enabled);
    ALWAYS.set(always);
    OPTIMISTIC.set(optimistic);
    SEEDED.set(0);
    assert_eq!(sorted(g, &q), expected, "{q}");
    (expected, SEEDED.get())
}

/// Operands that start from the keys `?a` and `?b` of the other side.
pub(super) const SEEDS: &[&str] = &[
    "?a :p1 ?x",
    "?x :p1 ?a . ?x :p2 ?y",
    "?a :p1 ?x FILTER(?x != :n1)",
    "?a :p1 ?x BIND(STR(?x) AS ?z)",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y }",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y FILTER(?y != ?a) }",
    "?a :p1 ?x MINUS { ?x :p2 ?y }",
    "?a :p1 ?x FILTER NOT EXISTS { ?x :p2 ?a }",
    "?a :p1 ?x { ?x :p2 ?y } UNION { ?x :p3 ?y }",
    "{ ?x :p2 ?y } UNION { ?x :p3 ?y } ?a :p1 ?x",
    "{ ?a :p1 ?x } UNION { ?x :p2 ?a }",
    "{ ?a :p1 ?x } UNION { ?x :p2 ?y }",
    "SELECT ?a ?x { ?a :p1 ?x . ?x :p2 ?y }",
    "SELECT DISTINCT ?a { ?a :p1 ?x . ?x :p2 ?y }",
    "SELECT ?a (COUNT(?x) AS ?n) (MAX(?y) AS ?m) { ?x :p1 ?a . ?x :p2 ?y } GROUP BY ?a",
    "SELECT ?a (COUNT(*) AS ?n) { ?x :p1 ?a } GROUP BY ?a HAVING(COUNT(*) > 1)",
    // `?b` is another variable outside of this one.
    "SELECT ?a { ?a :p1 ?b }",
];

/// Operands that are evaluated on their own.
const WHOLE: &[&str] = &[
    // Fewer solutions would change which ones the slice keeps, or the groups.
    "SELECT ?a ?x { ?a :p1 ?x } ORDER BY ?a ?x LIMIT 3",
    "SELECT ?a ?x { ?a :p1 ?x } ORDER BY DESC(?a) DESC(?x) OFFSET 2",
    "SELECT (COUNT(?a) AS ?n) { ?a :p1 ?x }",
    "SELECT (SAMPLE(?a) AS ?s) (COUNT(?a) AS ?n) ?x { ?a :p1 ?x } GROUP BY ?x",
    // A variable that the subquery does not return is not the one outside.
    "SELECT ?x { ?a :p1 ?x }",
    "SELECT (?a AS ?z) ?x { ?a :p1 ?x }",
    // How often a call runs can be observed.
    "?a :p1 ?x FILTER(RAND() < 2)",
    "?a :p1 ?x BIND(RAND() < 2 AS ?z)",
    "{ ?a :p1 ?x } UNION { ?a :p2 ?x } FILTER(RAND() < 2)",
    "SELECT ?a (SUM(RAND() * 0) AS ?n) { ?a :p1 ?x } GROUP BY ?a",
    // These aggregates can show the order of their solutions.
    "SELECT ?a (SAMPLE(?a) AS ?s) { ?a :p1 ?x } GROUP BY ?a",
    "SELECT ?a (GROUP_CONCAT(STR(?a)) AS ?s) { ?a :p1 ?x } GROUP BY ?a",
    // No key, or none that every solution has.
    "?x :p1 ?y",
    "VALUES ?a { :n1 :n2 }",
    "GRAPH :g0 { ?a :p1 ?x }",
];

/// `#` is the operand. Each has a small side with the keys `?a` and `?b`.
const PLACES: &[&str] = &[
    "VALUES (?a ?b) { (:n1 :n2) (1 1) (:n1 :n2) (:none 1.0) } { # }",
    "{ # } VALUES (?a ?b) { (:n1 :n2) (1 1) (:n1 :n2) (:none 1.0) }",
    "VALUES (?a ?b) { (:n1 UNDEF) (1 1) } { # }",
    "BIND(1 AS ?a) BIND(:n1 AS ?b) { # }",
    "BIND(:n2 AS ?a) OPTIONAL { { # } }",
    "VALUES ?a { :n1 :n4 :n5 1 } OPTIONAL { { # } }",
    "VALUES ?a { :n1 :n4 :n5 1 } MINUS { # }",
    "{ SELECT (?o AS ?a) { :n1 :p0 ?o } } { # }",
    "{ SELECT (?o AS ?a) { :n1 :p0 ?o } } OPTIONAL { :n1 :p1 ?b } { # }",
];

#[test]
fn an_operand_starts_from_the_keys_of_a_small_one() {
    ALWAYS.set(true);
    for operand in SEEDS {
        for place in PLACES {
            let mut used = 0;
            for seed in 0..12 {
                used += check(
                    &dataset(seed),
                    &format!("SELECT * {{ {} }}", place.replace('#', operand)),
                )
                .1;
            }
            assert!(used > 0, "never seeded: {place} {operand}");
        }
    }
    ALWAYS.set(false);
}

#[test]
fn other_operands_are_evaluated_on_their_own() {
    ALWAYS.set(true);
    for operand in WHOLE {
        for place in PLACES {
            for seed in 0..12 {
                let q = format!("SELECT * {{ {} }}", place.replace('#', operand));
                let (_, used) = check(&dataset(seed), &q);
                assert_eq!(used, 0, "{q}");
            }
        }
    }
    ALWAYS.set(false);
}

/// Shapes that took a time in proportion to the data, in a graph where the
/// estimates decide. The number is how many patterns start from keys.
#[test]
fn a_small_side_is_worth_its_lookups() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..3000 {
        let other = i * 7919 % 3000;
        writeln!(
            ttl,
            ":s{i} :p {i} ; :r :s{other} ; :same 1 . :t{i} :of :s{other} ; :v {} .",
            i % 50
        )
        .unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for (q, seeds) in [
        ("?s :p ?o . ?s :r ?r VALUES ?o { 5 }", 1),
        ("BIND(5 AS ?o) ?s :p ?o . ?s :r ?r", 1),
        (":s5 :p ?i BIND(?i + 1 AS ?j) ?s :p ?j . ?s :r ?r", 1),
        ("BIND(:s5 AS ?s) OPTIONAL { ?s :p ?o . ?s :r ?r }", 1),
        ("VALUES ?s { :s5 } ?s :p ?o MINUS { ?t :of ?s . ?t :v 3 }", 1),
        (":s5 :r ?x OPTIONAL { ?x :r ?y OPTIONAL { ?y :p ?o } }", 2),
        (":s5 :r ?x { SELECT ?x (MAX(?v) AS ?m) { ?t :of ?x . ?t :v ?v } GROUP BY ?x }", 1),
        ("BIND(5 AS ?o) { SELECT ?o ?n { ?s :p ?o { SELECT ?s (COUNT(*) AS ?n) { ?t :of ?s } GROUP BY ?s } } }", 2),
        ("BIND(5 AS ?o) { ?s :p ?o MINUS { ?t :of ?s . ?t :v 3 } }", 2),
        // As many keys as solutions, and a key that everything has.
        ("{ SELECT ?s { ?s :p ?o } } { SELECT ?s ?r { ?s :r ?r } }", 0),
        ("BIND(1 AS ?o) { SELECT ?o ?r { ?s :same ?o . ?s :r ?r } }", 0),
    ] {
        ABANDONED.set(0);
        let (rows, seeded) = check(&g, &format!("SELECT * {{ {q} }}"));
        assert!(!rows.is_empty(), "{q}");
        assert_eq!((seeded, ABANDONED.get()), (seeds, 0), "{q}");
        // A LIMIT evaluates the first operand in blocks.
        if rows.len() < 1000 {
            let limited = check(&g, &format!("SELECT * {{ {q} }} LIMIT 1000"));
            assert_eq!(limited, (rows, seeded), "{q}");
        }
    }
}

#[test]
fn some_modes_keep_the_ordinary_plan() {
    use crate::QueryBudget;
    let g = dataset(1);
    let run = |budget: QueryBudget| {
        let small = "BIND(:n1 AS ?a) OPTIONAL { ?a :p1 ?x }";
        SEEDED.set(0);
        crate::query_with_budget(&g, &format!("{PREFIX}SELECT * {{ {small} }}"), &budget).unwrap();
        SEEDED.get()
    };
    let unlimited = QueryBudget::unlimited;
    ALWAYS.set(true);
    assert_eq!(run(unlimited()), 1);
    let strict_numeric_capacity = true;
    #[rustfmt::skip]
    assert_eq!(run(QueryBudget { strict_numeric_capacity, ..unlimited() }), 0);
    #[cfg(feature = "canonical-answers")]
    {
        let canonical_answers = true;
        #[rustfmt::skip]
        assert_eq!(run(QueryBudget { canonical_answers, ..unlimited() }), 0);
    }

    // Conditions that belong to the solutions of an outer query.
    let q = format!("{PREFIX}SELECT * {{ ?a :p1 ?x }}");
    let q = spargebra::SparqlParser::new().parse_query(&q).unwrap();
    let spargebra::Query::Select { pattern: p, .. } = q else {
        unreachable!()
    };
    let known = eval_graph_pattern(&g, &mut LocalVocab::default(), &p).unwrap();
    let mut local = LocalVocab::default();
    assert!(operand(&g, &mut local, &p, &known).unwrap().is_some());
    local.substitute_exists_domains = true;
    assert!(operand(&g, &mut local, &p, &known).unwrap().is_none());
    local.substitute_exists_domains = false;
    let captured = oxrdf::NamedNode::new_unchecked("http://ex/n1");
    local
        .correlation
        .insert(Variable::new_unchecked("z"), Term::from(captured).into());
    assert!(operand(&g, &mut local, &p, &known).unwrap().is_none());
    ALWAYS.set(false);
}

/// A plan that needs more rows than the ordinary one may not fail for it.
#[test]
fn a_row_limit_that_was_enough_stays_enough() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..60 {
        // Every subject has the key, and one the selective value.
        writeln!(ttl, ":s{i} :key 1 ; :p {i} ; :r :a , :b , :c .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "BIND(1 AS ?k) OPTIONAL { ?s :key ?k . ?s :r ?r . ?s :p 7 }";
    let q = format!("{PREFIX}SELECT * {{ {q} }}");
    let run = |max_rows| {
        let budget = crate::QueryBudget {
            max_rows: Some(max_rows),
            ..crate::QueryBudget::unlimited()
        };
        SEEDED.set(0);
        let rows = crate::query_with_budget(&g, &q, &budget).map(|r| r.rows.len());
        (rows, SEEDED.get())
    };
    let ordinary = |max_rows| crate::with_ordinary_plans(|| run(max_rows));
    ALWAYS.set(true);
    assert_eq!(ordinary(1000), (Ok(3), 0));
    assert_eq!(run(1000), (Ok(3), 1));
    let least = (1..1000).find(|&n| ordinary(n).0.is_ok()).unwrap();
    budget::RESTARTS.set(0);
    for n in 1..100 {
        let (rows, _) = run(n);
        assert!(rows == Ok(3) || n < least, "{n}: {rows:?}");
    }
    assert!(budget::RESTARTS.get() > least);
    ALWAYS.set(false);
}

/// A remote call that fails must still be made.
#[test]
fn a_remote_part_keeps_the_ordinary_plan() {
    for (part, expected) in [
        ("?x :p2 ?y", true),
        ("SERVICE :remote { ?x :p2 ?y }", false),
        ("FILTER EXISTS { SERVICE :remote { ?x :p2 ?y } }", false),
    ] {
        let q = format!("{PREFIX}SELECT * {{ ?a :p1 ?x OPTIONAL {{ {part} }} }}");
        let q = spargebra::SparqlParser::new().parse_query(&q).unwrap();
        let spargebra::Query::Select { pattern, .. } = q else {
            unreachable!()
        };
        assert_eq!(repeatable(&pattern), expected, "{part}");
    }
}

/// One key can have most of the triples of a pattern.
#[test]
fn a_lookup_stops_within_a_long_range() {
    let subjects: String = (0..2000).map(|i| format!(":s{i} :p :o .\n")).collect();
    let g = Graph::load_str(&format!("{PREFIX}{subjects}"), "turtle").unwrap();
    let patterns = super::wcoj_tests::bgp(&format!("{PREFIX}SELECT * {{ ?s :p ?o }}"));
    for g in [g.fork(), g.into_compressed()] {
        let pattern = &prepare_bgp(&g, &patterns).unwrap()[0];
        let object = g.id_of(&Term::NamedNode(oxrdf::NamedNode::new_unchecked("http://ex/o")));
        let key = || {
            let rows = vec![object.into_iter().collect()];
            Bindings::unsorted(vec![Variable::new_unchecked("o")], rows)
        };
        let enough = 2000 + probe_price(&g);
        for (mut work, rows) in [(enough, Some(2000)), (enough - 1, None)] {
            let found = look_up(&g, key(), pattern, &mut work).unwrap();
            assert_eq!(found.map(|b| b.rows.len()), rows);
            assert_eq!(work, 0);
        }
    }
}

/// The second plan stops at its limit and begins again.
#[test]
fn a_trace_has_each_operator_once() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..400 {
        writeln!(ttl, ":s{i} :same 1 ; :p {i} ; :r :s{} .", i * 7 % 400).unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for (q, seeds, abandoned) in [
        ("BIND(1 AS ?a) { ?x :p ?a OPTIONAL { ?x :r ?y } }", 2, 0),
        (
            "BIND(1 AS ?a) { ?x :same ?a . ?x :r ?y OPTIONAL { ?y :p ?z } }",
            0,
            1,
        ),
    ] {
        let q = format!("{PREFIX}SELECT * {{ {q} }}");
        OPTIMISTIC.set(true);
        SEEDED.set(0);
        ABANDONED.set(0);
        let trace = crate::explain_analyze(&g, &q).unwrap();
        OPTIMISTIC.set(false);
        let trace = trace.split_once("Execution trace").unwrap().1;
        let count = |name: &str| {
            trace
                .lines()
                .filter(|l| l.trim_start().starts_with(name))
                .count()
        };
        assert_eq!((SEEDED.get(), ABANDONED.get()), (seeds, abandoned), "{q}");
        // One of the three is the empty pattern under BIND.
        assert_eq!(
            (count("Join"), count("LeftJoin"), count("BGP")),
            (1, 1, 3),
            "{trace}"
        );
    }
}

pub(super) fn group(random: &mut Random, depth: usize) -> String {
    let mut out = String::new();
    for _ in 0..=random.below(3) {
        let (a, b) = (
            random.pick(&["?a", "?b", "?x", "?y", "?z"]),
            random.pick(&["?a", "?b", "?x", "?y", "?z", ":n1", "1"]),
        );
        out += &match random.below(if depth > 0 { 18 } else { 9 }) {
            0..=5 => format!("{a} :p{} {b} . ", random.below(4)),
            6 => format!("FILTER({a} != {b}) "),
            7 => format!("FILTER(!BOUND({a}) || {a} = {b}) "),
            8 => format!("VALUES ({a} ?w) {{ (:n1 1) (UNDEF 2) (1 1) }} "),
            9 | 10 => format!("OPTIONAL {{ {} }} ", group(random, depth - 1)),
            11 => format!("MINUS {{ {} }} ", group(random, depth - 1)),
            12 => format!(
                "{{ {} }} UNION {{ {} }} ",
                group(random, depth - 1),
                group(random, depth - 1)
            ),
            13 => format!("{{ {} }} ", group(random, depth - 1)),
            14 => format!(
                "{{ SELECT DISTINCT {a} ?x {{ {} }} }} ",
                group(random, depth - 1)
            ),
            15 => format!(
                "{{ SELECT {a} (COUNT(?y) AS ?n{depth}) {{ {} }} GROUP BY {a} }} ",
                group(random, depth - 1)
            ),
            16 => format!("FILTER EXISTS {{ {} }} ", group(random, depth - 1)),
            _ => format!("GRAPH ?g {{ {} }} ", group(random, depth - 1)),
        };
    }
    out
}

/// Random operands on both sides of a join, OPTIONAL or MINUS.
#[test]
fn random_operands_match_complete_ones() {
    let read =
        |name: &str, default: usize| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("OPERANDS", 3000), read("OPERANDS_SEED", 0));
    let graphs: Vec<Graph> = (0..16).map(dataset).collect();
    let (mut used, mut enough) = (0, 0);
    budget::RESTARTS.set(0);
    for seed in start..start + count {
        ALWAYS.set(seed % 3 != 0);
        OPTIMISTIC.set(seed % 3 == 0);
        let mut random = Random::new(seed as u64 + 1);
        let (small, large) = (random.pick(PLACES), group(&mut random, 2));
        let q = format!(
            "SELECT * {{ {} {} }}",
            small.replace('#', &large),
            group(&mut random, 1)
        );
        // A random subquery can name one variable twice, which is an error.
        if crate::PreparedQuery::parse(&format!("{PREFIX}{q}")).is_err() {
            continue;
        }
        let graph = &graphs[seed % graphs.len()];
        let (mut rows, seeded) = check(graph, &q);
        used += usize::from(seeded > 0);
        let limit = 1 + random.below(8);
        let few = sorted(graph, &format!("{PREFIX}{q} LIMIT {limit}"));
        assert_eq!(few.len(), limit.min(rows.len()), "{q} LIMIT {limit}");
        for row in &few {
            let at = rows.binary_search(row);
            rows.remove(at.unwrap_or_else(|_| panic!("{row}: {q} LIMIT {limit}")));
        }
        // A row limit that the ordinary plan meets.
        let limited = crate::QueryBudget {
            max_rows: Some(1 + random.below(60)),
            ..crate::QueryBudget::unlimited()
        };
        let q = format!("{PREFIX}{q}");
        let run = || crate::query_with_budget(graph, &q, &limited);
        if let Ok(ordinary) = crate::with_ordinary_plans(run) {
            enough += 1;
            let rows = run().map(|r| r.rows.len());
            assert_eq!(rows, Ok(ordinary.rows.len()), "{limited:?} {q}");
        }
    }
    ALWAYS.set(false);
    OPTIMISTIC.set(false);
    println!(
        "{used} of {count} seeded, {} abandoned; {enough} within a limit, {} began again",
        ABANDONED.get(),
        budget::RESTARTS.get()
    );
    assert!(used > count / 4);
}

#[test]
fn few_keys_start_from_the_pattern_with_the_fewest_triples() {
    let ttl = ":k1 :p :a . :k2 :p :a , :b . :k3 :p :a . :a :q :k1 , :k2 . :b :q :k2 , :k3 , :k4 .";
    let g = Graph::load_str(&format!("{PREFIX}{ttl}"), "turtle").unwrap();
    let query = format!("{PREFIX}SELECT * {{ ?a :q ?k . ?k :p ?b . ?a ?c ?d }}");
    let parsed = spargebra::SparqlParser::new().parse_query(&query).unwrap();
    let spargebra::Query::Select { pattern: GraphPattern::Project { inner, .. }, .. } = &parsed
    else {
        panic!("{parsed}")
    };
    let mut patterns = Vec::new();
    flatten_conjunction(inner, &mut patterns, &mut Vec::new());
    let prepared = prepare_bgp(&g, &patterns).unwrap();
    for (names, expected) in [
        (&["k1"][..], (0, 1.0)),
        (&["k2"], (0, 2.0)),
        (&["k4"], (1, 0.0)),
        (&["k1", "k2", "k3"], (0, 4.0)),
        (&["k3", "k4"], (1, 1.0)),
    ] {
        let id = |n: &&str| g.id_of(&oxrdf::NamedNode::new_unchecked(format!("http://ex/{n}")).into());
        let rows = names.iter().map(|n| std::iter::once(id(n).unwrap()).collect()).collect();
        let keys = Bindings::unsorted(vec![Variable::new_unchecked("k")], rows);
        assert_eq!(count(&g, &prepared, &keys), Some(expected), "{names:?}");
    }
    let other = Bindings::unsorted(vec![Variable::new_unchecked("z")], Vec::new());
    assert_eq!(count(&g, &prepared, &other), None);
}
