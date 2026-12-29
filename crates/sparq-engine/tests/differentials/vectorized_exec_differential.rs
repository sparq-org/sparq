//! (sq-bif.12) End-to-end differential coverage for the opt-in `vectorized`
//! (columnar / vector-at-a-time) execution path.
//!
//! The `chunk` module's in-`src` unit tests already cover the columnar PRIMITIVES in
//! isolation (`from_rows`/`to_rows` round-trip, ragged rejection, `select_numeric`,
//! `apply_selection`, the `NaN`-never-passes rule). What was missing — and what this
//! file adds — is an END-TO-END check that drives the columnar kernels off a column
//! produced by *real SPARQL execution* over a `Graph` and proves the survivors are
//! **multiset-equal** to the rows a row-at-a-time scalar SPARQL `FILTER` keeps over the
//! same data. That differential is the load-bearing invariant the M4 vectorisation
//! roadmap rests on (`research/optimization-techniques.md`, bead `sq-hvfe`): a vector
//! path may only be wired into the evaluator if it returns the *same* result the scalar
//! path does.
//!
//! Only built under the opt-in `vectorized` feature; the whole file is empty otherwise
//! so the default `cargo test` is unaffected (and the `vectorized` matrix leg in
//! `.github/workflows/feature-matrix.yml` is what actually runs it in CI).
#![cfg(feature = "vectorized")]

use sparq_core::dict::Id;
use sparq_core::Graph;
use sparq_engine::{query, DataChunk, VecCmp};

const XSD_INT: &str = "http://www.w3.org/2001/XMLSchema#integer";

/// A graph of `n` `(ex:s{i}, ex:age, i)` integer-literal triples, plus a couple of
/// NON-numeric `ex:name` triples so the scan column can contain cells the numeric
/// kernel must reject (mirroring the row evaluator excluding a non-numeric FILTER
/// operand). Returns the graph.
fn ages_graph(n: usize) -> Graph {
    let mut nt = String::new();
    for i in 0..n {
        nt.push_str(&format!(
            "<http://ex/s{i}> <http://ex/age> \"{i}\"^^<{XSD_INT}> .\n"
        ));
    }
    // Two non-numeric objects under a different predicate (never selected by an
    // integer FILTER, but they DO live in the dictionary so a column built over them
    // exercises the kernel's `numeric_value(...) == None` reject path).
    nt.push_str("<http://ex/p1> <http://ex/name> \"alice\" .\n");
    nt.push_str("<http://ex/p2> <http://ex/name> \"bob\" .\n");
    Graph::load_str(&nt, "ntriples").unwrap()
}

const PFX: &str = "PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// The dictionary id of every `?o` bound by `query`, in row order. The query MUST
/// project exactly one variable. Panics if a bound term is not in the dictionary
/// (impossible here — every projected term was just read out of the same graph).
fn object_ids(graph: &Graph, q: &str) -> Vec<Id> {
    query(graph, &format!("{PFX}{q}"))
        .unwrap()
        .rows
        .iter()
        .map(|row| {
            let term = row[0].as_ref().expect("projected ?o is bound");
            graph.id_of(term).expect("a queried term is interned")
        })
        .collect()
}

/// A multiset (sorted vec) helper so we compare result *bags*, not order — the
/// columnar path and the scalar FILTER path need not enumerate in the same order.
fn bag(mut ids: Vec<Id>) -> Vec<Id> {
    ids.sort_unstable();
    ids
}

/// CORE DIFFERENTIAL: for a range of comparisons, the columnar
/// `select_numeric` → `apply_selection` survivors equal (as a multiset) the object
/// ids a scalar SPARQL `FILTER(?o <cmp> t)` returns over the same column. This drives
/// the gather/selection kernels off a real-execution column AND ties them to the
/// engine's actual scalar FILTER semantics.
#[test]
fn columnar_filter_multiset_equals_scalar_sparql() {
    let n = 200;
    let g = ages_graph(n);

    // The full numeric column, exactly as the scalar engine sees it (row order of an
    // unfiltered scan). This is the input batch the vector path would receive.
    let all_ids = object_ids(&g, "SELECT ?o WHERE { ?s ex:age ?o }");
    assert_eq!(all_ids.len(), n, "every age triple is scanned");
    let chunk = DataChunk::from_columns(vec![all_ids.clone()], n).unwrap();

    // (VecCmp kernel, equivalent SPARQL FILTER tail) pairs.
    let cases: &[(VecCmp, &str)] = &[
        (VecCmp::Gt(30.0), "FILTER(?o > 30)"),
        (VecCmp::Ge(30.0), "FILTER(?o >= 30)"),
        (VecCmp::Lt(10.0), "FILTER(?o < 10)"),
        (VecCmp::Le(10.0), "FILTER(?o <= 10)"),
        (VecCmp::Eq(42.0), "FILTER(?o = 42)"),
        // Boundary: nothing passes (threshold above the max value).
        (VecCmp::Gt((n as f64) + 5.0), "FILTER(?o > 205)"),
        // Boundary: everything passes (threshold below the min value).
        (VecCmp::Ge(0.0), "FILTER(?o >= 0)"),
    ];

    for (cmp, filter) in cases {
        // Vector path: comparison kernel produces a selection vector, gather compacts.
        let sel = chunk.select_numeric(&g, 0, *cmp);
        let gathered = chunk.apply_selection(&sel);
        let vec_ids: Vec<Id> = gathered.column(0).unwrap().to_vec();

        // Scalar path: the engine's own row-at-a-time FILTER over the same triples.
        let scalar_ids = object_ids(&g, &format!("SELECT ?o WHERE {{ ?s ex:age ?o {filter} }}"));

        assert_eq!(
            bag(vec_ids.clone()),
            bag(scalar_ids.clone()),
            "columnar {cmp:?} survivors must be the SAME bag as scalar `{filter}` \
             (vec={} scalar={})",
            vec_ids.len(),
            scalar_ids.len()
        );
        // The selection-vector length must equal the gathered row count (gather is the
        // faithful compaction of the selection, not a re-filter).
        assert_eq!(sel.len(), gathered.len());
        assert_eq!(gathered.len(), scalar_ids.len());
    }
}

#[test]
fn uncached_decimal_kernels_match_scalar_filters() {
    let tiny = format!("0.{}1", "0".repeat(324));
    let graph = Graph::load_str(
        &format!(
            r#"@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            <urn:a> <urn:v> 1234567890123456.0 .
            <urn:b> <urn:v> 1.000000000000000001 .
            <urn:c> <urn:v> "1e3"^^xsd:decimal .
            <urn:d> <urn:v> {tiny} .
            <urn:e> <urn:v> -{tiny} .
            <urn:f> <urn:v> 0.0 .
            <urn:g> <urn:v> 1.0 .
            <urn:h> <urn:v> 0.1 .
            <urn:i> <urn:v> 0.100000000000000001 ."#
        ),
        "turtle",
    )
    .unwrap();
    let ids = object_ids(&graph, "SELECT ?o WHERE { ?s <urn:v> ?o } ORDER BY ?s");
    let chunk = DataChunk::from_columns(vec![ids], 9).unwrap();
    let decoded = chunk.decode_numeric_column(&graph, 0);
    assert_eq!(decoded[..2], [1_234_567_890_123_456.0, 1.0]);
    assert!(decoded[2].is_nan(), "exponents are invalid in xsd:decimal");
    assert_eq!(decoded[3..], [0.0, -0.0, 0.0, 1.0, 0.1, 0.1]);
    assert!(decoded[4].is_sign_negative());

    for (cmp, op, threshold) in [
        (VecCmp::Gt(0.0), ">", "0"),
        (VecCmp::Lt(0.0), "<", "0"),
        (VecCmp::Eq(0.0), "=", "0"),
        (VecCmp::Ge(0.0), ">=", "0"),
        (VecCmp::Le(0.0), "<=", "0"),
        (VecCmp::Gt(1.0), ">", "1"),
        (VecCmp::Eq(1.0), "=", "1"),
        (VecCmp::Gt(0.1), ">", "0.1"),
        (VecCmp::Eq(0.1), "=", "0.1"),
    ] {
        // Only the ID-bearing kernel can distinguish a rounded tie. The
        // decoded kernel compares images, as SPARQL does with a double.
        for (sel, suffix) in [
            (chunk.select_numeric(&graph, 0, cmp), ""),
            (DataChunk::select_decoded(&decoded, cmp), "e0"),
        ] {
            let q = format!(
                "SELECT ?o WHERE {{ ?s <urn:v> ?o FILTER(?o {op} {threshold}{suffix}) }} ORDER BY ?s"
            );
            let expected = object_ids(&graph, &q);
            assert_eq!(
                chunk.apply_selection(&sel).column(0).unwrap(),
                expected,
                "{q}"
            );
        }
    }
    for &id in &chunk.column(0).unwrap()[..5] {
        assert_eq!(graph.numeric_value(id), None);
    }
}

fn tied_chunk(ttl: &str, t: f64, len: usize) -> (Graph, DataChunk) {
    let graph = Graph::load_str(ttl, "turtle").unwrap();
    let ids = object_ids(&graph, "SELECT ?o WHERE { ?s <urn:v> ?o } ORDER BY ?s");
    let chunk = DataChunk::from_columns(vec![ids], len).unwrap();
    assert_eq!(chunk.decode_numeric_column(&graph, 0), vec![t; len]);
    (graph, chunk)
}

fn assert_threshold_splits_ties(t: f64, ttl: &str) {
    let (graph, chunk) = tied_chunk(ttl, t, 3);
    for (cmp, expected) in [
        (VecCmp::Eq(t), &[1][..]),
        (VecCmp::Lt(t), &[0]),
        (VecCmp::Le(t), &[0, 1]),
        (VecCmp::Gt(t), &[2]),
        (VecCmp::Ge(t), &[1, 2]),
    ] {
        assert_eq!(
            chunk.select_numeric(&graph, 0, cmp),
            expected,
            "{cmp:?} on {ttl}"
        );
    }
}

#[test]
fn integral_threshold_distinguishes_exact_value_from_rounded_neighbors() {
    // All three values round to the same float. Its shortest spelling can
    // denote a different integer even when the center is exactly representable.
    let timestamp = 1_700_000_000_123_456_768_i128;
    for n in [timestamp, -timestamp, 1 << 60, -(1 << 60), 1 << 100] {
        let t = n as f64;
        assert_eq!(t as i128, n);
        for suffix in ["", ".0"] {
            let ttl = format!(
                "<urn:a> <urn:v> {}{suffix} .\n\
                 <urn:b> <urn:v> {n}{suffix} .\n\
                 <urn:c> <urn:v> {}{suffix} .",
                n - 1,
                n + 1,
            );
            assert_threshold_splits_ties(t, &ttl);
        }
    }
}

#[test]
fn fractional_threshold_distinguishes_exact_value_from_rounded_neighbors() {
    // The exact sample time ends in 625, but its shortest spelling ends in 63.
    let t = 1_700_000_000.0_f64 + 1.0 / 256.0;
    assert_threshold_splits_ties(
        t,
        "<urn:a> <urn:v> 1700000000.00390624 .
         <urn:b> <urn:v> 1700000000.00390625 .
         <urn:c> <urn:v> 1700000000.00390626 .",
    );
    assert_threshold_splits_ties(
        -t,
        "<urn:a> <urn:v> -1700000000.00390626 .
         <urn:b> <urn:v> -1700000000.00390625 .
         <urn:c> <urn:v> -1700000000.00390624 .",
    );
}

#[test]
fn subnormal_threshold_is_smaller_than_its_shortest_spelling() {
    // The smallest positive f64 is between 4.9 and 5 times 10^-324.
    let zeros = "0".repeat(323);
    let ttl = format!("<urn:a> <urn:v> 0.{zeros}49 . <urn:b> <urn:v> 0.{zeros}5 .");
    let t = f64::from_bits(1);
    let (graph, chunk) = tied_chunk(&ttl, t, 2);
    assert_eq!(chunk.select_numeric(&graph, 0, VecCmp::Lt(t)), [0]);
    assert_eq!(chunk.select_numeric(&graph, 0, VecCmp::Gt(t)), [1]);
    assert!(chunk.select_numeric(&graph, 0, VecCmp::Eq(t)).is_empty());
}

#[test]
fn overflowing_decimals_are_finite_and_missing_ids_are_unknown() {
    let huge = format!("1{}.0", "0".repeat(310));
    let graph = Graph::load_str(
        &format!("<urn:a> <urn:v> {huge} . <urn:b> <urn:v> -{huge} ."),
        "turtle",
    )
    .unwrap();
    let mut ids = object_ids(&graph, "SELECT ?o WHERE { ?s <urn:v> ?o } ORDER BY ?s");
    ids.extend([sparq_core::dict::NO_ID, Id::MAX]);
    let chunk = DataChunk::from_columns(vec![ids], 4).unwrap();
    let decoded = chunk.decode_numeric_column(&graph, 0);
    assert_eq!(decoded[..2], [f64::INFINITY, f64::NEG_INFINITY]);
    assert!(decoded[2..].iter().all(|x| x.is_nan()));
    for cmp in [VecCmp::Lt(f64::INFINITY), VecCmp::Gt(f64::NEG_INFINITY)] {
        assert_eq!(chunk.select_numeric(&graph, 0, cmp), [0, 1]);
    }
    assert!(chunk
        .select_numeric(&graph, 0, VecCmp::Eq(f64::NAN))
        .is_empty());
}

/// The kernel rejects NON-numeric cells exactly as the scalar FILTER does: a column
/// containing the two `ex:name` string literals yields ZERO survivors for any numeric
/// comparison, matching a scalar `FILTER(?o > -1)` over those same string objects
/// (which is a type error per row → row excluded → empty result).
#[test]
fn non_numeric_column_cells_are_rejected_like_scalar() {
    let g = ages_graph(8);
    let name_ids = object_ids(&g, "SELECT ?o WHERE { ?s ex:name ?o }");
    assert_eq!(name_ids.len(), 2, "two string-literal objects");
    let chunk = DataChunk::from_columns(vec![name_ids], 2).unwrap();

    for cmp in [
        VecCmp::Gt(-1.0),
        VecCmp::Ge(-1.0),
        VecCmp::Lt(1e9),
        VecCmp::Le(1e9),
        VecCmp::Eq(0.0),
    ] {
        let sel = chunk.select_numeric(&g, 0, cmp);
        assert!(
            sel.is_empty(),
            "{cmp:?} must reject every non-numeric cell (kernel)"
        );
    }

    // Scalar reference: a numeric comparison over the string objects returns nothing.
    let scalar = object_ids(&g, "SELECT ?o WHERE { ?s ex:name ?o FILTER(?o > -1) }");
    assert!(scalar.is_empty(), "scalar FILTER also excludes string objects");
}

/// A two-column chunk (subject id + age id) gathered by a numeric selection on the
/// AGE column keeps the matching SUBJECT ids aligned — the gather is row-preserving
/// across all columns, so the surviving `(subject, age)` pairs are exactly the pairs a
/// scalar `SELECT ?s ?o WHERE { ?s ex:age ?o FILTER(?o >= t) }` binds. Proves the
/// selection kernel does not desynchronise columns.
#[test]
fn gather_keeps_columns_row_aligned_vs_scalar_pairs() {
    let n = 50;
    let g = ages_graph(n);
    let pfx = PFX;

    // Build a (subject, age) two-column batch from one ordered scan so the columns are
    // row-aligned by construction.
    let rows = query(&g, &format!("{pfx}SELECT ?s ?o WHERE {{ ?s ex:age ?o }}"))
        .unwrap()
        .rows;
    let subj: Vec<Id> = rows
        .iter()
        .map(|r| g.id_of(r[0].as_ref().unwrap()).unwrap())
        .collect();
    let age: Vec<Id> = rows
        .iter()
        .map(|r| g.id_of(r[1].as_ref().unwrap()).unwrap())
        .collect();
    let chunk = DataChunk::from_columns(vec![subj, age], rows.len()).unwrap();

    // Filter on the AGE column (index 1), keep both columns.
    let t = 25.0;
    let sel = chunk.select_numeric(&g, 1, VecCmp::Ge(t));
    let gathered = chunk.apply_selection(&sel);

    // The surviving (subject, age) id pairs from the vector path.
    let mut vec_pairs: Vec<(Id, Id)> = gathered
        .column(0)
        .unwrap()
        .iter()
        .copied()
        .zip(gathered.column(1).unwrap().iter().copied())
        .collect();
    vec_pairs.sort_unstable();

    // The scalar engine's (subject, age) id pairs for the same FILTER.
    let mut scalar_pairs: Vec<(Id, Id)> = query(
        &g,
        &format!("{pfx}SELECT ?s ?o WHERE {{ ?s ex:age ?o FILTER(?o >= {t}) }}"),
    )
    .unwrap()
    .rows
    .iter()
    .map(|r| {
        (
            g.id_of(r[0].as_ref().unwrap()).unwrap(),
            g.id_of(r[1].as_ref().unwrap()).unwrap(),
        )
    })
    .collect();
    scalar_pairs.sort_unstable();

    assert_eq!(
        vec_pairs, scalar_pairs,
        "gathered (subject, age) pairs must match the scalar FILTER's pairs exactly"
    );
    assert!(!vec_pairs.is_empty(), "the FILTER must keep some rows (non-vacuous)");
}
