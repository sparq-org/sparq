//! The serde-JSON [`FormDescription`] model — the headless contract between the
//! derivation engine (this crate) and any renderer (Tauri workbench, hosted web
//! via wasm, sparq-mcp agent tools). sq-lsp7k.1.1
//!
//! Everything here is plain data: renderers never need sparq types to consume a
//! form, and the model round-trips through JSON losslessly (`Deserialize` is
//! derived so the F6 agent surface can echo edits back).

use oxrdf::{BaseDirection, Term};
use serde::{Deserialize, Serialize};

/// Whether the form is being derived for display or for editing.
///
/// In [`Mode::View`] no field is editable and only viewer widgets are shown.
/// In [`Mode::Edit`] declared fields can carry editor widgets too.
/// Off-shape fields (the implicit "Other properties" group) are read-only in
/// BOTH modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Read-only display.
    View,
    /// Data entry / editing (the default: forms exist to edit).
    #[default]
    Edit,
}

/// A reference to an RDF term, structured for JSON consumers.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermRef {
    /// `"iri"`, `"bnode"`, `"literal"` or `"triple"` (RDF 1.2 triple term,
    /// carried as its N-Triples text; annotations of a value are structured, see
    /// [`FormValue::annotations`]).
    pub kind: String,
    /// IRI string, blank-node label, literal lexical form, or triple-term text.
    pub value: String,
    /// Literal datatype IRI (omitted for plain `xsd:string`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub datatype: Option<String>,
    /// Literal language tag (`rdf:langString` or `rdf:dirLangString`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub language: Option<String>,
    /// Base direction of a language-tagged literal: `"ltr"` or `"rtl"`
    /// (`rdf:dirLangString`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub direction: Option<String>,
}

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

impl TermRef {
    /// Structures an [`oxrdf::Term`] into a JSON-ready reference.
    pub fn from_term(t: &Term) -> TermRef {
        match t {
            Term::NamedNode(n) => TermRef {
                kind: "iri".into(),
                value: n.as_str().to_string(),
                ..TermRef::default()
            },
            Term::BlankNode(b) => TermRef {
                kind: "bnode".into(),
                value: b.as_str().to_string(),
                ..TermRef::default()
            },
            Term::Literal(l) => TermRef {
                kind: "literal".into(),
                value: l.value().to_string(),
                datatype: match l.datatype().as_str() {
                    XSD_STRING => None,
                    dt => Some(dt.to_string()),
                },
                language: l.language().map(str::to_string),
                direction: l.direction().map(|direction| match direction {
                    BaseDirection::Ltr => "ltr".into(),
                    BaseDirection::Rtl => "rtl".into(),
                }),
            },
            // RDF 1.2 triple terms (and anything else oxrdf grows): N-Triples text.
            other => TermRef {
                kind: "triple".into(),
                value: other.to_string(),
                ..TermRef::default()
            },
        }
    }
}

/// How a node shape came to apply to the focus node (the switcher rationale).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeVia {
    /// `sh:targetNode` names the focus node.
    TargetNode,
    /// `sh:targetClass` (or SHACL implicit class target) matches an
    /// `rdf:type` of the focus node (with `rdfs:subClassOf` closure).
    TargetClass,
    /// `dash:applicableToClass` matches an `rdf:type` of the focus node.
    ApplicableToClass,
    /// `sh:targetSubjectsOf` names a predicate the focus node is a subject of.
    /// Ranked BELOW [`Self::ApplicableToClass`] in the switcher: a predicate
    /// target says the node participates in a relation, not that the shape
    /// describes what the node *is*. sq-vfcxv
    TargetSubjectsOf,
    /// `sh:targetObjectsOf` names a predicate the focus node is an object of
    /// (ranked below [`Self::TargetSubjectsOf`]). sq-vfcxv
    TargetObjectsOf,
    /// Explicitly requested via [`crate::FormOptions::shape`].
    Explicit,
}

/// One applicable node shape — an entry in the renderer's shape switcher.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapeChoice {
    /// The shape's node in the shapes graph.
    pub shape: TermRef,
    /// `rdfs:label` / `sh:name` of the shape, when declared.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// Why the shape applies.
    pub via: ShapeVia,
}

/// One triple, structured for JSON consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TripleRef {
    pub subject: TermRef,
    /// The predicate IRI, without angle brackets.
    pub predicate: String,
    pub object: TermRef,
}

/// Triples to add to and remove from the default graph.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeSet {
    #[serde(default)]
    pub added: Vec<TripleRef>,
    #[serde(default)]
    pub removed: Vec<TripleRef>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    #[cfg(feature = "review")]
    pub(crate) fn refs_mut(&mut self) -> impl Iterator<Item = &mut TermRef> {
        self.added
            .iter_mut()
            .chain(&mut self.removed)
            .flat_map(|triple| [&mut triple.subject, &mut triple.object])
    }
}

/// The kind of a form group (renderers may style them differently).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GroupKind {
    /// Fields whose property shape names no `sh:group` (rendered first).
    Default,
    /// An explicit `sh:PropertyGroup` (`sh:group`), ordered by `sh:order`.
    Declared,
    /// The implicit trailing "Other properties" group: focus-node triples whose
    /// predicate no declared field covers, shown READ-ONLY.
    Other,
}

/// A collapsible section of the form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormGroup {
    pub kind: GroupKind,
    /// The `sh:PropertyGroup` node ([`GroupKind::Declared`] only).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub group: Option<TermRef>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// `sh:order` of the group (fractional decimals supported).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub order: Option<f64>,
    pub fields: Vec<FormField>,
}

/// The widget resolution for a field: the auto-selected (or explicitly
/// declared) editor/viewer plus the scored alternatives for a switcher.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetChoice {
    /// Selected editor widget IRI (`dash:*Editor`); absent in view mode.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub editor: Option<String>,
    /// Selected viewer widget IRI (`dash:*Viewer`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub viewer: Option<String>,
    /// `true` if either widget is explicitly declared, even for an editor in view mode.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub explicit: bool,
    /// Editor score if available, otherwise viewer score. Absent if either widget is
    /// explicit or neither scored.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub score: Option<u8>,
    /// Other usable editor widgets, best first (scored > 0, then manual-only).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub editor_alternatives: Vec<String>,
    /// Other usable viewer widgets, best first (scored > 0, then manual-only).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub viewer_alternatives: Vec<String>,
}

/// The constraints carried per field — both the widget-scoring inputs and the
/// renderer's live-validation hints (F3 wires full validation).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Constraints {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub min_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_count: Option<u64>,
    /// `sh:datatype` allowed-datatype set (SHACL 1.2 lists supported).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub datatype: Vec<String>,
    /// `sh:class` value-class IRIs.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub class: Vec<TermRef>,
    /// `sh:nodeKind` allowed-kind IRIs.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub node_kind: Vec<String>,
    /// `sh:in` enumeration, in list order.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub in_values: Vec<TermRef>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pattern_flags: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub min_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub min_inclusive: Option<TermRef>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_inclusive: Option<TermRef>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub min_exclusive: Option<TermRef>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_exclusive: Option<TermRef>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub language_in: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unique_lang: bool,
    /// `dash:singleLine` (drives TextField vs TextArea scoring).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub single_line: Option<bool>,
    /// `dash:rootClass` / `sh:rootClass` (drives `dash:SubClassEditor`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub root_class: Option<TermRef>,
    /// The `sh:node` shape values must conform to (drives the nested
    /// `dash:DetailsEditor` sub-form).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub node_shape: Option<TermRef>,
    /// `sh:or` union branches, each flattened to its own constraint set
    /// (up to two levels deep).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub or: Vec<Constraints>,
}

/// One value of a field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FormValue {
    pub term: TermRef,
    /// What to call a value that is not a literal: see [`FormDescription::label`].
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// Nested sub-form (`sh:node` + `dash:DetailsEditor` recursion), derived
    /// with this value as the focus node, depth-limited by
    /// [`crate::FormOptions::max_depth`].
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nested: Option<Box<FormDescription>>,
    /// RDF 1.2 annotations, one form per reifier of the asserted triple. For a simple
    /// inverse path the value is the subject and the focus is the object.
    /// An edit adds one to annotate the value and drops one to remove it; a value
    /// whose term is replaced takes its annotations with it.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub annotations: Vec<FormDescription>,
    /// For an edit that creates this value: the class the new node is an instance
    /// of ([`FormField::instantiable`]). Never set by a derivation, which shows the
    /// `rdf:type` like any other triple.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub instance_of: Option<TermRef>,
}

impl FormValue {
    /// The forms below this value: of the part it is, and of its annotations.
    pub fn sub_forms(&self) -> impl Iterator<Item = &FormDescription> {
        self.nested.as_deref().into_iter().chain(&self.annotations)
    }

    pub fn sub_forms_mut(&mut self) -> impl Iterator<Item = &mut FormDescription> {
        self.nested
            .as_deref_mut()
            .into_iter()
            .chain(&mut self.annotations)
    }
}

/// Up to 100 values computed by `sh:values`. Never part of an edit.
/// After 200 evaluations per form, further expressions report an error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComputedValues {
    pub values: Vec<FormValue>,
    /// Why there are none, when the expression cannot be evaluated.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
    /// There are more values than `values` lists.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub cut: bool,
}

/// The classes a new value of a field can be an instance of.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Instantiable {
    /// Named classes satisfying all class constraints, including subclasses in the data
    /// graph. Classes marked `dash:abstract` in either graph are excluded.
    pub classes: Vec<ClassChoice>,
    /// The search exceeded 10,000 classes for a constraint or the list exceeded 200.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub cut: bool,
}

/// One entry of [`Instantiable`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassChoice {
    pub class: TermRef,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
}

/// One SHACL validation result attached to a field or to the form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidationHint {
    /// Constraint-component IRI (for example, `sh:PatternConstraintComponent`).
    pub source_component: String,
    /// Shape-provided `sh:message`, or the validator's generated fallback.
    pub message: String,
    /// Offending value node, when the constraint reports one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<TermRef>,
    /// Result severity IRI (`sh:Violation`, `sh:Warning`, `sh:Info`, or custom).
    pub severity: String,
    /// Repairs that address this result, best first.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub suggestions: Vec<Suggestion>,
}

/// Where a [`Suggestion`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuggestionKind {
    /// Adds the field's `sh:defaultValue`.
    DefaultValue,
    /// Adds the value `sh:hasValue` asks for.
    RequiredValue,
    /// Replaces the value with a similar member of `sh:in`.
    ClosestValue,
    /// Rewrites the value with an allowed `sh:datatype`.
    CastDatatype,
    /// Rewrites the value as an allowed `sh:nodeKind`.
    ConvertNodeKind,
    /// Removes a value.
    RemoveValue,
    /// Computed by a `dash:SPARQLUpdateSuggestionGenerator` in the shapes graph.
    SparqlUpdate,
}

/// One proposed repair, with the exact triples it changes. Nothing is applied
/// by deriving it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub kind: SuggestionKind,
    /// What the repair does, for a person.
    pub message: String,
    /// The triples the repair adds and removes, already resolved.
    pub changes: ChangeSet,
    /// The same changes as one SPARQL update against the graph this description
    /// was derived from. Absent when SPARQL cannot select a blank node involved.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub update: Option<String>,
}

#[cfg(feature = "review")]
/// Why an edit could not be written, in a form a program can branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefusalReason {
    /// A value is not a valid RDF term.
    InvalidTerm,
    /// A field path is not one derive renders.
    InvalidPath,
    /// The edit changes a read-only, inverse or complex-path field.
    UnwritableField,
    /// The edit touches an existing blank node and no data graph is at hand.
    BlankNode,
    /// SPARQL cannot select a blank node in the edit.
    NotAddressable,
    /// The descriptions describe different nodes.
    FocusMismatch,
    /// The data changed after the form was derived.
    Stale,
    /// The edit changes too many triples.
    TooLarge,
    /// The edit drops an annotation and no data graph is at hand to tell what else
    /// its reifier says.
    Annotation,
}

#[cfg(feature = "review")]
/// An edit that was not turned into an update, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub reason: RefusalReason,
    pub message: String,
    /// The field path the refusal is about.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<String>,
    /// The node that field belongs to.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub subject: Option<TermRef>,
    /// The value that was refused.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<TermRef>,
}

#[cfg(feature = "review")]
impl Refusal {
    pub(crate) fn new(reason: RefusalReason, message: impl Into<String>) -> Self {
        Refusal {
            reason,
            message: message.into(),
            path: None,
            subject: None,
            value: None,
        }
    }
}

#[cfg(feature = "review")]
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(feature = "review")]
impl std::error::Error for Refusal {}

/// One field of the form (per property shape, or per off-shape predicate).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormField {
    /// The property shape node in the shapes graph (absent for off-shape
    /// "Other properties" fields).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub property_shape: Option<TermRef>,
    /// The field's path as a SPARQL property-path expression (e.g. `<p>` or
    /// `^<p>` for incoming references).
    pub path: String,
    /// `true` for `sh:inversePath` fields (incoming references).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub inverse: bool,
    /// `sh:name`, then the property shape's `rdfs:label`, then the predicate's label
    /// or local name. Other paths use their rendered text.
    pub label: String,
    /// `sh:description`, falling back to the predicate's `rdfs:comment`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    /// `sh:order` (fractional decimals supported); unordered fields sort last.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub order: Option<f64>,
    /// `sh:minCount >= 1`.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub required: bool,
    /// `sh:maxCount != 1`: the renderer shows add/remove affordances.
    pub multi: bool,
    /// `false` for view mode, for off-shape (read-only) fields, and for
    /// property shapes declaring `dash:readOnly true` (read-only even in
    /// edit mode). A shape with `sh:values` is read-only too, unless it declares
    /// `dash:readOnly false`. Updates still require a simple forward predicate.
    pub editable: bool,
    /// `dash:hidden true` on the property shape: the field still participates
    /// in the data model (values, constraints, diffing) but a renderer should
    /// not display it. sq-lsp7k.1.5
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub hidden: bool,
    /// `dash:composite true` on the property shape: the values are parts of this
    /// node. Review can delete a removed part's triples if no other reference keeps it.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub composite: bool,
    /// `sh:defaultValue` on the property shape, carried verbatim: the seed
    /// value a renderer pre-fills when the field currently has no values.
    /// sq-lsp7k.1.5
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_value: Option<TermRef>,
    /// `dash:propertyRole` IRI, such as `dash:LabelRole`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub role: Option<String>,
    pub widget: WidgetChoice,
    /// Distinct asserted values in path traversal order, sorted by term text off shape.
    pub values: Vec<FormValue>,
    /// The values `sh:values` computes, next to the asserted ones.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub computed: Option<ComputedValues>,
    /// `sh:reifierShape`: the shape an annotation of a value is derived against. A
    /// renderer offers to annotate values only where there is one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub annotation_shape: Option<TermRef>,
    /// `sh:reificationRequired true`: every value needs an annotation.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub annotation_required: bool,
    /// For an editable field with a class constraint.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub instantiable: Option<Instantiable>,
    pub constraints: Constraints,
    /// Live SHACL results for this declared, editable field.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub validation: Vec<ValidationHint>,
}

/// The whole derived form: what a renderer needs to draw (and an agent needs
/// to understand) a shape-directed view/editor for one focus node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormDescription {
    pub focus: TermRef,
    /// For IRIs and blank nodes, the first `dash:LabelRole` value from the selected
    /// shape or an applicable shape, then `rdfs:label` in the data or shapes graph.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    pub mode: Mode,
    /// Opaque role passed through from [`crate::FormOptions`].
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub role: Option<String>,
    /// Applicable shapes. A known explicit shape outside this list is prepended.
    pub shapes: Vec<ShapeChoice>,
    /// The selected shape ([`crate::FormOptions::shape`] or the first
    /// applicable one). An unknown explicit shape leaves this absent.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub shape: Option<TermRef>,
    pub groups: Vec<FormGroup>,
    /// Live SHACL results about this node that no editable field shows: a
    /// constraint on the node itself, or on a read-only field.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub validation: Vec<ValidationHint>,
    /// The limit of 500 nested forms prevented further derivation. Set on the outermost
    /// form only.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub sub_forms_cut: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, Literal, NamedNode};

    #[test]
    fn term_ref_from_term_structures_all_kinds() {
        let iri = Term::from(NamedNode::new_unchecked("http://example.org/a"));
        assert_eq!(
            TermRef::from_term(&iri),
            TermRef {
                kind: "iri".into(),
                value: "http://example.org/a".into(),
                ..TermRef::default()
            }
        );
        let b = Term::from(BlankNode::new_unchecked("b7"));
        let r = TermRef::from_term(&b);
        assert_eq!((r.kind.as_str(), r.value.as_str()), ("bnode", "b7"));
        // Plain xsd:string literals omit the datatype (JSON noise reduction).
        let plain = Term::from(Literal::new_simple_literal("hi"));
        let r = TermRef::from_term(&plain);
        assert_eq!((r.kind.as_str(), r.value.as_str()), ("literal", "hi"));
        assert!(r.datatype.is_none() && r.language.is_none());
        let typed = Term::from(Literal::new_typed_literal(
            "4",
            NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
        ));
        assert_eq!(
            TermRef::from_term(&typed).datatype.as_deref(),
            Some("http://www.w3.org/2001/XMLSchema#integer")
        );
        let lang = Term::from(Literal::new_language_tagged_literal_unchecked("hei", "no"));
        let r = TermRef::from_term(&lang);
        assert_eq!(r.language.as_deref(), Some("no"));
        assert_eq!(
            r.datatype.as_deref(),
            Some("http://www.w3.org/1999/02/22-rdf-syntax-ns#langString")
        );
    }

    #[test]
    fn mode_default_is_edit_and_serializes_lowercase() {
        assert_eq!(Mode::default(), Mode::Edit);
        assert_eq!(serde_json::to_string(&Mode::View).unwrap(), "\"view\"");
    }
}
