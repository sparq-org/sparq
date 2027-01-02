//! Compare the live and collected SELECT JSON APIs with buffered evaluation.
//! Check the exact document for deterministic plans and also check the multiset
//! and cardinality of slices against the unsliced answer. Tiny blocks force
//! boundaries inside keys and across UNION branches.

use oxrdf::{NamedNode, Term};
use sparq_core::dict::Id;
use sparq_core::Graph;
use sparq_engine::stream_pipeline_testing as streaming;
use sparq_engine::{
    query_json, query_json_chunks_with_budget, query_json_stream_with_budget, query_json_with_budget, QueryBudget,
};
use std::fmt::Write;
use std::ops::ControlFlow;

// ─── corpus construction ──────────────────────────────────────────────────────

/// A deterministic graph shaped like the SP2Bench q04 neighbourhood: `article`s each
/// have a `creator`, a `journal`, and a `year`; some articles share a creator (so a
/// multi-variable DISTINCT over the creator×journal join has genuine duplicates to
/// remove). `n_articles` scales the result so the JSON exceeds one 64 KiB chunk.
fn q04_graph(n_articles: usize) -> Graph {
    let mut nt = String::new();
    for i in 0..n_articles {
        let art = format!("<http://ex/article/{}>", i);
        // Deliberately few distinct creators / journals so DISTINCT removes rows and the
        // join fans out (multiple articles per creator, multiple per journal).
        let creator = i % 7;
        let journal = i % 5;
        let year = 1990 + (i % 30);
        nt.push_str(&format!("{} <http://ex/creator> <http://ex/person/{}> .\n", art, creator));
        nt.push_str(&format!("{} <http://ex/journal> <http://ex/journal/{}> .\n", art, journal));
        nt.push_str(&format!(
            "{} <http://ex/year> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            art, year
        ));
        // A padding literal so string escaping + value formatting are exercised in the bytes.
        nt.push_str(&format!(
            "{} <http://ex/title> \"Article {} — a \\\"quoted\\\" title, padding padding padding\" .\n",
            art, i
        ));
    }
    Graph::load_str(&nt, "ntriples").expect("load q04-class graph")
}

/// A tiny graph for the empty-result and small-shape cases (single chunk, `flush` never trips).
fn small_graph() -> Graph {
    let nt = "\
<http://ex/a> <http://ex/p> <http://ex/b> .
<http://ex/a> <http://ex/q> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://ex/b> <http://ex/p> <http://ex/c> .
<http://ex/b> <http://ex/q> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://ex/c> <http://ex/p> <http://ex/a> .
<http://ex/c> <http://ex/q> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> .
";
    Graph::load_str(nt, "ntriples").expect("load small graph")
}

const PFX: &str = "PREFIX ex: <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// Run each case in both flush modes.
fn corpus<'a>(q04: &'a Graph, small: &'a Graph) -> Vec<(&'static str, &'a Graph, String)> {
    let mut c: Vec<(&'static str, &Graph, String)> = Vec::new();

    // The two-column projection rules out the single-variable DISTINCT shortcut.
    c.push((
        "q04_distinct_multivar_join",
        q04,
        format!(
            "{PFX}SELECT DISTINCT ?creator ?journal WHERE {{ \
             ?a ex:creator ?creator . ?a ex:journal ?journal . ?a ex:year ?year \
             }} ORDER BY ?creator ?journal"
        ),
    ));
    // Without ORDER BY the final join can emit in probe order.
    c.push((
        "q04_distinct_multivar_join_unordered",
        q04,
        format!(
            "{PFX}SELECT DISTINCT ?creator ?journal WHERE {{ \
             ?a ex:creator ?creator . ?a ex:journal ?journal . ?a ex:year ?year }}"
        ),
    ));

    // 2. UNION of BGPs.
    c.push((
        "union_of_bgps",
        q04,
        format!(
            "{PFX}SELECT ?a ?v WHERE {{ \
             {{ ?a ex:creator ?v }} UNION {{ ?a ex:journal ?v }} \
             }} ORDER BY ?a ?v"
        ),
    ));

    // 3. LIMIT / OFFSET.
    c.push((
        "limit_offset",
        q04,
        format!("{PFX}SELECT ?a ?year WHERE {{ ?a ex:year ?year }} ORDER BY ?year ?a LIMIT 137 OFFSET 41"),
    ));

    // 4. Residual FILTER (a join with a post-join scalar filter).
    c.push((
        "residual_filter",
        q04,
        format!(
            "{PFX}SELECT ?a ?year WHERE {{ \
             ?a ex:year ?year . ?a ex:creator ?creator \
             FILTER(?year > 2005 && ?year < 2015) \
             }} ORDER BY ?a"
        ),
    ));

    // ORDER BY needs the full join.
    c.push((
        "order_by_full",
        q04,
        format!(
            "{PFX}SELECT ?creator ?journal ?year WHERE {{ \
             ?a ex:creator ?creator . ?a ex:journal ?journal . ?a ex:year ?year \
             }} ORDER BY DESC(?year) ?creator ?journal"
        ),
    ));

    // 6. Empty results — a matched shape that yields zero rows, and a projected-empty.
    c.push((
        "empty_no_match",
        small,
        format!("{PFX}SELECT ?s ?o WHERE {{ ?s ex:nonexistent ?o }}"),
    ));
    c.push((
        "empty_join_no_solutions",
        small,
        format!("{PFX}SELECT ?s WHERE {{ ?s ex:p ?mid . ?mid ex:p ?s FILTER(?s = ex:nonexistent) }}"),
    ));

    // A couple of small deterministic shapes so `flush = None` (single-chunk) and the
    // fast single-pattern scan are both in the corpus.
    c.push((
        "small_star",
        small,
        format!("{PFX}SELECT ?s ?p ?o WHERE {{ ?s ?p ?o }} ORDER BY ?s ?p ?o"),
    ));

    c
}

// ─── the differential driver ──────────────────────────────────────────────────

/// The two flush modes the harness exercises. `Some(64 KiB)` is the value both public
/// chunked entry points hand to `eval_select_json_emit`; `None` is the single-string
/// (`eval_select_json`) layout.
#[derive(Clone, Copy, Debug)]
enum Flush {
    /// `eval_select_json_emit(.., Some(JSON_CHUNK_BYTES = 64 KiB), ..)`, driven through
    /// both `query_json_chunks_with_budget` (Vec) and `query_json_stream_with_budget` (sink).
    SixtyFourKiB,
    /// `eval_select_json_emit(.., None, ..)` — the single-string `eval_select_json` layout.
    None,
}

/// Collect the emit-core chunks for `q` under `flush`, using the *streaming sink* front
/// door (`query_json_stream_with_budget`) for the `Some(64 KiB)` case.
fn stream_concat(g: &Graph, q: &str) -> String {
    let b = QueryBudget::unlimited();
    let mut out = String::new();
    query_json_stream_with_budget(g, q, &b, |c| {
        out.push_str(&c);
        std::ops::ControlFlow::Continue(())
    })
    .expect("stream query error");
    out
}

/// The emit-core concatenation under `flush`.
fn emit_concat(g: &Graph, q: &str, flush: Flush) -> String {
    let b = QueryBudget::unlimited();
    match flush {
        // Both `query_json_chunks_with_budget` (Vec) and the streaming sink go through
        // `eval_select_json_emit(.., Some(64 KiB), ..)`. Assert they AGREE, then return one.
        Flush::SixtyFourKiB => {
            let via_vec = query_json_chunks_with_budget(g, q, &b).expect("chunks query error").concat();
            let via_sink = stream_concat(g, q);
            assert_eq!(
                via_vec, via_sink,
                "the Vec and live-sink front doors of eval_select_json_emit(Some(64KiB)) must agree byte-for-byte"
            );
            via_vec
        }
        // `query_json` == join_chunks(eval_select_json_chunks(.., None)) == the
        // eval_select_json_emit(.., None, ..) concatenation (and the buffered reference).
        Flush::None => query_json(g, q).expect("buffered query error"),
    }
}

/// The buffered reference: `eval_select_json` (== `query_json`). Byte-identity is asserted
/// against THIS for every flush mode.
fn reference(g: &Graph, q: &str) -> String {
    query_json(g, q).expect("reference query error")
}

/// Run the full corpus under both flush modes, asserting byte-level order-sensitive
/// equality of the emit-concat against the buffered reference. Also self-checks that the
/// engine is DETERMINISTIC on each query (two reference evaluations agree) — otherwise a
/// cross-path byte-diff would be meaningless.
#[test]
fn stream_emit_concat_is_byte_identical_to_buffered_over_corpus() {
    let q04 = q04_graph(4000); // > 64 KiB of JSON on the wide shapes → multi-chunk
    let small = small_graph();
    let cases = corpus(&q04, &small);

    for (label, g, q) in &cases {
        // A byte comparison needs a deterministic reference.
        let ref1 = reference(g, q);
        let ref2 = reference(g, q);
        assert_eq!(ref1, ref2, "reference is non-deterministic for [{label}] — byte-diff would be meaningless: {q}");

        // A valid, closed SPARQL-results document (the empty cases still close correctly).
        assert!(ref1.starts_with("{\"head\""), "[{label}] reference must open a results doc: {}", &ref1[..ref1.len().min(40)]);
        assert!(ref1.ends_with("]}}"), "[{label}] reference must close the results doc");

        for flush in [Flush::None, Flush::SixtyFourKiB] {
            let got = emit_concat(g, q, flush);
            assert_eq!(
                got, ref1,
                "[{label}] emit-concat under {flush:?} is NOT byte-identical to the buffered reference: {q}"
            );
        }
    }
}

/// A dedicated case pinning that the wide q04-class result actually splits into MULTIPLE
/// chunks under `Some(64 KiB)` — otherwise the `flush = Some(64 KiB)` path would be
/// exercising only the single-chunk layout and the multi-chunk boundary logic would be
/// untested (a vacuity trap distinct from the byte-value mutation below).
#[test]
fn q04_class_result_is_genuinely_multi_chunk_under_64kib() {
    let q04 = q04_graph(4000);
    let q = format!(
        "{PFX}SELECT DISTINCT ?a ?creator ?journal ?year WHERE {{ \
         ?a ex:creator ?creator . ?a ex:journal ?journal . ?a ex:year ?year \
         }} ORDER BY ?a"
    );
    let b = QueryBudget::unlimited();

    let single = query_json(&q04, &q).unwrap();
    assert!(single.len() > 64 * 1024, "corpus must exceed one 64 KiB chunk (got {} bytes)", single.len());

    let chunks = query_json_chunks_with_budget(&q04, &q, &b).unwrap();
    assert!(chunks.len() > 1, "expected a genuinely multi-chunk stream, got {}", chunks.len());
    // First chunk opens, only the last closes — the boundary logic the byte-diff protects.
    assert!(chunks[0].starts_with("{\"head\""), "first chunk must carry the header");
    assert!(chunks.last().unwrap().ends_with("]}}"), "only the last chunk closes the document");
    assert!(!chunks[0].ends_with("]}}"), "the header chunk must not be the whole document");
    // The load-bearing invariant, on the wide multi-chunk shape.
    assert_eq!(chunks.concat(), single, "multi-chunk concat must be byte-identical to the buffered reference");
}

/// A one-byte change must fail the comparison itself.
#[test]
#[should_panic(expected = "MUTATION WITNESS: perturbed byte must differ")]
fn mutation_witness_a_perturbed_expected_byte_goes_red() {
    let g = small_graph();
    let q = format!("{PFX}SELECT ?s ?p ?o WHERE {{ ?s ?p ?o }} ORDER BY ?s ?p ?o");

    // The true emit-concat (Some(64 KiB) front door) and the true reference.
    let got = emit_concat(&g, &q, Flush::SixtyFourKiB);
    let reference = query_json(&g, &q).expect("reference query error");
    // Sanity: without perturbation they ARE equal (so the failure below is caused ONLY by
    // the deliberate perturbation, not a pre-existing mismatch).
    assert_eq!(got, reference, "pre-condition: unperturbed emit-concat must match the reference");

    // Perturb exactly one byte of the EXPECTED value. Pick an ASCII byte in the body and
    // flip it to a different ASCII byte so the corrupted expectation is still valid UTF-8
    // but differs from `got` in exactly one position.
    let mut perturbed = reference.clone().into_bytes();
    // Choose a mid-document position that is a plain ASCII letter/digit to flip.
    let pos = perturbed
        .iter()
        .position(|&b| b.is_ascii_alphanumeric() && b != b'h') // skip the "head" region start
        .map(|p| p + 8) // a little into the body, still ASCII in this corpus
        .filter(|&p| p < perturbed.len())
        .expect("corpus must contain an ASCII body byte to perturb");
    let original = perturbed[pos];
    perturbed[pos] = if original == b'z' { b'a' } else { original + 1 };
    let perturbed = String::from_utf8(perturbed).expect("single-byte ASCII flip stays valid UTF-8");

    // Confirm the perturbation actually changed a byte (guards against a no-op flip).
    assert_ne!(perturbed, reference, "internal: perturbation must change the expected string");

    // THE ASSERTION UNDER TEST: comparing the true emit-concat to the perturbed
    // expectation MUST fail — the harness's byte-level equality is non-vacuous.
    assert_eq!(got, perturbed, "MUTATION WITNESS: perturbed byte must differ from the true emit-concat");
}

// ─── streamed joins ───────────────────────────────────────────────────────────

/// Restores the block settings of the thread, which the test runner may reuse.
struct Blocks((usize, usize, usize));

impl Blocks {
    fn of(first: usize, max: usize) -> Self {
        Blocks(streaming::set_blocks(first, max, 0))
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        let (first, max, min_rows) = self.0;
        streaming::set_blocks(first, max, min_rows);
    }
}

fn serial_and_parallel(test: impl Fn(&str) + Sync) {
    #[cfg(not(feature = "parallel"))]
    test("serial");
    #[cfg(feature = "parallel")]
    for (threads, mode, threshold) in [(1, "serial", usize::MAX), (3, "parallel", 1)] {
        rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("pool").install(|| {
            let rows = streaming::set_parallel_rows(threshold);
            test(mode);
            streaming::set_parallel_rows(rows);
        });
    }
}

/// Tags with a few topics each, topics with many documents, documents with citations, a year
/// (an inline integer) and an escaped title. Every step up multiplies the size by about ten.
fn documents(docs: usize) -> String {
    let topics = docs / 10;
    let mut nt = String::new();
    for t in 0..topics {
        let _ = writeln!(nt, "<http://e/t{t}> <http://e/in> <http://e/f{}> .", t % 200);
        let _ = writeln!(nt, "<http://e/t{t}> <http://e/a> <http://e/Topic> .");
    }
    for d in 0..docs {
        let _ = writeln!(nt, "<http://e/d{d}> <http://e/topic> <http://e/t{}> .", d * 7 % topics);
        let _ = writeln!(
            nt,
            "<http://e/d{d}> <http://e/year> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            1950 + d % 75
        );
        let _ = writeln!(nt, "<http://e/d{d}> <http://e/title> \"A \\\"quoted\\\" title {}\"@en .", d % 90);
        for c in 0..10 {
            let _ = writeln!(nt, "<http://e/d{d}> <http://e/cites> <http://e/d{}> .", (d * (c + 3) + c) % docs);
        }
    }
    nt
}

fn iri(name: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(format!("http://e/{name}")))
}

/// The same documents in each storage form, with and without pending updates.
/// The updates delete and add matches of the patterns below.
fn stores(docs: usize) -> Vec<(&'static str, Graph)> {
    let nt = documents(docs);
    let update = |mut g: Graph| {
        let (mut inserts, mut deletes) = (Vec::new(), Vec::new());
        for i in 0..60 {
            let d = format!("d{}", i * 3);
            deletes.push([iri(&d), iri("topic"), iri(&format!("t{}", i * 21 % (docs / 10)))]);
            inserts.push([iri(&format!("new{i}")), iri("topic"), iri(&format!("t{}", i % 5))]);
            inserts.push([iri(&format!("new{i}")), iri("cites"), iri(&d)]);
            inserts.push([iri(&d), iri("cites"), iri(&format!("new{i}"))]);
        }
        inserts.push([iri("t1"), iri("in"), iri("f7")]);
        g.apply_delta(&inserts, &deletes).expect("update");
        g
    };
    let raw = || Graph::load_str(&nt, "ntriples").expect("load");
    vec![
        ("raw", raw()),
        ("compressed", raw().into_compressed()),
        ("raw with updates", update(raw())),
        ("compressed with updates", update(raw().into_compressed())),
    ]
}

fn solutions(json: &str) -> Vec<String> {
    let doc: serde_json::Value = serde_json::from_str(json).expect("a results document");
    let mut rows: Vec<String> =
        doc["results"]["bindings"].as_array().expect("bindings").iter().map(|b| b.to_string()).collect();
    rows.sort_unstable();
    rows
}

/// Whether `part` is contained in `all`, counting duplicates. Both are sorted.
fn is_sub_multiset(part: &[String], all: &[String]) -> bool {
    let mut all = all.iter();
    part.iter().all(|row| all.any(|x| x == row))
}

struct Streamed {
    joins: usize,
    parallel: usize,
    blocks: usize,
    rows: usize,
}

/// Runs `body` with `slice` appended and checks the contract of its path.
fn check(label: &str, g: &Graph, body: &str, slice: Option<(usize, usize)>) -> Streamed {
    let full = format!("PREFIX : <http://e/> {body}");
    let query = slice.map_or_else(|| full.clone(), |(limit, offset)| format!("{full} LIMIT {limit} OFFSET {offset}"));
    streaming::reset_stats();
    let got = stream_concat(g, &query);
    let (joins, blocks, _) = streaming::stats();
    let parallel = streaming::parallel_steps();
    let rows = streaming::set_parallel_rows(usize::MAX);
    assert_eq!(got, stream_concat(g, &query), "[{label}] not deterministic: {query}");
    streaming::set_parallel_rows(rows);
    let buffered = query_json(g, &query).expect("buffered");
    let rows = solutions(&got);
    if joins == 0 {
        assert_eq!(got, buffered, "[{label}] the fallback must not change a byte: {query}");
    } else if let Some((limit, offset)) = slice {
        assert!(got == buffered, "[{label}] changed slice order or header: {query}");
        let all = solutions(&query_json(g, &full).expect("unsliced"));
        assert_eq!(rows.len(), limit.min(all.len().saturating_sub(offset)), "[{label}] {query}");
        assert!(is_sub_multiset(&rows, &all), "[{label}] not solutions of the unsliced query: {query}");
    } else {
        let expected = solutions(&buffered);
        assert!(rows == expected, "[{label}] {} solutions, expected {}: {query}", rows.len(), expected.len());
        assert!(got == buffered, "[{label}] changed solution order or header: {query}");
    }
    Streamed { joins, parallel, blocks, rows: rows.len() }
}

#[test]
fn streamed_shapes_match_the_buffered_result_in_many_blocks() {
    let stores = stores(4000);
    let queries = [
        "SELECT * { ?t :in :f7 . ?d :topic ?t }",
        "SELECT ?e ?t { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e }",
        // Projected away, so that equal solutions repeat.
        "SELECT ?t { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e }",
        "SELECT REDUCED ?t ?y { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e . ?e :year ?y }",
        "SELECT DISTINCT ?t ?y { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e . ?e :year ?y }",
        "SELECT DISTINCT ?t ?y ?z { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e . ?e :year ?y }",
        // Pushed into a probe.
        "SELECT ?d ?y { ?t :in :f7 . ?d :topic ?t . ?d :year ?y FILTER(?y < 2010) }",
        // Residual filters, and errors that remove the solution.
        "SELECT ?d ?y { ?t :in :f7 . ?d :topic ?t . ?d :year ?y FILTER(?y >= 1960 && ?y < 2010) }",
        "SELECT ?d { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e . ?e :year ?y FILTER(?y + 1 > 1990 || ?d != ?e) }",
        "SELECT ?t ?n { ?t :in :f7 . ?d :topic ?t . ?d :title ?n FILTER((strends(str(?n), '41') || strends(str(?n), '21')) && lang(?n) = 'en') }",
        "SELECT ?t ?e { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e FILTER(!(?e > 3)) }",
        "SELECT ?d ?e { ?t :in :f7 . ?d :topic ?t . ?d :cites ?e FILTER(IF(sameTerm(?e, ?d), false, ?d NOT IN (:d1, :d2))) }",
        // Range-pruned scan.
        "SELECT ?d ?e { ?d :year ?y . ?d :cites ?e FILTER(?y > 2020) }",
        // A blank node joins but does not appear.
        "SELECT * { ?t :in :f7 . [] :topic ?t ; :cites ?e }",
        // Branches with different columns, an empty one and one without a join.
        "SELECT ?x ?y ?z { { ?x :in :f7 . ?y :topic ?x } UNION { ?z :in :f8 . ?x :topic ?z } UNION { ?x :no ?y } UNION { ?x :in ?z } }",
        "SELECT DISTINCT ?x ?y { { ?x :in :f7 . ?y :topic ?x } UNION { ?x :in :f7 . ?y :topic ?x . ?y :cites ?z } }",
    ];
    let regex = "SELECT ?d ?n { ?t :in :f7 . ?d :topic ?t . ?d :title ?n FILTER(!regex(str(?n), '[24]1$')) }";
    serial_and_parallel(|mode| {
        let _blocks = Blocks::of(8, 32);
        for (store, g) in &stores {
            for query in queries.into_iter().chain(cfg!(feature = "regex").then_some(regex)) {
                let ran = check(store, g, query, None);
                assert!(ran.joins == 1 && ran.blocks > 1, "[{store}] must be streamed in blocks: {query}");
                if ran.rows > ran.blocks {
                    assert_eq!(ran.parallel > 0, mode == "parallel", "[{store}] {query}");
                }
                for slice in [(1, 0), (40, 33), (100_000, 5), (10, 100_000)] {
                    check(store, g, query, Some(slice));
                }
            }
        }
    });
}

fn check_budget(g: &Graph, query: &str, budget: &QueryBudget) -> (usize, bool) {
    let expected = query_json_with_budget(g, query, budget);
    streaming::reset_stats();
    let mut text = String::new();
    let got = query_json_stream_with_budget(g, query, budget, |part| {
        text.push_str(&part);
        ControlFlow::Continue(())
    });
    let streamed = streaming::stats().0;
    if got.is_err() {
        assert!(!text.ends_with("]}}"), "{query}");
    }
    assert!(got.map(|_| text) == expected, "{budget:?} {query}");
    let parts = query_json_chunks_with_budget(g, query, budget);
    assert!(parts.map(|p| p.concat()) == expected, "{budget:?} {query}");
    (streamed, expected.is_err())
}

/// Random connected BGPs with random modifiers over predicates of growing size.
#[test]
fn random_joins_match_the_buffered_result() {
    serial_and_parallel(|mode| {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) % n
        };
        let (mut streamed, mut limited, mut refused) = (0, 0, 0);
        for round in 0..9 {
            let mut nt = String::new();
            for (p, triples) in [12, 150, 900, 2500, 4000].into_iter().enumerate() {
                for _ in 0..triples {
                    // The square favours a few heavy nodes.
                    let s = below(24) * below(25);
                    let _ = match below(3) {
                        0 => writeln!(nt, "<http://e/n{s}> <http://e/p{p}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .", below(50)),
                        _ => writeln!(nt, "<http://e/n{s}> <http://e/p{p}> <http://e/n{}> .", below(600)),
                    };
                }
            }
            let mut g = Graph::load_str(&nt, "ntriples").expect("load");
            if round % 2 == 1 {
                g = g.into_compressed();
            }
            if round % 3 == 1 {
                let node = |n: u64| iri(&format!("n{n}"));
                let edits: Vec<[Term; 3]> =
                    (0..80).map(|_| [node(below(600)), iri(&format!("p{}", below(5))), node(below(600))]).collect();
                g.apply_delta(&edits[..60], &edits[40..]).expect("update");
            }
            let _blocks = Blocks::of(1 + below(20) as usize, 1 + below(200) as usize);
            for _ in 0..15 {
                let mut bgp = |first: u64| {
                    let mut text = match below(3) {
                        0 => format!("?v0 :p{first} ?v1 "),
                        1 => format!("?v0 :p{first} :n{} . ?v0 :p{} ?v1 ", below(200), 1 + below(4)),
                        _ => format!(":n{} :p{first} ?v0 . ?v0 :p{} ?v1 ", below(200), 1 + below(4)),
                    };
                    for v in 2..2 + below(3) {
                        let _ = match below(3) {
                            0 => write!(text, ". ?v{v} :p{} ?v{} ", 1 + below(4), below(v)),
                            1 => write!(text, ". ?v{} :p{} ?v{v} ", below(v), 1 + below(4)),
                            _ => write!(text, ". ?v{} ?q{v} ?v{v} ", below(v)),
                        };
                    }
                    match below(6) {
                        0 => text.push_str("FILTER(?v1 > 20) "),
                        1 => text.push_str("FILTER(isIRI(?v1) && ?v0 != ?v1) "),
                        2 => text.push_str("FILTER(?v0 * 2 < 30 || !bound(?v9)) "),
                        _ => {}
                    }
                    text
                };
                let (a, b) = (bgp(0), bgp(1));
                let body = if below(3) == 0 { format!("{{ {a} }} UNION {{ {b} }}") } else { a };
                let form = ["SELECT", "SELECT", "SELECT DISTINCT", "SELECT REDUCED"][below(4) as usize];
                let vars = ["*", "?v0 ?v1", "?v2 ?v1", "?v3 ?v0 ?none"][below(4) as usize];
                let slice = (below(3) == 0).then(|| (below(300) as usize, below(60) as usize));
                let body = format!("{form} {vars} {{ {body} }}");
                let ran = check(&format!("{mode} round {round}"), &g, &body, slice);
                streamed += ran.joins;
                if ran.joins == 0 {
                    continue;
                }
                let mut query = format!("PREFIX : <http://e/> {body}");
                if let Some((len, start)) = slice {
                    write!(query, " LIMIT {len} OFFSET {start}").unwrap();
                }
                let rows = [ran.rows.saturating_sub(1), ran.rows, 5000][round % 3];
                for budget in [
                    QueryBudget { max_rows: Some(rows), ..Default::default() },
                    QueryBudget { max_bytes: Some(rows * 3 * size_of::<Id>()), ..Default::default() },
                ] {
                    let (sent, failed) = check_budget(&g, &query, &budget);
                    limited += sent;
                    refused += usize::from(failed);
                }
            }
        }
        assert!(streamed > 30, "only {streamed} queries were streamed");
        assert!(limited > 0 && refused > 0 && refused < 2 * streamed);
    });
}

/// With the default settings the first solutions leave while most matches are still ahead.
#[test]
fn first_solutions_leave_before_the_last_join_finishes() {
    const DOCS: usize = 20_000;
    let query = "PREFIX : <http://e/> SELECT ?t ?d { ?t :in ?f . ?d :topic ?t }";
    let mut nt = String::new();
    for d in 0..DOCS {
        let _ = writeln!(nt, "<http://e/t{d}> <http://e/in> <http://e/f> .");
        for i in 0..10 {
            let _ = writeln!(nt, "<http://e/d{d}x{i}> <http://e/topic> <http://e/t{d}> .");
        }
    }
    let raw = Graph::load_str(&nt, "ntriples").expect("load");
    let compressed = Graph::load_str_compressed(&nt, "ntriples").expect("load");
    for (store, g) in [("raw", &raw), ("compressed", &compressed)] {
        streaming::reset_stats();
        let mut first = None;
        let mut text = String::new();
        query_json_stream_with_budget(g, query, &QueryBudget::unlimited(), |chunk| {
            first.get_or_insert_with(|| streaming::stats().2);
            text.push_str(&chunk);
            ControlFlow::Continue(())
        })
        .expect("stream");
        let (joins, blocks, joined) = streaming::stats();
        assert_eq!((joins, joined), (1, 10 * DOCS), "[{store}]");
        assert!(blocks > 1, "[{store}]");
        assert!(
            first.expect("a chunk") < joined / 2,
            "[{store}] joined {first:?} before the first chunk"
        );
        assert_eq!(text.matches("{\"t\":").count(), 10 * DOCS);

        streaming::reset_stats();
        let mut chunks = 0;
        query_json_stream_with_budget(g, query, &QueryBudget::unlimited(), |_| {
            chunks += 1;
            ControlFlow::Break(())
        })
        .expect("a stopped stream is not an error");
        assert_eq!(chunks, 1, "[{store}]");
        assert_eq!(
            Some(streaming::stats().2),
            first,
            "[{store}] kept joining after break"
        );
    }
}

/// A posting list can be larger than the whole block.
#[test]
fn a_heavy_key_is_split_into_blocks() {
    let mut nt = String::from("<http://e/hub> <http://e/in> <http://e/f> .\n");
    for d in 0..5000 {
        let _ = writeln!(nt, "<http://e/d{d}> <http://e/topic> <http://e/hub> .");
        let _ = writeln!(nt, "<http://e/x{d}> <http://e/topic> <http://e/t{d}> .");
        let _ = writeln!(nt, "<http://e/d{d}> <http://e/cites> <http://e/x{d}> .");
        let _ = writeln!(nt, "<http://e/x{d}> <http://e/cites> <http://e/d{d}> .");
    }
    let raw = Graph::load_str(&nt, "ntriples").expect("load");
    let compressed = Graph::load_str_compressed(&nt, "ntriples").expect("load");
    serial_and_parallel(|_| {
        let _blocks = Blocks::of(16, 16);
        for (store, g) in [("raw", &raw), ("compressed", &compressed)] {
            let one = check(store, g, "SELECT ?t ?d { ?t :in :f . ?d :topic ?t }", None);
            assert_eq!((one.joins, one.rows), (1, 5000), "[{store}]");
            let two = check(store, g, "SELECT ?t ?e { ?t :in :f . ?d :topic ?t . ?d :cites ?e }", None);
            assert_eq!((two.joins, two.rows), (1, 5000), "[{store}]");
            assert!(one.blocks > 300 && two.blocks > 300, "[{store}] {} and {} blocks", one.blocks, two.blocks);
        }
        // A working-set cap may keep a speculative join buffered.
        streaming::reset_stats();
        let budget = QueryBudget { max_bytes: Some(130_000), ..QueryBudget::unlimited() };
        let query = "PREFIX : <http://e/> SELECT ?t ?e { ?t :in :f . ?d :topic ?t . ?d :cites ?e }";
        let chunks = query_json_chunks_with_budget(&compressed, query, &budget).expect("within the cap");
        assert_eq!(solutions(&chunks.concat()).len(), 5000);
        assert_eq!(chunks.concat(), query_json_with_budget(&compressed, query, &budget).unwrap());
    });
}

fn products(keys: usize, per_key: usize) -> Graph {
    let mut ttl = String::from("@prefix : <http://e/> .\n:k0 :in :f .\n");
    for i in 0..keys * per_key {
        let k = i % keys;
        writeln!(ttl, ":x{i} :left :k{k} . :k{k} :right {i} .").unwrap();
    }
    for i in 0..3000 {
        writeln!(ttl, ":k0 :many :m{i} .").unwrap();
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

#[cfg(all(
    feature = "dp-planner",
    feature = "parallel",
    not(feature = "yannakakis")
))]
#[test]
fn direct_hash_delivers_in_buffered_probe_order() {
    let mut ttl = String::from("@prefix : <http://e/> .\n");
    for i in 0..51_000 {
        writeln!(ttl, ":x{i} :key :k{} . :x{i} :name {i} .", i % 17_000).unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX : <http://e/> SELECT DISTINCT ?n ?m {
        ?x :key ?k . ?x :name ?n . ?y :key ?k . ?y :name ?m FILTER(?n < ?m)
    }";
    let budget = QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    let expected = query_json_with_budget(&g, query, &budget).unwrap();
    serial_and_parallel(|mode| {
        streaming::reset_stats();
        let mut first = None;
        let mut text = String::new();
        query_json_stream_with_budget(&g, query, &budget, |part| {
            first.get_or_insert_with(|| streaming::stats().2);
            text.push_str(&part);
            ControlFlow::Continue(())
        })
        .unwrap();
        assert!(text == expected, "{mode}");
        assert_eq!(streaming::joins(), [1, 0, 0], "{mode}");
        assert!(first.unwrap() < streaming::stats().2, "{mode}");
    });
}

#[test]
fn an_estimate_over_the_cap_keeps_the_error_before_delivery() {
    let g = products(1, 260);
    let query = "PREFIX : <http://e/> SELECT ?x ?n { ?x :left ?k . ?k :right ?n }";
    let run = || {
        let _blocks = Blocks::of(64, 128);
        for budget in [
            QueryBudget {
                max_rows: Some(4096),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(4096 * size_of::<Id>()),
                ..Default::default()
            },
        ] {
            let error = query_json_with_budget(&g, query, &budget).unwrap_err();
            streaming::reset_stats();
            let result =
                query_json_stream_with_budget(&g, query, &budget, |_| panic!("early output"));
            assert_eq!(result, Err(error));
            assert_eq!(streaming::stats().0, 0);
        }
    };
    #[cfg(feature = "dp-planner")]
    sparq_engine::without_dp_planner(run);
    #[cfg(not(feature = "dp-planner"))]
    run();
}

#[test]
fn each_probe_stops_inside_a_single_key() {
    let g = products(1, 260);
    let cases = [
        ("?x :left ?k . ?k :right ?n FILTER(?n >= 0)", [1, 0, 0]),
        ("?x :left ?k . ?k :right ?n", [0, 1, 0]),
        ("?k :in :f . ?k :many ?n", [0, 0, 1]),
    ];
    for (body, joins) in cases {
        let query = format!("PREFIX : <http://e/> SELECT * {{ {body} }}");
        let buffered = query_json(&g, &query).unwrap();
        serial_and_parallel(|mode| {
            let _blocks = Blocks::of(64, 512);
            streaming::reset_stats();
            let got = stream_concat(&g, &query);
            assert_eq!(streaming::joins(), joins, "{mode} {body}");
            assert!(got == buffered, "{mode} {body}");
            let total = streaming::stats().2;
            streaming::reset_stats();
            let mut calls = 0;
            query_json_stream_with_budget(&g, &query, &QueryBudget::unlimited(), |part| {
                calls += 1;
                assert!(buffered.starts_with(&part));
                ControlFlow::Break(())
            })
            .unwrap();
            assert_eq!(calls, 1);
            let joined = streaming::stats().2;
            assert!(
                joined > 0 && joined < total,
                "{mode} {body}: {joined} of {total}"
            );
        });
    }
}

#[test]
fn union_prefix_keeps_unbound_keys_and_the_combined_width() {
    let _blocks = Blocks::of(8, 32);
    let graph = products(1, 80);
    let prefix = "{ ?x :left ?k } UNION { ?a :right ?b }";
    let join = "{ ?s :left ?t . ?t :right ?v }";
    let query = format!("SELECT DISTINCT ?x {{ {prefix} UNION {join} }}");
    let ran = check("unbound", &graph, &query, None);
    assert_eq!((ran.joins, ran.rows), (1, 81));

    // The last join has no matches, but contributes three columns to the union.
    let query = "PREFIX : <http://e/> SELECT ?x {
        { ?x :left ?k } UNION { ?t :in ?v . ?t :left ?w }
    }";
    let budget = QueryBudget {
        max_bytes: Some(80 * 3 * size_of::<Id>()),
        ..Default::default()
    };
    let (_, failed) = check_budget(&graph, query, &budget);
    assert!(failed);
}

#[test]
fn large_slices_keep_the_driver_order_and_stop_at_the_limit() {
    let g = products(200, 12);
    let join = "{ ?x :left ?k . ?k :right ?n FILTER(?n >= 0) }";
    let prefix = "{ ?x :left ?k } UNION { ?k :right ?n }";
    for body in [
        format!("SELECT ?x ?n {join}"),
        format!("SELECT DISTINCT ?x ?n {join}"),
        format!("SELECT ?x ?n {{ {prefix} UNION {join} }}"),
        format!("SELECT DISTINCT ?x ?n {{ {prefix} UNION {join} UNION {join} }}"),
    ] {
        let q = format!("PREFIX : <http://e/> {body} LIMIT 18000 OFFSET 137");
        let buffered = query_json(&g, &q).unwrap();
        let _blocks = Blocks::of(128, 512);
        streaming::reset_stats();
        let got = stream_concat(&g, &q);
        assert!(got == buffered, "{q}");
        let (streamed, blocks, joined) = streaming::stats();
        assert_eq!(streamed, 1, "{q}");
        assert!(blocks > 1 && joined < 200 * 12 * 12, "{q} joined {joined}");
        assert_eq!(solutions(&got).len(), 18000, "{q}");
    }
}

/// Each block of the driver and the estimate fit the cap. Only the whole result does not.
#[test]
fn a_large_limit_under_a_cap_fails_before_delivery() {
    let mut ttl = String::from("@prefix : <http://e/> .\n");
    for i in 0..3000 {
        // Every other row has its own key. The rest share 100 keys.
        let k = if i % 2 == 0 { i } else { i / 2 % 100 * 2 + 1 };
        writeln!(ttl, ":x{i} :left :k{k} . :k{k} :right {i} .").unwrap();
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let query = "PREFIX : <http://e/> SELECT ?x ?n { ?x :left ?k . ?k :right ?n } LIMIT 18000";
    let run = |max_rows| {
        let budget = QueryBudget { max_rows, ..QueryBudget::unlimited() };
        streaming::reset_stats();
        let mut text = String::new();
        let result = query_json_stream_with_budget(&g, query, &budget, |part| {
            text.push_str(&part);
            ControlFlow::Continue(())
        });
        assert_eq!(result.map(|()| text.clone()), query_json_with_budget(&g, query, &budget));
        (streaming::stats().0, text)
    };
    let _blocks = Blocks::of(128, 512);
    assert_eq!(run(None).0, 1);
    for cap in [8_000, 17_000] {
        assert_eq!(run(Some(cap)), (0, String::new()), "{cap}");
    }
}

/// A large probe side is looked up in several steps. Most of its rows have no match.
#[test]
fn sparse_matches_keep_the_probe_order() {
    // The smaller side decides between the hash table and direct slots.
    for step in [2, 1] {
        let mut ttl = String::from("@prefix : <http://e/> .\n");
        for i in 0..60_000 {
            writeln!(ttl, ":x{i} :left :k{} .", i * 7 % 60_000).unwrap();
            if i % step == 0 {
                writeln!(ttl, ":k{} :right {i} .", if i % 60 == 0 { i } else { i + 100_000 }).unwrap();
            }
        }
        writeln!(ttl, ":k60 :right 1, 2, 3 .").unwrap();
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let query = "PREFIX : <http://e/> SELECT ?x ?n { ?x :left ?k . ?k :right ?n FILTER(?n >= 0) }";
        let buffered = query_json(&g, query).unwrap();
        assert_eq!(solutions(&buffered).len(), 1003);
        serial_and_parallel(|mode| {
            let _blocks = Blocks::of(64, 512);
            streaming::reset_stats();
            assert!(stream_concat(&g, query) == buffered, "{mode} {step}");
            assert_eq!(streaming::joins(), [1, 0, 0], "{mode} {step}");
        });
    }
}

/// Everything outside the admitted class keeps its bytes, also with tiny blocks.
#[test]
fn other_shapes_keep_the_buffered_bytes() {
    let _blocks = Blocks::of(8, 32);
    let g = Graph::load_str(&documents(600), "ntriples").expect("load");
    for query in [
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t } ORDER BY ?d",
        "SELECT ?t (COUNT(?d) AS ?n) { ?t :in :f7 . ?d :topic ?t } GROUP BY ?t",
        "SELECT ?d (?y + 1 AS ?z) { ?t :in :f7 . ?d :topic ?t . ?d :year ?y }",
        "SELECT ?t ?d ?x { ?t :in :f7 . ?d :topic ?t OPTIONAL { ?d :no ?x } }",
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t MINUS { ?d :cites :d1 } }",
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t FILTER EXISTS { ?d :cites :d1 } }",
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic+ ?t }",
        "SELECT ?t ?d { VALUES ?t { :t1 :t2 } ?t :in ?f . ?d :topic ?t }",
        #[cfg(feature = "regex")]
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t FILTER(regex(str(?d), 'd99999$')) }",
        "SELECT ?a ?b ?c { ?a :cites ?b . ?b :cites ?c . ?c :cites ?a }",
        "SELECT ?t ?u { ?t :in :f7 . ?u :in :f8 }",
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t FILTER(rand() < 2) }",
    ] {
        assert_eq!(check("raw", &g, query, None).joins, 0, "must stay buffered: {query}");
    }
}

/// The graph of a dataset clause is streamed like any other. `GRAPH` is not.
#[test]
fn named_graphs() {
    let _blocks = Blocks::of(8, 32);
    let nq: String = documents(600)
        .lines()
        .enumerate()
        .map(|(i, line)| format!("{} <http://e/g{}> .\n", line.trim_end_matches(" ."), i % 2))
        .collect();
    let g = Graph::load_dataset(&nq, "nquads").expect("load");
    let join = "{ ?t :in :f7 . ?d :topic ?t . ?d :cites ?e }";
    let from = check("from", &g, &format!("SELECT ?t ?e FROM :g0 FROM :g1 {join}"), None);
    assert!(from.joins == 1 && from.rows > 0);
    assert_eq!(check("default", &g, &format!("SELECT ?t ?e {join}"), None).rows, 0);
    let named = check("graph", &g, &format!("SELECT ?t ?e {{ GRAPH :g0 {join} }}"), None);
    assert_eq!(named.joins, 0);

    let base = Graph::load_str(&documents(600), "ntriples").unwrap();
    let view = sparq_engine::DatasetView {
        base: &base,
        named: Default::default(),
        default: Default::default(),
    };
    let seen = sparq_engine::with_view(&view, || {
        check("view", &base, &format!("SELECT ?t ?e {join}"), None)
    });
    assert!(seen.rows > 0 && seen.joins == 0);
}

/// Small results keep the buffered order and their single chunk without any setting.
#[test]
fn small_results_are_not_streamed() {
    let g = Graph::load_str(&documents(4000), "ntriples").expect("load");
    for query in [
        "SELECT ?t ?d { ?t :in :f7 . ?d :topic ?t }",
        "SELECT ?t ?e { :d7 :topic ?t . :d7 :cites ?e }",
        "SELECT ?e ?n { :d7 :cites ?e . ?e :title ?n }",
        "SELECT ?t ?d ?e { ?t :a :Topic . ?d :topic ?t } LIMIT 10",
    ] {
        assert_eq!(check("defaults", &g, query, None).joins, 0, "{query}");
    }
}

/// A limit that trips after the first chunk ends as an error and an unclosed document.
#[test]
fn limits_stop_a_stream_without_closing_the_document() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    serial_and_parallel(|mode| {
        let _blocks = Blocks::of(64, 64);
        // Both inputs fit the caps. Four keys produce more rows than the estimate. The first of
        // them fits, so chunks leave before a later one is refused, which happens as a whole.
        let mut nt = String::new();
        for d in 0..1200 {
            let t = if d < 200 { d % 4 } else { d };
            writeln!(nt, "<urn:d{d}> <urn:topic> <urn:t{t}> .").unwrap();
            writeln!(nt, "<urn:t{t}> <urn:in> <urn:f{d}> .").unwrap();
        }
        let g = Graph::load_str(&nt, "ntriples").unwrap();
        let query = "SELECT ?t ?d { ?t <urn:in> ?f . ?d <urn:topic> ?t }";
        let flag = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let none = QueryBudget::unlimited;
        for (budget, reason) in [
            (QueryBudget { max_rows: Some(10_000), ..none() }, "max-rows"),
            (QueryBudget { max_bytes: Some(100_000), ..none() }, "max-bytes"),
            (none().with_cancel(flag.clone()), "cancelled"),
            (QueryBudget { deadline: Some(deadline), ..none() }, "timeout"),
        ] {
            streaming::reset_stats();
            let mut text = String::new();
            let mut chunks = 0;
            let result = query_json_stream_with_budget(&g, query, &budget, |chunk| {
                chunks += 1;
                text.push_str(&chunk);
                match reason {
                    "cancelled" => flag.store(true, Ordering::Relaxed),
                    "timeout" => std::thread::sleep(deadline.saturating_duration_since(Instant::now())),
                    _ => {}
                }
                ControlFlow::Continue(())
            });
            assert_eq!(result.unwrap_err(), format!("query budget exceeded ({reason})"));
            assert_eq!(streaming::stats().0, 1, "{mode} {reason}");
            assert!(chunks >= 1 && !text.ends_with("]}}"), "{mode} {reason}: {chunks} chunks");
        }

        // The ordinary small LIMIT driver keeps priority. A prefix that exceeds the
        // working-set cap must fail before handing anything to the caller.
        let g = Graph::load_str(&documents(4000), "ntriples").expect("load");
        let join = "SELECT ?t ?e { ?t :in ?f . ?d :topic ?t . ?d :cites ?e }";
        for limit in ["", " LIMIT 2000"] {
            let query = format!("PREFIX : <http://e/> {join}{limit}");
            streaming::reset_stats();
            let _ = stream_concat(&g, &query);
            assert_eq!(streaming::stats().0, usize::from(limit.is_empty()), "without a cap{limit}");
            streaming::reset_stats();
            let budget = QueryBudget { max_rows: Some(3000), ..none() };
            let mut chunks = 0;
            let result = query_json_stream_with_budget(&g, &query, &budget, |_| {
                chunks += 1;
                ControlFlow::Continue(())
            });
            assert_eq!(streaming::stats().0, 0, "over the cap{limit}");
            assert!(result.is_ok() || chunks == 0);
            assert!(result.is_err() || !limit.is_empty());
        }
    });
}

/// Each input fits the cap by itself. All solutions of the join take the same number of bytes.
fn scans_and_a_join(scan: usize, join: usize) -> Graph {
    let mut nt = String::from("<http://e/hub> <http://e/in> <http://e/f> .\n");
    for d in 10_000..10_000 + scan {
        let _ = writeln!(nt, "<http://e/s{d}> <http://e/p> <http://e/o{d}> .");
        let _ = writeln!(nt, "<http://e/s{d}> <http://e/q> <http://e/o{d}> .");
    }
    for d in 10_000..10_000 + join {
        let _ = writeln!(nt, "<http://e/d{d}> <http://e/topic> <http://e/hub> .");
        if d < 11_000 {
            let _ = writeln!(nt, "<http://e/x{d}> <http://e/topic> <http://e/t{d}> .");
        }
    }
    Graph::load_str(&nt, "ntriples").expect("load")
}

/// Every solution that DISTINCT reads counts towards the caps, also in a branch without a join
/// and if it is a repeated one or skipped by OFFSET. The buffered evaluator holds them all and refuses the same queries.
#[test]
fn dropped_solutions_count_towards_the_limits() {
    let scans = "{ ?s :p ?o } UNION { ?s :q ?o }";
    let queries = [
        // The estimate is over the cap, so the refusal comes before any chunk.
        (format!("SELECT DISTINCT ?s ?o {{ {scans} }} OFFSET 15000 LIMIT 500"), 0),
        ("SELECT DISTINCT ?s ?o { ?s ?p ?o FILTER(strlen(str(?s)) > 5) } OFFSET 15000 LIMIT 500".into(), 0),
        // The estimate is too low, and each branch alone is below the cap.
        ("SELECT DISTINCT ?s ?o { { ?s :p ?o } UNION { ?o :in :f . ?s :topic ?o } } OFFSET 15000 LIMIT 500".into(), 1),
        // Only the last branch can stream while a later plan might retry.
        ("SELECT DISTINCT ?s ?o { { ?o :in :f . ?s :topic ?o } UNION { ?s :p ?o FILTER(strlen(str(?s)) > 5) } }".into(), 0),
        // The second branch only repeats the first, so the different solutions fit the cap.
        ("SELECT DISTINCT ?s ?o { { ?o :in :f . ?s :topic ?o } UNION { ?o :in :f . ?s :topic ?o } }".into(), 1),
    ];
    let raw = scans_and_a_join(8000, 8000);
    let compressed = scans_and_a_join(8000, 8000).into_compressed();
    serial_and_parallel(|mode| {
        let _blocks = Blocks::of(64, 256);
        for (store, g) in [("raw", &raw), ("compressed", &compressed)] {
            for (query, streamed) in &queries {
                let query = format!("PREFIX : <http://e/> {query}");
                for budget in [
                    QueryBudget { max_rows: Some(12_000), ..QueryBudget::unlimited() },
                    QueryBudget { max_bytes: Some(12_000 * 2 * size_of::<Id>()), ..QueryBudget::unlimited() },
                ] {
                    let mut text = String::new();
                    streaming::reset_stats();
                    let result = query_json_stream_with_budget(g, &query, &budget, |chunk| {
                        text.push_str(&chunk);
                        ControlFlow::Continue(())
                    });
                    let refusal = query_json_with_budget(g, &query, &budget).expect_err("over the cap when buffered");
                    assert_eq!(result.expect_err("over the cap"), refusal, "[{mode} {store}] {query}");
                    assert_eq!(streaming::stats().0, *streamed, "[{mode} {store}] {query}");
                    assert!(!text.ends_with("]}}") && (*streamed == 1 || text.is_empty()), "[{mode} {store}] {query}");
                }
            }
        }
    });
}

/// A consumer that cancels with the last chunk of solutions gets no closed document, and one
/// that cancels between two branches does not wait for the scan of the second.
#[test]
fn a_cancellation_is_seen_after_the_last_solution_and_in_a_scan() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let _blocks = Blocks::of(64, 512);
    let run = |g: &Graph, body: &str, cancel: bool| {
        let flag = Arc::new(AtomicBool::new(false));
        let mut chunks = Vec::new();
        streaming::reset_stats();
        let budget = QueryBudget::unlimited().with_cancel(flag.clone());
        let query = format!("PREFIX : <http://e/> SELECT ?s ?o {body}");
        let result = query_json_stream_with_budget(g, &query, &budget, |chunk| {
            flag.store(cancel, Ordering::Relaxed);
            chunks.push(chunk);
            ControlFlow::Continue(())
        });
        (result, chunks)
    };
    let join = "{ ?o :in :f . ?s :topic ?o }";
    let (_, chunks) = run(&scans_and_a_join(0, 8000), join, false);
    let first = chunks[0].matches("{\"s\":").count();
    assert!(chunks.len() > 2);
    let mut g = scans_and_a_join(0, first);
    let one = "{ { ?o :in :f . ?s :topic ?o } UNION { ?s :nowhere ?o } }";
    let (result, chunks) = run(&g, one, false);
    assert!(result.is_ok() && streaming::stats().0 == 1);
    assert_eq!(chunks[1], "]}}", "the last chunk only closes the document");
    let cancelled = Err("query budget exceeded (cancelled)".to_string());
    assert_eq!(run(&g, one, true), (cancelled.clone(), chunks[..1].to_vec()));

    let more: Vec<_> =
        (0..5000).map(|i| [iri(&format!("m{i}")), iri("more"), iri("o")]).collect();
    g.apply_delta(&more, &[]).expect("update");
    let two = "{ { ?o :in :f . ?s :topic ?o } UNION { ?s :more ?o } }";
    assert_eq!(run(&g, two, true), (cancelled, chunks[..1].to_vec()));
    assert_eq!(streaming::stats().2, first, "unexpected joined rows after cancellation");
}

/// The evaluation-capacity options need the buffered evaluator, which applies them.
#[test]
fn capacity_options_are_not_streamed() {
    let _blocks = Blocks::of(8, 32);
    let g = Graph::load_str(&documents(600), "ntriples").expect("load");
    let query = "PREFIX : <http://e/> SELECT ?d ?y { ?t :in :f7 . ?d :topic ?t . ?d :year ?y FILTER(?y < 2010) }";
    let none = QueryBudget::unlimited;
    for (budget, streamed) in [
        (none(), 1),
        (QueryBudget { strict_numeric_capacity: true, ..none() }, 0),
        (QueryBudget { temporal_year_range: Some((1900, 2100)), ..none() }, 0),
    ] {
        streaming::reset_stats();
        query_json_chunks_with_budget(&g, query, &budget).expect("query");
        assert_eq!(streaming::stats().0, streamed);
    }
}

/// The comparison itself notices a lost, repeated or changed solution.
#[test]
fn the_multiset_check_notices_changes() {
    let rows = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
    assert!(is_sub_multiset(&rows("abc"), &rows("aabbc")));
    assert!(!is_sub_multiset(&rows("aab"), &rows("abc")));
    assert!(!is_sub_multiset(&rows("ad"), &rows("abc")));
}

// ─── ORDER BY that the join satisfies ─────────────────────────────────────────

/// One thread gives the terms their ids in the order of the text.
fn load_in_order(nt: &str) -> Graph {
    let load = || Graph::load_str(nt, "ntriples").expect("load");
    #[cfg(feature = "parallel")]
    return rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("pool")
        .install(load);
    #[cfg(not(feature = "parallel"))]
    load()
}

/// Nodes with a small number and three links each. Their ids have the order of `names`.
fn ordered_nodes(names: &[usize]) -> Graph {
    let mut nt = String::new();
    for n in names {
        let _ = writeln!(nt, "<http://e/n{n:05}> <http://e/id> \"{n}\" .");
    }
    for n in 0..names.len() {
        let _ = writeln!(
            nt,
            "<http://e/n{n:05}> <http://e/v> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            n * 7 % 50
        );
        for i in 1..4 {
            let _ = writeln!(
                nt,
                "<http://e/n{n:05}> <http://e/r> <http://e/m{}> .",
                n * i % 90
            );
        }
        // Most of these belong to nodes without a number.
        let other = if n % 153 == 0 { n } else { n + names.len() };
        if n % 3 == 0 {
            let _ = writeln!(nt, "<http://e/n{other:05}> <http://e/rare> \"{n}\" .");
        }
        if n < 60 {
            let _ = writeln!(
                nt,
                "<http://e/n{n:05}> <http://e/few> <http://e/n{:05}> .",
                n / 2
            );
        }
        if n % 3 == 0 {
            let _ = writeln!(nt, "<http://e/n{n:05}> <http://e/some> \"{n}\" .");
        }
    }
    load_in_order(&nt)
}

#[test]
fn a_join_in_the_wanted_order_is_not_sorted() {
    let names: Vec<usize> = (0..3000).collect();
    let g = ordered_nodes(&names);
    // One pair is not in order. It can be where the check of one part ends and the next begins.
    let nearly = [249, 511, 2001].map(|n| {
        let mut names = names.clone();
        names.swap(n, n + 1);
        ordered_nodes(&names)
    });
    let links = "?a :v ?v . ?a :r ?m";
    let queries = [
        (format!("SELECT * {{ {links} }} ORDER BY ?a"), true),
        (format!("SELECT ?m {{ {links} }} ORDER BY ?a"), true),
        (
            format!("SELECT DISTINCT ?m ?v {{ {links} }} ORDER BY ?a"),
            true,
        ),
        (
            format!("SELECT * {{ {links} FILTER(?v + 1 > 20) }} ORDER BY ?a"),
            true,
        ),
        (format!("SELECT * {{ {links} }} ORDER BY DESC(?a)"), false),
        (format!("SELECT * {{ {links} }} ORDER BY ?m"), false),
        (format!("SELECT * {{ {links} }} ORDER BY STR(?a)"), false),
        (format!("SELECT * {{ {links} }} ORDER BY ?a ?none"), false),
        (
            format!("SELECT * {{ {{ {links} }} UNION {{ {links} }} }} ORDER BY ?a"),
            false,
        ),
    ];
    serial_and_parallel(|mode| {
        let _blocks = Blocks::of(8, 64);
        for (query, fits) in &queries {
            for slice in [None, Some((40, 33)), Some((0, 5)), Some((100_000, 5))] {
                let some = slice.is_none_or(|(limit, _)| limit > 0);
                let ran = check(mode, &g, query, slice);
                assert_eq!(ran.joins, usize::from(*fits && some), "{query} {slice:?}");
                for g in &nearly {
                    assert_eq!(check(mode, g, query, slice).joins, 0, "{query} {slice:?}");
                }
            }
        }
    });
}

/// Such a join repeats all rows with the same `?k` for each match of `?k`.
#[test]
fn repeated_runs_are_sorted() {
    let g = ordered_nodes(&(0..3000).collect::<Vec<_>>());
    let _blocks = Blocks::of(8, 64);
    for (order, fits) in [("?k", true), ("?k ?x", false)] {
        let query = format!("SELECT * {{ ?x :few ?k . ?k :r ?m }} ORDER BY {order}");
        let ran = check("runs", &g, &query, None);
        assert_eq!((ran.joins, ran.rows), (usize::from(fits), 176), "{query}");
        assert_eq!(streaming::joins(), [0, 0, 2 * usize::from(fits)], "{query}");
    }
}

/// Rows that wait for the sort count towards the limits while the join runs.
#[test]
fn rows_held_to_be_sorted_stop_at_the_limit() {
    // One pair is not in order. A look at a few rows doesn't show it.
    let mut nt = String::from("<http://e/x0000> <http://e/a> <http://e/k1000> .\n<http://e/x0002> <http://e/a> <http://e/k1000> .\n");
    for i in 0..1300 {
        let _ = writeln!(
            nt,
            "<http://e/x{i:04}> <http://e/a> <http://e/k{}> .",
            i.max(1000)
        );
    }
    for i in 0..1400 {
        let _ = writeln!(
            nt,
            "<http://e/y{i:04}> <http://e/b> <http://e/k{}> .",
            i.max(1000)
        );
    }
    let g = load_in_order(&nt);
    let _blocks = Blocks::of(8, 4096);
    let query = "PREFIX : <http://e/> SELECT * { ?x :a ?k . ?y :b ?k } ORDER BY ?k ?x";
    let budget = QueryBudget {
        max_rows: Some(9000),
        ..QueryBudget::unlimited()
    };
    assert_eq!(check_budget(&g, query, &budget), (0, true));
    assert_eq!(streaming::stats().2, 9001);
}

/// This option breaks ties by the other columns, which the join doesn't do.
#[cfg(feature = "canonical-answers")]
#[test]
fn canonical_answers_are_still_sorted() {
    let g = ordered_nodes(&(0..3000).collect::<Vec<_>>());
    let _blocks = Blocks::of(8, 64);
    let query = "PREFIX : <http://e/> SELECT * { ?a :v ?v . ?a :r ?m } ORDER BY ?a";
    let budget = QueryBudget {
        canonical_answers: true,
        ..QueryBudget::unlimited()
    };
    assert_ne!(
        query_json_with_budget(&g, query, &budget),
        query_json(&g, query)
    );
    assert_eq!(check_budget(&g, query, &budget), (0, false));
}

#[test]
fn numbers_in_index_order_are_not_sorted() {
    let g = ordered_nodes(&(0..3000).rev().collect::<Vec<_>>());
    let _blocks = Blocks::of(8, 64);
    for (order, fits) in [("?v", true), ("?v ?a", false), ("DESC(?v)", false)] {
        let query =
            format!("SELECT * {{ ?a :v ?v . ?a :some ?i FILTER(?v > 3) }} ORDER BY {order}");
        assert_eq!(
            check("numbers", &g, &query, None).joins,
            usize::from(fits),
            "{query}"
        );
        check("numbers", &g, &query, Some((20, 10)));
    }
    // Reading all sort keys doesn't pay for a few solutions, unless they are all that is wanted.
    let few = "SELECT * { ?a :v ?v . ?a :rare ?i FILTER(?v > 3) } ORDER BY ?v";
    for (slice, fits) in [
        (None, false),
        (Some((100, 0)), false),
        (Some((10, 0)), true),
    ] {
        let ran = check("numbers", &g, few, slice);
        assert_eq!(ran.joins, usize::from(fits), "{slice:?}");
        assert!((10..20).contains(&ran.rows));
    }
}

/// Random joins and sort keys over ids in and out of the order of their terms.
#[test]
fn random_orders_match_the_sorted_result() {
    serial_and_parallel(|mode| {
        let mut x = 0xd1b5_4a32_d192_ed03u64;
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) % n
        };
        let mut streamed = 0;
        for round in 0..16 {
            let mut nt = String::new();
            // An earlier mention gives a node a smaller id.
            for i in 0..round % 3 {
                let _ = writeln!(
                    nt,
                    "<http://e/n{:03}> <http://e/x> \"{i}\" .",
                    100 + below(400)
                );
            }
            for n in 0..600 {
                let _ = writeln!(nt, "<http://e/n{n:03}> <http://e/x> \"{n}\" .");
            }
            for (p, triples) in [60, 300, 500, 700].into_iter().enumerate() {
                for _ in 0..triples {
                    let s = below(24) * below(25);
                    let _ = match below(4) {
                        0 if p != 2 => writeln!(nt, "<http://e/n{s:03}> <http://e/p{p}> \"{}\" .", below(50)),
                        1 if p != 2 => writeln!(nt, "<http://e/n{s:03}> <http://e/p{p}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .", below(50)),
                        _ => writeln!(nt, "<http://e/n{s:03}> <http://e/p{p}> <http://e/n{:03}> .", below(600)),
                    };
                }
            }
            let mut g = load_in_order(&nt);
            if round % 4 == 3 {
                g = g.into_compressed();
            }
            let _blocks = Blocks::of(1 + below(20) as usize, 1 + below(200) as usize);
            for _ in 0..25 {
                let mut body = format!("?v0 :p{} ?v1 ", below(4));
                for v in 2..3 + below(2) {
                    let _ = match below(2) {
                        0 => write!(body, ". ?v{} :p{} ?v{v} ", below(v), 1 + below(3)),
                        _ => write!(body, ". ?v{v} :p{} ?v{} ", 1 + below(3), below(v)),
                    };
                }
                if below(4) == 0 {
                    body.push_str("FILTER(?v0 != ?v1) ");
                }
                let mut keys = format!("?v{}", below(6) % 5 % 3);
                if below(5) == 0 {
                    keys = format!("DESC({keys})");
                }
                if below(2) == 0 {
                    let _ = write!(keys, " ?v{}", below(3));
                }
                let form = ["SELECT *", "SELECT ?v1", "SELECT DISTINCT ?v2 ?v0"][below(3) as usize];
                let slice = (below(2) == 0).then(|| (below(300) as usize, below(60) as usize));
                let query = format!("{form} {{ {body} }} ORDER BY {keys}");
                streamed += check(&format!("{mode} round {round}"), &g, &query, slice).joins;
            }
        }
        assert!(streamed > 30, "only {streamed} queries were streamed");
    });
}
