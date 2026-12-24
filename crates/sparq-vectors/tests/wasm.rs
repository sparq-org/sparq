//! sq-139hh — runs the filesystem-free read path (`VectorStore::open_from_bytes`,
//! `nearest_exact`, `DiskAnnIndex::open_from_bytes`) in a real wasm32 runtime; the `wasm` job
//! in `.github/workflows/ci.yml` has the command. The same bodies run natively, where
//! `fixtures_match_the_writers` also pins the committed bytes to what the writers produce
//! (they need a filesystem, so the wasm build cannot build its own input).

use sparq_vectors::{nearest_exact, DiskAnnIndex, VectorStore};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

const SPQV: &[u8] = include_bytes!("fixtures/wasm-smoke.spqv");
const SPQG: &[u8] = include_bytes!("fixtures/wasm-smoke.spqg");

/// Unit vectors, inserted out of id order so the trailing id index is not the identity.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const VECTORS: [(u32, [f32; 2]); 4] = [
    (9, [0.0, 1.0]),
    (2, [1.0, 0.0]),
    (5, [0.6, 0.8]),
    (7, [-1.0, 0.0]),
];
const QUERY: [f32; 2] = [1.0, 0.1];

fn ids(hits: &[(u32, f32)]) -> Vec<u32> {
    hits.iter().map(|&(id, _)| id).collect()
}

#[test]
fn exact_search_over_a_store_opened_from_bytes() {
    let store = VectorStore::open_from_bytes(SPQV.to_vec()).unwrap();
    assert_eq!((store.dim(), store.len()), (2, 4));
    assert_eq!(store.get(5), Some(&[0.6f32, 0.8][..]));
    assert_eq!(store.get(3), None);
    assert_eq!(ids(&nearest_exact(&store, &QUERY, 3)), [2, 5, 9]);
}

#[test]
fn graph_search_over_an_index_opened_from_bytes() {
    let store = VectorStore::open_from_bytes(SPQV.to_vec()).unwrap();
    let index = DiskAnnIndex::open_from_bytes(SPQG.to_vec()).unwrap();
    assert_eq!((index.dim(), index.len()), (2, 4));
    // The beam covers all four nodes, so the graph search is exact here.
    assert_eq!(ids(&index.nearest(&QUERY, 4)), [2, 5, 9, 7]);
    assert_eq!(
        ids(&index.nearest(&QUERY, 4)),
        ids(&nearest_exact(&store, &QUERY, 4))
    );
}

#[test]
fn truncated_bytes_are_an_error_not_a_trap() {
    for cut in [0, 31, SPQV.len() - 1] {
        assert!(VectorStore::open_from_bytes(SPQV[..cut].to_vec()).is_err());
    }
    for cut in [0, 31, SPQG.len() - 1] {
        assert!(DiskAnnIndex::open_from_bytes(SPQG[..cut].to_vec()).is_err());
    }
}

/// To regenerate after a deliberate format change, run this test with
/// `SPARQ_WRITE_FIXTURES=1` and commit the result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fixtures_match_the_writers() {
    let dir = std::env::temp_dir().join(format!("sparq-wasm-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (spqv, spqg) = (dir.join("wasm-smoke.spqv"), dir.join("wasm-smoke.spqg"));
    let mut store = VectorStore::create(&spqv, 2).unwrap();
    for (id, vector) in &VECTORS {
        store.put(*id, vector).unwrap();
    }
    store.finalize().unwrap();
    DiskAnnIndex::build(&store, &spqg).unwrap();
    let written = [std::fs::read(&spqv).unwrap(), std::fs::read(&spqg).unwrap()];
    std::fs::remove_dir_all(&dir).unwrap();

    if std::env::var_os("SPARQ_WRITE_FIXTURES").is_some() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/wasm-smoke");
        std::fs::write(format!("{fixtures}.spqv"), &written[0]).unwrap();
        std::fs::write(format!("{fixtures}.spqg"), &written[1]).unwrap();
        return;
    }
    assert!(
        written == [SPQV, SPQG],
        "the writers no longer produce the committed fixtures"
    );
}
