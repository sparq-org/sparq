//! JSON requests shared by the desktop and wasm hosts. Feature `host` enables
//! derivation. Editing and validation also need `review`.

use crate::{BlankNodeLabels, FormOptions, Mode, WidgetRegistry};
#[cfg(feature = "review")]
use crate::{FormEdit, ReviewOptions};
use oxrdf::Term;
#[cfg(feature = "review")]
use serde::Deserialize;
use serde::Serialize;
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
    /// [`HostOptions`] defaults (`validate` is false). Unknown keys are ignored. A member of the
    /// wrong type is an error, never a silent default.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or("Form options must be a JSON object.")?;
        let member = |name: &str| object.get(name).filter(|value| !value.is_null());
        let string = |name| {
            member(name)
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| format!("Invalid {name} option {v}; expected a string."))
                })
                .transpose()
        };
        let validate = member("validate")
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| format!("Invalid validate option {v}; expected a boolean."))
            })
            .transpose()?
            .unwrap_or(false);
        Self::from_fields(
            string("mode").map_err(|_| "Unsupported form mode; expected a string.")?,
            string("shape")?,
            string("blank_nodes")?,
            validate,
        )
    }

    /// Read the same fields when the host has its own JSON reader.
    pub fn from_fields(
        mode: Option<&str>,
        shape: Option<&str>,
        blank_nodes: Option<&str>,
        validate: bool,
    ) -> Result<Self, String> {
        let mode = match mode {
            None | Some("edit") => Mode::Edit,
            Some("view") => Mode::View,
            Some(other) => {
                return Err(format!(
                    "Unsupported form mode {other:?}; expected edit or view."
                ))
            }
        };
        let shape = shape.map(|node| parse_node(node, "shape")).transpose()?;
        let blank_nodes = match blank_nodes {
            None | Some("renamed") => BlankNodeLabels::Renamed,
            Some("source") => BlankNodeLabels::Source,
            Some(other) => {
                return Err(format!(
                    "Unsupported blank_nodes option {other:?}; expected renamed or source."
                ))
            }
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
    Workspace::new(data, format)?.derive(focus, options, (shapes != data).then_some(shapes))
}

/// A parsed data graph shared by successive form requests.
pub struct Workspace {
    data: Graph,
    format: String,
}

impl Workspace {
    /// Check and load the snapshot once.
    pub fn new(data: &str, format: &str) -> Result<Self, String> {
        Ok(Self {
            data: load(data, format, "data")?,
            format: format.into(),
        })
    }

    /// Use the data graph as shapes unless a separate document is supplied.
    /// Requesting validation without the `review` feature returns an error.
    pub fn derive(
        &self,
        focus: &str,
        options: &HostOptions,
        shapes: Option<&str>,
    ) -> Result<String, String> {
        let own_shapes = shapes
            .map(|text| load(text, &self.format, "shapes"))
            .transpose()?;
        let shapes_graph = own_shapes.as_ref().unwrap_or(&self.data);
        let focus = parse_node(focus, "focus")?;
        let model = ShapesModel::parse(shapes_graph);
        let derive = if options.validate {
            #[cfg(not(feature = "review"))]
            return Err("Form validation requires the review feature.".into());
            #[cfg(feature = "review")]
            crate::derive_form_validated
        } else {
            crate::derive_form_with_model
        };
        let form = derive(
            &self.data,
            shapes_graph,
            &model,
            &focus,
            &options.form,
            &WidgetRegistry::dash(),
        );
        to_json(&form)
    }

    /// Review a request against this snapshot unless it supplies its own data.
    #[cfg(feature = "review")]
    pub fn review(&self, request: &str) -> Result<String, String> {
        review(request, Some(&self.data))
    }
}

#[cfg(feature = "review")]
/// One [`crate::review`] call as JSON.
#[derive(Debug, Deserialize)]
pub struct ReviewRequest {
    /// The data graph as an RDF document. Absent when the host holds it.
    #[serde(default)]
    pub data: Option<String>,
    /// The shapes graph as an RDF document; the data graph when absent.
    #[serde(default)]
    pub shapes: Option<String>,
    /// The syntax of both documents, defaulting to `nquads`.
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

#[cfg(feature = "review")]
fn nquads() -> String {
    "nquads".into()
}

#[cfg(feature = "review")]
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

#[cfg(all(test, not(feature = "review")))]
#[test]
fn derivation_only_host_rejects_validation() {
    let options = HostOptions::from_json(&serde_json::json!({"validate": true})).unwrap();
    let error = derive("", "", "urn:a", "turtle", &options).unwrap_err();
    assert!(error.contains("requires the review feature"), "{error}");
    assert!(derive("", "", "urn:a", "turtle", &HostOptions::default()).is_ok());
}
