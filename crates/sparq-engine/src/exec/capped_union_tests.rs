use super::capped_union::{without, ENOUGH, SHORT};
use super::restrict_tests::{Random, PREFIX};
use super::*;
use std::fmt::Write;

/// 40 nodes. A few of them have many triples.
fn hubs(seed: usize) -> Graph {
    let mut random = Random::new(seed as u64 + 77);
    let mut ttl = PREFIX.to_owned();
    for _ in 0..60 + 120 * (seed % 3) {
        let mut node = || match random.below(3) {
            0 => random.below(3),
            _ => random.below(40),
        };
        let (s, o) = (node(), node());
        match random.below(5) {
            0 => writeln!(ttl, ":n{s} :value {} .", o % 9),
            p => writeln!(ttl, ":n{s} :p{} :n{o} .", p % 3),
        }
        .unwrap();
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    if seed % 4 == 3 {
        graph.into_compressed()
    } else {
        graph
    }
}

/// A group of triple patterns, sometimes with a FILTER.
fn chain(random: &mut Random, patterns: usize) -> String {
    let mut text = String::new();
    for _ in 0..patterns {
        let subject = random.pick(&["?a", "?a", "?b", "?c", "?d", ":n0", ":n1"]);
        let object = random.pick(&["?a", "?b", "?b", "?c", "?d", ":n2", ":n5"]);
        let predicate = random.pick(&[":p0", ":p1", ":p2", ":p1", "?p"]);
        if random.below(5) == 0 {
            write!(text, "{subject} :value ?{} . ", random.pick(&["n", "m"])).unwrap();
        } else {
            write!(text, "{subject} {predicate} {object} . ").unwrap();
        }
    }
    if random.below(3) == 0 {
        text.push_str(random.pick(&[
            "FILTER(?a != ?b) ",
            "FILTER(?a = ?c || ?b = :n0) ",
            "FILTER(?n + 1 > 5) ",
            "FILTER(?n > 7) ",
            "FILTER(?b != :n1 && ?d != ?a) ",
            "FILTER(STR(?c) > \"http://ex/n2\") ",
        ]));
    }
    text
}

fn union(random: &mut Random) -> String {
    let arms: Vec<_> = (0..2 + random.below(5) / 4)
        .map(|_| {
            let patterns = 1 + random.below(3);
            format!("{{ {}}}", chain(random, patterns))
        })
        .collect();
    arms.join(" UNION ")
}

fn read(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |n| n.parse().unwrap())
}

/// The rows, sorted, with their columns in the order of the names.
fn in_order(result: &crate::QueryResult) -> Vec<String> {
    let mut names: Vec<usize> = (0..result.vars.len()).collect();
    names.sort_by_key(|&c| result.vars[c].as_str().to_owned());
    let row =
        |r: &Vec<Option<Term>>| format!("{:?}", names.iter().map(|&c| &r[c]).collect::<Vec<_>>());
    let mut rows: Vec<String> = result.rows.iter().map(row).collect();
    rows.sort();
    rows
}

/// A slice has as many solutions as it should, and each is one of the whole answer.
#[test]
fn random_limits_over_unions_are_parts_of_the_whole_answer() {
    let (count, start) = (read("LIMITS", 2000), read("LIMITS_SEED", 0));
    let graphs: Vec<Graph> = (0..12).map(hubs).collect();
    ENOUGH.set(0);
    SHORT.set(0);
    let mut some = 0;
    for seed in start..start + count {
        let mut random = Random::new(seed as u64 + 1);
        let mut parts = vec![union(&mut random)];
        if random.below(8) != 0 {
            let patterns = 1 + random.below(3);
            parts.push(chain(&mut random, patterns));
        }
        if random.below(5) == 0 {
            parts.push(union(&mut random));
        }
        let first = random.below(parts.len());
        parts.rotate_left(first);
        if random.below(4) == 0 {
            parts.push("FILTER(?a != ?b && ?c != :n3)".into());
        }
        let group = parts.join(" ");
        let graph = &graphs[seed % graphs.len()];
        // A product of unrelated patterns can be too large to list.
        let budget = crate::QueryBudget {
            max_rows: Some(4_000),
            ..crate::QueryBudget::unlimited()
        };
        let q = format!("{PREFIX}SELECT * {{ {group} }}");
        if crate::query_with_budget(graph, &q, &budget).is_err() {
            continue;
        }
        let mut rows = in_order(&crate::query(graph, &q).unwrap());
        some += usize::from(!rows.is_empty());
        let ask = format!("{PREFIX}ASK {{ {group} }}");
        assert_eq!(crate::ask(graph, &ask).unwrap(), !rows.is_empty(), "{ask}");
        let limit = random.below(4) * random.below(20) + random.below(3);
        let sliced = format!("{q} LIMIT {limit}");
        // The server sets a deadline. A join then keeps no scans for later.
        let few = if seed % 2 == 0 {
            in_order(&crate::query(graph, &sliced).unwrap())
        } else {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            let budget = crate::QueryBudget {
                deadline: Some(deadline),
                ..crate::QueryBudget::unlimited()
            };
            in_order(&crate::query_with_budget(graph, &sliced, &budget).unwrap())
        };
        assert_eq!(few.len(), limit.min(rows.len()), "{sliced}");
        for row in &few {
            let at = rows.binary_search(row);
            rows.remove(at.unwrap_or_else(|_| panic!("{row}: {sliced}")));
        }
    }
    let (enough, short) = (ENOUGH.get(), SHORT.get());
    println!("{some} with solutions, first rows {enough} times enough, {short} not");
    assert!(some * 4 > count && enough * 4 > count && short * 10 > count);
}

/// The first solutions do not depend on how many are wanted.
#[test]
fn pages_of_a_join_fit_together() {
    let count = read("LIMITS", 2000) / 4;
    let graphs: Vec<Graph> = (0..12).map(hubs).collect();
    let mut long = 0;
    for seed in 0..count {
        let mut random = Random::new(seed as u64 + 5);
        let patterns = 2 + random.below(3);
        let q = format!("{PREFIX}SELECT * {{ {} }}", chain(&mut random, patterns));
        let graph = &graphs[seed % graphs.len()];
        let page = |slice: String| {
            let result = crate::query(graph, &format!("{q} {slice}")).unwrap();
            let rows = result.rows.iter().map(|r| format!("{r:?}"));
            rows.collect::<Vec<_>>()
        };
        let all = page("LIMIT 600".into());
        long += usize::from(all.len() == 600);
        for (offset, limit) in [(0, 1), (0, 10), (10, 10), (20, 100), (120, 400)] {
            let part = page(format!("LIMIT {limit} OFFSET {offset}"));
            let end = all.len().min(offset + limit);
            assert_eq!(part, all[offset.min(end)..end], "{q} {offset} {limit}");
        }
    }
    assert!(long * 20 > count, "{long}");
}

/// 300 groups with 30 members each. Members know the ones of the next group.
fn groups() -> Graph {
    let mut ttl = PREFIX.to_owned();
    for i in 0..9_000 {
        let (group, next) = (i / 30, (i / 30 + 1) % 300);
        writeln!(
            ttl,
            ":m{i} :in :g{group} ; :knows :g{next} ; :likes :g{next} ; :id {i} ."
        )
        .unwrap();
    }
    ttl.push_str(":start :name \"start\" ; :in :g7 . :m1 :says <<( :m2 :knows :g0 )>> .");
    Graph::load_str(&ttl, "turtle").unwrap()
}

fn rows_with(g: &Graph, q: &str, max_rows: usize) -> Result<usize, String> {
    let budget = crate::QueryBudget {
        max_rows: Some(max_rows),
        ..crate::QueryBudget::unlimited()
    };
    Ok(
        crate::query_with_budget(g, &format!("{PREFIX}{q}"), &budget)?
            .rows
            .len(),
    )
}

/// Every step has 30 matches for each row, so the whole answers have millions of rows.
#[test]
fn a_limit_follows_few_rows_through_a_join() {
    let g = groups();
    let start = "?s :name \"start\" ; :in ?g .";
    let chain = "?a :in ?g ; :knows ?h . ?b :in ?h ; :knows ?i . ?c :in ?i ; :id ?n .";
    let other = "?a :in ?g ; :id ?n .";
    for body in [
        format!("{start} {chain}"),
        chain.into(),
        format!("{chain} FILTER(?n >= 70)"),
        format!("{start} {{ {chain} }} UNION {{ {other} }}"),
        format!("{start} {{ {other} }} UNION {{ {chain} }}"),
        format!("{{ {chain} }} UNION {{ {other} }} {start}"),
        format!("{start} {{ {chain} }} UNION {{ {other} }} FILTER(?n != 3)"),
        format!("{start} {{ ?s :none ?x }} UNION {{ {chain} }}"),
        // The arms have different variables in common with the rest.
        format!("{chain} {{ ?c :in ?x }} UNION {{ ?a :knows ?x }}"),
    ] {
        let q = format!("SELECT * {{ {body} }} LIMIT 5");
        assert_eq!(rows_with(&g, &q, 1_100), Ok(5), "{q}");
        let whole = format!("SELECT * {{ {body} }}");
        assert!(rows_with(&g, &whole, 1_100).is_err(), "{whole}");
        assert!(crate::ask(&g, &format!("{PREFIX}ASK {{ {body} }}")).unwrap());
    }
}

/// If a few rows are not enough, the rows that waited go on, each one once and together.
#[test]
fn rows_that_waited_are_joined_once() {
    let g = groups();
    // The join over ?a and ?h scans its pattern, so the second run through the chain is
    // the last. Rows wait for two steps then.
    let body = "?s :name \"start\" ; :in ?g . ?a :in ?g ; :knows ?h ; :likes ?h .
                ?b :in ?h ; :knows ?i ; :likes ?i . ?c :in ?i ; :id ?n .";
    for (filter, rows) in [
        ("", 27_000),
        ("FILTER(STR(?n) = \"275\")", 900),
        (
            "FILTER(STR(?n) > \"275\" && STR(?a) != \"http://ex/m211\")",
            20_880,
        ),
        ("FILTER(STR(?n) = \"1\")", 0),
    ] {
        let q = format!("{PREFIX}SELECT * {{ {body} {filter} }} LIMIT 30000");
        let (result, steps) = capped_rhs_tests::trace(|| crate::query(&g, &q).unwrap());
        let mut found = in_order(&result);
        found.dedup();
        assert_eq!((result.rows.len(), found.len()), (rows, rows), "{q}");
        assert!(steps.len() <= 16, "{q}: {steps:?}");
    }
}

/// Alternatives without solutions are left after a few thousand rows.
#[test]
fn first_rows_give_up_early() {
    let g = groups();
    let arm = "{ ?a :knows ?h . ?b :in ?h ; :knows ?i . ?c :in ?i ; :id ?n }";
    let q = format!(
        "{PREFIX}SELECT * {{ ?a :in ?g {{ ?a :none ?n }} UNION {arm} FILTER(STR(?n) = \"x\") }} LIMIT 5"
    );
    let budget = crate::QueryBudget {
        max_rows: Some(40_000),
        ..crate::QueryBudget::unlimited()
    };
    SHORT.set(0);
    let (all, steps) = capped_rhs_tests::trace(|| crate::query_with_budget(&g, &q, &budget));
    assert_eq!(SHORT.get(), 1);
    assert!(steps.len() <= 24, "{steps:?}");
    // The rest of the query needs more rows than that.
    assert!(all.is_err());
}

/// What the first rows are not used for, and what they can not decide.
#[test]
fn other_patterns_are_evaluated_as_before() {
    let g = groups();
    let arms = "{ ?a :id ?n } UNION { ?a :knows ?n }";
    let many = ["{ ?a :id ?n }"; 9].join(" UNION ");
    let eight = ["{ ?a :id ?n }"; 8].join(" UNION ");
    for (q, rows, enough, short) in [
        (format!("?a :in ?g {arms} }} LIMIT 5"), 5, 1, 0),
        (format!("?a :in ?g {arms} }} LIMIT 8192"), 8192, 0, 1),
        (format!("?a :in ?g {arms} }} LIMIT 8193"), 8193, 0, 0),
        (format!("?a :in ?g {eight} }} LIMIT 5"), 5, 1, 0),
        (format!("?a :in ?g {many} }} LIMIT 5"), 5, 0, 0),
        // One of the last members. Then a prefix without the FILTER is tried.
        (
            format!("?a :in ?g {arms} FILTER(STR(?n) = \"8990\") }} LIMIT 5"),
            1,
            1,
            1,
        ),
        (
            format!("?a :in :g7 {arms} FILTER(STR(?n) = \"217\") }} LIMIT 5"),
            1,
            1,
            0,
        ),
        // No shared variable.
        (format!("?x :name ?y {arms} }} LIMIT 5"), 5, 0, 1),
        (
            "?a :in ?g { ?a :id ?n } UNION { ?a :knows+ ?n } } LIMIT 5".into(),
            5,
            0,
            0,
        ),
        (
            "?a :in ?g { ?a :id ?n } UNION { ?a :knows ?n OPTIONAL { ?a :id ?x } } } LIMIT 5"
                .into(),
            5,
            0,
            0,
        ),
        // The variable ?g is not in scope there, so the test fails for every row.
        (
            "?a :in ?g { ?a :id ?n FILTER(?g != :g0) } UNION { ?a :none ?n } } LIMIT 5".into(),
            0,
            0,
            0,
        ),
        // The parts of a triple term are compared after the join.
        (
            "?a :in ?g { ?a :none ?n } UNION { ?a :says <<( ?m :in ?n )>> } } LIMIT 5".into(),
            0,
            0,
            0,
        ),
        // A cycle has its own plan.
        (
            "?a :in ?g { ?a :knows ?h . ?b :in ?h ; :knows ?g } UNION { ?a :none ?n } } LIMIT 5"
                .into(),
            0,
            0,
            0,
        ),
        (format!("?a :in ?g {arms} }} ORDER BY ?n LIMIT 5"), 5, 0, 0),
        (
            format!("?a :in ?g {arms} }} GROUP BY ?a LIMIT 5").replace("SELECT *", "SELECT ?a"),
            5,
            0,
            0,
        ),
    ] {
        let select = if q.contains("GROUP BY") {
            "SELECT ?a"
        } else {
            "SELECT *"
        };
        let q = format!("{PREFIX}{select} {{ {q}");
        ENOUGH.set(0);
        SHORT.set(0);
        assert_eq!(crate::query(&g, &q).unwrap().rows.len(), rows, "{q}");
        assert_eq!((ENOUGH.get(), SHORT.get()), (enough, short), "{q}");
        assert_eq!(
            without(|| crate::query(&g, &q)).unwrap().rows.len(),
            rows,
            "{q}"
        );
    }
}

/// A limit on numbers can fail on a solution after the first ones.
#[test]
fn a_strict_evaluation_does_not_stop_in_a_block() {
    let g = groups();
    let q = format!(
        "{PREFIX}SELECT (?n + 1 AS ?x) {{ ?a :in ?g {{ ?a :id ?n }} UNION {{ ?a :none ?n }} }} LIMIT 5"
    );
    for (strict, enough) in [(false, 1), (true, 0)] {
        ENOUGH.set(0);
        let budget = crate::QueryBudget {
            strict_numeric_capacity: strict,
            ..crate::QueryBudget::unlimited()
        };
        let rows = crate::query_with_budget(&g, &q, &budget).unwrap().rows;
        assert_eq!((rows.len(), ENOUGH.get()), (5, enough));
    }
}
