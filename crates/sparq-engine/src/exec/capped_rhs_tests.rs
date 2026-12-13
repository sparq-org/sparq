use super::*;
use std::cell::{Cell, RefCell};

thread_local! {
    // Calls, blocks, scans, binds, GOO picks, retained builds, cached probes.
    static WORK: Cell<[usize; 7]> = const { Cell::new([0; 7]) };
    pub(super) static KEY_CHECKS: Cell<usize> = const { Cell::new(0) };
    static STEPS: RefCell<Option<Vec<Step>>> = const { RefCell::new(None) };
}

// Observe the actual branch, scan closure and returned metadata.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    start: usize,
    pattern: usize,
    kernel: &'static str,
    requested: Option<usize>,
    scanned: bool,
    actual: Option<String>,
}

pub(super) fn step(
    start: usize,
    pattern: usize,
    kernel: &'static str,
    requested: Option<usize>,
    scanned: bool,
    actual: Option<&Variable>,
) {
    STEPS.with_borrow_mut(|steps| {
        if let Some(steps) = steps {
            steps.push(Step {
                start,
                pattern,
                kernel,
                requested,
                scanned,
                actual: actual.map(|v| v.as_str().to_owned()),
            });
        }
    });
}

fn trace<T>(f: impl FnOnce() -> T) -> (T, Vec<Step>) {
    STEPS.with_borrow_mut(|steps| *steps = Some(Vec::new()));
    let result = f();
    let steps = STEPS.with_borrow_mut(|steps| steps.take().unwrap());
    (result, steps)
}

fn bag(result: &crate::QueryResult) -> std::collections::BTreeMap<Vec<String>, usize> {
    let mut bag = std::collections::BTreeMap::new();
    for row in &result.rows {
        *bag.entry(
            row.iter()
                .map(|v| v.as_ref().unwrap().to_string())
                .collect(),
        )
        .or_default() += 1;
    }
    bag
}

#[test]
fn capped_rhs_changing_sort_mixed_kernels_preserves_full_bag() {
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..70_000 {
        // Projection deliberately collapses pairs, making multiplicity observable.
        ttl.push_str(&format!(":s{i} :p {} ; :q {i} ; :r {i} .\n", i / 2));
    }
    ttl.push_str(":extra1 :q 70001 ; :r 70001 . :extra2 :r 70002 .");
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX : <http://ex/> SELECT ?o WHERE { ?s :p ?o . ?s :q ?x . ?s :r ?x . FILTER(?o + 0 >= 0) }";
    let full = crate::query(&graph, query).unwrap();
    let (limited, steps) =
        trace(|| crate::query(&graph, &format!("{query} LIMIT 70001")).unwrap());
    println!("changing-sort actual steps: {steps:?}");
    assert_eq!(limited.rows.len(), 70_000);
    assert_eq!(bag(&limited), bag(&full));
    let expected: std::collections::BTreeMap<_, _> = (0..35_000)
        .map(|i| (vec![oxrdf::Literal::from(i).to_string()], 2))
        .collect();
    assert_eq!(bag(&limited), expected);
    let q: Vec<_> = steps
        .iter()
        .filter(|s| s.pattern == 1)
        .map(|s| {
            (
                s.start,
                s.kernel,
                s.requested,
                s.scanned,
                s.actual.as_deref(),
            )
        })
        .collect();
    let r: Vec<_> = steps
        .iter()
        .filter(|s| s.pattern == 2)
        .map(|s| (s.start, s.requested, s.scanned, s.actual.as_deref()))
        .collect();
    if sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso) {
        assert_eq!(
            q,
            [
                (0, "bind", None, false, None),
                (1024, "merge", Some(0), true, Some("s")),
                (65536, "bind", None, false, None)
            ]
        );
        assert_eq!(
            r,
            [
                (0, None, true, Some("s")),
                (1024, Some(0), true, Some("s")),
                (65536, None, true, Some("s"))
            ]
        );
    } else {
        // Three permutations return object order: no false subject-order claim,
        // and the unchanged None request must reuse the actually unsorted-for-s RHS.
        assert_eq!(
            q,
            [
                (0, "bind", None, false, None),
                (1024, "hash", None, true, Some("x")),
                (65536, "bind", None, false, None)
            ]
        );
        assert_eq!(
            r,
            [
                (0, None, true, Some("x")),
                (1024, None, false, Some("x")),
                (65536, None, false, Some("x"))
            ]
        );
    }
}

#[test]
fn capped_rhs_replacement_releases_old_slot_before_scan() {
    let mut initial = Bindings::unsorted(
        vec![Variable::new("x").unwrap()],
        vec![Row::from_slice(&[1])],
    );
    let bytes = capped_rhs_storage(&mut initial, CAPPED_RHS_STORAGE).unwrap();
    let mut slot = None;
    let mut remaining = CAPPED_RHS_STORAGE;
    let mut uncached = None;
    let (scan, index) = capped_rhs(&mut slot, &mut remaining, &mut uncached, None, || initial);
    let joined = capped_hash_join(scan, scan, index, &mut remaining, true);
    assert_eq!(joined.rows, scan.rows);
    assert!(remaining < CAPPED_RHS_STORAGE - bytes);
    // A failed replacement leaves the actual slot empty only if old ownership
    // was released before invoking the scan. This is not a timing/heap estimate.
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capped_rhs(&mut slot, &mut remaining, &mut uncached, Some(0), || {
            panic!("replacement scan sentinel")
        });
    }));
    assert!(failed.is_err());
    assert_eq!(
        remaining, CAPPED_RHS_STORAGE,
        "stale charge must be refunded before scan"
    );
    assert!(
        slot.is_none(),
        "old RHS remained live through replacement scan"
    );
    let (replacement, _) = capped_rhs(&mut slot, &mut remaining, &mut uncached, Some(0), || {
        Bindings::unsorted(
            vec![Variable::new("x").unwrap()],
            vec![Row::from_slice(&[2])],
        )
    });
    assert_eq!(replacement.rows, [Row::from_slice(&[2])]);
}

#[test]
fn capped_rhs_disconnected_cross_preserves_multiplicity() {
    let graph = Graph::load_str(
        "@prefix : <http://ex/> . :a :p 1 . :b :p 2 . :c :q 3, 4, 5 .",
        "turtle",
    )
    .unwrap();
    let query =
        "PREFIX : <http://ex/> SELECT ?s WHERE { ?s :p ?o . ?t :q ?x . FILTER(?o + 0 >= 0) }";
    let (limited, steps) = trace(|| crate::query(&graph, &format!("{query} LIMIT 7")).unwrap());
    assert_eq!(bag(&limited), bag(&crate::query(&graph, query).unwrap()));
    assert_eq!(limited.rows.len(), 6);
    assert_eq!(bag(&limited).values().copied().collect::<Vec<_>>(), [3, 3]);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].kernel, "cross");
    assert!(steps[0].scanned);
    println!("disconnected actual steps: {steps:?}");
}

#[test]
fn capped_rhs_named_view_overlay_and_residual_exists() {
    let mut graph = Graph::load_dataset("@prefix : <http://ex/> . :g { :a :p 1, 2 ; :q 1, 2 ; :visible true . :b :p 3 ; :q 3 . }", "trig").unwrap();
    let query = "PREFIX : <http://ex/> SELECT ?s WHERE { GRAPH :g { SELECT ?s WHERE { ?s :p ?o . ?s :q ?o . FILTER(?o + 0 >= 0 && EXISTS { ?s :visible true }) } LIMIT 10 } }";
    let (base, steps) = trace(|| crate::query(&graph, query).unwrap());
    assert_eq!(base.rows.len(), 2);
    assert_eq!(base.rows[0], base.rows[1]);
    // EXISTS is deliberately non-conjunctive: prove the existing fallback remains.
    assert!(
        steps.is_empty(),
        "EXISTS must retain the scope-safe fallback"
    );
    let eligible = query.replace(" && EXISTS { ?s :visible true }", "");
    let (eligible_base, eligible_steps) = trace(|| crate::query(&graph, &eligible).unwrap());
    assert_eq!(eligible_base.rows.len(), 3);
    assert!(
        eligible_steps.iter().any(|s| s.scanned),
        "named subquery must reach capped RHS: {eligible_steps:?}"
    );
    let visible = crate::DatasetView {
        base: &graph,
        named: std::sync::Arc::new([graph.named()[0].0.clone()].into_iter().collect()),
        default: crate::DefaultGraphMode::Empty,
    };
    assert_eq!(
        bag(&crate::query_view(&visible, query).unwrap()),
        bag(&base)
    );
    let (visible_rows, visible_steps) =
        trace(|| crate::query_view(&visible, &eligible).unwrap());
    assert_eq!(bag(&visible_rows), bag(&eligible_base));
    assert!(visible_steps.iter().any(|s| s.scanned));
    let hidden = crate::DatasetView {
        base: &graph,
        named: std::sync::Arc::new(Default::default()),
        default: crate::DefaultGraphMode::StoreDefault,
    };
    assert!(crate::query_view(&hidden, query).unwrap().rows.is_empty());
    let (hidden_rows, hidden_steps) = trace(|| crate::query_view(&hidden, &eligible).unwrap());
    assert!(hidden_rows.rows.is_empty());
    assert!(
        hidden_steps.is_empty(),
        "hidden graph must not enter RHS cache"
    );
    let mut fork = graph.named()[0].1.fork();
    fork.apply_delta(
        &[],
        &[[
            oxrdf::NamedNode::new("http://ex/a").unwrap().into(),
            oxrdf::NamedNode::new("http://ex/q").unwrap().into(),
            oxrdf::Literal::from(2).into(),
        ]],
    )
    .unwrap();
    let name = graph.named()[0].0.clone();
    graph.set_named(name, fork).unwrap();
    let (changed, changed_steps) = trace(|| crate::query(&graph, query).unwrap());
    assert_eq!(changed.rows.len(), 1);
    assert_eq!(changed.rows[0], base.rows[0]);
    assert!(changed_steps.is_empty(), "overlay EXISTS retains fallback");
    let (eligible_overlay, overlay_steps) = trace(|| crate::query(&graph, &eligible).unwrap());
    assert_eq!(eligible_overlay.rows.len(), 2);
    assert!(overlay_steps.iter().any(|s| s.scanned));
    println!("named EXISTS fallback: {steps:?}, {changed_steps:?}; eligible base/overlay: {eligible_steps:?}, {overlay_steps:?}");
}

// Capacity accounting must include spare buffers and variable text.
#[test]
fn capped_rhs_storage_counts_allocated_capacity() {
    let mut name = String::with_capacity(4096);
    name.push('x');
    let mut order = String::with_capacity(2048);
    order.push('x');
    let mut vars = Vec::with_capacity(8);
    let text_bytes = name.capacity() + order.capacity();
    vars.push(Variable::new(name).unwrap());
    let mut rows = Vec::with_capacity(32);
    rows.push(Row::from_slice(&[1]));
    let expected = rows.capacity() * std::mem::size_of::<Row>()
        + vars.capacity() * std::mem::size_of::<Variable>()
        + text_bytes;
    let mut rhs = Bindings {
        vars,
        rows,
        sorted_by: Some(Variable::new(order).unwrap()),
    };
    assert_eq!(capped_rhs_storage(&mut rhs, expected), Some(expected));
    assert_eq!(capped_rhs_storage(&mut rhs, expected - 1), None);
    assert_eq!(rhs.vars[0].as_str(), "x");
    assert_eq!(rhs.sorted_by.as_ref().unwrap().as_str(), "x");
    assert_eq!(rhs.rows, [Row::from_slice(&[1])]);
    assert_eq!(
        capped_rhs_storage(&mut rhs, expected),
        Some(expected),
        "rejected accounting must preserve all capacities"
    );
    let (slots, remaining) = capped_rhs_cache(3, true);
    assert_eq!(
        remaining + slots.capacity() * std::mem::size_of::<Option<CappedRhs>>(),
        CAPPED_RHS_STORAGE
    );
    let too_many = CAPPED_RHS_STORAGE / std::mem::size_of::<Option<CappedRhs>>() + 1;
    for (len, enabled) in [(too_many, true), (usize::MAX, true), (3, false)] {
        let (slots, remaining) = capped_rhs_cache(len, enabled);
        assert_eq!((slots.len(), slots.capacity(), remaining), (0, 0, 0));
    }
}

#[test]
fn capped_rhs_exact_fit_and_nonfitting_lifetime() {
    let make = || {
        Bindings::unsorted(
            vec![Variable::new("x").unwrap()],
            vec![Row::from_slice(&[1])],
        )
    };
    let bytes = capped_rhs_storage(&mut make(), CAPPED_RHS_STORAGE).unwrap();
    let mut slot = None;
    let mut uncached = None;
    let mut remaining = bytes;
    let ptr = capped_rhs(&mut slot, &mut remaining, &mut uncached, None, make)
        .0
        .rows
        .as_ptr();
    assert_eq!(remaining, 0);
    assert!(uncached.is_none());
    assert_eq!(
        capped_rhs(&mut slot, &mut remaining, &mut uncached, None, || panic!(
            "fit was rescanned"
        ))
        .0
        .rows
        .as_ptr(),
        ptr
    );
    drop(slot.take());
    remaining = bytes - 1;
    for _ in 0..2 {
        let (rhs, _) = capped_rhs(&mut slot, &mut remaining, &mut uncached, None, make);
        assert_eq!(rhs.rows, [Row::from_slice(&[1])]);
        assert!(slot.is_none(), "non-fitting scan must not survive its step");
        assert_eq!(remaining, bytes - 1);
        drop(uncached.take());
    }
    let mut oversized = Bindings::unsorted(
        vec![],
        Vec::with_capacity(CAPPED_RHS_STORAGE / std::mem::size_of::<Row>() + 1),
    );
    assert_eq!(capped_rhs_storage(&mut oversized, CAPPED_RHS_STORAGE), None);
    let mut spilled = Row::with_capacity(16);
    spilled.push(1);
    assert!(spilled.spilled());
    let mut rhs = Bindings::unsorted(vec![Variable::new("x").unwrap()], vec![spilled]);
    assert_eq!(capped_rhs_storage(&mut rhs, CAPPED_RHS_STORAGE), None);
    assert_eq!(rhs.rows[0].as_slice(), [1]);
}

#[test]
fn capped_rhs_many_relations_respect_storage_allowance() {
    for n in [5usize, 8] {
        let mut ttl = String::new();
        for i in 0..70_000 {
            for j in 0..n {
                ttl.push_str(&format!("<urn:s:{i}> <urn:p{j}> {i} .\n"));
            }
        }
        for i in 0..8192 {
            ttl.push_str(&format!("<urn:d:{i}> <urn:dead> <urn:o> .\n"));
        }
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let patterns: String = (0..n).map(|j| format!("?s <urn:p{j}> ?o . ")).collect();
        let positive =
            crate::query(&graph, &format!("SELECT ?s ?o WHERE {{ {patterns} }}")).unwrap();
        assert_eq!(positive.rows.len(), 70_000);
        for row in &positive.rows {
            let o = row[1].as_ref().unwrap().to_string();
            let i = o.split('"').nth(1).unwrap().parse::<usize>().unwrap();
            assert!(i < 70_000);
            assert_eq!(row[0].as_ref().unwrap().to_string(), format!("<urn:s:{i}>"));
        }
        take_work();
        let (answer, steps) = trace(|| {
            crate::ask(&graph, &format!("ASK {{ {patterns} FILTER(?o + 0 < 0) }}")).unwrap()
        });
        assert!(!answer);
        let work = take_work();
        assert_eq!((work[0], work[1], work[3]), (1, 3, 0));
        assert!(
            work[2] > n - 1,
            "non-fitting RHS must be rescanned, not retained without a bound: {work:?}"
        );
        assert!(work[2] < 3 * (n - 1), "fitting RHS must still be reused");
        assert_eq!(steps.len(), 3 * (n - 1));
        for start in [0usize, 1024, 65536] {
            let reached: Vec<_> = steps.iter().filter(|s| s.start == start).collect();
            assert_eq!(reached.len(), n - 1);
            assert!(reached.iter().all(|s| s.kernel != "bind"));
            let ids: std::collections::BTreeSet<_> =
                reached.iter().map(|s| s.pattern).collect();
            assert_eq!(ids.len(), n - 1);
        }
        println!("patterns={n} work={work:?} steps={steps:?}");
    }
}

pub(super) fn observe(index: usize) {
    WORK.with(|cell| {
        let mut counts = cell.get();
        counts[index] += 1;
        cell.set(counts);
    });
}

fn take_work() -> [usize; 7] {
    WORK.with(|cell| cell.replace([0; 7]))
}

#[cfg(feature = "id-filter-fastpath")]
mod excluded_seed {
    use super::*;
    use sparq_core::store::{Perm, BUILT};

    const GROUP: &str = "{ ?s :p ?v . ?x :q ?v . ?x :a :hub . FILTER(?v != :hub) }";

    fn graphs() -> [Graph; 2] {
        // The first block ends at 1. Removing the hub rows before slicing
        // pulls both copies of 2 and their large fanout into that block.
        let mut ttl = String::from("@prefix : <http://ex/> .\n");
        for i in 0..1023 {
            ttl.push_str(&format!(":s{i} :p :hub .\n"));
        }
        ttl.push_str(":one :p 1 . :two :p 2 . :three :p 2 .\n");
        ttl.push_str(":xHub :q :hub ; :a :hub . :xOne :q 1 ; :a :hub .\n");
        for i in 0..3000 {
            ttl.push_str(&format!(":x{i} :q 2 ; :a :hub .\n"));
        }
        [
            Graph::load_str(&ttl, "turtle").unwrap(),
            Graph::load_str_compressed(&ttl, "turtle").unwrap(),
        ]
    }

    #[test]
    fn capped_budget_stops_before_later_fanout() {
        let budget = crate::QueryBudget {
            max_rows: Some(4000),
            ..Default::default()
        };
        let ask = format!("PREFIX : <http://ex/> ASK {GROUP}");
        let select = format!("PREFIX : <http://ex/> SELECT ?v WHERE {GROUP} LIMIT 1");
        for g in graphs() {
            assert!(crate::ask_with_budget(&g, &ask, &budget).unwrap());
            let result = crate::query_with_budget(&g, &select, &budget).unwrap();
            assert_eq!(result.rows, [vec![Some(oxrdf::Literal::from(1).into())]]);
            let plan = crate::explain(&g, &select).unwrap();
            assert!(!plan.contains("filter ?v != IRI id"), "{plan}");
            // Asking for another answer must still reach and charge the next block.
            let next = select.replace("LIMIT 1", "LIMIT 2");
            assert!(crate::query_with_budget(&g, &next, &budget)
                .unwrap_err()
                .contains("max-rows"));
        }
    }

    fn optional_budgets() -> [crate::QueryBudget; 2] {
        [
            crate::QueryBudget {
                max_rows: Some(16),
                ..Default::default()
            },
            crate::QueryBudget {
                max_bytes: Some(16 * budget::BYTES_PER_ID),
                ..Default::default()
            },
        ]
    }

    const CITATIONS: &str = "{ ?x :cites :hub . ?x :cites ?v . ?y :lists ?v . FILTER(?v != :hub) }";

    fn citation_graphs(n: usize) -> [Graph; 2] {
        // With PSO the citations and lists enumerate keys in opposite orders.
        // Removing the two :hub rows ties the hash inputs, so the list
        // drives the probe and sends the expensive :k2 to OPTIONAL first.
        // With only POS, give :k1 the lower id to keep it first on the
        // original plan, as in the direct working-set case below.
        let keys = if BUILT.contains(&Perm::Pso) {
            ":k2 a :Paper . :x1 :cites :k1 ."
        } else {
            ":x1 :cites :k1 . :k2 a :Paper ."
        };
        let mut ttl = format!(
            "@prefix : <http://ex/> .
             :x1 :cites :hub . :x2 :cites :hub . {keys}
             :x2 :cites :k2 . :y2 :lists :k2 . :y1 :lists :k1 .
             :k1 a :Paper ; :author :u1 ; :ref :r1 . :k3 :related :hub .",
        );
        for i in 1..=n {
            ttl.push_str(&format!("\n:k2 :ref :r{i} ; :author :u{i} ."));
        }
        [
            Graph::load_str(&ttl, "turtle").unwrap(),
            Graph::load_str_compressed(&ttl, "turtle").unwrap(),
        ]
    }

    fn iri(name: &str) -> Term {
        oxrdf::NamedNode::new(format!("http://ex/{name}"))
            .unwrap()
            .into()
    }

    #[test]
    fn budget_preserves_join_inputs_without_a_slice_or_optional() {
        let select = format!("PREFIX : <http://ex/> SELECT DISTINCT ?v WHERE {CITATIONS}");
        let cancel = crate::QueryBudget::cancelled_by(Default::default());
        for g in citation_graphs(20) {
            let plan = crate::explain(&g, &select).unwrap();
            assert_eq!(plan.matches("filter ?v != IRI id").count(), 2, "{plan}");
            for budget in optional_budgets().into_iter().chain([cancel.clone()]) {
                let result = crate::query_with_budget(&g, &select, &budget).unwrap();
                assert_eq!(result.rows, [vec![Some(iri("k1"))], vec![Some(iri("k2"))]]);
                let plan = crate::explain_analyze_with_budget(&g, &select, &budget).unwrap();
                assert!(!plan.contains("filter ?v != IRI id"), "{plan}");
            }
        }
    }

    #[test]
    fn capped_optional_preserves_distinct_union_arm_under_working_set_limits() {
        // DISTINCT needs full evaluation even though OPTIONAL consumes a prefix.
        for mut g in citation_graphs(20) {
            g.add_named(iri("g"), g.fork()).unwrap();
            // Without UNION, DISTINCT declines the cap for the entire
            // OPTIONAL. Neither input then supplies a prefix.
            let full = format!(
                "PREFIX : <http://ex/> SELECT ?v ?z WHERE {{
                    {{ SELECT DISTINCT ?v WHERE {CITATIONS} }}
                    OPTIONAL {{ ?v :ref ?z . ?v a :Paper }}
                }} LIMIT 1"
            );
            let plan = crate::explain(&g, &full).unwrap();
            assert!(!plan.contains("filter ?v != IRI id"), "{plan}");
            for left in [
                format!("{{ SELECT DISTINCT ?v WHERE {CITATIONS} }} UNION {{ ?v :related :hub }}"),
                // The other arm also falls back, switching graph dictionaries.
                format!("{{ ?v :missing :hub }} UNION {{ GRAPH :g {CITATIONS} }}"),
            ] {
                let body = format!("{{ {left} OPTIONAL {{ ?v :ref ?z . ?v a :Paper }} }}");
                let select = format!("PREFIX : <http://ex/> SELECT ?v ?z WHERE {body} LIMIT 1");
                let ask = format!("PREFIX : <http://ex/> ASK {body}");
                let check = || {
                    let budgets = optional_budgets()
                        .into_iter()
                        .chain([crate::QueryBudget::unlimited()]);
                    for budget in budgets {
                        crate::sip_testing::reset_stats();
                        let result = crate::query_with_budget(&g, &select, &budget).unwrap();
                        assert_eq!(result.rows, [vec![Some(iri("k1")), Some(iri("r1"))]]);
                        assert_eq!(crate::sip_testing::stats().1, 1);
                        crate::sip_testing::reset_stats();
                        assert!(crate::ask_with_budget(&g, &ask, &budget).unwrap());
                        assert_eq!(crate::sip_testing::stats().1, 1);
                    }
                };
                check();
                #[cfg(feature = "dp-planner")]
                crate::without_dp_planner(check);
                let plan = crate::explain(&g, &select).unwrap();
                assert!(!plan.contains("filter ?v != IRI id"), "{plan}");
            }
        }
    }

    #[test]
    fn capped_optional_avoids_expanding_later_product_without_budget() {
        let body = format!("{{ {CITATIONS} OPTIONAL {{ ?v :ref ?z . ?v :author ?a }} }}");
        let select = format!("PREFIX : <http://ex/> SELECT ?v ?z ?a WHERE {body} LIMIT 1");
        let ask = format!("PREFIX : <http://ex/> ASK {body}");
        for g in citation_graphs(512) {
            crate::sip_testing::reset_stats();
            assert!(crate::ask(&g, &ask).unwrap());
            assert_eq!(crate::sip_testing::stats(), (true, 1, 1));
            crate::sip_testing::reset_stats();
            let result = crate::query(&g, &select).unwrap();
            assert_eq!(crate::sip_testing::stats(), (true, 1, 1));
            assert_eq!(
                result.rows,
                [vec![Some(iri("k1")), Some(iri("r1")), Some(iri("u1"))]]
            );
        }
    }

    #[test]
    fn capped_optional_keeps_rhs_order_under_working_set_limits() {
        // With PSO, :k2 has the lower id but :x1 comes first in subject
        // order. Compact indexes only have POS, so put :k1 first there
        // and check the requested order even when the store declines it.
        let pso = BUILT.contains(&Perm::Pso);
        let keys = if pso { ":k2 a :Key ." } else { ":k1 a :Key . :k2 a :Key ." };
        let left = "{ ?x :a :hub . ?x :p ?v . ?y :q ?v . FILTER(?v != :hub) }";
        let body = format!("{{ {left} OPTIONAL {{ ?v :payload ?z . ?v a :Key }} }}");
        let select = format!("PREFIX : <http://ex/> SELECT ?v ?z WHERE {body} LIMIT 1");
        let ask = format!("PREFIX : <http://ex/> ASK {body}");
        // Removing the extra :hub row ties the hash inputs and switches
        // the probe to :q, whose first subject points to the expensive key.
        for triples in [
            ":x1 :p :k1 . :x2 :p :k2 . :y1 :q :k1 . :y2 :q :k2 .",
            ":x1 :p :k1, :hub . :x2 :p :k2 . :y2 :q :k2 . :y1 :q :k1 .",
        ] {
            let mut ttl = format!(
                "@prefix : <http://ex/> .
                 :x1 :a :hub . :x2 :a :hub . {keys}
                 {triples}
                 :k1 a :Key ; :payload 1 ."
            );
            for i in 1..=20 {
                ttl.push_str(&format!("\n:k2 :payload {i} ."));
            }
            for load in [Graph::load_str, Graph::load_str_compressed] {
                let g = load(&ttl, "turtle").unwrap();
                // Keep the merge column available regardless of the budget.
                let (_, steps) = trace(|| crate::query(&g, &select).unwrap());
                assert_eq!(steps[0].requested, Some(0));
                for budget in optional_budgets() {
                    let result = crate::query_with_budget(&g, &select, &budget).unwrap();
                    assert_eq!(
                        result.rows,
                        [vec![Some(iri("k1")), Some(oxrdf::Literal::from(1).into())]]
                    );
                    assert!(crate::ask_with_budget(&g, &ask, &budget).unwrap());
                }
                let plan = crate::explain(&g, &select).unwrap();
                assert_eq!(plan.contains("merge join on ?x"), pso, "{plan}");
                assert!(!plan.contains("filter ?v != IRI id"), "{plan}");
            }
        }
    }

    #[test]
    fn capped_outer_bind_never_sees_later_keys() {
        let query = format!(
            "PREFIX : <http://ex/> SELECT ?v ?ok WHERE {{
                {GROUP} BIND(IF(?v = 1, true, :missing(?v)) AS ?ok)
            }} LIMIT 1"
        );
        for g in graphs() {
            let result = crate::query(&g, &query).unwrap();
            assert_eq!(
                result.rows,
                [vec![
                    Some(oxrdf::Literal::from(1).into()),
                    Some(oxrdf::Literal::from(true).into())
                ]]
            );
        }
    }
}

#[test]
fn capped_rhs_three_block_miss() {
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    // More than the second block boundary; two shared variables prohibit bind join.
    for i in 0..70_000 {
        ttl.push_str(&format!(":s{i} :p {i} ; :q {} .\n", i + 1));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    // Arithmetic keeps this filter residual and defeats the count shortcut.
    let body = "?s :p ?o . ?s :q ?o . FILTER(?o + 0 >= 0)";
    take_work();
    assert!(!crate::ask(&graph, &format!("PREFIX : <http://ex/> ASK {{ {body} }}")).unwrap());
    let ask_work = take_work();
    assert_eq!(ask_work, [1, 3, 1, 0, 1, 0, 0]);
    assert!(
        crate::query(
            &graph,
            &format!("PREFIX : <http://ex/> SELECT * WHERE {{ {body} }} LIMIT 1")
        )
        .unwrap()
        .rows
        .is_empty()
    );
    let limit_work = take_work();
    assert_eq!(limit_work, [1, 3, 1, 0, 1, 0, 0]);
    println!(
        "ASK and LIMIT miss: entries/blocks/scans/binds/picks/builds/probes = {ask_work:?}, {limit_work:?}"
    );
    // The budget permits the old scan. Its presence must disable retention,
    // independently of whether it actually trips on this query.
    let generous = crate::QueryBudget {
        max_rows: Some(100_000),
        ..Default::default()
    };
    assert!(
        !crate::ask_with_budget(
            &graph,
            &format!("PREFIX : <http://ex/> ASK {{ {body} }}"),
            &generous
        )
        .unwrap()
    );
    assert_eq!(
        take_work(),
        [1, 3, 3, 0, 1, 0, 0],
        "armed budget must retain original scan behavior"
    );
    // Armed but untripped cancellation/deadline must still disable reuse.
    let live_budgets = [
        crate::QueryBudget {
            cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ..Default::default()
        },
        #[cfg(not(target_arch = "wasm32"))]
        crate::QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(300)),
            ..Default::default()
        },
    ];
    for live in live_budgets {
        assert!(!crate::ask_with_budget(
            &graph,
            &format!("PREFIX : <http://ex/> ASK {{ {body} }}"),
            &live
        ).unwrap());
        assert_eq!(
            take_work(),
            [1, 3, 3, 0, 1, 0, 0],
            "armed but untripped budget must not retain RHS"
        );
    }
    let row_limited = crate::QueryBudget {
        max_rows: Some(10),
        ..Default::default()
    };
    // A nonempty intermediate, unlike the all-miss witness, exercises the row ceiling.
    let expansion =
        "PREFIX : <http://ex/> ASK { ?s :p ?o . ?s :q ?other . FILTER(?o + 0 >= 0) }";
    assert!(
        crate::ask_with_budget(&graph, expansion, &row_limited)
            .unwrap_err()
            .contains("max-rows")
    );
    take_work();
    let cancelled = crate::QueryBudget {
        cancel: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        ))),
        ..Default::default()
    };
    assert!(
        crate::ask_with_budget(
            &graph,
            &format!("PREFIX : <http://ex/> ASK {{ {body} }}"),
            &cancelled
        )
        .unwrap_err()
        .contains("cancelled")
    );
    take_work();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let expired = crate::QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..Default::default()
        };
        assert!(
            crate::ask_with_budget(
                &graph,
                &format!("PREFIX : <http://ex/> ASK {{ {body} }}"),
                &expired
            )
            .is_err()
        );
        take_work();
    }
}
#[test]
fn capped_rhs_keeps_rows_and_actual_order_until_request_changes() {
    let mut slot = None;
    let mut remaining = CAPPED_RHS_STORAGE;
    let mut uncached = None;
    let variable = Variable::new("x").unwrap();
    let (first, _) = capped_rhs(&mut slot, &mut remaining, &mut uncached, Some(0), || {
        Bindings {
            vars: vec![variable.clone()],
            rows: vec![Row::from_slice(&[1]), Row::from_slice(&[1])],
            // Requested and actual order need not agree on restricted permutations.
            sorted_by: None,
        }
    });
    let pointer = first.rows.as_ptr();
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.sorted_by, None);
    let (reused, _) = capped_rhs(&mut slot, &mut remaining, &mut uncached, Some(0), || {
        panic!("identical scan was repeated")
    });
    assert_eq!(
        reused.rows.as_ptr(),
        pointer,
        "reuse must not deep-clone rows"
    );
    assert_eq!(
        reused.rows[0], reused.rows[1],
        "bag multiplicity is retained"
    );
    let (changed, _) = capped_rhs(&mut slot, &mut remaining, &mut uncached, Some(2), || {
        Bindings {
            vars: vec![variable.clone()],
            rows: vec![Row::from_slice(&[2])],
            sorted_by: Some(variable.clone()),
        }
    });
    assert_eq!(changed.rows, vec![Row::from_slice(&[2])]);
    assert_eq!(changed.sorted_by, Some(variable));
}

#[test]
fn capped_rhs_public_bags_repeated_variables_and_first_block_hit() {
    let graph = Graph::load_str(
        "@prefix : <http://ex/> . :a :p 1, 2 ; :q 1, 2 . :b :p :b ; :q :b . :c :p :b .",
        "turtle",
    )
    .unwrap();
    let body = "?s :p ?o . ?s :q ?o . FILTER(?o + 0 >= 0)";
    let full = crate::query(
        &graph,
        &format!("PREFIX : <http://ex/> SELECT ?s WHERE {{ {body} }}"),
    )
    .unwrap();
    take_work();
    let limited = crate::query(
        &graph,
        &format!("PREFIX : <http://ex/> SELECT ?s WHERE {{ {body} }} LIMIT 10"),
    )
    .unwrap();
    assert_eq!(take_work(), [1, 1, 1, 0, 1, 0, 0]);
    assert_eq!(limited.rows, full.rows);
    assert_eq!(limited.rows.len(), 2);
    assert_eq!(
        limited.rows[0], limited.rows[1],
        "projection preserves multiplicity"
    );
    take_work();
    assert!(crate::ask(&graph, &format!("PREFIX : <http://ex/> ASK {{ {body} }}")).unwrap());
    assert_eq!(take_work(), [1, 1, 1, 0, 1, 0, 0]);
    let repeated = "?s :p ?s . ?s :q ?o . FILTER(?s != <http://ex/missing>)";
    let result = crate::query(
        &graph,
        &format!("PREFIX : <http://ex/> SELECT ?s WHERE {{ {repeated} }} LIMIT 10"),
    )
    .unwrap();
    assert_eq!(
        result.rows.len(),
        1,
        "off-diagonal repeated-variable rows must not survive"
    );
}

#[test]
fn capped_rhs_hash_build_survives_two_empty_filtered_blocks() {
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..65_540 {
        ttl.push_str(&format!(":s{i} :p {i} ; :q :s{i} .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    // Scan the seed by ?o. Repeating ?s rules out a bind regardless of block
    // size. The arithmetic filter is residual, so only the tail can satisfy it.
    let query = "PREFIX : <http://ex/> SELECT ?s ?o WHERE {
        { ?s :p ?o . FILTER(?o >= 0) } ?s :q ?s . FILTER(?o + 0 >= 65536)
    }";
    let full = crate::query(&graph, query).unwrap();
    assert_eq!(full.rows.len(), 4);
    let limited = format!("{query} LIMIT 5");
    take_work();
    assert_eq!(bag(&crate::query(&graph, &limited).unwrap()), bag(&full));
    assert_eq!(take_work(), [1, 3, 1, 0, 1, 1, 3]);

    // An armed budget still runs each scan and ordinary hash join. Its
    // untripped result also witnesses the bag under a different build side.
    let budget = crate::QueryBudget {
        max_bytes: Some(usize::MAX),
        ..Default::default()
    };
    let (result, steps) = trace(|| crate::query_with_budget(&graph, &limited, &budget).unwrap());
    assert_eq!(bag(&result), bag(&full));
    assert_eq!(take_work(), [1, 3, 3, 0, 1, 0, 0]);
    assert!(steps.iter().all(|s| s.kernel == "hash" && s.scanned));
}

#[test]
fn capped_rhs_hash_random_bags_match_nested_loops_across_layouts() {
    // Low cardinalities produce repeated keys and multiple matches per key.
    // Probe a second block with the shared columns in different positions.
    let mut state = 0x937a_bb73u32;
    let mut id = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        1 + (state >> 16) % 5
    };
    let vars = |names: &[&str]| names.iter().map(|v| Variable::new(*v).unwrap()).collect();
    for width in 1..=3 {
        for _ in 0..24 {
            let mut rhs = Bindings::unsorted(
                vars(&["a", "b", "c"]),
                (0..37)
                    .map(|_| Row::from_slice(&[id(), id(), id()]))
                    .collect(),
            );
            // Exercise repeated identical postings too.
            rhs.rows.push(rhs.rows[0].clone());
            let mut index = Vec::new();
            let mut remaining = CAPPED_RHS_STORAGE;
            take_work();
            for first in [true, false] {
                let mut names = vec!["x", "a", "b", "c"];
                names.truncate(width + 1);
                if !first {
                    names.reverse();
                }
                let left = Bindings::unsorted(
                    vars(&names),
                    (0..31)
                        .map(|_| names.iter().map(|_| id()).collect())
                        .collect(),
                );
                let x = left.col(&Variable::new("x").unwrap()).unwrap();
                let mut expected = Vec::new();
                for l in &left.rows {
                    for r in &rhs.rows {
                        if (0..width).all(|j| l[left.col(&rhs.vars[j]).unwrap()] == r[j]) {
                            expected.push([l[x], r[0], r[1], r[2]]);
                        }
                    }
                }
                let joined = capped_hash_join(&left, &rhs, Some(&mut index), &mut remaining, first);
                assert!(joined.sorted_by.is_none());
                let cols =
                    ["x", "a", "b", "c"].map(|v| joined.col(&Variable::new(v).unwrap()).unwrap());
                let mut actual: Vec<_> = joined.rows.iter().map(|r| cols.map(|c| r[c])).collect();
                actual.sort_unstable();
                expected.sort_unstable();
                assert_eq!(actual, expected);
                assert_eq!(
                    remaining + index.capacity() * size_of::<u32>(),
                    CAPPED_RHS_STORAGE
                );
            }
            assert_eq!(&take_work()[5..], &[1, 2]);
        }
    }
}

// Find keys in the same bucket for a 256-row scan on this target.
fn colliding_keys() -> impl Iterator<Item = Id> {
    use std::hash::Hasher;
    (1..=Id::MAX).filter(|&id| {
        let mut hash = rustc_hash::FxHasher::default();
        hash.write_u32(id);
        hash.finish() & 255 == 0
    })
}

#[test]
fn capped_rhs_hash_miss_skips_colliding_postings() {
    // Interleave two frequent RHS keys so the build must also find
    // duplicates behind another key.
    let keys: Vec<_> = colliding_keys().take(3).collect();
    let s = Variable::new("s").unwrap();
    let rhs = Bindings::unsorted(
        vec![s.clone(), Variable::new("o").unwrap()],
        (0..256)
            .map(|i| Row::from_slice(&[keys[i % 2], i as Id]))
            .collect(),
    );
    let mut left = Bindings::unsorted(vec![s], vec![Row::from_slice(&[keys[2]]); 128]);
    let mut index = Vec::new();
    let mut remaining = CAPPED_RHS_STORAGE;
    take_work();
    for first in [true, false] {
        KEY_CHECKS.set(0);
        let joined = capped_hash_join(&left, &rhs, Some(&mut index), &mut remaining, first);
        assert!(joined.rows.is_empty());
        assert_eq!(KEY_CHECKS.get(), 2 * left.rows.len());
    }
    // Both groups in the same bucket must still emit every matching row.
    for &key in &keys[..2] {
        left.rows = vec![Row::from_slice(&[key])];
        let joined = capped_hash_join(&left, &rhs, Some(&mut index), &mut remaining, false);
        assert!(joined
            .rows
            .iter()
            .eq(rhs.rows.iter().filter(|r| r[0] == key)));
    }
    assert_eq!(&take_work()[5..], &[1, 4]);
}

#[test]
fn capped_rhs_hash_declines_long_distinct_chain_but_keeps_scan() {
    let s = Variable::new("s").unwrap();
    let rows = colliding_keys()
        .take(256)
        .map(|id| Row::from_slice(&[id]))
        .collect();
    let input = Bindings::unsorted(vec![s], rows);
    let mut slot = None;
    let mut uncached = None;
    let mut remaining = CAPPED_RHS_STORAGE;
    let (scan, index) = capped_rhs(&mut slot, &mut remaining, &mut uncached, None, || input);
    let after_scan = remaining;
    let pointer = scan.rows.as_ptr();
    take_work();
    let joined = capped_hash_join(scan, scan, index, &mut remaining, true);
    assert_eq!(joined.rows, scan.rows);
    assert_eq!(&take_work()[5..], &[0, 0]);
    let (reused, index) = capped_rhs(&mut slot, &mut remaining, &mut uncached, None, || {
        panic!("declining the index must not evict the scan")
    });
    assert_eq!(reused.rows.as_ptr(), pointer);
    assert_eq!(index.unwrap().capacity(), 0);
    assert_eq!(remaining, after_scan);
}

#[test]
fn capped_rhs_hash_declines_without_room_or_another_block() {
    let input = Bindings::unsorted(
        vec![Variable::new("s").unwrap()],
        vec![Row::from_slice(&[1]), Row::from_slice(&[2])],
    );
    // Two rows need two posting links, two key links and two bucket heads.
    let mut index = Vec::new();
    let mut remaining = 24;
    take_work();
    let joined = capped_hash_join(&input, &input, Some(&mut index), &mut remaining, true);
    assert_eq!(joined.rows, input.rows);
    assert_eq!((index.len(), remaining), (6, 0));
    assert_eq!(&take_work()[5..], &[1, 1]);

    // Short allowance, excess allocated capacity, final block respectively.
    for (allowance, capacity, more_blocks) in
        [(23, 0, true), (24, 7, true), (CAPPED_RHS_STORAGE, 0, false)]
    {
        let mut index = Vec::with_capacity(capacity);
        let mut remaining = allowance;
        take_work();
        let joined = capped_hash_join(
            &input,
            &input,
            Some(&mut index),
            &mut remaining,
            more_blocks,
        );
        assert_eq!(joined.rows, input.rows);
        assert_eq!((index.capacity(), remaining), (0, allowance));
        assert_eq!(&take_work()[5..], &[0, 0]);
    }
}

#[test]
fn capped_rhs_later_block_extends_the_plan_and_preserves_projected_duplicates() {
    let mut ttl = String::from("@prefix : <http://ex/> .\n");
    for i in 0..2_400 {
        // Only the later seed block reaches :r. Extra nonmatching :q rows
        // keep the seed choice independent of the number of matches.
        let q = if i < 1_024 { i + 1 } else { i };
        ttl.push_str(&format!(":s{i} :p {i} ; :q {q} ; :r 1, 2 .\n"));
    }
    ttl.push_str(":extra :q 0 .");
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX : <http://ex/> SELECT ?x WHERE {
        ?s :p ?o . ?s :q ?o . ?s :r ?x . FILTER(?o >= 0)
    }";
    let full = crate::query(&graph, query).unwrap();
    assert_eq!(full.rows.len(), 2 * (2_400 - 1_024));
    take_work();
    let (limited, steps) = trace(|| crate::query(&graph, &format!("{query} LIMIT 3000")).unwrap());
    assert_eq!(bag(&limited), bag(&full));
    assert_eq!(take_work(), [1, 2, 2, 0, 2, 0, 0]);
    assert_eq!(
        steps
            .iter()
            .map(|s| (s.start, s.pattern))
            .collect::<Vec<_>>(),
        [(0, 1), (1024, 1), (1024, 2)]
    );
}
