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
