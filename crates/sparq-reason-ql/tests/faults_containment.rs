#![cfg(feature = "experimental")]

use spargebra::SparqlParser;
use sparq_reason_ql::rewrite_production;

#[test]
fn containment_bounds_the_body_and_projection_separately() {
    for (n, expected) in [(128, 1), (129, 2)] {
        let classes = (0..n)
            .map(|i| format!("?x a <urn:C{i}> . "))
            .collect::<String>();
        let pairs = (0..n)
            .step_by(2)
            .map(|i| {
                let j = (i + 1).min(n - 1);
                format!("?x{i} <urn:p{i}> ?x{j} . ")
            })
            .collect::<String>();
        for body in [classes, pairs] {
            let q = SparqlParser::new()
                .parse_query(&format!(
                    "SELECT * {{ {{ {body} }} UNION {{ {body} <urn:a> a <urn:Z> }} }}"
                ))
                .unwrap();
            assert_eq!(
                rewrite_production(&q, &[]).unwrap().report.disjuncts,
                expected,
                "{n}: {body}"
            );
        }
    }
}

#[test]
fn a_large_union_keeps_a_redundant_branch_when_the_search_runs_out_of_work() {
    let q = SparqlParser::new()
        .parse_query("SELECT ?x { { ?x a <urn:Z> } UNION { ?x a <urn:A>, <urn:B> } }")
        .unwrap();
    let schema: Vec<_> = std::iter::once("A".to_owned())
        .chain((0..350).map(|i| format!("C{i}")))
        .map(|name| {
            format!("<urn:{name}> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <urn:Z> .")
                .parse()
                .unwrap()
        })
        .collect();
    let small = rewrite_production(&q, &schema[..1]).unwrap().report;
    assert_eq!(small.disjuncts, 2);
    let large = rewrite_production(&q, &schema).unwrap().report;
    assert_eq!(large.disjuncts, 353);
}

#[test]
fn reordering_language_tagged_literals_does_not_spend_another_disjunct() {
    let q = SparqlParser::new()
        .parse_query(
            "SELECT ?x {
                { ?x <urn:p> 'chat'@en, 'chat'@fr }
                UNION { ?x <urn:p> 'chat'@fr, 'chat'@en }
            }",
        )
        .unwrap();
    let report = rewrite_production(&q, &[]).unwrap().report;
    assert_eq!(report.disjuncts_before_minimisation, 1);
}

#[test]
fn one_class_member_can_satisfy_both_class_atoms() {
    let q = SparqlParser::new()
        .parse_query("SELECT ?x { ?x a <urn:C> . ?other a <urn:C> }")
        .unwrap();
    let report = rewrite_production(&q, &[]).unwrap().report;
    assert_eq!(report.disjuncts_before_minimisation, 2);
    assert_eq!(report.disjuncts, 1);
}

#[test]
fn reducing_a_duplicate_keeps_independent_existentials() {
    let q = SparqlParser::new()
        .parse_query(
            "SELECT ?x {
                { ?x <urn:u> ?a, ?b ; <urn:v> ?c }
                UNION { ?x <urn:u> [] ; <urn:v> [] }
            }",
        )
        .unwrap();
    // The reduction is already present in the second branch.
    let report = rewrite_production(&q, &[]).unwrap().report;
    assert_eq!(report.disjuncts_before_minimisation, 2);
}
