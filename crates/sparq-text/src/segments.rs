//! [`Segments`]: the posting lists of an index, in pieces that its clones share.

use crate::postings::{join, union, Postings, Row};
use crate::tokenize::QueryToken;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;

/// The posting lists of some documents. It never changes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Segment {
    lists: BTreeMap<Box<str>, Postings>,
    /// The rows of all lists together.
    rows: usize,
    /// Bounded deletion-neighbour index, absent from feature-OFF builds.
    /// sq-lsp7k.14
    #[cfg(feature = "fuzzy")]
    fuzzy: crate::fuzzy::FuzzyTerms,
}

impl Segment {
    fn new(lists: impl IntoIterator<Item = (Box<str>, Postings)>) -> Self {
        let lists: BTreeMap<_, _> = lists.into_iter().collect();
        Self {
            rows: lists.values().map(|list| list.rows().len()).sum(),
            #[cfg(feature = "fuzzy")]
            fuzzy: crate::fuzzy::FuzzyTerms::of(lists.keys()),
            lists,
        }
    }

    pub(crate) fn list(&self, token: &str) -> Option<&Postings> {
        self.lists.get(token)
    }

    /// The documents with one word of a query. A prefix unites the lists of all tokens that start
    /// so, their counts added up: for the score it is one token. `ids` is more than any document.
    pub(crate) fn rows(&self, word: &QueryToken, ids: usize) -> Cow<'_, [Row]> {
        if !word.prefix {
            let list = self.list(&word.token);
            return list.map_or(&[][..], Postings::rows).into();
        }
        let lists: Vec<&[Row]> = self.expansions(&word.token).map(Postings::rows).collect();
        union(&lists, ids).into()
    }

    /// How many rows [`rows`](Self::rows) copies for this word.
    pub(crate) fn rows_to_unite(&self, word: &QueryToken) -> usize {
        let expansions = word.prefix.then(|| self.expansions(&word.token));
        expansions.map_or(0, |lists| lists.map(|list| list.rows().len()).sum())
    }

    /// The posting lists of the tokens that start with `prefix`.
    fn expansions<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a Postings> {
        let from = (Bound::Included(prefix), Bound::Unbounded);
        (self.lists.range::<str, _>(from))
            .take_while(move |(token, _)| token.starts_with(prefix))
            .map(|(_, list)| list)
    }

    #[cfg(feature = "fuzzy")]
    /// The tokens that differ from `token` in at most so many characters, with their distances
    /// and rows.
    pub(crate) fn similar(&self, token: &str, max_distance: u8) -> Vec<(&str, u8, &[Row])> {
        let found = self.fuzzy.candidates(token, max_distance).into_iter();
        found
            .map(|(token, distance)| (token, distance, self.lists[token].rows()))
            .collect()
    }

    fn heap_bytes(&self) -> usize {
        let entry = std::mem::size_of::<(Box<str>, Postings)>();
        let lists = self.lists.iter();
        let bytes: usize = lists
            .map(|(token, list)| token.len() + entry + list.heap_bytes())
            .sum();
        #[cfg(feature = "fuzzy")]
        let bytes = bytes + self.fuzzy.heap_bytes();
        bytes
    }
}

/// The posting lists of an index. New documents get a segment of their own, so that nothing has
/// to be copied for them that a clone still uses.
///
/// Each segment has at least twice the rows of the next one. So there are few of them, and a row
/// is copied only as often as the index doubles.
#[derive(Debug, Default, Clone)]
pub(crate) struct Segments(Vec<Arc<Segment>>);

impl Segments {
    /// The lists of a new index.
    pub(crate) fn new(lists: Vec<(Box<str>, Postings)>) -> Self {
        Self(vec![Arc::new(Segment::new(lists))])
    }

    /// Adds the lists of documents that are in no other segment.
    pub(crate) fn add(&mut self, lists: Vec<(Box<str>, Postings)>) {
        let mut rows: usize = lists.iter().map(|(_, list)| list.rows().len()).sum();
        if rows == 0 {
            return;
        }
        let mut parts = vec![lists];
        while let Some(last) = self.0.pop_if(|last| last.rows < 2 * rows) {
            rows += last.rows;
            parts.push(Arc::unwrap_or_clone(last).lists.into_iter().collect());
        }
        parts.reverse();
        self.0.push(Arc::new(Segment::new(join(parts))));
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Segment> {
        self.0.iter().map(|segment| &**segment)
    }

    /// All lists in one segment.
    fn joined(&self) -> Cow<'_, Segment> {
        if let [segment] = &self.0[..] {
            return Cow::Borrowed(segment);
        }
        let parts = self.iter().map(|segment| {
            let lists = segment.lists.iter();
            lists.map(|(token, list)| (token.clone(), list.clone()))
        });
        Cow::Owned(Segment::new(join(parts.map(Iterator::collect).collect())))
    }

    /// Number of distinct tokens.
    pub(crate) fn token_count(&self) -> usize {
        match &self.0[..] {
            [segment] => segment.lists.len(),
            segments => {
                let tokens = segments.iter().flat_map(|segment| segment.lists.keys());
                tokens.collect::<std::collections::BTreeSet<_>>().len()
            }
        }
    }

    pub(crate) fn row_count(&self) -> usize {
        self.iter().map(|segment| segment.rows).sum()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.iter().map(Segment::heap_bytes).sum()
    }
}

/// Equal if the lists are the same, in however many segments.
impl PartialEq for Segments {
    fn eq(&self, other: &Self) -> bool {
        self.joined() == other.joined()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lists of documents that have the token "every" and one of their own.
    fn lists(ids: impl IntoIterator<Item = u32>) -> Vec<(Box<str>, Postings)> {
        let mut every = Postings::new(true);
        let mut lists = Vec::new();
        for id in ids {
            every.add(id, 0);
            let mut own = Postings::new(true);
            own.add(id, 1);
            lists.push((format!("own{id}").into(), own));
        }
        lists.push(("every".into(), every));
        lists
    }

    fn sizes(segments: &Segments) -> Vec<usize> {
        segments.iter().map(|segment| segment.rows).collect()
    }

    #[test]
    fn a_segment_has_at_least_twice_the_rows_of_the_next_one() {
        let mut segments = Segments::default();
        let mut seen = Vec::new();
        for id in 1..=9 {
            segments.add(lists([id]));
            seen.push(sizes(&segments));
        }
        assert_eq!(
            seen,
            [
                &[2][..],
                &[4],
                &[4, 2],
                &[8],
                &[8, 2],
                &[8, 4],
                &[8, 4, 2],
                &[16],
                &[16, 2]
            ]
        );
        // Without a token there is nothing to add.
        segments.add(Vec::new());
        assert_eq!(sizes(&segments), [16, 2]);
        let mut anew = Segments::new(lists(1..=9));
        assert_eq!(sizes(&anew), [18]);
        assert_eq!(segments, anew);
        assert_eq!((segments.row_count(), anew.row_count()), (18, 18));
        assert_eq!((segments.token_count(), anew.token_count()), (10, 10));
        anew.add(lists([10]));
        assert_ne!(segments, anew);
    }

    #[test]
    fn segments_of_similar_size_are_joined() {
        let mut segments = Segments::new(lists(1..=20));
        segments.add(lists(21..=25));
        assert_eq!(sizes(&segments), [40, 10]);
        // 6 rows are more than half of 10, and 16 less than half of 40.
        segments.add(lists(26..=28));
        assert_eq!(sizes(&segments), [40, 16]);
        assert_eq!(segments, Segments::new(lists(1..=28)));
    }

    #[test]
    fn a_clone_shares_what_stays() {
        let mut segments = Segments::new(lists(1..=8));
        segments.add(lists([9]));
        let old = segments.clone();
        segments.add(lists([10]));
        assert_eq!((sizes(&old), sizes(&segments)), (vec![16, 2], vec![16, 4]));
        assert!(Arc::ptr_eq(&old.0[0], &segments.0[0]));
        assert!(old.iter().all(|segment| segment.list("own10").is_none()));
    }
}
