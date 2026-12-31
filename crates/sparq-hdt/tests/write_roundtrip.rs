//! sq-2te — round-trip validation for the HDT WRITE path (`save`).
//!
//! `save` is opt-in (the `write` cargo feature), so the whole file is gated: with
//! the feature OFF this is an empty test binary. The contract under test: a sparq
//! `Graph` written with `save` and reloaded with `load` yields EXACTLY the original
//! term set — and equals sparq's own N-Triples load of the same source (the same
//! differential the existing `tests/roundtrip.rs` uses for the read path).
//!
//! Run with: `cargo test -p sparq-hdt --features write`.
#![cfg(feature = "write")]

use sparq_core::Graph;
use std::collections::BTreeSet;
use tempfile::TempDir;

/// Canonical comparable triple set (N-Triples term rendering) — same helper as
/// `tests/roundtrip.rs`.
fn triple_set(g: &Graph) -> BTreeSet<[String; 3]> {
    let scan = g.store().scan(&[None, None, None]);
    scan.rows
        .iter()
        .map(|r| {
            let [s, p, o] = scan.to_spo(r);
            [
                g.dict().term(s).to_string(),
                g.dict().term(p).to_string(),
                g.dict().term(o).to_string(),
            ]
        })
        .collect()
}

/// The term zoo: IRIs, blank nodes, plain / language-tagged / datatyped literals,
/// unicode, an inline-integer literal, and terms shared between subject and object
/// position (HDT's shared dictionary section). Mirrors `roundtrip.rs`'s zoo so the
/// write path is exercised over the same shapes the read path is.
const ZOO: &str = concat!(
    "<http://example.org/alice> <http://xmlns.com/foaf/0.1/knows> <http://example.org/bob> .\n",
    "<http://example.org/bob> <http://xmlns.com/foaf/0.1/knows> <http://example.org/alice> .\n",
    "<http://example.org/alice> <http://xmlns.com/foaf/0.1/name> \"Alice\" .\n",
    "<http://example.org/alice> <http://xmlns.com/foaf/0.1/age> \"42\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    "<http://example.org/alice> <http://www.w3.org/2000/01/rdf-schema#label> \"Alice\"@en .\n",
    "<http://example.org/alice> <http://www.w3.org/2000/01/rdf-schema#label> \"Alicia\"@es .\n",
    "<http://example.org/bob> <http://www.w3.org/2000/01/rdf-schema#label> \"B\u{00f6}b \u{2014} caf\u{00e9}\"@de .\n",
    "<http://example.org/bob> <http://example.org/height> \"1.83\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
    "_:b0 <http://xmlns.com/foaf/0.1/knows> <http://example.org/alice> .\n",
    "_:b0 <http://example.org/link> _:b1 .\n",
    "_:b1 <http://xmlns.com/foaf/0.1/name> \"anon\" .\n",
);

/// sq-117n: a UNIQUE, auto-cleaned scratch directory, one per call.
///
/// These tests `save` archives to disk and read them back. Previously every test
/// shared one fixed `CARGO_TARGET_TMPDIR/sparq-hdt-write` directory (distinguished
/// only by per-call FILE names); a unique `tempfile::tempdir()` per test removes any
/// chance of cross-test contention on the shared directory and auto-cleans on drop.
/// Bind the returned `TempDir` to a local and join names off `dir.path()`.
fn scratch_dir() -> TempDir {
    tempfile::tempdir().expect("creating a unique scratch directory")
}

/// Core contract: Graph -> `save` .hdt -> `load` .hdt == the original Graph,
/// triple-for-triple AND distinct-term count.
#[test]
fn save_then_load_round_trips_the_term_zoo() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("zoo.hdt");
    sparq_hdt::save(&original, &path).expect("saving Graph to .hdt");

    let reloaded = sparq_hdt::load(&path).expect("loading the saved .hdt");
    assert_eq!(
        triple_set(&reloaded),
        triple_set(&original),
        "save -> load must preserve the term set exactly",
    );
    assert_eq!(
        reloaded.store().len(),
        original.store().len(),
        "same stored triple count"
    );
    assert_eq!(reloaded.store().len(), 11);
    assert_eq!(
        reloaded.dict().len(),
        original.dict().len(),
        "same number of distinct terms"
    );
}

/// The saved archive is the standard layout: it must also load through the
/// upstream-backed oracle path identically (proves `save` produced a spec-conformant
/// FourSectDict + BitmapTriples, not just something OUR decoder happens to accept).
#[test]
fn saved_archive_loads_via_upstream_oracle_too() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("zoo-oracle.hdt");
    sparq_hdt::save(&original, &path).unwrap();

    let bytes = std::fs::read(&path).unwrap();
    let direct = sparq_hdt::load_reader(std::io::Cursor::new(bytes.clone())).unwrap();
    let upstream = sparq_hdt::load_reader_via_upstream(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(triple_set(&direct), triple_set(&upstream));
    assert_eq!(triple_set(&direct), triple_set(&original));
}

/// Compressed output containers: `save` honours the OUTPUT extension
/// (`.hdt.gz` / `.hdt.zst` / `.hdt.bz2`), and the reader sniffs each back by magic
/// bytes to the IDENTICAL term set as the bare `.hdt`.
#[test]
fn save_honours_compression_containers() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let reference = triple_set(&original);
    let dir = scratch_dir();

    // Magic bytes the reader sniffs: gzip 1f 8b, zstd 28 b5 2f fd, bzip2 "BZh".
    for (name, magic) in [
        ("zoo.hdt.gz", &[0x1f, 0x8b][..]),
        ("zoo.hdt.zst", &[0x28, 0xb5, 0x2f, 0xfd][..]),
        ("zoo.hdt.bz2", &[0x42, 0x5a, 0x68][..]),
    ] {
        let path = dir.path().join(name);
        sparq_hdt::save(&original, &path).unwrap_or_else(|e| panic!("[{name}] save: {e}"));

        // The file really is wrapped in the requested container.
        let head = std::fs::read(&path).unwrap();
        assert!(
            head.starts_with(magic),
            "[{name}] expected container magic bytes"
        );

        // …and the reader transparently sniffs it back to the same triples.
        let g = sparq_hdt::load(&path).unwrap_or_else(|e| panic!("[{name}] load: {e}"));
        assert_eq!(triple_set(&g), reference, "[{name}] round-trip term set");
    }

    // A bare `.hdt` writes the uncompressed `$HDT` cookie.
    let bare = dir.path().join("zoo-bare.hdt");
    sparq_hdt::save(&original, &bare).unwrap();
    let head = std::fs::read(&bare).unwrap();
    assert_eq!(
        &head[..4],
        b"$HDT",
        "bare .hdt must start with the $HDT cookie"
    );
}

/// A larger, multi-block, shared-section-heavy graph (entities used as both subject
/// and object; > 16 distinct strings per section so PFC crosses block boundaries) —
/// `save` then `load` must still equal sparq's own N-Triples load of the source.
#[test]
fn save_round_trips_multiblock_graph() {
    use std::fmt::Write as _;
    let mut nt = String::new();
    const N: usize = 200;
    let knows = "<http://xmlns.com/foaf/0.1/knows>";
    let label = "<http://www.w3.org/2000/01/rdf-schema#label>";
    for i in 0..N {
        writeln!(
            nt,
            "<http://example.org/e{i}> {knows} <http://example.org/e{}> .",
            i + 1
        )
        .unwrap();
        writeln!(nt, "<http://example.org/e{i}> {label} \"name {i}\"@en .").unwrap();
    }
    let original = Graph::load_str(&nt, "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("multiblock.hdt");
    sparq_hdt::save(&original, &path).unwrap();

    let reloaded = sparq_hdt::load(&path).unwrap();
    let from_nt = Graph::load_str(&nt, "ntriples").unwrap();
    assert_eq!(triple_set(&reloaded), triple_set(&from_nt));
    assert_eq!(reloaded.store().len(), from_nt.store().len());
}

/// Saving the empty graph produces a valid (empty) archive that reloads to nothing.
#[test]
fn save_empty_graph() {
    let empty = Graph::load_str("", "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("empty.hdt");
    sparq_hdt::save(&empty, &path).unwrap();
    let reloaded = sparq_hdt::load(&path).unwrap();
    assert_eq!(reloaded.store().len(), 0);
    assert!(reloaded.is_empty());
}

/// sq-qalqs: literals with escaped quotes / backslashes round-trip
/// EXACTLY through sparq's OWN writer. `save` (encode.rs) stores the lexical form
/// RAW in the dictionary as the HDT spec prescribes — unlike the upstream crate's
/// `Hdt::read_nt` fixture-builder, which stores the N-Triples-ESCAPED rendering and
/// therefore mangles such literals (pinned by `roundtrip.rs::
/// escaped_literal_pins_upstream_writer_as_the_mangler`; documented in UPSTREAM.md
/// item 3). This proves the limitation is confined to the upstream writer.
#[test]
fn save_round_trips_escaped_literals_exactly() {
    // Raw lexical forms: he said "hi" and \ done  /  trailing quote " (langtagged).
    let nt =
        "<http://example.org/s> <http://example.org/p> \"he said \\\"hi\\\" and \\\\ done\" .\n\
              <http://example.org/s> <http://example.org/q> \"trailing quote \\\"\"@en .\n";
    let original = Graph::load_str(nt, "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("escaped.hdt");
    sparq_hdt::save(&original, &path).expect("saving escaped-literal graph");

    let reloaded = sparq_hdt::load(&path).expect("loading the saved .hdt");
    assert_eq!(
        triple_set(&reloaded),
        triple_set(&original),
        "save -> load must preserve escaped-literal lexical forms exactly",
    );
    // The saved archive is spec-conformant: the upstream-backed oracle reads the
    // same terms from the same bytes.
    let bytes = std::fs::read(&path).unwrap();
    let upstream = sparq_hdt::load_reader_via_upstream(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(triple_set(&upstream), triple_set(&original));
}

/// sq-bif: `save` MUST fail closed on a graph carrying an RDF 1.2 triple
/// term (`<<( s p o )>>`). Standard HDT's dictionary has no quoted-triple representation,
/// so `push_hdt_term` returns `Error::Term` rather than silently emitting a malformed /
/// lossy archive — a documented contract (`save`'s rustdoc + `encode::push_hdt_term`)
/// that no test exercised. The triple-term object is loaded through sparq's own N-Triples
/// parser (which accepts `<<( … )>>` in object position), so this drives the REAL encode
/// path, not a hand-built dict.
#[test]
fn save_rejects_rdf12_triple_term_graph() {
    // An object-position triple term — the only place RDF 1.2 admits one.
    let nt = "<http://example.org/s> <http://example.org/says> \
              <<( <http://example.org/a> <http://example.org/b> <http://example.org/c> )>> .\n";
    let g = Graph::load_str(nt, "ntriples").expect("N-Triples with a triple term must load");
    // Guard: the fixture really does carry a triple term (so the rejection below is the
    // triple-term arm firing, not an empty / malformed graph failing for another reason).
    assert_eq!(
        g.store().len(),
        1,
        "the triple-term graph holds exactly one triple"
    );

    let dir = scratch_dir();
    let path = dir.path().join("triple-term.hdt");
    let err = sparq_hdt::save(&g, &path).expect_err(
        "saving a graph with an RDF 1.2 triple term must be rejected, not silently \
                     written as a malformed archive",
    );
    // It is specifically the dictionary-term error (Error::Term), with the documented
    // explanation — never an I/O error or a panic.
    assert!(
        matches!(err, sparq_hdt::Error::Term(_)),
        "expected Error::Term for a triple-term graph, got: {err:?}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("triple term") && msg.contains("HDT"),
        "the rejection must explain HDT cannot represent a triple term, got: {msg}"
    );
}

/// HDT ends every string with a zero byte, so it has no place for a term with one.
#[test]
fn save_rejects_a_literal_with_a_zero_character() {
    let graph = Graph::load_str(
        "<http://example.org/s> <http://example.org/p> \"a\\u0000b\", \"c\" .",
        "turtle",
    )
    .unwrap();
    let dir = scratch_dir();
    let err = sparq_hdt::save(&graph, dir.path().join("zero.hdt")).unwrap_err();
    assert!(matches!(err, sparq_hdt::Error::Term(_)), "{err:?}");
    assert!(err.to_string().contains("U+0000"), "{err}");
}

/// A graph that can't be written costs neither the archive that is already there nor
/// leaves an empty file behind.
#[test]
fn a_refused_graph_leaves_the_file_alone() {
    let dir = scratch_dir();
    let path = dir.path().join("kept.hdt");
    let fine = Graph::load_str(ZOO, "ntriples").unwrap();
    sparq_hdt::save(&fine, &path).unwrap();
    let before = std::fs::read(&path).unwrap();

    let refused = Graph::load_str(
        "<http://example.org/s> <http://example.org/says> \
         <<( <http://example.org/a> <http://example.org/b> <http://example.org/c> )>> .\n",
        "ntriples",
    )
    .unwrap();
    sparq_hdt::save(&refused, &path).unwrap_err();
    assert!(
        std::fs::read(&path).unwrap() == before,
        "the archive changed"
    );

    let new = dir.path().join("new.hdt");
    sparq_hdt::save(&refused, &new).unwrap_err();
    assert!(!new.exists(), "an empty file was left behind");
}

/// sq-bif: the OUTPUT-container selection (`out_container`) keys off the path's
/// final extension, lower-cased — so the same archive is produced for `.gz`/`.GZ`/`.Gz`,
/// and `.zst` AND its `.zstd` alias both select zstd. Only lowercase `.gz`/`.zst`/`.bz2`
/// were exercised; this pins the case-insensitivity and the `.zstd` alias by asserting the
/// CONTAINER MAGIC BYTES the reader sniffs, then a full transparent round trip back to the
/// original term set. (A regression dropping `to_ascii_lowercase`, or the `Some("zstd")`
/// arm, would write a BARE `$HDT` here and this would catch it via the magic-byte check.)
#[test]
fn save_extension_matching_is_case_insensitive_and_aliases_zstd() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let reference = triple_set(&original);
    let dir = scratch_dir();

    // (uppercased / mixed-case extension, expected container magic prefix)
    let gzip = &[0x1f, 0x8b][..];
    let zstd = &[0x28, 0xb5, 0x2f, 0xfd][..];
    let bzip2 = &[0x42, 0x5a, 0x68][..];
    for (name, magic) in [
        ("zoo.hdt.GZ", gzip),   // uppercase gz
        ("zoo.hdt.Gz", gzip),   // mixed-case gz
        ("zoo.hdt.ZST", zstd),  // uppercase zst
        ("zoo.hdt.zstd", zstd), // the `.zstd` alias (4-letter), selects zstd
        ("zoo.hdt.Zstd", zstd), // mixed-case alias
        ("zoo.hdt.BZ2", bzip2), // uppercase bz2
    ] {
        let path = dir.path().join(name);
        sparq_hdt::save(&original, &path).unwrap_or_else(|e| panic!("[{name}] save: {e}"));
        let head = std::fs::read(&path).unwrap();
        assert!(
            head.starts_with(magic),
            "[{name}] extension must select its container regardless of case / alias \
             (got head {:02x?})",
            &head[..magic.len().min(head.len())],
        );
        // …and the reader sniffs it back (by magic, not name) to the same triples.
        let g = sparq_hdt::load(&path).unwrap_or_else(|e| panic!("[{name}] load: {e}"));
        assert_eq!(triple_set(&g), reference, "[{name}] round-trip term set");
    }

    // An unrecognised extension (here a doubled, non-container suffix) writes a BARE `.hdt`
    // — the `_ => None` arm. Confirms the matcher does not over-eagerly compress.
    let bare = dir.path().join("zoo.hdt.txt");
    sparq_hdt::save(&original, &bare).unwrap();
    assert_eq!(
        &std::fs::read(&bare).unwrap()[..4],
        b"$HDT",
        "an unrecognised extension must write a bare, uncompressed $HDT archive"
    );
}

/// `save` then re-`load` then re-`save` is STABLE: a second save of the reloaded
/// graph yields the identical triple set (the path is idempotent on content).
#[test]
fn save_is_idempotent_on_content() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let dir = scratch_dir();
    let p1 = dir.path().join("idem-1.hdt");
    sparq_hdt::save(&original, &p1).unwrap();
    let g1 = sparq_hdt::load(&p1).unwrap();
    let p2 = dir.path().join("idem-2.hdt");
    sparq_hdt::save(&g1, &p2).unwrap();
    let g2 = sparq_hdt::load(&p2).unwrap();
    assert_eq!(triple_set(&g1), triple_set(&g2));
    assert_eq!(triple_set(&g2), triple_set(&original));
}

/// The bytes of `graph` as an HDT file.
fn saved(graph: &Graph) -> Vec<u8> {
    let dir = scratch_dir();
    let path = dir.path().join("saved.hdt");
    sparq_hdt::save(graph, &path).unwrap();
    std::fs::read(&path).unwrap()
}

/// The same triples give the same bytes, also when the graph numbers its terms otherwise.
#[test]
fn the_same_triples_give_the_same_bytes() {
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let bytes = saved(&original);
    let lines: Vec<&str> = ZOO.lines().rev().collect();
    let reversed = Graph::load_str(&lines.join("\n"), "ntriples").unwrap();
    let reloaded = sparq_hdt::load_reader(std::io::Cursor::new(&bytes[..])).unwrap();
    for graph in [&original, &reversed, &reloaded] {
        assert!(saved(graph) == bytes);
    }
    let info = format!(
        "$HDT\x04<http://purl.org/HDT/hdt#triplesBitmap>\0numTriples={};order=1;\0",
        original.len()
    );
    assert!(find_subslice(&bytes, info.as_bytes(), 0).is_some());
}

/// Terms that no triple uses stay out of the file, and two terms of the graph with the same
/// text in HDT become one.
#[test]
fn a_file_has_each_term_of_the_triples_once() {
    let mut dict = sparq_core::dict::Dict::new();
    dict.intern_iri("http://example.org/unused");
    let blank = dict.intern_blank("b");
    let like_blank = dict.intern_iri("_:b");
    let p = dict.intern_iri("http://example.org/p");
    let o = dict.intern_iri("http://example.org/o");
    let after = dict.intern_iri("http://example.org/z");
    let triples = vec![[blank, p, o], [like_blank, p, o], [after, p, o]];
    let bytes = saved(&Graph::from_parts(dict, triples));
    let stats = sparq_hdt::stats_reader(std::io::Cursor::new(&bytes[..])).unwrap();
    assert_eq!(stats.triples, 2);
    assert_eq!((stats.shared, stats.subjects_only), (0, 2));
    assert_eq!((stats.objects_only, stats.predicates), (1, 1));
    let loaded = sparq_hdt::load_reader(std::io::Cursor::new(&bytes[..])).unwrap();
    let expected = "_:b <http://example.org/p> <http://example.org/o> .
        <http://example.org/z> <http://example.org/p> <http://example.org/o> .";
    let expected = Graph::load_str(expected, "ntriples").unwrap();
    assert_eq!(triple_set(&loaded), triple_set(&expected));
}

/// sq-ashy: the DIRECT encoder writes NO temporary N-Triples scratch
/// file at all (the old path round-tripped through one; this one encodes the HDT
/// sections straight from sparq's in-memory dict + triples). Many saves must leave
/// ZERO `sparq-hdt-save-*.nt` files behind — there is no temp-file step to leak.
#[test]
fn direct_encoder_writes_no_temp_files() {
    const SAVES: usize = 30;
    let original = Graph::load_str(ZOO, "ntriples").unwrap();
    let dir = scratch_dir();
    let before = count_scratch_nt();
    for i in 0..SAVES {
        sparq_hdt::save(&original, dir.path().join(format!("cleanup-{i}.hdt"))).unwrap();
    }
    let after = count_scratch_nt();
    // The direct encoder creates none, so the count cannot grow with `SAVES`.
    assert!(
        after <= before,
        "direct encoder created temp N-Triples files: {before} -> {after} over {SAVES} saves \
         (expected no growth; the direct path has no temp-file step)",
    );
}

/// Counts residual `sparq-hdt-save-*.nt` scratch files for this process (the name the
/// retired temp-file path used) — the direct encoder must never produce one.
fn count_scratch_nt() -> usize {
    let prefix = format!("sparq-hdt-save-{}-", std::process::id());
    std::fs::read_dir(std::env::temp_dir())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .count()
        })
        .unwrap_or(0)
}

/// The dictionary and the triples are the bytes that hdt-java writes for the same data, so that
/// it and hdt-cpp can read them. `books-hdt-java.hdt` comes from hdt-java 3.0.10. No term is a
/// subject and an object here, so one section of the dictionary is empty.
#[test]
fn save_writes_the_bytes_of_hdt_java() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let nt = std::fs::read_to_string(fixtures.join("books.nt")).unwrap();
    let graph = Graph::load_str(&nt, "ntriples").unwrap();
    let java = std::fs::read(fixtures.join("books-hdt-java.hdt")).unwrap();
    let loaded = sparq_hdt::load_reader(&java[..]).unwrap();
    assert_eq!(triple_set(&loaded), triple_set(&graph));
    assert_eq!(payloads(&saved(&graph)), payloads(&java));
}

/// These bytes too are those of hdt-java 3.0.10.
#[test]
fn save_writes_an_empty_graph_like_hdt_java() {
    let bytes = saved(&Graph::load_str("", "ntriples").unwrap());
    let section = [
        2, 128, 128, 144, 104, 1, 0, 129, 229, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let bits = [1, 128, 156, 0, 0, 0, 0];
    let ids = [1, 0, 128, 226, 0, 0, 0, 0];
    let expected = [section.repeat(4), [bits.repeat(2), ids.repeat(2)].concat()];
    assert_eq!(payloads(&bytes), expected);
    assert!(sparq_hdt::load_reader(&bytes[..]).unwrap().is_empty());
}

/// sq-ashy: the direct encoder writes what the upstream `hdt` crate's own builder + writer
/// (`Hdt::read_nt` over the equivalent N-Triples, then `Hdt::write`) produces, but for the
/// two mistakes there that `UPSTREAM.md` lists as item 5. The first bitmap has one of them
/// and is left out here. The other one needs an empty section, and these graphs have none.
#[test]
fn direct_encode_matches_upstream_builder() {
    assert_matches_upstream(ZOO);
    // Enough triples for several words in both bitmaps, and for ids of more than 8 bits.
    const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
    let mut many = String::new();
    for i in 0..1000 {
        let (s, p, o) = (i % 90, i % 7, i * i % 311);
        many += &format!(
            "<http://example.org/n/{s}> <http://example.org/p/{p}> <http://example.org/n/{o}> .\n"
        );
        many += &format!(
            "<http://example.org/n/{s}> <http://example.org/p/{o}> \"{o}\"^^<{XSD_INTEGER}> .\n"
        );
    }
    assert_matches_upstream(&many);
}

fn assert_matches_upstream(nt: &str) {
    let original = Graph::load_str(nt, "ntriples").unwrap();
    let dir = scratch_dir();

    // Ours: the direct in-memory encoder.
    let direct_path = dir.path().join("equiv-direct.hdt");
    sparq_hdt::save(&original, &direct_path).unwrap();
    let direct_bytes = std::fs::read(&direct_path).unwrap();

    // Oracle: render the SAME graph to N-Triples, build via the upstream crate's
    // `read_nt`, write via `Hdt::write` (the retired round-trip path's machinery).
    let nt_path = dir.path().join("equiv-oracle.nt");
    {
        use std::io::Write as _;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&nt_path).unwrap());
        let scan = original.store().scan(&[None, None, None]);
        for row in scan.rows.iter() {
            let [s, p, o] = scan.to_spo(row);
            writeln!(
                f,
                "{} {} {} .",
                original.dict().term(s),
                original.dict().term(p),
                original.dict().term(o)
            )
            .unwrap();
        }
        f.flush().unwrap();
    }
    let oracle = hdt::Hdt::read_nt(&nt_path).expect("upstream read_nt");
    let mut oracle_bytes = Vec::new();
    oracle
        .write(&mut oracle_bytes)
        .expect("upstream Hdt::write");

    let [direct_dictionary, direct_triples] = payloads(&direct_bytes);
    let [oracle_dictionary, oracle_triples] = payloads(&oracle_bytes);
    assert_eq!(direct_dictionary, oracle_dictionary);
    assert_eq!(after_bitmap(&direct_triples), after_bitmap(&oracle_triples));
}

/// The bytes of the dictionary and of the triples, without the control info of either. What
/// that says differs from one writer to the next.
fn payloads(bytes: &[u8]) -> [Vec<u8>; 2] {
    let dictionary = cookie_of_type(bytes, 3, 0).expect("dictionary control info");
    let triples = cookie_of_type(bytes, 4, dictionary).expect("triples control info");
    [&bytes[dictionary..triples], &bytes[triples..]].map(|part| {
        // The cookie and the type, two texts that end with a zero, and a checksum.
        let zeros = (5..part.len()).filter(|&i| part[i] == 0);
        part[zeros.take(2).last().unwrap() + 3..].to_vec()
    })
}

/// What follows the bitmap at the start of `bytes`.
fn after_bitmap(bytes: &[u8]) -> &[u8] {
    let mut bits = 0;
    let mut at = 1;
    loop {
        bits |= usize::from(bytes[at] & 0x7f) << (7 * (at - 1));
        at += 1;
        if bytes[at - 1] & 0x80 != 0 {
            break;
        }
    }
    // A checksum of one byte before the bits, and one of four bytes after them.
    &bytes[at + 1 + bits.div_ceil(8) + 4..]
}

/// Position of the `$HDT` cookie at/after `from` whose following control-type byte is
/// `ty`.
fn cookie_of_type(bytes: &[u8], ty: u8, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(i) = find_subslice(bytes, b"$HDT", at) {
        if bytes.get(i + 4) == Some(&ty) {
            return Some(i);
        }
        at = i + 4;
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    (from..=haystack.len().saturating_sub(needle.len()))
        .find(|&i| &haystack[i..i + needle.len()] == needle)
}

/// A tag with a base direction gives the same dictionary record from HDT as from N-Triples, so
/// that the term is found again by its value.
#[test]
fn directional_literals_are_found_after_a_round_trip() {
    let nt = "<urn:s> <urn:p> \"abc\"@en--ltr .\n<urn:s> <urn:p> \"abc\"@en .\n";
    let graph = Graph::load_str(nt, "ntriples").unwrap();
    let dir = scratch_dir();
    let path = dir.path().join("directional.hdt");
    sparq_hdt::save(&graph, &path).unwrap();
    let back = sparq_hdt::load(&path).unwrap();
    assert_eq!(triple_set(&back), triple_set(&graph));
    for [_, _, o] in graph.iter_ids() {
        let term = graph.dict().term(o);
        assert!(back.id_of(&term).is_some(), "{term}");
    }
}
