use super::*;
use oxrdf::NamedNode;
use sparq_core::store::{Perm, BUILT};

// Thread-local observation keeps parallel tests independent and compiles out of
// production. Small reachability fixtures execute on the calling thread.
std::thread_local! {
    static OBSERVED: std::cell::RefCell<(usize, Vec<Perm>)> = const {
        std::cell::RefCell::new((0, Vec::new()))
    };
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
        for i in 0..96 {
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
    pub(super) static DP_PLANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
fn distinct_execution(graph: &Graph, q: &str, enabled: bool) -> (Vec<String>, usize, usize) {
    take_observed();
    DP_PLANS.take();
    let prev = distinct_pushdown::set_enabled(enabled);
    let result = crate::query(graph, q);
    distinct_pushdown::set_enabled(prev);
    (
        query_bag(result.unwrap()),
        take_observed().1,
        DP_PLANS.take(),
    )
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn distinct_hidden_restrictions_keep_the_ordinary_probe_count() {
    use std::fmt::Write;
    let mut data = String::from("@prefix : <urn:t:> . :west :selected true .");
    for i in 0..512 {
        writeln!(data, ":u{i} :id {i} .").unwrap();
        if i < 128 {
            let country = if i < 32 { "west" } else { "east" };
            writeln!(data, ":u{i} :country :{country} .").unwrap();
        }
        if (96..352).contains(&i) {
            writeln!(data, ":u{i} :age {i} .").unwrap();
        }
    }
    // Neither restriction alone warrants binding :id. Their intersection does.
    let raw = Graph::load_str(&data, "turtle").unwrap();
    let compressed = Graph::load_str_compressed(&data, "turtle").unwrap();
    for (graph, restriction) in [
        (&compressed, "?u :age ?age"),
        (&raw, "?u :age ?age"),
        // Skew can also shrink a single arm on a compressed store.
        (&compressed, "?country :selected true"),
    ] {
        for projection in ["?u ?id", "?id ?u"] {
            let q = format!(
                "PREFIX : <urn:t:> SELECT DISTINCT {projection} WHERE {{
                    ?u :country ?country . {restriction} . ?u :id ?id .
                }}"
            );
            let (expected, probes, _) = distinct_execution(graph, &q, false);
            assert_eq!(expected.len(), 32);
            assert_eq!(probes, 0);
            let (actual, observed, _) = distinct_execution(graph, &q, true);
            assert_eq!(actual, expected);
            assert_eq!(observed, probes, "{q}");
        }
    }
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn distinct_singleton_seed_does_not_drive_repeated_subject_probes() {
    use std::fmt::Write;
    for (n, matching) in [(100, 1), (100, 2), (100, 10), (1000, 100)] {
        let mut data = String::from("@prefix : <urn:t:> . :trial :paid false .");
        for i in 0..n {
            let plan = if i < matching { "trial" } else { "standard" };
            writeln!(data, ":u{i} :plan :{plan} ; :id {i} .").unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        for projection in ["?u ?id", "?id ?u"] {
            let q = format!(
                "PREFIX : <urn:t:> SELECT DISTINCT {projection} WHERE {{
                    ?u :plan ?plan . ?plan :paid false . ?u :id ?id .
                }}"
            );
            let (expected, probes, plans) = distinct_execution(&graph, &q, false);
            assert_eq!(expected.len(), matching);
            assert_eq!((probes, plans), (0, 1));
            let (actual, observed, planned) = distinct_execution(&graph, &q, true);
            assert_eq!(actual, expected);
            // One probe discovers the users. Only a single surviving
            // subject should drive another probe into :id.
            if matching == 1 {
                assert_eq!((observed, planned), (2, 0));
            } else {
                assert!(observed <= 1, "{observed} probes for {n} users");
                assert_eq!(planned, plans);
            }
        }
    }
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn distinct_fallback_plans_each_component_once() {
    let graph = query_graph();
    // A star declines on shape. The chain has only one restriction on
    // ?key and declines on the estimated probe into :payload.
    for (body, count) in [
        ("?key ex:seed 0 ; ex:payload 62", 2),
        ("?key ex:seed ?rank . ?other ex:seed ?rank", 64),
    ] {
        let q = format!(
            "PREFIX ex: <http://ex/> SELECT DISTINCT ?key ?v WHERE {{
                {body} . ?key ex:payload ?v .
            }}"
        );
        let (expected, _, plans) = distinct_execution(&graph, &q, false);
        assert_eq!(expected.len(), count);
        assert_eq!(plans, 1);
        let check = || {
            let (actual, _, observed) = distinct_execution(&graph, &q, true);
            assert_eq!(actual, expected);
            assert_eq!(observed, plans, "{q}");
        };
        check();
        crate::with_dp_planner_budget(1, check);
    }
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn compressed_distinct_pairs_keep_generic_dp_joins() {
    use crate::QueryBudget;
    use std::fmt::Write;
    let mut data = String::from("@prefix : <urn:t:> .");
    for i in 0..512 {
        let year = if i < 128 { 2020 } else { 2021 };
        let lang = if (96..384).contains(&i) { "en" } else { "fr" };
        if i < 32 {
            writeln!(data, ":p{i} :featured true .").unwrap();
        }
        writeln!(
            data,
            ":p{i} a :Article ; :year {year} ; :language :{lang} ; :reviewed true ; :contact :a{} .",
            i % 16
        )
        .unwrap();
    }
    for i in 0..128 {
        writeln!(data, ":a{i} :email :mail{i} .").unwrap();
    }
    let graph = Graph::load_str_compressed(&data, "turtle").unwrap();
    // Only the first query predicts a probe. In the second, the overlap
    // of year and language is small enough to trigger probes at runtime.
    for (constraints, joins) in [
        (":featured true", 2),
        (
            "a :Article ; :year 2020 ; :language :en ; :reviewed true",
            5,
        ),
    ] {
        let q = format!(
            "PREFIX : <urn:t:> SELECT DISTINCT ?a ?email WHERE {{
                ?p {constraints} ; :contact ?a . ?a :email ?email .
            }}"
        );
        let prev = distinct_pushdown::set_enabled(false);
        let expected = query_bag(crate::query(&graph, &q).unwrap());
        distinct_pushdown::set_enabled(prev);
        assert_eq!(expected.len(), 16);
        for budget in [
            QueryBudget::unlimited(),
            QueryBudget::cancelled_by(Default::default()),
        ] {
            DP_JOINS.take();
            take_observed();
            let result = crate::query_with_budget(&graph, &q, &budget).unwrap();
            assert_eq!(query_bag(result), expected);
            assert_eq!(take_observed().1, 0, "{q} {budget:?}");
            assert_eq!(DP_JOINS.take(), (0, joins), "{q} {budget:?}");
        }
    }
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn compressed_nested_optional_keeps_generic_dp_joins() {
    let graph = query_graph().into_compressed();
    let q = "PREFIX ex: <http://ex/> SELECT DISTINCT ?k WHERE {
        ?k ex:payload ?x .
        OPTIONAL {
            ?k ex:seed ?s ; ex:payload ?y, ?yy .
            OPTIONAL { ?other ex:seed ?y }
            FILTER(!BOUND(?other))
        }
        FILTER(!BOUND(?y))
    }";
    let (expected, probes, _) = distinct_execution(&graph, q, false);
    assert_eq!(expected.len(), 1024 - 16);
    assert_eq!(probes, 0);
    DP_JOINS.take();
    let (actual, observed, _) = distinct_execution(&graph, q, true);
    assert_eq!(actual, expected);
    assert_eq!(observed, probes);
    assert_eq!(DP_JOINS.take(), (0, 2));
}

#[cfg(all(feature = "dp-planner", feature = "value-join"))]
#[test]
fn budgeted_nested_optional_keeps_generic_dp_joins() {
    use crate::QueryBudget;
    let graph = query_graph();
    let q = "PREFIX ex: <http://ex/> SELECT DISTINCT ?k WHERE {
        ?k ex:seed ?rank ; ex:payload ?x, ?xx .
        OPTIONAL {
            ?k ex:seed ?s ; ex:payload ?y, ?yy .
            OPTIONAL { ?other ex:seed ?y ; ex:payload ?z, ?zz }
            FILTER(!BOUND(?z))
        }
        FILTER(!BOUND(?y))
    }";
    let prev = distinct_pushdown::set_enabled(false);
    let expected = query_bag(crate::query(&graph, q).unwrap());
    distinct_pushdown::set_enabled(prev);
    // Only the first half of the seeded keys have both payloads among the ranks.
    assert_eq!(expected.len(), 16);
    let check = |budget: QueryBudget, joins| {
        DP_JOINS.take();
        let result = crate::query_with_budget(&graph, q, &budget).unwrap();
        assert_eq!(query_bag(result), expected);
        assert_eq!(DP_JOINS.take(), joins, "{budget:?}");
    };
    // Each arm executes two joins. Observe the plan while the budget is still live.
    check(QueryBudget::unlimited(), (6, 0));
    check(QueryBudget::cancelled_by(Default::default()), (0, 6));
    #[cfg(not(target_arch = "wasm32"))]
    check(
        QueryBudget {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            ..QueryBudget::unlimited()
        },
        (0, 6),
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
