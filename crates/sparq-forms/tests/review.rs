#![cfg(feature = "review")]
//! `review`: live validation of an edit, guard mode, the commit update, `dash:composite`
//! and working copies. Every update a review returns is run, so these tests hold
//! the promise that what was shown is what gets written.

use sparq_core::Graph;
use sparq_forms::{
    review, ChangeSet, FormDescription, FormEdit, RefusalReason, ReviewOptions, SuggestionKind,
    TermRef, TripleRef, INVALID_VALUE,
};
use std::collections::BTreeSet;

mod common;
use common::{
    apply, edit, field, form, graph, guarded, iri, node, options, rows, set, text, triples,
};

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
    for values in [&[text("Alice"), text("Al")][..], &[]] {
        let one_sided = edit(&data, &shapes, |form| set(form, "Name", values));
        assert!(!one_sided.changes.is_empty());
    }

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
    let review = edit(&data, &shapes, |form| {
        assert!(field(form, "Address").values[0].nested.is_some());
        set(form, "Address", &[]);
    });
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
fn a_working_copy_can_have_a_fragment_in_its_name() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let mut edited = form(&data, &shapes);
    set(&mut edited, "Name", &[text("Draft name")]);
    let edit = FormEdit {
        edited: Some(edited),
        ..FormEdit::default()
    };
    let named = |load| ReviewOptions {
        working_copy: Some("http://example.org/drafts#1".into()),
        ..draft_options(load)
    };
    let review = |data: &Graph, edit: &FormEdit, load| {
        review(
            data,
            &shapes,
            &node("alice"),
            &options(),
            edit,
            &named(load),
        )
        .unwrap()
    };
    let saving = review(&data, &edit, false);
    assert!(saving.refusals.is_empty(), "{:?}", saving.refusals);
    let saved = apply(&data, &saving.working_copy.unwrap().save);
    let opened = review(&saved, &FormEdit::default(), true);
    assert_eq!(opened.changes, saving.changes);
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

        #[test]
        fn composite_cycles_keep_untouched_focus_triples(depth in 1..9usize, siblings in 0..4usize) {
            let mut ttl = String::from("ex:alice a ex:Folder ; ex:name 'Alice' ; ex:child ex:n0 . ");
            let mut keep = Vec::new();
            for i in 0..siblings {
                ttl += &format!("ex:alice ex:child ex:s{i} . ");
                keep.push(iri(&format!("s{i}")));
            }
            for i in 1..depth {
                ttl += &format!("ex:n{} ex:child ex:n{i} . ", i - 1);
            }
            ttl += &format!("ex:n{} ex:child ex:alice .", depth - 1);
            let data = graph(&ttl);
            let result = edit(&data, &graph(TREE), |form| set(form, "Child", &keep));
            let after = apply(&data, &result.update.unwrap());
            let query = "SELECT ?p ?o { <http://example.org/alice> ?p ?o }";
            let mut expected = rows(&data, query);
            expected.remove("<http://example.org/child> <http://example.org/n0>");
            prop_assert_eq!(rows(&after, query), expected);
        }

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

const TREE: &str = r#"
    ex:F a sh:NodeShape ; sh:targetClass ex:Folder ;
        sh:property [ sh:path ex:child ; sh:name "Child" ; sh:node ex:F ; dash:composite true ] .
"#;

#[test]
fn removing_a_back_link_keeps_both_branches() {
    let data = graph(
        r#"
        ex:alice a ex:Folder ; ex:name "root" ; ex:child ex:x, ex:y .
        ex:x a ex:Folder ; ex:name "X" ; ex:child ex:alice .
        ex:y a ex:Folder ; ex:name "Y" .
    "#,
    );
    let result = edit(&data, &graph(TREE), |form| {
        let x = field(form, "Child")
            .values
            .iter_mut()
            .find(|v| v.term == iri("x"))
            .unwrap();
        set(x.nested.as_deref_mut().unwrap(), "Child", &[]);
    });
    assert_eq!(result.changes.removed.len(), 1);
    assert!(result.notes.is_empty());
    assert_eq!(apply(&data, result.update.as_ref().unwrap()).len(), 8);
}

fn cut_child(extra: &str, keep: &[TermRef], expected: &str) {
    let root = r#"ex:alice a ex:Folder ; ex:name "Alice" ."#;
    let data = graph(&format!("{root} {extra}"));
    let result = edit(&data, &graph(TREE), |form| set(form, "Child", keep));
    assert!(result.notes.is_empty());
    assert_eq!(
        triples(&apply(&data, &result.update.unwrap())),
        triples(&graph(&format!("{root} {expected}")))
    );
}

#[test]
fn two_node_cycle_spares_the_focus() {
    cut_child("ex:alice ex:child ex:b . ex:b ex:child ex:alice .", &[], "");
}

#[test]
fn longer_cycle_spares_the_focus() {
    cut_child(
        "ex:alice ex:child ex:b . ex:b ex:child ex:c . ex:c ex:child ex:alice .",
        &[],
        "",
    );
}

#[test]
fn removing_a_self_link_keeps_the_other_child() {
    cut_child(
        "ex:alice ex:child ex:alice, ex:b . ex:b a ex:Folder .",
        &[iri("b")],
        "ex:alice ex:child ex:b . ex:b a ex:Folder .",
    );
}

#[test]
fn the_focus_can_reify_a_removed_link() {
    cut_child(
        "ex:alice ex:child ex:b ; rdf:reifies <<( ex:alice ex:child ex:b )>> .",
        &[],
        "ex:alice rdf:reifies <<( ex:alice ex:child ex:b )>> .",
    );
}

#[test]
fn other_triple_terms_and_named_graphs_keep_a_part() {
    for extra in [
        "ex:bob ex:claim <<( ex:a ex:p <<( ex:home ex:p ex:b )>> )>> .",
        "ex:g { ex:bob ex:address ex:home . }",
        "ex:g { ex:home ex:number 1 . }",
        "ex:g { ex:bob ex:claim <<( ex:a ex:p ex:home )>> . }",
    ] {
        let data = graph(&format!("{HOUSE} {extra}"));
        let result = edit(&data, &graph(SHAPES), |form| set(form, "Address", &[]));
        assert_eq!(result.changes.removed.len(), 1, "{extra}");
        assert_eq!(result.notes.len(), 1);
    }
}

#[test]
fn a_draft_and_the_links_own_annotation_do_not_keep_a_part() {
    let data = graph(&format!(
        "{HOUSE}
        ex:r rdf:reifies <<( ex:alice ex:address ex:home )>> .
        ex:g {{ ex:g a <urn:sparq:working-copy#WorkingCopy> .
            ex:change rdf:reifies <<( ex:alice ex:address ex:home )>> . }}"
    ));
    let result = edit(&data, &graph(SHAPES), |form| set(form, "Address", &[]));
    assert_eq!(result.changes.removed.len(), 5);
    assert!(result.notes.is_empty());
}

#[test]
fn rebasing_checks_the_fresh_fields() {
    let data = graph(ALICE);
    let before = form(&data, &graph(SHAPES));
    let mut edited = before.clone();
    set(&mut edited, "Name", &[text("Al")]);
    let shapes = graph(&SHAPES.replace("sh:path ex:name", "sh:path ex:name ; dash:readOnly true"));
    let result = review(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        &FormEdit {
            before: Some(before),
            edited: Some(edited),
            ..Default::default()
        },
        &ReviewOptions {
            rebase: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(result.update.is_none());
    assert_eq!(result.refusals[0].reason, RefusalReason::UnwritableField);
}

#[test]
fn unknown_display_labels_are_fresh_even_inside_triple_terms() {
    let data = graph(&format!(
        "{ALICE} ex:bob ex:address _:addr1 . _:addr1 ex:city \"Rome\" .
        ex:g {{ _:addr2 ex:city \"Paris\" . }}"
    ));
    let blank = |s: &str| TermRef {
        kind: "bnode".into(),
        value: s.into(),
        ..Default::default()
    };
    let add = |subject, path, object| TripleRef {
        subject,
        predicate: iri(path).value,
        object,
    };
    let changes = ChangeSet {
        added: vec![
            add(iri("alice"), "address", blank("addr1")),
            add(blank("addr1"), "city", text("Oslo")),
            add(
                iri("alice"),
                "homepage",
                TermRef {
                    kind: "triple".into(),
                    value: "<<( _:addr1 <urn:p> _:addr2 )>>".into(),
                    ..Default::default()
                },
            ),
        ],
        removed: vec![],
    };
    let (result, _) = sparq_forms::review_changes(
        &data,
        &graph(SHAPES),
        &node("alice"),
        &Default::default(),
        None,
        changes,
    )
    .unwrap();
    let added = &result.changes.added;
    let find = |p| added.iter().find(|t| t.predicate == iri(p).value).unwrap();
    let new = &find("address").object;
    assert_ne!(new, &blank("addr1"));
    assert_eq!(new, &find("city").subject);
    let triple = &find("homepage").object.value;
    assert!(triple.contains(&format!("_:{}", new.value)));
    assert!(!triple.contains("_:addr2"));
    let after = apply(&data, result.update.as_ref().unwrap());
    assert!(!sparq_engine::ask(
        &after,
        "ASK { <http://example.org/bob> ?p ?a . ?a ?q \"Oslo\" }"
    )
    .unwrap());
}

#[test]
fn a_generator_over_its_own_limit_leaves_the_review_usable() {
    let data = graph(&format!(
        "{ALICE} {}",
        (0..101)
            .map(|i| format!("ex:x ex:n {i} . "))
            .collect::<String>()
    ));
    let shapes = graph(&format!(
        r#"{SHAPES}
        sh:MinLengthConstraintComponent dash:suggestionGenerator ex:G .
        ex:G a dash:SPARQLUpdateSuggestionGenerator ;
        sh:update """INSERT {{ $focusNode $predicate "Long" }}
            WHERE {{ ?x <http://example.org/n> ?a, ?b }}""" ."#
    ));
    let result = edit(&data, &shapes, |form| set(form, "Name", &[text("A")]));
    assert!(result.update.is_some());
    let hint = hints(&result.description).next().unwrap();
    assert!(hint
        .suggestions
        .iter()
        .all(|s| s.kind != SuggestionKind::SparqlUpdate));
}

#[test]
fn a_carried_repair_cannot_replace_a_missing_value_outside_the_form() {
    let shapes = graph(SHAPES);
    let data = graph(&format!(r#"{ALICE} ex:bob ex:name "Carl" ."#));
    let name = |value| TripleRef {
        subject: iri("bob"),
        predicate: iri("name").value,
        object: text(value),
    };
    let request = FormEdit {
        before: Some(form(&data, &shapes)),
        patch: ChangeSet {
            added: vec![name("Bob")],
            removed: vec![name("Ann")],
        },
        ..Default::default()
    };
    let result = review(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        &request,
        &guarded(),
    )
    .unwrap();
    assert!(result.update.is_none());
    assert_eq!(result.refusals[0].reason, RefusalReason::Stale);
}

#[test]
fn an_annotation_of_a_nested_link_does_not_keep_a_part() {
    let data = graph(&format!(
        "{HOUSE} ex:r rdf:reifies <<( ex:home ex:geo ex:point )>> ."
    ));
    let result = edit(&data, &graph(SHAPES), |form| set(form, "Address", &[]));
    assert!(result.notes.is_empty());
    assert_eq!(result.changes.removed.len(), 5);
}

#[test]
fn optional_guard_never_reports_partial_violations() {
    let data = graph(ALICE);
    let shapes = graph("ex:S sh:targetNode ex:b, ex:c ; sh:class ex:Required .");
    let budget = sparq_engine::QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    let (review, violations) = sparq_forms::review_changes_with_optional_guard(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        None,
        ChangeSet::default(),
        budget,
    )
    .unwrap();
    assert!(review.guard.is_none());
    assert!(review.notes[0].contains("max-rows"));
    assert!(violations.is_empty());
}

/// Another shape that uses the same predicate says nothing about this part.
#[test]
fn a_shape_of_another_field_does_not_make_a_link_a_part() {
    let shapes = graph(&format!(
        r#"{SHAPES}
        ex:Club a sh:NodeShape ; sh:targetClass ex:Club ;
            sh:property [ sh:path ex:address ; sh:node ex:Venue ] .
        ex:Venue a sh:NodeShape ;
            sh:property [ sh:path ex:friend ; dash:composite true ] ."#
    ));
    let bob = r#"ex:bob ex:name "Bob" ."#;
    let data = graph(&format!("{HOUSE} {bob} ex:home ex:friend ex:bob ."));
    let result = edit(&data, &shapes, |form| set(form, "Address", &[]));
    let after = apply(&data, &result.update.unwrap());
    let rest = graph(&format!(
        r#"ex:alice a ex:Person ; ex:name "Alice" . {bob}"#
    ));
    assert_eq!(triples(&after), triples(&rest));
}

/// The shape of each part comes from the field above it, at every level.
#[test]
fn nested_parts_follow_the_shapes_of_their_own_fields() {
    let shapes = graph(
        r#"ex:A a sh:NodeShape ; sh:targetClass ex:Person ;
            sh:property [ sh:path ex:part ; sh:name "Part" ; sh:node ex:B ; dash:composite true ] .
        ex:B a sh:NodeShape ;
            sh:property [ sh:path ex:part ; sh:node ex:C ; dash:composite true ] .
        ex:C a sh:NodeShape ;
            sh:property [ sh:path ex:leaf ; dash:composite true ] ;
            sh:property [ sh:path ex:part ] ."#,
    );
    let person = "ex:alice a ex:Person .";
    let kept = r#"ex:other ex:name "Other" ."#;
    let data = graph(&format!(
        "{person} ex:alice ex:part ex:b . ex:b ex:part ex:c .
        ex:c ex:leaf ex:d ; ex:part ex:other . ex:d ex:n 1 . {kept}"
    ));
    let result = edit(&data, &shapes, |form| set(form, "Part", &[]));
    let after = apply(&data, &result.update.unwrap());
    assert_eq!(triples(&after), triples(&graph(&format!("{person} {kept}"))));
}

#[test]
fn inverse_subform_survives_a_self_link() {
    cut_in_subform("ex:x ex:child ex:x .");
}

#[test]
fn inverse_subform_survives_a_cycle() {
    cut_in_subform("ex:x ex:child ex:z . ex:z ex:child ex:x .");
}

fn cut_in_subform(links: &str) {
    let shapes = graph(&format!(
        r#"{TREE}
        ex:S sh:targetClass ex:Person ;
        sh:property [ sh:path [ sh:inversePath ex:owner ] ; sh:name "Folders" ; sh:node ex:F ] ."#
    ));
    let kept = r#"ex:alice a ex:Person . ex:x ex:owner ex:alice ; ex:name "X" ."#;

    let data = graph(&format!("{kept} {links}"));
    let result = edit(&data, &shapes, |form| {
        let x = field(form, "Folders").values[0]
            .nested
            .as_deref_mut()
            .unwrap();
        set(x, "Child", &[]);
    });
    assert_eq!(
        triples(&apply(&data, &result.update.unwrap())),
        triples(&graph(kept))
    );
    assert_eq!(
        result.notes,
        ["<http://example.org/x> is still in use, so its own triples are kept"]
    );
}

#[test]
fn removed_links_contribute_both_shapes_and_release_their_subforms() {
    let shapes = graph(
        r#"ex:S sh:targetNode ex:alice ;
        sh:property [ sh:path ex:a ; sh:name "A" ; sh:node ex:A ; dash:composite true ],
                    [ sh:path ex:b ; sh:name "B" ; sh:node ex:B ; dash:composite true ] .
        ex:A sh:property [ sh:path ex:x ; dash:composite true ] .
        ex:B sh:property [ sh:path ex:y ; dash:composite true ] ."#,
    );
    let data = graph(
        "ex:alice ex:a ex:p ; ex:b ex:p . ex:p ex:x ex:px ; ex:y ex:py .
                      ex:px ex:n 1 . ex:py ex:n 2 .",
    );
    let result = edit(&data, &shapes, |form| {
        for label in ["A", "B"] {
            assert!(field(form, label).values[0].nested.is_some());
            set(form, label, &[]);
        }
    });
    assert!(result.notes.is_empty());
    assert!(apply(&data, &result.update.unwrap()).is_empty());
}

#[test]
fn rebase_lists_unavailable_values_and_keeps_other_edits() {
    let shapes = graph(SHAPES);
    let before = form(&graph(HOUSE), &shapes);
    let mut edited = before.clone();
    set(&mut edited, "Name", &[text("Ally")]);
    let home = field(&mut edited, "Address").values[0]
        .nested
        .as_deref_mut()
        .unwrap();
    set(home, "City", &[text("Leeds")]);
    set(home, "Geo", &[]);
    let request = FormEdit {
        before: Some(before),
        edited: Some(edited),
        ..Default::default()
    };
    let opts = ReviewOptions {
        rebase: true,
        ..Default::default()
    };
    let data = graph(&HOUSE.replace("ex:address ex:home", "ex:address ex:new"));
    let result = review(&data, &shapes, &node("alice"), &options(), &request, &opts).unwrap();
    assert!(result.refusals.is_empty(), "{:?}", result.refusals);
    assert_eq!(
        serde_json::to_value(&result).unwrap()["unavailable"],
        serde_json::json!([{"label":"City", "value":"Leeds"}, {"label":"Geo"}])
    );
    let expected = graph(
        &HOUSE
            .replace("ex:address ex:home", "ex:address ex:new")
            .replace("Alice", "Ally"),
    );
    assert_eq!(
        triples(&apply(&data, &result.update.unwrap())),
        triples(&expected)
    );
}

#[test]
fn rebase_without_the_resource_or_its_class_only_lists_the_edit() {
    let shapes = graph(SHAPES);
    let before = form(&graph(ALICE), &shapes);
    let mut edited = before.clone();
    set(&mut edited, "Name", &[text("Ally")]);
    let request = FormEdit {
        before: Some(before),
        edited: Some(edited),
        ..Default::default()
    };
    for data in [graph(""), graph(r#"ex:alice ex:name "Alice" ."#)] {
        let opts = ReviewOptions {
            rebase: true,
            ..Default::default()
        };
        let result = review(&data, &shapes, &node("alice"), &options(), &request, &opts).unwrap();
        assert!(result.refusals.is_empty(), "{:?}", result.refusals);
        assert!(result.update.is_none());
        assert!(result.changes.is_empty());
        assert_eq!(
            serde_json::to_value(&result).unwrap()["unavailable"],
            serde_json::json!([{"label":"Name", "value":"Ally"}])
        );
    }
}

// ---- sub-forms shown through a longer path -------------------------------------

/// Removes the address of ex:alice, whose parts another field shows through `path`.
fn remove_address(path: &str, data: &str) -> (Graph, Vec<String>) {
    let shapes = graph(&format!(
        r#"{SHAPES}
        ex:PersonShape sh:property [ sh:path {path} ; sh:name "Place" ; sh:node ex:PointShape ] .
        ex:PointShape a sh:NodeShape ; sh:property [ sh:path ex:lat ; sh:name "Lat" ] ."#
    ));
    let data = graph(data);
    let result = edit(&data, &shapes, |form| {
        assert!(field(form, "Place").values[0].nested.is_some());
        set(form, "Address", &[]);
    });
    (apply(&data, &result.update.unwrap()), result.notes)
}

#[test]
fn a_part_shown_through_a_sequence_goes_with_the_link_to_it() {
    let (after, notes) = remove_address("( ex:address ex:geo )", HOUSE);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(after.len(), 2);
}

/// The path goes through a triple that is only removed because its subject is.
#[test]
fn a_part_shown_through_a_removed_part_goes_with_it() {
    let (after, notes) = remove_address(
        "( [ sh:inversePath ex:owner ] ex:geo )",
        &format!("{HOUSE} ex:home ex:owner ex:alice ."),
    );
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(after.len(), 2);
}

/// No triple points to ex:point any more, but the form still shows it.
#[test]
fn a_part_still_shown_through_a_longer_path_is_kept() {
    let (after, notes) = remove_address(
        "( ex:club [ sh:inversePath ex:member ] )",
        &format!("{HOUSE} ex:alice ex:club ex:c . ex:point ex:member ex:c ."),
    );
    assert_eq!(
        notes,
        ["<http://example.org/point> is still in use, so its own triples are kept"]
    );
    assert_eq!(after.len(), 5);
}

// ---- what a removal takes along ------------------------------------------------

/// Removes the values of `label` from the form of ex:alice, and returns the notes. What
/// is left must be `rest`.
fn removing(label: &str, data: &str, shapes: &str, rest: &str) -> Vec<String> {
    let data = graph(data);
    let result = edit(&data, &graph(shapes), |form| set(form, label, &[]));
    assert_eq!(result.refusals, []);
    let after = triples(&apply(&data, &result.update.unwrap()));
    assert_eq!(after, triples(&graph(rest)));
    result.notes
}

const ALICE_ONLY: &str = r#"ex:alice a ex:Person ; ex:name "Alice" ."#;

#[test]
fn a_plain_link_does_not_take_its_target_along() {
    let shapes = r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
        sh:property [ sh:path ex:friend ; sh:name "Friend" ; sh:node ex:F ] .
        ex:F a sh:NodeShape ; sh:property [ sh:path ex:name ] ."#;
    let bob = r#"ex:bob ex:name "Bob" ."#;
    let notes = removing(
        "Friend",
        &format!("ex:alice ex:friend ex:bob . {bob}"),
        shapes,
        bob,
    );
    assert!(notes.is_empty());
}

/// ex:point is first kept for the plain link of the other address. That goes later, and
/// ex:point with it, but not the plain resource beside it.
#[test]
fn a_part_kept_for_another_removed_part_goes_in_the_end() {
    let other = r#"ex:oslo ex:name "Oslo" ."#;
    for (first, second) in [("home", "office"), ("office", "home")] {
        let data = format!(
            r#"{ALICE_ONLY} ex:alice ex:address ex:home, ex:office . {other}
            ex:{first} ex:geo ex:point . ex:{second} ex:near ex:point, ex:oslo .
            ex:point ex:lat 59 ."#
        );
        let rest = format!("{ALICE_ONLY} {other}");
        assert_eq!(removing("Address", &data, SHAPES, &rest), [""; 0]);
    }
}

#[test]
fn what_still_names_a_part_keeps_it() {
    let home = r#"ex:home ex:city "Oslo" ."#;
    let address = format!("{ALICE_ONLY} ex:alice ex:address ex:home . {home}");
    let kept = |extra: &str| {
        let data = graph(&format!("{address} {extra}"));
        let result = edit(&data, &graph(SHAPES), |form| set(form, "Address", &[]));
        assert_eq!(
            result.changes.removed.len(),
            if result.notes.is_empty() { 2 } else { 1 }
        );
        !result.notes.is_empty()
    };
    assert!(!kept(""));
    // A statement about something that the part doesn't say.
    assert!(kept("ex:r rdf:reifies <<( ex:home ex:geo ex:point )>> ."));
    // Its own graph, but not just any graph.
    assert!(kept("ex:home { ex:x ex:q 1 . }"));
    assert!(!kept("ex:g { ex:x ex:q 1 . }"));
    assert!(!kept("ex:g { ex:x ex:q <<( ex:y ex:q ex:z )>> . }"));
}

#[test]
fn a_part_that_the_edit_mentions_elsewhere_is_kept() {
    let home = r#"ex:home ex:city "Oslo" ."#;
    let data = graph(&format!(
        "{ALICE_ONLY} ex:alice ex:address ex:home . {home}"
    ));
    for (claim, kept) in [
        ("<<( <http://example.org/home> <urn:p> <urn:o> )>>", true),
        ("<<( <urn:s> <http://example.org/home> <urn:o> )>>", true),
        ("<<( <urn:s> <urn:p> <http://example.org/home> )>>", true),
        ("<<( <urn:s> <urn:p> <urn:o> )>>", false),
    ] {
        let term = TermRef {
            kind: "triple".into(),
            ..text(claim)
        };
        let result = edit(&data, &graph(SHAPES), |form| {
            set(form, "Address", &[]);
            set(form, "Homepage", &[term]);
        });
        assert_eq!(result.refusals, []);
        assert_eq!(result.notes.len(), usize::from(kept), "{claim}");
        assert_eq!(
            result.changes.removed.len(),
            if kept { 1 } else { 2 },
            "{claim}"
        );
    }
}

/// The shapes that target a part say what its own parts are, also when the field
/// doesn't name them.
#[test]
fn a_shape_that_targets_a_part_says_what_belongs_to_it() {
    for target in [
        "sh:targetNode ex:home",
        "sh:targetClass ex:House",
        "sh:targetNode ex:other",
    ] {
        let shapes = format!(
            r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
                sh:property [ sh:path ex:address ; sh:name "Address" ; dash:composite true ] .
            ex:H a sh:NodeShape ; {target} ;
                sh:property [ sh:path ex:geo ; dash:composite true ] ."#
        );
        let point = "ex:point ex:lat 59 .";
        let data = format!(
            "{ALICE_ONLY} ex:alice ex:address ex:home . ex:home a ex:House ; ex:geo ex:point . {point}"
        );
        let rest = if target.contains("other") { point } else { "" };
        let notes = removing("Address", &data, &shapes, &format!("{ALICE_ONLY} {rest}"));
        assert!(notes.is_empty(), "{target}");
    }
}

// ---- unnamed nodes in the update -------------------------------------------------

/// The two addresses differ only in what their points say.
#[test]
fn an_unnamed_node_is_found_by_what_its_neighbours_say() {
    let data = graph(&format!(
        r#"{ALICE_ONLY} ex:alice ex:address
            [ ex:city "Oslo" ; ex:geo [ ex:at [ ex:lat 1 ] ] ] ,
            [ ex:city "Oslo" ; ex:geo [ ex:at [ ex:lat 2 ] ] ] ."#
    ));
    let review = edit(&data, &graph(SHAPES), |form| {
        let home = field(form, "Address").values[0].nested.as_deref_mut();
        set(home.unwrap(), "City", &[text("Paris")]);
    });
    assert_eq!(review.refusals, []);
    let after = apply(&data, &review.update.unwrap());
    let cities = rows(&after, "SELECT ?c { ?a <http://example.org/city> ?c }");
    assert_eq!(cities, ["\"Oslo\"", "\"Paris\""].map(String::from).into());
    assert_eq!(after.len(), data.len());
}

#[test]
fn an_update_selects_a_limited_number_of_unnamed_nodes() {
    let shapes = graph(SHAPES);
    let refusals = |n: usize| {
        let addresses: Vec<_> = (0..n).map(|i| format!("[ ex:city \"{i}\" ]")).collect();
        let data = graph(&format!(
            "{ALICE_ONLY} ex:alice ex:address {} .",
            addresses.join(", ")
        ));
        let review = edit(&data, &shapes, |form| set(form, "Address", &[]));
        assert_eq!(review.update.is_none(), !review.refusals.is_empty());
        review.refusals.len()
    };
    assert_eq!((refusals(16), refusals(17)), (0, 1));
}
