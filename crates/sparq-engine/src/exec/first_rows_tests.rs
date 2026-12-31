use super::first_rows::LEFT_OUT;
use super::restrict_tests::{dataset, group, Random, PREFIX};
use super::*;
use crate::{PreparedQuery, QueryBudget};

/// The rows without the rewrite pass, which moves some of the parts itself.
fn rows(g: &Graph, q: &str) -> Vec<Vec<Option<Term>>> {
    let parsed = spargebra::SparqlParser::new()
        .parse_query(q)
        .unwrap_or_else(|e| panic!("{e}: {q}"));
    let result = crate::query_prepared(g, &PreparedQuery::from(parsed));
    result.unwrap_or_else(|e| panic!("{e}: {q}")).rows
}

#[test]
fn only_parts_that_add_columns_wait_for_the_first_rows() {
    let mut ttl = PREFIX.to_owned();
    for i in 0..40 {
        // Five numbers, each written in two ways.
        let year = if i % 2 == 0 {
            format!("{}", i % 5)
        } else {
            format!("{}.0", i % 5)
        };
        ttl += &format!(
            ":s{i} :year {year} ; :name \"n{}\" ; :next :s{} .\n",
            i % 4,
            i / 2
        );
        if i % 3 == 0 {
            ttl += &format!(":s{i} :part :t{} , :t9 ; :page {i} .\n", i % 2);
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for (q, left_out) in [
        // Three first solutions, and the others of the same year.
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y LIMIT 3",
            32,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY DESC(?y) LIMIT 9",
            24,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y ?s LIMIT 3",
            37,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y ?s LIMIT 3 OFFSET 4",
            33,
        ),
        (
            "?s :name ?n OPTIONAL { ?s :part ?t } } ORDER BY ?n LIMIT 1",
            30,
        ),
        (
            "?s :next ?n OPTIONAL { ?s :part ?t } } ORDER BY ?n LIMIT 1",
            38,
        ),
        (
            "?s :year ?y BIND(STR(?y) AS ?t) } ORDER BY ?y ?s LIMIT 3",
            37,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } BIND(STR(?t) AS ?u) } ORDER BY ?y ?s LIMIT 3",
            37,
        ),
        (
            "?s :year ?y BIND(?y + 1 AS ?z) OPTIONAL { ?s :part ?t } } ORDER BY ?z ?s LIMIT 3",
            37,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t FILTER(?y > 2) } } ORDER BY ?y ?s LIMIT 3",
            37,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?none ?y ?s LIMIT 3",
            37,
        ),
        // To leave out less than half is not worth it.
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y ?s LIMIT 20",
            20,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y ?s LIMIT 21",
            0,
        ),
        // Numbers that an index has in order.
        (
            "?s :page ?p ; :name ?n OPTIONAL { ?s :next ?m } } ORDER BY ?p LIMIT 2",
            12,
        ),
        // The key comes from an OPTIONAL, or can.
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?t LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } BIND(STR(?t) AS ?u) } ORDER BY ?t LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } BIND(STR(?t) AS ?u) } ORDER BY ?u LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :page ?p } OPTIONAL { ?s :year ?p } } ORDER BY ?p LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :next ?p } OPTIONAL { ?s :year ?p } } ORDER BY ?p LIMIT 1",
            38,
        ),
        // Other keys and operators.
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY STR(?y) LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } FILTER(?y < 9) } ORDER BY ?y LIMIT 3",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } MINUS { ?s :part :t1 } } ORDER BY ?y LIMIT 3",
            0,
        ),
        ("?s :year ?y OPTIONAL { ?s :part ?t } } LIMIT 3", 0),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y LIMIT 0",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y LIMIT 40",
            0,
        ),
        (
            "?s :year ?y OPTIONAL { ?s :part ?t } } ORDER BY ?y OFFSET 3",
            0,
        ),
    ] {
        let q = format!("{PREFIX}SELECT * {{ {q}");
        let cut = q.rfind(" LIMIT").or(q.rfind(" OFFSET")).unwrap();
        let number = |name: &str| {
            let at = q.find(name)? + name.len();
            q[at..].split(' ').next()?.parse::<usize>().ok()
        };
        let mut expected = rows(&g, &q[..cut]);
        expected.drain(..number(" OFFSET ").unwrap_or(0).min(expected.len()));
        expected.truncate(number(" LIMIT ").unwrap_or(usize::MAX));
        LEFT_OUT.set(0);
        assert_eq!(rows(&g, &q), expected, "{q}");
        assert_eq!(LEFT_OUT.get(), left_out, "{q}");
    }
}

/// The two sides of the OPTIONAL are read in another way when the left one is small, and both
/// have many rows with the same value in the shared column.
#[test]
fn pages_fit_together() {
    let mut random = Random::new(3);
    let mut ttl = PREFIX.to_owned();
    for i in 0..3000 {
        ttl += &format!(
            ":t{} :of :s{} ; :next :t{} ; :n {} .\n",
            (i * 7) % 3000,
            random.below(600),
            random.below(3000),
            i % 3
        );
    }
    for i in 0..600 {
        ttl += &format!(":s{i} :year \"{}\" .\n", i % 100);
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for p in [
        "?s :year ?y OPTIONAL { ?t :of ?s ; :next ?u ; :n ?n }",
        "?s :year ?y OPTIONAL { ?u :n ?n . ?t :next ?u ; :of ?s }",
        "?t :next ?v ; :of ?s . ?s :year ?y OPTIONAL { ?u :of ?s ; :n 1 ; :next ?w }",
        "?v :next ?t . ?t :of ?s . ?s :year ?y OPTIONAL { ?w :next ?u . ?u :of ?s ; :n 1 }",
        "?t :n ?n ; :of ?s . ?s :year ?y OPTIONAL { ?w :next ?u . ?u :of ?s ; :n ?n }",
    ] {
        let q = format!("{PREFIX}SELECT * {{ {p} }} ORDER BY ?y");
        let all = rows(&g, &format!("{q} LIMIT 100000"));
        for limit in [1, 7, 40, 100] {
            LEFT_OUT.set(0);
            let page = rows(&g, &format!("{q} LIMIT {limit} OFFSET {limit}"));
            assert!(LEFT_OUT.get() > 0, "{q}");
            assert!(page == all[limit..2 * limit], "{limit}: {q}");
        }
    }
}

#[test]
fn exact_or_canonical_answers_keep_the_ordinary_plan() {
    let g = dataset(1);
    let q =
        format!("{PREFIX}SELECT * {{ ?a :p1 ?x OPTIONAL {{ ?a :p2 ?y }} }} ORDER BY ?x ?a LIMIT 2");
    let run = |budget: QueryBudget| {
        LEFT_OUT.set(0);
        crate::query_with_budget(&g, &q, &budget).unwrap();
        LEFT_OUT.get()
    };
    assert!(run(QueryBudget::unlimited()) > 0);
    let (strict_numeric_capacity, canonical_answers) = (true, true);
    for budget in [
        QueryBudget {
            strict_numeric_capacity,
            ..QueryBudget::unlimited()
        },
        QueryBudget {
            canonical_answers,
            ..QueryBudget::unlimited()
        },
    ] {
        assert_eq!(run(budget), 0);
    }
}

/// The same for terms that are equal in `ORDER BY`.
fn value(term: &Option<Term>) -> String {
    format!("{term:?}")
        .replace("1.0", "1")
        .replace("decimal", "integer")
}

#[test]
fn random_first_rows_are_those_of_the_complete_result() {
    let read =
        |name: &str, default: usize| std::env::var(name).map_or(default, |n| n.parse().unwrap());
    let (count, start) = (read("FIRST", 1000), read("FIRST_SEED", 0));
    let graphs: Vec<Graph> = (0..16).map(dataset).collect();
    let (mut used, mut same, mut total) = (0, 0, 0);
    for seed in start..start + count {
        let mut random = Random::new(seed as u64 + 77);
        let mut p = format!("?a :p{} ?x . ", random.below(4));
        if random.below(2) == 0 {
            p += &group(&mut random, 1);
        }
        for i in 0..=random.below(3) {
            let v = random.pick(&["?a", "?b", "?x", "?y"]);
            p += &match random.below(4) {
                0 => format!("BIND(STR({v}) AS ?s{i}) "),
                1 => format!("BIND(IF({v} = :n1, 1, {v}) AS ?s{i}) "),
                2 => format!(
                    "OPTIONAL {{ {} FILTER({v} != :n2) }} ",
                    group(&mut random, 1)
                ),
                _ => format!("OPTIONAL {{ {} }} ", group(&mut random, 1)),
            };
        }
        let mut keys = Vec::new();
        for _ in 0..=random.below(2) {
            let v = random.pick(&["?a", "?x", "?x", "?a", "?b", "?y", "?s0", "?none"]);
            keys.push((random.below(2) == 0, v));
        }
        let order: String = keys
            .iter()
            .map(|(desc, v)| {
                if *desc {
                    format!(" DESC({v})")
                } else {
                    format!(" {v}")
                }
            })
            .collect();
        let columns: Vec<&str> = keys.iter().map(|(_, v)| *v).collect();
        let mut q = format!(
            "{PREFIX}SELECT {} ?a ?b ?x ?y ?z ?w ?s0 ?s1 ?s2 {{ {p} }} ORDER BY{order}",
            columns
                .iter()
                .enumerate()
                .map(|(i, v)| format!("({v} AS ?k{i}) "))
                .collect::<String>()
        );
        if spargebra::SparqlParser::new().parse_query(&q).is_err() {
            continue;
        }
        let g = &graphs[seed % graphs.len()];
        let full = rows(g, &q);
        let (offset, limit) = (random.below(4), 1 + random.below(8));
        let whole = format!("{q} LIMIT 100000");
        q += &format!(" LIMIT {limit} OFFSET {offset}");
        LEFT_OUT.set(0);
        let found = rows(g, &q);
        used += usize::from(LEFT_OUT.get() > 0);
        total += 1;
        // Another number of first rows gives the same page.
        let all = rows(g, &whole);
        assert!(all.iter().skip(offset).take(limit).eq(&found), "{q}");
        let expected: Vec<_> = full.iter().skip(offset).take(limit).cloned().collect();
        assert_eq!(found.len(), expected.len(), "{q}");
        if found == expected {
            same += 1;
            continue;
        }
        // Solutions that tie can come in another order.
        let mut left = full.clone();
        for (row, expected) in found.iter().zip(&expected) {
            for (key, expected) in row.iter().zip(expected).take(keys.len()) {
                assert_eq!(value(key), value(expected), "{q}");
            }
            let at = left.iter().position(|r| r == row);
            left.swap_remove(at.unwrap_or_else(|| panic!("{row:?}: {q}")));
        }
    }
    println!("{used} of {total} left solutions out, {same} with the same order");
    assert!(used > total / 4);
}
