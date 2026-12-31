//! Filters of a group move below its OPTIONAL, UNION, MINUS and BIND, and the
//! solutions stay the same.
#![cfg(feature = "algebra-rewrite")]

use spargebra::algebra::{Expression, GraphPattern as G};
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::rewrite::rewrite_query_ref;
use sparq_engine::{
    query, query_prepared, query_prepared_with_budget_detailed, PreparedQuery, QueryBudget,
    QueryResult,
};

const PREFIX: &str = "PREFIX : <http://e/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn parse(body: &str) -> Query {
    let text = format!("{PREFIX}SELECT * WHERE {{ {body} }}");
    SparqlParser::new()
        .with_custom_aggregate_function(oxrdf::NamedNode::new_unchecked("http://e/sum"))
        .parse_query(&text)
        .unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// The operators of a query, with the variables of each condition.
fn outline(p: &G) -> String {
    fn conditions(e: &Expression, out: &mut Vec<String>) {
        if let Expression::And(a, b) = e {
            conditions(a, out);
            conditions(b, out);
        } else {
            let text = e.to_string();
            let names = text
                .split('?')
                .skip(1)
                .filter_map(|s| s.split(|c: char| !c.is_alphanumeric()).next());
            let mut names: Vec<_> = names.collect();
            names.sort_unstable();
            names.dedup();
            out.push(names.concat());
        }
    }
    let pair = |a: &G, name: &str, b: &G| format!("({} {name} {})", outline(a), outline(b));
    match p {
        G::Project { inner, .. } => outline(inner),
        G::Bgp { patterns } => patterns.len().to_string(),
        G::Path { .. } => "path".to_owned(),
        G::Values { .. } => "values".to_owned(),
        G::Join { left, right } => pair(left, "and", right),
        G::LeftJoin { left, right, .. } => pair(left, "opt", right),
        G::Union { left, right } => pair(left, "or", right),
        G::Minus { left, right } => pair(left, "minus", right),
        G::Extend { inner, .. } => format!("bind({})", outline(inner)),
        G::Graph { inner, .. } => format!("graph({})", outline(inner)),
        G::Distinct { inner } => format!("distinct({})", outline(inner)),
        G::Group { inner, .. } => format!("group({})", outline(inner)),
        G::Filter { inner, expr } => {
            let mut found = Vec::new();
            conditions(expr, &mut found);
            format!("[{}]{}", found.join(","), outline(inner))
        }
        _ => format!("{p:?}"),
    }
}

fn select(q: &Query) -> &G {
    match q {
        Query::Select { pattern, .. } => pattern,
        _ => unreachable!(),
    }
}

#[test]
fn conditions_move_below_the_operators_that_keep_their_values() {
    for (body, expected) in [
        // Certain on the left, or missing on the right.
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(?b > 1)",
            "([b]1 opt 1)",
        ),
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(?a = ?b)",
            "([ab]1 opt 1)",
        ),
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?d } FILTER(?b > 1)",
            "(([b]1 opt 1) opt 1)",
        ),
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?d } FILTER(BOUND(?c) || ?b = 1)",
            "([bc](1 opt 1) opt 1)",
        ),
        // Next to its OPTIONAL, this filter becomes a MINUS.
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } OPTIONAL { ?a :r ?d } FILTER(!BOUND(?c))",
            "((1 minus 1) opt 1)",
        ),
        // A variable that the OPTIONAL itself cannot bind.
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(COALESCE(?z, ?b) > 1)",
            "([bz]1 opt 1)",
        ),
        // Each condition on its own.
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(?b > 1 && COALESCE(?c, 1) > 1) FILTER(?a != :x)",
            "[c]([b,a]1 opt 1)",
        ),
        (
            "{ ?a :p ?b } UNION { ?a :q ?b } FILTER(?b > 1)",
            "([b]1 or [b]1)",
        ),
        (
            "{ ?a :p ?b } UNION { ?a :q ?c } FILTER(?b > 1)",
            "([b]1 or [b]1)",
        ),
        ("?a :p ?b BIND(?b + 1 AS ?c) FILTER(?b > 1)", "bind([b]1)"),
        (
            "?a :p ?b BIND(?b + 1 AS ?c) FILTER(?b > 1 && ?c > 1)",
            "[c]bind([b]1)",
        ),
        (
            "?a :p ?b MINUS { ?a :q ?c } FILTER(?b = 1)",
            "([b]1 minus 1)",
        ),
        (
            "?a :p ?b MINUS { ?a :q ?c } FILTER(2 = ?b || ?b IN (1, :x) || SAMETERM(?a, :y))",
            "([ab]1 minus 1)",
        ),
        // A constant IRI still becomes part of its group.
        (
            "?a :p* ?b . ?a ?c ?d . FILTER(?c = :q && ?d > 1)",
            "bind([d](path and 1))",
        ),
        (
            "?a ?c ?d OPTIONAL { ?a :p ?b } FILTER(?c = :q && ?d > 1)",
            "(bind([d]1) opt 1)",
        ),
        // Calls that cannot fail the query.
        (
            "?a :p ?b BIND(NOW() - ?b AS ?c) FILTER(?b > 1)",
            "bind([b]1)",
        ),
        (
            "?a :p ?b BIND(xsd:integer(?b) AS ?c) FILTER(xsd:double(?b) > 1)",
            "bind([b]1)",
        ),
        (
            "?a :p ?b OPTIONAL { ?a :q ?c } FILTER NOT EXISTS { ?z :r 1 } FILTER(?b > 1)",
            "[z]([b]1 opt 1)",
        ),
        // Through several operators.
        (
            "?a :p ?b { ?a :q ?c } UNION { ?a :r ?c } BIND(1 AS ?d) FILTER(?b = 1)",
            "bind(([b]1 and (1 or 1)))",
        ),
        // Both sides of a join.
        (
            "{ ?a :p ?b OPTIONAL { ?a :q ?c } } { ?a :r ?b OPTIONAL { ?a :q ?d } } FILTER(?b = 1)",
            "(([b]1 opt 1) and ([b]1 opt 1))",
        ),
        (
            "?a :p ?b { SELECT DISTINCT ?a { ?a :q ?c OPTIONAL { ?a :r ?d } } } FILTER(?a = \"x\")",
            "([a]1 and distinct([a]1))",
        ),
        // Subqueries.
        (
            "{ SELECT ?a ?b { ?a :p ?b } } FILTER(STR(?b) > \"1\")",
            "[b]1",
        ),
        (
            "{ SELECT DISTINCT ?b { ?a :p ?b } } FILTER(?b = 1)",
            "distinct([b]1)",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b } FILTER(1 = ?b)",
            "bind(group([b]1))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(?b = 1 && ?n > 2) }",
            "bind([n]group([b]1))",
        ),
        // Down to the triple pattern that an index can answer.
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b OPTIONAL { ?a :q ?c } } GROUP BY ?b HAVING(?b = 1) }",
            "bind(group(([b]1 opt 1)))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b MINUS { ?a :q ?c } } GROUP BY ?b HAVING(?b = 1) }",
            "bind(group(([b]1 minus 1)))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b FILTER(?a != :x) } GROUP BY ?b HAVING(?b = 1) }",
            "bind(group([b][a]1))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { SELECT DISTINCT ?a ?b { ?a :p ?b . ?a :q ?c } } GROUP BY ?b HAVING(?b = 1) }",
            "bind(group(distinct([b]2)))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { { ?a :p ?b } VALUES ?c { 1 2 } } GROUP BY ?b HAVING(?b = 1) }",
            "bind(group(([b]1 and values)))",
        ),
        // Only as far as the subquery's own columns.
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b } FILTER(?n > ?b)",
            "[bn]bind(group(1))",
        ),
        (
            "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b } FILTER(STR(?b) > \"1\")",
            "bind([b]group(1))",
        ),
        // The filter of an inner group.
        (
            "?a :p ?b OPTIONAL { { ?a :q ?c OPTIONAL { ?c :r ?d } FILTER(?c > 1) } }",
            "(1 opt (0 and ([c]1 opt 1)))",
        ),
    ] {
        let raw = parse(body);
        let expected_raw = outline(select(&raw));
        let new = rewrite_query_ref(&raw);
        let new = new.map_or(expected_raw, |q| outline(select(&q)));
        assert_eq!(new, expected, "{body}");
    }
}

#[test]
fn conditions_stay_where_an_operator_can_change_their_values() {
    for body in [
        // The OPTIONAL can bind the variable.
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(COALESCE(?c, 1) > 1)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(?b = 1 || ?b > ?c)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(!BOUND(?c) || ?b = 1)",
        // Bound on the left only sometimes, and bound again on the right.
        "OPTIONAL { ?a :p ?b } OPTIONAL { ?a :q ?b } FILTER(?b > 1)",
        "VALUES ?b { 1 UNDEF } OPTIONAL { ?a :q ?b } FILTER(?b > 1)",
        // The variable of the BIND.
        "?a :p ?b BIND(?b + 1 AS ?c) FILTER(?c > ?b)",
        // Neither side of the join has every variable.
        "{ ?a :p ?b OPTIONAL { ?a :q ?c } } { ?a :r ?d OPTIONAL { ?a :q ?e } } FILTER(?b = 1 || ?d = 1)",
        // These can fail the query, or give another answer each time.
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER EXISTS { ?a :r ?b }",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(!EXISTS { ?a :r ?b } || ?b = 1)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(RAND() < 0.5)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(:f(?b))",
        // Fewer solutions would hide the failure of these calls.
        "?a :p ?b BIND(:f(?b) AS ?c) FILTER(?b > 1)",
        "?a :p ?b OPTIONAL { SERVICE :s { ?a :q ?c } } FILTER(?b > 1)",
        "?a :p ?b OPTIONAL { ?a :q ?c FILTER(:f(?c)) } FILTER(?b > 1)",
        "?a :p ?b OPTIONAL { SELECT ?a (:sum(?c) AS ?d) { ?a :q ?c } GROUP BY ?a } FILTER(?b > 1)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER(:f(?c) && ?b > 1)",
        "?a :p ?b OPTIONAL { ?a :q ?c } FILTER EXISTS { SERVICE :s { ?a :q ?c } } FILTER(?b > 1)",
        // A MINUS or a join can drop most solutions, and these conditions may not.
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b > 1)",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b != 1)",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b = ?a)",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b = 1 || ?b > 7)",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b IN (1, ?a))",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(STR(?b) IN (\"x\"))",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(STR(?b) = \"x\")",
        "?a :p ?b MINUS { ?a :q ?c } FILTER(?b IN (1, 2, 3, 4, 5, 6, 7, 8) || ?b IN (1, 2, 3, 4, 5, 6, 7, 8, 9))",
        "{ ?a :p ?b OPTIONAL { ?a :q ?c } } { ?a :r ?d } FILTER(?b > 1)",
        // One group of patterns and paths: the evaluator places its filters.
        "?a :p* ?b . ?a :q ?c FILTER(?c = 1)",
        "?a :p* ?b . ?b :q? ?c FILTER(?b = :x || ?b = :y)",
        "?a :p ?b . ?a :q ?c FILTER(?b = 1)",
        "{ ?a :p ?b FILTER(?b < 9) } { ?a :q ?c } FILTER(?b = 1)",
        // Other operators.
        "GRAPH ?g { ?a :p ?b OPTIONAL { ?a :q ?c } } FILTER(?b > 1)",
        "{ SELECT (COUNT(*) AS ?n) { ?a :p ?b } } FILTER(COALESCE(?b, 1) = 1)",
        // Another variable of the same name.
        "{ SELECT ?a { ?a :p ?b } } FILTER(COALESCE(?b, 1) = 1)",
        // Below these, the condition would look at more rows.
        "{ SELECT DISTINCT ?b { ?a :p ?b } } FILTER(REGEX(?b, \"x\"))",
        "{ SELECT DISTINCT ?b { ?a :p ?b } } FILTER(?b > 1)",
        "{ SELECT DISTINCT ?b { ?a :p ?b } } FILTER(?b IN (1, 2))",
        "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(?b > 1) }",
        "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(?b = 1 || ?b = 2) }",
        "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(STR(?b) > \"1\") }",
        "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(COUNT(*) > 1) }",
        "{ SELECT ?b (COUNT(*) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(COUNT(*) > ?b) }",
        // No index finds these.
        "{ SELECT ?c (COUNT(*) AS ?n) { { ?a :p ?b } VALUES ?c { 1 2 } } GROUP BY ?c HAVING(?c = 1) }",
        "{ SELECT ?c (COUNT(*) AS ?n) { ?a :p ?b BIND(?b + 1 AS ?c) } GROUP BY ?c HAVING(?c = 1) }",
        "{ SELECT ?b (COUNT(*) AS ?n) { { ?a :p ?b } UNION { VALUES ?b { 1 2 } } } GROUP BY ?b HAVING(?b = 1) }",
        "{ SELECT DISTINCT ?b { GRAPH ?g { ?a :p ?b } } } FILTER(?b = 1)",
        "{ SELECT ?b { ?a :p ?b } LIMIT 3 } FILTER(?b > 1)",
    ] {
        let raw = parse(body);
        if let Some(new) = rewrite_query_ref(&raw) {
            assert_eq!(outline(select(&new)), outline(select(&raw)), "{body}");
        }
    }
}

/// Solutions as sorted lines, with an empty place for an unbound variable.
fn rows(r: &QueryResult) -> Vec<String> {
    let mut names: Vec<_> = r.vars.iter().map(|v| v.as_str()).enumerate().collect();
    names.sort_by_key(|(_, name)| *name);
    let mut rows: Vec<String> = r
        .rows
        .iter()
        .map(|row| {
            names
                .iter()
                .map(|(i, name)| match &row[*i] {
                    Some(t) => format!("{name}={t} "),
                    None => String::new(),
                })
                .collect()
        })
        .collect();
    rows.sort_unstable();
    rows
}

/// A graph whose predicates share subjects and values, with values of many types.
fn small_graph() -> Graph {
    let mut text = PREFIX.to_owned();
    let values = [
        "1",
        "2",
        "3",
        "1.0",
        "2e0",
        "\"01\"^^xsd:integer",
        "\"x\"",
        "\"x\"@en",
        "\"zz\"^^xsd:integer",
        ":s1",
        ":s2",
        "_:b",
        "true",
        "\"NaN\"^^xsd:double",
        "\"2020-01-01\"^^xsd:date",
    ];
    for (i, value) in values.iter().chain(&values).chain(&values[..7]).enumerate() {
        let (s, p) = (i * 7 % 11, ["p", "q", "r", "p", "q"][i * 3 % 5]);
        text.push_str(&format!(":s{s} :{p} {value} . :s{} :r :s{s} . ", i % 5));
    }
    Graph::load_str(&text, "turtle").unwrap()
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    fn pick(&mut self, of: &[&str]) -> String {
        of[self.below(of.len() as u64) as usize].to_owned()
    }

    fn variable(&mut self) -> String {
        self.pick(&["?a", "?b", "?c", "?d"])
    }

    fn condition(&mut self, depth: u32) -> String {
        let (v, w) = (self.variable(), self.variable());
        let value = self.pick(&["1", "2", "1.5", "\"x\"", ":s1", ":s2", "\"x\"@en", "true"]);
        let compare = self.pick(&["=", "=", "=", "!=", "<", ">", "<=", ">="]);
        match self.below(if depth > 0 { 15 } else { 11 }) {
            0..=3 => format!("{v} {compare} {value}"),
            4 | 5 => format!("{v} {compare} {w}"),
            6 => format!("BOUND({v})"),
            7 => format!("!BOUND({v})"),
            8 => format!("isIRI({v})"),
            9 => format!("{v} IN (1, {value}, {})", self.pick(&[&w, ":s0", "3"])),
            10 => format!("STR({v}) > \"1\""),
            11 => format!("!({})", self.condition(depth - 1)),
            12 => format!(
                "({} || {})",
                self.condition(depth - 1),
                self.condition(depth - 1)
            ),
            13 => format!(
                "({} && {})",
                self.condition(depth - 1),
                self.condition(depth - 1)
            ),
            _ => format!(
                "COALESCE({}, {})",
                self.condition(depth - 1),
                self.condition(depth - 1)
            ),
        }
    }

    /// The elements of a group. Each BIND has a new variable, as SPARQL asks.
    fn group(&mut self, depth: u32, binds: &mut u32) -> String {
        let mut text = String::new();
        for i in 0..=self.below(3) {
            let choice = if i == 0 && self.below(4) > 0 {
                0
            } else {
                self.below(12)
            };
            text += &match choice {
                0..=2 => {
                    let p = self.pick(&[":p", ":q", ":r", ":p", ":p?", "(:r|:q)", ":r/:p"]);
                    format!("{} {p} {} . ", self.variable(), self.variable())
                }
                _ if depth == 0 => format!("FILTER({}) ", self.condition(1)),
                3 | 4 => format!("OPTIONAL {{ {} }} ", self.group(depth - 1, binds)),
                5 => format!("MINUS {{ {} }} ", self.group(depth - 1, binds)),
                6 => {
                    let (a, b) = (self.group(depth - 1, binds), self.group(depth - 1, binds));
                    format!("{{ {a} }} UNION {{ {b} }} ")
                }
                7 => format!("{{ {} }} ", self.group(depth - 1, binds)),
                8 => {
                    *binds += 1;
                    let of = self.pick(&["?a + 1", "?b", "STR(?c)", "?d = ?a", "1"]);
                    format!("BIND({of} AS ?n{binds}) FILTER(?n{binds} != 2) ")
                }
                9 => format!(
                    "VALUES (?b ?c) {{ (1 UNDEF) (UNDEF {}) (:s1 2) }} ",
                    self.pick(&["1", ":s2"])
                ),
                _ => format!("FILTER({}) ", self.condition(2)),
            };
        }
        text
    }
}

#[test]
fn moved_conditions_keep_the_solutions() {
    let g = small_graph();
    let setting = |name, default| std::env::var(name).map_or(default, |v| v.parse().unwrap());
    let mut random = Random(setting("EARLY_SEED", 0x5EED));
    let (mut moved, mut with_rows) = (0, 0);
    for _ in 0..setting("EARLY_QUERIES", 4000) {
        let body = format!(
            "{} FILTER({})",
            random.group(2, &mut 0),
            random.condition(2)
        );
        let raw = parse(&body);
        if rewrite_query_ref(&raw).is_none() {
            continue;
        }
        let text = format!("{PREFIX}SELECT * WHERE {{ {body} }}");
        let expected = rows(&query_prepared(&g, &PreparedQuery::from(raw)).unwrap());
        assert_eq!(rows(&query(&g, &text).unwrap()), expected, "{text}");
        moved += 1;
        with_rows += u32::from(!expected.is_empty());
    }
    assert!(moved > 800 && with_rows > 120, "{moved} {with_rows}");
}

/// A capacity limit fails a query for a comparison that it cannot make exactly. A
/// condition that moved below the `MINUS` would compare the dropped row too.
#[test]
fn capacity_limits_ignore_the_rows_that_a_minus_drops() {
    let text = format!("{PREFIX}:a :p 9223372036854775808 ; :q 1 . :b :p 7 .");
    let g = Graph::load_str(&text, "turtle").unwrap();
    let run = |body: &str| {
        let text = format!("{PREFIX}SELECT * WHERE {{ {body} }}");
        let budget = QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        };
        let query = PreparedQuery::parse(&text).unwrap();
        query_prepared_with_budget_detailed(&g, &query, &budget)
    };
    assert!(run("?a :p ?b FILTER(?b IN (:x, 7))").is_err());
    let body = "?a :p ?b MINUS { ?a :q ?c } FILTER(?b IN (:x, 7))";
    assert!(rewrite_query_ref(&parse(body)).is_some());
    assert_eq!(run(body).unwrap().rows.len(), 1);
}

/// Each step looks through what is below it, and a `UNION` copies the condition. So
/// very long groups stay as they are.
#[test]
fn very_long_groups_keep_their_filters() {
    let moves = |triples: usize, filters: &str| {
        let optionals = "OPTIONAL { ?a :q ?c } ".repeat(25);
        let body = "?a :p ?b . ".repeat(triples) + &optionals + filters;
        rewrite_query_ref(&parse(&body)).is_some()
    };
    let one = "FILTER(?b > 1) ";
    let list = |n: usize| format!("FILTER(?b IN ({}1))", "1, ".repeat(n));
    assert!(moves(200, one) && moves(1, &one.repeat(80)) && moves(1, &list(5_000)));
    assert!(!moves(30_000, one) && !moves(1, &one.repeat(1_000)) && !moves(1, &list(50_000)));
}
