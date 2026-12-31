//! A dataset that is ready for questions: one graph with all statements and what follows from
//! them, and for each statement the documents that state it.

use crate::justify::Axioms;
use oxrdf::{NamedNode, Term};
use rustc_hash::FxHashSet;
use sparq_core::dict::{is_inline, Dict, Id, TermParts};
use sparq_core::Graph;
use sparq_reason::{materialize, Profile};
use sparq_text::TextIndex;
use sparq_vectors::{label_predicates, Embedder, VectorStore};
use std::sync::Arc;

pub(crate) const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";

/// Which conclusions join the statements of the dataset.
#[derive(Clone, Default)]
pub enum Closure {
    /// Only what the dataset states.
    #[default]
    None,
    /// The RDFS rules: types and properties along `rdfs:subClassOf`, `rdfs:subPropertyOf`,
    /// `rdfs:domain` and `rdfs:range`.
    Rdfs,
    /// The OWL 2 RL rules, which add inverse, symmetric and transitive properties, property
    /// chains and more.
    OwlRl,
    /// Rules of your own, such as compiled N3 rules. They must be monotone: with more statements,
    /// they may only conclude more. Otherwise the sources of a conclusion can be wrong.
    Rules(Arc<Rules>),
}

/// Adds to the triples what follows from them. See [`Closure::Rules`].
pub type Rules = dyn Fn(&mut Dict, &mut Vec<[Id; 3]>) -> Result<(), String> + Send + Sync;

impl Closure {
    pub(crate) fn apply(&self, dict: &mut Dict, triples: &mut Vec<[Id; 3]>) -> Result<(), String> {
        match self {
            Closure::None => {}
            Closure::Rdfs => {
                materialize(Profile::Rdfs, dict, triples);
            }
            Closure::OwlRl => {
                materialize(Profile::OwlRl, dict, triples);
            }
            Closure::Rules(rules) => rules(dict, triples)?,
        }
        Ok(())
    }
}

/// The source number of a statement in the default graph, which has no name.
const NO_SOURCE: u32 = u32::MAX;

/// A dataset that is ready for questions.
pub struct Corpus {
    pub(crate) graph: Graph,
    pub(crate) sources: Vec<Term>,
    /// Each statement with each graph that holds it, sorted.
    asserted: Vec<([Id; 3], u32)>,
    pub(crate) closure: Closure,
    pub(crate) axioms: Axioms,
    pub(crate) text: TextIndex,
    pub(crate) vectors: Option<(VectorStore, Box<dyn Embedder + Send + Sync>)>,
    pub(crate) labels: Vec<Id>,
    pub(crate) rdf_type: Option<Id>,
    pub(crate) same_as: Option<Id>,
    comment: Option<Id>,
    /// `rdf:first` and `rdf:rest`.
    list: [Option<Id>; 2],
    pub(crate) predicates: FxHashSet<Id>,
}

impl Corpus {
    /// Joins all graphs of `dataset`. The name of a named graph is the source of its statements;
    /// statements of the default graph have no source. A blank node label stands for the same node
    /// in all graphs, as in one TriG file.
    pub fn new(dataset: &Graph, closure: Closure) -> Result<Corpus, String> {
        let mut dict = Dict::new();
        let mut asserted: Vec<([Id; 3], u32)> = Vec::new();
        let mut add = |graph: &Graph, source: u32| {
            for [s, p, o] in graph.iter_ids() {
                let triple = [s, p, o].map(|id| dict.intern(&graph.dict().term(id)));
                asserted.push((triple, source));
            }
        };
        add(dataset, NO_SOURCE);
        dataset.open_all_named().map_err(|e| e.to_string())?;
        let mut sources = Vec::new();
        for (name, _) in dataset.named() {
            let number = u32::try_from(sources.len()).map_err(|e| e.to_string())?;
            add(
                dataset
                    .named_graph(name)
                    .ok_or("a named graph is missing")?,
                number,
            );
            sources.push(name.clone());
        }
        asserted.sort_unstable();
        asserted.dedup();
        let mut base: Vec<[Id; 3]> = asserted.iter().map(|&(t, _)| t).collect();
        base.dedup();

        let mut triples = base;
        closure.apply(&mut dict, &mut triples)?;
        let predicates: FxHashSet<Id> = triples.iter().map(|t| t[1]).collect();
        let graph = Graph::from_parts(dict, triples);
        let id = |iri: &str| graph.id_of(&Term::NamedNode(NamedNode::new_unchecked(iri)));
        let mut corpus = Corpus {
            text: TextIndex::build(&graph),
            labels: label_predicates()
                .iter()
                .filter_map(|p| id(p.as_str()))
                .collect(),
            rdf_type: id(&format!("{RDF}type")),
            vectors: None,
            predicates,
            same_as: id(&format!("{OWL}sameAs")),
            comment: id(&format!("{RDFS}comment")),
            list: ["first", "rest"].map(|p| id(&format!("{RDF}{p}"))),
            axioms: Axioms::default(),
            closure,
            asserted,
            sources,
            graph,
        };
        if !matches!(corpus.closure, Closure::None) {
            corpus.axioms = Axioms::new(&corpus);
        }
        Ok(corpus)
    }

    /// Adds a search by meaning. `store` holds a vector for each entity, keyed by the ids of
    /// [`graph`](Self::graph): fill it with [`sparq_vectors::embed_entities`]. `embedder` turns the
    /// question into a vector and has to be the model that made the store.
    pub fn with_vectors(
        mut self,
        store: VectorStore,
        embedder: impl Embedder + Send + Sync + 'static,
    ) -> Result<Corpus, String> {
        if store.dim() != embedder.dim() {
            return Err(format!(
                "the store has vectors of length {}, the embedder makes {}",
                store.dim(),
                embedder.dim()
            ));
        }
        self.vectors = Some((store, Box::new(embedder)));
        Ok(self)
    }

    /// All statements, and what follows from them.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The names of the documents, in the order of the dataset.
    pub fn sources(&self) -> &[Term] {
        &self.sources
    }

    /// The numbers of the documents that state `triple`, or `None` if no document does. A
    /// statement that only the default graph holds gives an empty list.
    pub(crate) fn stated_in(&self, triple: [Id; 3]) -> Option<Vec<u32>> {
        let start = self.asserted.partition_point(|&(t, _)| t < triple);
        let found: Vec<u32> = self.asserted[start..]
            .iter()
            .take_while(|&&(t, _)| t == triple)
            .map(|&(_, s)| s)
            .collect();
        let named = found.iter().copied().filter(|&s| s != NO_SOURCE).collect();
        (!found.is_empty()).then_some(named)
    }

    /// Each statement of the dataset once.
    pub(crate) fn stated(&self) -> impl Iterator<Item = [Id; 3]> + '_ {
        self.asserted
            .chunk_by(|a, b| a.0 == b.0)
            .map(|same| same[0].0)
    }

    /// Is this a class or property that an axiom speaks about?
    pub(crate) fn is_term(&self, id: Id) -> bool {
        self.axioms.has(id)
    }

    /// Is this `rdfs:label` or another property for people to read?
    pub(crate) fn is_text(&self, property: Id) -> bool {
        self.labels.contains(&property) || Some(property) == self.comment
    }

    /// Is this property `rdf:first` or `rdf:rest`?
    pub(crate) fn is_list_part(&self, property: Id) -> bool {
        self.list.contains(&Some(property))
    }

    /// The statements that make up the list at `head`. Empty if there is none.
    pub(crate) fn list_at(&self, head: Id) -> Vec<[Id; 3]> {
        let (mut parts, mut seen, mut cells) = (Vec::new(), FxHashSet::default(), vec![head]);
        while let Some(cell) = cells.pop() {
            if !seen.insert(cell) {
                continue;
            }
            for property in self.list.into_iter().flatten() {
                let scan = self.graph.store().scan(&[Some(cell), Some(property), None]);
                for row in scan.rows.iter() {
                    let part = scan.to_spo(row);
                    if self.stated_in(part).is_some() {
                        parts.push(part);
                        if Some(property) == self.list[1] {
                            cells.push(part[2]);
                        }
                    }
                }
            }
        }
        parts
    }

    /// Is this an IRI or a blank node?
    pub(crate) fn is_entity(&self, id: Id) -> bool {
        !is_inline(id)
            && matches!(
                self.graph.dict().term_parts(id),
                TermParts::Iri { .. } | TermParts::Blank(_)
            )
    }

    /// Statements that say nothing about the world of the question: the axioms that the rules add,
    /// and types such as `owl:Class`.
    pub(crate) fn is_plumbing(&self, [s, p, o]: [Id; 3]) -> bool {
        if Some(p) == self.rdf_type {
            return self.is_vocabulary(o);
        }
        (self.is_vocabulary(p) || s == o || self.is_vocabulary(s))
            && self.stated_in([s, p, o]).is_none()
    }

    pub(crate) fn is_vocabulary(&self, id: Id) -> bool {
        if is_inline(id) {
            return false;
        }
        match self.graph.dict().term(id) {
            Term::NamedNode(n) => [RDF, RDFS, OWL].iter().any(|ns| n.as_str().starts_with(ns)),
            _ => false,
        }
    }

    /// What to call `id`: its label in the best language, the value of a literal, or the last part
    /// of the IRI. The order of the label properties only decides between labels in one language.
    pub(crate) fn name(&self, id: Id, languages: &[String]) -> String {
        let term = self.graph.dict().term(id);
        if let Term::Literal(l) = &term {
            return one_line(l.value());
        }
        let rank = |lang: Option<&str>| {
            let lang = lang.unwrap_or("");
            languages.iter().position(|want| {
                lang.eq_ignore_ascii_case(want)
                    || (!want.is_empty()
                        && lang.len() > want.len()
                        && lang.as_bytes()[want.len()] == b'-'
                        && lang
                            .get(..want.len())
                            .is_some_and(|l| l.eq_ignore_ascii_case(want)))
            })
        };
        let labels = self.labels.iter().enumerate().flat_map(|(place, &p)| {
            let scan = self.graph.store().scan(&[Some(id), Some(p), None]);
            let values = scan.rows.iter().map(|row| scan.to_spo(row)[2]);
            let labels = values.filter_map(|o| match self.graph.dict().term(o) {
                Term::Literal(l) => {
                    let rank = rank(l.language()).unwrap_or(usize::MAX);
                    Some((rank, place, l.value().to_owned()))
                }
                _ => None,
            });
            labels.collect::<Vec<_>>()
        });
        if let Some((_, _, label)) = labels.min() {
            return one_line(&label);
        }
        match &term {
            Term::NamedNode(n) => local_name(n.as_str()).to_owned(),
            other => other.to_string(),
        }
    }
}

/// A line break inside a value would look like the start of a new fact.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn local_name(iri: &str) -> &str {
    let trimmed = iri.trim_end_matches(['/', '#']);
    match trimmed.rfind(['/', '#']) {
        Some(i) if i + 1 < trimmed.len() => &trimmed[i + 1..],
        _ => iri,
    }
}
