//! Search in the texts of the mirror, by words or by meaning.

use crate::view::Triple;
use crate::Mirror;
use oxrdf::vocab::xsd;
use oxrdf::{BlankNode, NamedNode, Term};
use sparq_text::{Collection, OtherWords, Ranked, WordCounts};
use sparq_vectors::{
    Embedder, EmbeddingMetric, EmbeddingProvenance, Normalization, QueryVector, VectorCollection,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// All texts of one subject in one resource, which count as one document of the search.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Passage {
    pub resource: NamedNode,
    /// The text of a blank node belongs to the nearest IRI that leads to it, or to the resource
    /// if there is none.
    pub subject: NamedNode,
}

/// What [`Mirror::search`] or [`Mirror::nearest`] found.
#[derive(Debug, Clone)]
pub struct Found {
    /// Each passage with its score, the best first. All of them could be read during the call.
    pub hits: Vec<(Passage, f32)>,
    /// The storage of each pod that is not in the mirror, and why. With them, there could be
    /// other hits, and the scores of a search by words could be different.
    pub missing: Vec<(String, String)>,
}

/// How many texts an [`Embedder`] gets in one call.
const BATCH: usize = 256;

/// The indexes, each from its first use on.
#[derive(Default)]
pub(crate) struct Indexes {
    words: Option<Collection<Passage>>,
    vectors: Option<Vectors>,
}

struct Vectors {
    embedder: Box<dyn Embedder + Send + Sync>,
    known: VectorCollection<Passage>,
    /// The passages without a vector, by their text.
    waiting: BTreeMap<String, BTreeSet<Passage>>,
}

/// How a collection ranks its documents.
type Rank =
    fn(&Collection<Passage>, &WordCounts, usize) -> Result<Vec<Ranked<Passage>>, OtherWords>;

impl Mirror {
    /// The best `limit` passages that have all of `words`. A `*` behind a word stands for any
    /// end. The scores are those of one index over everything that the reader may read, so they
    /// say nothing about data that the reader can't see.
    ///
    /// Before this returns, it asks the pods again for the resources of the hits, as
    /// [`query`](Self::query) does. The words stay here. The first search builds an index, which
    /// follows all changes from then on.
    pub fn search(&mut self, words: &str, limit: usize) -> Found {
        self.ranked(words, limit, Collection::search)
    }

    /// The best `limit` passages that have at least one of `words`, otherwise like
    /// [`search`](Self::search).
    pub fn search_any(&mut self, words: &str, limit: usize) -> Found {
        self.ranked(words, limit, Collection::search_any)
    }

    fn ranked(&mut self, words: &str, limit: usize, rank: Rank) -> Found {
        if self.indexes.words.is_none() {
            let empty = Indexes {
                words: Some(Collection::new()),
                vectors: None,
            };
            self.indexes.words = self.fill(empty).words;
        }
        let hits = self.confirm_here(|mirror| {
            let index = mirror.indexes.words.as_ref().expect(BUILT);
            let hits = rank(index, &index.count(words), limit).map_err(|e| e.to_string())?;
            let hits: Vec<_> = hits.into_iter().map(|hit| (hit.key, hit.score)).collect();
            Ok((hits.clone(), resources(&hits)))
        });
        Found {
            hits: hits.expect("the index has the resources of the graph and its own words"),
            missing: self.missing(),
        }
    }

    /// Sets what turns texts into vectors for [`nearest`](Self::nearest). It gets every text of
    /// the mirror, so a service behind it learns them all. It has to accept long texts, for
    /// example by cutting them off.
    pub fn with_embedder(mut self, embedder: impl Embedder + Send + Sync + 'static) -> Mirror {
        let known = VectorCollection::new(pipeline(), embedder.dim());
        let empty = Indexes {
            words: None,
            vectors: Some(Vectors {
                embedder: Box::new(embedder),
                known: known.expect("the metric is the cosine"),
                waiting: BTreeMap::new(),
            }),
        };
        self.indexes.vectors = self.fill(empty).vectors;
        self
    }

    /// The best `limit` passages by the cosine between their vector and that of `question`,
    /// otherwise like [`search`](Self::search).
    ///
    /// The first call embeds all texts, and later ones what changed. It is an error if the
    /// embedder fails, or if there is none.
    pub fn nearest(&mut self, question: &str, limit: usize) -> Result<Found, String> {
        let vectors = self.indexes.vectors.as_ref();
        let vectors = vectors.ok_or("the mirror has no embedder")?;
        let query = QueryVector {
            provenance: pipeline(),
            vector: vectors.embed(&[question])?.remove(0),
        };
        let hits = self.confirm_here(|mirror| {
            let vectors = mirror.indexes.vectors.as_mut().expect(BUILT);
            vectors.embed_waiting()?;
            let hits = vectors.known.nearest(&query, limit)?.hits;
            Ok((hits.clone(), resources(&hits)))
        })?;
        Ok(Found {
            hits,
            missing: self.missing(),
        })
    }

    /// `empty` with the texts of all resources.
    fn fill(&self, mut empty: Indexes) -> Indexes {
        for (resource, _) in self.pods.iter().flat_map(|pod| pod.view.iter().flatten()) {
            empty.change(resource, &HashSet::new(), Some(&self.triples_of(resource)));
        }
        empty
    }
}

const BUILT: &str = "the index is there now";

/// All vectors of a mirror come from its one embedder.
fn pipeline() -> EmbeddingProvenance {
    EmbeddingProvenance::new("", EmbeddingMetric::Cosine, Normalization::None)
}

fn resources(hits: &[(Passage, f32)]) -> BTreeSet<NamedNode> {
    hits.iter().map(|(p, _)| p.resource.clone()).collect()
}

impl Indexes {
    /// Follows a change of the triples of a resource.
    pub(crate) fn change(
        &mut self,
        resource: &NamedNode,
        old: &HashSet<Triple>,
        new: Option<&HashSet<Triple>>,
    ) {
        if self.words.is_none() && self.vectors.is_none() {
            return;
        }
        let old = passages(resource, old);
        let new = new.map(|new| passages(resource, new)).unwrap_or_default();
        for (passage, texts) in old.iter().filter(|(p, texts)| new.get(p) != Some(texts)) {
            if let Some(words) = &mut self.words {
                words.remove(passage);
            }
            if let Some(vectors) = &mut self.vectors {
                vectors.remove(passage, &texts.join("\n"));
            }
        }
        for (passage, texts) in new.iter().filter(|(p, texts)| old.get(p) != Some(texts)) {
            if let Some(vectors) = &mut self.vectors {
                let waiting = vectors.waiting.entry(texts.join("\n")).or_default();
                waiting.insert(passage.clone());
            }
            if let Some(words) = &mut self.words {
                words.insert(passage.clone(), texts);
            }
        }
    }
}

impl Vectors {
    fn remove(&mut self, passage: &Passage, text: &str) {
        self.known.remove(passage);
        if let Some(waiting) = self.waiting.get_mut(text) {
            waiting.remove(passage);
            if waiting.is_empty() {
                self.waiting.remove(text);
            }
        }
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let vectors = self.embedder.embed(texts)?;
        let dim = self.embedder.dim();
        if vectors.len() != texts.len() || vectors.iter().any(|v| v.len() != dim) {
            return Err(format!(
                "the embedder didn't give {dim} numbers for each text"
            ));
        }
        Ok(vectors)
    }

    fn embed_waiting(&mut self) -> Result<(), String> {
        while !self.waiting.is_empty() {
            let texts: Vec<_> = self.waiting.keys().take(BATCH).cloned().collect();
            let vectors = self.embed(&texts.iter().map(String::as_str).collect::<Vec<_>>())?;
            for (text, vector) in texts.iter().zip(vectors) {
                for passage in self.waiting.remove(text).into_iter().flatten() {
                    // An error means that the vector has no direction. Then the embedder finds
                    // no meaning in the text, and no question can lead to it.
                    let _ = self.known.insert(passage, vector.clone());
                }
            }
        }
        Ok(())
    }
}

/// The texts of a resource by their passage, in alphabetical order.
fn passages<'a>(
    resource: &NamedNode,
    triples: &'a HashSet<Triple>,
) -> BTreeMap<Passage, Vec<&'a str>> {
    let owners = owners(triples);
    let mut found: BTreeMap<Passage, Vec<&str>> = BTreeMap::new();
    for [subject, _, object] in triples {
        let mut texts = Vec::new();
        text(object, &mut texts);
        if texts.is_empty() {
            continue;
        }
        let subject = match subject {
            Term::NamedNode(name) => name,
            Term::BlankNode(b) => owners.get(b).copied().unwrap_or(resource),
            _ => resource,
        };
        let passage = Passage {
            resource: resource.clone(),
            subject: subject.clone(),
        };
        found.entry(passage).or_default().extend(texts);
    }
    found.values_mut().for_each(|texts| texts.sort_unstable());
    found
}

/// The strings in an object, also those inside a triple term.
fn text<'a>(term: &'a Term, found: &mut Vec<&'a str>) {
    match term {
        Term::Literal(l) if l.language().is_some() || l.datatype() == xsd::STRING => {
            found.push(l.value());
        }
        Term::Triple(t) => text(&t.object, found),
        _ => {}
    }
}

/// The nearest IRI that leads to each blank node. The smaller one, if two are equally near.
fn owners(triples: &HashSet<Triple>) -> HashMap<&BlankNode, &NamedNode> {
    let mut inside: HashMap<&BlankNode, Vec<&BlankNode>> = HashMap::new();
    let mut next = Vec::new();
    for [subject, _, object] in triples {
        match (subject, object) {
            (Term::NamedNode(name), Term::BlankNode(b)) => next.push((b, name)),
            (Term::BlankNode(outer), Term::BlankNode(b)) => {
                inside.entry(outer).or_default().push(b);
            }
            _ => {}
        }
    }
    let mut owners = HashMap::new();
    while !next.is_empty() {
        // The blank nodes that are one step farther away.
        let mut level: HashMap<&BlankNode, &NamedNode> = HashMap::new();
        for (b, name) in next {
            if !owners.contains_key(b) {
                let owner = level.entry(b).or_insert(name);
                *owner = name.min(owner);
            }
        }
        next = Vec::new();
        for (b, name) in &level {
            next.extend(inside.get(b).into_iter().flatten().map(|b| (*b, *name)));
        }
        owners.extend(level);
    }
    owners
}
