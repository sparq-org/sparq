//! A row or byte cap keeps the fast plans. Each one is run at a cap just
//! below and just above what it holds, against the ordinary plan.
use super::budget::RESTARTS;
use crate::{PreparedQuery, QueryBudget, QueryFailure};
use sparq_core::Graph;
use std::fmt::Write;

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
    assert_eq!(assert_needs_rows(&g, &q("SELECT ?n", near), 40), 40 * 4 * 4);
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
    // Each of the 400 keys and its table entry take more than one word.
    assert!((400 * 16..100 * 300 * 2 * 4).contains(&bytes), "{bytes}");
}

#[test]
fn every_query_form_repeats_with_the_ordinary_plan() {
    // The product has fewer bytes than the keys of the join.
    let g = numbers(1, 300);
    let budget = capped(Cap::Bytes, 300 * 2 * 4);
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
        let below = capped(Cap::Bytes, 300 * 2 * 4 - 1);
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
    let g = numbers(1, 300);
    let q = format!("PREFIX : <urn:> SELECT ?x ?y WHERE {EQUAL}");
    for (bytes, join) in [(300 * 2 * 4, false), (1 << 20, true)] {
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
            3,
        ),
        (
            &subjects,
            "SELECT DISTINCT ?v WHERE { ?s a :T ; :a ?v ; :b ?w }",
            4000,
            3,
        ),
        (
            &subjects,
            "SELECT * WHERE { ?s a :T ; :a ?v ; :b ?w ; :c ?x ; :d ?y }",
            6000,
            5,
        ),
        (
            &likes,
            "SELECT ?p WHERE { ?p :likes ?i . ?i :cat ?c ; :cat :c1 }",
            5400,
            2,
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
    for (left, right, rows, width) in [
        // Keep the rows of one input, by a merge or by a set of keys.
        (
            (&["k"][..], 90, (|i| i + 1) as fn(u32) -> u32, true),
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
    ] {
        let join = |budget: &QueryBudget| {
            workers.install(|| {
                let mut fast = Vec::new();
                RESTARTS.set(0);
                let result = with_query_budget(budget, EbvSemantics::Rec2013, || {
                    let (left, right) = (input(left), input(right));
                    let input = right.rows.as_ptr();
                    BATCHED_PROBE.set(false);
                    DIRECT_SLOTS.set(0);
                    let out = join_bindings(left, right);
                    fast.push(
                        out.rows.as_ptr() == input || BATCHED_PROBE.get() || DIRECT_SLOTS.get() > 0,
                    );
                    check_with_width(out.rows.len(), out.vars.len())
                        .map_err(|_| budget::failure())?;
                    Ok(out.rows)
                });
                assert_eq!(RESTARTS.take(), fast.len() - 1);
                (result, fast)
            })
        };
        let expected = join(&QueryBudget {
            max_rows: Some(rows),
            ..Default::default()
        });
        for (cap, n, cause) in [
            (Cap::Rows, rows, BudgetExceeded::Rows),
            (Cap::Bytes, rows * width * 4, BudgetExceeded::Bytes),
        ] {
            let exceeded = Some(QueryFailure::Budget(cause));
            let ordinary = |n| crate::with_ordinary_plans(|| join(&capped(cap, n)));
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
