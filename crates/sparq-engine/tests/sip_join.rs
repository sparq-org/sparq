//! Acceptance tests for sideways information passing (SIP) — correlated
//! graph-pattern join evaluation (bead sq-7d3dj.30.3).
//!
//! When `Join(A, B)` is evaluated and the already-evaluated side `A` is SMALL,
//! the engine evaluates the big child `B` CORRELATED on A's bindings: for each
//! distinct binding of A's variables that are CERTAINLY bound in B (and bound in
//! A to an IRI), the executor can substitute that IRI in B. A small trailing
//! VALUES table can also drive a standalone two-pattern focus query.
//! The load-bearing invariant is BAG-SEMANTICS
//! RESULT-EQUIVALENCE with correlation on vs off (multiplicities must match).
//!
//! Coverage:
//!   * `q08_shape_equivalence`        — SP2Bench q08-shaped person + Union of
//!     creator self-joins: correlated-on == correlated-off (SELECT DISTINCT and
//!     the raw multiset without DISTINCT).
//!   * `q08_shape_anti_vacuity`       — the correlated Union child actually FIRED
//!     and its produced row count COLLAPSED vs the blind (cold) evaluation.
//!   * `q12b_shape_ask`               — the ASK form (q12b) agrees on vs off.
//!   * `multiplicity_duplicate_*`     — duplicate A-rows and duplicate B-matches.
//!   * `optional_inside_union_fallback` / `minus_fallback` — a correlation var
//!     that is NOT certain in B (inside an OPTIONAL right side / MINUS) still
//!     produces the correct answer (conservative fallback to the cold path).
//!   * `public_toggle_and_stats`      — the `sip_testing` public surface.

use sparq_core::Graph;
use sparq_engine::{
    ask, ask_with_budget, query, query_json_with_budget, query_with_budget, sip_testing,
    QueryBudget,
};

const PFX: &str = "PREFIX ex: <http://example.org/>\n\
                   PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
                   PREFIX dc: <http://purl.org/dc/elements/1.1/>\n\
                   PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n\
                   PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n";

fn load(ttl: &str) -> Graph {
    Graph::load_str(&format!("{PFX}{ttl}"), "turtle").expect("test graph")
}

/// A stringified result table: one row per solution, one `Option<String>` per column.
type Table = Vec<Vec<Option<String>>>;

/// Result rows as a SORTED multiset of stringified cells (order-insensitive but
/// MULTIPLICITY-preserving — the bag-semantics oracle).
fn multiset(g: &Graph, q: &str) -> Table {
    let r = query(g, &format!("{PFX}{q}")).expect("query failed");
    sorted_rows(&r)
}

fn sorted_rows(r: &sparq_engine::QueryResult) -> Table {
    let mut rows: Vec<Vec<Option<String>>> = r
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|c| c.as_ref().map(|t| t.to_string()))
                .collect()
        })
        .collect();
    rows.sort();
    rows
}

/// Runs `q` with SIP forced OFF then forced ON, returning both multisets.
fn on_off(g: &Graph, q: &str) -> (Table, Table) {
    let prev = sip_testing::set_enabled(false);
    let off = multiset(g, q);
    sip_testing::set_enabled(true);
    let on = multiset(g, q);
    sip_testing::set_enabled(prev);
    (off, on)
}

// ── q08 dataset ──────────────────────────────────────────────────────────────
//
// A moderate SP2Bench-q08-shaped corpus: 10 authors (a0 = "Paul Erdoes"), 40
// documents each with 2 deterministic creators; a share of documents include
// erdoes as a creator. Blind (cold) evaluation of the Union computes a
// creator×creator self-join over ALL documents; correlated evaluation seeds it
// from `?document dc:creator <a0>` (only erdoes's documents).
fn q08_dataset() -> Graph {
    let mut ttl = String::new();
    for a in 0..10usize {
        ttl.push_str(&format!("ex:a{a} rdf:type foaf:Person .\n"));
        if a == 0 {
            ttl.push_str("ex:a0 foaf:name \"Paul Erdoes\"^^xsd:string .\n");
        } else {
            ttl.push_str(&format!("ex:a{a} foaf:name \"Author {a}\"^^xsd:string .\n"));
        }
    }
    for d in 0..40usize {
        // Two distinct creators; roughly a third of documents include erdoes (a0).
        let c1 = if d % 3 == 0 { 0 } else { 1 + (d % 9) };
        let mut c2 = 1 + ((d + 4) % 9);
        if c2 == c1 {
            c2 = 1 + (c2 % 9);
        }
        ttl.push_str(&format!("ex:d{d} dc:creator ex:a{c1} .\n"));
        ttl.push_str(&format!("ex:d{d} dc:creator ex:a{c2} .\n"));
    }
    load(&ttl)
}

const Q08_BODY: &str = "\
  ?erdoes rdf:type foaf:Person .
  ?erdoes foaf:name \"Paul Erdoes\"^^xsd:string .
  {
    ?document dc:creator ?erdoes .
    ?document dc:creator ?author .
    ?document2 dc:creator ?author .
    ?document2 dc:creator ?author2 .
    ?author2 foaf:name ?name
    FILTER (?author != ?erdoes &&
            ?document2 != ?document &&
            ?author2 != ?erdoes &&
            ?author2 != ?author)
  } UNION {
    ?document dc:creator ?erdoes .
    ?document dc:creator ?author .
    ?author foaf:name ?name
    FILTER (?author != ?erdoes)
  }
";

#[test]
fn q08_shape_equivalence() {
    let g = q08_dataset();
    // The real q08 (SELECT DISTINCT ?name).
    let (off, on) = on_off(&g, &format!("SELECT DISTINCT ?name WHERE {{\n{Q08_BODY}\n}}"));
    assert_eq!(off, on, "q08 DISTINCT result differs with SIP on vs off");
    assert!(!on.is_empty(), "q08 fixture should return co-authors of Erdoes");

    // Same pattern WITHOUT distinct — the strict bag-semantics multiplicity check
    // (every ?name/?author/?document combination, duplicates and all).
    let sel = format!("SELECT ?name ?author ?document ?document2 ?author2 WHERE {{\n{Q08_BODY}\n}}");
    let (off_bag, on_bag) = on_off(&g, &sel);
    assert_eq!(off_bag, on_bag, "q08 bag multiplicity differs with SIP on vs off");
}

#[test]
fn q08_shape_anti_vacuity() {
    let g = q08_dataset();
    let sel = format!("SELECT ?name ?author ?document ?document2 ?author2 WHERE {{\n{Q08_BODY}\n}}");

    // Cold (SIP off): read the largest Union node row count from the ANALYZE trace.
    sip_testing::set_enabled(false);
    let cold_trace =
        sparq_engine::explain_analyze(&g, &format!("{PFX}{sel}")).expect("explain_analyze");
    let cold_union = max_union_rows(&cold_trace);

    // Correlated (SIP on): assert it FIRED and produced far fewer child rows.
    sip_testing::set_enabled(true);
    sip_testing::reset_stats();
    let _ = query(&g, &format!("{PFX}{sel}")).expect("query");
    let (fired, correlated_rows, bindings) = sip_testing::stats();
    sip_testing::set_enabled(true);

    assert!(fired, "SIP did not fire on the q08-shaped join");
    assert!(bindings >= 1, "SIP recorded no distinct correlated bindings");
    assert!(cold_union > 0, "could not read cold Union row count from the trace");
    // Anti-vacuity: the correlated child collapsed to a small fraction of the blind
    // self-join. (Cold is the whole-corpus creator self-join; correlated seeds from
    // Erdoes's documents only.)
    assert!(
        correlated_rows * 2 < cold_union,
        "SIP did not collapse the child: correlated={} cold_union={}",
        correlated_rows,
        cold_union
    );
}

/// Largest `rows=` value on any `Union` line of an EXPLAIN ANALYZE trace.
fn max_union_rows(trace: &str) -> usize {
    trace
        .lines()
        .filter(|l| l.trim_start().starts_with("Union"))
        .filter_map(|l| {
            l.split("rows=")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|n| n.parse::<usize>().ok())
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn q12b_shape_ask() {
    let g = q08_dataset();
    let q = format!("{PFX}ASK {{\n{Q08_BODY}\n}}");
    let prev = sip_testing::set_enabled(false);
    let off = ask(&g, &q).expect("ask off");
    sip_testing::set_enabled(true);
    let on = ask(&g, &q).expect("ask on");
    sip_testing::set_enabled(prev);
    assert_eq!(off, on, "q12b ASK differs with SIP on vs off");
    assert!(on, "q12b fixture should be satisfiable");
}

#[test]
fn multiplicity_duplicate_b_matches() {
    // One small A (?p bound once) joined with a B that has MANY matches for the
    // pushed binding — the correlated recombine must reproduce each match.
    let g = load(
        "ex:p rdf:type ex:Seed . ex:p ex:label \"seed\" .
         ex:p ex:knows ex:x . ex:p ex:knows ex:y . ex:p ex:knows ex:z .
         ex:x ex:v 1 . ex:y ex:v 1 . ex:z ex:v 1 .",
    );
    // Join( { ?p a ex:Seed . ?p ex:label ?l } , { ?p ex:knows ?f . ?f ex:v ?val } )
    let q = "SELECT ?f ?val ?l WHERE { \
             ?p rdf:type ex:Seed . ?p ex:label ?l . \
             ?p ex:knows ?f . ?f ex:v ?val }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on);
    assert_eq!(on.len(), 3, "expected three ex:knows matches");
}

#[test]
fn multiplicity_duplicate_a_rows() {
    // A (the small side) has DUPLICATE rows for the pushed variable (produced by a
    // UNION of two identical branches). Each duplicate A-row must join with the full
    // B relation for its binding — the bag join, not a dedup.
    let g = load(
        "ex:p rdf:type ex:Seed . ex:p ex:tag ex:t .
         ex:p ex:knows ex:x . ex:p ex:knows ex:y .
         ex:x ex:v 1 . ex:y ex:v 1 .",
    );
    let q = "SELECT ?f WHERE { \
             { { ?p rdf:type ex:Seed } UNION { ?p ex:tag ex:t } } \
             ?p ex:knows ?f }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "duplicate A-row multiplicity mismatch");
    // 2 A-rows (Seed + tag) × 2 B-matches = 4 rows.
    assert_eq!(on.len(), 4);
}

#[test]
fn optional_inside_union_fallback() {
    // ?x is bound by A, but in B it appears ONLY inside an OPTIONAL right side in one
    // union branch — it is NOT a certain variable of B, so SIP must NOT substitute it
    // (which would drop the unbound-in-B solutions). The answer must be correct either
    // way; this asserts the conservative-fallback path is equivalence-preserving.
    let g = load(
        "ex:a ex:p ex:x . ex:a ex:q ex:m .
         ex:x ex:r ex:n .
         ex:b ex:p ex:x .",
    );
    let q = "SELECT ?a ?m ?opt WHERE { \
             ex:a ex:q ?m . \
             { { ?a ex:p ?x } UNION { ?a ex:p ?x . OPTIONAL { ?x ex:r ?opt } } } }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "OPTIONAL-inside-UNION fallback not equivalence-preserving");
}

#[test]
fn minus_fallback() {
    // A correlation variable used inside MINUS — the cold and correlated paths must
    // agree (MINUS bound-domain semantics must survive substitution or fall back).
    let g = load(
        "ex:a ex:tag ex:t . ex:a ex:knows ex:x . ex:a ex:knows ex:y .
         ex:x ex:banned ex:t .",
    );
    let q = "SELECT ?f WHERE { \
             ex:a ex:tag ?t . \
             ?a ex:knows ?f \
             MINUS { ?f ex:banned ?t } }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "MINUS correlated/cold mismatch");
}

#[test]
fn cross_product_no_shared_var_unchanged() {
    // No shared/pushable variable between the two join sides — SIP must not fire and
    // the cross product must be identical.
    let g = load("ex:a ex:p 1 . ex:b ex:p 2 . ex:c ex:q 3 . ex:d ex:q 4 .");
    let q = "SELECT ?x ?y WHERE { ?x ex:p ?v . ?y ex:q ?w }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on);
    assert_eq!(on.len(), 4);
}

#[test]
fn public_toggle_and_stats() {
    // Direct unit coverage of the public `sip_testing` surface.
    let prev = sip_testing::set_enabled(false);
    assert!(!sip_testing::set_enabled(true), "set_enabled should return the prior value");
    assert!(sip_testing::set_enabled(prev));

    sip_testing::reset_stats();
    let (fired, rows, bindings) = sip_testing::stats();
    assert!(!fired && rows == 0 && bindings == 0, "stats not cleared by reset");
}

fn focus_pairs(n: usize) -> String {
    (0..n)
        .map(|i| format!("ex:s{i} ex:p ex:v{i} . ex:v{i} a ex:T .\n"))
        .collect()
}

fn focus_data() -> String {
    focus_pairs(512)
}

const FOCUS: &str = "?s ex:p ?v . ?v a ex:T .";

#[test]
fn trailing_focus_charges_for_distinct_iri_groups() {
    let check = |g: &Graph, q: &str, rows, seeded| {
        sip_testing::reset_stats();
        let (off, on) = on_off(g, q);
        assert_eq!(on, off);
        assert_eq!(on.len(), rows);
        let stats = if seeded {
            (true, rows, rows)
        } else {
            (false, 0, 0)
        };
        assert_eq!(sip_testing::stats(), stats, "{} triples, {q}", g.len());
    };
    let keys = (0..8).map(|i| format!("ex:s{i} ")).collect::<String>();
    for n in [160, 256, 512, 1024, 2048] {
        let ttl = focus_pairs(n);
        for graph in [load(&ttl), load(&ttl).into_compressed()] {
            for (values, rows, seeded) in [("ex:s0", 1, true), (keys.as_str(), 8, n == 2048)] {
                let q = format!("SELECT ?s ?v WHERE {{ {FOCUS} VALUES ?s {{ {values} }} }}");
                check(&graph, &q, rows, seeded);
            }
        }
    }

    // Unrelated rows clear the store-size check. Each actual range must
    // also clear the cutoff, including changes in the update overlay.
    let mut g = load(&(focus_pairs(1024) + "ex:other ex:q ex:a, ex:b .")).into_compressed();
    let q = format!("SELECT ?s ?v WHERE {{ {FOCUS} VALUES ?s {{ {keys} }} }}");
    for (triple, seeded) in [("ex:new ex:p ex:extra", false), ("ex:extra a ex:T", true)] {
        sparq_engine::update_in_place(&mut g, &format!("{PFX}INSERT DATA {{ {triple} }}")).unwrap();
        assert!(g.store().has_overlay());
        check(&g, &q, 8, seeded);
    }

    // With a shared predicate the check range is part of the edge range.
    let ttl = (0..1200)
        .map(|i| format!("ex:v{i} ex:p ex:T .\n"))
        .chain((0..8).map(|i| format!("ex:s{i} ex:p ex:v{i} .\n")))
        .collect::<String>();
    let q = format!("SELECT ?s ?v WHERE {{ ?s ex:p ?v . ?v ex:p ex:T . VALUES ?s {{ {keys} }} }}");
    check(&load(&ttl), &q, 8, true);
}

#[test]
fn trailing_focus_accounts_for_compressed_membership_probes() {
    for (teams, members, keys) in [
        (36, 15, 4),
        (40, 15, 4),
        (20, 15, 2),
        (150, 7, 8),
        (9, 60, 1),
    ] {
        let mut ttl = String::new();
        let mut expected = Table::new();
        for i in 0..teams * members {
            let team = i % teams;
            ttl.push_str(&format!(
                "ex:team{team} ex:member ex:e{i} . ex:e{i} a ex:Employee .\n"
            ));
            if team < keys {
                expected.push(vec![
                    Some(format!("<http://example.org/team{team}>")),
                    Some(format!("<http://example.org/e{i}>")),
                ]);
            }
        }
        expected.sort();
        let select = |n| {
            let values = (0..n).map(|i| format!("ex:team{i} ")).collect::<String>();
            format!(
                "SELECT ?team ?employee WHERE {{ ?team ex:member ?employee . \
                     ?employee a ex:Employee . VALUES ?team {{ {values} }} }}"
            )
        };
        let graph = load(&ttl);
        let q = select(keys);
        sip_testing::reset_stats();
        assert_eq!(multiset(&graph, &q), expected);
        assert_eq!(sip_testing::stats(), (true, keys * members, keys));

        let compressed = graph.into_compressed();
        sip_testing::reset_stats();
        assert_eq!(multiset(&compressed, &q), expected);
        assert_eq!(sip_testing::stats(), (false, 0, 0), "{teams} teams, {q}");

        if teams == 36 {
            expected.retain(|row| row[0].as_deref() == Some("<http://example.org/team0>"));
            sip_testing::reset_stats();
            assert_eq!(multiset(&compressed, &select(1)), expected);
            assert_eq!(sip_testing::stats(), (true, members, 1));
        }
    }
}

#[test]
fn trailing_focus_cost_handles_skewed_compressed_ranges() {
    // Most subjects have a single match. For the requested subjects the
    // extra probes and setup fit separately, but exceed the range together.
    let mut ttl = focus_pairs(540);
    for i in 0..4 {
        ttl.push_str(&format!("ex:s{i} ex:p ex:v4 .\n"));
    }
    let q = format!("SELECT ?s ?v WHERE {{ {FOCUS} VALUES ?s {{ ex:s0 ex:s1 ex:s2 ex:s3 }} }}");
    sip_testing::reset_stats();
    let (off, on) = on_off(&load(&ttl).into_compressed(), &q);
    assert_eq!(on, off);
    assert_eq!(on.len(), 8);
    assert_eq!(sip_testing::stats(), (false, 0, 0));

    // A single high-degree neighbour must not disqualify a selective key
    // when the full ranges dwarf even the largest eligible probe set.
    let mut ttl = String::from("ex:s0 ex:p ex:v0 .\n");
    for i in 0..2400 {
        ttl.push_str(&format!("ex:large ex:p ex:v{i} . ex:v{i} a ex:T .\n"));
    }
    let q = format!("SELECT ?v WHERE {{ {FOCUS} VALUES ?s {{ ex:s0 }} }}");
    sip_testing::reset_stats();
    let (off, on) = on_off(&load(&ttl).into_compressed(), &q);
    assert_eq!(on, off);
    assert_eq!(sip_testing::stats(), (true, 1, 1));
}

#[test]
fn trailing_focus_reuses_leading_iri_probes() {
    let g = load(&(focus_data() + "ex:s0 ex:p ex:v1, ex:untyped ."));
    let table = "VALUES ?s { ex:s0 ex:missing ex:s0 ex:s2 }";
    for q in [
        format!("SELECT ?v ?s WHERE {{ {FOCUS} {table} }}"),
        format!("SELECT ?v ?s WHERE {{ {FOCUS} }} {table}"),
    ] {
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert_eq!(on.len(), 5);
        assert_eq!(sip_testing::stats(), (true, 3, 3));

        let q = format!("{PFX}{q}");
        let prepared = sparq_engine::PreparedQuery::parse(&q).unwrap();
        sip_testing::reset_stats();
        let result = sparq_engine::query_prepared(&g, &prepared).unwrap();
        assert_eq!(sorted_rows(&result), off);
        assert_eq!(sip_testing::stats(), (true, 3, 3));
        sip_testing::reset_stats();
        assert_eq!(sparq_engine::count(&g, &q), Ok(5));
        assert_eq!(sip_testing::stats(), (true, 3, 3));
        let prev = sip_testing::set_enabled(false);
        let expected = json_bag(&g, &q, &QueryBudget::unlimited());
        sip_testing::set_enabled(prev);
        sip_testing::reset_stats();
        assert_eq!(json_bag(&g, &q, &QueryBudget::unlimited()), expected);
        assert_eq!(sip_testing::stats(), (true, 3, 3));
    }
}

#[test]
fn focus_requires_a_small_total_iri_column_and_selective_ranges() {
    let mut ttl = focus_data();
    // Both unrestricted ranges clear the relative margin at the absolute
    // probe boundary. One lookup opens the edges and each edge adds a check.
    for i in 0..64 {
        ttl.push_str(&format!("ex:wide ex:p ex:v{i} . ex:extra{i} a ex:T ."));
        if i < 63 {
            ttl.push_str(&format!("ex:fits ex:p ex:v{i} ."));
        }
    }
    ttl.push_str("ex:v0 a ex:Rare . ex:s0 ex:one ex:v0 .");
    let g = load(&ttl);
    for (bgp, table, seeded) in [
        (
            FOCUS,
            format!("VALUES ?s {{ {} }}", "ex:s0 ".repeat(8)),
            true,
        ),
        (
            FOCUS,
            format!("VALUES ?s {{ {} }}", "ex:s0 ".repeat(9)),
            false,
        ),
        (FOCUS, "VALUES ?s { ex:fits }".into(), true),
        (FOCUS, "VALUES ?s { ex:wide }".into(), false),
        (FOCUS, "VALUES ?s { ex:s0 UNDEF }".into(), false),
        (FOCUS, "VALUES ?s { 1 }".into(), false),
        (FOCUS, "VALUES ?s { }".into(), false),
        (FOCUS, "VALUES ?v { ex:v0 }".into(), false),
        (FOCUS, "VALUES ?x { ex:s0 }".into(), false),
        (FOCUS, "VALUES (?s ?v) { (ex:s0 UNDEF) }".into(), false),
        (
            "?s ex:one ?v . ?v a ex:T .",
            "VALUES ?s { ex:s0 }".into(),
            false,
        ),
        (
            "?s ex:p ?v . ?v a ex:Rare .",
            "VALUES ?s { ex:s0 }".into(),
            false,
        ),
        (
            "?s ex:p ?s . ?s a ex:T .",
            "VALUES ?s { ex:s0 }".into(),
            false,
        ),
        (
            "?s ex:p ?v . ?s a ex:T .",
            "VALUES ?s { ex:s0 }".into(),
            false,
        ),
        (
            "?s ex:p ?v . ?v a ?t .",
            "VALUES ?s { ex:s0 }".into(),
            false,
        ),
        ("?s ex:p ?v .", "VALUES ?s { ex:s0 }".into(), false),
    ] {
        let q = format!("SELECT * WHERE {{ {bgp} {table} }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off, "{q}");
        assert_eq!(sip_testing::stats().0, seeded, "{q}");
    }
}

#[test]
fn focus_declines_budgeted_sliced_and_nested_queries() {
    let g = load(&focus_data());
    let body = format!("{{ {FOCUS} VALUES ?s {{ ex:s0 }} }}");
    let select = format!("SELECT * WHERE {body}");
    for (budget, reason) in working_set_caps(1, 32) {
        let error = format!("query budget exceeded ({reason})");
        for suffix in ["", " LIMIT 1"] {
            let q = format!("{PFX}{select}{suffix}");
            sip_testing::reset_stats();
            assert_eq!(query_with_budget(&g, &q, &budget).unwrap_err(), error);
            assert_eq!(query_json_with_budget(&g, &q, &budget).unwrap_err(), error);
            assert!(!sip_testing::stats().0);
        }
        assert_eq!(
            ask_with_budget(&g, &format!("{PFX}ASK {body}"), &budget),
            Err(error)
        );
    }
    for q in [
        format!("{select} LIMIT 1"),
        format!("{select} ORDER BY ?v"),
        format!("SELECT DISTINCT * WHERE {body}"),
        format!("SELECT * WHERE {{ {{ {select} }} FILTER(BOUND(?v)) }}"),
        format!("SELECT * WHERE {{ {body} UNION {{ ex:s1 ex:p ?v }} }} LIMIT 1"),
        format!("SELECT * WHERE {{ {body} OPTIONAL {{ ?v a ?type }} }}"),
    ] {
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off, "{q}");
        assert_eq!(on.len(), 1);
        assert!(!sip_testing::stats().0, "{q}");
    }
    sip_testing::reset_stats();
    assert_eq!(ask(&g, &format!("{PFX}ASK {body}")), Ok(true));
    assert!(!sip_testing::stats().0);
}

#[test]
fn projected_graph_and_update_patterns_keep_their_solution_order() {
    let g = load(&focus_data());
    let body = format!("{{ {FOCUS} VALUES ?s {{ ex:s0 }} }}");
    for form in ["CONSTRUCT { ?s ex:copy ?v } WHERE", "DESCRIBE ?s WHERE"] {
        let q = format!("{PFX}{form} {body}");
        sip_testing::reset_stats();
        let triples = sparq_engine::construct_or_describe(&g, &q).unwrap();
        assert_eq!(triples.len(), 1);
        assert!(!sip_testing::stats().0, "{q}");
    }
    let q = format!("{PFX}INSERT {{ ?s ex:copy ?v }} WHERE {{ SELECT * WHERE {body} }}");
    sip_testing::reset_stats();
    let updated = sparq_engine::update(&g, &q).unwrap();
    assert!(!sip_testing::stats().0);
    assert!(ask(&updated, &format!("{PFX}ASK {{ ex:s0 ex:copy ex:v0 }}")).unwrap());
}

#[cfg(feature = "service-local")]
#[test]
fn sliced_union_calls_service_only_after_a_focus_miss() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let g = load(&focus_data());
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut services = sparq_engine::LocalServiceRegistry::new();
    services.register("http://example.org/lookup", move |_| {
        observed.fetch_add(1, Ordering::Relaxed);
        Err("catalog unavailable".into())
    });
    sparq_engine::with_local_services(&services, || {
        for (form, limit) in [("ASK", ""), ("SELECT * WHERE", "LIMIT 1")] {
            let q = format!(
                "{PFX}{form} {{
                {{ {FOCUS} VALUES ?s {{ ex:s0 }} }}
                UNION {{ SERVICE ex:lookup {{ ?s ex:p ?v }} }}
            }} {limit}"
            );
            calls.store(0, Ordering::Relaxed);
            sip_testing::reset_stats();
            assert_eq!(query(&g, &q).unwrap().len(), 1);
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert!(!sip_testing::stats().0);
            assert_eq!(
                query(&g, &q.replace("ex:s0", "ex:missing")).unwrap_err(),
                "catalog unavailable"
            );
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }
    });
}

fn one_row_budget() -> QueryBudget {
    QueryBudget {
        max_rows: Some(1),
        ..QueryBudget::unlimited()
    }
}

#[test]
fn named_graph_keeps_the_unrestricted_bgp_schema() {
    let g = Graph::load_dataset(
        "@prefix : <urn:> .
         :g1 { :a :p :x . :x :q 1 . :b :r 1 . }
         :g2 { :b :p :y . :y :q 2 . :a :r 2 . }",
        "trig",
    )
    .unwrap();
    for filter in ["", "FILTER(BOUND(?z))"] {
        let q = format!(
            "PREFIX : <urn:> SELECT ?g ?s ?x ?z WHERE {{
                GRAPH ?g {{ ?s :p ?x . ?x :q ?z . VALUES ?s {{ :b }} }} {filter} }}"
        );
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off, "{q}");
        assert_eq!(on.len(), 1);
        assert_eq!(on[0][0].as_deref(), Some("<urn:g2>"));
        assert_eq!(
            on[0][3].as_deref(),
            Some(r#""2"^^<http://www.w3.org/2001/XMLSchema#integer>"#)
        );
        assert!(!sip_testing::stats().0);
    }
}

#[test]
fn selective_star_keeps_its_seed_under_row_and_byte_caps() {
    let g = load(
        "ex:a ex:p 1 ; ex:q 2 ; ex:r 3 .
         ex:b ex:p 4 ; ex:q 5 ; ex:r 6 .
         ex:c ex:p 7 ; ex:q 8 ; ex:r 9 .",
    );
    let bgp = "?s ex:p ?p ; ex:q ?q ; ex:r ?r .";
    let values = "VALUES ?s { ex:a }";
    for (budget, _) in working_set_caps(1, 24) {
        check_join_results(
            &g,
            &format!("{{ {values} {bgp} }}"),
            &budget,
            1,
            Some((1, 1)),
        );
    }
}

fn json_bag(g: &Graph, query: &str, budget: &QueryBudget) -> serde_json::Value {
    let json = query_json_with_budget(g, query, budget).unwrap();
    let mut result: serde_json::Value = serde_json::from_str(&json).unwrap();
    result["results"]["bindings"]
        .as_array_mut()
        .unwrap()
        .sort_by_cached_key(ToString::to_string);
    result
}

fn check_join_results(
    g: &Graph,
    body: &str,
    budget: &QueryBudget,
    rows: usize,
    seeded: Option<(usize, usize)>,
) {
    let sel = format!("{PFX}SELECT * WHERE {body}");
    let prev = sip_testing::set_enabled(false);
    let expected = query(g, &sel).unwrap();
    let json = json_bag(g, &sel, &QueryBudget::unlimited());
    sip_testing::set_enabled(prev);
    assert_eq!(expected.len(), rows);
    // The tight caps witness the default greedy plan. The optional bushy
    // planner materializes different inputs, including full leaf scans.
    let check = |budget: &QueryBudget| {
        sip_testing::reset_stats();
        let result = query_with_budget(g, &sel, budget).unwrap();
        assert_eq!(result.vars, expected.vars);
        assert_eq!(sorted_rows(&result), sorted_rows(&expected));
        let (used, child_rows, keys) = sip_testing::stats();
        assert_eq!(used.then_some((child_rows, keys)), seeded);
        assert_eq!(json_bag(g, &sel, budget), json);
        assert_eq!(
            ask_with_budget(g, &format!("{PFX}ASK {body}"), budget),
            Ok(true)
        );
        let limited = query_with_budget(g, &format!("{sel} LIMIT 1"), budget).unwrap();
        assert_eq!(limited.len(), 1);
        assert!(expected.rows.contains(&limited.rows[0]));
    };
    #[cfg(feature = "dp-planner")]
    {
        check(&QueryBudget::unlimited());
        sparq_engine::without_dp_planner(|| check(budget));
    }
    #[cfg(not(feature = "dp-planner"))]
    check(budget);
}

fn working_set_caps(rows: usize, bytes: usize) -> [(QueryBudget, &'static str); 2] {
    [
        (Some(rows), None, "max-rows"),
        (None, Some(bytes), "max-bytes"),
    ]
    .map(|(max_rows, max_bytes, cause)| {
        (
            QueryBudget {
                max_rows,
                max_bytes,
                ..QueryBudget::unlimited()
            },
            cause,
        )
    })
}

fn course_graph() -> Graph {
    let mut ttl: String = (0..100)
        .map(|i| {
            format!(
                "ex:s{i} ex:enrolled ex:c{i} . ex:c{i} a ex:Course ; ex:hasStudent ex:s{i} ;
                 ex:teacher ex:t1, ex:t2 ; ex:label \"en\", \"fr\" ; ex:topic ex:math, ex:logic . ex:t1 ex:teaches ex:c{i} . ex:t2 ex:teaches ex:c{i} .\n"
            )
        })
        .collect();
    // Make a course property cheaper than either unrestricted enrollment scan.
    for i in 100..300 {
        ttl.push_str(&format!(
            "ex:s{i} ex:enrolled ex:c99 . ex:c99 ex:hasStudent ex:s{i} .\n"
        ));
    }
    ttl.push_str("ex:s2 ex:enrolled ex:c3 .");
    load(&ttl)
}

#[test]
fn selective_course_seed_survives_a_final_many_to_many_join() {
    let g = course_graph();
    let budget = QueryBudget {
        max_rows: Some(8),
        ..QueryBudget::unlimited()
    };
    let bgp = "?s ex:enrolled ?c . ?c ex:teacher ?t ; ex:label ?l .";
    for driver in ["VALUES ?s { ex:s1 }", "BIND(ex:s1 AS ?s)"] {
        check_join_results(
            &g,
            &format!("{{ {driver} {bgp} }}"),
            &budget,
            4,
            Some((4, 1)),
        );
        let body = format!("{{ {driver} {bgp} ?c ex:topic ?topic . }}");
        for (budget, _) in working_set_caps(16, 256) {
            check_join_results(&g, &body, &budget, 8, Some((8, 1)));
        }
    }
}

#[test]
fn incoming_teacher_edge_keeps_leading_iri_substitution() {
    let g = course_graph();
    for driver in ["VALUES ?s { ex:s1 }", "BIND(ex:s1 AS ?s)"] {
        let body = format!(
            "{{ {driver} ?s ex:enrolled ?c . ?t ex:teaches ?c .
                             ?c ex:label ?l ; ex:topic ?topic . }}"
        );
        for (budget, _) in working_set_caps(16, 512) {
            check_join_results(&g, &body, &budget, 8, Some((8, 1)));
        }
    }
}

#[test]
fn peer_join_never_builds_an_unrelated_course_product() {
    let mut ttl = String::from(
        "ex:s0 ex:enrolled ex:small ; ex:knows ex:alice, ex:bob .
        ex:alice a ex:Eligible . ex:claire a ex:Eligible .",
    );
    for i in 1..=128 {
        ttl.push_str(&format!(
            "ex:s{i} ex:enrolled ex:large ; ex:knows ex:alice, ex:bob .\n"
        ));
    }
    let g = load(&ttl);
    for driver in ["VALUES ?s { ex:s0 }", "BIND(ex:s0 AS ?s)"] {
        let body = format!(
            "{{ {driver} ?s ex:enrolled ?c . ?peer ex:enrolled ?c .
                             ?peer ex:knows ?f . ?f a ex:Eligible . }}"
        );
        for (budget, _) in working_set_caps(16, 256) {
            check_join_results(&g, &body, &budget, 1, Some((1, 1)));
        }
        let trace =
            sparq_engine::explain_analyze(&g, &format!("{PFX}SELECT * WHERE {body}")).unwrap();
        assert!(
            trace
                .lines()
                .any(|line| line.contains("4 patterns") && line.contains("rows=1 ")),
            "{trace}"
        );
    }
}

#[test]
fn grade_literal_remains_a_residual_join_key() {
    let ttl: String = (0..100)
        .map(|i| {
            format!(
                "ex:s{i} ex:enrolled ex:c{i} . ex:c{i} ex:student ex:a{i}, ex:b{i} .
         ex:a{i} ex:grade 1 . ex:b{i} ex:grade 2 .\n"
            )
        })
        .collect();
    let g = load(&ttl);
    for driver in [
        "VALUES (?s ?g) { (ex:s1 1) }",
        "BIND(ex:s1 AS ?s) BIND(1 AS ?g)",
    ] {
        let body =
            format!("{{ {driver} ?s ex:enrolled ?c . ?c ex:student ?st . ?st ex:grade ?g . }}");
        // Both students reach the original SIP join. Only one matches the grade.
        for (budget, _) in working_set_caps(16, 256) {
            check_join_results(&g, &body, &budget, 1, Some((2, 1)));
        }
    }
}

fn check_course_lookup(lookup: &str, rows: usize) {
    let g = course_graph();
    for driver in ["VALUES ?s { ex:s2 }", "BIND(ex:s2 AS ?s)"] {
        let body =
            format!("{{ {driver} {lookup} ?c ex:teacher ?t ; ex:label ?l ; ex:topic ?topic . }}");
        for (budget, _) in working_set_caps(16, 512) {
            check_join_results(&g, &body, &budget, rows, Some((rows, 1)));
        }
    }
}

#[test]
fn leading_iri_can_identify_multiple_courses() {
    check_course_lookup("?s ex:enrolled ?c .", 16);
    check_course_lookup("?s ex:enrolled ?c . ?c a ex:Course .", 16);
}

#[test]
fn leading_iri_can_identify_a_course_via_the_object_slot() {
    check_course_lookup("?c ex:hasStudent ?s .", 8);
}

#[test]
fn missing_mandatory_property_precedes_the_course_product() {
    let mut ttl =
        String::from("ex:focus ex:pick _:u0, _:u1 . ex:c1 ex:exam ex:e0, ex:e1, ex:e2 .\n");
    for i in 0..128 {
        ttl.push_str(&format!(
            "_:u{i} ex:enrolled ex:c{i} . ex:c{i} ex:student ex:s{i} ; ex:lesson ex:l{i} .
             ex:c0 ex:student ex:s{i} ; ex:lesson ex:l{i} .\n"
        ));
    }
    let g = load(&ttl);
    // The first key has many students and lessons but no exam. Only the
    // second key contributes solutions, including for ASK and LIMIT.
    let body = "{ { SELECT ?u WHERE { ex:focus ex:pick ?u } }
        ?u ex:enrolled ?c . ?c ex:student ?s ; ex:lesson ?l ; ex:exam ?e . }";
    for (budget, _) in working_set_caps(128, 2048) {
        check_join_results(&g, body, &budget, 3, None);
    }
    // A single lookup can also find both courses. Check the later subject
    // even when the first subject has all properties and no budget is set.
    ttl.push_str("ex:focus ex:pair _:u1 . _:u1 ex:enrolled ex:c0 .");
    let body = body.replace("ex:pick", "ex:pair");
    check_join_results(&load(&ttl), &body, &QueryBudget::unlimited(), 3, None);
}

#[test]
fn leading_literal_preserves_selective_type_check_under_working_set_caps() {
    let mut ttl = String::from("ex:a1 a ex:Eligible . ex:b a ex:Eligible .\n");
    for i in 0..100 {
        ttl.push_str(&format!(
            "ex:c{i} ex:id {i} ; ex:code ex:k{i} ; ex:student ex:a{i}, ex:b{i} .
             ex:c1 ex:student ex:a{i} .\n"
        ));
        if i < 50 {
            ttl.push_str(&format!("ex:a{i} a ex:Registered .\n"));
        }
    }
    let g = load(&ttl);
    for driver in ["VALUES ?id { 1 }", "BIND(1 AS ?id)"] {
        let body = format!("{{ {driver} ?c ex:id ?id ; ex:student ?st . ?st a ex:Eligible . }}");
        for (budget, _) in working_set_caps(16, 256) {
            check_join_results(&g, &body, &budget, 1, None);
        }
    }
    // The original IRI substitution already starts at the course. Disabling
    // that lookup would materialize the whole registration list.
    let body = "{ VALUES ?id { ex:k2 ex:missing }
        ?c ex:code ?id ; ex:student ?st . ?st a ex:Registered . }";
    for (budget, _) in working_set_caps(16, 512) {
        check_join_results(&g, body, &budget, 1, Some((1, 2)));
    }
}

#[test]
fn trailing_seed_preserves_selective_type_check_under_working_set_caps() {
    let mut ttl = String::from("ex:a1 a ex:Eligible . ex:b a ex:Eligible .\n");
    for i in 0..100 {
        ttl.push_str(&format!(
            "ex:s{i} ex:enrolled ex:c{i} . ex:c1 ex:student ex:a{i} .\n"
        ));
    }
    let g = load(&ttl);
    let q = format!(
        "{PFX}SELECT ?s ?c ?st WHERE {{
        ?s ex:enrolled ?c . ?c ex:student ?st . ?st a ex:Eligible . VALUES ?s {{ ex:s1 }}
    }}"
    );
    for (budget, _) in working_set_caps(16, 256) {
        sip_testing::reset_stats();
        let result = query_with_budget(&g, &q, &budget).unwrap();
        assert!(!sip_testing::stats().0);
        assert_eq!(
            sorted_rows(&result),
            vec![["s1", "c1", "a1"].map(|v| Some(format!("<http://example.org/{v}>")))]
        );
    }
}

#[test]
fn wide_member_scan_keeps_the_original_budget_errors() {
    let mut ttl = String::from("ex:a1 a ex:Active .");
    for i in 0..100 {
        ttl.push_str(&format!(
            "ex:s ex:member ex:a{i} . ex:t ex:member ex:b{i} . ex:b{i} a ex:Active .\n"
        ));
    }
    let g = load(&ttl);
    let q = "SELECT ?m WHERE { ?s ex:member ?m . ?m a ex:Active . VALUES ?s { ex:s } }";
    sip_testing::reset_stats();
    assert_eq!(
        multiset(&g, q),
        vec![vec![Some("<http://example.org/a1>".into())]]
    );
    assert!(!sip_testing::stats().0);
    for (budget, cause) in working_set_caps(16, 256) {
        assert_eq!(
            query_with_budget(&g, &format!("{PFX}{q}"), &budget).unwrap_err(),
            format!("query budget exceeded ({cause})")
        );
    }
}

#[test]
fn declining_a_trailing_table_preserves_local_term_byte_accounting() {
    let ttl: String = (0..100)
        .map(|i| format!("ex:s{i} ex:p ex:v{i} .\n"))
        .collect();
    let g = load(&ttl);
    let q = format!(
        "{PFX}SELECT * WHERE {{
        ?s ex:p ?x . VALUES (?s ?x) {{ (ex:s0 UNDEF) (UNDEF ex:missing) }} }}"
    );
    // The complete BGP just fits before the local term is interned.
    let budget = QueryBudget {
        max_bytes: Some(800),
        ..QueryBudget::unlimited()
    };
    sip_testing::reset_stats();
    let rows = query_with_budget(&g, &q, &budget).unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][1].as_ref().unwrap().to_string(),
        "<http://example.org/v0>"
    );
    assert!(!sip_testing::stats().0);
}

#[test]
fn eligible_trailing_table_does_not_charge_local_payload_before_the_scan() {
    let mut ttl = String::from("ex:s2 ex:q 2 .");
    for i in 0..100 {
        ttl.push_str(&format!("ex:s ex:p ex:v{i} .\n"));
    }
    let g = load(&ttl);
    let note = "x".repeat(200);
    let budget = QueryBudget {
        max_bytes: Some(800),
        ..QueryBudget::unlimited()
    };
    for (extra, count) in [("", 1), ("(ex:s ex:v1 UNDEF)", 2)] {
        let q = format!(
            "{PFX}SELECT ?v ?note WHERE {{ ?s ex:p ?v .
             VALUES (?s ?v ?note) {{ (ex:s ex:v0 \"{note}\") {extra} (ex:s2 UNDEF UNDEF) }} }}"
        );
        let prev = sip_testing::set_enabled(false);
        let expected = query_with_budget(&g, &q, &budget).unwrap();
        sip_testing::set_enabled(prev);
        assert_eq!(expected.len(), count);
        sip_testing::reset_stats();
        let actual = query_with_budget(&g, &q, &budget).unwrap();
        assert!(!sip_testing::stats().0);
        assert_eq!(sorted_rows(&actual), sorted_rows(&expected));
    }
}

#[test]
fn limit_zero_preserves_temporal_checks_only_for_reached_values() {
    let g = load("ex:a ex:p 1 .");
    let values = r#"VALUES (?s ?d) { (ex:a "1890-01-01"^^xsd:date) }"#;
    let budget = QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..QueryBudget::unlimited()
    };
    for (left, right) in [
        (values, "?s ex:p ?v ."),
        ("?s ex:p ?v .", values),
        (values, "?s ex:missing ?v ."),
    ] {
        let q = format!("{PFX}SELECT * WHERE {{ {left} {right} }} LIMIT 0");
        let error = "query evaluation capacity exceeded (temporal-year)";
        assert_eq!(query_with_budget(&g, &q, &budget).unwrap_err(), error);
        assert_eq!(query_json_with_budget(&g, &q, &budget).unwrap_err(), error);
    }
    let q = format!("{PFX}SELECT * WHERE {{ ?s ex:missing ?v . {values} }} LIMIT 0");
    assert!(query_with_budget(&g, &q, &budget).unwrap().is_empty());
    assert_eq!(
        json_bag(&g, &q, &budget)["results"]["bindings"],
        serde_json::json!([])
    );
}

#[test]
fn capped_empty_bgp_skips_an_over_budget_trailing_table() {
    let g = load("ex:s ex:q 1 . ex:r ex:q 2 .");
    for (table, budget, error) in [
        (
            "VALUES ?s { ex:s ex:r }",
            one_row_budget(),
            "query budget exceeded (max-rows)",
        ),
        (
            "VALUES (?s ?tag) { (ex:s ex:r) (ex:r ex:s) }",
            QueryBudget {
                max_bytes: Some(8),
                ..QueryBudget::unlimited()
            },
            "query budget exceeded (max-bytes)",
        ),
        (
            r#"VALUES (?s ?date) { (ex:s "2200-01-01"^^xsd:date) }"#,
            QueryBudget {
                temporal_year_range: Some((1900, 2100)),
                ..QueryBudget::unlimited()
            },
            "query evaluation capacity exceeded (temporal-year)",
        ),
    ] {
        let body = format!("{{ ?s ex:p ?o {table} }}");
        assert_eq!(
            ask_with_budget(&g, &format!("{PFX}ASK {body}"), &budget),
            Ok(false)
        );
        let q = format!("{PFX}SELECT * WHERE {body} LIMIT 1");
        assert!(query_with_budget(&g, &q, &budget).unwrap().is_empty());
        // A nonempty left side still has to pay for the table.
        let hit = format!("{PFX}ASK {{ ?s ex:q ?o {table} }}");
        assert_eq!(ask_with_budget(&g, &hit, &budget).unwrap_err(), error);
    }
}

#[test]
fn capped_values_reject_a_partial_key_conflict_before_the_product() {
    let g = load(
        "ex:good a ex:Thing ; ex:p ex:ok ; ex:q ex:ok ; ex:r ex:ok ; ex:t ex:ok .
         ex:skip a ex:Thing ; ex:p 1,2,3,4 ; ex:q 1,2,3,4 ; ex:r 1,2,3,4 ; ex:t 1,2,3,4 .",
    );
    let body = "{ ?s a ex:Thing ; ex:p ?p ; ex:q ?q ; ex:r ?r ; ex:t ?t .
                  VALUES (?s ?p) { (ex:skip ex:ok) (ex:good UNDEF) } }";
    sip_testing::reset_stats();
    assert_eq!(ask(&g, &format!("{PFX}ASK {body}")), Ok(true));
    let ask_stats = sip_testing::stats();
    sip_testing::reset_stats();
    let rows = multiset(&g, &format!("SELECT ?s ?p WHERE {body} LIMIT 1"));
    assert_eq!(
        rows,
        vec![vec![
            Some("<http://example.org/good>".into()),
            Some("<http://example.org/ok>".into())
        ]]
    );
    assert_eq!([ask_stats, sip_testing::stats()], [(false, 0, 0); 2]);
}

#[test]
fn selective_seed_restricts_every_prefix_of_an_expanding_chain() {
    let ttl: String = (0..200)
        .map(|i| {
            format!(
                "ex:n{i} ex:follows ex:n{}, ex:n{} ; ex:tag ex:x, ex:y, ex:z . ex:f{i} ex:tag ex:x .\n",
                (i + 1) % 200,
                (i + 2) % 200
            )
        })
        .collect();
    let g = load(&ttl);
    let budget = QueryBudget {
        max_rows: Some(32),
        ..QueryBudget::unlimited()
    };
    let chain = "?u ex:follows ?a . ?a ex:follows ?b . ?b ex:follows ?c . ?c ex:follows ?d .";
    for driver in ["VALUES ?u { ex:n0 }", "BIND(ex:n0 AS ?u)"] {
        let body = format!("{{ {driver} {chain} }}");
        check_join_results(&g, &body, &budget, 16, Some((16, 1)));
    }
    // The tag scan still comes last, but fixing ?u disconnects it.
    // Fixing only the tag leaves the entire leading chain unrestricted.
    for tail in [
        "?u ex:tag ?tag . VALUES ?u { ex:n0 }",
        "?d ex:tag ?tag . VALUES ?tag { ex:x }",
    ] {
        let q = format!("SELECT * WHERE {{ {chain} {tail} }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert!(!sip_testing::stats().0);
    }
}

#[test]
fn selective_pattern_precedes_many_to_many_join_with_or_without_a_budget() {
    // Only q0 has a rank. Seeding ?k first can join every matching ?p with
    // every subject tagged ex:g before checking that last pattern.
    let mut ttl = String::from("ex:q0 ex:rank 1 ; ex:detail 1 . ex:q1 ex:detail 1, 2 .");
    for i in 0..10 {
        ttl.push_str(&format!(
            "ex:p{i} ex:key ex:K; ex:tag ex:g . ex:q{i} ex:key ex:L; ex:tag ex:g . ex:z{i} ex:rank 2; ex:detail 2 ."
        ));
    }
    let g = load(&ttl);
    let bgp = "?p ex:key ?k; ex:tag ?tag . ?q ex:tag ?tag; ex:rank ?rank .";
    let values = "VALUES ?k { ex:K }";
    let budget = QueryBudget {
        max_rows: Some(30),
        ..QueryBudget::unlimited()
    };
    for (left, right) in [
        (bgp, values),
        // A dictionary miss on the first key must not hide the risky second plan.
        (bgp, "VALUES ?k { ex:missing ex:K }"),
        // A third expansion still declines when seeding moves the rank check.
        (bgp, "?q ex:detail ?d . VALUES ?k { ex:K }"),
    ] {
        let q = format!("{PFX}SELECT ?p ?q WHERE {{ {left} {right} }}");
        sip_testing::reset_stats();
        let answer = query_with_budget(&g, &q, &budget).unwrap();
        assert_eq!(answer.len(), 10);
        assert!(!sip_testing::stats().0);
    }
    // Uncapped execution must also keep the original BGP ahead of VALUES.
    // The unseeded BGP produces both sets of tagged subjects before filtering.
    let q = format!("{PFX}SELECT ?p ?q WHERE {{ {bgp} {values} }}");
    sip_testing::reset_stats();
    let trace = sparq_engine::explain_analyze(&g, &q).unwrap();
    let (before_values, _) = trace.split_once("Values  rows=").unwrap();
    assert!(
        before_values
            .lines()
            .any(|line| line.trim_start().starts_with("BGP ") && line.contains("rows=20 ")),
        "{trace}"
    );
    assert!(!sip_testing::stats().0);
}

#[test]
fn small_materialized_side_declines_non_iri_keys() {
    let g = load(
        r#"ex:a ex:p 1 . ex:b ex:p "01"^^xsd:integer . ex:c ex:p 2 .
           ex:d ex:p _:node . ex:e ex:seed _:node ."#,
    );
    for driver in ["BIND(1 AS ?k)", "{ SELECT ?k WHERE {ex:e ex:seed ?k} }"] {
        let q = format!("SELECT ?s ?k WHERE {{ {driver} ?s ex:p ?k }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert_eq!(on.len(), 1);
        assert!(!sip_testing::stats().0, "{driver}");
    }
}

#[test]
fn trailing_values_leave_a_cyclic_bgp_on_the_trie_plan() {
    let g = load("ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:a .");
    for limit in ["", "LIMIT 1"] {
        let q = format!(
            "SELECT ?x ?y WHERE {{
            ?s ex:p ?x . ?x ex:p ?y . ?y ex:p ?s . VALUES ?s {{ ex:a }} }} {limit}"
        );
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert_eq!(on.len(), 1);
        assert!(!sip_testing::stats().0);
    }
}

proptest::proptest! {
    #[test]
    fn declined_bgp_matches_materialize_then_join(
        edges in proptest::collection::vec((0..8u8, 0..3u8, 0..8u8), 0..40),
        values in proptest::collection::vec((0..10u8, 0..4u8, 0..10u8, 0..3u8), 1..10),
        partial in proptest::bool::ANY,
        cap in 1..12usize,
    ) {
        let mut ttl = String::from("ex:s0 ex:p0 ex:s0 . ex:s0 ex:score 0 .");
        for (s, p, o) in edges {
            ttl.push_str(&format!("ex:s{s} ex:p{p} ex:s{o} . ex:s{o} ex:score {o} .\n"));
        }
        let g = load(&ttl);
        let mut table = String::from("VALUES (?s ?p ?n ?tag) { (ex:s0 ex:p0 0 1) (ex:s0 ex:p0 0 1)");
        for (s, p, n, tag) in values {
            let n = if partial && n % 2 == 0 { "UNDEF".into() } else { n.to_string() };
            table.push_str(&format!(" (ex:s{s} ex:p{p} {n} {tag})"));
        }
        table.push('}');
        for bgp in [
            "?s ex:score ?n .",
            "?s ?p ?o . ?o ex:score ?n .",
            "?s ?p ?s . ?s ex:score ?n .",
            // Binding ?s and ?p disconnects the first scan from the other two.
            "?s ?p ?o . ?s ?p ?m . ?m ex:score ?n .",
            // Nested products with a partially bound prefix and a duplicate payload.
            "?s ex:score ?n . ?s ?p ?m . ?s ?p ?o .",
            "?o ?p ?s . ?o ex:score ?n . ?o ?q ?m .",
        ] {
            let q = format!("SELECT ?tag ?n ?s ?p ?o ?q ?m WHERE {{ {bgp} {table} }}");
            sip_testing::reset_stats();
            let (off, on) = on_off(&g, &q);
            proptest::prop_assert_eq!(&on, &off, "{}", q);
            proptest::prop_assert!(on.len() >= 2);
            proptest::prop_assert!(!sip_testing::stats().0);
            // LIMIT without ORDER BY may pick any sub-bag of the full answer.
            // A limit beyond the end must include every duplicate.
            for limit in [cap, off.len() + 1] {
                sip_testing::reset_stats();
                let limited = multiset(&g, &format!("{q} LIMIT {limit}"));
                proptest::prop_assert!(!sip_testing::stats().0);
                proptest::prop_assert_eq!(limited.len(), off.len().min(limit));
                let mut rest = off.iter();
                for row in &limited {
                    proptest::prop_assert!(rest.any(|candidate| candidate == row), "{}", q);
                }
            }
        }
    }
}

proptest::proptest! {
    #[test]
    fn seeded_focus_matches_materialize_then_join(
        edges in proptest::collection::vec((0..8u8, 0..6u8, proptest::bool::ANY), 0..40),
        keys in proptest::collection::vec(0..10u8, 1..=8),
    ) {
        // Leave room for setup even when every generated key is distinct.
        let mut ttl = focus_pairs(2048);
        for (s, v, typed) in edges {
            ttl.push_str(&format!("ex:f{s} ex:p ex:o{v} .\n"));
            if typed {
                ttl.push_str(&format!("ex:o{v} a ex:T .\n"));
            }
        }
        let g = load(&ttl);
        let cells = keys.iter().map(|s| format!("ex:f{s} ")).collect::<String>();
        let q = format!("SELECT ?v ?s WHERE {{ {FOCUS} VALUES ?s {{ {cells} }} }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        proptest::prop_assert_eq!(on, off);
        proptest::prop_assert!(sip_testing::stats().0);
    }
}
