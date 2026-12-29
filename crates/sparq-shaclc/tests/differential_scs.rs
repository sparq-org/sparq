//! sq-tonhr.6 differential — the generated parser, which the products use, vs
//! `sparq-shacl`'s deprecated hand-rolled standard-SCS parser (`scs` feature) on
//! every fixture BOTH accept: identical triple sets up to bnode relabelling.
//!
//! Scope is the standard `valid/` corpus — the hand-rolled parser covers the
//! W3C CG surface only (no rdf12 layer, no extensions), so those fixtures
//! are exactly the shared language. A fixture the hand-rolled parser
//! REJECTS is skipped loudly (reported in the assertion message if the
//! count drifts), never silently.

// The hand-rolled parser is deprecated. This comparison is what it is kept for.
#![allow(deprecated)]

mod common;
#[path = "common/random.rs"]
mod random;

use common::{descriptions, dump, fixture_names, is_isomorphic, read_fixture};
use random::RandomDocument;
use sparq_shaclc::{parse_strict, Profile, DEFAULT_BASE};
use std::collections::HashSet;

/// Root-caused RESULT divergences in the hand-rolled parser, each with a
/// tracking bead. An entry here asserts the divergence STILL EXISTS, so
/// fixing sparq-shacl turns this test red until the entry is deleted —
/// the list can only shrink, never rot.
const KNOWN_DIVERGENCES: &[(&str, &str)] = &[];

#[test]
fn generated_parser_matches_the_hand_rolled_scs_parser_on_the_shared_corpus() {
    let names = fixture_names("valid");
    let mut compared = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    for name in &names {
        let doc = read_fixture("valid", name, "shaclc");
        let generated = parse_strict(&doc, DEFAULT_BASE)
            .unwrap_or_else(|e| panic!("valid/{name}: generated parser rejected: {e}"))
            .0;
        // The hand-rolled parser's coverage is a subset; divergence on
        // ACCEPTANCE is allowed (tracked below), divergence on RESULT is not.
        let hand_rolled = match sparq_shacl::scs::parse(&doc, DEFAULT_BASE) {
            Ok(triples) => triples,
            Err(e) => {
                skipped.push(format!("{name} ({e})"));
                continue;
            }
        };
        if let Some((_, why)) = KNOWN_DIVERGENCES.iter().find(|(n, _)| n == name) {
            assert!(
                !is_isomorphic(&generated, &hand_rolled),
                "valid/{name}: recorded divergence no longer reproduces — the sparq-shacl bug \
                 was fixed; DELETE this KNOWN_DIVERGENCES entry ({why})"
            );
            continue;
        }
        assert!(
            is_isomorphic(&generated, &hand_rolled),
            "valid/{name}: generated vs hand-rolled scs triple sets differ\n--- generated ---\n{}\n--- hand-rolled ---\n{}",
            dump(&generated),
            dump(&hand_rolled)
        );
        compared += 1;
    }
    // Ratchet: the shared corpus must stay non-trivial. If the hand-rolled
    // parser starts rejecting more fixtures, this fails loudly with the list
    // instead of the differential silently shrinking.
    assert!(
        compared >= 40,
        "differential shrank: only {compared}/{} fixtures compared; hand-rolled rejected: {skipped:?}",
        names.len()
    );
}

/// Both parsers resolve every reference to the same IRI, for any absolute base.
#[test]
fn both_parsers_resolve_iris_alike() {
    const BASES: &[&str] = &[
        "http://h",
        "http://h?q",
        "http://h/a/b",
        "http://h/a/b/../c?q#f",
        "urn:x-base:default",
        "u:a/b/c",
        "u:",
    ];
    const PIECES: &[&str] = &["", ".", "..", "a", "..a", ":", "/", "//", "?", "#", "u:"];
    let mut compared = 0usize;
    for base in BASES {
        for a in PIECES {
            for b in PIECES {
                for c in PIECES {
                    for d in PIECES {
                        let doc = format!("IMPORTS <{a}{b}{c}{d}>");
                        let generated = parse_strict(&doc, base).unwrap().0;
                        let hand_rolled = sparq_shacl::scs::parse(&doc, base).unwrap();
                        assert!(
                            is_isomorphic(&generated, &hand_rolled),
                            "base <{base}>, {doc}\n--- generated ---\n{}\n--- hand-rolled ---\n{}",
                            dump(&generated),
                            dump(&hand_rolled)
                        );
                        compared += 1;
                    }
                }
            }
        }
    }
    assert_eq!(compared, BASES.len() * PIECES.len().pow(4));
}

/// Random strict documents: where both parsers accept one, the graphs are the same.
#[test]
fn both_parsers_agree_on_random_documents() {
    let mut compared = 0usize;
    for seed in 1..=2000u64 {
        let doc = RandomDocument::new(seed).document(Profile::Strict);
        let generated = parse_strict(&doc, DEFAULT_BASE)
            .unwrap_or_else(|e| panic!("seed {seed}: generated parser rejected: {e}\n{doc}"))
            .0;
        // The hand-rolled parser has no RDF 1.2 layer, which some documents use.
        let Ok(hand_rolled) = sparq_shacl::scs::parse(&doc, DEFAULT_BASE) else {
            continue;
        };
        let generated: HashSet<_> = generated.into_iter().collect();
        let hand_rolled: HashSet<_> = hand_rolled.into_iter().collect();
        assert_eq!(generated.len(), hand_rolled.len(), "seed {seed}\n{doc}");
        assert_eq!(
            descriptions(&Vec::from_iter(generated)),
            descriptions(&Vec::from_iter(hand_rolled)),
            "seed {seed}\n{doc}"
        );
        compared += 1;
    }
    assert!(compared >= 250, "only {compared} documents compared");
}

/// The first of two known differences in a result: for a minimum count of zero or less
/// that is not written `0`, the hand-rolled parser states an `sh:minCount` without effect.
/// SCE-MAP-12 of `site/specs/shacl-compact-extended.typ` omits it.
#[test]
fn only_the_hand_rolled_parser_states_a_minimum_count_without_effect() {
    let min_counts = |triples: &[oxrdf::Triple]| {
        let is_min = |t: &&oxrdf::Triple| t.predicate.as_str().ends_with("#minCount");
        triples.iter().filter(is_min).count()
    };
    for (min, hand_rolled_states_it) in [("0", 0), ("00", 1), ("+0", 1), ("-1", 1)] {
        let doc = format!("shape <s> {{ <p> [{min}..2] . }}");
        let generated = parse_strict(&doc, DEFAULT_BASE).unwrap().0;
        let hand_rolled = sparq_shacl::scs::parse(&doc, DEFAULT_BASE).unwrap();
        assert_eq!(min_counts(&generated), 0, "{doc}");
        assert_eq!(min_counts(&hand_rolled), hand_rolled_states_it, "{doc}");
    }
}

/// The second: `DECIMAL` needs a digit after the point, so the point in `1.class=<b>` ends
/// the first constraint. The hand-rolled parser reads the decimal `1.` and one constraint.
#[test]
fn only_the_hand_rolled_parser_reads_a_decimal_without_a_fraction() {
    let doc = "shape <s> { hasValue=1.class=<b> . }";
    let has_integer = |triples: &[oxrdf::Triple]| {
        let one = oxrdf::Literal::new_typed_literal("1", oxrdf::vocab::xsd::INTEGER);
        triples.iter().any(|t| t.object == one.clone().into())
    };
    assert!(has_integer(&parse_strict(doc, DEFAULT_BASE).unwrap().0));
    let hand_rolled = sparq_shacl::scs::parse(doc, DEFAULT_BASE).unwrap();
    assert!(!has_integer(&hand_rolled), "{}", dump(&hand_rolled));
}
