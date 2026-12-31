//! Keyword search over many collections, such as private data stores, with one ranking.
//!
//! The score of a document says how rare its words are among all documents. If each collection
//! counts only its own, a common word is rare in a small one, and the scores of two collections
//! have nothing to do with each other. So a search has two rounds: each collection counts its
//! documents for the words of the query, and with the sum of these counts each one ranks its own.
//! The scores are then the same as in one collection with all documents.
//!
//! ```
//! use sparq_text::{merge_ranked, Collection};
//!
//! let mut ann = Collection::new();
//! ann.insert("ann/1", ["The cat sleeps"]);
//! ann.insert("ann/2", ["The cat and the dog", "A walk in the rain"]);
//! let mut ben = Collection::new();
//! ben.insert("ben/1", ["Rain again"]);
//!
//! let mut counts = ann.count("rain dog");
//! counts.add(&ben.count("rain dog"))?;
//! let found = [ann.search_any(&counts, 10)?, ben.search_any(&counts, 10)?];
//! let best: Vec<_> = merge_ranked(found, 10).into_iter().map(|hit| hit.key).collect();
//! assert_eq!(best, ["ann/2", "ben/1"]);
//! # Ok::<(), sparq_text::OtherWords>(())
//! ```
//!
//! The counts of a collection tell something about its documents. Whoever adds them up learns
//! them, and whoever gets the sum learns what the others have together.
//!
//! [`TextIndex`](crate::TextIndex) is the smaller and faster choice for the literals of one
//! graph. It can't delete, and each literal is one document there, wherever it occurs.

use crate::index::{bm25_idf, B, K1};
use crate::tokenize::{tokenize_query_with, tokenize_with, Analyzer, QueryToken};
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Documents under keys of the caller's choice, with an index of their words.
#[derive(Debug, Clone)]
pub struct Collection<K> {
    analyzer: Analyzer,
    /// The place of each document in `documents`.
    places: BTreeMap<K, u32>,
    documents: Vec<Option<Document<K>>>,
    free: Vec<u32>,
    /// How often each word occurs in the documents that have it, by their place.
    words: BTreeMap<Arc<str>, BTreeMap<u32, u32>>,
    /// The number of words in all documents.
    length: u64,
}

#[derive(Debug, Clone)]
struct Document<K> {
    key: K,
    length: u32,
    words: Vec<Arc<str>>,
}

/// The words of a query, with the number of documents that have them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordCounts {
    analyzer: Analyzer,
    /// Each word with the number of documents.
    words: Vec<(QueryToken, u64)>,
    documents: u64,
    /// The number of words in all documents.
    length: u64,
}

/// A document that matches a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Ranked<K> {
    pub key: K,
    /// The BM25 score, higher is better. It can be compared with those that other collections
    /// gave for the same [`WordCounts`].
    pub score: f32,
}

/// The [`WordCounts`] are for other words, or for documents that were split into words in another
/// way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherWords;

impl std::fmt::Display for OtherWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the counts are for other words or for another analyzer")
    }
}

impl std::error::Error for OtherWords {}

impl<K> Default for Collection<K> {
    fn default() -> Self {
        Collection {
            analyzer: Analyzer::default(),
            places: BTreeMap::new(),
            documents: Vec::new(),
            free: Vec::new(),
            words: BTreeMap::new(),
            length: 0,
        }
    }
}

impl<K: Ord + Clone> Collection<K> {
    /// An empty collection with the default [`Analyzer`].
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty collection that splits texts and queries into words with `analyzer`.
    pub fn with_analyzer(analyzer: Analyzer) -> Self {
        Collection {
            analyzer,
            ..Self::default()
        }
    }

    /// The number of documents.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// Adds a document with these texts, in place of the one that had this key.
    pub fn insert<T: AsRef<str>>(&mut self, key: K, texts: impl IntoIterator<Item = T>) {
        self.remove(&key);
        let mut found: FxHashMap<String, u32> = FxHashMap::default();
        let mut length = 0;
        for text in texts {
            for word in tokenize_with(text.as_ref(), self.analyzer) {
                *found.entry(word).or_insert(0) += 1;
                length += 1;
            }
        }
        let place = self.free.pop().unwrap_or_else(|| {
            self.documents.push(None);
            u32::try_from(self.documents.len() - 1).expect("fewer than 2^32 documents")
        });
        let mut words = Vec::with_capacity(found.len());
        for (word, times) in found {
            let known = self.words.get_key_value(word.as_str());
            let word = known.map_or_else(|| word.into(), |(known, _)| Arc::clone(known));
            let places = self.words.entry(Arc::clone(&word)).or_default();
            places.insert(place, times);
            words.push(word);
        }
        self.length += u64::from(length);
        self.places.insert(key.clone(), place);
        self.documents[place as usize] = Some(Document { key, length, words });
    }

    /// Removes a document. Nothing of it stays, also not in the counts. Returns whether it was
    /// here.
    pub fn remove(&mut self, key: &K) -> bool {
        let Some(place) = self.places.remove(key) else {
            return false;
        };
        let old = self.documents[place as usize].take();
        for word in old.iter().flat_map(|old| &old.words) {
            if let Some(places) = self.words.get_mut(word) {
                places.remove(&place);
                if places.is_empty() {
                    self.words.remove(word);
                }
            }
        }
        self.length -= old.map_or(0, |old| u64::from(old.length));
        self.free.push(place);
        true
    }

    /// The words of `query`, counted in this collection. A word with a `*` behind it stands for
    /// all words that start so, and a word that occurs twice counts once.
    pub fn count(&self, query: &str) -> WordCounts {
        let mut words: Vec<(QueryToken, u64)> = Vec::new();
        for word in tokenize_query_with(query, self.analyzer) {
            if words.iter().all(|(known, _)| *known != word) {
                let documents = self.with(&word).len() as u64;
                words.push((word, documents));
            }
        }
        WordCounts {
            analyzer: self.analyzer,
            words,
            documents: self.len() as u64,
            length: self.length,
        }
    }

    /// The best `limit` documents with all words of `counts`. If the scores are equal, the
    /// smaller key comes first.
    ///
    /// `counts` has to include those of this collection. Alone, they rank its documents for
    /// themselves.
    pub fn search(&self, counts: &WordCounts, limit: usize) -> Result<Vec<Ranked<K>>, OtherWords> {
        self.rank(counts, limit, counts.words.len())
    }

    /// The best `limit` documents with at least one word of `counts`, otherwise like
    /// [`search`](Self::search).
    pub fn search_any(
        &self,
        counts: &WordCounts,
        limit: usize,
    ) -> Result<Vec<Ranked<K>>, OtherWords> {
        self.rank(counts, limit, 1)
    }

    /// The best documents with at least `least` of the words.
    fn rank(
        &self,
        counts: &WordCounts,
        limit: usize,
        least: usize,
    ) -> Result<Vec<Ranked<K>>, OtherWords> {
        if counts.analyzer != self.analyzer {
            return Err(OtherWords);
        }
        let average = (counts.length as f32 / counts.documents as f32).max(f32::MIN_POSITIVE);
        let mut scores: FxHashMap<u32, (f32, usize)> = FxHashMap::default();
        for (word, documents) in &counts.words {
            let idf = bm25_idf(counts.documents as usize, *documents as usize);
            for (place, times) in self.with(word).iter() {
                let length = self.document(*place).length as f32;
                let times = *times as f32;
                let score = scores.entry(*place).or_default();
                score.0 +=
                    idf * times * (K1 + 1.0) / (times + K1 * (1.0 - B + B * length / average));
                score.1 += 1;
            }
        }
        let enough = scores.into_iter().filter(|(_, (_, has))| *has >= least);
        let mut found: Vec<_> = enough
            .map(|(place, (score, _))| (score, &self.document(place).key))
            .collect();
        let better = |a: &(f32, &K), b: &(f32, &K)| order((a.0, a.1), (b.0, b.1));
        if limit < found.len() {
            found.select_nth_unstable_by(limit, better);
            found.truncate(limit);
        }
        found.sort_unstable_by(better);
        let ranked = found.into_iter().map(|(score, key)| Ranked {
            key: key.clone(),
            score,
        });
        Ok(ranked.collect())
    }

    /// The documents with a word, and how often they have it.
    fn with(&self, word: &QueryToken) -> Cow<'_, BTreeMap<u32, u32>> {
        let start = word.token.as_str();
        if !word.prefix {
            return self
                .words
                .get(start)
                .map_or_else(Cow::default, Cow::Borrowed);
        }
        let mut found = BTreeMap::new();
        let from = self.words.range(Arc::<str>::from(start)..);
        for (_, places) in from.take_while(|(word, _)| word.starts_with(start)) {
            for (place, times) in places {
                *found.entry(*place).or_insert(0) += times;
            }
        }
        Cow::Owned(found)
    }

    fn document(&self, place: u32) -> &Document<K> {
        let document = self.documents[place as usize].as_ref();
        document.expect("only documents that are here are in the index")
    }
}

impl WordCounts {
    /// Adds the counts of another collection for the same query. A document that is in both
    /// counts twice.
    pub fn add(&mut self, other: &WordCounts) -> Result<(), OtherWords> {
        let words = |counts: &WordCounts| -> Vec<QueryToken> {
            counts.words.iter().map(|(word, _)| word.clone()).collect()
        };
        if self.analyzer != other.analyzer || words(self) != words(other) {
            return Err(OtherWords);
        }
        for ((_, documents), (_, more)) in self.words.iter_mut().zip(&other.words) {
            *documents += more;
        }
        self.documents += other.documents;
        self.length += other.length;
        Ok(())
    }

    /// The number of documents in the collections.
    pub fn documents(&self) -> u64 {
        self.documents
    }

    /// Each word of the query, with a `*` if it stands for all words that start so, and the
    /// number of documents that have it.
    pub fn words(&self) -> impl Iterator<Item = (String, u64)> + '_ {
        self.words.iter().map(|(word, documents)| {
            let star = if word.prefix { "*" } else { "" };
            (format!("{}{star}", word.token), *documents)
        })
    }
}

/// The best `limit` of the documents that several collections found for the same
/// [`WordCounts`]. If several have the same key, the best score counts.
///
/// If each collection gives its own best `limit`, nothing is missing here.
pub fn merge_ranked<K: Ord>(
    lists: impl IntoIterator<Item = Vec<Ranked<K>>>,
    limit: usize,
) -> Vec<Ranked<K>> {
    let mut all: Vec<Ranked<K>> = lists.into_iter().flatten().collect();
    all.sort_by(|a, b| a.key.cmp(&b.key).then(b.score.total_cmp(&a.score)));
    all.dedup_by(|a, b| a.key == b.key);
    all.sort_by(|a, b| order((a.score, &a.key), (b.score, &b.key)));
    all.truncate(limit);
    all
}

/// The higher score first, then the smaller key.
fn order<K: Ord>(a: (f32, &K), b: (f32, &K)) -> Ordering {
    b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1))
}
