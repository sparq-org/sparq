//! Deleting what belongs to a removed triple: the parts of a `dash:composite`
//! value, and RDF 1.2 annotations.

use crate::changes::{triple_from_terms, Changes, MAX_CHANGES};
use crate::derive::{bool_object, dash, sh, RDF_REIFIES};
use crate::description::{FormDescription, FormValue};
use crate::diff::fields;
use oxrdf::{NamedNode, Term, Triple};
use sparq_shacl::view::GraphView;
use sparq_shacl::{Path, ShapesModel, Target};
use std::collections::{HashMap, HashSet};

/// `(node, predicate)` of the composite fields a form shows.
pub(crate) type Composite = HashSet<(Term, NamedNode)>;

/// A patch has no value rows to pair up. Only infer a replacement for one
/// removal and one addition at the same field. An explicit removal wins.
pub(crate) fn move_annotations(
    changes: &mut Changes,
    data: &GraphView,
) -> Result<(), crate::Refusal> {
    if changes.removed.is_empty() || changes.added.is_empty() {
        return Ok(());
    }
    let unique = |triples: &[Triple]| {
        let mut fields = HashMap::new();
        for (index, triple) in triples.iter().enumerate() {
            let key = (triple.subject.clone(), triple.predicate.clone());
            fields
                .entry(key)
                .and_modify(|row| *row = None)
                .or_insert(Some(index));
        }
        fields
    };
    let pairs = unique(&changes.removed);
    let added = unique(&changes.added);
    let mut moved = Vec::new();
    let predicate = Term::from(NamedNode::new_unchecked(RDF_REIFIES));
    // Keep the order stable when an agent sends a suggested repair back.
    for old in &changes.removed {
        let key = (old.subject.clone(), old.predicate.clone());
        let (Some(_), Some(Some(new))) = (pairs[&key], added.get(&key).copied()) else {
            continue;
        };
        if !data.contains(&key.0.into(), key.1.as_str(), &old.object) {
            continue;
        }
        let old = Term::from(old.clone());
        for reifier in data.subjects(RDF_REIFIES, &old) {
            let Some(mut link) = triple_from_terms([reifier, predicate.clone(), old.clone()])
            else {
                continue;
            };
            if !changes.removed.contains(&link) {
                link.object = changes.added[new].clone().into();
                moved.push(link);
                if moved.len() > MAX_CHANGES {
                    return Err(crate::changes::too_large());
                }
            }
        }
    }
    changes.added.extend(moved);
    Ok(())
}

/// The removals that follow from `changes`, and notes on nodes that were kept.
///
/// Removing a value of a composite field deletes that value's own triples, and
/// in turn those of its composite parts. Removing any triple removes its RDF 1.2
/// annotations: the `rdf:reifies` triple of each reifier and, once a reifier
/// reifies nothing, its own triples. A node that anything else still refers to is
/// kept: deleting it would break that other reference.
pub(crate) fn cascade(
    changes: &Changes,
    composite: &Composite,
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
) -> (Vec<Triple>, Vec<String>) {
    let mut cascade = Cascade {
        changes,
        data,
        shapes,
        model,
        gone: changes.removed.iter().cloned().collect(),
        pending: changes
            .removed
            .iter()
            .map(|triple| {
                let field = (triple.subject.clone().into(), triple.predicate.clone());
                (triple.clone(), composite.contains(&field))
            })
            .collect(),
        out: Vec::new(),
        kept: Vec::new(),
    };
    while let Some((triple, is_part)) = cascade.pending.pop() {
        if cascade.out.len() > MAX_CHANGES {
            break; // the caller refuses an edit this large
        }
        cascade.follow(&triple, is_part);
    }
    let notes = cascade
        .kept
        .iter()
        .map(|node| {
            format!(
                "{node} loses its place in this resource, but something else still refers to it, \
                 so its own triples are kept"
            )
        })
        .collect();
    (cascade.out, notes)
}

struct Cascade<'a> {
    changes: &'a Changes,
    data: &'a GraphView<'a>,
    shapes: &'a GraphView<'a>,
    model: &'a ShapesModel,
    /// Every triple removed so far.
    gone: HashSet<Triple>,
    /// Removed triples whose consequences are still to be followed, and whether
    /// each led to a composite part.
    pending: Vec<(Triple, bool)>,
    out: Vec<Triple>,
    kept: Vec<Term>,
}

impl Cascade<'_> {
    fn remove(&mut self, triple: Triple, is_part: bool) {
        if self.gone.insert(triple.clone()) {
            self.out.push(triple.clone());
        }
        self.pending.push((triple, is_part));
    }

    fn follow(&mut self, triple: &Triple, is_part: bool) {
        for reifier in self.data.subjects(RDF_REIFIES, &triple.clone().into()) {
            let reifies = Term::from(NamedNode::new_unchecked(RDF_REIFIES));
            if let Some(annotation) = triple_from_terms([reifier, reifies, triple.clone().into()]) {
                if !self.gone.contains(&annotation) {
                    self.remove(annotation, false);
                }
            }
        }
        if triple.predicate.as_str() == RDF_REIFIES {
            let reifier = Term::from(triple.subject.clone());
            let used = self.changes.added.iter().any(|added| {
                added.subject == triple.subject && added.predicate == triple.predicate
            }) || self
                .own(&reifier)
                .iter()
                .any(|own| own.predicate == triple.predicate);
            if !used {
                self.delete(&reifier);
            }
        }
        // The removed triple may have been the last reference to a node kept so far.
        if is_part || self.kept.contains(&triple.object) {
            self.delete(&triple.object);
        }
    }

    /// The triples `node` still has.
    fn own(&self, node: &Term) -> Vec<Triple> {
        self.data
            .triples(Some(node), None, None)
            .into_iter()
            .filter_map(triple_from_terms)
            .filter(|triple| !self.gone.contains(triple))
            .collect()
    }

    fn delete(&mut self, node: &Term) {
        if matches!(node, Term::Literal(_) | Term::Triple(_)) {
            return;
        }
        let own = self.own(node);
        if own.is_empty() {
            return;
        }
        self.kept.retain(|kept| kept != node);
        let referenced = self
            .changes
            .added
            .iter()
            .any(|triple| triple.object == *node)
            || self
                .data
                .triples(None, None, Some(node))
                .into_iter()
                .filter_map(triple_from_terms)
                .any(|triple| {
                    Term::from(triple.subject.clone()) != *node && !self.gone.contains(&triple)
                });
        if referenced {
            self.kept.push(node.clone());
            return;
        }
        let parts = composite_predicates(node, self.data, self.shapes, self.model);
        for triple in own {
            let is_part = parts.contains(&triple.predicate);
            self.remove(triple, is_part);
        }
    }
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
    for sub in fields(form)
        .flat_map(|field| &field.values)
        .flat_map(FormValue::sub_forms)
    {
        composite_fields(sub, out);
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
