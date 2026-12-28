//! `dash:composite`: deleting the triples of a part that left its whole.

use crate::changes::{Changes, MAX_CHANGES};
use crate::derive::{bool_object, dash, sh};
use crate::description::FormDescription;
use crate::diff::fields;
use oxrdf::{NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_shacl::view::GraphView;
use sparq_shacl::{Path, ShapesModel, Target};
use std::collections::HashSet;

/// `(node, predicate)` of the composite fields a form shows.
pub(crate) type Composite = HashSet<(Term, NamedNode)>;

/// The removals that follow from `changes`, and notes on parts that were kept.
///
/// Removing a value of a composite field deletes that value's own triples, and
/// in turn those of its composite parts. A part that anything else still refers
/// to is kept: deleting it would break that other reference.
pub(crate) fn cascade(
    changes: &Changes,
    composite: &Composite,
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
) -> (Vec<Triple>, Vec<String>) {
    let mut queue: Vec<Term> = changes
        .removed
        .iter()
        .filter(|triple| {
            composite.contains(&(triple.subject.clone().into(), triple.predicate.clone()))
        })
        .map(|triple| triple.object.clone())
        .collect();
    let mut gone: HashSet<Triple> = changes.removed.iter().cloned().collect();
    let (mut out, mut notes, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    while let Some(part) = queue.pop() {
        if out.len() > MAX_CHANGES {
            break; // the caller refuses an edit this large
        }
        let subject: NamedOrBlankNode = match &part {
            Term::NamedNode(iri) => iri.clone().into(),
            Term::BlankNode(node) => node.clone().into(),
            Term::Literal(_) | Term::Triple(_) => continue,
        };
        if !seen.insert(part.clone()) {
            continue;
        }
        let referenced = changes.added.iter().any(|triple| triple.object == part)
            || data
                .triples(None, None, Some(&part))
                .into_iter()
                .filter_map(crate::changes::triple_from_terms)
                .any(|triple| triple.subject != subject && !gone.contains(&triple));
        let own: Vec<Triple> = data
            .triples(Some(&part), None, None)
            .into_iter()
            .filter_map(crate::changes::triple_from_terms)
            .collect();
        if own.is_empty() {
            continue;
        }
        if referenced {
            notes.push(format!(
                "{part} is a part of this resource, but something else still refers to it, \
                 so its own triples are kept"
            ));
            continue;
        }
        let parts = composite_predicates(&part, data, shapes, model);
        for triple in own {
            if parts.contains(&triple.predicate) {
                queue.push(triple.object.clone());
            }
            if gone.insert(triple.clone()) {
                out.push(triple);
            }
        }
    }
    (out, notes)
}

/// Every composite forward field in the form, including its nested forms.
pub(crate) fn composite_fields(form: &FormDescription, out: &mut Composite) {
    if let Ok(node) = form.focus.to_term() {
        for field in fields(form).filter(|field| field.composite && !field.inverse) {
            if let Some(predicate) =
                crate::diff::bare_predicate(&field.path).and_then(|iri| NamedNode::new(iri).ok())
            {
                out.insert((node.clone(), predicate));
            }
        }
    }
    for value in fields(form).flat_map(|field| &field.values) {
        if let Some(nested) = &value.nested {
            composite_fields(nested, out);
        }
    }
}

/// The composite predicates of the shapes that apply to `node`: those targeting
/// it, and those a `sh:node` on a property leading to it names.
fn composite_predicates(
    node: &Term,
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
) -> HashSet<NamedNode> {
    let incoming: HashSet<String> = data
        .triples(None, None, Some(node))
        .into_iter()
        .filter_map(|[_, predicate, _]| match predicate {
            Term::NamedNode(iri) => Some(iri.into_string()),
            _ => None,
        })
        .collect();
    let mut applicable: Vec<usize> = Vec::new();
    for (index, shape) in model.shapes.iter().enumerate() {
        let targeted = shape.targets.iter().any(|target| match target {
            Target::Node(target) => target == node,
            Target::Class(class) | Target::ImplicitClass(class) => data.is_instance_of(node, class),
            _ => false,
        });
        if targeted {
            applicable.push(index);
        }
        if matches!(&shape.path, Some(Path::Predicate(path)) if incoming.contains(path)) {
            for named in shapes.objects(&shape.node, &sh("node")) {
                applicable.extend(model.by_node(&named));
            }
        }
    }
    applicable
        .into_iter()
        .flat_map(|index| &model.shapes[index].property_children)
        .map(|&child| &model.shapes[child])
        .filter(|property| bool_object(shapes, &property.node, &dash("composite")))
        .filter_map(|property| match &property.path {
            Some(Path::Predicate(path)) => NamedNode::new(path).ok(),
            _ => None,
        })
        .collect()
}
