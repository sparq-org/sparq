//! Deleting what belongs to a removed triple: the parts of a `dash:composite`
//! value, and RDF 1.2 annotations.

use crate::changes::{triple_from_terms, Changes, MAX_CHANGES};
use crate::derive::{bool_object, dash, sh, RDF_REIFIES};
use crate::description::{FormDescription, FormValue};
use crate::diff::fields;
use oxrdf::{NamedNode, Term, Triple};
use sparq_core::dict::{Id, TermParts};
use sparq_shacl::view::GraphView;
use sparq_shacl::{Path, ShapesModel, Target};
use std::collections::{HashMap, HashSet};

/// The composite fields a form shows, as `(node, predicate)`, and the `sh:node`
/// shapes of their values.
pub(crate) type Composite = HashMap<(Term, NamedNode), Vec<Term>>;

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
    focus: &Term,
    changes: &Changes,
    composite: &Composite,
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
) -> (Vec<Triple>, Vec<String>) {
    let mut cascade = Cascade {
        focus,
        mentions: None,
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
                let shapes = composite.get(&field);
                let part = shapes.map(|named| {
                    let shapes = named.iter().filter_map(|shape| model.by_node(shape));
                    shapes.collect()
                });
                (triple.clone(), part)
            })
            .collect(),
        out: Vec::new(),
        kept: Vec::new(),
    };
    while let Some((triple, part)) = cascade.pending.pop() {
        if cascade.out.len() > MAX_CHANGES {
            break; // the caller refuses an edit this large
        }
        cascade.follow(&triple, part);
    }
    let notes = cascade
        .kept
        .iter()
        .map(|(node, _)| {
            format!(
                "{node} loses its place in this resource, but something else still refers to it, \
                 so its own triples are kept"
            )
        })
        .collect();
    (cascade.out, notes)
}

struct Cascade<'a> {
    focus: &'a Term,
    mentions: Option<HashMap<Id, Vec<[Id; 3]>>>,
    changes: &'a Changes,
    data: &'a GraphView<'a>,
    shapes: &'a GraphView<'a>,
    model: &'a ShapesModel,
    /// Every triple removed so far.
    gone: HashSet<Triple>,
    /// Removed triples whose consequences are still to be followed. One that led to
    /// a composite part has the shapes its field gives that part.
    pending: Vec<(Triple, Option<PartShapes>)>,
    out: Vec<Triple>,
    kept: Vec<(Term, PartShapes)>,
}

/// Shapes a composite part has because of the field that holds it, as indexes
/// into the model.
type PartShapes = Vec<usize>;

impl Cascade<'_> {
    fn remove(&mut self, triple: Triple, part: Option<PartShapes>) {
        if self.gone.insert(triple.clone()) {
            self.out.push(triple.clone());
        }
        self.pending.push((triple, part));
    }

    fn follow(&mut self, triple: &Triple, part: Option<PartShapes>) {
        for reifier in self.data.subjects(RDF_REIFIES, &triple.clone().into()) {
            if &reifier == self.focus {
                continue;
            }
            let reifies = Term::from(NamedNode::new_unchecked(RDF_REIFIES));
            if let Some(annotation) = triple_from_terms([reifier, reifies, triple.clone().into()]) {
                if !self.gone.contains(&annotation) {
                    self.remove(annotation, None);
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
                self.delete(&reifier, Vec::new());
            }
        }
        // The removed triple may have been the last reference to a node kept so far.
        let kept = self.kept.iter().any(|(node, _)| *node == triple.object);
        if part.is_some() || kept {
            self.delete(&triple.object, part.unwrap_or_default());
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

    fn other_references(&mut self, node: &Term) -> bool {
        let graph = self.data.graph();
        // Index triple terms once, only if a deletion needs this check.
        let mentions = self.mentions.get_or_insert_with(|| {
            let dict = graph.dict();
            let mut refs = HashMap::<_, Vec<_>>::new();
            for row @ [_, _, mut object] in graph.iter_ids() {
                while let TermParts::Triple(parts) = dict.term_parts(object) {
                    for id in parts {
                        refs.entry(id).or_default().push(row);
                    }
                    object = parts[2];
                }
            }
            refs
        });
        let links = graph.id_of(node).and_then(|id| mentions.get(&id));
        if let Some(links) = links {
            for row in links {
                let Some(link) = triple_from_terms(row.map(|id| graph.dict().term(id))) else {
                    continue;
                };
                if self.gone.contains(&link) {
                    continue;
                }
                // An annotation of a part's own assertion goes with that assertion.
                if link.predicate.as_str() == RDF_REIFIES {
                    if let Term::Triple(t) = &link.object {
                        if self.gone.contains(t.as_ref())
                            || (Term::from(t.subject.clone()) == *node
                                && self.data.contains(node, t.predicate.as_str(), &t.object))
                        {
                            continue;
                        }
                    }
                }
                return true;
            }
        }
        graph.named().iter().any(|(name, named)| {
            if crate::working_copy::is_working_copy(name, named) {
                return false;
            }
            name == node
                || named.id_of(node).is_some_and(|id| {
                    named.iter_ids().any(|row| {
                        row.contains(&id)
                            || (matches!(named.dict().term_parts(row[2]), TermParts::Triple(_))
                                && mentions_term(&named.dict().term(row[2]), node))
                    })
                })
        })
    }

    fn delete(&mut self, node: &Term, mut from: PartShapes) {
        if node == self.focus || matches!(node, Term::Literal(_) | Term::Triple(_)) {
            return;
        }
        let own = self.own(node);
        if own.is_empty() {
            return;
        }
        if let Some(at) = self.kept.iter().position(|(kept, _)| kept == node) {
            from.extend(self.kept.swap_remove(at).1);
        }
        let referenced = self
            .changes
            .added
            .iter()
            .any(|triple| mentions_term(&triple.object, node))
            || self.other_references(node)
            || self
                .data
                .triples(None, None, Some(node))
                .into_iter()
                .filter_map(triple_from_terms)
                .any(|triple| {
                    Term::from(triple.subject.clone()) != *node && !self.gone.contains(&triple)
                });
        if referenced {
            self.kept.push((node.clone(), from));
            return;
        }
        let parts = composite_predicates(node, from, self.data, self.shapes, self.model);
        for triple in own {
            let part = parts.get(&triple.predicate).cloned();
            self.remove(triple, part);
        }
    }
}

fn mentions_term(mut term: &Term, node: &Term) -> bool {
    while let Term::Triple(triple) = term {
        if Term::from(triple.subject.clone()) == *node
            || Term::from(triple.predicate.clone()) == *node
        {
            return true;
        }
        term = &triple.object;
    }
    term == node
}

/// Every composite forward field in the form, including its nested forms.
pub(crate) fn composite_fields(form: &FormDescription, out: &mut Composite) {
    if let Ok(node) = form.focus.to_term() {
        for field in fields(form).filter(|field| field.composite && !field.inverse) {
            if let Some(predicate) =
                crate::diff::bare_predicate(&field.path).and_then(|iri| NamedNode::new(iri).ok())
            {
                let shapes = out.entry((node.clone(), predicate)).or_default();
                let named = field.constraints.node_shape.as_ref();
                shapes.extend(named.and_then(|shape| shape.to_term().ok()));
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

/// The composite predicates of `node` and the shapes of their values. `applicable`
/// are the shapes the field that leads to `node` gives it; those targeting it are
/// added. A shape some other property with the same predicate names does not count:
/// it would delete what that shape alone calls a part.
fn composite_predicates(
    node: &Term,
    mut applicable: PartShapes,
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
) -> HashMap<NamedNode, PartShapes> {
    for (index, shape) in model.shapes.iter().enumerate() {
        let targeted = shape.targets.iter().any(|target| match target {
            Target::Node(target) => target == node,
            Target::Class(class) | Target::ImplicitClass(class) => data.is_instance_of(node, class),
            _ => false,
        });
        if targeted {
            applicable.push(index);
        }
    }
    let mut parts = HashMap::<_, PartShapes>::new();
    for property in applicable
        .into_iter()
        .flat_map(|index| &model.shapes[index].property_children)
        .map(|&child| &model.shapes[child])
        .filter(|property| bool_object(shapes, &property.node, &dash("composite")))
    {
        if let Some(Path::Predicate(path)) = &property.path {
            if let Ok(predicate) = NamedNode::new(path) {
                let named = shapes.objects(&property.node, &sh("node"));
                let named = named.iter().filter_map(|shape| model.by_node(shape));
                parts.entry(predicate).or_default().extend(named);
            }
        }
    }
    parts
}
