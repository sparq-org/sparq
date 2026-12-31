//! Exact search over many collections of vectors, such as private data stores, with one ranking.
//!
//! The cosine of two vectors doesn't depend on any others. So each collection can search alone,
//! and the best of all are among the best of each. But a cosine means something only if both
//! vectors come from the same model and the same way of writing the text. So collections and
//! queries carry their [`EmbeddingProvenance`], and what doesn't fit together is an error.
//!
//! ```
//! use sparq_vectors::{
//!     merge_nearest, EmbeddingMetric, EmbeddingProvenance, Normalization, QueryVector,
//!     VectorCollection,
//! };
//!
//! let model = EmbeddingProvenance::new("my-model", EmbeddingMetric::Cosine, Normalization::None);
//! let mut ann = VectorCollection::new(model.clone(), 2)?;
//! ann.insert("ann/1", vec![1.0, 0.0])?;
//! ann.insert("ann/2", vec![1.0, 1.0])?;
//! let mut ben = VectorCollection::new(model.clone(), 2)?;
//! ben.insert("ben/1", vec![1.0, 0.2])?;
//!
//! let query = QueryVector { provenance: model, vector: vec![1.0, 0.0] };
//! let found = [ann.nearest(&query, 2)?, ben.nearest(&query, 2)?];
//! let best: Vec<_> = merge_nearest(found, 2)?.into_iter().map(|(key, _)| key).collect();
//! assert_eq!(best, ["ann/1", "ben/1"]);
//! # Ok::<(), String>(())
//! ```
//!
//! [`VectorStore`](crate::VectorStore) is the choice for the terms of one graph: it is a file, and
//! the approximate indexes work on it.

use crate::ann::cosine;
use crate::spqv_provenance::{EmbeddingProvenance, Metric};
use std::collections::BTreeMap;

/// Vectors in memory, under keys of the caller's choice.
#[derive(Debug, Clone)]
pub struct VectorCollection<K> {
    provenance: EmbeddingProvenance,
    dim: usize,
    vectors: BTreeMap<K, Vec<f32>>,
}

/// The vector of a question, and how it was made.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryVector {
    pub provenance: EmbeddingProvenance,
    pub vector: Vec<f32>,
}

/// What a collection found.
#[derive(Debug, Clone, PartialEq)]
pub struct Nearest<K> {
    pub query: QueryVector,
    /// Each key with its cosine, the best first.
    pub hits: Vec<(K, f32)>,
}

impl<K: Ord + Clone> VectorCollection<K> {
    /// An empty collection for vectors with `dim` numbers. The metric has to be the cosine.
    pub fn new(provenance: EmbeddingProvenance, dim: usize) -> Result<Self, String> {
        if provenance.metric != Metric::Cosine {
            let metric = provenance.metric;
            return Err(format!("the collection ranks by cosine, not by {metric}"));
        }
        Ok(VectorCollection {
            provenance,
            dim,
            vectors: BTreeMap::new(),
        })
    }

    /// The number of vectors.
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// Adds a vector, in place of the one that had this key. It is an error if the vector has
    /// another length, or no direction.
    pub fn insert(&mut self, key: K, vector: Vec<f32>) -> Result<(), String> {
        self.check(&vector)?;
        self.vectors.insert(key, vector);
        Ok(())
    }

    /// Removes a vector. `false` if there was none.
    pub fn remove(&mut self, key: &K) -> bool {
        self.vectors.remove(key).is_some()
    }

    /// The `limit` vectors with the largest cosine to the query. Equal ones are ordered by key.
    ///
    /// It is an error if the query was made in another way than the collection, or if
    /// [`insert`](Self::insert) would refuse its vector.
    pub fn nearest(&self, query: &QueryVector, limit: usize) -> Result<Nearest<K>, String> {
        self.provenance.compatible_with(&query.provenance)?;
        self.check(&query.vector)?;
        let mut hits: Vec<_> = (self.vectors.iter())
            .map(|(key, vector)| (key, cosine(&query.vector, vector)))
            .collect();
        best(&mut hits, limit);
        Ok(Nearest {
            query: query.clone(),
            hits: hits
                .into_iter()
                .map(|(k, score)| (k.clone(), score))
                .collect(),
        })
    }

    fn check(&self, vector: &[f32]) -> Result<(), String> {
        let (dim, len) = (self.dim, vector.len());
        if len != dim {
            return Err(format!("a vector with {len} numbers instead of {dim}"));
        }
        // About 1, or 0 if all numbers are too small, or NaN if one is too large or not a number.
        let itself = cosine(vector, vector);
        if itself.is_nan() || itself == 0.0 {
            return Err("a vector without a direction".into());
        }
        Ok(())
    }
}

/// The best `limit` of several results. If each of them has its own best `limit`, they are the
/// best of all. If a key is in several, its largest cosine counts.
///
/// It is an error if the results are not all for the same query.
pub fn merge_nearest<K: Ord>(
    results: impl IntoIterator<Item = Nearest<K>>,
    limit: usize,
) -> Result<Vec<(K, f32)>, String> {
    let mut query: Option<QueryVector> = None;
    let mut found: BTreeMap<K, f32> = BTreeMap::new();
    for result in results {
        let query = query.get_or_insert_with(|| result.query.clone());
        query.provenance.compatible_with(&result.query.provenance)?;
        if query.vector != result.query.vector {
            return Err("the results are for different query vectors".into());
        }
        for (key, score) in result.hits {
            let known = found.entry(key).or_insert(score);
            *known = known.max(score);
        }
    }
    let mut hits: Vec<_> = found.into_iter().collect();
    best(&mut hits, limit);
    Ok(hits)
}

fn best<K: Ord>(hits: &mut Vec<(K, f32)>, limit: usize) {
    hits.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    hits.truncate(limit);
}
