//! Pure form-value differencing and SPARQL 1.1 Update rendering.
//! sq-wn788

use crate::changes::{render_update, Changes};
pub(crate) use crate::derive::{bare_predicate, writable_predicate};
use crate::derive::RDF_REIFIES;
use crate::field_path::parse_field_path;
use crate::{FormDescription, FormField, FormValue, Refusal, RefusalReason, TermRef};
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple};
use serde::{Deserialize, Serialize};
use sparq_core::Graph;
use std::collections::{HashMap, HashSet};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// One value added to or removed from a bare forward-predicate field. An
/// annotation is a value of `rdf:reifies`, with its reifier as the subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldValueDiff {
    /// The field path, always a bare forward predicate such as `<http://example.org/name>`.
    pub path: String,
    /// The RDF term added or removed at that path.
    pub value: TermRef,
    /// The node the field belongs to when it sits in a nested sub-form; absent
    /// for a field of the form's own focus node.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub subject: Option<TermRef>,
}

/// The editable term-level difference between two descriptions of one focus node.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FormDiff {
    /// Values present only in the edited description.
    pub added: Vec<FieldValueDiff>,
    /// Values present only in the original description.
    pub removed: Vec<FieldValueDiff>,
}

impl FormDiff {
    /// Computes the writable difference between two descriptions, including
    /// their nested sub-forms.
    ///
    /// A mismatched focus node produces an empty diff. Only fields editable in
    /// both descriptions are compared; a newly introduced editable field may
    /// contribute additions. The annotations of a removed value are not listed:
    /// [`crate::review`] removes them. Inverse, read-only, and complex-path fields are ignored
    /// ([`try_sparql_update`] refuses an edit to one instead).
    pub fn between(before: &FormDescription, after: &FormDescription) -> Self {
        let mut diff = Self::default();
        if before.focus == after.focus {
            diff.compare(Some(before), after, None);
        }
        diff
    }

    fn compare(
        &mut self,
        before: Option<&FormDescription>,
        after: &FormDescription,
        subject: Option<&TermRef>,
    ) {
        for after_field in fields(after) {
            let change = |value: &TermRef| FieldValueDiff {
                path: after_field.path.clone(),
                value: value.clone(),
                subject: subject.cloned(),
            };
            let before_values = || values_at(before, &after_field.path);
            let predicate = writable_predicate(after_field);
            if let Some(predicate) = predicate {
                let before_values = before
                    .into_iter()
                    .flat_map(fields)
                    .find(|field| writable_predicate(field) == Some(predicate))
                    .map_or(&[][..], |field| &field.values);
                for value in &after_field.values {
                    if !before_values.iter().any(|old| old.term == value.term) {
                        self.added.push(change(&value.term));
                        self.added
                            .extend(value.instance_of.as_ref().map(|class| FieldValueDiff {
                                path: format!("<{RDF_TYPE}>"),
                                value: class.clone(),
                                subject: Some(value.term.clone()),
                            }));
                    }
                }
                for value in before_values {
                    if !after_field.values.iter().any(|new| new.term == value.term) {
                        self.removed.push(change(&value.term));
                    }
                }
            }
            for value in &after_field.values {
                let prior = before_values().find(|old| old.term == value.term);
                if let Some(nested) = &value.nested {
                    let prior = prior.and_then(|old| old.nested.as_deref());
                    self.compare(prior, nested, Some(&value.term));
                }
                let annotated = prior.map_or(&[][..], |old| &old.annotations);
                let reifies = |reifier: &FormDescription| FieldValueDiff {
                    path: format!("<{RDF_REIFIES}>"),
                    value: triple_ref(&after.focus, predicate.unwrap_or_default(), &value.term),
                    subject: Some(reifier.focus.clone()),
                };
                for annotation in &value.annotations {
                    // Found by its reifier alone: it moves along with a replaced value.
                    let prior = before_values()
                        .flat_map(|old| &old.annotations)
                        .find(|old| old.focus == annotation.focus);
                    self.compare(prior, annotation, Some(&annotation.focus));
                    if predicate.is_some() && !has_reifier(annotated, annotation) {
                        self.added.push(reifies(annotation));
                    }
                }
                if predicate.is_some() {
                    self.removed.extend(
                        annotated
                            .iter()
                            .filter(|old| !has_reifier(&value.annotations, old))
                            .map(reifies),
                    );
                }
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// The values `form` has at `path`.
fn values_at<'a>(
    form: Option<&'a FormDescription>,
    path: &'a str,
) -> impl Iterator<Item = &'a FormValue> {
    form.into_iter()
        .flat_map(fields)
        .filter(move |field| field.path == path)
        .flat_map(|field| &field.values)
}

fn has_reifier(annotations: &[FormDescription], annotation: &FormDescription) -> bool {
    annotations
        .iter()
        .any(|other| other.focus == annotation.focus)
}

/// The triple a value stands for, as a triple term. When the value is no RDF term
/// the reference is none either, and [`resolve`] refuses it.
fn triple_ref(subject: &TermRef, predicate: &str, object: &TermRef) -> TermRef {
    let triple = || {
        crate::changes::triple_from_terms([
            subject.to_term()?,
            NamedNode::new(predicate).map_err(|e| e.to_string())?.into(),
            object.to_term()?,
        ])
        .ok_or_else(|| "A literal cannot be a subject".to_string())
    };
    match triple() {
        Ok(triple) => TermRef::from_term(&triple.into()),
        Err(message) => TermRef {
            kind: "triple".into(),
            value: message,
            ..TermRef::default()
        },
    }
}

/// Resolves one value change to the triple it adds or removes.
pub(crate) fn resolve(change: &FieldValueDiff, focus: &TermRef) -> Result<Triple, Refusal> {
    let subject_ref = change.subject.as_ref().unwrap_or(focus);
    let refuse = |reason, message: String| Refusal {
        path: Some(change.path.clone()),
        subject: Some(subject_ref.clone()),
        value: Some(change.value.clone()),
        ..Refusal::new(reason, message)
    };
    let subject = match subject_ref.to_term() {
        Ok(Term::NamedNode(iri)) => NamedOrBlankNode::from(iri),
        Ok(Term::BlankNode(node)) => node.into(),
        Ok(_) => {
            return Err(refuse(
                RefusalReason::InvalidTerm,
                "A literal cannot have properties".into(),
            ))
        }
        Err(message) => return Err(refuse(RefusalReason::InvalidTerm, message)),
    };
    let predicate = bare_predicate(&change.path)
        .and_then(|iri| NamedNode::new(iri).ok())
        .ok_or_else(|| {
            refuse(
                RefusalReason::InvalidPath,
                format!("{} is not one predicate IRI", change.path),
            )
        })?;
    let object = change
        .value
        .to_term()
        .map_err(|message| refuse(RefusalReason::InvalidTerm, message))?;
    Ok(Triple::new(subject, predicate, object))
}

/// Builds one SPARQL 1.1 `DELETE`/`INSERT` update for an edited form.
///
/// Returns an empty string both when nothing changed and when the edit was
/// refused. Use [`try_sparql_update`] to tell the two apart.
pub fn to_sparql_update(before: &FormDescription, after: &FormDescription) -> String {
    try_sparql_update(before, after)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Builds one SPARQL 1.1 `DELETE`/`INSERT` update for an edited form:
/// `Ok(None)` when nothing changed, `Err` when the edit cannot be written.
///
/// The build is all-or-nothing: a [`Refusal`] is returned if any changed term or
/// any editable field path cannot be rendered safely (an invalid IRI, blank-node
/// label or language tag, triple-term text that does not parse as one RDF 1.2
/// triple term, an unknown `kind`), so a deserialized [`TermRef`] or field path
/// can never splice update syntax into the request. Every editable forward
/// field's path must be a single valid `<IRI>` or a recognised complex SHACL
/// path as derive renders it.
///
/// An edit to a field that no triple of the focus node carries directly (an
/// inverse, complex-path or read-only field) is refused, not dropped. So is one that
/// drops an annotation, with its value or alone: what else the reifier says has to go
/// too, unless it annotates something else, and only the data graph tells.
///
/// SPARQL cannot name an existing blank node, so an edit that touches one that
/// `before` shows is refused here. [`crate::review`] has the data graph and can
/// select such a node by its surroundings.
pub fn try_sparql_update(
    before: &FormDescription,
    after: &FormDescription,
) -> Result<Option<String>, Refusal> {
    if before.focus != after.focus {
        return Err(Refusal::new(
            RefusalReason::FocusMismatch,
            "The two descriptions have different focus nodes",
        ));
    }
    check_paths(before)?;
    check_paths(after)?;
    if let Some(refusal) = unwritable_edits(before, after, None, None)
        .into_iter()
        .next()
    {
        return Err(refusal);
    }
    if let Some(refusal) = dropped_annotation(before, after) {
        return Err(refusal);
    }
    let diff = FormDiff::between(before, after);
    if diff.is_empty() {
        return Ok(None);
    }
    let resolve_all = |changes: &[FieldValueDiff]| {
        changes
            .iter()
            .map(|change| resolve(change, &after.focus))
            .collect::<Result<Vec<_>, _>>()
    };
    let changes = Changes::new(resolve_all(&diff.added)?, resolve_all(&diff.removed)?);

    let mut existing = HashSet::new();
    blank_labels(before, &mut existing);
    if let Some(node) = changes
        .blank_nodes()
        .into_iter()
        .find(|node| existing.contains(node.as_str()))
    {
        return Err(Refusal::new(
            RefusalReason::BlankNode,
            format!("{node} is an existing blank node; writing it needs the data graph"),
        ));
    }
    Ok(Some(render_update(&changes, &HashMap::new(), &[], None)))
}

/// A refusal when a value of `before` lost an annotation in `after`.
fn dropped_annotation(before: &FormDescription, after: &FormDescription) -> Option<Refusal> {
    fields(before).find_map(|field| {
        field.values.iter().find_map(|old| {
            let new = values_at(Some(after), &field.path).find(|new| new.term == old.term);
            let kept = new.map_or(&[][..], |new| &new.annotations);
            if old.annotations.iter().any(|a| !has_reifier(kept, a)) {
                return Some(Refusal {
                    path: Some(field.path.clone()),
                    subject: Some(before.focus.clone()),
                    value: Some(old.term.clone()),
                    ..Refusal::new(
                        RefusalReason::Annotation,
                        "Removing an annotation needs the data graph",
                    )
                });
            }
            let new = new?;
            old.sub_forms().find_map(|sub| {
                let same = new.sub_forms().find(|other| other.focus == sub.focus)?;
                dropped_annotation(sub, same)
            })
        })
    })
}

/// Every editable forward path must be the exact rendering of a valid SHACL
/// path: a single IRI (writable) or a complex path (excluded). Any other text is
/// malformed and fails the whole update, never just its field.
pub(crate) fn check_paths(form: &FormDescription) -> Result<(), Refusal> {
    for field in fields(form) {
        if field.editable && !field.inverse && parse_field_path(&field.path).is_none() {
            return Err(Refusal {
                path: Some(field.path.clone()),
                ..Refusal::new(RefusalReason::InvalidPath, "The field path is malformed")
            });
        }
        for nested in field.values.iter().flat_map(FormValue::sub_forms) {
            check_paths(nested)?;
        }
    }
    Ok(())
}

pub(crate) fn offers_class(field: &FormField, class: &TermRef) -> bool {
    writable_predicate(field).is_some()
        && field
            .instantiable
            .as_ref()
            .is_some_and(|choices| choices.classes.iter().any(|choice| choice.class == *class))
}

pub(crate) fn new_resource(data: &Graph, term: &TermRef) -> bool {
    matches!(term.kind.as_str(), "iri" | "bnode")
        && term.to_term().is_ok_and(|node| data.id_of(&node).is_none())
}

/// A draft edit whose field has disappeared from the fresh form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnavailableEdit {
    pub label: String,
    /// The typed text. Absent for a removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Leave missing fields out of both the writability check and the diff.
/// A path shown only in the implicit Other group has lost its declared field.
pub(crate) fn retain_available(
    before: &FormDescription,
    edited: &mut FormDescription,
    fresh: Option<&FormDescription>,
    unavailable: &mut Vec<UnavailableEdit>,
) {
    for group in &mut edited.groups {
        group.fields.retain_mut(|field| {
            let Some(old) = fields(before).find(|old| old.path == field.path) else {
                return true;
            };
            let current = fresh.into_iter().flat_map(fields).find(|new| {
                new.path == field.path
                    && (old.property_shape.is_none() || new.property_shape.is_some())
            });
            let prior = |term: &TermRef| old.values.iter().find(|v| v.term == *term);
            if current.is_none() && old.editable {
                let mut added = 0;
                for value in &field.values {
                    if prior(&value.term).is_none() {
                        unavailable.push(UnavailableEdit {
                            label: old.label.clone(),
                            value: Some(value.term.value.clone()),
                        });
                        added += 1;
                    }
                }
                // Pair replacements with their old values. Only unpaired removals need a row.
                let removed = old
                    .values
                    .iter()
                    .filter(|v| !field.values.iter().any(|new| new.term == v.term));
                for _ in removed.skip(added) {
                    unavailable.push(UnavailableEdit {
                        label: old.label.clone(),
                        value: None,
                    });
                }
            }
            for value in &mut field.values {
                if let Some(nested) = &mut value.nested {
                    if let Some(previous) = prior(&value.term).and_then(|v| v.nested.as_deref()) {
                        let now = current
                            .and_then(|f| f.values.iter().find(|v| v.term == value.term))
                            .and_then(|v| v.nested.as_deref());
                        retain_available(previous, nested, now, unavailable);
                    }
                }
                for annotation in &mut value.annotations {
                    let same = |a: &&FormDescription| a.focus == annotation.focus;
                    if let Some(previous) =
                        old.values.iter().flat_map(|v| &v.annotations).find(same)
                    {
                        let now = current
                            .into_iter()
                            .flat_map(|f| &f.values)
                            .flat_map(|v| &v.annotations)
                            .find(same);
                        retain_available(previous, annotation, now, unavailable);
                    }
                }
            }
            current.is_some() || !old.editable
        });
    }
}

/// When reviewing with the data, the freshly derived fields are authoritative.
/// Only a new resource can be assigned a class via the create control.
pub(crate) fn unwritable_edits(
    before: &FormDescription,
    after: &FormDescription,
    data: Option<&Graph>,
    fresh: Option<&FormDescription>,
) -> Vec<Refusal> {
    let mut out = Vec::new();
    for field in fields(after) {
        let same_path = |old: &&FormField| old.path == field.path;
        let writable = writable_predicate(field).is_some()
            && (data.is_none() || fields(before).filter(same_path).any(|old| old.editable))
            && (data.is_none()
                || fresh
                    .into_iter()
                    .flat_map(fields)
                    .filter(same_path)
                    .any(|current| writable_predicate(current).is_some()));
        let before_values = || {
            fields(before)
                .filter(same_path)
                .flat_map(|old| &old.values)
                .map(|value| &value.term)
        };
        if !writable {
            let changed = field
                .values
                .iter()
                .any(|value| !before_values().any(|old| *old == value.term))
                || before_values().any(|old| !field.values.iter().any(|new| new.term == *old))
                || values_at(Some(before), &field.path).any(|old| {
                    let new = field.values.iter().find(|new| new.term == old.term);
                    new.is_some_and(|new| {
                        old.annotations.len() != new.annotations.len()
                            || !old
                                .annotations
                                .iter()
                                .all(|a| has_reifier(&new.annotations, a))
                    })
                });
            if changed {
                out.push(Refusal {
                    path: Some(field.path.clone()),
                    subject: Some(after.focus.clone()),
                    ..Refusal::new(
                        RefusalReason::UnwritableField,
                        format!("“{}” cannot be edited in a form", field.label),
                    )
                });
            }
        }
        for value in &field.values {
            let prior = values_at(Some(before), &field.path).find(|old| old.term == value.term);
            if value.instance_of.as_ref().is_some_and(|class| {
                prior.is_some()
                    || data.is_some_and(|data| !new_resource(data, &value.term))
                    || (data.is_some()
                        && !fresh
                            .into_iter()
                            .flat_map(fields)
                            .filter(same_path)
                            .any(|current| offers_class(current, class)))
                    || !fields(before)
                        .filter(same_path)
                        .any(|old| offers_class(old, class))
            }) {
                out.push(Refusal {
                    path: Some(field.path.clone()),
                    subject: Some(after.focus.clone()),
                    value: Some(value.term.clone()),
                    ..Refusal::new(
                        RefusalReason::UnwritableField,
                        format!(
                            "Choose a class offered for a new value of “{}”",
                            field.label
                        ),
                    )
                });
            }
            let nested = prior.and_then(|old| old.nested.as_deref());
            if let (Some(prior), Some(nested)) = (nested, value.nested.as_deref()) {
                let current = values_at(fresh, &field.path)
                    .find(|old| old.term == value.term)
                    .and_then(|old| old.nested.as_deref());
                out.extend(unwritable_edits(prior, nested, data, current));
            }
            for annotation in &value.annotations {
                let prior = values_at(Some(before), &field.path)
                    .flat_map(|old| &old.annotations)
                    .find(|old| old.focus == annotation.focus);
                if let Some(prior) = prior {
                    let current = values_at(fresh, &field.path)
                        .flat_map(|old| &old.annotations)
                        .find(|old| old.focus == annotation.focus);
                    out.extend(unwritable_edits(prior, annotation, data, current));
                }
            }
        }
    }
    out
}

fn blank_labels(form: &FormDescription, out: &mut HashSet<String>) {
    let mut add = |term: &TermRef| {
        if let Ok(term) = term.to_term() {
            let mut nodes: Vec<&BlankNode> = Vec::new();
            crate::terms::blank_nodes_of(&term, &mut nodes);
            out.extend(nodes.into_iter().map(|node| node.as_str().to_string()));
        }
    };
    add(&form.focus);
    for value in fields(form).flat_map(|field| &field.values) {
        add(&value.term);
    }
    for nested in fields(form)
        .flat_map(|field| &field.values)
        .flat_map(FormValue::sub_forms)
    {
        blank_labels(nested, out);
    }
}

pub(crate) fn fields(form: &FormDescription) -> impl Iterator<Item = &FormField> {
    form.groups.iter().flat_map(|group| group.fields.iter())
}
