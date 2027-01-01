//! Data-gated smoke test: only runs when the W3C suites have been fetched
//! (scripts/fetch-conformance.sh), so `cargo test --workspace` stays green on
//! a clean checkout / CI without test data.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn runner_produces_a_report_when_data_present() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/w3c/rdf-tests");
    if !root.join("sparql").is_dir() {
        eprintln!("skipping: W3C test data absent (run scripts/fetch-conformance.sh)");
        return;
    }
    let report = std::env::temp_dir().join("sparq-conformance-smoke.md");
    let status = Command::new(env!("CARGO_BIN_EXE_sparq-conformance"))
        .arg("--root")
        .arg(&root)
        .arg("--filter")
        .arg("sparql10/basic")
        .arg("--report")
        .arg(&report)
        .status()
        .expect("run sparq-conformance");
    assert!(status.success(), "runner must exit 0 without --strict");
    let text = std::fs::read_to_string(&report).expect("report written");
    assert!(
        text.contains("sparql10/basic"),
        "report covers the filtered suite"
    );
}

#[test]
fn incomplete_suites_and_unwritable_reports_fail() {
    let root = std::env::temp_dir().join(format!("sparq-incomplete-{}", std::process::id()));
    let partial = root.join("rdf-tests/sparql/sparql10");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("ok.rq"), "ASK {}").unwrap();
    std::fs::write(
        partial.join("manifest-syntax.ttl"),
        format!(
            "{PREFIX} <> a mf:Manifest; mf:entries (<#ok>).
            <#ok> a mf:PositiveSyntaxTest; mf:action <ok.rq>."
        ),
    )
    .unwrap();
    let mut codes = Vec::new();
    for (exe, dir) in [
        (
            env!("CARGO_BIN_EXE_sparq-conformance"),
            root.join("rdf-tests"),
        ),
        (
            env!("CARGO_BIN_EXE_sparq-inference-conformance"),
            root.clone(),
        ),
    ] {
        let output = Command::new(exe)
            .arg("--root")
            .arg(dir)
            .arg("--strict")
            .arg("--report")
            .arg(root.join("report.md"))
            .output()
            .unwrap();
        codes.push(output.status.code());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-conformance-scoreboard"))
        .arg("--report")
        .arg(&root)
        .output()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    codes.push(output.status.code());
    assert_eq!(codes, [Some(2), Some(2), Some(1)]);
}

const PREFIX: &str = "@prefix mf: <http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#> .";

fn write_manifests(dir: &std::path::Path) {
    for name in [
        "sparql10/manifest-evaluation.ttl",
        "sparql10/manifest-syntax.ttl",
        "sparql11/manifest-sparql11-query.ttl",
        "sparql11/manifest-sparql11-update.ttl",
        "sparql11/manifest-sparql11-results.ttl",
        "sparql11/syntax-query/manifest.ttl",
        "sparql11/syntax-update-1/manifest.ttl",
        "sparql11/syntax-update-2/manifest.ttl",
        "sparql11/syntax-fed/manifest.ttl",
        "sparql12/manifest.ttl",
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = "<> a mf:Manifest; mf:entries (<#other>). <#other> a mf:PositiveSyntaxTest; mf:action <valid.rq>.";
        std::fs::write(path.parent().unwrap().join("valid.rq"), "ASK {}").unwrap();
        std::fs::write(path, format!("{PREFIX} {body}")).unwrap();
    }
}

#[test]
fn missing_query_never_receives_divergence_credit() {
    let root = std::env::temp_dir().join(format!("sparq-divergence-{}", std::process::id()));
    let dir = root.join("sparql");
    write_manifests(&dir);
    std::fs::write(
        dir.join("sparql11/manifest-sparql11-query.ttl"),
        format!("{PREFIX} <> a mf:Manifest; mf:include (<cast/manifest.ttl>)."),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("sparql11/cast")).unwrap();
    std::fs::write(
        dir.join("sparql11/cast/manifest.ttl"),
        format!(
            r#"{PREFIX}
        <> a mf:Manifest; mf:entries (<#bad> <#different>).
        <#bad> a mf:QueryEvaluationTest; mf:name "xsd:decimal cast";
            mf:action [<http://www.w3.org/2001/sw/DataAccess/tests/test-query#query> <missing.rq>];
            mf:result <missing.srx>.
        <#different> a mf:QueryEvaluationTest; mf:name "xsd:decimal cast";
            mf:action [<http://www.w3.org/2001/sw/DataAccess/tests/test-query#query> <wrong.rq>];
            mf:result <wrong.tsv>."#
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("sparql11/cast/wrong.rq"),
        "SELECT ?v WHERE { VALUES ?v { 1 } }",
    )
    .unwrap();
    std::fs::write(dir.join("sparql11/cast/wrong.tsv"), "?v\n2\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-conformance"))
        .arg("--root")
        .arg(&root)
        .args(["--strict", "--filter", "cast", "--report"])
        .arg(root.join("report.md"))
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        report.contains("0 pass / 2 fail / 0 documented divergence"),
        "{report}"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn update_counts_separate_unsupported_loads_from_bad_data() {
    let root = std::env::temp_dir().join(format!("sparq-load-{}", std::process::id()));
    write_manifests(&root.join("sparql"));
    let dir = root.join("sparql/sparql11");
    let mut manifest = format!(
        "{PREFIX} @prefix ut: <http://www.w3.org/2009/sparql/tests/test-update#>.
         <> a mf:Manifest; mf:entries (<#case-ok> <#case-remote> <#case-bad>)."
    );
    for (name, request) in [
        ("ok", "CLEAR DEFAULT"),
        ("remote", "LOAD <urn:remote>"),
        ("bad", "LOAD <bad.ttl>"),
    ] {
        manifest.push_str(&format!(
            "\n<#case-{name}> a mf:UpdateEvaluationTest; mf:action [ut:request <{name}.ru>]; mf:result []."
        ));
        std::fs::write(dir.join(format!("{name}.ru")), request).unwrap();
    }
    std::fs::write(dir.join("manifest-sparql11-update.ttl"), manifest).unwrap();
    std::fs::write(dir.join("bad.ttl"), "'not supported' <urn:p> <urn:o> .").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-conformance"))
        .arg("--root")
        .arg(&root)
        .args(["--strict", "--filter", "#case-", "--report"])
        .arg(root.join("report.md"))
        .arg("--earl")
        .arg(root.join("result.tsv"))
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    let earl = std::fs::read_to_string(root.join("result.tsv")).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        report.contains("1 pass / 1 fail / 0 documented divergence / 1 skip"),
        "{report}"
    );
    assert!(report.contains("2 tests run"));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(earl.lines().count(), 3);
    for row in [
        "#case-ok\tpassed",
        "#case-remote\tfailed",
        "#case-bad\tfailed",
    ] {
        assert!(earl.lines().any(|line| line.ends_with(row)), "{earl}");
    }
}
