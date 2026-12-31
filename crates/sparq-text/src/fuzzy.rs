//! Bounded typo-tolerant lookup over a [`TextIndex`](crate::TextIndex).
//!
//! The `fuzzy` feature is default-OFF. When enabled, the ordinary token index
//! additionally records deletion signatures through distance two. A query
//! probes only its own bounded deletion neighbourhood, then verifies candidates
//! with exact Levenshtein distance; it never walks the full token dictionary.
//! sq-lsp7k.14

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sparq_core::dict::Id;

/// Default edit-distance budget for fuzzy lookup.
pub const DEFAULT_MAX_DISTANCE: u8 = 1;
/// Largest accepted edit-distance budget.
pub const MAX_DISTANCE: u8 = 2;

/// One typo-tolerant text hit, ordered by distance ascending, BM25 descending,
/// matched token ascending, then dictionary id ascending.
#[derive(Debug, Clone, PartialEq)]
pub struct FuzzyHit {
    /// Matching literal dictionary id.
    pub id: Id,
    /// Levenshtein distance between the analyzed query and `term`.
    pub distance: u8,
    /// BM25 score for `term` in this literal.
    pub score: f32,
    /// The indexed token that matched the query.
    pub term: Box<str>,
}

/// Invalid fuzzy-query configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FuzzyError {
    /// Fuzzy lookup accepts exactly one analyzed token.
    ExpectedSingleToken { found: usize },
    /// Prefix syntax belongs to exact `search`, not fuzzy lookup.
    PrefixNotSupported,
    /// The requested edit-distance budget exceeds [`MAX_DISTANCE`].
    DistanceTooLarge { requested: u8 },
}

impl fmt::Display for FuzzyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExpectedSingleToken { found } => {
                write!(
                    f,
                    "fuzzy query must contain exactly one token, found {found}"
                )
            }
            Self::PrefixNotSupported => {
                f.write_str("fuzzy query does not accept the `*` prefix marker")
            }
            Self::DistanceTooLarge { requested } => write!(
                f,
                "fuzzy max_distance must be at most {MAX_DISTANCE}, got {requested}"
            ),
        }
    }
}

impl std::error::Error for FuzzyError {}

/// Deletion signature -> sorted distinct indexed tokens. Signatures through
/// the global cap are built once when a token first enters the inverted index.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct FuzzyTerms {
    signatures: BTreeMap<Box<str>, Vec<Box<str>>>,
}

impl FuzzyTerms {
    pub(crate) fn of(terms: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let mut all = Self::default();
        for term in terms {
            all.insert(term.as_ref());
        }
        all
    }

    pub(crate) fn insert(&mut self, term: &str) {
        for signature in deletion_signatures(term, MAX_DISTANCE) {
            let terms = self
                .signatures
                .entry(signature.into_boxed_str())
                .or_default();
            match terms.binary_search_by(|known| known.as_ref().cmp(term)) {
                Ok(_) => {}
                Err(at) => terms.insert(at, term.into()),
            }
        }
    }

    pub(crate) fn candidates<'a>(&'a self, query: &str, max_distance: u8) -> Vec<(&'a str, u8)> {
        let mut candidates: BTreeSet<&str> = BTreeSet::new();
        for signature in deletion_signatures(query, max_distance) {
            if let Some(terms) = self.signatures.get(signature.as_str()) {
                candidates.extend(terms.iter().map(Box::as_ref));
            }
        }
        candidates
            .into_iter()
            .filter_map(|term| {
                bounded_levenshtein(query, term, max_distance).map(|distance| (term, distance))
            })
            .collect()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.signatures
            .iter()
            .map(|(signature, terms)| {
                signature.len()
                    + terms.iter().map(|term| term.len()).sum::<usize>()
                    + terms.capacity() * std::mem::size_of::<Box<str>>()
            })
            .sum()
    }
}

fn deletion_signatures(term: &str, distance: u8) -> BTreeSet<String> {
    let mut all = BTreeSet::from([term.to_owned()]);
    let mut frontier = vec![term.to_owned()];
    for _ in 0..distance {
        let mut next = Vec::new();
        for value in frontier {
            let chars: Vec<char> = value.chars().collect();
            for removed in 0..chars.len() {
                let deletion: String = chars[..removed]
                    .iter()
                    .chain(&chars[removed + 1..])
                    .collect();
                if all.insert(deletion.clone()) {
                    next.push(deletion);
                }
            }
        }
        frontier = next;
    }
    all
}

/// Exact Unicode-scalar Levenshtein distance with a small upper bound.
fn bounded_levenshtein(a: &str, b: &str, cap: u8) -> Option<u8> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > usize::from(cap) {
        return None;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, left) in a.iter().enumerate() {
        current[0] = i + 1;
        let mut row_min = current[0];
        for (j, right) in b.iter().enumerate() {
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + usize::from(left != right));
            row_min = row_min.min(current[j + 1]);
        }
        if row_min > usize::from(cap) {
            return None;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    (previous[b.len()] <= usize::from(cap)).then_some(previous[b.len()] as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_index_has_no_false_negatives_for_reference_pairs() {
        let mut terms = FuzzyTerms::default();
        for term in ["quickly", "quote", "quick", "quaxly", "café"] {
            terms.insert(term);
        }
        assert_eq!(terms.candidates("quikly", 1), vec![("quickly", 1)]);
        assert_eq!(
            terms.candidates("quikly", 2),
            vec![("quaxly", 2), ("quickly", 1)]
        );
        assert!(terms.candidates("quikly", 0).is_empty());
    }

    /// The index is only as good as its signatures: with one that every term shares, results
    /// stay right, but each query compares itself with the whole dictionary.
    #[test]
    fn signatures_are_the_term_without_up_to_that_many_characters() {
        let signatures = |term, distance| -> Vec<String> {
            deletion_signatures(term, distance).into_iter().collect()
        };
        assert_eq!(signatures("café", 0), ["café"]);
        assert_eq!(signatures("café", 1), ["afé", "caf", "café", "caé", "cfé"]);
        assert_eq!(signatures("see", 1), ["ee", "se", "see"]);
        assert_eq!(
            signatures("abc", 2),
            ["a", "ab", "abc", "ac", "b", "bc", "c"]
        );
        assert_eq!(signatures("a", 2), ["", "a"]);
    }

    /// Every pair of words of up to four letters over `a`, `b` and `é`.
    #[test]
    fn the_bounded_distance_is_the_textbook_distance() {
        fn textbook(a: &[char], b: &[char]) -> usize {
            match (a, b) {
                ([], rest) | (rest, []) => rest.len(),
                ([x, a_rest @ ..], [y, b_rest @ ..]) if x == y => textbook(a_rest, b_rest),
                ([_, a_rest @ ..], [_, b_rest @ ..]) => {
                    1 + textbook(a_rest, b_rest)
                        .min(textbook(a_rest, b))
                        .min(textbook(a, b_rest))
                }
            }
        }
        let mut words = vec![String::new()];
        let mut from = 0;
        for _ in 0..4 {
            let to = words.len();
            for at in from..to {
                for letter in ['a', 'b', 'é'] {
                    words.push(format!("{}{letter}", words[at]));
                }
            }
            from = to;
        }
        assert_eq!(words.len(), 1 + 3 + 9 + 27 + 81);
        for a in &words {
            for b in &words {
                let chars = |word: &str| word.chars().collect::<Vec<_>>();
                let distance = textbook(&chars(a), &chars(b));
                for cap in 0..=MAX_DISTANCE {
                    let expected = (distance <= usize::from(cap)).then_some(distance as u8);
                    assert_eq!(
                        bounded_levenshtein(a, b, cap),
                        expected,
                        "{a:?} {b:?} {cap}"
                    );
                }
            }
        }
    }

    #[test]
    fn heap_bytes_counts_signatures_and_their_terms() {
        let mut terms = FuzzyTerms::default();
        assert_eq!(terms.heap_bytes(), 0);
        for term in ["ab", "ac"] {
            terms.insert(term);
        }
        for list in terms.signatures.values_mut() {
            list.shrink_to_fit();
        }
        // "ab" and "ac" stand for one term each, "b" and "c" too, "a" and "" for both.
        let signatures = 2 + 2 + 1 + 1 + 1;
        let lists = 4 + 2 * 2;
        let expected = signatures + lists * (2 + std::mem::size_of::<Box<str>>());
        assert_eq!(terms.heap_bytes(), expected);
    }

    #[test]
    fn errors_name_what_is_wrong_with_the_query() {
        for (error, names) in [
            (FuzzyError::ExpectedSingleToken { found: 3 }, "found 3"),
            (FuzzyError::PrefixNotSupported, "`*`"),
            (
                FuzzyError::DistanceTooLarge { requested: 7 },
                "at most 2, got 7",
            ),
        ] {
            let message = error.to_string();
            assert!(message.contains(names), "{message}");
        }
    }
}
