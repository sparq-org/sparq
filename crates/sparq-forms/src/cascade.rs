//! Deleting what belongs to a removed triple: the parts of a `dash:composite`
//! value, and RDF 1.2 annotations.

use crate::changes::{triple_from_terms, Changes, MAX_CHANGES};
use crate::derive::{bool_object, dash, sh, RDF_REIFIES};
use crate::description::FormDescription;
use crate::diff::fields;
use crate::field_path::parse_field_path;
use oxrdf::{NamedNode, Term, Triple};
use sparq_core::dict::{Id, TermParts};
use sparq_shacl::view::GraphView;
use sparq_shacl::{Path, ShapesModel, Target};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The composite fields a form shows, as `(node, predicate)`, and the `sh:node`
/// shapes of their values.
#[derive(Default)]
pub(crate) struct Composite {
    fields: HashMap<(Term, NamedNode), Vec<Term>>,
    links: HashMap<Term, Vec<(Term, Vec<Triple>)>>,
    /// The sub-forms a node shows through a path of more than one step.
    paths: HashMap<Term, Vec<(Path, Vec<Term>)>>,
}

impl Composite {
    /// The nodes the form still shows once `removed` is gone. Without the data `after`
    /// that, a longer path counts as unbroken.
    fn held(
        &self,
        focus: &Term,
        removed: &HashSet<Triple>,
        after: Option<&GraphView>,
    ) -> HashSet<Term> {
        let mut held = HashSet::new();
        let mut pending = vec![focus];
        while let Some(parent) = pending.pop() {
            if held.insert(parent.clone()) {
                for (child, links) in self.links.get(parent).into_iter().flatten() {
                    if !links.iter().any(|link| removed.contains(link)) {
                        pending.push(child);
                    }
                }
                for (path, children) in self.paths.get(parent).into_iter().flatten() {
                    let reached: Option<HashSet<_>> =
                        after.map(|after| path.values(after, parent).into_iter().collect());
                    pending.extend(
                        children
                            .iter()
                            .filter(|child| reached.as_ref().is_none_or(|r| r.contains(child))),
                    );
                }
            }
        }
        held
    }
}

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
) -> Result<(Vec<Triple>, Vec<String>), crate::Refusal> {
    let gone = changes.removed.iter().cloned().collect();
    let mut cascade = Cascade {
        focus,
        mentions: None,
        changes,
        data,
        shapes,
        model,
        held: composite.held(focus, &gone, None),
        gone,
        pending: changes
            .removed
            .iter()
            .map(|triple| {
                let field = (triple.subject.clone().into(), triple.predicate.clone());
                let shapes = composite.fields.get(&field);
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
    'all: loop {
        while let Some((triple, part)) = cascade.pending.pop() {
            if cascade.out.len() > MAX_CHANGES {
                break 'all; // the caller refuses an edit this large
            }
            // Poll the enclosing review even when no SPARQL query runs.
            sparq_shacl::with_query_budget(Default::default(), |_| ())
                .map_err(|message| crate::Refusal::new(crate::RefusalReason::TooLarge, message))?;
            cascade.follow(&triple, part);
        }
        if !cascade.release(composite) {
            break;
        }
    }
    let notes = cascade
        .kept
        .iter()
        .map(|(node, _)| format!("{node} is still in use, so its own triples are kept"))
        .collect();
    Ok((cascade.out, notes))
}

struct Cascade<'a> {
    focus: &'a Term,
    held: HashSet<Term>,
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
type PartShapes = BTreeSet<usize>;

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
                self.delete(&reifier, PartShapes::new());
            }
        }
        // The removed triple may have been the last reference to a node kept so far.
        let kept = self.kept.iter().any(|(node, _)| *node == triple.object);
        if part.is_some() || kept {
            self.delete(&triple.object, part.unwrap_or_default());
        }
    }

    /// Follows the parts that were kept only for a sub-form whose path the removals so far
    /// have broken. True if there is more to follow.
    fn release(&mut self, composite: &Composite) -> bool {
        let shown = self.kept.iter().any(|(node, _)| self.held.contains(node));
        if composite.paths.is_empty() || !shown {
            return false;
        }
        let removed = self.gone.iter().cloned().collect();
        let changes = Changes::new(self.changes.added.clone(), removed);
        let Ok(after) = changes.apply_to(self.data.graph()) else {
            return false;
        };
        let held = composite.held(self.focus, &self.gone, Some(&GraphView::new(&after)));
        let before = std::mem::replace(&mut self.held, held);
        let kept = self.kept.iter().map(|(node, _)| node);
        let released: Vec<Term> = kept
            .filter(|node| before.contains(node) && !self.held.contains(node))
            .cloned()
            .collect();
        for node in released {
            self.delete(&node, PartShapes::new());
        }
        !self.pending.is_empty()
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
        let referenced = self.held.contains(node)
            || self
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
        // Several removed fields can give the same part different shapes.
        for (link, shapes) in &mut self.pending {
            if link.object == *node {
                from.extend(shapes.take().into_iter().flatten());
            }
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

/// Record the sub-form links as well as the composite fields. An inverse
/// link can hold a sub-form without any incoming triple pointing to it.
pub(crate) fn composite_fields(form: &FormDescription, out: &mut Composite) {
    let Ok(parent) = form.focus.to_term() else {
        return;
    };
    for field in fields(form) {
        let path = field
            .path
            .strip_prefix("^(")
            .and_then(|p| p.strip_suffix(')'))
            .unwrap_or(&field.path);
        let predicate = crate::diff::bare_predicate(path).and_then(|iri| NamedNode::new(iri).ok());
        if field.composite && !field.inverse {
            if let Some(predicate) = &predicate {
                let shapes = out
                    .fields
                    .entry((parent.clone(), predicate.clone()))
                    .or_default();
                shapes.extend(
                    field
                        .constraints
                        .node_shape
                        .as_ref()
                        .and_then(|shape| shape.to_term().ok()),
                );
            }
        }
        let longer = predicate.is_none().then(|| parse_field_path(&field.path));
        if let Some(path) = longer.flatten() {
            let parts: Vec<_> = field
                .values
                .iter()
                .filter_map(|value| value.nested.as_deref())
                .filter_map(|sub| {
                    composite_fields(sub, out);
                    sub.focus.to_term().ok()
                })
                .collect();
            if !parts.is_empty() {
                let paths = out.paths.entry(parent.clone()).or_default();
                paths.push((path, parts));
            }
            continue;
        }
        for value in &field.values {
            let nested = value.nested.as_deref().map(|sub| (sub, false));
            for (sub, annotation) in nested
                .into_iter()
                .chain(value.annotations.iter().map(|a| (a, true)))
            {
                let Ok(child) = sub.focus.to_term() else {
                    continue;
                };
                let link = predicate.as_ref().and_then(|predicate| {
                    let mut terms = [
                        parent.clone(),
                        predicate.clone().into(),
                        value.term.to_term().ok()?,
                    ];
                    if field.inverse {
                        terms.swap(0, 2);
                    }
                    triple_from_terms(terms)
                });
                let mut links: Vec<_> = link.into_iter().collect();
                // Removing just the annotation also detaches its sub-form.
                if annotation {
                    if let Some(assertion) = links.first() {
                        if let Some(reifies) = triple_from_terms([
                            child.clone(),
                            NamedNode::new_unchecked(RDF_REIFIES).into(),
                            assertion.clone().into(),
                        ]) {
                            links.push(reifies);
                        }
                    }
                }
                out.links
                    .entry(parent.clone())
                    .or_default()
                    .push((child, links));
                composite_fields(sub, out);
            }
        }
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
            applicable.insert(index);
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

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_core::Graph;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    fn removed(data: &str, count: usize) -> Result<usize, crate::Refusal> {
        let graph = |text: &str| {
            Graph::load_dataset(
                &format!(
                    "@prefix ex: <urn:ex:> . @prefix sh: <http://www.w3.org/ns/shacl#> .
                     @prefix dash: <http://datashapes.org/dash#> . {text}"
                ),
                "trig",
            )
            .unwrap()
        };
        let data = graph(&format!("ex:root ex:p ex:n0 . {data}"));
        let mut ttl = String::from("ex:F a sh:NodeShape . ");
        for i in 0..count {
            ttl.push_str(&format!("ex:F sh:property ex:p{i} . ex:p{i} sh:path ex:p ; sh:node ex:F ; dash:composite true . "));
        }
        let shapes = graph(&ttl);
        let model = ShapesModel::parse(&shapes);
        let iri = |local: &str| NamedNode::new_unchecked(format!("urn:ex:{local}"));
        let focus: Term = iri("root").into();
        let changes = Changes::new(vec![], vec![Triple::new(iri("root"), iri("p"), iri("n0"))]);
        let mut composite = Composite::default();
        composite
            .fields
            .insert((focus.clone(), iri("p")), vec![iri("F").into()]);
        let (out, notes) = cascade(
            &focus,
            &changes,
            &composite,
            &GraphView::new(&data),
            &GraphView::new(&shapes),
            &model,
        )?;
        assert!(notes.is_empty());
        let count = out.len();
        let all = Changes::new(vec![], [changes.removed, out].concat());
        assert!(all.apply_to(&data).unwrap().is_empty());
        Ok(count)
    }

    #[test]
    fn diamonds_remove_each_link_once() {
        let mut data = String::from("ex:n24 ex:value 1 . ");
        for i in 0..24 {
            let next = i + 1;
            data.push_str(&format!("ex:n{i} ex:p ex:left{i}, ex:right{i} . ex:left{i} ex:p ex:n{next} . ex:right{i} ex:p ex:n{next} . "));
        }
        assert_eq!(removed(&data, 1).unwrap(), 97);
    }

    #[test]
    fn repeated_properties_remove_the_whole_chain() {
        let mut data = String::from("ex:n6 ex:value 1 . ");
        for i in 0..6 {
            data.push_str(&format!("ex:n{i} ex:p ex:n{} . ", i + 1));
        }
        assert_eq!(removed(&data, 40).unwrap(), 7);
    }

    #[test]
    fn cancelled_cascade_stops_before_following_a_part() {
        let flag = Arc::new(AtomicBool::new(false));
        let budget = sparq_engine::QueryBudget::cancelled_by(flag.clone());
        let result = sparq_shacl::with_query_budget(budget, |_| {
            flag.store(true, Ordering::Relaxed);
            assert_eq!(
                removed("ex:n0 ex:value 1 .", 1).unwrap_err().message,
                "query budget exceeded (cancelled)"
            );
        });
        assert_eq!(result.unwrap_err(), "query budget exceeded (cancelled)");
    }
}
