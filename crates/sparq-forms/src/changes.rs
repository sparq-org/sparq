//! A set of default-graph triple changes, and the one SPARQL update that makes them.

use crate::description::{Refusal, RefusalReason, TermRef};
use crate::sort::sort_by_key;
use crate::terms::{blank_nodes_of, render_subject, render_term};
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple};
use serde::{Deserialize, Serialize};
use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};
use sparq_shacl::view::GraphView;
use std::collections::{BTreeSet, HashMap, HashSet};

/// One triple, structured for JSON consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TripleRef {
    pub subject: TermRef,
    /// The predicate IRI, without angle brackets.
    pub predicate: String,
    pub object: TermRef,
}

/// Triples to add to and remove from the default graph.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeSet {
    #[serde(default)]
    pub added: Vec<TripleRef>,
    #[serde(default)]
    pub removed: Vec<TripleRef>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    pub(crate) fn refs_mut(&mut self) -> impl Iterator<Item = &mut TermRef> {
        self.added
            .iter_mut()
            .chain(&mut self.removed)
            .flat_map(|triple| [&mut triple.subject, &mut triple.object])
    }
}

/// Bound on the triples one edit may change, so a cascade or a hostile request
/// cannot produce an update of unbounded size.
pub const MAX_CHANGES: usize = 10_000;

pub(crate) fn too_large() -> Refusal {
    Refusal::new(
        RefusalReason::TooLarge,
        format!("The edit changes more than {MAX_CHANGES} triples"),
    )
}

/// Validated changes. A triple is in at most one of the two lists.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Changes {
    pub(crate) added: Vec<Triple>,
    pub(crate) removed: Vec<Triple>,
}

impl Changes {
    /// Deduplicates the lists. A triple in both is only added: an update deletes
    /// before it inserts, so it ends up present.
    pub(crate) fn new(added: Vec<Triple>, removed: Vec<Triple>) -> Self {
        let mut seen = HashSet::new();
        let added: Vec<Triple> = added
            .into_iter()
            .filter(|triple| seen.insert(triple.clone()))
            .collect();
        let removed = removed
            .into_iter()
            .filter(|triple| seen.insert(triple.clone()))
            .collect();
        Changes { added, removed }
    }

    /// These changes followed by `next`: where the two disagree, `next` decides.
    pub(crate) fn then(self, next: Changes) -> Self {
        let mut added = self.added;
        added.retain(|triple| !next.removed.contains(triple));
        added.extend(next.added.iter().cloned());
        let mut removed = self.removed;
        removed.retain(|triple| !next.added.contains(triple));
        removed.extend(next.removed);
        Changes::new(added, removed)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.added.len() + self.removed.len()
    }

    /// Drops changes that would not alter `data`.
    pub(crate) fn effective(self, data: &GraphView) -> Self {
        let present = |triple: &Triple| {
            data.contains(
                &triple.subject.clone().into(),
                triple.predicate.as_str(),
                &triple.object,
            )
        };
        // Order matters: `new` lets an addition win over a removal of the same
        // triple, which must hold even when the triple is already present.
        let Changes { added, removed } = Changes::new(self.added, self.removed);
        Changes {
            added: added.into_iter().filter(|t| !present(t)).collect(),
            removed: removed.into_iter().filter(present).collect(),
        }
    }

    pub(crate) fn blank_nodes(&self) -> Vec<&BlankNode> {
        let mut out = Vec::new();
        for triple in self.added.iter().chain(&self.removed) {
            if let NamedOrBlankNode::BlankNode(node) = &triple.subject {
                out.push(node);
            }
            blank_nodes_of(&triple.object, &mut out);
        }
        out
    }

    /// `data` with the changes applied, sharing its storage.
    pub(crate) fn apply_to(&self, data: &Graph) -> Result<Graph, String> {
        let terms = |triples: &[Triple]| triples.iter().map(triple_terms).collect::<Vec<_>>();
        let mut out = data.fork();
        out.apply_delta(&terms(&self.added), &terms(&self.removed))?;
        Ok(out)
    }

    /// The changes for display, in a stable order.
    pub(crate) fn to_set(&self) -> ChangeSet {
        let refs = |triples: &[Triple]| {
            let mut triples: Vec<&Triple> = triples.iter().collect();
            sort_by_key(&mut triples, |triple| triple.to_string());
            triples
                .into_iter()
                .map(|triple| TripleRef {
                    subject: TermRef::from_term(&triple.subject.clone().into()),
                    predicate: triple.predicate.as_str().to_string(),
                    object: TermRef::from_term(&triple.object),
                })
                .collect()
        };
        ChangeSet {
            added: refs(&self.added),
            removed: refs(&self.removed),
        }
    }

    pub(crate) fn from_set(set: &ChangeSet) -> Result<Self, Refusal> {
        if set.added.len() + set.removed.len() > MAX_CHANGES {
            return Err(too_large());
        }
        let triples = |refs: &[TripleRef]| refs.iter().map(to_triple).collect::<Result<_, _>>();
        Ok(Changes::new(triples(&set.added)?, triples(&set.removed)?))
    }

    pub(crate) fn from_terms(added: Vec<[Term; 3]>, removed: Vec<[Term; 3]>) -> Option<Self> {
        let triples = |rows: Vec<[Term; 3]>| {
            rows.into_iter()
                .map(triple_from_terms)
                .collect::<Option<_>>()
        };
        Some(Changes::new(triples(added)?, triples(removed)?))
    }
}

fn to_triple(reference: &TripleRef) -> Result<Triple, Refusal> {
    let refuse = |message: String| Refusal {
        subject: Some(reference.subject.clone()),
        path: Some(format!("<{}>", reference.predicate)),
        value: Some(reference.object.clone()),
        ..Refusal::new(RefusalReason::InvalidTerm, message)
    };
    let subject = reference.subject.to_term().map_err(refuse)?;
    let object = reference.object.to_term().map_err(refuse)?;
    let predicate = NamedNode::new(&reference.predicate)
        .map_err(|_| refuse(format!("<{}> is not an absolute IRI", reference.predicate)))?;
    triple_from_terms([subject, predicate.into(), object])
        .ok_or_else(|| refuse("A literal cannot be a subject".into()))
}

pub(crate) fn triple_from_terms([subject, predicate, object]: [Term; 3]) -> Option<Triple> {
    let subject = match subject {
        Term::NamedNode(iri) => NamedOrBlankNode::from(iri),
        Term::BlankNode(node) => node.into(),
        Term::Literal(_) | Term::Triple(_) => return None,
    };
    let Term::NamedNode(predicate) = predicate else {
        return None;
    };
    Some(Triple::new(subject, predicate, object))
}

fn triple_terms(triple: &Triple) -> [Term; 3] {
    [
        triple.subject.clone().into(),
        triple.predicate.clone().into(),
        triple.object.clone(),
    ]
}

/// Renders the update text. `variables` names existing blank nodes by the
/// variable the `patterns` bind them to; any other blank node is a new one.
/// `graph` directs both templates to a named graph.
pub(crate) fn render_update(
    changes: &Changes,
    variables: &HashMap<BlankNode, String>,
    patterns: &[String],
    graph: Option<&NamedNode>,
) -> String {
    let blank = |node: &BlankNode| match variables.get(node) {
        Some(variable) => variable.clone(),
        None => node.to_string(),
    };
    let template = |triples: &[Triple]| {
        let body: String = triples
            .iter()
            .map(|triple| format!("  {}\n", render_triple(triple, &blank)))
            .collect();
        match graph {
            Some(graph) if !body.is_empty() => format!("  GRAPH {graph} {{\n{body}  }}\n"),
            _ => body,
        }
    };
    let patterns: String = patterns
        .iter()
        .map(|pattern| format!("\n  {pattern}"))
        .collect();
    let end = if patterns.is_empty() { "" } else { "\n" };
    format!(
        "DELETE {{\n{}}}\nINSERT {{\n{}}}\nWHERE {{{patterns}{end}}}",
        template(&changes.removed),
        template(&changes.added)
    )
}

fn render_triple(triple: &Triple, blank: &impl Fn(&BlankNode) -> String) -> String {
    format!(
        "{} {} {} .",
        render_subject(&triple.subject, blank),
        triple.predicate,
        render_term(&triple.object, blank)
    )
}

/// Bounds on selecting existing blank nodes by their surroundings.
const MAX_LOCATED_NODES: usize = 16;
const MAX_PATTERNS_PER_NODE: usize = 64;
const MAX_LOCATE_RADIUS: usize = 3;

/// Writes the one SPARQL update that makes exactly `changes` to `data`.
///
/// SPARQL has no syntax for an existing blank node, so each one is bound in the
/// `WHERE` clause by the triples around it, widening the neighbourhood until the
/// node is unique. The text is then evaluated against `data`, and returned only
/// if its effect is exactly `changes`: nodes that cannot be told apart, or any
/// rendering mistake, are refused instead of written wrongly.
///
/// `graph` writes to that named graph; the blank nodes are still found in the
/// default graph.
pub(crate) fn write_update(
    data: &Graph,
    changes: &Changes,
    graph: Option<&NamedNode>,
) -> Result<String, Refusal> {
    if changes.len() > MAX_CHANGES {
        return Err(too_large());
    }
    let view = GraphView::new(data);
    let mut existing: Vec<BlankNode> = Vec::new();
    for node in changes.blank_nodes() {
        if !existing.contains(node) && data.id_of(&node.clone().into()).is_some() {
            existing.push(node.clone());
        }
    }
    if existing.is_empty() {
        let text = render_update(changes, &HashMap::new(), &[], graph);
        return if makes_exactly(data, &text, changes, graph) {
            Ok(text)
        } else {
            Err(Refusal::new(
                RefusalReason::NotAddressable,
                "The update text does not reproduce the edit",
            ))
        };
    }
    for _ in 0..=MAX_LOCATE_RADIUS {
        if existing.len() > MAX_LOCATED_NODES {
            break;
        }
        let (variables, patterns, neighbours) = locate(&view, &existing);
        let text = render_update(changes, &variables, &patterns, graph);
        if makes_exactly(data, &text, changes, graph) {
            return Ok(text);
        }
        let size = existing.len();
        for node in neighbours {
            if !existing.contains(&node) {
                existing.push(node);
            }
        }
        if existing.len() == size {
            break; // the whole component is already in the pattern
        }
    }
    Err(Refusal::new(
        RefusalReason::NotAddressable,
        "A blank node in this edit looks the same as another one, so a SPARQL update cannot \
         select it. Give it an IRI, or edit it with the import tools",
    ))
}

/// Patterns that bind each node to a variable by its triples, and the blank
/// nodes next to them.
fn locate(
    view: &GraphView,
    nodes: &[BlankNode],
) -> (HashMap<BlankNode, String>, Vec<String>, Vec<BlankNode>) {
    let variables: HashMap<BlankNode, String> = nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.clone(), format!("?b{i}")))
        .collect();
    let mut patterns = BTreeSet::new();
    let mut neighbours = Vec::new();
    for node in nodes {
        let node: Term = node.clone().into();
        let around = view
            .triples(Some(&node), None, None)
            .into_iter()
            .take(MAX_PATTERNS_PER_NODE)
            .chain(
                view.triples(None, None, Some(&node))
                    .into_iter()
                    .take(MAX_PATTERNS_PER_NODE),
            );
        for triple in around.filter_map(triple_from_terms) {
            let mut inside = Vec::new();
            if let NamedOrBlankNode::BlankNode(subject) = &triple.subject {
                inside.push(subject);
            }
            blank_nodes_of(&triple.object, &mut inside);
            let unknown: Vec<BlankNode> = inside
                .into_iter()
                .filter(|node| !variables.contains_key(node))
                .cloned()
                .collect();
            if unknown.is_empty() {
                patterns.insert(render_triple(&triple, &|node| variables[node].clone()));
            } else {
                neighbours.extend(unknown);
            }
        }
    }
    let mut patterns: Vec<String> = patterns.into_iter().collect();
    // Only blank nodes, and never one node for two variables.
    for i in 0..nodes.len() {
        patterns.push(format!("FILTER(ISBLANK(?b{i}))"));
        patterns.extend((0..i).map(|j| format!("FILTER(!SAMETERM(?b{j}, ?b{i}))")));
    }
    (variables, patterns, neighbours)
}

/// Evaluates `text` against `data` and compares its effect with `changes`.
fn makes_exactly(data: &Graph, text: &str, changes: &Changes, graph: Option<&NamedNode>) -> bool {
    let budget = QueryBudget {
        max_rows: Some(100_000),
        max_bytes: Some(64 << 20),
        ..QueryBudget::default()
    };
    let Ok(update) = sparq_engine::parse_update_rec2013(text) else {
        return false;
    };
    let preview = sparq_shacl::with_query_budget(budget, |limits| {
        sparq_engine::where_update_effects(data, &update, None, limits)
    });
    let Ok(Ok(Some(effects))) = preview else {
        return false;
    };
    let slot = graph.map(|graph| Term::from(graph.clone()));
    let mut actual = (Vec::new(), Vec::new());
    for effect in effects {
        match effect {
            UpdateEffect::Delta {
                slot: at,
                inserts,
                deletes,
            } if at == slot => {
                actual.0.extend(inserts);
                actual.1.extend(deletes);
            }
            _ => return false,
        }
    }
    let Some(actual) = Changes::from_terms(actual.0, actual.1) else {
        return false;
    };
    let as_set = |triples: &[Triple]| triples.iter().cloned().collect::<HashSet<_>>();
    as_set(&actual.removed) == as_set(&changes.removed)
        && fresh_shape(data, &actual.added) == fresh_shape(data, &changes.added)
}

/// The triples with every blank node new to `data` replaced by one marker, plus
/// how many distinct new nodes there were. An `INSERT` template mints its own
/// labels, so added nodes can only be compared up to renaming.
fn fresh_shape(data: &Graph, triples: &[Triple]) -> (Vec<String>, usize) {
    let mut fresh = HashSet::new();
    for node in Changes::new(triples.to_vec(), Vec::new()).blank_nodes() {
        if data.id_of(&node.clone().into()).is_none() {
            fresh.insert(node.clone());
        }
    }
    let mut out: Vec<String> = triples
        .iter()
        .map(|triple| {
            render_triple(triple, &|node| {
                if fresh.contains(node) {
                    "_:new".into()
                } else {
                    node.to_string()
                }
            })
        })
        .collect();
    out.sort_unstable();
    (out, fresh.len())
}
