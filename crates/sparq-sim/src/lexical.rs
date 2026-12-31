//! The local names of a graph's IRIs, found by the character trigrams that they share.
//!
//! The similarity of two names is the Jaccard index of their sets of character trigrams. A
//! character counts once, however many bytes it has. When one of the two names is shorter than
//! three characters, it has no trigram, and the similarity is the length of the common prefix
//! divided by the length of the longer name.

use rustc_hash::FxHashMap;
use sparq_core::dict::{Id, TermParts};
use sparq_core::Graph;

/// Every IRI of a dictionary, with a list of the names that hold each trigram.
pub(crate) struct LexicalIndex {
    /// In the order of their ids.
    names: Vec<Name>,
    /// The names of one or two characters, as places in `names`.
    short: Vec<u32>,
    /// Each trigram's part of `holders`.
    trigrams: FxHashMap<[char; 3], std::ops::Range<usize>>,
    /// The names that hold a trigram, as places in `names`, one part after the other.
    holders: Vec<u32>,
}

struct Name {
    id: Id,
    /// How many different trigrams the name has.
    trigrams: u32,
}

impl LexicalIndex {
    /// Reads the names twice: first to count the holders of each trigram, then to list them.
    pub(crate) fn new(graph: &Graph) -> LexicalIndex {
        let mut names = Vec::new();
        let mut short = Vec::new();
        let mut counts: FxHashMap<[char; 3], usize> = FxHashMap::default();
        let mut found = Vec::new();
        for (id, parts) in graph.dict().iter() {
            let Some(name) = iri_name(&parts) else {
                continue;
            };
            trigrams_of(name, &mut found);
            if found.is_empty() {
                short.push(names.len() as u32);
            }
            for &trigram in &found {
                *counts.entry(trigram).or_default() += 1;
            }
            names.push(Name {
                id,
                trigrams: found.len() as u32,
            });
        }

        let mut end = 0;
        let mut trigrams: FxHashMap<_, _> = counts
            .into_iter()
            .map(|(trigram, count)| {
                let start = end;
                end += count;
                // Grows to `start..end` while the holders are listed.
                (trigram, start..start)
            })
            .collect();
        let mut holders = vec![0; end];
        for (place, name) in names.iter().enumerate() {
            if name.trigrams == 0 {
                continue;
            }
            let parts = graph.dict().term_parts(name.id);
            trigrams_of(name_of(&parts).unwrap_or_default(), &mut found);
            for trigram in &found {
                if let Some(range) = trigrams.get_mut(trigram) {
                    holders[range.end] = place as u32;
                    range.end += 1;
                }
            }
        }
        LexicalIndex {
            names,
            short,
            trigrams,
            holders,
        }
    }

    /// The IRIs whose name has a similarity above 0 to `name`, and that similarity.
    pub(crate) fn similar_to(&self, graph: &Graph, name: &str) -> Vec<(Id, f64)> {
        let mut found = Vec::new();
        trigrams_of(name, &mut found);
        let by_prefix = |entry: &Name| {
            let parts = graph.dict().term_parts(entry.id);
            let score = prefix_ratio(name, name_of(&parts)?);
            (score > 0.0).then_some((entry.id, score))
        };
        if found.is_empty() {
            return self.names.iter().filter_map(by_prefix).collect();
        }
        let mut shared = vec![0u32; self.names.len()];
        for trigram in &found {
            if let Some(range) = self.trigrams.get(trigram) {
                for &place in &self.holders[range.clone()] {
                    shared[place as usize] += 1;
                }
            }
        }
        let short = self.short.iter().map(|&place| &self.names[place as usize]);
        self.names
            .iter()
            .zip(&shared)
            .filter(|&(_, &shared)| shared > 0)
            .map(|(entry, &shared)| {
                let all = found.len() as u32 + entry.trigrams - shared;
                (entry.id, f64::from(shared) / f64::from(all))
            })
            .chain(short.filter_map(by_prefix))
            .collect()
    }
}

/// The name that an IRI is compared by: what follows its namespace, or all of it.
fn iri_name<'a>(parts: &TermParts<'a>) -> Option<&'a str> {
    match *parts {
        TermParts::Iri { prefix, suffix } => {
            let name = if suffix.is_empty() { prefix } else { suffix };
            (!name.is_empty()).then_some(name)
        }
        _ => None,
    }
}

/// The name of an IRI, or the text of a literal. Blank nodes, triple terms and empty texts have
/// none.
pub(crate) fn name_of<'a>(parts: &TermParts<'a>) -> Option<&'a str> {
    match *parts {
        TermParts::Lit { value, .. } if !value.is_empty() => Some(value),
        _ => iri_name(parts),
    }
}

/// Replaces `out` with the different trigrams of `name`: none for one or two characters.
fn trigrams_of(name: &str, out: &mut Vec<[char; 3]>) {
    out.clear();
    let (second, third) = (name.chars().skip(1), name.chars().skip(2));
    out.extend(
        name.chars()
            .zip(second)
            .zip(third)
            .map(|((a, b), c)| [a, b, c]),
    );
    out.sort_unstable();
    out.dedup();
}

fn prefix_ratio(a: &str, b: &str) -> f64 {
    let common = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    common as f64 / a.chars().count().max(b.chars().count()) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    /// The definition at the top of this file.
    fn similarity(a: &str, b: &str) -> f64 {
        let [a, b]: [Vec<char>; 2] = [a, b].map(|name| name.chars().collect());
        if a.len().min(b.len()) < 3 {
            let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
            return common as f64 / a.len().max(b.len()) as f64;
        }
        let [a, b]: [BTreeSet<&[char]>; 2] = [&a, &b].map(|name| name.windows(3).collect());
        a.intersection(&b).count() as f64 / a.union(&b).count() as f64
    }

    /// What `similar_to` finds in a graph of these names, as names and scores.
    fn similar(names: &[&str], to: &str) -> Vec<(String, f64)> {
        let triples: String = names
            .iter()
            .enumerate()
            // Two namespaces, so a name can belong to several IRIs.
            .map(|(i, name)| format!("<http://e{}.org/{name}> <http://p.org/> \"\" .\n", i % 2))
            .collect();
        let graph = Graph::load_str(&triples, "ntriples").unwrap();
        let mut found: Vec<(String, f64)> = LexicalIndex::new(&graph)
            .similar_to(&graph, to)
            .into_iter()
            .map(|(id, score)| (graph.dict().term(id).to_string(), score))
            .filter(|(iri, _)| iri != "<http://p.org/>")
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    #[test]
    fn a_character_of_several_bytes_counts_once() {
        // Of {hél, éll, llo, hal, all} the two names share llo.
        assert_eq!(
            similar(&["hallo"], "héllo"),
            [("<http://e0.org/hallo>".to_owned(), 0.2)]
        );
        // Two characters have no trigram: one of two is the common prefix.
        assert_eq!(
            similar(&["日中"], "日本"),
            [("<http://e0.org/日中>".to_owned(), 0.5)]
        );
    }

    proptest! {
        #[test]
        fn finds_every_name_with_its_similarity(
            names in prop::collection::vec("[abé日]{1,7}", 0..12),
            to in "[abé日]{1,7}",
        ) {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let mut expected: Vec<(String, f64)> = names
                .iter()
                .enumerate()
                .map(|(i, name)| (format!("<http://e{}.org/{name}>", i % 2), similarity(&to, name)))
                .filter(|&(_, score)| score > 0.0)
                .collect();
            expected.sort_by(|a, b| a.0.cmp(&b.0));
            expected.dedup();
            prop_assert_eq!(similar(&names, &to), expected);
        }
    }
}
