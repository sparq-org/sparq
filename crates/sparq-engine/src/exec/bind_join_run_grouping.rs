use super::*;
use oxrdf::NamedNode;
use sparq_core::store::{Perm, BUILT};

// Thread-local observation keeps parallel tests independent and compiles out of
// production. Small reachability fixtures execute on the calling thread.
std::thread_local! {
    pub(super) static NDV_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static GOO_PICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OBSERVED: std::cell::RefCell<(usize, Vec<Perm>)> = const {
        std::cell::RefCell::new((0, Vec::new()))
    };
}

#[test]
fn two_scan_queries_need_no_distinct_value_estimates() {
    let g = Graph::load_str(
        "PREFIX : <urn:> :a :follows :b, :c . :b :city :x . :c :city :x . :d :city :y .",
        "turtle",
    )
    .unwrap();
    NDV_LOOKUPS.take();
    let q = "PREFIX : <urn:> SELECT DISTINCT ?city WHERE { :a :follows/:city ?city } ORDER BY ?city";
    let json = crate::query_json(&g, q).unwrap();
    let results: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        results["results"]["bindings"],
        serde_json::json!([{"city": {"type": "uri", "value": "urn:x"}}])
    );
    assert_eq!(NDV_LOOKUPS.take(), 0);

    // Reverse the patterns so the smaller scan is the second one.
    let q = "PREFIX : <urn:> SELECT ?s ?city WHERE { ?mid :city ?city . ?s :follows ?mid }";
    let result = crate::query(&g, q).unwrap();
    assert_eq!(result.len(), 2);
    for row in result.rows {
        assert_eq!(row[0].as_ref().unwrap().to_string(), "<urn:a>");
        assert_eq!(row[1].as_ref().unwrap().to_string(), "<urn:x>");
    }
    assert_eq!(NDV_LOOKUPS.take(), 0);
}

#[test]
fn selective_rank_declines_without_replaying_the_ordinary_order() {
    let mut ttl = String::from("PREFIX : <urn:> :q0 :rank 1 .\n");
    for i in 0..10 {
        ttl.push_str(&format!(
            ":p{i} :key :K ; :tag :g . :q{i} :key :L ; :tag :g . :z{i} :rank 2 .\n"
        ));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX : <urn:> SELECT ?p ?q WHERE {
        ?p :key ?k ; :tag ?tag . ?q :tag ?tag ; :rank ?rank . VALUES ?k { :K }
    }";
    let prev = sip::set_enabled(false);
    GOO_PICKS.take();
    let ordinary = crate::query(&g, q).unwrap();
    let baseline = GOO_PICKS.take();
    sip::set_enabled(prev);
    sip::reset_stats();
    let actual = crate::query(&g, q).unwrap();
    assert_eq!(ordinary.len(), 10);
    assert_eq!(query_bag(actual), query_bag(ordinary));
    assert!(!sip::stats().0);
    // At most one dry run of the four scans. The ordinary plan starts
    // with :rank and the seeded plan with :key, so their prefixes differ.
    assert!(GOO_PICKS.take() <= baseline + 3);
}

#[test]
fn capped_partial_keys_check_rank_before_crossing_tags() {
    for n in [8, 32, 128] {
        let mut ttl = String::from("PREFIX : <urn:> :q0 :rank 2 . :z :rank 1 .\n");
        for i in 0..n {
            ttl.push_str(&format!(
                ":p{i} :key :K ; :tag :g . :q{i} :key :L ; :tag :g . :z{i} :rank 1 .\n"
            ));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let body = "{ ?p :key ?k ; :tag ?tag . ?q :tag ?tag ; :rank ?rank .
                      VALUES (?rank ?k) { (1 :K) (2 UNDEF) } }";
        // Only the wildcard row can match. Checking the common column alone
        // lets the first group probe :rank for every pair of tagged subjects.
        take_observed();
        assert!(crate::ask(&g, &format!("PREFIX : <urn:> ASK {body}")).unwrap());
        let ask_probes = take_observed().1;
        let q = format!("PREFIX : <urn:> SELECT ?p ?q WHERE {body} LIMIT 1");
        let rows = crate::query(&g, &q).unwrap().rows;
        let limit_probes = take_observed().1;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1].as_ref().unwrap().to_string(), "<urn:q0>");
        for probes in [ask_probes, limit_probes] {
            assert!(probes <= 4 * n, "{probes} child scans for {n} pairs");
        }
    }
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

#[test]
fn capped_course_lookup_skips_incomplete_subjects_before_expansion() {
    let mut ttl = String::from("PREFIX : <urn:> :s :takes :empty, :full . :full :exam 1, 2, 3 .\n");
    for i in 0..32 {
        ttl.push_str(&format!(
            ":empty :student :s{i} ; :lesson :l{i} . :c{i} :student :s{i} ; :lesson :l{i} .\n"
        ));
    }
    ttl.push_str(":full :student :a ; :lesson :b .");
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    // Exhaust the lookup even if the complete subject is visited first.
    let q = "PREFIX : <urn:> SELECT ?c ?e WHERE {
        VALUES ?s { :s } ?s :takes ?c . ?c :student ?st ; :lesson ?l ; :exam ?e .
    } LIMIT 4";
    take_observed();
    sip::reset_stats();
    let rows = crate::query(&graph, q).unwrap().rows;
    let probes = take_observed().1;
    assert_eq!(sip::stats(), (true, 3, 1));
    assert!(rows.iter().all(|row| row[0].as_ref().unwrap().to_string() == "<urn:full>"));
    assert_eq!(rows.iter().map(|row| &row[1]).collect::<FxHashSet<_>>().len(), 3);
    // Only the complete subject needs child scans, even if exams come first.
    assert!(probes <= 7, "{probes} child scans");
}

#[test]
fn values_seed_drives_index_probes_through_a_star() {
    let mut ttl = String::from("@prefix ex: <http://ex/> .\n");
    for i in 0..40 {
        ttl.push_str(&format!("ex:n{i} ex:city ex:c{i} ; ex:age {i} ; ex:name \"n{i}\" .\n"));
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX ex: <http://ex/> SELECT ?s ?age ?name WHERE {
        ?s ex:city ?city ; ex:age ?age ; ex:name ?name .
        VALUES ?city { ex:c1 ex:c2 ex:c2 }
    }";
    take_observed();
    let rows = crate::query(&graph, query).unwrap();
    assert_eq!(rows.len(), 3);
    // One matching subject per distinct city. Both remaining predicates
    // should be probed for that subject, even with the DP planner enabled.
    assert_eq!(take_observed().1, 4);
}

fn independent_links(n: usize) -> String {
    let mut ttl = String::from("PREFIX : <urn:>\n");
    for i in 0..n + 2 {
        if i < n {
            ttl.push_str(&format!(":s :member :m{i} ; :tag :t{i} ; :author :a{i} .\n"));
        }
        if i < 3 {
            ttl.push_str(&format!(":s2 :member :m{i} ; :tag :t{i} ; :author :a{i} .\n"));
        }
        if i <= n {
            ttl.push_str(&format!(":s :link :l{i} .\n"));
        }
        ttl.push_str(&format!(":other{i} a :Target .\n"));
    }
    ttl
}

#[test]
fn capped_values_probe_a_missing_component_once_per_key() {
    let n = 8;
    let mut ttl = independent_links(n);
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let body = "{ ?s :member ?m ; :tag ?t ; :author ?a ; :link ?l .
                  ?l a :Target . VALUES ?s { :s } }";
    let probes = [("ASK", ""), ("SELECT * WHERE", "LIMIT 1")].map(|(form, tail)| {
        let q = format!("PREFIX : <urn:> {form} {body} {tail}");
        take_observed();
        assert!(crate::query(&g, &q).unwrap().is_empty());
        take_observed().1
    });
    // After the first scan, open the two other properties and the links
    // once each. Each link needs just one unsuccessful type probe.
    assert_eq!(probes, [3 + (n + 1); 2]);

    // A successful component must still combine with later prefix rows.
    ttl.push_str(":l0 a :Target .");
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = format!("PREFIX : <urn:> SELECT ?l WHERE {body} LIMIT 2");
    let rows = crate::query(&g, &q).unwrap().rows;
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|r| r[0].as_ref().unwrap().to_string() == "<urn:l0>"));
}

#[test]
fn capped_values_probe_a_matching_component_once_per_key() {
    for n in [8, 32, 128] {
        let ttl = independent_links(n) + ":l0 a :Target .";
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        // Exhaust the product. Each tag must see the same one matching link.
        let q = format!(
            "PREFIX : <urn:> SELECT ?t ?l WHERE {{
                ?s :tag ?t ; :link ?l . ?l a :Target . VALUES ?s {{ :s }}
            }} LIMIT {}",
            n + 1
        );
        take_observed();
        let rows = crate::query(&g, &q).unwrap().rows;
        let probes = take_observed().1;
        assert_eq!(rows.len(), n);
        assert!(rows
            .iter()
            .all(|r| r[1].as_ref().unwrap().to_string() == "<urn:l0>"));
        assert_eq!(rows.iter().map(|r| &r[0]).collect::<FxHashSet<_>>().len(), n);
        // One link scan and one type probe per link, independent of tag count.
        assert_eq!(probes, n + 2);
    }
}

#[test]
fn capped_values_replay_only_the_current_groups_suffixes() {
    let ttl = independent_links(4) + ":l0 a :Target . :l1 a :Target . :s2 :link :l0 .";
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = "PREFIX : <urn:> SELECT ?s ?t ?a ?l ?note WHERE {
        ?s :tag ?t ; :author ?a ; :link ?l . ?l a :Target .
        VALUES (?s ?t ?note) { (:s2 UNDEF :m1) (:s UNDEF :m0) (:s :t2 :m2)
                                (:s UNDEF :m1) (:s UNDEF :m0) }
    }";
    let prev = sip::set_enabled(false);
    let expected = crate::query(&g, q).unwrap().rows;
    sip::set_enabled(prev);
    assert_eq!(expected.len(), 9 + 3 * 32 + 8);
    let budget = crate::QueryBudget {
        max_rows: Some(expected.len()),
        max_bytes: Some(expected.len() * 5 * budget::BYTES_PER_ID),
        ..crate::QueryBudget::unlimited()
    };
    take_observed();
    let full = format!("{q} LIMIT {}", expected.len() + 1);
    let rows = crate::query_with_budget(&g, &full, &budget).unwrap().rows;
    // The three distinct restrictions each open the remaining components
    // once and check each of their links once, even for duplicate members.
    assert_eq!(take_observed().1, 3 + 7 + 7);
    let bag = |rows: Vec<_>| {
        let mut counts = FxHashMap::default();
        for row in rows {
            *counts.entry(row).or_insert(0usize) += 1;
        }
        counts
    };
    assert_eq!(bag(rows), bag(expected));
    // Cut through the second key's product. Replayed rows count against
    // both the requested cap and the working budget.
    let limited = format!("{q} LIMIT 50");
    assert_eq!(crate::query_with_budget(&g, &limited, &budget).unwrap().len(), 50);
    let tight = crate::QueryBudget {
        max_rows: Some(49),
        ..budget
    };
    assert_eq!(
        crate::query_with_budget(&g, &limited, &tight).unwrap_err(),
        "query budget exceeded (max-rows)"
    );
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
