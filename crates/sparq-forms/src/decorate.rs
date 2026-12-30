//! What a form shows beside the asserted values: `sh:values` results and display
//! labels. Both follow from the data, so they are attached to a derived or an
//! edited form afterwards, and never part of an edit.

use crate::derive::{pick_literal, sh, target_of, MAX_TEXT, RDFS_LABEL};
use crate::description::{ComputedValues, FormDescription, FormValue, TermRef};
use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_shacl::view::GraphView;
use sparq_shacl::{NodeExpressions, Path, Scope, ShapesModel};
use std::collections::HashMap;

/// Work bounds: values listed per field, and expressions evaluated per form.
const MAX_COMPUTED_VALUES: usize = 100;
const MAX_EVALUATIONS: usize = 200;

/// A shapes graph is untrusted, so its queries share these bounds per form. wasm32
/// has no clock.
pub(crate) fn budget() -> QueryBudget {
    QueryBudget {
        max_rows: Some(100_000),
        max_bytes: Some(64 << 20),
        #[cfg(not(target_arch = "wasm32"))]
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
        ..QueryBudget::default()
    }
}

/// Replaces every label and computed value of `form` by what `data` gives now.
/// Blank-node labels must be those of `data` and `shapes`.
pub(crate) fn attach(
    form: &mut FormDescription,
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
) {
    Decorator {
        graph: data,
        labels: Labels::new(GraphView::new(data), GraphView::new(shapes), model),
        text: 0,
        shapes,
        expressions: None,
        evaluations: 0,
    }
    .form(form);
}

struct Decorator<'a> {
    graph: &'a Graph,
    shapes: &'a Graph,
    labels: Labels<'a>,
    /// The bytes of the labels so far, against [`MAX_TEXT`].
    text: usize,
    /// Parses the shapes graph, so only made for a form that needs it.
    expressions: Option<NodeExpressions<'a>>,
    evaluations: usize,
}

impl Decorator<'_> {
    fn form(&mut self, form: &mut FormDescription) {
        let focus = form.focus.to_term().ok();
        form.label = self.label(&form.focus, form.shape.as_ref());
        for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
            let shape = field.property_shape.as_ref().map(TermRef::to_term);
            field.computed = match (&focus, shape) {
                (Some(focus), Some(Ok(shape))) => self.computed(focus, &shape),
                _ => None,
            };
            for value in &mut field.values {
                value.sub_forms_mut().for_each(|sub| self.form(sub));
                let shape = value.nested.as_ref().and_then(|sub| sub.shape.as_ref());
                value.label = self.label(&value.term, shape);
            }
        }
    }

    /// The label of `node`, or `None` once the labels are too much text or the time is up.
    fn label(&mut self, node: &TermRef, shape: Option<&TermRef>) -> Option<String> {
        if self.text > MAX_TEXT || sparq_shacl::with_query_budget(Default::default(), |_| ()).is_err() {
            return None;
        }
        let label = self.labels.of(node, shape)?;
        self.text = self.text.saturating_add(label.len());
        (self.text <= MAX_TEXT).then_some(label)
    }

    fn computed(&mut self, focus: &Term, property: &Term) -> Option<ComputedValues> {
        let expression = GraphView::new(self.shapes).object(property, &sh("values"))?;
        if self.evaluations == MAX_EVALUATIONS {
            return Some(ComputedValues {
                error: Some("This form has too many computed fields to evaluate them all".into()),
                ..Default::default()
            });
        }
        self.evaluations += 1;
        let result = self
            .expressions
            .get_or_insert_with(|| NodeExpressions::new(self.shapes).with_budget(budget()))
            .eval(self.graph, &expression, focus, &Scope::default());
        Some(match result {
            Ok(terms) => ComputedValues {
                values: terms
                    .iter()
                    .take(MAX_COMPUTED_VALUES)
                    .map(|term| {
                        let term = TermRef::from_term(term);
                        FormValue {
                            label: self.label(&term, None),
                            term,
                            ..Default::default()
                        }
                    })
                    .collect(),
                cut: terms.len() > MAX_COMPUTED_VALUES,
                error: None,
            },
            Err(message) => ComputedValues {
                error: Some(message),
                ..Default::default()
            },
        })
    }
}

/// Display labels, looked up once per node.
struct Labels<'a> {
    data: GraphView<'a>,
    shapes: GraphView<'a>,
    model: &'a ShapesModel,
    /// The label paths of each shape that has any, by shape index.
    roles: Vec<(usize, Vec<&'a Path>)>,
    known: HashMap<Term, Option<String>>,
}

impl<'a> Labels<'a> {
    fn new(data: GraphView<'a>, shapes: GraphView<'a>, model: &'a ShapesModel) -> Self {
        let roles = model
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, shape)| shape.path.is_none() && !shape.deactivated)
            .map(|(index, shape)| (index, crate::derive::label_paths(&shapes, model, shape)))
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        Labels {
            data,
            shapes,
            model,
            roles,
            known: HashMap::new(),
        }
    }

    /// The label of `node`, which is shown against `shape`. None for a literal.
    fn of(&mut self, node: &TermRef, shape: Option<&TermRef>) -> Option<String> {
        if !matches!(node.kind.as_str(), "iri" | "bnode") {
            return None;
        }
        let node = node.to_term().ok()?;
        let shown = shape
            .and_then(|shape| shape.to_term().ok())
            .and_then(|shape| self.model.by_node(&shape));
        let from_shown = self
            .roles
            .iter()
            .find(|(index, _)| Some(*index) == shown)
            .and_then(|(_, paths)| self.first(&node, paths));
        if from_shown.is_some() {
            return from_shown;
        }
        if let Some(known) = self.known.get(&node) {
            return known.clone();
        }
        let label = self
            .roles
            .iter()
            .filter(|(index, _)| {
                let shape = &self.model.shapes[*index];
                target_of(&self.data, &self.shapes, shape, &node).is_some()
            })
            .find_map(|(_, paths)| self.first(&node, paths))
            .or_else(|| pick_literal(self.data.objects(&node, RDFS_LABEL)))
            .or_else(|| pick_literal(self.shapes.objects(&node, RDFS_LABEL)));
        self.known.insert(node, label.clone());
        label
    }

    fn first(&self, node: &Term, paths: &[&Path]) -> Option<String> {
        paths
            .iter()
            .find_map(|path| pick_literal(path.values(&self.data, node)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_label_is_shown_a_limited_number_of_times() {
        let graph = |ttl: &str| Graph::load_str(ttl, "turtle").unwrap();
        let shapes = graph("@prefix sh: <http://www.w3.org/ns/shacl#> . <urn:S> sh:targetNode <urn:a> .");
        let labels = |values: usize| {
            let label = "x".repeat(160_000);
            let values = (0..values).map(|i| format!("<urn:a> <urn:p> <urn:{i}> . <urn:{i}> <{RDFS_LABEL}> '{label}' . "));
            let data = graph(&values.collect::<String>());
            let focus = oxrdf::NamedNode::new_unchecked("urn:a").into();
            let form = crate::derive_form(&data, &shapes, &focus, &Default::default());
            let values = form.groups.iter().flat_map(|g| &g.fields).flat_map(|f| &f.values);
            values.filter(|value| value.label.is_some()).count()
        };
        assert_eq!(labels(20), 20);
        assert!((40..80).contains(&labels(80)));
    }
}
