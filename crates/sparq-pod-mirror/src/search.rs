//! Search by words in the texts of the mirror.

use crate::view::Triple;
use crate::Mirror;
use oxrdf::vocab::xsd;
use oxrdf::{BlankNode, NamedNode, Term};
use sparq_text::{Collection, OtherWords, Ranked, WordCounts};
use std::collections::{BTreeMap, HashMap, HashSet};

/// All texts of one subject in one resource, which count as one document of the search.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Passage {
    pub resource: NamedNode,
    /// The text of a blank node belongs to the nearest IRI that leads to it, or to the resource
    /// if there is none.
    pub subject: NamedNode,
}

/// What [`Mirror::search`] found.
#[derive(Debug, Clone)]
pub struct Found {
    /// The best first. All of them could be read during the call.
    pub hits: Vec<Ranked<Passage>>,
    /// The storage of each pod that is not in the mirror, and why. With them, there could be
    /// other hits, and the scores could be different.
    pub missing: Vec<(String, String)>,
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
        self.find(words, limit, Collection::search)
    }

    /// The best `limit` passages that have at least one of `words`, otherwise like
    /// [`search`](Self::search).
    pub fn search_any(&mut self, words: &str, limit: usize) -> Found {
        self.find(words, limit, Collection::search_any)
    }

    fn find(&mut self, words: &str, limit: usize, rank: Rank) -> Found {
        if self.texts.is_none() {
            let mut texts = Collection::new();
            for (resource, _) in self.pods.iter().flat_map(|pod| pod.view.iter().flatten()) {
                add(&mut texts, resource, &self.triples_of(resource));
            }
            self.texts = Some(texts);
        }
        let hits = self.confirm_here(|mirror| {
            let texts = mirror.texts.as_ref().expect("the index is there now");
            let hits = rank(texts, &texts.count(words), limit).map_err(|e| e.to_string())?;
            let resources = hits.iter().map(|hit| hit.key.resource.clone()).collect();
            Ok((hits, resources))
        });
        Found {
            hits: hits.expect("the index has the resources of the graph and its own words"),
            missing: self.missing(),
        }
    }
}

pub(crate) fn add(
    texts: &mut Collection<Passage>,
    resource: &NamedNode,
    triples: &HashSet<Triple>,
) {
    for (passage, found) in passages(resource, triples) {
        texts.insert(passage, found);
    }
}

pub(crate) fn remove(
    texts: &mut Collection<Passage>,
    resource: &NamedNode,
    triples: &HashSet<Triple>,
) {
    for passage in passages(resource, triples).keys() {
        texts.remove(passage);
    }
}

/// The texts of a resource by their passage.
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
