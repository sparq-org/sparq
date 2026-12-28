//! Checking an edited form against the data before anything is written.

use crate::cascade::{cascade, composite_fields, Composite};
use crate::changes::{write_update, ChangeSet, Changes};
use crate::derive::{pick_literal, render_path};
use crate::description::{FormDescription, Refusal, RefusalReason, TermRef, ValidationHint};
use crate::diff::{check_paths, resolve, unwritable_edits, FieldValueDiff, FormDiff};
use crate::{decorate, validate, working_copy, BlankNodeLabels, FormOptions, WidgetRegistry};
use oxrdf::{NamedNode, Term};
use serde::{Deserialize, Serialize};
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_shacl::{validate_with_model, ShapesModel, ValidationReport, ValidationResult};
use std::collections::HashMap;

/// `source_component` of the hint a field gets for a value that is no RDF term.
pub const INVALID_VALUE: &str = "urn:sparq:forms:InvalidValue";

/// An edit to one form, as a renderer holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FormEdit {
    /// The description the person started from. When given, the edit is refused
    /// as [`RefusalReason::Stale`] if the data no longer derives these values.
    #[serde(default)]
    pub before: Option<FormDescription>,
    /// The description with edited values; the unedited form when absent.
    #[serde(default)]
    pub edited: Option<FormDescription>,
    /// Further changes on top of `edited`: those of a [`crate::Suggestion`] being
    /// accepted, and the [`Review::outside`] of an earlier review.
    #[serde(default)]
    pub patch: ChangeSet,
}

/// What [`review`] does beyond validating the form.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewOptions {
    /// Validate the whole result against all shapes, and report which
    /// violations the edit causes ([`Review::guard`]).
    #[serde(default)]
    pub guard: bool,
    /// Return the form derived anew from the edited data, rather than the edited
    /// description, so that changes made outside its fields show.
    #[serde(default)]
    pub rederive: bool,
    /// Carry the edit from [`FormEdit::before`] to `edited` over to the data as it is
    /// now, for a person who keeps their edit after the data changed under it: what
    /// they did not touch stays as it is now. Implies `rederive`.
    #[serde(default)]
    pub rebase: bool,
    /// The IRI of a working copy ([`crate::working_copy`]) to write updates for.
    #[serde(default)]
    pub working_copy: Option<String>,
    /// Start from the changes that working copy holds. Implies `rederive`.
    #[serde(default)]
    pub load_working_copy: bool,
}

/// One validation result about any node of the data graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    pub focus: TermRef,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<TermRef>,
    pub source_shape: TermRef,
    pub source_component: String,
    pub severity: String,
    pub message: String,
}

/// The outcome of guard mode.
///
/// Policy: an edit is blocked by a violation the data did not have before it. A
/// violation is the same one if its focus node, path, value, shape, constraint
/// and severity are equal, so a repeated edit of an invalid value counts as new
/// while an untouched one, on this or another resource, does not. Only results
/// whose severity `sh:conformanceDisallows` names count, or `sh:Violation` when
/// the shapes graph names none; others are left to the form's own hints.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuardReport {
    /// No new blocking violation.
    pub passes: bool,
    /// The new blocking violations.
    pub new: Vec<Violation>,
    /// Blocking violations that were there before and remain.
    pub remaining: usize,
    /// Blocking violations the edit resolves.
    pub resolved: usize,
    /// Constraints the validator had to skip, which the guard therefore did not
    /// check.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub unchecked: Vec<String>,
}

/// The updates that manage a working copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkingCopyUpdates {
    /// Replaces the working copy with the current changes.
    pub save: String,
    /// Writes the changes to the default graph and deletes the working copy.
    /// Absent whenever [`Review::update`] is.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub apply: Option<String>,
    /// Deletes the working copy.
    pub discard: String,
}

/// The result of [`review`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// The edited form with `validation` for the edited data.
    pub description: FormDescription,
    /// Every triple the edit changes, including what `dash:composite` deletes.
    pub changes: ChangeSet,
    /// The changes no field of `description` carries: the patch to send with the
    /// next edit.
    pub outside: ChangeSet,
    /// The one SPARQL update that makes exactly `changes`. Absent when there is
    /// nothing to change or the edit is refused; `refusals` tells which.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub update: Option<String>,
    /// Why the edit cannot be written. Empty for an edit that can.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub refusals: Vec<Refusal>,
    /// Consequences worth telling the person about.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub notes: Vec<String>,
    /// Guard-mode outcome, when asked for.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub guard: Option<GuardReport>,
    /// Working-copy updates, when a working copy was named.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub working_copy: Option<WorkingCopyUpdates>,
}

/// Validates an edited form against `data` with the edit applied, and writes the
/// SPARQL update that would commit it. Neither graph is changed: the edit goes to
/// an overlay that shares the data graph's storage.
///
/// The form is derived again here, so `edit` cannot make a read-only field
/// writable, and a data graph that changed since is noticed. Blank-node labels
/// in `edit` must be those of `data`, as [`BlankNodeLabels::Source`] gives; a
/// label the data does not have is a new node.
///
/// # Errors
/// Returns a refusal only when there is no form to return, because `edit` is
/// about another focus node or the working copy cannot be read. Every other
/// problem is in [`Review::refusals`], next to the validated form.
pub fn review(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    form: &FormOptions,
    edit: &FormEdit,
    opts: &ReviewOptions,
) -> Result<Review, Refusal> {
    // One fork up front makes the forks below cheap.
    let data = &data.fork();
    let view = GraphView::new(data);
    let shapes_view = GraphView::new(shapes);
    let model = ShapesModel::parse(shapes);
    let registry = WidgetRegistry::dash();
    let form = FormOptions {
        blank_nodes: BlankNodeLabels::Source,
        ..form.clone()
    };
    let derive = |data: &Graph| crate::derive_raw(data, shapes, &model, focus, &form, &registry);
    let baseline = derive(data);
    let edited = edit.edited.as_ref().unwrap_or(&baseline);
    if [Some(edited), edit.before.as_ref()]
        .into_iter()
        .flatten()
        .any(|description| description.focus != baseline.focus)
    {
        return Err(Refusal::new(
            RefusalReason::FocusMismatch,
            "The edited form is about another resource",
        ));
    }

    let mut refusals = Vec::new();
    let rebase = edit.before.as_ref().filter(|_| opts.rebase);
    if edit
        .before
        .as_ref()
        .is_some_and(|before| rebase.is_none() && !same_values(before, &baseline))
    {
        refusals.push(Refusal::new(
            RefusalReason::Stale,
            "The data changed after this form was derived",
        ));
    }
    refusals.extend(check_paths(edited).err());
    let start = rebase.unwrap_or(&baseline);
    refusals.extend(unwritable_edits(start, edited, true));

    // ---- the triples the edit changes ----
    let diff = FormDiff::between(start, edited);
    let mut resolved = |changes: &[FieldValueDiff]| -> Vec<_> {
        changes
            .iter()
            .filter_map(|change| {
                resolve(change, &baseline.focus)
                    .map_err(|refusal| refusals.push(refusal))
                    .ok()
            })
            .collect()
    };
    let mut changes = Changes::new(resolved(&diff.added), resolved(&diff.removed));
    // The baseline was just derived, so a removed value the data does not have is
    // one a `TermRef` cannot represent. Never drop such an edit silently.
    if let Some(triple) = changes.removed.iter().find(|triple| {
        rebase.is_none()
            && !view.contains(
                &triple.subject.clone().into(),
                triple.predicate.as_str(),
                &triple.object,
            )
    }) {
        refusals.push(Refusal::new(
            RefusalReason::NotAddressable,
            format!("{} cannot be edited in a form", triple.object),
        ));
    }
    let working_copy = match &opts.working_copy {
        Some(iri) => Some(NamedNode::new(iri).map_err(|_| {
            Refusal::new(
                RefusalReason::InvalidTerm,
                format!("<{iri}> cannot name a working copy"),
            )
        })?),
        None => None,
    };
    let mut notes = Vec::new();
    if let Some(graph) = working_copy.as_ref().filter(|_| opts.load_working_copy) {
        let recorded = working_copy::load(data, graph)?;
        let count = recorded.len();
        let effective = recorded.effective(&view);
        if effective.len() < count {
            notes.push(format!(
                "{} drafted change(s) already hold in the data and are left out",
                count - effective.len()
            ));
        }
        changes = effective.then(changes);
    }
    match Changes::from_set(&edit.patch) {
        Ok(patch) => changes = changes.then(patch),
        Err(refusal) => refusals.push(refusal),
    }
    let mut direct = changes.effective(&view);
    let mut patch = edit.patch.clone();
    drop_unused_nodes(&view, &mut direct, &mut patch);
    let mut composite = Composite::new();
    composite_fields(&baseline, &mut composite);
    let (parts, part_notes) = cascade(&direct, &composite, &view, &shapes_view, &model);
    notes.extend(part_notes);
    let mut removed = direct.removed.clone();
    removed.extend(parts);
    let changes = Changes::new(direct.added.clone(), removed);

    // ---- the edited data, as an overlay ----
    let after = match changes.apply_to(data) {
        Ok(after) => after,
        Err(message) => {
            refusals.push(Refusal::new(RefusalReason::InvalidTerm, message));
            data.fork()
        }
    };
    let (mut description, outside) = if opts.rederive || opts.rebase || opts.load_working_copy {
        let fresh = derive(&after);
        let diff = FormDiff::between(&baseline, &fresh);
        let carried = |changes: &[FieldValueDiff]| {
            changes
                .iter()
                .filter_map(|change| resolve(change, &baseline.focus).ok())
                .collect::<Vec<_>>()
        };
        let fields = Changes::new(carried(&diff.added), carried(&diff.removed));
        // What follows from the fields need not be carried either, and must not be:
        // it would still apply after the person has undone the edit.
        let (implied, _) = cascade(&fields, &composite, &view, &shapes_view, &model);
        let rest = Changes {
            added: without(&direct.added, &fields.added),
            removed: without(&without(&direct.removed, &fields.removed), &implied),
        };
        (fresh, rest.to_set())
    } else {
        (edited.clone(), patch)
    };
    decorate::attach(&mut description, &after, shapes, &model);
    validate::attach(&mut description, &after, shapes, &model);
    for refusal in &refusals {
        mark(&mut description, refusal);
    }

    // ---- the updates ----
    let mut update = None;
    if refusals.is_empty() && !changes.is_empty() {
        match write_update(data, &changes, None) {
            Ok(text) => update = Some(text),
            Err(refusal) => refusals.push(refusal),
        }
    }
    let working_copy = match working_copy {
        Some(graph) if refusals.is_empty() => {
            let recorded = Changes::new(working_copy::record(&graph, focus, &direct), Vec::new());
            match write_update(data, &recorded, Some(&graph)) {
                Ok(insert) => {
                    let discard = format!("DROP SILENT GRAPH {graph}");
                    Some(WorkingCopyUpdates {
                        save: format!("{discard} ;\n{insert}"),
                        apply: update.as_ref().map(|text| format!("{text} ;\n{discard}")),
                        discard,
                    })
                }
                Err(refusal) => {
                    refusals.push(refusal);
                    None
                }
            }
        }
        _ => None,
    };
    let guard = opts.guard.then(|| {
        guard(
            &model,
            &validate_with_model(data, &model),
            &validate_with_model(&after, &model),
        )
    });
    Ok(Review {
        description,
        changes: changes.to_set(),
        outside,
        update,
        refusals,
        notes,
        guard,
        working_copy,
    })
}

/// Drops the class of a new unnamed node that no longer has a place: once a created
/// part is taken out of the form again, its `rdf:type` in the patch is all that is
/// left of it.
fn drop_unused_nodes(data: &GraphView, changes: &mut Changes, patch: &mut ChangeSet) {
    const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let is_unused = |node: &Term| {
        matches!(node, Term::BlankNode(_))
            && data.graph().id_of(node).is_none()
            && changes.added.iter().all(|triple| {
                triple.object != *node
                    && (Term::from(triple.subject.clone()) != *node
                        || triple.predicate.as_str() == RDF_TYPE)
            })
    };
    let mut unused: Vec<Term> = Vec::new();
    for triple in &changes.added {
        let node = Term::from(triple.subject.clone());
        if is_unused(&node) {
            unused.push(node);
        }
    }
    changes
        .added
        .retain(|triple| !unused.contains(&triple.subject.clone().into()));
    patch.added.retain(|triple| {
        !triple
            .subject
            .to_term()
            .is_ok_and(|node| unused.contains(&node))
    });
}

/// Whether two derivations show the same values, whatever their order.
fn same_values(a: &FormDescription, b: &FormDescription) -> bool {
    fn rows(form: &FormDescription, prefix: &str, out: &mut Vec<String>) {
        for field in crate::diff::fields(form) {
            // An empty field is a row too: a shape edit can add or drop one.
            let shape = field.property_shape.as_ref().map(|shape| &shape.value);
            let head = format!("{prefix}{:?}{}", shape, field.path);
            out.push(head.clone());
            for value in &field.values {
                let row = format!("{head} {:?}", value.term);
                if let Some(nested) = &value.nested {
                    rows(nested, &format!("{row}/"), out);
                }
                for annotation in &value.annotations {
                    let row = format!("{row}~{:?}", annotation.focus);
                    rows(annotation, &format!("{row}/"), out);
                    out.push(row);
                }
                out.push(row);
            }
        }
    }
    let sorted = |form| {
        let mut out = Vec::new();
        rows(form, "", &mut out);
        out.sort_unstable();
        out
    };
    a.shape == b.shape && sorted(a) == sorted(b)
}

fn without(all: &[oxrdf::Triple], known: &[oxrdf::Triple]) -> Vec<oxrdf::Triple> {
    all.iter()
        .filter(|triple| !known.contains(triple))
        .cloned()
        .collect()
}

/// Shows a refusal about one value at its field, like a validation result.
fn mark(form: &mut FormDescription, refusal: &Refusal) {
    let Some(path) = &refusal.path else { return };
    let here = refusal
        .subject
        .as_ref()
        .is_none_or(|subject| *subject == form.focus);
    let hint = ValidationHint {
        source_component: INVALID_VALUE.into(),
        message: refusal.message.clone(),
        value: refusal.value.clone(),
        severity: "http://www.w3.org/ns/shacl#Violation".into(),
        suggestions: Vec::new(),
    };
    for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
        if here && field.path == *path {
            field.validation.push(hint);
            return;
        }
    }
    for nested in form
        .groups
        .iter_mut()
        .flat_map(|group| &mut group.fields)
        .flat_map(|field| &mut field.values)
        .flat_map(|value| value.sub_forms_mut())
    {
        mark(nested, refusal);
    }
}

fn guard(model: &ShapesModel, before: &ValidationReport, after: &ValidationReport) -> GuardReport {
    let blocks = |result: &&ValidationResult| match model.conformance_disallows() {
        Some(severities) => severities.contains(&result.severity),
        None => result.severity == "http://www.w3.org/ns/shacl#Violation",
    };
    let key = |result: &ValidationResult| {
        (
            result.focus_node.clone(),
            result.path.as_ref().map(render_path),
            result.value.clone(),
            result.source_shape.clone(),
            result.source_component.clone(),
            result.source_constraint.clone(),
            result.severity.clone(),
        )
    };
    // A multiset: one shape can report the same key twice.
    let mut known: HashMap<_, usize> = HashMap::new();
    let mut old = 0;
    for result in before.results.iter().filter(blocks) {
        *known.entry(key(result)).or_default() += 1;
        old += 1;
    }
    let mut remaining = 0;
    let mut new = Vec::new();
    for result in after.results.iter().filter(blocks) {
        match known.get_mut(&key(result)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                remaining += 1;
            }
            _ => new.push(Violation {
                focus: TermRef::from_term(&result.focus_node),
                path: result.path.as_ref().map(render_path),
                value: result.value.as_ref().map(TermRef::from_term),
                source_shape: TermRef::from_term(&result.source_shape),
                source_component: result.source_component.clone(),
                severity: result.severity.clone(),
                message: pick_literal(result.messages.clone())
                    .unwrap_or_else(|| result.default_message.clone()),
            }),
        }
    }
    let mut unchecked: Vec<String> = after
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    unchecked.sort_unstable();
    unchecked.dedup();
    GuardReport {
        passes: new.is_empty(),
        new,
        remaining,
        resolved: old - remaining,
        unchecked,
    }
}
