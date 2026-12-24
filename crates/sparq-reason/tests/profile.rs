#![cfg(feature = "profile")]
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason::profile::{Profiler, Report};
use sparq_reason::{materialize, materialize_profiled, materialize_profiled_with, Profile};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

const PREFIXES: &str = "@prefix : <http://ex/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
";

fn parse(turtle: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(&format!("{PREFIXES}{turtle}"), "turtle").expect("fixture parses")
}

/// Runs both paths, asserts that they agree and that the credits add up.
fn profiled(profile: Profile, turtle: &str) -> Report {
    let (mut plain_dict, mut plain) = parse(turtle);
    let (mut dict, mut triples) = parse(turtle);
    let plain_added = materialize(profile, &mut plain_dict, &mut plain);
    let (added, report) = materialize_profiled(profile, &mut dict, &mut triples);
    assert_eq!(plain_added, added, "{profile:?}\n{turtle}");
    // The sameAs representative (the smallest id) does not depend on the evaluation order, and
    // both runs intern the same terms in the same order, so the ids compare directly.
    let set = |ts: Vec<[Id; 3]>| ts.into_iter().collect::<BTreeSet<_>>();
    assert_eq!(set(plain), set(triples), "{profile:?}\n{turtle}");
    let credited: usize = report.stats().iter().map(|s| s.derived_count).sum();
    assert_eq!(credited, added, "{profile:?}: {report:?}\n{turtle}");
    report
}

/// `rule name -> (fired, derived)` of the rules that fired.
fn counts(report: &Report) -> HashMap<&'static str, (usize, usize)> {
    report
        .stats()
        .iter()
        .filter(|s| s.fired_count > 0)
        .map(|s| (s.rule, (s.fired_count, s.derived_count)))
        .collect()
}

#[test]
fn explosive_rule_is_top_without_changing_closure() {
    let mut chain = String::from(":path a owl:TransitiveProperty . :a :other :b .\n");
    chain.push_str(":other rdfs:domain :Thing .\n");
    for i in 0..11 {
        chain.push_str(&format!(":n{i} :path :n{} .\n", i + 1));
    }
    let report = profiled(Profile::OwlRl, &chain);
    let top = report.top(1);
    assert_eq!(top[0].rule, "prp-trp");
    // 12 nodes have 66 ordered pairs, 11 of them asserted.
    assert_eq!(top[0].derived_count, 55);
    assert_eq!(counts(&report)["rdfs2 / prp-dom"].1, 1);
}

#[test]
fn rdfs_rules_are_charged_separately() {
    let report = profiled(
        Profile::Rdfs,
        ":A rdfs:subClassOf :B . :B rdfs:subClassOf :C .
         :p rdfs:subPropertyOf :q ; rdfs:domain :A ; rdfs:range :D .
         :x :p :y . :x a :A . :z a :B .",
    );
    let counts = counts(&report);
    // x: B, C; z: C.
    assert_eq!(counts["rdfs9 / cax-sco"], (3, 3));
    assert_eq!(counts["rdfs7 / prp-spo1"], (1, 1));
    // The domain types x as A (asserted), B and C (credited to rdfs9): all redundant.
    assert_eq!(counts["rdfs2 / prp-dom"], (3, 0));
    assert_eq!(counts["rdfs3 / prp-rng"], (1, 1));
    // The closure of A <= B <= C has three edges, two of them asserted.
    assert_eq!(counts["rdfs11 / scm-sco"], (3, 1));
}

#[test]
fn class_expression_and_equality_rules_are_named() {
    let report = profiled(
        Profile::OwlRl,
        ":R owl:onProperty :p ; owl:someValuesFrom :C . :x :p :y . :y a :C .
         :key a owl:FunctionalProperty . :s :key :v1 , :v2 . :v1 :q :o .",
    );
    let counts = counts(&report);
    assert_eq!(counts["cls-svf1/2"].1, 1);
    // The equality itself is applied by rewriting; its consequences are the eq-* row.
    assert!(counts["prp-fp"].0 > 0);
    assert_eq!(counts["prp-fp"].1, 0);
    // v1/v2 equality (4 pairs) and `:v2 :q :o`.
    assert_eq!(counts["eq-ref/sym/trans/rep"].1, 5);
}

#[test]
fn progress_reports_every_round() {
    let (mut dict, mut triples) =
        parse(":p a owl:TransitiveProperty . :a :p :b . :b :p :c . :c :p :d .");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let profiler = Profiler::with_progress(move |p| sink.lock().unwrap().push(p));
    let (added, _) = materialize_profiled_with(profiler, Profile::OwlRl, &mut dict, &mut triples);
    let seen = seen.lock().unwrap();
    assert!(seen.len() > 1, "{seen:?}");
    assert!(seen.iter().enumerate().all(|(i, p)| p.round == i + 1));
    assert_eq!(seen.iter().map(|p| p.derived_count).sum::<usize>(), added);
}

/// Random ontologies over a small vocabulary, so that the rules interact.
#[test]
fn random_ontologies_agree_with_the_ordinary_run() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut pick = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let axioms = [
        "{C} rdfs:subClassOf {D} .",
        "{p} rdfs:subPropertyOf {q} .",
        "{p} rdfs:domain {C} .",
        "{p} rdfs:range {C} .",
        "{p} owl:inverseOf {q} .",
        "{p} a owl:SymmetricProperty .",
        "{C} owl:equivalentClass {D} .",
        "{p} owl:equivalentProperty {q} .",
        // From here on the ontology needs the full fixpoint.
        "{p} a owl:TransitiveProperty .",
        "{p} a owl:FunctionalProperty .",
        "{p} a owl:InverseFunctionalProperty .",
        "{x} owl:sameAs {y} .",
        "{C} owl:onProperty {p} ; owl:someValuesFrom {D} .",
        "{C} owl:onProperty {p} ; owl:allValuesFrom {D} .",
        "{C} owl:onProperty {p} ; owl:hasValue {x} .",
        "{C} owl:onProperty {p} ; owl:maxCardinality 1 .",
        "{C} owl:intersectionOf ( {D} {E} ) .",
        "{C} owl:unionOf ( {D} {E} ) .",
        "{C} owl:oneOf ( {x} {y} ) .",
        "{C} owl:hasKey ( {p} ) .",
        "{p} owl:propertyChainAxiom ( {q} {p} ) .",
        // A meta schema: rules derive schema triples.
        "{p} rdfs:subPropertyOf rdfs:subClassOf .",
        "a rdfs:domain {C} .",
    ];
    for case in 0..600 {
        let limit = [4, 8, 21, axioms.len()][case % 4];
        let mut turtle = String::new();
        for _ in 0..1 + pick(6) {
            let mut line = axioms[pick(limit)].to_string();
            for (slot, name, n) in [
                ("{C}", ":C", 4),
                ("{D}", ":C", 4),
                ("{E}", ":C", 4),
                ("{p}", ":p", 4),
                ("{q}", ":p", 4),
                ("{x}", ":x", 6),
                ("{y}", ":x", 6),
            ] {
                line = line.replace(slot, &format!("{name}{}", pick(n)));
            }
            let line = match line.strip_prefix("a ") {
                Some(rest) => format!("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type> {rest}"),
                None => line,
            };
            turtle.push_str(&line);
            turtle.push('\n');
        }
        for _ in 0..pick(12) {
            turtle.push_str(&match pick(3) {
                0 => format!(":x{} a :C{} .\n", pick(6), pick(4)),
                _ => format!(":x{} :p{} :x{} .\n", pick(6), pick(4), pick(6)),
            });
        }
        profiled(Profile::Rdfs, &turtle);
        profiled(Profile::OwlRl, &turtle);
    }
}
