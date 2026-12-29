use super::id_groups::*;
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

/// The largest size at which the reduced grid still walks every member kind.
const SMALL: usize = 700;

/// Whether to walk the FULL (shape x size x member-kind) grid of the fold differential.
///
/// Set `SPARQ_FULL_DIFFERENTIALS` to walk every combination. The suites that run after a
/// merge set it; the pull-request check does not. Unset, the sizes above `SMALL`, which are
/// nearly all of the cost, run against ONE member kind per shape, rotated by
/// `(shape + size) % kinds`; every smaller size still runs against every kind.
fn full_differential_grid() -> bool {
    std::env::var_os("SPARQ_FULL_DIFFERENTIALS").is_some_and(|v| !v.is_empty())
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

/// Checks the folds against the general path row by row, and returns the number of rows.
fn compare(
    graph: &Graph,
    local: &mut LocalVocab,
    b: Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> usize {
    let got = try_group_rows(graph, local, &b, group_vars, aggregates).unwrap().expect("supported");
    let n = b.rows.len();
    let want = group_aggregate_general(graph, local, b, group_vars, aggregates).unwrap();
    assert_eq!(got.len(), want.rows.len(), "{group_vars:?} {n}");
    for (x, y) in got.iter().zip(&want.rows) {
        if x != y {
            let k = group_vars.len();
            let [x, y] = [x, y].map(|row| terms(graph, local, &[row[k..].into()]));
            assert_eq!(x, y, "{group_vars:?} {n}");
            panic!("one term, two IDs");
        }
    }
    got.len()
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
    let shapes = ["", "?g", "?g ?h", "?i ?h ?g", "?none", "?none ?h", "?h ?none ?g"];
    let sizes = [(0, 1), (1, 1), (40, 5), (700, 90), (2500, 3), (2500, 1500)];
    let full = full_differential_grid();
    let mut rng = Rng(7);
    let mut checked = 0;
    let mut cases = 0;
    for (s, keys) in shapes.iter().enumerate() {
        let clause = if keys.is_empty() { String::new() } else { format!("GROUP BY {keys}") };
        let (_, group_vars, aggregates) =
            group(&format!("SELECT {AGGREGATES} WHERE {{ ?g ?h ?i . ?v ?w ?i }} {clause}"));
        for (z, &(n, spread)) in sizes.iter().enumerate() {
            let picked = if full || n <= SMALL {
                (0..one_kind.len()).collect::<Vec<_>>()
            } else {
                vec![(s + z) % one_kind.len()]
            };
            for kinds in picked.into_iter().map(|k| &one_kind[k]) {
                cases += 1;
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
                checked += compare(&graph, &mut local, b, &group_vars, &aggregates);
            }
        }
    }
    // Non-vacuity, and that the walk visited exactly the grid its mode prescribes.
    let per_size = |n: usize| if full || n <= SMALL { one_kind.len() } else { 1 };
    assert_eq!(cases, shapes.len() * sizes.iter().map(|&(n, _)| per_size(n)).sum::<usize>());
    assert!(checked > if full { 10_000 } else { 2_000 }, "{checked} groups checked");
}

/// From the threshold on, groups are folded on several threads and in more than one batch.
#[test]
fn large_inputs_match_the_general_path() {
    let graph = Graph::load_str(&format!("{PREFIXES}{POOL}"), "turtle").unwrap();
    let mut local = LocalVocab::for_dataset(&graph);
    let pool: Vec<Id> = graph.iter_ids().map(|t| t[2]).chain([NO_ID]).collect();
    let small: Vec<Id> = pool.iter().copied().filter(|&id| dict::is_inline(id)).collect();
    let (_, group_vars, aggregates) = group(&format!("SELECT {AGGREGATES} WHERE {{ ?g ?v ?w }} GROUP BY ?g"));
    let mut rng = Rng(23);
    for (groups, kinds) in [(1, &pool), (1, &small), (30, &pool), (4000, &small), (60_000, &pool)] {
        let rows = (0..60_000)
            .map(|i| {
                let g = if groups == 60_000 { i } else { rng.below(groups) };
                let mut pick = || kinds[rng.below(kinds.len())];
                Row::from_slice(&[1 + g as Id, pick(), pick()])
            })
            .collect();
        let vars = ["g", "v", "w"].map(Variable::new_unchecked).to_vec();
        let n = compare(&graph, &mut local, Bindings::unsorted(vars, rows), &group_vars, &aggregates);
        assert_eq!(n, groups);
    }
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

/// The dense case marks bits, and unbound cells must not count or widen its range.
#[test]
fn distinct_ids_skips_unbound_cells() {
    let mut bits = Vec::new();
    for spread in [1, 1000] {
        for unbound in [0, 1, 50] {
            let mut ids: Vec<Id> = (0..200).map(|i| 70_000 + i % 90 * spread).chain(vec![NO_ID; unbound]).collect();
            assert_eq!(distinct_ids(&mut ids, &mut bits), 90);
        }
        assert_eq!(distinct_ids(&mut [NO_ID; 80], &mut bits), 0);
    }
    assert!(bits.iter().all(|&word| word == 0));
}

/// Row-order folds hold inline integers and sums of one word. Anything else starts again.
#[test]
fn row_order_folds_stop_at_what_they_cannot_hold() {
    let small = dict::INLINE_BASE + 5;
    let run = |mut acc: Acc, fold, ids: &[Id]| acc.fold(fold, ids.iter().map(|&id| (0, id)));
    for (fold, acc) in [
        (Fold::Sum, (|| Acc::Sum(vec![0])) as fn() -> Acc),
        (Fold::Avg, || Acc::Avg(vec![0], vec![0])),
        (Fold::Min, || Acc::Pick(vec![NO_ID])),
        (Fold::Max, || Acc::Pick(vec![NO_ID])),
    ] {
        assert!(run(acc(), fold, &[small, small + 1, small]));
        assert!(!run(acc(), fold, &[small, 7, small]));
    }
    assert!(run(Acc::Sum(vec![i64::MAX - 5]), Fold::Sum, &[small]));
    assert!(!run(Acc::Sum(vec![i64::MAX - 4]), Fold::Sum, &[small]));
    let rising = || Acc::Rising { last: vec![NO_ID], count: vec![0] };
    assert!(run(rising(), Fold::CountDistinct, &[3, 3, 9]));
    assert!(!run(rising(), Fold::CountDistinct, &[3, 9, 3]));
}

/// A member is read once, however many it is compared with.
#[test]
fn min_and_max_build_each_member_once() {
    let long = "a".repeat(5000);
    let mut ttl = format!("<urn:s> <urn:long> \"{long}\", \"{long}\"@en, <urn:{long}> .\n");
    for i in 0..400 {
        ttl.push_str(&format!("<urn:s{i}> <urn:p> <urn:o{i}>, \"b{i}\"@en, \"{i}\"^^<urn:dt> .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let mut local = LocalVocab::for_dataset(&graph);
    let (inner, vars, aggs) = group("SELECT (MIN(?o) AS ?a) (MAX(?o) AS ?b) WHERE { ?s ?p ?o } GROUP BY ?none");
    let b = eval_graph_pattern(&graph, &mut local, &inner).unwrap();
    BUILT.set(0);
    try_group_rows(&graph, &mut local, &b, &vars, &aggs).unwrap().unwrap();
    let built = BUILT.get();
    assert!((400..=2 * b.rows.len()).contains(&built), "{built} of {}", b.rows.len());
}

/// The clock is read by the amount of text, so a few long members cannot hide a deadline.
#[test]
fn long_members_reach_the_deadline_check() {
    let mut ttl = String::new();
    for i in 0..40 {
        let text = format!("{i:020000}");
        ttl.push_str(&format!("{PREFIXES} :s :p \"{text}\", \"{text}\"@en, \"{text}\"^^xsd:integer .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let ids: Vec<Id> = graph.iter_ids().map(|t| t[2]).collect();
    let local = LocalVocab::for_dataset(&graph);
    let terms = Terms { graph: &graph, local: &local };
    let (tagged, other): (Vec<Id>, Vec<Id>) =
        ids.into_iter().partition(|&id| matches!(term_of(&graph, &local, id), Some(Term::Literal(l)) if l.language().is_some()));
    let (texts, numbers): (Vec<Id>, Vec<Id>) =
        other.into_iter().partition(|&id| graph.dict().plain_string_value(id).is_some());
    let run = |fold, ids: &[Id]| {
        let mut work = Work { meter: Meter { limits: budget::snapshot(), read: 0 }, ids: Vec::new(), bits: Vec::new() };
        work.group(&terms, &Plan { fold, col: Some(0), distinct: false }, ids).is_ok()
    };
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    for (fold, ids) in [
        (Fold::Min, &tagged),
        (Fold::Min, &texts),
        (Fold::Concat(","), &tagged),
        (Fold::Concat(","), &texts),
        (Fold::Sum, &numbers),
    ] {
        assert_eq!(ids.len(), 40);
        assert!(run(fold, ids));
        budget::with_query_budget(&cancelled, Default::default(), true, || {
            assert!(run(fold, &ids[..2]));
            assert!(!run(fold, ids));
        });
    }
}

/// Rows that are already there are still read a few blocks at a time.
#[test]
fn reading_rows_reaches_the_deadline_check() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1 .", "turtle").unwrap();
    let (_, vars, aggs) = group("SELECT (COUNT(?v) AS ?n) WHERE { ?s ?p ?v } GROUP BY ?s");
    let rows = vec![Row::from_slice(&[1, 2]); 5000];
    let b = Bindings::unsorted(["s", "v"].map(Variable::new_unchecked).to_vec(), rows);
    let run = || try_group_rows(&graph, &mut LocalVocab::for_dataset(&graph), &b, &vars, &aggs);
    assert_eq!(run().unwrap().unwrap().len(), 1);
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    budget::with_query_budget(&cancelled, Default::default(), true, || {
        assert!(run().unwrap_err().contains("cancelled"));
    });
}

/// A view may hide the default graph, which the index scan does not know.
#[test]
fn an_empty_default_view_has_no_groups() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1, 2 .", "turtle").unwrap();
    let q = "SELECT ?s (SUM(?o) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?s";
    assert_eq!(crate::query(&graph, q).unwrap().rows.len(), 1);
    let view = crate::DatasetView { base: &graph, named: Default::default(), default: crate::DefaultGraphMode::Empty };
    assert_eq!(crate::query_view(&view, q).unwrap().rows.len(), 0);
}

/// An EXISTS body evaluated for one outer row, and a traced query, keep the general path.
#[test]
fn correlated_and_traced_scans_decline() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1, 2 .", "turtle").unwrap();
    let (inner, vars, aggs) = group("SELECT (COUNT(?o) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?s");
    let run = |local: &mut LocalVocab| {
        let scan = try_group_scan(&graph, local, &inner, &vars, &aggs).unwrap().is_some();
        let b = eval_graph_pattern(&graph, &mut LocalVocab::for_dataset(&graph), &inner).unwrap();
        (scan, try_group_rows(&graph, local, &b, &vars, &aggs).unwrap().is_some())
    };
    assert_eq!(run(&mut LocalVocab::for_dataset(&graph)), (true, true));
    let mut local = LocalVocab::for_dataset(&graph);
    local.substitute_exists_domains = true;
    assert_eq!(run(&mut local), (false, true));
    let mut local = LocalVocab::for_dataset(&graph);
    local.correlation.insert(Variable::new_unchecked("s"), oxrdf::NamedNode::new_unchecked("urn:a").into());
    assert_eq!(run(&mut local), (false, false));
    let _trace = trace::install();
    assert_eq!(run(&mut LocalVocab::for_dataset(&graph)), (false, true));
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

/// Strict capacity limits inspect each member. A row or byte limit permits
/// index folding only while the query can start over.
#[test]
fn limits_choose_the_path() {
    let graph = Graph::load_str("<urn:a> <urn:b> 1, 2, 3 .", "turtle").unwrap();
    let (inner, vars, aggs) = group("SELECT (COUNT(?o) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?s");
    let run = |budget: &crate::QueryBudget| {
        budget::with_query_budget(budget, Default::default(), true, || {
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
    assert_eq!(crate::with_ordinary_plans(|| run(&capped)), Ok((false, true)));
    assert_eq!(run(&capped), Ok((true, true)));
    // Observe the check after the aggregate values have been interned.
    bind_join_run_grouping::cancel_at(1..2, 1, |budget| {
        let mut limit = budget.clone();
        limit.max_rows = Some(100);
        budget::with_query_budget(&limit, Default::default(), true, || {
            let mut local = LocalVocab::for_dataset(&graph);
            let result = try_group_scan(&graph, &mut local, &inner, &vars, &aggs);
            assert!(matches!(result, Err(e) if e.contains("cancelled")));
        });
    });
    let cancelled = crate::QueryBudget::cancelled_by(std::sync::Arc::new(true.into()));
    assert!(run(&cancelled).is_err());
}

#[test]
fn group_concat_rejects_blank_nodes_and_triple_terms_in_both_id_folds() {
    let (inner, vars, aggs) = group(
        "SELECT (GROUP_CONCAT(?v) AS ?a) (GROUP_CONCAT(DISTINCT ?v) AS ?b) WHERE { ?s <urn:p> ?v }",
    );
    for member in ["_:b", "<<( <urn:s> <urn:p> 1 )>>"] {
        let data = format!("<urn:s> <urn:p> 'ok', {member} .");
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let mut local = LocalVocab::for_dataset(&graph);
        let scan = try_group_scan(&graph, &mut local, &inner, &vars, &aggs).unwrap().unwrap();
        assert_eq!(terms(&graph, &local, &scan.rows), [[None, None]], "{data}");
        let input = eval_modified(&graph, &mut local, &inner).unwrap();
        let rows = try_group_rows(&graph, &mut local, &input, &vars, &aggs).unwrap().unwrap();
        assert_eq!(terms(&graph, &local, &rows), [[None, None]], "{data}");
    }
}
