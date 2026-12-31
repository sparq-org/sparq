//! The sources of each solution of a query over the union of named graphs.

#![cfg(feature = "federate")]

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_fedclient::{cite, cite_with_budget, more_data_only_adds, Cited, QueryError};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::Instant;

/// One dataset with the triples of each document in its graph and in the default graph.
fn dataset<'a>(documents: impl IntoIterator<Item = (&'a str, String)>) -> Graph {
    let mut nquads = String::new();
    for (name, triples) in documents {
        for triple in triples.split(" . ").filter(|t| !t.is_empty()) {
            writeln!(nquads, "{triple} .\n{triple} <urn:{name}> .").unwrap();
        }
    }
    Graph::load_dataset(&nquads, "nquads").unwrap()
}

/// `a b c` as `<urn:a> <urn:b> <urn:c>`. Blank nodes and literals stay.
fn triples(text: &str) -> String {
    let term = |t: &str| match t {
        "." => ".".to_owned(),
        t if t.starts_with(['_', '"']) => t.to_owned(),
        t => format!("<urn:{t}>"),
    };
    text.split(' ').map(term).collect::<Vec<_>>().join(" ")
}

fn short(term: &Option<Term>) -> String {
    match term {
        Some(Term::NamedNode(n)) => n.as_str().trim_start_matches("urn:").to_owned(),
        Some(Term::Literal(l)) => l.value().to_owned(),
        Some(term) => term.to_string(),
        None => "-".to_owned(),
    }
}

/// `value value: source source` for each row, in order.
fn rows(found: &Cited) -> Vec<String> {
    let mut rows: Vec<_> = (found.rows.iter())
        .map(|row| {
            let values: Vec<_> = row.values.iter().map(short).collect();
            let sources: Vec<_> = (row.sources.iter())
                .map(|s| s.as_str().trim_start_matches("urn:"))
                .collect();
            format!("{}: {}", values.join(" "), sources.join(" "))
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn each_solution_has_the_graphs_of_its_triples() {
    let data = dataset([
        ("d1", triples("ann knows ben . ann name \"Ann\"")),
        ("d2", triples("ben knows cat . ben age \"3\"")),
        ("d3", triples("cat knows dan . cat age \"5\"")),
        ("d4", triples("ann knows ben . dan likes tea")),
        ("d5", triples("_:x knows ann . _:x likes tea")),
        ("d6", triples("ann knows eve")),
    ]);
    for (query, want) in [
        ("SELECT ?x { :ben :knows ?x }", &["cat: d2"][..]),
        // Two graphs have the triple.
        ("SELECT ?x { ?x :knows :ben }", &["ann: d1 d4"]),
        ("SELECT ?x { :ann :knows/:knows ?x }", &["cat: d1 d2 d4"]),
        ("SELECT ?x { :ben ^:knows ?x }", &["ann: d1 d4"]),
        ("SELECT ?x { :dan :knows|:likes ?x }", &["tea: d4"]),
        ("SELECT ?x { :dan !(:knows|:name) ?x }", &["tea: d4"]),
        ("SELECT ?x { :dan :likes? ?x }", &["dan: ", "tea: d4"]),
        ("SELECT ?x { :ben :knows+ ?x }", &["cat: d2", "dan: d2 d3"]),
        (
            "SELECT ?x { :ben :knows* ?x }",
            &["ben: ", "cat: d2", "dan: d2 d3"],
        ),
        (
            "SELECT ?x { ?x (:knows/:knows)+ :dan }",
            &["_:x: d1 d2 d3 d4 d5", "ben: d2 d3"],
        ),
        // Every node of the data has a path of length zero to itself.
        (
            "SELECT ?x ?y { ?x :likes* ?y FILTER(?x = :dan) }",
            &["dan dan: d3 d4", "dan tea: d4"],
        ),
        (
            "SELECT ?x { ?x :likes* ?x FILTER(?x = :dan) }",
            &["dan: d3 d4"],
        ),
        // A blank node of the query can be any node.
        ("SELECT ?x { [] :knows ?y ; :likes ?x }", &["tea: d5"]),
        (
            "SELECT ?x ?y { ?x :knows ?y OPTIONAL { ?y :age ?a } FILTER(!BOUND(?a)) }",
            &["_:x ann: d5", "ann eve: d6", "cat dan: d3"],
        ),
        (
            "SELECT ?x ?a { ?x :knows ?y OPTIONAL { ?y :age ?a } FILTER(isIRI(?x)) }",
            &["ann -: d6", "ann 3: d1 d2 d4", "ben 5: d2 d3", "cat -: d3"],
        ),
        (
            "SELECT ?x { { ?x :age \"3\" } UNION { ?x :likes :tea FILTER(isIRI(?x)) } }",
            &["ben: d2", "dan: d4"],
        ),
        (
            "SELECT ?x { ?x :age ?a FILTER EXISTS { ?x :knows ?y . ?y :likes ?z } }",
            &["cat: d3 d4"],
        ),
        // ?y inside is not the ?y outside. The filter inside reads ?a from outside.
        (
            "SELECT ?x ?y { ?x :age ?a . ?y :name ?n \
             FILTER(?a = \"3\" && EXISTS { ?y :knows ?z . ?z :age ?b FILTER(?a = ?b) }) }",
            &["ben ann: d1 d2 d4"],
        ),
        (
            "SELECT ?x { ?x :age ?a FILTER(?a = \"3\" || EXISTS { ?x :knows/:likes ?z }) }",
            &["ben: d2", "cat: d3 d4"],
        ),
        (
            "SELECT ?x ?n { ?x :age ?a \
             OPTIONAL { ?z :name ?n FILTER EXISTS { ?z :knows ?x } } }",
            &["ben Ann: d1 d2 d4", "cat -: d3"],
        ),
        // What is not there has no source.
        (
            "SELECT ?x { ?x :age ?a FILTER NOT EXISTS { ?x :knows/:likes ?z } }",
            &["ben: d2"],
        ),
        (
            "SELECT ?x { ?x :age ?a MINUS { ?x :knows/:likes ?z } }",
            &["ben: d2"],
        ),
        ("SELECT (COUNT(*) AS ?n) { ?x :age ?a }", &["2: d2 d3"]),
        ("SELECT (COUNT(*) AS ?n) { ?x :none ?a }", &["0: "]),
        (
            "SELECT ?x (COUNT(?y) AS ?n) { ?x :knows ?y FILTER(isIRI(?x)) } \
             GROUP BY ?x HAVING(COUNT(?y) > 1)",
            &["ann 2: d1 d4 d6"],
        ),
        (
            "SELECT ?x ?a { ?x :age ?a } ORDER BY DESC(?a) LIMIT 1",
            &["cat 5: d3"],
        ),
        (
            "SELECT ?y { { SELECT ?x { ?x :age ?a } ORDER BY DESC(?a) LIMIT 1 } ?x :knows ?y }",
            &["dan: d3"],
        ),
        (
            "SELECT ?y { { SELECT (MAX(?a) AS ?m) { ?x :age ?a } } ?y :age ?m }",
            &["cat: d2 d3"],
        ),
        ("SELECT DISTINCT ?x { ?x :age ?a }", &["ben: d2", "cat: d3"]),
        (
            "SELECT ?x ?b { ?x :age ?a BIND(CONCAT(?a, \"!\") AS ?b) }",
            &["ben 3!: d2", "cat 5!: d3"],
        ),
        (
            "SELECT ?x ?a { VALUES ?x { :ann :ben } OPTIONAL { ?x :age ?a } }",
            &["ann -: ", "ben 3: d2"],
        ),
        (
            "SELECT ?g ?x { GRAPH ?g { ?x :likes ?y FILTER NOT EXISTS { ?x :knows ?z } } }",
            &["d4 dan: d4"],
        ),
        (
            "SELECT ?x { GRAPH <urn:d2> { ?x :age ?a } ?y :knows ?x }",
            &["ben: d1 d2 d4"],
        ),
        // The filter leaves out a graph with another ?y for the same ?x.
        (
            "SELECT ?x { ?x :knows ?y FILTER(?y = :ben) }",
            &["ann: d1 d4"],
        ),
        // A GRAPH inside of another one looks into its own graph.
        (
            "SELECT ?x { GRAPH <urn:d1> { :ann :knows ?y GRAPH ?g { ?y :knows ?x } } }",
            &["cat: d1 d2"],
        ),
        (
            "SELECT ?x { GRAPH ?g { ?x :age ?a OPTIONAL { GRAPH ?h { ?x :likes ?y } } } }",
            &["ben: d2", "cat: d3"],
        ),
        ("ASK { :ann :knows/:age ?x }", &[": d1 d2 d4"]),
        ("ASK { :ann :age ?x }", &[]),
        ("SELECT ?t { BIND(NOW() AS ?t) ?x :name ?n } LIMIT 0", &[]),
    ] {
        let found = cite(&data, &format!("PREFIX : <urn:> {query}")).unwrap();
        assert_eq!(rows(&found), want, "{query}");
    }
}

#[test]
fn values_that_change_each_time_get_all_sources() {
    let data = dataset([
        ("d1", triples("ann name \"Ann\"")),
        ("d2", triples("ben name \"Ben\"")),
        ("d3", triples("ben age \"3\"")),
    ]);
    let query = "SELECT ?t ?n { ?x <urn:name> ?n BIND(NOW() AS ?t) }";
    let found = cite(&data, query).unwrap();
    assert_eq!(found.vars, ["t", "n"]);
    assert!(found.rows.iter().all(|row| row.sources.len() == 1));
    let query = "SELECT (STRUUID() AS ?id) ?n { ?x <urn:name> ?n }";
    let found = cite(&data, query).unwrap();
    assert_eq!(found.rows.len(), 2);
    assert!(found.rows.iter().all(|row| row.sources.len() == 2));
}

#[test]
fn other_queries_are_refused() {
    let data = Graph::new();
    let refused = |query: &str| match cite(&data, query) {
        Err(QueryError::Unsupported(what)) => what,
        other => panic!("{query}: {other:?}"),
    };
    assert_eq!(refused("SELECT * FROM <urn:g> { ?s ?p ?o }"), "FROM");
    for query in [
        "ASK { SERVICE <https://a.example/> { ?s ?p ?o } }",
        "SELECT * { ?s ?p ?o FILTER NOT EXISTS { GRAPH ?g { SERVICE ?s { ?s ?p ?o } } } }",
    ] {
        assert_eq!(refused(query), "SERVICE");
    }
    assert!(refused("DESCRIBE <urn:a>").contains("DESCRIBE"));
    assert!(refused("CONSTRUCT WHERE { ?s ?p ?o }").contains("CONSTRUCT"));
    let invalid = cite(&data, "SELECT").unwrap_err();
    assert!(matches!(invalid, QueryError::Syntax(_)));
}

/// The limits hold for the query and for the search for its sources.
#[test]
fn limits_are_an_error() {
    let data = dataset([
        ("d1", triples("ann name \"Ann\"")),
        ("d2", triples("ann name \"Ann\"")),
        ("d3", triples("ann name \"Ann\"")),
    ]);
    let query = "SELECT ?n { <urn:ann> <urn:name> ?n }";
    let none = QueryBudget::unlimited();
    let rows = |max: usize| QueryBudget {
        max_rows: Some(max),
        ..QueryBudget::unlimited()
    };
    let late = QueryBudget {
        deadline: Some(Instant::now()),
        ..QueryBudget::unlimited()
    };
    for (budget, fits) in [
        (none, true),
        (rows(3), true),
        (rows(2), false),
        (late, false),
    ] {
        match cite_with_budget(&data, query, &budget) {
            Ok(found) => assert!(fits && found.rows[0].sources.len() == 3),
            Err(QueryError::Engine(why)) => assert!(!fits, "{why}"),
            Err(why) => panic!("{why}"),
        }
    }
}

/// Only the solutions of the answer need sources, not all that the pattern has.
#[test]
fn a_limit_also_limits_the_search() {
    // A ring of thirty people, so there is a path from each to each along all steps.
    let mut ring: Vec<_> = (0..30)
        .map(|i| {
            (
                format!("d{i}"),
                triples(&format!("n{i} knows n{}", (i + 1) % 30)),
            )
        })
        .collect();
    ring.push(("d30".to_owned(), triples("n0 knows _:x")));
    let data = dataset(ring.iter().map(|(name, text)| (&name[..], text.clone())));
    let budget = QueryBudget {
        max_rows: Some(5_000),
        ..QueryBudget::unlimited()
    };
    for (query, sources) in [
        ("SELECT ?x ?y { ?x :knows+ ?y FILTER(isIRI(?y)) }", 30),
        (
            "SELECT ?x ?y { ?x :knows+ ?y OPTIONAL { ?x :likes ?z } FILTER(isIRI(?y)) }",
            30,
        ),
        // A table of the solutions can't have blank nodes.
        ("SELECT ?x ?y { ?x :knows+ ?y FILTER(isBlank(?y)) }", 31),
    ] {
        let query = format!("PREFIX : <urn:> {query}");
        assert!(cite_with_budget(&data, &query, &budget).is_err());
        let found = cite_with_budget(&data, &format!("{query} LIMIT 3"), &budget);
        let found = found.expect(&query);
        assert_eq!(found.rows.len(), 3);
        assert!(found.rows.iter().all(|row| row.sources.len() == sources));
    }
}

/// xorshift64*
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }

    fn of<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }

    fn path(&mut self) -> String {
        let p = self.of(&[":p", ":q", ":r"]);
        match self.below(9) {
            0 => format!("{p}/{}", self.of(&[":p", ":q"])),
            1 => format!("{p}+"),
            2 => format!("{p}*"),
            3 => format!("{p}?"),
            4 => format!("^{p}"),
            5 => format!("({p}|^{})+", self.of(&[":p", ":q"])),
            6 => format!("!{p}"),
            _ => p.to_owned(),
        }
    }

    fn triple(&mut self) -> String {
        let nodes = ["?a", "?b", "?c", "?d", ":n1", ":n2", "_:x"];
        format!("{} {} {} .", self.of(&nodes), self.path(), self.of(&nodes))
    }

    /// A pattern whose solutions stay with more data. The blank node of the query is in one
    /// basic pattern only.
    fn pattern(&mut self, depth: usize) -> String {
        let triple = |rng: &mut Rng| rng.triple().replace("_:x", "?x");
        let mut out = triple(self);
        for _ in 0..self.below(3) {
            if depth == 0 {
                out += &format!(" {}", triple(self));
                continue;
            }
            let inner = self.pattern(depth - 1);
            out += &match self.below(6) {
                0 => format!(" {{ {inner} }} UNION {{ {} }}", self.pattern(depth - 1)),
                1 => format!(" FILTER EXISTS {{ {inner} }}"),
                2 => format!(" FILTER(?a != ?b || EXISTS {{ {inner} }})"),
                3 => format!(" {{ SELECT DISTINCT ?a ?c {{ {inner} }} }}"),
                4 => format!(" GRAPH {} {{ {inner} }}", self.of(&["?g", "?h"])),
                _ => format!(" {}", triple(self)),
            };
        }
        out
    }
}

/// The sources of a solution alone give that solution, for random data and queries.
#[test]
fn the_sources_suffice() {
    let mut solutions = 0;
    let mut spared = 0;
    for seed in 1..=400 {
        let rng = &mut Rng(seed * 7919);
        let nodes = ["n1", "n2", "n3", "n4", "n5"];
        let documents: Vec<(String, String)> = (0..6)
            .map(|i| {
                let mut text = Vec::new();
                for _ in 0..1 + rng.below(3) {
                    let p = rng.of(&["p", "q", "r"]);
                    text.push(format!("{} {p} {}", rng.of(&nodes), rng.of(&nodes)));
                }
                (format!("d{i}"), triples(&text.join(" . ")))
            })
            .collect();
        let of = |keep: &dyn Fn(&str) -> bool| {
            let kept = documents.iter().filter(|(name, _)| keep(name));
            dataset(kept.map(|(name, text)| (name.as_str(), text.clone())))
        };
        let query = format!("PREFIX : <urn:> SELECT ?a ?b ?c {{ {} }}", rng.pattern(2));
        assert!(more_data_only_adds(&query), "{query}");
        let found = cite(&of(&|_| true), &query).unwrap();
        let mut seen = BTreeSet::new();
        for row in &found.rows {
            if !seen.insert(format!("{:?}", row.values)) || seen.len() > 6 {
                continue;
            }
            let cited = |name: &str| (row.sources.iter()).any(|s| s.as_str()[4..] == *name);
            let alone = cite(&of(&cited), &query).unwrap();
            assert!(
                alone.rows.iter().any(|r| r.values == row.values),
                "seed {seed}: {query}\n{:?} is not in the graphs {:?}\n{documents:?}",
                row.values,
                row.sources,
            );
            solutions += 1;
            spared += usize::from(row.sources.len() < documents.len());
        }
    }
    assert!(
        solutions > 500 && spared > solutions / 2,
        "{solutions} {spared}"
    );
}
