//! From a question to the facts that may answer it: find the entities that the question names,
//! then walk outwards, always along the most promising edge.

use crate::context::{Context, Picked};
use crate::corpus::Corpus;
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::Id;
use sparq_text::tokenize::tokenize;
use sparq_vectors::{cosine, fuse_scores, nearest_exact};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// How to retrieve.
#[derive(Clone, Debug)]
pub struct Config {
    /// The most tokens that [`Context::text`] may have. Default 1,500.
    pub budget: usize,
    /// How to count tokens. Default [`rough_tokens`]; pass the tokenizer of your model if you need
    /// the exact number.
    pub count_tokens: fn(&str) -> usize,
    /// How many entities to start from. Default 8.
    pub seeds: usize,
    /// How far to walk from them. 1 takes the facts about the start entities, 2 also those about
    /// their neighbours. 0 takes only what is stated with a start entity as subject, as a search
    /// over descriptions of entities does. Default 3.
    pub hops: usize,
    /// Give the sources of each fact. Default true.
    pub citations: bool,
    /// Which language to use for names, best first; `""` is a label without a language. Default
    /// English, then no language.
    pub languages: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            budget: 1_500,
            count_tokens: rough_tokens,
            seeds: 8,
            hops: 3,
            citations: true,
            languages: vec!["en".to_owned(), String::new()],
        }
    }
}

/// Counts four characters as one token, rounded up.
pub fn rough_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// An entity that the question seems to name.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub entity: Term,
    /// 1 for the best match.
    pub score: f64,
}

/// Facts about a node with more edges than this are only a sample.
const MAX_EDGES: usize = 10_000;
/// What a fact is worth at least if the question mentions nothing like its property.
const FLOOR: f64 = 0.4;
/// What an entity loses per step from the start.
const DECAY: f64 = 0.7;

impl Corpus {
    /// The facts for `question`, starting from the entities that it seems to name.
    pub fn retrieve(&self, question: &str, config: &Config) -> Result<Context, String> {
        let seeds = self.find_seeds(question, config.seeds)?;
        self.walk(question, seeds, config)
    }

    /// The facts for `question`, starting from entities that you already know. Entities that are
    /// not in the dataset are left out.
    pub fn retrieve_from(
        &self,
        question: &str,
        entities: &[Term],
        config: &Config,
    ) -> Result<Context, String> {
        let known = entities.iter().filter_map(|e| self.graph.id_of(e));
        let seeds = known
            .filter(|&id| self.is_entity(id))
            .map(|id| (id, 1.0))
            .collect();
        self.walk(question, seeds, config)
    }

    /// Entities by their words and, with vectors, by their meaning: each search counts for half.
    fn find_seeds(&self, question: &str, n: usize) -> Result<Vec<(Id, f64)>, String> {
        let mut words: FxHashMap<Id, f64> = FxHashMap::default();
        for hit in self.text.search_any(question) {
            let scan = self.graph.store().scan(&[None, None, Some(hit.id)]);
            for row in scan.rows.iter() {
                let [s, p, _] = scan.to_spo(row);
                if self.can_start(s) {
                    // A name says more about an entity than its other texts.
                    let weight = if self.labels.contains(&p) { 1.0 } else { 0.5 };
                    let best = words.entry(s).or_default();
                    *best = best.max(weight * f64::from(hit.score));
                }
            }
        }
        let mut words: Vec<(Id, f64)> = words.into_iter().collect();
        words.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let Some((store, embedder)) = &self.vectors else {
            return Ok(fuse_scores(&words, &[], 1.0, n));
        };
        let query = embedder.embed(&[question])?;
        let query = query.first().ok_or("the embedder returned no vector")?;
        let near = nearest_exact(store, query, n.saturating_mul(4).max(50));
        let near = near.into_iter().filter(|&(id, _)| self.can_start(id));
        let near: Vec<(Id, f64)> = near.map(|(id, score)| (id, f64::from(score))).collect();
        Ok(fuse_scores(&words, &near, 0.5, n))
    }

    /// The names of all properties, as [`retrieve`](Self::retrieve) compares them with the question.
    /// An [`Embedder`](sparq_vectors::Embedder) that looks vectors up has to know them.
    pub fn property_names(&self, languages: &[String]) -> Vec<String> {
        let mut names: Vec<_> = self
            .predicates
            .iter()
            .map(|&p| spaced(&self.name(p, languages)))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn can_start(&self, id: Id) -> bool {
        self.is_entity(id) && !self.predicates.contains(&id) && !self.is_vocabulary(id)
    }

    fn walk(
        &self,
        question: &str,
        seeds: Vec<(Id, f64)>,
        config: &Config,
    ) -> Result<Context, String> {
        let relevance = Relevance::new(self, question, &config.languages)?;
        let start: FxHashMap<Id, f64> = seeds.iter().copied().collect();
        let limit = config.budget / 4 + 1;

        let mut heap: BinaryHeap<(Score, Reverse<usize>)> = BinaryHeap::new();
        let mut found: Vec<Picked> = Vec::new();
        let mut expanded: FxHashSet<Id> = FxHashSet::default();
        let mut expand = |node: Id,
                          score: f64,
                          hop: usize,
                          heap: &mut BinaryHeap<_>,
                          found: &mut Vec<Picked>| {
            if !expanded.insert(node) {
                return Ok::<(), String>(());
            }
            for incoming in [false, true] {
                if incoming && hop > config.hops {
                    continue;
                }
                for (p, others, total) in self.edges(node, incoming) {
                    let edge = relevance.of(p) / ((1 + total) as f64).log2();
                    let mut facts: Vec<(f64, Id)> = others
                        .into_iter()
                        // A fact between two entities of the question is worth both.
                        .map(|o| ((score + start.get(&o).copied().unwrap_or(0.0)) * edge, o))
                        .collect();
                    facts.sort_by(|a, b| b.0.total_cmp(&a.0));
                    for (score, other) in facts.into_iter().take(limit) {
                        heap.push((Score(score), Reverse(found.len())));
                        found.push(Picked {
                            anchor: node,
                            predicate: p,
                            other,
                            incoming,
                            total,
                            score,
                            hop,
                        });
                    }
                }
            }
            Ok(())
        };
        for &(id, score) in &seeds {
            expand(id, score, 1, &mut heap, &mut found)?;
        }

        let mut builder = crate::context::Builder::new(self, config);
        let mut picked: FxHashSet<[Id; 3]> = FxHashSet::default();
        while let Some((_, Reverse(i))) = heap.pop() {
            let fact = found[i];
            if !picked.insert(fact.triple()) {
                continue;
            }
            if !builder.add(fact) {
                if builder.is_full() {
                    break;
                }
                continue;
            }
            let class = Some(fact.predicate) == self.rdf_type && !fact.incoming;
            if fact.hop < config.hops && !class && self.is_entity(fact.other) {
                expand(
                    fact.other,
                    fact.score * DECAY,
                    fact.hop + 1,
                    &mut heap,
                    &mut found,
                )?;
            }
        }
        let seeds = seeds.iter().map(|&(id, score)| Seed {
            entity: self.graph.dict().term(id),
            score,
        });
        Ok(builder.finish(seeds.collect()))
    }

    /// The edges of `node` in one direction: property, other ends, and how many there are.
    fn edges(&self, node: Id, incoming: bool) -> Vec<(Id, Vec<Id>, usize)> {
        let pattern = if incoming {
            [None, None, Some(node)]
        } else {
            [Some(node), None, None]
        };
        let scan = self.graph.store().scan(&pattern);
        let mut groups: Vec<(Id, Vec<Id>, usize)> = Vec::new();
        let mut index: FxHashMap<Id, usize> = FxHashMap::default();
        for row in scan.rows.iter().take(MAX_EDGES) {
            let triple = scan.to_spo(row);
            let [s, p, o] = triple;
            if self.is_plumbing(triple) || self.labels.contains(&p) {
                continue;
            }
            let i = *index.entry(p).or_insert_with(|| {
                groups.push((p, Vec::new(), 0));
                groups.len() - 1
            });
            groups[i].1.push(if incoming { s } else { o });
        }
        for (p, others, total) in &mut groups {
            *total = others.len();
            if scan.rows.len() > MAX_EDGES {
                let pattern = if incoming {
                    [None, Some(*p), Some(node)]
                } else {
                    [Some(node), Some(*p), None]
                };
                *total = self.graph.store().estimate(&pattern).max(*total);
            }
        }
        groups
    }
}

/// How much the question speaks about each property, from [`FLOOR`] to 1: the mean of what the words
/// and, with vectors, the meanings say.
struct Relevance(FxHashMap<Id, f64>);

impl Relevance {
    fn new(corpus: &Corpus, question: &str, languages: &[String]) -> Result<Self, String> {
        let asked = tokenize(question);
        let properties: Vec<Id> = corpus.predicates.iter().copied().collect();
        let names: Vec<_> = properties
            .iter()
            .map(|&p| spaced(&corpus.name(p, languages)))
            .collect();
        let by_words = names.iter().map(|name| {
            let words = tokenize(name);
            let hits = words
                .iter()
                .filter(|w| asked.iter().any(|q| alike(w, q)))
                .count();
            hits as f64 / words.len().max(1) as f64
        });
        let mut scores: Vec<f64> = by_words.collect();
        if let Some((_, embedder)) = &corpus.vectors {
            let texts: Vec<&str> = std::iter::once(question)
                .chain(names.iter().map(String::as_str))
                .collect();
            let vectors = embedder.embed(&texts)?;
            let (question, names) = vectors
                .split_first()
                .ok_or("the embedder returned no vector")?;
            let alike: Vec<f64> = names
                .iter()
                .map(|v| f64::from(cosine(question, v)))
                .collect();
            // Any two texts are somewhat alike, so what counts is the lead over the middle one.
            let mut sorted = alike.clone();
            sorted.sort_by(f64::total_cmp);
            let (middle, best) = (sorted.get(sorted.len() / 2), sorted.last());
            if let (Some(&middle), Some(&best)) = (middle, best) {
                for (score, alike) in scores.iter_mut().zip(alike) {
                    let lead = (alike - middle).max(0.0) / (best - middle).max(f64::EPSILON);
                    *score = (*score + lead) / 2.0;
                }
            }
        }
        let scores = scores.into_iter().map(|s| FLOOR + (1.0 - FLOOR) * s);
        Ok(Relevance(properties.into_iter().zip(scores).collect()))
    }

    fn of(&self, property: Id) -> f64 {
        self.0.get(&property).copied().unwrap_or(FLOOR)
    }
}

/// `maintained` and `maintains` are alike: one is a form of the other.
fn alike(a: &str, b: &str) -> bool {
    let common = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let (short, long) = (
        a.chars().count().min(b.chars().count()),
        a.chars().count().max(b.chars().count()),
    );
    a == b || (common >= 4 && common + 1 >= short && long - common <= 3)
}

/// `reportsTo` becomes `reports to`.
pub(crate) fn spaced(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut last = ' ';
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_uppercase() && last.is_lowercase() {
            out.push(' ');
            // An abbreviation such as `URL` stays as it is.
            if chars.peek().is_some_and(|next| next.is_lowercase()) {
                out.extend(c.to_lowercase());
            } else {
                out.push(c);
            }
        } else {
            out.push(if c == '_' || c == '-' { ' ' } else { c });
        }
        last = c;
    }
    out
}

/// A number that can be sorted.
#[derive(Clone, Copy, PartialEq)]
struct Score(f64);
impl Eq for Score {}
impl PartialOrd for Score {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Score {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl Picked {
    pub(crate) fn triple(&self) -> [Id; 3] {
        let (a, p, b) = (self.anchor, self.predicate, self.other);
        if self.incoming {
            [b, p, a]
        } else {
            [a, p, b]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_of_a_word_are_alike() {
        for (a, b) in [
            ("maintained", "maintains"),
            ("depends", "depend"),
            ("lead", "leads"),
        ] {
            assert!(alike(a, b) && alike(b, a), "{a} {b}");
        }
        for (a, b) in [("port", "portfolio"), ("team", "tea"), ("on", "one")] {
            assert!(!alike(a, b) && !alike(b, a), "{a} {b}");
        }
    }

    #[test]
    fn names_of_properties_become_words() {
        assert_eq!(spaced("reportsTo"), "reports to");
        assert_eq!(spaced("start_date"), "start date");
        assert_eq!(spaced("homeURL"), "home URL");
        assert_eq!(spaced("HTTPServer"), "HTTPServer");
    }
}
