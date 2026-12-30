// sq-lsp7k.1.1 (forms F1): single-source the crate overview from README.md
// so crates.io and the docs.rs front page render identical content; the README's
// `## Usage` rust fence compiles as a doctest.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
// A `Refusal` carries the refused value for display. It is built once per edit, so
// boxing it would cost callers more than its size does.
#![allow(clippy::result_large_err)]

#[cfg(feature = "review")]
mod cascade;
#[cfg(feature = "review")]
mod changes;
mod decorate;
mod derive;
pub mod description;
#[cfg(feature = "review")]
pub mod diff;
#[cfg(feature = "review")]
mod field_path;
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "review")]
mod review;
mod sort;
#[cfg(feature = "review")]
mod suggest;
mod terms;
#[cfg(feature = "review")]
mod validate;
pub mod widgets;
#[cfg(feature = "review")]
pub mod working_copy;

#[cfg(feature = "review")]
pub use changes::MAX_CHANGES;
pub use description::{
    ChangeSet, ClassChoice, ComputedValues, Constraints, FormDescription, FormField, FormGroup,
    FormValue, GroupKind, Instantiable, Mode, ShapeChoice, ShapeVia, Suggestion, SuggestionKind,
    TermRef, TripleRef, ValidationHint, WidgetChoice,
};
#[cfg(feature = "review")]
pub use description::{Refusal, RefusalReason};
#[cfg(feature = "review")]
pub use diff::{to_sparql_update, try_sparql_update, FieldValueDiff, FormDiff, UnavailableEdit};
#[cfg(feature = "review")]
pub use review::{
    review, review_changes, review_changes_with_optional_guard, FormEdit, GuardReport, Review,
    ReviewOptions, Violation, WorkingCopyUpdates, INVALID_VALUE,
};
pub use widgets::{Resolution, Scorer, Suitability, WidgetContext, WidgetRegistry, DASH};

use oxrdf::Term;
use sparq_core::Graph;
use sparq_shacl::view::GraphView;
use sparq_shacl::ShapesModel;

/// Options for a form derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormOptions {
    /// View (read-only) or edit (the default) — see [`Mode`].
    pub mode: Mode,
    /// Opaque role echoed into the description.
    pub role: Option<String>,
    /// Explicit node-shape choice: derive against THIS shape (it need not
    /// target the focus node) instead of the first applicable one.
    pub shape: Option<Term>,
    /// Maximum `sh:node` sub-form nesting depth (default 3); deeper values
    /// render without a nested form (the renderer can derive on demand).
    pub max_depth: usize,
    /// How blank nodes are labelled in the description.
    pub blank_nodes: BlankNodeLabels,
}

/// How a description labels blank nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlankNodeLabels {
    /// `b0`, `b1`, … in first-encounter order: the same input always gives the
    /// same description, and the labels mean nothing outside it.
    #[default]
    Renamed,
    /// The labels of the data and shapes graphs, so that a renderer can hand an
    /// edited description or a shape choice back. Review needs these.
    Source,
}

impl Default for FormOptions {
    fn default() -> Self {
        FormOptions {
            mode: Mode::Edit,
            role: None,
            shape: None,
            max_depth: 3,
            blank_nodes: BlankNodeLabels::default(),
        }
    }
}

/// Derives the [`FormDescription`] for `focus` from a data graph and a SHACL
/// shapes graph, using the default DASH widget registry.
///
/// Parses the shapes graph on every call — use [`derive_form_with_model`] to
/// amortise shape parsing (and/or supply a custom [`WidgetRegistry`]) across
/// many focus nodes.
///
/// Deriving a form is limited in time and size. A form that hits a limit is incomplete
/// and says so in its [`FormDescription::validation`], as a violation with the source
/// component `urn:sparq:forms:QueryBudget`.
pub fn derive_form(
    data: &Graph,
    shapes: &Graph,
    focus: &Term,
    opts: &FormOptions,
) -> FormDescription {
    let model = ShapesModel::parse(shapes);
    derive_form_with_model(data, shapes, &model, focus, opts, &WidgetRegistry::dash())
}

/// [`derive_form`] against an already-parsed [`ShapesModel`] and an explicit
/// [`WidgetRegistry`]. `shapes` must be the graph `model` was parsed from: the
/// model carries the constraint components while the graph supplies the
/// presentation vocabulary (`sh:name`/`sh:description`/`sh:order`/`sh:group`,
/// `dash:editor`/`dash:viewer`/`dash:singleLine`/`dash:applicableToClass`).
pub fn derive_form_with_model(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
) -> FormDescription {
    derive_with(data, shapes, model, focus, opts, registry, |form| {
        decorate::attach(form, data, shapes, model);
    })
}

/// Derives a form and lets `finish` complete it, all under the limits of one form.
fn derive_with(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
    finish: impl FnOnce(&mut FormDescription),
) -> FormDescription {
    // Kept outside the scope, whose result is lost when a limit is hit.
    let mut form = None;
    let limited = sparq_shacl::with_query_budget(decorate::budget(), |_| {
        let (derived, stopped) = derive_raw(data, shapes, model, focus, opts, registry);
        let form = form.insert(derived);
        if stopped.is_none() {
            finish(form);
        }
        stopped
    });
    // An enclosing budget had already run out: the form without its fields.
    let mut form =
        form.unwrap_or_else(|| derive_raw(data, shapes, model, focus, opts, registry).0);
    if let Some(message) = limited.unwrap_or_else(Some) {
        form.validation.push(ValidationHint {
            source_component: "urn:sparq:forms:QueryBudget".into(),
            message,
            severity: "http://www.w3.org/ns/shacl#Violation".into(),
            value: None,
            suggestions: Vec::new(),
        });
    }
    if opts.blank_nodes == BlankNodeLabels::Renamed {
        derive::rename_blank_nodes(&mut form);
    }
    form
}

fn derive_raw(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
) -> (FormDescription, Option<String>) {
    derive::derive(
        &GraphView::new(data),
        &GraphView::new(shapes),
        model,
        focus,
        opts,
        registry,
    )
}

#[cfg(feature = "review")]
/// Derives a form and attaches live SHACL results, with suggested repairs,
/// without mutating `data`.
///
/// Validation is additive and opt-in: [`derive_form`] and
/// [`derive_form_with_model`] only report a form that hit a limit.
/// `focus` is checked against every shape that targets it and against the form's
/// selected shape, and each nested sub-form's node against that sub-form's shape.
/// A result is attached to the declared, editable field with the same node and
/// rendered SHACL path ([`FormField::path`]); any other result about a node of
/// the form goes to its [`FormDescription::validation`].
pub fn derive_form_validated(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
) -> FormDescription {
    derive_with(data, shapes, model, focus, opts, registry, |form| {
        decorate::attach(form, data, shapes, model);
        validate::attach(form, data, shapes, model);
    })
}

/// The node shapes applicable to `focus` — the renderer's shape switcher,
/// strongest rationale first: `sh:targetNode`, `sh:targetClass` / implicit
/// class targets (matched against the focus node's `rdf:type`s with
/// `rdfs:subClassOf` closure in the data graph), `dash:applicableToClass`,
/// then the predicate targets `sh:targetSubjectsOf` / `sh:targetObjectsOf`
/// (the focus node is a subject, resp. object, of the named predicate).
///
/// SHACL 1.2 `sh:targetWhere` and SPARQL-valued targets still do NOT drive
/// applicability: both need evaluation machinery (single-node conformance
/// against an inline shape; running a node expression) that `sparq-shacl` keeps
/// crate-private. sq-vfcxv
pub fn applicable_shapes(
    data: &Graph,
    shapes: &Graph,
    model: &ShapesModel,
    focus: &Term,
) -> Vec<ShapeChoice> {
    derive::applicable(&GraphView::new(data), &GraphView::new(shapes), model, focus)
}
