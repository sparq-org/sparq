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
    let result = Bindings { vars: vec![k.clone()], rows, sorted_by };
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

#[cfg(feature = "id-filter-fastpath")]
#[test]
fn excluded_iri_skips_bind_probes_only_in_unrestricted_groups() {
    let mut ttl = String::from(
        "@prefix ex: <http://ex/> . ex:d ex:p ex:hub, 7 . ex:kept ex:q 7 . ex:self ex:q ex:hub .",
    );
    for i in 0..64 {
        ttl.push_str(&format!("\nex:d{i} ex:p ex:a{i} ; ex:q ex:noise ."));
    }
    let group =
        |filter: &str| format!("{{ ?d ex:p ex:hub . ?d ex:p ?v . ?x ex:q ?v . FILTER({filter}) }}");
    let run = |g: &Graph, body: &str, slice: &str, expected_exclusions: usize| {
        let q = format!("PREFIX ex: <http://ex/> SELECT ?x WHERE {{ {body} }} {slice}");
        let plan = crate::explain(g, &q).unwrap();
        let exclusions = plan.matches("filter ?v != IRI id").count();
        assert_eq!(exclusions, expected_exclusions, "{plan}");
        assert!(plan.contains("post-join Filter"), "{plan}");
        take_observed();
        let mut rows: Vec<_> = crate::query(g, &q)
            .unwrap()
            .rows
            .iter()
            .map(|row| row[0].as_ref().unwrap().to_string())
            .collect();
        rows.sort();
        rows
    };
    for g in [
        Graph::load_str(&ttl, "turtle").unwrap(),
        Graph::load_str_compressed(&ttl, "turtle").unwrap(),
    ] {
        let arm = group("?v != ex:hub");
        // One lookup for the document, then only the integer drives a lookup.
        assert_eq!(run(&g, &arm, "", 2), ["<http://ex/kept>"]);
        assert_eq!(take_observed().1, 2);
        assert_eq!(
            run(&g, &group("?v != ex:hub || ?x = ex:self"), "", 0),
            ["<http://ex/kept>", "<http://ex/self>"]
        );

        // Count actual lookups even when the planner would prefer DP.
        // Conservative scans probe both the hub and the integer.
        let check = || {
            let wrapped = format!(
                "{{ SELECT DISTINCT ?x WHERE {{ {arm} BIND(?x AS ?y) FILTER(BOUND(?y)) }} }}
                 UNION {{ ?x ex:missing ?v }}"
            );
            // Exercise the conditional anti-join and the OPTIONAL that
            // algebra rewriting can replace with MINUS.
            for right in ["?z ex:missing ?w FILTER(sameTerm(?w, ?x))", "?x ex:missing ?z"] {
                let anti = format!("{arm} OPTIONAL {{ {right} }} FILTER(!BOUND(?z))");
                assert_eq!(run(&g, &anti, "", 0), ["<http://ex/kept>"]);
                assert_eq!(take_observed().1, 3);
            }
            // Leaving the first arm must restore the outer scope. Only
            // the unsliced UNION can exclude the hub in its second arm.
            let check_sibling = |first: &str| {
                let union = format!("{{ {first} }} UNION {arm}");
                let pair = ["<http://ex/kept>", "<http://ex/kept>"];
                assert_eq!(run(&g, &union, "", 2), pair);
                assert_eq!(take_observed().1, 3 + 2);
                assert_eq!(run(&g, &union, "LIMIT 2", 0), pair);
                assert_eq!(take_observed().1, 3 + 3);
            };
            check_sibling(&format!("SELECT ?x WHERE {arm} ORDER BY ?x LIMIT 1"));
            for left in [&arm, &wrapped] {
                assert_eq!(run(&g, left, "LIMIT 1", 0), ["<http://ex/kept>"]);
                assert_eq!(take_observed().1, 3);
                let ask = format!("PREFIX ex: <http://ex/> ASK {{ {left} }}");
                assert!(crate::ask(&g, &ask).unwrap());
                assert_eq!(take_observed().1, 3);
                let plan = crate::explain(&g, &ask).unwrap();
                assert!(!plan.contains("filter ?v != IRI id"), "{plan}");

                check_sibling(&format!("{left} OPTIONAL {{ ?x ex:missing ?z }}"));
            }
        };
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(check);
        #[cfg(not(feature = "dp-planner"))]
        check();
    }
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
    let result = Bindings { vars: vec![p, k.clone()], rows, sorted_by };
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
    static DP_JOINS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    #[cfg(feature = "id-filter-fastpath")]
    static MAX_BIND_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(feature = "id-filter-fastpath")]
    static MAX_JOIN_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

#[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
pub(super) fn observe_join_rows(rows: usize) {
    MAX_JOIN_ROWS.set(MAX_JOIN_ROWS.get().max(rows));
}

#[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
pub(super) fn observe_bind_rows(rows: usize) {
    MAX_BIND_ROWS.set(MAX_BIND_ROWS.get().max(rows));
    observe_join_rows(rows);
}

#[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
#[test]
fn repeated_key_stops_the_probe_before_expanding_the_run() {
    // Every document shares Ada. The first probe produces one row per
    // document, then every match for Ada would append another entire run.
    const N: usize = 64;
    let mut ttl = String::from("@prefix : <http://ex/> . :d0 :award :prize .\n");
    for i in 0..N {
        ttl.push_str(&format!(":d{i} :creator :hub, :ada .\n"));
    }
    for i in 0..20 * N {
        ttl.push_str(&format!(":u{i} :award :prize ; :creator :a{i} .\n"));
    }
    let query = "PREFIX : <http://ex/> SELECT ?d ?doc WHERE {
        ?d :creator :hub . ?d :creator ?person .
        ?doc :creator ?person . ?doc :award ?award . FILTER(?person != :hub)
    }";
    let doc = |i| Some(Term::from(NamedNode::new(format!("http://ex/d{i}")).unwrap()));
    let expected: FxHashSet<_> = (0..N).map(|i| vec![doc(i), doc(0)]).collect();
    for load in [Graph::load_str, Graph::load_str_compressed] {
        let g = load(&ttl, "turtle").unwrap();
        let run = || {
            let rows = crate::query(&g, query).unwrap().rows;
            assert_eq!(rows.len(), N);
            assert_eq!(rows.into_iter().collect::<FxHashSet<_>>(), expected);
        };
        MAX_BIND_ROWS.take();
        MAX_JOIN_ROWS.take();
        DP_JOINS.take();
        crate::with_dp_planner(run);
        assert_eq!(MAX_BIND_ROWS.take(), N, "stop before appending a second run");
        assert!(MAX_JOIN_ROWS.take() <= 20 * N + 2);
        assert_eq!(DP_JOINS.take(), (0, 3));

        // If DP cannot enumerate a plan, finish the unrestricted greedy
        // join with the same input, including the previously rejected run.
        crate::with_dp_planner_budget(1, run);
        assert_eq!(DP_JOINS.take(), (0, 0));
        assert_eq!(MAX_BIND_ROWS.take(), N * N);

        // Without the award pattern the full expansion is the answer.
        let final_probe = query.replace("?doc :award ?award .", "");
        let rows = crate::with_dp_planner(|| crate::query(&g, &final_probe).unwrap().rows);
        assert_eq!(rows.len(), N * N);
        assert_eq!(DP_JOINS.take(), (0, 0));
        assert_eq!(MAX_BIND_ROWS.take(), N * N);
    }
}

#[cfg(all(feature = "dp-planner", feature = "id-filter-fastpath"))]
#[test]
fn skewed_self_join_keeps_dp_after_the_anchor_expands() {
    // Only two creators on the large paper have names. The unrelated
    // papers hide its fanout from predicate-wide statistics.
    const N: usize = 128;
    let mut ttl = String::from(
        "@prefix : <http://ex/> .
         @prefix dc: <http://purl.org/dc/elements/1.1/> .
         @prefix foaf: <http://xmlns.com/foaf/0.1/> .
         :d dc:creator :hub . :hub a foaf:Person ; foaf:name 'Paul Erdoes' .
         :a0 foaf:name 'Ada' .\n",
    );
    for i in 0..N {
        ttl.push_str(&format!(":d dc:creator :a{i} .\n"));
    }
    for i in 0..12 {
        ttl.push_str(&format!(":other{i} foaf:name 'Other' .\n"));
    }
    let prefixes = "PREFIX : <http://ex/> PREFIX dc: <http://purl.org/dc/elements/1.1/>
        PREFIX foaf: <http://xmlns.com/foaf/0.1/>
        PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
    let arm = format!("{prefixes} SELECT ?name WHERE {{
        ?d dc:creator :hub . ?d dc:creator ?author . ?d2 dc:creator ?author .
        ?d2 dc:creator ?other . ?other foaf:name ?name . FILTER(?author != :hub)
    }}");
    let body = include_str!("../../tests/fixtures/q08-body.rq");
    let q08 = format!("{prefixes} SELECT DISTINCT ?name WHERE {{ {body} }}");
    let q12b = format!("{prefixes} ASK {{ {body} }}");
    // On this IRI-only fixture sameTerm is equivalent and always residual.
    let residual_ask = q12b.replace("?author != ?erdoes", "!sameTerm(?author, ?erdoes)");
    assert_ne!(q12b, residual_ask);
    fn check(query: &str, background_pairs: usize, run: impl FnOnce()) {
        MAX_BIND_ROWS.take();
        MAX_JOIN_ROWS.take();
        DP_JOINS.take();
        crate::with_dp_planner(run);
        // Compact indexes can pair the unrelated creators in the DP tree.
        // The tentative probes must still stop before that expansion.
        assert!(MAX_BIND_ROWS.take() <= 2 * N, "{query}");
        let peak = MAX_JOIN_ROWS.take();
        assert!(
            (2 * N..=2 * N + background_pairs).contains(&peak),
            "{query}, background_pairs={background_pairs}, peak={peak}"
        );
        assert!(DP_JOINS.take().1 >= 4, "{query} must use DP for the long arm");
    }
    let core_len = ttl.len();
    // In the last case the first two probes fit their estimates but
    // every copy of the same paper would expand against all its creators.
    for (anchors, papers, width) in [(1, 0, 1), (1, 3 * N, 1), (1, 12 * N, 1), (N / 2, 12 * N, 2)] {
        ttl.truncate(core_len);
        for i in 1..anchors {
            ttl.push_str(&format!(":anchor{i} dc:creator :hub .\n"));
        }
        let background_pairs = papers * width * width;
        for i in 0..papers * width {
            let paper = i / width;
            ttl.push_str(&format!(":paper{paper} dc:creator :u{i} . :u{i} foaf:name 'Other' .\n"));
        }
        for load in [Graph::load_str, Graph::load_str_compressed] {
            let g = load(&ttl, "turtle").unwrap();
            check("arm", background_pairs, || {
                let rows = crate::query(&g, &arm).unwrap().rows;
                assert_eq!(rows.len(), 2 * N);
                for name in ["Ada", "Paul Erdoes"] {
                    let cell = Some(Literal::from(name).into());
                    assert_eq!(rows.iter().filter(|r| r[0] == cell).count(), N);
                }
            });
            check("q08", background_pairs, || {
                assert_eq!(
                    crate::query(&g, &q08).unwrap().rows,
                    [vec![Some(Literal::from("Ada").into())]]
                );
            });
            // ASK must keep both arms on the original DP plan. The hub
            // rows survive until the residual FILTER.
            let ask_peak = |query: &str| {
                MAX_JOIN_ROWS.take();
                assert!(crate::with_dp_planner(|| crate::ask(&g, query).unwrap()));
                assert_eq!(MAX_BIND_ROWS.take(), 0);
                assert_eq!(DP_JOINS.take(), (0, 6));
                MAX_JOIN_ROWS.take()
            };
            assert_eq!(ask_peak(&q12b), ask_peak(&residual_ask));
        }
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
