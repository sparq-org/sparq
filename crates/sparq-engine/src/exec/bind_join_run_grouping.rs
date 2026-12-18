use super::*;
use oxrdf::NamedNode;
use sparq_core::store::{Perm, BUILT};
use std::sync::{atomic::AtomicBool, Arc};

// Thread-local observation keeps parallel tests independent and compiles out of
// production. Small reachability fixtures execute on the calling thread.
std::thread_local! {
    static OBSERVED: std::cell::RefCell<(usize, Vec<Perm>)> = const {
        std::cell::RefCell::new((0, Vec::new()))
    };
    static CANCEL_AT: std::cell::RefCell<Option<(std::ops::Range<usize>, Arc<AtomicBool>)>> =
        const { std::cell::RefCell::new(None) };
}

// Flip a real cancellation flag only if a poll occurs in the specified
// output range. This distinguishes mid-run polls from a final budget gate.
pub(super) fn observe_poll(rows: usize) {
    CANCEL_AT.with_borrow(|trigger| {
        if let Some((range, flag)) = trigger {
            if range.contains(&rows) {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
}

pub(super) fn cancel_at<T>(
    range: std::ops::Range<usize>,
    run: impl FnOnce(&crate::QueryBudget) -> T,
) -> T {
    let flag = Arc::default();
    CANCEL_AT.replace(Some((range, Arc::clone(&flag))));
    let result = run(&crate::QueryBudget::cancelled_by(flag));
    CANCEL_AT.take();
    result
}

pub(super) fn observe_sort() {
    OBSERVED.with_borrow_mut(|state| state.0 += 1);
}

pub(super) fn observe_scan(perm: Perm) {
    OBSERVED.with_borrow_mut(|state| state.1.push(perm));
}

fn take_observed() -> (usize, usize) {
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
        let join = || {
            let seed = Bindings::unsorted(vec![k.clone()], vec![row.clone(); drivers]);
            bind_join(&g, seed, &pat, &vals, 0, 0, None)
        };
        let err = cancel_at(1..1025, |b| budget::with_budget(b, join)).err();
        assert_eq!(err.as_deref(), Some("query budget exceeded (cancelled)"));
        assert_eq!(join().unwrap().rows.len(), drivers * matches);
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

fn check_join_budget(g: &Graph, query: &str, rows: usize, width: usize, cap: usize, scans: usize) {
    let bytes = rows * width * std::mem::size_of::<Id>();
    for query in [query, &format!("{query} LIMIT 1")] {
        let mut limit = crate::QueryBudget {
            max_rows: Some(rows),
            max_bytes: Some(bytes),
            ..crate::QueryBudget::unlimited()
        };
        assert_eq!(crate::query_with_budget(g, query, &limit).unwrap().len(), 1);
        for (max_rows, max_bytes, cause) in [
            (Some(cap), None, "max-rows"),
            (None, Some(cap * std::mem::size_of::<Id>()), "max-bytes"),
            (None, Some(bytes - 1), "max-bytes"),
        ] {
            limit.max_rows = max_rows;
            limit.max_bytes = max_bytes;
            take_observed();
            let err = crate::query_with_budget(g, query, &limit).unwrap_err();
            assert_eq!(err, format!("query budget exceeded ({cause})"));
            assert_eq!(take_observed().1, scans);
        }
    }
}

#[test]
fn sparql_join_budget_fails_instead_of_returning_a_partial_bag() {
    let g = query_graph();
    let limit = crate::QueryBudget {
        max_rows: Some(40),
        ..crate::QueryBudget::unlimited()
    };
    let seed_sorts = usize::from(!BUILT.contains(&Perm::Pso));
    for (query, sorts) in [(SORTED_QUERY, seed_sorts), (FILTER_QUERY, 1)] {
        take_observed();
        let err = crate::query_with_budget(&g, query, &limit).unwrap_err();
        assert_eq!(err, "query budget exceeded (max-rows)");
        assert_eq!(take_observed(), (sorts, 21));
        assert_eq!(
            crate::query(&g, query).unwrap().rows.len(),
            64,
            "budget state must not leak"
        );
    }

    // Two rows per probe. The poll after crossing 40 must stop the next probe.
    let compressed = g.into_compressed();
    take_observed();
    let err = crate::query_with_budget(&compressed, FILTER_QUERY, &limit).unwrap_err();
    assert_eq!(err, "query budget exceeded (max-rows)");
    assert_eq!(take_observed(), (1, 21));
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

            let rows = keys.iter().map(|&key| Row::from_slice(&[key])).collect();
            let result = Bindings::unsorted(vec![vars[pp].clone()], rows);
            take_observed();
            let mut out = bind_join(&g, result, &pat, &pos_vars, 0, pp, None).unwrap();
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
            want.sort_unstable();
            assert_eq!(out.rows, want, "key position {pp}, pattern {pat:?}");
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
    pub(super) static FORWARD_SEEKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ENDPOINT_SEEKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static OWNED_PROBE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

// Compare with the generic DP plan selected by a working-set limit.
// Each triple belongs to one leaf, so g.len() charges a full scan of
// every leaf (an upper bound for bind). Also count bound scans, emitted
// pairs, support lookups and rows traversed along remaining chains.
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
            let (tail, joins) = if deep {
                for j in 0..p {
                    writeln!(ttl, ":x{j} :r :missing .").unwrap();
                }
                for i in 0..400 {
                    writeln!(ttl, ":t{i} :t 1 .").unwrap();
                }
                ttl.push_str(":z :t :w .");
                (". ?z :t ?w", 3)
            } else {
                ("", 2)
            };
            let text = format!(
                "PREFIX : <urn:> SELECT ?s ?x ?z WHERE {{ ?s :p ?x ; :q ?y . {arm} :r ?z {tail} }}"
            );
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            for g in [g.fork(), g.into_compressed()] {
                let run = |budget: &crate::QueryBudget, expected| {
                    DP_JOINS.take();
                    DP_WORK.take();
                    take_observed();
                    let bag = query_bag(crate::query_with_budget(&g, &text, budget).unwrap());
                    assert_eq!(DP_JOINS.take(), expected);
                    (bag, g.len() + DP_WORK.take() + take_observed().1)
                };
                let generic = crate::QueryBudget {
                    max_rows: Some(1 << 20),
                    ..Default::default()
                };
                let (expected, base) = run(&generic, (0, joins));
                let (got, work) = run(
                    &crate::QueryBudget::cancelled_by(Arc::default()),
                    (joins, 0),
                );
                assert_eq!(
                    got, expected,
                    "{text}, {groups} groups, pad {pad}, round {round}"
                );
                assert!(
                    work <= 3 * base,
                    "{text}, {groups} groups, pad {pad}, round {round}: indexed {work}, generic {base}"
                );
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
    for i in 0..33 {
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
    let q = "PREFIX ex: <http://ex/> SELECT ?k WHERE { ?k ex:seed 31 . ?k ex:payload ?x, ?y }";
    take_observed();
    let err = cancel_at(1..2, |b| crate::query_with_budget(&g, q, b)).unwrap_err();
    assert_eq!(err, "query budget exceeded (cancelled)");
    assert_eq!(take_observed().1, 0);
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_dense_star_prunes_without_per_key_lookups() {
    // Both index sets track distinct objects. Keep each leaf below the
    // Yannakakis prepass threshold while the first product exceeds it.
    let q = "PREFIX : <urn:> SELECT ?s ?x WHERE { ?x :p ?s . ?y :q ?s . ?z :r ?s }";
    for sparse in [false, true] {
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for j in 0..4 {
            for i in 0..400 {
                ttl.push_str(&format!(":v{j} :p :s{i} ; :q :s{i} .\n"));
            }
        }
        // Higher fanout makes :r the last arm in both distributions.
        let subjects = if sparse { 720 } else { 400 };
        for j in 0..5 {
            for i in 360..360 + subjects {
                ttl.push_str(&format!(":v{j} :r :s{i} .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for (g, compressed) in [(g.fork(), false), (g.into_compressed(), true)] {
            let generic = crate::QueryBudget {
                max_rows: Some(10000),
                ..Default::default()
            };
            let expected = query_bag(crate::query_with_budget(&g, q, &generic).unwrap());
            assert_eq!(expected.len(), 40 * 4 * 4 * 5);
            DP_WORK.take();
            let budget = crate::QueryBudget::cancelled_by(Arc::default());
            let got = crate::query_with_budget(&g, q, &budget).unwrap();
            assert_eq!(query_bag(got), expected);
            // Only the sparse raw case favors individual seeks. Decoding a
            // block per key costs more than scanning either compressed arm.
            let seeks = if sparse && !compressed { 400 } else { 0 };
            assert_eq!(DP_WORK.take(), seeks + 40 * 4 * 4 + expected.len());
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_skewed_star_checks_other_arms_before_expansion() {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..1600 {
        ttl.push_str(&format!("ex:hot ex:p ex:x{i} ; ex:q ex:y{i} .\n"));
    }
    for i in 0..3200 {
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
        let got = cancel_at(6401..usize::MAX, |b| crate::query_with_budget(&g, q, b)).unwrap();
        assert_eq!(query_bag(got), expected);
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_skewed_chain_checks_each_driver_binding_before_expansion() {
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
            let got = cancel_at(1024..usize::MAX, |b| crate::query_with_budget(&g, q, b)).unwrap();
            assert_eq!(query_bag(got), expected);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_single_driver_checks_support_before_large_bind_expansion() {
    let q = "PREFIX : <urn:> SELECT ?s ?z WHERE {
        ?s :flag true . ?item :link ?s . ?z :other ?s
    }";
    for matches in [8, 2048] {
        let mut ttl = String::from("@prefix : <urn:> . :hot :flag true .\n");
        // Distinct objects make :link look cheaper than :other on both
        // index sets. Only the selected key has a wide :link range.
        for i in 0..512 {
            ttl.push_str(&format!(":a{i} :link :s{i} ; :other :cold .\n"));
        }
        for i in 0..matches {
            ttl.push_str(&format!(":b{i} :link :hot .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let mut deleted = g.fork();
        deleted
            .apply_delta_nquads("", "<urn:b0> <urn:link> <urn:hot> .")
            .unwrap();
        for (mut g, live) in [
            (g.fork(), matches),
            (g.into_compressed(), matches),
            (deleted, matches - 1),
        ] {
            for supported in [false, true] {
                if supported {
                    g.apply_delta_nquads("<urn:hit> <urn:other> <urn:hot> .", "")
                        .unwrap();
                }
                let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, q).unwrap()));
                assert_eq!(expected.len(), if supported { live } else { 0 });
                for budget in [
                    crate::QueryBudget::unlimited(),
                    crate::QueryBudget::cancelled_by(Arc::default()),
                ] {
                    OWNED_PROBE_ROWS.take();
                    DP_WORK.take();
                    DP_JOINS.take();
                    let got = crate::query_with_budget(&g, q, &budget).unwrap();
                    assert_eq!(query_bag(got), expected);
                    assert_eq!(DP_JOINS.take(), (2, 0));
                    if !supported {
                        // Small ranges decline pruning. A wide miss should
                        // cost one support lookup and emit no intermediate.
                        assert_eq!(DP_WORK.take(), if matches == 8 { live } else { 1 });
                        if matches > 8 {
                            assert_eq!(
                                OWNED_PROBE_ROWS.take(),
                                0,
                                "decoded or merged a rejected range"
                            );
                        } else if live < matches {
                            // A small intersecting deletion must reach the owned merge.
                            assert_eq!(OWNED_PROBE_ROWS.take(), live);
                        }
                    }
                }
            }
        }
    }
}

// A working-set limit selects the generic DP executor.
#[cfg(feature = "dp-planner")]
fn generic_dp_bag(g: &Graph, q: &str) -> Vec<String> {
    let budget = crate::QueryBudget {
        max_rows: Some(10_000),
        ..Default::default()
    };
    query_bag(crate::query_with_budget(g, q, &budget).unwrap())
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_distant_endpoints_keep_indexed_work_independent_of_catalogue_size() {
    for products in [800, 2400] {
        let mut ttl = String::from("@prefix : <urn:> . :big :name 'Big' .\n");
        // Store the repeated key in object position so compact indexes
        // have the same distinct counts for both store properties.
        for i in 0..100 {
            for j in 0..8 {
                ttl.push_str(&format!(":t{j} :tags :s{i} . :c{j} :contacts :s{i} .\n"));
            }
        }
        for i in 0..products {
            let brand = i / 40;
            if i % 40 == 0 {
                ttl.push_str(&format!(":b{brand} :label 'Brand{brand}' .\n"));
            }
            ttl.push_str(&format!(
                ":i{i} :brand :b{brand} . :s{} :stocks :i{i} .\n",
                i % 100
            ));
            if i % 2 == 0 {
                ttl.push_str(&format!(":big :stocks :i{i} .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        // The selected brand has a fixed set of items and stock entries.
        // Joining two store properties can expand a separate subtree, but
        // must not walk the stock of every store to find the brand.
        for (store, joins, rows, extra) in [
            ("?s :name 'Big'", 3, 20, 0),
            ("?t :tags ?s . ?c :contacts ?s", 4, 40 * 8 * 8, 100 * 8 * 8),
        ] {
            let q = format!(
                "PREFIX : <urn:> SELECT ?s ?item WHERE {{
                    {store} . ?s :stocks ?item . ?item :brand ?b . ?b :label 'Brand0'
                }}"
            );
            let expected = generic_dp_bag(&g, &q);
            assert_eq!(expected.len(), rows);
            DP_WORK.take();
            DP_JOINS.take();
            assert_eq!(query_bag(crate::query(&g, &q).unwrap()), expected);
            assert_eq!(DP_JOINS.take(), (joins, 0));
            let work = DP_WORK.take();
            assert!(
                work <= 40 + 60 + rows + extra,
                "{store}, {products} products, {work} rows"
            );
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_compressed_low_opposite_fanout_defers_non_key_lookups() {
    let q = "PREFIX : <urn:> SELECT ?s WHERE {
        ?s :offer ?o . ?s :tag ?t . ?o :price ?v
    }";
    // The tagged subjects have more offers than average. Their cumulative
    // product exceeds the allowance. Even a wide offer run only saves
    // two pairs per rejected offer. Sparse tags force a bind join.
    for (tagged, offers, others, extra_prices, binds) in [
        (320, 6, 480, 0, 0),
        (45, 72, 200, 0, 0),
        // Large relations would trigger the optional semijoin prepass.
        #[cfg(not(feature = "yannakakis"))]
        (45, 72, 200, 3000, 0),
        #[cfg(not(feature = "yannakakis"))]
        (70, 30, 3500, 0, 70),
        #[cfg(not(feature = "yannakakis"))]
        (35, 72, 1500, 0, 35),
    ] {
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
        let expected = generic_dp_bag(&g, q);
        assert_eq!(expected.len(), tagged * 2 * (offers - 1));
        for budget in [
            crate::QueryBudget::unlimited(),
            crate::QueryBudget::cancelled_by(Arc::default()),
        ] {
            DP_JOINS.take();
            DP_WORK.take();
            take_observed();
            let got = crate::query_with_budget(&g, q, &budget).unwrap();
            assert_eq!(query_bag(got), expected);
            assert_eq!(DP_JOINS.take(), (2, 0));
            assert_eq!(take_observed().1, binds);
            // With no selective leaf, Cout joins prices first. Extra prices
            // make scan pricing eligible while still testing a tag/offer scan.
            // Neither that scan nor a bind should seek per offer.
            let first = if binds == 0 && extra_prices == 0 {
                tagged * (offers - 1) + 2 * others
            } else {
                tagged * 2 * offers
            };
            assert_eq!(
                DP_WORK.take(),
                first + expected.len(),
                "{tagged}, {extra_prices}"
            );
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_selective_chain_avoids_expanding_the_wide_endpoint() {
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
        // Replacing the only key changes the seek. Restoring the old one
        // alongside it must preserve both rows without expanding the range.
        for (add, del, rows) in [("", "", 1), (new, old, 1), (old, "", 2)] {
            g.apply_delta_nquads(add, del).unwrap();
            for body in [
                "?s :name 'Big' . ?s :stocks ?item . ?item :sku 'sku0'",
                "?item :sku 'sku0' . ?s :stocks ?item . ?s :name 'Big'",
            ] {
                let q = format!("PREFIX : <urn:> SELECT ?s ?item WHERE {{ {body} }}");
                let expected = generic_dp_bag(&g, &q);
                assert_eq!(expected.len(), rows);
                for budget in [
                    crate::QueryBudget::unlimited(),
                    crate::QueryBudget::cancelled_by(Arc::default()),
                ] {
                    DP_WORK.take();
                    OWNED_PROBE_ROWS.take();
                    let got = crate::query_with_budget(&g, &q, &budget).unwrap();
                    assert_eq!(query_bag(got), expected);
                    assert!(DP_WORK.take() <= 4 * rows);
                    assert!(OWNED_PROBE_ROWS.take() <= 3 * rows);
                }
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_chain_seeks_distinct_keys_only_for_wide_ranges() {
    let q = "PREFIX : <urn:> SELECT ?s ?item WHERE {
        ?s :flag true . ?s :stocks ?item . ?item :tag ?tag
    }";
    for width in [8, 512] {
        let mut ttl = String::from(
            "@prefix : <urn:> . :small :flag true ; :stocks :i1, :i7 .
             :big :flag true . :i1 :tag 1, 2 . :i7 :tag 3 . :absent :tag 4 .\n",
        );
        for i in 0..width {
            ttl.push_str(&format!(
                ":big :stocks :i{i} . :a{i} :stocks :i{i} . :b{i} :stocks :i{i} .\n"
            ));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for mut g in [g.fork(), g.into_compressed()] {
            for updated in [false, true] {
                if updated {
                    g.apply_delta_nquads(
                        "<urn:big> <urn:stocks> <urn:absent> .",
                        "<urn:big> <urn:stocks> <urn:i7> .",
                    )
                    .unwrap();
                }
                let generic = crate::QueryBudget {
                    max_rows: Some(10000),
                    ..Default::default()
                };
                let expected = query_bag(crate::query_with_budget(&g, q, &generic).unwrap());
                assert_eq!(expected.len(), 6);
                DP_WORK.take();
                let got = crate::query(&g, q).unwrap();
                assert_eq!(query_bag(got), expected);
                // The narrow range declines extra seeks. A wide range emits
                // only the two supported items before the full tag join.
                let big = if width == 8 { 8 } else { 2 };
                assert_eq!(DP_WORK.take(), 2 + big + expected.len());
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_variable_predicate_seeks_each_endpoint_and_keeps_all_predicates() {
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
                check_chain_work(&g, &q, rows, 3, false);
            }
        }
    }
}

// The optional full-semijoin prepass takes over before DP on relations this large.
#[cfg(all(feature = "dp-planner", not(feature = "yannakakis")))]
#[test]
fn dp_large_endpoint_restricts_only_wide_ranges() {
    // Both drivers see the same leaf estimate. Only the wide bound range
    // justifies seeking the endpoint, including its missing and repeated keys.
    let mut ttl = String::from(
        "@prefix : <urn:> . :big :name 'Big' . :small :name 'Big' .
         :i4095 :tag 2, 3 . :absent :tag 1 .\n",
    );
    for i in 0..50_000 {
        ttl.push_str(&format!(":big :stocks :i{i} .\n"));
        if i < 5000 {
            ttl.push_str(&format!(":i{i} :tag 1 . :a{i} :stocks :i{i} .\n"));
        }
        if i < 8 {
            ttl.push_str(&format!(":small :stocks :i{i} .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX : <urn:> SELECT ?s ?item WHERE {
        ?s :name 'Big' . ?s :stocks ?item . ?item :tag ?tag }";
    // With tags as variables only PSO provides subject order. A fixed tag
    // gives this order on compact indexes too.
    check_chain_work(&g, q, 5010, 5001, BUILT.contains(&Perm::Pso));
    check_chain_work(&g, &q.replace("?tag", "1"), 5008, 5001, true);

    // Stop during the first output batch, before enumerating all keys.
    let err = cancel_at(1024..1033, |b| crate::query_with_budget(&g, q, b)).unwrap_err();
    assert_eq!(err, "query budget exceeded (cancelled)");
    assert!((1024..=1025).contains(&ENDPOINT_SEEKS.take()));
}

#[cfg(feature = "dp-planner")]
fn check_chain_work(g: &Graph, q: &str, rows: usize, seeks: usize, forward: bool) {
    let generic = crate::QueryBudget {
        max_rows: Some(100_000),
        ..Default::default()
    };
    DP_JOINS.take();
    let expected = query_bag(crate::query_with_budget(g, q, &generic).unwrap());
    assert_eq!(DP_JOINS.take(), (0, 2));
    assert_eq!(expected.len(), rows);
    for budget in [
        crate::QueryBudget::unlimited(),
        crate::QueryBudget::cancelled_by(Arc::default()),
    ] {
        DP_WORK.take();
        DP_JOINS.take();
        ENDPOINT_SEEKS.take();
        FORWARD_SEEKS.take();
        let got = crate::query_with_budget(g, q, &budget).unwrap();
        assert_eq!(query_bag(got), expected);
        assert_eq!(DP_JOINS.take(), (2, 0));
        let work = DP_WORK.take();
        assert!(work <= 2 * rows, "expanded {work} rows for {rows} answers");
        assert_eq!(ENDPOINT_SEEKS.take(), seeks);
        assert_eq!(FORWARD_SEEKS.take(), if forward { seeks } else { 0 });
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_compressed_probe_cost_changes_the_winning_split() {
    let mut ttl = String::from("@prefix : <urn:> . :g0 :active true . :g1 :active true .\n");
    for i in 0..2048 {
        ttl.push_str(&format!(":n{i} :in :g{} .\n", i / 64));
        if i % 256 == 0 {
            ttl.push_str(&format!(":n{i} :flag true .\n"));
        }
    }
    let q = "PREFIX : <urn:> SELECT ?n WHERE {
        ?g :active true . ?n :in ?g . ?n :flag true }";
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, q).unwrap()));
    assert_eq!(expected.len(), 1);
    // Raw indexes favor the eight flags and fewer intermediate rows.
    // Compressed indexes favor two group lookups despite their larger fan-out.
    for (g, intermediate) in [(g.fork(), 8), (g.into_compressed(), 128)] {
        DP_WORK.take();
        assert_eq!(query_bag(crate::query(&g, q).unwrap()), expected);
        assert_eq!(DP_WORK.take(), intermediate + expected.len());
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_compressed_star_scans_moderate_arms_but_probes_sparse_keys() {
    let mut ttl = String::from("@prefix : <urn:> . :s0 :rare true .\n");
    for i in 0..3072 {
        ttl.push_str(&format!(":s{i} :first {i} ; :last {i} .\n"));
        if i % 12 == 0 {
            ttl.push_str(&format!(":s{i} :common true .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let compressed = g.fork().into_compressed();
    for (anchor, rows) in [("common", 256), ("rare", 1)] {
        let q = format!(
            "PREFIX : <urn:> SELECT ?s ?x ?y WHERE {{
                ?s :{anchor} true ; :first ?x ; :last ?y }}"
        );
        let expected = crate::without_dp_planner(|| query_bag(crate::query(&g, &q).unwrap()));
        assert_eq!(expected.len(), rows);
        for (store, probes) in [(&g, 2 * rows), (&compressed, if rows == 1 { 2 } else { 0 })] {
            for budget in [
                crate::QueryBudget::unlimited(),
                crate::QueryBudget::cancelled_by(Arc::default()),
            ] {
                take_observed();
                DP_JOINS.take();
                let got = crate::query_with_budget(store, &q, &budget).unwrap();
                assert_eq!(query_bag(got), expected);
                assert_eq!(DP_JOINS.take(), (2, 0));
                assert_eq!(take_observed().1, probes);
            }
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_short_driver_checks_the_bound_probe_range() {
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
                // Only the unpruned large product exceeds all inputs. On the
                // chain two different ?x values in the same run must survive.
                DP_JOINS.take();
                let got =
                    cancel_at(4099..usize::MAX, |b| crate::query_with_budget(&g, &q, b)).unwrap();
                assert_eq!(query_bag(got), expected);
                assert_eq!(DP_JOINS.take(), (2, 0));
                if matches == 8 && arm == "?s" {
                    // A small product declines the extra probes. Its full
                    // intermediate is still visible to the budget poll.
                    let err =
                        cancel_at(129..130, |b| crate::query_with_budget(&g, &q, b)).unwrap_err();
                    assert_eq!(err, "query budget exceeded (cancelled)");
                }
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
    let capped = crate::QueryBudget {
        max_rows: Some(20000),
        ..Default::default()
    };
    for mut g in [g.fork(), g.into_compressed()] {
        for updated in [false, true] {
            if updated {
                g.apply_delta_nquads(
                    "<http://ex/b> <http://ex/r> <http://ex/v> .",
                    "<http://ex/a> <http://ex/r> <http://ex/v> .",
                )
                .unwrap();
            }
            let expected = query_bag(crate::query_with_budget(&g, q, &capped).unwrap());
            assert_eq!(expected.len(), 80 * 80);
            let got = cancel_at(6401..usize::MAX, |b| crate::query_with_budget(&g, q, b)).unwrap();
            assert_eq!(query_bag(got), expected);
        }
    }
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_prices_probes_even_when_they_produce_more_rows() {
    let mut ttl = String::from("@prefix ex: <http://ex/> . ex:g0 ex:active true .\n");
    for i in 0..256 {
        ttl.push_str(&format!("ex:g{} ex:contains ex:n{i} .\n", i / 16));
        if i % 32 == 0 {
            ttl.push_str(&format!("ex:n{i} ex:flag true .\n"));
        }
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX ex: <http://ex/> SELECT ?g ?n WHERE {
        ?n ex:flag true . ?g ex:contains ?n . ?g ex:active true }";
    take_observed();
    let got = query_bag(crate::query(&g, q).unwrap());
    // One group gives sixteen edges. Starting from the flags would
    // yield only eight edges, but would need eight separate keys.
    assert_eq!(take_observed().1, 1);
    assert_eq!(got.len(), 1);
    assert_eq!(
        got,
        crate::without_dp_planner(|| query_bag(crate::query(&g, q).unwrap()))
    );
}

#[cfg(feature = "dp-planner")]
#[test]
fn dp_drives_a_wide_star_from_the_selective_key() {
    let g = query_graph();
    for body in [
        "?k ex:seed 31 . ?k ex:payload ?x, ?y, ?z",
        "?k ex:payload ?x, ?y, ?z . ?k ex:seed 31",
    ] {
        let q = format!("PREFIX ex: <http://ex/> SELECT ?k ?x WHERE {{ {body} }}");
        take_observed();
        let got = query_bag(crate::query(&g, &q).unwrap());
        // Each payload leaf probes just one key, even as the bag doubles.
        assert_eq!(take_observed().1, 3, "{body}");
        assert_eq!(got.len(), 8);
        assert_eq!(
            got,
            crate::without_dp_planner(|| query_bag(crate::query(&g, &q).unwrap()))
        );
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
        for (body, rows) in [
            ("?k ex:seed ?v . ?k ex:payload ?x, ?y", 128),
            (
                "?k ex:payload ?x . ?other ex:payload ?x . ?k ex:seed ?v",
                64,
            ),
            ("?k ex:payload ?x . ?k ex:seed 99 . ?k ex:payload ?y", 0),
        ] {
            let q = format!("PREFIX ex: <http://ex/> SELECT ?k ?x WHERE {{ {body} }}");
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
            let expected = run(&capped, (0, 2));
            assert_eq!(run(&deadline, (2, 0)), expected);
            assert_eq!(
                run(&QueryBudget::cancelled_by(Default::default()), (2, 0)),
                expected
            );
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
