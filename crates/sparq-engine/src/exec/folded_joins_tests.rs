use super::*;
use crate::{query_with_budget, QueryBudget};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

thread_local! {
    /// Leaves every query of this thread to the ordinary plan.
    pub(super) static OFF: Cell<bool> = const { Cell::new(false) };
    /// How many conjunctions of this thread were joined in the folded way.
    pub(super) static USED: Cell<usize> = const { Cell::new(0) };
    /// The size from which a join runs in pieces on several threads.
    pub(super) static PIECES_FROM: Cell<Option<usize>> = const { Cell::new(None) };
    /// How many joins ran in pieces.
    pub(super) static IN_PIECES: Cell<usize> = const { Cell::new(0) };
    /// The number of output rows when their size was last checked.
    pub(super) static LAST_SIZE: Cell<usize> = const { Cell::new(0) };
}

const PREFIX: &str = "PREFIX : <urn:> ";

fn graph(ttl: &str) -> Graph {
    Graph::load_str(&format!("@prefix : <urn:> . {ttl}"), "turtle").unwrap()
}

/// The rows as sorted text, and how often the folded joins ran.
fn rows(g: &Graph, text: &str, limits: &QueryBudget) -> (Result<Vec<String>, String>, usize) {
    USED.set(0);
    let result = query_with_budget(g, &format!("{PREFIX}{text}"), limits).map(|found| {
        let mut rows: Vec<String> = found.rows.iter().map(|row| format!("{row:?}")).collect();
        rows.sort();
        rows
    });
    (result, USED.get())
}

fn ordinary<T>(run: impl FnOnce() -> T) -> T {
    OFF.set(true);
    let result = run();
    OFF.set(false);
    result
}

/// Compares the two ways and returns the rows and whether the folded joins ran.
fn check(g: &Graph, text: &str) -> (Vec<String>, bool) {
    let none = QueryBudget::unlimited();
    let (want, _) = ordinary(|| rows(g, text, &none));
    let (found, used) = rows(g, text, &none);
    let want = want.unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(found.as_ref(), Ok(&want), "{text}");
    (want, used != 0)
}

/// Pseudorandom numbers (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % n
    }

    fn pick<'t>(&mut self, of: &[&'t str]) -> &'t str {
        of[self.below(of.len())]
    }
}

const NODES: [&str; 14] = [
    ":a", ":b", ":c", ":d", ":e", ":f", ":p", "0", "1", "2", "3.0", "\"1\"", "\"x\"", "\"y\"@en",
];
const PREDICATES: [&str; 4] = [":p", ":q", ":r", ":s"];

/// The same triples in stores that keep them in different ways.
fn stores(rng: &mut Rng) -> Vec<Graph> {
    let mut triples = BTreeSet::new();
    for _ in 0..70 {
        // The smaller numbers come up more often, so that some keys have many rows.
        let subject = NODES[rng.below(7).min(rng.below(7))];
        let object = NODES[rng.below(14).min(rng.below(14))];
        triples.insert(format!("{subject} {} {object} .\n", rng.pick(&PREDICATES)));
    }
    let triples: Vec<String> = triples.into_iter().collect();
    let terms = |lines: &[String]| -> Vec<[Term; 3]> {
        let g = graph(&lines.concat());
        g.iter_ids()
            .map(|t| t.map(|id| g.dict().term(id)))
            .collect()
    };
    let half = triples.len() / 2;
    let extra: Vec<String> = [":a :p :gone .", ":gone :q :a .", ":b :r :b2 ."]
        .map(String::from)
        .to_vec();
    let changed = |compressed: bool| {
        let mut g = graph(&(triples[..half].concat() + &extra.concat()));
        if compressed {
            g = g.into_compressed();
        }
        g.apply_delta(&terms(&triples[half..]), &terms(&extra))
            .unwrap();
        g
    };
    vec![
        graph(&triples.concat()),
        graph(&triples.concat()).into_compressed(),
        changed(false),
        changed(true),
    ]
}

/// A conjunction, most of the time a tree of patterns that share one variable with the others.
fn conjunction(rng: &mut Rng) -> (String, Vec<String>) {
    let mut vars = vec!["?v0".to_string()];
    let mut text = String::new();
    for _ in 0..2 + rng.below(3) {
        let mut cell = |rng: &mut Rng, old: usize| {
            if rng.below(old) == 0 {
                return vars[rng.below(vars.len())].clone();
            }
            vars.push(format!("?v{}", vars.len()));
            vars[vars.len() - 1].clone()
        };
        let apart = rng.below(12) == 0;
        let shared = cell(rng, if apart { 2 } else { 1 });
        let predicate = if rng.below(8) == 0 {
            cell(rng, 4)
        } else {
            rng.pick(&PREDICATES).to_string()
        };
        let other = if rng.below(4) == 0 {
            rng.pick(&NODES[..10]).to_string()
        } else {
            cell(rng, 12)
        };
        let (s, o) = if rng.below(2) == 0 && !other.starts_with(|c: char| c.is_ascii_digit()) {
            (other, shared)
        } else {
            (shared, other)
        };
        write!(text, "{s} {predicate} {o} . ").unwrap();
    }
    for _ in 0..rng.below(3) {
        let (x, y) = (
            vars[rng.below(vars.len())].clone(),
            vars[rng.below(vars.len())].clone(),
        );
        let filter = match rng.below(8) {
            0 => format!("{x} != {y}"),
            1 => format!("{x} < {y}"),
            2 => format!("{x} > 0"),
            3 => format!("isIRI({x})"),
            4 => format!("{x} = 1"),
            5 => format!("!({x} = :a || {y} = :b)"),
            6 => format!("STR({x}) = STR({y})"),
            _ => format!("BOUND({x}) && {y} IN (:a, :b, 1, \"x\")"),
        };
        write!(text, "FILTER({filter}) ").unwrap();
    }
    (text, vars)
}

/// A query that drops some of the variables.
fn folding(rng: &mut Rng, body: &str, vars: &[String]) -> String {
    let mut some = |most: usize| -> Vec<String> {
        let mut some: Vec<String> = (0..rng.below(most + 1))
            .map(|_| vars[rng.below(vars.len())].clone())
            .collect();
        some.sort();
        some.dedup();
        some
    };
    let (keys, counted) = (some(3), some(2));
    let group = if keys.is_empty() {
        String::new()
    } else {
        format!("GROUP BY {}", keys.join(" "))
    };
    let v = counted.first().unwrap_or(&vars[0]);
    let aggregates = match rng.below(6) {
        0 if !keys.is_empty() => return format!("SELECT DISTINCT {} {{ {body} }}", keys.join(" ")),
        0 | 1 => "(COUNT(*) AS ?n)".to_string(),
        2 => format!("(COUNT({v}) AS ?n)"),
        3 => format!("(COUNT(DISTINCT {v}) AS ?n)"),
        4 => format!("(COUNT(DISTINCT {v}) AS ?n) (COUNT(*) AS ?m)"),
        _ => format!("(COUNT(*) AS ?n) (COUNT({v}) AS ?m)"),
    };
    format!(
        "SELECT {} {aggregates} {{ {body} }} {group}",
        keys.join(" ")
    )
}

/// Random queries over random graphs. Returns how many had folded joins and a result.
fn random(seed: u64, graphs: usize) -> (usize, usize) {
    let mut rng = Rng(seed);
    let (mut used, mut all) = (0, 0);
    for _ in 0..graphs {
        let stores = stores(&mut rng);
        for _ in 0..40 {
            let (body, vars) = conjunction(&mut rng);
            let text = folding(&mut rng, &body, &vars);
            let first = check(&stores[0], &text);
            for g in &stores[1..] {
                assert_eq!(check(g, &text).0, first.0, "{text}");
            }
            all += 1;
            used += usize::from(first.1 && !first.0.is_empty());
        }
    }
    (used, all)
}

#[test]
fn random_queries_have_the_same_answers() {
    let (used, all) = random(0x9e37_79b9_7f4a_7c15, 20);
    assert!(used * 3 > all, "{used} of {all}");
}

#[cfg(feature = "parallel")]
#[test]
fn joins_in_pieces_have_the_same_answers() {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .unwrap();
    let (used, all) = pool.install(|| {
        PIECES_FROM.set(Some(0));
        let found = random(0x2545_f491_4f6c_dd1d, 6);
        PIECES_FROM.set(None);
        assert!(IN_PIECES.get() > found.0);
        found
    });
    assert!(used * 3 > all, "{used} of {all}");
}

/// `:a` and `:b` have many neighbours, `:c` has one of its own.
fn hub(n: usize) -> Graph {
    let mut ttl = String::from(
        ":c :p :only . :c :size 1 . :a :size 2 . :b :size 2 . :note :says <<( :x0 :q 0 )>> .",
    );
    for i in 0..n {
        write!(ttl, ":a :p :x{i} . :b :p :x{i} . :x{i} :q {} . ", i % 7).unwrap();
    }
    graph(&ttl)
}

#[test]
fn folded_shapes() {
    let g = hub(50);
    let two_hops = "?a :p ?x . ?b :p ?x";
    for (text, rows) in [
        (format!("SELECT (COUNT(?x) AS ?n) {{ {two_hops} }}"), 1),
        (format!("SELECT (COUNT(DISTINCT ?x) AS ?n) {{ {two_hops} }}"), 1),
        (format!("SELECT ?a (COUNT(*) AS ?n) {{ {two_hops} }} GROUP BY ?a"), 3),
        (format!("SELECT ?a ?b (COUNT(*) AS ?n) {{ {two_hops} }} GROUP BY ?a ?b"), 5),
        (format!("SELECT ?a (COUNT(*) AS ?n) (COUNT(?b) AS ?m) {{ {two_hops} }} GROUP BY ?a ?a"), 3),
        (format!("SELECT ?a (COUNT(DISTINCT ?x) AS ?n) (COUNT(*) AS ?m) {{ {two_hops} }} GROUP BY ?a"), 3),
        (format!("SELECT DISTINCT ?a ?b {{ {two_hops} }}"), 5),
        (format!("SELECT DISTINCT ?b {{ {two_hops} FILTER(?a != ?b) }}"), 2),
        (format!("SELECT DISTINCT ?q {{ {two_hops} . ?x ?q ?v }}"), 1),
        ("SELECT (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v FILTER(?v > 3) }".into(), 1),
        ("SELECT (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v . ?a :size ?s FILTER(?v > ?s) }".into(), 1),
        ("SELECT ?v (COUNT(*) AS ?n) { ?a :p ?x . ?b :p ?y . ?y :q ?v } GROUP BY ?v".into(), 7),
        ("SELECT (COUNT(?x) AS ?n) { ?a :p ?x . ?a :size 2 }".into(), 1),
        ("SELECT (COUNT(?x) AS ?n) { ?a :p ?x . [] :p ?x }".into(), 1),
        ("SELECT ?a (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v . ?x :size ?s } GROUP BY ?a".into(), 0),
        ("SELECT (SUM(?n) AS ?m) { { SELECT ?a (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?a } }".into(), 1),
    ] {
        let (found, used) = check(&g, &text);
        assert!(used, "{text}");
        assert_eq!(found.len(), rows, "{text}");
    }
}

#[test]
fn shapes_that_the_ordinary_plan_keeps() {
    let g = hub(50);
    for text in [
        // Nothing to drop.
        "SELECT DISTINCT ?a ?x ?b { ?a :p ?x . ?b :p ?x }",
        "SELECT ?a ?x (COUNT(*) AS ?n) { ?a :p ?x . ?a :size ?x } GROUP BY ?a ?x",
        "SELECT ?x { ?a :p ?x . ?b :p ?x }",
        // One pattern, or something else than a conjunction.
        "SELECT DISTINCT ?a { ?a :p ?x }",
        "SELECT DISTINCT ?a { ?a :p ?x FILTER(STRLEN(STR(?x)) > 5) }",
        "SELECT DISTINCT ?a ?r { ?a :p ?x . ?r :says <<( ?x :q ?v )>> }",
        "SELECT DISTINCT ?a { ?a :p ?x OPTIONAL { ?b :p ?x } }",
        "SELECT DISTINCT ?a { { ?a :p ?x . ?x :q 1 } UNION { ?a :p ?x . ?x :q 2 } }",
        "SELECT DISTINCT ?a { ?a :p ?x . ?x :q ?v BIND(?v + 1 AS ?w) }",
        "SELECT DISTINCT ?a { ?a :p/:q ?x . ?a :p+ ?y }",
        // Aggregates that read more than a number of solutions.
        "SELECT ?a (SUM(?v) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?a",
        "SELECT ?a (COUNT(?v + 1) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?a",
        "SELECT ?a (COUNT(DISTINCT *) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?a",
        "SELECT ?a (COUNT(*) AS ?n) (MIN(?v) AS ?m) { ?a :p ?x . ?x :q ?v } GROUP BY ?a",
        // Two shared variables, a cycle, a repeated variable.
        "SELECT DISTINCT ?a { ?a :p ?x . ?a ?p ?x . ?x :q ?v }",
        "SELECT (COUNT(*) AS ?n) { ?a ?p ?b . ?b ?q ?c . ?c ?r ?a }",
        "SELECT (COUNT(*) AS ?n) { ?a ?p ?a . ?a :p ?x }",
        // A product of which both sides are read, or compared.
        "SELECT DISTINCT ?a ?v { ?a :p ?x . ?y :q ?v }",
        "SELECT (COUNT(*) AS ?n) { ?a :size ?s . ?y :q ?v FILTER(?s < ?v) }",
        // An unbound variable and a term that the graph doesn't have.
        "SELECT ?z (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?z",
        "SELECT (COUNT(?z) AS ?n) { ?a :p ?x . ?x :q ?v }",
        "SELECT DISTINCT ?a ?z { ?a :p ?x . ?x :q ?v }",
        "SELECT DISTINCT ?a { ?a :p ?x . ?x :none ?v }",
        "SELECT (COUNT(?x) AS ?n) { ?a :p ?x . ?a :size :none }",
        // Five columns.
        "SELECT ?a ?b ?c ?d ?e (COUNT(*) AS ?n) { ?a :size ?b . ?a :size ?c . ?a :size ?d . ?a :size ?e . ?a :p ?x } GROUP BY ?a ?b ?c ?d ?e",
        "SELECT ?a (COUNT(*) AS ?n) { ?a :size ?b . ?a :size ?c . ?a :size ?d . ?a :size ?e . ?a :size ?f FILTER(?b + ?c + ?d + ?e + ?f > 0) } GROUP BY ?a",
        // Filters that read other patterns, or no variable.
        "SELECT DISTINCT ?a { ?a :p ?x . ?x :q ?v FILTER EXISTS { ?b :size ?v } }",
        "SELECT DISTINCT ?a { ?a :p ?x . ?x :q ?v FILTER(?v > 1 && EXISTS { ?b :size ?v }) }",
        "SELECT DISTINCT ?a { ?a :p ?x . ?x :q ?v FILTER(1 = 1) }",
    ] {
        assert!(!check(&g, text).1, "{text}");
    }
    // These have another value at each call.
    for call in [
        "RAND() < 2",
        "STR(UUID()) != STR(?a)",
        "STRUUID() != STR(?a)",
        "isBLANK(BNODE())",
    ] {
        let text =
            format!("SELECT DISTINCT ?a {{ ?a :p ?x . ?x :q ?v FILTER(?v >= 0 && {call}) }}");
        assert!(!check(&g, &text).1, "{text}");
    }
}

/// Many solutions of which most stay can leave in blocks, which only the ordinary plan does.
#[test]
fn large_results_with_few_repeats_can_still_be_streamed() {
    let g = hub(500);
    let hops = "?a :p ?x . ?b :p ?x";
    let few = format!("SELECT DISTINCT ?a ?b {{ {hops} }}");
    let many = format!("SELECT DISTINCT ?a ?x {{ {hops} }}");
    let grouped = format!("SELECT ?a ?x (COUNT(*) AS ?n) {{ {hops} }} GROUP BY ?a ?x");
    let config = stream_pipeline::testing::CONFIG.get();
    for (min_rows, folds) in [(config.min_rows, true), (100, false)] {
        stream_pipeline::testing::CONFIG
            .set(stream_pipeline::testing::Config { min_rows, ..config });
        assert!(check(&g, &few).1);
        assert_eq!(check(&g, &many).1, folds);
        assert!(check(&g, &grouped).1);
    }
}

/// Every column costs time in every row, and every part in every step.
#[test]
fn long_lists_keep_the_ordinary_plan() {
    let g = hub(5);
    for (n, folds) in [(MAX_PARTS, true), (MAX_PARTS + 1, false)] {
        let keys = "?a ".repeat(n);
        let sizes: String = (0..n - 1).map(|i| format!("?a :size ?s{i} . ")).collect();
        for text in [
            format!("SELECT ?a (COUNT(*) AS ?n) {{ ?a :p ?x . ?x :q ?v }} GROUP BY {keys}"),
            format!("SELECT ?a (COUNT(*) AS ?n) {{ ?a :p ?x . {sizes} }} GROUP BY ?a"),
        ] {
            assert_eq!(check(&g, &text).1, folds, "{text}");
        }
    }
}

#[test]
fn counts_that_do_not_fit_are_not_given() {
    let g = hub(100);
    let hops = |n: usize| {
        let body: String = (0..n).map(|i| format!(":a :p ?x{i} . ")).collect();
        format!("SELECT (COUNT(*) AS ?n) {{ {body} }}")
    };
    let limits = QueryBudget {
        max_rows: Some(1000),
        ..QueryBudget::unlimited()
    };
    let (found, used) = rows(&g, &hops(9), &limits);
    assert!(used == 1 && found.unwrap()[0].contains("\"1000000000000000000\""));
    let (found, used) = rows(&g, &hops(10), &limits);
    assert_eq!((found.unwrap_err().contains("max-rows"), used), (true, 1));
}

#[test]
fn limits_hold_and_refuse_nothing_that_fitted() {
    let g = hub(3000);
    let none = QueryBudget::unlimited();
    let limits = |rows, bytes| QueryBudget {
        max_rows: rows,
        max_bytes: bytes,
        ..QueryBudget::unlimited()
    };
    let cell = size_of::<Id>();

    // The rows of the ordinary plan don't fit, their numbers do.
    let count = "SELECT (COUNT(?x) AS ?n) { ?a :p ?x . ?b :p ?x }";
    let small = limits(Some(7000), None);
    assert!(ordinary(|| rows(&g, count, &small))
        .0
        .unwrap_err()
        .contains("max-rows"));
    assert!(rows(&g, count, &small).0.unwrap()[0].contains("\"12001\""));

    // A counted row is wider, so here the ordinary plan has to help.
    let wide = "SELECT DISTINCT ?x ?v { :a :p ?x . ?x :q ?v . ?x :q ?w }";
    let tight = limits(None, Some(3000 * 3 * cell));
    let want = ordinary(|| rows(&g, wide, &tight)).0;
    assert_eq!(want.as_ref().map(Vec::len), Ok(3000));
    assert_eq!(rows(&g, wide, &tight), (want, 1));

    // Twelve numbers make the result wider than the table.
    let numbers: String = (0..12).map(|i| format!("(COUNT(*) AS ?n{i}) ")).collect();
    let text = format!("SELECT ?x {numbers} {{ :a :p ?x . ?x :q ?v }} GROUP BY ?x");
    let tight = limits(None, Some(3000 * 13 * cell - 1));
    assert!(rows(&g, &text, &tight).0.unwrap_err().contains("max-bytes"));

    // A limit stops a table while it grows: from one row, or from one triple.
    for text in [
        "SELECT ?x ?s (COUNT(*) AS ?n) { ?a :p ?x . ?a :size ?s . ?a :size ?t } GROUP BY ?x ?s",
        "SELECT ?x ?p (COUNT(*) AS ?n) { ?x :q ?v . ?x ?p ?w } GROUP BY ?x ?p",
    ] {
        assert_eq!(rows(&g, text, &none).1, 1, "{text}");
        for (rows_most, bytes_most) in [(Some(100), None), (None, Some(100 * 4 * cell))] {
            LAST_SIZE.set(0);
            let (found, _) = rows(&g, text, &limits(rows_most, bytes_most));
            assert!(found.is_err(), "{text}");
            assert!(
                (100..=3 * SIZE_POLL).contains(&LAST_SIZE.get()),
                "{text}: {}",
                LAST_SIZE.get()
            );
        }
    }
}

#[test]
fn modes_that_read_every_solution_keep_the_ordinary_plan() {
    let g = hub(20);
    let text = "SELECT ?a (COUNT(*) AS ?n) { ?a :p ?x . ?x :q ?v } GROUP BY ?a";
    let query = spargebra::SparqlParser::new()
        .parse_query(&format!("{PREFIX}{text}"))
        .unwrap();
    let spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, .. },
        ..
    } = query
    else {
        panic!()
    };
    let mut inner = *inner;
    while let GraphPattern::Extend { inner: below, .. } | GraphPattern::Group { inner: below, .. } =
        inner
    {
        inner = *below;
    }
    let keep = [Variable::new_unchecked("a")];
    let run = |local: &LocalVocab| {
        solutions(&g, local, &inner, &keep, &[], false)
            .unwrap()
            .is_some()
    };
    assert!(run(&LocalVocab::for_dataset(&g)));

    let mut local = LocalVocab::for_dataset(&g);
    local.substitute_exists_domains = true;
    assert!(!run(&local));
    let mut local = LocalVocab::for_dataset(&g);
    let captured: Term = oxrdf::NamedNode::new_unchecked("urn:a").into();
    local
        .correlation
        .insert(Variable::new_unchecked("x"), std::sync::Arc::new(captured));
    assert!(!run(&local));
    {
        let _trace = trace::install();
        assert!(!run(&LocalVocab::for_dataset(&g)));
    }
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    };
    assert!(!budget::with_budget(&strict, || run(
        &LocalVocab::for_dataset(&g)
    )));
    #[cfg(feature = "canonical-answers")]
    {
        let canonical = QueryBudget {
            canonical_answers: true,
            ..QueryBudget::unlimited()
        };
        assert!(!budget::with_budget(&canonical, || run(
            &LocalVocab::for_dataset(&g)
        )));
    }
    #[cfg(feature = "zk")]
    {
        let _recorder = crate::zk::install();
        assert!(!run(&LocalVocab::for_dataset(&g)));
    }
    let hidden = crate::DatasetView {
        base: &g,
        named: Default::default(),
        default: crate::DefaultGraphMode::Empty,
    };
    assert!(crate::query_view(&hidden, &format!("{PREFIX}{text}"))
        .unwrap()
        .rows
        .is_empty());
}

/// Without them some triples are sorted or looked up instead.
fn all_indexes() -> bool {
    sparq_core::store::BUILT.len() == 6
}

/// How often `run` reads the limits.
fn polls(run: impl FnOnce()) -> usize {
    bind_join_run_grouping::count_polls(|limits| budget::with_budget(limits, run))
}

/// One step on its own against a nested loop, and how often it reads the limits.
#[test]
fn every_loop_reads_the_limits() {
    const N: usize = 40 * budget::ROWS_PER_CHECK;
    let g = hub(N);
    let id = |name: &str| {
        g.id_of(&Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!(
            "urn:{name}"
        ))))
        .unwrap()
    };
    let local = LocalVocab::default();
    let [a, p, q, size] = ["a", "p", "q", "size"].map(id);
    let zero = g
        .iter_ids()
        .find(|t| t[1] == q && t[0] == id("x0"))
        .unwrap()[2];
    let v = Variable::new_unchecked("v");
    let filter = Expression::Bound(v.clone());
    let test = |from| {
        vec![Test::new(
            &local,
            &filter,
            vec![v.clone()],
            SmallVec::from_slice(&[from]),
        )]
    };
    let equal: Counted<u64> = (0..N as Id)
        .map(|i| (u64::EMPTY.with(0, a).with(1, i), 1 + i64::from(i % 3)))
        .collect();
    let each: Counted<u64> = (0..N as Id).map(|i| (u64::EMPTY.with(0, i), 2)).collect();
    // `FILTER(?s < 3)` as the scan tests it.
    let below = parse_scan("?s < 3");
    let (patterns, filters) = &below;
    let scans = split_sargable(&g, patterns, filters).0;

    // The predicate is the same in every row, so it joins them all.
    let (key, second, same, object) = (
        From::Table(0),
        From::Table(1),
        From::Triple(1),
        From::Triple(2),
    );
    let (sizes, zeros, hops) = (
        [None, Some(size), None],
        [None, Some(q), Some(zero)],
        [None, Some(p), None],
    );
    let case = |name: &str,
                pattern,
                table: &[(u64, Count)],
                out: &[From],
                distinct,
                tests: Vec<Test>,
                seek,
                expected: std::ops::Range<usize>| {
        let scan = name
            .contains("scan")
            .then(|| scans[0].map(|(_, cmp)| (2, cmp)).unwrap());
        let step = Step {
            pattern,
            estimate: g.store().scan(&pattern).rows.len(),
            scan,
            tests_rows: tests.iter().any(|t| matches!(t.from[0], From::Table(_))),
            tests,
            key: Some(0),
            out: SmallVec::from_slice(out),
            distinct,
        };
        let mut want: BTreeMap<u128, Count> = BTreeMap::new();
        let found = g.store().scan(&pattern);
        let mut triples: Vec<[Id; 3]> = found.rows.iter().map(|t| found.to_spo(t)).collect();
        triples.sort();
        for &(row, n) in table {
            let from = triples.partition_point(|t| t[0] < row.get(0));
            for t in triples[from..].iter().take_while(|t| t[0] == row.get(0)) {
                if step.scan.is_some_and(|(pos, cmp)| !cmp.test_id(&g, t[pos])) {
                    continue;
                }
                let cell = |from: &From| match *from {
                    From::Table(c) => row.get(c),
                    From::Triple(pos) => t[pos],
                };
                let row = out
                    .iter()
                    .enumerate()
                    .fold(u128::EMPTY, |r, (c, from)| r.with(c, cell(from)));
                *want.entry(row).or_insert(0) += n;
            }
        }
        let runner = Runner {
            graph: &g,
            local: &local,
            step: &step,
            terms: 0,
        };
        let triples = if seek {
            Triples::Seek(0)
        } else {
            Triples::new(&g, table.len(), &step).unwrap()
        };
        let mut output = None;
        let found = polls(|| output = runner.part::<u64, u128>(table, &triples).ok());
        assert_eq!(
            output.unwrap().finish(true).unwrap(),
            Vec::from_iter(want),
            "{name}"
        );
        assert!(
            !all_indexes() || expected.contains(&found),
            "{name}: {found}"
        );
    };
    case(
        "keys without a triple",
        zeros,
        &each,
        &[key],
        true,
        vec![],
        false,
        40..50,
    );
    case(
        "keys to look up",
        zeros,
        &each,
        &[key, object],
        true,
        vec![],
        true,
        40..60,
    );
    case(
        "triples that count",
        hops,
        &equal[..1],
        &[key],
        true,
        vec![],
        false,
        0..4,
    );
    case(
        "triples to compare",
        hops,
        &equal[..1],
        &[key],
        true,
        test(object),
        false,
        40..60,
    );
    case(
        "triples that count in a scan",
        hops,
        &equal[..1],
        &[key],
        true,
        vec![],
        false,
        10..20,
    );
    case(
        "triples to scan",
        hops,
        &equal[..1],
        &[same],
        false,
        vec![],
        false,
        10..20,
    );
    case(
        "triples that are read",
        hops,
        &equal[..1],
        &[key, object],
        true,
        vec![],
        false,
        20..30,
    );
    case(
        "triples for one row",
        hops,
        &equal[..1],
        &[key, same],
        false,
        vec![],
        false,
        10..20,
    );
    case(
        "rows for a count",
        sizes,
        &equal,
        &[key],
        false,
        vec![],
        false,
        10..20,
    );
    case(
        "rows that stay apart",
        sizes,
        &equal,
        &[second],
        true,
        vec![],
        false,
        20..30,
    );
    case(
        "rows with a triple",
        sizes,
        &equal,
        &[key, object],
        false,
        vec![],
        false,
        40..60,
    );
    case(
        "rows to compare",
        sizes,
        &equal,
        &[second],
        true,
        test(key),
        false,
        80..100,
    );
    case(
        "many of both",
        hops,
        &equal[..5],
        &[second],
        true,
        test(key),
        false,
        200..300,
    );
    let found = polls(|| Table::Narrow(each.clone()).each(&[0], |_, _| ()).unwrap());
    assert!(found >= 40);

    let mut rows: Vec<usize> = (0..4 * SORT_POLL)
        .map(|i| i.wrapping_mul(0x9e37_79b9) % 1_000_003)
        .collect();
    let mut want = rows.clone();
    want.sort();
    assert!(polls(|| sort(&mut rows, |&n| n).unwrap()) >= 4);
    assert_eq!(rows, want);
}

/// The pattern and the filter of `{ ?r :size ?s FILTER(..) }`.
fn parse_scan(filter: &str) -> (Vec<TriplePattern>, Vec<Expression>) {
    let text = format!("{PREFIX} SELECT * {{ ?r :size ?s FILTER({filter}) }}");
    let query = spargebra::SparqlParser::new().parse_query(&text).unwrap();
    let spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, .. },
        ..
    } = query
    else {
        panic!()
    };
    let (mut patterns, mut filters) = (Vec::new(), Vec::new());
    flatten_conjunction(&inner, &mut patterns, &mut filters);
    (patterns, filters)
}

#[test]
fn equal_rows_add_up_until_the_counter_is_full() {
    let row = |i: Id| u64::EMPTY.with(0, i);
    for terms in [0, 100] {
        let mut output = Output {
            rows: Rows::List(Vec::new()),
            distinct: false,
            width: 1,
            terms,
            poll: SIZE_POLL,
        };
        for round in 1..4 {
            for i in [3, 3, 7, 200, 5, 1, 9, 12, 60, 61] {
                assert!(output.push(row(i), round).is_ok());
            }
        }
        assert!(matches!(
            (&output.rows, terms),
            (Rows::Map(_), 0) | (Rows::Dense(..), 100)
        ));
        assert!(matches!(
            output.push(row(7), Count::MAX),
            Err(Stop::TooMany)
        ));
        let want = [
            (1, 6),
            (3, 12),
            (5, 6),
            (7, 6),
            (9, 6),
            (12, 6),
            (60, 6),
            (61, 6),
            (200, 6),
        ];
        assert_eq!(output.finish(true).unwrap(), want.map(|(i, n)| (row(i), n)));
    }
    let mut output = Output {
        rows: Rows::List(vec![(row(1), 5)]),
        distinct: false,
        width: 1,
        terms: 0,
        poll: SIZE_POLL,
    };
    assert!(matches!(
        output.push(row(1), Count::MAX - 4),
        Err(Stop::TooMany)
    ));
}

#[test]
fn a_few_keys_are_looked_up_where_a_whole_range_costs_more() {
    let plain = hub(2000);
    let packed = hub(2000).into_compressed();
    let mut changed = hub(2000);
    let term = |name: &str| Term::from(oxrdf::NamedNode::new_unchecked(name));
    changed
        .apply_delta(&[[term("urn:a"), term("urn:p"), term("urn:a")]], &[])
        .unwrap();
    for (g, table, seek) in [
        (&plain, 1, !all_indexes()),
        (&plain, 100, false),
        (&packed, 1, true),
        (&packed, 100, false),
        (&changed, 1, true),
        (&changed, 100, false),
    ] {
        let pattern = [None, Some(g.id_of(&term("urn:p")).unwrap()), None];
        let step = Step {
            pattern,
            estimate: 4000,
            scan: None,
            tests: vec![],
            tests_rows: false,
            key: Some(0),
            out: SmallVec::new(),
            distinct: false,
        };
        let triples = Triples::new(g, table, &step).unwrap();
        assert_eq!(matches!(triples, Triples::Seek(0)), seek, "{table}");
    }
}

#[test]
fn a_table_is_held_to_the_limits_before_the_next_step() {
    let g = hub(500);
    let local = LocalVocab::default();
    let p = g
        .id_of(&oxrdf::NamedNode::new_unchecked("urn:p").into())
        .unwrap();
    let step = Step {
        pattern: [None, Some(p), None],
        estimate: 1001,
        scan: None,
        tests: vec![],
        tests_rows: false,
        key: None,
        out: SmallVec::from_slice(&[From::Triple(2)]),
        distinct: false,
    };
    let runner = Runner {
        graph: &g,
        local: &local,
        step: &step,
        terms: 0,
    };
    // A cell and a number take three cells.
    for (max_rows, max_bytes, fits) in [
        (Some(501), None, true),
        (Some(500), None, false),
        (None, Some(501 * 3 * size_of::<Id>()), true),
        (None, Some(501 * 3 * size_of::<Id>() - 1), false),
    ] {
        let limits = QueryBudget {
            max_rows,
            max_bytes,
            ..QueryBudget::unlimited()
        };
        let found =
            budget::with_budget(&limits, || runner.run::<u64, u64>(&[(u64::EMPTY, 1)], true));
        assert_eq!(found.is_ok_and(|rows| rows.len() == 501), fits);
    }
}
