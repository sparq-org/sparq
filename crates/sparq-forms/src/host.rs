//! JSON request handling shared by the hosts that serve forms to a browser: the
//! Tauri commands and the `sparq-wasm` bridge (feature `host`).
//!
//! Both hosts pass strings in and return the serde JSON of a [`FormDescription`]
//! or [`Review`] verbatim, so what a renderer receives does not depend on where
//! it runs.
//!
//! [`FormDescription`]: crate::FormDescription
//! [`Review`]: crate::Review

use crate::{BlankNodeLabels, FormEdit, FormOptions, Mode, ReviewOptions, WidgetRegistry};
use oxrdf::Term;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sparq_core::Graph;
use sparq_shacl::ShapesModel;

/// Parses a structured RDF-node string: an absolute IRI or a `_:`-prefixed
/// blank-node label. `field` names the value in the error.
pub fn parse_node(value: &str, field: &str) -> Result<Term, String> {
    if let Some(label) = value.strip_prefix("_:") {
        return oxrdf::BlankNode::new(label)
            .map(Term::from)
            .map_err(|error| format!("Invalid {field} blank node {value:?}: {error}"));
    }
    oxrdf::NamedNode::new(value)
        .map(Term::from)
        .map_err(|error| format!("Invalid {field} IRI {value:?}: {error}"))
}

/// The options of one derivation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostOptions {
    pub form: FormOptions,
    /// Attach validation results and suggestions to the description.
    pub validate: bool,
}

impl HostOptions {
    /// Reads `{"mode"?: "edit"|"view", "shape"?: node, "validate"?: bool,
    /// "blank_nodes"?: "renamed"|"source"}`. Absent and `null` members take the
    /// [`FormOptions`] default and unknown ones are ignored; a member of the
    /// wrong type is an error, never a silent default.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or("Form options must be a JSON object.")?;
        let member = |name: &str| object.get(name).filter(|value| !value.is_null());
        let mode = match member("mode") {
            None => Mode::Edit,
            Some(mode) => match mode.as_str() {
                Some("edit") => Mode::Edit,
                Some("view") => Mode::View,
                _ => {
                    return Err(format!(
                        "Unsupported form mode {mode}; expected \"edit\" or \"view\"."
                    ))
                }
            },
        };
        let shape = member("shape")
            .map(|shape| match shape.as_str() {
                Some(shape) => parse_node(shape, "shape"),
                None => Err(format!(
                    "Invalid shape option {shape}; expected an IRI or _:label string."
                )),
            })
            .transpose()?;
        let validate = match member("validate") {
            None => false,
            Some(validate) => validate.as_bool().ok_or_else(|| {
                format!("Invalid validate option {validate}; expected a boolean.")
            })?,
        };
        let blank_nodes = match member("blank_nodes") {
            None => BlankNodeLabels::Renamed,
            Some(labels) => match labels.as_str() {
                Some("renamed") => BlankNodeLabels::Renamed,
                Some("source") => BlankNodeLabels::Source,
                _ => {
                    return Err(format!(
                    "Unsupported blank_nodes option {labels}; expected \"renamed\" or \"source\"."
                ))
                }
            },
        };
        Ok(HostOptions {
            form: FormOptions {
                mode,
                shape,
                blank_nodes,
                ..FormOptions::default()
            },
            validate,
        })
    }
}

fn load(text: &str, format: &str, what: &str) -> Result<Graph, String> {
    sparq_core::untrusted::check_untrusted(text.as_bytes(), format, None)
        .and_then(|()| Graph::load_dataset(text, format))
        .map_err(|error| format!("Could not parse the workspace {what} graph as {format}: {error}"))
}

/// Derives one form from serialized graphs, and returns its serde JSON.
pub fn derive(
    data: &str,
    shapes: &str,
    focus: &str,
    format: &str,
    options: &HostOptions,
) -> Result<String, String> {
    let data_graph = load(data, format, "data")?;
    // The workspace sends one snapshot as both.
    let own_shapes;
    let shapes_graph = if shapes == data {
        &data_graph
    } else {
        own_shapes = load(shapes, format, "shapes")?;
        &own_shapes
    };
    let focus = parse_node(focus, "focus")?;
    let model = ShapesModel::parse(shapes_graph);
    let derive = if options.validate {
        crate::derive_form_validated
    } else {
        crate::derive_form_with_model
    };
    let form = derive(
        &data_graph,
        shapes_graph,
        &model,
        &focus,
        &options.form,
        &WidgetRegistry::dash(),
    );
    to_json(&form)
}

/// One [`crate::review`] call as JSON.
#[derive(Debug, Deserialize)]
pub struct ReviewRequest {
    /// The data graph as an RDF document. Absent when the host holds it.
    #[serde(default)]
    pub data: Option<String>,
    /// The shapes graph as an RDF document; the data graph when absent.
    #[serde(default)]
    pub shapes: Option<String>,
    /// The syntax of both documents.
    #[serde(default = "nquads")]
    pub format: String,
    /// The focus node, as [`parse_node`] reads it.
    pub focus: String,
    /// The options the form was derived with ([`HostOptions::from_json`]).
    #[serde(default)]
    pub form: Value,
    #[serde(default)]
    pub edit: FormEdit,
    #[serde(default)]
    pub options: ReviewOptions,
}

fn nquads() -> String {
    "nquads".into()
}

/// Runs the [`ReviewRequest`] in `request`, and returns the [`crate::Review`] as
/// JSON. `store` is the data graph for a request that carries none.
pub fn review(request: &str, store: Option<&Graph>) -> Result<String, String> {
    // By way of a `Value`, whose typed readers take less code in the browser bundle.
    let request: ReviewRequest = serde_json::from_str(request)
        .and_then(serde_json::from_value)
        .map_err(|error| format!("Invalid form review request: {error}"))?;
    let options = match &request.form {
        Value::Null => HostOptions::default(),
        form => HostOptions::from_json(form)?,
    };
    let focus = parse_node(&request.focus, "focus")?;
    let parsed;
    let data = match (&request.data, store) {
        (Some(text), _) => {
            parsed = load(text, &request.format, "data")?;
            &parsed
        }
        (None, Some(store)) => store,
        (None, None) => return Err("A form review request needs the data graph.".into()),
    };
    let own_shapes;
    let shapes = match &request.shapes {
        Some(text) => {
            own_shapes = load(text, &request.format, "shapes")?;
            &own_shapes
        }
        None => data,
    };
    crate::review(
        data,
        shapes,
        &focus,
        &options.form,
        &request.edit,
        &request.options,
    )
    .map_err(|refusal| refusal.message)
    .and_then(|review| to_json(&review))
}

fn to_json(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| format!("Could not serialize the form: {error}"))
}
