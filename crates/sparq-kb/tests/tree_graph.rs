//! The graph of the current tree, as `ingest/ingest_pkg.py --tree` writes it.
//!
//! These tests do not run Python. They read `golden/tree-fixture.ttl`, the graph of a small
//! tree with good and broken files. `scripts/tests/test_ingest_pkg.py` makes that tree, and
//! fails when the ingest no longer writes these bytes for it.
//!
//! One test is for the graph of this repository, which is not committed. Make it, then run
//! `cargo test -p sparq-kb --features query --test tree_graph -- --ignored`.
#![cfg(feature = "query")]

use std::path::PathBuf;
use std::process::{Command, Output};

use oxrdf::Term;
use sparq_kb::query::canned::{self, CannedQuery};
use sparq_kb::query::tree::{self, TreeGraph};
use sparq_kb::query::{ask_pkg, load_pkg, load_pkg_with_tree};
use sparq_kb::validate::validate_instances;

const GOLDEN: &str = include_str!("golden/tree-fixture.ttl");
const TURTLE_PREFIXES: &str = "\
@prefix pkg: <https://sparq.dev/ns/pkg#> .
@prefix kb: <https://sparq.dev/ns/pkg/kb#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
";

/// The rows of a query over the PKG with this tree graph. An IRI is cut to its last part.
fn rows(turtle: &str, sparql: &str) -> Vec<Vec<String>> {
    let graph = load_pkg_with_tree(Some(turtle), &[]).expect("the PKG and the tree graph load");
    let result = ask_pkg(&graph, sparql).expect("the query runs");
    let cell = |t: &Option<Term>| match t {
        Some(Term::NamedNode(n)) => n.as_str().rsplit(['#', '/']).next().unwrap().to_string(),
        Some(Term::Literal(l)) => l.value().to_string(),
        other => format!("{other:?}"),
    };
    result.rows.iter().map(|r| r.iter().map(cell).collect()).collect()
}

fn canned_rows(query: &CannedQuery, arg: &str) -> Vec<Vec<String>> {
    rows(GOLDEN, &query.render(Some(arg)))
}

/// An empty directory of its own for one test, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-kb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run the tool in `dir`, which is outside of any checkout.
fn pkg_query(dir: &Scratch, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pkg-query"))
        .args(args)
        .current_dir(&dir.0)
        .output()
        .expect("pkg-query runs")
}

#[test]
fn the_fixture_graph_conforms() {
    let report = validate_instances(&[GOLDEN]).expect("validation runs");
    assert!(report.conforms && report.results.is_empty(), "{}", report.to_text());
}

/// Each guardrail for the tree facts fires on the one mistake it is for.
#[test]
fn a_tree_fact_that_is_wrong_is_a_violation() {
    let good = "kb:x a pkg:Crate ; dcterms:title \"x\" .\n\
                kb:f a pkg:CrateFeature ; dcterms:isPartOf kb:x .\n\
                kb:r a pkg:Source ; dcterms:title \"A record\" ; pkg:exploredStatus pkg:Explored .\n\
                kb:s a pkg:ConformanceSuite ; dcterms:title \"s\" ; pkg:floor 1 ; pkg:isExtension false .\n";
    let conforms = |extra: &str| {
        validate_instances(&[&format!("{TURTLE_PREFIXES}{good}{extra}")]).unwrap().conforms
    };
    assert!(conforms(""));
    for wrong in [
        "kb:x dcterms:requires kb:nobody .",
        "kb:x pkg:devDependsOn kb:nobody .",
        "kb:x pkg:optionallyDependsOn kb:nobody .",
        "kb:x dcterms:title \"y\" .",
        "kb:f dcterms:requires kb:nobody .",
        "kb:g a pkg:CrateFeature .",
        "kb:r dcterms:references kb:nobody .",
        "kb:s dcterms:isPartOf kb:nobody .",
        "kb:s pkg:floor 2 .",
        "kb:t a pkg:ConformanceSuite ; dcterms:title \"t\" ; pkg:isExtension true .",
        "kb:t a pkg:ConformanceSuite ; dcterms:title \"t\" ; pkg:floor -1 ; pkg:isExtension true .",
        "kb:t a pkg:ConformanceSuite ; dcterms:title \"t\" ; pkg:floor 1 .",
    ] {
        assert!(!conforms(wrong), "must be a violation: {wrong}");
    }
}

#[test]
fn which_crates_depend_on_a_crate() {
    assert_eq!(
        canned_rows(&canned::CRATE_DEPENDENTS, "delta"),
        [["alpha", "optionallyDependsOn"], ["beta", "requires"]]
    );
    assert_eq!(canned_rows(&canned::CRATE_DEPENDENTS, "alpha"), [["beta", "devDependsOn"]]);
    assert!(canned_rows(&canned::CRATE_DEPENDENTS, "nobody").is_empty());
}

#[test]
fn which_records_cite_a_paper() {
    let both = [["research/a.md", "First \"record\" \\ here"], ["research/b.md", "Second record"]];
    for paper in ["arXiv:2311.07914", "arxiv:2311.07914", "https://arxiv.org/abs/2311.07914"] {
        assert_eq!(canned_rows(&canned::RECORDS_CITING, paper), both, "{paper}");
    }
    assert_eq!(canned_rows(&canned::RECORDS_CITING, "doi:10.1145/3588907").len(), 1);
    assert!(canned_rows(&canned::RECORDS_CITING, "arXiv:0000.00000").is_empty());
}

#[test]
fn which_skill_covers_a_word() {
    let found = |word: &str| -> Vec<String> {
        canned_rows(&canned::SKILLS_COVERING, word).into_iter().map(|r| r[0].clone()).collect()
    };
    assert_eq!(found("TWO lines"), ["skills/deep/er/SKILL.md"]);
    // The text of the question can hold a quote and a backslash.
    assert_eq!(found("\"shapes\", C:\\dir"), ["skills/shapes/SKILL.md"]);
    assert!(found("no such words").is_empty());
}

#[test]
fn the_conformance_floors() {
    assert_eq!(
        canned_rows(&canned::CONFORMANCE_FLOORS, ""),
        [["Own ideas", "0", "true", "None"], ["W3C Turtle 1.1", "7", "false", "pass"]]
    );
    // The family counts as well as the title.
    assert_eq!(canned_rows(&canned::CONFORMANCE_FLOORS, "w3c rdf")[0][0], "W3C Turtle 1.1");
}

/// The committed tier describes some of the same skills and records. The current words win,
/// and the rest of what it says about them stays.
#[test]
fn the_words_of_the_tree_graph_win() {
    let query = "PREFIX dcterms: <http://purl.org/dc/terms/>
                 PREFIX pkg: <https://sparq.dev/ns/pkg#>
                 PREFIX kb: <https://sparq.dev/ns/pkg/kb#>
                 SELECT ?title ?abstract ?confidence WHERE {
                   kb:skill-http-server dcterms:title ?title ; dcterms:abstract ?abstract ;
                     pkg:confidence ?confidence }";
    let committed = ask_pkg(&load_pkg().unwrap(), query).unwrap().rows.len();
    assert_eq!(committed, 1, "the committed tier has this skill");
    let newer = format!(
        "{TURTLE_PREFIXES}kb:skill-http-server a pkg:Source ; dcterms:title \"New title\" ;
           dcterms:abstract \"New words\" ; pkg:exploredStatus pkg:Explored ."
    );
    assert_eq!(rows(&newer, query), [["New title", "New words", "0.9"]]);
}

#[test]
fn a_graph_that_is_not_there_is_absent() {
    let dir = Scratch::new("absent");
    let found = tree::load(&dir.0, &dir.0.join("tree.ttl")).unwrap();
    assert_eq!(found, TreeGraph::Absent);
    assert!(found.turtle().is_none());
    let message = found.message().expect("an absent graph has a message");
    assert!(message.contains("absent") && message.contains(tree::BUILD_COMMAND), "{message}");
}

/// `test_the_header_is_what_the_query_tool_expects` in scripts/tests/test_ingest_pkg.py has
/// the ingest write these three lines for these files.
#[test]
fn freshness_reads_the_header_the_ingest_writes() {
    let dir = Scratch::new("fresh");
    dir.write("in/b.md", "123456789");
    dir.write("in/a.md", "");
    dir.write("in/.hidden", "x");
    let graph = dir.write(
        "tree.ttl",
        "# A comment that is no input\n\
         # dir 4b296d2c in\n# file cbf43926 in/b.md\n# file - in/gone.md\n\n# dir 0 later\n",
    );
    let changed = || match tree::load(&dir.0, &graph).unwrap() {
        TreeGraph::Built { changed, .. } => changed,
        TreeGraph::Absent => panic!("the graph is there"),
    };
    assert!(changed().is_empty(), "nothing changed yet");
    assert_eq!(tree::load(&dir.0, &graph).unwrap().message(), None);

    // An edit that keeps the length, a new file, an input that appears, and one that goes.
    dir.write("in/b.md", "123456780");
    assert_eq!(changed(), ["in/b.md"]);
    dir.write("in/c.md", "");
    assert_eq!(changed(), ["in", "in/b.md"]);
    dir.write("in/gone.md", "");
    assert_eq!(changed(), ["in", "in/b.md", "in/gone.md"]);
    std::fs::remove_dir_all(dir.0.join("in")).unwrap();
    assert_eq!(changed(), ["in", "in/b.md"]);

    let message = tree::load(&dir.0, &graph).unwrap().message().expect("a stale graph has a message");
    assert!(message.contains("out of date: in, in/b.md changed"), "{message}");
    assert!(message.contains(tree::BUILD_COMMAND), "{message}");
}

#[test]
fn a_file_that_lists_no_inputs_is_refused() {
    let dir = Scratch::new("foreign");
    let graph = dir.write("tree.ttl", "# Some other Turtle\n<a:b> <a:c> <a:d> .\n");
    assert!(tree::load(&dir.0, &graph).is_err(), "it could never be found out of date");
}

/// A question about the tree must not answer "none" because the graph is absent.
#[test]
fn the_tool_stops_when_the_graph_is_absent() {
    let dir = Scratch::new("tool");
    for q in canned::ALL.iter().filter(|q| q.needs_tree()) {
        for option in [&[][..], &["--no-tree"], &["--tree", "missing.ttl"]] {
            let args = &[&["--query", q.name], option].concat()[..];
            let out = pkg_query(&dir, args);
            let err = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(!out.status.success(), "{args:?} must fail");
            assert!(err.contains(tree::BUILD_COMMAND), "{args:?}: {err}");
        }
    }
    // The committed part still answers. It warns, unless the graph is left out on purpose.
    for (option, warns) in [(&[][..], true), (&["--no-tree"], false)] {
        let out = pkg_query(&dir, &[&["--query", "ready-frontier"], option].concat());
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stderr).contains("WARNING"), warns, "{option:?}");
    }
}

/// In a checkout the tool finds the graph by itself, from any directory below the root.
#[test]
fn the_tool_finds_the_graph_of_the_checkout() {
    let dir = Scratch::new("checkout");
    dir.write("crates/sparq-kb/Cargo.toml", "");
    dir.write(tree::TREE_GRAPH, GOLDEN);
    dir.write("skills/deep/note.md", "");
    let below = dir.0.join("skills/deep");
    assert_eq!(tree::repository_root(&below), dir.0);
    let out = Command::new(env!("CARGO_BIN_EXE_pkg-query"))
        .args(["--query", "crate-dependents", "--arg", "beta"])
        .current_dir(&below)
        .output()
        .expect("pkg-query runs");
    assert!(String::from_utf8_lossy(&out.stdout).contains("alpha  |  requires"));
}

/// The inputs of the fixture graph are not in this directory, so it is out of date there.
#[test]
fn the_tool_answers_and_warns_when_the_graph_is_out_of_date() {
    let dir = Scratch::new("stale");
    dir.write("tree.ttl", GOLDEN);
    let args = ["--query", "crate-dependents", "--arg", "beta", "--tree", "tree.ttl"];
    let out = pkg_query(&dir, &args);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("alpha  |  requires"));
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("out of date") && err.contains(tree::BUILD_COMMAND), "{err}");

    let out = pkg_query(&dir, &[&args[..], &["--json"]].concat());
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON on stdout");
    assert_eq!(envelope["row_count"], 1);
    assert!(envelope["warnings"][0].as_str().unwrap().contains("out of date"), "{envelope}");
}

/// The graph of this repository. Ignored, because it is not committed.
#[test]
#[ignore = "needs: python3 crates/sparq-kb/ingest/ingest_pkg.py --tree"]
fn the_graph_of_this_repository_is_current_conforms_and_answers() {
    let root = tree::repository_root(&std::env::current_dir().unwrap());
    let found = tree::load(&root, &root.join(tree::TREE_GRAPH)).unwrap();
    assert_eq!(found.message(), None);
    let turtle = found.turtle().unwrap();
    let report = validate_instances(&[turtle]).expect("validation runs");
    assert!(report.conforms && report.results.is_empty(), "{}", report.to_text());
    for q in canned::ALL.iter().filter(|q| q.needs_tree()) {
        assert!(!rows(turtle, &q.render(None)).is_empty(), "`{}` finds nothing", q.name);
    }
}

#[test]
fn freshness_lists_three_paths_then_counts_the_rest() {
    let dir = Scratch::new("many");
    assert!(tree::load(&dir.0, &dir.0).is_err());
    for (extra, summary) in [
        ("", "a, b, c changed"),
        ("# file 0 d\n# file 0 e\n", "a, b, c and 2 more changed"),
    ] {
        let path = dir.write(
            "tree.ttl",
            &format!("# file 0 a\n# file 0 b\n# file 0 c\n{extra}"),
        );
        let message = tree::load(&dir.0, &path).unwrap().message().unwrap();
        assert!(message.contains(summary), "{message}");
    }
}

#[test]
fn help_and_registry_describe_the_query_arguments() {
    let dir = Scratch::new("help");
    let out = pkg_query(&dir, &["--help"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("--extra-graph"));
    let out = pkg_query(&dir, &["--list"]);
    assert!(out.status.success());
    let list = String::from_utf8(out.stdout).unwrap();
    assert!(list.contains("task-blocks"));
    assert!(list.contains("--arg <bd task id>; default: sq-8thu"));
}

#[test]
fn table_truncates_only_long_values_from_the_extra_graph() {
    let dir = Scratch::new("overlay");
    let text = "é".repeat(110);
    dir.write(
        "overlay.ttl",
        &format!(r#"<urn:a> <urn:label> "{text}", "{text}x" ."#),
    );
    let out = pkg_query(
        &dir,
        &[
            "--no-tree",
            "--extra-graph",
            "overlay.ttl",
            "--sparql",
            "SELECT ?v WHERE { <urn:a> <urn:label> ?v } ORDER BY ?v",
        ],
    );
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("1 extra graph(s) loaded: overlay.ttl"));
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .ends_with(&format!("{text}\n{text}…\n")));
}

#[cfg(feature = "close")]
#[test]
fn cli_closes_the_extra_graph() {
    let dir = Scratch::new("close");
    dir.write("overlay.ttl", "<urn:child> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <urn:parent> . <urn:item> a <urn:child> .");
    let out = pkg_query(
        &dir,
        &[
            "--no-tree",
            "--extra-graph",
            "overlay.ttl",
            "--close",
            "rdfs",
            "--sparql",
            "SELECT ?s WHERE { ?s a <urn:parent> }",
        ],
    );
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("urn:item"));
}

#[cfg(not(feature = "close"))]
#[test]
fn unavailable_closure_is_an_explicit_error() {
    let dir = Scratch::new("no-close");
    let out = pkg_query(
        &dir,
        &["--no-tree", "--close", "rdfs", "--query", "task-blocks"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--features close"));
}
