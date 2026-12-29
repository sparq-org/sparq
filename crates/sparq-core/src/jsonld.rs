//! JSON-LD ingest: [`sparq_jsonld`]'s RDF conversion, interned straight into a [`Dict`].

use crate::dict::{is_inline, Dict, Id};
use crate::metered::SharedTerm;
use crate::Graph;
use oxrdf::{vocab::rdf, BaseDirection, BlankNode, Literal, NamedNode, Term};
use sparq_jsonld::rdf_text::{TextBudget, EXPANDS_TOO_FAR, TOO_MUCH_MEMORY};
use sparq_jsonld::to_rdf::{to_rdf_sink_str, RdfSink, ToRdfLimits};
use sparq_jsonld::{DocumentLoader, JsonLdOptions, NoopLoader};
use std::collections::HashMap;
use std::rc::Rc;

/// The text that the quads of a document may repeat, as for the other formats (see
/// [`sparq_jsonld::rdf_text`]). Whatever reads the graph can write each one out.
struct Text {
    left: TextBudget,
    spent: bool,
}

/// The text of a statement that is not counted, as in [`sparq_jsonld::untrusted::limited`].
const STATEMENT: usize = 64;

impl Text {
    fn of(length: usize) -> Self {
        Self {
            left: TextBudget::for_document(length),
            spent: false,
        }
    }

    /// `result`, unless this is why the conversion stopped.
    fn or(&self, result: Result<(), String>) -> Result<(), String> {
        if self.spent {
            Err(EXPANDS_TOO_FAR.to_owned())
        } else {
            result
        }
    }

    fn count(&mut self, terms: [usize; 3], graph: Option<usize>) {
        let bytes = terms
            .into_iter()
            .chain(graph)
            .fold(0, usize::saturating_add);
        self.spent |= self.left.charge(bytes.saturating_sub(STATEMENT)).is_err();
    }
}

/// A quad of interned terms: its graph (`None` for the default one) and its triple.
type Quad = (Option<Id>, [Id; 3]);

struct Interner {
    text: Text,
    dict: Dict,
    /// The stand-ins for blank-node identifiers that are no valid RDF label.
    relabelled: HashMap<String, (Id, usize)>,
    quads: Vec<Quad>,
}

impl RdfSink for Interner {
    /// An interned term and the length of its text.
    type Term = (Id, usize);
    const INTERNS: bool = true;

    fn iri(&mut self, iri: &str) -> Self::Term {
        (self.dict.intern_iri(iri), iri.len())
    }

    fn labelled_blank(&mut self, label: &str) -> Self::Term {
        if BlankNode::new(label).is_ok() {
            return (self.dict.intern_blank(label), label.len());
        }
        if let Some(&term) = self.relabelled.get(label) {
            return term;
        }
        let term = self.fresh_blank();
        self.relabelled.insert(label.to_string(), term);
        term
    }

    /// Random, like every anonymous node of the other loaders: two documents never share one.
    fn fresh_blank(&mut self) -> Self::Term {
        let node = BlankNode::default();
        (self.dict.intern_blank(node.as_str()), node.as_str().len())
    }

    fn typed_literal(&mut self, lexical: String, datatype: &str) -> Self::Term {
        (
            self.dict.intern_lit(&lexical, datatype, None),
            lexical.len() + datatype.len(),
        )
    }

    /// A direction makes the string an RDF 1.2 `rdf:dirLangString`.
    fn language_literal(
        &mut self,
        lexical: String,
        language: String,
        dir: Option<&str>,
    ) -> Self::Term {
        let (datatype, tag) = match dir {
            Some(dir) => (rdf::DIR_LANG_STRING, format!("{language}--{dir}")),
            None => (rdf::LANG_STRING, language),
        };
        let id = self
            .dict
            .intern_lit(&lexical, datatype.as_str(), Some(&tag));
        (id, lexical.len() + tag.len())
    }

    fn quad(&mut self, s: &Self::Term, p: &Self::Term, o: Self::Term, g: Option<&Self::Term>) {
        self.text.count([s.1, p.1, o.1], g.map(|g| g.1));
        self.quads.push((g.map(|g| g.0), [s.0, p.0, o.0]));
    }

    fn stopped(&self) -> bool {
        self.text.spent
    }
}

/// Hands each quad on as terms, until one is refused.
struct Terms<F, E> {
    text: Text,
    /// The stand-ins for blank-node identifiers that are no valid RDF label.
    relabelled: HashMap<String, BlankNode>,
    push: F,
    refused: Option<E>,
}

/// A term and the length of its text.
type Shared = (Rc<SharedTerm>, usize);

fn shared(term: impl Into<Term>, length: usize) -> Shared {
    (Rc::new(SharedTerm::new(term.into())), length)
}

impl<E, F: FnMut([&SharedTerm; 3], Option<&SharedTerm>) -> Result<(), E>> RdfSink for Terms<F, E> {
    type Term = Shared;
    /// The quads share their terms, and `push` answers for what it copies of them.
    const INTERNS: bool = true;

    fn iri(&mut self, iri: &str) -> Shared {
        shared(NamedNode::new_unchecked(iri), iri.len())
    }

    fn labelled_blank(&mut self, label: &str) -> Shared {
        let node = BlankNode::new(label).unwrap_or_else(|_| {
            self.relabelled
                .entry(label.to_string())
                .or_default()
                .clone()
        });
        let length = node.as_str().len();
        shared(node, length)
    }

    fn fresh_blank(&mut self) -> Shared {
        let node = BlankNode::default();
        let length = node.as_str().len();
        shared(node, length)
    }

    fn typed_literal(&mut self, lexical: String, datatype: &str) -> Shared {
        let length = lexical.len() + datatype.len();
        shared(
            Literal::new_typed_literal(lexical, NamedNode::new_unchecked(datatype)),
            length,
        )
    }

    fn language_literal(&mut self, lexical: String, language: String, dir: Option<&str>) -> Shared {
        let length = lexical.len() + language.len();
        let literal = match dir {
            Some(dir) => {
                let dir = if dir == "rtl" {
                    BaseDirection::Rtl
                } else {
                    BaseDirection::Ltr
                };
                Literal::new_directional_language_tagged_literal_unchecked(lexical, language, dir)
            }
            None => Literal::new_language_tagged_literal_unchecked(lexical, language),
        };
        shared(literal, length)
    }

    fn quad(&mut self, s: &Shared, p: &Shared, o: Shared, g: Option<&Shared>) {
        self.refused = (self.push)([&s.0, &p.0, &o.0], g.map(|g| &*g.0)).err();
        self.text.count([s.1, p.1, o.1], g.map(|g| g.1));
    }

    fn stopped(&self) -> bool {
        self.refused.is_some() || self.text.spent
    }
}

/// Hands the quads of a document to `push` as it is converted. The outer error is `push`'s, the
/// inner one the document's.
pub(crate) fn for_each_quad<E>(
    text: &str,
    base: Option<&str>,
    push: impl FnMut([&SharedTerm; 3], Option<&SharedTerm>) -> Result<(), E>,
) -> Result<Result<(), String>, E> {
    let mut sink = Terms {
        text: Text::of(text.len()),
        relabelled: HashMap::new(),
        push,
        refused: None,
    };
    let result = convert(text.as_bytes(), base, &NoopLoader, &mut sink);
    let result = sink.text.or(result);
    sink.refused.map_or(Ok(result), Err)
}

fn intern(
    text: &[u8],
    base: Option<&str>,
    loader: &dyn DocumentLoader,
) -> Result<Interner, String> {
    let mut sink = Interner {
        text: Text::of(text.len()),
        dict: Dict::new(),
        relabelled: HashMap::new(),
        quads: Vec::new(),
    };
    let result = convert(text, base, loader, &mut sink);
    sink.text.or(result)?;
    Ok(sink)
}

fn convert(
    text: &[u8],
    base: Option<&str>,
    loader: &dyn DocumentLoader,
    sink: &mut impl RdfSink,
) -> Result<(), String> {
    if let Some(base) = base {
        NamedNode::new(base).map_err(|e| format!("invalid base IRI {base:?}: {e}"))?;
    }
    let text = std::str::from_utf8(text).map_err(|e| format!("invalid JSON-LD: {e}"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut options = JsonLdOptions::default();
    options.base = base.map(Into::into);
    let limits = ToRdfLimits::for_input_len(text.len());
    to_rdf_sink_str(text, &options, loader, limits, sink).map_err(|e| match e.limit_message() {
        Some(limit) => limit.to_owned(),
        None => format!("invalid JSON-LD: {e}"),
    })
}

/// Parses a document into its dictionary and triples, with named graphs folded.
pub(crate) fn parse(
    text: &[u8],
    base: Option<&str>,
    loader: &dyn DocumentLoader,
) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let Interner { dict, quads, .. } = intern(text, base, loader)?;
    Ok((dict, quads.into_iter().map(|(_, triple)| triple).collect()))
}

/// About how many bytes a named graph of one triple takes.
const NAMED_GRAPH: usize = 2048;

/// Loads a document as a dataset. Each graph has a dictionary of its own, and the named ones
/// are in the order in which the document first states a triple of theirs.
pub(crate) fn load_dataset(
    text: &str,
    base: Option<&str>,
    loader: &dyn DocumentLoader,
) -> Result<Graph, String> {
    let Interner { dict, quads, .. } = intern(text.as_bytes(), base, loader)?;
    if quads.iter().all(|(graph, _)| graph.is_none()) {
        return Ok(Graph::build(
            dict,
            quads.into_iter().map(|(_, t)| t).collect(),
        ));
    }
    let mut default = Vec::new();
    let mut named: Vec<(Id, Vec<[Id; 3]>)> = Vec::new();
    let mut slots: HashMap<Id, usize> = HashMap::new();
    for (graph, triple) in quads {
        match graph {
            None => default.push(triple),
            Some(name) => {
                let slot = *slots.entry(name).or_insert_with(|| {
                    named.push((name, Vec::new()));
                    named.len() - 1
                });
                named[slot].1.push(triple);
            }
        }
    }
    // Each named graph is a store of its own, and an entry of a graph container can be shorter than
    // any other way to state one.
    if named.len().saturating_mul(NAMED_GRAPH) > ToRdfLimits::for_input_len(text.len()).max_memory {
        return Err(TOO_MUCH_MEMORY.to_owned());
    }
    let build = |mut triples: Vec<[Id; 3]>| {
        let mut own = Dict::new();
        let mut ids: HashMap<Id, Id> = HashMap::new();
        for id in triples.iter_mut().flatten().filter(|id| !is_inline(**id)) {
            *id = *ids
                .entry(*id)
                .or_insert_with(|| own.intern(&dict.term(*id)));
        }
        Graph::build(own, triples)
    };
    let mut graph = build(default);
    graph.named = named
        .into_iter()
        .map(|(name, triples)| (dict.term(name), build(triples).into()))
        .collect();
    graph.named_changed();
    Ok(graph)
}
