//! A row or byte cap keeps the fast plans. Each one is run at a cap just
//! below and just above what it holds, against the ordinary plan.
use super::budget::RESTARTS;
use crate::{PreparedQuery, QueryBudget, QueryFailure};
use sparq_core::Graph;
use std::fmt::Write;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

type Outcome = Result<Vec<String>, QueryFailure>;

#[derive(Clone, Copy, Debug)]
enum Cap {
    Rows,
    Bytes,
}

fn capped(cap: Cap, n: usize) -> QueryBudget {
    match cap {
        Cap::Rows => QueryBudget {
            max_rows: Some(n),
            ..Default::default()
        },
        Cap::Bytes => QueryBudget {
            max_bytes: Some(n),
            ..Default::default()
        },
    }
}

fn run(g: &Graph, q: &PreparedQuery, budget: &QueryBudget) -> Outcome {
    let result = crate::query_prepared_with_budget_detailed(g, q, budget)?;
    let mut bag: Vec<_> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    bag.sort();
    Ok(bag)
}

fn ordinary(g: &Graph, q: &PreparedQuery, budget: &QueryBudget) -> Outcome {
    RESTARTS.set(0);
    let result = crate::with_ordinary_plans(|| run(g, q, budget));
    assert_eq!(RESTARTS.take(), 0);
    result
}

/// A query that succeeds with the ordinary plan must succeed with the same
/// answer. Otherwise it may only succeed if the fast plan stays within the
/// cap, and must fail with the same cause if not. Returns whether it did.
fn fits(g: &Graph, q: &PreparedQuery, cap: Cap, n: usize) -> bool {
    let budget = capped(cap, n);
    let expected = ordinary(g, q, &budget);
    let actual = run(g, q, &budget);
    let restarts = RESTARTS.take();
    assert!(restarts <= 1);
    if restarts == 0 && actual.is_ok() {
        if expected.is_ok() {
            assert_eq!(actual, expected, "{cap:?} {n} {q:?}");
        }
        assert_eq!(
            actual,
            run(g, q, &QueryBudget::unlimited()),
            "{cap:?} {n} {q:?}"
        );
        return true;
    }
    assert_eq!(actual, expected, "{cap:?} {n} {q:?}");
    false
}

/// The smallest cap that the fast plan stays within.
fn need(g: &Graph, q: &PreparedQuery, cap: Cap) -> usize {
    let mut high = 1;
    while !fits(g, q, cap, high) {
        high *= 2;
    }
    let mut low = high / 2;
    while low + 1 < high {
        let mid = low.midpoint(high);
        if fits(g, q, cap, mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    for n in [0, high / 4, high / 2, high - 1] {
        assert!(!fits(g, q, cap, n), "{cap:?} {n} {q:?}");
    }
    for n in [high, high + 1, 2 * high, usize::MAX] {
        assert!(fits(g, q, cap, n), "{cap:?} {n} {q:?}");
    }
    high
}

/// Checks the smallest row cap and returns the smallest byte cap. The
/// ordinary plan fails at both.
fn assert_needs_rows(g: &Graph, q: &str, rows: usize) -> usize {
    let q = prepare(q);
    let bytes = need(g, &q, Cap::Bytes);
    assert_eq!(need(g, &q, Cap::Rows), rows, "{q:?}");
    for (cap, n) in [(Cap::Rows, rows), (Cap::Bytes, bytes)] {
        assert!(
            matches!(
                ordinary(g, &q, &capped(cap, n)),
                Err(QueryFailure::Budget(_))
            ),
            "{cap:?} {n} {q:?}"
        );
    }
    bytes
}

/// The server hands the original algebra to the engine.
fn prepare(q: &str) -> PreparedQuery {
    let q = format!("PREFIX : <urn:> {q}");
    PreparedQuery::from(spargebra::SparqlParser::new().parse_query(&q).unwrap())
}

fn load(mut body: String) -> Graph {
    body.insert_str(0, "@prefix : <urn:> .\n");
    Graph::load_str(&body, "turtle").unwrap()
}

/// 2,000 subjects of one type, 40 of which have the rare predicate.
fn typed_subjects() -> Graph {
    let mut ttl = String::new();
    for i in 0..2000 {
        writeln!(
            ttl,
            ":s{i} a :T ; :tag 't{i}' ; :a {i} ; :b {i} ; :c {i} ; :d {i} ."
        )
        .unwrap();
        writeln!(
            ttl,
            ":x{i} :tag 't{i}' ; :a {i} ; :b {i} ; :c {i} ; :d {i}, :e ."
        )
        .unwrap();
        if i % 50 == 0 {
            writeln!(ttl, ":s{i} :rare {i} .").unwrap();
        }
    }
    load(ttl)
}

#[test]
fn predicate_filter_holds_only_its_matches() {
    let g = typed_subjects();
    // Three ids for each of the 40 matches.
    for q in [
        "SELECT ?s WHERE { ?s a :T ; ?p ?v FILTER(?p = :rare) }",
        "SELECT ?v WHERE { ?s ?p ?v . ?s a :T FILTER(?p = :rare) }",
    ] {
        assert_eq!(assert_needs_rows(&g, q, 40), 40 * 3 * 4);
    }
}

#[test]
fn literal_seed_holds_only_its_matches() {
    let g = typed_subjects();
    // The ordinary plan starts with the 2,000 subjects of the type.
    // Only :s7 and :x7 have the value, which one of them joins.
    let q = "SELECT ?s WHERE { ?s :tag ?v ; a :T FILTER(?v = 't7') }";
    assert_eq!(assert_needs_rows(&g, q, 2), 2 * 4);

    // Both spellings of true count, out of more flags than subjects.
    let mut ttl = String::new();
    for i in 0..2000 {
        writeln!(ttl, ":s{i} a :T . :x{i} :flag false . :y{i} :flag false .").unwrap();
    }
    for i in 0..10 {
        writeln!(ttl, ":s{i} :flag true .").unwrap();
        writeln!(
            ttl,
            ":s1{i} :flag '1'^^<{}> .",
            oxrdf::vocab::xsd::BOOLEAN.as_str()
        )
        .unwrap();
    }
    let q = "SELECT ?s WHERE { ?s :flag ?v ; a :T FILTER(?v = true) }";
    let g = load(ttl);
    let q = prepare(q);
    assert_eq!(need(&g, &q, Cap::Rows), 20);
    assert_eq!(need(&g, &q, Cap::Bytes), 20 * 2 * 4);
}

#[test]
fn filtered_union_holds_only_paths_from_the_key() {
    let graph = |documents| {
        let mut ttl = String::from(":key a :T ; :id 1 ; :name 0 . ");
        for i in 0..documents {
            writeln!(
                ttl,
                ":d{i} :by :a{i}, :b{i} . :a{i} :name {i} . :b{i} :name {i} ."
            )
            .unwrap();
            if i % (documents / 10) == 0 {
                writeln!(ttl, ":d{i} :by :key .").unwrap();
            }
        }
        load(ttl)
    };
    let near = "?d :by ?s, ?a . ?a :name ?n FILTER(?a != ?s)";
    let far = "?d :by ?s, ?a . ?e :by ?a, ?b . ?b :name ?n
               FILTER(?a != ?s && ?d != ?e && ?a != ?b && ?b != ?s)";
    let q = |form: &str, other: &str| {
        format!("{form} WHERE {{ ?s a :T ; :id 1 . {{ {near} }} UNION {{ {other} }} }}")
    };
    let g = graph(500);
    // The 10 documents have 20 other authors. Each arm finds them all.
    let two = prepare(&q("SELECT ?n", near));
    assert_eq!(
        [need(&g, &two, Cap::Rows), need(&g, &two, Cap::Bytes)],
        [40, 40 * 4 * 4]
    );
    // This arm joins each of them with all three authors of the document.
    assert_eq!(assert_needs_rows(&g, &q("SELECT ?n", far), 60), 60 * 5 * 4);
    // Ranges of this size are probed for a single path first.
    let g = graph(5000);
    assert_eq!(assert_needs_rows(&g, &q("ASK", far), 1), 4 * 4);
}

/// Two sets of numbers, which share every third one.
fn numbers(left: usize, right: usize) -> Graph {
    let mut ttl = String::new();
    for i in 0..left {
        writeln!(ttl, ":l :p {} .", 3 * i).unwrap();
    }
    for i in 0..right {
        writeln!(ttl, ":r :q {i}.0 .").unwrap();
    }
    load(ttl)
}

const EQUAL: &str = "{ :l :p ?x . :r :q ?y FILTER(?x = ?y) }";

#[test]
fn value_join_holds_its_inputs_and_keys_instead_of_the_product() {
    let g = numbers(100, 300);
    let bytes = assert_needs_rows(&g, &format!("SELECT ?x ?y WHERE {EQUAL}"), 300);
    // The smaller side has an index entry of several words for each row.
    assert!((100 * 24..100 * 300 * 2 * 4).contains(&bytes), "{bytes}");
}

#[test]
fn every_query_form_repeats_with_the_ordinary_plan() {
    // The product has fewer bytes than the index of the join.
    let g = numbers(4, 4);
    let budget = capped(Cap::Bytes, 4 * 4 * 2 * 4);
    let unlimited = QueryBudget::unlimited();
    let select = format!("PREFIX : <urn:> SELECT ?x ?y WHERE {EQUAL}");
    let form = |form: &str| select.replace("SELECT ?x ?y", form);
    let json = |b: &QueryBudget| {
        let mut out = String::new();
        crate::query_json_stream_with_budget(&g, &select, b, |chunk| {
            out.push_str(&chunk);
            std::ops::ControlFlow::Continue(())
        })
        .map(|()| out)
    };
    type Run<'a> = &'a dyn Fn(&QueryBudget) -> Result<String, String>;
    let runs: [Run; 7] = [
        &|b| crate::query_with_budget(&g, &select, b).map(|r| format!("{:?}", r.rows)),
        &|b| crate::query_json_with_budget(&g, &select, b),
        &|b| crate::query_json_chunks_with_budget(&g, &select, b).map(|c| c.concat()),
        &json,
        &|b| crate::count_with_budget(&g, &select, b).map(|n| n.to_string()),
        &|b| {
            crate::construct_ntriples_with_budget(
                &g,
                &form("CONSTRUCT { ?x :is ?y . :l :is ?y }"),
                b,
            )
        },
        &|b| crate::describe_with_budget(&g, &form("DESCRIBE ?x :l"), b).map(|t| format!("{t:?}")),
    ];
    for (i, run) in runs.iter().enumerate() {
        let expected = run(&unlimited);
        assert!(expected.is_ok());
        RESTARTS.set(0);
        assert_eq!(run(&budget), expected, "{i}");
        assert_eq!(RESTARTS.take(), 1, "{i}");
        // One byte less is too little for the ordinary plan as well.
        let below = capped(Cap::Bytes, 4 * 4 * 2 * 4 - 1);
        assert_eq!(
            run(&below),
            crate::with_ordinary_plans(|| run(&below)),
            "{i}"
        );
        assert_eq!(
            run(&below).unwrap_err(),
            "query budget exceeded (max-bytes)",
            "{i}"
        );
    }
}

#[test]
fn explain_analyze_shows_the_plan_that_decided() {
    let g = numbers(4, 4);
    let q = format!("PREFIX : <urn:> SELECT ?x ?y WHERE {EQUAL}");
    for (bytes, join) in [(4 * 4 * 2 * 4, false), (1 << 20, true)] {
        let plan = crate::explain_analyze_with_budget(&g, &q, &capped(Cap::Bytes, bytes)).unwrap();
        assert_eq!(plan.contains("component value join"), join, "{plan}");
        assert_eq!(plan.matches("Plan:").count(), 1, "{plan}");
    }
}

#[test]
fn unmatched_optionals_never_hold_their_matches() {
    // 200 documents with 3 tags and 5 references each. In all but 20 of
    // them, the first reference is used 5 times.
    let mut ttl = String::new();
    for i in 0..200 {
        writeln!(ttl, ":d{i} a :T ; :tag 1, 2, 3 .").unwrap();
        for r in 0..5 {
            writeln!(ttl, ":d{i} :ref :r{i}_{r} .").unwrap();
            writeln!(ttl, ":r{i}_{r} :in :b{i} ; :from {r} ; :to {r} .").unwrap();
        }
        for u in 0..if i % 10 == 0 { 0 } else { 5 } {
            writeln!(ttl, ":r{i}_0 :use :u{i}_{u} .").unwrap();
            writeln!(ttl, ":u{i}_{u} :x {u} ; :y {u} ; :z {u} .").unwrap();
        }
    }
    let g = load(ttl);
    let refs = "?d :ref ?r . ?r :in ?b ; :from ?m ; :to ?n";
    let uses = "?r :use ?u . ?u :x ?x ; :y ?y ; :z ?z";
    for (q, ids) in [
        // The 1,000 references are held, but not their join with the tags.
        (
            format!("?d a :T ; :tag ?t OPTIONAL {{ {refs} }} FILTER(!BOUND(?r))"),
            5,
        ),
        // Nor the join of the references with the 900 uses.
        (
            format!(
                "?d a :T OPTIONAL {{ {refs} OPTIONAL {{ {uses} }} FILTER(!BOUND(?u)) }}
                 FILTER(!BOUND(?r))"
            ),
            5,
        ),
    ] {
        let q = format!("SELECT ?d WHERE {{ {q} }}");
        assert_eq!(assert_needs_rows(&g, &q, 1000), 1000 * ids * 4, "{q}");
    }
}

/// 3,000 people who like 5,400 items in all. Only 30 have a city.
fn likes() -> Graph {
    let mut ttl = String::new();
    for i in 0..3000 {
        let (a, b, age, cat) = (i % 700, i % 300, i % 90, i % 20);
        writeln!(
            ttl,
            ":p{i} :likes :i{a}, :i{b} ; :age {age} . :i{i} :cat :c{cat} ."
        )
        .unwrap();
        if i % 100 == 0 {
            writeln!(ttl, ":p{i} :city :x .").unwrap();
        }
    }
    load(ttl)
}

#[test]
fn projected_joins_charge_each_scan_and_join() {
    use super::bind_join_run_grouping::DP_PLAN;
    let (subjects, likes) = (typed_subjects(), likes());
    for (g, q, rows, ids) in [
        // The rows of the largest input or join, at its width.
        (
            &subjects,
            "SELECT ?v WHERE { ?s a :T ; :a ?v ; :rare ?w }",
            40,
            3,
        ),
        (
            &subjects,
            "SELECT ?v WHERE { ?s a :T ; :a ?v ; :b ?w }",
            4000,
            2,
        ),
        (
            &subjects,
            "SELECT DISTINCT ?v WHERE { ?s a :T ; :a ?v ; :b ?w }",
            4000,
            2,
        ),
        (
            &subjects,
            "SELECT * WHERE { ?s a :T ; :a ?v ; :b ?w ; :c ?x ; :d ?y }",
            6000,
            2,
        ),
        (
            &likes,
            "SELECT ?p WHERE { ?p :likes ?i . ?i :cat ?c ; :cat :c1 }",
            270,
            3,
        ),
        (
            &likes,
            "SELECT ?p ?c WHERE { ?p :likes ?i ; :age ?a . ?i :cat ?c }",
            5400,
            4,
        ),
        (
            &likes,
            "SELECT ?p ?c WHERE { ?p :city :x ; :likes ?i . ?i :cat ?c }",
            54,
            3,
        ),
    ] {
        let q = prepare(q);
        assert_eq!(need(g, &q, Cap::Rows), rows, "{q:?}");
        assert_eq!(need(g, &q, Cap::Bytes), rows * ids * 4, "{q:?}");
        let budget = capped(Cap::Rows, rows);
        let _ = ordinary(g, &q, &budget);
        DP_PLAN.take();
        run(g, &q, &budget).unwrap();
        assert_eq!(RESTARTS.take(), 0);
        assert!(DP_PLAN.take().is_some(), "{q:?}");
    }
}

#[cfg(feature = "parallel")]
#[test]
fn fast_joins_charge_their_output() {
    use super::budget::{self, check_with_width, with_query_budget};
    use super::wcoj::indexed_probe_tests::BATCHED_PROBE;
    use super::wcoj_tests::DIRECT_SLOTS;
    use super::{join_bindings, Bindings, Row, PAR_THRESHOLD};
    use crate::{BudgetExceeded, EbvSemantics};

    type Input = (&'static [&'static str], usize, fn(u32) -> u32, bool);
    let input = |(names, rows, key, sorted): Input| {
        let vars: Vec<_> = names
            .iter()
            .map(|&v| spargebra::term::Variable::new(v).unwrap())
            .collect();
        let rows = (0..rows as u32)
            .map(|i| Row::from_slice(&[key(i), i + 1, 7][..names.len()]))
            .collect();
        let sorted_by = sorted.then(|| vars[0].clone());
        Bindings::new(vars, rows, sorted_by)
    };
    let workers = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let cases: [(Input, Input, usize, usize); 4] = [
        // Keep the rows of one input, by a merge or by a set of keys.
        (
            (&["k"], 90, |i| i + 1, true),
            (&["k", "v"], 200, |i| i / 2 + 1, true),
            180,
            2,
        ),
        (
            (&["k"], 90, |i| 90 - i, false),
            (&["k", "v"], PAR_THRESHOLD, |i| i % 100 + 1, false),
            45_000,
            2,
        ),
        // Probe unique keys in batches.
        (
            (&["k", "a"], 90, |i| i + 1, false),
            (&["k", "v"], 1000, |i| i % 100 + 1, false),
            900,
            3,
        ),
        // Look up dense keys in an array.
        (
            (&["k", "a"], PAR_THRESHOLD, |i| i + 1, false),
            (&["k", "v"], PAR_THRESHOLD, |i| i + 101, false),
            PAR_THRESHOLD - 100,
            3,
        ),
    ];
    for (left, right, rows, width) in cases {
        let join = |budget: &QueryBudget| {
            workers.install(|| {
                let mut fast = Vec::new();
                RESTARTS.set(0);
                let result = with_query_budget(budget, EbvSemantics::Rec2013, true, || {
                    let (left, right) = (input(left), input(right));
                    let input = right.rows.as_ptr();
                    BATCHED_PROBE.set(false);
                    DIRECT_SLOTS.set(0);
                    let out = join_bindings(left, right);
                    // The key filter discards its buffer on failure.
                    let replanned = budget::replanned();
                    if budget::failure().is_none() {
                        assert_eq!(
                            out.rows.as_ptr() == input
                                || BATCHED_PROBE.get()
                                || DIRECT_SLOTS.get() > 0,
                            replanned
                        );
                    }
                    fast.push(replanned);
                    check_with_width(out.rows.len(), out.vars.len())
                        .map_err(|_| budget::failure())?;
                    Ok(out.rows)
                });
                assert_eq!(RESTARTS.take(), fast.len() - 1);
                (result, fast)
            })
        };
        let ordinary =
            |limit: &QueryBudget| workers.install(|| crate::with_ordinary_plans(|| join(limit)));
        let expected = ordinary(&capped(Cap::Rows, rows));
        for (cap, n, cause) in [
            (Cap::Rows, rows, BudgetExceeded::Rows),
            (Cap::Bytes, rows * width * 4, BudgetExceeded::Bytes),
        ] {
            let exceeded = Some(QueryFailure::Budget(cause));
            let ordinary = |n| ordinary(&capped(cap, n));
            // The other plan first, then the ordinary one, or just that.
            assert_eq!(join(&capped(cap, n)), (expected.0.clone(), vec![true]));
            assert_eq!(
                join(&capped(cap, n - 1)),
                (Err(exceeded.clone()), vec![true, false])
            );
            assert_eq!(
                join(&capped(cap, 64)),
                (Err(exceeded.clone()), vec![true, false])
            );
            assert_eq!(ordinary(n), (expected.0.clone(), vec![false]));
            assert_eq!(ordinary(n - 1), (Err(exceeded), vec![false]));
        }
        assert_eq!(expected.0.unwrap().len(), rows);
    }
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_filter_retries_a_worker_value_join() {
    use super::PAR_THRESHOLD;

    // Only one FILTER row evaluates the pattern. Its two parts look equally
    // small. The product plan starts with the first small scan, and finds that
    // :r leads to no values. The value join starts with the part of the first
    // pattern, and has to hold the values of :l. The outer scan has no join.
    let mut ttl = String::new();
    for i in 0..10 {
        writeln!(ttl, ":l :a :l{i} . :r :b :r{i} . :other :q {i}, 1{i} .").unwrap();
    }
    for i in 0..3 * PAR_THRESHOLD {
        writeln!(ttl, ":l{} :p {i} .", i % 10).unwrap();
    }
    for i in 0..PAR_THRESHOLD {
        writeln!(ttl, ":o :v {i} .").unwrap();
    }
    let g = load(ttl);
    // One computed term in the worker's local vocabulary. Charging it
    // twice would exhaust even the ordinary attempt when the worker joins.
    let text = "x".repeat(PAR_THRESHOLD * 4);
    let term = size_of::<oxrdf::Term>() + text.len() + oxrdf::vocab::xsd::STRING.as_str().len();
    let q = prepare(&format!(
        "SELECT ?i WHERE {{ :o :v ?i
          FILTER(IF(?i = 0, NOT EXISTS {{ BIND('{text}' AS ?k)
            {{ ?s :p ?x . :r :b ?t . ?t :q ?y . :l :a ?s FILTER(?x = ?y) }} }}, false)) }}"
    ));
    let budget = capped(Cap::Bytes, PAR_THRESHOLD * 4 * 4 + term);
    rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap()
        .install(|| {
            let expected = ordinary(&g, &q, &budget).unwrap();
            assert_eq!(expected.len(), 1);
            assert_eq!(run(&g, &q, &budget).unwrap(), expected);
            assert_eq!(RESTARTS.take(), 1);
        });
}

#[cfg(feature = "parallel")]
#[test]
fn successful_workers_can_exceed_the_byte_cap_together() {
    use super::{budget, WorkerState};

    RESTARTS.set(0);
    budget::with_query_budget(&capped(Cap::Bytes, 10), Default::default(), true, || {
        let state = WorkerState::capture();
        // Hold both guards before charging so each sees the same starting
        // balance. Only finish sees the sum.
        let first = state.enter();
        let second = state.enter();
        let charge = || {
            budget::add_bytes(if budget::keep_ordinary_plan() { 5 } else { 6 });
            budget::check(0).unwrap();
        };
        charge();
        drop(second);
        charge();
        drop(first);
        state.finish(Ok(()))
    })
    .unwrap();
    assert_eq!(RESTARTS.take(), 1);
}

/// The left side is evaluated before a join whose index exceeds this cap.
/// The ordinary product fits. A retry would run the callback twice.
fn assert_single_evaluation(parser: spargebra::SparqlParser, left: &str, calls: &AtomicUsize) {
    let g = numbers(4, 4);
    for first in [left.to_owned(), format!("FILTER EXISTS {{ {left} }}")] {
        let text = format!(
            "PREFIX : <urn:> SELECT ?x WHERE {{ {{ {first} }} {{ SELECT ?x ?y WHERE {EQUAL} }} }}"
        );
        let q = PreparedQuery::from(parser.clone().parse_query(&text).unwrap());
        // The left side can leave a term behind, which takes space as well.
        let budget = (4 * 4 * 2 * 4..)
            .map(|bytes| capped(Cap::Bytes, bytes))
            .find(|budget| ordinary(&g, &q, budget).is_ok())
            .unwrap();
        calls.store(0, Ordering::Relaxed);
        let expected = ordinary(&g, &q, &budget).unwrap();
        assert_eq!(expected.len(), 2);
        let count = calls.swap(0, Ordering::Relaxed);
        assert_eq!(count, 1);
        assert_eq!(run(&g, &q, &budget).unwrap(), expected);
        assert_eq!(calls.swap(0, Ordering::Relaxed), count, "{first}");
        assert_eq!(RESTARTS.take(), 0, "{first}");
    }
}

#[test]
fn registered_functions_are_not_repeated() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut registry = crate::FunctionRegistry::new();
    registry.register("urn:once", move |args| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(args[0].clone())
    });
    crate::with_functions(&registry, || {
        assert_single_evaluation(
            spargebra::SparqlParser::new(),
            "BIND(:once(1) AS ?v)",
            &calls,
        );
    });
}

#[cfg(feature = "service-local")]
#[test]
fn local_services_are_not_repeated() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut registry = crate::LocalServiceRegistry::new();
    registry.register("urn:once", move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(crate::LocalServiceRows::new(vec![], vec![vec![]]))
    });
    crate::with_local_services(&registry, || {
        assert_single_evaluation(
            spargebra::SparqlParser::new(),
            "SERVICE :once { ?s :a ?o }",
            &calls,
        );
    });
}

#[cfg(feature = "window-functions")]
#[test]
fn registered_aggregates_are_not_repeated() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut registry = crate::CustomAggregateRegistry::new();
    registry.register("urn:once", move |args| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(args[0].clone())
    });
    let parser = spargebra::SparqlParser::new()
        .with_custom_aggregate_function(oxrdf::NamedNode::new("urn:once").unwrap());
    let left = "SELECT (:once(?a) AS ?v) WHERE { VALUES ?a { 1 } }";
    let q = parser
        .clone()
        .parse_query(&format!("PREFIX : <urn:> {left}"))
        .unwrap();
    assert!(super::budget::repeatable(&capped(Cap::Bytes, 100), &q));
    crate::with_aggregates(&registry, || {
        assert_single_evaluation(parser, left, &calls);
    });
}

#[test]
fn repeatability_follows_registry_dispatch_only_under_a_cap() {
    let mut registry = crate::FunctionRegistry::new();
    for iri in [
        "urn:once",
        super::MULTIPLICITY_FN_IRI,
        oxrdf::vocab::xsd::INTEGER.as_str(),
    ] {
        registry.register(iri, |_| unreachable!());
    }
    crate::with_functions(&registry, || {
        for (expr, repeatable) in [
            ("STR(?s)", true),
            (":unknown(?s)", true),
            ("<http://www.w3.org/2001/XMLSchema#integer>(?s)", true),
            ("<http://www.w3.org/2001/XMLSchema#integer>(?s, 1)", false),
            ("<urn:sparq:fn:multiplicity>()", true),
            (
                "EXISTS { GRAPH :g { SELECT (:once(?s) AS ?v) WHERE {} } }",
                false,
            ),
            ("EXISTS { GRAPH :g { SERVICE SILENT :remote {} } }", false),
        ] {
            let q = prepare(&format!("ASK {{ FILTER({expr}) }}"));
            for cap in [Cap::Rows, Cap::Bytes] {
                assert_eq!(
                    super::budget::repeatable(&capped(cap, 10), q.query()),
                    repeatable,
                    "{expr}"
                );
            }
            assert!(super::budget::repeatable(
                &QueryBudget::unlimited(),
                q.query()
            ));
        }
    });
}

#[cfg(feature = "parallel")]
#[test]
fn string_scan_holds_the_requested_prefix_before_projection() {
    let mut ttl = String::new();
    for i in 0..super::PAR_THRESHOLD {
        writeln!(ttl, ":s{i} :tag 't{}' .", i % 73).unwrap();
    }
    let g = load(ttl);
    if !g.store().has_perm(sparq_core::store::Perm::Pso) {
        return;
    }
    for order in ["ASC", "DESC"] {
        let text =
            format!("SELECT ?s WHERE {{ ?s :tag ?v }} ORDER BY {order}(?v) OFFSET 4 LIMIT 3");
        assert_eq!(assert_needs_rows(&g, &text, 7), 7 * 2 * 4);
        let q = prepare(&text);
        let query = |n| crate::query_prepared_with_budget(&g, &q, &capped(Cap::Rows, n)).unwrap();
        let expected = crate::with_ordinary_plans(|| query(g.len()));
        assert_eq!(query(7).rows, expected.rows);
    }
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn group_scan_holds_groups_and_their_lookup() {
    let mut ttl = String::new();
    for i in 0..300 {
        writeln!(ttl, ":s{i} :p {} .", i % 10).unwrap();
    }
    let g = load(ttl);
    // One dense slot, first row number and counter per group.
    let text = "SELECT ?v (COUNT(?s) AS ?n) WHERE { ?s :p ?v } GROUP BY ?v";
    assert_eq!(assert_needs_rows(&g, text, 10), 10 * 3 * 4);
    // A pair of keys needs a hash table entry instead of one dense slot.
    let text = "SELECT ?v (COUNT(?s) AS ?n) WHERE { ?s ?p ?v } GROUP BY ?v ?p";
    assert_eq!(assert_needs_rows(&g, text, 10), 10 * 5 * 4);
    // Both keep group numbers. DISTINCT also lays out the members.
    for (fold, bytes) in [("SUM(?v)", 300 * 4 + 12), ("SUM(DISTINCT ?v)", 300 * 8 + 8)] {
        let q = prepare(&format!("SELECT ({fold} AS ?n) WHERE {{ ?s :p ?v }}"));
        assert_eq!(need(&g, &q, Cap::Bytes), bytes);
    }
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn group_scan_polls_before_finishing_and_accounts_for_empty_input() {
    use super::bind_join_run_grouping::cancel_at;
    let g = numbers(4096, 1);
    let q = prepare("SELECT ?x (COUNT(*) AS ?n) WHERE { :l :p ?x } GROUP BY ?x");
    cancel_at(2048..2049, 0, |budget| {
        let mut limit = budget.clone();
        limit.max_rows = Some(4096);
        assert_eq!(
            run(&g, &q, &limit),
            Err(QueryFailure::Budget(crate::BudgetExceeded::Cancelled))
        );
    });

    // No :q triples for :l. There is still one group and a sum state.
    let q = prepare("SELECT (SUM(?x) AS ?n) WHERE { :l :q ?x }");
    assert_eq!(need(&g, &q, Cap::Bytes), 4 + 8);
}

#[cfg(not(feature = "vectorized"))]
#[test]
fn grouped_scan_charges_members_and_keeps_streaming_folds() {
    let mut ttl = String::new();
    for i in 0..32 {
        writeln!(ttl, ":s{i} :p {i} ; :name 'v{i}' .").unwrap();
    }
    let g = load(ttl);
    let limit = capped(Cap::Rows, 8);
    for (predicate, fold, retries) in [
        ("p", "SUM(DISTINCT ?v)", 1),
        ("name", "MIN(?v)", 1),
        ("name", "MAX(?v)", 1),
        ("name", "GROUP_CONCAT(?v)", 0),
    ] {
        let q = prepare(&format!("SELECT ({fold} AS ?n) {{ ?s :{predicate} ?v }}"));
        let expected = ordinary(&g, &q, &limit);
        assert_eq!(
            expected,
            Err(QueryFailure::Budget(crate::BudgetExceeded::Rows))
        );
        assert_eq!(run(&g, &q, &limit), expected, "{fold}");
        assert_eq!(RESTARTS.take(), retries, "{fold}");
    }
    for fold in ["COUNT(?v)", "SUM(?v)"] {
        let q = prepare(&format!("SELECT ({fold} AS ?n) {{ ?s :p ?v }}"));
        assert_eq!(
            run(&g, &q, &limit).unwrap(),
            run(&g, &q, &QueryBudget::unlimited()).unwrap()
        );
        assert_eq!(RESTARTS.take(), 0);
    }
}

#[test]
fn limited_exists_and_integer_order_keep_the_input_boundary() {
    use super::{exists_join::BATCHED, order_keys::READS};
    use crate::BudgetExceeded;

    let g = numbers(512, 0);
    for suffix in ["", "LIMIT 17"] {
        let q = prepare(&format!(
            "SELECT ?x {{ :l :p ?x FILTER EXISTS {{ :l :p ?x }} }} ORDER BY DESC(?x) {suffix}"
        ));
        let ordered = |limit: &QueryBudget| {
            crate::query_prepared_with_budget_detailed(&g, &q, limit).map(|r| r.rows)
        };
        BATCHED.set(0);
        let expected = ordered(&QueryBudget::unlimited()).unwrap();
        assert_eq!(expected.len(), if suffix.is_empty() { 512 } else { 17 });
        assert!(BATCHED.take() > 0);
        for (cap, count, cause) in [
            (Cap::Rows, 512, BudgetExceeded::Rows),
            (
                Cap::Bytes,
                512 * size_of::<super::Id>(),
                BudgetExceeded::Bytes,
            ),
        ] {
            let limit = capped(cap, count);
            assert_eq!(
                crate::with_ordinary_plans(|| ordered(&limit)).unwrap(),
                expected
            );
            READS.set(0);
            assert_eq!(ordered(&limit).unwrap(), expected);
            assert!(READS.take() >= 512);
            assert_eq!(BATCHED.take(), 0);
            assert_eq!(
                ordered(&capped(cap, count - 1)),
                Err(QueryFailure::Budget(cause))
            );
        }
    }
}

#[test]
fn declined_plans_do_not_retry() {
    use super::bind_join_run_grouping::RANGE_CHECKED;
    let check = |g: &Graph, text: &str, rows, bytes| {
        let q = prepare(text);
        for limit in [capped(Cap::Rows, rows), capped(Cap::Bytes, bytes)] {
            let expected = ordinary(g, &q, &limit);
            assert!(expected.is_err(), "{text}");
            assert_eq!(run(g, &q, &limit), expected, "{text}");
            assert_eq!(RESTARTS.take(), 0, "{text}");
        }
    };
    let g = load(":a :p 1,2,3,4 ; :q 3,4,5,6 . :b :p 5 ; :q 7 .".to_owned());
    RANGE_CHECKED.take();
    for (q, rows, bytes) in [
        ("SELECT * { ?a :p ?x . ?b :q ?y FILTER(?x < ?y) }", 6, 48),
        ("SELECT * { ?a :p ?x . ?b :q ?y }", 6, 48),
        ("SELECT * { ?a :p ?x FILTER(?x > 1) }", 2, 8),
        ("SELECT * { ?a :p ?x } ORDER BY ?x LIMIT 1", 2, 8),
        ("SELECT * { ?a :p ?x . ?b ?p ?y FILTER(?p = :q) }", 2, 8),
        ("SELECT ?x ?y { ?s :p ?x . ?s :q ?y }", 6, 48),
        ("SELECT * { ?a :p ?x . ?b :q ?y . ?c :p ?z }", 6, 48),
    ] {
        check(&g, q, rows, bytes);
    }
    assert!(!RANGE_CHECKED.take());

    // The decimal rounds in the float tier, so the equality stays residual.
    let mut ttl = String::new();
    for i in 1..=9 {
        writeln!(
            ttl,
            ":s :p '1.10000000{i}'^^<{}> .",
            oxrdf::vocab::xsd::FLOAT.as_str()
        )
        .unwrap();
    }
    check(&load(ttl), "SELECT * { ?s :p ?v FILTER(?v = 1.1) }", 2, 8);

    #[cfg(feature = "parallel")]
    check(
        &numbers(super::PAR_THRESHOLD, 0),
        "SELECT * { ?s :p ?o } ORDER BY ?o LIMIT 1",
        2,
        8,
    );

    let projected = "SELECT ?x { ?s :p ?x ; :q ?y ; :p ?z FILTER(?x > 0) }";
    crate::with_dp_planner_budget(1, || {
        check(&g, "SELECT * { ?s :p ?x ; :q ?y ; :p ?z }", 6, 48);
        check(&g, projected, 6, 48);
    });
}

#[test]
fn projected_join_can_retry_after_enumeration() {
    // Different leading subjects keep the ordered leaf merge from
    // requesting a retry of its own. The first scan exceeds either cap.
    let g = load(":a :p 1,2,3,4 ; :q 3,4,5,6 .".to_owned());
    let q = prepare("SELECT ?x { ?a :p ?x . ?b :q ?x . ?c :p ?x . ?d :q ?x FILTER(?x > 0) }");
    for limit in [capped(Cap::Rows, 1), capped(Cap::Bytes, 8)] {
        let expected = ordinary(&g, &q, &limit);
        assert!(expected.is_err());
        assert_eq!(run(&g, &q, &limit), expected);
        assert_eq!(RESTARTS.take(), 1);
    }
}

#[test]
fn value_join_charges_the_last_product_before_filtering() {
    let g = load(
        ":a :p 1,2,3 ; :q 1,2,3 ; :r 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20 ."
            .to_owned(),
    );
    let q = prepare("SELECT ?x { :a :p ?x ; :q ?y ; :r ?z FILTER(?x = ?y && ?x > ?z) }");
    assert_eq!(run(&g, &q, &QueryBudget::unlimited()).unwrap().len(), 3);
    assert_eq!(need(&g, &q, Cap::Rows), 60);
    assert_eq!(need(&g, &q, Cap::Bytes), 60 * 3 * size_of::<super::Id>());
}

/// A change that is not compacted yet must not cost a query its cap.
#[test]
fn pending_changes_keep_the_smallest_caps() {
    let mut ttl = String::new();
    for i in 0..300 {
        let (a, b, c) = (i % 40, i % 30, i % 7);
        writeln!(
            ttl,
            ":p{i} :likes :i{a}, :i{b} ; :age {c} ; :a {i} ; :b {i} ."
        )
        .unwrap();
        writeln!(ttl, ":i{a} :cat :c{c} .").unwrap();
    }
    ttl.push_str(":p1 :last :x .");
    let g = load(ttl);
    // Whichever predicate comes last in the index, its rows end in a change.
    let insert: Vec<_> = ["likes", "age", "a", "b", "cat", "last"]
        .iter()
        .map(|p| format!("<urn:new> <urn:{p}> <urn:newer> ."))
        .chain(["<urn:new> <urn:likes> <urn:i1> .".into()])
        .collect();
    let insert = insert.join("\n");
    let delete = "<urn:p2> <urn:likes> <urn:i2> .";
    for (pending, fresh, _) in super::pending_cases(&g, &insert, delete) {
        for text in [
            "SELECT DISTINCT ?p WHERE { ?s ?p ?o } LIMIT 3",
            "SELECT DISTINCT ?p WHERE { ?s :last ?x . ?s ?p ?o }",
            "SELECT ?p ?c WHERE { ?p :likes ?i . ?i :cat ?c }",
            "SELECT ?q WHERE { :p1 :likes ?i . ?q :likes ?i }",
            "SELECT * WHERE { ?s :likes ?i ; :a ?a ; :b ?b }",
            "SELECT ?v (COUNT(*) AS ?n) WHERE { ?s :age ?v } GROUP BY ?v",
        ] {
            let q = prepare(text);
            for cap in [Cap::Rows, Cap::Bytes] {
                assert_eq!(
                    need(&pending, &q, cap),
                    need(&fresh, &q, cap),
                    "{cap:?} {text}"
                );
            }
        }
    }
}
