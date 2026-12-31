use super::exists_group::{KEYED, LIMIT, TOO_LARGE};
use super::exists_join_tests::{check, graph, rows, OUTER, PREFIX};
use super::*;
use std::fmt::Write;

/// Random groups over the outer variables `?a`, `?b` and `?c`, which can be
/// unbound, and the inner ones.
struct Groups {
    state: u64,
    names: usize,
}

impl Groups {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            names: 0,
        }
    }

    fn next(&mut self, n: u64) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 16) % n
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.next(options.len() as u64) as usize]
    }

    fn variable(&mut self) -> &'static str {
        self.pick(&["?a", "?a", "?b", "?c", "?x", "?x", "?y", "?z"])
    }

    fn triple(&mut self) -> String {
        let subject = self.variable();
        let predicate = match self.next(12) {
            0 => ":p0/:p1",
            1 => ":p2+",
            2 => ":p1?",
            3 => "(:p0|^:p3)",
            _ => self.pick(&[":p0", ":p1", ":p2", ":p3"]),
        };
        let object = match self.next(8) {
            0 => self.pick(&[":n1", "1", "1.0", ":n2"]),
            _ => self.variable(),
        };
        format!("{subject} {predicate} {object} . ")
    }

    fn condition(&mut self) -> String {
        let (a, b) = (self.variable(), self.variable());
        match self.next(9) {
            0 => format!("BOUND({a})"),
            1 => format!("!BOUND({a})"),
            2 => format!("{a} = {b}"),
            3 => format!("sameTerm({a}, {b})"),
            4 => format!("{a} > 0"),
            5 => format!("{a} != {b} || ISIRI({a})"),
            6 => format!("COALESCE({a}, 1) = 1"),
            7 => format!("{a} IN ({b}, :n1)"),
            _ => format!("{a} != {b}"),
        }
    }

    fn select(&mut self, depth: u64) -> String {
        let body = self.group(depth);
        let (a, b) = (self.variable(), self.variable());
        self.names += 1;
        let name = format!("?n{}", self.names);
        match self.next(8) {
            0 => format!("SELECT {a} {{ {body} }}"),
            1 => format!("SELECT DISTINCT {a} {{ {body} }}"),
            2 => format!(
                "SELECT {a} (COUNT({b}) AS {name}) {{ {body} }} GROUP BY {a} HAVING(COUNT(*) > 1)"
            ),
            3 => format!("SELECT {a} (MAX({b}) AS {name}) {{ {body} }} GROUP BY {a}"),
            4 => format!("SELECT (COUNT(DISTINCT {b}) AS {name}) {{ {body} }} GROUP BY {a}"),
            5 => format!("SELECT (COUNT(*) AS {name}) {{ {body} }}"),
            6 => format!("SELECT {a} (SUM({b}) AS {name}) {{ {body} }} GROUP BY {a} ORDER BY {a}"),
            _ => format!("SELECT * {{ {body} }} LIMIT 1"),
        }
    }

    fn group(&mut self, depth: u64) -> String {
        let mut out = String::new();
        for _ in 0..[0, 1, 1, 1, 2, 2, 2][self.next(7) as usize] {
            out += &self.triple();
        }
        for _ in 0..self.next(3) {
            if depth == 0 {
                write!(out, "FILTER({}) ", self.condition()).unwrap();
                continue;
            }
            match self.next(9) {
                0 | 1 => write!(out, "OPTIONAL {{ {} }} ", self.group(depth - 1)),
                2 => write!(out, "MINUS {{ {} }} ", self.group(depth - 1)),
                3 => write!(out, "FILTER EXISTS {{ {} }} ", self.group(depth - 1)),
                4 => write!(out, "FILTER NOT EXISTS {{ {} }} ", self.group(depth - 1)),
                5 => write!(
                    out,
                    "{{ {} }} UNION {{ {} }} ",
                    self.group(depth - 1),
                    self.group(depth - 1)
                ),
                6 => write!(out, "{{ {} }} ", self.select(depth - 1)),
                7 => write!(out, "FILTER({}) ", self.condition()),
                _ => write!(out, "{{ {} }} ", self.group(depth - 1)),
            }
            .unwrap();
            if let Some(n) =
                (self.names > 0 && self.next(3) == 0).then(|| 1 + self.next(self.names as u64))
            {
                write!(out, "FILTER(?n{n} > 1) ").unwrap();
            }
        }
        out
    }
}

/// Groups that one keyed plan can answer.
const KEYED_GROUPS: &[&str] = &[
    // OPTIONAL, read by a condition, with the outer variable on either side.
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } FILTER(!BOUND(?y))",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?b } FILTER(?x != ?b)",
    "?x :p1 ?a OPTIONAL { ?x :p2 ?y FILTER(?y != ?b) } FILTER(!BOUND(?y) || ?y = ?c)",
    "?x :p1 ?a OPTIONAL { ?x :p2 ?c OPTIONAL { ?c :p3 ?y } } FILTER(BOUND(?y))",
    "?x :p1 ?a OPTIONAL { ?x :p2 ?y } OPTIONAL { ?x :p3 ?z } FILTER(?y = ?z)",
    "?x :p1 ?c OPTIONAL { ?x :p2 ?y . ?y :p3 ?a } FILTER(!BOUND(?y))",
    // MINUS, where a substituted variable is not part of the domain.
    "?x :p1 ?a MINUS { ?x :p2 ?y }",
    "?x :p1 ?a MINUS { ?x :p2 ?a }",
    "?x :p1 ?a MINUS { ?x :p2 ?b }",
    "?x :p1 ?a MINUS { ?x :p2 ?y FILTER(?y != ?a) }",
    "?x :p1/:p0 ?a MINUS { ?x :p2 ?y }",
    // Nested tests, with a variable of the outermost group only inside them.
    "?a :p1 ?x FILTER EXISTS { ?x :p2 ?y }",
    "?a :p1 ?x FILTER NOT EXISTS { ?x :p2 ?b }",
    "?a :p1 ?x FILTER NOT EXISTS { ?x :p2 ?y FILTER NOT EXISTS { ?y :p0 ?b } }",
    "?x :p1 ?y FILTER NOT EXISTS { ?x :p2 ?a }",
    "FILTER NOT EXISTS { ?a :p1 ?b }",
    "?a :p1 ?x FILTER(EXISTS { ?x :p2 ?b } || ?x = ?c)",
    "?x :p1 ?y FILTER(?y != ?b) FILTER EXISTS { ?x :p2 ?a }",
    // Subqueries that hide a variable, or compute from it.
    "{ SELECT ?x { ?x :p1 ?a } } ?x :p2 ?b",
    "{ SELECT DISTINCT ?x { ?x :p1 ?a } } FILTER(?x != ?b)",
    "{ SELECT ?a (COUNT(?x) AS ?n) { ?a :p1 ?x } GROUP BY ?a } FILTER(?n > 1)",
    "{ SELECT (COUNT(DISTINCT ?x) AS ?n) { ?x ?p ?a } GROUP BY ?a } FILTER(?n > 1)",
    "{ SELECT ?y (MAX(?x) AS ?n) { ?a ?y ?x } GROUP BY ?y HAVING(COUNT(*) > 1) } FILTER(?n != ?b)",
    "{ SELECT ?a (SUM(IF(?x = ?b, 1, 2)) AS ?n) { ?a ?p ?x } GROUP BY ?a } FILTER(?n = 3)",
    "{ SELECT ?x (STR(?a) AS ?n) { ?x :p1 ?a } } FILTER(?n = STR(?b))",
    // Different keys on two sides, and in the branches of a union.
    "?x :p1 ?a . { ?x :p2 ?b OPTIONAL { ?x :p3 ?y } } FILTER(BOUND(?y))",
    "?x :p1 ?a { ?x :p2 ?a OPTIONAL { ?x :p3 ?y } } UNION { ?a :p2 ?x } FILTER(?x != ?y)",
];

/// Groups that need only one evaluation of a part of them.
const REDUCED_GROUPS: &[&str] = &[
    "?a :p1 ?x OPTIONAL { ?x :p2 ?b }",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } FILTER(?x != ?b)",
    // Without the substituted variable the two sides share nothing.
    "?x :p1 ?a MINUS { ?a :p2 ?y }",
    "SELECT ?a { ?a :p1 ?b }",
    "SELECT DISTINCT ?x { ?a :p1 ?x . ?x :p2 ?y } ORDER BY ?y",
    "SELECT ?x { ?a :p1 ?x } LIMIT 3",
    "SELECT ?a (COUNT(*) AS ?n) { ?a :p1 ?x FILTER(?x != ?b) } GROUP BY ?a",
    "SELECT (?x AS ?y) { ?a :p1 ?x }",
    "{ ?a :p1 ?x FILTER(?x = ?b) } UNION { ?a :p2 ?x }",
    // The set is compared with the outer solution only when it is complete.
    "SELECT DISTINCT ?a ?b { { ?a :p1+ ?b } MINUS { ?a :p2+ ?b } }",
    "{ SELECT ?x { ?a :p1 ?x } } UNION { ?b :p1 ?x OPTIONAL { ?x :p2 ?c } }",
];

/// Groups that keep one evaluation per solution.
const DECLINED: &[&str] = &[
    // The rows of a slice depend on the outer solution.
    "{ SELECT ?x { ?a :p1 ?x } LIMIT 1 } ?x :p2 ?y",
    "SELECT ?x { ?a :p1 ?x } OFFSET 1",
    "{ SELECT ?x { ?a :p1 ?x } LIMIT 1 } FILTER(?x != ?b)",
    // A solution without a match still has a group.
    "{ SELECT (COUNT(?x) AS ?n) { ?a :p1 ?x } } FILTER(?n = 0)",
    // The value depends on the order of the solutions.
    "{ SELECT ?a (GROUP_CONCAT(?x) AS ?n) { ?a :p1 ?x } GROUP BY ?a } FILTER(?n != \"\")",
    "{ SELECT ?a (SAMPLE(?x) AS ?n) { ?a :p1 ?x } GROUP BY ?a } FILTER(?n != 1)",
    // The computed value replaces a substituted variable.
    "{ SELECT ?a (COUNT(?x) AS ?b) { ?a :p1 ?x } GROUP BY ?a } ?a :p2 ?y",
    "SELECT ?x (?y AS ?b) { ?a :p1 ?x . ?x :p2 ?y }",
    // The outer projection makes both variables constants, also for MINUS.
    "SELECT ?a { SELECT DISTINCT ?a ?b { { ?a :p1+ ?b } MINUS { ?a :p2+ ?b } } }",
    // Only one branch of the union depends on `?b`.
    "?a :p1 ?x { ?x :p2 ?b OPTIONAL { ?x :p3 ?y } } UNION { ?x :p2 ?y } FILTER(?x != ?y)",
    // Nothing relates the two parts, so they would all be paired.
    "{ ?a :p1 ?x OPTIONAL { ?x :p2 ?z } } { ?y :p1 ?w } FILTER(?z != ?w)",
    // A shared variable can be unbound.
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } OPTIONAL { ?a :p3 ?y } FILTER(?y != ?x)",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } MINUS { ?z :p3 ?y }",
    // A substituted node has a path of length zero to itself.
    "?a :p1* ?x OPTIONAL { ?x :p2 ?y } FILTER(!BOUND(?y))",
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } FILTER(!BOUND(?y)) FILTER EXISTS { ?b :p1? ?b }",
    // The nested test would lose the substitution rule of this group.
    "?a :p1 ?x OPTIONAL { ?x :p2 ?y } FILTER(!BOUND(?y)) FILTER EXISTS { ?z :p1 ?b MINUS { ?b :p2 ?w } }",
];

/// Keyed plans that `inner` used, with the answers checked.
fn keyed(g: &Graph, outer: &str, inner: &str) -> usize {
    let before = KEYED.get();
    for not in ["", "NOT "] {
        check(
            g,
            &format!("SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} }} }}"),
        );
    }
    KEYED.get() - before
}

#[test]
fn keyed_groups_match_substitution() {
    for inner in KEYED_GROUPS {
        let mut used = 0;
        for seed in 0..12 {
            restrict::ALWAYS.set(seed % 3 == 1);
            let g = graph(seed);
            used += OUTER
                .iter()
                .map(|outer| keyed(&g, outer, inner))
                .sum::<usize>();
        }
        restrict::ALWAYS.set(false);
        assert!(used > 0, "never keyed: {inner}");
    }
}

#[test]
fn an_operator_that_cannot_change_the_verdict_is_not_evaluated() {
    for inner in REDUCED_GROUPS {
        let mut used = 0;
        for seed in 0..12 {
            let g = graph(seed);
            for outer in OUTER {
                used += check(
                    &g,
                    &format!("SELECT * {{ {outer} FILTER EXISTS {{ {inner} }} }}"),
                );
                assert_eq!(keyed(&g, outer, inner), 0, "{inner}");
            }
        }
        assert!(used > 0, "never batched: {inner}");
    }
    // One group without GROUP BY, whatever it aggregates.
    let g = graph(3);
    let q = "SELECT * { ?a :p0 ?b FILTER EXISTS { SELECT (COUNT(?x) AS ?n) { ?x :absent ?a } } }";
    check(&g, q);
    assert_eq!(rows(&g, q), rows(&g, "SELECT * { ?a :p0 ?b }"));
}

#[test]
fn other_groups_keep_one_evaluation_per_solution() {
    for seed in 0..12 {
        let g = graph(seed);
        for outer in OUTER {
            for inner in DECLINED {
                let q = format!("SELECT * {{ {outer} FILTER EXISTS {{ {inner} }} }}");
                assert_eq!(check(&g, &q), 0, "{q}");
                assert_eq!(keyed(&g, outer, inner), 0, "{q}");
            }
        }
    }
}

/// The outer solutions differ in what they bind, and some bind a blank node,
/// which MINUS does not treat as a constant.
#[test]
fn each_kind_of_solution_gets_its_own_plan() {
    let g = Graph::load_str(
        "PREFIX : <http://ex/> :s1 :p :o1 . :s2 :p _:b . :s3 :p :o3 . :s3 :q :k . :s4 :p _:b2 . :s4 :q :k2 .
         :x :r :o1 . _:y :r _:b . :x :hot 1 . :z :r _:b2 . :z :t :k3 . :o1 :cold 1 . _:b :cold 1 . :x :t :k .",
        "turtle",
    )
    .unwrap();
    for (inner, plans, expected) in [
        // `?o` is the only shared variable. As a constant it is not shared.
        ("?x :r ?o MINUS { ?o :cold ?n }", 1, 2),
        ("?x :r ?o MINUS { ?x :hot ?n }", 2, 2),
        // Only the solutions that leave `?k` unbound read the OPTIONAL.
        (
            "?x :r ?o OPTIONAL { ?x :t ?k } FILTER(!BOUND(?k) || ?k = :k)",
            1,
            2,
        ),
        // With a blank node, MINUS compares whole solutions. It then cannot
        // use an outer variable that only a condition of either side reads.
        ("?x :r ?o MINUS { ?x :hot ?n FILTER(?o != ?n) }", 0, 2),
        (
            "{ ?x :r ?o FILTER(!BOUND(?k) || ?x != ?k) } MINUS { ?x :t ?k }",
            0,
            1,
        ),
    ] {
        let q =
            format!("SELECT * {{ ?s :p ?o OPTIONAL {{ ?s :q ?k }} FILTER EXISTS {{ {inner} }} }}");
        check(&g, &q);
        KEYED.set(0);
        assert_eq!(rows(&g, &q).len(), expected, "{q}");
        assert_eq!(KEYED.get(), plans, "{q}");
    }
}

/// A join that is far larger than its inputs is not held at once.
#[test]
fn a_large_step_falls_back_to_one_evaluation_per_solution() {
    let g = graph(2);
    let q =
        "SELECT * { ?a :p0 ?b FILTER NOT EXISTS { ?x :p1 ?y FILTER NOT EXISTS { ?x :p2 ?a } } }";
    TOO_LARGE.set(0);
    check(&g, q);
    assert_eq!(TOO_LARGE.get(), 0);
    LIMIT.set(1);
    check(&g, q);
    LIMIT.set(1 << 22);
    assert_eq!(TOO_LARGE.get(), 1);
}

/// Two parts that depend on different outer variables are not paired beyond the
/// pairs that some outer solution has.
#[test]
fn parts_with_different_keys_are_joined_through_the_outer_solutions() {
    let mut nt = String::new();
    for i in 0..3000 {
        for (s, p, o) in [("s", "p", "hub"), ("s", "q", "o"), ("hub", "r", "o")] {
            let name = |n: &str| {
                if n == "hub" {
                    n.to_owned()
                } else {
                    format!("{n}{i}")
                }
            };
            writeln!(
                nt,
                "<http://ex/{}> <http://ex/{p}> <http://ex/{}> .",
                name(s),
                name(o)
            )
            .unwrap();
        }
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    let inner = "?s :p ?x { ?x :r ?o OPTIONAL { ?x :none ?y } } FILTER(!BOUND(?y))";
    KEYED.set(0);
    TOO_LARGE.set(0);
    let q = format!("PREFIX : <http://ex/> SELECT ?s {{ ?s :q ?o FILTER EXISTS {{ {inner} }} }}");
    assert_eq!(crate::query(&g, &q).unwrap().rows.len(), 3000);
    assert_eq!((KEYED.get(), TOO_LARGE.get()), (1, 0));
}

/// Every step reads the outer solutions as a set, however many there are.
#[test]
fn one_plan_serves_every_solution() {
    let mut nt = String::new();
    for i in 0..3000 {
        writeln!(
            nt,
            "<http://ex/s{i}> <http://ex/p> <http://ex/s{}> .",
            i * 7 % 3000
        )
        .unwrap();
        writeln!(nt, "<http://ex/s{i}> <http://ex/v> \"{}\" .", i % 10).unwrap();
    }
    let g = Graph::load_str(&nt, "ntriples").unwrap();
    for (inner, expected) in [
        ("?s :p ?x OPTIONAL { ?x :v ?y } FILTER(?y = \"3\")", 300),
        ("?s :p ?x MINUS { ?x :v \"3\" }", 2700),
        ("?s :p ?x FILTER NOT EXISTS { ?x :v ?v }", 2400),
        (
            "{ SELECT ?s (COUNT(?x) AS ?n) { ?s ?p ?x } GROUP BY ?s } FILTER(?n = 2)",
            3000,
        ),
    ] {
        KEYED.set(0);
        let q =
            format!("PREFIX : <http://ex/> SELECT ?s {{ ?s :v ?v FILTER EXISTS {{ {inner} }} }}");
        assert_eq!(crate::query(&g, &q).unwrap().rows.len(), expected, "{q}");
        assert_eq!(KEYED.get(), 1, "{q}");
    }
}

#[test]
fn a_keyed_plan_stops_when_cancelled_or_too_late() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};
    let g = graph(1);
    let q = format!("{PREFIX}SELECT * {{ ?a :p0 ?b FILTER EXISTS {{ ?a :p1 ?x OPTIONAL {{ ?x :p2 ?y }} FILTER(!BOUND(?y)) }} }}");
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
        assert_eq!(result.unwrap_err(), QueryFailure::Budget(cause));
    }
}

#[test]
fn random_groups_match_substitution() {
    let read =
        |name: &str, default: u64| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("EXISTS_GROUPS", 1500), read("EXISTS_SEED", 0));
    let graphs: Vec<Graph> = (0..8).map(graph).collect();
    KEYED.set(0);
    let mut used = 0;
    for seed in start..start + count {
        restrict::ALWAYS.set(seed % 3 == 1);
        let mut groups = Groups::new(seed + 1);
        let inner = if seed % 5 == 0 {
            groups.select(1)
        } else {
            groups.group(2)
        };
        let not = if seed % 2 == 0 { "" } else { "NOT " };
        let outer = OUTER[(seed / 7) as usize % OUTER.len()];
        used += check(
            &graphs[(seed % 8) as usize],
            &format!("SELECT * {{ {outer} FILTER {not}EXISTS {{ {inner} }} }}"),
        );
    }
    restrict::ALWAYS.set(false);
    println!("{used} of {count} batched, {} keyed", KEYED.get());
    assert!(used as u64 > count / 10 && KEYED.get() as u64 > count / 20);
}
