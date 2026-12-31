//! A working copy: form edits kept in a named graph until they are applied.
//!
//! The graph holds the *changes*, not a changed copy of the resource. Each one is
//! an RDF 1.2 triple term with a reifier that says whether it is added or removed:
//!
//! ```turtle
//! <g>          a wc:WorkingCopy ; wc:focus ex:alice .
//! <g#added-0>  a wc:Addition ; rdf:reifies <<( ex:alice ex:name "Alicia" )>> .
//! <g#removed-0> a wc:Removal ; rdf:reifies <<( ex:alice ex:name "Alice" )>> .
//! ```
//!
//! When the name of the graph has a fragment already, the changes are
//! `<g-added-0>` and so on: an IRI has only one fragment.
//!
//! A triple term does not assert its triple, so no query sees a drafted value as
//! a fact, not even one over the union of all graphs. What such a query does see
//! is these bookkeeping triples.

use crate::changes::{too_large, triple_from_terms, Changes, MAX_CHANGES};
use crate::{Refusal, RefusalReason};
use oxrdf::{NamedNode, Term, Triple};
use sparq_core::Graph;
use sparq_shacl::view::GraphView;

/// Namespace of the working-copy vocabulary.
pub const NAMESPACE: &str = "urn:sparq:working-copy#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";

fn term(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("{NAMESPACE}{local}"))
}

pub(crate) fn is_working_copy(name: &Term, graph: &Graph) -> bool {
    GraphView::new(graph).contains(name, RDF_TYPE, &term("WorkingCopy").into())
}

/// The triples that record `changes` to `focus` in the working copy `graph`.
pub(crate) fn record(graph: &NamedNode, focus: &Term, changes: &Changes) -> Vec<Triple> {
    let rdf_type = NamedNode::new_unchecked(RDF_TYPE);
    let mut out = vec![
        Triple::new(graph.clone(), rdf_type.clone(), term("WorkingCopy")),
        Triple::new(graph.clone(), term("focus"), focus.clone()),
    ];
    let separator = if graph.as_str().contains('#') {
        '-'
    } else {
        '#'
    };
    for (class, prefix, triples) in [
        ("Addition", "added", &changes.added),
        ("Removal", "removed", &changes.removed),
    ] {
        for (i, triple) in triples.iter().enumerate() {
            let change = format!("{}{separator}{prefix}-{i}", graph.as_str());
            let change = NamedNode::new_unchecked(change);
            out.push(Triple::new(change.clone(), rdf_type.clone(), term(class)));
            out.push(Triple::new(
                change,
                NamedNode::new_unchecked(RDF_REIFIES),
                Term::from(triple.clone()),
            ));
        }
    }
    out
}

/// Reads the changes recorded in the working copy `graph` of `dataset`.
pub(crate) fn load(dataset: &Graph, graph: &NamedNode) -> Result<Changes, Refusal> {
    let name: Term = graph.clone().into();
    let draft = dataset
        .named()
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, draft)| GraphView::new(draft))
        .ok_or_else(|| {
            Refusal::new(
                RefusalReason::Stale,
                format!("The working copy {graph} no longer exists"),
            )
        })?;
    let read = |class: &str| -> Result<Vec<Triple>, Refusal> {
        let triples: Vec<Triple> = draft
            .subjects(RDF_TYPE, &term(class).into())
            .iter()
            .flat_map(|change| draft.objects(change, RDF_REIFIES))
            .take(MAX_CHANGES + 1)
            .filter_map(|reified| match reified {
                Term::Triple(triple) => triple_from_terms([
                    triple.subject.into(),
                    triple.predicate.into(),
                    triple.object,
                ]),
                _ => None,
            })
            .collect();
        if triples.len() > MAX_CHANGES {
            return Err(too_large());
        }
        Ok(triples)
    };
    Ok(Changes::new(read("Addition")?, read("Removal")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A longer list is refused, never read in part: the rest of the draft would get lost.
    #[test]
    fn a_working_copy_with_too_many_changes_is_refused() {
        let draft = NamedNode::new_unchecked("urn:draft");
        let loaded = |changes: usize| {
            let mut trig = format!("<urn:draft> {{ <urn:draft> a <{NAMESPACE}WorkingCopy> . ");
            for i in 0..changes {
                trig += &format!(
                    "<urn:draft#{i}> a <{NAMESPACE}Addition> ; <{RDF_REIFIES}> <<( <urn:s> <urn:p> {i} )>> . "
                );
            }
            load(&Graph::load_dataset(&(trig + "}"), "trig").unwrap(), &draft)
        };
        assert_eq!(loaded(MAX_CHANGES).unwrap().added.len(), MAX_CHANGES);
        assert_eq!(loaded(MAX_CHANGES + 1).unwrap_err(), too_large());
    }
}
