use super::id_groups::{try_group_rows, try_group_scan};
use super::*;

const AGGREGATES: &str = "(COUNT(*) AS ?a0) (COUNT(?v) AS ?a1) (COUNT(DISTINCT ?v) AS ?a2) \
    (SUM(?v) AS ?a3) (SUM(DISTINCT ?v) AS ?a4) (AVG(?v) AS ?a5) (AVG(DISTINCT ?v) AS ?a6) \
    (MIN(?v) AS ?a7) (MIN(DISTINCT ?v) AS ?a8) (MAX(?v) AS ?a9) (MAX(DISTINCT ?v) AS ?a10) \
    (SAMPLE(?v) AS ?a11) (SAMPLE(DISTINCT ?v) AS ?a12) \
    (GROUP_CONCAT(?v) AS ?a13) (GROUP_CONCAT(DISTINCT ?v; SEPARATOR='|') AS ?a14) \
    (COUNT(?w) AS ?a15) (MAX(?w) AS ?a16) (SUM(?none) AS ?a17) (COUNT(DISTINCT ?none) AS ?a18) \
    (GROUP_CONCAT(?none) AS ?a19) (COUNT(?v) AS ?again)";

type GroupParts = (GraphPattern, Vec<Variable>, Vec<(Variable, AggregateExpression)>);

fn group(query: &str) -> GroupParts {
    let Ok(spargebra::Query::Select { mut pattern, .. }) = spargebra::SparqlParser::new().parse_query(query) else {
        panic!("not a SELECT: {query}")
    };
    loop {
        pattern = match pattern {
            GraphPattern::Group { inner, variables, aggregates } => return (*inner, variables, aggregates),
            GraphPattern::Project { inner, .. }
            | GraphPattern::Extend { inner, .. }
            | GraphPattern::Filter { inner, .. } => *inner,
            other => panic!("no group: {other:?}"),
        };
    }
}

fn terms(graph: &Graph, local: &LocalVocab, rows: &[Row]) -> Vec<Vec<Option<Term>>> {
    rows.iter().map(|row| row.iter().map(|&id| term_of(graph, local, id)).collect()).collect()
}

/// Literals of every comparison class, with ties between unequal terms.
const POOL: &str = r#"
    <urn:p> <urn:q> 0, 3, 17, "3"^^xsd:int, "+3"^^xsd:integer, "-4"^^xsd:integer,
    9223372036854775807, 9007199254740993, 9007199254740992, 1.5, 1.50, 3.0,
    0.10000000000000000000000000000000001, 0.1, "0.1"^^xsd:float, "0.1"^^xsd:double, 1e30, -0.0e0, 0.0e0,
    "NaN"^^xsd:double, "INF"^^xsd:float, "x"^^xsd:integer, "", "a", "ab", "b", "a"@en, "b"@de, "a"@fr,
    true, false, "2020-01-01"^^xsd:date, "2020-01-01Z"^^xsd:date, "2020-01-01T00:00:00"^^xsd:dateTime,
    "2020-01-01T00:00:00.0"^^xsd:dateTime, "2020-01-01T05:00:00+05:00"^^xsd:dateTime,
    "2019-13-01"^^xsd:date, "z"^^<urn:dt>, <urn:a>, <urn:b>, _:x, _:y, <<( <urn:a> <urn:b> 3 )>> .
"#;

const PREFIXES: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> PREFIX : <urn:> ";

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

/// Every aggregate over members of every kind matches the general path, row for row.
#[test]
fn id_folds_match_the_general_path() {
    let graph = Graph::load_str(&format!("{PREFIXES}{POOL}"), "turtle").unwrap();
    let mut local = LocalVocab::default();
    let mut pool: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    // Terms computed by the query, plus unbound cells.
    for term in [
        Literal::from(41.25),
        Literal::new_typed_literal("77777777777", xsd::INTEGER),
        Literal::new_typed_literal("3.00", xsd::DECIMAL),
        Literal::new_simple_literal("aa"),
        Literal::new_typed_literal("2020-01-01+00:00", xsd::DATE),
    ] {
        let id = local.intern(Term::Literal(term));
        assert!(is_local(id));
        pool.push(id);
    }
    pool.push(NO_ID);
    pool.push(NO_ID);
    let numeric: Vec<Id> = pool
        .iter()
        .copied()
        .filter(|&id| id == NO_ID || term_of(&graph, &local, id).is_some_and(|t| as_numeric(&Value::Term(t)).is_some()))
        .collect();
    assert!(numeric.len() > 12);
    let one_kind: Vec<Vec<Id>> = vec![
        pool.clone(),
        numeric,
        pool.iter().copied().filter(|&id| dict::is_inline(id)).collect(),
        pool.iter().copied().filter(|&id| !is_local(id) && temporal_of_id(&graph, id).is_some()).collect(),
        pool.iter().copied().filter(|&id| !is_local(id) && graph.dict().plain_string_value(id).is_some()).collect(),
    ];
    let vars = ["g", "h", "i", "v", "w"].map(Variable::new_unchecked).to_vec();
    let mut rng = Rng(7);
    let mut checked = 0;
    for keys in ["", "?g", "?g ?h", "?i ?h ?g", "?none", "?none ?h", "?h ?none ?g"] {
        let clause = if keys.is_empty() { String::new() } else { format!("GROUP BY {keys}") };
        let (_, group_vars, aggregates) =
            group(&format!("SELECT {AGGREGATES} WHERE {{ ?g ?h ?i . ?v ?w ?i }} {clause}"));
        for (n, spread) in [(0, 1), (1, 1), (40, 5), (700, 90), (2500, 3), (2500, 1500)] {
            for kinds in &one_kind {
                let rows: Vec<Row> = (0..n)
                    .map(|_| {
                        let h = pool[rng.below(pool.len())];
                        let wide = 1 + rng.below(spread) as Id * if spread > 100 { 1 } else { 1_000_003 };
                        [wide, h, 1 + rng.below(3) as Id, kinds[rng.below(kinds.len())], kinds[rng.below(kinds.len())]]
                            .into_iter()
                            .collect()
                    })
                    .collect();
                // `?g` and `?i` hold IDs that need not name a term, so compare them as IDs.
                let b = Bindings::unsorted(vars.clone(), rows);
                let got = try_group_rows(&graph, &mut local, &b, &group_vars, &aggregates).unwrap().expect("supported");
                let want = group_aggregate_general(&graph, &mut local, b, &group_vars, &aggregates).unwrap();
                assert_eq!(got.len(), want.rows.len(), "{keys} {n}");
                for (x, y) in got.iter().zip(&want.rows) {
                    if x != y {
                        let k = group_vars.len();
                        assert_eq!(
                            terms(&graph, &local, &[x[k..].into()]),
                            terms(&graph, &local, &[y[k..].into()]),
                            "{keys} {n}"
                        );
                        panic!("one term, two IDs");
                    }
                }
                checked += got.len();
            }
        }
    }
    assert!(checked > 10_000);
}

/// A scanned pattern gives the rows its solutions would, in the same order.
#[test]
fn scan_folds_match_the_general_path() {
    let mut ttl = format!("{PREFIXES}{POOL}");
    let mut rng = Rng(11);
    for i in 0..6000 {
        ttl.push_str(&format!(":s{} :p{} {} .\n", rng.below(300), rng.below(4), rng.below(500)));
        if i % 3 == 0 {
            ttl.push_str(&format!(":s{} :knows :s{} .\n", rng.below(300), rng.below(300)));
        }
    }
    let mut graph = Graph::load_str(&ttl, "turtle").unwrap();
    let check = |graph: &Graph| {
        for (pattern, keys) in [
            ("?s ?p ?v", vec!["", "?s", "?p", "?v", "?p ?s", "?v ?p", "?s ?p ?v", "?none"]),
            ("?s :p1 ?v", vec!["", "?s", "?v", "?s ?v"]),
            ("?s :knows ?v", vec!["", "?s", "?v"]),
            ("?v :p2 7", vec!["", "?v"]),
            (":s5 ?p ?v", vec!["", "?p", "?v"]),
            ("?v ?w :s9", vec!["", "?v", "?w"]),
            ("[] :p3 ?v", vec!["", "?v"]),
            (":s1 :p1 ?v", vec!["", "?v"]),
        ] {
            for keys in keys {
                let clause = if keys.is_empty() { String::new() } else { format!("GROUP BY {keys}") };
                let q = format!("{PREFIXES}SELECT {AGGREGATES} WHERE {{ {pattern} }} {clause}");
                let (inner, group_vars, aggregates) = group(&q);
                let mut a = LocalVocab::for_dataset(graph);
                let got = try_group_scan(graph, &mut a, &inner, &group_vars, &aggregates).unwrap().expect("one scan");
                let mut b = LocalVocab::for_dataset(graph);
                let solutions = eval_graph_pattern(graph, &mut b, &inner).unwrap();
                let want = group_aggregate_general(graph, &mut b, solutions, &group_vars, &aggregates).unwrap();
                assert_eq!(got.vars, want.vars);
                assert!(terms(graph, &a, &got.rows) == terms(graph, &b, &want.rows), "{q}");
            }
        }
    };
    check(&graph);
    // A pending insert and delete go through the merged scan.
    crate::update_in_place(
        &mut graph,
        "PREFIX : <urn:> INSERT DATA { :s0 :p1 1.25 . :new :p9 _:n } ; DELETE WHERE { :s7 ?p ?v }",
    )
    .unwrap();
    check(&graph);
    check(&graph.into_compressed());
}

#[test]
fn distinct_counts_fall_back_when_ids_do_not_rise() {
    // Each predicate's objects come back in subject order, so its IDs jump about.
    let mut ttl = String::from("PREFIX : <urn:>\n");
    for i in 0..9000 {
        ttl.push_str(&format!(":s{i:04} :few {} ; :many {} .\n", i * 7919 % 13, (i * 7919) % 4001));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "SELECT ?p (COUNT(DISTINCT ?v) AS ?n) WHERE { ?s ?p ?v } GROUP BY ?p ORDER BY ?n";
    let result = crate::query(&graph, q).unwrap();
    let counts: Vec<String> = result.rows.iter().map(|r| r[1].as_ref().unwrap().to_string()).collect();
    assert_eq!(counts.len(), 2);
    assert!(counts[0].starts_with("\"13\"") && counts[1].starts_with("\"4001\""), "{counts:?}");
}

#[test]
fn unsupported_shapes_decline() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1, 2 . <urn:a> <urn:a> <urn:c> .", "turtle").unwrap();
    let mut local = LocalVocab::for_dataset(&graph);
    let mut check = |select: &str, pattern: &str, rows: bool, scan: bool| {
        let (inner, vars, aggs) = group(&format!("SELECT {select} WHERE {{ {pattern} }} GROUP BY ?s"));
        let got = try_group_scan(&graph, &mut local, &inner, &vars, &aggs).unwrap();
        assert_eq!(got.is_some(), scan, "scan {select} {pattern}");
        let b = eval_graph_pattern(&graph, &mut local, &inner).unwrap();
        let got = try_group_rows(&graph, &mut local, &b, &vars, &aggs).unwrap();
        assert_eq!(got.is_some(), rows, "rows {select} {pattern}");
    };
    let count = "(COUNT(?o) AS ?n)";
    check(count, "?s ?p ?o", true, true);
    check("(COUNT(DISTINCT *) AS ?n)", "?s ?p ?o", false, false);
    check("(SUM(?o + 1) AS ?n)", "?s ?p ?o", false, false);
    check("(COUNT(?o) AS ?n) (MAX(STR(?o)) AS ?m)", "?s ?p ?o", false, false);
    check(count, "?s ?s ?o", true, false);
    check(count, "?s ?p ?o . ?s ?q ?r", true, false);
    check(count, "?s ?p ?o FILTER(?o > 1)", true, false);
    check(count, "?s ?p <<( ?o ?q ?r )>>", true, false);
    check(count, "?s <urn:absent> ?o", true, false);
}

/// Strict capacity limits inspect each member, and row limits charge the solutions.
#[test]
fn limits_keep_the_general_path() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1, 2, 3 .", "turtle").unwrap();
    let (inner, vars, aggs) = group("SELECT (COUNT(?o) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?s");
    let run = |budget: &crate::QueryBudget| {
        budget::with_query_budget(budget, Default::default(), || {
            let mut local = LocalVocab::for_dataset(&graph);
            let scan = try_group_scan(&graph, &mut local, &inner, &vars, &aggs)?.is_some();
            let b = eval_graph_pattern(&graph, &mut local, &inner)?;
            let rows = try_group_rows(&graph, &mut local, &b, &vars, &aggs)?.is_some();
            Ok::<_, String>((scan, rows))
        })
    };
    assert_eq!(run(&Default::default()), Ok((true, true)));
    let strict = crate::QueryBudget { strict_numeric_capacity: true, ..Default::default() };
    assert_eq!(run(&strict), Ok((false, false)));
    let capped = crate::QueryBudget { max_rows: Some(100), ..Default::default() };
    assert_eq!(run(&capped), Ok((false, true)));
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    assert!(run(&cancelled).is_err());
}
