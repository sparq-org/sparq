#![cfg(feature = "review")]
//! RDF 1.2 annotations and base directions, `sh:values`, display labels and the
//! classes a new value can have.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use sparq_core::Graph;
use sparq_forms::{
    derive_form, derive_form_validated, review, try_sparql_update, FormDescription, FormEdit,
    FormOptions, FormValue, Mode, RefusalReason, ReviewOptions, SuggestionKind, TermRef,
    WidgetRegistry,
};
use sparq_shacl::ShapesModel;

mod common;
use common::{apply, edit, field, form, graph, iri, node, options, rows, set, text, triples};

const SHAPES: &str = r#"
  ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:name ; sh:name "Name" ; dash:propertyRole dash:LabelRole ] ;
    sh:property [ sh:path ex:salary ; sh:name "Salary" ; sh:reifierShape ex:Source ] ;
    sh:property [ sh:path ex:friend ; sh:name "Friend" ] ;
    sh:property [ sh:path ex:nick ; sh:name "Nick" ; dash:readOnly true ] ;
    sh:property [ sh:path [ sh:inversePath ex:manages ] ; sh:name "Manager" ] .
  ex:Source a sh:NodeShape ;
    sh:property [ sh:path ex:source ; sh:name "Source" ; sh:minCount 1 ] ;
    sh:property [ sh:path ex:confidence ; sh:name "Confidence" ; sh:datatype xsd:decimal ] .
"#;

/// Alice's salary is annotated by an IRI and by a blank node.
const ALICE: &str = r#"
  ex:alice a ex:Person ; ex:name "Alice" ; ex:salary 100 ; ex:nick "Al" .
  ex:r1 rdf:reifies <<( ex:alice ex:salary 100 )>> ; ex:source "HR" ; ex:confidence 0.9 .
  _:r2 rdf:reifies <<( ex:alice ex:salary 100 )>> ; ex:source "rumour" .
"#;

fn annotations(form: &mut FormDescription, label: &str) -> Vec<FormDescription> {
    field(form, label).values[0].annotations.clone()
}

fn count(data: &Graph, pattern: &str) -> usize {
    rows(
        data,
        &format!("PREFIX ex: <http://example.org/> PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> SELECT * {{ {pattern} }}"),
    )
    .len()
}

fn new_annotation(label: &str) -> FormDescription {
    FormDescription {
        focus: TermRef {
            kind: "bnode".into(),
            value: label.into(),
            ..TermRef::default()
        },
        label: None,
        mode: Mode::Edit,
        role: None,
        shapes: Vec::new(),
        shape: None,
        groups: Vec::new(),
        validation: Vec::new(),
        sub_forms_cut: false,
    }
}

#[test]
fn each_reifier_of_a_value_is_an_annotation_form() {
    let mut form = form(&graph(ALICE), &graph(SHAPES));
    let mut found = annotations(&mut form, "Salary");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].focus, iri("r1"), "a named reifier comes first");
    assert_eq!(found[1].focus.kind, "bnode");
    assert_eq!(field(&mut found[0], "Source").values[0].term, text("HR"));
    assert!(field(&mut found[0], "Confidence").editable);
    let shows_reifies = found[0]
        .groups
        .iter()
        .flat_map(|group| &group.fields)
        .any(|field| field.path.contains("reifies"));
    assert!(!shows_reifies, "its place in the form says that already");
    assert_eq!(
        field(&mut form, "Salary").annotation_shape,
        Some(iri("Source"))
    );
    assert_eq!(field(&mut form, "Friend").annotation_shape, None);
}

#[test]
fn annotations_of_values_that_cannot_be_edited_are_read_only() {
    let data = graph(
        r#"ex:alice a ex:Person ; ex:nick "Al" ; ex:other "x" . ex:bob ex:manages ex:alice .
           ex:r1 rdf:reifies <<( ex:alice ex:nick "Al" )>> ; ex:source "HR" .
           ex:r2 rdf:reifies <<( ex:alice ex:other "x" )>> ; ex:source "HR" .
           ex:r3 rdf:reifies <<( ex:bob ex:manages ex:alice )>> ; ex:source "HR" .
           ex:r4 rdf:reifies <<( ex:alice ex:manages ex:bob )>> ; ex:source "HR" ."#,
    );
    let mut form = form(&data, &graph(SHAPES));
    for (label, reifier) in [("Nick", "r1"), ("other", "r2"), ("Manager", "r3")] {
        let found = annotations(&mut form, label);
        assert_eq!(found.len(), 1, "{label}");
        assert_eq!(found[0].focus, iri(reifier));
        assert_eq!(found[0].mode, Mode::View);
    }
}

#[test]
fn an_annotation_is_edited_added_and_checked_like_a_form() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let review = edit(&data, &shapes, |form| {
        let salary = &mut field(form, "Salary").values[0];
        set(&mut salary.annotations[1], "Source", &[text("payslip")]);
        salary.annotations.push(new_annotation("new-1"));
    });
    assert!(review.refusals.is_empty(), "{:?}", review.refusals);
    let guard = review.guard.as_ref().unwrap();
    assert!(!guard.passes, "the new annotation has no source yet");
    let after = apply(&data, review.update.as_ref().unwrap());
    assert_eq!(count(&after, "?r ex:source \"payslip\""), 1);
    assert_eq!(count(&after, "?r ex:source \"rumour\""), 0);
    assert_eq!(
        count(
            &after,
            "?r rdf:reifies <<( ex:alice ex:salary 100 )>> FILTER(isIRI(?r))"
        ),
        1
    );
    let anonymous =
        "SELECT (COUNT(?r) AS ?n) { ?r <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> ?t }";
    assert!(rows(&after, anonymous)
        .iter()
        .all(|row| row.starts_with("\"3\"")));

    // Derived again, the new annotation has the fields of its shape.
    let before = form(&data, &shapes);
    let mut edited = before.clone();
    field(&mut edited, "Salary").values[0]
        .annotations
        .push(new_annotation("new-1"));
    let again = |edited: &FormDescription| {
        let request = FormEdit {
            before: Some(before.clone()),
            edited: Some(edited.clone()),
            ..FormEdit::default()
        };
        let opts = ReviewOptions {
            rederive: true,
            ..ReviewOptions::default()
        };
        send(&data, &shapes, &request, &opts)
    };
    let mut shown = again(&edited).description;
    let fresh = field(&mut shown, "Salary").values[0]
        .annotations
        .iter_mut()
        .find(|annotation| annotation.focus.value == "new-1")
        .expect("the new annotation");
    assert_eq!(field(fresh, "Source").validation.len(), 1);
    set(fresh, "Source", &[text("me")]);
    let after = apply(&data, &again(&shown).update.unwrap());
    assert_eq!(
        count(
            &after,
            "?r rdf:reifies <<( ex:alice ex:salary 100 )>> ; ex:source \"me\""
        ),
        1
    );
}

fn send(
    data: &Graph,
    shapes: &Graph,
    edit: &FormEdit,
    opts: &ReviewOptions,
) -> sparq_forms::Review {
    review(data, shapes, &node("alice"), &options(), edit, opts).unwrap()
}

#[test]
fn removing_a_value_or_an_annotation_removes_what_the_reifier_says() {
    let shapes = graph(SHAPES);
    let data = graph(ALICE);
    let gone = edit(&data, &shapes, |form| set(form, "Salary", &[]));
    let after = apply(&data, &gone.update.unwrap());
    assert_eq!(count(&after, "?r rdf:reifies ?t"), 0);
    assert_eq!(count(&after, "?r ex:source ?s"), 0);
    assert_eq!(
        gone.changes.removed.len(),
        6,
        "all of it is in the shown changes"
    );

    let one = edit(&data, &shapes, |form| {
        field(form, "Salary").values[0].annotations.remove(0);
    });
    let after = apply(&data, &one.update.unwrap());
    assert_eq!(count(&after, "ex:r1 ?p ?o"), 0);
    assert_eq!(count(&after, "?r ex:source \"rumour\""), 1);
    assert_eq!(count(&after, "ex:alice ex:salary 100"), 1);
}

#[test]
fn a_reifier_with_another_use_keeps_its_own_triples() {
    let shapes = graph(SHAPES);
    for (other, noted) in [
        ("ex:r1 rdf:reifies <<( ex:bob ex:salary 5 )>> .", false),
        ("ex:report ex:cites ex:r1 .", true),
    ] {
        let data = graph(&format!("{ALICE} {other}"));
        let review = edit(&data, &shapes, |form| set(form, "Salary", &[]));
        assert_eq!(!review.notes.is_empty(), noted, "{:?}", review.notes);
        let after = apply(&data, &review.update.unwrap());
        assert_eq!(count(&after, "ex:r1 ex:source \"HR\""), 1);
        assert_eq!(count(&after, "?r ex:source \"rumour\""), 0);
        assert_eq!(
            count(&after, "?r rdf:reifies <<( ex:alice ex:salary 100 )>>"),
            0
        );
    }
    // The other user can be another annotation that goes with the same value.
    let data = graph(&format!("{ALICE} _:r2 ex:cites ex:r1 ."));
    let review = edit(&data, &shapes, |form| set(form, "Salary", &[]));
    assert!(review.notes.is_empty());
    let after = apply(&data, &review.update.unwrap());
    assert_eq!(triples(&after).len(), 3);
}

#[test]
fn an_annotation_follows_its_value_when_that_is_replaced() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let review = edit(&data, &shapes, |form| {
        let salary = &mut field(form, "Salary").values[0];
        salary.term.value = "120".into();
        set(&mut salary.annotations[0], "Source", &[text("payslip")]);
    });
    let after = apply(&data, &review.update.unwrap());
    let annotated = "?r rdf:reifies <<( ex:alice ex:salary 120 )>>";
    assert_eq!(
        count(&after, &format!("{annotated} ; ex:source \"rumour\"")),
        1
    );
    assert_eq!(
        count(
            &after,
            "ex:r1 rdf:reifies <<( ex:alice ex:salary 120 )>> ; ex:source \"payslip\" ; ex:confidence 0.9"
        ),
        1
    );
    assert_eq!(count(&after, "ex:r1 ex:source ?s"), 1);
    assert_eq!(
        count(&after, "?r rdf:reifies <<( ex:alice ex:salary 100 )>>"),
        0
    );
}

#[test]
fn a_repair_that_replaces_a_value_keeps_its_annotations() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
             sh:property [ sh:path ex:salary ; sh:name "Salary" ; sh:datatype xsd:integer ] ."#,
    );
    let data = graph(
        r#"ex:alice a ex:Person ; ex:salary "100" .
           ex:r1 rdf:reifies <<( ex:alice ex:salary "100" )>> ; ex:source "HR" ."#,
    );
    let mut before = derive_form_validated(
        &data,
        &shapes,
        &ShapesModel::parse(&shapes),
        &node("alice"),
        &options(),
        &WidgetRegistry::dash(),
    );
    let repair = |form: &mut FormDescription, kind| {
        let suggestions = &field(form, "Salary").validation[0].suggestions;
        let repair = suggestions
            .iter()
            .find(|suggestion| suggestion.kind == kind);
        repair.expect("the repair").changes.clone()
    };
    let cast = repair(&mut before, SuggestionKind::CastDatatype);
    let remove = repair(&mut before, SuggestionKind::RemoveValue);
    let opts = ReviewOptions {
        rederive: true,
        ..ReviewOptions::default()
    };
    let accept = |patch| {
        let request = FormEdit {
            before: Some(before.clone()),
            patch,
            ..FormEdit::default()
        };
        send(&data, &shapes, &request, &opts)
    };
    let mut review = accept(cast.clone());
    assert_eq!(review.changes, cast, "applied as previewed");
    assert_eq!(annotations(&mut review.description, "Salary").len(), 1);
    let after = apply(&data, &review.update.unwrap());
    let kept = "ex:r1 rdf:reifies <<( ex:alice ex:salary 100 )>> ; ex:source \"HR\"";
    assert_eq!(count(&after, kept), 1);
    assert_eq!(count(&after, "?r rdf:reifies ?t"), 1);

    let review = accept(remove.clone());
    assert_eq!(review.changes, remove, "applied as previewed");
    assert_eq!(remove.removed.len(), 3);
    // Once accepted it is an edit of the field alone, which can be undone there.
    assert!(review.outside.is_empty(), "{:?}", review.outside);
}

#[test]
fn an_annotation_that_cannot_be_written_is_refused() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let read_only = edit(&data, &shapes, |form| {
        field(form, "Nick").values[0]
            .annotations
            .push(new_annotation("new-1"));
    });
    assert_eq!(read_only.refusals[0].reason, RefusalReason::UnwritableField);

    // Without the data graph nobody can tell what else a reifier is used for.
    let before = derive_form(&data, &shapes, &node("alice"), &options());
    let mut after = before.clone();
    field(&mut after, "Salary").values[0].annotations.clear();
    let refused = try_sparql_update(&before, &after).unwrap_err();
    assert_eq!(refused.reason, RefusalReason::Annotation);
    // A new one needs no data graph.
    let mut after = before.clone();
    field(&mut after, "Salary").values[0]
        .annotations
        .push(new_annotation("new-1"));
    let update = try_sparql_update(&before, &after).unwrap().unwrap();
    let after = apply(&data, &update);
    assert_eq!(triples(&after).len(), triples(&data).len());
    assert!(update.contains("_:new-1"));
}

#[test]
fn annotations_of_annotations_end() {
    // r1 annotates a triple of its own, and r2 a triple of r1.
    let data = graph(
        r#"ex:alice a ex:Person ; ex:friend ex:r1 .
           ex:r1 rdf:reifies <<( ex:alice ex:friend ex:r1 )>>, <<( ex:r1 ex:source "x" )>> ;
             ex:source "x" .
           ex:r2 rdf:reifies <<( ex:r1 ex:source "x" )>> ; ex:source "y" ."#,
    );
    let mut form = form(&data, &graph(SHAPES));
    let mut found = annotations(&mut form, "Friend");
    let deeper = annotations(&mut found[0], "source");
    assert_eq!(deeper.len(), 1);
    assert_eq!(deeper[0].focus, iri("r2"));

    let many: String = (0..600)
        .map(|i| format!("ex:r{i} rdf:reifies <<( ex:alice ex:friend ex:bob )>> .\n"))
        .collect();
    let data = graph(&format!("ex:alice a ex:Person ; ex:friend ex:bob . {many}"));
    let mut form = common::form(&data, &graph(SHAPES));
    assert_eq!(annotations(&mut form, "Friend").len(), 500);
    assert!(form.sub_forms_cut);
}

#[test]
fn a_base_direction_survives_the_form() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
             sh:property [ sh:path ex:name ; sh:name "Name" ; sh:datatype rdf:dirLangString ] ."#,
    );
    let data = graph(r#"ex:alice a ex:Person ; ex:name "Alice"@en--ltr ."#);
    let mut derived = form(&data, &shapes);
    let name = field(&mut derived, "Name");
    assert_eq!(name.values[0].term.direction.as_deref(), Some("ltr"));
    assert!(name
        .widget
        .editor
        .as_ref()
        .unwrap()
        .ends_with("TextFieldWithLangEditor"));

    let review = edit(&data, &shapes, |form| {
        let term = &mut field(form, "Name").values[0].term;
        term.language = Some("ar".into());
        term.direction = Some("rtl".into());
    });
    assert!(review.guard.unwrap().passes);
    let after = apply(&data, &review.update.unwrap());
    assert!(triples(&after)
        .contains("<http://example.org/alice> <http://example.org/name> \"Alice\"@ar--rtl"));
    assert_eq!(triples(&after).len(), 2);

    for (language, direction) in [(None, "ltr"), (Some("en"), "up")] {
        let term = TermRef {
            language: language.map(str::to_string),
            direction: Some(direction.into()),
            ..text("x")
        };
        assert!(term.to_term().is_err());
    }
}

const COMPUTED: &str = r#"
  ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:first ; sh:name "First" ] ;
    sh:property [ sh:path ex:initials ; sh:name "Initials" ;
      sh:values [ sh:select "SELECT (SUBSTR(?f, 1, 1) AS ?i) { $this <http://example.org/first> ?f }" ] ] ;
    sh:property [ sh:path ex:override ; sh:name "Override" ; dash:readOnly false ;
      sh:values "computed" ] ;
    sh:property [ sh:path ex:broken ; sh:name "Broken" ; sh:values [ ex:unknown 1 ] ] ;
    sh:property [ sh:path ex:remote ; sh:name "Remote" ;
      sh:values [ sh:select "SELECT ?o { SERVICE <http://example.org/> { $this ?p ?o } }" ] ] .
"#;

#[test]
fn computed_values_are_shown_beside_the_asserted_ones_and_follow_an_edit() {
    let shapes = graph(COMPUTED);
    let data = graph(r#"ex:alice a ex:Person ; ex:first "Alice" ; ex:initials "Z" ."#);
    let mut derived = form(&data, &shapes);
    let initials = field(&mut derived, "Initials");
    assert!(!initials.editable, "computed, not entered");
    assert_eq!(initials.values[0].term, text("Z"));
    let computed = |form: &mut FormDescription, label: &str| {
        field(form, label)
            .computed
            .clone()
            .expect("computed values")
    };
    assert_eq!(computed(&mut derived, "Initials").values[0].term, text("A"));
    assert!(field(&mut derived, "Override").editable);
    assert!(field(&mut derived, "First").computed.is_none());
    for refused in ["Broken", "Remote"] {
        let refused = computed(&mut derived, refused);
        assert!(refused.values.is_empty() && refused.error.is_some());
    }

    let review = edit(&data, &shapes, |form| set(form, "First", &[text("Bob")]));
    let mut shown = review.description;
    assert_eq!(computed(&mut shown, "Initials").values[0].term, text("B"));
    assert_eq!(review.changes.added.len(), 1, "only the entered value");
}

#[test]
fn many_computed_values_are_cut_and_say_so() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
             sh:property [ sh:path ex:all ; sh:name "All" ;
               sh:values [ sh:select "SELECT ?o { ?s <http://example.org/n> ?o }" ] ] ."#,
    );
    for (n, cut) in [(100, false), (101, true)] {
        let data = graph(&format!(
            "ex:x ex:n {} .",
            (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
        ));
        let computed = field(&mut form(&data, &shapes), "All").computed.clone();
        let computed = computed.unwrap();
        assert_eq!((computed.values.len(), computed.cut), (100, cut));
    }
}

#[test]
fn the_label_role_names_a_node() {
    let shapes = graph(SHAPES);
    let data = graph(
        r#"ex:alice a ex:Person ; ex:name "Alice" ; ex:friend ex:bob, ex:eve, ex:zoe, "text" ;
             <http://www.w3.org/2000/01/rdf-schema#label> "not this" .
           ex:bob a ex:Person ; ex:name "Bob" .
           ex:eve <http://www.w3.org/2000/01/rdf-schema#label> "Eve" ."#,
    );
    let mut derived = form(&data, &shapes);
    assert_eq!(derived.label.as_deref(), Some("Alice"));
    assert_eq!(
        field(&mut derived, "Name").role.as_deref(),
        Some("http://datashapes.org/dash#LabelRole")
    );
    let labels: Vec<Option<&str>> = field(&mut derived, "Friend")
        .values
        .iter()
        .map(|value| value.label.as_deref())
        .collect();
    for expected in [Some("Bob"), Some("Eve"), None] {
        assert!(labels.contains(&expected), "{labels:?}");
    }
    assert_eq!(labels.iter().filter(|label| label.is_none()).count(), 2);

    let renamed = edit(&data, &shapes, |form| set(form, "Name", &[text("Alicia")]));
    assert_eq!(renamed.description.label.as_deref(), Some("Alicia"));
}

const CLASSES: &str = r#"
  ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:pet ; sh:name "Pet" ; sh:class ex:Animal ; sh:node ex:PetShape ] ;
    sh:property [ sh:path ex:none ; sh:name "None" ; sh:class ex:Abstract ] ;
    sh:property [ sh:path ex:both ; sh:name "Both" ; sh:class ex:Animal, ex:Swimmer ] .
  ex:PetShape a sh:NodeShape ; sh:property [ sh:path ex:name ; sh:name "Name" ] .
"#;

/// The class hierarchy, which `sh:class` looks for in the data graph.
const HIERARCHY: &str = r#"
  ex:alice a ex:Person .
  ex:Animal dash:abstract true .
  ex:Abstract dash:abstract true .
  ex:Cat <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal ;
    <http://www.w3.org/2000/01/rdf-schema#label> "House cat" .
  ex:Mammal <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal, ex:Mammal ;
    dash:abstract true .
  ex:Otter <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Mammal, ex:Swimmer .
"#;

#[test]
fn a_new_value_can_be_an_instance_of_concrete_classes_only() {
    let shapes = graph(CLASSES);
    let data = graph(HIERARCHY);
    let mut derived = form(&data, &shapes);
    let mut classes = |label: &str| -> Vec<TermRef> {
        let choices = field(&mut derived, label).instantiable.clone().unwrap();
        assert!(!choices.cut);
        choices.classes.into_iter().map(|c| c.class).collect()
    };
    assert_eq!(classes("Pet"), [iri("Cat"), iri("Otter")]);
    assert_eq!(classes("None"), []);
    assert_eq!(classes("Both"), [iri("Otter"), iri("Swimmer")][..1]);

    let pet = |class: Option<TermRef>| FormValue {
        term: TermRef {
            kind: "bnode".into(),
            value: "new-pet".into(),
            ..TermRef::default()
        },
        instance_of: class,
        ..FormValue::default()
    };
    let before = form(&data, &shapes);
    let mut edited = before.clone();
    field(&mut edited, "Pet").values = vec![pet(Some(iri("Cat")))];
    let mut request = FormEdit {
        before: Some(before.clone()),
        edited: Some(edited),
        ..FormEdit::default()
    };
    let opts = ReviewOptions {
        guard: true,
        rederive: true,
        ..ReviewOptions::default()
    };
    let created = send(&data, &shapes, &request, &opts);
    assert!(created.guard.as_ref().unwrap().passes);
    let after = apply(&data, created.update.as_ref().unwrap());
    assert_eq!(count(&after, "ex:alice ex:pet ?p . ?p a ex:Cat"), 1);

    // The next edit starts from the derived form and the patch.
    request.edited = Some(created.description);
    request.patch = created.outside;
    let same = send(&data, &shapes, &request, &opts);
    assert_eq!(same.changes, created.changes);
    // Taking the value out again leaves no typed node behind, in either way of asking.
    field(request.edited.as_mut().unwrap(), "Pet")
        .values
        .clear();
    for rederive in [false, true] {
        let undone = send(
            &data,
            &shapes,
            &request,
            &ReviewOptions {
                rederive,
                ..opts.clone()
            },
        );
        assert!(undone.changes.is_empty(), "{:?}", undone.changes);
        assert!(undone.outside.is_empty() && undone.update.is_none());
    }
}

#[test]
fn a_class_hierarchy_too_large_to_search_is_cut_and_says_so() {
    for (n, cut) in [(100, false), (10_100, true)] {
        // Unnamed subclasses are not offered, so only the search itself is cut.
        let below: String = (0..n)
            .map(|i| {
                format!("_:c{i} <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal .\n")
            })
            .collect();
        let data = graph(&format!("ex:alice a ex:Person . {below}"));
        let shapes = graph(
            r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
                 sh:property [ sh:path ex:pet ; sh:name "Pet" ; sh:class ex:Animal ] ."#,
        );
        let choices = field(&mut form(&data, &shapes), "Pet").instantiable.clone();
        let choices = choices.unwrap();
        assert_eq!((choices.classes.len(), choices.cut), (1, cut));
    }
}

#[test]
fn a_view_offers_no_classes() {
    let view = FormOptions {
        mode: Mode::View,
        ..options()
    };
    let data = graph("ex:alice a ex:Person .");
    let mut form = derive_form(&data, &graph(CLASSES), &node("alice"), &view);
    assert!(field(&mut form, "Pet").instantiable.is_none());
}

#[derive(Debug, Clone)]
enum Step {
    Change(usize, u8),
    Drop(usize),
    Annotate(usize, u8),
    Unannotate(usize),
    Say(usize, u8),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        (0usize..4, any::<u8>()).prop_map(|(i, n)| Step::Change(i, n)),
        (0usize..4).prop_map(Step::Drop),
        (0usize..4, any::<u8>()).prop_map(|(i, n)| Step::Annotate(i, n)),
        (0usize..4).prop_map(Step::Unannotate),
        (0usize..4, any::<u8>()).prop_map(|(i, n)| Step::Say(i, n)),
    ];
    prop::collection::vec(step, 1..8)
}

/// What the salary field shows: each value with what its annotations say.
fn shown(form: &mut FormDescription) -> Vec<String> {
    let mut out: Vec<String> = field(form, "Salary")
        .values
        .iter_mut()
        .map(|value| {
            let mut said: Vec<String> = value
                .annotations
                .iter_mut()
                .map(|annotation| {
                    let sources = annotation.groups.iter().flat_map(|group| &group.fields);
                    sources
                        .filter(|field| field.label == "Source")
                        .flat_map(|field| &field.values)
                        .map(|value| value.term.value.clone())
                        .collect::<Vec<_>>()
                })
                .map(|mut sources| {
                    sources.sort();
                    sources.join("+")
                })
                .collect();
            said.sort();
            format!("{} {said:?}", value.term.value)
        })
        .collect();
    out.sort();
    out
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        rng_seed: RngSeed::Fixed(0x12a7),
        ..Default::default()
    })]

    /// Whatever is done to annotated values, the committed data derives the form that
    /// was shown, and nothing outside the resource and its annotations changes.
    #[test]
    fn a_committed_form_is_the_form_that_was_shown(
        salaries in prop::collection::btree_map(0u8..200, prop::collection::vec("[a-z]{3}", 0..3), 1..4),
        steps in steps(),
    ) {
        let mut ttl = String::from("ex:alice a ex:Person ; ex:name \"Alice\" . ex:bob ex:salary 1 . ex:keep rdf:reifies <<( ex:bob ex:salary 1 )>> ; ex:source \"HR\" .\n");
        for (salary, sources) in &salaries {
            ttl += &format!("ex:alice ex:salary {salary} .\n");
            for (i, source) in sources.iter().enumerate() {
                ttl += &format!("[] rdf:reifies <<( ex:alice ex:salary {salary} )>> ; ex:source \"{source}\", \"u{salary}-{i}\" .\n");
            }
        }
        let (data, shapes) = (graph(&ttl), graph(SHAPES));
        let before = form(&data, &shapes);
        let mut edited = before.clone();
        let source_field = {
            let template = graph("ex:alice a ex:Person ; ex:salary 1 . ex:r rdf:reifies <<( ex:alice ex:salary 1 )>> .");
            let mut template = form(&template, &shapes);
            annotations(&mut template, "Salary").remove(0)
        };
        for (at, step) in steps.iter().enumerate() {
            let values = &mut field(&mut edited, "Salary").values;
            let (Step::Change(i, _) | Step::Drop(i) | Step::Annotate(i, _) | Step::Unannotate(i) | Step::Say(i, _)) = step;
            if values.is_empty() { break; }
            let i = i % values.len();
            match step {
                Step::Change(_, n) => {
                    let term = TermRef { value: n.to_string(), ..values[i].term.clone() };
                    if !values.iter().any(|value| value.term == term) {
                        values[i].term = term;
                    }
                }
                Step::Drop(_) => { values.remove(i); }
                Step::Annotate(_, n) => {
                    let mut annotation = source_field.clone();
                    annotation.focus = new_annotation(&format!("new-{at}")).focus;
                    set(&mut annotation, "Source", &[text(&format!("n{n}-{at}"))]);
                    values[i].annotations.push(annotation);
                }
                Step::Unannotate(_) => { values[i].annotations.pop(); }
                Step::Say(_, n) => {
                    if let Some(annotation) = values[i].annotations.first_mut() {
                        set(annotation, "Source", &[text(&format!("s{n}-{at}"))]);
                    }
                }
            }
        }
        let request = FormEdit { before: Some(before), edited: Some(edited.clone()), ..FormEdit::default() };
        let review = send(&data, &shapes, &request, &ReviewOptions::default());
        prop_assert!(review.refusals.is_empty(), "{:?}", review.refusals);
        let after = match &review.update {
            Some(update) => apply(&data, update),
            None => data.fork(),
        };
        prop_assert_eq!(shown(&mut form(&after, &shapes)), shown(&mut edited));
        prop_assert_eq!(count(&after, "ex:keep ?p ?o"), 2);
        // No reifier is left without its triple.
        prop_assert_eq!(count(&after, "?r ex:source ?s FILTER NOT EXISTS { ?r rdf:reifies ?t }"), 0);
    }
}

#[test]
fn a_required_annotation_is_reported_at_the_asserted_value() {
    let shapes = graph(&SHAPES.replace(
        "sh:reifierShape",
        "sh:reificationRequired true ; sh:reifierShape",
    ));
    let data = graph(
        r#"ex:alice a ex:Person ; ex:salary 100 .
        ex:r rdf:reifies <<( ex:alice ex:salary 200 )>> ; ex:source "HR" ."#,
    );
    let mut missing = edit(&data, &shapes, |_| {}).description;
    let salary = field(&mut missing, "Salary");
    assert!(salary.annotation_required);
    assert_eq!(salary.values.len(), 1);
    assert!(salary.values[0].annotations.is_empty());
    assert_eq!(salary.validation.len(), 1);
    let hint = &salary.validation[0];
    assert!(hint
        .source_component
        .ends_with("ReifierShapeConstraintComponent"));
    assert_eq!(hint.value.as_ref(), Some(&salary.values[0].term));

    let mut example = form(&graph(ALICE), &shapes);
    let annotation = annotations(&mut example, "Salary").remove(0);
    let fixed = edit(&data, &shapes, |form| {
        field(form, "Salary").values[0].annotations.push(annotation);
    });
    assert_eq!(fixed.guard.unwrap().resolved, 1);
    let after = apply(&data, &fixed.update.unwrap());
    let removed = edit(&after, &shapes, |form| {
        field(form, "Salary").values[0].annotations.clear()
    });
    assert!(!removed.guard.unwrap().passes);
    assert_eq!(
        count(&after, "ex:r rdf:reifies <<( ex:alice ex:salary 200 )>>"),
        1
    );
}

#[test]
fn an_applicable_shape_names_and_edits_an_existing_annotation() {
    let shapes = graph(&format!(
        r#"{SHAPES}
        ex:Source sh:targetNode ex:r ; sh:property [ sh:path ex:by ; sh:name "Author" ;
            dash:propertyRole dash:LabelRole ] .
        ex:PersonShape sh:property [ sh:path ex:part ; sh:name "Part" ; sh:node ex:Source ] ."#
    ));
    let data = graph(
        r#"ex:alice a ex:Person ; ex:friend ex:bob ; ex:part ex:p .
        ex:p ex:by "Editor" . ex:r rdf:reifies <<( ex:alice ex:friend ex:bob )>> ; ex:by "Writer" ."#,
    );
    let mut derived = form(&data, &shapes);
    let part = &field(&mut derived, "Part").values[0];
    assert_eq!(part.label.as_deref(), Some("Editor"));
    assert_eq!(
        part.nested.as_ref().unwrap().label.as_deref(),
        Some("Editor")
    );
    assert!(field(&mut derived, "Friend").annotation_shape.is_none());
    let mut annotation = annotations(&mut derived, "Friend").remove(0);
    assert_eq!(annotation.label.as_deref(), Some("Writer"));
    assert!(field(&mut annotation, "Author").editable);
    let mut result = edit(&data, &shapes, |form| {
        let annotation = &mut field(form, "Friend").values[0].annotations[0];
        set(annotation, "Author", &[text("Reader")]);
    });
    assert_eq!(
        annotations(&mut result.description, "Friend")[0]
            .label
            .as_deref(),
        Some("Reader")
    );
    assert_eq!(
        count(
            &apply(&data, &result.update.unwrap()),
            r#"ex:r ex:by "Reader""#
        ),
        1
    );
}

#[test]
fn a_declared_replacement_moves_the_annotation_in_the_preview_and_commit() {
    let shapes = graph(&format!(
        r#"{SHAPES}
        ex:PersonShape sh:property [ sh:path ex:code ; sh:name "Code" ; sh:maxLength 3 ;
            dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ;
              sh:update """DELETE {{ $focusNode $predicate $value }}
                           INSERT {{ $focusNode $predicate "new" }} WHERE {{}}""" ] ] ."#
    ));
    let data = graph(
        r#"ex:alice a ex:Person ; ex:code "original" .
        ex:r rdf:reifies <<( ex:alice ex:code "original" )>> ; ex:source "HR" ."#,
    );
    let mut current = edit(&data, &shapes, |_| {}).description;
    let suggestion = &field(&mut current, "Code").validation[0].suggestions[0];
    assert_eq!(suggestion.kind, SuggestionKind::SparqlUpdate);
    let edit = FormEdit {
        patch: suggestion.changes.clone(),
        ..FormEdit::default()
    };
    let result = send(
        &data,
        &shapes,
        &edit,
        &ReviewOptions {
            rederive: true,
            ..common::guarded()
        },
    );
    assert_eq!(suggestion.changes, result.changes);
    for update in [
        suggestion.update.as_ref().unwrap(),
        result.update.as_ref().unwrap(),
    ] {
        let after = apply(&data, update);
        assert_eq!(
            count(
                &after,
                r#"ex:r rdf:reifies <<( ex:alice ex:code "new" )>> ; ex:source "HR""#
            ),
            1
        );
    }
}

#[test]
fn a_read_only_annotation_does_not_offer_a_declared_repair() {
    let shapes = graph(&format!(
        r#"{SHAPES}
        ex:Source sh:targetNode ex:r ; sh:property [ sh:path ex:by ; sh:minCount 1 ;
            dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ;
              sh:update "INSERT {{ <urn:other> <urn:name> 'other' }} WHERE {{}}" ] ] ."#
    ));
    let data = graph(
        r#"ex:alice a ex:Person ; ex:nick "Al" .
        ex:r rdf:reifies <<( ex:alice ex:nick "Al" )>> ; ex:source "HR" ."#,
    );
    let mut derived = edit(&data, &shapes, |_| {}).description;
    let hint = &annotations(&mut derived, "Nick")[0].validation[0];
    assert!(hint.suggestions.is_empty());
}

#[test]
fn an_excess_computed_field_explains_why_it_has_no_results() {
    let mut ttl = "ex:S a sh:NodeShape ; sh:targetNode ex:alice .".to_string();
    for n in 0..201 {
        ttl.push_str(&format!(
            "ex:S sh:property [ sh:path ex:p{n} ; sh:order {n} ; sh:values {n} ] ."
        ));
    }
    let derived = form(&graph(""), &graph(&ttl));
    let fields = &derived.groups[0].fields;
    assert_eq!(fields.len(), 201);
    for field in &fields[..200] {
        assert_eq!(field.computed.as_ref().unwrap().values.len(), 1);
    }
    let last = fields[200].computed.as_ref().unwrap();
    assert!(last.values.is_empty());
    assert!(last.error.as_deref().unwrap().contains("too many"));
}

#[test]
fn only_the_first_concrete_classes_from_the_data_are_listed() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
        sh:property [ sh:path ex:pet ; sh:name "Pet" ; sh:class ex:Animal ] .
        ex:Animal dash:abstract true .
        ex:ShapeOnly <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal .
        ex:Abstract dash:abstract "1"^^xsd:boolean ."#,
    );
    let mut ttl =
        "ex:Abstract <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal .".to_string();
    for n in 1..=201 {
        ttl.push_str(&format!(
            "ex:Class{n:03} <http://www.w3.org/2000/01/rdf-schema#subClassOf> ex:Animal ."
        ));
        if n >= 200 {
            let mut derived = form(&graph(&ttl), &shapes);
            let choices = field(&mut derived, "Pet").instantiable.as_ref().unwrap();
            assert_eq!(choices.cut, n > 200);
            assert_eq!(choices.classes.len(), 200);
            assert_eq!(choices.classes.first().unwrap().class, iri("Class001"));
            assert_eq!(choices.classes.last().unwrap().class, iri("Class200"));
        }
    }
}

#[test]
fn a_created_value_cannot_claim_a_class_the_form_did_not_offer() {
    let (data, shapes) = (graph(HIERARCHY), graph(CLASSES));
    let before = form(&data, &shapes);
    let mut after = before.clone();
    field(&mut after, "Pet").values.push(FormValue {
        term: iri("pet1"),
        instance_of: Some(iri("Animal")),
        ..Default::default()
    });
    let result = edit(&data, &shapes, |edited| *edited = after.clone());
    assert!(result.update.is_none());
    assert_eq!(result.refusals[0].reason, RefusalReason::UnwritableField);
    assert_eq!(
        try_sparql_update(&before, &after).unwrap_err().reason,
        RefusalReason::UnwritableField
    );
}

#[test]
fn removing_a_new_named_part_undoes_its_class_after_rederiving() {
    let data = graph(HIERARCHY);
    let shapes = graph(&CLASSES.replace("sh:path ex:pet", "sh:path ex:pet ; sh:nodeKind sh:IRI"));
    let before = form(&data, &shapes);
    let mut edited = before.clone();
    field(&mut edited, "Pet").values.push(FormValue {
        term: iri("newPet"),
        instance_of: Some(iri("Otter")),
        ..FormValue::default()
    });
    let options = ReviewOptions {
        rederive: true,
        ..common::guarded()
    };
    let mut request = FormEdit {
        before: Some(before),
        edited: Some(edited),
        ..FormEdit::default()
    };
    let mut created = send(&data, &shapes, &request, &options);
    assert!(created.guard.unwrap().passes);
    assert_eq!(created.changes.added.len(), 2);
    field(&mut created.description, "Pet").values.clear();
    request.edited = Some(created.description);
    request.patch = created.outside;
    let undone = send(&data, &shapes, &request, &options);
    assert!(undone.changes.is_empty(), "{:?}", undone.changes);
    assert!(undone.update.is_none() && undone.outside.is_empty());
}

#[test]
fn choosing_a_class_for_a_new_value_cannot_retype_an_existing_resource() {
    let (data, shapes) = (graph(HIERARCHY), graph(CLASSES));
    let result = edit(&data, &shapes, |edited| {
        field(edited, "Pet").values.push(FormValue {
            term: iri("alice"),
            instance_of: Some(iri("Cat")),
            ..Default::default()
        });
    });
    assert!(result.update.is_none());
    assert_eq!(result.refusals[0].reason, RefusalReason::UnwritableField);
}

#[test]
fn a_patch_and_a_draft_get_the_same_guard_for_an_unnamed_reifier() {
    let (data, shapes) = (graph(ALICE), graph(SHAPES));
    let before = form(&data, &shapes);
    let draft = edit(&data, &shapes, |form| {
        let salary = &mut field(form, "Salary").values[0];
        set(&mut salary.annotations[1], "Source", &[]);
    });
    let (patch, violations) = sparq_forms::review_changes(
        &data,
        &shapes,
        &node("alice"),
        &options(),
        Some(&before),
        draft.changes.clone(),
    )
    .unwrap();
    assert!(patch.refusals.is_empty());
    assert_eq!(patch.guard, draft.guard);
    assert_eq!(violations, draft.guard.unwrap().new);
    assert_eq!(violations.len(), 1);
    assert_eq!(patch.changes, draft.changes);
    assert_eq!(patch.update, draft.update);
}

#[test]
fn only_an_explicit_false_unlocks_a_computed_field() {
    let shapes = graph(
        r#"
        ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
            sh:property [ sh:path ex:lock ; sh:name "Locked" ; dash:readOnly "1"^^xsd:boolean ] ;
            sh:property [ sh:path ex:write ; sh:name "Writable" ; sh:values 1 ;
                dash:readOnly "0"^^xsd:boolean ; dash:singleLine "1"^^xsd:boolean ] ;
            sh:property [ sh:path ex:bad ; sh:name "Bad" ; sh:values 2 ; dash:readOnly "unknown" ] .
    "#,
    );
    let mut description = form(&graph(ALICE), &shapes);
    assert!(!field(&mut description, "Locked").editable);
    assert!(!field(&mut description, "Bad").editable);
    let writable = field(&mut description, "Writable");
    assert!(writable.editable);
    assert_eq!(writable.constraints.single_line, Some(true));
}

/// Each statement in the data has a reifier that says something, which has one again.
#[test]
fn annotations_nest_up_to_the_maximum_depth() {
    let data = graph(
        r#"ex:alice a ex:Person ; ex:friend ex:bob .
        ex:r1 rdf:reifies <<( ex:alice ex:friend ex:bob )>> ; ex:source "1" .
        ex:r2 rdf:reifies <<( ex:r1 ex:source "1" )>> ; ex:source "2" .
        ex:r3 rdf:reifies <<( ex:r2 ex:source "2" )>> ; ex:source "3" .
        ex:r4 rdf:reifies <<( ex:r3 ex:source "3" )>> ; ex:source "4" ."#,
    );
    for max_depth in [0, 1, 2, 3] {
        let options = FormOptions {
            max_depth,
            ..options()
        };
        let mut form = derive_form(&data, &graph(SHAPES), &node("alice"), &options);
        let mut depth = 0;
        let mut found = annotations(&mut form, "Friend");
        while let Some(mut annotation) = found.pop() {
            depth += 1;
            assert_eq!(annotation.focus, iri(&format!("r{depth}")));
            found = annotations(&mut annotation, "source");
        }
        assert_eq!(depth, max_depth);
    }
}

/// The place of an annotation shows what it is about, so only that is left out.
#[test]
fn an_annotation_shows_all_else_that_it_says_about_statements() {
    let data = graph(
        r#"ex:alice a ex:Person ; ex:friend ex:bob .
        ex:r rdf:reifies <<( ex:alice ex:friend ex:bob )>>, <<( ex:bob ex:friend ex:alice )>> ;
            ex:cites <<( ex:alice ex:friend ex:bob )>> ."#,
    );
    let mut form = form(&data, &graph(SHAPES));
    let annotation = &annotations(&mut form, "Friend")[0];
    let shown: Vec<_> = annotation
        .groups
        .iter()
        .flat_map(|group| &group.fields)
        .map(|field| (field.label.as_str(), field.values.len()))
        .collect();
    assert_eq!(shown, [("cites", 1), ("reifies", 1)]);
}

#[test]
fn a_new_value_can_have_any_class_of_a_list() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
            sh:property [ sh:path ex:pet ; sh:name "Pet" ; sh:class ( ex:Cat ex:Otter ) ] ,
                [ sh:path ex:both ; sh:name "Both" ; sh:class ( ex:Cat ex:Otter ), ex:Swimmer ] ."#,
    );
    let mut derived = form(&graph(HIERARCHY), &shapes);
    for (label, expected) in [("Pet", &["Cat", "Otter"][..]), ("Both", &["Otter"])] {
        let offered = field(&mut derived, label).instantiable.clone().unwrap();
        let offered: Vec<_> = offered.classes.into_iter().map(|c| c.class).collect();
        assert_eq!(
            offered,
            expected.iter().map(|class| iri(class)).collect::<Vec<_>>()
        );
    }
}

/// Without the data graph nobody can tell what else a reifier says.
#[test]
fn an_annotation_dropped_inside_a_part_needs_the_data_graph() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
            sh:property [ sh:path ex:home ; sh:name "Home" ; sh:node ex:Home ] .
        ex:Home a sh:NodeShape ; sh:property [ sh:path ex:city ; sh:name "City" ] ."#,
    );
    let data = graph(
        r#"ex:alice a ex:Person ; ex:home ex:h . ex:h ex:city "Oslo" .
        ex:r rdf:reifies <<( ex:h ex:city "Oslo" )>> ; ex:source "map" ."#,
    );
    let before = form(&data, &shapes);
    assert_eq!(try_sparql_update(&before, &before), Ok(None));
    let mut after = before.clone();
    let home = field(&mut after, "Home").values[0].nested.as_deref_mut();
    let city = &mut field(home.unwrap(), "City").values[0];
    assert_eq!(city.annotations.len(), 1);
    city.annotations.clear();
    let refused = try_sparql_update(&before, &after).unwrap_err();
    assert_eq!(refused.reason, RefusalReason::Annotation);
}

#[test]
fn an_existing_unnamed_part_needs_the_data_graph() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
            sh:property [ sh:path ex:home ; sh:name "Home" ; sh:node ex:Home ] .
        ex:Home a sh:NodeShape ; sh:property [ sh:path ex:geo ; sh:name "Geo" ; sh:node ex:Geo ] .
        ex:Geo a sh:NodeShape ; sh:property [ sh:path ex:lat ; sh:name "Lat" ] ."#,
    );
    let change = |data: &str, unnamed: bool| {
        let before = form(&graph(data), &shapes);
        let mut after = before.clone();
        let home = field(&mut after, "Home").values[0].nested.as_deref_mut();
        let geo = field(home.unwrap(), "Geo").values[0].nested.as_deref_mut();
        set(geo.unwrap(), "Lat", &[text("60")]);
        let result = try_sparql_update(&before, &after);
        assert_eq!(
            result.as_ref().err().map(|refusal| refusal.reason),
            unnamed.then_some(RefusalReason::BlankNode)
        );
    };
    change(
        "ex:alice a ex:Person ; ex:home ex:h . ex:h ex:geo ex:g . ex:g ex:lat 59 .",
        false,
    );
    change(
        "ex:alice a ex:Person ; ex:home [ ex:geo ex:g ] . ex:g ex:lat 59 .",
        false,
    );
    change(
        "ex:alice a ex:Person ; ex:home ex:h . ex:h ex:geo [ ex:lat 59 ] .",
        true,
    );
}

/// Labels of unnamed nodes differ at each load. Results and repairs use those of the form.
#[test]
fn results_and_repairs_use_the_labels_that_the_form_shows() {
    let shapes = graph(
        r#"ex:S a sh:NodeShape ; sh:targetClass ex:Person ;
            sh:property [ sh:path ex:home ; sh:name "Home" ; sh:node ex:Home ; sh:maxCount 1 ] .
        ex:Home a sh:NodeShape ; sh:property [ sh:path ex:geo ; sh:name "Geo" ; sh:nodeKind sh:IRI ] ."#,
    );
    let data = graph(r#"ex:alice a ex:Person ; ex:home [ ex:geo [ ex:lat 1 ] ], [ ex:lat 2 ] ."#);
    let derived = || {
        derive_form_validated(
            &data,
            &shapes,
            &ShapesModel::parse(&shapes),
            &node("alice"),
            &FormOptions::default(),
            &WidgetRegistry::dash(),
        )
    };
    let mut form = derived();
    let homes = field(&mut form, "Home").clone();
    let shown: Vec<_> = homes
        .values
        .iter()
        .map(|value| value.term.clone())
        .collect();
    let removed = homes.validation[0].suggestions.iter();
    let mut removed: Vec<_> = removed
        .map(|s| s.changes.removed[0].object.clone())
        .collect();
    removed.sort();
    let mut sorted = shown.clone();
    sorted.sort();
    assert_eq!(removed, sorted);
    let mut nested = homes.values.into_iter().filter_map(|value| value.nested);
    let geo = nested.find_map(|mut home| {
        let geo = field(&mut home, "Geo").clone();
        (!geo.values.is_empty()).then_some(geo)
    });
    let geo = geo.unwrap();
    assert_eq!(geo.validation[0].value, Some(geo.values[0].term.clone()));
}
