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

/// Each position holds one of three variables or a constant, in every combination.
#[test]
fn scans_bind_every_mix_of_variables() {
    let g = Graph::load_str(
        "@prefix : <urn:> . :a :a :a, :b . :a :b :a, :b, :c . :b :a :a, :b . :b :b :b . :b :c :c . :c :a :b .",
        "turtle",
    )
    .unwrap();
    let constant = g.id_of(&Term::NamedNode(oxrdf::NamedNode::new_unchecked("urn:b"))).unwrap();
    let names = ["x", "y", "z"].map(Variable::new_unchecked);
    for mix in 0..64 {
        let slots = [mix & 3, (mix >> 2) & 3, mix >> 4];
        let vars = slots.map(|slot| names.get(slot).cloned());
        let pattern = slots.map(|slot| (slot == 3).then_some(constant));
        let mut columns: Vec<Variable> = Vec::new();
        for v in vars.iter().flatten() {
            if !columns.contains(v) {
                columns.push(v.clone());
            }
        }
        let mut want: Vec<Vec<Id>> = g
            .iter_ids()
            .filter(|t| {
                let fits = |i: usize| match &vars[i] {
                    None => t[i] == constant,
                    v => (0..i).all(|j| &vars[j] != v || t[j] == t[i]),
                };
                (0..3).all(fits)
            })
            .map(|t| columns.iter().map(|c| t[vars.iter().position(|v| v.as_ref() == Some(c)).unwrap()]).collect())
            .collect();
        want.sort();
        let found = scan_to_bindings(
            &g, &pattern, &vars, None, None, None,
            #[cfg(feature = "semijoin-bitmap")]
            None,
        );
        assert_eq!(found.vars, columns);
        let mut rows: Vec<Vec<Id>> = found.rows.iter().map(|row| row.to_vec()).collect();
        rows.sort();
        assert_eq!(rows, want, "{slots:?}");
    }
}

#[test]
fn streamed_merge_limits_apply_to_blocks_instead_of_the_whole_group() {
    use crate::QueryBudget;
    use sjoin::Budget;

    let limits = QueryBudget { max_rows: Some(7), ..QueryBudget::unlimited() };
    budget::with_budget(&limits, || {
        let blocks = BlockBudget(EngineBudget::new());
        assert!(blocks.poll_within_group());
        assert!(!blocks.refuses(sjoin::GROUP_POLL + 1));
        assert!(!blocks.exhausted(7));
        assert!(blocks.exhausted(8));
        assert!(budget::failure().is_some());
    });
}

/// The joins read the clock and the cancel flag after some work, but compare caps at each poll.
#[test]
fn joins_stop_soon_after_a_limit() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};
    use budget::with_budget;
    use sjoin::Budget;
    use std::sync::atomic::{AtomicBool, Ordering};
    const WORK: usize = EngineBudget::WORK;

    // `grown` new rows between two polls.
    for (grown, most) in [(0, WORK), (3, WORK / 4), (WORK, 1)] {
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        with_budget(&QueryBudget::cancelled_by(flag.clone()), || {
            let limits = EngineBudget::new();
            assert!(!limits.exhausted(0));
            flag.store(true, Ordering::Relaxed);
            let polls = (1..).take_while(|i| !limits.exhausted(i * grown)).count();
            assert_eq!(polls, most - usize::from(grown == WORK), "{grown}");
            assert!(limits.exhausted(polls * grown), "it stays stopped");
            assert!(EngineBudget::new().exhausted(0), "a new join reads the flag at once");
        });
    }

    let side = |other: &str, n: usize, key: fn(Id) -> Id| {
        let mut b = Bindings::unsorted(
            ["k", other].map(Variable::new_unchecked).to_vec(),
            (0..n as Id).map(|i| Row::from_slice(&[key(i), i])).collect(),
        );
        b.sorted_by = Some(b.vars[0].clone());
        b
    };
    let n = 4 * WORK;
    let same = [side("a", n, |i| i), side("b", n, |i| i)];
    let apart = [side("a", n, |i| 2 * i), side("b", n, |i| 2 * i + 1)];
    type Join = fn(&[Bindings; 2]) -> Bindings;
    let merge: Join = |[l, r]| merge_join_to(l, r, &l.vars[0], None);
    let hash: Join = |[l, r]| hash_join_to(l, r, false, None);
    for join in [merge, hash] {
        assert_eq!(join(&same).rows.len(), n);
        assert!(join(&apart).rows.is_empty());
        let failed = Some(QueryFailure::Budget(BudgetExceeded::Cancelled));
        // The flag goes up at the first read after the row, which is the poll that stops.
        bind_join_run_grouping::cancel_at(1..WORK + 1, 0, |limits| {
            with_budget(limits, || {
                let rows = join(&same).rows.len();
                assert!(rows <= WORK, "{rows}");
                assert_eq!(budget::failure(), failed);
            })
        });
        // Without a match no row counts, and the polls alone lead to the next read.
        bind_join_run_grouping::cancel_at(0..1, 1, |limits| {
            with_budget(limits, || {
                join(&apart);
                assert_eq!(budget::failure(), failed);
            })
        });
        for (rows, bytes) in [(Some(7), None), (None, Some(7 * 3 * size_of::<Id>()))] {
            let limits = QueryBudget { max_rows: rows, max_bytes: bytes, ..QueryBudget::unlimited() };
            with_budget(&limits, || {
                assert_eq!(join(&same).rows.len(), 8);
                assert!(budget::failure().is_some());
            });
        }
    }

    // Three nested joins, where every level has to stop.
    let mut everyone = String::from("@prefix : <http://ex/> .");
    for i in 0..40 {
        everyone += &format!(" :n{i} :e {} .", (0..40).map(|j| format!(":n{j}")).collect::<Vec<_>>().join(", "));
    }
    let g = Graph::load_str(&everyone, "turtle").unwrap();
    let triangle = bgp("PREFIX : <http://ex/> SELECT * WHERE { ?a :e ?b . ?b :e ?c . ?c :e ?a }");
    let run = || eval_bgp_wcoj(&g, &triangle, None, None, &[], usize::MAX).unwrap().rows.len();
    assert_eq!(run(), 40 * 40 * 40);
    let rows = bind_join_run_grouping::cancel_at(1..WORK + 1, 0, |limits| with_budget(limits, run));
    assert!((1..=WORK).contains(&rows), "{rows}");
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
    pub(super) static SUBJECT_SKIPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static BIND_SEEKS: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static PAYLOAD_SEEK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
    pub(super) static KEYED_STAR_STEPS: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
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
fn key_list_merge_preserves_payload_order_and_selective_probes() {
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
        (&graph, "?s :key 1", "?s :small ?o", None, false),
        (&graph, "?s :key 3", "?s :small ?o", gt, false),
        (&updated, "?s :key 3", "?s :small ?o", None, pso),
        (&compressed, "?s :key 3", "?s :small ?o", None, false),
        (&graph, "?s :key 1", "?s :p ?o", None, pso),
        (&graph, "?s :key 2", "?s :p ?o", None, pso),
        (&graph, "?s :key 3", "?s :p ?o", None, pso),
        (&graph, ":root :want ?s", "?s :p ?o", None, pso),
        (&graph, "?s :key 1", "?s :key ?o", None, false),
        (&graph, "?s :key 1", "?s :p ?s", None, false),
        (&graph, "?s :key 1", "?x :p ?s", None, false),
        (&graph, "?s :key 1", "?s :p ?o", gt, false),
        (&updated, "?s :key 1", "?s :p ?o", None, false),
        (&compressed, "?s :key 1", "?s :p ?o", None, false),
    ] {
        let body = format!("PREFIX : <urn:> SELECT * WHERE {{ {keys} . {data} }}");
        let prepared = prepare_bgp(graph, &bgp(&body)).unwrap();
        let filters = [None, filter];
        let leaf = |i| eval_join_tree(graph, &prepared, &Leaf(i), &filters, None);
        let reference = join_bindings(leaf(0), leaf(1));
        // A selective indexed plan must still be able to use point probes.
        assert!(try_project_scans(graph, &prepared, &tree, &filters, Some(false), None).is_none());
        MERGED_SCANS.take();
        BINDING_SCANS.take();
        let actual = eval_join_tree(graph, &prepared, &tree, &filters, None);
        assert_eq!(MERGED_SCANS.take(), usize::from(direct), "{body}");
        assert_eq!(BINDING_SCANS.take(), 2, "{body}");
        assert_eq!(actual.vars, reference.vars, "{body}");
        assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
        assert_eq!(actual.rows, reference.rows, "{body}");
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn compact_compressed_fallback_scans_each_leaf_once() {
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
        assert_eq!(BINDING_SCANS.take(), 2, "left leaf {i}");
        assert_eq!(result.vars, reference.vars);
        assert_eq!(result.sorted_by, reference.sorted_by);
        assert_eq!(result.rows, reference.rows);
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
                let actual = eval_join_tree(&g, &prepared, &tree, filters, None);
                payload_seeks[i] = PAYLOAD_SEEK.take();
                assert_eq!(MERGED_SCANS.take(), usize::from(expected[i]), "{body}");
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
                assert_eq!(actual.vars, reference.vars, "{body}");
                assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
                assert_eq!(actual.rows, reference.rows, "{body}");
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
        // Only the reverse orientation can check PSO on the first scan.
        // Distinct keys force at least one gap in that payload range.
        for body in ["?k :p 1 . ?k :q ?b", "?k :p 7 . ?k :q ?b"] {
            let seeks = compare(body, &[], [false, pso]);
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
    pub(super) static PROJECTION_RANGES: std::cell::RefCell<Vec<(sparq_core::store::Perm, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static SIBLING_ROWS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    pub(super) static PROJECTED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static OBJECT_POSTING_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CHAIN_BUILD: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    pub(super) static CHAIN_CAPACITY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CHAIN_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CHAIN_GROUPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PROBED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn sorted_sibling_restricts_only_an_ordered_subject_scan() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from(
        "@prefix : <urn:> . :a :p 1, 2 ; :q 3 ; :r 4 ; :t 5 .
         :z :p 7 ; :q 8 . :miss :m 0 ; :q 0 . :a :small 1 ; :both 1 .
         :hub :q 9 ; :only 1, 2 ; :both 1 .",
    );
    for i in 0..PAR_THRESHOLD {
        ttl.push_str(&format!(" :n{i} :large {i} . :hub :large {i} ."));
        if i < 512 {
            ttl.push_str(&format!(" :n{i} :small {i} ."));
        }
    }
    ttl.push_str(" :a :large 1, 2, 3 . :z :large 4 .");
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    for graph in [graph.fork(), graph.into_compressed()] {
        let pso = BUILT.contains(&Perm::Pso);
        let projection = [Variable::new("s").unwrap()];
        let gt = Some((2, ScanCmp::Num(NumCmp::Gt(2.0))));
        for (body, predicate, project, filter, kept) in [
            ("?s :p ?a ; :q ?b", "?s :small ?c", false, None, Some(1)),
            ("?s :p ?a ; :q ?b", "?s :large ?c", true, None, Some(4)),
            ("?s :p ?a ; :m ?b", "?s :small ?c", false, None, Some(0)),
            ("?x :p ?s ; :q ?b", "?s :small ?c", false, None, None),
            ("?s :m ?a ; :q ?b", "?s :large ?c", true, None, Some(0)),
            ("?s :p ?a ; :q ?b ; :r ?d", "?s :large ?c", true, None, None),
            (
                "?s :p ?a ; :q ?b ; :r ?d ; :t ?e",
                "?s :large ?c",
                true,
                None,
                Some(3),
            ),
            (
                "?s :only ?a ; :q ?b",
                "?s :large ?c",
                true,
                None,
                Some(PAR_THRESHOLD),
            ),
            ("?s :both ?a ; :q ?b", "?s :large ?c", true, None, None),
            ("?s :p ?a ; :q ?b", "?s :large ?a", true, None, None),
            ("?s :p ?a ; :q ?b", "?s :large ?s", true, None, None),
            ("?s :p ?a ; :q ?b", "?s :large ?c", true, gt, None),
            ("?s :p ?a ; :q ?b", "?s :r ?c", false, None, None),
        ] {
            let query = format!("PREFIX : <urn:> SELECT * WHERE {{ {body} . {predicate} }}");
            let prepared = prepare_bgp(&graph, &bgp(&query)).unwrap();
            let last = prepared.len() - 1;
            let left = (1..last).fold(Leaf(0), |l, i| Join(Box::new(l), Box::new(Leaf(i))));
            let mut filters = vec![None; last];
            filters.push(filter);
            let vars = project.then_some(projection.as_slice());
            let eval =
                |tree: &crate::dp::JoinTree| eval_join_tree(&graph, &prepared, tree, &filters, None);
            let (l, r) = (eval(&left), eval(&Leaf(last)));
            let reference = match vars {
                Some(v) => join_projected(l, r, v),
                None => join_bindings(l, r),
            };
            let tree = Join(Box::new(left), Box::new(Leaf(last)));
            SIBLING_ROWS.take();
            BINDING_SCANS.take();
            let actual = eval_join_tree(&graph, &prepared, &tree, &filters, vars);
            assert_eq!(BINDING_SCANS.take(), prepared.len(), "{query}");
            assert_eq!(SIBLING_ROWS.take(), kept.filter(|_| pso), "{query}");
            assert_eq!(actual.vars, reference.vars, "{query}");
            assert_eq!(actual.sorted_by, reference.sorted_by, "{query}");
            assert!(actual.rows == reference.rows, "{query}");
            if kept == Some(1) {
                let limits = crate::QueryBudget {
                    max_rows: Some(graph.len()),
                    ..Default::default()
                };
                let capped = budget::with_budget(&limits, || eval(&tree));
                assert_eq!(SIBLING_ROWS.take(), None);
                assert_eq!(capped.rows, reference.rows);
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
fn chain_skips_only_subjects_that_cannot_join_its_left_sibling() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::{Perm, BUILT};

    // A long subject run crosses the prefix boundary. Keep duplicate
    // sibling keys and include a key at the far end of the probe.
    let mut ttl = String::from(
        "@prefix : <urn:> . :start :edge :first ; :via :first . :first :all :value ; :rare :value .
         :x :batch :early ; :pick :s0, :s9, :missing . :y :pick :s0 .
         :s0 :other :value ; :edge :missing . :x :absent :missing .
         :x :full :wide ; :over :wide, :s0 ; :few :start . :y :full :wide .",
    );
    for i in 0..PAR_THRESHOLD {
        let group = i * 10 / PAR_THRESHOLD;
        let rare = if i == 0 { "k" } else { "unused" };
        // One fewer link than :all makes :via the build side. Give
        // :wide exactly one batch and scatter :s0 links across the scan.
        if i != 0 {
            let owner = match i {
                1..=1024 => "wide",
                _ if i % 100 == 0 => "s0",
                _ if i % 2000 == 1 => "s9",
                _ => "rest",
            };
            ttl.push_str(&format!(" :{owner} :via :k{i} ."));
        }
        if i < 512 {
            ttl.push_str(&format!(" :missing :many :k{i} ."));
        }
        ttl.push_str(&format!(
            "\n:s{group} :edge :k{i} . :k{i} :all :value ; :near :value . :{rare}{i} :rare :value ."
        ));
    }
    // :early puts :k2 out of order and twice in the first group.
    // :tail has a hole and a scalar tail. :below starts outside the
    // build range, so it must stay entirely scalar.
    ttl.push_str(
        " :early :edge :k2 . :tail :edge :first, :missing, :k0, :k1, :k2, :k3, :k4, :k5, :k6 .
          :below :edge :start, :k0, :k1, :k2, :k3, :k4, :k5, :k6 . :x :low :below .",
    );
    for i in 0..15 {
        ttl.push_str(&format!(" :owner{i} :batch :tail ."));
    }
    // Put the final join key well beyond the populated range. A small
    // set of subject runs can then probe the sorted build directly.
    // Use the serial TriG reader so :start stays in the probe prefix.
    let (mut dict, mut ids) = Graph::parse_to_triples(&ttl, "trig").unwrap();
    for i in dict.len()..300_000 {
        dict.intern_blank(&i.to_string());
    }
    let last = dict.intern_iri("urn:last");
    let end = dict.intern_iri("urn:end");
    for predicate in ["urn:edge", "urn:via"] {
        ids.push([end, dict.intern_iri(predicate), last]);
    }
    for predicate in ["urn:all", "urn:rare"] {
        ids.push([last, dict.intern_iri(predicate), end]);
    }
    for owner in ["urn:x", "urn:y"] {
        ids.push([dict.intern_iri(owner), dict.intern_iri("urn:few"), end]);
    }
    // Keep the same unique keys, but put an unbound payload at the far
    // end of the build in each orientation.
    let via = dict.intern_iri("urn:via");
    let all = dict.intern_iri("urn:all");
    let bad_via = dict.intern_iri("urn:bad_via");
    let bad_all = dict.intern_iri("urn:bad_all");
    let bad = ids.iter().filter_map(|&[s, p, o]| {
        if p == via {
            Some([if o == last { NO_ID } else { s }, bad_via, o])
        } else if p == all {
            Some([s, bad_all, if s == last { NO_ID } else { o }])
        } else {
            None
        }
    });
    ids.extend(bad.collect::<Vec<_>>());
    let graph = Graph::from_parts(dict, ids);
    let chain = Join(Box::new(Leaf(1)), Box::new(Leaf(2)));
    let tree = Join(Box::new(Leaf(0)), Box::new(chain));
    for (left, edge, predicate, project, prune) in [
        ("?x :batch ?s", "edge", "all", false, true),
        ("?x :low ?s", "edge", "all", false, true),
        ("?x :few ?s", "edge", "all", false, true),
        ("?x :few ?s", "via", "all", false, true),
        ("?x :few ?s", "edge", "bad_all", false, false),
        ("?x :few ?s", "bad_via", "all", false, false),
        // A short prefix must retain its hits and still find the far key.
        ("?x :few ?s", "edge", "rare", false, false),
        ("?x :few ?s", "via", "rare", false, false),
        ("?x :pick ?s", "edge", "near", false, true), // narrow key span
        ("?x :pick ?s", "edge", "all", false, true),
        ("?x :absent ?s", "edge", "all", false, true),
        // The chain is shorter than the sibling, so it must build first.
        ("?x :pick ?s", "edge", "rare", false, false),
        ("?x :pick ?s", "edge", "all", true, false),
        ("?s :other ?v", "edge", "all", false, false),
        ("?s :many ?x", "edge", "all", false, false),
        ("?x :pick ?s", "via", "all", false, true),
        ("?x :absent ?s", "via", "all", false, true),
        ("?x :full ?s", "via", "all", false, true),
        ("?x :over ?s", "via", "all", false, false),
        ("?x :pick ?s", "via", "rare", false, false),
        ("?x :pick ?s", "via", "all", true, false),
        ("?s :other ?v", "via", "all", false, false),
    ] {
        let patterns = bgp(&format!(
            "PREFIX : <urn:> SELECT * WHERE {{ {left} . ?s :{edge} ?k . ?k :{predicate} ?v }}"
        ));
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        let leaf = |i| eval_join_tree(&graph, &prepared, &Leaf(i), &[], None);
        let right = join_bindings(leaf(1), leaf(2));
        let projection = [Variable::new("s").unwrap()];
        let projection = project.then_some(projection.as_slice());
        let expected = match projection {
            Some(vars) => join_projected(leaf(0), right, vars),
            None => join_bindings(leaf(0), right),
        };
        CHAIN_BUILD.set((usize::MAX, usize::MAX));
        CHAIN_PROBES.take();
        CHAIN_GROUPED.take();
        let actual = eval_join_tree(&graph, &prepared, &tree, &[], projection);
        assert_eq!(actual.vars, expected.vars);
        assert_eq!(actual.sorted_by, expected.sorted_by);
        assert!(actual.rows == expected.rows, "{left} {edge} {predicate}");
        let probes = CHAIN_PROBES.take();
        if BUILT.contains(&Perm::Pso) {
            let scan = prepared[1].est.max(prepared[2].est);
            let (slots, verified) = CHAIN_BUILD.take();
            let grouped = CHAIN_GROUPED.take();
            if edge == "bad_via" || predicate == "bad_all" {
                assert!(probes > 0);
                assert_eq!(slots, usize::MAX, "unbound payload must decline");
                continue;
            }
            if left == "?x :batch ?s" {
                // Two groups in the prefix, then one in the retained run.
                assert_eq!(grouped, 24);
                assert_eq!(probes, 17 + 9);
                assert_eq!(actual.rows.len(), 1 + 15 * 8);

                // An unrelated update keeps the uniqueness proof. Replacing
                // one key with a duplicate preserves the stale distinct count.
                let mut pending = graph.fork();
                pending
                    .apply_delta_nquads("<urn:x> <urn:extra> <urn:y> .", "")
                    .unwrap();
                let got = eval_join_tree(&pending, &prepared, &tree, &[], projection);
                assert_eq!(CHAIN_BUILD.take(), (0, 0));
                assert_eq!(CHAIN_PROBES.take(), probes);
                assert_eq!(got.rows, expected.rows);
                pending
                    .apply_delta_nquads(
                        "<urn:k2> <urn:all> <urn:second> .",
                        "<urn:k3> <urn:all> <urn:value> .",
                    )
                    .unwrap();
                let prepared = prepare_bgp(&pending, &patterns).unwrap();
                let got = eval_join_tree(&pending, &prepared, &tree, &[], projection);
                let mut rebuilt = pending.fork();
                rebuilt.compact().unwrap();
                let leaf = |i| eval_join_tree(&rebuilt, &prepared, &Leaf(i), &[], None);
                let reference = join_bindings(leaf(0), join_bindings(leaf(1), leaf(2)));
                assert_eq!(rowset(&got), rowset(&reference));

                // Even matching saved counts must leave verification on.
                let root = std::env::temp_dir().join(oxrdf::BlankNode::default().as_str());
                let dir = root.join("chain");
                graph.save(&dir).unwrap();
                let reopened = Graph::open(&dir).unwrap();
                let result = eval_join_tree(&reopened, &prepared, &tree, &[], projection);
                assert_eq!(CHAIN_BUILD.take(), (0, prepared[2].est));
                assert_eq!(result.vars, expected.vars);
                assert_eq!(result.rows, expected.rows);
                drop(reopened);
                std::fs::remove_dir_all(root).unwrap();
            } else if left == "?x :low ?s" {
                assert_eq!(grouped, 0);
                assert_eq!(probes, 1 + 8);
                assert_eq!(actual.rows.len(), 7);
            } else if left == "?x :few ?s" {
                // One matching prefix row and two copies of the far key.
                assert_eq!(grouped, 0);
                assert_eq!(actual.rows.len(), 3);
                if prune {
                    // Both orientations miss once before the third hit.
                    assert_eq!(probes, 5);
                }
            } else if left == "?x :full ?s" {
                // Two sibling rows share a single batch of links.
                assert_eq!(actual.rows.len(), 2048);
                assert_eq!(probes, 1026);
            }
            if prune
                && (edge == "via"
                    || matches!(
                        left,
                        "?x :few ?s" | "?x :absent ?s" | "?x :batch ?s" | "?x :low ?s"
                    ))
            {
                assert_eq!(slots, 0);
                assert_eq!(verified, 0);
            } else {
                assert!(slots > 0 && slots < usize::MAX, "{left} {edge} {predicate}");
                assert_eq!(verified, prepared[1].est.min(prepared[2].est));
            }
            if prune {
                assert!((1..scan).contains(&probes), "{left} {edge} {predicate}");
            } else {
                assert_eq!(probes, scan, "{left} {edge} {predicate}");
            }
            if left == "?x :pick ?s" && edge == "edge" && predicate == "all" && prune {
                // The deferred reserve includes a short prefix from the sibling.
                let limit = crate::QueryBudget {
                    max_rows: Some(2000),
                    ..Default::default()
                };
                CHAIN_CAPACITY.take();
                let (_, error) = planning::limits_tests::first_attempt(&limit, || {
                    eval_join_tree(&graph, &prepared, &tree, &[], projection)
                });
                assert_eq!(
                    error,
                    Some(crate::QueryFailure::Budget(crate::BudgetExceeded::Rows))
                );
                assert!((2001..=2048).contains(&CHAIN_CAPACITY.take()));
            }
        } else {
            assert_eq!(probes, 0);
        }
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn scan_probes_match_materialised_join_in_probe_order() {
    use crate::dp::JoinTree::{Join, Leaf};
    use crate::QueryBudget;
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from(
        "@prefix : <urn:> . :seed :x :s0, :s7, :absent ; :y :s0 .
         :links :x :obj, :second ; :y :obj . :obj :payload :x . :s0 :pad :once, :s0 .
         :ref :x :s0 . :x :label 1, 2 . :y :label 3 . :s0 :detail 1, 2 ; :x :s0 .",
    );
    for i in 0..PAR_THRESHOLD {
        let object = [":obj", ":miss", ":second"][i % 3];
        let target = if i == 1 { ":miss" } else { ":obj" };
        let reverse = PAR_THRESHOLD - 1 - i;
        ttl.push_str(&format!(
            "\n:s{i} :pad {object} ; :next :s{reverse} ; :gap :s{i} . :hub :s{i} {target} ."
        ));
    }
    ttl.push_str(&format!(" :s0 :pad :s{}, 8 ; :gap 7 .", PAR_THRESHOLD - 1));
    for i in 0..2049 {
        ttl.push_str(&format!(" :s{i} :fan :once ."));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let compare = |body: &str, filter: Option<(usize, ScanCmp)>, project: bool, expected: bool| {
        let patterns = bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
        let prepared = prepare_bgp(&graph, &patterns).unwrap();
        assert!(prepared.iter().all(|p| !p.unsatisfiable));
        let filters = [filter];
        let projection = [Variable::new("s").unwrap()];
        let projection = project.then_some(projection.as_slice());
        for reverse in [false, true] {
            let mut l = Leaf(0);
            let mut r = if prepared.len() == 3 {
                Join(Box::new(Leaf(1)), Box::new(Leaf(2)))
            } else {
                Leaf(1)
            };
            if reverse {
                std::mem::swap(&mut l, &mut r);
            }
            let eval = |tree| eval_join_tree(&graph, &prepared, tree, &filters, None);
            let reference = match projection {
                Some(vars) => join_projected(eval(&l), eval(&r), vars),
                None => join_bindings(eval(&l), eval(&r)),
            };
            PROBED_SCANS.take();
            PROJECTED_SCANS.take();
            BINDING_SCANS.take();
            let tree = Join(Box::new(l), Box::new(r));
            let actual = eval_join_tree(&graph, &prepared, &tree, &filters, projection);
            assert_eq!(BINDING_SCANS.take(), prepared.len(), "{body}");
            assert_eq!(PROBED_SCANS.take(), usize::from(expected), "{body}");
            if expected {
                assert_eq!(reference.rows.is_empty(), filters[0].is_some(), "{body}");
                assert_eq!(PROJECTED_SCANS.take(), 0, "{body}");
            }
            assert_eq!(actual.vars, reference.vars, "{body}");
            assert_eq!(actual.sorted_by, reference.sorted_by, "{body}");
            assert!(actual.rows == reference.rows, "{body}");
        }
    };
    let object = "?s :pad ?o . :links ?x ?o";
    let pso = BUILT.contains(&Perm::Pso);
    let simple = "?s ?p ?o . :seed ?x ?s";
    let wide = "?s ?p ?o . :seed ?x ?s . ?x :label ?v";
    let chain = "?k :pad ?o . ?s :next ?k";
    for (body, expected) in [
        (simple, true),
        // Reverse key order, repeated probes, misses, and a build-size tie.
        (chain, pso),
        ("?s :pad ?k . ?k :next ?o", pso),
        ("?s :next ?k . ?k :next ?o", pso),
        // The inline integer makes this otherwise unique range sparse.
        ("?k :pad ?o . ?s :gap ?k", false),
        ("?s :pad ?k . ?k :pad ?o", false),
        ("?s :next ?k . ?k :next ?s", false),
        ("?k :pad ?o . ?k :next ?k", false),
        ("?s ?p :obj . ?k :next ?s", false),
        ("?s :pad ?o . ?o :payload ?x", pso),
        ("?s :pad ?o . :links ?x ?o . ?x :label ?v", pso),
        ("?s :pad ?o . ?s :fan ?o", false),
        (wide, true),
        ("?s :pad ?o . :seed ?x ?s", pso),
        ("?s ?p :obj . :seed ?x ?s", true),
        (":hub ?s ?o . :seed ?x ?s", true),
        ("?s ?p ?s . :seed ?x ?s", false),
        ("?s ?p ?o . :seed ?p ?s", false),
        ("?s ?p ?o . :seed ?s ?x . :ref ?s ?v", false),
        ("?s ?p ?o . :seed ?x ?o", false),
        ("?s ?p ?o . :hub ?x ?s", false),
    ] {
        compare(body, None, false, expected);
    }
    compare(
        simple,
        Some((2, ScanCmp::Num(NumCmp::Gt(1.0)))),
        false,
        false,
    );
    // A near-threshold unique build needs just one word per posting.
    // Non-adjacent repeats may additionally link each build row once.
    for (body, keys, links) in [
        ("?s :pad ?o . :hub ?o :obj", PAR_THRESHOLD - 1, 0),
        (object, 2, 3),
    ] {
        OBJECT_POSTING_BYTES.take();
        compare(body, None, false, pso);
        let bytes = OBJECT_POSTING_BYTES.take();
        if pso {
            assert!(bytes > 0 && bytes <= keys * size_of::<Id>() + links * size_of::<u16>());
        } else {
            assert_eq!(bytes, 0);
        }
    }
    compare(wide, None, true, false);
    compare(chain, None, true, false);
    compare(
        chain,
        Some((2, ScanCmp::Num(NumCmp::Gt(1.0)))),
        false,
        false,
    );
    // A build filter rejects every row. The old object probe handles
    // the empty input, but reading the unfiltered range would emit hits.
    compare(
        "?k :next ?o . ?s :pad ?k",
        Some((2, ScanCmp::Num(NumCmp::Gt(1.0)))),
        false,
        pso,
    );
    compare(object, None, true, false);
    compare(
        object,
        Some((2, ScanCmp::Num(NumCmp::Gt(1.0)))),
        false,
        false,
    );
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    budget::with_budget(&QueryBudget::cancelled_by(flag), || {
        compare(simple, None, false, true);
        compare(chain, None, false, pso);
        compare(object, None, false, pso);
        compare("?s :pad ?o . ?a :fan ?o", None, false, pso);
    });
    if pso {
        let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        // Cancel before allocation, during the build, during the probe,
        // and partway through one long posting on the fallback path.
        for (body, rows, skip) in [
            (chain, 0, 0),
            (chain, 0, 2),
            (chain, 1024, 0),
            ("?s :pad ?o . ?a :fan ?o", 1024, 0),
        ] {
            let patterns = bgp(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"));
            let prepared = prepare_bgp(&graph, &patterns).unwrap();
            pool.install(|| {
                bind_join_run_grouping::cancel_at(rows..rows + 1, skip, |limits| {
                    budget::with_budget(limits, || {
                        let out = eval_join_tree(&graph, &prepared, &tree, &[], None);
                        assert!(out.rows.is_empty());
                        assert_eq!(
                            budget::check(0).unwrap_err(),
                            "query budget exceeded (cancelled)"
                        );
                    });
                });
            });
        }
    }
    for b in [
        QueryBudget {
            max_rows: Some(3 * PAR_THRESHOLD),
            ..Default::default()
        },
        QueryBudget {
            max_bytes: Some(64 << 20),
            ..Default::default()
        },
        QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        },
    ] {
        budget::with_budget(&b, || {
            compare(simple, None, false, false);
            compare(chain, None, false, false);
            compare(object, None, false, false);
        });
    }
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
    not(target_arch = "wasm32"),
    not(feature = "yannakakis")
))]
#[test]
fn keyed_star_matches_materialized_joins_in_order() {
    use crate::QueryBudget;
    use sparq_core::store::{Perm, BUILT};

    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..PAR_THRESHOLD {
        ttl.push_str(&format!(":s{i} :y {i} .\n"));
        if i < 35000 {
            ttl.push_str(&format!(":s{i} :x {i} .\n"));
        }
        if i % 8 == 0 {
            ttl.push_str(&format!(":s{i} :dense :yes .\n"));
        }
        if i % 24 == 1 {
            ttl.push_str(&format!(":s{i} :b :no .\n"));
        }
        if i % 3 == 0 {
            ttl.push_str(&format!(":s{i} :a :yes .\n"));
        }
        if i % 23 == 0 {
            ttl.push_str(&format!(":s{i} :b :yes .\n"));
        }
        if i < 2200 {
            ttl.push_str(&format!(":s{i} :c :yes .\n"));
        }
        if i < 1600 {
            ttl.push_str(&format!(":s{i} :tie :yes .\n"));
            ttl.push_str(&format!(":p{i} :link :s{} .\n", (i * 37 % 1400) * 3));
        }
    }
    // A single matching key has a product large enough to cancel mid-run.
    for i in 0..64 {
        ttl.push_str(&format!(":s0 :x :u{i} ; :y :v{i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let live = QueryBudget::cancelled_by(Default::default());
    // The ordinary plan retains materialization and the original DP tree.
    let capped = QueryBudget {
        max_rows: Some(g.len()),
        ..Default::default()
    };
    let pso = BUILT.contains(&Perm::Pso);
    let pair = "?s :x ?u ; :b :yes ; :y ?v ; :a :yes";
    let incoming = "?s :a :yes ; :y ?v . ?u :link ?s . ?s :c :yes";
    let tie = "?s :a :yes ; :y ?v . ?u :link ?s . ?s :tie :yes";
    let disjoint = "?s :x ?u ; :b :no ; :y ?v ; :a :yes";
    let dense = "?s :x ?u ; :dense :yes ; :y ?v ; :a :yes";
    let shared = "?s :x ?u ; :b :yes ; :y ?u ; :a :yes";
    for (vars, body, eligible) in [
        ("?s ?u ?v", pair, true),
        ("?s", pair, true),
        ("?u ?s ?v", incoming, true),
        ("?s ?u ?v", disjoint, true),
        ("?u ?s ?v", tie, false),
        ("?s ?u ?v", dense, false),
        ("?s ?u", shared, false),
    ] {
        let q = format!("PREFIX : <urn:> SELECT {vars} WHERE {{ {body} }}");
        KEYED_STAR_STEPS.take();
        let run = |b| crate::query_with_budget(&g, &q, b).unwrap();
        let expected = crate::with_ordinary_plans(|| run(&capped));
        assert!(KEYED_STAR_STEPS.take().is_none());
        assert_eq!(expected.rows.is_empty(), body == disjoint);
        for budget in [&live, &capped] {
            let got = run(budget);
            assert_eq!(KEYED_STAR_STEPS.take().is_some(), eligible && pso, "{q}");
            assert_eq!(got.vars, expected.vars);
            assert!(got.rows == expected.rows, "{q}");
        }
    }

    if pso {
        use crate::dp::JoinTree::{Join, Leaf};
        let patterns =
            bgp("PREFIX : <urn:> SELECT * WHERE { ?s :x ?u ; :y ?v ; :a :yes ; :b :yes }");
        let tree = Join(
            Box::new(Join(Box::new(Leaf(0)), Box::new(Leaf(1)))),
            Box::new(Join(Box::new(Leaf(2)), Box::new(Leaf(3)))),
        );
        for (predicate, object) in [
            ("a", "yes"),
            ("b", "yes"),
            ("x", "u1"),
            ("y", "v1"),
            ("other", "v1"),
        ] {
            let mut pending = g.fork();
            let triple = format!("<urn:s0> <urn:{predicate}> <urn:{object}> .");
            let eligible = predicate == "other";
            if eligible {
                pending.apply_delta_nquads(&triple, "").unwrap();
            } else {
                pending.apply_delta_nquads("", &triple).unwrap();
            }
            assert_eq!(pending.store().overlay_len(), 1);
            let prepared = prepare_bgp(&pending, &patterns).unwrap();
            PROJECTION_RANGES.take();
            let fast = budget::with_budget(&live, || try_keyed_star(&pending, &prepared, &tree));
            assert_eq!(fast.is_some(), eligible, "{predicate}");
            assert_eq!(
                PROJECTION_RANGES.take().len(),
                if eligible { 4 } else { 0 },
                "{predicate}"
            );
            let actual =
                fast.unwrap_or_else(|| eval_join_tree(&pending, &prepared, &tree, &[], None));
            pending.compact().unwrap();
            let expected = eval_join_tree(&pending, &prepared, &tree, &[], None);
            assert_eq!(rowset(&actual), rowset(&expected));
        }

        let q = format!("PREFIX : <urn:> SELECT ?s WHERE {{ {pair} }}");
        let err = bind_join_run_grouping::cancel_at(1024..4096, 0, |budget| {
            crate::query_with_budget(&g, &q, budget).unwrap_err()
        });
        assert!(KEYED_STAR_STEPS.take().is_some());
        assert_eq!(err, "query budget exceeded (cancelled)");
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn keyed_star_skips_gaps_in_the_second_payload() {
    let keys: Vec<_> = (1..=1024).map(|i| [1, 2, i * 64]).collect();
    // Initially both payloads trail the first key. Every seek in x misses
    // until the first match, so y must advance even on a miss. After that
    // match y leads and x contains every key in the second gap.
    let x: Vec<_> = (1..=65_536)
        .filter(|k| *k >= 32_768 || k % 64 != 0)
        .map(|k| [3, k, 4])
        .collect();
    let y: Vec<_> = [1, 32_768]
        .into_iter()
        .chain(65_536..=131_072)
        .map(|k| [5, k, 6])
        .collect();
    let rows = merge_keyed_star(&keys, &keys, &x, Some(&y));
    assert_eq!(
        rows,
        [
            Row::from_slice(&[32_768, 4, 6]),
            Row::from_slice(&[65_536, 4, 6])
        ]
    );
    // Neither gap should require visiting each candidate key.
    let steps = KEYED_STAR_STEPS.take().unwrap();
    assert!(steps <= 12, "{steps} merge steps");

    // A denser second subject range starts a sparse batch. A gap may
    // discard the rest of that batch but must skip subsequent batches.
    let dense: Vec<_> = (1..=65_536).map(|i| [1, 2, i]).collect();
    assert_eq!(merge_keyed_star(&keys, &dense, &x, Some(&y)), rows);
    let steps = KEYED_STAR_STEPS.take().unwrap();
    assert!(steps <= 12 + 2 * 8, "{steps} batched merge steps");
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn keyed_star_incoming_probe_matches_both_hash_orders() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::{Perm, BUILT};

    let tree = Join(
        Box::new(Join(Box::new(Leaf(0)), Box::new(Leaf(1)))),
        Box::new(Leaf(2)),
    );
    let patterns = bgp("PREFIX : <urn:> SELECT * WHERE { ?s :a 1 ; :b 1 . ?u :edge ?s }");
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let pso = BUILT.contains(&Perm::Pso);
    let mut state = 53_u64;
    for (common, edges, direct) in [
        (0, 513, true),
        (1, 513, true),
        (256, 257, true),
        (256, 256, false),
        (257, 513, false),
        (513, 513, false),
        (600, 513, false),
    ] {
        let mut ttl = String::from("@prefix : <urn:> .");
        for i in 0..700 {
            let j = if i < common { i } else { i + 700 };
            ttl.push_str(&format!(" :s{i} :a 1 . :s{j} :b 1 ."));
        }
        // Repeated targets, interleaved misses and a source order
        // different from target order, including across probe batches.
        for i in 0..edges {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let target = (state >> 32) % 313;
            ttl.push_str(&format!(" :u{i} :edge :s{target} ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for (pending, fresh, related) in pending_cases(
            &g,
            "<urn:s701> <urn:a> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            "<urn:s0> <urn:a> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
        ) {
            let prepared = prepare_bgp(&pending, &patterns).unwrap();
            budget::with_budget(&live, || {
                let expected = eval_join_tree(&fresh, &prepared, &tree, &[], None);
                KEYED_STAR_STEPS.take();
                let actual = try_keyed_star(&pending, &prepared, &tree)
                    .unwrap_or_else(|| eval_join_tree(&pending, &prepared, &tree, &[], None));
                assert_eq!(KEYED_STAR_STEPS.take().is_some(), direct && pso && !related);
                assert_eq!(actual.rows, expected.rows);
            });
        }
        let prepared = prepare_bgp(&g, &patterns).unwrap();
        budget::with_budget(&live, || {
            let general = || eval_join_tree(&g, &prepared, &tree, &[], None);
            let expected = general();
            KEYED_STAR_STEPS.take();
            let actual = try_keyed_star(&g, &prepared, &tree).unwrap_or_else(general);
            assert_eq!(
                KEYED_STAR_STEPS.take().is_some(),
                direct && pso,
                "{common} {edges}"
            );
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert_eq!(actual.rows, expected.rows);
        });
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn keyed_star_pairs_only_bounded_sparse_payload_seeks() {
    let left = [[1, 2, 5]];
    let right: Vec<_> = (5..13).map(|i| [1, 2, i]).collect();
    // Runs may straddle a block end or fall in an overlapping final block.
    // Include misses in either range and keys past the end of a tail.
    let payload = |n, start, count| {
        (0..n)
            .map(|i| {
                let subject = if i < start {
                    4
                } else if i < start + count {
                    5
                } else {
                    6
                };
                [3, subject, i]
            })
            .collect::<Vec<_>>()
    };
    for (n, i, m, j, paired) in [
        (128, 8, 129, 127, true),
        (259, 127, 389, 255, true),
        (389, 386, 777, 770, true),
        (513, 511, 777, 777, true),
        (2100, 2047, 2111, 1536, true),
        (2100, 2048, 2111, 1536, false),
        (512, 128, 512, 7, false),
        (127, 64, 128, 64, false),
    ] {
        for (nx, ny) in [(3, 2), (0, 1), (2, 0)] {
            let (x, y) = (payload(n, i, nx), payload(m, j, ny));
            for (a, b) in [(&x, &y), (&y, &x)] {
                BIND_SEEKS.take();
                // Shortening the other key set retains the sole common
                // subject but selects the ordinary scalar merge.
                let expected = merge_keyed_star(&left, &right[..1], a, Some(b));
                assert_eq!(BIND_SEEKS.take()[1], 2);
                let actual = merge_keyed_star(&left, &right, a, Some(b));
                assert_eq!(actual, expected, "{i} {j} {nx} {ny}");
                assert_eq!(BIND_SEEKS.take()[1], if paired { 0 } else { 2 });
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
fn keyed_star_skips_known_gaps_without_reprobing_subjects() {
    // The incoming gap jumps past the short list. The longer one
    // should never have to catch up, in either orientation.
    let long: Vec<_> = (2..=512).map(|i| [1, 2, i]).collect();
    let short = [1, 2, 3, 4].map(|i| [1, 2, i]);
    for (a, b) in [(&long[..], &short[..]), (&short[..], &long[..])] {
        SUBJECT_SKIPS.take();
        assert!(merge_keyed_star(a, b, &[[3, 1, 9], [3, 500, 7]], None).is_empty());
        assert_eq!(SUBJECT_SKIPS.take(), 1);
    }

    let left: Vec<_> = (1..=1026).map(|i| [1, 2, i]).collect();
    let right = [[1, 2, 1], [1, 2, 1025], [1, 2, 1026]];
    let payload = [[3, 1025, 7], [3, 1025, 8], [3, 1026, 9]];
    for (a, b) in [(&left[..], &right[..]), (&right[..], &left[..])] {
        BIND_SEEKS.take();
        let i = bind_seek(a, 2, payload[0][1]);
        let j = bind_seek(b, 2, payload[0][1]);
        assert_eq!(BIND_SEEKS.take()[2], 2);
        let expected = merge_keyed_star(&a[i..], &b[j..], &payload, None);
        assert_eq!(expected.len(), payload.len());
        assert_eq!(merge_keyed_star(a, b, &payload, None), expected);
        assert_eq!(BIND_SEEKS.take()[2], 0);
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn keyed_star_random_ranges_preserve_products_and_probe_order() {
    let mut state = 53_u64;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as Id
    };
    for n in 0..64 {
        let mut keys = || {
            let mut rows: Vec<_> = (0..n).map(|_| [1, 2, 1 + next() % 32]).collect();
            rows.sort_unstable();
            rows.dedup();
            rows
        };
        let (a, b) = (keys(), keys());
        let mut data = || {
            let mut rows: Vec<_> = (0..n).map(|i| [1, 1 + next() % 32, i + 3]).collect();
            rows.sort_unstable();
            rows
        };
        let (x, y) = (data(), data());
        let mut single = Vec::new();
        let mut paired = Vec::new();
        for &[_, key, value] in &x {
            if a.contains(&[1, 2, key]) && b.contains(&[1, 2, key]) {
                single.push(Row::from_slice(&[value, key]));
                for other in &y {
                    if other[1] == key {
                        paired.push(Row::from_slice(&[key, value, other[2]]));
                    }
                }
            }
        }
        assert_eq!(merge_keyed_star(&a, &b, &x, None), single);
        assert_eq!(merge_keyed_star(&a, &b, &x, Some(&y)), paired);
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_planned_merge_checks_both_inputs() {
    use crate::dp::JoinTree::{Join, Leaf};
    use sparq_core::store::Perm;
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
            for (pending, fresh, related) in pending_cases(
                &g,
                &format!("<urn:fresh> <urn:{pred}> <urn:{obj}> ."),
                &format!("<urn:a> <urn:{pred}> <urn:{obj}> ."),
            ) {
                let prepared = prepare_bgp(&pending, &patterns).unwrap();
                let leaf = |i| eval_join_tree(&fresh, &prepared, &Leaf(i), &[], None);
                let expected = join_bindings(leaf(0), leaf(1));
                MERGED_SCANS.take();
                let got = eval_join_tree(&pending, &prepared, &tree, &[], None);
                assert_eq!(rowset(&got), rowset(&expected));
                assert_eq!(
                    MERGED_SCANS.take(),
                    usize::from(!related && g.store().has_perm(Perm::Pso))
                );
            }
        }
    }
}
