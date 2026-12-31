//! Random documents, written together with the triples that they stand for, and read by every
//! loader. The writers know the grammars of RDF 1.2 and use all of their forms, but nothing of the
//! parsers. So a form that a parser misreads, or refuses, shows here without a test of its own.
//!
//! A failure names the seed of the document. `SPARQ_RANDOM_SEED=<seed> SPARQ_RANDOM_DOCUMENTS=1`
//! repeats it, and a large number of documents looks further than the default does.
//! `SPARQ_RANDOM_LARGE_DOCUMENTS` is the number of those that are large enough to be read in parts.

#[cfg(feature = "rdfxml")]
mod rdfxml;
mod turtle;

use oxrdf::{BlankNode, GraphName, NamedOrBlankNode, Quad, Term};
use sparq_core::Graph;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

/// The base IRI of every document.
const BASE: &str = "http://example.org/dir/doc";

/// SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn percent(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Calls `test` with the seed and the random numbers of each document.
fn for_each_document(test: impl Fn(u64, Random)) {
    repeat("SPARQ_RANDOM_DOCUMENTS", 1_000, test);
}

/// The same for a few large documents.
fn for_each_large_document(test: impl Fn(u64, Random)) {
    repeat("SPARQ_RANDOM_LARGE_DOCUMENTS", 3, test);
}

fn repeat(name: &str, count: u64, test: impl Fn(u64, Random)) {
    let setting = |name, default| match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a number: {value}")),
        Err(_) => default,
    };
    let first: u64 = setting("SPARQ_RANDOM_SEED", 0);
    for seed in first..first + setting(name, count) {
        test(seed, Random(seed.wrapping_mul(0x5851_f42d_4c95_7f2d)));
    }
}

type Load = fn(&str) -> Result<Graph, String>;

/// Reads `document` with all `loaders` and compares the content, up to the names of blank nodes.
fn check(seed: u64, document: &str, quads: &[Quad], loaders: &[(&str, Load)]) {
    // A large document would hide the message.
    let shown = if document.len() < 10_000 {
        format!("{document}\n{document:?}")
    } else {
        String::new()
    };
    let expected = without_names(quads);
    for (loader, load) in loaders {
        let graph = load(document).unwrap_or_else(|e| {
            panic!("seed {seed}: {loader} refuses this document: {e}\n{shown}")
        });
        let quads = content(&graph);
        let actual = without_names(&quads);
        if !actual
            .iter()
            .map(|(hash, _)| hash)
            .eq(expected.iter().map(|(hash, _)| hash))
        {
            let only = |these: &[(u64, &Quad)], those: &[(u64, &Quad)]| {
                let known: HashSet<u64> = those.iter().map(|(hash, _)| *hash).collect();
                let new = these.iter().filter(|(hash, _)| !known.contains(hash));
                new.take(20)
                    .map(|(_, quad)| format!("  {quad}\n"))
                    .collect::<String>()
            };
            panic!(
                "seed {seed}: {loader} misreads this document:\n{shown}\n{} quads instead of {}, wrong:\n{}missing:\n{}",
                actual.len(),
                expected.len(),
                only(&actual, &expected),
                only(&expected, &actual),
            );
        }
    }
}

fn content(graph: &Graph) -> Vec<Quad> {
    let mut quads = Vec::new();
    let mut add = |graph: &Graph, name: GraphName| {
        for ids in graph.iter_ids() {
            let [s, p, o] = ids.map(|id| graph.dict().term(id));
            let (Ok(s), Term::NamedNode(p)) = (NamedOrBlankNode::try_from(s), p) else {
                panic!("a literal or a triple term as a subject, or a predicate that is no IRI");
            };
            quads.push(Quad::new(s, p, o, name.clone()));
        }
    };
    add(graph, GraphName::DefaultGraph);
    graph.for_named_graphs_with_prefix("", |name, graph| {
        add(
            graph,
            NamedOrBlankNode::try_from(name.clone()).unwrap().into(),
        );
    });
    quads
}

/// The quads in the order of a hash that knows a blank node only by the quads around it, up to three
/// steps away.
fn without_names(quads: &[Quad]) -> Vec<(u64, &Quad)> {
    let quads: HashSet<&Quad> = quads.iter().collect();
    let mut names = HashMap::<&BlankNode, u64>::new();
    for _ in 0..3 {
        let mut next = HashMap::<&BlankNode, u64>::new();
        for quad in &quads {
            for node in blank_nodes(quad) {
                let hash = hash(quad, &|other| {
                    if other == node {
                        1
                    } else {
                        names.get(other).copied().unwrap_or(0)
                    }
                });
                let name = next.entry(node).or_default();
                *name = name.wrapping_add(hash);
            }
        }
        names = next;
    }
    let mut quads: Vec<_> = quads
        .into_iter()
        .map(|quad| (hash(quad, &|node| names[node]), quad))
        .collect();
    quads.sort_unstable_by_key(|(hash, _)| *hash);
    quads
}

fn blank_nodes(quad: &Quad) -> HashSet<&BlankNode> {
    let mut nodes = HashSet::new();
    if let GraphName::BlankNode(node) = &quad.graph_name {
        nodes.insert(node);
    }
    let (mut subject, mut object) = (&quad.subject, &quad.object);
    loop {
        if let NamedOrBlankNode::BlankNode(node) = subject {
            nodes.insert(node);
        }
        match object {
            Term::Triple(triple) => (subject, object) = (&triple.subject, &triple.object),
            Term::BlankNode(node) => {
                nodes.insert(node);
                return nodes;
            }
            _ => return nodes,
        }
    }
}

/// The hash of a quad with these names for its blank nodes.
fn hash(quad: &Quad, name: &impl Fn(&BlankNode) -> u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    match &quad.graph_name {
        GraphName::BlankNode(node) => name(node).hash(&mut hasher),
        graph => graph.hash(&mut hasher),
    }
    let (mut subject, mut predicate, mut object) = (&quad.subject, &quad.predicate, &quad.object);
    loop {
        match subject {
            NamedOrBlankNode::BlankNode(node) => name(node).hash(&mut hasher),
            subject => subject.hash(&mut hasher),
        }
        predicate.hash(&mut hasher);
        match object {
            Term::Triple(triple) => {
                "<<(".hash(&mut hasher);
                (subject, predicate, object) = (&triple.subject, &triple.predicate, &triple.object);
            }
            Term::BlankNode(node) => {
                name(node).hash(&mut hasher);
                return hasher.finish();
            }
            object => {
                object.hash(&mut hasher);
                return hasher.finish();
            }
        }
    }
}
