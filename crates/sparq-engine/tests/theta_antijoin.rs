//! Acceptance / witness tests for the correlated (theta) anti-join — the SPARQL
//! negation idiom `OPTIONAL { … FILTER(F) } FILTER(!bound(?nb))` with an OPTIONAL
//! condition `F` that references OUTER variables (SP2Bench q06).
//! (bead sq-7d3dj.30.9)
//!
//! The load-bearing invariant is BAG-SEMANTICS RESULT-EQUIVALENCE with the fast
//! path forced OFF (the cold `Filter{LeftJoin}` plan) vs ON. Every semantic trap
//! from the bead brief has a dedicated witness:
//!
//!   * `q06_shape_equivalence` / `q06_shape_anti_vacuity` — the SP2Bench q06 shape
//!     (documents with no earlier document by the same author): on == off, and the
//!     path FIRED with a collapsed correlated right side.
//!   * `theta_type_error_survives` — a residual `?yr2 < ?yr` that TYPE-ERRORs (a
//!     non-numeric year) must NOT eliminate the outer row (error ⇒ no match).
//!   * `literal_correlation_value_correct` — a correlation var bound to a LITERAL
//!     (the sq-lr2ii value-equality class) must go through the value-correct path,
//!     never the IRI id-seeding fast path; on == off.
//!   * `decline_nb_in_left` — `?nb` also bound on the LEFT side ⇒ not an anti-join
//!     predicate ⇒ decline; the plan is unchanged and correct.
//!   * `multiplicity_preserved` — a surviving outer row with duplicates is emitted
//!     with its original multiplicity, never multiplied by right non-matches.
//!   * `no_correlation_declines` — an OPTIONAL condition with no seedable equality
//!     falls back to the cold plan (still correct).
//!   * `nested_optional_equivalence` — an outer anti-join whose left side itself
//!     contains an OPTIONAL: on == off.
//!   * `randomised_differential` — randomised graphs (correlated + uncorrelated,
//!     error-producing literals) fuzzed against the cold path.
//!   * `public_toggle_and_stats` — the `theta_antijoin_testing` public surface.

use sparq_core::Graph;
use sparq_engine::{query, theta_antijoin_testing};

const PFX: &str = "PREFIX ex: <http://example.org/>\n\
                   PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
                   PREFIX dc: <http://purl.org/dc/elements/1.1/>\n\
                   PREFIX dcterms: <http://purl.org/dc/terms/>\n\
                   PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>\n\
                   PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n\
                   PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n";

fn load(ttl: &str) -> Graph {
    Graph::load_str(&format!("{PFX}{ttl}"), "turtle").expect("test graph")
}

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

/// Runs `q` with the theta anti-join forced OFF then ON, returning both multisets.
fn on_off(g: &Graph, q: &str) -> (Table, Table) {
    theta_variants(|| multiset(g, q))
}

fn theta_variants<T>(run: impl Fn() -> T) -> (T, T) {
    let prev = theta_antijoin_testing::set_enabled(false);
    let off = run();
    theta_antijoin_testing::set_enabled(true);
    let on = run();
    theta_antijoin_testing::set_enabled(prev);
    (off, on)
}

// ── q06 dataset ───────────────────────────────────────────────────────────────
//
// The SP2Bench q06 shape: articles with an issue year and a creator; the query
// finds documents that have NO EARLIER document by the SAME author. Authors are
// IRIs (so the correlation seeds sideways as an IRI); a share of documents are the
// author's earliest (they survive the anti-join).
const Q06_BODY: &str = "\
  ?class rdfs:subClassOf foaf:Document .
  ?document rdf:type ?class .
  ?document dcterms:issued ?yr .
  ?document dc:creator ?author .
  ?author foaf:name ?name
  OPTIONAL {
    ?class2 rdfs:subClassOf foaf:Document .
    ?document2 rdf:type ?class2 .
    ?document2 dcterms:issued ?yr2 .
    ?document2 dc:creator ?author2
    FILTER (?author = ?author2 && ?yr2 < ?yr)
  } FILTER (!bound(?author2))
";

fn q06_dataset() -> Graph {
    let mut ttl = String::from(
        "ex:Article rdfs:subClassOf foaf:Document .\n\
         ex:Book rdfs:subClassOf foaf:Document .\n",
    );
    // 5 authors, each with several documents across distinct years.
    for a in 0..5usize {
        ttl.push_str(&format!("ex:a{a} foaf:name \"Author {a}\" .\n"));
        // Years 2000 + offsets; author a has (a+2) documents.
        for (i, yr) in (0..(a + 2)).map(|i| (i, 2000 + a * 3 + i)).collect::<Vec<_>>() {
            let cls = if i % 2 == 0 { "ex:Article" } else { "ex:Book" };
            ttl.push_str(&format!(
                "ex:d{a}_{i} rdf:type {cls} .\n\
                 ex:d{a}_{i} dcterms:issued \"{yr}\"^^xsd:integer .\n\
                 ex:d{a}_{i} dc:creator ex:a{a} .\n"
            ));
        }
    }
    load(&ttl)
}

#[test]
fn q06_shape_equivalence() {
    let g = q06_dataset();
    // The real q06 projection.
    let (off, on) = on_off(&g, &format!("SELECT ?yr ?name ?document WHERE {{\n{Q06_BODY}\n}}"));
    assert_eq!(off, on, "q06 result differs with theta anti-join on vs off");
    assert!(!on.is_empty(), "q06 fixture must return the earliest document per author");
    // Exactly one earliest document per author (5 authors), each of whom has ≥2 docs.
    assert_eq!(on.len(), 5, "expected one surviving (earliest) document per author");
}

#[test]
fn q06_shape_anti_vacuity() {
    let g = q06_dataset();
    let sel = format!("SELECT ?yr ?name ?document WHERE {{\n{Q06_BODY}\n}}");
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let _ = query(&g, &format!("{PFX}{sel}")).expect("query");
    let (fired, correlated_rows, bindings) = theta_antijoin_testing::stats();
    assert!(fired, "theta anti-join did not fire on the q06 shape");
    assert!(bindings >= 1, "no distinct correlations were evaluated");
    // Anti-vacuity: seeding COLLAPSED the correlated right side. Each of the
    // `bindings` correlations seeds `?author2 := <that author>` so it returns only
    // that author's documents; a BLIND (unseeded) evaluation of the same right side
    // would return the whole 20-document `class ∩ issued ∩ creator` relation for
    // EVERY correlation, i.e. `bindings * 20`. The seeded total must be far smaller.
    let blind_total = bindings * 20;
    assert!(
        correlated_rows * 2 < blind_total,
        "correlated right side did not collapse: correlated={} blind={}",
        correlated_rows,
        blind_total
    );
}

#[test]
fn theta_type_error_survives() {
    // A residual `?yr2 < ?yr` where one document's year is a NON-NUMERIC literal:
    // the comparison TYPE-ERRORs, so that inner row does NOT match, so the outer row
    // must SURVIVE the anti-join — never be eliminated by an error. on == off pins it.
    let g = load(
        "ex:Article rdfs:subClassOf foaf:Document .
         ex:a0 foaf:name \"A\" .
         ex:d0 rdf:type ex:Article . ex:d0 dcterms:issued \"2001\"^^xsd:integer . ex:d0 dc:creator ex:a0 .
         ex:d1 rdf:type ex:Article . ex:d1 dcterms:issued \"not-a-year\" . ex:d1 dc:creator ex:a0 .",
    );
    let (off, on) = on_off(&g, &format!("SELECT ?document ?yr WHERE {{\n{Q06_BODY}\n}}"));
    assert_eq!(off, on, "type-error residual eliminated a row (must survive)");
    // d0 (year 2001) has no EARLIER same-author doc that compares numerically (d1's
    // year is non-numeric → error → no match) so d0 survives; d1 (non-numeric year)
    // also survives (its ?yr errors in every comparison). Both must be present.
    assert_eq!(on.len(), 2, "both documents must survive the error-producing residual");
}

#[test]
fn literal_correlation_value_correct() {
    // The correlation variable binds a LITERAL, not an IRI. The value-equality class
    // (sq-lr2ii): `"1"^^xsd:integer` and `"01"^^xsd:integer` are `=` but NOT
    // sameTerm. The IRI id-seeding fast path would MISS the value-equal-but-not-
    // identical partner and spuriously KEEP a row; the value-correct path must drop
    // it. Correlate on a shared integer KEY that appears in two lexical forms.
    let g = load(
        "ex:d0 ex:key \"1\"^^xsd:integer .   ex:d0 ex:rank \"5\"^^xsd:integer .
         ex:d1 ex:key \"01\"^^xsd:integer .  ex:d1 ex:rank \"3\"^^xsd:integer .
         ex:d2 ex:key 2 . ex:d2 ex:rank 1 .",
    );
    // Anti-join: a document with NO other document of the SAME key value and a lower
    // rank. d0 (key=1, rank=5) and d1 (key=01≡1, rank=3): d1's rank 3 < d0's rank 5,
    // and key 01 = key 1 by value, so d0 is eliminated (there IS an earlier one). d1
    // survives (no key-equal doc with rank < 3). A term-identity probe on "1" vs "01"
    // would wrongly keep d0.
    let q = "SELECT ?d ?k WHERE {
        ?d ex:key ?k . ?d ex:rank ?r
        OPTIONAL {
          ?d2 ex:key ?k2 . ?d2 ex:rank ?r2
          FILTER (?k = ?k2 && ?r2 < ?r)
        } FILTER(!bound(?k2))
    }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "literal value-equality correlation differs on vs off");
    // Skipping the key recheck would let the lower-ranked d2 eliminate d1.
    let docs: Vec<_> = on.iter().map(|row| row[0].as_deref().unwrap()).collect();
    assert_eq!(docs, ["<http://example.org/d1>", "<http://example.org/d2>"]);
}

#[test]
fn decline_nb_in_left() {
    // `?author2` (the !bound witness) is ALSO bound on the LEFT side. Then
    // `!bound(?author2)` is NOT the anti-join predicate — the shape must DECLINE and
    // the plain `Filter{LeftJoin}` plan must run. on == off proves equivalence.
    let g = load(
        "ex:Article rdfs:subClassOf foaf:Document .
         ex:a0 foaf:name \"A\" .
         ex:d0 rdf:type ex:Article . ex:d0 dcterms:issued \"2001\"^^xsd:integer . ex:d0 dc:creator ex:a0 .
         ex:d0 ex:coauthor ex:a0 .",
    );
    // ?author2 appears on the left via `?document ex:coauthor ?author2` — so it is
    // certainly bound before the OPTIONAL, and `!bound(?author2)` is never true.
    let q = "SELECT ?document WHERE {
        ?class rdfs:subClassOf foaf:Document .
        ?document rdf:type ?class .
        ?document dcterms:issued ?yr .
        ?document dc:creator ?author .
        ?document ex:coauthor ?author2 .
        ?author foaf:name ?name
        OPTIONAL {
          ?document2 dcterms:issued ?yr2 .
          ?document2 dc:creator ?author2
          FILTER (?author = ?author2 && ?yr2 < ?yr)
        } FILTER(!bound(?author2))
    }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "decline path (?nb bound on left) differs on vs off");
    // ?author2 is always bound (coauthor), so !bound is never satisfied → no rows.
    assert!(on.is_empty(), "!bound(?author2) can never hold when ?author2 is left-bound");
}

#[test]
fn multiplicity_preserved() {
    // A surviving outer row that has DUPLICATE left multiplicity (via a UNION of two
    // identical branches) must be emitted exactly that many times — the anti-join
    // never multiplies by (or collapses due to) right non-matches.
    let g = load(
        "ex:a0 foaf:name \"A\" .
         ex:d0 ex:tag ex:t . ex:d0 dcterms:issued \"2001\"^^xsd:integer . ex:d0 dc:creator ex:a0 .",
    );
    let q = "SELECT ?document WHERE {
        { { ?document ex:tag ex:t } UNION { ?document ex:tag ex:t } }
        ?document dcterms:issued ?yr .
        ?document dc:creator ?author
        OPTIONAL {
          ?document2 dcterms:issued ?yr2 .
          ?document2 dc:creator ?author2
          FILTER (?author = ?author2 && ?yr2 < ?yr)
        } FILTER(!bound(?author2))
    }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "multiplicity differs on vs off");
    // Two identical UNION branches → the single surviving document appears TWICE.
    assert_eq!(on.len(), 2, "duplicate left multiplicity not preserved");
}

#[test]
fn no_correlation_declines() {
    // An OPTIONAL condition with NO seedable `?outer = ?inner` equality — only an
    // inequality that does not correlate. The path declines (no SIP to do); the cold
    // plan must produce the correct anti-join answer regardless. on == off.
    let g = load(
        "ex:a0 foaf:name \"A\" .
         ex:d0 dcterms:issued \"2001\"^^xsd:integer . ex:d0 dc:creator ex:a0 .
         ex:d1 dcterms:issued \"1999\"^^xsd:integer . ex:d1 dc:creator ex:a0 .",
    );
    let q = "SELECT ?document WHERE {
        ?document dcterms:issued ?yr . ?document dc:creator ?author
        OPTIONAL {
          ?document2 dcterms:issued ?yr2
          FILTER (?yr2 < ?yr)
        } FILTER(!bound(?document2))
    }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "no-correlation decline path differs on vs off");
}

#[test]
fn nested_optional_equivalence() {
    // The outer anti-join's LEFT side itself contains an OPTIONAL — the recogniser
    // evaluates the left verbatim, so nesting must stay equivalent. on == off.
    let g = q06_dataset();
    let q = "SELECT ?document ?name ?extra WHERE {
           ?class rdfs:subClassOf foaf:Document .
           ?document rdf:type ?class .
           ?document dcterms:issued ?yr .
           ?document dc:creator ?author .
           ?author foaf:name ?name
           OPTIONAL { ?document ex:extra ?extra }
           OPTIONAL {
             ?class2 rdfs:subClassOf foaf:Document .
             ?document2 rdf:type ?class2 .
             ?document2 dcterms:issued ?yr2 .
             ?document2 dc:creator ?author2
             FILTER (?author = ?author2 && ?yr2 < ?yr)
           } FILTER(!bound(?author2))
         }";
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "nested-OPTIONAL left side differs on vs off");
}

#[test]
fn partially_bound_shared_var_fill_through() {
    // WITNESS for the reviewer's counterexample (PR #1786): a shared join var `?s` is
    // bound only PARTIALLY on the left (an OPTIONAL inside A leaves it unbound for
    // `ex:d0`) but is CERTAIN in B, and the residual references it via `BOUND(?s)`.
    //
    // The cold `left_outer_join` builds the condition row via `merge_rows`, which FILLS
    // the left-unbound `?s` from the right, so `BOUND(?s)` is true, the inner matches,
    // and `ex:d0` is ELIMINATED (0 rows). The fast path previously sourced `?s` from the
    // left ONLY, saw UNBOUND → error → no match → `ex:d0` SPURIOUSLY SURVIVED (1 row).
    // The `MergeSrc::LeftThenRight` fill-through makes the fast path mirror `merge_rows`;
    // on == off pins it. This test is RED on the pre-fix code (fast=1 row, cold=0). It is
    // load-bearing that the fast path actually FIRES on this shape (asserted below).
    let g = load(
        "ex:d0 ex:p ex:val0 .
         ex:x0 ex:owner ex:s_any . ex:x0 ex:val ex:val0 . ex:x0 ex:mark ex:m .",
    );
    let q = "SELECT ?d WHERE {
        ?d ex:p ?v .
        OPTIONAL { ?d ex:q ?s }                # ?s partially bound in A (unbound for ex:d0)
        OPTIONAL {
          ?x ex:owner ?s .                     # ?s shared with A, certain in B
          ?x ex:val ?inner .
          ?x ex:mark ?nb .
          FILTER (?v = ?inner && BOUND(?s))    # residual references the shared var
        } FILTER(!bound(?nb))
      }";
    let (off, on) = on_off(&g, q);
    assert_eq!(
        off, on,
        "partially-bound shared var: fast path diverged from cold (fill-through bug)"
    );
    // The cold plan eliminates ex:d0 (fill-through makes BOUND(?s) true) ⇒ 0 rows.
    assert!(off.is_empty(), "cold plan must eliminate ex:d0 (0 rows), got {:?}", off);
    // And the fast path must have actually FIRED on this shape (otherwise the test is
    // vacuous — it would trivially match the cold path by falling back).
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let _ = query(&g, &format!("{PFX}{q}")).expect("query");
    let (fired, _rows, _bindings) = theta_antijoin_testing::stats();
    assert!(fired, "theta anti-join did not fire on the partially-bound-shared-var shape");
}

#[test]
fn hash_path_large_cardinality_equivalence() {
    // > SIP_MAX_SMALL_ROWS (64) distinct IRI correlations forces the HASH anti-join
    // strategy (evaluate B once, partition by ?inner). Must equal the cold path AND
    // the SIP-seed path. 200 authors, each with 3 documents at distinct years.
    let mut ttl = String::from("ex:Article rdfs:subClassOf foaf:Document .\n");
    for a in 0..200usize {
        ttl.push_str(&format!("ex:a{} foaf:name \"A{}\" .\n", a, a));
        for i in 0..3usize {
            let yr = 2000 + i;
            ttl.push_str(&format!(
                "ex:d{}_{} rdf:type ex:Article . ex:d{}_{} dcterms:issued \"{}\"^^xsd:integer . ex:d{}_{} dc:creator ex:a{} .\n",
                a, i, a, i, yr, a, i, a
            ));
        }
    }
    let g = load(&ttl);
    let (off, on) = on_off(&g, &format!("SELECT ?document ?yr ?name WHERE {{\n{Q06_BODY}\n}}"));
    assert_eq!(off, on, "hash-path large-cardinality differs from cold path");
    // One earliest document per author.
    assert_eq!(on.len(), 200, "one surviving earliest document per author");
    // Confirm the hash path actually fired (>64 distinct correlations).
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let _ = query(&g, &format!("{PFX}SELECT ?document WHERE {{\n{Q06_BODY}\n}}")).unwrap();
    let (fired, _rows, bindings) = theta_antijoin_testing::stats();
    assert!(fired && bindings > 64, "expected the hash strategy (>64 correlations): {}", bindings);
}

#[test]
fn blank_node_correlation_equivalence() {
    // The REAL SP2Bench q06 shape correlates on `?author`, which is a BLANK NODE (the
    // dataset's `dc:creator` targets are mostly blank-node persons). Per SPARQL 1.1
    // §17.4.1.7 (RDFterm-equal), `=` on two DISTINCT non-literal terms (here blank nodes)
    // returns FALSE — a type error arises only when BOTH arguments are literals — and
    // FALSE and error both mean NO MATCH under the anti-join, so an anti-join match
    // requires the SAME blank node. The id-bucket probe reproduces this exactly (same id =
    // match; different id = no match = survive). Uses >64 distinct authors → the hash path.
    let mut ttl = String::from("ex:Article rdfs:subClassOf foaf:Document .\n");
    for a in 0..80usize {
        // Each author is a BLANK NODE with a name; give each 2 documents at years a, a+1.
        for i in 0..2usize {
            let yr = 2000 + i;
            ttl.push_str(&format!(
                "ex:d{}_{} rdf:type ex:Article . ex:d{}_{} dcterms:issued \"{}\"^^xsd:integer . ex:d{}_{} dc:creator _:auth{} .\n",
                a, i, a, i, yr, a, i, a
            ));
        }
        ttl.push_str(&format!("_:auth{} foaf:name \"Author {}\" .\n", a, a));
    }
    let g = load(&ttl);
    let (off, on) = on_off(&g, &format!("SELECT ?document ?yr ?name WHERE {{\n{Q06_BODY}\n}}"));
    assert_eq!(off, on, "blank-node correlation differs on vs off");
    // One earliest document per author (80 authors).
    assert_eq!(on.len(), 80, "one surviving earliest document per blank-node author");
    // The hash path with blank-node keys fired.
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let _ = query(&g, &format!("{PFX}SELECT ?document WHERE {{\n{Q06_BODY}\n}}")).unwrap();
    let (fired, _rows, bindings) = theta_antijoin_testing::stats();
    assert!(fired && bindings > 64, "expected hash path on blank-node keys: {}", bindings);
}

// ── sq-3cmr4: sameTerm-correlated and IN-correlated OPTIONAL conditions ──────────
//
// The detector now recognises `sameTerm(?a, ?b)` and single-variable `?a IN (?b)` as
// correlation conjuncts, alongside value `=`. The load-bearing soundness point: `=`,
// `sameTerm` and id-equality are DIFFERENT relations on value-equal id-distinct literals
// (`"1"^^xsd:integer` vs `"01"^^xsd:integer` are `=` but NOT `sameTerm`).

/// Returns `(fired, distinct_correlations)` for `q` with the anti-join forced ON.
fn fired_stats(g: &Graph, q: &str) -> (bool, usize) {
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let _ = query(g, &format!("{PFX}{q}")).expect("query");
    let (fired, _rows, bindings) = theta_antijoin_testing::stats();
    (fired, bindings)
}

#[test]
fn sameterm_correlation_equivalence_and_fires() {
    // IRI-keyed q06 shape, but the OPTIONAL condition uses `sameTerm(?author, ?author2)`
    // instead of `=`. For IRI authors sameTerm ≡ `=`, so the result is the SAME q06 answer
    // (one earliest doc per author) AND the anti-join must FIRE (the new sameTerm arm).
    let g = q06_dataset();
    let body = Q06_BODY.replace("?author = ?author2", "sameTerm(?author, ?author2)");
    let sel = format!("SELECT ?document ?yr ?name WHERE {{\n{body}\n}}");
    let (off, on) = on_off(&g, &sel);
    assert_eq!(off, on, "sameTerm-correlated q06 differs on vs off");
    assert_eq!(on.len(), 5, "one surviving earliest document per author");
    let (fired, bindings) = fired_stats(&g, &sel);
    assert!(fired && bindings >= 1, "sameTerm correlation did not fire: {}", bindings);
}

#[test]
fn sameterm_vs_eq_diverge_on_value_equal_literals() {
    // THE non-vacuity red→green witness for the sameTerm arm. `"1"^^xsd:integer` and
    // `"01"^^xsd:integer` are value-`=` but NOT sameTerm (distinct lexical forms). The
    // `=`-correlated anti-join ELIMINATES d0 (there IS an earlier value-equal-key doc d1
    // with lower rank); the `sameTerm`-correlated anti-join KEEPS d0 (no earlier doc with
    // the IDENTICAL key term). If the sameTerm arm wrongly re-used the `=` recheck, both
    // would give the same answer and this test would fail. on == off pins each relation.
    let g = load(
        "ex:d0 ex:key \"1\"^^xsd:integer .   ex:d0 ex:rank \"5\"^^xsd:integer .
         ex:d1 ex:key \"01\"^^xsd:integer .  ex:d1 ex:rank \"3\"^^xsd:integer .",
    );
    let q_tmpl = |rel: &str| {
        format!(
            "SELECT ?d ?k WHERE {{
               ?d ex:key ?k . ?d ex:rank ?r
               OPTIONAL {{
                 ?d2 ex:key ?k2 . ?d2 ex:rank ?r2
                 FILTER ({rel} && ?r2 < ?r)
               }} FILTER(!bound(?k2))
             }}"
        )
    };
    // `=`: value-equality — d0 is eliminated (d1 is an earlier value-equal-key doc), d1 survives.
    let (eq_off, eq_on) = on_off(&g, &q_tmpl("?k = ?k2"));
    assert_eq!(eq_off, eq_on, "eq correlation differs on vs off");
    assert_eq!(eq_on.len(), 1, "under `=` only d1 survives");
    assert_eq!(eq_on[0][0].as_deref(), Some("<http://example.org/d1>"));
    // `sameTerm`: term-identity — "1" and "01" are DISTINCT terms, so neither doc has an
    // earlier same-TERM-key partner: BOTH survive. The divergence from `=` is the witness.
    let (st_off, st_on) = on_off(&g, &q_tmpl("sameTerm(?k, ?k2)"));
    assert_eq!(st_off, st_on, "sameTerm correlation differs on vs off");
    assert_eq!(st_on.len(), 2, "under sameTerm BOTH docs survive (distinct key terms)");
    assert_ne!(eq_on.len(), st_on.len(), "= and sameTerm MUST diverge on value-equal literals");
}

#[test]
fn sameterm_literal_hash_path_equivalence() {
    // sameTerm correlation on a LITERAL key, at hash-path cardinality (>64 distinct keys).
    // Under `=` a literal key takes the value-correct scan; under sameTerm a literal key is
    // ITSELF id-probeable (id-equality IS sameTerm), so the id-bucket probe fires. Both must
    // equal the cold path. Each "author" here is a distinct string literal name.
    let mut ttl = String::new();
    for a in 0..90usize {
        for i in 0..2usize {
            let yr = 2000 + i;
            ttl.push_str(&format!(
                "ex:d{}_{} ex:name \"Name{}\" . ex:d{}_{} ex:yr \"{}\"^^xsd:integer .\n",
                a, i, a, a, i, yr
            ));
        }
    }
    let g = load(&ttl);
    let body = "\
      ?doc ex:name ?nm . ?doc ex:yr ?yr
      OPTIONAL {
        ?doc2 ex:name ?nm2 . ?doc2 ex:yr ?yr2
        FILTER (sameTerm(?nm, ?nm2) && ?yr2 < ?yr)
      } FILTER(!bound(?nm2))";
    let sel = format!("SELECT ?doc ?yr WHERE {{\n{body}\n}}");
    let (off, on) = on_off(&g, &sel);
    assert_eq!(off, on, "sameTerm literal hash-path differs from cold path");
    assert_eq!(on.len(), 90, "one surviving earliest doc per literal name");
    let (fired, bindings) = fired_stats(&g, &sel);
    assert!(fired && bindings > 64, "expected hash path on literal sameTerm keys: {}", bindings);
}

#[test]
fn hash_value_comparisons_include_rows_outside_identity_buckets() {
    // All right keys are value-equal to left keys, but have distinct IDs.
    let mut ttl = String::new();
    let mut all = Table::new();
    for i in 1..=65 {
        ttl.push_str(&format!(
            "ex:d{i} ex:left {i} . ex:w{i} ex:right \"0{i}\"^^xsd:integer .\n"
        ));
        all.push(vec![Some(format!("<http://example.org/d{i}>"))]);
    }
    all.sort();
    let g = load(&ttl);
    let none = Table::new();
    for (relation, expected) in [
        ("sameTerm(?a, ?b)", &all),
        ("?a = ?b", &none),
        ("?a IN (?b)", &none),
    ] {
        let q = format!(
            "SELECT ?d {{
                ?d ex:left ?a
                OPTIONAL {{ ?w ex:right ?b FILTER({relation}) }}
                FILTER(!bound(?w))
            }}"
        );
        theta_antijoin_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(
            theta_antijoin_testing::stats(),
            (true, 65, 65),
            "{relation}"
        );
        assert_eq!(on, off, "{relation}");
        assert_eq!(&on, expected, "{relation}");
    }
}

fn assert_small_term_seed(first: &str, second: &str, identical: bool) {
    let mut ttl = format!(
        "ex:d0 ex:selected true; ex:key {first}; ex:rank 5 .
         ex:d1 ex:selected true; ex:key {second}; ex:rank 3 .\n"
    );
    for i in 0..20 {
        ttl.push_str(&format!("ex:noise{i} ex:key \"noise{i}\"; ex:rank 1 .\n"));
    }
    let g = load(&ttl);
    let q = "SELECT ?d WHERE {
        ?d ex:selected true; ex:key ?k; ex:rank ?r
        OPTIONAL {
          ?d2 ex:key ?k2; ex:rank ?r2
          FILTER (sameTerm(?k, ?k2) && ?r2 < ?r && (isLiteral(?k2) || isBlank(?k2)))
        } FILTER(!bound(?k2))
    }";
    theta_antijoin_testing::reset_stats();
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on, "sameTerm seed differs for {first} / {second}");
    let expected = if identical {
        vec![vec![Some("<http://example.org/d1>".to_string())]]
    } else {
        vec![
            vec![Some("<http://example.org/d0>".to_string())],
            vec![Some("<http://example.org/d1>".to_string())],
        ]
    };
    assert_eq!(on, expected, "term identity changed for {first} / {second}");
    // The seeded child returns just the selected documents across all groups.
    // An unseeded scan would include every noise document for each key.
    assert_eq!(
        theta_antijoin_testing::stats(),
        (true, 2, if identical { 1 } else { 2 })
    );
}

#[test]
fn sameterm_small_literal_seed_preserves_term_identity() {
    for (first, second, identical) in [
        ("\"1\"^^xsd:integer", "\"01\"^^xsd:integer", false),
        ("\"1\"^^xsd:integer", "\"1.0\"^^xsd:decimal", false),
        ("\"hello\"", "\"hello\"^^xsd:string", true),
        ("\"hello\"@EN", "\"hello\"@en", true),
        ("\"hello\"@en", "\"hello\"@fr", false),
    ] {
        assert_small_term_seed(first, second, identical);
    }
}

#[test]
fn sameterm_small_blank_seed_preserves_term_identity() {
    assert_small_term_seed("_:shared", "_:shared", true);
    assert_small_term_seed("_:first", "_:second", false);
}

#[test]
fn sameterm_small_blank_subject_seed_keeps_query_blank_scope() {
    let g = load(
        "_:a ex:selected true; ex:rank 5; ex:next _:b .
         _:b ex:selected true; ex:rank 3; ex:next _:a .
         _:other ex:rank 1; ex:next _:a .",
    );
    let q = "SELECT ?r WHERE {
        ?k ex:selected true; ex:rank ?r
        OPTIONAL {
          ?k2 ex:rank ?r2; ex:next _:queryBlank .
          _:queryBlank ex:rank ?r3
          FILTER (sameTerm(?k, ?k2) && ?r2 < ?r)
        } FILTER(!bound(?k2))
    }";
    theta_antijoin_testing::reset_stats();
    let (off, on) = on_off(&g, q);
    assert_eq!(off, on);
    assert_eq!(on.len(), 2, "both distinct blank subjects must survive");
    assert_eq!(theta_antijoin_testing::stats(), (true, 2, 2));
}

#[test]
fn sameterm_small_mixed_keys_seed_every_occurrence() {
    let g = load(
        r#"ex:d ex:key "a"; ex:owner _:a .
           ex:x ex:key "a"; ex:owner _:a; ex:mirror "a" .
           ex:y ex:key "a"; ex:owner _:b; ex:mirror "a" .
           ex:z ex:key "a"; ex:owner _:a; ex:mirror "b" ."#,
    );
    let q = "SELECT ?k WHERE {
        ex:d ex:key ?k; ex:owner ?owner
        OPTIONAL {
          ?w ex:key ?inner; ex:owner ?other; ex:mirror ?inner
          FILTER(sameTerm(?inner, ?k) && ?owner = ?other && isBlank(?other))
        } FILTER(!bound(?w))
    }";
    theta_antijoin_testing::reset_stats();
    let (off, on) = on_off(&g, q);
    assert_eq!(on, off);
    assert!(on.is_empty());
    assert_eq!(theta_antijoin_testing::stats(), (true, 1, 1));
}

#[test]
fn sameterm_small_local_miss_and_conflicting_keys() {
    let g = load(r#"ex:d ex:key ex:a, ex:b, "b" ."#);
    // A later constraint on the same inner slot must not overwrite the first.
    // The absent literal has a query-local id and cannot match a graph row.
    let q = r#"SELECT ?a WHERE {
        VALUES (?a ?b) { (ex:a ex:b) ("missing" "b") ("b" "b") }
        OPTIONAL {
          ?w ex:key ?k FILTER(sameTerm(?a, ?k) && sameTerm(?b, ?k))
        } FILTER(!bound(?w))
    }"#;
    theta_antijoin_testing::reset_stats();
    let (off, on) = on_off(&g, q);
    assert_eq!(on, off);
    assert_eq!(
        on,
        vec![
            vec![Some("\"missing\"".to_owned())],
            vec![Some("<http://example.org/a>".to_owned())]
        ]
    );
    assert_eq!(theta_antijoin_testing::stats(), (true, 2, 3));
    let trace = sparq_engine::explain_analyze(&g, &format!("{PFX}{q}")).unwrap();
    assert!(
        trace
            .lines()
            .any(|l| l.trim_start().starts_with("BGP") && l.contains("rows=0 ")),
        "{trace}"
    );
}

#[test]
fn sameterm_small_seed_respects_scope_and_triple_terms() {
    let g = load(
        r#"ex:d0 ex:key "hello"; ex:rank 5 .
           ex:d1 ex:key "hello"; ex:rank 3 .
           ex:other ex:key "other"; ex:rank 1 .
           ex:d1 ex:fact <<( ex:x ex:rank 7 )>> .
           ex:other ex:fact <<( ex:y ex:rank 1 )>> ."#,
    );
    // The global winner has a different key. Seeding below LIMIT would
    // incorrectly pick d1 and eliminate d0, just as the flat BGP does.
    for (right, survives, rows) in [
        ("?d2 ex:key ?k2; ex:rank ?r2", false, 2),
        // Only the unrelated key has a lower rank inside its triple term.
        ("?d2 ex:key ?k2; ex:fact <<( ?x ex:rank ?r2 )>>", true, 2),
        (
            "{ SELECT ?k2 ?r2 WHERE { ?d2 ex:key ?k2; ex:rank ?r2 } ORDER BY ?r2 LIMIT 1 }",
            true,
            1,
        ),
    ] {
        let q = format!(
            "SELECT ?d WHERE {{
            VALUES ?d {{ ex:d0 }} ?d ex:key ?k; ex:rank ?r
            OPTIONAL {{ {right} FILTER (sameTerm(?k, ?k2) && ?r2 < ?r) }}
            FILTER(!bound(?k2))
        }}"
        );
        theta_antijoin_testing::reset_stats();
        let (off, on) = on_off(&g, &q);
        assert_eq!(off, on);
        if survives {
            assert_eq!(on, vec![vec![Some("<http://example.org/d0>".to_owned())]]);
        } else {
            assert!(on.is_empty());
        }
        assert_eq!(theta_antijoin_testing::stats(), (true, rows, 1));
    }
}

#[test]
fn sameterm_seed_respects_captured_operand() {
    for (stored, captured) in [(r#""a""#, r#""b""#), ("ex:a", "ex:b")] {
        let g = load(&format!("ex:d ex:key {stored} ."));
        let q = format!(
            "SELECT ?k2 WHERE {{
            VALUES ?k2 {{ {captured} }}
            FILTER EXISTS {{
                ?d ex:key ?k
                OPTIONAL {{ ?w ex:key ?k2 FILTER(sameTerm(?k, ?k2)) }}
                FILTER(!bound(?w))
            }}
        }}"
        );
        let (off, on) = on_off(&g, &q);
        assert_eq!(off.len(), 1);
        assert_eq!(on, off, "captured {captured}");
    }
}

#[test]
fn sameterm_seed_keeps_temporal_capacity_checks() {
    let mut ttl = String::from(r#"ex:d ex:key "3000-01-01T00:00:00Z"^^xsd:dateTime ."#);
    let budget = sparq_engine::QueryBudget {
        temporal_year_range: Some((1900, 2100)),
        ..sparq_engine::QueryBudget::unlimited()
    };
    let q = format!(
        "{PFX}SELECT ?d {{
        ?d ex:key ?k OPTIONAL {{ ?w ex:key ?k2 FILTER(sameTerm(?k, ?k2)) }}
        FILTER(!bound(?k2))
    }}"
    );
    // Both the small seed and the large hash probe can elide the comparison.
    for large in [false, true] {
        if large {
            for i in 0..70 {
                ttl.push_str(&format!("\nex:d{i} ex:key {i} ."));
            }
        }
        let g = load(&ttl);
        let (off, on) = theta_variants(|| sparq_engine::query_with_budget(&g, &q, &budget));
        let error = off.unwrap_err();
        assert!(error.contains("temporal-year"));
        assert_eq!(on.unwrap_err(), error);
    }
}

#[test]
fn theta_preserves_numeric_capacity_errors_on_mixed_terms() {
    use sparq_engine::{EvaluationCapacity, PreparedQuery, QueryBudget, QueryFailure};

    let budget = QueryBudget {
        strict_numeric_capacity: true,
        ..QueryBudget::unlimited()
    };
    let mut ttl = String::from(
        r#"ex:d ex:key "s"; ex:owner _:a .
           ex:w ex:key2 "s"; ex:owner2 "9223372036854775808"^^xsd:integer ."#,
    );
    // A blank node probe could skip the checked numeric operand on either strategy.
    for large in [false, true] {
        if large {
            for i in 0..64 {
                ttl.push_str(&format!("\nex:d{i} ex:key \"s\"; ex:owner _:b{i} ."));
            }
        }
        let g = load(&ttl);
        for cond in ["sameTerm(?k, ?k2) && ?b = ?b2", "?b = ?b2", "?b IN (?b2)"] {
            let q = PreparedQuery::parse(&format!(
                "{PFX}SELECT ?d {{
                    ?d ex:key ?k; ex:owner ?b
                    OPTIONAL {{ ?w ex:key2 ?k2; ex:owner2 ?b2 FILTER({cond}) }}
                    FILTER(!bound(?w))
                }}"
            ))
            .unwrap();
            let (off, on) = theta_variants(|| {
                sparq_engine::query_prepared_with_budget_detailed(&g, &q, &budget)
            });
            let expected = QueryFailure::Capacity(EvaluationCapacity::NumericRepresentation);
            assert_eq!(off.unwrap_err(), expected, "{cond}");
            assert_eq!(on.unwrap_err(), expected, "{cond}");
        }
    }
}

fn candidate_order_graph() -> Graph {
    load(
        r#"ex:a ex:key "K" . ex:b ex:key "K" .
           ex:b ex:p ex:x . ex:a ex:p ex:y .
           ex:x ex:q 1 . ex:y ex:q 2 .
           ex:c ex:key "L"; ex:p ex:z ."#,
    )
}

#[test]
fn theta_preserves_hard_errors_in_nested_conditions() {
    let g = candidate_order_graph();
    // Swap which candidate succeeds. With ?w = ?w both candidates succeed
    // and the OR must short-circuit without raising the error at all.
    for success in ["ex:b", "ex:a", "?w"] {
        for (expr, diagnostic) in [
            ("ex:missing(?rank)", "unsupported SPARQL function"),
            ("xsd:integer()", "unsupported SPARQL function"),
            ("xsd:integer(?rank, 0)", "unsupported SPARQL function"),
            ("xsd:unknown(?rank)", "unsupported SPARQL function"),
            (
                "isLiteral(ex:missing(?rank))",
                "unsupported SPARQL function",
            ),
            (
                "EXISTS { ?o ex:q+ <<( ?j ex:p ex:v )>> }",
                "variable where a term was expected",
            ),
            #[cfg(not(feature = "regex"))]
            ("REGEX(STR(?rank), '1')", "unsupported SPARQL function"),
            #[cfg(not(feature = "digest"))]
            ("SHA256(STR(?rank)) = ''", "unsupported SPARQL function"),
        ] {
            let q = format!(
                r#"{PFX}SELECT ?k {{
                    VALUES ?k {{ "K" }}
                    OPTIONAL {{
                        ?w ex:key ?k2; ex:p ?v . ?v ex:q ?rank
                        FILTER(sameTerm(?k, ?k2) && (?w = {success} || {expr}))
                    }}
                    FILTER(!bound(?w))
                }}"#
            );
            let (off, on) = theta_variants(|| query(&g, &q));
            if success == "?w" {
                assert!(off.unwrap().rows.is_empty());
                assert!(on.unwrap().rows.is_empty());
                continue;
            }
            let error = off.unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
            assert_eq!(on.unwrap_err(), error, "{success} / {expr}");
        }
    }
}

// Give each execution a fresh callback that fails only on its first lookup.
fn with_transient_lookup(g: &Graph, q: &str) -> (Table, Vec<String>) {
    use std::sync::{Arc, Mutex};

    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&calls);
    let mut registry = sparq_engine::FunctionRegistry::new();
    registry.register("http://example.org/resolve", move |args| {
        let mut seen = seen.lock().unwrap();
        seen.push(args[0].to_string());
        if seen.len() == 1 {
            return Err("transient lookup failure".into());
        }
        Ok(oxrdf::Literal::from(true).into())
    });
    let rows = sparq_engine::with_functions(&registry, || multiset(g, q));
    let calls = calls.lock().unwrap().clone();
    (rows, calls)
}

#[test]
fn sameterm_seed_preserves_extension_candidate_order() {
    let g = candidate_order_graph();
    let q = r#"SELECT ?k {
        VALUES ?k { "K" }
        OPTIONAL {
            ?w ex:key ?k2; ex:p ?v . ?v ex:q ?rank
            FILTER(sameTerm(?k, ?k2) && ex:resolve(?rank) && ?rank = 1)
        }
        FILTER(!bound(?w))
    }"#;
    let (off, on) = theta_variants(|| with_transient_lookup(&g, q));
    assert_eq!(off.1.len(), 2);
    assert!(off.0.is_empty());
    assert_eq!(on, off);
}

#[test]
fn sameterm_seed_preserves_extension_outer_order() {
    let g = load(
        r#"ex:w1 ex:amount 1; ex:rank "1" .
           ex:w2 ex:amount 2; ex:rank "1" ."#,
    );
    // a fails before the lookup. Grouping by price alone moves c ahead of b
    // and gives the transient failure to the wrong record.
    for billed in ["?billed = ?amount", "?amount IN (?billed)"] {
        let q = format!(
            "SELECT ?id {{
                VALUES (?id ?price ?billed) {{ (ex:a 1 5) (ex:b 2 2) (ex:c 1 1) }}
                OPTIONAL {{
                    ?w ex:amount ?amount; ex:rank ?rank
                    FILTER(sameTerm(?price, ?amount) && {billed} &&
                           xsd:integer(?rank) < 2 && ex:resolve(?id))
                }}
                FILTER(!bound(?w))
            }}"
        );
        let (off, on) = theta_variants(|| with_transient_lookup(&g, &q));
        assert_eq!(off.1, ["<http://example.org/b>", "<http://example.org/c>"]);
        assert_eq!(
            off.0,
            vec![
                vec![Some("<http://example.org/a>".to_owned())],
                vec![Some("<http://example.org/b>".to_owned())],
            ]
        );
        assert_eq!(on, off, "{billed}");
    }
}

fn small_row_budget() -> sparq_engine::QueryBudget {
    sparq_engine::QueryBudget {
        max_rows: Some(30),
        ..sparq_engine::QueryBudget::unlimited()
    }
}

fn cast_graph(n: usize) -> Graph {
    let mut ttl = String::new();
    for i in 0..n {
        ttl.push_str(&format!("ex:p{i} ex:key ex:k{i}; ex:rank \"{i}\" .\n"));
    }
    load(&ttl)
}

#[test]
fn theta_unary_cast_keeps_iri_seed_under_row_budget() {
    let g = cast_graph(40);
    let budget = small_row_budget();
    let mut registry = sparq_engine::FunctionRegistry::new();
    registry.register("http://example.org/check", |_| {
        Ok(oxrdf::Literal::from(true).into())
    });
    // A comparison entirely inside the right side cannot change the outer
    // groups, even when a callback observes the condition.
    for extra in ["", " && ?k2 = ?k2 && ex:check(?p)"] {
        let q = format!(
            "{PFX}SELECT ?k {{
                VALUES ?k {{ ex:k1 }}
                OPTIONAL {{
                    ?p ex:key ?k2; ex:rank ?rank
                    FILTER(sameTerm(?k, ?k2) && xsd:integer(?rank) < 2{extra})
                }}
                FILTER(!bound(?p))
            }}"
        );
        theta_antijoin_testing::reset_stats();
        let (off, on) = theta_variants(|| {
            sparq_engine::query_with_functions_and_budget(&g, &q, &registry, &budget)
        });
        assert!(off.unwrap_err().contains("max-rows"));
        assert!(on.unwrap().is_empty());
        assert_eq!(theta_antijoin_testing::stats(), (true, 1, 1));
    }
}

#[test]
fn theta_unary_cast_keeps_hash_probes() {
    let g = cast_graph(65);
    let q = "SELECT ?k {
        ?d ex:key ?k
        OPTIONAL {
            ?p ex:key ?k2; ex:rank ?rank
            FILTER(sameTerm(?k, ?k2) && xsd:integer(?rank) < 64)
        }
        FILTER(!bound(?p))
    }";
    theta_antijoin_testing::reset_stats();
    let (off, on) = on_off(&g, q);
    assert_eq!(on, off);
    assert_eq!(on, vec![vec![Some("<http://example.org/k64>".to_owned())]]);
    assert_eq!(theta_antijoin_testing::stats(), (true, 65, 65));
}

#[test]
fn theta_cast_error_stays_local_even_with_a_registered_namesake() {
    let g = load(
        r#"ex:w ex:key "K"; ex:rank "invalid" .
           ex:other ex:key "L"; ex:rank "1" ."#,
    );
    let q = r#"SELECT ?k {
        VALUES ?k { "K" }
        OPTIONAL {
            ?p ex:key ?k2; ex:rank ?rank
            FILTER(sameTerm(?k, ?k2) && xsd:integer(?rank) < 2)
        }
        FILTER(!bound(?p))
    }"#;
    let mut registry = sparq_engine::FunctionRegistry::new();
    for registered in [false, true] {
        if registered {
            registry.register(oxrdf::vocab::xsd::INTEGER.as_str(), |_| {
                panic!("the unary constructor takes precedence")
            });
        }
        theta_antijoin_testing::reset_stats();
        let (off, on) = sparq_engine::with_functions(&registry, || on_off(&g, q));
        assert_eq!(on, off);
        assert_eq!(on, vec![vec![Some("\"K\"".to_owned())]]);
        assert_eq!(theta_antijoin_testing::stats(), (true, 1, 1));
    }
}

#[test]
fn sameterm_seed_finishes_disconnected_components_under_row_budget() {
    let budget = small_row_budget();
    for key in [r#""K""#, "_:k"] {
        let mut ttl = format!(
            "ex:anchor ex:value {key} . ex:q0 ex:has ex:selected . ex:miss ex:unused \"L\" .\n"
        );
        for i in 0..10 {
            ttl.push_str(&format!(
                r#"ex:p{i} ex:key {key}, "L" .
                   ex:q{i} ex:other {key}, "M" .
                   ex:z{i} ex:has ex:selected .
                "#
            ));
        }
        let g = load(&ttl);
        // Binding ?k2 disconnects ?p from ?q. Only one ?q passes the last join.
        for (patterns, matches) in [
            (
                "?p ex:key ?k2 . ?q ex:other ?k2 . ?q ex:has ex:selected",
                10,
            ),
            (
                "?q ex:other ?k2 . ?p ex:key ?k2 . ?q ex:has ex:selected",
                10,
            ),
            // An empty first component must prevent any product of the other two.
            ("?p ex:key ?k2 . ?q ex:other ?k2 . ?r ex:unused ?k2", 0),
        ] {
            let q = format!(
                "{PFX}SELECT ?k {{
                    ex:anchor ex:value ?k
                    OPTIONAL {{
                        {patterns}
                        FILTER(sameTerm(?k, ?k2))
                    }}
                    FILTER(!bound(?p))
                }}"
            );
            theta_antijoin_testing::reset_stats();
            let (off, on) = theta_variants(|| sparq_engine::query_with_budget(&g, &q, &budget));
            let expected = off.unwrap().rows;
            assert_eq!(expected.is_empty(), matches > 0);
            assert_eq!(on.unwrap().rows, expected, "{key} / {patterns}");
            assert_eq!(theta_antijoin_testing::stats(), (true, matches, 1));
        }
    }
}

#[test]
fn sameterm_seed_preserves_connected_join_under_budget() {
    let q = format!(
        "{PFX}SELECT ?k {{
            ex:anchor ex:value ?k
            OPTIONAL {{
                ?r ex:status ?k2 .
                ?p ex:key ?k2; ex:tag ?tag .
                ?q ex:tag ?tag; ex:rank ?rank .
                FILTER(sameTerm(?k, ?k2) && xsd:integer(?rank) < 2)
            }}
            FILTER(!bound(?p))
        }}"
    );
    for key in [r#""K""#, "_:k"] {
        // Only q0 has both a tag and a rank. Joining on the common tag
        // before checking rank exceeds the cap even without a cross product.
        let mut ttl =
            format!("ex:anchor ex:value {key} . ex:one ex:status {key} . ex:q0 ex:rank \"1\" .\n");
        for i in 0..10 {
            ttl.push_str(&format!(
                r#"ex:p{i} ex:key {key}; ex:tag ex:g .
                   ex:q{i} ex:key "L"; ex:tag ex:g .
                   ex:z{i} ex:status ex:x{i}, ex:y{i}; ex:rank "2" .
                "#
            ));
        }
        let g = load(&ttl);
        let byte_budget = sparq_engine::QueryBudget {
            max_bytes: Some(100 * std::mem::size_of::<sparq_core::dict::Id>()),
            ..sparq_engine::QueryBudget::unlimited()
        };
        for budget in [small_row_budget(), byte_budget] {
            let (off, on) = theta_variants(|| sparq_engine::query_with_budget(&g, &q, &budget));
            assert!(off.unwrap().is_empty());
            assert_eq!(on.map(|result| result.rows), Ok(vec![]), "{key}");
        }

        // Single scans still seed under a cap, as do joins with only a
        // cancellation flag. An unrestricted key scan would return all keys.
        let cancel = sparq_engine::QueryBudget::cancelled_by(Default::default());
        for (right, budget) in [
            ("?p ex:key ?k2", small_row_budget()),
            ("?p ex:key ?k2; ex:tag ?tag", cancel),
        ] {
            let probe = format!(
                "{PFX}SELECT ?k {{
                    ex:anchor ex:value ?k
                    OPTIONAL {{ {right} FILTER(sameTerm(?k, ?k2)) }}
                    FILTER(!bound(?p))
                }}"
            );
            theta_antijoin_testing::reset_stats();
            let answer = sparq_engine::query_with_budget(&g, &probe, &budget).unwrap();
            assert!(answer.is_empty());
            assert_eq!(theta_antijoin_testing::stats(), (true, 10, 1), "{right}");
        }
    }
}

#[test]
fn sameterm_seed_preserves_cyclic_plan_under_row_budget() {
    let mut ttl = String::from(r#"ex:hub ex:key "K" . ex:y0 ex:key "K" ."#);
    for i in 0..6 {
        ttl.push_str(&format!(
            "\nex:x{i} ex:p ex:hub . ex:hub ex:q ex:z{i} .
             ex:u{i} ex:p ex:y{i} . ex:y{i} ex:q ex:v{i} .
             ex:w{i} ex:r ex:x0, ex:x1, ex:x2, ex:x3 ."
        ));
    }
    ttl.push_str("\nex:z3 ex:r ex:x4 .");
    let g = load(&ttl);
    let q = format!(
        r#"{PFX}SELECT ?a {{
            VALUES ?a {{ "K" }}
            OPTIONAL {{
                ?x ex:p ?y . ?y ex:q ?z . ?z ex:r ?x . ?y ex:key ?inner
                FILTER(sameTerm(?a, ?inner))
            }}
            FILTER(!bound(?x))
        }}"#
    );
    // The hub's fan-in times fan-out exceeds the budget before the closing edge.
    let budget = small_row_budget();
    let (off, on) = theta_variants(|| sparq_engine::query_with_budget(&g, &q, &budget));
    assert!(off.unwrap().rows.is_empty());
    assert!(on.unwrap().rows.is_empty());
    let trace = sparq_engine::explain_analyze_with_budget(&g, &q, &budget).unwrap();
    assert!(
        trace
            .lines()
            .any(|l| l.contains("LFTJ") && l.contains("rows=1 ")),
        "{trace}"
    );
    #[cfg(feature = "explain-json")]
    {
        fn bgp(plan: &sparq_engine::PlanNode) -> Option<&sparq_engine::PlanNode> {
            if plan.operator.contains("LFTJ") {
                Some(plan)
            } else {
                plan.children.iter().find_map(bgp)
            }
        }
        let plan = sparq_engine::explain_plan_analyze_with_budget(&g, &q, &budget).unwrap();
        let right = bgp(&plan).expect("cyclic right BGP");
        // LFTJ estimates the smallest relation (two key triples).
        assert_eq!((right.estimated, right.actual), (Some(2.0), Some(1)));
    }
}

#[cfg(feature = "zk")]
#[test]
fn theta_records_the_original_optional_scan_for_a_local_miss() {
    use oxrdf::{Literal, NamedNode, Term};
    use sparq_engine::zk::{self, Op, SlotPattern, Step};

    let g = load(r#"ex:d ex:key "b" ."#);
    let q = format!(
        r#"{PFX}SELECT ?a {{
            VALUES ?a {{ "missing" }}
            OPTIONAL {{ ?w ex:key ?k FILTER(sameTerm(?a, ?k)) }}
            FILTER(!bound(?w))
        }}"#
    );
    let (off, on) = theta_variants(|| {
        let _guard = zk::install();
        let result = query(&g, &q).unwrap();
        (result.rows, zk::take())
    });
    assert_eq!(on, off);
    let (rows, trace) = on;
    assert_eq!(rows, vec![vec![Some(Term::from(Literal::from("missing")))]]);
    let key = Term::from(NamedNode::new("http://example.org/key").unwrap());
    let d = Term::from(NamedNode::new("http://example.org/d").unwrap());
    assert_eq!(trace.patterns.len(), 1);
    assert_eq!(
        trace.patterns[0].pattern.slots,
        [
            SlotPattern::Var("w".into()),
            SlotPattern::Term(key.clone()),
            SlotPattern::Var("k".into())
        ]
    );
    assert_eq!(
        trace.patterns[0].triples,
        vec![[d, key, Literal::from("b").into()]]
    );
    assert!(trace.steps.contains(&Step::Scan { pattern: 0 }));
    assert!(trace.steps.contains(&Step::Enter(Op::Optional)));
}

#[test]
fn in_single_var_correlation_equivalence_and_fires() {
    // `?author IN (?author2)` desugars to `?author = ?author2` — a value-equality
    // correlation. The detector must treat it as such (fire) and stay bag-equivalent.
    let g = q06_dataset();
    let body = Q06_BODY.replace("?author = ?author2", "?author IN (?author2)");
    let sel = format!("SELECT ?document ?yr ?name WHERE {{\n{body}\n}}");
    let (off, on) = on_off(&g, &sel);
    assert_eq!(off, on, "IN-correlated q06 differs on vs off");
    assert_eq!(on.len(), 5, "one surviving earliest document per author");
    let (fired, bindings) = fired_stats(&g, &sel);
    assert!(fired && bindings >= 1, "single-var IN correlation did not fire: {}", bindings);
}

#[test]
fn in_constant_list_is_not_a_correlation_but_still_correct() {
    // `?author2 IN (ex:a0, ex:a1)` references NO outer variable → NOT a seedable
    // correlation (the brief's rule). The residual keeps it verbatim; the plan stays
    // correct (on == off) whether or not the fast path declines on this shape.
    let g = load(
        "ex:Article rdfs:subClassOf foaf:Document .
         ex:a0 foaf:name \"A0\" . ex:a1 foaf:name \"A1\" . ex:a2 foaf:name \"A2\" .
         ex:d0 rdf:type ex:Article . ex:d0 dcterms:issued \"2001\"^^xsd:integer . ex:d0 dc:creator ex:a0 .
         ex:d1 rdf:type ex:Article . ex:d1 dcterms:issued \"2002\"^^xsd:integer . ex:d1 dc:creator ex:a0 .
         ex:d2 rdf:type ex:Article . ex:d2 dcterms:issued \"2003\"^^xsd:integer . ex:d2 dc:creator ex:a2 .",
    );
    let body = "\
      ?class rdfs:subClassOf foaf:Document .
      ?document rdf:type ?class .
      ?document dcterms:issued ?yr .
      ?document dc:creator ?author .
      ?author foaf:name ?name
      OPTIONAL {
        ?class2 rdfs:subClassOf foaf:Document .
        ?document2 rdf:type ?class2 .
        ?document2 dcterms:issued ?yr2 .
        ?document2 dc:creator ?author2
        FILTER (?author = ?author2 && ?yr2 < ?yr && ?author2 IN (ex:a0, ex:a1))
      } FILTER (!bound(?author2))";
    let (off, on) = on_off(&g, &format!("SELECT ?document ?yr WHERE {{\n{body}\n}}"));
    assert_eq!(off, on, "constant-list IN residual differs on vs off");
}

#[test]
fn parallel_hash_path_result_identical() {
    // sq-f1emb: the parallel probe path (native `parallel` feature) must be result-
    // identical to the cold plan on a large anchor side. This fixture stays under the
    // 50k PAR_THRESHOLD (a 50k-row anchor is impractical in a unit test), but the
    // parallel path and the serial verdict path share the SAME per-row closure, so the
    // hash-path equivalence tests above already exercise both branches; here we pin the
    // large-cardinality, mixed-kind (IRI + blank-node authors) hash path once more with a
    // deterministic order-insensitive multiset assertion, guarding the rayon collect's
    // order preservation. (The 250k end-to-end measurement lives in `q06_measure_250k`.)
    let mut ttl = String::from("ex:Article rdfs:subClassOf foaf:Document .\n");
    for a in 0..120usize {
        let author = if a % 2 == 0 { format!("ex:a{}", a) } else { format!("_:a{}", a) };
        ttl.push_str(&format!("{} foaf:name \"A{}\" .\n", author, a));
        for i in 0..3usize {
            let yr = 2000 + i;
            ttl.push_str(&format!(
                "ex:d{}_{} rdf:type ex:Article . ex:d{}_{} dcterms:issued \"{}\"^^xsd:integer . ex:d{}_{} dc:creator {} .\n",
                a, i, a, i, yr, a, i, author
            ));
        }
    }
    let g = load(&ttl);
    let (off, on) = on_off(&g, &format!("SELECT ?document ?yr ?name WHERE {{\n{Q06_BODY}\n}}"));
    assert_eq!(off, on, "parallel/serial hash path differs from cold path");
    assert_eq!(on.len(), 120, "one surviving earliest document per author");
}

/// sq-f1emb: cross the real `PAR_THRESHOLD` (50k) so the hash-path probe genuinely
/// runs on the RAYON fan-out (not just the serial verdict closure). A >50k-row fixture is
/// the only way to reach the `#[cfg(feature="parallel")]` branch. This is `#[ignore]`d out
/// of the per-commit budget (like `q06_measure_250k`): the sub-threshold
/// `parallel_hash_path_result_identical` / `hash_path_large_cardinality_equivalence`
/// tests already pin OFF-vs-ON result-identity of the SHARED verdict closure, and the
/// parallel branch merely fans the SAME closure over cores. Run explicitly with:
///   cargo test -p sparq-engine --release --test theta_antijoin -- --ignored \
///     parallel_hash_path_crosses_threshold
/// It validates the parallel ON path AGAINST A CLOSED-FORM EXPECTATION (not the cold OFF
/// plan — the cold `left_outer_join` at 50k distinct keys is the QUADRATIC blow-up this
/// optimisation exists to avoid, so re-running it here would dominate the test): each item
/// has a distinct key `?k`, so the OPTIONAL's same-key-lower-rank partner never exists →
/// EVERY one of the `n` anchor rows must survive the anti-join, and the parallel hash
/// strategy must have fired (> 64 distinct correlations over a > 50k-row anchor).
#[test]
#[ignore]
#[cfg(feature = "parallel")]
fn parallel_hash_path_crosses_threshold() {
    let n: usize = 50_001; // minimally > PAR_THRESHOLD (50k), one distinct key per item.
    let mut ttl = String::with_capacity(n * 48);
    // Minimal per-item shape: an item with a distinct key and a rank. Two triples/item.
    for i in 0..n {
        ttl.push_str(&format!("ex:i{i} ex:key ex:k{i} . ex:i{i} ex:rank \"1\"^^xsd:integer .\n"));
    }
    let g = load(&ttl);
    // Anti-join: an item with NO OTHER item of the SAME key and a lower rank. Keys are
    // all distinct, so every item survives; the `?k = ?k2` correlation drives the hash
    // strategy (>64 distinct keys) over a >50k-row anchor (the parallel fan-out).
    let q = format!(
        "{PFX}SELECT ?i WHERE {{
            ?i ex:key ?k . ?i ex:rank ?r
            OPTIONAL {{
              ?i2 ex:key ?k2 . ?i2 ex:rank ?r2
              FILTER (?k = ?k2 && ?r2 < ?r)
            }} FILTER(!bound(?k2))
        }}"
    );
    // Only the O(n) parallel ON path is timed here (the cold OFF baseline is quadratic).
    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let on = query(&g, &q).expect("on query");
    let (fired, _rows, bindings) = theta_antijoin_testing::stats();
    // Closed-form expectation: every distinct-key item survives the anti-join.
    assert_eq!(on.rows.len(), n, "each of the {} distinct-key items must survive", n);
    // The parallel hash strategy fired (> 64 distinct correlations, > 50k anchor rows →
    // the `left_b.rows.len() >= PAR_THRESHOLD` rayon fan-out branch).
    assert!(fired && bindings > 64, "parallel hash path did not fire: {}", bindings);
}

#[test]
fn randomised_differential() {
    // Fuzz randomised graphs (deterministic LCG) against the cold path: mix IRI
    // correlations, a literal-keyed variant, and error-producing (non-numeric) years.
    // Also rotates the correlation RELATION across `=`, `sameTerm`, and single-var `IN`
    // (sq-3cmr4) so all three detector arms are fuzzed against the cold oracle. For IRI /
    // blank-node authors the three relations coincide semantically, but they exercise
    // DIFFERENT code paths (recheck-expr kind, id-probe eligibility, seed vs scan).
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = |m: u64| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) % m
    };
    for trial in 0..48u64 {
        // Alternate between the SIP-seed regime (few authors) and the hash regime
        // (> 64 authors), and between IRI-typed and BLANK-NODE authors, so both
        // strategies AND both id-hashable term kinds are fuzzed against the cold path.
        let big = trial % 2 == 0;
        // Vary term kind independently of the strategy and comparison below.
        let bnode_authors = (trial / 6) % 2 == 0;
        // Rotate the correlation relation across the three detector arms (sq-3cmr4).
        let rel = match trial % 3 {
            0 => "?author = ?author2",
            1 => "sameTerm(?author, ?author2)",
            _ => "?author IN (?author2)",
        };
        // Every 4th trial ALSO adds a PARTIALLY-BOUND shared var `?tag` (bound on only
        // some documents via an OPTIONAL in A, certain in B) referenced by the residual
        // via `BOUND(?tag)` — the failing class the pre-fix generator could not produce
        // (left-unbound shared var read by the residual).
        let shared_var = trial % 4 == 0;
        let n_auth = if big { 70 + next(30) as usize } else { 1 + next(4) as usize };
        let mut ttl = String::from("ex:Article rdfs:subClassOf foaf:Document .\n");
        let author = |a: usize| {
            if bnode_authors {
                format!("_:a{}", a)
            } else {
                format!("ex:a{}", a)
            }
        };
        for a in 0..n_auth {
            ttl.push_str(&format!("{} foaf:name \"A{}\" .\n", author(a), a));
        }
        let n_doc = 1 + next(if big { 200 } else { 8 }) as usize;
        for d in 0..n_doc {
            let a = next(n_auth as u64) as usize;
            ttl.push_str(&format!(
                "ex:d{} rdf:type ex:Article . ex:d{} dc:creator {} .\n",
                d, d, author(a)
            ));
            // 1 in 6 documents gets a non-numeric year (error-producing residual).
            if next(6) == 0 {
                ttl.push_str(&format!("ex:d{} dcterms:issued \"bad{}\" .\n", d, d));
            } else {
                let yr = 1990 + next(20);
                ttl.push_str(&format!("ex:d{} dcterms:issued \"{}\"^^xsd:integer .\n", d, yr));
            }
            // For the shared-var variant, bind `?tag` on ~2/3 of documents (an IRI). The
            // OPTIONAL in A leaves it UNBOUND on the rest, so the merged condition row
            // must fill it from the right to reproduce the cold semantics.
            if shared_var && next(3) != 0 {
                ttl.push_str(&format!("ex:d{} ex:tag ex:t{} .\n", d, next(3)));
            }
        }
        let g = load(&ttl);
        // The shared-var body adds `OPTIONAL { ?document ex:tag ?tag }` in A and a
        // certain `?document2 ex:tag ?tag` + a `BOUND(?tag)` conjunct in the residual,
        // so a left-unbound `?tag` is READ by the residual (the counterexample class).
        let body = if shared_var {
            "\
  ?class rdfs:subClassOf foaf:Document .
  ?document rdf:type ?class .
  ?document dcterms:issued ?yr .
  ?document dc:creator ?author .
  ?author foaf:name ?name
  OPTIONAL { ?document ex:tag ?tag }
  OPTIONAL {
    ?class2 rdfs:subClassOf foaf:Document .
    ?document2 rdf:type ?class2 .
    ?document2 dcterms:issued ?yr2 .
    ?document2 dc:creator ?author2 .
    ?document2 ex:tag ?tag
    FILTER (?author = ?author2 && ?yr2 < ?yr && BOUND(?tag))
  } FILTER (!bound(?author2))
"
            .to_string()
        } else {
            // Rotate the correlation relation across the three detector arms.
            Q06_BODY.replace("?author = ?author2", rel)
        };
        let q = format!("SELECT ?document ?yr ?name ?tag WHERE {{\n{body}\n}}");
        let (off, on) = on_off(&g, &q);
        assert_eq!(off, on, "randomised differential mismatch on trial {}", trial);
    }
}

/// Work-box (NON-CANONICAL) before/after measurement of SP2Bench q06 on the 250k
/// dataset. Ignored by default (needs the dataset); run with the path in `SP2B_250K`:
///   SP2B_250K=/tmp/sp2b/sp2b-250000.ttl cargo test -p sparq-engine --release \
///     --test theta_antijoin -- --ignored --nocapture q06_measure_250k
#[test]
#[ignore]
fn q06_measure_250k() {
    let path = std::env::var("SP2B_250K").expect("set SP2B_250K to the 250k .ttl path");
    let ttl = std::fs::read_to_string(&path).expect("read dataset");
    let t_load = std::time::Instant::now();
    let g = Graph::load_str(&ttl, "turtle").expect("load graph");
    eprintln!("loaded {} in {:?}", path, t_load.elapsed());
    let q06 = "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n\
               PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>\n\
               PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
               PREFIX dc: <http://purl.org/dc/elements/1.1/>\n\
               PREFIX dcterms: <http://purl.org/dc/terms/>\n\
               SELECT ?yr ?name ?document WHERE {\n\
                 ?class rdfs:subClassOf foaf:Document .\n\
                 ?document rdf:type ?class .\n\
                 ?document dcterms:issued ?yr .\n\
                 ?document dc:creator ?author .\n\
                 ?author foaf:name ?name\n\
                 OPTIONAL {\n\
                   ?class2 rdfs:subClassOf foaf:Document .\n\
                   ?document2 rdf:type ?class2 .\n\
                   ?document2 dcterms:issued ?yr2 .\n\
                   ?document2 dc:creator ?author2\n\
                   FILTER (?author=?author2 && ?yr2<?yr)\n\
                 } FILTER (!bound(?author2))\n\
               }";

    theta_antijoin_testing::set_enabled(false);
    let t = std::time::Instant::now();
    let off = sparq_engine::query(&g, q06).expect("q06 off");
    let d_off = t.elapsed();

    theta_antijoin_testing::set_enabled(true);
    theta_antijoin_testing::reset_stats();
    let t = std::time::Instant::now();
    let on = sparq_engine::query(&g, q06).expect("q06 on");
    let d_on = t.elapsed();
    let (fired, child_rows, bindings) = theta_antijoin_testing::stats();
    eprintln!("theta stats: fired={} child_rows={} correlations={}", fired, child_rows, bindings);
    eprintln!("q06 rows: off={} on={}", off.rows.len(), on.rows.len());
    eprintln!("q06 OFF (cold left_outer_join): {:?}", d_off);
    eprintln!("q06 ON  (correlated theta anti-join): {:?}", d_on);
    assert_eq!(off.rows.len(), on.rows.len(), "q06 row count must be identical on vs off");
}

// ── budget cooperativeness (sq-qk6ac) ─────────────────────────────────────────
//
// The anti-join's per-left-row VERDICT is a whole probe of `B`, so an
// exhausted budget must stop the verdict loop, not merely truncate the output build
// afterwards. The serial strategy therefore computes each verdict INSIDE the
// cooperative build loop (and the parallel fan-out re-checks a captured `Limits`
// snapshot per row, raising the canonical budget error so its queued probes are
// abandoned). These tests pin the OBSERVABLE half of that change: an ARMED but
// unexhausted budget must not perturb the answer, on BOTH strategies — and, in
// `the_parallel_verdict_fan_out_abandons_probing_when_the_budget_trips`, that a budget
// tripping mid-probe on a >`PAR_THRESHOLD` fixture really does abandon the fan-out.
//
// Read the strategy axis (SIP-seed vs HASH) and the fan-out axis (serial vs rayon) as
// INDEPENDENT: the two `armed_but_unexhausted_…` fixtures below are small, so both run
// the SERIAL fused loop whichever strategy they select. Only the threshold-crossing test
// reaches the `#[cfg(feature = "parallel")]` verdict branch.

/// Runs `q` unbudgeted and under `budget`, returning both multisets.
fn budgeted_vs_unbudgeted(
    g: &Graph,
    q: &str,
    budget: &sparq_engine::QueryBudget,
) -> (Table, Table) {
    theta_antijoin_testing::set_enabled(true);
    let plain = multiset(g, q);
    let r = sparq_engine::query_with_budget(g, &format!("{PFX}{q}"), budget)
        .expect("budgeted query must not trip an unexhausted budget");
    let mut budgeted: Table = r
        .rows
        .iter()
        .map(|row| row.iter().map(|c| c.as_ref().map(|t| t.to_string())).collect())
        .collect();
    budgeted.sort();
    (plain, budgeted)
}

/// A budget generous enough never to trip: the fused serial verdict loop must return
/// exactly the unbudgeted answer on the SIP-seed strategy (≤ 64 correlations).
#[test]
fn armed_but_unexhausted_budget_does_not_perturb_the_sip_strategy() {
    let g = q06_dataset();
    let budget = sparq_engine::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(600)),
        max_rows: Some(1_000_000),
        ..sparq_engine::QueryBudget::unlimited()
    };
    let q = format!("SELECT ?yr ?name ?document WHERE {{\n{Q06_BODY}\n}}");
    let (plain, budgeted) = budgeted_vs_unbudgeted(&g, &q, &budget);
    assert_eq!(plain, budgeted, "an armed budget changed the SIP-seed anti-join answer");
    assert_eq!(budgeted.len(), 5, "one surviving (earliest) document per author");
}

/// Same, on the HASH strategy (> 64 distinct correlations) — the branch whose verdict
/// loop the budget gate guards.
#[test]
fn armed_but_unexhausted_budget_does_not_perturb_the_hash_strategy() {
    let mut ttl = String::from("ex:Article rdfs:subClassOf foaf:Document .\n");
    for a in 0..200usize {
        ttl.push_str(&format!("ex:a{} foaf:name \"A{}\" .\n", a, a));
        for i in 0..3usize {
            let yr = 2000 + i;
            ttl.push_str(&format!(
                "ex:d{}_{} rdf:type ex:Article . ex:d{}_{} dcterms:issued \"{}\"^^xsd:integer . ex:d{}_{} dc:creator ex:a{} .\n",
                a, i, a, i, yr, a, i, a
            ));
        }
    }
    let g = load(&ttl);
    let budget = sparq_engine::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(600)),
        ..sparq_engine::QueryBudget::unlimited()
    };
    let q = format!("SELECT ?document ?yr ?name WHERE {{\n{Q06_BODY}\n}}");
    let (plain, budgeted) = budgeted_vs_unbudgeted(&g, &q, &budget);
    assert_eq!(plain, budgeted, "an armed budget changed the hash anti-join answer");
    assert_eq!(budgeted.len(), 200, "one surviving earliest document per author");
    // Anti-vacuity: the fixture really is on the HASH strategy (> 64 correlations).
    let (fired, bindings) = fired_stats(&g, &q);
    assert!(fired && bindings > 64, "expected the hash strategy (>64 correlations): {}", bindings);
}

/// A query cancelled BEFORE it starts must surface the CANONICAL reason, never a
/// silently truncated (partial) answer.
///
/// Deliberately labelled for what it actually covers: the flag is already `true` when
/// evaluation begins, so the per-operator `budget::check(0)` at the FIRST
/// `eval_graph_pattern_inner` raises the error and the anti-join is never entered. This
/// pins the whole-query contract only; the anti-join's own verdict gates are covered by
/// the fused serial loop's equivalence tests above and by
/// `the_parallel_verdict_fan_out_abandons_probing_when_the_budget_trips` below.
#[test]
fn a_pre_cancelled_query_reports_the_canonical_reason() {
    let g = q06_dataset();
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let budget = sparq_engine::QueryBudget::cancelled_by(flag);
    theta_antijoin_testing::set_enabled(true);
    let q = format!("{PFX}SELECT ?yr ?name ?document WHERE {{\n{Q06_BODY}\n}}");
    assert_eq!(
        sparq_engine::query_with_budget(&g, &q, &budget).map(|r| r.rows.len()),
        Err("query budget exceeded (cancelled)".to_owned()),
        "a cancelled query must error, never return a truncated result set"
    );
}

/// (sq-qk6ac) The ANTI-VACUOUS regression for the PARALLEL verdict gate.
///
/// Every other budget test in this file stays far below `PAR_THRESHOLD` (50_000 left
/// rows), so they only ever run the SERIAL fused loop — the rayon fan-out and its
/// captured-`Limits` gate are untouched by them. This fixture CROSSES the threshold, so
/// `left_b.rows.len() >= PAR_THRESHOLD` is the branch under test, and it pins both halves
/// of that branch's contract:
///
///   * an ARMED but unexhausted budget returns exactly the unbudgeted answer, and every
///     left row's verdict is still evaluated (no rows silently skipped); and
///   * a budget that trips WHILE the fan-out is probing raises the CANONICAL error and
///     ABANDONS the queued probes — far fewer verdicts are evaluated than there are left
///     rows, which is precisely the wasted work the gate exists to cut.
///
/// The trip is DETERMINISTIC, not a race. `ex:probe` is an identity extension function
/// planted in the OPTIONAL's residual: it is called exactly once per verdict evaluated
/// (each left row's id bucket holds exactly one candidate), it counts those calls, and it
/// flips the cancel flag on the `TRIP_AFTER`th. The flag can therefore only ever go true
/// from INSIDE the verdict fan-out — never before it, which is what makes this test
/// non-vacuous where `a_pre_cancelled_query_reports_the_canonical_reason` is not.
#[test]
#[cfg(feature = "parallel")]
fn the_parallel_verdict_fan_out_abandons_probing_when_the_budget_trips() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    // Minimally past PAR_THRESHOLD (50k), one DISTINCT key per item — so the HASH
    // strategy is selected (> 64 correlations), every item survives the anti-join (no
    // same-key lower-rank partner exists), and each left row's id bucket holds exactly
    // ONE candidate. A full run therefore evaluates the residual exactly `N` times: the
    // closed-form baseline the abandonment assertion is measured against.
    const N: usize = 50_001;
    const TRIP_AFTER: usize = 256;
    let mut ttl = String::with_capacity(N * 48);
    for i in 0..N {
        ttl.push_str(&format!(
            "ex:i{} ex:key ex:k{} . ex:i{} ex:rank \"1\"^^xsd:integer .\n",
            i, i, i
        ));
    }
    let g = load(&ttl);

    let probes = Arc::new(AtomicUsize::new(0));
    let armed = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut fns = sparq_engine::FunctionRegistry::new();
    {
        let (probes, armed, cancel) =
            (Arc::clone(&probes), Arc::clone(&armed), Arc::clone(&cancel));
        // Identity on its argument, so the residual still means exactly `?r2 < ?r`; and
        // because it is a COMPARISON OPERAND it cannot be short-circuited away, so one
        // call == one verdict genuinely evaluated (on the calling thread or a worker).
        fns.register("http://example.org/probe", move |args| {
            let n = probes.fetch_add(1, Ordering::SeqCst) + 1;
            if armed.load(Ordering::SeqCst) && n >= TRIP_AFTER {
                cancel.store(true, Ordering::SeqCst);
            }
            Ok(args[0].clone())
        });
    }

    // Anti-join: an item with NO OTHER item of the same key and a lower rank.
    let q = format!(
        "{}SELECT ?i WHERE {{
            ?i ex:key ?k . ?i ex:rank ?r
            OPTIONAL {{
              ?i2 ex:key ?k2 . ?i2 ex:rank ?r2
              FILTER (?k = ?k2 && ex:probe(?r2) < ?r)
            }} FILTER(!bound(?k2))
        }}",
        PFX
    );
    // The projected `?i` column as a sorted multiset (`?i` is certain in the left BGP).
    let sorted = |rows: &[Vec<Option<oxrdf::Term>>]| -> Vec<String> {
        let mut v: Vec<String> =
            rows.iter().map(|row| row[0].as_ref().expect("?i is bound").to_string()).collect();
        v.sort();
        v
    };

    theta_antijoin_testing::set_enabled(true);

    // (1) Unbudgeted reference, and the anti-vacuity evidence that this really is the
    //     parallel hash branch: it FIRED, over > 64 correlations, with >= PAR_THRESHOLD
    //     surviving left rows (every item survives, so the row count IS the left count).
    theta_antijoin_testing::reset_stats();
    let plain = sparq_engine::query_with_functions(&g, &q, &fns).expect("unbudgeted query");
    let (fired, _rows, bindings) = theta_antijoin_testing::stats();
    let plain = sorted(&plain.rows);
    assert_eq!(plain.len(), N, "each of the {} distinct-key items must survive", N);
    assert!(fired && bindings > 64, "expected the hash strategy (>64 correlations): {}", bindings);
    assert!(plain.len() >= 50_000, "fixture must cross PAR_THRESHOLD (50k left rows)");
    let full_probes = probes.swap(0, Ordering::SeqCst);
    assert_eq!(full_probes, N, "a full run must evaluate exactly one verdict per left row");

    // (2) An ARMED but unexhausted budget must not perturb the answer — and must not
    //     skip a single verdict — on that same parallel branch.
    let generous = sparq_engine::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(600)),
        max_rows: Some(1_000_000),
        ..sparq_engine::QueryBudget::unlimited()
    };
    let budgeted = sparq_engine::query_with_functions_and_budget(&g, &q, &fns, &generous)
        .expect("an unexhausted budget must not trip the parallel verdict gate");
    assert_eq!(plain, sorted(&budgeted.rows), "an armed budget changed the parallel answer");
    assert_eq!(
        probes.swap(0, Ordering::SeqCst),
        N,
        "the gate skipped verdicts under a budget that had not been exhausted"
    );

    // (3) The regression itself: the flag flips DURING the fan-out, so the branch must
    //     raise the canonical error and stop probing well short of all `N` left rows.
    armed.store(true, Ordering::SeqCst);
    let budget = sparq_engine::QueryBudget::cancelled_by(Arc::clone(&cancel));
    // The worker's typed reason must survive the synchronous handback;
    // a matching diagnostic alone must not be reclassified as cancellation.
    let prepared = sparq_engine::PreparedQuery::parse(&q).unwrap();
    let error = sparq_engine::with_functions(&fns, || {
        sparq_engine::query_prepared_with_budget_detailed(&g, &prepared, &budget)
    }).unwrap_err();
    assert_eq!(error, sparq_engine::QueryFailure::Budget(sparq_engine::BudgetExceeded::Cancelled));
    assert_eq!(error.to_string(), "query budget exceeded (cancelled)");
    let evaluated = probes.load(Ordering::SeqCst);
    assert!(
        evaluated >= TRIP_AFTER,
        "the fixture never reached the trip point ({} probes) — the test would be vacuous",
        evaluated
    );
    // Abandonment: only the probes already in flight when the flag flipped may finish
    // (one per rayon worker at most), so the count stays near TRIP_AFTER and nowhere near
    // `N`. The halfway margin is deliberately loose so this cannot flake on a big box.
    assert!(
        evaluated * 2 < full_probes,
        "probing was not abandoned: {} of {} verdicts still evaluated after cancellation",
        evaluated,
        full_probes
    );
}

#[test]
fn public_toggle_and_stats() {
    // Direct unit coverage of the public `theta_antijoin_testing` surface (one direct
    // test per new public fn, for the coverage ratchet).
    let prev = theta_antijoin_testing::set_enabled(false);
    assert!(!theta_antijoin_testing::set_enabled(true), "set_enabled returns the prior value");
    assert!(theta_antijoin_testing::set_enabled(prev));

    theta_antijoin_testing::reset_stats();
    let (fired, rows, bindings) = theta_antijoin_testing::stats();
    assert!(!fired && rows == 0 && bindings == 0, "stats not cleared by reset");
}
