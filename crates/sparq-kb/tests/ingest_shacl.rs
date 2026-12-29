//! SHACL conformance gate over the **ingested** PKG graph (sq-2m6zm.2).
//!
//! sq-2m6zm.2 (epic sq-2m6zm). 🤖 SPARQ agent — PKG ingestion PoC. The
//! ingested graph (`ingest/pkg-instances.ttl`: the mechanical bd→Task projection +
//! the skills-front-matter Sources/Techniques + the hand-authored AGENTS.md Findings)
//! is run through sparq's own SHACL engine against the §2.4/§4.4 write-time
//! guardrails. The gate: **0 violations** (the guardrail working — extraction was
//! fixed until it conformed; the bd backlog's 55 stale closed→open edges are
//! guardrail-excluded by the ingest script, not silently dropped).
//!
//! Run: `cargo test -p sparq-kb --features validate --test ingest_shacl -- --nocapture`
#![cfg(feature = "validate")]

use std::collections::BTreeSet;

use sparq_kb::validate::{parse_turtle, validate_instances};
use sparq_kb::vocab::{
    BLOCKED_BY, CONFIDENCE, CONFIDENCE_MEASUREMENT, DEPENDS_ON, FINDING,
    SOURCE_RELIABILITY_MEASUREMENT,
};
use sparq_kb::{PKG_FINDINGS, PKG_INSTANCES, PKG_TRUST_GRAPH_FINDINGS};

#[test]
fn ingested_graph_conforms_zero_violations() {
    let report = validate_instances(&[PKG_INSTANCES]).expect("ingested graph loads + validates");
    assert!(
        report.conforms && report.results.is_empty(),
        "the ingested PKG graph MUST conform with 0 SHACL violations, but got {} result(s):\n{}",
        report.results.len(),
        report.to_text()
    );
    eprintln!(
        "=== sparq-shacl PKG ingest conformance: {} violations (conforms={}) ===",
        report.results.len(),
        report.conforms
    );
}

/// Two tasks and one edge between them, as SHACL sees them: no inference.
fn conforms_with(edge: &str) -> bool {
    let doc = format!(
        r#"
@prefix pkg: <https://sparq.dev/ns/pkg#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix kb: <https://sparq.dev/ns/pkg/kb#> .

kb:closed a pkg:Task ; dcterms:title "A closed task" ;
  pkg:status pkg:Closed ; pkg:priority 1 .
kb:open a pkg:Task ; dcterms:title "An open task" ;
  pkg:status pkg:Open ; pkg:priority 1 .
{edge}
"#
    );
    validate_instances(&[&doc]).expect("validation runs").conforms
}

/// The guardrail is not toothless: a stale edge (an open task that waits on a closed one, the
/// bug the ingest script EXCLUDES) is CAUGHT in either form, each without the other. This
/// proves the 0-violation conformance above is the guardrail working, not the guardrail
/// being absent.
#[test]
fn stale_edge_is_caught_by_the_guardrail() {
    assert!(conforms_with(""), "the two tasks alone must conform");
    assert!(
        !conforms_with("kb:open pkg:dependsOn kb:closed ."),
        "the stale edge must be caught when only pkg:dependsOn is written"
    );
    assert!(
        !conforms_with("kb:closed pkg:blockedBy kb:open ."),
        "the stale edge must be caught when only pkg:blockedBy, its inverse, is written"
    );
}

/// A closed task that depends on an open one does not block it, so it is not a stale edge.
/// The backlog has one (sq-8thu on sq-4r4b), and the ingest writes both of its directions.
#[test]
fn closed_task_that_depends_on_an_open_one_is_not_stale() {
    assert!(conforms_with(
        "kb:closed pkg:dependsOn kb:open . kb:open pkg:blockedBy kb:closed ."
    ));
}

/// The ingest writes both directions of every dependency (issue #3257).
#[test]
fn every_dependency_is_written_in_both_directions() {
    let triples = parse_turtle(PKG_INSTANCES, "https://sparq.dev/ns/pkg/example#").unwrap();
    let edges = |predicate: &str| -> BTreeSet<(String, String)> {
        triples
            .iter()
            .filter(|t| t.predicate.as_str() == predicate)
            .map(|t| (t.subject.to_string(), t.object.to_string()))
            .collect()
    };
    let forward = edges(DEPENDS_ON);
    let inverse: BTreeSet<_> = edges(BLOCKED_BY).into_iter().map(|(b, a)| (a, b)).collect();
    assert!(!forward.is_empty(), "the backlog has dependencies");
    assert_eq!(forward, inverse, "b pkg:blockedBy a for each a pkg:dependsOn b, and no more");
}

/// Every `pkg:confidence` of the committed tiers has its `dqv:QualityMeasurement`, with the
/// metric of its subject's class (issue #3232). The shapes check that the values agree.
#[test]
fn every_confidence_has_a_quality_measurement() {
    const DQV: &str = "http://www.w3.org/ns/dqv#";
    for doc in [PKG_INSTANCES, PKG_FINDINGS, PKG_TRUST_GRAPH_FINDINGS] {
        let triples: BTreeSet<(String, String, String)> =
            parse_turtle(doc, "https://sparq.dev/ns/pkg/example#")
                .unwrap()
                .into_iter()
                .map(|t| (t.subject.to_string(), t.predicate.into_string(), t.object.to_string()))
                .collect();
        let has = |s: &str, p: &str, o: &str| {
            triples.contains(&(s.to_string(), p.to_string(), o.to_string()))
        };
        let mut confidences = 0;
        for (subject, _, value) in triples.iter().filter(|t| t.1 == CONFIDENCE) {
            confidences += 1;
            let class = format!("<{FINDING}>");
            let is_finding =
                has(subject, "http://www.w3.org/1999/02/22-rdf-syntax-ns#type", &class);
            let metric = if is_finding { CONFIDENCE_MEASUREMENT } else { SOURCE_RELIABILITY_MEASUREMENT };
            let found = triples.iter().any(|(s, p, m)| {
                s == subject
                    && *p == format!("{DQV}hasQualityMeasurement")
                    && has(m, &format!("{DQV}computedOn"), subject)
                    && has(m, &format!("{DQV}isMeasurementOf"), &format!("<{metric}>"))
                    && has(m, &format!("{DQV}value"), value)
            });
            assert!(found, "{subject} has a confidence but no matching measurement");
        }
        assert!(confidences > 0, "the tier has confidences");
        let measurements = triples.iter().filter(|t| t.1 == format!("{DQV}computedOn")).count();
        assert_eq!(measurements, confidences, "one measurement for each confidence");
    }
}

/// A measurement that contradicts the shorthand is a violation.
#[test]
fn a_measurement_that_disagrees_is_caught() {
    let doc = |value: &str| {
        format!(
            r#"
@prefix pkg: <https://sparq.dev/ns/pkg#> .
@prefix dqv: <http://www.w3.org/ns/dqv#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix kb: <https://sparq.dev/ns/pkg/kb#> .
kb:s a pkg:Source ; dcterms:title "A source" ; pkg:exploredStatus pkg:Explored ;
  pkg:confidence 0.9 ; dqv:hasQualityMeasurement kb:m .
kb:m a dqv:QualityMeasurement ; dqv:computedOn kb:s ;
  dqv:isMeasurementOf pkg:SourceReliabilityMeasurement ; dqv:value {value} .
"#
        )
    };
    assert!(validate_instances(&[&doc("0.9")]).unwrap().conforms);
    assert!(!validate_instances(&[&doc("0.8")]).unwrap().conforms);
}
