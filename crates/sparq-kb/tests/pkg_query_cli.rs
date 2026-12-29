//! The `--citations` mode of the `pkg-query` command.
//!
//! Run: `cargo test -p sparq-kb --features query --test pkg_query_cli`
#![cfg(feature = "query")]

use std::process::{Command, Output};

use sparq_kb::query::citations::render_citations;
use sparq_kb::query::{ask_pkg, canned, load_pkg};

/// Run the tool on the committed part of the PKG.
fn pkg_query(args: &[&str]) -> (Output, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_pkg-query"))
        .arg("--no-tree")
        .args(args)
        .output()
        .expect("pkg-query runs");
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    let stderr = String::from_utf8(out.stderr.clone()).unwrap();
    (out, stdout, stderr)
}

#[test]
fn citations_prints_the_report_of_the_renderer() {
    let graph = load_pkg().expect("the PKG loads");
    let query = canned::FINDING_PROVENANCE.render(None);
    let report = render_citations(&graph, &ask_pkg(&graph, &query).expect("the query runs"));
    let total = report.metrics.total_citations;
    assert!(total > 0, "the committed PKG has findings with a source");

    let (out, stdout, stderr) = pkg_query(&["--citations"]);
    assert!(out.status.success(), "{stderr}");
    // Findings with the same confidence have no fixed order.
    let sorted = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines.sort();
        lines
    };
    assert_eq!(sorted(&stdout), sorted(&report.rendered_text));
    assert!(stderr.contains(query.trim()), "the executed SPARQL is shown: {stderr}");
    let metrics =
        format!("{total} finding(s), {total} citation(s), 0 fabricated, resolution rate 1.00.");
    assert!(stderr.contains(&metrics), "{stderr}");
}

#[test]
fn citations_covers_an_extra_graph() {
    let path = std::env::temp_dir().join(format!("sparq-kb-citations-{}.ttl", std::process::id()));
    std::fs::write(
        &path,
        r#"@prefix pkg: <https://sparq.dev/ns/pkg#> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix kb: <https://sparq.dev/ns/pkg/kb#> .
kb:f-extra a pkg:Finding ;
    rdfs:label "A finding from the extra graph" ;
    prov:wasDerivedFrom kb:src-extra ;
    dcterms:source "extra.md#section" ;
    pkg:assurance pkg:Claimed ;
    pkg:confidence 0.7 .
"#,
    )
    .unwrap();
    let (out, stdout, stderr) =
        pkg_query(&["--citations", "--extra-graph", path.to_str().unwrap()]);
    let _ = std::fs::remove_file(&path);
    assert!(out.status.success(), "{stderr}");
    let line = "A finding from the extra graph [source: src-extra] (extra.md#section)";
    assert!(stdout.lines().any(|l| l == line), "{stdout}");
}

#[test]
fn citations_with_sparql_only_runs_nothing() {
    let (out, stdout, stderr) = pkg_query(&["--citations", "--sparql-only"]);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(stdout, "");
    assert!(stderr.contains(canned::FINDING_PROVENANCE.render(None).trim()), "{stderr}");
    assert!(!stderr.contains("citation(s)"), "{stderr}");
}

/// Each of these would be ignored, so the tool refuses it.
#[test]
fn citations_refuses_options_that_it_cannot_honour() {
    for (flag, option) in [
        ("--query", &["--query", "source-status"][..]),
        ("--sparql", &["--sparql", "ASK { ?s ?p ?o }"]),
        ("--arg", &["--arg", "x"]),
        ("--json", &["--json"]),
    ] {
        for args in [[&["--citations"], option].concat(), [option, &["--citations"]].concat()] {
            let (out, stdout, stderr) = pkg_query(&args);
            assert!(!out.status.success(), "{args:?} must fail");
            assert_eq!(stdout, "", "{args:?}");
            let message = format!("--citations cannot be combined with {flag}");
            assert!(stderr.contains(&message), "{args:?}: {stderr}");
        }
    }
}
