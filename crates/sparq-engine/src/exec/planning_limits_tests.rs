//! Check the intermediate at the point where the flat SELECT evaluates it.
use super::*;
use crate::dp::JoinTree::{Join, Leaf};
use crate::{BudgetExceeded, EbvSemantics, QueryBudget, QueryFailure};

pub(in crate::exec) fn first_attempt<T>(
    limits: &QueryBudget,
    run: impl Fn() -> T,
) -> (T, Option<QueryFailure>) {
    let mut observed = None;
    budget::with_query_budget(limits, EbvSemantics::Rec2013, true, || {
        if !budget::keep_ordinary_plan() {
            observed = Some((run(), budget::failure()));
        }
    });
    observed.unwrap()
}

fn limits(rows: usize, bytes: usize) -> [(QueryBudget, BudgetExceeded); 2] {
    [
        (
            QueryBudget {
                max_rows: Some(rows),
                ..Default::default()
            },
            BudgetExceeded::Rows,
        ),
        (
            QueryBudget {
                max_bytes: Some(bytes),
                ..Default::default()
            },
            BudgetExceeded::Bytes,
        ),
    ]
}

#[test]
fn common_object_checks_each_probe_and_preserves_extra_keys() {
    let input = |name, n| {
        let key = Variable::new("object").unwrap();
        let rows = (1..=n).map(|s| Row::from_slice(&[s, 7])).collect();
        Bindings::new(
            vec![Variable::new(name).unwrap(), key.clone()],
            rows,
            Some(key),
        )
    };
    for (n, name, width, count) in [
        (256, "b", 3, 65_536),
        (257, "b", 3, 65_792),
        (257, "a", 2, 256),
    ] {
        let join = || join_inputs(input("a", 256), input(name, n), None);
        let mut expected = join();
        assert_eq!(expected.rows.len(), count);
        assert!(expected.sorted_by.is_some());
        expected.rows.sort_unstable();
        for (limit, _) in limits(count, count * width * size_of::<Id>()) {
            let (mut actual, error) = first_attempt(&limit, join);
            assert_eq!(error, None);
            assert_eq!(actual.sorted_by.is_some(), n == 256);
            actual.rows.sort_unstable();
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.rows, expected.rows);
        }
        if count > 65_536 {
            for (limit, cause) in limits(300, 300 * width * size_of::<Id>()) {
                let (out, error) = first_attempt(&limit, join);
                assert_eq!(error, Some(QueryFailure::Budget(cause)));
                assert_eq!(out.rows.len(), 512);
            }
        }
    }
}

fn prepared_bgp(g: &Graph, body: &str) -> Vec<Prepared> {
    let patterns = wcoj_tests::bgp(&format!("PREFIX : <urn:> SELECT * {{ {body} }}"));
    prepare_bgp(g, &patterns).unwrap()
}

fn check_four_column_join(limit: usize, step: usize, join: impl Fn() -> Bindings) {
    let expected = join();
    assert_eq!(expected.vars.len(), 4);
    assert!(expected.rows.len() > limit + step);
    for rows in [limit, expected.rows.len()] {
        let cap = QueryBudget {
            max_bytes: Some(rows * 4 * size_of::<Id>()),
            ..Default::default()
        };
        let (out, error) = first_attempt(&cap, || {
            budget::set_width(2);
            let out = join();
            assert_eq!(budget::set_width(1), 2 * size_of::<Id>());
            out
        });
        if rows == limit {
            assert_eq!(error, Some(QueryFailure::Budget(BudgetExceeded::Bytes)));
            assert!((limit + 1..=limit + step).contains(&out.rows.len()));
            assert_eq!(out.rows, expected.rows[..out.rows.len()]);
        } else {
            assert_eq!(error, None);
            assert_eq!(out.rows, expected.rows);
        }
    }
}

#[test]
fn merge_and_hash_poll_at_join_width() {
    for sorted in [true, false] {
        // A single match per key makes each group or probe step one row.
        let input = |names: &[&str]| {
            let vars = names
                .iter()
                .map(|name| Variable::new(*name).unwrap())
                .collect();
            let rows = (1..=64)
                .map(|k| Row::from_slice(&[k, 2, 3][..names.len()]))
                .collect();
            Bindings::new(vars, rows, sorted.then(|| Variable::new("k").unwrap()))
        };
        check_four_column_join(8, 1, || {
            join_inputs(input(&["k", "a"]), input(&["k", "b", "c"]), None)
        });
    }
}

#[test]
fn paired_scans_poll_at_join_width() {
    use std::fmt::Write;
    let mut ttl = String::from("@prefix : <urn:> .");
    for i in 0..128 {
        writeln!(ttl, ":k :wide {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    if !g.store().has_perm(sparq_core::store::Perm::Pso) {
        return;
    }
    let prepared = prepared_bgp(&g, "?k :wide ?v . ?k ?p ?o");
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    check_four_column_join(3200, 4096, || {
        try_project_scans(&g, &prepared, &tree, &[]).unwrap()
    });
}

#[test]
fn repeated_driver_sizes_the_whole_bind_run() {
    use std::fmt::Write;
    let mut ttl = String::from("@prefix : <urn:> . :a :p :k . :b :p :k . :c :p :k .");
    for i in 0..128 {
        writeln!(ttl, ":k :q {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let prepared = prepared_bgp(&g, "?s :p ?k . ?k :q ?v");
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    let run = || eval_join_tree(&g, &prepared, &tree, &[], None);
    let expected = run();
    assert_eq!(expected.rows.len(), 384);
    for (limit, _) in limits(384, 384 * 3 * size_of::<Id>()) {
        let (out, cause) = first_attempt(&limit, run);
        assert_eq!(cause, None);
        assert_eq!(out.rows, expected.rows);
    }
    let limit = QueryBudget {
        max_rows: Some(384),
        max_bytes: Some(384 * 3 * size_of::<Id>()),
        ..Default::default()
    };
    let (_, error) = first_attempt(&limit, || {
        budget::add_bytes(1);
        run()
    });
    assert_eq!(error, Some(QueryFailure::Budget(BudgetExceeded::Bytes)));
    for (mut limit, cause) in limits(128, 128 * 3 * size_of::<Id>()) {
        // The final check observes every materialized bind row. The one
        // extra row charged for a refused run is only a size witness.
        bind_join_run_grouping::cancel_at(130..usize::MAX, 0, |watch| {
            limit.cancel.clone_from(&watch.cancel);
            let (_, error) = first_attempt(&limit, run);
            assert_eq!(error, Some(QueryFailure::Budget(cause)));
            assert!(!watch
                .cancel
                .as_ref()
                .unwrap()
                .load(std::sync::atomic::Ordering::Relaxed));
        });
    }
}

#[test]
fn filtered_lookups_charge_only_the_rows_they_keep() {
    use std::fmt::Write;
    let mut ttl = String::from("@prefix : <urn:> . :a :p :k . :b :p :k . :c :p :k .");
    for i in 0..128 {
        writeln!(ttl, ":k :q {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let prepared = prepared_bgp(&g, "?s :p ?k . ?k :q ?v");
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    let filters = [None, Some((2, ScanCmp::Num(NumCmp::Lt(40.0))))];
    let run = || eval_join_tree(&g, &prepared, &tree, &filters, None);
    let expected = run();
    assert_eq!(expected.rows.len(), 120);
    for (limit, _) in limits(120, 120 * 3 * size_of::<Id>()) {
        let (out, cause) = first_attempt(&limit, run);
        assert_eq!(cause, None);
        assert_eq!(out.rows, expected.rows);
    }
    for (mut limit, cause) in limits(50, 50 * 3 * size_of::<Id>()) {
        // No check sees more than the one row that a refused run adds.
        bind_join_run_grouping::cancel_at(52..usize::MAX, 0, |watch| {
            limit.cancel.clone_from(&watch.cancel);
            let (_, error) = first_attempt(&limit, run);
            assert_eq!(error, Some(QueryFailure::Budget(cause)));
            let seen = watch.cancel.as_ref().unwrap();
            assert!(!seen.load(std::sync::atomic::Ordering::Relaxed));
        });
    }
}

#[test]
fn merged_leaves_charge_the_full_output_width() {
    let g = Graph::load_str("@prefix : <urn:> . :p :k 1, 2 . :q :k 3, 4 .", "turtle").unwrap();
    let prepared = prepared_bgp(&g, ":p ?k ?x . :q ?k ?y");
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    let bytes = 4 * 3 * size_of::<Id>();
    for cap in [bytes - 1, bytes] {
        let limit = QueryBudget {
            max_bytes: Some(cap),
            ..Default::default()
        };
        let (out, error) =
            first_attempt(&limit, || eval_join_tree(&g, &prepared, &tree, &[], None));
        assert_eq!(out.rows.len(), 4);
        assert_eq!(
            error,
            (cap < bytes).then_some(QueryFailure::Budget(BudgetExceeded::Bytes))
        );
    }
}

#[test]
fn projection_skips_ordinary_scans_and_marks_only_a_matching_pair() {
    use wcoj_tests::BINDING_SCANS;
    let g = Graph::load_str("@prefix : <urn:> . :p :k 1 . :q :k 2 .", "turtle").unwrap();
    let prepared = prepared_bgp(&g, ":p ?k ?x . :q ?k ?y");
    let tree = Join(Box::new(Leaf(0)), Box::new(Leaf(1)));
    let project = || try_project_scans(&g, &prepared, &tree, &[]);
    let limit = QueryBudget {
        max_rows: Some(4),
        ..Default::default()
    };
    BINDING_SCANS.set(0);
    budget::with_budget(&limit, || {
        assert!(budget::ordinary_plan_required());
        assert!(project().is_none());
        assert_eq!(BINDING_SCANS.take(), 0);
    });
    budget::with_query_budget(&limit, EbvSemantics::Rec2013, true, || {
        assert!(!budget::ordinary_plan_required());
        assert!(try_project_scans(&g, &prepared, &Leaf(0), &[]).is_none());
        assert!(!budget::replanned());
        assert_eq!(project().unwrap().rows.len(), 1);
        assert_eq!(BINDING_SCANS.take(), 2);
        assert!(budget::replanned());
    });
}

#[cfg(feature = "parallel")]
pub(in crate::exec) fn check_boundaries<T>(
    rows: usize,
    bytes: usize,
    run: impl Fn() -> T,
    check: impl Fn(T, bool),
) {
    for (mut limit, cause) in limits(rows, bytes) {
        let (out, error) = first_attempt(&limit, &run);
        assert_eq!(error, None);
        check(out, true);
        limit.max_rows = limit.max_rows.map(|n| n - 1);
        limit.max_bytes = limit.max_bytes.map(|n| n - 1);
        let (out, error) = first_attempt(&limit, &run);
        assert_eq!(error, Some(QueryFailure::Budget(cause)));
        check(out, false);
    }
}

#[cfg(feature = "parallel")]
#[test]
fn large_projection_charges_the_range() {
    use std::fmt::Write;
    if !sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso) {
        return;
    }
    let mut ttl = String::from("@prefix : <urn:> .");
    for i in 0..PAR_THRESHOLD {
        writeln!(ttl, ":k :wide {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let prepared = prepared_bgp(&g, "?k :wide ?v");
    let n = PAR_THRESHOLD;
    let project = || try_project_scans(&g, &prepared, &Leaf(0), &[]).unwrap();
    let expected = project();
    check_boundaries(n, n * 2 * size_of::<Id>(), project, |out, fits| {
        if fits {
            assert!(out.rows == expected.rows);
        } else {
            assert!(out.rows.is_empty());
        }
    });
}
