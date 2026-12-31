use super::in_list::{LISTED, TRIED, TRYING};
use super::restrict::{ABANDONED, ALWAYS, OPTIMISTIC, SEEDED};
use super::restrict_tests::{check, dataset, group, sorted, Random, PREFIX, SEEDS};
use super::*;
use std::fmt::Write;

/// Conditions that name every term that `?a` can have.
const LISTS: &[&str] = &[
    "?a IN (:n1, :n3, :none, \"x\")",
    "?a = :n1 || :n3 = ?a || SAMETERM(?a, \"x\") || ?a IN (:n4)",
    "?x != :n1 && ?a IN (:n3, :n5, :n1, :n3)",
];

/// Conditions that also hold for other terms, or for another variable.
const OPEN: &[&str] = &[
    "?a NOT IN (:n1, :n3)",
    "!(?a = :n1 || ?a = :n3)",
    // A number can be written in several ways, and a language tag too.
    "?a IN (:n1, 1)",
    "?a IN (:n1, \"x\"@en)",
    "?a IN (:n1, ?x)",
    "?a IN (:n1, IRI(\"http://ex/n3\"))",
    "?a = :n1 || ?x = :n3",
    "?a = :n1 || ?x IN (:n2, :n3)",
    "?a IN (:n1, :n3) || ISLITERAL(?a)",
    "STR(?a) IN (\"x\", \"http://ex/n1\")",
];

#[test]
fn a_filtered_group_starts_from_the_listed_terms() {
    ALWAYS.set(true);
    TRYING.set(false);
    for (conditions, seeded) in [(LISTS, true), (OPEN, false)] {
        for condition in conditions {
            for operand in SEEDS {
                // Its own filters can have a list too.
                let subquery = operand.starts_with("SELECT");
                let q = match subquery {
                    true => format!("SELECT * {{ {{ {operand} }} FILTER({condition}) }}"),
                    false => format!("SELECT * {{ {operand} FILTER({condition}) }}"),
                };
                LISTED.set(0);
                (0..12).for_each(|seed| drop(check(&dataset(seed), &q)));
                assert_eq!(LISTED.get() > 0, seeded, "{q}");
            }
        }
    }
    ALWAYS.set(false);
    TRYING.set(true);
}

/// Fewer solutions would change how often a call runs, or which rows it gets.
#[test]
fn a_group_with_other_effects_keeps_the_ordinary_plan() {
    let g = dataset(1);
    ALWAYS.set(true);
    for (part, listed) in [
        ("?a :p1 ?x BIND(STR(?x) AS ?y)", 1),
        ("?a :p1 ?x BIND(RAND() AS ?y)", 0),
        ("SELECT ?a (COUNT(?x) AS ?y) { ?a :p1 ?x } GROUP BY ?a", 1),
        ("SELECT ?a (SAMPLE(?x) AS ?y) { ?a :p1 ?x } GROUP BY ?a", 0),
    ] {
        LISTED.set(0);
        let q = format!("{PREFIX}SELECT * {{ {{ {part} }} FILTER(?a IN (:n1, :n3)) }}");
        // Without the rewrite pass, which may move the filter into the group.
        let q = crate::PreparedQuery::from(spargebra::SparqlParser::new().parse_query(&q).unwrap());
        crate::query_prepared(&g, &q).unwrap();
        assert_eq!(LISTED.get(), listed, "{part}");
    }
    ALWAYS.set(false);
}

/// A solution can have a listed term that no triple has.
#[test]
fn computed_terms_stay_in_the_answer() {
    let g = dataset(3);
    ALWAYS.set(true);
    for (q, rows) in [
        ("{ BIND(:none AS ?a) } UNION { ?a :p1 ?x } FILTER(?a IN (:none, :nowhere))", 1),
        ("{ ?a :p1 ?x } UNION { BIND(CONCAT(\"no\", \"ne\") AS ?a) } FILTER(?a IN (:n99, \"none\"))", 1),
        ("{ VALUES ?a { :none :n1 } } UNION { ?a :p99 ?x } FILTER(?a = :none || ?a = :other)", 1),
        ("BIND(:none AS ?a) OPTIONAL { ?a :p1 ?x } FILTER(?a IN (:none))", 1),
        ("?a :p1 ?x FILTER(?a IN (:none, :nowhere))", 0),
        // Unbound is an error in the filter.
        ("?b :p1 ?x OPTIONAL { ?b :p99 ?a } FILTER(?a IN (:n1, :n2))", 0),
        ("?a :p1 ?x FILTER(?a IN ())", 0),
    ] {
        assert_eq!(check(&g, &format!("SELECT * {{ {q} }}")).0.len(), rows, "{q}");
    }
    ALWAYS.set(false);
}

/// Shapes that took a time in proportion to the data, in a graph where the
/// estimates decide. The number is how many patterns start from the list.
#[test]
fn a_short_list_is_worth_its_lookups() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..3000 {
        let other = i * 7919 % 3000;
        writeln!(
            ttl,
            ":s{i} :r :s{other} ; :name \"n{i}\" ; :kind :k{} ; :part :t{} .",
            i % 4,
            i % 50
        )
        .unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for g in [g.fork(), g.into_compressed()] {
        for (q, seeds) in [
            ("SELECT * { ?s :r ?o FILTER(?o IN (:s1, :s2, :none)) }", 1),
            (
                "SELECT * { ?s :name ?n ; :r ?o FILTER(?n = \"n5\" || ?n = \"n6\") }",
                1,
            ),
            (
                "SELECT * { ?s :name ?n ; :r ?o ; :kind ?k FILTER(?n = \"n5\") }",
                1,
            ),
            (
                "SELECT * { ?s :name ?n FILTER(?s IN (:s1, :s2)) } LIMIT 5",
                1,
            ),
            (
                "SELECT * { ?s :name ?n FILTER(?s IN (:s1, :s2)) } ORDER BY ?n LIMIT 1",
                1,
            ),
            (
                "SELECT * { ?s :name ?n OPTIONAL { ?s :r ?o } FILTER(?s IN (:s1, :s2)) }",
                2,
            ),
            (
                "SELECT ?o (COUNT(*) AS ?n) { ?s :r ?o } GROUP BY ?o HAVING(?o IN (:s1, :s2))",
                1,
            ),
            (
                "SELECT (COUNT(*) AS ?n) { ?s :r ?o FILTER(?o IN (:s1, :s2)) }",
                1,
            ),
            // The shorter list has more matches.
            (
                "SELECT * { ?s :kind ?k ; :r ?o FILTER(?k IN (:k3) && ?o IN (:s1, :s2)) }",
                1,
            ),
            // Most of the data has a listed term.
            ("SELECT * { ?s :kind ?k FILTER(?k IN (:k1, :k2, :k3)) }", 0),
            (
                "SELECT * { ?s :kind ?k ; :name ?n FILTER(?k IN (:k1, :k2)) }",
                0,
            ),
            // A scan soon finds enough solutions.
            ("SELECT * { ?s :part ?t FILTER(?t IN (:t1, :t2)) }", 1),
            (
                "SELECT * { ?s :part ?t FILTER(?t IN (:t1, :t2)) } LIMIT 5",
                0,
            ),
        ] {
            ABANDONED.set(0);
            let (rows, seeded) = if q.contains("LIMIT") && !q.contains("ORDER") {
                SEEDED.set(0);
                let rows = sorted(&g, &format!("{PREFIX}{q}"));
                (rows, SEEDED.get())
            } else {
                check(&g, q)
            };
            assert!(!rows.is_empty() && rows.len() < 3000, "{q}");
            assert_eq!((seeded, ABANDONED.get()), (seeds, 0), "{q}");
        }
    }
}

#[test]
fn a_condition_is_tried_once_for_each_of_few_values() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..3000 {
        let other = i * 7919 % 3000;
        writeln!(
            ttl,
            ":s{i} :r :s{other} ; :name \"n{i}\" ; :part :t{} ; :year {} ; :kind :k{} ; :group :g{} ; :half :h{} ; :more :m{} .",
            i % 50,
            1900 + i % 40,
            if i % 100 == 0 { 1 } else { 0 },
            i % 200,
            i % 32,
            i % 33
        )
        .unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let mut changed = g.fork();
    changed
        .apply_delta_nquads("<http://ex/s1> <http://ex/part> <http://ex/t77> .", "")
        .unwrap();
    let compressed = g.fork().into_compressed();
    for (q, rows, tried, started) in [
        ("?s :part ?t FILTER(STRENDS(STR(?t), \"t7\"))", 60, 1, 1),
        (
            "?s :part ?t ; :r ?o FILTER(STRENDS(STR(?t), \"t7\"))",
            60,
            1,
            1,
        ),
        (
            "?s :part ?t ; :r ?o OPTIONAL { ?s :name ?n } FILTER(STRENDS(STR(?t), \"t7\"))",
            60,
            0,
            0,
        ),
        ("?s :part ?t FILTER(STRSTARTS(STR(?t), \"urn:\"))", 0, 1, 1),
        ("?s :year ?y ; :r ?o FILTER(?y - 1900 > 38)", 75, 1, 1),
        // Values with very different numbers of triples.
        (
            "?s :kind ?k ; :r ?o FILTER(STRENDS(STR(?k), \"1\"))",
            30,
            1,
            1,
        ),
        (
            "?s :kind ?k ; :r ?o FILTER(STRENDS(STR(?k), \"0\"))",
            2970,
            1,
            0,
        ),
        // Two conditions, on one variable and on two.
        (
            "?s :part ?t FILTER(STRENDS(STR(?t), \"7\")) FILTER(!CONTAINS(STR(?t), \"t7\"))",
            240,
            1,
            1,
        ),
        (
            "?s :part ?t ; :year ?y ; :r ?o FILTER(STRENDS(STR(?t), \"t7\") && ?y + 0 = 1907)",
            15,
            2,
            1,
        ),
        ("?s :part ?t FILTER(STRLEN(STR(?t)) < 100) FILTER(STRENDS(STR(?t), \"7\"))", 300, 1, 1),
        ("?s :part ?t FILTER(STRENDS(STR(?t), \"7\")) FILTER(STRLEN(STR(?t)) < 100)", 300, 1, 1),
        ("?s :part ?t FILTER(IF(BOUND(?t), STRENDS(STR(?t), \"7\"), false))", 300, 1, 1),
        ("?s :part ?t FILTER(STRENDS(STR(?t), \"7\") || EXISTS { ?t :r ?s })", 300, 0, 0),
        // The predicates of all triples.
        (
            "?s ?p ?o FILTER(CONTAINS(STR(?p), \"kin\") && ?o != :k0)",
            30,
            1,
            1,
        ),
        ("?s :group ?t FILTER(STRENDS(STR(?t), \"g7\"))", 15, 0, 0),
        // Too many values, and conditions that read more than the value.
        ("?s :name ?n FILTER(STRENDS(?n, \"77\"))", 30, 0, 0),
        ("?s :part ?t ; :year ?y FILTER(?t IN (:t9, IRI(CONCAT(\"http://ex/t\", STR(?y - 1900)))))", 645, 0, 0),
        ("?s :part ?t ; :year ?y FILTER(IF(?y < 1905, ?y > 0, STRENDS(STR(?t), \"7\")))", 675, 0, 0),
        ("?s :part ?t ; :year ?y FILTER(COALESCE(STRENDS(STR(?t), \"t7\"), false) || ?y = 1907)", 120, 0, 0),
        (
            "?s :part ?t ; :year ?y FILTER(STRLEN(STR(?t)) + ?y < 1912)",
            0,
            0,
            0,
        ),
        (
            "?s :part ?t FILTER(RAND() < 2 && RAND() * STRLEN(STR(?t)) >= 0)",
            3000,
            0,
            0,
        ),
        (
            "?s :part ?t FILTER(EXISTS { ?s :part ?t } && ?t != :t1)",
            2940,
            0,
            0,
        ),
    ] {
        let q = format!("SELECT * {{ {q} }}");
        for (g, plain) in [(&g, true), (&changed, false), (&compressed, false)] {
            TRIED.set(0);
            LISTED.set(0);
            let found = check(g, &q).0.len();
            if plain {
                assert_eq!(found, rows, "{q}");
                assert_eq!((TRIED.get(), LISTED.get()), (tried, started), "{q}");
            } else if g.store().is_compressed() || !q.contains(":year") && !q.contains(":kind") {
                assert_eq!((TRIED.get(), LISTED.get()), (0, 0), "{q}");
            }
        }
    }
    // A plan that can stop early tries fewer values.
    for (q, tried, started) in [
        ("?s :kind ?k FILTER(STRENDS(STR(?k), \"1\"))", 1, 1),
        ("?s :kind ?k FILTER(STRENDS(STR(?k), \"0\"))", 1, 0),
        ("?s :part ?t FILTER(STRENDS(STR(?t), \"t7\"))", 0, 0),
        ("?s :half ?t FILTER(STRENDS(STR(?t), \"h7\"))", 1, 1),
        ("?s :more ?t FILTER(STRENDS(STR(?t), \"m7\"))", 0, 0),
    ] {
        TRIED.set(0);
        LISTED.set(0);
        let q = format!("{PREFIX}SELECT ?s {{ {q} }} LIMIT 5");
        assert_eq!(sorted(&g, &q).len(), 5, "{q}");
        assert_eq!((TRIED.get(), LISTED.get()), (tried, started), "{q}");
    }
}

#[test]
fn random_groups_match_with_a_list() {
    let read =
        |name: &str, default: usize| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("LISTS", 3000), read("LISTS_SEED", 0));
    let graphs: Vec<Graph> = (0..16).map(dataset).collect();
    let mut used = 0;
    for seed in start..start + count {
        ALWAYS.set(seed % 3 != 0);
        OPTIMISTIC.set(seed % 3 == 0);
        let mut random = Random::new(seed as u64 + 1);
        let mut list = String::new();
        for i in 0..random.below(5) {
            let term = match random.below(12) {
                0 => "1",
                _ => random.pick(&[":n1", ":n2", ":n3", ":n5", "\"x\"", ":none"]),
            };
            write!(list, "{}{term}", if i > 0 { ", " } else { "" }).unwrap();
        }
        let var = random.pick(&["?a", "?b", "?x", "?y"]);
        let condition = match random.below(2) {
            0 => format!("{var} IN ({list})"),
            _ => random
                .pick(&[
                    "?? != :n1",
                    "ISIRI(??)",
                    "STRENDS(STR(??), \"3\")",
                    "?? > 1",
                    "!(?? = 1)",
                    "REGEX(STR(??), \"[1-4]$\")",
                    "?? + 1 = 2 || ?? = :n2",
                    "COALESCE(?? > 1, true)",
                    "STR(??) = \"none\"",
                ])
                .replace("??", var),
        };
        let q = format!(
            "SELECT * {{ {} {{ {} {} FILTER({condition}) }} }}",
            if random.below(3) == 0 {
                group(&mut random, 0)
            } else {
                String::new()
            },
            match random.below(4) {
                0 => String::new(),
                p => format!("{} :p{p} {var} .", random.pick(&["?a", "?z", ":n2"])),
            },
            group(&mut random, 2),
        );
        // A random subquery can name one variable twice, which is an error.
        if crate::PreparedQuery::parse(&format!("{PREFIX}{q}")).is_err() {
            continue;
        }
        let graph = &graphs[seed % graphs.len()];
        LISTED.set(0);
        let (mut rows, _) = check(graph, &q);
        used += usize::from(LISTED.get() > 0);
        let limit = 1 + random.below(4);
        let few = sorted(graph, &format!("{PREFIX}{q} LIMIT {limit}"));
        assert_eq!(few.len(), limit.min(rows.len()), "{q} LIMIT {limit}");
        for row in &few {
            let at = rows.binary_search(row);
            rows.remove(at.unwrap_or_else(|_| panic!("{row}: {q} LIMIT {limit}")));
        }
    }
    ALWAYS.set(false);
    OPTIMISTIC.set(false);
    println!("{used} of {count} started from a list");
    assert!(used > count / 6);
}
