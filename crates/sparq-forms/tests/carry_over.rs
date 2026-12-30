#![cfg(feature = "review")]
//! `ReviewOptions::rebase`: carrying a draft over to data that changed under it. What cannot
//! be carried over is listed once in `Review::unavailable`, and never dropped in silence.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use sparq_forms::{
    review, ChangeSet, FormDescription, FormEdit, FormValue, Mode, RefusalReason, Review,
    ReviewOptions, TermRef, TripleRef,
};

mod common;
use common::{apply, field, form, graph, iri, node, options, rows, set, text, triples};
use std::collections::BTreeSet;

/// Carries `change`, made to the form of ex:alice in `old`, over to `new`.
fn carry(
    [old, old_shapes]: [&str; 2],
    [new, new_shapes]: [&str; 2],
    patch: ChangeSet,
    change: impl FnOnce(&mut FormDescription),
) -> Review {
    let before = form(&graph(old), &graph(old_shapes));
    let mut edited = before.clone();
    change(&mut edited);
    let edit = FormEdit {
        before: Some(before),
        edited: Some(edited),
        patch,
    };
    let opts = ReviewOptions {
        rebase: true,
        ..ReviewOptions::default()
    };
    review(
        &graph(new),
        &graph(new_shapes),
        &node("alice"),
        &options(),
        &edit,
        &opts,
    )
    .unwrap()
}

/// The unavailable edits as `label=value`, or `label` alone.
fn listed(review: &Review) -> Vec<String> {
    let rows = review.unavailable.iter();
    rows.map(|row| match &row.value {
        Some(value) => format!("{}={value}", row.label),
        None => row.label.clone(),
    })
    .collect()
}

/// Asserts that committing `review` to `data` gives `expected`.
#[track_caller]
fn commits(review: &Review, data: &str, expected: &str) {
    assert!(review.refusals.is_empty(), "{:?}", review.refusals);
    let after = match &review.update {
        Some(update) => apply(&graph(data), update),
        None => graph(data),
    };
    assert_eq!(triples(&after), triples(&graph(expected)));
}

fn bnode(label: &str) -> TermRef {
    TermRef {
        kind: "bnode".into(),
        value: label.into(),
        ..TermRef::default()
    }
}

/// A form for `focus` with the fields of `like`, each holding the given text.
fn filled(like: &FormDescription, focus: TermRef, values: &[(&str, &str)]) -> FormDescription {
    let mut form = FormDescription {
        focus,
        mode: Mode::Edit,
        ..like.clone()
    };
    for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
        field.values.clear();
    }
    for (label, value) in values {
        set(&mut form, label, &[text(value)]);
    }
    form
}

const NAME: &str = r#"
  ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
    sh:property [ sh:path ex:name ; sh:name "Name" ; sh:reifierShape ex:Source ] .
  ex:Source a sh:NodeShape ;
    sh:property [ sh:path ex:source ; sh:name "Source" ] ,
                [ sh:path ex:note ; sh:name "Note" ] .
"#;

// ---- a repair outside the form ----------------------------------------------

fn bob(predicate: &str, value: &str) -> TripleRef {
    TripleRef {
        subject: iri("bob"),
        predicate: iri(predicate).value,
        object: text(value),
    }
}

#[test]
fn a_repair_someone_else_made_as_well_is_done() {
    let patch = ChangeSet {
        added: vec![],
        removed: vec![bob("nick", "Bobby"), bob("nick", "Rob")],
    };
    let old = r#"ex:alice ex:name "Alice" . ex:bob ex:nick "Bobby", "Rob" ."#;
    let new = r#"ex:alice ex:name "Alicia" . ex:bob ex:nick "Rob" ."#;
    let result = carry([old, NAME], [new, NAME], patch, |_| {});
    commits(&result, new, r#"ex:alice ex:name "Alicia" ."#);
    assert_eq!(result.outside.removed, [bob("nick", "Rob")]);
    assert!(result.unavailable.is_empty());
}

/// The app reviews a draft this way when nothing in the form itself has changed.
#[test]
fn a_removal_that_is_done_leaves_the_patch() {
    let (data, shapes) = (graph(r#"ex:alice ex:name "Alice" ."#), graph(NAME));
    let edit = FormEdit {
        before: Some(form(&data, &shapes)),
        edited: None,
        patch: ChangeSet {
            added: vec![],
            removed: vec![bob("nick", "Bobby")],
        },
    };
    let opts = ReviewOptions::default();
    let result = review(&data, &shapes, &node("alice"), &options(), &edit, &opts).unwrap();
    assert!(result.refusals.is_empty() && result.update.is_none());
    assert!(result.outside.is_empty(), "{:?}", result.outside);
    assert_eq!(result.notes.len(), 1);
}

/// The new value would otherwise stand beside the one somebody else gave.
#[test]
fn a_replacement_of_a_value_that_changed_elsewhere_stays_stale() {
    let patch = || ChangeSet {
        added: vec![bob("nick", "Robert")],
        removed: vec![bob("nick", "Bobby")],
    };
    let old = r#"ex:alice ex:name "Alice" . ex:bob ex:nick "Bobby" ."#;
    let run = |nick: &str| {
        let new = format!(r#"ex:alice ex:name "Alicia" . ex:bob ex:nick "{nick}" ."#);
        (carry([old, NAME], [&new, NAME], patch(), |_| {}), new)
    };
    let (other, _) = run("Rob");
    assert_eq!(other.refusals[0].reason, RefusalReason::Stale);
    assert!(other.update.is_none());
    // The same replacement made twice is done.
    let (same, data) = run("Robert");
    commits(&same, &data, &data);
}

// ---- two property shapes with one path ---------------------------------------

/// `ro` cannot be edited and comes first; `rw` can.
const READ_ONLY_FIRST: &str = r#"
  ex:S a sh:NodeShape ; sh:targetNode ex:alice ; sh:property ex:ro, ex:rw .
  ex:ro sh:path ex:name ; sh:name "Shown name" ; sh:order 1 ; dash:readOnly true .
  ex:rw sh:path ex:name ; sh:name "Name" ; sh:order 2 .
"#;

fn without_rw() -> String {
    READ_ONLY_FIRST.replace(", ex:rw", "")
}

#[test]
fn an_edit_is_listed_when_its_own_property_shape_is_gone() {
    let (old, new) = (
        r#"ex:alice ex:name "Alice" ."#,
        r#"ex:alice ex:name "Al" ."#,
    );
    let result = carry(
        [old, READ_ONLY_FIRST],
        [new, &without_rw()],
        ChangeSet::default(),
        |form| set(form, "Name", &[text("Ally")]),
    );
    assert_eq!(listed(&result), ["Name=Ally"]);
    commits(&result, new, new);
}

/// A draft the host derived again shows the edit in every field with that path.
#[test]
fn an_edit_shown_in_two_fields_is_listed_once() {
    let (old, new) = (
        r#"ex:alice ex:name "Alice" ."#,
        r#"ex:alice ex:name "Al" ."#,
    );
    let both = |form: &mut FormDescription| {
        for label in ["Shown name", "Name"] {
            set(form, label, &[text("Ally")]);
        }
    };
    let writable = READ_ONLY_FIRST.replace(" ; dash:readOnly true", "");
    let gone = "ex:S a sh:NodeShape ; sh:targetNode ex:alice .";
    for (old_shapes, new_shapes) in [
        (READ_ONLY_FIRST, without_rw().as_str()),
        (writable.as_str(), gone),
    ] {
        let result = carry(
            [old, old_shapes],
            [new, new_shapes],
            ChangeSet::default(),
            both,
        );
        assert_eq!(listed(&result).len(), 1, "{:?}", result.unavailable);
        assert!(listed(&result)[0].ends_with("name=Ally") || listed(&result) == ["Name=Ally"]);
        commits(&result, new, new);
    }
}

/// The field that is left still makes the edit, so there is nothing to list.
#[test]
fn an_edit_another_field_still_makes_is_not_listed() {
    let (old, new) = (
        r#"ex:alice ex:name "Alice" ."#,
        r#"ex:alice ex:name "Alice" ; ex:age 3 ."#,
    );
    let writable = READ_ONLY_FIRST.replace(" ; dash:readOnly true", "");
    let both = |form: &mut FormDescription| {
        for label in ["Shown name", "Name"] {
            set(form, label, &[text("Ally")]);
        }
    };
    let left = writable.replace(", ex:rw", "");
    let expected = r#"ex:alice ex:name "Ally" ; ex:age 3 ."#;
    for (old_shapes, new_shapes) in [
        (writable.as_str(), left.as_str()),
        (READ_ONLY_FIRST, READ_ONLY_FIRST),
    ] {
        let result = carry(
            [old, old_shapes],
            [new, new_shapes],
            ChangeSet::default(),
            both,
        );
        assert!(result.unavailable.is_empty(), "{:?}", result.unavailable);
        commits(&result, new, expected);
    }
}

/// Nobody typed that value into the field that can be edited.
#[test]
fn an_edit_to_the_read_only_field_alone_is_refused() {
    let data = r#"ex:alice ex:name "Alice" ."#;
    let shapes = [data, READ_ONLY_FIRST];
    let result = carry(shapes, shapes, ChangeSet::default(), |form| {
        set(form, "Shown name", &[text("Ally")]);
    });
    assert_eq!(result.refusals[0].reason, RefusalReason::UnwritableField);
    assert!(result.update.is_none());
}

/// Only the second field shows the part's own fields.
#[test]
fn a_part_is_compared_with_the_same_field() {
    let shapes = r#"
      ex:S a sh:NodeShape ; sh:targetNode ex:alice ; sh:property ex:link, ex:part .
      ex:link sh:path ex:address ; sh:name "Link" ; sh:order 1 .
      ex:part sh:path ex:address ; sh:name "Part" ; sh:order 2 ; sh:node ex:A .
      ex:A sh:property [ sh:path ex:city ; sh:name "City" ] ."#;
    let old = r#"ex:alice ex:address ex:home . ex:home ex:city "Oslo" ."#;
    let new = r#"ex:alice ex:address ex:home ; ex:age 3 . ex:home ex:city "Oslo" ."#;
    let result = carry([old, shapes], [new, shapes], ChangeSet::default(), |form| {
        let part = field(form, "Part").values[0].nested.as_deref_mut().unwrap();
        set(part, "City", &[text("Leeds")]);
    });
    assert!(result.unavailable.is_empty());
    commits(&result, new, &new.replace("Oslo", "Leeds"));
}

/// Shapes loaded again have other blank-node labels.
#[test]
fn unnamed_property_shapes_are_matched_by_their_place() {
    let named = |a: &str, b: &str| {
        format!(
            r#"ex:S a sh:NodeShape ; sh:targetNode ex:alice ; sh:property _:{a}, _:{b} .
            _:{a} sh:path ex:name ; sh:name "Shown name" ; sh:order 1 ; dash:readOnly true .
            _:{b} sh:path ex:name ; sh:name "Name" ; sh:order 2 ."#
        )
    };
    let (old, new) = (
        r#"ex:alice ex:name "Alice" ."#,
        r#"ex:alice ex:name "Alice" ; ex:age 3 ."#,
    );
    let shapes = [named("a", "b"), named("c", "d")];
    let result = carry(
        [old, &shapes[0]],
        [new, &shapes[1]],
        ChangeSet::default(),
        |form| {
            set(form, "Name", &[text("Ally")]);
        },
    );
    assert!(result.unavailable.is_empty(), "{:?}", result.unavailable);
    commits(&result, new, r#"ex:alice ex:name "Ally" ; ex:age 3 ."#);
}

// ---- annotations ---------------------------------------------------------------

/// A value of "Name" with one annotation to copy the fields of.
const ANNOTATED: &str = r#"
  ex:alice ex:name "Alice" .
  ex:r rdf:reifies <<( ex:alice ex:name "Alice" )>> ; ex:source "HR" .
"#;

#[test]
fn an_annotation_of_a_value_replaced_elsewhere_is_listed() {
    let new = r#"ex:alice ex:name "Carl" ."#;
    for (typed, expected) in [
        (
            vec![("Source", "press"), ("Note", "weak")],
            vec!["Note=weak", "Source=press"],
        ),
        (vec![], vec!["Name"]),
    ] {
        let result = carry(
            [ANNOTATED, NAME],
            [new, NAME],
            ChangeSet::default(),
            |form| {
                let value = &mut field(form, "Name").values[0];
                let annotation = filled(&value.annotations[0], bnode("new-1"), &typed);
                value.annotations.push(annotation);
            },
        );
        assert_eq!(listed(&result), expected);
        commits(&result, new, new);
    }
}

#[test]
fn an_annotation_of_a_value_that_is_still_there_is_carried_over() {
    let new = format!("{ANNOTATED} ex:alice ex:age 3 .");
    let result = carry(
        [ANNOTATED, NAME],
        [&new, NAME],
        ChangeSet::default(),
        |form| {
            let value = &mut field(form, "Name").values[0];
            let annotation = filled(&value.annotations[0], iri("r2"), &[("Source", "press")]);
            value.annotations.push(annotation);
        },
    );
    assert!(result.unavailable.is_empty());
    let expected = format!(
        r#"{new} ex:r2 rdf:reifies <<( ex:alice ex:name "Alice" )>> ; ex:source "press" ."#
    );
    commits(&result, &new, &expected);
}

#[test]
fn an_annotation_in_a_lost_field_is_listed() {
    let result = carry(
        [ANNOTATED, NAME],
        [ANNOTATED, "ex:S a sh:NodeShape ; sh:targetNode ex:alice ."],
        ChangeSet::default(),
        |form| {
            let value = &mut field(form, "Name").values[0];
            let annotation = filled(
                &value.annotations[0],
                bnode("new-1"),
                &[("Source", "press")],
            );
            value.annotations.push(annotation);
        },
    );
    assert_eq!(listed(&result), ["Source=press"]);
    commits(&result, ANNOTATED, ANNOTATED);
}

/// The other annotation moved along with the value it is about.
#[test]
fn removing_an_annotation_that_moved_elsewhere_is_listed() {
    let new = ANNOTATED.replace("Alice", "Carl");
    let remove = |form: &mut FormDescription| field(form, "Name").values[0].annotations.clear();
    let moved = carry(
        [ANNOTATED, NAME],
        [&new, NAME],
        ChangeSet::default(),
        remove,
    );
    assert_eq!(listed(&moved), ["Name"]);
    commits(&moved, &new, &new);
    // One that is gone as well is done.
    let gone = r#"ex:alice ex:name "Carl" ."#;
    let done = carry(
        [ANNOTATED, NAME],
        [gone, NAME],
        ChangeSet::default(),
        remove,
    );
    assert!(done.unavailable.is_empty(), "{:?}", done.unavailable);
}

// ---- new parts ------------------------------------------------------------------

#[test]
fn a_new_unnamed_part_is_listed_by_its_fields() {
    let shapes = r#"
      ex:S a sh:NodeShape ; sh:targetNode ex:alice ;
        sh:property [ sh:path ex:address ; sh:name "Address" ; sh:node ex:A ] .
      ex:A sh:property [ sh:path ex:city ; sh:name "City" ] ,
        [ sh:path ex:geo ; sh:name "Geo" ; sh:node ex:G ] .
      ex:G sh:property [ sh:path ex:lat ; sh:name "Lat" ] ."#;
    let old =
        r#"ex:alice ex:address ex:home . ex:home ex:city "Oslo" ; ex:geo ex:g . ex:g ex:lat "1" ."#;
    let gone = "ex:S a sh:NodeShape ; sh:targetNode ex:alice .";
    let add = |focus: TermRef, empty: bool| {
        carry([old, shapes], [old, gone], ChangeSet::default(), |form| {
            let address = field(form, "Address");
            let home = address.values[0].nested.as_deref().unwrap();
            let mut part = filled(home, focus.clone(), &[]);
            if !empty {
                let mut home = home.clone();
                let geo = field(&mut home, "Geo").values[0].nested.as_deref().unwrap();
                let lat = filled(geo, bnode("new-2"), &[("Lat", "59")]);
                set(&mut part, "City", &[text("Leeds")]);
                field(&mut part, "Geo").values = vec![FormValue {
                    term: bnode("new-2"),
                    nested: Some(Box::new(lat)),
                    ..FormValue::default()
                }];
            }
            address.values.push(FormValue {
                term: focus,
                nested: Some(Box::new(part)),
                ..FormValue::default()
            });
        })
    };
    assert_eq!(
        listed(&add(bnode("new-1"), false)),
        ["City=Leeds", "Lat=59"]
    );
    assert_eq!(listed(&add(bnode("new-1"), true)), ["Address"]);
    // A part with a name is listed by that name and its fields.
    assert_eq!(
        listed(&add(iri("work"), false)),
        ["Address=http://example.org/work", "City=Leeds", "Lat=59"]
    );
}

// ---- any draft, any change elsewhere ---------------------------------------------

/// The names and notes that `edited` has and `before` has not.
fn typed(before: &FormDescription, edited: &FormDescription) -> BTreeSet<String> {
    fn texts(form: &FormDescription, out: &mut BTreeSet<String>) {
        for value in form
            .groups
            .iter()
            .flat_map(|g| &g.fields)
            .flat_map(|f| &f.values)
        {
            if value.term.kind == "literal" {
                out.insert(value.term.value.clone());
            }
            value.sub_forms().for_each(|form| texts(form, out));
        }
    }
    let (mut old, mut new) = (BTreeSet::new(), BTreeSet::new());
    texts(before, &mut old);
    texts(edited, &mut new);
    new.difference(&old).cloned().collect()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        rng_seed: RngSeed::Fixed(0x1eb1),
        ..Default::default()
    })]

    /// Every text a person typed is either written or listed, once, whichever names were
    /// removed elsewhere, and no annotation is written about a name that is gone.
    #[test]
    fn typed_text_is_written_or_listed(
        names in 1usize..4,
        annotated in any::<u8>(),
        removed in any::<u8>(),
        field_gone in prop::bool::weighted(0.2),
        steps in prop::collection::vec((0usize..4, 0usize..4), 1..8),
    ) {
        let bit = |bits: u8, i: usize| bits >> i & 1 == 1;
        let data = |skip: u8| {
            let mut ttl = String::from("ex:alice ex:age 3 .\n");
            for i in (0..names).filter(|&i| !bit(skip, i)) {
                ttl += &format!("ex:alice ex:name \"name{i}\" .\n");
                if bit(annotated, i) {
                    ttl += &format!("ex:r{i} rdf:reifies <<( ex:alice ex:name \"name{i}\" )>> ; ex:source \"source{i}\" .\n");
                }
            }
            ttl
        };
        let template = form(&graph(ANNOTATED), &graph(NAME)).groups[0].fields[0].values[0]
            .annotations[0]
            .clone();
        let (old, new) = (data(0), data(removed));
        let shapes = if field_gone { "ex:S a sh:NodeShape ; sh:targetNode ex:alice ." } else { NAME };
        let mut texts = BTreeSet::new();
        let result = carry([&old, NAME], [&new, shapes], ChangeSet::default(), |form| {
            let before = form.clone();
            for (at, (i, step)) in steps.iter().enumerate() {
                let values = &mut field(form, "Name").values;
                let i = i % values.len();
                let value = &mut values[i];
                match step {
                    0 => value.term = text(&format!("typed{at}")),
                    1 => {
                        let focus = bnode(&format!("new-{at}"));
                        let said = format!("typed{at}");
                        value.annotations.push(filled(&template, focus, &[("Source", &said)]));
                    }
                    2 => if let Some(annotation) = value.annotations.first_mut() {
                        set(annotation, "Note", &[text(&format!("typed{at}"))]);
                    },
                    _ => { value.annotations.pop(); }
                }
            }
            texts = typed(&before, form);
        });
        prop_assert!(result.refusals.is_empty(), "{:?}", result.refusals);
        let after = match &result.update {
            Some(update) => apply(&graph(&new), update),
            None => graph(&new),
        };
        let written = rows(&after, "SELECT ?o { ?s ?p ?o FILTER(isLiteral(?o)) }");
        for text in texts {
            let listed = result.unavailable.iter().filter(|row| row.value.as_ref() == Some(&text));
            let written = written.contains(&format!("{text:?}")) as usize;
            prop_assert_eq!(written + listed.count(), 1, "{}: {:?}", text, result.unavailable);
        }
        let dangling = "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> SELECT ?r \
             { ?r rdf:reifies <<( ?s ?p ?o )>> FILTER NOT EXISTS { ?s ?p ?o } }";
        prop_assert!(rows(&after, dangling).is_empty());
    }
}
