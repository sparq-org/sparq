//! Attaches live SHACL results to a form description.

use crate::cascade::{composite_fields, Composite};
use crate::derive::{pick_literal, render_path};
use crate::description::{FormDescription, TermRef, ValidationHint};
use crate::suggest::Suggester;
use crate::Mode;
use oxrdf::Term;
use sparq_core::Graph;
use sparq_shacl::{validate_focus_nodes, ShapesModel, ValidationResult};

/// Validates every node the form describes over `data` and attaches the results.
/// The values shown stay as they are; only `validation` vectors are replaced.
/// Blank-node labels must be those of `data` and `shapes`.
pub(crate) fn attach(
    form: &mut FormDescription,
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
) {
    let mut nodes = Vec::new();
    let mut chosen = Vec::new();
    collect(form, model, &mut nodes, &mut chosen);
    let report = validate_focus_nodes(data, model, &nodes, &chosen);
    let mut composite = Composite::new();
    composite_fields(form, &mut composite);
    let mut suggester =
        (form.mode == Mode::Edit).then(|| Suggester::new(data, shapes, model, composite));
    place(form, &report.results, &mut suggester);
}

/// The form's nodes, and the shape each (sub-)form was derived against.
fn collect(
    form: &mut FormDescription,
    model: &ShapesModel,
    nodes: &mut Vec<Term>,
    chosen: &mut Vec<(usize, Term)>,
) {
    form.validation.clear();
    if let Ok(node) = form.focus.to_term() {
        let shape = form.shape.as_ref().and_then(|shape| shape.to_term().ok());
        if let Some(index) = shape.and_then(|shape| model.by_node(&shape)) {
            chosen.push((index, node.clone()));
        }
        nodes.push(node);
    }
    for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
        field.validation.clear();
        for nested in field
            .values
            .iter_mut()
            .filter_map(|value| value.nested.as_deref_mut())
        {
            collect(nested, model, nodes, chosen);
        }
    }
}

fn place(
    form: &mut FormDescription,
    results: &[ValidationResult],
    suggester: &mut Option<Suggester>,
) {
    let focus = form.focus.to_term().ok();
    for result in results
        .iter()
        .filter(|result| Some(&result.focus_node) == focus.as_ref())
    {
        let path = result.path.as_ref().map(render_path);
        let field = form
            .groups
            .iter_mut()
            .flat_map(|group| &mut group.fields)
            .find(|field| {
                field.editable
                    && field.property_shape.is_some()
                    && Some(&field.path) == path.as_ref()
            });
        let hint = ValidationHint {
            source_component: result.source_component.clone(),
            message: pick_literal(result.messages.clone())
                .unwrap_or_else(|| result.default_message.clone()),
            value: result.value.as_ref().map(TermRef::from_term),
            severity: result.severity.clone(),
            suggestions: suggester
                .as_mut()
                .map(|suggester| suggester.suggest(result, field.as_deref()))
                .unwrap_or_default(),
        };
        match field {
            Some(field) => field.validation.push(hint),
            None => form.validation.push(hint),
        }
    }
    for nested in form
        .groups
        .iter_mut()
        .flat_map(|group| &mut group.fields)
        .flat_map(|field| &mut field.values)
        .filter_map(|value| value.nested.as_deref_mut())
    {
        place(nested, results, suggester);
    }
}
