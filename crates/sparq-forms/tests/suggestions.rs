#![cfg(feature = "review")]
//! Which repairs are offered, and the limits on their number and size.

use sparq_core::Graph;
use sparq_forms::{FormDescription, Suggestion, SuggestionKind};

mod common;
use common::{edit, graph};

/// The suggestions for ex:alice, one list for each result shown at a field.
fn offered(data: &Graph, shapes: &str) -> Vec<Vec<Suggestion>> {
    fn collect(form: &FormDescription, out: &mut Vec<Vec<Suggestion>>) {
        for field in form.groups.iter().flat_map(|group| &group.fields) {
            out.extend(field.validation.iter().map(|hint| hint.suggestions.clone()));
            for part in field.values.iter().flat_map(|value| value.sub_forms()) {
                collect(part, out);
            }
        }
    }
    let mut out = Vec::new();
    collect(&edit(data, &graph(shapes), |_| {}).description, &mut out);
    out
}

/// A generator that runs `update`, in which `ex:` can be used.
fn generator(update: &str, extra: &str) -> String {
    format!(
        r#"dash:suggestionGenerator [ a dash:SPARQLUpdateSuggestionGenerator ; {extra}
             sh:prefixes ex:Decl ; sh:update """{update}""" ]"#
    )
}

const DECLARED: &str =
    r#"ex:Decl sh:declare [ sh:prefix "ex" ; sh:namespace "http://example.org/"^^xsd:anyURI ] ."#;

fn person(properties: &str) -> String {
    format!("{DECLARED} ex:S a sh:NodeShape ; sh:targetNode ex:alice ; {properties} .")
}

#[test]
fn only_values_that_repeat_a_language_are_offered_for_removal() {
    let shapes = person("sh:property [ sh:path ex:p ; sh:uniqueLang true ]");
    let removed = |values: &str| {
        let mut out: Vec<String> = offered(&graph(&format!("ex:alice ex:p {values} .")), &shapes)
            .concat()
            .iter()
            .map(|suggestion| {
                assert_eq!(suggestion.kind, SuggestionKind::RemoveValue);
                assert!(suggestion.changes.added.is_empty());
                suggestion.changes.removed[0].object.value.clone()
            })
            .collect();
        out.sort();
        out
    };
    assert_eq!(
        removed(r#""a"@en , "b"@en , "c"@nl , "d" , "e" , 1"#),
        ["a", "b"]
    );
    assert_eq!(removed(r#""a"@ar--rtl , "b"@ar--rtl , "c"@ar"#), ["a", "b"]);
    assert_eq!(removed(r#""a"@en , "c"@nl , "d" , "e""#), [""; 0]);
}

#[test]
fn each_result_and_each_form_have_a_maximum_of_suggestions() {
    // Ten different ways to make each value longer.
    let ways: Vec<String> = (0..10)
        .map(|i| {
            let update = format!("DELETE {{ $focusNode $predicate $value }} INSERT {{ $focusNode $predicate 'way {i}' }} WHERE {{}}");
            generator(&update, &format!("sh:order {i} ;"))
        })
        .collect();
    let property = |n: usize| {
        format!(
            "sh:property [ sh:path ex:p{n} ; sh:minLength 3 ; {} ]",
            ways.join(" ; ")
        )
    };
    let count = |fields: usize| {
        let properties: Vec<_> = (0..fields).map(property).collect();
        let data: String = (0..fields)
            .map(|n| format!("ex:alice ex:p{n} 'a' . "))
            .collect();
        let offered = offered(&graph(&data), &person(&properties.join(" ; ")));
        assert_eq!(offered.len(), fields, "every result is shown");
        let mut counts: Vec<_> = offered.iter().map(Vec::len).collect();
        counts.sort_unstable();
        counts.reverse(); // the fields are checked in any order
        counts
    };
    // Each field also offers to remove its value. After 64 rules that is all that is left.
    assert_eq!(count(1), [8]);
    assert_eq!(count(10), [8, 8, 8, 8, 8, 8, 5, 1, 1, 1]);
    let many = count(20);
    assert_eq!(many.iter().sum::<usize>(), 64);
    assert_eq!(many[17..], [1, 0, 0]);
}

#[test]
fn a_repair_without_an_effect_or_with_a_very_large_one_is_not_offered() {
    let offers = |update: &str, people: usize| {
        let mut data = String::from("ex:alice ex:p 'a' . ");
        data.extend((0..people).map(|i| format!("ex:n{i} a ex:Other . ")));
        let shapes = format!(
            "sh:property [ sh:path ex:p ; sh:minLength 3 ; sh:minCount 1 ; {} ]",
            generator(update, "")
        );
        offered(&graph(&data), &person(&shapes)).concat().len()
    };
    let all = "INSERT { ?other ex:seen 1 } WHERE { ?other a ex:Other }";
    assert_eq!(offers(all, 0), 0, "nothing changes");
    assert_eq!(
        offers("INSERT { $focusNode $predicate $value } WHERE {}", 0),
        0,
        "it is there already"
    );
    assert_eq!(offers(all, 256), 1);
    assert_eq!(offers(all, 257), 0);
}

#[test]
fn a_repair_does_not_change_a_read_only_field() {
    let update = "INSERT { $focusNode ex:locked 1 } WHERE {}";
    let part = "INSERT { ex:part ex:locked 1 } WHERE {}";
    let offers = |update: &str, locked: bool| {
        let shapes = person(&format!(
            "sh:property [ sh:path ex:p ; sh:minLength 3 ; sh:minCount 1 ; {} ] ,
               [ sh:path ex:locked ; dash:readOnly {locked} ] ,
               [ sh:path ex:part ; sh:node ex:Part ]",
            generator(update, "")
        ));
        let nested = format!(
            "ex:Part a sh:NodeShape ; sh:property [ sh:path ex:locked ; dash:readOnly {locked} ] ."
        );
        let data = graph("ex:alice ex:p 'a' ; ex:part ex:part . ex:part ex:q 1 .");
        offered(&data, &format!("{shapes} {nested}")).concat().len()
    };
    for update in [update, part] {
        assert_eq!(offers(update, false), 1, "{update}");
        assert_eq!(offers(update, true), 0, "{update}");
    }
}

#[test]
fn a_generator_runs_only_if_it_is_one_and_is_active() {
    let offers = |generator: &str| {
        let shapes =
            format!("sh:property [ sh:path ex:p ; sh:minLength 3 ; sh:minCount 1 ; {generator} ]");
        offered(&graph("ex:alice ex:p 'a' ."), &person(&shapes))
            .concat()
            .len()
    };
    let update = "INSERT { $focusNode ex:q 1 } WHERE {}";
    assert_eq!(offers(&generator(update, "")), 1);
    assert_eq!(offers(&generator(update, "sh:deactivated false ;")), 1);
    assert_eq!(offers(&generator(update, "sh:deactivated true ;")), 0);
    let other =
        generator(update, "").replace("a dash:SPARQLUpdateSuggestionGenerator", "a ex:Other");
    assert_eq!(offers(&other), 0);
    // A text of 16 KiB still runs, a longer one does not.
    let long = |length: usize| format!("{update}{}", " ".repeat(length - update.len()));
    assert_eq!(offers(&generator(&long(16 * 1024), "")), 1);
    assert_eq!(offers(&generator(&long(16 * 1024 + 1), "")), 0);
}

/// Without a value to bind, `$value` would match the values of everybody.
#[test]
fn a_generator_that_needs_a_value_does_not_run_without_one() {
    let offers = |update: &str| {
        let shapes = person(&format!(
            "sh:property [ sh:path ex:p ; sh:minCount 1 ; {} ]",
            generator(update, "")
        ));
        offered(&graph("ex:bob ex:p 'b' ."), &shapes).concat().len()
    };
    let update = "INSERT { $focusNode $predicate 'a' } WHERE {}";
    assert_eq!(offers(update), 1);
    let update = "INSERT { $focusNode $predicate $value } WHERE { ?other $predicate $value }";
    assert_eq!(offers(update), 0);
}

/// A rule can use the parameters of its component by name, also those of `sh:pattern`.
#[test]
fn a_generator_gets_the_parameters_of_its_component() {
    let added = |component: &str, property: &str, update: &str| {
        let shapes = format!(
            "{component} {} . {}",
            generator(update, ""),
            person(&format!(
                "sh:property [ sh:path ex:p ; sh:minCount 1 ; {property} ]"
            ))
        );
        let offered = offered(&graph("ex:alice ex:p 'a' ."), &shapes).concat();
        offered
            .into_iter()
            .map(|one| one.changes.added[0].object.value.clone())
            .collect::<Vec<_>>()
    };
    let pattern = |name: &str| {
        let update = format!("INSERT {{ $focusNode ex:q ${name} }} WHERE {{}}");
        added(
            "sh:PatternConstraintComponent",
            "sh:pattern 'B' ; sh:flags 'i'",
            &update,
        )
    };
    assert_eq!(
        (pattern("pattern"), pattern("flags")),
        (vec!["B".into()], vec!["i".into()])
    );

    // The parameters of a component of one's own. One named like a binding, or with a name
    // that no variable can have, doesn't count.
    let own = r#"ex:C a sh:ConstraintComponent ;
            sh:parameter [ sh:path ex:limit ], [ sh:path ex:value ], [ sh:path ex:no-name ] ;
            sh:validator [ a sh:SPARQLAskValidator ; sh:ask "ASK { FILTER(STRLEN(STR($value)) >= $limit) }" ] . ex:C"#;
    let property = "ex:limit 3 ; ex:value 'other' ; ex:no-name 5";
    for (name, expected) in [
        ("limit", "3"),
        ("value", "a"),
        ("path", "http://example.org/p"),
    ] {
        let update = format!("INSERT {{ $focusNode ex:q ${name} }} WHERE {{}}");
        assert_eq!(added(own, property, &update), [expected], "{name}");
    }
}

/// A message names values shortly; the exact terms are in the changes.
#[test]
fn a_built_in_repair_says_what_it_does() {
    let messages = |values: &str, constraint: &str| {
        let shapes = person(&format!("sh:property [ sh:path ex:p ; {constraint} ]"));
        let mut out: Vec<_> = offered(&graph(&format!("ex:alice ex:p {values} .")), &shapes)
            .concat()
            .into_iter()
            .map(|suggestion| suggestion.message)
            .collect();
        out.sort();
        out
    };
    assert_eq!(
        messages("'dra'", "sh:in ( ex:draft 'draft' )"),
        [
            "Remove “dra”",
            "Replace “dra” with draft",
            "Replace “dra” with “draft”"
        ]
    );
    assert_eq!(
        messages("[] , <<( ex:a ex:b ex:c )>>", "sh:maxCount 1"),
        ["Remove the statement", "Remove the unnamed node"]
    );
    let long = "é".repeat(65);
    assert_eq!(
        messages(&format!("'{long}' , 1"), "sh:maxCount 1")[1],
        format!("Remove “{}…", &long[..126])
    );
}
