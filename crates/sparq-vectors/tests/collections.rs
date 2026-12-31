//! Many collections of vectors rank like one.

use proptest::prelude::*;
use sparq_vectors::{
    merge_nearest, nearest_exact, EmbeddingMetric, EmbeddingProvenance, Nearest, Normalization,
    QueryVector, VectorCollection, VectorStore,
};
use std::collections::BTreeMap;

fn model() -> EmbeddingProvenance {
    EmbeddingProvenance::new("m", EmbeddingMetric::Cosine, Normalization::None)
}

fn query(vector: &[f32]) -> QueryVector {
    QueryVector {
        provenance: model(),
        vector: vector.to_vec(),
    }
}

/// Few different numbers, so that many cosines are equal.
fn vector() -> impl Strategy<Value = Vec<f32>> {
    prop::collection::vec((-2i8..=2).prop_map(f32::from), 3)
        .prop_filter("a direction", |v| v.iter().any(|x| *x != 0.0))
}

/// In which part, under which key, and the vector, or `None` to remove it.
fn changes() -> impl Strategy<Value = Vec<(usize, u32, Option<Vec<f32>>)>> {
    prop::collection::vec(
        (0..3usize, 0..20u32, prop::option::weighted(0.8, vector())),
        0..40,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// The merged results are those of the store with all vectors that are left.
    #[test]
    fn many_collections_rank_like_one(
        changes in changes(),
        question in vector(),
        limit in 0..12usize,
    ) {
        let mut parts = vec![VectorCollection::new(model(), 3).unwrap(); 3];
        let mut left = BTreeMap::new();
        for (part, key, vector) in changes {
            // A key belongs to one part.
            let key = key * 3 + part as u32;
            match vector {
                Some(vector) => {
                    parts[part].insert(key, vector.clone()).unwrap();
                    left.insert(key, vector);
                }
                None => prop_assert_eq!(parts[part].remove(&key), left.remove(&key).is_some()),
            }
        }
        let mut all = VectorStore::create("", 3).unwrap();
        for (key, vector) in &left {
            all.put(*key, vector).unwrap();
        }
        let sizes: usize = parts.iter().map(VectorCollection::len).sum();
        prop_assert_eq!(sizes, left.len());
        prop_assert_eq!(parts.iter().all(VectorCollection::is_empty), left.is_empty());
        let question = query(&question);
        let found: Vec<_> = (parts.iter())
            .map(|part| part.nearest(&question, limit).unwrap())
            .collect();
        prop_assert!(found.iter().all(|found| found.hits.len() <= limit));
        let merged = merge_nearest(found, limit).unwrap();
        prop_assert_eq!(merged, nearest_exact(&all, &question.vector, limit));
    }
}

#[test]
fn a_vector_needs_the_right_length_and_a_direction() {
    let mut some = VectorCollection::new(model(), 2).unwrap();
    some.insert("a", vec![1.0, 1.0]).unwrap();
    for (vector, why) in [
        (&[1.0][..], "a vector with 1 numbers instead of 2"),
        (&[1.0, 2.0, 3.0], "a vector with 3 numbers instead of 2"),
        (&[0.0, 0.0], "a vector without a direction"),
        (&[1e-30, 0.0], "a vector without a direction"),
        (&[1e30, 0.0], "a vector without a direction"),
        (&[1.0, f32::NAN], "a vector without a direction"),
        (&[1.0, f32::INFINITY], "a vector without a direction"),
    ] {
        assert_eq!(some.insert("a", vector.to_vec()).unwrap_err(), why);
        assert_eq!(some.nearest(&query(vector), 1).unwrap_err(), why);
    }
    // The old vector is still there.
    let found = some.nearest(&query(&[2.0, 2.0]), 1).unwrap();
    assert_eq!(found.hits.len(), 1);
    assert!((found.hits[0].1 - 1.0).abs() < 1e-6);
}

#[test]
fn what_does_not_fit_together_is_refused() {
    let other = |change: fn(&mut EmbeddingProvenance)| {
        let mut provenance = model();
        change(&mut provenance);
        provenance
    };
    let dot = other(|p| p.metric = EmbeddingMetric::Dot);
    let refused = VectorCollection::<u8>::new(dot, 2).unwrap_err();
    assert_eq!(refused, "the collection ranks by cosine, not by dot");

    let mut some = VectorCollection::new(model(), 2).unwrap();
    some.insert(1, vec![1.0, 0.0]).unwrap();
    let found = some.nearest(&query(&[1.0, 0.0]), 5).unwrap();
    for provenance in [
        other(|p| p.model_id = "n".into()),
        other(|p| p.model_version = "2".into()),
        other(|p| p.content_version = "2".into()),
        other(|p| p.verbalization = "labels".into()),
        other(|p| p.normalization = Normalization::L2),
    ] {
        let question = QueryVector {
            provenance,
            vector: vec![1.0, 0.0],
        };
        let why = some.nearest(&question, 5).unwrap_err();
        assert!(why.contains("mismatch"), "{why}");
        let foreign = Nearest {
            query: question,
            hits: vec![(2, 1.0)],
        };
        let why = merge_nearest([found.clone(), foreign], 5).unwrap_err();
        assert!(why.contains("mismatch"), "{why}");
    }
    let other_question = some.nearest(&query(&[1.0, 0.5]), 5).unwrap();
    assert_eq!(
        merge_nearest([found, other_question], 5).unwrap_err(),
        "the results are for different query vectors"
    );
}

#[test]
fn the_largest_cosine_of_a_key_counts() {
    let part = |hits: &[(&'static str, f32)]| Nearest {
        query: query(&[1.0]),
        hits: hits.to_vec(),
    };
    let parts = [
        part(&[("b", 0.9), ("a", 0.2)]),
        part(&[]),
        part(&[("a", 0.8), ("b", 0.1), ("c", 0.8)]),
    ];
    let best = merge_nearest(parts.clone(), 9).unwrap();
    assert_eq!(best, [("b", 0.9), ("a", 0.8), ("c", 0.8)]);
    assert_eq!(merge_nearest(parts, 2).unwrap(), best[..2]);
    assert_eq!(merge_nearest(Vec::<Nearest<u8>>::new(), 2).unwrap(), []);
}
