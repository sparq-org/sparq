//! Ranked prefix and typo-tolerant completion over the IRIs and labels of a graph.
//!
//! A [`CompletionIndex`] covers the default graph it was built from: every IRI that occurs as
//! the subject, predicate or object of a triple, and every literal attached to an IRI through a
//! configured label predicate. Blank nodes are never offered, because their identifiers mean
//! nothing outside the store. An IRI that occurs only inside a triple term, as a datatype, or as
//! a graph name is not offered either.
//!
//! Text is compared after Unicode canonical composition and case folding, so `É` typed as one
//! character or as `E` plus an accent finds the same entries, and `STRASSE` finds `straße`.
//! Accents are significant: `cafe` finds `café` only as a typo.
//!
//! The caller supplies scores. The optional `rank` feature computes them with PageRank.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::{Bound, ControlFlow};

use icu_normalizer::properties::CanonicalCombiningClassMapBorrowed;
use icu_normalizer::ComposingNormalizerBorrowed;
use oxrdf::{NamedNode, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{is_inline, split_lang_dir, Id, TermParts};
use sparq_core::Graph;

const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const SKOS_PREF_LABEL: &str = "http://www.w3.org/2004/02/skos/core#prefLabel";

/// The largest typo budget [`CompletionQuery::max_edits`] can ask for.
pub const MAX_COMPLETION_EDITS: u8 = 2;

/// Typed characters needed for each tolerated typo. Below this, almost every key would match.
const CHARS_PER_EDIT: usize = 3;

/// Hits held before the best are selected, so a one-letter prefix over a large graph does not
/// collect every match first.
const HIT_BUFFER: usize = 4096;

/// Importance of entities by dictionary id, higher first.
pub type CompletionScores = FxHashMap<Id, f64>;

/// What a [`CompletionIndex`] covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionConfig {
    /// Predicates whose literal objects are labels of their subject. When two labels of an
    /// entity are otherwise equal, the one from the earlier predicate comes first.
    pub label_predicates: Vec<NamedNode>,
}

impl Default for CompletionConfig {
    /// `rdfs:label`, then `skos:prefLabel`.
    fn default() -> Self {
        Self {
            label_predicates: [RDFS_LABEL, SKOS_PREF_LABEL]
                .map(NamedNode::new_unchecked)
                .to_vec(),
        }
    }
}

/// One completion request. Start from [`CompletionQuery::new`] and set what differs.
#[derive(Debug, Clone)]
pub struct CompletionQuery<'a> {
    /// The text typed so far, in any case or normalization form. Empty matches everything.
    pub prefix: &'a str,
    /// The most candidates to return.
    pub limit: usize,
    /// Importance of entities. A missing entity or a NaN counts as zero.
    pub scores: Option<&'a CompletionScores>,
    /// Preferred label languages, best first, as BCP 47 ranges (`en` also accepts `en-GB`, `*`
    /// accepts any tag). Labels in other languages are left out; untagged labels, IRIs and
    /// local names are always kept, after the preferred languages. Empty means no preference.
    pub languages: &'a [&'a str],
    /// Typos to tolerate, up to [`MAX_COMPLETION_EDITS`]. An entry matches when some beginning
    /// of it is within this many insertions, deletions or replacements of `prefix`. The first
    /// typo is allowed from three typed characters, the second from six, both counted after the
    /// last `/`, `#` or `:`.
    pub max_edits: u8,
    /// Return each entity once, as its best candidate, instead of once per matching key.
    pub distinct_entities: bool,
}

impl<'a> CompletionQuery<'a> {
    /// An exact-prefix request with no scores and no language preference.
    pub fn new(prefix: &'a str, limit: usize) -> Self {
        Self {
            prefix,
            limit,
            scores: None,
            languages: &[],
            max_edits: 0,
            distinct_entities: false,
        }
    }
}

/// The source of a completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    /// A complete IRI string.
    Iri,
    /// The part of the IRI after its last `#` or `/` (or, without either, its last `:`), as
    /// written or percent-decoded.
    LocalName,
    /// A label of the entity.
    Label {
        /// Dictionary id of the label predicate.
        predicate: Id,
        /// Dictionary id of the label literal, for its original text and language.
        literal: Id,
    },
}

impl CandidateKind {
    /// The stable name used in the server's and the MCP tool's JSON.
    pub fn name(self) -> &'static str {
        match self {
            Self::Iri => "iri",
            Self::LocalName => "localName",
            Self::Label { .. } => "label",
        }
    }
}

/// One prefix-completion result.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Dictionary id of the IRI this completes to.
    pub id: Id,
    /// The folded key that matched. Not for display: see [`CandidateKind::Label`].
    pub key: Box<str>,
    /// How the key was derived.
    pub kind: CandidateKind,
    /// The entity's score from [`CompletionQuery::scores`], or zero.
    pub score: f64,
    /// Typos between the request and the beginning of `key`; zero is an exact prefix.
    pub edits: u8,
}

/// Where a key came from. `predicate` indexes [`CompletionConfig::label_predicates`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Iri,
    LocalName,
    Label { predicate: u32, literal: Id },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    id: Id,
    source: Source,
}

/// An owned completion index over a graph's IRIs and labels.
///
/// Keep it current with [`apply_delta`](Self::apply_delta) for every batch applied to the graph,
/// or build it again. There is no cheaper way to catch up: the graph's dictionary keeps deleted
/// terms, so its size does not tell what changed. Anything that renumbers dictionary ids
/// (reopening, `vacuum`, replacing the graph) needs a new index.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionIndex {
    config: CompletionConfig,
    /// Folded key to its entries, each list sorted and free of duplicates.
    keys: BTreeMap<Box<str>, Vec<Entry>>,
}

impl CompletionIndex {
    /// Indexes `graph` with the default label predicates.
    pub fn build(graph: &Graph) -> Self {
        Self::build_with(graph, CompletionConfig::default())
    }

    /// Indexes `graph` with the given configuration.
    pub fn build_with(graph: &Graph, mut config: CompletionConfig) -> Self {
        let mut seen = FxHashSet::default();
        config.label_predicates.retain(|p| seen.insert(p.clone()));
        let mut index = Self {
            config,
            keys: BTreeMap::new(),
        };

        // The dictionary also holds terms whose last triple was deleted, so ask the triples.
        let mut occurs = vec![false; graph.dict().len() + 1];
        let _ = graph.store().scan_batches(&[None; 3], None, |scan| {
            for id in scan.rows.iter().flatten().filter(|id| !is_inline(**id)) {
                occurs[*id as usize] = true;
            }
            ControlFlow::Continue(())
        });
        for (id, parts) in graph.dict().iter() {
            if let TermParts::Iri { prefix, suffix } = parts {
                if occurs[id as usize] {
                    for (key, source) in iri_keys(&format!("{prefix}{suffix}")) {
                        index.keys.entry(key).or_default().push(Entry { id, source });
                    }
                }
            }
        }

        for rank in 0..index.config.label_predicates.len() {
            let predicate = &index.config.label_predicates[rank];
            let Some(pattern) = graph.pattern(None, Some(predicate), None) else {
                continue;
            };
            let _ = graph.store().scan_batches(&pattern, None, |scan| {
                for row in scan.rows.iter() {
                    let [subject, _, object] = scan.to_spo(row);
                    if let Some((key, entry)) = label_entry(graph, subject, rank, object) {
                        index.keys.entry(key).or_default().push(entry);
                    }
                }
                ControlFlow::Continue(())
            });
        }
        // Sorting each list once keeps a key shared by many entities linear to build.
        for entries in index.keys.values_mut() {
            entries.sort_unstable();
            entries.dedup();
        }
        index
    }

    /// Follows a batch that was just applied to `graph` with [`Graph::apply_delta`], so that the
    /// index equals one built from the updated graph. The order of the batch does not matter and
    /// repeating it changes nothing, because each touched term is looked up in `graph`.
    pub fn apply_delta(&mut self, graph: &Graph, inserts: &[[Term; 3]], deletes: &[[Term; 3]]) {
        let mut checked = FxHashSet::default();
        for triple in inserts.iter().chain(deletes) {
            for term in triple {
                let (Term::NamedNode(iri), Some(id)) = (term, graph.id_of(term)) else {
                    continue;
                };
                if !checked.insert(id) {
                    continue;
                }
                let present = [
                    [Some(id), None, None],
                    [None, Some(id), None],
                    [None, None, Some(id)],
                ]
                .iter()
                .any(|pattern| graph.store().estimate(pattern) > 0);
                for (key, source) in iri_keys(iri.as_str()) {
                    self.set(key, Entry { id, source }, present);
                }
            }

            let Term::NamedNode(predicate) = &triple[1] else {
                continue;
            };
            let rank = self
                .config
                .label_predicates
                .iter()
                .position(|p| p == predicate);
            let ids = triple.each_ref().map(|term| graph.id_of(term));
            let (Some(rank), [Some(s), Some(p), Some(o)]) = (rank, ids) else {
                continue;
            };
            if let Some((key, entry)) = label_entry(graph, s, rank, o) {
                self.set(key, entry, graph.store().contains([s, p, o]));
            }
        }
    }

    /// Returns the best candidates for `query`. `graph` must be the graph this index describes.
    ///
    /// Candidates are ordered by fewer typos, higher score, better language, key, IRI, and then
    /// source, which depends on the data alone and not on the order it was loaded in.
    pub fn complete(&self, graph: &Graph, query: &CompletionQuery<'_>) -> Vec<Candidate> {
        if query.limit == 0 {
            return Vec::new();
        }
        let mut best = TopHits {
            graph,
            hits: Vec::new(),
            limit: query.limit,
            distinct: query.distinct_entities,
        };
        self.for_each_match(
            &fold(query.prefix),
            query.max_edits,
            |key, entries, edits| {
                for entry in entries {
                    let Some(language) = language_rank(graph, entry.source, query.languages) else {
                        continue;
                    };
                    let score = query.scores.and_then(|scores| scores.get(&entry.id));
                    best.push(Hit {
                        edits,
                        score: score.copied().filter(|s| !s.is_nan()).unwrap_or(0.0),
                        language,
                        key,
                        entry,
                    });
                }
            },
        );
        best.select();

        let predicates: Vec<Option<Id>> = self
            .config
            .label_predicates
            .iter()
            .map(|p| graph.id_of(&Term::NamedNode(p.clone())))
            .collect();
        best.hits
            .into_iter()
            .filter_map(|hit| {
                let kind = match hit.entry.source {
                    Source::Iri => CandidateKind::Iri,
                    Source::LocalName => CandidateKind::LocalName,
                    Source::Label { predicate, literal } => CandidateKind::Label {
                        predicate: predicates[predicate as usize]?,
                        literal,
                    },
                };
                Some(Candidate {
                    id: hit.entry.id,
                    key: hit.key.into(),
                    kind,
                    score: hit.score,
                    edits: hit.edits,
                })
            })
            .collect()
    }

    /// The label literal to show for `candidate`: the one that matched, or else the entity's best
    /// label in `languages` (as in [`CompletionQuery::languages`]).
    pub fn label(&self, graph: &Graph, candidate: &Candidate, languages: &[&str]) -> Option<Id> {
        if let CandidateKind::Label { literal, .. } = candidate.kind {
            return Some(literal);
        }
        let mut labels = Vec::new();
        for (rank, predicate) in self.config.label_predicates.iter().enumerate() {
            let Some(mut pattern) = graph.pattern(None, Some(predicate), None) else {
                continue;
            };
            pattern[0] = Some(candidate.id);
            let scan = graph.store().scan(&pattern);
            for row in scan.rows.iter() {
                let object = scan.to_spo(row)[2];
                if let Some((_, entry)) = label_entry(graph, candidate.id, rank, object) {
                    if let Some(language) = language_rank(graph, entry.source, languages) {
                        labels.push((language, rank, object));
                    }
                }
            }
        }
        labels
            .into_iter()
            .min_by(|a, b| {
                (a.0, a.1)
                    .cmp(&(b.0, b.1))
                    .then_with(|| compare_terms(graph, a.2, b.2))
            })
            .map(|(_, _, literal)| literal)
    }

    /// The configuration this index was built with.
    pub fn config(&self) -> &CompletionConfig {
        &self.config
    }

    /// Number of indexed key/entity/source entries.
    pub fn len(&self) -> usize {
        self.keys.values().map(Vec::len).sum()
    }

    /// Whether the index contains no completion entries.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// A rough estimate of the index's owned heap footprint in bytes.
    pub fn heap_bytes(&self) -> usize {
        self.keys
            .iter()
            .map(|(key, entries)| {
                key.len()
                    + std::mem::size_of::<Box<str>>()
                    + 24
                    + entries.capacity() * std::mem::size_of::<Entry>()
            })
            .sum()
    }

    fn insert(&mut self, key: Box<str>, entry: Entry) {
        let entries = self.keys.entry(key).or_default();
        if let Err(at) = entries.binary_search(&entry) {
            entries.insert(at, entry);
        }
    }

    fn set(&mut self, key: Box<str>, entry: Entry, present: bool) {
        if present {
            self.insert(key, entry);
        } else if let Some(entries) = self.keys.get_mut(&key) {
            if let Ok(at) = entries.binary_search(&entry) {
                entries.remove(at);
            }
            if entries.is_empty() {
                self.keys.remove(&key);
            }
        }
    }

    /// Visits every key with a beginning within the typo budget of the folded `prefix`, with the
    /// fewest typos that make it match.
    fn for_each_match<'a>(
        &'a self,
        prefix: &str,
        max_edits: u8,
        mut visit: impl FnMut(&'a str, &'a [Entry], u8),
    ) {
        let typed: Vec<char> = prefix.chars().collect();
        // Every IRI of a namespace shares its beginning, so that part says nothing about a typo.
        let telling = typed
            .iter()
            .rev()
            .take_while(|c| !matches!(c, '/' | '#' | ':'));
        let budget =
            usize::from(max_edits.min(MAX_COMPLETION_EDITS)).min(telling.count() / CHARS_PER_EDIT);
        if budget > 0 {
            return self.for_each_near_match(&typed, budget, visit);
        }
        for (key, entries) in self
            .keys
            .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
        {
            let Some(rest) = key.strip_prefix(prefix) else {
                break;
            };
            if prefix.is_empty() || !rest.starts_with(is_combining) {
                visit(key, entries, 0);
            }
        }
    }

    /// Walks the sorted keys as a trie, keeping one Levenshtein row per character of the current
    /// key. Neighbouring keys reuse the rows of their common beginning, and a beginning that is
    /// already too far away skips every key that shares it.
    fn for_each_near_match<'a>(
        &'a self,
        typed: &[char],
        budget: usize,
        mut visit: impl FnMut(&'a str, &'a [Entry], u8),
    ) {
        let mut path: Vec<char> = Vec::new();
        let mut rows: Vec<Vec<usize>> = vec![(0..=typed.len()).collect()];
        // `ended[n]`: the fewest typos for a beginning shorter than `n` characters.
        let mut ended = vec![usize::MAX];
        let mut from: Bound<String> = Bound::Unbounded;
        loop {
            let start = match &from {
                Bound::Excluded(key) => Bound::Excluded(key.as_str()),
                _ => Bound::Unbounded,
            };
            let mut skip_to = None;
            for (key, entries) in self.keys.range::<str, _>((start, Bound::Unbounded)) {
                let shared = path
                    .iter()
                    .zip(key.chars())
                    .take_while(|(a, b)| **a == *b)
                    .count();
                path.truncate(shared);
                rows.truncate(shared + 1);
                ended.truncate(shared + 1);
                let mut too_far = false;
                for next in key.chars().skip(shared) {
                    let row = &rows[path.len()];
                    let so_far = ended[path.len()];
                    if row.iter().all(|&cost| cost > budget) {
                        too_far = so_far > budget;
                        break;
                    }
                    ended.push(if is_combining(next) {
                        so_far
                    } else {
                        so_far.min(row[typed.len()])
                    });
                    rows.push(next_row(row, typed, next));
                    path.push(next);
                }
                if too_far {
                    // Keys sort by scalar value, so this is past everything below `path`.
                    let mut past: String = path.iter().collect();
                    past.push(char::MAX);
                    skip_to = Some(past.max(key.to_string()));
                    break;
                }
                let whole = if path.len() == key.chars().count() {
                    rows[path.len()][typed.len()]
                } else {
                    usize::MAX
                };
                let edits = whole.min(ended[path.len()]);
                if edits <= budget {
                    visit(key, entries, edits as u8);
                }
            }
            match skip_to {
                Some(past) => from = Bound::Excluded(past),
                None => return,
            }
        }
    }
}

/// The Levenshtein row after `row` for one more key character.
fn next_row(row: &[usize], typed: &[char], next: char) -> Vec<usize> {
    let mut out = Vec::with_capacity(row.len());
    out.push(row[0] + 1);
    for (j, &expected) in typed.iter().enumerate() {
        out.push(
            (row[j] + usize::from(expected != next))
                .min(row[j + 1] + 1)
                .min(out[j] + 1),
        );
    }
    out
}

/// A matching entry with everything its rank depends on.
struct Hit<'a> {
    edits: u8,
    score: f64,
    language: usize,
    key: &'a str,
    entry: &'a Entry,
}

struct TopHits<'a> {
    graph: &'a Graph,
    hits: Vec<Hit<'a>>,
    limit: usize,
    distinct: bool,
}

impl<'a> TopHits<'a> {
    fn push(&mut self, hit: Hit<'a>) {
        self.hits.push(hit);
        if self.hits.len() >= HIT_BUFFER.max(self.limit.saturating_mul(2)) {
            self.select();
        }
    }

    /// Sorts the hits and drops all but the best, which later hits can still displace.
    fn select(&mut self) {
        let graph = self.graph;
        self.hits.sort_unstable_by(|a, b| {
            (a.edits.cmp(&b.edits))
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.language.cmp(&b.language))
                .then_with(|| a.key.cmp(b.key))
                .then_with(|| compare_terms(graph, a.entry.id, b.entry.id))
                .then_with(|| match (a.entry.source, b.entry.source) {
                    (
                        Source::Label { predicate, literal },
                        Source::Label {
                            predicate: other_predicate,
                            literal: other_literal,
                        },
                    ) => predicate
                        .cmp(&other_predicate)
                        .then_with(|| compare_terms(graph, literal, other_literal)),
                    (a, b) => a.cmp(&b),
                })
        });
        if self.distinct {
            let mut seen = FxHashSet::default();
            self.hits.retain(|hit| seen.insert(hit.entry.id));
        }
        self.hits.truncate(self.limit);
    }
}

/// Orders two dictionary terms by content, because ids depend on how the data was loaded.
fn compare_terms(graph: &Graph, a: Id, b: Id) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    match (graph.dict().term_parts(a), graph.dict().term_parts(b)) {
        (
            TermParts::Iri { prefix, suffix },
            TermParts::Iri {
                prefix: other_prefix,
                suffix: other_suffix,
            },
        ) => (prefix.bytes().chain(suffix.bytes()))
            .cmp(other_prefix.bytes().chain(other_suffix.bytes())),
        (
            TermParts::Lit {
                value,
                datatype,
                lang,
            },
            TermParts::Lit {
                value: other_value,
                datatype: other_datatype,
                lang: other_lang,
            },
        ) => (value, lang, datatype).cmp(&(other_value, other_lang, other_datatype)),
        _ => a.cmp(&b),
    }
}

/// The position of the entry's language in `ranges`, `ranges.len()` when it has none, or `None`
/// when the entry is a label in a language that was not asked for.
fn language_rank(graph: &Graph, source: Source, ranges: &[&str]) -> Option<usize> {
    let Source::Label { literal, .. } = source else {
        return Some(ranges.len());
    };
    if ranges.is_empty() {
        return Some(0);
    }
    let TermParts::Lit {
        lang: Some(slot), ..
    } = graph.dict().term_parts(literal)
    else {
        return Some(ranges.len());
    };
    let (tag, _) = split_lang_dir(slot);
    ranges.iter().position(|range| {
        *range == "*"
            || tag.get(..range.len()).is_some_and(|head| {
                head.eq_ignore_ascii_case(range)
                    && matches!(tag.as_bytes().get(range.len()), None | Some(b'-'))
            })
    })
}

/// The keys an IRI is found under.
fn iri_keys(iri: &str) -> Vec<(Box<str>, Source)> {
    let mut keys = vec![(fold(iri).into_boxed_str(), Source::Iri)];
    let cut = iri.rfind(['#', '/']).or_else(|| iri.rfind(':'));
    let local = cut.map_or("", |at| &iri[at + 1..]);
    if !local.is_empty() {
        keys.push((fold(local).into_boxed_str(), Source::LocalName));
        if local.contains('%') {
            if let Ok(decoded) = percent_encoding::percent_decode_str(local).decode_utf8() {
                keys.push((fold(&decoded).into_boxed_str(), Source::LocalName));
            }
        }
    }
    keys
}

/// The key and entry for a label triple, unless its subject is not an IRI or its object is not
/// a literal with text to match.
fn label_entry(graph: &Graph, subject: Id, rank: usize, object: Id) -> Option<(Box<str>, Entry)> {
    // Inline ids are integers.
    if is_inline(object) || !matches!(graph.dict().term_parts(subject), TermParts::Iri { .. }) {
        return None;
    }
    let TermParts::Lit { value, .. } = graph.dict().term_parts(object) else {
        return None;
    };
    let source = Source::Label {
        predicate: rank as u32,
        literal: object,
    };
    (!value.is_empty()).then(|| {
        (
            fold(value).into_boxed_str(),
            Entry {
                id: subject,
                source,
            },
        )
    })
}

/// Canonical composition plus full case folding. Going through upper case folds letters whose
/// lower case depends on context or expands, such as final sigma and sharp s.
fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let nfc = ComposingNormalizerBorrowed::new_nfc();
    let folded: String = nfc
        .normalize(text)
        .chars()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect();
    nfc.normalize(&folded).into_owned()
}

/// Whether `c` modifies the character before it, so a match must not end between the two.
fn is_combining(c: char) -> bool {
    !c.is_ascii() && CanonicalCombiningClassMapBorrowed::new().get_u8(c) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_bytes_counts_keys_and_entries() {
        let graph = Graph::load_str("<x:ab> <x:ab> <y:ab> .", "turtle").unwrap();
        let mut index = CompletionIndex::build(&graph);
        index.keys.values_mut().for_each(Vec::shrink_to_fit);
        let keys: Vec<(&str, usize)> = (index.keys.iter())
            .map(|(key, entries)| (&**key, entries.len()))
            .collect();
        assert_eq!(keys, [("ab", 2), ("x:ab", 1), ("y:ab", 1)]);
        let per_key = std::mem::size_of::<Box<str>>() + 24;
        let expected = (2 + 4 + 4) + 3 * per_key + 4 * std::mem::size_of::<Entry>();
        assert_eq!(index.heap_bytes(), expected);
    }

    /// The hits are sorted once per full buffer, not once per hit.
    #[test]
    fn hits_are_selected_when_the_buffer_is_full() {
        let graph = Graph::default();
        let entry = Entry {
            id: 1,
            source: Source::Iri,
        };
        for (limit, buffer) in [(3, HIT_BUFFER), (HIT_BUFFER, 2 * HIT_BUFFER)] {
            let mut best = TopHits {
                graph: &graph,
                hits: Vec::new(),
                limit,
                distinct: false,
            };
            let mut push = || {
                best.push(Hit {
                    edits: 0,
                    score: 0.0,
                    language: 0,
                    key: "",
                    entry: &entry,
                });
                best.hits.len()
            };
            for held in 1..buffer {
                assert_eq!(push(), held);
            }
            assert_eq!(push(), limit);
        }
    }
}
