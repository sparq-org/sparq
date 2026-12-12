//! Acceptance tests for sideways information passing (SIP) — correlated
//! graph-pattern join evaluation (bead sq-7d3dj.30.3).
//!
//! When `Join(A, B)` is evaluated and the already-evaluated side `A` is SMALL,
//! the engine evaluates the big child `B` CORRELATED on A's bindings: for each
//! distinct binding of A's variables that are CERTAINLY bound in B (and bound in
//! A), flat BGP scans can use the term id directly. Other eligible patterns
//! use IRI substitution. A trailing VALUES table can also drive a BGP.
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
use sparq_engine::{ask, query, sip_testing};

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
    let mut rows: Vec<Vec<Option<String>>> = r
        .rows
        .iter()
        .map(|row| row.iter().map(|c| c.as_ref().map(|t| t.to_string())).collect())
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

#[test]
fn trailing_values_seed_the_focus_scan_once_per_distinct_key() {
    let mut ttl = String::from("ex:c1 a ex:GraduateCourse . ex:c2 a ex:GraduateCourse .");
    for i in 0..100 {
        ttl.push_str(&format!("ex:s{i} ex:takesCourse ex:c1, ex:c2 .\n"));
    }
    let g = load(&ttl);
    let bgp = "?this ex:takesCourse ?value . ?value a ex:GraduateCourse .";
    for (values, rows, stats) in [
        ("VALUES ?this {ex:s99}", 2, (true, 2, 1)),
        (
            "VALUES (?this ?tag) {(ex:absent 0) (ex:s3 1) (ex:s3 1) (ex:s3 UNDEF) (ex:s4 2)}",
            8,
            (true, 4, 3),
        ),
    ] {
        let q = format!("SELECT * WHERE {{ {bgp} {values} }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert_eq!(on.len(), rows);
        assert_eq!(sip_testing::stats(), stats);
    }
}

#[test]
fn prepared_focus_query_avoids_the_full_intermediate_under_a_row_limit() {
    use sparq_engine::{query_prepared_with_budget, PreparedQuery, QueryBudget};
    let g = load(
        "ex:a ex:p ex:x . ex:b ex:p ex:y . ex:c ex:p ex:z .
         ex:x a ex:T . ex:y a ex:T . ex:z a ex:T .",
    );
    let q = PreparedQuery::parse(&format!(
        "{PFX}SELECT ?s ?v WHERE {{ ?s ex:p ?v . ?v a ex:T }} VALUES ?s {{ ex:c }}"
    ))
    .unwrap();
    let budget = QueryBudget {
        max_rows: Some(1),
        ..QueryBudget::unlimited()
    };
    let previous = sip_testing::set_enabled(false);
    let cold = query_prepared_with_budget(&g, &q, &budget);
    sip_testing::set_enabled(true);
    let seeded = query_prepared_with_budget(&g, &q, &budget);
    sip_testing::set_enabled(previous);
    assert_eq!(cold.unwrap_err(), "query budget exceeded (max-rows)");
    let rows = seeded.unwrap().rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][1].as_ref().unwrap().to_string(),
        "<http://example.org/z>"
    );
}

#[test]
fn budgeted_join_keeps_the_selective_pattern_ahead_of_a_many_to_many_join() {
    use sparq_engine::{query_with_budget, QueryBudget};
    // Only q0 has a rank. Seeding ?k first can join every matching ?p with
    // every subject tagged ex:g before checking that last pattern.
    let mut ttl = String::from("ex:q0 ex:rank 1 .");
    for i in 0..10 {
        ttl.push_str(&format!(
            "ex:p{i} ex:key ex:K; ex:tag ex:g . ex:q{i} ex:key ex:L; ex:tag ex:g . ex:z{i} ex:rank 2 ."
        ));
    }
    let g = load(&ttl);
    let bgp = "?p ex:key ?k; ex:tag ?tag . ?q ex:tag ?tag; ex:rank ?rank .";
    let values = "VALUES ?k { ex:K }";
    let budget = QueryBudget {
        max_rows: Some(30),
        ..QueryBudget::unlimited()
    };
    for (left, right) in [(bgp, values), (values, bgp)] {
        let q = format!("{PFX}SELECT ?p ?q WHERE {{ {left} {right} }}");
        sip_testing::reset_stats();
        let answer = query_with_budget(&g, &q, &budget).unwrap();
        assert_eq!(answer.len(), 10);
        assert!(!sip_testing::stats().0);
    }
}

#[test]
fn small_materialized_side_seeds_exact_non_iri_keys() {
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
        assert_eq!(sip_testing::stats(), (true, 1, 1), "{driver}");
    }
}

#[test]
fn trailing_values_decline_over_the_limit_or_without_a_total_key() {
    let g = load("ex:a ex:p 1 . ex:b ex:p 2 .");
    // Pin both sides of the cutoff independently of the production constant.
    for (column, cells, rows, seeded) in [
        ("?s", "ex:a ".repeat(64), 64, true),
        ("?s", "ex:a ".repeat(65), 65, false),
        ("?s", "ex:a UNDEF".into(), 3, false),
        ("?x", "ex:a".into(), 2, false),
        ("?s", String::new(), 0, false),
    ] {
        let q = format!("SELECT * WHERE {{ ?s ex:p ?v VALUES {column} {{ {cells} }} }}");
        sip_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(on, off);
        assert_eq!(on.len(), rows);
        assert_eq!(sip_testing::stats().0, seeded, "{q}");
    }
}

proptest::proptest! {
    #[test]
    fn seeded_bgp_matches_materialize_then_join(
        edges in proptest::collection::vec((0..8u8, 0..3u8, 0..8u8), 0..40),
        values in proptest::collection::vec((0..10u8, 0..4u8, 0..10u8, 0..3u8), 1..10),
        partial in proptest::bool::ANY,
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
            "?s ?p ?o . ?o ex:score ?n .",
            "?s ?p ?s . ?s ex:score ?n .",
            "?o ?p ?s . ?o ex:score ?n . ?o ?q ?m .",
        ] {
            let q = format!("SELECT ?tag ?n ?s ?p ?o ?q ?m WHERE {{ {bgp} {table} }}");
            sip_testing::reset_stats();
            let (off, on) = on_off(&g, &q);
            proptest::prop_assert_eq!(&on, &off, "{}", q);
            proptest::prop_assert!(on.len() >= 2);
            proptest::prop_assert!(sip_testing::stats().0);
        }
    }
}
