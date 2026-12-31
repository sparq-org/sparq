//! What a reasoner makes of a document: of its one graph, or of each graph of a dataset by
//! itself.

use crate::input;
use oxrdf::{NamedNode, Term};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason::dataset::{reason_each_graph, GraphOutcome, Schema};
use std::time::Instant;

/// `--schema-graph <default|iri>`: the graph whose triples count as premises in all others.
#[derive(Default)]
pub(crate) enum SchemaGraph {
    /// No flag: each graph has only its own triples.
    #[default]
    None,
    Default,
    Named(Term),
}

impl SchemaGraph {
    pub(crate) const FLAG: &str = "--schema-graph";

    /// Takes the flag and its value out of `args`. Exits 2 when the value is not a graph.
    pub(crate) fn take(args: &mut Vec<String>) -> SchemaGraph {
        let mut graph = SchemaGraph::None;
        while let Some(at) = args.iter().position(|arg| arg == Self::FLAG) {
            let value = args.drain(at..args.len().min(at + 2)).nth(1);
            graph = value.as_deref().and_then(Self::parse).unwrap_or_else(|| {
                eprintln!("{} needs `default` or the IRI of a named graph", Self::FLAG);
                std::process::exit(2);
            });
        }
        graph
    }

    fn parse(value: &str) -> Option<SchemaGraph> {
        if value == "default" {
            return Some(SchemaGraph::Default);
        }
        let iri = value.strip_prefix('<').and_then(|v| v.strip_suffix('>'));
        let name = NamedNode::new(iri.unwrap_or(value)).ok()?;
        Some(SchemaGraph::Named(name.into()))
    }

    /// Exits 2 when the flag was given with something that has no use for it.
    pub(crate) fn refuse_for(&self, profile: &str) {
        if !matches!(self, SchemaGraph::None) {
            eprintln!("{} has no effect with {profile}", Self::FLAG);
            std::process::exit(2);
        }
    }

    fn as_schema(&self) -> Schema<'_> {
        match self {
            SchemaGraph::None => Schema::InEachGraph,
            SchemaGraph::Default => Schema::DefaultGraph,
            SchemaGraph::Named(name) => Schema::NamedGraph(name),
        }
    }
}

/// The triples of a document and what follows from them. There is one per run, so its size
/// does not matter.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Closure {
    /// One graph, as dictionary ids: a query builds its indexes, an export needs none.
    One { dict: Dict, triples: Vec<[Id; 3]> },
    /// A dataset, indexed.
    Dataset(Graph),
}

impl Closure {
    /// All triples as they are written: distinct, in the order of their ids, and each with the
    /// name of its graph.
    pub(crate) fn sort_for_scan(&mut self) {
        if let Closure::One { triples, .. } = self {
            triples.sort_unstable();
            triples.dedup();
        }
    }

    pub(crate) fn into_graph(self) -> Graph {
        match self {
            Closure::One { dict, triples } => Graph::from_parts(dict, triples),
            Closure::Dataset(graph) => graph,
        }
    }

    /// The number of triples, those in named graphs included.
    pub(crate) fn len(&self) -> usize {
        match self {
            Closure::One { triples, .. } => triples.len(),
            Closure::Dataset(graph) => graph.len() + input::named_graphs(graph).1,
        }
    }

    /// Calls `write` for each graph: its name (`None` for the default graph), its dictionary
    /// and its triples.
    pub(crate) fn for_each_graph<E>(
        &self,
        mut write: impl FnMut(Option<&Term>, &Dict, &mut dyn Iterator<Item = [Id; 3]>) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            Closure::One { dict, triples } => write(None, dict, &mut triples.iter().copied()),
            Closure::Dataset(graph) => {
                write(None, graph.dict(), &mut graph.iter_ids())?;
                for (name, graph) in graph.named() {
                    write(Some(name), graph.dict(), &mut graph.iter_ids())?;
                }
                Ok(())
            }
        }
    }
}

/// A finished run of a reasoner.
pub(crate) struct Reasoned<R> {
    pub(crate) closure: Closure,
    /// What happened to each graph, the default graph first.
    pub(crate) graphs: Vec<GraphOutcome<R>>,
    pub(crate) seconds: f64,
}

impl<R> Reasoned<R> {
    /// The triples of all graphs before and after.
    pub(crate) fn sizes(&self) -> (usize, usize) {
        let of = |size: fn(&GraphOutcome<R>) -> usize| self.graphs.iter().map(size).sum();
        (of(|graph| graph.before), of(|graph| graph.after))
    }

    /// `""` for one graph, else a note that each graph was taken by itself.
    pub(crate) fn note(&self, schema: &SchemaGraph) -> String {
        if self.graphs.len() == 1 {
            return String::new();
        }
        let shared = match schema {
            SchemaGraph::None => String::new(),
            SchemaGraph::Default => ", the default graph's triples counting in all".to_owned(),
            SchemaGraph::Named(name) => format!(", the triples of {name} counting in all"),
        };
        format!(" [{} graphs, each by itself{shared}]", self.graphs.len())
    }
}

/// ` in <graph>`, or `""` when the document has one graph only.
pub(crate) fn place<R>(graph: &GraphOutcome<R>, graphs: usize) -> String {
    match &graph.graph {
        _ if graphs == 1 => String::new(),
        None => " in the default graph".to_owned(),
        Some(name) => format!(" in {name}"),
    }
}

/// Loads a document and runs `reason` on its graph, or on each graph of a dataset by itself
/// ([`reason_each_graph`]). Exits on an error.
pub(crate) fn reason<R: Send>(
    path: &str,
    format: &str,
    schema: &SchemaGraph,
    reason: impl Fn(&mut Dict, &mut Vec<[Id; 3]>) -> R + Sync,
) -> Reasoned<R> {
    if let Some(mut graph) = input::dataset(path, format) {
        let start = Instant::now();
        let graphs =
            reason_each_graph(&mut graph, schema.as_schema(), reason).unwrap_or_else(|e| {
                eprintln!("cannot reason over {path}: {e}");
                std::process::exit(2);
            });
        return Reasoned {
            closure: Closure::Dataset(graph),
            graphs,
            seconds: start.elapsed().as_secs_f64(),
        };
    }
    if let SchemaGraph::Named(name) = schema {
        eprintln!("cannot reason over {path}: a {format} document has no graph {name}");
        std::process::exit(2);
    }
    let (mut dict, mut triples) = input::parse_triples(path, format);
    let before = triples.len();
    let start = Instant::now();
    let result = reason(&mut dict, &mut triples);
    let outcome = GraphOutcome {
        graph: None,
        before,
        after: triples.len(),
        result,
    };
    Reasoned {
        closure: Closure::One { dict, triples },
        graphs: vec![outcome],
        seconds: start.elapsed().as_secs_f64(),
    }
}
