//! Helpers for the tests that edit the form of `ex:alice`.
#![allow(dead_code)] // each test binary uses some of them

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_forms::{
    derive_form, review, BlankNodeLabels, ChangeSet, FormDescription, FormEdit, FormField,
    FormOptions, FormValue, Review, ReviewOptions, TermRef,
};
use std::collections::BTreeSet;

pub const PREFIXES: &str = r#"
  @prefix sh: <http://www.w3.org/ns/shacl#> .
  @prefix dash: <http://datashapes.org/dash#> .
  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
  @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
  @prefix ex: <http://example.org/> .
"#;

pub fn graph(ttl: &str) -> Graph {
    Graph::load_dataset(&format!("{PREFIXES}{ttl}"), "trig").unwrap()
}

pub fn iri(local: &str) -> TermRef {
    TermRef::from_term(&node(local))
}

pub fn node(local: &str) -> Term {
    NamedNode::new_unchecked(format!("http://example.org/{local}")).into()
}

pub fn text(value: &str) -> TermRef {
    TermRef {
        kind: "literal".into(),
        value: value.into(),
        ..TermRef::default()
    }
}

pub fn options() -> FormOptions {
    FormOptions {
        blank_nodes: BlankNodeLabels::Source,
        ..FormOptions::default()
    }
}

pub fn form(data: &Graph, shapes: &Graph) -> FormDescription {
    derive_form(data, shapes, &node("alice"), &options())
}

pub fn field<'a>(form: &'a mut FormDescription, label: &str) -> &'a mut FormField {
    form.groups
        .iter_mut()
        .flat_map(|group| &mut group.fields)
        .find(|field| field.label == label)
        .unwrap_or_else(|| panic!("no field {label}"))
}

pub fn set(form: &mut FormDescription, label: &str, values: &[TermRef]) {
    field(form, label).values = values
        .iter()
        .map(|term| FormValue {
            term: term.clone(),
            ..FormValue::default()
        })
        .collect();
}

pub fn guarded() -> ReviewOptions {
    ReviewOptions {
        guard: true,
        ..ReviewOptions::default()
    }
}

/// Reviews `change` applied to the form of ex:alice.
pub fn edit(data: &Graph, shapes: &Graph, change: impl FnOnce(&mut FormDescription)) -> Review {
    let before = form(data, shapes);
    let mut edited = before.clone();
    change(&mut edited);
    let edit = FormEdit {
        before: Some(before),
        edited: Some(edited),
        patch: ChangeSet::default(),
    };
    review(data, shapes, &node("alice"), &options(), &edit, &guarded()).unwrap()
}

pub fn apply(data: &Graph, update: &str) -> Graph {
    sparq_engine::update(data, update).unwrap_or_else(|error| panic!("{error}\n{update}"))
}

/// Every triple of the default graph, blank nodes as `_`.
pub fn triples(data: &Graph) -> BTreeSet<String> {
    rows(data, "SELECT ?s ?p ?o { ?s ?p ?o }")
}

pub fn rows(data: &Graph, query: &str) -> BTreeSet<String> {
    let result = sparq_engine::query(data, query).unwrap();
    result
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|term| match term {
                    Some(Term::BlankNode(_)) => "_".to_string(),
                    Some(term) => term.to_string(),
                    None => "-".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}
