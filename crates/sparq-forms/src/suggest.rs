//! Repairs for validation results: a few built-in ones, and those a shapes graph
//! declares with `dash:suggestionGenerator` (datashapes.org/suggestions).
//!
//! A shapes graph is untrusted input. Its generators are evaluated by
//! [`sparq_shacl::prebound_update_changes`], which accepts one default-graph
//! `DELETE`/`INSERT … WHERE` and changes nothing; the resolved triples are the
//! suggestion. Applying a suggestion therefore never runs the generator's text.

use crate::cascade::{cascade, composite_fields, move_annotations, Composite};
use crate::changes::{write_update, Changes};
use crate::derive::{bool_object, dash, literal_object, local_name, sh};
use crate::description::{FormDescription, FormField, Suggestion, SuggestionKind};
use crate::diff::{bare_predicate, fields, writable_predicate};
use crate::sort::{sort_by, sort_by_key};
use oxrdf::{Literal, NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_shacl::view::GraphView;
use sparq_shacl::{is_well_formed_literal, Component, Path, Shape, ShapesModel, ValidationResult};

/// Work bounds. They only limit how many repairs are offered, never what a
/// repair does.
const MAX_PER_RESULT: usize = 8;
const MAX_PER_FORM: usize = 64;
const MAX_GENERATOR_RUNS: usize = 64;
const MAX_SUGGESTION_CHANGES: usize = 256;
const MAX_UPDATE_TEXT: usize = 16 * 1024;
const MAX_CLOSEST: usize = 3;
const MAX_EXTRA_VALUES: usize = 5;
const MAX_COMPARED_VALUES: usize = 500;
const MAX_COMPARED_CHARS: usize = 64;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

pub(crate) struct Suggester<'a> {
    graph: &'a Graph,
    data: GraphView<'a>,
    shapes: GraphView<'a>,
    model: &'a ShapesModel,
    composite: Composite,
    focus: Option<Term>,
    read_only: std::collections::HashSet<(Term, Term)>,
    offered: usize,
    generator_runs: usize,
    /// Shared by all generator runs of one form. wasm32 has no clock.
    #[cfg(not(target_arch = "wasm32"))]
    deadline: std::time::Instant,
}

/// A repair before its changes are checked against the data.
struct Draft {
    kind: SuggestionKind,
    message: String,
    added: Vec<[Term; 3]>,
    removed: Vec<[Term; 3]>,
}

/// A declared repair must respect read-only fields anywhere in the form.
fn read_only_fields(form: &FormDescription, out: &mut std::collections::HashSet<(Term, Term)>) {
    let Ok(focus) = form.focus.to_term() else {
        return;
    };
    for field in fields(form) {
        if !field.editable {
            if let Some(iri) = bare_predicate(&field.path) {
                out.insert((focus.clone(), NamedNode::new_unchecked(iri).into()));
            }
        }
        for sub in field.values.iter().flat_map(|value| value.sub_forms()) {
            read_only_fields(sub, out);
        }
    }
}

impl<'a> Suggester<'a> {
    pub(crate) fn new(
        data: &'a Graph,
        shapes: &'a Graph,
        model: &'a ShapesModel,
        form: &FormDescription,
    ) -> Self {
        let mut composite = Composite::default();
        composite_fields(form, &mut composite);
        let mut read_only = std::collections::HashSet::new();
        read_only_fields(form, &mut read_only);
        Suggester {
            graph: data,
            data: GraphView::new(data),
            shapes: GraphView::new(shapes),
            model,
            composite,
            focus: form.focus.to_term().ok(),
            read_only,
            offered: 0,
            generator_runs: 0,
            #[cfg(not(target_arch = "wasm32"))]
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(2),
        }
    }

    /// The repairs for one result: declared ones first, then the built-in ones
    /// for a result the form shows at `field`.
    pub(crate) fn suggest(
        &mut self,
        result: &ValidationResult,
        field: Option<&FormField>,
    ) -> Vec<Suggestion> {
        // Keep reporting violations after the form has all its suggestions.
        if self.offered == MAX_PER_FORM {
            return Vec::new();
        }
        let mut drafts = self.declared(result);
        if let Some(predicate) = field.and_then(writable_predicate) {
            let predicate = NamedNode::new_unchecked(predicate);
            drafts.extend(self.built_in(result, &predicate));
        }
        let Some(focus) = &self.focus else {
            return Vec::new();
        };
        let mut out: Vec<Suggestion> = Vec::new();
        for draft in drafts {
            if out.len() == MAX_PER_RESULT || self.offered == MAX_PER_FORM {
                break;
            }
            let Some(mut changes) = Changes::from_terms(draft.added, draft.removed) else {
                continue; // a generator built a literal subject
            };
            if move_annotations(&mut changes, &self.data).is_err() {
                continue;
            }
            let mut changes = changes.effective(&self.data);
            // The preview shows what applying it deletes, also the parts of a value.
            let Ok((parts, _)) = cascade(
                focus,
                &changes,
                &self.composite,
                &self.data,
                &self.shapes,
                self.model,
            ) else {
                break;
            };
            changes.removed.extend(parts);
            if changes.is_empty() || changes.len() > MAX_SUGGESTION_CHANGES {
                continue;
            }
            let set = changes.to_set();
            if out.iter().any(|other| other.changes == set) {
                continue;
            }
            self.offered += 1;
            out.push(Suggestion {
                kind: draft.kind,
                message: draft.message,
                changes: set,
                update: write_update(self.graph, &changes, None).ok(),
            });
        }
        out
    }

    fn shape_of(&self, result: &ValidationResult) -> Option<&'a Shape> {
        let index = self.model.by_node(&result.source_shape)?;
        Some(&self.model.shapes[index])
    }

    // ---- built-in repairs ---------------------------------------------------

    fn built_in(&self, result: &ValidationResult, predicate: &NamedNode) -> Vec<Draft> {
        let Some(shape) = self.shape_of(result) else {
            return Vec::new();
        };
        let Some(component) = result
            .source_component
            .strip_prefix(sparq_shacl::model::SH)
            .and_then(|name| name.strip_suffix("ConstraintComponent"))
        else {
            return Vec::new();
        };
        let row = |object: &Term| {
            [
                result.focus_node.clone(),
                predicate.clone().into(),
                object.clone(),
            ]
        };
        let add = |kind, message: String, value: &Term| Draft {
            kind,
            message,
            added: vec![row(value)],
            removed: Vec::new(),
        };
        let remove = |value: &Term| Draft {
            kind: SuggestionKind::RemoveValue,
            message: format!("Remove {}", shown(value)),
            added: Vec::new(),
            removed: vec![row(value)],
        };
        let replace = |kind, old: &Term, new: &Term| Draft {
            kind,
            message: format!("Replace {} with {}", shown(old), shown(new)),
            added: vec![row(new)],
            removed: vec![row(old)],
        };
        let values = || self.data.objects(&result.focus_node, predicate.as_str());

        let mut out = Vec::new();
        match component {
            "MinCount" => {
                // The validator counts a declared default for an empty path, so
                // this result means one value is not enough or some are missing.
                // A blank node there is a node expression, not a value.
                if let Some(default) = self
                    .shapes
                    .object(&shape.node, &sh("defaultValue"))
                    .filter(|default| !matches!(default, Term::BlankNode(_)))
                {
                    out.push(add(
                        SuggestionKind::DefaultValue,
                        format!("Add the default value {}", shown(&default)),
                        &default,
                    ));
                }
            }
            "HasValue" => {
                for value in self.shapes.objects(&shape.node, &sh("hasValue")) {
                    out.push(add(
                        SuggestionKind::RequiredValue,
                        format!("Add the required value {}", shown(&value)),
                        &value,
                    ));
                }
            }
            "MaxCount" => out.extend(values().iter().take(MAX_EXTRA_VALUES).map(remove)),
            "UniqueLang" => {
                let values = values();
                let language = |term: &Term| match term {
                    Term::Literal(literal) => literal
                        .language()
                        .map(|tag| (tag.to_string(), literal.direction())),
                    _ => None,
                };
                let repeated = |value: &&Term| {
                    let tag = language(value);
                    tag.is_some() && values.iter().filter(|v| language(v) == tag).count() > 1
                };
                out.extend(
                    values
                        .iter()
                        .filter(repeated)
                        .take(MAX_EXTRA_VALUES)
                        .map(remove),
                );
            }
            _ => {}
        }
        let Some(value) = &result.value else {
            return out;
        };
        for rule in &shape.components {
            match (component, rule) {
                ("In", Component::In(allowed)) => out.extend(
                    closest(value, allowed)
                        .into_iter()
                        .map(|new| replace(SuggestionKind::ClosestValue, value, new)),
                ),
                ("Datatype", Component::Datatype(allowed)) => out.extend(
                    allowed
                        .iter()
                        .filter_map(|datatype| cast(value, datatype))
                        .map(|new| replace(SuggestionKind::CastDatatype, value, &new)),
                ),
                ("NodeKind", Component::NodeKind(allowed)) => out.extend(
                    convert_kind(value, allowed)
                        .map(|new| replace(SuggestionKind::ConvertNodeKind, value, &new)),
                ),
                _ => {}
            }
        }
        // Dropping a bad value is a repair unless it leaves too few values.
        let minimum = shape.components.iter().find_map(|rule| match rule {
            Component::MinCount(count) => Some(*count as usize),
            _ => None,
        });
        let values = values();
        if values.contains(value) && values.len() > minimum.unwrap_or(0) {
            out.push(remove(value));
        }
        out
    }

    // ---- dash:suggestionGenerator -------------------------------------------

    fn declared(&mut self, result: &ValidationResult) -> Vec<Draft> {
        let component: Term = NamedNode::new_unchecked(&result.source_component).into();
        let owners = result
            .source_constraint
            .iter()
            .chain([&component, &result.source_shape]);
        let mut generators: Vec<Term> = Vec::new();
        for owner in owners {
            for generator in self.shapes.objects(owner, &dash("suggestionGenerator")) {
                if !generators.contains(&generator) {
                    generators.push(generator);
                }
            }
        }
        let shapes = self.shapes;
        let order = |node: &Term| {
            literal_object(&shapes, node, &sh("order"))
                .and_then(|order| order.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        sort_by(&mut generators, |a, b| order(a).total_cmp(&order(b)));
        generators
            .iter()
            .filter_map(|generator| self.generate(generator, &component, result))
            .collect()
    }

    fn generate(
        &mut self,
        generator: &Term,
        component: &Term,
        result: &ValidationResult,
    ) -> Option<Draft> {
        let update_generator: Term =
            NamedNode::new_unchecked(dash("SPARQLUpdateSuggestionGenerator")).into();
        if !self.shapes.is_instance_of(generator, &update_generator)
            || bool_object(&self.shapes, generator, &sh("deactivated"))
            || self.generator_runs == MAX_GENERATOR_RUNS
        {
            return None;
        }
        let text = literal_object(&self.shapes, generator, &sh("update"))?;
        if text.len() > MAX_UPDATE_TEXT {
            return None;
        }
        let bindings = self.bindings(component, result);
        // An unbound name would match anything, so a generator that uses one
        // this result has no value for does not apply.
        if ["focusNode", "predicate", "path", "value"]
            .into_iter()
            .any(|name| mentions(&text, name) && !bindings.iter().any(|(bound, _)| bound == name))
        {
            return None;
        }
        self.generator_runs += 1;
        let bound: Vec<(&str, &Term)> = bindings.iter().map(|(n, t)| (n.as_str(), t)).collect();
        let changes = sparq_shacl::prebound_update_changes(
            self.graph,
            self.model,
            generator,
            &text,
            &bound,
            &self.budget(),
        )
        .ok()?;
        if changes
            .added
            .iter()
            .chain(&changes.removed)
            .any(|[subject, predicate, _]| {
                self.read_only
                    .contains(&(subject.clone(), predicate.clone()))
            })
        {
            return None;
        }
        let message = literal_object(&self.shapes, generator, &sh("message"))
            .or_else(|| {
                literal_object(
                    &self.shapes,
                    generator,
                    "http://www.w3.org/2000/01/rdf-schema#label",
                )
            })
            .map(|message| fill(&message, &bindings))
            .unwrap_or_else(|| "Apply the repair this shape suggests".into());
        Some(Draft {
            kind: SuggestionKind::SparqlUpdate,
            message,
            added: changes.added,
            removed: changes.removed,
        })
    }

    fn budget(&self) -> QueryBudget {
        QueryBudget {
            max_rows: Some(10_000),
            max_bytes: Some(8 << 20),
            #[cfg(not(target_arch = "wasm32"))]
            deadline: Some(self.deadline),
            ..QueryBudget::default()
        }
    }

    /// `$focusNode`, `$value`, `$predicate` and `$path` (the same IRI, for a
    /// path that is one predicate), and the parameters of the constraint
    /// component by name (`$maxLength`, or a custom component's own).
    fn bindings(&self, component: &Term, result: &ValidationResult) -> Vec<(String, Term)> {
        let mut out = vec![("focusNode".to_string(), result.focus_node.clone())];
        out.extend(
            result
                .value
                .iter()
                .map(|v| ("value".to_string(), v.clone())),
        );
        if let Some(Path::Predicate(iri)) = &result.path {
            let iri: Term = NamedNode::new_unchecked(iri).into();
            out.push(("predicate".into(), iri.clone()));
            out.push(("path".into(), iri));
        }
        let mut parameters: Vec<String> = self
            .shapes
            .objects(component, &sh("parameter"))
            .iter()
            .filter_map(
                |parameter| match self.shapes.object(parameter, &sh("path")) {
                    Some(Term::NamedNode(path)) => Some(path.into_string()),
                    _ => None,
                },
            )
            .collect();
        if parameters.is_empty() {
            // sh:MaxLengthConstraintComponent takes sh:maxLength, and so on for
            // every single-parameter core component; sh:pattern also has sh:flags.
            if let Some(name) = result
                .source_component
                .strip_prefix(sparq_shacl::model::SH)
                .and_then(|name| name.strip_suffix("ConstraintComponent"))
                .filter(|name| !name.is_empty())
            {
                let (first, rest) = name.split_at(1);
                parameters.push(sh(&format!("{}{rest}", first.to_ascii_lowercase())));
                if name == "Pattern" {
                    parameters.push(sh("flags"));
                }
            }
        }
        for parameter in parameters {
            let name = local_name(&parameter).to_string();
            // A blank node of the shapes graph (a list, an inline shape) means
            // nothing in the data graph.
            let value = self.shapes.object(&result.source_shape, &parameter);
            if let Some(value) = value.filter(|value| !matches!(value, Term::BlankNode(_))) {
                if !out.iter().any(|(bound, _)| *bound == name)
                    && oxrdf::Variable::new(&name).is_ok()
                {
                    out.push((name, value));
                }
            }
        }
        out
    }
}

/// Whether SPARQL text uses the variable `name`, as `$name` or `?name`.
fn mentions(text: &str, name: &str) -> bool {
    ['$', '?'].into_iter().any(|sigil| {
        text.match_indices(&format!("{sigil}{name}"))
            .any(|(at, found)| {
                !text[at + found.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
    })
}

/// Fills `{$name}` and `{?name}` in a message.
fn fill(message: &str, bindings: &[(String, Term)]) -> String {
    bindings
        .iter()
        .fold(message.to_string(), |text, (name, term)| {
            text.replace(&format!("{{${name}}}"), &plain(term))
                .replace(&format!("{{?{name}}}"), &plain(term))
        })
}

fn plain(term: &Term) -> String {
    match term {
        Term::NamedNode(iri) => iri.as_str().to_string(),
        Term::Literal(literal) => literal.value().to_string(),
        Term::BlankNode(_) | Term::Triple(_) => term.to_string(),
    }
}

/// A short form of a term for a message; the exact term is in the changes.
fn shown(term: &Term) -> String {
    let text = match term {
        Term::NamedNode(iri) => local_name(iri.as_str()).to_string(),
        Term::Literal(literal) => format!("“{}”", literal.value()),
        Term::BlankNode(_) => "the unnamed node".to_string(),
        Term::Triple(_) => "the statement".to_string(),
    };
    match text.char_indices().nth(MAX_COMPARED_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

// ---- value repairs ----------------------------------------------------------

/// The allowed values most like `value`, nearest first.
fn closest<'t>(value: &Term, allowed: &'t [Term]) -> Vec<&'t Term> {
    let key = |term: &Term| -> Vec<char> {
        let text = match term {
            Term::NamedNode(iri) => local_name(iri.as_str()).to_string(),
            other => plain(other),
        };
        text.to_lowercase()
            .chars()
            .take(MAX_COMPARED_CHARS)
            .collect()
    };
    let wanted = key(value);
    let mut ranked: Vec<(usize, &Term)> = allowed
        .iter()
        .take(MAX_COMPARED_VALUES)
        .map(|candidate| (edit_distance(&wanted, &key(candidate)), candidate))
        .collect();
    sort_by_key(&mut ranked, |(distance, _)| *distance); // stable: ties keep list order
    ranked
        .into_iter()
        .take(MAX_CLOSEST)
        .map(|(_, candidate)| candidate)
        .collect()
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(x != y);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// `value` with `datatype`, when that loses no information a person would miss:
/// the same text, or a number or timestamp rewritten in the target's own form.
fn cast(value: &Term, datatype: &str) -> Option<Term> {
    if datatype == "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString"
        || datatype == "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString"
    {
        return None; // the language is not in the data
    }
    let text = match value {
        Term::Literal(literal) => literal.value(),
        Term::NamedNode(iri) if datatype == format!("{XSD}anyURI") => iri.as_str(),
        _ => return None,
    };
    let valid = |text: &str| {
        let literal = Literal::new_typed_literal(text, NamedNode::new(datatype).ok()?);
        (is_well_formed_literal(&literal) && Term::from(literal.clone()) != *value)
            .then(|| literal.into())
    };
    if datatype == format!("{XSD}string") {
        return valid(text);
    }
    let text = text.trim();
    valid(text).or_else(|| match datatype.strip_prefix(XSD)? {
        "boolean" => match text.to_ascii_lowercase().as_str() {
            "true" | "yes" => valid("true"),
            "false" | "no" => valid("false"),
            _ => None,
        },
        // "42.0" is the integer 42; "42.5" is no integer.
        "integer" | "int" | "long" | "short" | "nonNegativeInteger" | "positiveInteger" => {
            let (whole, fraction) = text.split_once('.')?;
            fraction
                .bytes()
                .all(|digit| digit == b'0')
                .then(|| valid(whole))?
        }
        "date" => {
            let (day, _) = text.split_once('T')?;
            let timestamp = Literal::new_typed_literal(
                text,
                NamedNode::new_unchecked(format!("{XSD}dateTime")),
            );
            is_well_formed_literal(&timestamp).then(|| valid(day))?
        }
        _ => None,
    })
}

/// A literal holding an absolute IRI as that IRI, or an IRI as text.
fn convert_kind(value: &Term, allowed: &[String]) -> Option<Term> {
    let allows = |name: &str| {
        allowed
            .iter()
            .any(|kind| kind.strip_prefix(sparq_shacl::model::SH) == Some(name))
    };
    let allows_iri = allows("IRI") || allows("BlankNodeOrIRI") || allows("IRIOrLiteral");
    match value {
        Term::Literal(literal) if allows_iri => {
            NamedNode::new(literal.value().trim()).ok().map(Term::from)
        }
        Term::NamedNode(iri) if allows("Literal") => Some(
            Literal::new_typed_literal(
                iri.as_str(),
                NamedNode::new_unchecked(format!("{XSD}anyURI")),
            )
            .into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literal(text: &str, datatype: &str) -> Term {
        Literal::new_typed_literal(text, NamedNode::new_unchecked(format!("{XSD}{datatype}")))
            .into()
    }

    fn cast_to(value: Term, datatype: &str) -> Option<Term> {
        cast(&value, &format!("{XSD}{datatype}"))
    }

    #[test]
    fn casts_keep_the_value_or_are_not_offered() {
        for (value, from, to, expected) in [
            ("42", "string", "integer", Some("42")),
            (" 42 ", "string", "integer", Some("42")),
            ("42.0", "decimal", "integer", Some("42")),
            ("42.5", "decimal", "integer", None),
            ("many", "string", "integer", None),
            ("300", "string", "byte", None),
            ("Yes", "string", "boolean", Some("true")),
            ("no", "string", "boolean", Some("false")),
            ("FALSE", "string", "boolean", Some("false")),
            ("maybe", "string", "boolean", None),
            (
                "2026-01-02T03:04:05Z",
                "dateTime",
                "date",
                Some("2026-01-02"),
            ),
            ("next week", "string", "date", None),
            ("soonTlater", "string", "date", None),
            ("41", "integer", "string", Some("41")),
        ] {
            assert_eq!(
                cast_to(literal(value, from), to),
                expected.map(|text| literal(text, to)),
                "{value} as {to}"
            );
        }
        let tagged: Term = Literal::new_language_tagged_literal("hi", "en")
            .unwrap()
            .into();
        assert_eq!(cast_to(tagged, "string"), Some(literal("hi", "string")));
        let iri: Term = NamedNode::new_unchecked("urn:x").into();
        assert_eq!(
            cast_to(iri.clone(), "anyURI"),
            Some(literal("urn:x", "anyURI"))
        );
        assert_eq!(cast_to(iri, "string"), None);
        for language in ["langString", "dirLangString"] {
            let datatype = format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{language}");
            assert_eq!(cast(&literal("hi", "string"), &datatype), None);
        }
    }

    #[test]
    fn a_value_changes_its_kind_only_to_one_that_is_allowed() {
        let iri: Term = NamedNode::new_unchecked("urn:x").into();
        let convert = |value: &Term, kinds: &[&str]| {
            let kinds: Vec<_> = kinds.iter().map(|kind| sh(kind)).collect();
            convert_kind(value, &kinds)
        };
        for kind in ["IRI", "BlankNodeOrIRI", "IRIOrLiteral"] {
            assert_eq!(
                convert(&literal(" urn:x ", "string"), &[kind]),
                Some(iri.clone()),
                "{kind}"
            );
            assert_eq!(
                convert(&literal("no iri", "string"), &[kind]),
                None,
                "{kind}"
            );
            assert_eq!(convert(&iri, &[kind]), None, "{kind}");
        }
        assert_eq!(
            convert(&literal("urn:x", "string"), &["BlankNode", "Literal"]),
            None
        );
        assert_eq!(
            convert(&iri, &["BlankNode", "Literal"]),
            Some(literal("urn:x", "anyURI"))
        );
        assert_eq!(convert(&iri, &["BlankNode"]), None);
    }

    #[test]
    fn closest_ranks_by_edit_distance_ignoring_case() {
        let allowed: Vec<Term> = ["Draft", "Published", "Archived", "Deleted"]
            .iter()
            .map(|text| literal(text, "string"))
            .collect();
        let near = closest(&literal("publishd", "string"), &allowed);
        assert_eq!(near[0], &allowed[1]);
        assert_eq!(near.len(), MAX_CLOSEST);
        assert!(closest(&literal("x", "string"), &[]).is_empty());
        assert_eq!(edit_distance(&['a', 'b'], &['b']), 1);
        assert_eq!(edit_distance(&[], &['b']), 1);
        for (a, b, distance) in [
            ("kitten", "sitting", 3),
            ("saturday", "sunday", 3),
            ("abc", "", 3),
            ("abc", "xabcy", 2),
            ("abc", "cab", 2),
            ("same", "same", 0),
        ] {
            let [a, b]: [Vec<char>; 2] = [a, b].map(|text| text.chars().collect());
            assert_eq!(
                (edit_distance(&a, &b), edit_distance(&b, &a)),
                (distance, distance)
            );
        }
    }

    #[test]
    fn mentions_matches_whole_variable_names() {
        assert!(mentions("DELETE { ?s ?p $value }", "value"));
        assert!(!mentions("DELETE { ?s ?p $values }", "value"));
        assert!(mentions("$values $value", "value"));
        assert!(!mentions("value", "value"));
    }
}
