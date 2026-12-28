//! `review`: live validation of an edit, guard mode, the commit update, `dash:composite`
//! and working copies. Every update a review returns is run, so these tests hold
//! the promise that what was shown is what gets written.

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_forms::{
    derive_form, review, BlankNodeLabels, ChangeSet, FormDescription, FormEdit, FormField,
    FormOptions, FormValue, RefusalReason, Review, ReviewOptions, SuggestionKind, TermRef,
    TripleRef, INVALID_VALUE,
};
use std::collections::BTreeSet;

const PREFIXES: &str = r#"
  @prefix sh: <http://www.w3.org/ns/shacl#> .
  @prefix dash: <http://datashapes.org/dash#> .
  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
  @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
  @prefix ex: <http://example.org/> .
"#;

const SHAPES: &str = r#"
  ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:name ; sh:name "Name" ; sh:minCount 1 ; sh:minLength 2 ] ;
    sh:property [ sh:path ex:email ; sh:name "Email" ; sh:pattern "@" ;
                  sh:severity sh:Warning ] ;
    sh:property [ sh:path ex:homepage ; sh:name "Homepage" ; sh:nodeKind sh:IRI ] ;
    sh:property [ sh:path ex:address ; sh:name "Address" ; sh:node ex:AddressShape ;
                  dash:composite true ] .
  ex:AddressShape a sh:NodeShape ;
    sh:property [ sh:path ex:city ; sh:name "City" ; sh:maxCount 1 ] ;
    sh:property [ sh:path ex:geo ; sh:name "Geo" ; dash:composite true ] .
"#;

fn graph(ttl: &str) -> Graph {
    Graph::load_dataset(&format!("{PREFIXES}{ttl}"), "trig").unwrap()
}

fn iri(local: &str) -> TermRef {
    TermRef::from_term(&node(local))
}

fn node(local: &str) -> Term {
    NamedNode::new_unchecked(format!("http://example.org/{local}")).into()
}

fn text(value: &str) -> TermRef {
    TermRef {
        kind: "literal".into(),
        value: value.into(),
        datatype: None,
        language: None,
    }
}

fn options() -> FormOptions {
    FormOptions {
        blank_nodes: BlankNodeLabels::Source,
        ..FormOptions::default()
    }
}

fn form(data: &Graph, shapes: &Graph) -> FormDescription {
    derive_form(data, shapes, &node("alice"), &options())
}

fn field<'a>(form: &'a mut FormDescription, label: &str) -> &'a mut FormField {
    form.groups
        .iter_mut()
        .flat_map(|group| &mut group.fields)
        .find(|field| field.label == label)
        .unwrap_or_else(|| panic!("no field {label}"))
}

fn set(form: &mut FormDescription, label: &str, values: &[TermRef]) {
    field(form, label).values = values
        .iter()
        .map(|term| FormValue {
            term: term.clone(),
            nested: None,
        })
        .collect();
}

fn guarded() -> ReviewOptions {
    ReviewOptions {
        guard: true,
        ..ReviewOptions::default()
    }
}

/// Reviews `change` applied to the form of ex:alice.
fn edit(data: &Graph, shapes: &Graph, change: impl FnOnce(&mut FormDescription)) -> Review {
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

fn apply(data: &Graph, update: &str) -> Graph {
    sparq_engine::update(data, update).unwrap_or_else(|error| panic!("{error}\n{update}"))
}

/// Every triple of the default graph, blank nodes as `_`.
fn triples(data: &Graph) -> BTreeSet<String> {
    rows(data, "SELECT ?s ?p ?o { ?s ?p ?o }")
}

fn rows(data: &Graph, query: &str) -> BTreeSet<String> {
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

const ALICE: &str = r#"
  ex:alice a ex:Person ; ex:name "Alice" ; ex:email "a@example.org" .
"#;

#[test]
fn an_edit_is_validated_on_an_overlay_and_written_exactly() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let stored = triples(&data);
    let bad = edit(&data, &shapes, |form| set(form, "Name", &[text("A")]));

    let mut shown = bad.description.clone();
    let name = field(&mut shown, "Name");
    assert_eq!(name.values[0].term, text("A"), "the edited value is kept");
    assert_eq!(
        name.validation[0].source_component,
        "http://www.w3.org/ns/shacl#MinLengthConstraintComponent"
    );
    assert_eq!(triples(&data), stored, "the store is untouched");
    assert!(bad.refusals.is_empty());
    let guard = bad.guard.unwrap();
    assert!(!guard.passes);
    assert_eq!(guard.new[0].value, Some(text("A")));

    let good = edit(&data, &shapes, |form| set(form, "Name", &[text("Al")]));
    assert!(good.guard.unwrap().passes);
    let after = triples(&apply(&data, &good.update.unwrap()));
    assert!(after.contains("<http://example.org/alice> <http://example.org/name> \"Al\""));
    assert_eq!(after.len(), stored.len());
}

#[test]
fn no_change_and_refusal_are_told_apart() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let same = edit(&data, &shapes, |_| {});
    assert!(same.update.is_none() && same.refusals.is_empty() && same.changes.is_empty());

    let refused = edit(&data, &shapes, |form| {
        set(
            form,
            "Homepage",
            &[TermRef {
                kind: "iri".into(),
                ..text("not an iri")
            }],
        );
        set(form, "Name", &[text("A")]);
    });
    assert!(refused.update.is_none());
    assert_eq!(refused.refusals.len(), 1);
    assert_eq!(refused.refusals[0].reason, RefusalReason::InvalidTerm);
    let mut shown = refused.description;
    assert_eq!(
        field(&mut shown, "Homepage").validation[0].source_component,
        INVALID_VALUE
    );
    // The rest of the form is still checked.
    assert_eq!(field(&mut shown, "Name").validation.len(), 1);
}

#[test]
fn a_value_the_form_cannot_represent_is_refused_not_dropped() {
    let shapes = graph(SHAPES);
    let data = graph(r#"ex:alice a ex:Person ; ex:name "Alice"@en--ltr ."#);
    let review = edit(&data, &shapes, |form| set(form, "Name", &[text("Alicia")]));
    assert_eq!(review.refusals[0].reason, RefusalReason::NotAddressable);
    assert!(review.update.is_none());
}

#[test]
fn an_edit_the_description_forged_as_writable_is_refused() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
             sh:property [ sh:path ex:name ; sh:name "Name" ; dash:readOnly true ] ;
             sh:property [ sh:path ex:email ; sh:name "Email" ] ."#,
    );
    let data = graph(ALICE);
    for forge in [false, true] {
        let review = edit(&data, &shapes, |form| {
            field(form, "Name").editable |= forge;
            set(form, "Name", &[text("Mallory")]);
            set(form, "Email", &[text("m@example.org")]);
        });
        assert_eq!(review.refusals[0].reason, RefusalReason::UnwritableField);
        assert!(review.update.is_none());
    }
}

#[test]
fn guard_blocks_only_new_violations_that_block_conformance() {
    let shapes = graph(SHAPES);
    let data = graph(
        r#"ex:alice a ex:Person ; ex:name "Alice" ; ex:homepage "old text" .
           ex:bob a ex:Person ; ex:name "B" ."#,
    );
    // Bob's short name and Alice's homepage are violations already.
    let unrelated = edit(&data, &shapes, |form| set(form, "Name", &[text("Alicia")]));
    let guard = unrelated.guard.unwrap();
    assert!(guard.passes);
    assert_eq!((guard.remaining, guard.resolved), (2, 0));

    let fixed = edit(&data, &shapes, |form| {
        set(form, "Homepage", &[iri("home")]);
    });
    let guard = fixed.guard.unwrap();
    assert!(guard.passes);
    assert_eq!((guard.remaining, guard.resolved), (1, 1));

    // Another invalid value is a new violation, not the old one.
    let other = edit(&data, &shapes, |form| {
        set(form, "Homepage", &[text("new text")])
    });
    assert!(!other.guard.unwrap().passes);

    // A warning shows at the field and does not block.
    let mut warned = edit(&data, &shapes, |form| set(form, "Email", &[text("none")]));
    assert!(warned.guard.unwrap().passes);
    assert_eq!(field(&mut warned.description, "Email").validation.len(), 1);
}

#[test]
fn guard_follows_the_declared_conformance_severities() {
    let shapes = graph(&format!(
        "{SHAPES} ex:Strict sh:conformanceDisallows sh:Warning , sh:Violation ."
    ));
    let review = edit(&graph(ALICE), &shapes, |form| {
        set(form, "Email", &[text("none")])
    });
    assert!(!review.guard.unwrap().passes);
}

#[test]
fn guard_sees_a_violation_the_edit_causes_elsewhere() {
    let shapes = graph(
        r#"ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
             sh:property [ sh:path ex:desk ; sh:name "Desk" ] .
           ex:DeskShape a sh:NodeShape ; sh:targetClass ex:Desk ;
             sh:property [ sh:path [ sh:inversePath ex:desk ] ; sh:maxCount 1 ] ."#,
    );
    let data =
        graph("ex:alice a ex:Person . ex:bob a ex:Person ; ex:desk ex:d1 . ex:d1 a ex:Desk .");
    let review = edit(&data, &shapes, |form| set(form, "Desk", &[iri("d1")]));
    let guard = review.guard.unwrap();
    assert!(!guard.passes);
    assert_eq!(guard.new[0].focus, iri("d1"));
    let mut shown = review.description;
    assert!(field(&mut shown, "Desk").validation.is_empty());
}

#[test]
fn a_store_that_changed_since_is_stale() {
    let shapes = graph(SHAPES);
    let before = form(&graph(ALICE), &shapes);
    let mut edited = before.clone();
    set(&mut edited, "Name", &[text("Alicia")]);
    let edit = FormEdit {
        before: Some(before),
        edited: Some(edited),
        ..FormEdit::default()
    };
    let run = |data: &str| {
        review(
            &graph(data),
            &shapes,
            &node("alice"),
            &options(),
            &edit,
            &guarded(),
        )
        .unwrap()
    };
    let changed = run(r#"ex:alice a ex:Person ; ex:name "Ally" ; ex:email "a@example.org" ."#);
    assert_eq!(changed.refusals[0].reason, RefusalReason::Stale);
    assert!(changed.update.is_none());
    // Keeping the edit applies what was edited, and nothing else.
    let keep = ReviewOptions {
        rebase: true,
        ..guarded()
    };
    let now = graph(r#"ex:alice a ex:Person ; ex:name "Alice" ; ex:email "new@example.org" ."#);
    let kept = review(&now, &shapes, &node("alice"), &options(), &edit, &keep).unwrap();
    let after = triples(&apply(&now, &kept.update.unwrap()));
    for value in ["\"Alicia\"", "\"new@example.org\""] {
        assert!(after.iter().any(|row| row.ends_with(value)), "{after:?}");
    }
    assert_eq!(after.len(), 3);
    // A change this form does not show does not matter to it.
    let elsewhere = run(&format!("{ALICE} ex:bob a ex:Person ; ex:name \"Bob\" ."));
    assert!(elsewhere.refusals.is_empty() && elsewhere.update.is_some());
}

#[test]
fn a_nested_blank_node_is_found_by_its_surroundings() {
    let shapes = graph(SHAPES);
    let data = graph(
        r#"ex:alice a ex:Person ; ex:name "Alice" ;
             ex:address [ ex:city "Oslo" ] , [ ex:city "Bergen" ] ."#,
    );
    let review = edit(&data, &shapes, |form| {
        let address = field(form, "Address")
            .values
            .iter_mut()
            .filter_map(|value| value.nested.as_deref_mut())
            .find(|nested| nested.groups[0].fields[0].values[0].term.value == "Oslo")
            .unwrap();
        set(address, "City", &[text("Paris")]);
    });
    assert_eq!(review.refusals, []);
    let after = apply(&data, &review.update.unwrap());
    assert_eq!(
        rows(&after, "SELECT ?c { ?a <http://example.org/city> ?c }"),
        ["\"Bergen\"", "\"Paris\""].map(String::from).into()
    );
    assert_eq!(triples(&after).len(), triples(&data).len());
}

#[test]
fn blank_nodes_that_cannot_be_told_apart_are_refused() {
    let shapes = graph(SHAPES);
    let data = graph(
        r#"ex:alice a ex:Person ; ex:name "Alice" ;
             ex:address [ ex:city "Oslo" ] , [ ex:city "Oslo" ] ."#,
    );
    let review = edit(&data, &shapes, |form| {
        let nested = field(form, "Address").values[0].nested.as_deref_mut();
        set(nested.unwrap(), "City", &[text("Paris")]);
    });
    assert_eq!(review.refusals[0].reason, RefusalReason::NotAddressable);
    assert!(review.update.is_none());
}

#[test]
fn a_new_blank_node_is_minted_with_its_values() {
    let shapes = graph(SHAPES);
    let data = graph(ALICE);
    let review = edit(&data, &shapes, |form| {
        let new = TermRef {
            kind: "bnode".into(),
            ..text("new-1")
        };
        set(form, "Address", &[new]);
    });
    let after = apply(&data, &review.update.unwrap());
    assert_eq!(
        rows(&after, "SELECT ?a { ?s <http://example.org/address> ?a }"),
        ["_".to_string()].into()
    );
}

const HOUSE: &str = r#"
  ex:alice a ex:Person ; ex:name "Alice" ; ex:address ex:home .
  ex:home ex:city "Oslo" ; ex:geo ex:point .
  ex:point ex:lat 59 .
"#;

#[test]
fn removing_a_composite_value_deletes_its_parts() {
    let shapes = graph(SHAPES);
    let data = graph(HOUSE);
    let review = edit(&data, &shapes, |form| set(form, "Address", &[]));
    assert_eq!(review.changes.removed.len(), 4, "{:?}", review.changes);
    let after = apply(&data, &review.update.unwrap());
    assert_eq!(triples(&after).len(), 2);
}

#[test]
fn a_suggestion_to_remove_a_part_previews_all_it_deletes() {
    let shapes = graph(
        "ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
           sh:property [ sh:path ex:address ; sh:name \"Address\" ; sh:maxCount 1 ;
                         dash:composite true ] .",
    );
    let data = graph(
        "ex:alice ex:address ex:home , ex:work . ex:home ex:city \"Oslo\" .
         ex:work ex:city \"Bergen\" .",
    );
    let mut review = edit(&data, &shapes, |_| {});
    let hints = &field(&mut review.description, "Address").validation;
    let suggestion = &hints[0].suggestions[0];
    assert_eq!(suggestion.kind, SuggestionKind::RemoveValue);
    assert_eq!(suggestion.changes.removed.len(), 2);
    let after = apply(&data, suggestion.update.as_ref().unwrap());
    assert_eq!(triples(&after).len(), 2);
}

#[test]
fn a_composite_part_in_use_elsewhere_is_kept_and_reported() {
    let shapes = graph(SHAPES);
    let data = graph(&format!("{HOUSE} ex:bob ex:address ex:home ."));
    let review = edit(&data, &shapes, |form| set(form, "Address", &[]));
    assert_eq!(review.changes.removed.len(), 1);
    assert_eq!(review.notes.len(), 1);
}

// ---- suggestions -----------------------------------------------------------

/// Accepts the first suggestion of `kind` in the form of ex:alice and returns
/// the data after committing it, with the number of hints left.
fn accept(data: &str, shapes: &str, kind: SuggestionKind) -> (BTreeSet<String>, usize) {
    let (data, shapes) = (graph(data), graph(shapes));
    let first = edit(&data, &shapes, |_| {});
    let suggestion = hints(&first.description)
        .flat_map(|hint| &hint.suggestions)
        .find(|suggestion| suggestion.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} in {:#?}", first.description))
        .clone();
    let edit = FormEdit {
        patch: suggestion.changes.clone(),
        ..FormEdit::default()
    };
    let opts = ReviewOptions {
        rederive: true,
        ..guarded()
    };
    let next = review(&data, &shapes, &node("alice"), &options(), &edit, &opts).unwrap();
    assert!(next.guard.as_ref().unwrap().passes);
    assert_eq!(next.changes, suggestion.changes, "preview equals commit");
    let committed = triples(&apply(&data, next.update.as_ref().unwrap()));
    // The suggestion's own update does the same.
    let own = suggestion.update.expect("the change has an update");
    assert_eq!(triples(&apply(&data, &own)), committed);
    let left = hints(&next.description).count();
    (committed, left)
}

fn hints(
    form: &FormDescription,
) -> impl Iterator<Item = &sparq_forms::description::ValidationHint> {
    form.groups
        .iter()
        .flat_map(|group| &group.fields)
        .flat_map(|field| &field.validation)
        .chain(&form.validation)
}

fn person(property: &str) -> String {
    format!("ex:S a sh:NodeShape ; sh:targetNode ex:alice ; sh:property [ {property} ] .")
}

#[test]
fn each_built_in_suggestion_repairs_its_violation() {
    use SuggestionKind::*;
    for (kind, data, property, expected) in [
        (
            RequiredValue,
            "ex:alice ex:p 1 .",
            "sh:path ex:p ; sh:hasValue 2",
            Some("2"),
        ),
        (
            ClosestValue,
            r#"ex:alice ex:p "publishd" ."#,
            r#"sh:path ex:p ; sh:in ( "draft" "published" )"#,
            Some("\"published\""),
        ),
        (
            CastDatatype,
            r#"ex:alice ex:p "42" ."#,
            "sh:path ex:p ; sh:datatype xsd:integer",
            Some("42"),
        ),
        (
            ConvertNodeKind,
            r#"ex:alice ex:p "http://example.org/x" ."#,
            "sh:path ex:p ; sh:nodeKind sh:IRI",
            Some("<http://example.org/x>"),
        ),
        (
            RemoveValue,
            "ex:alice ex:p 1 , 2 .",
            "sh:path ex:p ; sh:maxCount 1",
            None,
        ),
    ] {
        let (after, left) = accept(data, &person(property), kind);
        assert_eq!(left, 0, "{kind:?} leaves a violation");
        if let Some(expected) = expected {
            assert!(
                after.iter().any(|row| row.contains(expected)),
                "{kind:?}: {after:?}"
            );
        }
    }
}

#[test]
fn a_suggestion_for_an_edited_value_builds_on_the_edit() {
    let shapes = graph(&person(r#"sh:path ex:p ; sh:in ( "draft" "published" )"#));
    let data = graph(r#"ex:alice ex:p "draft" ."#);
    let mut edited = form(&data, &shapes);
    set(&mut edited, "p", &[text("publishd")]);
    let shown = edit(&data, &shapes, |form| *form = edited.clone());
    let repair = &hints(&shown.description).next().unwrap().suggestions[0];
    let edit = FormEdit {
        edited: Some(edited),
        patch: repair.changes.clone(),
        ..FormEdit::default()
    };
    let opts = ReviewOptions {
        rederive: true,
        ..guarded()
    };
    let next = review(&data, &shapes, &node("alice"), &options(), &edit, &opts).unwrap();
    assert!(next.guard.unwrap().passes);
    assert!(next.outside.is_empty(), "the field shows it");
    assert_eq!(next.changes.added.len(), 1);
    let after = triples(&apply(&data, &next.update.unwrap()));
    let expected = "<http://example.org/alice> <http://example.org/p> \"published\"";
    assert_eq!(after, [expected.to_string()].into());
}

#[test]
fn a_default_value_is_offered_when_it_does_not_already_satisfy_the_count() {
    let default = |count: u8| {
        let shapes = graph(&person(&format!(
            "sh:path ex:p ; sh:minCount {count} ; sh:defaultValue 5"
        )));
        let review = edit(&graph("ex:alice a ex:P ."), &shapes, |_| {});
        let hints: Vec<_> = hints(&review.description).cloned().collect();
        hints
    };
    assert!(default(1).is_empty());
    let suggestion = &default(2)[0].suggestions[0];
    assert_eq!(suggestion.kind, SuggestionKind::DefaultValue);
    assert_eq!(suggestion.changes.added[0].object.value, "5");
}

#[test]
fn removing_a_value_is_not_offered_when_it_would_leave_too_few() {
    let (data, shapes) = (
        graph("ex:alice ex:p 1 ."),
        graph(&person(
            "sh:path ex:p ; sh:minCount 1 ; sh:datatype xsd:date",
        )),
    );
    let review = edit(&data, &shapes, |_| {});
    let hint = hints(&review.description).next().unwrap();
    assert!(hint.suggestions.is_empty(), "{hint:?}");
}

const GENERATOR: &str = r#"
  sh:MaxLengthConstraintComponent dash:suggestionGenerator ex:Shorten .
  ex:Shorten a dash:SPARQLUpdateSuggestionGenerator ;
    sh:message "Shorten {$value} to {$maxLength} characters" ;
    sh:update """DELETE { $focusNode $predicate $value }
                 INSERT { $focusNode $predicate $short }
                 WHERE { BIND(SUBSTR($value, 1, $maxLength) AS $short) }""" .
"#;

#[test]
fn a_generator_on_a_component_is_offered_with_its_parameters() {
    let shapes = format!("{GENERATOR} {}", person("sh:path ex:p ; sh:maxLength 3"));
    let (after, left) = accept(
        r#"ex:alice ex:p "abcdef" ."#,
        &shapes,
        SuggestionKind::SparqlUpdate,
    );
    assert_eq!(left, 0);
    assert_eq!(
        after,
        ["<http://example.org/alice> <http://example.org/p> \"abc\"".to_string()].into()
    );
    let review = edit(
        &graph(r#"ex:alice ex:p "abcdef" ."#),
        &graph(&shapes),
        |_| {},
    );
    let hint = hints(&review.description).next().unwrap();
    assert_eq!(
        hint.suggestions[0].message,
        "Shorten abcdef to 3 characters"
    );
}

#[test]
fn a_hostile_generator_offers_nothing() {
    for update in [
        "LOAD <http://example.org/evil>",
        "DROP ALL",
        "DELETE { ?s ?p ?o } WHERE { ?s ?p ?o } ; DROP ALL",
        "INSERT { GRAPH ex:g { $focusNode ex:q 1 } } WHERE {}",
        "INSERT { $focusNode ex:q ?o } WHERE { GRAPH ?g { ?s ?p ?o } }",
        "INSERT { $focusNode ex:q ?o } WHERE { SERVICE <http://example.org/> { ?s ?p ?o } }",
        "INSERT { $focusNode ex:q ?o } USING ex:g WHERE { ?s ?p ?o }",
    ] {
        let shapes = graph(&format!(
            r#"ex:Decl sh:declare [ sh:prefix "ex" ; sh:namespace "http://example.org/"^^xsd:anyURI ] .
               sh:MaxLengthConstraintComponent dash:suggestionGenerator
                 [ a dash:SPARQLUpdateSuggestionGenerator ; sh:prefixes ex:Decl ;
                   sh:update "{update}" ] .
               {}"#,
            person("sh:path ex:p ; sh:maxLength 3 ; sh:minCount 1")
        ));
        let review = edit(&graph(r#"ex:alice ex:p "abcdef" ."#), &shapes, |_| {});
        let hint = hints(&review.description).next().unwrap();
        assert!(hint.suggestions.is_empty(), "{update}: {hint:?}");
    }
}

#[test]
fn a_forged_patch_term_is_refused() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let edit = FormEdit {
        patch: ChangeSet {
            added: vec![TripleRef {
                subject: iri("alice"),
                predicate: "http://example.org/p> ?o } ; DROP ALL ; INSERT { <a".into(),
                object: text("x"),
            }],
            removed: vec![],
        },
        ..FormEdit::default()
    };
    let review = review(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        &edit,
        &guarded(),
    )
    .unwrap();
    assert_eq!(review.refusals[0].reason, RefusalReason::InvalidTerm);
    assert!(review.update.is_none());
}

// ---- working copies --------------------------------------------------------

const DRAFT: &str = "urn:sparq:form-draft:1";

fn draft_options(load: bool) -> ReviewOptions {
    ReviewOptions {
        rederive: load,
        working_copy: Some(DRAFT.into()),
        load_working_copy: load,
        ..guarded()
    }
}

#[test]
fn a_working_copy_survives_a_round_trip_without_asserting_anything() {
    let shapes = graph(SHAPES);
    let data = graph(r#"ex:alice a ex:Person ; ex:name "Alice" ; ex:address [ ex:city "Oslo" ] ."#);
    let mut edited = form(&data, &shapes);
    set(&mut edited, "Name", &[text("Draft name")]);
    let nested = field(&mut edited, "Address").values[0]
        .nested
        .as_deref_mut();
    set(nested.unwrap(), "City", &[text("Bergen")]);
    let edit = FormEdit {
        edited: Some(edited),
        ..FormEdit::default()
    };
    let alice = node("alice");
    let saving = review(
        &data,
        &shapes,
        &alice,
        &options(),
        &edit,
        &draft_options(false),
    )
    .unwrap();
    let updates = saving.working_copy.unwrap();
    let saved = apply(&data, &updates.save);

    assert_eq!(
        triples(&saved),
        triples(&data),
        "the default graph is as it was"
    );
    for value in ["Draft name", "Bergen"] {
        let query = format!("SELECT ?g {{ GRAPH ?g {{ ?s ?p \"{value}\" }} }}");
        assert!(rows(&saved, &query).is_empty(), "{value} is asserted");
    }

    let open = |data: &Graph| {
        review(
            data,
            &shapes,
            &alice,
            &options(),
            &FormEdit::default(),
            &draft_options(true),
        )
        .map_err(|refusal| refusal.message)
    };
    let opened = open(&saved).unwrap();
    assert_eq!(opened.changes, saving.changes);
    let mut shown = opened.description;
    assert_eq!(field(&mut shown, "Name").values[0].term, text("Draft name"));

    // Saving again replaces, applying writes and cleans up, discarding only cleans up.
    let again = opened.working_copy.unwrap();
    let resaved = apply(&saved, &again.save);
    assert_eq!(open(&resaved).unwrap().changes, saving.changes);
    let applied = apply(&saved, &again.apply.unwrap());
    assert_eq!(
        triples(&applied),
        triples(&apply(&data, &saving.update.unwrap()))
    );
    let discarded = apply(&saved, &again.discard);
    assert_eq!(triples(&discarded), triples(&data));
    for done in [&applied, &discarded] {
        assert!(rows(done, "SELECT ?g { GRAPH ?g { ?s ?p ?o } }").is_empty());
        assert!(open(done).is_err(), "there is no working copy any more");
    }
}

#[test]
fn a_result_about_the_resource_itself_is_shown_on_the_form() {
    let shapes = graph(&format!(
        "{SHAPES} ex:PersonShape sh:or ( [ sh:property [ sh:path ex:email ; sh:minCount 1 ] ]
           [ sh:property [ sh:path ex:homepage ; sh:minCount 1 ] ] ) ; sh:message \"No contact\" ."
    ));
    let data = graph("ex:alice a ex:Person ; ex:name \"Alice\" ; ex:email \"a@example.org\" .");
    let mut result = edit(&data, &shapes, |form| set(form, "Email", &[]));
    let shown: Vec<_> = result
        .description
        .validation
        .iter()
        .map(|hint| &hint.message)
        .collect();
    assert_eq!(shown, ["No contact"]);
    assert!(field(&mut result.description, "Email")
        .validation
        .is_empty());
}

#[test]
fn parts_that_link_to_each_other_do_not_multiply_without_bound() {
    let shapes = graph(
        "ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
           sh:property [ sh:path ex:part ; sh:name \"Part\" ; sh:node ex:S ] .",
    );
    let ring = |nodes: usize| {
        let links = |i| (0..nodes).map(move |j| format!("ex:n{i} ex:part ex:n{j} ."));
        let roots = (0..nodes).map(|i| format!("ex:alice ex:part ex:n{i} ."));
        graph(&roots.chain((0..nodes).flat_map(links)).collect::<String>())
    };
    fn count(form: &FormDescription) -> usize {
        let fields = form.groups.iter().flat_map(|group| &group.fields);
        fields
            .flat_map(|field| &field.values)
            .filter_map(|value| value.nested.as_deref())
            .map(|nested| 1 + count(nested))
            .sum()
    }
    assert!(!form(&ring(3), &shapes).sub_forms_cut);
    let large = form(&ring(40), &shapes);
    assert!(large.sub_forms_cut, "the renderer is told");
    assert_eq!(count(&large), 500);
}

#[test]
fn a_working_copy_name_cannot_carry_syntax() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let opts = ReviewOptions {
        working_copy: Some("urn:x> ; DROP ALL ; DROP GRAPH <urn:y".into()),
        ..guarded()
    };
    let result = review(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        &FormEdit::default(),
        &opts,
    );
    assert_eq!(result.unwrap_err().reason, RefusalReason::InvalidTerm);
}

// ---- random edits ----------------------------------------------------------

mod random {
    use super::*;
    use proptest::prelude::*;

    /// ex:alice with up to three addresses drawn from few enough cities that
    /// some are indistinguishable.
    fn data() -> impl Strategy<Value = (Vec<String>, Vec<Vec<u8>>)> {
        (
            prop::collection::vec("[ab]{1,3}", 0..3),
            prop::collection::vec(prop::collection::vec(0u8..3, 0..3), 0..4),
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 96,
            rng_seed: proptest::test_runner::RngSeed::Fixed(2715),
            ..ProptestConfig::default()
        })]

        /// Whatever the edit, a review either says why it cannot be written or
        /// returns an update whose effect is the overlay it validated.
        #[test]
        fn the_update_makes_the_reviewed_data(
            (names, addresses) in data(),
            new_name in "[ab]{0,3}",
            pick in 0usize..4,
            new_city in 0u8..4,
            drop_one in any::<bool>(),
        ) {
            let shapes = graph(SHAPES);
            let mut ttl = String::from("ex:alice a ex:Person .\n");
            for name in &names {
                ttl += &format!("ex:alice ex:name \"{name}\" .\n");
            }
            for cities in &addresses {
                let cities: String =
                    cities.iter().map(|city| format!("ex:city \"c{city}\" ; ")).collect();
                ttl += &format!("ex:alice ex:address [ {cities} ] .\n");
            }
            let data = graph(&ttl);
            let review = edit(&data, &shapes, |form| {
                set(form, "Name", &[text(&new_name)]);
                let addresses = &mut field(form, "Address").values;
                if drop_one && !addresses.is_empty() {
                    addresses.remove(0);
                }
                if let Some(nested) = addresses
                    .get_mut(pick)
                    .and_then(|value| value.nested.as_deref_mut())
                {
                    set(nested, "City", &[text(&format!("c{new_city}"))]);
                }
            });
            match (&review.update, review.refusals.as_slice()) {
                (Some(update), []) => {
                    let after = apply(&data, update);
                    prop_assert_eq!(count(&after), count(&data) + review.changes.added.len()
                        - review.changes.removed.len());
                    // The written data validates as the review said.
                    let mut fresh = edit(&after, &shapes, |_| {}).description;
                    let mut shown = review.description.clone();
                    for label in ["Name", "Address"] {
                        prop_assert_eq!(
                            field(&mut fresh, label).validation.len(),
                            field(&mut shown, label).validation.len()
                        );
                    }
                }
                (None, []) => prop_assert!(review.changes.is_empty()),
                (None, [refusal]) => {
                    prop_assert_eq!(refusal.reason, RefusalReason::NotAddressable)
                }
                other => prop_assert!(false, "{:?}", other),
            }
        }
    }

    fn count(data: &Graph) -> usize {
        sparq_engine::query(data, "SELECT ?s ?p ?o { ?s ?p ?o }")
            .unwrap()
            .rows
            .len()
    }
}
