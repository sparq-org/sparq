#![cfg(feature = "incremental")]

use sparq_core::Graph;
use sparq_reason_el::{EditDisposition, IncrementalClassifier};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
"#;

#[test]
fn adding_and_retracting_axioms_updates_the_existing_subject() {
    for axiom in [
        ":B rdfs:subClassOf :C .",
        ":B owl:equivalentClass :C .",
        "[ owl:intersectionOf (:A :B) ] rdfs:subClassOf :C .",
        "[ owl:oneOf (:i) ] rdfs:subClassOf :C . :B rdfs:subClassOf [ owl:oneOf (:i) ] .",
        ":B rdfs:subClassOf [ owl:onProperty :p ; owl:hasValue :i ] .
         [ owl:onProperty :p ; owl:someValuesFrom [ owl:oneOf (:i) ] ] rdfs:subClassOf :C .",
    ] {
        let ttl = format!("{PRE} :A rdfs:subClassOf :B . {axiom}");
        let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
        let a = dict.intern_iri("http://ex/A");
        let c = dict.intern_iri("http://ex/C");
        let mut inc = IncrementalClassifier::new(&dict, &all[..1]);
        for (added, removed) in [(&all[1..], &[][..]), (&[][..], &all[1..])] {
            let edit = inc.apply_edits(&dict, added, removed);
            assert_eq!(edit.disposition, EditDisposition::Incremental, "{axiom}");
            assert_eq!(edit.report.skipped_axioms, 0, "{axiom}");
            assert_eq!(
                inc.hierarchy().is_subclass_of(a, c),
                removed.is_empty(),
                "{axiom}"
            );
        }
    }
}

#[cfg(feature = "cdomain")]
#[test]
fn concrete_domain_edits_rebuild_even_for_a_single_marker() {
    for fragment in [
        ":R owl:onDatatype :d .",
        ":R owl:withRestrictions rdf:nil .",
        ":R owl:hasValue 42 .",
        ":R rdf:first 42 .",
    ] {
        let (dict, triples) =
            Graph::parse_to_triples(&format!("{PRE} {fragment}"), "turtle").unwrap();
        let mut inc = IncrementalClassifier::new(&dict, &[]);
        for (added, removed) in [(&triples[..], &[][..]), (&[][..], &triples[..])] {
            assert_eq!(
                inc.apply_edits(&dict, added, removed).disposition,
                EditDisposition::Full(sparq_reason_el::FullReason::ConcreteDomain),
                "{fragment}"
            );
        }
    }
}

#[cfg(feature = "rbox")]
#[test]
fn changing_either_chain_of_one_property_rebuilds_roles() {
    let ttl = format!("{PRE} :t owl:propertyChainAxiom (:p :q), (:r :s) .");
    let (mut dict, triples) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let first = dict.intern_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#first");
    let mut inc = IncrementalClassifier::new(&dict, &triples);
    for &t in triples.iter().filter(|t| t[1] == first) {
        let edit = inc.apply_edits(&dict, &[], &[t]);
        assert_eq!(
            edit.disposition,
            EditDisposition::Full(sparq_reason_el::FullReason::RoleAxiom)
        );
        assert_eq!(edit.report.skipped_axioms, 1);
        assert_eq!(inc.apply_edits(&dict, &[t], &[]).report.skipped_axioms, 0);
    }
}

#[test]
fn reusing_an_orphaned_term_does_not_force_compaction() {
    let ttl = format!(
        "{PRE} :Old rdfs:subClassOf :Gone .
         :New rdfs:subClassOf :Gone .
         :Gone owl:onProperty :p ; owl:someValuesFrom :Filler ."
    );
    let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let mut inc = IncrementalClassifier::new(&dict, &all[..1]);
    // Replace the original pair with enough new classes to reach the compaction boundary.
    let batch: Vec<_> = (0..514)
        .map(|i| {
            [
                dict.intern_iri(&format!("http://ex/A{i}")),
                all[0][1],
                dict.intern_iri(&format!("http://ex/B{i}")),
            ]
        })
        .collect();
    let replaced = inc.apply_edits(&dict, &batch, &all[..1]);
    assert_eq!(replaced.disposition, EditDisposition::Incremental);

    // :Gone is fresh again. Its new definition can be folded in without a rebuild.
    let added = inc.apply_edits(&dict, &all[1..], &[]);
    assert_eq!(added.disposition, EditDisposition::Incremental);
    let removed = inc.apply_edits(&dict, &[], &all[1..]);
    assert_eq!(
        removed.disposition,
        EditDisposition::Full(sparq_reason_el::FullReason::Compaction)
    );
    assert_eq!(inc.triples(), batch);
}

#[test]
fn binary_conjunction_contributes_one_rule() {
    let ttl = format!("{PRE} [ owl:intersectionOf (:A :B) ] rdfs:subClassOf :C .");
    let (dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let mut inc = IncrementalClassifier::new(&dict, &[]);
    assert_eq!(inc.apply_edits(&dict, &all, &[]).added_axioms, 1);
    assert_eq!(inc.apply_edits(&dict, &[], &all).removed_axioms, 1);
}

#[test]
fn a_global_clash_does_not_count_removed_names() {
    let ttl = format!("{PRE} :A rdfs:subClassOf :B . owl:Thing rdfs:subClassOf owl:Nothing .");
    let (dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let mut inc = IncrementalClassifier::new(&dict, &all);
    assert_eq!(inc.hierarchy().unsatisfiable_classes().len(), 2);
    let edit = inc.apply_edits(&dict, &[], &all[..1]);
    assert!(edit.report.thing_unsatisfiable);
    assert_eq!(edit.report.unsatisfiable_classes, 0);
    assert!(inc.hierarchy().unsatisfiable_classes().is_empty());
}

#[test]
fn retracting_a_conjunction_only_resets_subjects_meeting_both_conditions() {
    let ttl = format!(
        "{PRE} :X rdfs:subClassOf :A, :B . :Y rdfs:subClassOf :A .
         :Z rdfs:subClassOf [ owl:oneOf (:z) ] .
         [ owl:intersectionOf (:A :B) ] rdfs:subClassOf :D ."
    );
    let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let x = dict.intern_iri("http://ex/X");
    let d = dict.intern_iri("http://ex/D");
    let mut inc = IncrementalClassifier::new(&dict, &all);
    let rule = all.iter().find(|t| t[2] == d).unwrap();
    assert!(inc.hierarchy().is_subclass_of(x, d));
    let edit = inc.apply_edits(&dict, &[], &[*rule]);
    assert_eq!(edit.reset_concepts, 1);
    assert!(!inc.hierarchy().is_subclass_of(x, d));
    let edit = inc.apply_edits(&dict, &[*rule], &[]);
    assert!(edit.reseeded_memberships > 0);
    assert!(inc.hierarchy().is_subclass_of(x, d));
}

#[test]
fn losing_nominal_reachability_retracts_only_related_merges() {
    let counts = ["", "[ owl:oneOf (:unused) ] rdfs:subClassOf :Unrelated ."].map(|extra| {
        let ttl = format!(
            "{PRE} :X rdfs:subClassOf [ owl:oneOf (:a) ] .
             :Y rdfs:subClassOf [ owl:oneOf (:a) ], :D .
             :Root owl:oneOf (:b) .
             :Root rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :Y ] .
             {extra}"
        );
        let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
        let x = dict.intern_iri("http://ex/X");
        let d = dict.intern_iri("http://ex/D");
        let root = dict.intern_iri("http://ex/Root");
        let sub = dict.intern_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
        let link = all.iter().find(|t| t[0] == root && t[1] == sub).unwrap();
        let mut inc = IncrementalClassifier::new(&dict, &all);
        assert!(inc.hierarchy().is_subclass_of(x, d));
        let edit = inc.apply_edits(&dict, &[], &[*link]);
        assert!(!inc.hierarchy().is_subclass_of(x, d));
        edit.reset_concepts
    });
    assert_eq!(counts[0], counts[1]);
}

#[cfg(feature = "rbox")]
#[test]
fn only_role_changes_rebuild_the_role_hierarchy() {
    for axiom in [
        ":p rdfs:subPropertyOf :q .",
        ":p owl:propertyChainAxiom (:q :r) .",
        ":p a owl:TransitiveProperty .",
    ] {
        let (dict, all) = Graph::parse_to_triples(&format!("{PRE} {axiom}"), "turtle").unwrap();
        let mut inc = IncrementalClassifier::new(&dict, &[]);
        for (add, remove) in [(&all[..], &[][..]), (&[][..], &all[..])] {
            let report = inc.apply_edits(&dict, add, remove);
            assert_eq!(
                report.disposition,
                EditDisposition::Full(sparq_reason_el::FullReason::RoleAxiom),
                "{axiom}"
            );
        }
    }
    let ttl = format!("{PRE} :A a owl:Class . :t owl:propertyChainAxiom _:incomplete .");
    let (dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let mut inc = IncrementalClassifier::new(&dict, &all);
    let edit = inc.apply_edits(&dict, &[], &all[..1]);
    assert_eq!(edit.disposition, EditDisposition::Incremental);
    assert_eq!(edit.report.skipped_axioms, 1);
}

#[test]
fn new_expressions_can_be_added_to_a_large_growing_graph() {
    let ttl = format!(
        "{PRE}
        :A owl:disjointWith :B .
        :C owl:equivalentClass [ a owl:Restriction ; owl:onProperty :p ; owl:hasSelf true ] .
        :D rdfs:subClassOf [ owl:onProperty :p ; owl:hasValue :e ] .
        :E rdfs:subClassOf [ owl:intersectionOf (:A :B) ] .
        :F rdfs:subClassOf [ owl:oneOf (:f) ] .
        :G rdfs:subClassOf [ owl:complementOf :H ] ."
    );
    let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let sub = dict.intern_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    let a = dict.intern_iri("http://ex/A");
    let batch: Vec<_> = (0..1100)
        .map(|i| [dict.intern_iri(&format!("http://ex/X{i}")), sub, a])
        .collect();
    let mut inc = IncrementalClassifier::new(&dict, &[]);
    inc.apply_edits(&dict, &batch, &[]);
    let edit = inc.apply_edits(&dict, &all, &[]);
    assert_eq!(edit.disposition, EditDisposition::Incremental);
    assert_eq!(edit.report.skipped_axioms, 1);
    assert_eq!(edit.report.unsatisfiable_classes, 1);
}

#[test]
fn a_retraction_reaches_the_predecessor_of_the_changed_filler() {
    let ttl = format!(
        "{PRE} :B rdfs:subClassOf :C .
         :A rdfs:subClassOf [ owl:onProperty :p ; owl:someValuesFrom :B ] .
         [ owl:onProperty :p ; owl:someValuesFrom :C ] rdfs:subClassOf :D ."
    );
    let (mut dict, all) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
    let a = dict.intern_iri("http://ex/A");
    let d = dict.intern_iri("http://ex/D");
    let mut inc = IncrementalClassifier::new(&dict, &all);
    assert!(inc.hierarchy().is_subclass_of(a, d));
    let edit = inc.apply_edits(&dict, &[], &all[..1]);
    assert_eq!(edit.disposition, EditDisposition::Incremental);
    assert!(!inc.hierarchy().is_subclass_of(a, d));
}
