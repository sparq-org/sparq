use super::*;
use spargebra::SparqlParser;

/// Extracts the BGP triple patterns from a simple `SELECT * WHERE { ... }`.
pub(super) fn bgp(sparql: &str) -> Vec<TriplePattern> {
    let q = SparqlParser::new().parse_query(sparql).unwrap();
    let spargebra::Query::Select { pattern, .. } = q else { panic!() };
    let mut patterns = Vec::new();
    let mut filters = Vec::new();
    // unwrap Project -> inner
    fn inner_of(p: &GraphPattern) -> &GraphPattern {
        match p {
            GraphPattern::Project { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Slice { inner, .. } => inner_of(inner),
            other => other,
        }
    }
    flatten_conjunction(inner_of(&pattern), &mut patterns, &mut filters);
    patterns
}

/// Sorted set of result rows from a Bindings, for order-independent equality.
pub(super) fn rowset(b: &Bindings) -> Vec<Vec<(String, Id)>> {
    let mut rows: Vec<Vec<(String, Id)>> = b
        .rows
        .iter()
        .map(|r| {
            let mut kv: Vec<(String, Id)> =
                b.vars.iter().zip(r).map(|(v, &id)| (v.as_str().to_string(), id)).collect();
            kv.sort();
            kv
        })
        .collect();
    rows.sort();
    rows
}

fn random_graph(seed0: u64, n_nodes: u32, n_edges: usize) -> Graph {
    let mut seed = seed0;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for _ in 0..n_edges {
        let a = next() % n_nodes;
        let b = next() % n_nodes;
        ttl.push_str(&format!("ex:n{a} ex:e ex:n{b} .\n"));
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

/// The binary and WCOJ BGP plans must return identical result sets.
fn assert_plans_agree(sparql: &str, graph: &Graph) {
    let patterns = bgp(sparql);
    let binary = eval_bgp_binary(graph, &patterns, &[]).unwrap();
    let wcoj = eval_bgp_wcoj(graph, &patterns, None, None, &[], usize::MAX).unwrap();
    assert_eq!(
        rowset(&binary),
        rowset(&wcoj),
        "binary vs WCOJ disagree for `{sparql}` (binary {} rows, wcoj {} rows)",
        binary.rows.len(),
        wcoj.rows.len()
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn key_only_merge_reuses_ordered_rows_and_declines_incompatible_inputs() {
    use crate::QueryBudget;

    let k = Variable::new("key").unwrap();
    let val = Variable::new("value").unwrap();
    let payload = [1, 2, 2, 4, 5, 5, 7, 8];
    let unique = [2, 3, 5, 7, 9];
    let long: Vec<Id> = (1..=100).collect();
    for (keys, data, reuse) in [
        (&unique[..], &payload[..], true),
        (&long, &[1, 2], false),
        (&long, &[1, 100], true),
        (&unique, &[2, 2, 3, 3], true),
        (&[2, 2, 5, 7], &payload, false),
        (&[2, 5, 3, 7], &payload, false),
        (&[NO_ID, 2, 5, 7], &payload, false),
        (&unique, &[NO_ID, 2, 2, 5, 7], false),
        (&unique, &[2, 5, 2, 7], false),
        (&[], &payload, false),
        (&unique, &[], false),
    ] {
        for reverse in [false, true] {
            let run = |limits: &QueryBudget, expected_reuse: bool| {
                let filter = Bindings::new(
                    vec![k.clone()],
                    keys.iter().map(|&id| Row::from_slice(&[id])).collect(),
                    Some(k.clone()),
                );
                let input = Bindings::new(
                    vec![k.clone(), val.clone()],
                    data.iter()
                        .enumerate()
                        .map(|(i, &id)| Row::from_slice(&[id, i as Id + 1]))
                        .collect(),
                    Some(k.clone()),
                );
                let ptr = input.rows.as_ptr();
                let old_scope = input.bnode_solution(0).0;
                let out = budget::with_budget(limits, || {
                    if reverse {
                        join_bindings(input, filter)
                    } else {
                        join_bindings(filter, input)
                    }
                });
                assert_eq!(
                    !data.is_empty() && out.rows.as_ptr() == ptr,
                    expected_reuse,
                    "keys={keys:?}, data={data:?}, reverse={reverse}"
                );
                assert_ne!(out.bnode_solution(0).0, old_scope);
                out
            };
            // A generous working-set cap forces the general path.
            let reference = run(
                &QueryBudget {
                    max_rows: Some(128),
                    ..Default::default()
                },
                false,
            );
            let actual = run(&QueryBudget::unlimited(), reuse);
            assert_eq!(actual.vars, reference.vars);
            assert_eq!(actual.sorted_by, reference.sorted_by);
            assert_eq!(actual.rows, reference.rows);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn capped_merge_keeps_the_ordinary_plan_for_a_short_key_prefix() {
    let k = Variable::new("key").unwrap();
    let v = Variable::new("value").unwrap();
    let cap = crate::QueryBudget {
        max_rows: Some(100),
        ..Default::default()
    };
    for (id, capped, retained) in [(1, true, false), (100, true, true), (1, false, true)] {
        let unlimited = crate::QueryBudget::unlimited();
        let budget = if capped { &cap } else { &unlimited };
        budget::with_query_budget(budget, crate::EbvSemantics::Rec2013, true, || {
            let keys = Bindings::new(
                vec![k.clone()],
                vec![Row::from_slice(&[id]), Row::from_slice(&[id + 1])],
                Some(k.clone()),
            );
            let data = Bindings::new(
                vec![k.clone(), v.clone()],
                (1..=100).map(|i| Row::from_slice(&[i, 7])).collect(),
                Some(k.clone()),
            );
            CHECKED_UNIQUENESS.set(false);
            let out = join_bindings(keys, data);
            assert_eq!(out.rows[0], Row::from_slice(&[id, 7]));
            assert_eq!(CHECKED_UNIQUENESS.get(), retained);
            assert_eq!(budget::replanned(), capped && retained);
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn key_only_merge_skips_uniqueness_scan_for_a_short_prefix() {
    let k = Variable::new("key").unwrap();
    let v = Variable::new("value").unwrap();
    // Both joins decline on these keys. Only the second needs to
    // discover the duplicate, which must produce two matching rows.
    for (id, checked, matches) in [(1, false, 1), (100, true, 2)] {
        let keys = Bindings::new(
            vec![k.clone()],
            (1..=100)
                .chain([100])
                .map(|i| Row::from_slice(&[i]))
                .collect(),
            Some(k.clone()),
        );
        let row = Row::from_slice(&[id, 7]);
        let data = Bindings::new(
            vec![k.clone(), v.clone()],
            vec![row.clone()],
            Some(k.clone()),
        );
        CHECKED_UNIQUENESS.set(false);
        let out = join_bindings(keys, data);
        assert_eq!(CHECKED_UNIQUENESS.get(), checked);
        assert_eq!(out.rows, vec![row; matches]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn key_only_merge_moves_wide_rows_and_releases_spare_capacity() {
    let vars = ["k", "a", "b", "c", "d"].map(|s| Variable::new(s).unwrap());
    let sorted = Some(vars[0].clone());
    let row = Row::from_slice(&[7, 2, 3, 4, 5]);
    let payload = row.as_ptr();
    let mut rows = vec![Row::from_slice(&[1, 2, 3, 4, 5]); 32];
    rows.push(row);
    let data = Bindings::new(vars.to_vec(), rows, sorted.clone());
    let filter = Bindings::new(vec![vars[0].clone()], vec![Row::from_slice(&[7])], sorted);
    let out = join_bindings(filter, data);
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].as_slice(), &[7, 2, 3, 4, 5]);
    assert_eq!(out.rows[0].as_ptr(), payload);
    assert!(out.rows.capacity() < 32);
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
thread_local! {
    pub(super) static DIRECT_SLOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn direct_join_matches_ordered_hash_rows_and_declines_sparse_or_capped_inputs() {
    use crate::QueryBudget;

    let free = QueryBudget::unlimited();
    let rows = QueryBudget {
        max_rows: Some(4 * PAR_THRESHOLD),
        ..free.clone()
    };
    let bytes = QueryBudget {
        max_bytes: Some(1 << 26),
        ..free.clone()
    };
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..free.clone()
    };
    let timed = QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
        ..free.clone()
    };
    let n = PAR_THRESHOLD;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .unwrap();
    // Non-adjacent duplicate build keys, holes, misses on both sides
    // of the interval and rows wider than the inline representation.
    for (len, span, reverse, second, limits, slots) in [
        (n, n, false, "c", &free, n),
        (n, 8 * n, true, "c", &timed, 8 * n),
        (n, 8 * n + 1, false, "c", &free, 0),
        (n, n, false, "a", &free, 0), // composite key
        (n - 1, n, false, "c", &free, 0),
        (n, n, true, "c", &rows, 0),
        (n, n, true, "c", &bytes, 0),
        (n, n, false, "c", &strict, 0),
    ] {
        let lo = if reverse {
            Id::MAX - (span - 1) as Id
        } else {
            10
        };
        let hi = lo + (span - 1) as Id;
        let vars = |names: [&str; 3]| names.map(|name| Variable::new(name).unwrap()).to_vec();
        let build = Bindings::unsorted(
            vars(["a", "k", "b"]),
            (0..len)
                .map(|i| {
                    let k = if i == 1 {
                        hi
                    } else {
                        lo + (i % (len / 2)) as Id
                    };
                    Row::from_slice(&[i as Id + 1, k, 9])
                })
                .collect(),
        );
        let probe = Bindings::unsorted(
            vars(["k", second, "d"]),
            (0..len + usize::from(reverse))
                .rev()
                .map(|i| {
                    let k = match i % 7 {
                        0 => lo - 1,
                        1 => hi,
                        2 => hi - 1,
                        3 if hi < Id::MAX => hi + 1,
                        _ => lo + (i % (len / 2)) as Id,
                    };
                    Row::from_slice(&[k, i as Id + 1, 4])
                })
                .collect(),
        );
        let (l, r) = if reverse {
            (probe, build)
        } else {
            (build, probe)
        };
        let expected = hash_join_ref(&l, &r);
        assert!(!expected.rows.is_empty());
        let out = pool.install(|| {
            budget::with_budget(limits, || {
                DIRECT_SLOTS.set(0);
                let out = join_bindings(l, r);
                budget::check(out.rows.len()).unwrap();
                assert_eq!(DIRECT_SLOTS.get(), slots);
                out
            })
        });
        assert_eq!(out.vars, expected.vars);
        assert_eq!(out.sorted_by, expected.sorted_by);
        assert_eq!(out.rows, expected.rows);
    }

    // With one shared column, an unbound key on either side still
    // matches the other side's bound key through solution compatibility.
    for (x, y) in [(NO_ID, 3), (3, NO_ID)] {
        let k = Variable::new("k").unwrap();
        let left = Bindings::unsorted(
            vec![Variable::new("a").unwrap(), k.clone()],
            vec![Row::from_slice(&[7, x])],
        );
        let right = Bindings::unsorted(vec![k], vec![Row::from_slice(&[y])]);
        assert_eq!(join_bindings(left, right).rows, [Row::from_slice(&[7, 3])]);
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn direct_join_declines_repeated_build_columns() {
    let k = Variable::new("k").unwrap();
    let keys = 1..=PAR_THRESHOLD as Id;
    // SERVICE XML fills only the first column of a repeated variable.
    // A bound second occurrence must also agree with the probe key.
    for second in [NO_ID, 7] {
        let build = Bindings::unsorted(
            vec![k.clone(), Variable::new("v").unwrap(), k.clone()],
            keys.clone()
                .map(|id| Row::from_slice(&[id, 9, second]))
                .collect(),
        );
        let probe = Bindings::unsorted(
            vec![k.clone()],
            keys.clone().map(|id| Row::from_slice(&[id])).collect(),
        );
        let expected = hash_join_ref(&build, &probe);
        assert_eq!(expected.rows.len(), usize::from(second != NO_ID));
        DIRECT_SLOTS.set(0);
        let actual = join_bindings(build, probe);
        assert_eq!(actual.vars, expected.vars);
        assert_eq!(actual.rows.len(), expected.rows.len());
        assert_eq!(actual.rows, expected.rows);
        assert_eq!(DIRECT_SLOTS.get(), 0);
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn direct_join_reuses_probe_slots_only_for_unique_build_keys() {
    let n = PAR_THRESHOLD;
    let vars = |names: &[&str]| names.iter().map(|&v| Variable::new(v).unwrap()).collect();
    let key = |i: usize| 2 * i as Id + 2;
    // A tie builds on the left. Reversing unequal inputs must still emit
    // the build columns first, including when a match spills out of line.
    for (reverse, duplicate, misses) in [
        (false, false, 0),
        (true, false, 5),
        (false, false, 1),
        (true, true, 5),
    ] {
        let build = Bindings::unsorted(
            vars(&["a", "k"]),
            (0..n)
                .map(|i| {
                    let k = if duplicate && i == n - 1 {
                        key(0)
                    } else {
                        key(i)
                    };
                    Row::from_slice(&[i as Id, k])
                })
                .collect(),
        );
        let probe = Bindings::unsorted(
            vars(if reverse {
                &["k", "b", "c", "d"]
            } else {
                &["k", "b"]
            }),
            (0..n + usize::from(reverse))
                .rev()
                .map(|i| {
                    let k = if misses != 0 && i % misses == 0 {
                        [1, key(i / 2) + 1, Id::MAX][i % 3]
                    } else {
                        key(i / 2)
                    };
                    let cells = [k, i as Id, NO_ID, 7];
                    Row::from_slice(&cells[..if reverse { 4 } else { 2 }])
                })
                .collect(),
        );
        let slots = probe.rows.as_ptr();
        let scope = probe.bnode_solution(0);
        let (left, right) = if reverse {
            (probe, build)
        } else {
            (build, probe)
        };
        let expected = hash_join_ref(&left, &right);
        DIRECT_SLOTS.set(0);
        let actual = join_bindings(left, right);
        assert_ne!(DIRECT_SLOTS.get(), 0);
        assert_eq!(actual.vars, expected.vars);
        assert_eq!(actual.sorted_by, expected.sorted_by);
        assert!(actual.rows == expected.rows);
        if misses == 1 {
            assert!(actual.rows.is_empty());
            assert_eq!(actual.rows.capacity(), 0);
        } else {
            assert_eq!(actual.rows.as_ptr() == slots, !duplicate);
            assert_ne!(actual.bnode_solution(0), scope);
        }
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn direct_join_propagates_worker_cancellation_after_flag_clears() {
    use std::sync::{atomic::AtomicBool, Arc};

    let input = || {
        Bindings::unsorted(
            vec![Variable::new("k").unwrap()],
            (1..=PAR_THRESHOLD as Id)
                .map(|i| Row::from_slice(&[i]))
                .collect(),
        )
    };
    let flag = Arc::new(AtomicBool::new(true));
    let limits = crate::QueryBudget::cancelled_by(flag.clone());
    budget::with_budget(&limits, || {
        DIRECT_SLOTS.set(0);
        let out = join_bindings(input(), input());
        assert_eq!(DIRECT_SLOTS.get(), PAR_THRESHOLD);
        assert!(out.rows.is_empty());
        flag.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            budget::check(0).unwrap_err(),
            "query budget exceeded (cancelled)"
        );
    });
}

#[test]
fn cyclicity_classification() {
    assert!(!bgp_is_cyclic(&bgp("PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c }")));
    assert!(bgp_is_cyclic(&bgp(
        "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?a }"
    )));
    assert!(bgp_is_cyclic(&bgp(
        "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?d . ?d ex:e ?a }"
    )));
    // star is acyclic
    assert!(!bgp_is_cyclic(&bgp(
        "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?a ex:e ?c . ?a ex:e ?d }"
    )));
}

#[test]
fn wcoj_matches_binary_over_random_graphs() {
    for seed in [0x1111u64, 0xACE1, 0xDEADBEEF, 0x5EED] {
        let g = random_graph(seed, 25, 120);
        // chain (acyclic)
        assert_plans_agree("PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c }", &g);
        // triangle (cyclic) — the canonical WCOJ win
        assert_plans_agree(
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?a }",
            &g,
        );
        // 4-cycle
        assert_plans_agree(
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?d . ?d ex:e ?a }",
            &g,
        );
        // square with a diagonal (denser cycle)
        assert_plans_agree(
            "PREFIX ex: <http://ex/> SELECT * WHERE { ?a ex:e ?b . ?b ex:e ?c . ?c ex:e ?a . ?a ex:e ?d . ?d ex:e ?c }",
            &g,
        );
    }
}

#[test]
fn wcoj_repeated_variable_pattern() {
    // self-loops: ?x ex:e ?x  — repeated-variable handling in build_trie.
    let g = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:a ex:e ex:a . ex:a ex:e ex:b . ex:b ex:e ex:b .",
        "turtle",
    )
    .unwrap();
    let patterns = bgp("PREFIX ex: <http://ex/> SELECT * WHERE { ?x ex:e ?x }");
    let wcoj = eval_bgp_wcoj(&g, &patterns, None, None, &[], usize::MAX).unwrap();
    assert_eq!(wcoj.rows.len(), 2); // a and b
}

// ---- (sq-5zf8i / §A4) Yannakakis full-semijoin prepass ---------

#[cfg(all(
    feature = "dp-planner",
    feature = "yannakakis",
    not(target_arch = "wasm32")
))]
#[test]
fn yannakakis_scan_does_not_retry_the_same_plan() {
    use crate::{BudgetExceeded, PreparedQuery, QueryBudget, QueryFailure};
    use std::fmt::Write;

    let mut ttl = String::from("@prefix : <urn:> . :s0 :b 1 ; :c 2 .");
    for i in 0..5000 {
        writeln!(ttl, ":s{i} :a {i} .").unwrap();
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query =
        PreparedQuery::parse("PREFIX : <urn:> SELECT * { ?s :a ?x ; :b ?y ; :c ?z }").unwrap();
    for (max_rows, max_bytes, cause) in [
        (Some(100), None, BudgetExceeded::Rows),
        (None, Some(800), BudgetExceeded::Bytes),
    ] {
        let cap = QueryBudget {
            max_rows,
            max_bytes,
            ..Default::default()
        };
        budget::RESTARTS.set(0);
        let error = crate::query_prepared_with_budget_detailed(&graph, &query, &cap).unwrap_err();
        assert_eq!(error, QueryFailure::Budget(cause));
        assert_eq!(budget::RESTARTS.take(), 0);
    }
}

/// A direct unit test for the ENGAGED prepass: a relation large enough to clear the
/// `YANNAKAKIS_MIN_REL` cost-gate, with most rows DANGLING (no join partner), so the
/// reduction actually fires. The prepass result must equal the binary plan's, row for
/// row — the load-bearing answer-equivalence invariant, tested against the in-crate
/// reference executor (not a brute force) so it covers the new public-on-this-feature
/// `eval_bgp_yannakakis` directly. Only compiles in the feature-on matrix leg.
#[cfg(feature = "yannakakis")]
#[test]
fn yannakakis_prepass_engages_and_matches_binary() {
    // 6000 subjects bound by ex:a (>4096 ⇒ above the gate); only the first 10 also have
    // an ex:b, so the join ?s ex:a ?x . ?s ex:b ?y returns 10 rows after dropping 5990
    // dangling ex:a tuples — exactly what the bottom-up semijoin removes.
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..6000u32 {
        ttl.push_str(&format!("ex:s{i} ex:a ex:x{i} .\n"));
        if i < 10 {
            ttl.push_str(&format!("ex:s{i} ex:b ex:y{i} .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let patterns = bgp("PREFIX ex: <http://ex/> SELECT * WHERE { ?s ex:a ?x . ?s ex:b ?y }");

    // Sanity: the ex:a relation really is above the gate (so the prepass engages, not
    // the fallback) — otherwise this test would silently exercise the binary path.
    let prepared = prepare_bgp(&g, &patterns).unwrap();
    assert!(
        prepared.iter().map(|p| p.est).max().unwrap() >= YANNAKAKIS_MIN_REL,
        "test dataset must clear the cost-gate so the prepass engages"
    );

    let prepass = eval_bgp_yannakakis(&g, &patterns, &[]).unwrap();
    let binary = eval_bgp_binary(&g, &patterns, &[]).unwrap();
    assert_eq!(rowset(&prepass), rowset(&binary), "prepass must equal the binary plan");
    assert_eq!(prepass.rows.len(), 10, "exactly the ten joining subjects survive");
}

/// The cost-gate (pure-overhead guard): a tiny BGP below `YANNAKAKIS_MIN_REL` falls back
/// to the binary plan, and the answer is identical. Confirms the guard never changes
/// results. Only compiles in the feature-on matrix leg.
#[cfg(feature = "yannakakis")]
#[test]
fn yannakakis_cost_gate_falls_back_below_threshold() {
    let g = Graph::load_str(
        "@prefix ex: <http://ex/> . ex:s1 ex:a ex:x1 . ex:s1 ex:b ex:y1 . ex:s2 ex:a ex:x2 .",
        "turtle",
    )
    .unwrap();
    let patterns = bgp("PREFIX ex: <http://ex/> SELECT * WHERE { ?s ex:a ?x . ?s ex:b ?y }");
    let prepared = prepare_bgp(&g, &patterns).unwrap();
    assert!(prepared.iter().map(|p| p.est).max().unwrap() < YANNAKAKIS_MIN_REL);
    let prepass = eval_bgp_yannakakis(&g, &patterns, &[]).unwrap();
    let binary = eval_bgp_binary(&g, &patterns, &[]).unwrap();
    assert_eq!(rowset(&prepass), rowset(&binary), "fallback below the gate is result-identical");
    assert_eq!(prepass.rows.len(), 1); // only s1 has both a and b
}

std::thread_local! {
    pub(super) static BINDING_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) static CHECKED_UNIQUENESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static BIND_SEEKS: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static PAYLOAD_SEEK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static MERGED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Count physical scans even when the projection subsequently declines.
pub(super) fn observe_scan(_pattern: IdPattern) {
    BINDING_SCANS.set(BINDING_SCANS.get() + 1);
    #[cfg(feature = "value-join")]
    eqjoin::observe_scan(_pattern);
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn key_list_merge_preserves_payload_order() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from(
        "@prefix : <urn:> . :s0 :key 1 ; :p 2, 3 . :missing :key 2 . :root :want :s0 .",
    );
    for i in 0..PAR_THRESHOLD {
        ttl.push_str(&format!("\n:s{i} :p {i} ."));
        if i % 11 == 0 {
            ttl.push_str(&format!(" :s{i} :key 3 ."));
        }
    }
    ttl.push_str("\n:s0 :small 2, 3 . :s1 :small 4 ; :other 7 . :s22 :small 5, 6 .");
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    let pso = BUILT.contains(&Perm::Pso);
    let mut updated = graph.fork();
    updated
        .apply_delta_nquads("<urn:s0> <urn:p> <urn:added> .", "")
        .unwrap();
    assert!(updated.store().has_overlay());
    let compressed = graph.fork().into_compressed();
    let gt = Some((2, ScanCmp::Num(NumCmp::Gt(2.0))));
    for (graph, keys, data, filter, direct) in [
        (&graph, "?s :key 3", "?s :small ?o", None, pso),
        (&graph, "?s :key 1", "?s :other ?o", None, pso),
        (&graph, "?s :key 1", "?s :small ?o", None, pso),
        (&graph, "?s :key 3", "?s :small ?o", gt, false),
        (&updated, "?s :key 3", "?s :small ?o", None, pso),
        (&compressed, "?s :key 3", "?s :small ?o", None, pso),
        (&graph, "?s :key 1", "?s :p ?o", None, pso),
        (&graph, "?s :key 2", "?s :p ?o", None, pso),
        (&graph, "?s :key 3", "?s :p ?o", None, pso),
        (&graph, ":root :want ?s", "?s :p ?o", None, pso),
        (&graph, "?s :key 1", "?s :key ?o", None, pso),
        (&graph, "?s :key 1", "?s :p ?s", None, false),
        (&graph, "?s :key 1", "?x :p ?s", None, false),
        (&graph, "?s :key 1", "?s :p ?o", gt, false),
        (&updated, "?s :key 1", "?s :p ?o", None, pso),
        (&compressed, "?s :key 1", "?s :p ?o", None, pso),
    ] {
        let body = format!("PREFIX : <urn:> SELECT * WHERE {{ {keys} . {data} }}");
        let prepared = prepare_bgp(graph, &bgp(&body)).unwrap();
        let filters = [None, filter];
        let leaf = |i| eval_join_tree(graph, &prepared, &Leaf(i), &filters, None);
        let reference = join_bindings(leaf(0), leaf(1));
        let merged = try_project_scans(graph, &prepared, &tree, &filters);
        assert_eq!(merged.is_some(), direct, "{body}");
        if let Some(actual) = merged {
            assert_eq!(actual.vars, reference.vars, "{body}");
            assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
            assert_eq!(actual.rows, reference.rows, "{body}");
        }
        let actual = eval_join_tree(graph, &prepared, &tree, &filters, None);
        assert_eq!(rowset(&actual), rowset(&reference), "{body}");
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn compact_compressed_pairs_scan_each_leaf_at_most_once() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::Perm;

    let mut ttl = String::from("<urn:s0> <urn:q> <urn:yes> .\n");
    for i in 0..=PAR_THRESHOLD {
        ttl.push_str(&format!("<urn:s{i}> <urn:p> {i} .\n"));
    }
    let root = std::env::temp_dir().join(oxrdf::BlankNode::default().as_str());
    let dir = root.join("compact");
    Graph::load_str(&ttl, "turtle")
        .unwrap()
        .save_compressed(&dir)
        .unwrap();
    // A full-index reader can also open an image written by a compact build.
    for perm in [Perm::Sop, Perm::Pso, Perm::Ops] {
        std::fs::write(dir.join(format!("perm{}.bin", perm as usize)), []).unwrap();
    }
    let graph = Graph::open(&dir).unwrap();
    let patterns = bgp("SELECT * WHERE { ?s <urn:p> ?v . ?s <urn:q> <urn:yes> }");
    let prepared = prepare_bgp(&graph, &patterns).unwrap();
    assert!(prepared[0].est >= PAR_THRESHOLD);
    // A row cap forces the materialised reference path.
    let budget = crate::QueryBudget {
        max_rows: Some(graph.len()),
        ..Default::default()
    };
    for (i, j) in [(0, 1), (1, 0)] {
        let tree = Join(Box::new(Leaf(i)), Box::new(Leaf(j)));
        let run = || eval_join_tree(&graph, &prepared, &tree, &[], None);
        let reference = budget::with_budget(&budget, run);
        assert_eq!(reference.rows.len(), 1);
        BINDING_SCANS.take();
        let result = run();
        assert!(BINDING_SCANS.take() <= 2, "left leaf {i}");
        assert_eq!(rowset(&result), rowset(&reference));
    }
    drop(graph);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn merged_scans_match_materialised_leaves_in_order() {
    use crate::dp::JoinTree::{Join, Leaf};
    use crate::QueryBudget;
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from(
        "@prefix : <urn:> . :a :p 1, 2, 3, :a ; :q 4, 5 . :b :q 6 . :z :p 7, 8 ; :q 8 . :x :r 9 .",
    );
    for i in 0..257 {
        let pred = if i % 31 == 0 { "q" } else { "p" };
        ttl.push_str(&format!("\n:n{i} :{pred} {i} ."));
    }
    let pso = BUILT.contains(&Perm::Pso);
    let mut updated = Graph::load_str(&ttl, "turtle").unwrap();
    let a = oxrdf::NamedNode::new("urn:a").unwrap();
    let p = oxrdf::NamedNode::new("urn:p").unwrap();
    updated
        .remove_triple(a.clone(), p.clone(), Literal::from(3))
        .unwrap();
    updated.insert_triple(a, p, Literal::from(9)).unwrap();
    for g in [
        updated,
        Graph::load_str(&ttl, "turtle").unwrap(),
        Graph::load_str_compressed(&ttl, "turtle").unwrap(),
    ] {
        let prepare = |body: &str| {
            let patterns = bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
            prepare_bgp(&g, &patterns).unwrap()
        };
        let compare = |body: &str, filters: &[Option<(usize, ScanCmp)>], expected: [bool; 2]| {
            let prepared = prepare(body);
            assert!(prepared.iter().all(|p| !p.unsatisfiable));
            let mut payload_seeks = [false; 2];
            for (i, j) in [(0, 1), (1, 0)] {
                let leaf = |k| eval_join_tree(&g, &prepared, &Leaf(k), filters, None);
                let (left, right) = (leaf(i), leaf(j));
                let two_payloads = left.vars.len() > 1 && right.vars.len() > 1;
                let nonempty = !left.rows.is_empty() && !right.rows.is_empty();
                let reference = join_bindings(left, right);
                let tree = Join(Box::new(Leaf(i)), Box::new(Leaf(j)));
                MERGED_SCANS.take();
                BIND_SEEKS.take();
                PAYLOAD_SEEK.take();
                let merged = try_project_scans(&g, &prepared, &tree, filters);
                payload_seeks[i] = PAYLOAD_SEEK.take();
                assert_eq!(MERGED_SCANS.take(), usize::from(expected[i]), "{body}");
                assert_eq!(merged.is_some(), expected[i], "{body}");
                if expected[i] {
                    let seeks = BIND_SEEKS.take();
                    assert_eq!(seeks[2], 0, "{body}");
                    // Disjoint, nonempty payload ranges must cross a gap.
                    if !two_payloads {
                        assert_eq!(seeks, [0; 3], "{body}");
                    } else if nonempty && reference.rows.is_empty() {
                        assert_ne!(seeks, [0; 3], "{body}");
                    }
                }
                if let Some(actual) = merged {
                    assert_eq!(actual.vars, reference.vars, "{body}");
                    assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
                    assert_eq!(actual.rows, reference.rows, "{body}");
                }
            }
            payload_seeks
        };
        // :b has only :q and :n1 has only :p. Each merge must seek exactly
        // one side to exhaustion, and reversing the scans swaps that side.
        let seeks = compare(":b ?k ?a . :n1 ?k ?b", &[], [true; 2]);
        assert_eq!(seeks, [true; 2]);
        // The two payloads have gaps and duplicate subjects. Check the
        // ordinary seek in both orientations as well as the full product.
        let seeks = compare("?k :p ?a . ?k :q ?b", &[], [pso; 2]);
        if pso {
            assert_eq!(seeks, [true; 2]);
        }
        for (body, expected) in [
            ("?k :p ?a . ?k :r ?b", pso),
            ("?k :p 1 . ?k :q 4", true),
            ("?k :p 1 . ?k :q 6", true),
            ("?k :p 6 . ?k :q 4", true),
            ("?k :p 1 . ?k :q 1", true),
            (":a :p ?k . :z :p ?k", true),
            (":a ?k ?a . :z ?k ?b", true),
            ("?k ?p 1 . ?k ?q 4", true),
            ("?k ?p ?o . ?k :q 4", true),
            ("?k :p ?k . ?k :q ?b", false),
            ("?k :p ?v . ?k :q ?v", false),
            ("?k :p ?a . ?x :q ?k", false),
            ("?k ?p ?o . ?k ?q ?v", false),
        ] {
            compare(body, &[], [expected; 2]);
        }
        // Distinct keys force at least one gap in the payload range.
        for body in ["?k :p 1 . ?k :q ?b", "?k :p 7 . ?k :q ?b"] {
            let seeks = compare(body, &[], [pso; 2]);
            if pso {
                assert!(!seeks[1], "{body}");
            }
        }
        let body = ":a ?k ?a . :z ?k ?b";
        compare(body, &[Some((2, ScanCmp::Num(NumCmp::Gt(2.0))))], [false; 2]);
        for budget in [
            QueryBudget {
                max_rows: Some(2048),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(65536),
                ..Default::default()
            },
            QueryBudget {
                strict_numeric_capacity: true,
                ..Default::default()
            },
        ] {
            budget::with_budget(&budget, || compare(body, &[], [false; 2]));
        }
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        budget::with_budget(&QueryBudget::cancelled_by(flag.clone()), || {
            compare(body, &[], [true; 2]);
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            let prepared = prepare(body);
            let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
            assert!(eval_join_tree(&g, &prepared, &tree, &[], None)
                .rows
                .is_empty());
            flag.store(false, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(
                budget::check(0).unwrap_err(),
                "query budget exceeded (cancelled)"
            );
        });
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
std::thread_local! {
    pub(super) static PROJECTED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn projected_scans_match_filtered_and_unfiltered_leaves() {
    use crate::dp::JoinTree::Leaf;
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::new();
    for i in 0..PAR_THRESHOLD + 3 {
        ttl.push_str(&format!("<urn:s> <urn:p> {i} .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let pso = BUILT.contains(&Perm::Pso);
    let filter = Some((2, ScanCmp::Num(NumCmp::Gt(10.0))));
    for (body, cmp, projected) in [
        ("<urn:s> <urn:p> ?o", None, true),
        ("<urn:s> ?p ?o", None, true),
        ("?s <urn:p> ?o", None, pso),
        ("?s ?p ?o", None, true),
        ("?s ?p ?s", None, false),
        ("<urn:s> ?p ?o", filter, false),
        ("?s ?p 1", None, false),
    ] {
        let patterns = bgp(&format!("SELECT * WHERE {{ {body} }}"));
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let p = &prepared[0];
        let reference = scan_to_bindings(
            &graph,
            &p.id_pat,
            &p.pos_vars,
            None,
            cmp,
            None,
            #[cfg(feature = "semijoin-bitmap")]
            None,
        );
        PROJECTED_SCANS.take();
        let actual = eval_join_tree(&graph, &prepared, &Leaf(0), &[cmp], None);
        assert_eq!(PROJECTED_SCANS.take(), usize::from(projected), "{body}");
        assert_eq!(actual.vars, reference.vars, "{body}");
        assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
        assert!(actual.rows == reference.rows, "{body}");
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
std::thread_local! {
    static MERGE_POLLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CANCEL_MERGE: std::cell::Cell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
pub(super) fn observe_merge_poll() {
    MERGE_POLLS.set(MERGE_POLLS.get() + 1);
    if MERGE_POLLS.get() == 2 {
        if let Some(flag) = CANCEL_MERGE.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn scan_runs_batch_polls_across_keys_and_within_products() {
    use crate::dp::JoinTree::{Join, Leaf};
    use crate::QueryBudget;
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..50_001 {
        ttl.push_str(&format!(":n{i} :key :yes .\n"));
        if i % 3 == 0 {
            ttl.push_str(&format!(":n{i} :p {i}, :extra .\n"));
        }
    }
    for i in 0..64 {
        ttl.push_str(&format!(":a :many {i} . :b :many {i} .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let capped = QueryBudget {
        max_rows: Some(graph.len()),
        ..Default::default()
    };
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancellable = QueryBudget::cancelled_by(flag.clone());
    let pso = BUILT.contains(&Perm::Pso);
    for (body, count, eligible) in [
        #[cfg(feature = "parallel")]
        ("?s :key :yes . ?s :p ?v", 33_334, pso),
        ("?s :key ?value . ?s :p ?v", 33_334, pso),
        (":a ?k ?x . :b ?k ?y", 64 * 64, true),
        ("?s ?p :extra . ?s ?q ?o", 50_001, true),
        (":a ?k 0 . :b ?k 0", 1, false),
        (":a ?k 0 . :b ?k ?v", 64, false),
        ("?s :key :yes . ?s :p ?s", 0, false),
    ] {
        let patterns = bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        for (i, j) in [(0, 1), (1, 0)] {
            let tree = Join(Box::new(Leaf(i)), Box::new(Leaf(j)));
            let run = || eval_join_tree(&graph, &prepared, &tree, &[], None);
            MERGE_POLLS.take();
            let reference = budget::with_budget(&capped, run);
            assert_eq!(MERGE_POLLS.take(), 0);
            assert_eq!(reference.rows.len(), count);
            let result = budget::with_budget(&cancellable, run);
            let polls = MERGE_POLLS.take();
            if eligible {
                assert!((2..32).contains(&polls), "{body} left {i}, {polls} polls");
            } else {
                assert_eq!(polls, 0);
            }
            assert_eq!(result.vars, reference.vars);
            assert_eq!(result.sorted_by, reference.sorted_by);
            assert!(result.rows == reference.rows, "{body} left {i}");

            // The second poll must interrupt even a single matching key.
            if eligible {
                CANCEL_MERGE.set(Some(flag.clone()));
                budget::with_budget(&cancellable, || {
                    let partial = run();
                    assert!(!partial.rows.is_empty() && partial.rows.len() < count);
                    assert_eq!(MERGE_POLLS.take(), 2);
                    flag.store(false, std::sync::atomic::Ordering::Relaxed);
                    assert_eq!(
                        budget::check(0).unwrap_err(),
                        "query budget exceeded (cancelled)"
                    );
                });
            }
        }
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_updates_reach_both_sides_of_a_pair() {
    use crate::dp::JoinTree::{Join, Leaf};
    let mut data =
        String::from("@prefix : <urn:> . :a :key :yes ; :small :v ; :large :v . :b :key :yes .");
    for i in 0..PAR_THRESHOLD {
        data.push_str(&format!(" :s{i} :large :v ."));
    }
    let g = Graph::load_str(&data, "turtle").unwrap();
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    for p in ["small", "large"] {
        let patterns = bgp(&format!(
            "PREFIX : <urn:> SELECT * WHERE {{ ?s :key :yes . ?s :{p} ?v }}"
        ));
        for (pred, obj) in [("key", "yes"), (p, "v")] {
            for (pending, fresh, _) in pending_cases(
                &g,
                &format!("<urn:fresh> <urn:{pred}> <urn:{obj}> ."),
                &format!("<urn:a> <urn:{pred}> <urn:{obj}> ."),
            ) {
                let prepared = prepare_bgp(&pending, &patterns).unwrap();
                let leaf = |i| eval_join_tree(&fresh, &prepared, &Leaf(i), &[], None);
                let expected = join_bindings(leaf(0), leaf(1));
                let got = eval_join_tree(&pending, &prepared, &tree, &[], None);
                assert_eq!(rowset(&got), rowset(&expected));
            }
        }
    }
}
