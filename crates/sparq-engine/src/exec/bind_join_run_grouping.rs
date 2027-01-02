use super::*;
use oxrdf::NamedNode;
use sparq_core::store::{Perm, BUILT};
use std::sync::{atomic::AtomicBool, Arc};

struct CancelAt {
    range: std::ops::Range<usize>,
    skip: usize,
    flag: Arc<AtomicBool>,
}

// Thread-local observation keeps parallel tests independent and compiles out of
// production. Small reachability fixtures execute on the calling thread.
std::thread_local! {
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    pub(super) static PROJECTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static PROBED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BATCH_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static EXPANDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OBSERVED: std::cell::RefCell<(usize, Vec<Perm>)> = const {
        std::cell::RefCell::new((0, Vec::new()))
    };
    static CANCEL_AT: std::cell::RefCell<Option<CancelAt>> =
        const { std::cell::RefCell::new(None) };
}

// Skip matching polls at group entry to distinguish intra-group checks.
pub(super) fn observe_poll(rows: usize) {
    CANCEL_AT.with_borrow_mut(|trigger| {
        let Some(at) = trigger.as_mut().filter(|at| at.range.contains(&rows)) else {
            return;
        };
        if at.skip > 0 {
            at.skip -= 1;
        } else {
            at.flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

pub(super) fn cancel_at<T>(
    range: std::ops::Range<usize>,
    skip: usize,
    run: impl FnOnce(&crate::QueryBudget) -> T,
) -> T {
    let flag = Arc::default();
    let budget = crate::QueryBudget::cancelled_by(Arc::clone(&flag));
    CANCEL_AT.replace(Some(CancelAt { range, skip, flag }));
    let result = run(&budget);
    CANCEL_AT.take();
    result
}

/// How often `run` reads its limits on this thread.
pub(super) fn count_polls(run: impl FnOnce(&crate::QueryBudget)) -> usize {
    CANCEL_AT.replace(Some(CancelAt { range: 0..usize::MAX, skip: usize::MAX, flag: Arc::default() }));
    run(&crate::QueryBudget::cancelled_by(Arc::default()));
    usize::MAX - CANCEL_AT.take().unwrap().skip
}

pub(super) fn observe_sort() {
    OBSERVED.with_borrow_mut(|state| state.0 += 1);
}

pub(super) fn observe_scan(perm: Perm) {
    OBSERVED.with_borrow_mut(|state| state.1.push(perm));
}

pub(super) fn take_observed() -> (usize, usize) {
    let (sorts, scans) = OBSERVED.take();
    (sorts, scans.len())
}

/// `ex:n2` carries TWO ages, so one run must fan out to two matches.
const TTL: &str = "@prefix ex: <http://ex/> .\n\
        ex:n1 ex:age 10 .\n\
        ex:n2 ex:age 20 .\n\
        ex:n2 ex:age 21 .\n\
        ex:n3 ex:age 30 .\n";

fn id(g: &Graph, iri: &str) -> Id {
    g.dict().lookup(&Term::NamedNode(NamedNode::new(iri).unwrap()))
}

/// Runs `bind_join` of `result` (one column `?k`, subject position) with
/// `?k ex:age ?v`, returning the output `(k, v)` pairs in emission order.
fn run(g: &Graph, rows: Vec<Row>, sorted_by: Option<Variable>) -> Vec<(Id, Id)> {
    let k = Variable::new("k").unwrap();
    let v = Variable::new("v").unwrap();
    let result = Bindings::new(vec![k.clone()], rows, sorted_by);
    let id_pat: IdPattern = [None, Some(id(g, "http://ex/age")), None];
    let pos_vars = [Some(k), None, Some(v)];
    let out = bind_join(g, result, &id_pat, &pos_vars, 0, 0, None).unwrap();
    assert_eq!(out.vars.len(), 2, "join var + the new object var");
    assert!(out.sorted_by.is_none(), "preserve the existing output metadata contract");
    out.rows.iter().map(|r| (r[0], r[1])).collect()
}

/// The expected bag: every result row paired with every `ex:age` object of its subject.
fn expected(g: &Graph, subjects: &[Id]) -> Vec<(Id, Id)> {
    let ages: Vec<(Id, Id)> = ["http://ex/n1", "http://ex/n2", "http://ex/n2", "http://ex/n3"]
        .iter()
        .zip(["10", "20", "21", "30"])
        .map(|(s, a)| {
            (id(g, s), g.dict().lookup_lit(a, "http://www.w3.org/2001/XMLSchema#integer", None))
        })
        .collect();
    let mut out: Vec<(Id, Id)> =
        subjects.iter().flat_map(|&s| ages.iter().filter(move |(a, _)| *a == s).copied()).collect();
    out.sort_unstable();
    out
}

#[test]
fn bind_cancels_within_a_single_key_in_either_dimension() {
    for (drivers, matches) in [(1, 5000), (5000, 1), (80, 80)] {
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        for i in 0..matches {
            ttl.push_str(&format!("ex:k ex:p {i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let k = Variable::new("k").unwrap();
        let vals = [Some(k.clone()), None, Some(Variable::new("v").unwrap())];
        let pat = [None, Some(id(&g, "http://ex/p")), None];
        let row = Row::from_slice(&[id(&g, "http://ex/k")]);
        let seed = || Bindings::unsorted(vec![k.clone()], vec![row.clone(); drivers]);
        let join = || bind_join(&g, seed(), &pat, &vals, 0, 0, None);
        // Skip the initial zero. Only a poll inside the run can see zero again.
        let err = cancel_at(0..1, 1, |b| budget::with_budget(b, join)).err();
        assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
        assert_eq!(join().unwrap().rows.len(), drivers * matches);

        if drivers == 1 {
            // Keep only the first match so the final poll sees one row.
            // Even a long sequence of rejections must poll inside the run.
            let first = g.store().scan(&[Some(row[0]), pat[1], None]);
            let keep = first.to_spo(&first.rows[0]);
            let trial = || {
                let mut remaining = matches;
                bind_join_bounded::<true>(
                    (&g, g.store()),
                    seed(),
                    &pat,
                    &vals,
                    (0, 0),
                    None,
                    (&mut remaining, |r| *r == keep, |_| true),
                )
            };
            let err = cancel_at(0..1, 1, |b| budget::with_budget(b, trial)).err();
            assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
        }
    }
}

#[test]
fn sparse_probes_share_polls_across_hits_and_misses() {
    use std::fmt::Write;
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in (0..4096).step_by(4) {
        writeln!(ttl, ":s :p {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let key = Variable::new("k").unwrap();
    let vars = [Some(Variable::new("s").unwrap()), None, Some(key.clone())];
    let pat = [None, Some(id(&g, "urn:p")), None];

    // Interleave misses, then probe only hits with duplicate drivers.
    for (step, copies) in [(1, 1), (4, 3)] {
        let seed = || {
            let rows = (0..4096)
                .step_by(step)
                .map(|i| Row::from_slice(&[dict::inline_id_of_int(i).unwrap()]))
                .flat_map(|row| std::iter::repeat_n(row, copies))
                .collect();
            Bindings::unsorted(vec![key.clone()], rows)
        };
        let join = || bind_join(&g, seed(), &pat, &vars, 0, 2, None);
        let expected = join().unwrap();
        assert_eq!(expected.rows.len(), 1024 * copies);
        for keep in [true, false] {
            let trial = |b: &crate::QueryBudget| {
                let mut remaining = expected.rows.len();
                let result = budget::with_budget(b, || {
                    bind_join_bounded::<true>(
                        (&g, g.store()),
                        seed(),
                        &pat,
                        &vars,
                        (0, 2),
                        None,
                        (&mut remaining, |_| keep, |_| true),
                    )
                })?;
                assert_eq!(remaining, 0);
                Ok::<_, String>(result.unwrap())
            };
            // A check per key would cancel this batch, even on misses.
            let actual = cancel_at(0..usize::MAX, 16, trial).unwrap();
            assert_eq!(actual.vars, expected.vars);
            if keep {
                assert_eq!(actual.rows, expected.rows);
            } else {
                assert!(actual.rows.is_empty());
            }
            // Counting hits alone misses the first window. With no
            // output, require more than the entry and exit polls.
            let err = if keep {
                cancel_at(1..512 * copies, 0, trial).err()
            } else {
                cancel_at(0..1, 2, trial).err()
            };
            assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
        }
        // The ordinary join still checks at each run boundary.
        let err = cancel_at(copies..copies + 1, 0, |b| budget::with_budget(b, join)).err();
        assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
    }
}

#[test]
fn join_limits_take_priority_over_cancellation_during_a_group() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};

    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..256 {
        ttl.push_str(&format!(":s :has {i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let key = Variable::new("s").unwrap();
    let pat = [None, Some(id(&g, "urn:has")), None];
    let vars = [Some(key.clone()), None, Some(Variable::new("y").unwrap())];
    let subject = id(&g, "urn:s");
    let side = |v| {
        Bindings::new(
            vec![key.clone(), Variable::new(v).unwrap()],
            (0..256).map(|i| Row::from_slice(&[subject, i])).collect(),
            Some(key.clone()),
        )
    };
    for bind in [false, true] {
        for (max_rows, max_bytes, cause) in [
            (Some(10_000), None, BudgetExceeded::Rows),
            (None, Some(40_000), BudgetExceeded::Bytes),
            (Some(10_000), Some(40_000), BudgetExceeded::Rows),
            (Some(65_536), None, BudgetExceeded::Cancelled),
        ] {
            // Let the group start, then signal cancellation at the next
            // poll, whether inside the product or at its final check.
            let failure = cancel_at(0..usize::MAX, 1, |b| {
                let limits = QueryBudget {
                    max_rows,
                    max_bytes,
                    ..b.clone()
                };
                budget::with_budget(&limits, || {
                    if bind {
                        assert!(bind_join(&g, side("x"), &pat, &vars, 0, 0, None).is_err());
                    } else {
                        let out = merge_join(side("x"), side("y"), &key);
                        assert!(budget::check_with_width(out.rows.len(), out.vars.len()).is_err());
                    }
                    let flag = limits.cancel.as_ref().unwrap();
                    assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
                    budget::failure()
                })
            });
            assert_eq!(failure, Some(QueryFailure::Budget(cause)), "bind={bind}");
        }
    }
}

/// A cap refuses a large group before it is expanded, and a group that a cap
/// admits still ends at the next poll.
#[test]
fn caps_refuse_a_group_before_it_is_expanded() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};

    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..2000 {
        ttl.push_str(&format!(":hub :has {i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let hub = id(&g, "urn:hub");
    let key = Variable::new("k").unwrap();
    let value = Variable::new("v").unwrap();
    let side = |v| {
        Bindings::new(
            vec![key.clone(), Variable::new(v).unwrap()],
            (0..2000).map(|i| Row::from_slice(&[hub, i + 1])).collect(),
            Some(key.clone()),
        )
    };
    let pat: IdPattern = [None, Some(id(&g, "urn:has")), None];
    let vars = [Some(key.clone()), None, Some(value.clone())];
    let expand: [(&str, &dyn Fn() -> usize); 3] = [
        ("merge", &|| merge_join(side("x"), side("y"), &key).rows.len()),
        ("bind", &|| {
            EXPANDED.set(0);
            let out = bind_join(&g, side("x"), &pat, &vars, 0, 0, None);
            assert!(budget::failure().is_none() || out.is_err());
            EXPANDED.take()
        }),
        ("outer", &|| {
            compose::unmatched_tests::COMBINED.set(0);
            let out = left_outer_join(&g, &mut LocalVocab::for_dataset(&g), side("x"), side("y"), None);
            assert!(budget::failure().is_none() || out.is_err());
            compose::unmatched_tests::COMBINED.take()
        }),
    ];
    for (name, run) in expand {
        for (max_rows, max_bytes, cause) in [
            (Some(100_000), None, BudgetExceeded::Rows),
            (None, Some(100_000), BudgetExceeded::Bytes),
        ] {
            let limits = QueryBudget { max_rows, max_bytes, ..Default::default() };
            let (rows, failure) = budget::with_budget(&limits, || (run(), budget::failure()));
            assert_eq!(failure, Some(QueryFailure::Budget(cause)), "{name}");
            assert_eq!(rows, 0, "{name} expanded a group that the cap refuses");
        }
        // The cap admits all four million rows. Cancel at the first poll
        // after the check of the group's size.
        let (rows, failure) = cancel_at(0..usize::MAX, 2, |b| {
            let limits = QueryBudget { max_rows: Some(4_000_000), ..b.clone() };
            budget::with_budget(&limits, || (run(), budget::failure()))
        });
        assert_eq!(failure, Some(QueryFailure::Budget(BudgetExceeded::Cancelled)), "{name}");
        assert!(rows <= 2048, "{name} went on for {rows} rows after the cancellation");
    }
}

/// With a second shared column only the matches count, and a group that
/// rejects nearly every pair still ends at a poll.
#[test]
fn a_second_shared_column_charges_the_matches_alone() {
    use crate::{BudgetExceeded, QueryBudget, QueryFailure};

    let key = Variable::new("k").unwrap();
    let side = |v: &str, same: bool| {
        let row = |i| Row::from_slice(&[7, if same { 1 } else { i }, i]);
        Bindings::new(
            vec![key.clone(), Variable::new("z").unwrap(), Variable::new(v).unwrap()],
            (1..=1000).map(row).collect(),
            Some(key.clone()),
        )
    };
    let join = |same| merge_join(side("x", same), side("y", same), &key).rows.len();
    let limits = QueryBudget { max_rows: Some(1000), ..Default::default() };
    // One pair in a thousand agrees on ?z, so the cap admits the group.
    assert_eq!(budget::with_budget(&limits, || (join(false), budget::failure())), (1000, None));
    // Every pair agrees: the rows are charged as they are produced.
    let (rows, failure) = budget::with_budget(&limits, || (join(true), budget::failure()));
    assert_eq!((rows, failure), (0, Some(QueryFailure::Budget(BudgetExceeded::Rows))));
    let (rows, failure) = cancel_at(0..usize::MAX, 1, |b| {
        let limits = QueryBudget { max_rows: Some(1000), ..b.clone() };
        budget::with_budget(&limits, || (join(false), budget::failure()))
    });
    assert_eq!((rows, failure), (0, Some(QueryFailure::Budget(BudgetExceeded::Cancelled))));
}

#[test]
fn bind_charges_working_set_limits_at_run_boundaries() {
    use crate::{BudgetExceeded, PreparedQuery, QueryBudget, QueryFailure};

    let q =
        PreparedQuery::parse("PREFIX : <urn:> SELECT ?s ?x WHERE { ?s :active true ; :has ?x }")
            .unwrap();
    // A partial run crosses the byte cap first. With two keys, even the
    // completed first run would cross it if charged at the final join width.
    for runs in [&[3000][..], &[1000, 2000]] {
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for (key, &len) in runs.iter().enumerate() {
            ttl.push_str(&format!(":s{key} :active true .\n"));
            for i in 0..len {
                ttl.push_str(&format!(":s{key} :has {i} .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for (rows, cause) in [(2000, BudgetExceeded::Rows), (3000, BudgetExceeded::Bytes)] {
            let budget = QueryBudget {
                max_rows: Some(rows),
                max_bytes: Some(7500),
                ..Default::default()
            };
            let err = crate::query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err();
            assert_eq!(err, QueryFailure::Budget(cause), "runs {runs:?}");
        }
    }
}

#[test]
fn scrambled_result_is_sorted_in_place_and_preserves_the_bag() {
    let g = Graph::load_str(TTL, "turtle").unwrap();
    // Scrambled join values, with `n1` DUPLICATED: the duplicate must be emitted twice
    // (one group, two result rows) — this is the multiplicity a bag join owes.
    let subjects = [id(&g, "http://ex/n3"), id(&g, "http://ex/n1"), id(&g, "http://ex/n2"), id(&g, "http://ex/n1")];
    let rows: Vec<Row> = subjects.iter().map(|&s| Row::from_slice(&[s])).collect();
    take_observed();
    let got = run(&g, rows, None);
    assert_eq!(take_observed(), (1, 3));
    assert!(got.is_sorted_by_key(|row| row.0));

    assert_eq!(got.len(), 5, "n1 twice, n2 twice (two ages), n3 once: {:?}", got);
    assert_eq!(got, expected(&g, &subjects), "output bag must match the per-row expansion");
}

#[test]
fn presorted_result_takes_the_no_sort_path_with_the_same_bag() {
    let g = Graph::load_str(TTL, "turtle").unwrap();
    // Verified ascending on `?k`: run grouping must preserve the same bag.
    let mut subjects = [id(&g, "http://ex/n3"), id(&g, "http://ex/n1"), id(&g, "http://ex/n2"), id(&g, "http://ex/n1")];
    subjects.sort_unstable();
    let rows: Vec<Row> = subjects.iter().map(|&s| Row::from_slice(&[s])).collect();
    take_observed();
    let got = run(&g, rows, Some(Variable::new("k").unwrap()));
    assert_eq!(take_observed(), (0, 3));

    let mut sorted = got.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, expected(&g, &subjects));
    assert!(got.windows(2).all(|w| w[0].0 <= w[1].0), "{:?}", got);
}

#[test]
fn stale_sorted_by_sorts_before_grouping() {
    let g = Graph::load_str(TTL, "turtle").unwrap();
    let mut keys = [id(&g, "http://ex/n1"), id(&g, "http://ex/n2")];
    keys.sort_unstable();
    // Alternation guarantees stale metadata regardless of dictionary-id assignment.
    // Repeated matches must not be accumulated once per split run by zk tracing.
    let subjects: Vec<Id> = (0..128).map(|i| keys[i % 2]).collect();
    let rows = subjects.iter().map(|&s| Row::from_slice(&[s])).collect();
    take_observed();
    let mut got = run(&g, rows, Some(Variable::new("k").unwrap()));
    assert_eq!(take_observed(), (1, 2));
    got.sort_unstable();
    assert_eq!(got, expected(&g, &subjects));
}

const SORTED_QUERY: &str = "PREFIX ex: <http://ex/> SELECT ?key ?rank ?value WHERE {
        ?key ex:seed ?rank . ?key ex:payload ?value . }";
const FILTER_QUERY: &str = "PREFIX ex: <http://ex/> SELECT ?key ?rank ?value WHERE {
        ?key ex:seed ?rank . ?key ex:payload ?value . FILTER(?rank >= 0) }";

fn query_graph() -> Graph {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for key in 0..1024 {
        ttl.push_str(&format!("ex:k{key} ex:payload {}, {} .\n", 2 * key, 2 * key + 1));
        if key < 32 {
            // Rank order differs from key order; the filter chooses the rank scan.
            ttl.push_str(&format!("ex:k{key} ex:seed {} .\n", 31 - key));
        }
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

fn query_bag(result: crate::QueryResult) -> Vec<String> {
    let mut bag: Vec<String> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    bag.sort_unstable();
    bag
}

#[test]
fn sparql_seed_scan_uses_available_order_and_filter_scan_requires_sorting() {
    let g = query_graph();
    take_observed();
    let sorted = crate::query(&g, SORTED_QUERY).unwrap();
    // Only PSO can sort the predicate-bound seed by its shared subject key.
    // The bound payload probe uses SPO in both builds, so it stays per key.
    let expected = (usize::from(!BUILT.contains(&Perm::Pso)), 32);
    assert_eq!(
        take_observed(),
        expected,
        "seed grouping must match the available index order"
    );
    assert_eq!(sorted.rows.len(), 64, "each seed has two payload matches");
    take_observed();
    let filtered = crate::query(&g, FILTER_QUERY).unwrap();
    assert_eq!(take_observed(), (1, 32), "rank-filter seed must be sorted");
    assert_eq!(query_bag(sorted), query_bag(filtered));
}

#[test]
fn predicate_runs_keep_bound_pos_probes_even_when_ops_is_available() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:root ex:wants ex:p, ex:q, ex:r .\n");
    for i in 0..32 {
        ttl.push_str(&format!("ex:s{i} ex:p ex:o ; ex:q ex:o ; ex:r ex:o .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    take_observed();
    let result = crate::query(
        &g,
        "PREFIX ex: <http://ex/> SELECT ?prop ?subject WHERE {
        ex:root ex:wants ?prop . ?subject ?prop ex:o . }",
    )
    .unwrap();
    assert_eq!(
        OBSERVED.take().1,
        [Perm::Pos; 3],
        "each predicate needs its own POS probe"
    );
    let mut got: Vec<_> = result
        .rows
        .iter()
        .map(|row| {
            (
                row[0].as_ref().unwrap().to_string(),
                row[1].as_ref().unwrap().to_string(),
            )
        })
        .collect();
    got.sort_unstable();
    let mut expected = Vec::new();
    for prop in ["p", "q", "r"] {
        for i in 0..32 {
            expected.push((format!("<http://ex/{prop}>"), format!("<http://ex/s{i}>")));
        }
    }
    expected.sort_unstable();
    assert_eq!(got, expected);
}

#[test]
fn identity_projection_reuses_join_rows_only_for_the_same_columns() {
    let g = Graph::load_str(TTL, "turtle").unwrap();
    let key = Variable::new("key").unwrap();
    let value = Variable::new("value").unwrap();
    let missing = Variable::new("missing").unwrap();
    let n2 = id(&g, "http://ex/n2");
    let input = Bindings::unsorted(vec![key.clone()], vec![Row::from_slice(&[n2]); 2]);
    let joined = bind_join(
        &g,
        input,
        &[None, Some(id(&g, "http://ex/age")), None],
        &[Some(key.clone()), None, Some(value.clone())],
        0,
        0,
        None,
    )
    .unwrap();
    let buffer = joined.rows.as_ptr();
    let same = project_bindings(joined, &[key.clone(), value.clone()]);
    assert_eq!(same.rows.as_ptr(), buffer);
    assert_eq!(same.rows.len(), 4);
    let expected: Vec<_> = same
        .rows
        .iter()
        .map(|row| Row::from_slice(&[row[1], n2]))
        .collect();
    let swapped = project_bindings(same, &[value, key.clone()]);
    assert_eq!(swapped.rows, expected);
    let repeated = project_bindings(swapped, &[key.clone(), key.clone()]);
    assert_eq!(repeated.rows, vec![Row::from_slice(&[n2, n2]); 4]);
    let extended = project_bindings(repeated, &[key.clone(), missing]);
    assert_eq!(extended.rows, vec![Row::from_slice(&[n2, NO_ID]); 4]);
    let reduced = project_bindings(extended, &[key]);
    assert_eq!(reduced.rows, vec![Row::from_slice(&[n2]); 4]);
}

#[test]
fn last_run_is_budgeted_at_join_width_before_residual_filter() {
    let mut ttl = String::from(
        "@prefix ex: <http://ex/> .
        ex:a ex:seed 2 . ex:b ex:seed 1 . ex:a ex:payload 0 .\n",
    );
    for i in 1..=32 {
        ttl.push_str(&format!("ex:b ex:payload {i} .\n"));
    }
    let query = "PREFIX ex: <http://ex/> SELECT ?key ?rank ?value WHERE {
        { ?key ex:seed ?rank . FILTER(?rank >= 0) }
        ?key ex:payload ?value . FILTER(?value = ?rank) }";
    for g in [
        Graph::load_str(&ttl, "turtle").unwrap(),
        Graph::load_str_compressed(&ttl, "turtle").unwrap(),
    ] {
        assert!(id(&g, "http://ex/a") < id(&g, "http://ex/b"));
        check_join_budget(&g, query, 33, 3, 10, 2);
    }
}

#[test]
fn trial_rejects_an_oversized_second_object_without_walking_its_range() {
    let hot_rows = 4096usize;
    let mut ttl = String::from("@prefix : <urn:> . :a :tag :cold .\n");
    for i in 0..hot_rows {
        ttl.push_str(&format!(":s{i} :tag :hot .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let [cold, hot] = ["urn:cold", "urn:hot"].map(|iri| id(&g, iri));
    assert!(cold < hot);
    let key = Variable::new("tag").unwrap();
    let item = Variable::new("item").unwrap();
    let pat = [None, Some(id(&g, "urn:tag")), None];
    let vars = [Some(item), None, Some(key.clone())];
    let driver = || {
        let rows = [cold, hot].map(|k| Row::from_slice(&[k]));
        Bindings::unsorted(vec![key.clone()], rows.into())
    };
    let trial = |mut limit| {
        bind_join_bounded::<true>(
            (&g, g.store()),
            driver(),
            &pat,
            &vars,
            (0, 2),
            None,
            (&mut limit, |_| true, |_| true),
        )
        .unwrap()
    };

    // The second key fits alone, but the first key has consumed one row.
    BATCH_COMPARISONS.take();
    take_observed();
    assert!(trial(hot_rows).is_none());
    assert_eq!(take_observed().1, 2);
    let comparisons = BATCH_COMPARISONS.take();
    let bound = 2 * hot_rows.ilog2() as usize + 2;
    assert!((2..=bound).contains(&comparisons), "{comparisons}");

    let exact = trial(hot_rows + 1).unwrap();
    assert_eq!(BATCH_COMPARISONS.take(), comparisons);
    let full = bind_join(&g, driver(), &pat, &vars, 0, 2, None).unwrap();
    assert_eq!(BATCH_COMPARISONS.take(), hot_rows);
    assert_eq!(exact.vars, full.vars);
    assert_eq!(exact.rows, full.rows);
}

#[test]
fn last_batched_object_run_is_budgeted_before_residual_filter() {
    let mut ttl = String::from(
        "@prefix ex: <http://ex/> .
        ex:a ex:seed ex:s0 . ex:b ex:seed ex:s0 . ex:c ex:seed ex:s1 .
        ex:s2 ex:payload ex:a, ex:b .\n",
    );
    for i in 1..=32 {
        ttl.push_str(&format!("ex:s{i} ex:payload ex:c .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let last = id(&g, "http://ex/c");
    assert!(id(&g, "http://ex/a") < last && id(&g, "http://ex/b") < last);
    let query = "PREFIX ex: <http://ex/> SELECT ?key ?rank ?value WHERE {
        ?key ex:seed ?rank . ?value ex:payload ?key . FILTER(?value = ?rank) }";
    // Three keys use one bound POS probe and one borrowed POS range.
    check_join_budget(&g, query, 34, 3, 10, 2);
}

#[test]
fn hash_after_bind_charges_the_last_probe_before_filtering() {
    let mut ttl = String::from(
        "@prefix ex: <http://ex/> .
        ex:a ex:seed 9 . ex:b ex:seed 1,2,3,4,5,6,7,8 .
        ex:a ex:payload ex:z . ex:b ex:payload ex:x, ex:y .
        ex:x ex:other 0 . ex:y ex:other 2,10,11,12,13,14,15,16,17,18,19,20 .\n",
    );
    for i in 1..=80 {
        ttl.push_str(&format!("ex:r{i} ex:payload ex:z .\n"));
    }
    let query = "PREFIX ex: <http://ex/> SELECT ?s ?rank ?key ?v WHERE {
        { ?s ex:seed ?rank . FILTER(?rank >= 0) }
        ?s ex:payload ?key . ?key ex:other ?v . FILTER(?rank = ?v) }";
    // The bind produces 17 rows. The final ex:y probe takes 92 rows to 104.
    for g in [
        Graph::load_str(&ttl, "turtle").unwrap(),
        Graph::load_str_compressed(&ttl, "turtle").unwrap(),
    ] {
        // The DP tree uses generic joins and never runs the bind kernel.
        let check = || check_join_budget(&g, query, 104, 4, 96, 2);
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(check);
        #[cfg(not(feature = "dp-planner"))]
        check();
    }
}

#[test]
fn object_filtered_seed_forces_hash_and_charges_the_whole_join() {
    let g = Graph::load_str(
        "@prefix ex: <http://ex/> .
        ex:a ex:p 1,2,3,4,5 ; ex:q 1,2,3,4,5 . ex:b ex:p 0 ; ex:q 0 .",
        "ttl",
    )
    .unwrap();
    // Sorting the seed by ?x prevents a merge on ?s in either index layout.
    let query = "PREFIX ex: <http://ex/> SELECT ?s ?x ?y WHERE {
        ?s ex:p ?x . ?s ex:q ?y . FILTER(?x >= 0) FILTER(?x + ?y = 0) }";
    check_join_budget(&g, query, 26, 3, 22, 0);
}

fn both_plans(run: impl Fn()) {
    crate::with_ordinary_plans(&run);
    run();
}

fn check_join_budget(g: &Graph, query: &str, rows: usize, width: usize, cap: usize, scans: usize) {
    both_plans(|| {
        let bytes = rows * width * std::mem::size_of::<Id>();
        for query in [query, &format!("{query} LIMIT 1")] {
            let mut limit = crate::QueryBudget {
                max_rows: Some(rows),
                max_bytes: Some(bytes),
                ..crate::QueryBudget::unlimited()
            };
            let run = |limit: &_| crate::query_with_budget(g, query, limit);
            assert_eq!(run(&limit).unwrap().len(), 1);
            for (max_rows, max_bytes, cause) in [
                (Some(cap), None, "max-rows"),
                (None, Some(cap * std::mem::size_of::<Id>()), "max-bytes"),
                (None, Some(bytes - 1), "max-bytes"),
            ] {
                limit.max_rows = max_rows;
                limit.max_bytes = max_bytes;
                take_observed();
                budget::RESTARTS.set(0);
                let err = run(&limit).unwrap_err();
                assert_eq!(err, format!("query budget exceeded ({cause})"));
                assert_eq!(take_observed().1, scans * (1 + budget::RESTARTS.take()));
            }
        }
    });
}

#[test]
fn sparql_join_budget_fails_instead_of_returning_a_partial_bag() {
    both_plans(|| {
        let g = query_graph();
        let limit = crate::QueryBudget {
            max_rows: Some(40),
            ..crate::QueryBudget::unlimited()
        };
        let check = |g: &Graph, query: &str, sorts| {
            take_observed();
            budget::RESTARTS.set(0);
            let err = crate::query_with_budget(g, query, &limit).unwrap_err();
            assert_eq!(err, "query budget exceeded (max-rows)");
            let attempts = 1 + budget::RESTARTS.take();
            assert_eq!(take_observed(), (sorts * attempts, 21 * attempts));
        };
        let seed_sorts = usize::from(!BUILT.contains(&Perm::Pso));
        for (query, sorts) in [(SORTED_QUERY, seed_sorts), (FILTER_QUERY, 1)] {
            check(&g, query, sorts);
            assert_eq!(
                crate::query(&g, query).unwrap().rows.len(),
                64,
                "budget state must not leak"
            );
        }

        // Two rows per probe. The poll after crossing 40 must stop the next probe.
        check(&g.into_compressed(), FILTER_QUERY, 1);
    });
}

// ---------------------------------------------------------------------------------
// Randomized differential vs a grouping-free reference join.
// ---------------------------------------------------------------------------------

/// Which output the faulty reference drops. Each variant is a way the run grouping
/// could silently lose bag cardinality, and the differential MUST go red against it —
/// otherwise the comparison below proves nothing.
#[derive(Clone, Copy)]
enum Fault {
    /// Honest reference.
    None,
    /// Emit a join value's matches for its FIRST result row only — loses the
    /// multiplicity a duplicated result row owes.
    DropDuplicateRows,
    /// Skip one whole join value — loses a group.
    DropOneGroup,
    /// Keep one match per result row — loses the multi-match fan-out.
    DropExtraMatches,
}

/// Reference join with no grouping or seeks. Scan the pattern once, then
/// check every triple for each result row.
/// Rows are `[payload, k, v]`, returned sorted so callers compare MULTISETS rather than
/// emission order.
fn naive_bind_join(g: &Graph, rows: &[Row], age: Id, fault: Fault) -> Vec<[Id; 3]> {
    let pat: IdPattern = [None, Some(age), None];
    let scan = g.store().scan(&pat);
    let triples: Vec<[Id; 3]> = scan.rows.iter().map(|r| scan.to_spo(r)).collect();
    let mut out: Vec<[Id; 3]> = Vec::new();
    let mut emitted_keys: Vec<Id> = Vec::new();
    let mut victim: Option<Id> = None;
    for row in rows {
        let key = row[1];
        let mut objs: Vec<Id> =
            triples.iter().filter(|t| t[0] == key).map(|t| t[2]).collect();
        if objs.is_empty() {
            continue;
        }
        match fault {
            Fault::None => {}
            Fault::DropDuplicateRows => {
                if emitted_keys.contains(&key) {
                    continue;
                }
                emitted_keys.push(key);
            }
            Fault::DropOneGroup => {
                if *victim.get_or_insert(key) == key {
                    continue;
                }
            }
            Fault::DropExtraMatches => objs.truncate(1),
        }
        objs.sort_unstable();
        out.extend(objs.into_iter().map(|v| [row[0], key, v]));
    }
    out.sort_unstable();
    out
}

/// `bind_join` of a two-column result `(?p, ?k)` — the join column is NOT column 0, so
/// the run walk's index arithmetic is exercised too — with `?k ex:age ?v`. Returns the
/// output rows sorted, for multiset comparison.
fn run_multiset(g: &Graph, rows: Vec<Row>, age: Id, sorted: bool) -> Vec<[Id; 3]> {
    let p = Variable::new("p").unwrap();
    let k = Variable::new("k").unwrap();
    let v = Variable::new("v").unwrap();
    let sorted_by = sorted.then(|| k.clone());
    let result = Bindings::new(vec![p, k.clone()], rows, sorted_by);
    let id_pat: IdPattern = [None, Some(age), None];
    let pos_vars = [Some(k), None, Some(v)];
    let out = bind_join(g, result, &id_pat, &pos_vars, 1, 0, None).unwrap();
    let mut got: Vec<[Id; 3]> = out.rows.iter().map(|r| [r[0], r[1], r[2]]).collect();
    got.sort_unstable();
    got
}

/// xorshift64 — a deterministic generator, so a failure reproduces from its seed
/// (the workspace has no test-only `rand` dependency, and CI must not flake).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// The result-equivalence obligation for the run-grouping rewrite: over randomized
/// graphs and result bags, `bind_join` must agree as a MULTISET with the grouping-free
/// reference — on the in-place sort branch (`sorted_by: None`) and on the presorted branch
/// (truthfully sorted rows plus matching `sorted_by`) alike.
///
/// The generated domain spans what the finding asks for: empty graphs and empty result
/// bags; subjects with 0 / 1 / 2-3 `ex:age` objects (no match, singleton, multi-match
/// fan-out); a payload column drawn from a tiny pool so IDENTICAL duplicate rows occur
/// and their multiplicity is checked; mostly-singleton high-NDV groups; real subject ids
/// that have no `ex:age` triple; and `NO_ID` join values from rows naming a subject the
/// graph never mentions.
#[test]
fn randomized_differential_vs_naive_reference() {
    // Per-fault detection counts: a control that never fires would make the
    // differential vacuous, so each must be exercised at least once.
    let mut caught = [0usize; 3];
    let mut total_out = 0usize;
    let mut stale_cases = 0usize;
    for seed in 1u64..=64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let n_subj = rng.below(12) as usize; // 0 → an empty graph
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        for s in 0..n_subj {
            // 0 ages → a real id with no match; 2-3 → the multi-match fan-out.
            for a in 0..rng.below(4) {
                ttl.push_str(&format!("ex:n{} ex:age {} .\n", s, 100 * s as u64 + a));
            }
            // Keeps `ex:n{s}` in the dictionary even with zero ages.
            ttl.push_str(&format!("ex:n{} ex:name \"n{}\" .\n", s, s));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let age = id(&g, "http://ex/age");

        let n_rows = rng.below(20) as usize; // 0 → an empty result bag
        let pool = (n_subj + 3) as u64; // the last 3 are absent → NO_ID join values
        let mut rows: Vec<Row> = Vec::new();
        for _ in 0..n_rows {
            let s = rng.below(pool);
            let key = id(&g, &format!("http://ex/n{}", s));
            // Payload from a 3-value pool, so identical rows repeat.
            rows.push(Row::from_slice(&[rng.below(3) as Id + 1, key]));
        }

        let want = naive_bind_join(&g, &rows, age, Fault::None);
        total_out += want.len();

        // The in-place sort branch: scrambled rows, no sortedness claimed.
        let got = run_multiset(&g, rows.clone(), age, false);
        assert_eq!(got, want, "sort branch, seed {}", seed);

        // Claimed sortedness over the original random bag must be checked. Stale
        // candidates must be sorted before advancing the shared cursor.
        let is_sorted = rows.windows(2).all(|pair| pair[0][1] <= pair[1][1]);
        let distinct = rows.iter().map(|row| row[1]).collect::<std::collections::BTreeSet<_>>().len();
        take_observed();
        assert_eq!(run_multiset(&g, rows.clone(), age, true), want, "claimed-sorted branch, seed {}", seed);
        assert_eq!(
            take_observed(),
            (usize::from(!is_sorted), distinct)
        );
        stale_cases += usize::from(!is_sorted);

        // The no-sort branch: truthfully sorted rows WITH matching metadata. The
        // reference is row-order-independent, so the same `want` applies.
        let mut asc = rows.clone();
        asc.sort_by_key(|r| r[1]);
        assert_eq!(run_multiset(&g, asc, age, true), want, "presorted branch, seed {}", seed);

        // Controls: a reference that drops a duplicate row, a group, or an extra match
        // must be REJECTED by the very comparison that just passed.
        for (i, fault) in
            [Fault::DropDuplicateRows, Fault::DropOneGroup, Fault::DropExtraMatches]
                .into_iter()
                .enumerate()
        {
            let faulty = naive_bind_join(&g, &rows, age, fault);
            if faulty != want {
                assert_ne!(got, faulty, "differential must reject fault {}, seed {}", i, seed);
                caught[i] += 1;
            }
        }
    }
    assert!(total_out > 0, "the generated corpus produced no output rows at all");
    assert!(stale_cases > 0, "the randomized corpus must exercise stale metadata");
    for (i, n) in caught.iter().enumerate() {
        assert!(*n > 0, "control fault {} never fired — the differential is vacuous", i);
    }
}

#[test]
fn filtered_object_runs_decline_compression_and_pending_updates() {
    let mut updated = Graph::load_str(TTL, "turtle").unwrap();
    let subject = NamedNode::new("http://ex/n1").unwrap();
    let age = NamedNode::new("http://ex/age").unwrap();
    updated
        .remove_triple(subject.clone(), age.clone(), Literal::from(10))
        .unwrap();
    updated
        .insert_triple(subject, age, Literal::from(20))
        .unwrap();

    // POS is built even in compact mode. Duplicate age 20 must fan out
    // across both subjects after the update. Filter out n3's age 30.
    for (g, scans, changed) in [
        (Graph::load_str(TTL, "turtle").unwrap(), 2, false),
        (Graph::load_str_compressed(TTL, "turtle").unwrap(), 4, false),
        (updated, 4, true),
    ] {
        let key = Variable::new("age").unwrap();
        let subject = Variable::new("person").unwrap();
        let ten = g.id_of(&Literal::from(10).into()).unwrap();
        let twenty = g.id_of(&Literal::from(20).into()).unwrap();
        let thirty = g.id_of(&Literal::from(30).into()).unwrap();
        // The first probe misses, so even the updated graph lends that
        // empty range. Later keys intersect the pending changes.
        let rows = [twenty, thirty, NO_ID, ten, twenty].map(|v| Row::from_slice(&[v]));
        let result = Bindings::unsorted(vec![key.clone()], rows.into());
        let pat = [None, Some(id(&g, "http://ex/age")), None];
        #[cfg(feature = "zk")]
        let _guard = crate::zk::install();
        take_observed();
        let out = bind_join(
            &g,
            result,
            &pat,
            &[Some(subject), None, Some(key)],
            0,
            2,
            Some((2, ScanCmp::Num(NumCmp::Lt(30.0)))),
        )
        .unwrap();
        assert_eq!(take_observed(), (1, scans));
        let n1 = id(&g, "http://ex/n1");
        let n2 = id(&g, "http://ex/n2");
        let mut want = vec![[twenty, n2], [twenty, n2]];
        if changed {
            want.extend([[twenty, n1], [twenty, n1]]);
        } else {
            want.push([ten, n1]);
        }
        let mut got: Vec<_> = out.rows.iter().map(|r| [r[0], r[1]]).collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
        #[cfg(feature = "zk")]
        {
            let trace = crate::zk::take();
            assert_eq!(trace.patterns.len(), 1);
            let mut recorded: Vec<_> = trace.patterns[0]
                .triples
                .iter()
                .map(|[s, p, o]| {
                    assert_eq!(g.id_of(p), pat[1]);
                    [g.id_of(o).unwrap(), g.id_of(s).unwrap()]
                })
                .collect();
            recorded.sort_unstable();
            want.dedup();
            assert_eq!(recorded, want);
        }
    }
}

#[test]
fn subject_probes_reuse_only_key_ordered_ranges() {
    let ttl = format!("{TTL} ex:n1 ex:name 'A' . ex:n3 ex:name 'B' .");
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let mut updated = g.fork();
    updated
        .insert_triple(
            NamedNode::new("http://ex/n3").unwrap(),
            NamedNode::new("http://ex/age").unwrap(),
            Literal::from(20),
        )
        .unwrap();

    for (g, raw) in [
        (g.fork(), true),
        (updated, false),
        (g.into_compressed(), false),
    ] {
        let key = Variable::new("person").unwrap();
        let [a, b, c] = ["n1", "n2", "n3"].map(|s| id(&g, &format!("http://ex/{s}")));
        // The first key misses, even on the overlay. Equal keys carry
        // different payloads, and b fans out when age is free.
        let driver = || {
            let rows = [b, c, NO_ID, b, a, Id::MAX]
                .into_iter()
                .enumerate()
                .map(|(i, k)| Row::from_slice(&[i as Id, k]))
                .collect();
            Bindings::unsorted(vec![Variable::new("payload").unwrap(), key.clone()], rows)
        };
        // The server can push an exact predicate filter into an otherwise
        // open lookup. The predicate remains a projected variable.
        #[cfg(feature = "algebra-rewrite")]
        for predicate in [id(&g, "http://ex/age"), id(&g, "http://ex/name"), NO_ID] {
            let vars = ["person", "p", "o"].map(|name| Some(Variable::new(name).unwrap()));
            let join = |filter| bind_join(&g, driver(), &[None; 3], &vars, 1, 0, filter).unwrap();
            let mut expected = join(None);
            expected.rows.retain(|row| row[2] == predicate);
            take_observed();
            let actual = join(Some((1, ScanCmp::Predicate(predicate))));
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.rows, expected.rows);
            let changed = predicate == id(&g, "http://ex/age");
            let scans = if !raw
                && (changed || g.store().is_compressed() || !g.store().has_perm(Perm::Pso))
            {
                vec![Perm::Spo; 5]
            } else if g.store().has_perm(Perm::Pso) {
                vec![Perm::Spo, Perm::Pso]
            } else {
                vec![Perm::Spo; 2]
            };
            assert_eq!(OBSERVED.take().1, scans);
        }
        let twenty = g.id_of(&Literal::from(20).into()).unwrap();
        for (age, perm) in [(None, Perm::Pso), (Some(twenty), Perm::Pos)] {
            let pat = [None, Some(id(&g, "http://ex/age")), age];
            let vars = [
                Some(key.clone()),
                None,
                age.is_none().then(|| Variable::new("age").unwrap()),
            ];
            let expected = bind_join(&g, driver(), &pat, &vars, 1, 0, None).unwrap();
            let trial = |mut limit, keep| {
                bind_join_bounded::<true>(
                    (&g, g.store()),
                    driver(),
                    &pat,
                    &vars,
                    (1, 0),
                    None,
                    (&mut limit, |_| keep, |_| true),
                )
                .unwrap()
            };
            take_observed();
            let actual = trial(expected.rows.len(), true).unwrap();
            // Compact indexes lack PSO. POS can group subjects only
            // when the object is fixed as well.
            let scans = if raw && g.store().has_perm(perm) {
                vec![Perm::Spo, perm]
            } else {
                vec![Perm::Spo; 5]
            };
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert_eq!(actual.rows, expected.rows);
            assert_eq!(OBSERVED.take().1, scans);
            // Rejected products across different keys still consume
            // the same cumulative allowance.
            for keep in [true, false] {
                assert!(trial(expected.rows.len() - 1, keep).is_none());
            }
        }
    }
}

#[test]
fn randomized_sparse_runs_match_full_scan_for_every_key_and_prefix() {
    let g = query_graph();
    let triples: Vec<_> = g.iter_ids().collect();
    let mut rng = Rng(0x4dfa_5c2e);
    let vars = ["s", "p", "o"].map(|v| Variable::new(v).unwrap());
    for pp in 0..3 {
        for mask in 0..8 {
            if mask & (1 << pp) != 0 {
                continue;
            }
            let mut sample = || triples[rng.below(triples.len() as u64) as usize];
            let hit = sample();
            let pat: IdPattern = std::array::from_fn(|i| (mask & (1 << i) != 0).then_some(hit[i]));
            let pos_vars = std::array::from_fn(|i| pat[i].is_none().then(|| vars[i].clone()));
            let mut keys = vec![Id::MAX, hit[pp], NO_ID, hit[pp]];
            keys.extend((0..24).map(|_| sample()[pp]));
            let mut want = Vec::new();
            for &key in &keys {
                for triple in &triples {
                    if triple[pp] == key && (0..3).all(|i| pat[i].is_none_or(|id| id == triple[i]))
                    {
                        let mut row = Row::from_slice(&[key]);
                        row.extend(
                            (0..3)
                                .filter(|&i| i != pp && pat[i].is_none())
                                .map(|i| triple[i]),
                        );
                        want.push(row);
                    }
                }
            }

            let driver = || {
                let rows = keys.iter().map(|&key| Row::from_slice(&[key])).collect();
                Bindings::unsorted(vec![vars[pp].clone()], rows)
            };
            let trial = |mut limit| {
                bind_join_bounded::<true>(
                    (&g, g.store()),
                    driver(),
                    &pat,
                    &pos_vars,
                    (0, pp),
                    None,
                    (&mut limit, |_| true, |_| true),
                )
                .unwrap()
            };
            // The sampled key guarantees a hit. Duplicate drivers count
            // against the allowance even when their probes share a range.
            assert!(trial(want.len() - 1).is_none());
            let mut exact = trial(want.len()).unwrap();
            take_observed();
            let mut out = bind_join(&g, driver(), &pat, &pos_vars, 0, pp, None).unwrap();
            let prefix = pat.iter().flatten().count();
            // Use an actual bound probe as the order oracle. The batch
            // may only widen its range if the key follows all constants.
            let mut bound = pat;
            bound[pp] = Some(hit[pp]);
            let perm = g.store().scan(&bound).perm;
            keys.sort_unstable();
            keys.dedup();
            let scans = if perm.order()[prefix] == pp {
                2
            } else {
                keys.len()
            };
            assert_eq!(
                OBSERVED.take(),
                (1, vec![perm; scans]),
                "key {pp}, pattern {pat:?}"
            );
            out.rows.sort_unstable();
            exact.rows.sort_unstable();
            want.sort_unstable();
            assert_eq!(out.rows, want, "key position {pp}, pattern {pat:?}");
            assert_eq!(exact.vars, out.vars);
            assert_eq!(exact.rows, want, "trial key {pp}, pattern {pat:?}");
        }
    }
}

/// Each arm has a selective subject and a low-cardinality object. DP should
/// bind both arms independently. A left-deep plan expands the middle first.
#[cfg(feature = "dp-planner")]
#[test]
fn dp_bushy_probes_both_arms_and_matches_nested_loops() {
    let mut state = 0x9876_abcd_u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 16) % 5
    };
    for seed in 0..32 {
        let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
        let mut edges = Vec::new();
        // Both arms should be sparse enough to probe even with block decoding.
        for i in 0..256 {
            let (l, r) = (next(), next());
            edges.push((l, r));
            ttl.push_str(&format!("ex:n{i} ex:left ex:k{l} ; ex:right ex:k{r} .\n"));
        }
        // Project away the two tag columns, retaining duplicate solutions.
        ttl.push_str("ex:n0 ex:a 1, 2 . ex:n1 ex:a 3 . ex:n2 ex:b 4 . ex:n3 ex:b 5 .");
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if seed % 2 == 0 {
            g
        } else {
            g.into_compressed()
        };
        let mut expected = Vec::new();
        for a in [0, 0, 1] {
            for b in [2, 3] {
                let key = edges[a].0;
                if key == edges[b].1 {
                    expected.push(format!(
                        "<http://ex/n{a}> <http://ex/k{key}> <http://ex/n{b}>"
                    ));
                }
            }
        }
        expected.sort();
        for arm in ["?a ex:left ?k . ?a ex:a ?x", "?a ex:a ?x . ?a ex:left ?k"] {
            let q = format!(
                "PREFIX ex: <http://ex/> SELECT ?a ?k ?b WHERE {{
                {arm} . ?b ex:b ?y . ?b ex:right ?k }}"
            );
            take_observed();
            let result = crate::query(&g, &q).unwrap();
            assert_eq!(
                take_observed().1,
                4,
                "both arms must probe two keys, seed {seed}"
            );
            if seed == 0 {
                DP_JOINS.take();
                assert_eq!(crate::count(&g, &q).unwrap(), expected.len());
                assert_eq!(DP_JOINS.take(), (3, 0));
                let json = crate::query_json(&g, &q).unwrap();
                let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
                assert_eq!(
                    doc["results"]["bindings"].as_array().unwrap().len(),
                    expected.len()
                );
                assert_eq!(DP_JOINS.take(), (3, 0));
            }
            let mut got: Vec<_> = result
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|t| t.as_ref().unwrap().to_string())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            got.sort();
            assert_eq!(got, expected, "seed {seed}");
        }
    }
}

#[cfg(feature = "dp-planner")]
thread_local! {
    #[cfg(feature = "parallel")]
    pub(super) static SPARSE_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    pub(super) static SPARSE_BITMAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static RANGE_CHECKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static DP_PLAN: std::cell::Cell<Option<crate::dp::JoinTree>> = const { std::cell::Cell::new(None) };
    pub(super) static DP_SPILLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DP_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DP_JOINS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(feature = "dp-planner")]
pub(super) fn observe_dp_join(indexed: bool) {
    let (fast, generic) = DP_JOINS.get();
    DP_JOINS.set(if indexed {
        (fast + 1, generic)
    } else {
        (fast, generic + 1)
    });
}

#[cfg(feature = "dp-planner")]
pub(super) fn observe_dp_work(rows: usize) {
    DP_WORK.set(DP_WORK.get() + rows);
}

// Check actual splits and intermediate sizes under skew in both index layouts.
#[cfg(feature = "dp-planner")]
#[test]
fn dp_skew_work_is_bounded_by_generic_plan() {
    use std::fmt::Write;
    let mut rng = Rng(0x81d6_f297);
    for (groups, p, q, pad, extra, fillers, arm, deep) in [
        // Force each orientation of the same chain by widening one leaf.
        (1, 160, 160, "p", 320, 160, "?x", false),
        (1, 160, 160, "q", 320, 160, "?x", false),
        // Only a constraint two hops away rules out the product.
        (1, 160, 160, "p", 320, 160, "?x", true),
        // Accumulate many modest products in scan and bind joins.
        (10, 96, 42, "q", 1400, 700, "?s", false),
        (6, 112, 24, "p", 1000, 600, "?x", false),
        (6, 112, 24, "p", 1000, 600, "?s", false),
    ] {
        for round in 0..4 {
            let mut ttl =
                String::from("@prefix : <urn:> . :a :p :b ; :q :c . :a :r :z . :b :r :z .\n");
            for i in 0..groups {
                let width = if round == 0 { q } else { q - 3 + rng.below(7) };
                for j in 0..p {
                    writeln!(ttl, ":hot{i} :p :x{j} .").unwrap();
                }
                for j in 0..width {
                    writeln!(ttl, ":hot{i} :q :y{j} .").unwrap();
                }
            }
            for i in 0..extra {
                writeln!(ttl, ":u{i} :{pad} :v{i} .").unwrap();
            }
            for i in 0..fillers {
                writeln!(ttl, ":f{i} :r 1, 2, 3, 4 .").unwrap();
            }
            if round > 0 {
                // Preserve every projected duplicate for a surviving value.
                let hit = if arm == "?s" {
                    format!("hot{}", rng.below(groups))
                } else {
                    format!("x{}", rng.below(p))
                };
                writeln!(ttl, ":{hit} :r :z .").unwrap();
            }
            let tail = if deep {
                for j in 0..p {
                    writeln!(ttl, ":x{j} :r :missing .").unwrap();
                }
                for i in 0..400 {
                    writeln!(ttl, ":t{i} :t 1 .").unwrap();
                }
                ttl.push_str(":z :t :w .");
                ". ?z :t ?w"
            } else {
                ""
            };
            let text = format!(
                "PREFIX : <urn:> SELECT ?s ?x ?z WHERE {{ ?s :p ?x ; :q ?y . {arm} :r ?z {tail} }}"
            );
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            for g in [g.fork(), g.into_compressed()] {
                let rows = check_cout_plan(&g, &text, false);
                assert!(!rows.is_empty());
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_merge_charges_completed_groups_at_the_next_boundary() {
    // A fixed subject puts the shared predicate first after the prefix
    // in both index sets, so this exercises merge even on compact indexes.
    let text = "PREFIX : <urn:> SELECT ?s WHERE { :p ?s ?x . :q ?s ?y . :r ?s ?z }";
    let mut ttl = String::from("@prefix : <urn:> . :p :hit 1 . :q :hit 2 . :r :hit 3 .\n");
    // 32 * 32 pairs are the most that a merge expands before it asks.
    for i in 0..32 {
        ttl.push_str(&format!(":p :a {i} . :q :a {i} .\n"));
    }
    for i in 0..60 {
        ttl.push_str(&format!(":r :d{i} 1 .\n"));
    }
    for next_group in [false, true] {
        if next_group {
            ttl.push_str(":p :late 1 . :q :late 2 . :r :late 3 .");
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for (max_rows, max_bytes, cause) in [
            (Some(100), None, "max-rows"),
            (None, Some(2000), "max-bytes"),
        ] {
            let limit = crate::QueryBudget {
                max_rows,
                max_bytes,
                ..Default::default()
            };
            let result = crate::query_with_budget(&g, text, &limit);
            if next_group {
                assert_eq!(result.unwrap_err(), format!("query budget exceeded ({cause})"));
            } else {
                // The last product is discarded by :r before the next group poll.
                let hit = Term::NamedNode(NamedNode::new("urn:hit").unwrap());
                assert_eq!(result.unwrap().rows, [vec![Some(hit)]]);
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_checks_the_completed_driver_before_starting_probes() {
    let g = query_graph();
    let q = "PREFIX ex: <http://ex/> SELECT * WHERE { ?k ex:seed 31 . ?k ex:payload ?x, ?y }";
    take_observed();
    let err = cancel_at(1..2, 0, |b| crate::query_with_budget(&g, q, b)).unwrap_err();
    assert_eq!(err, "query budget exceeded (cancelled)");
    assert_eq!(take_observed().1, 0);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_skewed_star_keeps_the_original_plan_for_a_missing_key() {
    // On compact indexes Cout can form the full hot-key product first.
    // Keep it within the reference budget and below the optional prepass.
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..512 {
        ttl.push_str(&format!("ex:hot ex:p ex:x{i} ; ex:q ex:y{i} .\n"));
    }
    for i in 0..1024 {
        ttl.push_str(&format!("ex:s{i} ex:q ex:v ; ex:r 1, 2 .\n"));
    }
    ttl.push_str("ex:s0 ex:p ex:x .");
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX ex: <http://ex/> SELECT * WHERE { ?s ex:p ?x ; ex:q ?y ; ex:r ?z }";
    // An absent key's product would exceed even the largest input.
    let expected = query_bag(
        crate::query(
            &g,
            "PREFIX ex: <http://ex/> SELECT ?s ?x ?y ?z WHERE {
            VALUES (?s ?x ?y ?z) { (ex:s0 ex:x ex:v 1) (ex:s0 ex:x ex:v 2) }
        }",
        )
        .unwrap(),
    );
    for g in [g.fork(), g.into_compressed()] {
        assert_eq!(check_cout_plan(&g, q, true), expected);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_skewed_chain_keeps_the_original_splits_after_updates() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:s0 ex:p ex:z0 .\n");
    for i in 0..160 {
        ttl.push_str(&format!(
            "ex:hot ex:p ex:x{i} ; ex:q ex:y{i} . ex:z{i} ex:r 1, 2, 3, 4 .\n"
        ));
    }
    for i in 0..320 {
        ttl.push_str(&format!("ex:s{i} ex:q ex:v .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?x ?z WHERE { ?s ex:p ?x ; ex:q ?y . ?x ex:r ?z }";
    for mut g in [g.fork(), g.into_compressed()] {
        for updated in [false, true] {
            if updated {
                // Keep just one value of ?x for the hot subject, including
                // every duplicate from projecting away ?y.
                g.apply_delta_nquads("<http://ex/x7> <http://ex/r> <http://ex/z> .", "")
                    .unwrap();
            }
            let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, q).unwrap()));
            assert_eq!(expected.len(), if updated { 164 } else { 4 });
            assert_eq!(check_cout_plan(&g, q, false), expected);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_single_driver_preserves_all_projected_duplicates() {
    let q = "PREFIX : <urn:> SELECT ?s ?z WHERE {
        ?s :flag true . ?item :link ?s . ?z :other ?s
    }";
    let mut ttl = String::from("@prefix : <urn:> . :hot :flag true .\n");
    for i in 0..2048 {
        ttl.push_str(&format!(":b{i} :link :hot . :a{i} :other :cold .\n"));
    }
    let mut g = Graph::load_str_compressed(&ttl, "turtle").unwrap();
    assert!(check_cout_plan(&g, q, false).is_empty());
    g.apply_delta_nquads(
        "<urn:hit> <urn:other> <urn:hot> .",
        "<urn:b0> <urn:link> <urn:hot> .",
    )
    .unwrap();
    assert_eq!(check_cout_plan(&g, q, false).len(), 2047);
}

// The ordinary plan uses the original Cout planner and generic executor.
// Compare the actual splits, all intermediate row counts (including any
// speculative visits), and the complete projected bag with each budget. A
// cap must not change the plan of an interruptible query.
#[cfg(feature = "dp-planner")]
fn check_cout_plan(g: &Graph, q: &str, interruptible_indexed: bool) -> Vec<String> {
    check_cout_plan_and_probes(g, q, interruptible_indexed).0
}

#[cfg(feature = "dp-planner")]
fn check_cout_plan_and_probes(
    g: &Graph,
    q: &str,
    interruptible_indexed: bool,
) -> (Vec<String>, [usize; 2]) {
    let run = |budget: &crate::QueryBudget| {
        DP_WORK.take();
        DP_JOINS.take();
        DP_PLAN.take();
        let bag = query_bag(crate::query_with_budget(g, q, budget).unwrap());
        let plan = DP_PLAN.take().expect("fixture must reach DP");
        (bag, plan, DP_WORK.take(), DP_JOINS.take())
    };
    let capped = crate::QueryBudget {
        max_rows: Some(1 << 20),
        ..Default::default()
    };
    let (expected, plan, work, (indexed, joins)) = crate::with_ordinary_plans(|| run(&capped));
    assert_eq!(indexed, 0);
    assert!(joins > 0);
    let [unlimited, interruptible, limited] = [
        (crate::QueryBudget::unlimited(), true),
        (
            crate::QueryBudget::cancelled_by(Arc::default()),
            interruptible_indexed,
        ),
        (capped, interruptible_indexed),
    ]
    .map(|(b, indexed)| {
        take_observed();
        // Compare each run separately. Callers also inspect the final run.
        #[cfg(not(target_arch = "wasm32"))]
        wcoj_tests::MERGED_SCANS.take();
        #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
        wcoj_tests::PROJECTED_SCANS.take();
        let (got, tree, actual, dispatch) = run(&b);
        assert_eq!(got, expected);
        assert_eq!(
            dispatch,
            if indexed { (joins, 0) } else { (0, joins) },
            "{q}"
        );
        assert_eq!(tree, plan, "{q}");
        assert_eq!(actual, work, "{q}");
        (
            take_observed().1,
            #[cfg(not(target_arch = "wasm32"))]
            wcoj_tests::MERGED_SCANS.get(),
            #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
            wcoj_tests::PROJECTED_SCANS.get(),
        )
    });
    assert_eq!(limited, interruptible, "{q}");
    (expected, [unlimited.0, interruptible.0])
}

#[cfg(feature = "dp-planner")]
fn check_catalogue(store: &str, brand: &str, rows: usize) {
    for products in [800, 2400] {
        let mut ttl = String::from("@prefix : <urn:> . :big :name 'Big' .\n");
        // Object keys have exact distinct counts on compact indexes too.
        for i in 0..100 {
            for j in 0..8 {
                ttl.push_str(&format!(
                    ":s{i} :tag :t{j} ; :contact :c{j} . :t{j} :tags :s{i} . :c{j} :contacts :s{i} .\n"
                ));
            }
        }
        for i in 0..products {
            let b = i / 40;
            if i % 40 == 0 {
                ttl.push_str(&format!(":b{b} :label 'Brand{b}' .\n"));
            }
            ttl.push_str(&format!(
                ":i{i} :brand :b{b} . :s{} :stocks :i{i} .\n",
                i % 100
            ));
            if i % 2 == 0 {
                ttl.push_str(&format!(":big :stocks :i{i} .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = format!(
            "PREFIX : <urn:> SELECT ?s ?item WHERE {{ {store} . ?s :stocks ?item . {brand} }}"
        );
        assert_eq!(check_cout_plan(&g, &q, false).len(), rows);
        assert_eq!(check_cout_plan(&g.into_compressed(), &q, false).len(), rows);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_distant_endpoints_keep_the_selective_brand_plan() {
    check_catalogue("?s :name 'Big'", "?item :brand ?b . ?b :label 'Brand0'", 20);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_store_properties_leave_the_label_subtree_independent() {
    for properties in ["?s :tag ?t ; :contact ?c", "?t :tags ?s . ?c :contacts ?s"] {
        check_catalogue(properties, "?item :brand ?b . ?b :label 'Brand0'", 40 * 8 * 8);
    }
}

#[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
#[test]
fn dp_store_properties_leave_the_brand_subtree_independent() {
    // The brand and stock patterns form their own subtree. The product
    // of tags and contacts must do no additional inventory lookups.
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..1100 {
        ttl.push_str(&format!(":s{i} :tag 1, 2 ; :contact 3, 4 .\n"));
    }
    for i in 0..8000 {
        ttl.push_str(&format!(":i{i} :brand :b{} .\n", i / 500));
        for j in 0..5 {
            ttl.push_str(&format!(":s{} :stocks :i{i} .\n", (i * 5 + j) % 1100));
        }
    }
    let g = Graph::load_str_compressed(&ttl, "turtle").unwrap();
    let q = "PREFIX : <urn:> SELECT ?s ?item WHERE {
        ?s :tag ?t ; :contact ?c ; :stocks ?item . ?item :brand :b15
    }";
    assert_eq!(check_cout_plan(&g, q, false).len(), 500 * 5 * 2 * 2);
}

#[cfg(feature = "dp-planner")]
fn check_compressed_offers(tagged: usize, offers: usize, others: usize, extra_prices: usize) {
    let q = "PREFIX : <urn:> SELECT ?s WHERE {
        ?s :offer ?o . ?s :tag ?t . ?o :price ?v
    }";
    let mut ttl = String::from("@prefix : <urn:> .\n");
    for i in 0..tagged + others {
        if i < tagged {
            ttl.push_str(&format!(":s{i} :tag 1, 2 .\n"));
        }
        for j in 0..if i < tagged { offers } else { 2 } {
            ttl.push_str(&format!(":s{i} :offer :o{i}_{j} .\n"));
            if j != offers - 1 {
                ttl.push_str(&format!(":o{i}_{j} :price {j} .\n"));
            }
        }
    }
    for i in 0..extra_prices {
        ttl.push_str(&format!(":other{i} :price 0 .\n"));
    }
    let g = Graph::load_str_compressed(&ttl, "turtle").unwrap();
    assert_eq!(check_cout_plan(&g, q, false).len(), tagged * 2 * (offers - 1));
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_dense_compressed_offers_keep_the_price_join() {
    check_compressed_offers(320, 6, 480, 0);
    #[cfg(not(feature = "yannakakis"))]
    check_compressed_offers(36, 6, 2300, 0);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_sparse_tags_keep_the_compressed_offer_plan() {
    check_compressed_offers(45, 72, 200, 0);
    // Larger relations trigger the optional full-semijoin prepass before DP.
    #[cfg(not(feature = "yannakakis"))]
    for (tagged, offers, others, extra) in
        [(45, 72, 200, 3000), (70, 30, 3500, 0), (35, 72, 1500, 0)]
    {
        check_compressed_offers(tagged, offers, others, extra);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_interruptible_select_limits_pending_ordered_reads() {
    let mut g = Graph::load_str(
        "@prefix : <urn:> . :alice :follows :eve, :doug ; :knows :jake .
         :bob :knows :eve, :pat . :carol :knows :eve, :eliza .",
        "turtle",
    )
    .unwrap();
    let inserts: String = (0..65_536)
        .map(|i| format!("<urn:other{i}> <urn:knows> <urn:jake> .\n"))
        .collect();
    g.apply_delta_nquads(&inserts, "").unwrap();
    let mut over = g.fork();
    over.apply_delta_nquads("<urn:last> <urn:knows> <urn:jake> .", "")
        .unwrap();
    assert_eq!(over.store().overlay_len(), 65_537);
    // All three ranges are available in SPO. Ordering Alice's range by
    // ?friend would build an SOP projection of every pending insert.
    let q = "PREFIX : <urn:> SELECT ?rel ?friend WHERE {
        :alice ?rel ?friend . :bob :knows ?friend . :carol :knows ?friend
    }";
    let iri = |s| Some(Term::NamedNode(NamedNode::new(s).unwrap()));
    for budget in [
        crate::QueryBudget::cancelled_by(Arc::default()),
        #[cfg(not(target_arch = "wasm32"))]
        crate::QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..Default::default()
        },
    ] {
        RANGE_CHECKED.take();
        let at_limit = crate::query_with_budget(&g, q, &budget).unwrap();
        assert!(RANGE_CHECKED.take());
        let cold = over.fork();
        let before = cold.store().heap_bytes();
        DP_JOINS.take();
        let got = crate::query_with_budget(&cold, q, &budget).unwrap();
        assert_eq!(got.rows, [vec![iri("urn:follows"), iri("urn:eve")]]);
        assert_eq!(got.rows, at_limit.rows);
        assert!(!RANGE_CHECKED.take());
        assert_eq!(cold.store().heap_bytes(), before);
        assert_eq!(DP_JOINS.take(), (0, 2));
        assert_eq!(crate::query(&cold, q).unwrap().rows, got.rows);
        assert_eq!(DP_JOINS.take(), (2, 0));
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_selective_chain_preserves_the_plan_after_updates() {
    let mut ttl = String::from("@prefix : <urn:> . :big :name 'Big' .\n");
    for i in 0..1300 {
        ttl.push_str(&format!(
            ":big :stocks :i{i} . :i{i} :sku 'sku{i}' . :a{i} :stocks :i{i} . :b{i} :stocks :i{i} .\n"
        ));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for mut g in [g.fork(), g.into_compressed()] {
        let old = "<urn:i0> <urn:sku> \"sku0\" .";
        let new = "<urn:i1> <urn:sku> \"sku0\" .";
        // Replacing the only key changes the match. Restoring the old one
        // alongside it must preserve both rows.
        for (add, del, rows) in [
            ("", "", 1),
            ("", "<urn:a0> <urn:stocks> <urn:i0> .", 1),
            ("<urn:x> <urn:other> <urn:y> .", "", 1),
            (new, old, 1),
            (old, "", 2),
        ] {
            g.apply_delta_nquads(add, del).unwrap();
            let updated = !add.is_empty() || !del.is_empty();
            let mut fresh = g.fork();
            fresh.compact().unwrap();
            for (body, expect_probes) in [
                (
                    "?s :name 'Big' . ?s :stocks ?item . ?item :sku 'sku0'",
                    true,
                ),
                (
                    "?item :sku 'sku0' . ?s :stocks ?item . ?s :name 'Big'",
                    false,
                ),
            ] {
                let q = format!("PREFIX : <urn:> SELECT ?s ?item WHERE {{ {body} }}");
                let (bag, [unlimited, interruptible]) =
                    check_cout_plan_and_probes(&g, &q, true);
                assert_eq!(bag.len(), rows);
                assert_eq!(bag, query_bag(crate::query(&fresh, &q).unwrap()));
                if updated {
                    assert!(unlimited > 0, "selective lookups survive updates");
                    // The reversed order can merge instead of probing.
                    if expect_probes {
                        assert!(interruptible > 0);
                    }
                }
            }
        }
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_sparse_chains_match_general_bags_and_discard_excess_fanout() {
    use std::fmt::Write;
    let mut ttl = String::from(
        "@prefix : <urn:> .
         :a :active true ; :edge :x, :y . :b :active true ; :edge :x .
         :x :name 'X', 'X2' ; :tag 1, 2 . :y :name 'Y' ; :tag 2 .
         :hot :active false ; :edge :x . :warm :active 1 . :root :pick :x, :y .
         :src :start 1, 2 ; :edge :left, :middle, :right . :dst :stop 1, 2 .
         :left :edge :dst . :middle :edge :dst . :right :edge :dst .
         :middle :mark 1, 2 . :other :mark 1, 2, 3 . :extra :mark 1, 3 . :fourth :mark 3 .
         :p :points :middle . :q :points :middle . :r :points :other .
         :wide :seed 1, 2 . :few :tiny 1, 2 ; :edge :j1, :j4 .
         :third :far 42 . :mid :medium 1, 2 . :j0 :edge :end .",
    );
    // The cold and hot keys share an index. A stale average can hide a
    // single run larger than the whole speculative allowance.
    for i in 0..60_000 {
        writeln!(ttl, ":hot :edge :i{i} . :s{i} :edge :j{i} .").unwrap();
        if i < 4096 {
            writeln!(ttl, ":wide :edge :j{i} .").unwrap();
            if i % 4 == 0 {
                writeln!(ttl, ":j{i} :from :first, :second .").unwrap();
                for src in ["first", "second"] {
                    writeln!(ttl, ":{src} :to :j{i} ; :far :j{i} .").unwrap();
                }
            }
        }
        if i < 512 {
            writeln!(ttl, ":mid :edge :j{i} .").unwrap();
        }
        if i < 2_400 {
            writeln!(ttl, ":s{i} :group :small .").unwrap();
        }
        if i < 10_000 {
            writeln!(ttl, ":s{i} :group :large . :j{i} :label {i}, {} .", i + 1).unwrap();
        }
        if i < 2048 {
            writeln!(ttl, ":warm :edge :j{i} .").unwrap();
        }
        if i < 256 {
            writeln!(ttl, ":j{i} :name {i} ; :tag {i} .").unwrap();
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let live = crate::QueryBudget::cancelled_by(Arc::default());
    let capped = crate::QueryBudget {
        max_rows: Some(1 << 20),
        ..live.clone()
    };
    let check_select = |vars: &str, body: &str, rows, used| {
        let q = format!("PREFIX : <urn:> SELECT {vars} WHERE {{ {body} }}");
        SPARSE_USED.take();
        let run = || crate::query_with_budget(&g, &q, &capped).unwrap();
        let expected = crate::with_ordinary_plans(run);
        assert!(!SPARSE_USED.take());
        assert_eq!(expected.rows.len(), rows, "{body}");
        assert_eq!(query_bag(run()), query_bag(crate::with_ordinary_plans(run)));
        assert_eq!(SPARSE_USED.take(), used, "{q}");
        take_observed();
        wcoj_tests::MERGED_SCANS.take();
        crate::dp::PAIR_WALKS.take();
        let actual = crate::query_with_budget(&g, &q, &live).unwrap();
        assert_eq!(crate::dp::PAIR_WALKS.take(), 1, "{body}");
        assert_eq!(actual.vars, expected.vars);
        assert_eq!(query_bag(actual), query_bag(expected), "{q}");
        assert_eq!(SPARSE_USED.take(), used, "{q}");
        take_observed().1
    };
    let ordered = g.store().has_perm(Perm::Pso);
    // Hide each column in turn, including the last probe key and its
    // payload. Omitting a column must preserve duplicate solutions.
    let path = "?s :start ?a ; :edge ?i . ?i :edge ?d . ?d :stop ?n";
    for vars in [
        "?a ?i ?d ?n",
        "?s ?i ?d ?n",
        "?n ?d ?a ?s",
        "?s ?a ?i ?n",
        "?s ?a ?i ?d",
    ] {
        check_select(vars, path, 12, true);
        assert_eq!(DP_SPILLS.take(), 0, "{vars}");
    }
    // All columns are live. Without subject order the planner uses the
    // ordinary indexed join for this projection. Both plans need wide rows.
    check_select("*", path, 12, ordered);
    assert_eq!(DP_SPILLS.take(), 12);

    // The final probe needs a hidden key from before the last key switch.
    check_select(
        "?a ?b ?absent",
        "?s :start ?a, ?b ; :edge ?i . ?i :edge ?d ; :mark ?m . ?d :stop ?n . ?p :points ?i",
        32,
        true,
    );
    assert_eq!(DP_SPILLS.take(), 0);

    let check = |body: &str, rows, used| check_select("?n ?s ?absent", body, rows, used);
    // With the edge leaf first in its pair, PSO already allows a direct
    // intersection. Compact indexes still need a scan or sparse probes.
    for (body, rows, used, merges) in [
        (
            "?s :active true ; :edge ?i . ?i :name ?n ; :tag ?t",
            9,
            true,
            0,
        ),
        (
            "?i :tag ?t ; :name ?n . ?s :edge ?i ; :active true",
            9,
            !ordered,
            2 * usize::from(ordered),
        ),
        (
            ":root :pick ?i . ?s :edge ?i . ?s :active true . ?i :name ?n",
            5,
            !ordered,
            usize::from(ordered),
        ),
        (
            "?s :active true ; :edge ?i . ?i :name ?n ; :tag 0",
            0,
            true,
            0,
        ),
        ("?s :active false ; :edge ?i . ?i :name ?n", 2, false, 0),
    ] {
        let probes = check(body, rows, used);
        assert_eq!(wcoj_tests::MERGED_SCANS.take(), merges, "{body}");
        assert_eq!(probes > 0, merges == 0, "{body}");
    }

    // One seed probe produces three new keys. Only the middle one
    // has payloads. Filtering before the next join leaves a single
    // point probe (or none on a miss), in either edge direction.
    for (edge, reverse) in [
        ("?s :start ?t ; :edge ?i", false),
        ("?s :stop ?t . ?i :edge ?s", true),
    ] {
        for (leaf, rows, probes, mergeable) in [
            ("?n :points ?i", 4, 2, false),
            ("?i :mark ?n", 4, if ordered { 2 } else { 4 }, true),
            ("?i :mark 1", 2, 2, true),
            ("?i :mark 3", 0, 1, true),
        ] {
            let body = format!("{edge} . {leaf}");
            if ordered && reverse && mergeable {
                // Cout can merge this pair directly. Reverse the pattern
                // order as well to exercise the equivalent sparse chain.
                assert_eq!(check(&body, rows, false), 0, "{body}");
                assert_eq!(wcoj_tests::MERGED_SCANS.take(), 1);
                let reordered = format!("{leaf} . {edge}");
                assert_eq!(check(&reordered, rows, true), probes, "{reordered}");
            } else {
                assert_eq!(check(&body, rows, true), probes, "{body}");
            }
        }
    }

    // Each surviving key has two payloads and two seed bindings. The
    // wide run exceeds the next leaf's limit even before filtering.
    // The medium run fits and triggers bitmap construction unless the
    // order is unavailable or an inline integer widens the ID span.
    for (leaf, bitmap) in [
        ("?n :to ?i", true),
        ("?i :from ?n", ordered),
        ("?n :far ?i", false),
    ] {
        for (seed, rows, used) in [
            ("seed", 4096, false),
            ("medium", 512, true),
            ("tiny", 4, true),
        ] {
            let body = format!("?s :{seed} ?t ; :edge ?i . {leaf}");
            SPARSE_BITMAP.take();
            let probes = check(&body, rows, used);
            if !used {
                assert_eq!(probes, 1, "{body}");
            }
            assert_eq!(SPARSE_BITMAP.take(), seed == "medium" && bitmap, "{body}");
        }
    }

    // Neither group saves a parallel scan at the full probe cost,
    // even when both joins could reuse ordered ranges.
    for (body, rows) in [
        ("?s :group :small ; :edge ?i . ?i :label ?n", 4_800),
        ("?s :group :small ; :edge ?i . ?i :edge ?n", 1),
        ("?s :group :large ; :edge ?i . ?i :label ?n", 20_000),
    ] {
        assert_eq!(check(body, rows, false), 0, "{body}");
    }

    // One edge probe fits, but its result dwarfs both remaining ranges
    // even though the whole chain fits the shared row allowance.
    let q = "PREFIX : <urn:> SELECT ?s ?i ?n ?t WHERE {
        ?s :active 1 ; :edge ?i . ?i :name ?n ; :tag ?t }";
    let (bag, probes) = check_cout_plan_and_probes(&g, q, false);
    assert_eq!(bag.len(), 256);
    assert_eq!(probes[1], 1);
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_sparse_chain_starts_from_active_subjects_under_object_skew() {
    use std::fmt::Write;
    // Starting from names hits the popular object and exhausts the
    // next driver's allowance. Only one active subject has edges.
    let mut ttl = String::from("@prefix : <urn:> . :s0 :active true .\n");
    for i in 0..6250 {
        for j in 0..16 {
            let key = if i < 2000 && j == 0 { 0 } else { i * 16 + j };
            writeln!(ttl, ":s{i} :edge :b{key} .").unwrap();
        }
    }
    for i in 1..100 {
        writeln!(ttl, ":other{i} :active true .").unwrap();
    }
    for i in 0..150 {
        writeln!(ttl, ":b{i} :name {i} .").unwrap();
    }
    ttl.push_str(":b149 :name 150 .");
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for g in [g.fork(), g.into_compressed()] {
        let q = "PREFIX : <urn:> SELECT ?s ?n WHERE { ?s :active true . ?s :edge ?i . ?i :name ?n }";
        let expected = crate::without_dp_planner(|| crate::query(&g, q).unwrap());
        assert_eq!(expected.rows.len(), 16);
        SPARSE_USED.take();
        let live = crate::QueryBudget::cancelled_by(Arc::default());
        let actual = crate::query_with_budget(&g, q, &live).unwrap();
        assert_eq!(actual.vars, expected.vars);
        assert_eq!(query_bag(actual), query_bag(expected));
        assert!(SPARSE_USED.take());
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_wide_star_bounds_all_probes_and_replays_on_overflow() {
    if !BUILT.contains(&Perm::Pso) {
        return;
    }
    // The seed and three single-match probes. On a compressed store a trial
    // may decode a quarter of the blocks that it saves above PAR_THRESHOLD.
    let blocks = (90_000 - PAR_THRESHOLD) / (4 * sparq_core::compress::BLOCK);
    for (compressed, fit) in [(false, CAPPED_SEED_BLOCK - 4), (true, blocks - 4)] {
        let mut ttl = String::from(
            "@prefix : <urn:> . :good :pick :s0, :s2, :missing . :lost :pick :missing .
             :s0 :tag :ok ; :fan 0 . :s2 :tag :ok ; :fan 0, 1 . :hot :pick :s0, :s1 . :warm :pick :s1 .",
        );
        for i in 0..90_000 {
            ttl.push_str(&format!(" :s{i} :wide {i} . :unused :fan {i} ."));
            if i < CAPPED_SEED_BLOCK {
                ttl.push_str(&format!(" :s{i} :small {i} ."));
            }
            if i < fit {
                ttl.push_str(&format!(" :s1 :fan {i} ."));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let g = if compressed { g.into_compressed() } else { g };
        let live = crate::QueryBudget::cancelled_by(Arc::default());
        // Large enough for every result.
        let capped = crate::QueryBudget {
            max_rows: Some(1 << 20),
            ..Default::default()
        };
        for (seed, prop, last, count, tried, completed) in [
            (":good :pick ?s", ":wide", ":fan ?d", 3, true, true),
            (":lost :pick ?s", ":wide", ":fan ?d", 0, true, true),
            ("?s :tag :ok", ":wide", ":fan ?d", 3, true, true),
            // Projecting away the fan-out must preserve duplicate solutions.
            (
                ":good :pick ?s",
                ":wide",
                ":small ?d ; :fan ?e",
                3,
                true,
                true,
            ),
            (":warm :pick ?s", ":wide", ":fan ?d", fit, true, true),
            // Every arm fits alone. The final product exceeds the shared cap.
            (":hot :pick ?s", ":wide", ":fan ?d", fit + 1, true, false),
            // A competing tiny range or a tree with no large scan stays generic.
            (
                ":good :pick ?s",
                ":wide",
                ":fan ?d ; :tag ?v",
                3,
                false,
                false,
            ),
            (":good :pick ?s", ":small", ":small ?d", 2, false, false),
            // The only large range is already paired with the key-only seed.
            (":good :pick ?s", ":small", ":fan ?d", 3, false, false),
        ] {
            let q = format!(
                "PREFIX : <urn:> SELECT ?c ?s ?a ?b ?d WHERE {{
                    {seed} . ?s {prop} ?a ; {prop} ?b ; {prop} ?c ; {last}
                }}"
            );
            let expected =
                crate::with_ordinary_plans(|| crate::query_with_budget(&g, &q, &capped).unwrap());
            assert_eq!(expected.rows.len(), count, "{q}");
            let bag = query_bag(expected);
            for budget in [&live, &capped] {
                DP_JOINS.take();
                take_observed();
                let actual = crate::query_with_budget(&g, &q, budget).unwrap();
                assert_eq!(query_bag(actual), bag, "{q}");
                assert_eq!(take_observed().1 > 0, tried, "{q}");
                assert_eq!(DP_JOINS.take() == (0, 0), completed, "{q}");
            }
        }

        // Cancel after the first arm has reduced the three seed keys to two.
        let q = "PREFIX : <urn:> SELECT * WHERE {
            :good :pick ?s . ?s :wide ?a ; :wide ?b ; :wide ?c ; :fan ?d
        }";
        take_observed();
        let err = cancel_at(2..3, 0, |b| crate::query_with_budget(&g, q, b)).err();
        assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
        assert!(take_observed().1 > 0);
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_selective_sibling_skips_the_large_scan_in_either_order() {
    let mut ttl = String::from(
        "@prefix : <urn:> . :a :tag 1, 3, 7 . :b :tag 2, 3 .
         :root :pick :a, :c, :d, :e, :f . :a :name 'A' . :b :tag 4, 5 ; :name :s0 .
         :c :tag 4 . :d :tag 4 . :e :tag 5, 6 . :f :tag 7, 8 . :s0 :tag 9 .",
    );
    // Only one active subject has an edge. Intersect before deciding
    // whether to probe the large name range with the surviving key.
    ttl.push_str(" :s0 :edge :a ; :active true .");
    for i in 1..3500 {
        ttl.push_str(&format!(" :s{i} :edge :b . :other{i} :active true ."));
    }
    for i in 0..60_000 {
        let key = if i % 2 == 0 { "c" } else { "d" };
        ttl.push_str(&format!(" :e :name {i} . :{key} :name :s{i} ."));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for g in [g.fork(), g.into_compressed()] {
        let live = crate::QueryBudget::cancelled_by(Arc::default());
        for (body, rows, probes, scans) in [
            ("?s :edge ?i . ?s :active true . ?i :name ?n", 1, 1, 0),
            ("?s :name ?n . ?s :tag 2 . :root :pick ?s", 0, 0, 0),
            ("?s :tag 2 . :root :pick ?s . ?s :name ?n", 0, 0, 0),
            // The intersection ties the smallest input. A lone key needs
            // one probe, but a tie on multiple keys keeps the original scan.
            ("?s :name ?n . ?s :tag 1 . :root :pick ?s", 1, 1, 0),
            ("?s :tag 1 . :root :pick ?s . ?s :name ?n", 1, 1, 0),
            // The smaller edge range cannot save a parallel scan.
            ("?s :tag 1 . :root :pick ?s . ?s :edge ?n", 0, 0, 0),
            ("?s :tag 7 . :root :pick ?s . ?s :name ?n", 1, 0, 1),
            ("?s :tag 8 . :root :pick ?s . ?s :name ?n", 0, 1, 0),
            // Binding the object still emits both matching subjects.
            ("?s :active true . ?s :tag 9 . ?n :name ?s", 2, 1, 0),
            ("?s :name ?n . ?s :tag 3 . :root :pick ?s", 1, 1, 0),
            ("?s :tag 3 . :root :pick ?s . ?s :name ?n", 1, 1, 0),
            // A single surviving key can also exceed the allowance.
            ("?s :tag 5 . :root :pick ?s . ?s :name ?n", 60_000, 1, 1),
            ("?s :tag 6 . :root :pick ?s . ?s :name ?n", 60_000, 1, 1),
            // Either key fits alone. The second overflows, so the full scan
            // must join the original sibling once and drop the partial rows.
            ("?s :tag 4 . :root :pick ?s . ?s :name ?n", 60_000, 2, 1),
            ("?s :name ?n . ?s :tag 4 . :root :pick ?s", 60_000, 2, 1),
        ] {
            let q = format!("PREFIX : <urn:> SELECT ?n ?s WHERE {{ {body} }}");
            let expected = crate::without_dp_planner(|| crate::query(&g, &q).unwrap());
            assert_eq!(expected.rows.len(), rows, "{body}");
            DP_JOINS.take();
            wcoj_tests::PROJECTED_SCANS.take();
            take_observed();
            PROBED_ROWS.take();
            let actual = crate::query_with_budget(&g, &q, &live).unwrap();
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(query_bag(actual), query_bag(expected));
            // A compressed key that does not fit is not decoded to its end.
            let most = PAR_THRESHOLD + sparq_core::compress::BLOCK;
            let read = PROBED_ROWS.take();
            assert!(read <= most || !g.store().is_compressed(), "{read} {body}");
            assert_eq!(DP_JOINS.take(), (0, 2), "visit each join once for {body}");
            assert_eq!(take_observed().1, probes, "{body}");
            assert_eq!(
                wcoj_tests::PROJECTED_SCANS.take(),
                scans * usize::from(BUILT.contains(&Perm::Pso)),
                "{body}"
            );
        }
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis")
))]
#[test]
fn dp_chain_keeps_parallel_scans_when_the_first_pair_cannot_probe() {
    let mut ttl =
        String::from("@prefix : <urn:> . :s0 :active true . :i0 :rare 0 . :l0 :kind :rare .\n");
    for i in 0..PAR_THRESHOLD {
        ttl.push_str(&format!(":s{i} :item :i{i} .\n"));
        if i < PAR_THRESHOLD / 8 {
            ttl.push_str(&format!(":i{i} :label :l{i} .\n"));
        }
        if i < PAR_THRESHOLD / 16 {
            ttl.push_str(&format!(":l{i} :kind :common .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    // Both possible first joins tie under Cout. With the active filter
    // last, only the sparse label range warrants probing the item index.
    for (label, indexed) in [("label", false), ("rare", true)] {
        let q = format!(
            "PREFIX : <urn:> SELECT * WHERE {{
                ?s :active true . ?item :{label} ?name . ?s :item ?item }}"
        );
        assert_eq!(check_cout_plan(&g, &q, indexed).len(), 1);
    }
    // Only the later item scan is parallel-sized. Keep the generic plan
    // even when the first pair has a selective key.
    for (kind, rows) in [("common", PAR_THRESHOLD / 16), ("rare", 1)] {
        let q = format!(
            "PREFIX : <urn:> SELECT ?s ?item WHERE {{
                ?item :label ?label . ?label :kind :{kind} . ?s :item ?item }}"
        );
        assert_eq!(check_cout_plan(&g, &q, false).len(), rows);
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_preserves_parallel_chain_join_after_fanout() {
    // At the parallel threshold there is no saving. Above it, one
    // probe of :follows fits but the resulting driver cannot probe :name.
    for (names, attempts) in [(PAR_THRESHOLD, 0), (52_000, 1)] {
        let mut ttl = String::from("@prefix : <urn:> . :u :active true .\n");
        for i in 0..names {
            ttl.push_str(&format!(":v{i} :name 'name' .\n"));
            if i < 2048 {
                ttl.push_str(&format!(":u :follows :v{i} .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for g in [g.fork(), g.into_compressed()] {
            // The first pair can probe in either order. Only one orientation can
            // merge directly. Both switch keys before scanning the name range.
            let pso = BUILT.contains(&Perm::Pso);
            for (body, direct) in [
                ("?u :follows ?v . ?v :name ?name . ?u :active true", pso),
                ("?u :active true . ?v :name ?name . ?u :follows ?v", false),
            ] {
                let q = format!("PREFIX : <urn:> SELECT ?u WHERE {{ {body} }}");
                let (bag, probes) = check_cout_plan_and_probes(&g, &q, false);
                assert_eq!(bag.len(), 2048);
                assert_eq!(probes[1], attempts, "{body}");
                assert_eq!(wcoj_tests::MERGED_SCANS.take(), usize::from(direct));
                assert_eq!(wcoj_tests::PROJECTED_SCANS.take(), usize::from(pso));
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_variable_predicate_keeps_all_predicates() {
    let mut ttl = String::from(
        "@prefix : <urn:> . :big :name 'Big' ; :also :i0 .
         :i0 :tag 1, 2 . :i1 :tag 2 . :missing :tag 3 .\n",
    );
    for i in 0..1536 {
        ttl.push_str(&format!(":big :stocks :i{i} . :i{i} :from :big .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for mut g in [g.fork(), g.into_compressed()] {
        for updated in [false, true] {
            if updated {
                g.apply_delta_nquads(
                    "<urn:big> <urn:other> <urn:missing> .",
                    "<urn:big> <urn:stocks> <urn:i1> .",
                )
                .unwrap();
            }
            for (edge, rows) in [("?s ?p ?item", 5), ("?item ?p ?s", 3)] {
                let q = format!(
                    "PREFIX : <urn:> SELECT ?item ?p WHERE {{
                        ?s :name 'Big' . {edge} . ?item :tag ?tag }}"
                );
                assert_eq!(check_cout_plan(&g, &q, false).len(), rows);
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
fn check_star_probes(g: &Graph, q: &str, expected: &[String], probes: [usize; 3]) {
    // The bounded bind can share a subject range after the first probe.
    let capped = crate::QueryBudget {
        max_rows: Some(1 << 20),
        ..Default::default()
    };
    for (budget, count) in [
        (crate::QueryBudget::unlimited(), probes[0]),
        (crate::QueryBudget::cancelled_by(Arc::default()), probes[1]),
        (capped, probes[2]),
    ] {
        take_observed();
        DP_JOINS.take();
        let got = crate::query_with_budget(g, q, &budget).unwrap();
        assert_eq!(query_bag(got), expected);
        assert_eq!(DP_JOINS.take(), (2, 0));
        assert_eq!(take_observed().1, count, "{q} {budget:?}");
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_index_depth_only_limits_interruptible_subject_probes() {
    // Put the key-only range before :age so the Cout pair needs PSO
    // only on the right and declines the direct merge. Each subject
    // then requires a separate SPO range search on both arms.
    let q = "PREFIX : <urn:> SELECT * WHERE { ?s :name ?n ; :country :c0 ; :age ?a }";
    for (people, countries, probes) in [
        (240, 24, [20, 20, 4]),
        (2400, 24, [200, 0, 0]),
        (1000, 10, [200, 0, 0]),
        (1000, 8, [0, 0, 0]),
        (1000, 1000, [2, 2, 2]),
    ] {
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for i in 0..people {
            ttl.push_str(&format!(
                ":s{i} :country :c{} ; :name :n{i} ; :age {} .\n",
                i % countries,
                i % 80
            ));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let capped = crate::QueryBudget {
            max_rows: Some(people),
            ..Default::default()
        };
        let run = || query_bag(crate::query_with_budget(&g, q, &capped).unwrap());
        let expected = crate::with_ordinary_plans(run);
        assert_eq!(expected.len(), people / countries);
        check_star_probes(&g, q, &expected, probes);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_compressed_star_scans_moderate_arms_but_probes_sparse_keys() {
    let mut ttl = String::from("@prefix : <urn:> . :s0 :rare true .\n");
    // Make joining the two broad arms first strictly more expensive under Cout.
    ttl.push_str(":extra :first :outside .\n");
    for i in 0..3072 {
        // Both index layouts track distinct objects.
        ttl.push_str(&format!(":v{i} :first :s{i} ; :last :s{i} .\n"));
        if i % 12 == 0 {
            ttl.push_str(&format!(":s{i} :common true .\n"));
        }
        if i % 32 == 0 {
            ttl.push_str(&format!(":s{i} :moderate true .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let compressed = g.fork().into_compressed();
    // Raw object probes share one ordered range after the first key.
    for (anchor, rows, raw_probes, compressed_probes) in [
        ("common", 256, [4, 0, 0], [512, 0, 0]),
        ("moderate", 96, [4, 4, 4], [192, 0, 0]),
        ("rare", 1, [2, 2, 2], [2, 2, 2]),
    ] {
        let q = format!(
            "PREFIX : <urn:> SELECT ?s ?x ?y WHERE {{
                ?s :{anchor} true . ?x :first ?s . ?y :last ?s }}"
        );
        let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, &q).unwrap()));
        assert_eq!(expected.len(), rows);
        check_star_probes(&g, &q, &expected, raw_probes);
        check_star_probes(&compressed, &q, &expected, compressed_probes);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_short_driver_keeps_the_skewed_join_order() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:s0 ex:p ex:x .\n");
    for i in 0..16 {
        ttl.push_str(&format!("ex:hot ex:p ex:x{i} .\n"));
    }
    // Both index sets have exact distinct-object statistics. Put the
    // last arm's key there so both plans expand the same pair first.
    // Keep the last relation below the Yannakakis prepass threshold.
    for i in 0..2046 {
        ttl.push_str(&format!(
            "ex:s{i} ex:q ex:v . ex:a ex:r ex:s{i} . ex:b ex:r ex:s{i} .\n"
        ));
    }
    ttl.push_str("ex:left ex:r ex:x7 . ex:right ex:r ex:x9 .\n");
    for matches in [8, 1024] {
        let mut data = ttl.clone();
        for i in 0..matches {
            data.push_str(&format!("ex:hot ex:q ex:y{i} .\n"));
        }
        let g = Graph::load_str(&data, "turtle").unwrap();
        for g in [g.fork(), g.into_compressed()] {
            for (arm, rows) in [("?s", 2), ("?x", 2 * matches)] {
                let q = format!(
                    "PREFIX ex: <http://ex/> SELECT ?s ?x ?z WHERE {{
                        ?s ex:p ?x ; ex:q ?y . ?z ex:r {arm}
                    }}"
                );
                let expected =
                    crate::without_dp_planner(|| query_bag(crate::query(&g, &q).unwrap()));
                assert_eq!(expected.len(), rows);
                assert_eq!(check_cout_plan(&g, &q, false), expected);
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_skewed_star_preserves_matching_duplicates_after_updates() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:a ex:r ex:v .\n");
    for i in 0..80 {
        for s in ["a", "b"] {
            ttl.push_str(&format!("ex:{s} ex:p ex:x{i} ; ex:q ex:y{i} .\n"));
        }
    }
    for i in 0..320 {
        ttl.push_str(&format!("ex:s{i} ex:q ex:v ; ex:r 1, 2 .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX ex: <http://ex/> SELECT ?s ?x WHERE { ?s ex:p ?x ; ex:q ?y ; ex:r ?z }";
    for mut g in [g.fork(), g.into_compressed()] {
        for updated in [false, true] {
            if updated {
                g.apply_delta_nquads(
                    "<http://ex/b> <http://ex/r> <http://ex/v> .",
                    "<http://ex/a> <http://ex/r> <http://ex/v> .",
                )
                .unwrap();
            }
            let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, q).unwrap()));
            assert_eq!(expected.len(), 80 * 80);
            assert_eq!(check_cout_plan(&g, q, false), expected);
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_projected_joins_keep_the_final_product_inline() {
    use crate::QueryBudget;
    use std::time::{Duration, Instant};

    let g = Graph::load_str(
        "@prefix : <urn:> .
         :a :likedBy :u, :v, :w ; :tag :x, :y ; :year 2001 ; :title 'A' ; :author :p .
         :b :likedBy :u, :v ; :tag :x, :z ; :year 2002 ; :title 'B' ; :author :q .
         :p :name 'P' . :q :name 'Q' .
         :x :about :p . :y :about :q . :z :about :q .",
        "turtle",
    )
    .unwrap();
    let deadline = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(60)),
        ..Default::default()
    };
    for g in [g.fork(), g.into_compressed()] {
        let star = "; :year ?year ; :title ?title";
        for (vars, tail, joins, spills) in [
            ("?name", "; :author ?w . ?w :name ?name", 3, 0),
            ("?name", ". ?tag :about ?w . ?w :name ?name", 3, 0),
            ("?a", star, 3, 0),
            (
                "?user ?tag",
                "; :year ?year ; :title ?title ; :author ?who",
                4,
                0,
            ),
            ("?a ?title ?tag ?user", star, 3, 0),
            ("?missing ?title ?tag ?user", star, 3, 0),
            // The hidden join key still needs a slot alongside the visible columns.
            ("?year ?title ?tag ?user", star, 3, 10),
            ("*", star, 3, 10),
        ] {
            let q = format!(
                "PREFIX : <urn:> SELECT {vars} WHERE {{
                    ?a :likedBy ?user ; :tag ?tag {tail} }}"
            );
            let run = |budget: &QueryBudget, spills, dispatch| {
                DP_JOINS.take();
                DP_SPILLS.take();
                let bag = query_bag(crate::query_with_budget(&g, &q, budget).unwrap());
                assert_eq!(DP_SPILLS.take(), spills, "{q} {budget:?}");
                assert_eq!(DP_JOINS.take(), dispatch);
                assert_eq!(bag.len(), 10);
                bag
            };
            // The ordinary plan keeps the original width. Compare the
            // complete bag, including duplicates when the key is hidden.
            let capped = QueryBudget {
                max_rows: Some(100),
                ..Default::default()
            };
            let expected = crate::with_ordinary_plans(|| run(&capped, 10, (0, joins)));
            assert_eq!(run(&QueryBudget::unlimited(), 10, (joins, 0)), expected);
            for b in [&deadline, &QueryBudget::cancelled_by(Arc::default()), &capped] {
                let dispatch = if vars == "*" { (joins, 0) } else { (0, joins) };
                assert_eq!(run(b, spills, dispatch), expected);
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_projected_product_declines_even_with_a_dominant_leaf() {
    let mut ttl = String::from("@prefix : <urn:> . :s :p 1, 2 ; :q 3, 4 ; :r 5 ; :t 6 .\n");
    for i in 0..1024 {
        ttl.push_str(&format!(":other{i} :p {i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX : <urn:> SELECT ?s WHERE { ?s :p ?p ; :q ?q ; :r ?r ; :t ?t }";
    let (bag, probes) = check_cout_plan_and_probes(&g, q, false);
    assert_eq!(bag.len(), 4);
    // Only the unrestricted execution probes the surviving key.
    assert_eq!(probes, [1, 0]);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_drives_a_wide_star_from_the_selective_key() {
    let mut ttl = String::from("@prefix : <urn:> . :s0 :seed true .\n");
    for i in 0..1024 {
        ttl.push_str(&format!(":v{i} :p :s{i} ; :q :s{i} ; :r :s{i} .\n"));
    }
    ttl.push_str(":extra :p :s0 .");
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    // A second multi-valued arm can multiply rows. Keep the original splits.
    ttl.push_str("\n:extra :q :s0 .");
    let repeated = Graph::load_str(&ttl, "turtle").unwrap();
    for body in [
        "?s :seed true . ?x :p ?s . ?y :q ?s . ?z :r ?s",
        "?x :p ?s . ?y :q ?s . ?z :r ?s . ?s :seed true",
    ] {
        let q = format!("PREFIX : <urn:> SELECT ?s ?y WHERE {{ {body} }}");
        let expected = query_bag(crate::query(&g, &q).unwrap());
        assert_eq!(expected.len(), 2);
        take_observed();
        let budget = crate::QueryBudget::cancelled_by(Arc::default());
        let got = query_bag(crate::query_with_budget(&g, &q, &budget).unwrap());
        assert_eq!(take_observed().1, 3, "{body}");
        assert_eq!(got, expected);
        assert_eq!(check_cout_plan(&repeated, &q, false).len(), 4);
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn dp_large_star_preserves_the_ordered_key_intersection() {
    let mut ttl = String::from("@prefix : <urn:> . :s0 :rare true .\n");
    let subjects = 2 * PAR_THRESHOLD;
    for i in 0..subjects {
        let kind = if i % 2 == 0 { "even" } else { "odd" };
        ttl.push_str(&format!(":s{i} :kind :{kind} ; :value {i} .\n"));
        if i % 2 == 0 {
            ttl.push_str(&format!(":s{i} :rank {i} .\n"));
        }
        if i % 16 == 0 {
            ttl.push_str(&format!(":s{i} :active true .\n"));
        }
        // Include one member of each kind so the intersection drops rows.
        if i % 128 < 2 {
            ttl.push_str(&format!(":s{i} :member true .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let active = subjects.div_ceil(16);
    let members = subjects.div_ceil(128);
    // In the first two cases Cout intersects :rank with the sole key-only
    // range first. Neither functional arm is worth probing from that range.
    for (middle, rows) in [
        (":kind :odd", 0),
        (":active true", active),
        (":member true", members), // only :value is worth probing
        (":kind :odd ; :active true ; :kind :even", 0),
        (":rare ?a ; :kind :even", 1), // the smallest leaf also binds ?a
        (":rare ?a", 1),               // no key-only range
    ] {
        let q = format!("PREFIX : <urn:> SELECT * WHERE {{ ?s :rank ?r ; {middle} ; :value ?v }}");
        assert_eq!(check_cout_plan(&g, &q, false).len(), rows);
    }
    let deadline = crate::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    let capped = crate::QueryBudget {
        max_rows: Some(g.len()),
        ..deadline.clone()
    };
    // Cout joins the two key-only ranges first. Repricing can instead
    // pair :active with :value, which cannot merge in that order.
    let pso = BUILT.contains(&Perm::Pso);
    for (first, second, rows, probes, indexed) in [
        (":kind :odd", ":active true", 0, 0, false),
        (":kind :even", ":active true", active, 0, false),
        // :member can probe :value, but :kind :even still needs a parallel scan.
        (":kind :even", ":member true", members, 0, false),
        (":kind :even", ":rare true", 1, 0, false),
        // A singleton intersection can probe :value without repricing.
        (":rank 0", ":rare true", 1, 1, false),
        // A row carrying a payload keeps the scan. Without PSO the
        // first pair cannot merge and the indexed plan runs instead.
        (":rare ?a", ":rank 0", 1, usize::from(!pso), !pso),
        // A key-only leaf on the left cannot merge directly with :rank.
        (":rare true", ":rank ?r", 1, 2, true),
    ] {
        let q = format!("PREFIX : <urn:> SELECT * WHERE {{ ?s {first} ; {second} ; :value ?v }}");
        let run = |b| query_bag(crate::query_with_budget(&g, &q, b).unwrap());
        let expected = crate::with_ordinary_plans(|| run(&capped));
        assert_eq!(expected.len(), rows);
        let cout = DP_PLAN.take().expect("generic plan");
        for budget in [&deadline, &capped] {
            DP_JOINS.take();
            wcoj_tests::MERGED_SCANS.take();
            wcoj_tests::PROJECTED_SCANS.take();
            take_observed();
            assert_eq!(run(budget), expected);
            assert_eq!(take_observed().1, probes, "{q}");
            if indexed {
                assert_eq!(DP_JOINS.take(), (2, 0));
            } else {
                assert_eq!(DP_PLAN.take().as_ref(), Some(&cout));
                assert_eq!(DP_JOINS.take(), (0, 2));
                assert_eq!(wcoj_tests::MERGED_SCANS.take(), 1);
                assert_eq!(
                    wcoj_tests::PROJECTED_SCANS.take(),
                    usize::from(probes == 0 && pso)
                );
            }
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
fn check_ordered_pair(g: &Graph, body: &str, rows: usize, direct: bool, probes: usize) {
    let deadline = crate::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    let capped = crate::QueryBudget {
        max_rows: Some(g.len()),
        ..deadline.clone()
    };
    let q = format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}");
    let run = |b| query_bag(crate::query_with_budget(g, &q, b).unwrap());
    let expected = crate::with_ordinary_plans(|| run(&capped));
    assert_eq!(expected.len(), rows);
    for budget in [&deadline, &capped] {
        wcoj_tests::MERGED_SCANS.take();
        take_observed();
        assert_eq!(run(budget), expected);
        assert_eq!(
            wcoj_tests::MERGED_SCANS.take(),
            usize::from(direct),
            "{body}"
        );
        assert_eq!(take_observed().1, probes, "{body}");
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_merges_key_first_scans_only_when_both_ranges_are_needed() {
    let mut ttl =
        String::from("@prefix : <urn:> . :s0 :rare 1 . :root :want :extra, :more, 1, 2 .\n");
    for i in 0..128 {
        ttl.push_str(&format!(":s{i} :value :more, :extra .\n"));
        if i % 2 == 0 {
            ttl.push_str(&format!(":s{i} :key 1 . :other{i} :key 2 .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let pso = BUILT.contains(&Perm::Pso);
    // The indexed subtree joins a key list to an ordered payload. Cover
    // fanout, disjoint keys, equal range lengths and a lone point probe.
    for g in [g.fork(), g.into_compressed()] {
        for (pair, rows, direct, probes) in [
            ("?s :key 1 . ?s :value ?v", 128, pso, 0),
            ("?s :key 2 . ?s :value ?v", 0, pso, 0),
            ("?s :value :extra . ?s :key ?v", 64, pso, 0),
            ("?s :rare 1 . ?s :value ?v", 2, false, 1),
        ] {
            let body = format!(":root :want ?v . {pair}");
            check_ordered_pair(&g, &body, rows, direct, probes);
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_interruptible_chain_intersects_sparse_ordered_keys_before_probing() {
    let mut ttl = String::from(
        "@prefix : <urn:> . :a :region :north . :b :region :north . :c :region :north .
         :u0 :city :b ; :status :active .\n",
    );
    for i in 0..1024 {
        ttl.push_str(&format!(":u{i} :city :a .\n"));
    }
    for i in 0..8 {
        ttl.push_str(&format!(":other{i} :status :active, :idle .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    // Both status ranges are small enough to drive individual subject
    // lookups. Only raw PSO can skip the gap without decoding the city range.
    let pso = BUILT.contains(&Perm::Pso);
    for (g, direct) in [(g.fork(), pso), (g.into_compressed(), false)] {
        for (status, rows, probes) in [("idle", 0, 8), ("active", 2, 9)] {
            let body =
                format!("?city :region :north . ?user :city ?city . ?user :status :{status}");
            check_ordered_pair(&g, &body, rows, direct, if direct { 0 } else { probes });
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_preserves_independent_ordered_star_intersections() {
    let mut ttl =
        String::from("@prefix : <urn:> . :hit :isbn 1 ; :pages 2 ; :duration 3 ; :studio :X .\n");
    for i in 0..1200 {
        ttl.push_str(&format!(":book{i} :pages 2 .\n"));
        if i < 400 {
            ttl.push_str(&format!(":book{i} :isbn 1 .\n"));
        }
    }
    for i in 0..800 {
        ttl.push_str(&format!(":film{i} :duration 3 .\n"));
        if i < 20 {
            ttl.push_str(&format!(":film{i} :studio :X .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q =
        "PREFIX : <urn:> SELECT * WHERE { ?s :isbn ?i ; :pages ?p ; :duration ?d ; :studio :X }";
    let pso = BUILT.contains(&Perm::Pso);
    assert_eq!(check_cout_plan(&g, q, !pso).len(), 1);
    assert_eq!(wcoj_tests::MERGED_SCANS.take(), if pso { 2 } else { 0 });
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_interruptible_star_merges_disjoint_ordered_ranges_directly() {
    let mut ttl = String::from("@prefix : <urn:> . :hit :editor :e ; :title 1 ; :name 2 .\n");
    for pred in ["title", "name"] {
        for i in 0..1024 {
            ttl.push_str(&format!(":{pred}{i} :{pred} {i} .\n"));
        }
    }
    let (dict, ids) = Graph::parse_to_triples(&ttl, "trig").unwrap();
    let g = Graph::from_parts(dict, ids);
    // Reversing the pattern order breaks a cost tie. PSO can merge the
    // editor range with one broad range and probe the remaining one.
    let pso = BUILT.contains(&Perm::Pso);
    for (body, probes) in [
        ("?s :editor ?e ; :title ?t ; :name ?n", 0),
        (
            "?s :title ?t ; :name ?n ; :editor ?e",
            if pso { 1 } else { 2 },
        ),
    ] {
        check_ordered_pair(&g, body, 1, pso, probes);
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_interruptible_select_matches_generic_bags() {
    use crate::QueryBudget;
    use std::time::{Duration, Instant};

    let g = query_graph();
    let deadline = QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(60)),
        ..Default::default()
    };
    for g in [g.fork(), g.into_compressed()] {
        for (vars, body, rows, joins) in [
            ("*", "?k ex:seed ?v . ?k ex:payload ?x, ?y", 128, (2, 0)),
            (
                "*",
                "?k ex:payload ?x . ?other ex:payload ?x . ?k ex:seed ?v",
                64,
                (2, 0),
            ),
            // Each payload has one owner. Only the middle leaf can
            // repeat a join key, so hiding ?other still permits probes.
            (
                "?k ?x",
                "?k ex:payload ?x . ?other ex:payload ?x . ?k ex:seed 31",
                2,
                (2, 0),
            ),
            // Nonempty but disjoint ranges still need the joins. A missing
            // combination of known terms needs no plan under a deadline.
            (
                "*",
                "?k ex:payload 54 . ?k ex:seed 31 . ?k ex:payload ?y",
                0,
                (0, 2),
            ),
            (
                "*",
                "?k ex:payload ?x . ?k ex:seed 99 . ?k ex:payload ?y",
                0,
                (0, 0),
            ),
        ] {
            let q = format!("PREFIX ex: <http://ex/> SELECT {vars} WHERE {{ {body} }}");
            let run = |b: &QueryBudget, joins| {
                DP_JOINS.take();
                let bag = query_bag(crate::query_with_budget(&g, &q, b).unwrap());
                assert_eq!(DP_JOINS.take(), joins, "{body} {b:?}");
                assert_eq!(bag.len(), rows);
                bag
            };
            let capped = QueryBudget {
                max_rows: Some(65536),
                ..deadline.clone()
            };
            let expected = crate::with_ordinary_plans(|| run(&capped, (0, 2)));
            assert_eq!(run(&deadline, joins), expected);
            assert_eq!(run(&capped, joins), expected);
            assert_eq!(
                run(&QueryBudget::cancelled_by(Default::default()), joins),
                expected
            );
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn empty_range_check_is_confined_to_plain_joins_before_projection() {
    let g = Graph::load_str(
        "@prefix : <urn:> . :a :p :b . :b :q :c . :c :r :d .",
        "turtle",
    )
    .unwrap();
    let live = crate::QueryBudget::cancelled_by(Arc::default());
    let query = |s: &str| format!("PREFIX : <urn:> {s}");

    RANGE_CHECKED.take();
    for (pattern, hit) in [
        ("{ :a :p :b }", true),
        ("{ :a :p :c }", false),
        ("{ { :a :p :c } UNION { :b :q :c } }", true),
    ] {
        let q = query(&format!("ASK {pattern}"));
        assert_eq!(crate::ask_with_budget(&g, &q, &live).unwrap(), hit);
        assert!(!RANGE_CHECKED.take(), "{q}");
    }
    for (object, n) in [(":b", 1), (":c", 0)] {
        let q = query(&format!("SELECT ?s WHERE {{ ?s :p {object} }}"));
        assert_eq!(crate::query_with_budget(&g, &q, &live).unwrap().len(), n);
        assert_eq!(crate::count_with_budget(&g, &q, &live).unwrap(), n);
        assert!(!RANGE_CHECKED.take(), "{q}");
    }

    // The terms exist, but the last object never appears with this predicate.
    let extra = (0..128).map(|i| format!(" ?v{i}")).collect::<String>();
    let q = query(&format!(
        "SELECT ?s{extra} WHERE {{ ?s :p ?t . ?t :q ?u . ?u :r :a }}"
    ));
    let prepared = crate::PreparedQuery::parse(&q).unwrap();
    let spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, variables },
        ..
    } = prepared.query()
    else {
        panic!()
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        panic!()
    };
    let input = budget::with_budget(&live, || {
        eval_flat_select(&g, patterns, &[], BgpOutput::PlainSelect(variables), None)
    })
    .unwrap();
    assert!(RANGE_CHECKED.take());
    assert!(input.rows.is_empty() && input.vars.is_empty());
    let result = crate::query_prepared_with_budget(&g, &prepared, &live).unwrap();
    assert!(RANGE_CHECKED.take());
    assert_eq!(&result.vars, variables);
    assert!(result.is_empty());
}

/// A singleton input can disprove a required join, but a hit alone
/// says nothing about the remaining patterns or their multiplicities.
#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn dp_singleton_miss_matches_materialized_joins() {
    let g = Graph::load_str(
        "@prefix : <urn:> .
         :pick :hit :s ; :miss :t ; :both :s, :t .
         :edge :s :one ; :t :two .
         :s :single :t ; :tag :yes ; :value 1, 2 ; :more 3, 4, 5 .
         :t :tag :no ; :more 6 .
         :a :link :s . :b :link :s .",
        "turtle",
    )
    .unwrap();
    let live = crate::QueryBudget::cancelled_by(Arc::default());
    let capped = crate::QueryBudget {
        max_rows: Some(1024),
        ..Default::default()
    };
    let mut pending = g.fork();
    pending
        .apply_delta_nquads("<urn:new> <urn:other> <urn:x> .", "")
        .unwrap();
    for g in [g.fork(), pending, g.into_compressed()] {
        for (body, rows, miss) in [
            ("?s :more ?y ; :value ?x . :pick :miss ?s", 0, true),
            ("?x :link ?s . ?s :tag :no ; :more ?y", 0, true),
            (":pick :hit ?s . ?s :value ?x ; :more ?y", 6, false),
            ("?x :link ?s . ?s :tag :yes ; :more ?y", 6, false),
            (":edge ?s :two . ?s :value ?x ; :more ?y", 0, true),
            (":edge ?s :one . ?s :value ?x ; :more ?y", 6, false),
            (":pick :both ?s . ?s :value ?x ; :more ?y", 6, false),
            // A single row with two variables does not identify the key slot.
            ("?s :single ?o ; :value ?x ; :more ?y", 6, false),
            // The selected join succeeds but the last pattern rejects the key.
            (
                ":pick :miss ?s . ?s :tag ?x ; :more ?y . ?s :value ?z",
                0,
                false,
            ),
        ] {
            let q = format!("PREFIX : <urn:> SELECT ?s WHERE {{ {body} }}");
            DP_PLAN.take();
            let run = |b| crate::query_with_budget(&g, &q, b).unwrap();
            let expected = crate::with_ordinary_plans(|| run(&capped));
            assert_eq!(expected.rows.len(), rows, "{body}");
            assert!(DP_PLAN.take().is_some(), "{body}");
            let eligible = miss && g.has_raw_memory_indexes() && BUILT.contains(&Perm::Pso);
            for budget in [&live, &capped] {
                let actual = run(budget);
                assert_eq!(actual.vars, expected.vars);
                assert_eq!(actual.rows, expected.rows, "{body}");
                assert_eq!(DP_PLAN.take().is_none(), eligible, "{body}");
            }
        }
    }
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn dp_interrupt_before_first_scan_preserves_the_typed_cause() {
    use crate::{BudgetExceeded, PreparedQuery, QueryBudget, QueryFailure};
    use std::sync::{atomic::AtomicBool, Arc};

    let g = query_graph();
    let q = PreparedQuery::parse(
        "PREFIX ex: <http://ex/> SELECT ?k WHERE { ?k ex:seed ?v . ?k ex:payload ?x, ?y }",
    )
    .unwrap();
    let expired = QueryBudget {
        deadline: Some(std::time::Instant::now()),
        ..Default::default()
    };
    let cancelled = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
    for (budget, why) in [
        (expired, BudgetExceeded::Deadline),
        (cancelled, BudgetExceeded::Cancelled),
    ] {
        DP_JOINS.take();
        let err = crate::query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err();
        assert_eq!(err, QueryFailure::Budget(why));
        assert_eq!(
            DP_JOINS.take(),
            (0, 0),
            "stop before entering any join"
        );
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_plain_select_only_reaches_indexed_joins_at_the_root() {
    use crate::QueryBudget;
    let g = query_graph();
    let plain = "?k ex:seed ?rank . ?k ex:payload ?x . ?k ex:payload ?y";
    let run = |body: &str, b: &QueryBudget, rows, expected| {
        let q = format!("PREFIX ex: <http://ex/> SELECT {body}");
        DP_JOINS.take();
        let result = crate::query_with_budget(&g, &q, b).unwrap();
        assert_eq!(result.len(), rows, "{body}");
        assert_eq!(DP_JOINS.take(), expected, "{body} {b:?}");
    };
    let all = format!("?k WHERE {{ {plain} }}");
    let unlimited = QueryBudget::unlimited();
    // Count actual indexed and generic DP joins. A slice or a seed can
    // bypass DP entirely through the existing capped or SIP executor.
    run(&all, &unlimited, 128, (2, 0));
    crate::with_dp_planner_budget(1, || run(&all, &unlimited, 128, (0, 0)));
    for b in [
        QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        },
        QueryBudget {
            temporal_year_range: Some((1900, 2100)),
            ..Default::default()
        },
        QueryBudget {
            max_rows: Some(4096),
            ..Default::default()
        },
        QueryBudget {
            max_bytes: Some(65536),
            ..Default::default()
        },
    ] {
        run(&all, &b, 128, (0, 2));
        run(
            &format!("(STR(?x) AS ?id) WHERE {{ {plain} }}"),
            &b,
            128,
            (0, 2),
        );
    }
    run(&format!("{all} LIMIT 3"), &unlimited, 3, (0, 0));
    run(&format!("{all} OFFSET 1"), &unlimited, 127, (0, 2));
    run(
        &format!("?k WHERE {{ {{ SELECT {all} LIMIT 3 }} }}"),
        &unlimited,
        3,
        (0, 0),
    );
    run(
        &format!("?k WHERE {{ {plain} FILTER(?x >= 0) }}"),
        &unlimited,
        128,
        (0, 2),
    );
    run(
        &format!("?k WHERE {{ {{ {plain} FILTER(?x >= 0) }} FILTER(?rank >= 0) }}"),
        &unlimited,
        128,
        (0, 2),
    );
    run(
        "?k WHERE { { ?k ex:payload ?x FILTER(isIRI(?k)) } ?k ex:seed ?rank . ?k ex:payload ?y }",
        &unlimited,
        128,
        (0, 2),
    );
    run(
        "?k WHERE { ?k ex:seed ?rank . ?k ex:payload ?x . ?k ex:payload ?x }",
        &unlimited,
        64,
        (0, 2),
    );
    run(
        "?k WHERE { ?k ex:seed ?rank . ?k ex:payload ?x . ?k ex:payload ?k }",
        &unlimited,
        0,
        (0, 2),
    );
    run(
        &format!("?k WHERE {{ VALUES ?k {{ ex:k1 }} {{ {plain} }} }}"),
        &unlimited,
        4,
        (0, 0),
    );
    // Two ?y matches for each ?x in 0..64 and each smaller rank in 0..32.
    run(
        &format!("?k WHERE {{ {plain} . ?z ex:seed ?v FILTER(?x > ?v) }}"),
        &unlimited,
        3040,
        (0, 0),
    );
}

#[cfg(all(feature = "dp-planner", feature = "semijoin-bitmap"))]
#[test]
fn dp_prefilters_repeated_keys_and_skips_balanced_ordered_merges() {
    for extra in [false, true] {
        let mut ttl = String::from(
            "@prefix ex: <http://ex/> .
            ex:a ex:p 1 ; ex:q 2 ; ex:r 3 . ex:b ex:p 4 ; ex:q 5 ; ex:r 6 .",
        );
        if extra {
            ttl.push_str(" ex:a ex:p 7 ; ex:q 8 ; ex:r 9 .");
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = "PREFIX ex: <http://ex/> SELECT ?s WHERE { ?s ex:p ?x . ?s ex:q ?y . ?s ex:r ?z }";
        crate::semijoin::BUILDS.set(0);
        DP_JOINS.take();
        let mut got: Vec<_> = crate::query(&g, q)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| r[0].as_ref().unwrap().to_string())
            .collect();
        got.sort();
        let mut expected = vec!["<http://ex/a>"; if extra { 8 } else { 1 }];
        expected.push("<http://ex/b>");
        assert_eq!(got, expected);
        assert_eq!(DP_JOINS.take(), (2, 0));
        let ordered = BUILT.contains(&Perm::Pso);
        assert_eq!(
            crate::semijoin::BUILDS.take(),
            if ordered && !extra { 0 } else { 2 }
        );
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn bind_projection_matches_general_rows_and_declines_incompatible_runs() {
    use crate::QueryBudget;

    let g = query_graph();
    let vars = ["s", "p", "o"].map(|v| Variable::new(v).unwrap());
    let all = [None; 3];
    let payload = [None, Some(id(&g, "http://ex/payload")), None];
    let pso = BUILT.contains(&Perm::Pso);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    pool.install(|| {
        #[derive(Debug)]
        enum Case {
            Plain,
            Duplicate,
            ExtraColumn,
            Filtered,
        }
        use Case::*;
        for (pat, key, case, direct) in [
            (all, 0, Plain, true),
            (all, 1, Plain, pso),
            (all, 2, Plain, true),
            (payload, 2, Plain, true),
            (payload, 0, Plain, false),
            (all, 0, Duplicate, false),
            (all, 0, ExtraColumn, false),
            (all, 0, Filtered, false),
        ] {
            let positions = std::array::from_fn(|i| pat[i].is_none().then(|| vars[i].clone()));
            // Leave gaps between groups of matches, then pad with absent keys.
            let mut keys: Vec<_> = g.iter_ids().map(|t| t[key]).collect();
            keys.sort_unstable();
            keys.dedup();
            if key != 1 {
                keys.retain(|k| k % 3 != 0);
            }
            if matches!(case, Duplicate) {
                keys.push(keys[0]);
            }
            keys.extend((1..=PAR_THRESHOLD as Id).map(|i| Id::MAX - i));
            let run = |limits: &QueryBudget| {
                let mut header = vec![vars[key].clone()];
                if matches!(case, ExtraColumn) {
                    header.push(Variable::new("tag").unwrap());
                }
                let rows = keys
                    .iter()
                    .map(|&k| {
                        let mut row = Row::from_slice(&[k]);
                        if matches!(case, ExtraColumn) {
                            row.push(k);
                        }
                        row
                    })
                    .collect();
                let input = Bindings::unsorted(header, rows);
                let cmp = matches!(case, Filtered).then_some((2, ScanCmp::Num(NumCmp::Lt(21.0))));
                PROJECTED.set(false);
                budget::with_budget(limits, || {
                    bind_join(&g, input, &pat, &positions, 0, key, cmp).unwrap()
                })
            };
            let reference = run(&QueryBudget {
                max_rows: Some(1_000_000),
                ..Default::default()
            });
            assert!(!PROJECTED.get());
            assert!(!reference.rows.is_empty());
            // Even an untripped interrupt must keep the caller's polling loop.
            if direct {
                for limits in [
                    QueryBudget::cancelled_by(Arc::default()),
                    QueryBudget {
                        deadline: Some(
                            std::time::Instant::now() + std::time::Duration::from_secs(60),
                        ),
                        ..Default::default()
                    },
                ] {
                    let interruptible = run(&limits);
                    assert!(!PROJECTED.get(), "{limits:?}");
                    assert_eq!(interruptible.rows, reference.rows);
                }
            }
            let actual = run(&QueryBudget::unlimited());
            assert_eq!(
                PROJECTED.get(),
                direct,
                "key {key}, pattern {pat:?}, {case:?}"
            );
            assert_eq!(actual.vars, reference.vars);
            assert_eq!(actual.sorted_by, reference.sorted_by);
            assert_eq!(actual.rows, reference.rows);
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pending_bind_ranges_check_later_keys_before_widening() {
    let base = Graph::load_str(TTL, "turtle").unwrap();
    let age = id(&base, "http://ex/age");
    let key = Variable::new("k").unwrap();
    let vars = [Some(Variable::new("s").unwrap()), None, Some(key.clone())];
    let drivers = [NO_ID, 10, 20, 21, 30].map(|v| {
        let id = if v == NO_ID {
            NO_ID
        } else {
            base.id_of(&Literal::from(v).into()).unwrap()
        };
        Row::from_slice(&[id])
    });
    let eval = |g: &Graph| {
        let driver = Bindings::unsorted(vec![key.clone()], drivers.to_vec());
        bind_join(g, driver, &[None, Some(age), None], &vars, 0, 2, None)
            .unwrap()
            .rows
    };
    for (pending, fresh, changed) in pending_cases(
        &base,
        r#"<http://ex/n3> <http://ex/age> "20"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        r#"<http://ex/n1> <http://ex/age> "10"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    ) {
        let expected = eval(&fresh);
        take_observed();
        assert_eq!(eval(&pending), expected);
        assert_eq!(take_observed().1, if changed { drivers.len() } else { 2 });
    }
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(target_arch = "wasm32")
))]
#[test]
fn pending_singleton_uses_the_live_seed_and_exact_other_range() {
    let base = Graph::load_str(
        "@prefix : <urn:> . :pick :seed :s . :t :p :x, :y ; :q :x, :y, :z .",
        "turtle",
    )
    .unwrap();
    let live = crate::QueryBudget::cancelled_by(Arc::default());
    let q = "PREFIX : <urn:> SELECT ?s WHERE { :pick :seed ?s . ?s :p ?x ; :q ?y }";
    for (pending, fresh, related) in pending_cases(
        &base,
        "<urn:s> <urn:p> <urn:x> .",
        "<urn:t> <urn:p> <urn:y> .",
    ) {
        let expected = query_bag(crate::query(&fresh, q).unwrap());
        DP_PLAN.take();
        assert_eq!(
            query_bag(crate::query_with_budget(&pending, q, &live).unwrap()),
            expected
        );
        assert_eq!(
            DP_PLAN.take().is_none(),
            !related && base.store().has_perm(Perm::Pso)
        );
    }
    let mut moved = base.fork();
    moved
        .apply_delta_nquads(
            "<urn:pick> <urn:seed> <urn:t> .",
            "<urn:pick> <urn:seed> <urn:s> .",
        )
        .unwrap();
    assert_eq!(crate::query_with_budget(&moved, q, &live).unwrap().len(), 6);
}

#[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn pending_duplicate_invalidates_uniqueness_before_projection() {
    let base = Graph::load_str(
        "@prefix : <urn:> . :s :p 1, 2 ; :q :old ; :r 5 ; :t 6 .",
        "turtle",
    )
    .unwrap();
    let q = "PREFIX : <urn:> SELECT ?s WHERE { ?s :p ?p ; :q ?q ; :r ?r ; :t ?t }";
    let live = crate::QueryBudget::cancelled_by(Arc::default());
    for (pending, fresh, related) in pending_cases(
        &base,
        "<urn:s> <urn:q> <urn:new> .",
        "<urn:s> <urn:q> <urn:old> .",
    ) {
        let expected = crate::without_dp_planner(|| query_bag(crate::query(&fresh, q).unwrap()));
        DP_JOINS.take();
        DP_SPILLS.take();
        let actual = crate::query_with_budget(&pending, q, &live).unwrap();
        assert_eq!(query_bag(actual), expected);
        if !expected.is_empty() {
            let projected = related || !base.store().has_perm(Perm::Pso);
            assert_eq!(DP_JOINS.take(), if projected { (0, 3) } else { (3, 0) });
            assert_eq!(DP_SPILLS.take(), if projected { 0 } else { expected.len() });
        }
    }
}

#[cfg(all(not(feature = "yannakakis"), not(target_arch = "wasm32")))]
#[test]
fn pending_named_join_widens_only_unchanged_object_probes() {
    let mut data = String::from("@prefix : <urn:> . :root :seed :k0, :k1, :k2, :k3 .");
    for i in 0..512 {
        data.push_str(&format!(" :s{i} :p :k{i} ."));
    }
    let base = Graph::load_str(&data, "trig").unwrap();
    let name = Term::NamedNode(NamedNode::new("urn:g").unwrap());
    let body = ":root :seed ?k . ?s :p ?k";
    let q = format!("PREFIX : <urn:> SELECT ?s ?k WHERE {{ GRAPH :g {{ {body} }} }}");
    let reference = format!("PREFIX : <urn:> SELECT ?s ?k WHERE {{ {body} }}");
    for (pending, fresh, related) in pending_cases(
        &base,
        "<urn:added> <urn:p> <urn:k2> .",
        "<urn:s3> <urn:p> <urn:k3> .",
    ) {
        let expected = query_bag(crate::query(&fresh, &reference).unwrap());
        let mut dataset = Graph::new();
        dataset.add_named(name.clone(), pending).unwrap();
        assert!(dataset.named_graph(&name).unwrap().store().has_overlay());
        take_observed();
        let actual = crate::query(&dataset, &q).unwrap();
        assert_eq!(query_bag(actual), expected);
        assert_eq!(take_observed().1, if related { 4 } else { 2 });
    }
}
