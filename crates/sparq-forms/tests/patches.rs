#![cfg(feature = "review")]
#![allow(clippy::result_large_err)]
//! `review_changes` and the patch of a `FormEdit`: which changes outside the fields are
//! accepted, how new nodes are named, and the limits on a patch.

use sparq_core::Graph;
use sparq_forms::{
    review, review_changes, ChangeSet, FormEdit, FormOptions, Refusal, RefusalReason, Review,
    ReviewOptions, SuggestionKind, TermRef, TripleRef, MAX_CHANGES,
};

mod common;
use common::{
    apply, edit, field, form, graph, guarded, iri, node, options, rows, set, text, triples,
};

const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

fn triple(subject: TermRef, predicate: &str, object: TermRef) -> TripleRef {
    let predicate = match predicate {
        "a" => TYPE.to_string(),
        local => iri(local).value,
    };
    TripleRef {
        subject,
        predicate,
        object,
    }
}

fn bnode(label: &str) -> TermRef {
    TermRef {
        kind: "bnode".into(),
        ..text(label)
    }
}

fn patch(
    data: &Graph,
    shapes: &Graph,
    added: &[TripleRef],
    removed: &[TripleRef],
) -> Result<Review, Refusal> {
    let changes = ChangeSet {
        added: added.to_vec(),
        removed: removed.to_vec(),
    };
    let form = FormOptions::default();
    review_changes(data, shapes, &node("alice"), &form, None, changes).map(|(review, _)| review)
}

/// Reviews a patch that a renderer sends along with an unchanged form.
fn draft(data: &Graph, shapes: &Graph, added: Vec<TripleRef>, opts: &ReviewOptions) -> Review {
    let edit = FormEdit {
        patch: ChangeSet {
            added,
            removed: Vec::new(),
        },
        ..FormEdit::default()
    };
    review(data, shapes, &node("alice"), &options(), &edit, opts).unwrap()
}

/// A short name can be repaired by a rule that also changes ex:bob, on the form itself
/// and on the part.
const SHAPES: &str = r#"
  ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
    sh:property ex:Name ;
    sh:property [ sh:path ex:part ; sh:name "Part" ; sh:node ex:Part ] .
  ex:Part a sh:NodeShape ; sh:property ex:Name .
  ex:Name sh:path ex:name ; sh:name "Name" ; sh:minLength 2 ;
    dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ;
      sh:update """DELETE { $focusNode $predicate $value . <http://example.org/bob> $predicate "Bob" }
                   INSERT { $focusNode $predicate "Long" . <http://example.org/bob> $predicate "Rob" }
                   WHERE {}""" ] .
"#;

#[test]
fn a_change_outside_the_form_needs_a_suggestion_that_makes_it() {
    let shapes = graph(SHAPES);
    for (data, in_part) in [
        (r#"ex:alice ex:name "A" . ex:bob ex:name "Bob" ."#, false),
        (
            r#"ex:alice ex:name "Alice" ; ex:part ex:p . ex:p ex:name "P" . ex:bob ex:name "Bob" ."#,
            true,
        ),
    ] {
        let data = graph(data);
        let mut shown = edit(&data, &shapes, |_| {}).description;
        let form = match in_part {
            true => field(&mut shown, "Part").values[0]
                .nested
                .as_deref_mut()
                .unwrap(),
            false => &mut shown,
        };
        let suggestion = field(form, "Name").validation[0].suggestions[0].clone();
        assert_eq!(suggestion.kind, SuggestionKind::SparqlUpdate);
        let ChangeSet { added, removed } = suggestion.changes;
        let accepted = patch(&data, &shapes, &added, &removed).unwrap();
        assert_eq!(accepted.refusals, []);
        assert_eq!(
            (accepted.changes.added.len(), accepted.changes.removed.len()),
            (2, 2)
        );
        let after = triples(&apply(&data, &accepted.update.unwrap()));
        assert!(after.contains("<http://example.org/bob> <http://example.org/name> \"Rob\""));

        // What it does outside the form, without the rest.
        let of = |changes: &[TripleRef], bob: bool| -> Vec<TripleRef> {
            let mut changes = changes.to_vec();
            changes.retain(|triple| (triple.subject == iri("bob")) == bob);
            changes
        };
        for (added, removed) in [(vec![], of(&removed, true)), (of(&added, true), vec![])] {
            let refused = patch(&data, &shapes, &added, &removed).unwrap_err();
            assert_eq!(refused.reason, RefusalReason::UnwritableField, "{added:?}");
            assert_eq!(refused.to_string(), refused.message);
            assert!(!refused.message.is_empty());
        }
        // What it does to a field of the form, without the rest.
        let own = patch(&data, &shapes, &of(&added, false), &of(&removed, false)).unwrap();
        assert!(own.refusals.is_empty() && own.update.is_some());
    }
}

#[test]
fn a_class_is_accepted_only_for_a_new_value_that_may_have_it() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
             sh:property [ sh:path ex:pet ; sh:name "Pet" ; sh:class ex:Animal ; sh:nodeKind sh:IRI ] ;
             sh:property [ sh:path ex:friend ; sh:name "Friend" ] ."#,
    );
    let data = graph(
        r#"ex:alice ex:pet ex:tom . ex:tom ex:name "Tom" . ex:Animal dash:abstract true .
           ex:Cat <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal ."#,
    );
    let typed = |field: &str, value: &str, class: &str| {
        let link = triple(iri("alice"), field, iri(value));
        patch(
            &data,
            &shapes,
            &[link, triple(iri(value), "a", iri(class))],
            &[],
        )
    };
    let created = typed("pet", "kit", "Cat").unwrap();
    assert_eq!(created.refusals, []);
    assert_eq!(created.changes.added.len(), 2);
    for (field, value, class) in [
        ("pet", "tom", "Cat"),    // exists already
        ("pet", "kit", "Animal"), // abstract
        ("friend", "kit", "Cat"), // a field that offers no classes
    ] {
        let refused = typed(field, value, class).unwrap_err();
        assert_eq!(
            refused.reason,
            RefusalReason::UnwritableField,
            "{field} {value} {class}"
        );
    }
    let link = triple(iri("alice"), "pet", iri("kit"));
    let other = [link, triple(iri("kat"), "a", iri("Cat"))];
    assert!(
        patch(&data, &shapes, &other, &[]).is_err(),
        "not a value of the field"
    );
}

#[test]
fn new_nodes_get_labels_that_no_graph_has() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
             sh:property [ sh:path ex:address ; sh:name "Address" ; sh:node ex:Address ] .
           ex:Address a sh:NodeShape ; sh:property [ sh:path ex:city ; sh:name "City" ] ."#,
    );
    let data = graph(
        r#"ex:alice ex:name "Alice" . ex:bob ex:address _:new0 . _:new0 ex:city "Rome" .
           ex:g { _:new1 ex:city "Paris" . } _:new2 { ex:bob ex:city "Bonn" . }"#,
    );
    let mut added = Vec::new();
    for (label, city) in [("x", "Oslo"), ("y", "Bergen"), ("new3", "Voss")] {
        added.push(triple(iri("alice"), "address", bnode(label)));
        added.push(triple(bnode(label), "city", text(city)));
    }
    let result = patch(&data, &shapes, &added, &[]).unwrap();
    assert_eq!(result.refusals, []);
    let mut labels: Vec<_> = result
        .changes
        .added
        .iter()
        .filter(|t| t.object.kind == "bnode")
        .collect();
    labels.sort_by(|a, b| a.object.value.cmp(&b.object.value));
    labels.dedup_by(|a, b| a.object == b.object);
    assert_eq!(labels.len(), 3, "{labels:?}");
    for taken in ["new0", "new1", "new2"] {
        assert!(
            labels.iter().all(|t| t.object.value != taken),
            "{taken}: {labels:?}"
        );
    }
    let after = apply(&data, &result.update.unwrap());
    let cities = "SELECT ?city { ?s <http://example.org/address> ?a . ?a <http://example.org/city> ?city FILTER(?s != <http://example.org/bob>) }";
    assert_eq!(rows(&after, cities).len(), 3);
    assert_eq!(
        rows(&after, &cities.replace("!=", "=")),
        ["\"Rome\"".to_string()].into()
    );
}

/// The class of a new unnamed node goes when nothing else is said about it.
#[test]
fn an_unnamed_node_is_written_only_with_a_place_or_a_value() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ; sh:property [ sh:path ex:name ] ."#,
    );
    let data = graph(r#"ex:alice ex:name "Alice" . _:old ex:name "Old" ."#);
    let class = |subject| triple(subject, "a", iri("Cat"));
    let count = |added: Vec<TripleRef>, rederive| {
        let opts = ReviewOptions {
            rederive,
            ..ReviewOptions::default()
        };
        let result = draft(&data, &shapes, added, &opts);
        assert_eq!(result.refusals, []);
        assert_eq!(result.outside.added.len(), result.changes.added.len());
        result.changes.added.len()
    };
    for rederive in [false, true] {
        assert_eq!(count(vec![class(bnode("n"))], rederive), 0);
        let named = triple(bnode("n"), "name", text("N"));
        assert_eq!(count(vec![class(bnode("n")), named], rederive), 2);
        let linked = triple(iri("bob"), "pet", bnode("n"));
        assert_eq!(count(vec![class(bnode("n")), linked], rederive), 2);
        assert_eq!(count(vec![class(iri("n"))], rederive), 1);
        assert_eq!(count(vec![class(bnode("old"))], rederive), 1);
        // One without a place does not take the other one along.
        let linked = triple(iri("bob"), "pet", bnode("n"));
        assert_eq!(
            count(vec![class(bnode("m")), class(bnode("n")), linked], rederive),
            2
        );
    }
}

#[test]
fn a_patch_has_a_maximum_size() {
    let (data, shapes) = (graph(""), graph(SHAPES));
    let names = |n: usize| {
        (0..n)
            .map(|i| triple(iri("bob"), "code", text(&i.to_string())))
            .collect()
    };
    let opts = ReviewOptions::default();
    let largest = draft(&data, &shapes, names(MAX_CHANGES), &opts);
    assert_eq!(largest.refusals, []);
    assert_eq!(largest.changes.added.len(), MAX_CHANGES);
    let larger = draft(&data, &shapes, names(MAX_CHANGES + 1), &opts);
    assert_eq!(larger.refusals[0].reason, RefusalReason::TooLarge);
    assert!(larger.update.is_none() && larger.changes.is_empty());
}

/// One shape can report the same thing more than once: here, a repeated language.
#[test]
fn the_guard_counts_repeated_results() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
             sh:property [ sh:path ex:name ; sh:name "Name" ; sh:uniqueLang true ] ."#,
    );
    let name = |value: &str, language: &str| TermRef {
        language: Some(language.into()),
        ..text(value)
    };
    let (en, nl) = (
        ["a", "b"].map(|v| name(v, "en")),
        ["a", "b"].map(|v| name(v, "nl")),
    );
    let both = [en.clone(), nl.clone()].concat();
    let guard = |data: &str, values: &[TermRef]| {
        let review = edit(&graph(data), &shapes, |form| set(form, "Name", values));
        let guard = review.guard.unwrap();
        assert_eq!(guard.passes, guard.new.is_empty());
        (guard.new.len(), guard.remaining, guard.resolved)
    };
    let one = r#"ex:alice ex:name "a"@en, "b"@en ."#;
    let two = r#"ex:alice ex:name "a"@en, "b"@en, "a"@nl, "b"@nl ."#;
    assert_eq!(guard(one, &both), (1, 1, 0));
    assert_eq!(guard(two, &both), (0, 2, 0));
    assert_eq!(guard(two, &en), (0, 1, 1));
    assert_eq!(guard(one, &nl[..1]), (0, 0, 1));
}

/// Without a budget for the guard alone, running out is an error, not a missing guard.
#[test]
fn a_guard_that_cannot_finish_fails_the_review() {
    let data = graph(r#"ex:alice a ex:Person ."#);
    let shapes = graph("ex:S sh:targetNode ex:b, ex:c ; sh:class ex:Required .");
    assert!(patch(&data, &shapes, &[], &[]).is_ok());
    let budget = sparq_engine::QueryBudget {
        max_rows: Some(1),
        ..Default::default()
    };
    let mut result = None;
    let limited = sparq_shacl::with_query_budget(budget, |_| {
        result = Some(patch(&data, &shapes, &[], &[]));
    });
    assert!(limited.is_err());
    assert_eq!(result.unwrap().unwrap_err().reason, RefusalReason::TooLarge);
}

const DRAFT: &str = "urn:sparq:form-draft:1";

#[test]
fn a_drafted_change_that_holds_already_is_left_out_and_reported() {
    let shapes = graph(SHAPES);
    let data = graph(r#"ex:alice ex:name "Al" ."#);
    let opts = |load| ReviewOptions {
        working_copy: Some(DRAFT.into()),
        load_working_copy: load,
        ..ReviewOptions::default()
    };
    let mut edited = form(&data, &shapes);
    set(&mut edited, "Name", &[text("Al"), text("Bo"), text("Cy")]);
    let request = FormEdit {
        edited: Some(edited),
        ..FormEdit::default()
    };
    let alice = node("alice");
    let saving = review(&data, &shapes, &alice, &options(), &request, &opts(false)).unwrap();
    let saved = apply(&data, &saving.working_copy.unwrap().save);
    let open = |data: &Graph| {
        review(
            data,
            &shapes,
            &alice,
            &options(),
            &FormEdit::default(),
            &opts(true),
        )
        .unwrap()
    };
    let opened = open(&saved);
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
    // Opening it shows the drafted values.
    assert_eq!(
        field(&mut opened.description.clone(), "Name").values.len(),
        3
    );

    let meanwhile = apply(
        &saved,
        r#"INSERT DATA { <http://example.org/alice> <http://example.org/name> "Bo" }"#,
    );
    let opened = open(&meanwhile);
    assert_eq!(
        opened.notes,
        ["1 drafted change(s) already hold in the data and are left out"]
    );
    assert_eq!(
        opened.changes.added,
        [triple(iri("alice"), "name", text("Cy"))]
    );
}

#[test]
fn a_refused_edit_cannot_be_saved_as_a_working_copy() {
    let (data, shapes) = (graph(r#"ex:alice ex:name "Al" ."#), graph(SHAPES));
    let opts = ReviewOptions {
        working_copy: Some(DRAFT.into()),
        ..guarded()
    };
    let bad = triple(
        iri("alice"),
        "name",
        TermRef {
            kind: "iri".into(),
            ..text("no iri")
        },
    );
    let refused = draft(&data, &shapes, vec![bad], &opts);
    assert_eq!(refused.refusals.len(), 1);
    assert!(refused.working_copy.is_none() && refused.update.is_none());
    let good = triple(iri("alice"), "name", text("Bo"));
    assert!(draft(&data, &shapes, vec![good], &opts)
        .working_copy
        .is_some());
}

/// A rebased form also shows what somebody else has written since.
#[test]
fn a_rebased_form_is_derived_from_the_current_data() {
    let shapes = graph(SHAPES);
    let before = form(&graph(r#"ex:alice ex:name "Al" ."#), &shapes);
    let mut edited = before.clone();
    set(&mut edited, "Name", &[text("Al"), text("Bo")]);
    let request = FormEdit {
        before: Some(before),
        edited: Some(edited),
        ..FormEdit::default()
    };
    let opts = ReviewOptions {
        rebase: true,
        ..ReviewOptions::default()
    };
    let data = graph(r#"ex:alice ex:name "Al", "Cy" ."#);
    let mut result = review(&data, &shapes, &node("alice"), &options(), &request, &opts).unwrap();
    let shown = &field(&mut result.description, "Name").values;
    let mut shown: Vec<_> = shown
        .iter()
        .map(|value| value.term.value.as_str())
        .collect();
    shown.sort_unstable();
    assert_eq!(shown, ["Al", "Bo", "Cy"]);
}
