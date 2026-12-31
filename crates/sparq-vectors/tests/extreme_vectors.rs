//! Cosine depends on the direction of a vector alone. The squares of large and small numbers
//! don't fit in an `f32`, so vectors at both ends of its range must still be ranked, and
//! indexed, like the same vectors of ordinary length.

use sparq_core::dict::Id;
use sparq_vectors::quant::{DistanceTable, PqConfig, ProductQuantizer};
use sparq_vectors::{cosine, nearest_exact, DiskAnnIndex, VectorStore};

/// Lengths whose squares are too small for an `f32`, ordinary, and too large.
const SCALES: [f32; 7] = [1e-40, 1e-30, 1e-19, 1.0, 1e19, 1e30, 1e37];

fn scale(v: &[f32], by: f32) -> Vec<f32> {
    // The next power of two, so that no component is rounded.
    let by = f64::from(by).log2().round().exp2();
    v.iter().map(|&x| (f64::from(x) * by) as f32).collect()
}

/// `n` vectors of `dim` whole numbers from -8 to 8, none of them zero.
fn vectors(n: usize, dim: usize) -> Vec<Vec<f32>> {
    let mut state = 7u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) % 17) as f32 - 8.0
    };
    (0..n)
        .map(|_| {
            let mut v: Vec<f32> = (0..dim).map(|_| next()).collect();
            v[0] += 0.5;
            v
        })
        .collect()
}

fn path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("sparq_extreme_{}_{name}", std::process::id()))
}

/// The vectors in a store, each one scaled by another number.
fn store(vectors: &[Vec<f32>], name: &str) -> VectorStore {
    let mut store = VectorStore::create(path(name), vectors[0].len()).unwrap();
    for (i, v) in vectors.iter().enumerate() {
        store
            .put(i as Id + 1, &scale(v, SCALES[i % SCALES.len()]))
            .unwrap();
    }
    store
}

fn same_ranking(got: &[(Id, f32)], want: &[(Id, f32)], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}");
    for ((_, got), (_, want)) in got.iter().zip(want) {
        assert!((got - want).abs() < 1e-5, "{what}: {got} instead of {want}");
    }
}

#[test]
fn cosine_ignores_the_length_of_a_vector() {
    // A length of 19 has full groups of eight and a rest.
    for pair in vectors(40, 19).chunks(2) {
        let want = cosine(&pair[0], &pair[1]);
        assert!(want.abs() <= 1.0);
        for a in SCALES {
            for b in SCALES {
                let got = cosine(&scale(&pair[0], a), &scale(&pair[1], b));
                assert!(
                    (got - want).abs() < 1e-5,
                    "{a} {b}: {got} instead of {want}"
                );
            }
        }
    }
    assert_eq!(cosine(&[f32::MAX; 9], &[f32::MAX; 9]), 1.0);
    assert_eq!(cosine(&[f32::MAX; 9], &[0.0; 9]), 0.0);
}

#[test]
fn every_search_ranks_by_direction() {
    let all = vectors(80, 19);
    let mut plain = VectorStore::create(path("plain"), 19).unwrap();
    for (i, v) in all.iter().enumerate() {
        plain.put(i as Id + 1, v).unwrap();
    }
    let scaled = store(&all, "scaled");
    let graph = DiskAnnIndex::build(&scaled, path("scaled.spqg")).unwrap();
    #[cfg(feature = "approx-ann")]
    let hnsw = sparq_vectors::VectorIndex::build(&scaled);

    for query in vectors(20, 19) {
        let want = nearest_exact(&plain, &query, 5);
        for by in SCALES {
            let query = scale(&query, by);
            same_ranking(&nearest_exact(&scaled, &query, 5), &want, "exact");
            same_ranking(&graph.nearest(&query, 5), &want, "DiskANN");
            #[cfg(feature = "approx-ann")]
            same_ranking(&hnsw.nearest(&query, 5), &want, "HNSW");
        }
    }
}

#[test]
fn a_quantizer_codes_the_direction() {
    let all = vectors(80, 16);
    let config = PqConfig {
        m: 4,
        k: 16,
        ..PqConfig::default()
    };
    let pq = ProductQuantizer::fit(16, all.iter().map(Vec::as_slice), config).unwrap();
    for v in &all {
        for by in SCALES {
            assert_eq!(pq.encode(&scale(v, by)), pq.encode(v), "{by}");
        }
    }
    // A vector without a direction gets distances that say nothing, but are numbers.
    let table = DistanceTable::new(&pq, &[f32::NAN; 16]);
    assert!(table.distance(&pq.encode(&all[0])).is_finite());
}

/// Nothing is near a vector that points nowhere.
#[test]
fn a_query_without_direction_has_no_results() {
    let scaled = store(&vectors(20, 3), "nowhere");
    let graph = DiskAnnIndex::build(&scaled, path("nowhere.spqg")).unwrap();
    #[cfg(feature = "approx-ann")]
    let hnsw = sparq_vectors::VectorIndex::build(&scaled);
    for query in [[0.0; 3], [f32::NAN, 1.0, 0.0], [1.0, f32::INFINITY, 0.0]] {
        assert!(nearest_exact(&scaled, &query, 3).is_empty(), "{query:?}");
        assert!(graph.nearest(&query, 3).is_empty(), "{query:?}");
        #[cfg(feature = "approx-ann")]
        assert!(hnsw.nearest(&query, 3).is_empty(), "{query:?}");
        #[cfg(feature = "filtered-ann")]
        {
            let mask: sparq_vectors::IdMask = (1..=20).collect();
            let hits = sparq_vectors::nearest_exact_filtered(&scaled, &query, &mask, 3);
            assert!(hits.is_empty(), "{query:?}");
        }
    }
}
