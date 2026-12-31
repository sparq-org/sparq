//! (sq-jocpn) The W3C rdf-turtle suite through the loader, whose own Turtle parser hands what it
//! can't read to oxttl. Every test must pass, and the printed outcomes can be compared between two
//! revisions. The differential in `sparq-core`'s `ttl` module compares the two parsers directly.
//! When the W3C data is not fetched (`tests/w3c/rdf-tests`), the test self-skips.

use sparq_conformance::inference::report::{Outcome, TestResult};
use sparq_conformance::turtle_suite;
use std::path::PathBuf;

#[test]
fn native_ttl_turtle_suite_matches_reference_set() {
    let turtle_root = PathBuf::from("tests/w3c/rdf-tests/rdf/rdf11/rdf-turtle")
        .canonicalize()
        .or_else(|_| {
            // The `sparq-conformance` crate runs from its own dir; the data lives at repo root.
            PathBuf::from("../../tests/w3c/rdf-tests/rdf/rdf11/rdf-turtle").canonicalize()
        });
    let turtle_root = match turtle_root {
        Ok(p) if p.join("manifest.ttl").is_file() => p,
        _ => {
            eprintln!("SKIP: W3C rdf-turtle data not fetched (run scripts/fetch-conformance.sh)");
            return;
        }
    };

    let mut out: Vec<TestResult> = Vec::new();
    turtle_suite::run_suite(&turtle_root, &mut out).expect("turtle suite ran");

    let (mut pass, mut fail, mut oos) = (0usize, 0usize, 0usize);
    let mut lines: Vec<String> = Vec::new();
    for r in &out {
        let tag = match &r.outcome {
            Outcome::Pass => {
                pass += 1;
                "PASS"
            }
            Outcome::Fail(_) => {
                fail += 1;
                "FAIL"
            }
            Outcome::OutOfScope(_) => {
                oos += 1;
                "OOS"
            }
            // The Turtle suite only emits Pass/Fail/OutOfScope, but the shared enum has other
            // variants; treat any as non-pass, non-fail for the set diff (they cannot occur here).
            _ => "OTHER",
        };
        lines.push(format!("{tag}\t{}", r.name));
    }
    lines.sort();

    println!("=== rdf-turtle outcome set ===");
    println!(
        "TOTAL run={} pass={} fail={} oos={}",
        out.len(),
        pass,
        fail,
        oos
    );
    for l in &lines {
        println!("{l}");
    }

    // The suite must have run, and nothing in it may fail.
    assert!(
        out.len() > 100,
        "the rdf-turtle suite should have many tests, got {}",
        out.len()
    );
    assert_eq!(
        fail, 0,
        "{fail} rdf-turtle tests failed"
    );
}
