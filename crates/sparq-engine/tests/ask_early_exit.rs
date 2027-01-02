//! ASK first-solution early termination through joins / unions / optionals
//! (sq-7d3dj.30.8).
//!
//! INVARIANT UNDER TEST: `ask()` returns the identical boolean the unoptimized
//! path computes — for every query, ASK == non-emptiness of its SELECT twin
//! (the twin has no LIMIT, so it never takes a capped path and is the oracle).
//!
//! REVERT-WITNESSES (each fails if the early exit is broken or removed):
//!
//! * `ask_join_early_exit_fires_under_budget` — an ASK over a FILTERed join whose
//!   FULL materialisation exceeds a row budget must still answer `true`, because
//!   the capped block-driven chain stops at the first solution long before the
//!   budget trips. The SELECT twin under the same budget errors — asserted in
//!   the same test — so the witness is non-vacuous: remove the capped join path
//!   and the ASK errors exactly like the twin (RED — verified by mutation:
//!   compiling `eval_bgp_binary_capped` out turns exactly these witnesses red).
//!   The witness bodies carry a residual FILTER deliberately: a FILTER-FREE
//!   star of this shape under ASK is answered exactly by the `try_count` index
//!   pushdown (never reaching `try_capped`), so a filter-free body would witness
//!   the count path, not the capped chain — and the SP2Bench q12a evidence shape
//!   is a FILTERed join anyway.
//! * `ask_union_skips_expensive_right_branch` / `ask_optional_caps_expensive_left`
//!   — the same budget construction through the capped UNION arm (left branch
//!   satisfies the cap, so the over-budget right branch is never evaluated) and
//!   the capped OPTIONAL arm (over-budget left side, capped at the first block).
//! * `ask_late_filter_never_fires_on_partial_solutions` — the first seed block's
//!   candidate rows are all eliminated by a residual (non-sargable) FILTER; the
//!   only passing row lives beyond the first block. Early exit on a PARTIAL
//!   (pre-FILTER) solution would return a wrong boolean in the false-case twin
//!   test; stopping the seed sweep after an empty first block would return a
//!   wrong `false` here.
//! * `ask_distinct_under_offset_is_not_stripped` — `DISTINCT` below an `OFFSET`
//!   changes the visible COUNT, so `ask_simplify` must NOT strip it there:
//!   2 distinct values under `OFFSET 2` is empty (ASK false); the stripped plan
//!   would see 3 rows and answer `true` (RED).
//! * aggregation / HAVING — `Group` is never stripped or capped: a COUNT over an
//!   EMPTY pattern still yields one solution (ASK true), and HAVING can remove
//!   it (ASK false).
//!
//! Plus a q12a-shaped acceptance test (the SP2Bench evidence shape: ASK form of
//! q05a — two components bridged by a name-equality FILTER) against the
//! SELECT-nonemptiness oracle, and a LIMIT-path contract check (the capped rows
//! are a subset of the full result; a LIMIT past the result size returns the
//! complete multiset).

use spargebra::SparqlParser;
use sparq_core::Graph;
use sparq_engine::{
    ask, ask_with_budget, query, query_prepared_with_budget_detailed, query_with_budget, sip_testing,
    BudgetExceeded, EvaluationCapacity, PreparedQuery, QueryBudget, QueryFailure,
};

const PFX: &str = "PREFIX : <http://ex/>\nPREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n";

fn load(ttl: &str) -> Graph {
    Graph::load_str(&format!("@prefix : <http://ex/> .\n@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n{ttl}"), "turtle")
        .expect("test graph")
}

/// Oracle assertion: ASK over `body` must equal non-emptiness of the SELECT twin
/// (which has no LIMIT and therefore never takes a capped path).
fn assert_ask_matches_select(g: &Graph, body: &str, expected: bool) {
    let a = ask(g, &format!("{PFX}ASK {{ {body} }}")).expect("ask");
    let s = query(g, &format!("{PFX}SELECT * WHERE {{ {body} }}")).expect("select twin");
    assert_eq!(a, !s.rows.is_empty(), "ASK != SELECT-nonemptiness for: {body}");
    assert_eq!(a, expected, "unexpected boolean for: {body}");
}

// ---- joins ---------------------------------------------------------------------

#[test]
fn ask_through_joins_true_and_false() {
    let g = load(":a :p :x . :x :q :y . :b :p :z .");
    // Two-hop join with a solution.
    assert_ask_matches_select(&g, "?s :p ?m . ?m :q ?o", true);
    // Join-compatible patterns exist but never join (:z has no :q edge beyond... it has none).
    assert_ask_matches_select(&g, "?s :p ?m . ?m :r ?o", false);
    // Three patterns, star shape.
    assert_ask_matches_select(&g, "?s :p ?m . ?m :q ?o . ?s :p :z", false);
    assert_ask_matches_select(&g, "?s :p ?m . ?m :q ?o . ?b :p :z", true);
}

/// The budget witness graph: 3000 subjects, `?s :p ?x . ?s :q ?y` joins to
/// 3000 × 2 × 2 = 12 000 rows, and ~10 subjects also carry a `:name`.
fn budget_witness_graph() -> Graph {
    let mut ttl = String::new();
    for i in 0..3000 {
        ttl.push_str(&format!(":s{i} :p :a{i}, :b{i} ; :q :c{i}, :d{i} .\n"));
        if i % 300 == 0 {
            ttl.push_str(&format!(":s{i} :name \"n{i}\" .\n"));
        }
    }
    load(&ttl)
}

/// The 12 000-row full join exceeds this; every capped block stays comfortably
/// below it (first block 1024 seed rows -> 2048 joined rows).
fn witness_budget() -> QueryBudget {
    QueryBudget { max_rows: Some(9_500), ..Default::default() }
}

/// The over-budget FILTERed join body. The residual `FILTER(?x != ?y)` passes
/// every row (`:aN`/`:bN` vs `:cN`/`:dN` never collide) but forces the capped
/// chain: a filter-free BGP is answered exactly by the `try_count` index pushdown
/// and would never reach `try_capped` (verified by mutation).
const EXPENSIVE_JOIN: &str = "?s :p ?x . ?s :q ?y . FILTER(?x != ?y)";

/// Asserts the witness pair: the SELECT twin of `body` trips the row budget
/// (non-vacuity — the full materialisation genuinely exceeds it), while the ASK
/// under the same budget early-exits and answers `expected` without erroring.
/// The twin runs the ordinary plan, because another one can start from the keys
/// of a small operand and need far fewer rows.
fn assert_budget_witness(g: &Graph, budget: &QueryBudget, body: &str, expected: bool) {
    let twin = format!("{PFX}SELECT * WHERE {{ {body} }}");
    let twin = sparq_engine::with_ordinary_plans(|| query_with_budget(g, &twin, budget));
    assert!(
        twin.as_ref().is_err_and(|e| e.contains("budget")),
        "the SELECT twin must trip the row budget (got {:?} rows / err) for: {body}",
        twin.as_ref().map(|r| r.rows.len())
    );
    let a = ask_with_budget(g, &format!("{PFX}ASK {{ {body} }}"), budget);
    assert_eq!(a, Ok(expected), "ASK must early-exit instead of materialising: {body}");
    // And the boolean is right (unlimited oracle).
    assert_ask_matches_select(g, body, expected);
}

/// THE core revert-witness: the full FILTERed join materialises 12 000 rows, the
/// budget allows 9 500 — the SELECT twin trips the budget, the ASK must not,
/// because the capped chain answers from the first ~1024-row seed block.
#[test]
fn ask_join_early_exit_fires_under_budget() {
    let g = budget_witness_graph();
    assert_budget_witness(&g, &witness_budget(), EXPENSIVE_JOIN, true);
}

fn assert_capped_scan_result(
    g: &Graph,
    budget: &QueryBudget,
    body: &str,
    projection: &str,
    expected: &[Option<oxrdf::Term>],
) {
    assert_budget_witness(g, budget, body, true);
    let select = format!("{PFX}SELECT {projection} {{ {body} }} LIMIT 1");
    let limited = query_with_budget(g, &select, budget).unwrap();
    assert_eq!(limited.rows, [expected], "{select}");
}

fn assert_capped_scan_join(right: &str, projection: &str, expected: &[Option<oxrdf::Term>]) {
    let g = load(":a :p :c . :b :p :c . :c :q 2 .");
    let body = format!("?x :p ?y {right}");
    for strict_numeric_capacity in [false, true] {
        let budget = QueryBudget {
            max_rows: Some(1),
            strict_numeric_capacity,
            ..Default::default()
        };
        assert_capped_scan_result(&g, &budget, &body, projection, expected);
    }
}

#[test]
fn capped_scan_joins_values_with_strict_capacity() {
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    assert_capped_scan_join("VALUES ?x { :a }", "?x", &[Some(a.into())]);
}

#[test]
fn capped_scan_can_still_seed_an_expression_free_path() {
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let c = oxrdf::NamedNode::new("http://ex/c").unwrap();
    let expected = [Some(a.into()), Some(c.into())];
    assert_capped_scan_join(". ?x :p+ ?z", "?x ?z", &expected);
    assert_capped_scan_join(". ?x :p+ ?z", "(?x AS ?who) ?z", &expected);
    assert_capped_scan_join(". ?x :p+ ?z BIND(?x AS ?who)", "?who ?z", &expected);
}

#[test]
fn capped_scan_can_convert_a_path_key_to_a_string_under_strict_capacity() {
    let label = oxrdf::Literal::new_simple_literal("http://ex/a");
    assert_capped_scan_join(
        ". ?x :p+ ?v BIND(STR(?x) AS ?label)",
        "?label",
        &[Some(label.into())],
    );
}

#[test]
fn capped_scan_can_seed_a_path_under_a_year_limit() {
    let g = load(":a :p :c . :b :p :c .");
    let budget = QueryBudget {
        max_rows: Some(1),
        temporal_year_range: Some((-9999, 9999)),
        ..Default::default()
    };
    let body = "?x :p ?y . ?x :p+ ?v";
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    assert_capped_scan_result(&g, &budget, body, "?x", &[Some(a.into())]);
}

#[test]
fn capped_scan_joins_complete_scalar_count() {
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let expected = [Some(a.into()), Some(oxrdf::Literal::from(2).into())];
    for right in [
        "{ SELECT (COUNT(*) AS ?n) { ?s :p ?o } }",
        "{ SELECT (COUNT(*) AS ?n) { ?s :p ?o } ORDER BY ?n }",
    ] {
        assert_capped_scan_join(right, "?x ?n", &expected);
    }
}

#[test]
fn capped_scan_joins_count_on_a_shared_group_key() {
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let right = "{ SELECT ?y (COUNT(*) AS ?n) { ?y :q ?v } GROUP BY ?y }";
    let one = oxrdf::Literal::from(1);
    assert_capped_scan_join(right, "?x ?n", &[Some(a.into()), Some(one.clone().into())]);

    // A scalar count would include the other group as well.
    let g = load(":a :p :c . :c :q 2 . :d :q 3, 4 .");
    let body = format!("?x :p ?y {right}");
    assert_first_binding(&g, &body, 3, "n", one.into());
}

#[test]
fn capped_scan_joins_grouped_variable_counts() {
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let g = load(":a :p :c . :b :p :c . :d :p :c . :c :q 2 ; :r 3, 4 .");
    let budget = QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    for (arg, count) in [("?v", 2), ("DISTINCT ?v", 1)] {
        let right = format!("{{ SELECT ?y (COUNT({arg}) AS ?n) {{ ?y :q ?v }} GROUP BY ?y }}");
        let expected = [Some(a.clone().into()), Some(oxrdf::Literal::from(1).into())];
        assert_capped_scan_join(&right, "?x ?n", &expected);

        // The two :r matches repeat the same value of ?v.
        let body = format!("?x :p ?y {}", right.replace("?y :q ?v", "?y :q ?v ; :r ?w"));
        let expected = [
            Some(a.clone().into()),
            Some(oxrdf::Literal::from(count).into()),
        ];
        assert_capped_scan_result(&g, &budget, &body, "?x ?n", &expected);
    }
}

#[test]
fn capped_scan_keeps_other_grouped_aggregates() {
    let g = load(":a :p :c . :b :p :c . :c :q 2 .");
    let budget = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    for op in ["MAX", "MIN", "SUM", "AVG", "SAMPLE", "GROUP_CONCAT"] {
        let right = format!("SELECT ?y ({op}(?v) AS ?n) {{ ?y :q ?v }} GROUP BY ?y");
        let group = query(&g, &format!("{PFX}{right}")).unwrap();
        let n = group.rows[0][1].clone().unwrap();
        let body = format!("?x :p ?y {{ {right} }}");
        assert_capped_scan_result(
            &g,
            &budget,
            &body,
            "?x ?n",
            &[Some(a.clone().into()), Some(n)],
        );
    }
}

#[test]
fn capped_scan_keeps_safe_expressions_and_string_values_under_capacity_limits() {
    let g = load(":a :p :c . :b :p :c .");
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let year = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        max_rows: Some(1),
        ..Default::default()
    };
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        max_rows: Some(1),
        ..Default::default()
    };
    for (expr, budget, value) in [
        ("isIRI(?x)", &strict, oxrdf::Literal::from(true)),
        (
            "LCASE(STR(?x))",
            &strict,
            oxrdf::Literal::new_simple_literal("http://ex/a"),
        ),
        ("BOUND(?v)", &year, oxrdf::Literal::from(true)),
    ] {
        let body = format!("?x :p ?y . ?x :p+ ?v BIND({expr} AS ?ok)");
        assert_capped_scan_result(
            &g,
            budget,
            &body,
            "?x ?ok",
            &[Some(a.clone().into()), Some(value.into())],
        );
    }
    let strings = load(r#":a :p "news" . :b :p "news" ."#);
    let body = r#"?x :p ?y VALUES ?y { "news" }"#;
    assert_capped_scan_result(&strings, &year, body, "?x", &[Some(a.into())]);
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "zkvm")))]
#[test]
fn capped_scan_keeps_native_now() {
    let g = load(":a :p :c . :b :p :c .");
    let budget = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    let body = "?x :p ?y . ?x :p+ ?v BIND(NOW() AS ?time)";
    assert_budget_witness(&g, &budget, body, true);
    let q = format!("{PFX}SELECT ?x ?time {{ {body} }} LIMIT 1");
    let rows = query_with_budget(&g, &q, &budget).unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][0],
        Some(oxrdf::NamedNode::new("http://ex/a").unwrap().into())
    );
    assert!(
        matches!(&rows[0][1], Some(oxrdf::Term::Literal(time)) if time.datatype() == oxrdf::vocab::xsd::DATE_TIME)
    );
}

#[test]
fn capped_scan_preserves_slice_of_a_larger_join_batch() {
    let g = load(":a :p :b, :c . :a :q :k0, :k1 .");
    let budget = QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    let q = format!("{PFX}SELECT ?x ?v {{ ?x :p ?y . ?x :q+ ?v }}");
    let full = query(&g, &q).unwrap();
    assert_eq!(full.rows.len(), 4);
    let got = query_with_budget(&g, &format!("{q} LIMIT 2"), &budget).unwrap();
    assert_slice_bag(&got, &full.rows, 2, 0, &q);
}

/// Capped-UNION revert-witness: the LEFT branch satisfies the cap from a cheap
/// single-pattern scan, so the over-budget right branch must never be evaluated.
#[test]
fn ask_union_skips_expensive_right_branch() {
    let g = budget_witness_graph();
    let body = format!("{{ ?s :name ?n }} UNION {{ {EXPENSIVE_JOIN} }}");
    assert_budget_witness(&g, &witness_budget(), &body, true);
}

/// Capped-OPTIONAL revert-witness: the over-budget LEFT side is capped at its
/// first seed block. The right side never drops a left row.
#[test]
fn ask_optional_caps_expensive_left() {
    let g = budget_witness_graph();
    // Braces keep the FILTER inside the LEFT group: without them SPARQL scopes the
    // FILTER over the whole group, i.e. Filter(LeftJoin(...)) — a shape with no
    // capped path (fail-closed full evaluation, which correctly trips the budget).
    let body = format!("{{ {EXPENSIVE_JOIN} }} OPTIONAL {{ ?s :name ?n }}");
    assert_budget_witness(&g, &witness_budget(), &body, true);
}

/// The right join alone exceeds the budget. The OPTIONAL condition also
/// prevents ASK's exact-count shortcut from answering before the capped arm.
#[test]
fn ask_optional_seeds_expensive_right() {
    let g = budget_witness_graph();
    let body = format!("?s :name ?n OPTIONAL {{ {EXPENSIVE_JOIN} }}");
    let budget = witness_budget();
    assert_budget_witness(&g, &budget, &body, true);
    let q = format!("{PFX}SELECT ?s ?x ?y WHERE {{ {body} }} LIMIT 3 OFFSET 2");
    sip_testing::reset_stats();
    let result = query_with_budget(&g, &q, &budget).unwrap();
    // Four matches per key. Two keys cover the slice, so skip the others.
    assert_eq!(sip_testing::stats(), (true, 8, 2));
    assert_eq!(result.rows.len(), 3);
    assert!(result.rows.iter().all(|r| r.iter().all(Option::is_some)));
    // A missing anchor needs no right scan, even with an OPTIONAL condition.
    let missing = body.replace(":name", ":absent");
    assert_budget_witness(&g, &budget, &missing, false);
}

/// Even one key can have more matches than the budget. All matches qualify
/// here, so the bound scan can stop at the requested slice.
#[test]
fn limit_optional_caps_one_large_group() {
    let mut ttl = String::from(":anchor :name :a ; :wanted 499 .\n");
    for i in 0..500 {
        ttl.push_str(&format!(":a :p {i} .\n"));
    }
    let g = load(&ttl);
    let budget = QueryBudget {
        max_rows: Some(10),
        ..Default::default()
    };
    let q = format!("{PFX}SELECT ?x WHERE {{ :anchor :name ?s OPTIONAL {{ ?s :p ?x }} }}");
    assert!(query_with_budget(&g, &q, &budget)
        .unwrap_err()
        .contains("budget"));
    let rows = query_with_budget(&g, &format!("{q} LIMIT 3 OFFSET 2"), &budget)
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r[0].is_some()));
    assert_eq!(
        rows.iter().collect::<std::collections::HashSet<_>>().len(),
        3
    );

    // Either a condition or a second shared column makes an early
    // cutoff unsafe. Only the last object passes these joins.
    for rhs in ["?s :p ?x FILTER(?x = ?n)", "?s ?x ?n"] {
        let q = format!(
            "{PFX}SELECT ?x WHERE {{ :anchor :name ?s ; :wanted ?n . OPTIONAL {{ {rhs} }} }}"
        );
        let full = query(&g, &q).unwrap();
        assert!(full.rows[0][0].is_some());
        sip_testing::reset_stats();
        let limited = query(&g, &format!("{q} LIMIT 1")).unwrap();
        assert_eq!(sip_testing::stats(), (true, 500, 1), "{q}");
        assert_eq!(limited.rows, full.rows, "{q}");
    }
}

#[test]
fn capped_optional_probe_keeps_late_matches() {
    let mut ttl = String::from(":a :ok 11 .\n");
    for i in 0..100 {
        ttl.push_str(&format!(":a :name {i} .\n"));
    }
    for i in 0..12 {
        ttl.push_str(&format!(":a :r {i} .\n"));
    }
    // Only the last OPTIONAL match survives the enclosing join. Restarting
    // from the full name scan after a one-row probe exceeds the budget.
    for extra in ["", ":b :r 0,1,2,3,4,5,6,7,8,9,10,11,12 ."] {
        // With the extra rows a full right scan would also exceed the budget.
        let g = load(&format!("{ttl}{extra}"));
        for tail in [
            "VALUES ?v { 11 }",
            ":a :ok ?v",
            "BIND(?v AS ?w) VALUES ?w { 11 }",
        ] {
            let body = format!("?s :name ?n OPTIONAL {{ ?s :r ?v }} {tail}");
            assert_first_binding(&g, &body, 24, "v", oxrdf::Literal::from(11).into());
        }
    }
}

#[test]
fn capped_optional_seeds_small_scan_that_exceeds_byte_budget() {
    // The two-column scan is small in rows, but only the seeded scan
    // and the single three-column solution fit in the byte budget.
    let g = load(":a :name 1 ; :r 2 . :b :r 3,4 .");
    let budget = QueryBudget {
        max_bytes: Some(3 * std::mem::size_of::<sparq_core::dict::Id>()),
        ..Default::default()
    };
    for tail in ["", "VALUES ?v { 2 }"] {
        let body = format!("?s :name ?n OPTIONAL {{ ?s :r ?v }} {tail}");
        let q = format!("{PFX}SELECT ?v WHERE {{ {body} }} LIMIT 1");
        let result = query_with_budget(&g, &q, &budget).unwrap();
        assert_eq!(
            result.rows,
            vec![vec![Some(oxrdf::Literal::from(2).into())]]
        );
    }
}

#[test]
fn capped_optional_stops_after_slice_on_unseeded_right() {
    // Each key alone can fill the slice. Both complete scans fit the
    // budget, but materializing every match for the first key does not.
    let g = load(":a :name 1,2,3 ; :r 4,5,6 . :b :name 1,2,3 ; :r 4,5,6 .");
    let budget = QueryBudget {
        max_rows: Some(6),
        ..Default::default()
    };
    for rhs in ["?s :r ?v", "SELECT ?s ?v WHERE { ?s :r ?v }"] {
        let q = format!("{PFX}SELECT * {{ ?s :name ?n OPTIONAL {{ {rhs} }} }} LIMIT 6");
        sip_testing::reset_stats();
        let result = query_with_budget(&g, &q, &budget).unwrap();
        assert!(!sip_testing::stats().0);
        assert_eq!(result.rows.len(), 6);
        assert!(result.rows.iter().flatten().all(Option::is_some));
    }
}

#[test]
fn capped_optional_probe_keeps_left_block_on_fallback() {
    let mut ttl = String::from(":b :r 1 .\n");
    for i in 0..3000 {
        ttl.push_str(&format!(":s{i} :name 1,2 ; :tag 2,3 .\n"));
    }
    let g = load(&ttl);
    // The first block contains a match for VALUES, but its first row
    // doesn't. The OPTIONAL has no matching key, even with SIP enabled.
    let body = "?s :name ?n . ?s :tag ?t OPTIONAL { ?s :r ?v } VALUES ?n { 2 }";
    for enabled in [true, false] {
        let prev = sip_testing::set_enabled(enabled);
        assert_first_binding(&g, body, 9_500, "n", oxrdf::Literal::from(2).into());
        sip_testing::set_enabled(prev);
    }
}

#[test]
fn capped_optional_joins_friends_before_crossing_tags() {
    let mut ttl = String::from(":root :chosen :a . :f39 :approved true .\n");
    for i in 0..20 {
        ttl.push_str(&format!(":a :tag {i} . :b :tag {i} .\n"));
    }
    for i in 0..40 {
        ttl.push_str(&format!(":a :friend :f{i} .\n"));
    }
    for i in 0..29 {
        ttl.push_str(&format!(":other{i} :approved true .\n"));
    }
    let g = load(&ttl);
    // Substituting :a disconnects the tags. Crossing them with approvals
    // before joining friends would exceed the budget.
    for rhs in [
        "?s :tag ?t . ?s :friend ?f . ?f :approved true",
        "{ ?s :tag ?t } { ?s :friend ?f . ?f :approved true }",
        "{ ?s :tag ?t . ?s :friend ?f . ?f :approved true FILTER(?t >= 0) } UNION { ?s :missing ?f }",
    ] {
        let body = format!(":root :chosen ?s OPTIONAL {{ {rhs} }}");
        let approved = oxrdf::NamedNode::new("http://ex/f39").unwrap();
        assert_first_binding(&g, &body, 100, "f", approved.into());
    }
}

fn assert_first_binding(g: &Graph, body: &str, max_rows: usize, var: &str, expected: oxrdf::Term) {
    let budget = QueryBudget {
        max_rows: Some(max_rows),
        ..Default::default()
    };
    let answer = ask_with_budget(g, &format!("{PFX}ASK {{ {body} }}"), &budget);
    let q = format!("{PFX}SELECT * WHERE {{ {body} }} LIMIT 1");
    let result = query_with_budget(g, &q, &budget);
    assert_eq!(answer, Ok(true), "{body}, LIMIT returned {result:?}");
    let result = result.unwrap();
    let col = result.vars.iter().position(|v| v.as_str() == var).unwrap();
    assert_eq!(result.rows.len(), 1, "{q}");
    assert_eq!(result.rows[0][col], Some(expected), "{q}");
}

#[test]
fn capped_optional_preserves_exists_capture() {
    let g = load(":b :name 1 ; :p 2 .");
    // The FILTER reads the outer ?s even though the left scan finds only :b.
    let select = |slice: &str| {
        let q = format!(
            "{PFX}SELECT ?s {{
                VALUES ?s {{ :a :b }}
                FILTER EXISTS {{
                    VALUES ?v {{ 2 }}
                    MINUS {{
                        SELECT ?s ?v WHERE {{
                            ?s :name ?x
                            OPTIONAL {{
                                {{ ?s :p ?v FILTER(sameTerm(?s, :b)) }}
                                ?s :name ?name
                            }}
                        }} {slice}
                    }}
                }}
            }}"
        );
        query(&g, &q).unwrap().rows
    };
    let full = select("");
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    assert_eq!(full, vec![vec![Some(oxrdf::Term::NamedNode(a))]]);
    assert_eq!(select("LIMIT 5"), full);
}

#[test]
fn cyclic_join_preserves_exists_capture() {
    let g = load(":a :p :a . :a :q 2 . _:other :p _:other .");
    // Only the prefix binds every ?x to an IRI. Seeding the FILTER with
    // :a would replace the captured :b and give MINUS a spurious match.
    let q = format!(
        "{PFX}ASK {{
            VALUES ?x {{ :b }}
            FILTER EXISTS {{
                VALUES ?v {{ 2 }}
                MINUS {{
                    SELECT ?x ?v WHERE {{
                        {TRIANGLE}
                        {{ ?x :q+ ?v FILTER(sameTerm(?x, :a)) }}
                    }} LIMIT 1
                }}
            }}
        }}"
    );
    for enabled in [false, true] {
        let prev = sip_testing::set_enabled(enabled);
        let result = ask(&g, &q);
        sip_testing::set_enabled(prev);
        assert_eq!(result, Ok(true), "SIP enabled = {enabled}");
    }
}

/// The query without the rewrite pass, which leaves out what nothing reads.
fn as_written(text: &str) -> PreparedQuery {
    let q = SparqlParser::new().parse_query(&format!("{PFX}{text}"));
    PreparedQuery::from(q.unwrap())
}

fn ask_limit_results(
    g: &Graph,
    body: &str,
    limit: usize,
    budget: &QueryBudget,
) -> [Result<sparq_engine::QueryResult, QueryFailure>; 2] {
    [
        format!("ASK {{ {body} }}"),
        format!("SELECT * {{ {body} }} LIMIT {limit}"),
    ]
    .map(|text| query_prepared_with_budget_detailed(g, &as_written(&text), budget))
}

fn assert_ask_limit_failure(
    g: &Graph,
    body: &str,
    limit: usize,
    budget: &QueryBudget,
    cause: QueryFailure,
) {
    let results = ask_limit_results(g, body, limit, budget);
    for result in &results {
        assert_eq!(result.as_ref().unwrap_err(), &cause, "{body}: {results:?}");
    }
}

fn assert_unsupported(g: &Graph, body: &str, limit: usize, name: &str) {
    let cause = QueryFailure::Evaluation(format!("unsupported SPARQL function: {name}"));
    assert_ask_limit_failure(g, body, limit, &QueryBudget::default(), cause);
}

#[test]
fn capped_optional_preserves_late_condition_errors() {
    let g = load(":a :name 1 ; :r 1,2 ; :tag 1,2 .");
    for enabled in [true, false] {
        let prev = sip_testing::set_enabled(enabled);
        for body in [
            "?s :name ?n OPTIONAL { ?s :r ?v FILTER(?v = 1 || :isValid(?v)) }",
            // The second left row is in the same block as the first.
            "?s :name ?n ; :tag ?t OPTIONAL { ?s :r ?v FILTER(?t = 1 || :isValid(?v)) }",
            // The outer condition needs the second row of the inner OPTIONAL.
            "?s :name ?n OPTIONAL { ?s :r ?v }
             OPTIONAL { ?s :name ?m FILTER(?v = 1 || :isValid(?v)) }",
        ] {
            assert_unsupported(&g, body, 1, "Custom(http://ex/isValid)");
        }
        sip_testing::set_enabled(prev);
    }
}

#[test]
fn capped_optional_preserves_late_bind_errors() {
    // Cross the single-scan threshold as well as exercising the small scan.
    for extra in ["", ":b :r 1,2,3,4,5,6,7 ."] {
        let g = load(&format!(":a :name 1 ; :r 1,2 . {extra}"));
        let body =
            "?s :name ?n OPTIONAL { ?s :r ?v } BIND(IF(?v = 1, true, :isValid(?v)) AS ?keep)";
        assert_unsupported(&g, body, 1, "Custom(http://ex/isValid)");
    }
}

#[cfg(feature = "service-local")]
#[test]
fn capped_optional_preserves_late_service_errors() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let g = load(":a :name 1 ; :r 1,2 .");
    let mut services = sparq_engine::LocalServiceRegistry::new();
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    services.register("http://ex/lookup", move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        Err("catalog unavailable".into())
    });
    let body = "?s :name ?n OPTIONAL { ?s :r ?v FILTER(?v = 1 ||
        EXISTS { SERVICE :lookup { ?sku :version ?v } }) }";
    let budget = QueryBudget::default();
    sparq_engine::with_local_services(&services, || {
        assert_ask_limit_failure(
            &g,
            body,
            1,
            &budget,
            QueryFailure::Evaluation("catalog unavailable".into()),
        );
        let silent = body.replace("SERVICE", "SERVICE SILENT");
        calls.store(0, Ordering::Relaxed);
        for result in ask_limit_results(&g, &silent, 1, &budget) {
            assert_eq!(result.unwrap().rows.len(), 1);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    });
}

#[test]
fn capped_optional_checks_builtin_availability_on_other_keys() {
    let g = load(":root :chosen :a . :b :name 'yes' . :a :category :thing .");
    for (expr, function, available) in [
        ("REGEX(STR(?n), 'yes')", "Regex", cfg!(feature = "regex")),
        (
            "STRLEN(REPLACE(STR(?n), 'y', 'Y')) > 0",
            "Replace",
            cfg!(feature = "regex"),
        ),
        (
            "STRLEN(SHA256(STR(?n))) > 0",
            "Sha256",
            cfg!(feature = "digest"),
        ),
    ] {
        let body = format!(
            ":root :chosen ?s OPTIONAL {{
            {{ ?s :name ?n FILTER({expr}) }} UNION {{ ?s :category ?v }}
        }}"
        );
        // The LIMIT exceeds the full bag. Only seeding could hide an error on :b.
        if available {
            sip_testing::reset_stats();
            for result in ask_limit_results(&g, &body, 10, &QueryBudget::default()) {
                assert_eq!(result.unwrap().rows.len(), 1);
            }
            assert!(sip_testing::stats().0, "{body}");
        } else {
            assert_unsupported(&g, &body, 10, function);
        }
    }
}

fn assert_optional_left_budget(budget: QueryBudget, cause: BudgetExceeded) {
    let g = load(
        ":a :name 1,2 ; :tag 3,4 .
        :doc :title 'title'@en ; :supported 'en','fr','de','it','es','nl' .",
    );
    // The last VALUES batch grows the left block from 18 to 24 rows of four IDs.
    let body = "?s :name ?n ; :tag ?t . VALUES ?lang { 'en' 'fr' 'de' 'it' 'es' 'nl' }
        OPTIONAL { :doc :title ?v FILTER(LANG(?v) = ?lang) }";
    for enabled in [true, false] {
        let prev = sip_testing::set_enabled(enabled);
        assert_ask_limit_failure(&g, body, 1, &budget, QueryFailure::Budget(cause));
        sip_testing::set_enabled(prev);
    }
}

#[test]
fn capped_optional_charges_left_rows_before_truncation() {
    assert_optional_left_budget(
        QueryBudget {
            max_rows: Some(18),
            ..Default::default()
        },
        BudgetExceeded::Rows,
    );
}

#[test]
fn capped_optional_charges_left_bytes_before_truncation() {
    // The larger limit isolates the width check from a single-ID row estimate.
    for ids in [18, 24 * 4 - 1] {
        assert_optional_left_budget(
            QueryBudget {
                max_bytes: Some(ids * std::mem::size_of::<sparq_core::dict::Id>()),
                ..Default::default()
            },
            BudgetExceeded::Bytes,
        );
    }
}

#[test]
fn capped_optional_skips_key_groups_for_unseeded_scan_under_budget() {
    let g = load(":root :chosen :a . :a :name 1 ; :tag 2 . :doc :title 3 .");
    // The title scan cannot use ?s. The remaining scans are independent
    // after substitution, so the component check alone would allow SIP.
    let body = ":root :chosen ?s OPTIONAL { ?s :name ?n ; :tag ?t . :doc :title ?v }";
    let full = query(&g, &format!("{PFX}SELECT * {{ {body} }}")).unwrap();
    assert_eq!(full.rows.len(), 1);
    for (max_rows, seeded) in [(Some(4), false), (None, true)] {
        let budget = QueryBudget {
            max_rows,
            ..Default::default()
        };
        sip_testing::reset_stats();
        let [ask, select] = ask_limit_results(&g, body, 1, &budget);
        assert_eq!(ask.unwrap().rows.len(), 1);
        assert_eq!(select.unwrap().rows, full.rows);
        assert_eq!(sip_testing::stats().0, seeded);
    }
}

#[test]
fn capped_optional_keeps_selective_chain_under_budget() {
    let mut ttl = String::from(":root :chosen :a . :t0_0 :approved true .\n");
    for i in 0..20 {
        ttl.push_str(&format!(":a :friend :f{i} . :b :friend :other{i} .\n"));
        for j in 0..20 {
            ttl.push_str(&format!(":f{i} :likes :t{i}_{j} .\n"));
        }
    }
    for i in 0..29 {
        ttl.push_str(&format!(":unrelated{i} :approved true .\n"));
    }
    let g = load(&ttl);
    // Binding ?s makes friends cheaper than approvals. Starting there expands
    // all likes before the one selective item can restrict the join.
    for rhs in [
        "?s :friend ?f . ?f :likes ?t . ?t :approved true",
        "{ ?s :friend ?f } { ?f :likes ?t . ?t :approved true }",
        // UNION bypasses the plain BGP check. Its first branch still
        // needs the original order, even under a nested FILTER.
        "{ ?s :friend ?f . ?f :likes ?t . ?t :approved true FILTER(isIRI(?f)) }
         UNION { ?s :missing ?t }",
    ] {
        let body = format!(":root :chosen ?s OPTIONAL {{ {rhs} }}");
        for budget in [
            QueryBudget {
                max_rows: Some(100),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(200 * std::mem::size_of::<sparq_core::dict::Id>()),
                ..Default::default()
            },
        ] {
            #[cfg(feature = "dp-planner")]
            let [ask, select] =
                sparq_engine::without_dp_planner(|| ask_limit_results(&g, &body, 1, &budget));
            #[cfg(not(feature = "dp-planner"))]
            let [ask, select] = ask_limit_results(&g, &body, 1, &budget);
            assert_eq!(ask.unwrap().rows.len(), 1);
            let result = select.unwrap();
            assert_eq!(result.rows.len(), 1);
            for (var, iri) in [("f", "http://ex/f0"), ("t", "http://ex/t0_0")] {
                let col = result.vars.iter().position(|v| v.as_str() == var).unwrap();
                assert_eq!(
                    result.rows[0][col],
                    Some(oxrdf::NamedNode::new(iri).unwrap().into())
                );
            }
        }
    }
}

fn assert_optional_capacity(g: &Graph, body: &str, budget: QueryBudget, cause: EvaluationCapacity) {
    assert_ask_limit_failure(g, body, 2, &budget, QueryFailure::Capacity(cause));
}

#[test]
fn capped_optional_checks_numeric_capacity_on_other_keys() {
    let g = load(":c :tag :a . :a :p 2 . :b :p 9223372036854775807 .");
    assert_optional_capacity(
        &g,
        ":c :tag ?s OPTIONAL { { ?s :p ?v FILTER(?v + 1 > 0) } UNION { ?s :nothing ?z } }",
        QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        },
        EvaluationCapacity::NumericRepresentation,
    );
}

#[test]
fn capped_optional_checks_temporal_capacity_on_other_keys() {
    let g = load(
        r#"@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
           :c :tag :a . :a :p "2000-01-01"^^xsd:date . :b :p "3000-01-01"^^xsd:date ."#,
    );
    assert_optional_capacity(
        &g,
        ":c :tag ?s OPTIONAL { { ?s :p ?v FILTER(YEAR(?v) > 0) } UNION { ?s :nothing ?z } }",
        QueryBudget {
            temporal_year_range: Some((1900, 2100)),
            ..Default::default()
        },
        EvaluationCapacity::TemporalYear,
    );
}

#[test]
fn capped_optional_checks_condition_before_trimming_left_block() {
    // The left join chain returns a whole block. The condition on its last
    // row must still run even when earlier matches already fill the slice.
    let g = load(
        ":a :name 1 ; :tag 1 ; :p 2 . :b :name 2 ; :tag 2 ; :p 3 .
         :c :name 3 ; :tag 3 ; :p 9223372036854775807 .",
    );
    assert_optional_capacity(
        &g,
        "?s :name ?n ; :tag ?t OPTIONAL { ?s :p ?v FILTER(?v + 1 > 0) }",
        QueryBudget {
            strict_numeric_capacity: true,
            ..Default::default()
        },
        EvaluationCapacity::NumericRepresentation,
    );
}

// Both child scans fit. The joined prefix has three columns, even
// though projection and slicing leave just one cell in the result.
fn assert_optional_group_budget(offset: usize, budget: QueryBudget, cause: BudgetExceeded) {
    let g = load(":a :name 1 ; :p 1,2,3,4,5 . :b :name 2 ; :p 1,2,3,4,5 . :c :p 1,2,3,4,5,6,7 .");
    let cap = offset + 1;
    let exact = QueryBudget {
        max_rows: Some(cap),
        max_bytes: Some(cap * 3 * std::mem::size_of::<sparq_core::dict::Id>()),
        ..Default::default()
    };
    // The condition forces a complete scan for each key. The join must
    // still stop partway through the second group at the exact budget.
    for condition in ["", "FILTER(?x > 0)"] {
        let q = PreparedQuery::parse(&format!(
            "{PFX}SELECT ?x WHERE {{ ?s :name ?n OPTIONAL {{ ?s :p ?x {condition} }} }} LIMIT 1 OFFSET {offset}"
        )).unwrap();
        assert_eq!(
            query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err(),
            QueryFailure::Budget(cause)
        );
        let result = query_prepared_with_budget_detailed(&g, &q, &exact).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert!(result.rows[0][0].is_some());
    }
}

#[test]
fn capped_optional_charges_accumulated_rows() {
    let budget = QueryBudget {
        max_rows: Some(5),
        ..Default::default()
    };
    assert_optional_group_budget(7, budget, BudgetExceeded::Rows);
}

#[test]
fn capped_optional_charges_accumulated_bytes() {
    for (offset, ids) in [(7, 5 * 3), (4, 5 * 3 - 1)] {
        let budget = QueryBudget {
            max_bytes: Some(ids * std::mem::size_of::<sparq_core::dict::Id>()),
            ..Default::default()
        };
        assert_optional_group_budget(offset, budget, BudgetExceeded::Bytes);
    }
}

#[test]
fn capped_optional_stops_within_repeated_key() {
    let mut ttl = String::from(":a :name 0,1,2,3,4,5,6,7,8,9 .\n");
    for i in 0..81 {
        ttl.push_str(&format!(":a :r {i} .\n"));
    }
    let g = load(&ttl);
    let q = format!("{PFX}SELECT ?n ?x WHERE {{ ?s :name ?n OPTIONAL {{ ?s :r ?x }} }} LIMIT 10");
    let budget = QueryBudget {
        max_rows: Some(81),
        ..Default::default()
    };
    sip_testing::reset_stats();
    let rows = query_with_budget(&g, &q, &budget).unwrap().rows;
    assert_eq!(sip_testing::stats(), (true, 10, 1));
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().all(|row| row.iter().all(Option::is_some)));
    assert_eq!(
        rows.iter().collect::<std::collections::HashSet<_>>().len(),
        10
    );
}

#[test]
fn capped_optional_stops_within_residual_keys() {
    // One residual literal key uses sort-merge, two use the hash table.
    // Only matches satisfying the OPTIONAL condition fill the cap.
    let mut ttl = String::from(":a :name 0,1,2,3,4,5,6,7,8,9 ; :key 0,1 .");
    for i in 0..20 {
        ttl.push_str(&format!(":a :r {i} .\n"));
    }
    let g = load(&ttl);
    for (keys, count) in [("?k", 40), ("?k, ?m", 80)] {
        let q = format!(
            "{PFX}SELECT ?n ?x WHERE {{
                ?s :name ?n BIND(IF(?n < 5, 0, 1) AS ?k) BIND(0 AS ?m)
                OPTIONAL {{ ?s :key {keys} ; :r ?x FILTER(?x >= 10) }}
            }} LIMIT 10"
        );
        let budget = QueryBudget {
            max_rows: Some(count),
            ..Default::default()
        };
        sip_testing::reset_stats();
        let rows = query_with_budget(&g, &q, &budget).unwrap().rows;
        assert_eq!(sip_testing::stats(), (true, count, 1));
        let values: std::collections::HashSet<_> = rows.iter().map(|row| row[1].clone()).collect();
        assert_eq!(rows.len(), 10);
        assert_eq!(
            values,
            (10..20)
                .map(|v| Some(oxrdf::Term::Literal(v.into())))
                .collect()
        );
    }
}

/// If a UNION branch omits the join key, its rows match every left
/// key. Check that SIP declines this case and accepts a control where
/// both branches bind the key.
#[test]
fn capped_optional_declines_uncertain_key() {
    let g = load(":a :name 1 ; :p 2 . :b :name 3 . :c :q 4 .");
    for (branch, fired, count) in [("?s :q ?y", true, 2), ("?t :q ?y", false, 3)] {
        let q = format!(
            "{PFX}SELECT ?s ?x ?y WHERE {{ ?s :name ?n OPTIONAL {{ {{ ?s :p ?x }} UNION {{ {branch} }} }} }}"
        );
        let full = query(&g, &q).unwrap();
        assert_eq!(full.rows.len(), count);
        sip_testing::reset_stats();
        let limited = query(&g, &format!("{q} LIMIT 10")).unwrap();
        assert_eq!(sip_testing::stats().0, fired, "{q}");
        assert_eq!(limited.rows, full.rows, "{q}");
    }
}

// Without ORDER BY a slice may choose any sub-bag of the right size.
// Remove one occurrence at a time to check multiplicity after projection.
fn assert_slice_bag(
    got: &sparq_engine::QueryResult,
    full: &[Vec<Option<oxrdf::Term>>],
    limit: usize,
    offset: usize,
    q: &str,
) {
    assert_eq!(
        got.rows.len(),
        limit.min(full.len().saturating_sub(offset)),
        "{q}"
    );
    let mut remaining = full.to_vec();
    for row in &got.rows {
        let pos = remaining
            .iter()
            .position(|r| r == row)
            .unwrap_or_else(|| panic!("excess row {row:?} for {q}"));
        remaining.swap_remove(pos);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]

    // Repeated left keys, duplicate right rows, a residual shared literal,
    // and a condition that can reject every match for just one left row.
    #[test]
    fn capped_optional_matches_uncapped_bag(
        edges in proptest::collection::vec((0..6u8, 0..4u8, 0..6u8), 0..40),
        limit in 1..15usize,
        offset in 0..8usize,
    ) {
        let mut ttl = String::from(":s0 :left 0, 1 . :s1 :left 2 . :s0 :right 0 . :s0 :value 2 .\n");
        for (s, k, v) in edges {
            ttl.push_str(&format!(":s{s} :left {k} ; :right {v} ; :value {v} .\n"));
        }
        // Keep the single-pattern scan above the bind-join crossover.
        for i in 0..200 {
            ttl.push_str(&format!(":other{i} :value 0 .\n"));
        }
        let g = load(&ttl);
        for (rhs, correlated) in [
            ("?s :value ?v", true),
            ("{ ?s :value ?v } UNION { ?s :value ?v } FILTER(?v > ?k)", true),
            ("?s :right ?k . ?s :value ?v", true),
            // After seeding, respectively independent scans, one connected
            // component, and a scan disconnected from a remaining join.
            ("?s :right ?k . ?s :value ?v . ?s :left ?n", true),
            ("?s :right ?k . ?t :right ?k . ?t :value ?v", true),
            ("?s :right ?k . ?t :right ?k . ?s :value ?v", false),
            (":s0 :value ?v", false),
            ("?s :absent ?v", false),
        ] {
            let q = format!("{PFX}SELECT ?s ?k ?v WHERE {{ ?s :left ?k OPTIONAL {{ {rhs} }} }}");
            let prev = sip_testing::set_enabled(false);
            let full = query(&g, &q).unwrap();
            sip_testing::set_enabled(prev);
            for (n, start) in [(limit, offset), (full.rows.len() + 1, 0)] {
                sip_testing::reset_stats();
                let got = query(&g, &format!("{q} LIMIT {n} OFFSET {start}")).unwrap();
                assert_eq!(sip_testing::stats().0, correlated, "{q}");
                assert_eq!(got.vars, full.vars);
                assert_slice_bag(&got, &full.rows, n, start, &q);
            }
        }
    }
}

// ---- late residual FILTER ------------------------------------------------------

/// 2000 subjects; `?v = ?w` only holds for :s1500 — beyond the first seed block
/// (1024 rows). Rows must count toward the LIMIT-1 cap only AFTER the residual
/// FILTER, and the seed sweep must continue past an empty first block.
#[test]
fn ask_late_filter_never_fires_on_partial_solutions() {
    let mut ttl = String::new();
    for i in 0..2000 {
        let w = if i == 1500 { i } else { i + 1 };
        ttl.push_str(&format!(":s{i} :p {i} ; :q {w} .\n"));
    }
    let g = load(&ttl);
    // Plain equality (may become a value join once equality-FILTER planning lands
    // — the boolean is invariant either way).
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w . FILTER(?v = ?w)", true);
    // Arithmetic form: never a value join, guaranteed residual.
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w . FILTER(?v + 0 = ?w)", true);
    // False case: no subject satisfies it.
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w . FILTER(?v = ?w + 1000)", false);
}

#[test]
fn ask_filter_eliminates_everything() {
    let g = load(":a :p 1 . :b :p 2 . :a :q 5 . :b :q 6 .");
    // Sargable single-pattern filter to empty.
    assert_ask_matches_select(&g, "?s :p ?v FILTER(?v > 1000)", false);
    // Residual cross-pattern filter to empty (all v < w).
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w . FILTER(?v > ?w)", false);
    // Same shapes, satisfiable.
    assert_ask_matches_select(&g, "?s :p ?v FILTER(?v > 1)", true);
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w . FILTER(?v < ?w)", true);
}

// ---- OPTIONAL ------------------------------------------------------------------

#[test]
fn ask_optional_true_and_false() {
    let g = load(":a :p 1 . :a :q 2 .");
    // OPTIONAL never affects existence of the left side.
    assert_ask_matches_select(&g, "?s :p ?v OPTIONAL { ?s :q ?w }", true);
    assert_ask_matches_select(&g, "?s :p ?v OPTIONAL { ?s :missing ?w }", true);
    assert_ask_matches_select(&g, "?s :r ?v OPTIONAL { ?s :q ?w }", false);
    // OPTIONAL with an inner condition that filters the right side away.
    assert_ask_matches_select(&g, "?s :p ?v OPTIONAL { ?s :q ?w FILTER(?w > 100) }", true);
    // Multi-pattern (capped-chain) left side under OPTIONAL.
    assert_ask_matches_select(&g, "?s :p ?v . ?s :q ?w OPTIONAL { ?s :r ?z }", true);
}

// ---- UNION ---------------------------------------------------------------------

#[test]
fn ask_union_branch_short_circuit() {
    let g = load(":a :p 1 . :b :q 2 .");
    assert_ask_matches_select(&g, "{ ?s :p ?v } UNION { ?s :q ?v }", true);
    // Only the RIGHT branch matches: the left-first capped pass must continue.
    assert_ask_matches_select(&g, "{ ?s :r ?v } UNION { ?s :q ?v }", true);
    // Only the LEFT matches.
    assert_ask_matches_select(&g, "{ ?s :p ?v } UNION { ?s :r ?v }", true);
    // Neither.
    assert_ask_matches_select(&g, "{ ?s :r ?v } UNION { ?s :t ?v }", false);
    // Branches that are themselves joins.
    assert_ask_matches_select(&g, "{ ?s :p ?v . ?s :q ?w } UNION { ?s :q ?v }", true);
}

/// A LIMIT over a UNION whose left branch satisfies the cap: the right branch is
/// never evaluated, but the result HEADER must still carry the right branch's
/// in-scope variables (unbound), exactly as the full evaluation lays them out.
#[test]
fn union_early_exit_keeps_right_branch_header() {
    let g = load(":a :p 1 . :b :q 2 .");
    let r = query(&g, &format!("{PFX}SELECT ?v ?w WHERE {{ {{ ?x :p ?v }} UNION {{ ?y :q ?w }} }} LIMIT 1")).expect("query");
    assert_eq!(r.vars.len(), 2);
    assert_eq!(r.rows.len(), 1);
    let row = &r.rows[0];
    assert!(row[0].is_some(), "?v bound by the left branch");
    assert!(row[1].is_none(), "?w is a right-branch variable: unbound in a left-branch solution");
}

// ---- Join of non-conjunctive children (the q12b / q08 shape) --------------------

#[test]
fn ask_join_with_union_child() {
    let g = load(
        ":paul :name \"Paul\" . :doc1 :creator :paul . :doc1 :creator :alice . \
         :doc2 :editor :paul . :doc2 :editor :bob .",
    );
    // Selective left + UNION right (the SP2Bench q12b shape).
    assert_ask_matches_select(
        &g,
        "?p :name \"Paul\" . { ?d :creator ?p . ?d :creator ?other } UNION { ?d :editor ?p . ?d :editor ?other }",
        true,
    );
    assert_ask_matches_select(
        &g,
        "?p :name \"Nobody\" . { ?d :creator ?p . ?d :creator ?other } UNION { ?d :editor ?p . ?d :editor ?other }",
        false,
    );
    // Left matches, right never joins.
    assert_ask_matches_select(&g, "?p :name \"Paul\" . { ?d :reviewer ?p } UNION { ?d :translator ?p }", false);
}

// ---- BIND ----------------------------------------------------------------------

#[test]
fn ask_bind_over_capped_inner() {
    let g = load(":a :p 1 . :b :p 2 .");
    assert_ask_matches_select(&g, "?s :p ?v . BIND(?v * 2 AS ?d)", true);
    assert_ask_matches_select(&g, "?s :r ?v . BIND(?v * 2 AS ?d)", false);
}

// ---- ORDER BY / DISTINCT under ASK ----------------------------------------------

#[test]
fn ask_order_by_is_emptiness_neutral() {
    let g = load(":a :p 3 . :b :p 1 . :c :p 2 .");
    let t = ask(&g, &format!("{PFX}ASK WHERE {{ ?s :p ?v }} ORDER BY ?v")).expect("ask");
    assert!(t);
    let f = ask(&g, &format!("{PFX}ASK WHERE {{ ?s :r ?v }} ORDER BY ?v")).expect("ask");
    assert!(!f);
}

#[test]
fn ask_order_by_limit_offset_subselect() {
    let g = load(":a :p 3 . :b :p 1 . :c :p 2 .");
    // ORDER BY + LIMIT below ASK: the Slice stays exact.
    assert_ask_matches_select(&g, "{ SELECT ?v WHERE { ?s :p ?v } ORDER BY ?v LIMIT 1 }", true);
    assert_ask_matches_select(&g, "{ SELECT ?v WHERE { ?s :p ?v } ORDER BY ?v LIMIT 0 }", false);
    // OFFSET beyond the result size: empty.
    assert_ask_matches_select(&g, "{ SELECT ?v WHERE { ?s :p ?v } ORDER BY ?v OFFSET 10 }", false);
    assert_ask_matches_select(&g, "{ SELECT ?v WHERE { ?s :p ?v } ORDER BY ?v LIMIT 2 OFFSET 1 }", true);
}

/// DISTINCT below an OFFSET observes the deduplicated COUNT: 3 rows / 2 distinct
/// values under `OFFSET 2` is EMPTY. Stripping the DISTINCT (an unsound
/// `ask_simplify` recursion through `Slice`) would leave 3 - 2 = 1 row and flip
/// the boolean — this is the mutation witness for the Slice guard.
#[test]
fn ask_distinct_under_offset_is_not_stripped() {
    let g = load(":a :p 1 . :b :p 1 . :c :p 2 .");
    assert_ask_matches_select(&g, "{ SELECT DISTINCT ?v WHERE { ?s :p ?v } OFFSET 2 }", false);
    // Control: without DISTINCT the same OFFSET leaves a row.
    assert_ask_matches_select(&g, "{ SELECT ?v WHERE { ?s :p ?v } OFFSET 2 }", true);
    // DISTINCT with no OFFSET above it is emptiness-neutral (strippable).
    assert_ask_matches_select(&g, "{ SELECT DISTINCT ?v WHERE { ?s :p ?v } }", true);
    assert_ask_matches_select(&g, "{ SELECT DISTINCT ?v WHERE { ?s :r ?v } }", false);
}

// ---- cyclic joins --------------------------------------------------------------

const TRIANGLE: &str = "?x :p ?y . ?y :p ?z . ?z :p ?x";

#[test]
fn cyclic_ask_and_limit_stop_at_the_requested_prefix() {
    let g = load(":a :p :a, :b . :b :p :a, :b . :a :q :b .");
    assert_ask_matches_select(&g, "?x :q ?y . ?y :q ?z . ?z :q ?x", false);
    let one = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    assert_budget_witness(&g, &one, TRIANGLE, true);
    assert_budget_witness(&g, &one, "?w :p ?x . ?x :p ?y . ?y :p ?z . ?z :p ?w", true);

    let text = format!("{PFX}SELECT ?x WHERE {{ {TRIANGLE} }}");
    let full = query(&g, &text).unwrap();
    let zero = QueryBudget {
        max_rows: Some(0),
        ..Default::default()
    };
    let scan = "SELECT * WHERE { ?s ?p ?o }";
    let repeated = "SELECT * WHERE { ?s ?p ?s }";
    for (select, expected) in [
        (text.as_str(), &full),
        (scan, &query(&g, scan).unwrap()),
        (repeated, &query(&g, repeated).unwrap()),
    ] {
        let empty = query_with_budget(&g, &format!("{select} LIMIT 0"), &zero).unwrap();
        assert!(empty.rows.is_empty());
        assert_eq!(empty.vars, expected.vars);
    }
}

#[test]
fn cyclic_prefix_budget_covers_join_and_projection_before_offset() {
    use sparq_engine::{count_with_budget, query_json, query_json_with_budget};

    let g = load(":a :p :a, :b . :b :p :a, :b .");
    // Projection can drop join columns or add an unbound cell for ?label.
    // Both tables include OFFSET rows, and the join can run out before LIMIT.
    let wide = "?x ?y ?z ?label";
    for (vars, slice, visible, width) in [
        ("?x", "LIMIT 2 OFFSET 3", 3..5, 3),
        (wide, "LIMIT 1", 0..1, 4),
        (wide, "LIMIT 1 OFFSET 1", 1..2, 4),
        (wide, "LIMIT 9 OFFSET 1", 1..8, 4),
    ] {
        let select = format!("{PFX}SELECT {vars} WHERE {{ {TRIANGLE} }}");
        let full = query(&g, &select).unwrap();
        let text = format!("{select} {slice}");
        let q = PreparedQuery::parse(&text).unwrap();
        let rows = visible.end;
        let bytes = rows * width * std::mem::size_of::<sparq_core::dict::Id>();
        let exact = QueryBudget {
            max_rows: Some(rows),
            max_bytes: Some(bytes),
            ..Default::default()
        };
        let got = query_prepared_with_budget_detailed(&g, &q, &exact).unwrap();
        assert_eq!(count_with_budget(&g, &text, &exact), Ok(visible.len()));
        assert_eq!(got.rows, full.rows[visible], "{text}");
        if vars == wide {
            assert!(got
                .rows
                .iter()
                .all(|row| row.len() == 4 && row[3].is_none()));
        }
        assert_eq!(
            query_json_with_budget(&g, &text, &exact).unwrap(),
            query_json(&g, &text).unwrap()
        );
        for (max_rows, max_bytes, cause) in [
            (Some(rows - 1), None, BudgetExceeded::Rows),
            (None, Some(bytes - 1), BudgetExceeded::Bytes),
        ] {
            let budget = QueryBudget {
                max_rows,
                max_bytes,
                ..Default::default()
            };
            let error = QueryFailure::Budget(cause);
            assert_eq!(
                query_prepared_with_budget_detailed(&g, &q, &budget).unwrap_err(),
                error,
                "{text}"
            );
            assert_eq!(
                count_with_budget(&g, &text, &budget),
                Err(error.to_string())
            );
            assert_eq!(
                query_json_with_budget(&g, &text, &budget),
                Err(error.to_string())
            );
        }
    }
}

#[test]
fn cyclic_prefix_is_not_available_to_parent_operators_or_subqueries() {
    let g = load(":a :p :a . :b :p :b .");
    let one = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    assert_budget_witness(&g, &one, TRIANGLE, true);
    // Each surrounding query must still evaluate both triangle rows.
    for body in [
        format!("{TRIANGLE} VALUES ?w {{ :a }}"),
        format!("{TRIANGLE} BIND(?x AS ?w)"),
        format!("{TRIANGLE} OPTIONAL {{ ?x :label ?name }}"),
        format!("{{ {TRIANGLE} }} UNION {{ ?x :other ?v }}"),
        format!("{{ ?x :other ?v }} UNION {{ {TRIANGLE} }}"),
        format!("{{ SELECT ?x {{ {TRIANGLE} }} LIMIT 1 }}"),
        format!("{{ SELECT ?x {{ {TRIANGLE} }} }}"),
        format!("{TRIANGLE} . ?x :p+ ?v"),
        format!("{TRIANGLE} FILTER(?x != :missing)"),
    ] {
        assert_ask_matches_select(&g, &body, true);
        assert_ask_limit_failure(
            &g,
            &body,
            1,
            &one,
            QueryFailure::Budget(BudgetExceeded::Rows),
        );
    }
}

#[test]
fn cyclic_analyze_keeps_the_complete_operator_trace() {
    let g = load(":a :p :a . :b :p :b .");
    let one = QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    for q in [
        format!("{PFX}ASK {{ {TRIANGLE} }}"),
        format!("{PFX}SELECT ?x {{ {TRIANGLE} }} LIMIT 1"),
    ] {
        let trace = sparq_engine::explain_analyze(&g, &q).unwrap();
        assert!(trace.lines().any(|line| line.contains("LFTJ") && line.contains("rows=2")), "{trace}");
        let error = sparq_engine::explain_analyze_with_budget(&g, &q, &one).unwrap_err();
        assert!(error.contains("max-rows"), "{error}");
    }
}

#[test]
fn cyclic_left_union_keeps_both_keys_and_skips_its_expensive_arm() {
    let g = load(
        ":a :p :a . :b :p :b . :a :q :u . :b :q :u . :u :r :v . :v :s :a, :b .
         :d :big :k . :e :big :k . :f :big :k .",
    );
    let left = format!("{{ {{ {TRIANGLE} }} UNION {{ ?x :big ?y }} }}");
    for (right, key) in [
        (
            "{ { ?x :q ?u . ?u :r ?v . ?v :s ?x FILTER(?x != :c) } UNION { ?x :other ?v } }",
            "a",
        ),
        ("VALUES ?x { :b }", "b"),
    ] {
        let body = format!("{left} {right}");
        let x = oxrdf::NamedNode::new(format!("http://ex/{key}")).unwrap();
        for budget in [
            QueryBudget {
                max_rows: Some(2),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(6 * std::mem::size_of::<sparq_core::dict::Id>()),
                ..Default::default()
            },
        ] {
            assert_capped_scan_result(&g, &budget, &body, "?x", &[Some(x.clone().into())]);
        }
    }
}

#[test]
fn cyclic_joins_keep_repeated_and_fixed_path_endpoints() {
    // Substituting :a would enumerate all outgoing edges before testing the target.
    let data = r#":a :p :a . :a :label "A" . :a :q :u0, :u1, :u2, :u3, :u4 ."#;
    let budget = QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    for (end, extra) in [("?x", ""), (":t", ":z :q :t .")] {
        let g = load(&format!("{data} {extra}"));
        let body = format!("{TRIANGLE} OPTIONAL {{ ?x :q+ {end} . ?x :label ?name }}");
        let select = format!("{PFX}SELECT ?x ?name {{ {body} }} LIMIT 1");
        let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
        assert_eq!(
            ask_with_budget(&g, &format!("{PFX}ASK {{ {body} }}"), &budget),
            Ok(true)
        );
        assert_eq!(
            query_with_budget(&g, &select, &budget).unwrap().rows,
            [vec![Some(a.into()), None]]
        );

        // The blank node keeps the complete left column ineligible for SIP.
        let g = load(&format!("{data} {extra} _:b :p _:b ."));
        let body = format!("{TRIANGLE} . ?x :q+ {end}");
        for result in ask_limit_results(&g, &body, 1, &budget) {
            assert!(result.unwrap().rows.is_empty(), "{body}");
        }
    }
}

fn assert_skipped_union_arm(g: &Graph, arm: &str, budget: &QueryBudget) {
    for left in [TRIANGLE, "?x :p ?y"] {
        let body = format!("{{ {{ {left} }} UNION {{ {arm} }} }} VALUES ?x {{ :a }}");
        let select = format!("{PFX}SELECT ?x {{ {body} }} LIMIT 1");
        let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
        assert_eq!(
            ask_with_budget(g, &format!("{PFX}ASK {{ {body} }}"), budget),
            Ok(true)
        );
        assert_eq!(
            query_with_budget(g, &select, budget).unwrap().rows,
            [vec![Some(a.into())]]
        );
    }
}

#[test]
fn capped_join_skips_union_arms_with_errors() {
    let g = load(":a :p :a . :b :p :b .");
    assert_skipped_union_arm(&g, "BIND(:missing(1) AS ?out)", &QueryBudget::default());
    let year = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..Default::default()
    };
    let arm = r#"VALUES ?when { "2301-01-01"^^<http://www.w3.org/2001/XMLSchema#date> }"#;
    assert_skipped_union_arm(&g, arm, &year);
}

#[cfg(feature = "service-local")]
#[test]
fn capped_join_never_calls_service_in_a_skipped_union_arm() {
    use sparq_engine::{with_local_services, LocalServiceRegistry};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let g = load(":a :p :a . :b :p :b .");
    let mut services = LocalServiceRegistry::new();
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    services.register("http://ex/catalog", move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        Err("catalog unavailable".to_owned())
    });
    with_local_services(&services, || {
        let arm = "SERVICE :catalog { ?x :kind ?k }";
        assert_skipped_union_arm(&g, arm, &QueryBudget::default());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        for result in ask_limit_results(&g, arm, 1, &QueryBudget::default()) {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("catalog unavailable"));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    });
}

#[test]
fn cyclic_cap_preserves_late_checks() {
    let g = load(":a :p :a . :b :p :b . :a :r 1 . :b :r <<( :b :q 2 )>> .");
    let iri = |local| oxrdf::NamedNode::new(format!("http://ex/{local}")).unwrap().into();
    // The plain prefix stops at :a. Both checks reject it and must find :b.
    assert_first_binding(&g, TRIANGLE, 1, "x", iri("a"));
    for check in ["FILTER(?x != :a)", ". ?x :r <<( ?x :q ?n )>>"] {
        let body = format!("{TRIANGLE} {check}");
        assert_ask_matches_select(&g, &body, true);
        assert_first_binding(&g, &body, 2, "x", iri("b"));
    }
    // A checked BIND must still see the error on the second solution.
    let bind = format!("{TRIANGLE} BIND(IF(?x = :a, true, :isValid(?x)) AS ?ok)");
    assert_unsupported(&g, &bind, 1, "Custom(http://ex/isValid)");
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    let add = format!("{TRIANGLE} BIND(IF(?x = :a, 0, 9223372036854775807) + 1 AS ?n)");
    assert_ask_limit_failure(
        &g,
        &add,
        1,
        &strict,
        QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation),
    );
}

#[test]
fn cyclic_join_checks_capacity_on_later_keys() {
    let g = load(":a :p :a . :b :p :b . :a :r 0 . :b :r 9223372036854775807 .");
    let body = format!("{TRIANGLE} {{ ?x :r+ ?v FILTER(?v + 1 > 0) }}");
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    for enabled in [false, true] {
        let prev = sip_testing::set_enabled(enabled);
        assert_ask_limit_failure(
            &g,
            &body,
            1,
            &strict,
            QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation),
        );
        sip_testing::set_enabled(prev);
    }
}

#[test]
fn cyclic_empty_join_preserves_right_error() {
    let g = load(":a :p :b .");
    for right in [
        "{ BIND(:unknown(1) AS ?oops) }",
        "{ SELECT (COUNT(*) AS ?n) { BIND(:unknown(1) AS ?oops) } }",
        "{ SELECT ?x (COUNT(*) AS ?n) { ?x :p ?y BIND(:unknown(1) AS ?oops) } GROUP BY ?x }",
        "{ SELECT ?x (COUNT(DISTINCT :unknown(?v)) AS ?n) { ?x :p ?v } GROUP BY ?x }",
    ] {
        let body = format!("{TRIANGLE} {right}");
        assert_unsupported(&g, &body, 1, "Custom(http://ex/unknown)");
    }
    let strict = QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    for right in [
        "{ BIND(9223372036854775807 + 1 AS ?n) }",
        "{ SELECT (COUNT(STR(9223372036854775807 + 1)) AS ?n) { ?u :p ?v } }",
    ] {
        let body = format!("{TRIANGLE} {right}");
        assert_ask_limit_failure(
            &g,
            &body,
            1,
            &strict,
            QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation),
        );
    }

    // The empty triangle must not hide a temporal check during interning
    // or expression evaluation on the right.
    let date = r#""3000-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#;
    let g = load(&format!(":a :p :b . :a :q {date} ."));
    let budget = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..Default::default()
    };
    for right in [
        r#"VALUES ?v { "3001-01-01"^^<http://www.w3.org/2001/XMLSchema#date> }"#,
        r#". ?x :q+ "3001-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#,
        "{ ?u :q ?v BIND(STR(?v) AS ?label) }",
    ] {
        assert_ask_limit_failure(
            &g,
            &format!("{TRIANGLE} {right}"),
            1,
            &budget,
            QueryFailure::Capacity(EvaluationCapacity::TemporalYear),
        );
    }
}

#[test]
fn cyclic_empty_join_preserves_path_endpoint_error() {
    let g = load(":a :p :b .");
    let body = format!("{TRIANGLE} . ?x :evidence+ <<( ?x :p ?y )>>");
    let full = query(&g, &format!("{PFX}SELECT ?x {{ {body} }}")).unwrap_err();
    assert_eq!(full, "variable where a term was expected");
    assert_ask_limit_failure(
        &g,
        &body,
        1,
        &QueryBudget::default(),
        QueryFailure::Evaluation(full),
    );
    assert_ask_matches_select(
        &g,
        &format!("{TRIANGLE} . ?x :evidence+ <<( :a :p :b )>>"),
        false,
    );
}

fn assert_cyclic_join_key(g: &Graph, body: &str, budget: &QueryBudget, key: &str, copies: usize) {
    let select = format!("{PFX}SELECT ?x {{ {body} }}");
    let full = query_with_budget(g, &select, budget).unwrap();
    let matched = oxrdf::NamedNode::new(format!("http://ex/{key}")).unwrap();
    assert_eq!(full.rows, vec![vec![Some(matched.into())]; copies]);
    let ask = ask_with_budget(g, &format!("{PFX}ASK {{ {body} }}"), budget);
    let limited = query_with_budget(g, &format!("{select} LIMIT 1"), budget);
    assert_eq!(ask, Ok(true), "{body}, LIMIT returned {limited:?}");
    assert_eq!(limited.unwrap().rows, full.rows[..1]);
}

#[test]
fn cyclic_join_charges_values_after_the_complete_triangle() {
    let g = load(":a :p :a, :b . :b :p :a, :b .");
    let budget = QueryBudget {
        max_bytes: Some(256),
        ..Default::default()
    };
    // The full triangle fits only before VALUES interns the absent IRI.
    // Both the first key and a later key must follow that same order.
    for key in ["a", "b"] {
        let body = format!("{TRIANGLE} VALUES ?x {{ :{key} :missing }}");
        assert_cyclic_join_key(&g, &body, &budget, key, 4);
    }

    // A projected left input can also intern a term before joining.
    let left = format!("{{ SELECT ?x (:missing AS ?w) {{ {{ SELECT ?x {{ {TRIANGLE} }} }} }} }}");
    let body = format!("{left} VALUES ?x {{ :b }}");
    assert_cyclic_join_key(&g, &body, &budget, "b", 4);

    // The absent IRI is charged alongside the four three-column matches.
    let iri_bytes = 2 * (std::mem::size_of::<oxrdf::Term>() + "http://ex/missing".len());
    let bytes = iri_bytes + 4 * 3 * std::mem::size_of::<sparq_core::dict::Id>();
    let tight = QueryBudget {
        max_bytes: Some(bytes - 1),
        ..Default::default()
    };
    let miss = format!("{TRIANGLE} VALUES ?x {{ :b :missing }}");
    assert_ask_limit_failure(
        &g,
        &miss,
        1,
        &tight,
        QueryFailure::Budget(BudgetExceeded::Bytes),
    );
}

fn joined_triangles() -> String {
    format!("{TRIANGLE} . {{ {{ ?x :q ?u . ?u :r ?v . ?v :s ?x }} UNION {{ ?x :other ?v }} }}")
}

#[test]
fn cyclic_join_keeps_triple_term_decomposition_in_a_union() {
    // A one-row prefix would lose the second loop.
    let g = load(":a :p :a . :a :e <<( :a :q :b )>> . :d :p :d .");
    let body = format!(
        "{TRIANGLE} . {{ {{ ?x :e <<( ?x :q ?o )>> }} UNION
                          {{ ?x :r ?u . ?u :s ?v . ?v :t ?x }} }}"
    );
    let budget = QueryBudget {
        max_rows: Some(100_000),
        ..Default::default()
    };
    let select = format!("{PFX}SELECT ?x ?o {{ {body} }} LIMIT 1");
    let a = oxrdf::NamedNode::new("http://ex/a").unwrap();
    let b = oxrdf::NamedNode::new("http://ex/b").unwrap();
    assert_eq!(
        query_with_budget(&g, &select, &budget).unwrap().rows,
        [vec![Some(a.into()), Some(b.into())]]
    );
    assert_eq!(
        ask_with_budget(&g, &format!("{PFX}ASK {{ {body} }}"), &budget),
        Ok(true)
    );
}

#[test]
fn cyclic_join_keeps_the_key_when_a_union_arm_cannot_stop_at_the_cap() {
    let g = load(
        ":a :p :a . :e :p :e . :a :q :u . :b :q :u . :c :q :u . :d :q :u .
         :u :r :v . :v :s :a, :b, :c, :d .",
    );
    // The filtered cycle needs all surviving rows. The acyclic chain can
    // produce a whole binary join block. Neither fits without the left key.
    for tail in ["?v :s ?x FILTER(?x != :c)", "?v :s :a"] {
        let body = format!(
            "{TRIANGLE} . {{ {{ ?x :q ?u . ?u :r ?v . {tail} }} UNION {{ ?x :other ?v }} }}"
        );
        for budget in [
            QueryBudget {
                max_rows: Some(2),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(6 * std::mem::size_of::<sparq_core::dict::Id>()),
                ..Default::default()
            },
        ] {
            assert_cyclic_join_key(&g, &body, &budget, "a", 1);
        }
    }
}

#[test]
fn cyclic_join_declines_a_right_prefix_wider_than_the_byte_limit() {
    // Both triangles fit individually. Adding the right-only columns makes the
    // unseeded UNION too wide even when its middle column is a blank node
    // witness. The seeded right side is empty.
    let g = load(":b :p :b . :c :p :c . :a :q :u . :u :r :v . :v :s :a .");
    let budget = QueryBudget {
        max_bytes: Some(6 * std::mem::size_of::<sparq_core::dict::Id>()),
        ..Default::default()
    };
    for mid in ["?u", "_:u"] {
        let body = joined_triangles()
            .replace(":other ?v", ":other ?w . ?w :q ?f . ?f :r ?g . ?g :s ?h")
            .replace("?u", mid);
        let select = format!("{PFX}SELECT ?x {{ {body} }}");
        assert!(query_with_budget(&g, &select, &budget)
            .unwrap()
            .rows
            .is_empty());
        for result in ask_limit_results(&g, &body, 1, &budget) {
            assert!(result.unwrap().rows.is_empty(), "{body}");
        }
    }
}

#[test]
fn capped_scan_seeds_a_later_key_in_the_right_triangle() {
    let g = load(
        ":a :q :u . :b :q :u . :u :r :v . :v :s :a, :b .
         :b :p :k . :c :p :k . :d :p :k .",
    );
    // The right prefix starts with :a. Only :b joins, and retrying the
    // entire left scan would exceed the ceiling.
    let body = joined_triangles().replace(TRIANGLE, "?x :p ?y");
    let budget = QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    let b = oxrdf::NamedNode::new("http://ex/b").unwrap();
    assert_capped_scan_result(&g, &budget, &body, "?x", &[Some(b.into())]);
}

#[test]
fn cyclic_join_preserves_the_right_triangle_under_union() {
    // The prefix can seed :a, but the complete left side includes a blank.
    // Substitution breaks the cycle and expands ?v before checking :s.
    let g = load(":a :p :a . _:b :p _:b . :a :q :u . :u :r :v, :v1, :v2, :v3 . :v :s :a .");
    let body = joined_triangles();
    let rows = QueryBudget {
        max_rows: Some(2),
        ..Default::default()
    };
    let bytes = QueryBudget {
        max_bytes: Some(6 * std::mem::size_of::<sparq_core::dict::Id>()),
        ..Default::default()
    };
    for budget in [&rows, &bytes] {
        assert_cyclic_join_key(&g, &body, budget, "a", 1);
    }

    // Here the intact right triangle has more matches than fit. The
    // complete left key set seeds the right lookup for either LIMIT.
    for key in ["a", "c"] {
        let g = load(&format!(
            ":a :q :u . :b :q :u . :c :q :u . :u :r :v . :v :s :a, :b, :c . :{key} :p :{key} ."
        ));
        assert_cyclic_join_key(&g, &body, &rows, key, 1);
        for limit in [1, 2] {
            let q = format!("{PFX}SELECT ?x {{ {body} }} LIMIT {limit}");
            let expected = oxrdf::NamedNode::new(format!("http://ex/{key}")).unwrap();
            sip_testing::reset_stats();
            let result = query_with_budget(&g, &q, &rows).unwrap();
            assert_eq!(result.rows, vec![vec![Some(expected.into())]]);
            assert!(sip_testing::stats().0, "{q}");
        }
    }
}

#[test]
fn cyclic_join_charges_named_graph_computation_once() {
    // The first triangle binds :a. If only :b joins, retrying GRAPH with
    // a fresh vocabulary would charge STR twice.
    let budget = QueryBudget {
        max_bytes: Some(600),
        ..Default::default()
    };
    let body = format!("{TRIANGLE} GRAPH :g {{ ?x :q ?v BIND(STR(?x) AS ?s) }}");
    for key in ["a", "b"] {
        let data = format!("@prefix : <http://ex/> . :a :p :a . :b :p :b . :g {{ :{key} :q 3 . }}");
        let g = Graph::load_dataset(&data, "trig").unwrap();
        assert_cyclic_join_key(&g, &body, &budget, key, 1);
        if key == "a" {
            let one = QueryBudget {
                max_rows: Some(1),
                max_bytes: budget.max_bytes,
                ..Default::default()
            };
            for pattern in [body.clone(), format!("{TRIANGLE} GRAPH :g {{ ?x :q ?v }}")] {
                assert_ask_limit_failure(&g, &pattern, 1, &one, QueryFailure::Budget(BudgetExceeded::Rows));
            }
        }
    }
}

// The first triangle binds :a, so a speculative join would miss and retry.
fn assert_lookup_once(g: &Graph, right: &str, calls: &std::sync::atomic::AtomicUsize) {
    use std::sync::atomic::Ordering;

    let body = format!("{{ {TRIANGLE} {right} }}");
    assert!(ask(g, &format!("{PFX}ASK {body}")).unwrap());
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1, "{body}");
    let rows = query(g, &format!("{PFX}SELECT ?x {body} LIMIT 1"))
        .unwrap()
        .rows;
    let b = oxrdf::NamedNode::new("http://ex/b").unwrap();
    assert_eq!(rows, vec![vec![Some(b.into())]]);
    assert_eq!(calls.swap(0, Ordering::Relaxed), 1, "{body}");
}

#[test]
fn cyclic_join_does_not_replay_extensions() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let g = load(":a :p :a . :b :p :b .");
    let mut functions = sparq_engine::FunctionRegistry::new();
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    functions.register("http://ex/lookup", move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        Ok(oxrdf::NamedNode::new("http://ex/b").unwrap().into())
    });
    sparq_engine::with_functions(&functions, || {
        assert_lookup_once(&g, "{ BIND(:lookup() AS ?x) }", &calls);
    });
}

#[cfg(feature = "service")]
#[test]
fn cyclic_service_uses_all_endpoint_bindings() {
    use sparq_engine::{with_service_remote_request_cap, SERVICE_REMOTE_CAP_MARKER};

    let g = load(":a :p :a . :b :p :b .");
    // Both endpoints must be counted before dispatch, even with SILENT.
    with_service_remote_request_cap(1, || {
        for tail in [
            "SERVICE SILENT ?x { ?y :r ?w }",
            "OPTIONAL { SERVICE SILENT ?x { ?y :r ?w } }",
        ] {
            let body = format!("{TRIANGLE} {tail}");
            for result in ask_limit_results(&g, &body, 1, &QueryBudget::default()) {
                let err = result.unwrap_err().to_string();
                assert!(err.contains(SERVICE_REMOTE_CAP_MARKER), "{body}: {err}");
            }
        }
    });
}

#[cfg(feature = "service-local")]
#[test]
fn cyclic_join_calls_local_service_once() {
    use sparq_engine::{with_local_services, LocalServiceRegistry, LocalServiceRows};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let g = load(":a :p :a . :b :p :b .");
    let mut services = LocalServiceRegistry::new();
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let value = oxrdf::NamedNode::new("http://ex/b").unwrap();
    services.register("http://ex/lookup", move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        Ok(LocalServiceRows::new(
            vec![oxrdf::Variable::new("x").unwrap()],
            vec![vec![Some(value.clone().into())]],
        ))
    });
    with_local_services(&services, || {
        for right in [
            "SERVICE :lookup { ?x :q ?v }",
            "{ SELECT ?x WHERE { SERVICE :lookup { ?x :q ?v } } }",
        ] {
            assert_lookup_once(&g, right, &calls);
        }
    });
}

#[test]
fn cyclic_parents_charge_width_before_projection() {
    let g = load(":a :p :a .");
    let bytes = 4 * std::mem::size_of::<sparq_core::dict::Id>();
    for (body, strict_numeric_capacity) in [
        (format!("{TRIANGLE} BIND(?x AS ?w)"), false),
        (format!("{TRIANGLE} VALUES ?w {{ :a }}"), false),
        (
            format!("{TRIANGLE} OPTIONAL {{ VALUES ?w {{ :a }} }}"),
            true,
        ),
    ] {
        let q = as_written(&format!("SELECT ?x {{ {body} }} LIMIT 1"));
        let run = |max_bytes| {
            let budget = QueryBudget {
                max_bytes: Some(max_bytes),
                strict_numeric_capacity,
                ..Default::default()
            };
            query_prepared_with_budget_detailed(&g, &q, &budget)
        };
        assert_eq!(run(bytes).unwrap().rows.len(), 1, "{body}");
        assert_eq!(
            run(bytes - 1).unwrap_err(),
            QueryFailure::Budget(BudgetExceeded::Bytes),
            "{body}"
        );
    }
}

#[test]
fn capped_union_keeps_the_width_check_on_its_evaluated_arm() {
    // Only the triangle is evaluated. The right-only variable in the
    // inferred UNION header must not change the existing slice budget.
    let g = load(":a :p :a .");
    let body = format!("{{ {TRIANGLE} }} UNION {{ ?x :q ?w }}");
    let budget = QueryBudget {
        max_bytes: Some(3 * std::mem::size_of::<sparq_core::dict::Id>()),
        ..Default::default()
    };
    let [ask, select] = ask_limit_results(&g, &body, 1, &budget);
    assert_eq!(ask.unwrap().len(), 1);
    let select = select.unwrap();
    assert_eq!(select.rows.len(), 1);
    let w = select.vars.iter().position(|v| v.as_str() == "w").unwrap();
    assert_eq!(select.rows[0][w], None);
}

#[test]
fn cyclic_join_charges_final_batch_before_slice() {
    let g = load(":a :p :a . :b :p :b .");
    let q = PreparedQuery::parse(&format!(
        "{PFX}SELECT ?x {{ {TRIANGLE} VALUES ?w {{ :a :a }} }} LIMIT 2"
    ))
    .unwrap();
    let run = |max_rows| {
        let budget = QueryBudget {
            max_rows: Some(max_rows),
            ..Default::default()
        };
        query_prepared_with_budget_detailed(&g, &q, &budget)
    };
    assert_eq!(run(4).unwrap().rows.len(), 2);
    assert_eq!(
        run(3).unwrap_err(),
        QueryFailure::Budget(BudgetExceeded::Rows)
    );
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]

    #[test]
    fn cyclic_join_matches_naive_union_bag(
        edges in proptest::collection::btree_set((0..6u8, 0..4u8), 0..22),
        limit in 1..6usize,
        offset in 0..3usize,
    ) {
        // Each IRI loop joins once per returning edge. The other UNION
        // branch can duplicate a binding. The blank prevents ordinary SIP.
        let mut ttl = String::from(":n0 :other :v0 .");
        let term = |name: &str| Some(oxrdf::Term::from(oxrdf::NamedNode::new(format!("http://ex/{name}")).unwrap()));
        let mut expected = vec![vec![term("n0"), term("v0")]];
        for x in 0..4 {
            ttl.push_str(&format!(" :n{x} :p :n{x} ; :q :u ."));
        }
        ttl.push_str(" _:b :p _:b .");
        for (x, v) in edges {
            ttl.push_str(&format!(" :n{x} :q :u . :u :r :v{v} . :v{v} :s :n{x} ."));
            if x < 4 {
                expected.push(vec![term(&format!("n{x}")), term(&format!("v{v}"))]);
            }
        }
        // Only the seeded binary plan expands the dead ends.
        for i in 0..40 {
            ttl.push_str(&format!(" :u :r :dead{i} ."));
        }
        let g = load(&ttl);
        let budget = QueryBudget { max_rows: Some(32), ..Default::default() };
        let body = joined_triangles();
        let q = format!("{PFX}SELECT ?x ?v {{ {body} }} LIMIT {limit} OFFSET {offset}");
        let got = query_with_budget(&g, &q, &budget).unwrap();
        assert_slice_bag(&got, &expected, limit, offset, &q);
    }

    #[test]
    fn cyclic_cap_matches_naive_triangle_bag(
        edges in proptest::collection::btree_set((0..6u8, 0..6u8), 0..30),
        limit in 0..12usize,
        offset in 0..8usize,
    ) {
        let mut ttl = String::new();
        let mut expected = Vec::new();
        let term = |n| Some(oxrdf::Term::from(oxrdf::NamedNode::new(format!("http://ex/n{n}")).unwrap()));
        for &(x, y) in &edges {
            ttl.push_str(&format!(":n{x} :p :n{y} .\n"));
            // Project out y so different paths can contribute equal rows.
            for &(from, z) in &edges {
                if from == y && edges.contains(&(z, x)) {
                    expected.push(vec![term(x), term(z)]);
                }
            }
        }
        let g = load(&ttl);
        let one = QueryBudget { max_rows: Some(1), ..Default::default() };
        let ask = ask_with_budget(&g, &format!("{PFX}ASK {{ {TRIANGLE} }}"), &one);
        assert_eq!(ask, Ok(!expected.is_empty()));
        for (n, start) in [(limit, offset), (expected.len() + 1, 0)] {
            let q = format!("{PFX}SELECT ?x ?z WHERE {{ {TRIANGLE} }} LIMIT {n} OFFSET {start}");
            let budget = QueryBudget { max_rows: Some(n + start), ..Default::default() };
            let got = query_with_budget(&g, &q, &budget).unwrap();
            assert_slice_bag(&got, &expected, n, start, &q);
        }
    }
}

// ---- fail-closed shapes (no capped path: full evaluation, same boolean) ----------

#[test]
fn ask_fail_closed_shapes_match_oracle() {
    let g = load(":a :p :b . :b :p :c . :c :p :a . :a :q :b . :a :name \"x\" .");
    // Residual filters keep cyclic patterns on the full path.
    assert_ask_matches_select(&g, &format!("{TRIANGLE} FILTER(?x != ?z)"), true);
    assert_ask_matches_select(&g, &format!("{TRIANGLE} FILTER(?x = ?z)"), false);
    // MINUS.
    assert_ask_matches_select(&g, "?s :p ?o MINUS { ?s :q ?o }", true);
    assert_ask_matches_select(&g, "?s :q ?o MINUS { ?s :p ?o }", false);
    // Property path.
    assert_ask_matches_select(&g, "?s :p+ :c", true);
    assert_ask_matches_select(&g, ":b :q+ ?o", false);
    // VALUES joined to a pattern.
    assert_ask_matches_select(&g, "VALUES ?s { :a } ?s :q ?o", true);
    assert_ask_matches_select(&g, "VALUES ?s { :c } ?s :q ?o", false);
}

/// GRAPH is another decline branch: no capped path, full evaluation, same boolean.
#[test]
fn ask_graph_pattern_matches_oracle() {
    let mut g = Graph::load_str("", "turtle").expect("empty graph");
    sparq_engine::update_in_place(&mut g, "INSERT DATA { GRAPH <http://ex/g1> { <http://ex/a> <http://ex/p> 1 } }")
        .expect("insert");
    assert_ask_matches_select(&g, "GRAPH ?g { ?s :p ?v }", true);
    assert_ask_matches_select(&g, "GRAPH ?g { ?s :r ?v }", false);
}

// ---- aggregation / HAVING (never stripped, never capped) -------------------------

#[test]
fn ask_aggregation_and_having() {
    let g = load(":a :p 1 . :b :p 2 . :c :p 3 .");
    // COUNT over an EMPTY pattern is still one solution (the empty group).
    assert_ask_matches_select(&g, "{ SELECT (COUNT(*) AS ?c) WHERE { ?s :nothing ?v } }", true);
    // ... and HAVING can remove that solution.
    assert_ask_matches_select(&g, "{ SELECT (COUNT(*) AS ?c) WHERE { ?s :nothing ?v } HAVING (COUNT(*) > 0) }", false);
    // Non-empty groups, HAVING keeps / removes.
    assert_ask_matches_select(&g, "{ SELECT (COUNT(*) AS ?c) WHERE { ?s :p ?v } HAVING (COUNT(*) >= 3) }", true);
    assert_ask_matches_select(&g, "{ SELECT (COUNT(*) AS ?c) WHERE { ?s :p ?v } HAVING (COUNT(*) > 100) }", false);
    // GROUP BY over an empty pattern: ZERO groups, ASK false (contrast with the
    // implicit single empty group above).
    assert_ask_matches_select(&g, "{ SELECT ?s (COUNT(*) AS ?c) WHERE { ?s :nothing ?v } GROUP BY ?s }", false);
}

// ---- q12a-shaped acceptance (the SP2Bench evidence shape) ------------------------

fn q12a_graph(shared_names: bool) -> Graph {
    let mut ttl = String::new();
    for i in 0..300 {
        ttl.push_str(&format!(":art{i} rdf:type :Article ; :creator :ap{i} .\n:ap{i} :name \"n{}\" .\n", i % 37));
        let name = if shared_names { format!("n{}", i % 37) } else { format!("m{}", i % 41) };
        ttl.push_str(&format!(":inp{i} rdf:type :Inproceedings ; :creator :ip{i} .\n:ip{i} :name \"{name}\" .\n"));
    }
    load(&ttl)
}

const Q12A_BODY: &str = "?article rdf:type :Article . ?article :creator ?person . ?person :name ?name . \
                         ?inproc rdf:type :Inproceedings . ?inproc :creator ?person2 . ?person2 :name ?name2 . \
                         FILTER(?name = ?name2)";

#[test]
fn ask_q12a_shape_matches_select_oracle() {
    assert_ask_matches_select(&q12a_graph(true), Q12A_BODY, true);
    assert_ask_matches_select(&q12a_graph(false), Q12A_BODY, false);
}

/// NON-canonical local probe (work-box timings are never authoritative): prints
/// the SELECT-twin time (== the pre-fix ASK cost, since the old ASK evaluated
/// the full solution set) next to the ASK time on a larger synthetic q12a.
/// Run manually: `cargo test -p sparq-engine --release --test ask_early_exit -- --ignored --nocapture`
#[test]
#[ignore = "timing probe, not an assertion (run manually with --release --nocapture)"]
fn q12a_shape_timing_probe() {
    let mut ttl = String::new();
    for i in 0..20_000 {
        ttl.push_str(&format!(":art{i} rdf:type :Article ; :creator :ap{i} .\n:ap{i} :name \"n{}\" .\n", i % 371));
        ttl.push_str(&format!(":inp{i} rdf:type :Inproceedings ; :creator :ip{i} .\n:ip{i} :name \"n{}\" .\n", i % 373));
    }
    let g = load(&ttl);
    let t0 = std::time::Instant::now();
    let s = query(&g, &format!("{PFX}SELECT * WHERE {{ {Q12A_BODY} }}")).expect("select twin");
    let select_ms = t0.elapsed().as_millis();
    let t1 = std::time::Instant::now();
    let a = ask(&g, &format!("{PFX}ASK {{ {Q12A_BODY} }}")).expect("ask");
    let ask_ms = t1.elapsed().as_millis();
    assert_eq!(a, !s.rows.is_empty());
    println!("q12a-shape (synthetic, 20k+20k, NON-canonical): SELECT twin {select_ms} ms ({} rows) vs ASK {ask_ms} ms", s.rows.len());
}

// ---- LIMIT-path contract through the capped chain --------------------------------

/// The capped conjunctive chain also serves plain LIMIT: the returned rows must be
/// a sub-multiset of the full result, exactly `min(limit, N)` of them.
#[test]
fn limit_through_join_returns_a_subset_of_the_full_result() {
    let mut ttl = String::new();
    for i in 0..1500 {
        ttl.push_str(&format!(":s{i} :p :x{i}, :y{i} ; :q :u{i}, :v{i} .\n"));
    }
    let g = load(&ttl);
    let body = "?s :p ?a . ?s :q ?b";
    let full = query(&g, &format!("{PFX}SELECT ?s ?a ?b WHERE {{ {body} }}")).expect("full");
    assert_eq!(full.rows.len(), 6000);
    let key = |row: &Vec<Option<oxrdf::Term>>| -> String {
        row.iter().map(|c| c.as_ref().map_or(String::new(), |t| t.to_string())).collect::<Vec<_>>().join("|")
    };
    let full_set: std::collections::HashSet<String> = full.rows.iter().map(key).collect();
    for (limit, offset) in [(7usize, 0usize), (7, 5), (1, 0), (6000, 0), (9999, 0)] {
        let q = format!("{PFX}SELECT ?s ?a ?b WHERE {{ {body} }} LIMIT {limit} OFFSET {offset}");
        let r = query(&g, &q).expect("limited");
        let expected = limit.min(6000usize.saturating_sub(offset));
        assert_eq!(r.rows.len(), expected, "row count for LIMIT {limit} OFFSET {offset}");
        for row in &r.rows {
            assert!(full_set.contains(&key(row)), "capped row not in the full result (LIMIT {limit} OFFSET {offset})");
        }
    }
    // LIMIT past the result size returns the COMPLETE multiset.
    let all = query(&g, &format!("{PFX}SELECT ?s ?a ?b WHERE {{ {body} }} LIMIT 9999")).expect("all");
    let mut got: Vec<String> = all.rows.iter().map(key).collect();
    let mut want: Vec<String> = full.rows.iter().map(key).collect();
    got.sort();
    want.sort();
    assert_eq!(got, want, "LIMIT >= N must be the complete result");
}

/// LIMIT + a residual (late) FILTER through the capped chain: a row counts toward
/// the cap only after the FILTER, so every returned row satisfies it and the count
/// is `min(limit, N_filtered)` — never padded with pre-FILTER candidates.
#[test]
fn limit_with_late_filter_returns_only_filtered_rows() {
    let mut ttl = String::new();
    for i in 0..2000 {
        // ?v = ?w only for multiples of 3 (667 subjects).
        let w = if i % 3 == 0 { i } else { i + 1 };
        ttl.push_str(&format!(":s{i} :p {i} ; :q {w} .\n"));
    }
    let g = load(&ttl);
    let body = "?s :p ?v . ?s :q ?w . FILTER(?v + 0 = ?w)";
    let full = query(&g, &format!("{PFX}SELECT ?s ?v ?w WHERE {{ {body} }}")).expect("full");
    assert_eq!(full.rows.len(), 667);
    let key = |row: &Vec<Option<oxrdf::Term>>| -> String {
        row.iter().map(|c| c.as_ref().map_or(String::new(), |t| t.to_string())).collect::<Vec<_>>().join("|")
    };
    let full_set: std::collections::HashSet<String> = full.rows.iter().map(key).collect();
    for (limit, offset) in [(5usize, 0usize), (5, 3), (667, 0), (9999, 0)] {
        let q = format!("{PFX}SELECT ?s ?v ?w WHERE {{ {body} }} LIMIT {limit} OFFSET {offset}");
        let r = query(&g, &q).expect("limited");
        assert_eq!(r.rows.len(), limit.min(667usize.saturating_sub(offset)), "LIMIT {limit} OFFSET {offset}");
        for row in &r.rows {
            assert!(full_set.contains(&key(row)), "row failed the FILTER or is not in the full result (LIMIT {limit})");
        }
    }
}

/// LIMIT 0 through the capped shapes stays empty and never panics.
#[test]
fn limit_zero_through_capped_shapes() {
    let g = load(":a :p 1 . :a :q 2 .");
    for q in [
        "SELECT * WHERE { ?s :p ?v . ?s :q ?w } LIMIT 0",
        "SELECT * WHERE { { ?s :p ?v } UNION { ?s :q ?v } } LIMIT 0",
        "SELECT * WHERE { ?s :p ?v OPTIONAL { ?s :q ?w } } LIMIT 0",
    ] {
        let r = query(&g, &format!("{PFX}{q}")).expect("limit 0");
        assert!(r.rows.is_empty(), "LIMIT 0 must be empty for: {q}");
    }
}
