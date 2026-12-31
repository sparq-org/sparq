//! Reasoning over a dataset: each graph gets the conclusions of its own triples.
//!
//! The [SPARQL 1.1 entailment regimes](https://www.w3.org/TR/sparql11-entailment/) define
//! entailment for one graph, the active one. So nothing follows from two graphs together, and
//! a conclusion stays in the graph that it follows from. [`reason_each_graph`] does that with
//! any reasoner that works on a dictionary and triples, [`materialize_dataset`] with a
//! [`Profile`]. [`graph_inconsistencies`] looks for contradictions in one graph.
//!
//! Often one graph holds the ontology and the others hold data. [`Schema`] names that graph:
//! its triples then also count as premises in every other graph. What follows from the
//! ontology alone stays in the ontology's graph and is not repeated.

use crate::{inconsistencies, materialize, Profile};
use oxrdf::Term;
use rustc_hash::FxHashSet;
use sparq_core::dict::{is_inline, Dict, Id};
use sparq_core::Graph;

/// Where the ontology of a dataset's graphs is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Schema<'a> {
    /// In each graph: a graph uses only its own triples.
    #[default]
    InEachGraph,
    /// In the default graph, for the named graphs too.
    DefaultGraph,
    /// In the graph of this name, for the default graph and the other named graphs too.
    NamedGraph(&'a Term),
}

/// What reasoning did to one graph of a dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphOutcome<R> {
    /// The graph's name, `None` for the default graph.
    pub graph: Option<Term>,
    /// The number of its triples before reasoning.
    pub before: usize,
    /// The number of its triples after reasoning.
    pub after: usize,
    /// What the reasoner returned. With a shared [`Schema`] the reasoner also sees the
    /// ontology, so a number of new triples in here can be greater than `after - before`.
    pub result: R,
}

/// Adds to each graph of `dataset` what follows from it by `profile`, in place. The `result`
/// of each graph lists its contradictions, as [`inconsistencies`] finds them, for
/// [`Profile::OwlRl`]. It is empty for the other profiles, which look for none.
///
/// Fails as [`reason_each_graph`] does.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_reason::dataset::{materialize_dataset, Schema};
/// use sparq_reason::Profile;
///
/// let mut dataset = Graph::load_dataset(
///     "PREFIX : <http://ex/> PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
///      :Cat rdfs:subClassOf :Animal .
///      :home { :tom a :Cat }",
///     "trig",
/// )?;
/// // The ontology is in the default graph, the data in a named graph.
/// let graphs = materialize_dataset(Profile::Rdfs, &mut dataset, Schema::DefaultGraph)?;
/// assert_eq!((graphs[0].before, graphs[0].after), (1, 1)); // the default graph
/// assert_eq!((graphs[1].before, graphs[1].after), (1, 2)); // :home now has `:tom a :Animal`
/// # Ok::<(), String>(())
/// ```
pub fn materialize_dataset(
    profile: Profile,
    dataset: &mut Graph,
    schema: Schema<'_>,
) -> Result<Vec<GraphOutcome<Vec<String>>>, String> {
    reason_each_graph(dataset, schema, |dict, triples| {
        materialize(profile, dict, triples);
        match profile {
            Profile::OwlRl => inconsistencies(dict, triples),
            _ => Vec::new(),
        }
    })
}

/// The contradictions in one graph of `dataset`, the default graph for `None`, as
/// [`inconsistencies`] finds them. With a shared [`Schema`] the triples of the ontology's graph
/// count too, so a contradiction between the graph and the ontology is found.
///
/// Only the triples that the graphs hold count. [`materialize_dataset`] adds what follows from
/// them, and also returns the contradictions of each graph.
///
/// `Err` when the graph or the schema's graph does not exist.
pub fn graph_inconsistencies(
    dataset: &Graph,
    graph: Option<&Term>,
    schema: Schema<'_>,
) -> Result<Vec<String>, String> {
    let checked = match graph {
        None => dataset,
        Some(name) => dataset
            .named_graph(name)
            .ok_or_else(|| format!("the dataset has no graph {name}"))?,
    };
    let ontology = match schema {
        Schema::InEachGraph => checked,
        Schema::DefaultGraph => dataset,
        Schema::NamedGraph(name) => dataset
            .named_graph(name)
            .ok_or_else(|| no_schema_graph(name))?,
    };
    let mut triples: Vec<_> = checked.iter_ids().collect();
    if std::ptr::eq(checked, ontology) {
        return Ok(inconsistencies(checked.dict(), &triples));
    }
    let mut dict = checked.dict().clone();
    let ids = dict.merge_remap(ontology.dict());
    triples.extend(ontology.iter_ids().map(|t| renumbered(&t, &ids)));
    triples.sort_unstable();
    triples.dedup();
    Ok(inconsistencies(&dict, &triples))
}

fn no_schema_graph(name: &Term) -> String {
    format!("the dataset has no graph {name} to take the schema from")
}

/// Runs `reason` on each graph of `dataset` by itself, in place, and returns what it returned:
/// for the default graph first, then for the named graphs in their order.
///
/// `reason` gets the graph's dictionary and its distinct triples, and adds to them, as
/// [`materialize`] does. With a shared [`Schema`] the ontology's triples are among them.
/// Afterwards the triples that `reason` also makes from the ontology alone are taken out
/// again, except those that the graph had before. The named graphs run in parallel.
///
/// `Err`, changing nothing, when the schema's graph does not exist, and when a graph of
/// `dataset` can't be replaced in memory: when it is a named graph of a store in a directory
/// (use a [`fork`](Graph::fork) of the store), or `dataset` refuses writes.
pub fn reason_each_graph<R: Send>(
    dataset: &mut Graph,
    schema: Schema<'_>,
    reason: impl Fn(&mut Dict, &mut Vec<[Id; 3]>) -> R + Sync,
) -> Result<Vec<GraphOutcome<R>>, String> {
    if let Schema::NamedGraph(name) = schema {
        if dataset.named_graph(name).is_none() {
            return Err(no_schema_graph(name));
        }
    }
    let named = dataset.take_named()?;
    let mut shared = None;

    // A named graph with the ontology goes first, because the others need its closure. It
    // stays in `named` until it is certain that the default graph can be replaced.
    let mut first = None;
    if let Schema::NamedGraph(name) = schema {
        if let Some(at) = named.iter().position(|(other, _)| other == name) {
            let (name, graph) = &named[at];
            let (mut dict, mut triples) = (graph.dict().clone(), graph.iter_ids().collect());
            let (result, ontology) = Ontology::close(&mut dict, &mut triples, &reason);
            shared = Some(ontology);
            first = Some((at, built(name.clone(), graph.len(), dict, triples, result)));
        }
    }

    let before = dataset.len();
    let default = dataset.rebuild_default(|dict, triples| {
        let result = if schema == Schema::DefaultGraph {
            let (result, ontology) = Ontology::close(dict, triples, &reason);
            shared = Some(ontology);
            result
        } else {
            close(dict, triples, shared.as_ref(), &reason)
        };
        drop_unused_terms(dict, triples);
        result
    });
    let result = match default {
        Ok(result) => result,
        Err(refused) => {
            dataset.extend_named(named)?;
            return Err(refused);
        }
    };
    let mut outcomes = vec![GraphOutcome {
        graph: None,
        before,
        after: dataset.len(),
        result,
    }];

    let one = |(name, graph): (Term, Graph)| {
        let before = graph.len();
        let mut triples = graph.iter_ids().collect();
        let mut dict = graph.into_dict();
        let result = close(&mut dict, &mut triples, shared.as_ref(), &reason);
        built(name, before, dict, triples, result)
    };
    let mut named = named;
    if let Some((at, _)) = &first {
        named.remove(*at);
    }
    #[cfg(feature = "parallel")]
    let mut closed: Vec<_> = {
        use rayon::prelude::*;
        named.into_par_iter().map(one).collect()
    };
    #[cfg(not(feature = "parallel"))]
    let mut closed: Vec<_> = named.into_iter().map(one).collect();
    if let Some((at, graph)) = first {
        closed.insert(at, graph);
    }
    let (graphs, named_outcomes): (Vec<_>, Vec<_>) = closed.into_iter().unzip();
    dataset.extend_named(graphs)?;
    outcomes.extend(named_outcomes);
    Ok(outcomes)
}

/// The ontology that all graphs share.
struct Ontology {
    dict: Dict,
    /// Its triples.
    asserted: Vec<[Id; 3]>,
    /// The triples that `reason` adds to them.
    entailed: Vec<[Id; 3]>,
}

impl Ontology {
    /// Runs `reason` on the graph that holds the ontology, and keeps a copy for the others.
    fn close<R>(
        dict: &mut Dict,
        triples: &mut Vec<[Id; 3]>,
        reason: impl Fn(&mut Dict, &mut Vec<[Id; 3]>) -> R,
    ) -> (R, Ontology) {
        let asserted = triples.clone();
        let result = reason(dict, triples);
        let known: FxHashSet<_> = asserted.iter().copied().collect();
        let entailed = triples
            .iter()
            .copied()
            .filter(|t| !known.contains(t))
            .collect();
        let ontology = Ontology {
            dict: dict.clone(),
            asserted,
            entailed,
        };
        (result, ontology)
    }
}

/// Runs `reason` on one graph, with the triples of `ontology` as further premises.
///
/// The premises are the ontology's own triples, not its closure: a rule with negation can
/// draw a conclusion from the ontology alone that the graph's triples prevent.
fn close<R>(
    dict: &mut Dict,
    triples: &mut Vec<[Id; 3]>,
    ontology: Option<&Ontology>,
    reason: impl Fn(&mut Dict, &mut Vec<[Id; 3]>) -> R,
) -> R {
    let Some(ontology) = ontology else {
        return reason(dict, triples);
    };
    let own: FxHashSet<_> = triples.iter().copied().collect();
    let ids = dict.merge_remap(&ontology.dict);
    let here = |t: &[Id; 3]| renumbered(t, &ids);
    triples.extend(
        ontology
            .asserted
            .iter()
            .map(here)
            .filter(|t| !own.contains(t)),
    );
    let result = reason(dict, triples);
    let from_ontology: FxHashSet<_> = ontology
        .asserted
        .iter()
        .chain(&ontology.entailed)
        .map(here)
        .filter(|t| !own.contains(t))
        .collect();
    triples.retain(|t| !from_ontology.contains(t));
    result
}

/// A triple of another dictionary, `ids` being what [`Dict::merge_remap`] returned for that one.
fn renumbered(triple: &[Id; 3], ids: &[Id]) -> [Id; 3] {
    triple.map(|id| {
        if is_inline(id) {
            id
        } else {
            ids[id as usize - 1]
        }
    })
}

/// Takes out of `dict` the terms that no triple uses, when they are a good part of it. A
/// reasoner interns its vocabulary and the ontology's terms in each graph, and a dataset can
/// have very many small graphs.
fn drop_unused_terms(dict: &mut Dict, triples: &mut [[Id; 3]]) {
    let mut used = vec![false; dict.len()];
    for &id in triples.iter().flatten().filter(|&&id| !is_inline(id)) {
        used[id as usize - 1] = true;
    }
    let unused = used.iter().filter(|&&used| !used).count();
    if unused * 8 <= dict.len() {
        return;
    }
    let (kept, ids) = std::mem::take(dict).rebuild_filtered(|id| used[id as usize - 1]);
    *dict = kept;
    for id in triples.iter_mut().flatten().filter(|id| !is_inline(**id)) {
        *id = ids[*id as usize - 1];
    }
}

/// The finished graph `name`, and what happened to it.
fn built<R>(
    name: Term,
    before: usize,
    mut dict: Dict,
    mut triples: Vec<[Id; 3]>,
    result: R,
) -> ((Term, Graph), GraphOutcome<R>) {
    drop_unused_terms(&mut dict, &mut triples);
    let graph = Graph::from_parts(dict, triples);
    let outcome = GraphOutcome {
        graph: Some(name.clone()),
        before,
        after: graph.len(),
        result,
    };
    ((name, graph), outcome)
}
