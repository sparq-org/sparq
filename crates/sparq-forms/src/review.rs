//! Checking an edited form against the data before anything is written.

use crate::cascade::{cascade, composite_fields, Composite};
use crate::changes::{write_update, ChangeSet, Changes, TripleRef};
use crate::derive::{pick_literal, render_path};
use crate::description::{FormDescription, Refusal, RefusalReason, TermRef, ValidationHint};
use crate::diff::{
    check_paths, fields, new_resource, offers_class, resolve, unwritable_edits, FieldValueDiff,
    FormDiff,
};
use crate::{decorate, validate, working_copy, BlankNodeLabels, FormOptions, WidgetRegistry};
use oxrdf::{NamedNode, Term};
use serde::{Deserialize, Serialize};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_shacl::view::GraphView;
use sparq_shacl::{validate_with_model, ShapesModel, ValidationReport, ValidationResult};
use std::collections::{HashMap, HashSet};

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
    /// During rebase, changes left out because their field, or the value they are about,
    /// no longer exists.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub unavailable: Vec<crate::UnavailableEdit>,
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
/// Returns a refusal if the focus differs, the working copy cannot be read or
/// the query budget runs out. Other problems appear in [`Review::refusals`]
/// beside the validated form.
pub fn review(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    form: &FormOptions,
    edit: &FormEdit,
    opts: &ReviewOptions,
) -> Result<Review, Refusal> {
    sparq_shacl::with_query_budget(decorate::budget(), |_| {
        let context = Context::new(data, shapes, focus, form);
        let mut baseline = context.derive(&context.data)?;
        if edit.before.is_some() && !opts.rebase {
            decorate::attach(&mut baseline, &context.data, shapes, &context.model);
        }
        review_inner(&context, baseline, edit, opts, Input::Draft).map(|(result, _)| result)
    })
    .map_err(|message| Refusal::new(RefusalReason::TooLarge, message))?
}

/// Reviews a standalone set of changes to an edit form, including a suggestion
/// copied from a description. Returns the guard review and all blocking results
/// after the edit. The caller decides whether to enforce the guard.
///
/// Unlike a renderer's patch, these triples have no accompanying edited fields.
/// Check them against the actual form and resolve its display labels here.
/// A stale review describes the current data and carries no update.
///
/// # Errors
/// Returns a refusal for malformed changes, a different focus or an exhausted
/// budget. As with [`review`], check [`Review::refusals`] before writing.
pub fn review_changes(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    form: &FormOptions,
    based_on: Option<&FormDescription>,
    changes: ChangeSet,
) -> Result<(Review, Vec<Violation>), Refusal> {
    review_patch(data, shapes, focus, form, based_on, changes, None)
}

/// Like [`review_changes`], with the caller's additional limits and a nonblocking
/// guard. If whole-graph validation exceeds the budget, [`Review::guard`] is
/// absent, [`Review::notes`] explains why and no partial results are returned.
///
/// # Errors
/// As for [`review_changes`] until the guard starts.
pub fn review_changes_with_optional_guard(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    form: &FormOptions,
    based_on: Option<&FormDescription>,
    changes: ChangeSet,
    budget: QueryBudget,
) -> Result<(Review, Vec<Violation>), Refusal> {
    review_patch(data, shapes, focus, form, based_on, changes, Some(budget))
}

fn review_patch(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    form: &FormOptions,
    based_on: Option<&FormDescription>,
    mut changes: ChangeSet,
    optional: Option<QueryBudget>,
) -> Result<(Review, Vec<Violation>), Refusal> {
    let renamed = form.blank_nodes == BlankNodeLabels::Renamed;
    let prepare =
        |limits: &QueryBudget| {
            let context = Context::new(data, shapes, focus, form);
            let baseline = context.derive(&context.data)?;
            let mut current = baseline.clone();
            decorate::attach(&mut current, &context.data, shapes, &context.model);
            validate::attach(&mut current, &context.data, shapes, &context.model);
            let names = if renamed {
                crate::derive::rename_blank_nodes(&mut current)
            } else {
                HashMap::new()
            };
            if based_on.is_some_and(|before| before.focus != current.focus) {
                return Err(focus_mismatch());
            }
            let mut stale = based_on.is_some_and(|before| !same_values(before, &current));
            let suggested = offered(&current, &changes);
            let parsed = Changes::from_set(&changes)?;
            if !stale && renamed {
                resolve_labels(&mut changes, &parsed, names, data, shapes);
            }
            let view = GraphView::new(data);
            for triple in &changes.removed {
                if stale {
                    break;
                }
                let triple = crate::changes::to_triple(triple)?;
                stale = !view.contains(
                    &triple.subject.into(),
                    triple.predicate.as_str(),
                    &triple.object,
                );
            }
            if stale {
                changes = ChangeSet::default();
            }
            let edit = FormEdit {
                patch: changes,
                ..FormEdit::default()
            };
            let opts = ReviewOptions {
                rederive: true,
                ..ReviewOptions::default()
            };
            let (mut result, after) = review_inner(&context, baseline, &edit, &opts, Input::Patch)?;
            if stale {
                result.refusals.push(stale_edit());
            } else if result.refusals.is_empty()
                && !suggested
                && (!result.outside.removed.is_empty()
                    || result.outside.added.iter().any(|triple| {
                        created_value(data, &mut result.description, triple).is_none()
                    }))
            {
                return Err(Refusal::new(
                    RefusalReason::UnwritableField,
                    "A read-only field or a triple outside this form cannot be edited",
                ));
            }
            Ok((result, context.model, after, limits.clone()))
        };
    // Both phases use the same deadline. A guard failure must never mask a
    // failure of the edit itself or leave a partial list of violations.
    let exhausted = |message| Refusal::new(RefusalReason::TooLarge, message);
    let prepare_form = || sparq_shacl::with_query_budget(decorate::budget(), prepare);
    let prepared = match &optional {
        Some(budget) => {
            sparq_shacl::with_query_budget(budget.clone(), |_| prepare_form()).map_err(exhausted)?
        }
        None => prepare_form(),
    };
    let (mut result, model, after, budget) = prepared.map_err(exhausted)??;
    let mut all = Vec::new();
    match sparq_shacl::with_query_budget(budget, |_| {
        guard(
            &model,
            &validate_with_model(data, &model),
            &validate_with_model(&after, &model),
            Some(&mut all),
        )
    }) {
        Ok(report) => result.guard = Some(report),
        Err(message) if optional.is_some() => {
            all.clear();
            result
                .notes
                .push(format!("Guard check could not be completed: {message}"));
        }
        Err(message) => return Err(exhausted(message)),
    }
    if renamed {
        let mut names = crate::derive::rename_blank_nodes(&mut result.description);
        let new = result.guard.iter_mut().flat_map(|guard| &mut guard.new);
        for violation in all.iter_mut().chain(new) {
            crate::derive::normalize_ref(&mut violation.focus, &mut names);
            crate::derive::normalize_ref(&mut violation.source_shape, &mut names);
            if let Some(term) = &mut violation.value {
                crate::derive::normalize_ref(term, &mut names);
            }
        }
    }
    Ok((result, all))
}

/// Only labels in the description can name existing nodes.
fn resolve_labels(
    changes: &mut ChangeSet,
    parsed: &Changes,
    names: HashMap<String, String>,
    data: &Graph,
    shapes: &Graph,
) {
    let mut source: HashMap<_, _> = names.into_iter().map(|(a, b)| (b, a)).collect();
    let reserved: HashSet<_> = parsed.blank_nodes().into_iter().collect();
    let mut next = 0;
    let mut fresh = || loop {
        let blank = oxrdf::BlankNode::new_unchecked(format!("new{next}"));
        next += 1;
        if reserved.contains(&blank) {
            continue;
        }
        let node = Term::BlankNode(blank.clone());
        if [data, shapes].iter().all(|graph| {
            graph.id_of(&node).is_none()
                && graph
                    .named()
                    .iter()
                    .all(|(name, g)| name != &node && g.id_of(&node).is_none())
        }) {
            break blank.into_string();
        }
    };
    for term in changes.refs_mut() {
        term.map_blank_nodes(|label| {
            source
                .entry(label.to_owned())
                .or_insert_with(&mut fresh)
                .clone()
        });
    }
}

/// A declared repair can include changes outside the fields. Only the server's
/// own suggestion can establish that, never one supplied in `based_on`.
fn offered(form: &FormDescription, changes: &ChangeSet) -> bool {
    let hints = form
        .validation
        .iter()
        .chain(fields(form).flat_map(|f| &f.validation));
    hints
        .flat_map(|hint| &hint.suggestions)
        .any(|s| s.changes == *changes)
        || fields(form)
            .flat_map(|field| &field.values)
            .flat_map(|value| value.sub_forms())
            .any(|nested| offered(nested, changes))
}

/// Find the new resource for which the field offers this class.
fn created_value<'a>(
    data: &Graph,
    form: &'a mut FormDescription,
    triple: &TripleRef,
) -> Option<&'a mut crate::FormValue> {
    if triple.predicate != oxrdf::vocab::rdf::TYPE.as_str() {
        return None;
    }
    for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
        let offered = offers_class(field, &triple.object);
        for value in &mut field.values {
            if offered && value.term == triple.subject && new_resource(data, &value.term) {
                return Some(value);
            }
            for sub in value.sub_forms_mut() {
                if let Some(found) = created_value(data, sub, triple) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn focus_mismatch() -> Refusal {
    Refusal::new(
        RefusalReason::FocusMismatch,
        "The edited form is about another resource",
    )
}

fn stale_edit() -> Refusal {
    Refusal::new(
        RefusalReason::Stale,
        "The data changed after this form was derived",
    )
}

/// Parse the shapes once for both sides of a review.
struct Context<'a> {
    data: Graph,
    shapes: &'a Graph,
    focus: &'a Term,
    model: ShapesModel,
    registry: WidgetRegistry,
    form: FormOptions,
}

impl<'a> Context<'a> {
    fn new(data: &Graph, shapes: &'a Graph, focus: &'a Term, form: &FormOptions) -> Self {
        Self {
            data: data.fork(),
            shapes,
            focus,
            model: ShapesModel::parse(shapes),
            registry: WidgetRegistry::dash(),
            form: FormOptions {
                blank_nodes: BlankNodeLabels::Source,
                ..form.clone()
            },
        }
    }

    fn derive(&self, data: &Graph) -> Result<FormDescription, Refusal> {
        let (form, stopped) = crate::derive_raw(
            data,
            self.shapes,
            &self.model,
            self.focus,
            &self.form,
            &self.registry,
        );
        match stopped {
            None => Ok(form),
            Some(message) => Err(Refusal::new(RefusalReason::TooLarge, message)),
        }
    }
}

enum Input {
    Draft,
    Patch,
}

fn review_inner(
    context: &Context,
    baseline: FormDescription,
    edit: &FormEdit,
    opts: &ReviewOptions,
    input: Input,
) -> Result<(Review, Graph), Refusal> {
    let data = &context.data;
    let (shapes, focus, model) = (context.shapes, context.focus, &context.model);
    let view = GraphView::new(data);
    let shapes_view = GraphView::new(shapes);
    let edited = edit.edited.as_ref().unwrap_or(&baseline);
    if [Some(edited), edit.before.as_ref()]
        .into_iter()
        .flatten()
        .any(|description| description.focus != baseline.focus)
    {
        return Err(focus_mismatch());
    }

    let mut refusals = Vec::new();
    let rebase = edit.before.as_ref().filter(|_| opts.rebase);
    if edit
        .before
        .as_ref()
        .is_some_and(|before| rebase.is_none() && !same_values(before, &baseline))
    {
        refusals.push(stale_edit());
    }
    let mut unavailable = Vec::new();
    let carried = rebase.map(|before| {
        let mut draft = edited.clone();
        unavailable = crate::diff::take_unavailable(before, &mut draft, &baseline);
        draft
    });
    let edited = carried.as_ref().unwrap_or(edited);
    refusals.extend(check_paths(edited).err());
    let start = rebase.unwrap_or(&baseline);
    refusals.extend(unwritable_edits(start, edited, Some(data), Some(&baseline)));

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
    let mut patch = edit.patch.clone();
    match Changes::from_set(&patch) {
        Ok(mut next) => {
            if matches!(input, Input::Patch) {
                crate::cascade::move_annotations(&mut next, &view)?;
            } else {
                let count = next.removed.len();
                if !drop_done(&view, &changes, &mut next, &mut patch) {
                    // An outside repair can go stale without any visible field changing.
                    refusals.push(stale_edit());
                }
                if next.removed.len() < count {
                    notes.push(format!(
                        "{} removal(s) of a repair already hold in the data and are left out",
                        count - next.removed.len()
                    ));
                }
            }
            changes = changes.then(next);
        }
        Err(refusal) => refusals.push(refusal),
    }
    let mut direct = changes.effective(&view);
    if matches!(input, Input::Draft) {
        drop_unused_nodes(&view, &mut direct, &mut patch);
    }
    let mut composite = Composite::default();
    composite_fields(&baseline, &mut composite);
    let (parts, part_notes) = cascade(focus, &direct, &composite, &view, &shapes_view, model)?;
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
        let mut fresh = context.derive(&after)?;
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
        let (implied, _) = cascade(focus, &fields, &composite, &view, &shapes_view, model)?;
        let rest = Changes {
            added: without(&direct.added, &fields.added),
            removed: without(&without(&direct.removed, &fields.removed), &implied),
        };
        let mut outside = rest.to_set();
        if matches!(input, Input::Draft) {
            // Undoing creation must undo the type too, even after a rederivation.
            outside.added.retain(|triple| {
                let Some(value) = created_value(data, &mut fresh, triple) else {
                    return true;
                };
                if value.instance_of.is_some() {
                    return true;
                }
                value.instance_of = Some(triple.object.clone());
                false
            });
        }
        (fresh, outside)
    } else {
        (edited.clone(), patch)
    };
    decorate::attach(&mut description, &after, shapes, model);
    validate::attach(&mut description, &after, shapes, model);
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
            model,
            &validate_with_model(data, model),
            &validate_with_model(&after, model),
            None,
        )
    });
    Ok((
        Review {
            description,
            changes: changes.to_set(),
            outside,
            update,
            refusals,
            unavailable,
            notes,
            guard,
            working_copy,
        },
        after,
    ))
}

/// Drops the removals of a repair that somebody else has made as well. False if one is
/// left that cannot be made: it belongs to a replacement, and the new value would stand
/// beside whatever has taken the place of the old one.
fn drop_done(data: &GraphView, form: &Changes, next: &mut Changes, patch: &mut ChangeSet) -> bool {
    let present = |triple: &oxrdf::Triple| {
        data.contains(
            &triple.subject.clone().into(),
            triple.predicate.as_str(),
            &triple.object,
        )
    };
    let missing = |triple: &oxrdf::Triple| !form.added.contains(triple) && !present(triple);
    let (done, blocked): (Vec<_>, Vec<_>) = next
        .removed
        .iter()
        .filter(|triple| missing(triple))
        .cloned()
        .partition(|old| {
            !next.added.iter().any(|new| {
                new.subject == old.subject && new.predicate == old.predicate && !present(new)
            })
        });
    next.removed.retain(|triple| !done.contains(triple));
    patch.removed.retain(|triple| {
        !crate::changes::to_triple(triple).is_ok_and(|triple| done.contains(&triple))
    });
    blocked.is_empty()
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
    fn ordered<'a, T: 'a, K: Ord>(
        iter: impl Iterator<Item = &'a T>,
        key: impl Fn(&'a T) -> K,
    ) -> Vec<&'a T> {
        let mut items: Vec<_> = iter.collect();
        crate::sort::sort_by_key(&mut items, |item| key(item));
        items
    }
    fn values_match(a: &[crate::FormValue], b: &[crate::FormValue]) -> bool {
        let left = ordered(a.iter(), |value| &value.term);
        let right = ordered(b.iter(), |value| &value.term);
        left.len() == right.len()
            && left.into_iter().zip(right).all(|(a, b)| {
                let left = ordered(a.sub_forms(), |form| &form.focus);
                let right = ordered(b.sub_forms(), |form| &form.focus);
                a.term == b.term
                    && a.label == b.label
                    && left.len() == right.len()
                    && left.into_iter().zip(right).all(|(a, b)| same_values(a, b))
            })
    }
    fn fields_match(a: &crate::FormField, b: &crate::FormField) -> bool {
        a.path == b.path
            && a.property_shape == b.property_shape
            && values_match(&a.values, &b.values)
            && match (&a.computed, &b.computed) {
                (None, None) => true,
                (Some(a), Some(b)) => values_match(&a.values, &b.values),
                _ => false,
            }
    }
    let left = ordered(fields(a), |field| (&field.path, &field.property_shape));
    let right = ordered(fields(b), |field| (&field.path, &field.property_shape));
    a.focus == b.focus
        && a.shape == b.shape
        && a.label == b.label
        && left.len() == right.len()
        && left.into_iter().zip(right).all(|(a, b)| fields_match(a, b))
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

fn guard(
    model: &ShapesModel,
    before: &ValidationReport,
    after: &ValidationReport,
    mut violations: Option<&mut Vec<Violation>>,
) -> GuardReport {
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
        let violation = || Violation {
            focus: TermRef::from_term(&result.focus_node),
            path: result.path.as_ref().map(render_path),
            value: result.value.as_ref().map(TermRef::from_term),
            source_shape: TermRef::from_term(&result.source_shape),
            source_component: result.source_component.clone(),
            severity: result.severity.clone(),
            message: pick_literal(result.messages.clone())
                .unwrap_or_else(|| result.default_message.clone()),
        };
        if let Some(all) = &mut violations {
            all.push(violation());
        }
        match known.get_mut(&key(result)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                remaining += 1;
            }
            _ => new.push(violation()),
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
