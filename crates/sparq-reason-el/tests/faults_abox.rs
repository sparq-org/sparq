#![cfg(feature = "abox")]

use sparq_core::Graph;
use sparq_reason_el::{realize, Realization};

fn check(body: &str) -> Realization {
    let ttl = format!(
        "@prefix : <http://ex/> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         {body}"
    );
    let (dict, triples) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    realize(&dict, &triples)
}

#[test]
fn no_individual_can_differ_from_itself() {
    let result = check(":a a :C ; owl:differentFrom :a .");
    assert!(result.is_inconsistent());
    assert!(result.type_assertions().is_empty());
    assert!(result.different_from().is_empty());
}

#[test]
fn untyped_restrictions_are_structural_objects() {
    let result = check(":a :p [ owl:onProperty :q ; owl:someValuesFrom :C ] .");
    assert_eq!(result.report().skipped_assertions, 1);
}

#[test]
fn negative_assertion_checks_entailed_target() {
    for (relation, clash) in [("owl:equivalentClass", true), ("rdfs:subClassOf", false)] {
        let result = check(&format!(
            ":a a [ owl:onProperty :p ; owl:someValuesFrom :B ] .
             [ owl:oneOf (:b) ] {relation} :B .
             [] a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ;
                owl:assertionProperty :p ; owl:targetIndividual :b ."
        ));
        assert_eq!(result.is_inconsistent(), clash);
        assert_eq!(result.report().skipped_assertions, 0);
    }
}

#[test]
fn object_keys_compare_entailed_values() {
    for (relation, pairs) in [("owl:equivalentClass", 2), ("rdfs:subClassOf", 0)] {
        let result = check(&format!(
            ":C owl:hasKey (:p) .
             :a a :C, [ owl:onProperty :p ; owl:someValuesFrom :B ] .
             [ owl:oneOf (:b) ] {relation} :B .
             :x a :C ; :p :b ."
        ));
        assert_eq!(result.same_as().len(), pairs);
    }
}

#[test]
fn ambiguous_negative_assertions_do_not_cause_clashes() {
    for fields in [
        "owl:targetIndividual :b ; owl:targetValue 1",
        "owl:targetIndividual :c, :b",
        "owl:targetIndividual :b ; owl:sourceIndividual :x",
        "owl:targetIndividual :b ; owl:assertionProperty :q",
    ] {
        let result = check(&format!(
            ":a :p :b . [] a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ;
             owl:assertionProperty :p ; {fields} ."
        ));
        assert!(!result.is_inconsistent(), "{fields}");
        assert_eq!(result.report().skipped_assertions, 1, "{fields}");
    }
}

#[cfg(feature = "rbox")]
#[test]
fn no_asserted_role_can_imply_the_bottom_property() {
    let result = check(":r rdfs:subPropertyOf owl:bottomObjectProperty . :a :r :b .");
    assert!(result.is_inconsistent());
}

#[test]
fn object_keys_require_named_members_and_values() {
    for assertions in [
        ":a a :C ; :p _:v . :b a :C ; :p _:v .",
        "_:a a :C ; :p :v . :b a :C ; :p :v .",
    ] {
        let result = check(&format!(":C owl:hasKey (:p) . {assertions}"));
        assert!(!result.is_inconsistent());
        assert!(result.same_as().is_empty(), "{assertions}");
    }
}

#[test]
fn materialized_key_equality_counts_only_new_directions() {
    use sparq_reason_el::realize_graph;

    let (mut dict, mut triples) = Graph::parse_to_triples(
        "@prefix : <http://ex/> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         :C owl:hasKey (:p) .
         :a a :C ; :p :v ; owl:sameAs :b .
         :b a :C ; :p :v .",
        "turtle",
    )
    .unwrap();
    let a = dict.intern_iri("http://ex/a");
    let b = dict.intern_iri("http://ex/b");
    let same = dict.intern_iri("http://www.w3.org/2002/07/owl#sameAs");
    assert_eq!(realize_graph(&mut dict, &mut triples).emitted_same_as, 1);
    assert!(triples.contains(&[b, same, a]));
    assert_eq!(realize_graph(&mut dict, &mut triples).emitted_same_as, 0);
}

#[test]
fn self_assertions_use_the_declared_property() {
    let (mut dict, triples) = Graph::parse_to_triples(
        "@prefix : <http://ex/> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         :a :other :b ; a [ owl:onProperty :knows ; owl:hasSelf true ] .",
        "turtle",
    )
    .unwrap();
    let a = dict.intern_iri("http://ex/a");
    let knows = dict.intern_iri("http://ex/knows");
    assert_eq!(realize(&dict, &triples).self_assertions(), &[(a, knows)]);
}

#[test]
fn declarations_and_structural_subjects_do_not_add_types() {
    let result = check(
        ":C a owl:Class . :p a owl:ObjectProperty .
         [ owl:onProperty :p ; owl:someValuesFrom :C ] a owl:NamedIndividual, :C .
         owl:Thing a owl:Class .",
    );
    assert!(result.type_assertions().is_empty());
    let declared = check(":a a owl:NamedIndividual . owl:Thing a owl:Class .");
    assert_eq!(declared.type_assertions().len(), 1);
    assert_eq!(result.report().skipped_assertions, 0);
}

#[test]
fn structural_objects_and_unsupported_assertions_are_counted() {
    for value in [
        "[ owl:oneOf (:a) ]",
        "[ owl:intersectionOf (:C :D) ]",
        "[ owl:unionOf (:C :D) ]",
        "[ owl:hasSelf false ]",
        "(:x :y)",
        "\"text\"",
    ] {
        let result = check(&format!(":a :q {value} ; a [ owl:complementOf :C ] ."));
        assert_eq!(result.report().skipped_assertions, 2, "{value}");
    }
}

#[test]
fn a_negative_data_target_must_be_a_literal() {
    let result = check(
        "[] a owl:NegativePropertyAssertion ; owl:sourceIndividual :a ;
         owl:assertionProperty :p ; owl:targetValue :b .",
    );
    assert_eq!(result.report().skipped_assertions, 1);
}

#[cfg(feature = "cdomain")]
#[test]
fn administrative_literals_do_not_add_numeric_concepts() {
    let empty = check("").report();
    for metadata in [
        ":a owl:versionInfo 5 .",
        "[] owl:onProperty :p ; owl:someValuesFrom :C ; :q 5 .",
    ] {
        assert_eq!(check(metadata).report(), empty, "{metadata}");
    }
}

#[test]
fn invalid_key_lists_and_complex_key_classes_are_skipped() {
    for key in [
        ":C owl:hasKey () .",
        ":C owl:hasKey (:p _:anon) .",
        ":C owl:hasKey (5) .",
        "[ owl:intersectionOf (:C :D) ] owl:hasKey (:p) .",
    ] {
        let result = check(key);
        assert_eq!(result.report().skipped_assertions, 1, "{key}");
    }
}

#[test]
fn key_members_need_no_explicit_type_if_the_key_is_on_thing() {
    let result = check("owl:Thing owl:hasKey (:p) . :a :p \"hello\" . :b :p \"hello\" .");
    assert_eq!(result.same_as().len(), 2);
    assert_eq!(result.report().skipped_assertions, 2);
}

#[test]
fn incomplete_negative_assertions_are_each_counted_once() {
    for fields in [
        "owl:sourceIndividual :a",
        "owl:sourceIndividual :a ; owl:assertionProperty :p",
        "owl:sourceIndividual :a ; owl:assertionProperty :p ; owl:targetIndividual 1",
        "owl:sourceIndividual 1 ; owl:assertionProperty :p ; owl:targetIndividual :b",
        "owl:sourceIndividual 1 ; owl:assertionProperty :p ; owl:targetValue 1",
        "owl:sourceIndividual :a ; owl:assertionProperty owl:unionOf ; owl:targetIndividual :b",
    ] {
        let result = check(&format!("[] a owl:NegativePropertyAssertion ; {fields} ."));
        assert_eq!(result.report().skipped_assertions, 1, "{fields}");
        assert!(!result.is_inconsistent());
    }
}

#[test]
fn declaring_a_key_alone_does_not_create_instances() {
    let result = check(":C owl:hasKey (:p) . owl:Thing a owl:Class .");
    assert!(result.type_assertions().is_empty());
}

#[test]
fn only_links_back_to_the_same_individual_imply_self_membership() {
    let (mut dict, triples) = Graph::parse_to_triples(
        "@prefix : <http://ex/> .
         @prefix owl: <http://www.w3.org/2002/07/owl#> .
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         [ owl:onProperty :p ; owl:hasSelf true ] rdfs:subClassOf :C .
         :a :p :a . :b :p :a .",
        "turtle",
    )
    .unwrap();
    let a = dict.intern_iri("http://ex/a");
    let c = dict.intern_iri("http://ex/C");
    assert_eq!(realize(&dict, &triples).type_assertions(), &[(a, c)]);
}
