//! Reasoning over a document with named graphs keeps them apart (#3202).

use sparq_core::Graph;
use sparq_reason::dataset::{materialize_dataset, Schema};
use std::path::{Path, PathBuf};
use std::process::Command;

const DATA: &str = "\
@prefix : <http://ex/> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
:Cat rdfs:subClassOf :Animal .
:g1 { :tom a :Cat }
:onto { :Dog rdfs:subClassOf :Animal ; owl:disjointWith :Cat }
:g2 { :rex a :Dog , :Cat }
";
const ANIMALS: &str = "SELECT ?g ?x { GRAPH ?g { ?x a <http://ex/Animal> } } ORDER BY ?g ?x";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reason-dataset-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("d.trig"), DATA).unwrap();
        Self(dir)
    }

    /// The exit code, stdout and stderr of a run.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        let [out, err] = [output.stdout, output.stderr].map(|b| String::from_utf8(b).unwrap());
        (output.status.code(), out.replace('\r', ""), err)
    }

    /// The rows of [`ANIMALS`] over `d.trig`, reasoned with the profile and further `flags`.
    fn animals(&self, flags: &[&str]) -> (String, String) {
        let query = ["query", "d.trig", "trig", ANIMALS, "--format", "csv"];
        let (code, out, err) = self.run(&[&query[..], &["--reason"], flags].concat());
        assert_eq!(code, Some(0), "{flags:?}: {err}");
        (
            out.trim_end().replace("http://ex/", "").replace('\n', " "),
            err,
        )
    }

    /// The lines of a file, sorted, with short names.
    fn lines(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join(name)).unwrap();
        let mut lines: Vec<_> = text
            .lines()
            .map(|line| {
                line.replace("<http://ex/", "<")
                    .replace("http://www.w3.org/2000/01/rdf-schema#", "")
                    .replace("http://www.w3.org/2002/07/owl#", "")
                    .replace("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "")
            })
            .collect();
        lines.sort();
        lines
    }
}

#[test]
fn a_query_finds_the_conclusions_in_the_graph_that_has_the_premises() {
    let dir = Dir::new("query");
    let (rows, err) = dir.animals(&["rdfs"]);
    assert_eq!(rows, "g,x", "no graph has a class and its superclass");
    assert!(err.contains("6 -> 6 triples (+0 entailed)"), "{err}");
    assert!(err.contains("[4 graphs, each by itself]"), "{err}");

    let (rows, err) = dir.animals(&["rdfs", "--schema-graph", "default"]);
    assert_eq!(rows, "g,x g1,tom g2,rex");
    assert!(err.contains("6 -> 8 triples (+2 entailed)"), "{err}");
    let of = "[4 graphs, each by itself, the default graph's triples counting in all]";
    assert!(err.contains(of), "{err}");

    // The IRI may stand in angle brackets, and the flag anywhere.
    for name in ["http://ex/onto", "<http://ex/onto>"] {
        let (rows, err) = dir.animals(&["owl", "--schema-graph", name]);
        assert_eq!(rows, "g,x g2,rex", "{name}");
        assert!(
            err.contains("the triples of <http://ex/onto> counting in all"),
            "{err}"
        );
        // Only :g2 has something that is a cat and a dog.
        let clashes: Vec<_> = err
            .lines()
            .filter(|l| l.starts_with("INCONSISTENT"))
            .collect();
        assert_eq!(
            clashes,
            ["INCONSISTENT — 1 clash(es) detected in <http://ex/g2>:"]
        );
    }
}

#[test]
fn an_exported_closure_names_the_graph_of_each_triple() {
    let dir = Dir::new("export");
    for store in ["raw", "compressed"] {
        let output = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
            .current_dir(&dir.0)
            .env("SPARQ_STORE_PROFILE", store)
            .args([
                "reason",
                "d.trig",
                "trig",
                "rdfs",
                "--schema-graph",
                "default",
                "out.nq",
            ])
            .output()
            .unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{err}");
        assert!(err.contains("8 triples after rdfs reasoning"), "{err}");
        assert_eq!(
            dir.lines("out.nq"),
            [
                "<Cat> <subClassOf> <Animal> .",
                "<Dog> <disjointWith> <Cat> <onto> .",
                "<Dog> <subClassOf> <Animal> <onto> .",
                "<rex> <type> <Animal> <g2> .",
                "<rex> <type> <Cat> <g2> .",
                "<rex> <type> <Dog> <g2> .",
                "<tom> <type> <Animal> <g1> .",
                "<tom> <type> <Cat> <g1> .",
            ][..],
            "{store}"
        );
    }
}

/// The refusals of `SchemaGraph::take` and `SchemaGraph::refuse_for`, and of a missing graph.
#[test]
fn a_schema_graph_has_to_exist_and_to_have_a_use() {
    let dir = Dir::new("refused");
    std::fs::write(
        dir.0.join("d.nt"),
        "<http://ex/s> <http://ex/p> <http://ex/o> .\n",
    )
    .unwrap();
    std::fs::write(
        dir.0.join("d.n3"),
        "<http://ex/s> <http://ex/p> <http://ex/o> .\n",
    )
    .unwrap();
    let query = "ASK { ?s ?p ?o }";
    for (args, why) in [
        (
            &["reason", "d.trig", "trig", "rdfs", "--schema-graph"][..],
            "needs `default`",
        ),
        (
            &["reason", "d.trig", "trig", "rdfs", "--schema-graph", "onto"],
            "needs `default`",
        ),
        (
            &[
                "reason",
                "d.trig",
                "trig",
                "rdfs",
                "--schema-graph",
                "http://ex/none",
            ],
            "no graph <http://ex/none>",
        ),
        (
            &[
                "reason",
                "d.nt",
                "nt",
                "rdfs",
                "--schema-graph",
                "http://ex/onto",
            ],
            "no graph <http://ex/onto>",
        ),
        (
            &["reason", "d.n3", "n3", "n3", "--schema-graph", "default"],
            "no effect with the n3",
        ),
        (
            &[
                "query",
                "d.trig",
                "trig",
                query,
                "--schema-graph",
                "default",
            ],
            "no effect with a query without --reason",
        ),
        (
            &[
                "query",
                "d.trig",
                "trig",
                query,
                "--reason",
                "ql",
                "--schema-graph",
                "default",
            ],
            "no effect with the ql",
        ),
    ] {
        let (code, out, err) = dir.run(args);
        assert_eq!(code, Some(2), "{args:?}: {err}");
        assert!(out.is_empty() && err.contains(why), "{args:?}: {out}{err}");
    }
    // A document with one graph has its schema in the default graph anyway.
    let args = ["reason", "d.nt", "nt", "rdfs", "--schema-graph", "default"];
    assert_eq!(dir.run(&args).1, "1 triples after rdfs reasoning\n");
}

#[cfg(feature = "reason-profile")]
#[test]
fn rule_costs_are_listed_for_each_graph() {
    let dir = Dir::new("costs");
    let args = [
        "reason",
        "d.trig",
        "trig",
        "rdfs",
        "--profile=1",
        "--schema-graph",
        "default",
    ];
    let (code, _, err) = dir.run(&args);
    assert_eq!(code, Some(0), "{err}");
    let of = |place: &str| {
        err.lines()
            .any(|l| l.starts_with(&format!("in {place}: rule costs")))
    };
    assert!(of("the default graph") && of("<http://ex/g1>"), "{err}");
    assert!(!err.contains("round "), "{err}");
}

#[cfg(feature = "datalog")]
#[test]
fn datalog_rules_run_on_each_graph() {
    let dir = Dir::new("datalog");
    let rules = |text: &str| std::fs::write(dir.0.join("r.dlog"), text).unwrap();
    rules(
        "@prefix : <http://ex/> .
         [?x, a, :Animal] :- [?x, a, ?c], [?c, <http://www.w3.org/2000/01/rdf-schema#subClassOf>, :Animal] .
         [?c, :empty, :yes] :- [?c, <http://www.w3.org/2000/01/rdf-schema#subClassOf>, :Animal], NOT [?x, a, ?c] .",
    );
    let (rows, err) = dir.animals(&["datalog:r.dlog"]);
    assert_eq!(rows, "g,x");
    // :Cat in the default graph and :Dog in :onto have no member there.
    assert!(
        err.contains("6 -> 8 distinct triples (+2 derived)"),
        "{err}"
    );
    let (rows, err) = dir.animals(&["datalog:r.dlog", "--schema-graph", "http://ex/onto"]);
    assert_eq!(rows, "g,x g2,rex");
    assert!(err.contains("2 rule(s) in 2 stratum/strata"), "{err}");

    rules("@prefix : <http://ex/> . [?x, :p, ?y] :- [?x, :q] .");
    let (code, _, err) = dir.run(&["reason", "d.trig", "trig", "datalog:r.dlog"]);
    assert_eq!(code, Some(1));
    assert!(err.contains("datalog rule error in r.dlog"), "{err}");
}

#[cfg(feature = "el")]
#[test]
fn each_graph_is_classified_by_itself() {
    let dir = Dir::new("el");
    let chain = "\
        @prefix : <http://ex/> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        :A rdfs:subClassOf :B . :B rdfs:subClassOf :C .
        :g { :X rdfs:subClassOf :A }";
    std::fs::write(dir.0.join("c.trig"), chain).unwrap();
    let (code, out, err) = dir.run(&["classify", "c.trig", "trig", "out.nq"]);
    assert_eq!(code, Some(0), "{err}");
    let report: Vec<_> = out
        .lines()
        .filter(|l| l.starts_with("graph") || l.starts_with("triples") || l.contains("subclass"))
        .collect();
    assert_eq!(
        report,
        [
            "graph\tdefault",
            "triples\t3",
            "emitted_subclassof\t1",
            "graph\t<http://ex/g>",
            "triples\t1",
            "emitted_subclassof\t0"
        ]
    );
    assert!(
        err.contains("3 -> 4 triples (+1 rdfs:subClassOf, +0 rdfs:subPropertyOf)"),
        "{err}"
    );
    assert_eq!(dir.lines("out.nq").len(), 4);
    std::fs::write(dir.0.join("one.trig"), chain.replace(":g {", "{")).unwrap();
    let (_, out, err) = dir.run(&["classify", "one.trig", "trig"]);
    assert!(out.starts_with("triples\t6"), "one graph: {out}{err}");
    let args = [
        "reason",
        "c.trig",
        "trig",
        "el",
        "all.nq",
        "--schema-graph",
        "default",
    ];
    let (code, _, err) = dir.run(&args);
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("3 -> 6 triples (+3 entailed)"), "{err}");
    assert!(dir
        .lines("all.nq")
        .contains(&"<X> <subClassOf> <C> <g> .".to_owned()));
}

#[test]
fn a_document_that_can_hold_graphs_but_has_none_reads_as_before() {
    let dir = Dir::new("plain");
    std::fs::write(
        dir.0.join("one.trig"),
        "@prefix : <http://ex/> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
         :Cat rdfs:subClassOf :Animal . :tom a :Cat .",
    )
    .unwrap();
    let (code, _, err) = dir.run(&["reason", "one.trig", "trig", "rdfs", "out.nt"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(
        err.contains("2 -> 3 triples (+1 entailed)") && !err.contains("graphs"),
        "{err}"
    );
    assert!(dir
        .lines("out.nt")
        .contains(&"<tom> <type> <Animal> .".to_owned()));

    // A triple that is stated twice counts among those read, but it is not a new one.
    let twice = std::fs::read_to_string(dir.0.join("out.nt")).unwrap();
    let twice = twice.lines().filter(|l| !l.contains("ex/tom> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Animal>"));
    let twice: Vec<_> = twice.flat_map(|l| [l, "\n", l, "\n"]).collect();
    std::fs::write(dir.0.join("twice.nt"), twice.concat()).unwrap();
    let (_, _, err) = dir.run(&["reason", "twice.nt", "nt", "rdfs", "out.nt"]);
    assert!(err.contains("4 -> 3 triples (+1 entailed)"), "{err}");
}

/// The graphs of a store in a directory change only through its log, so they are left alone.
#[test]
fn a_store_in_a_directory_is_refused_unchanged() {
    let dir = Dir::new("store");
    let store = dir.0.join("store");
    Graph::load_dataset(DATA, "trig")
        .unwrap()
        .save(&store)
        .unwrap();
    let mut opened = Graph::open(&store).unwrap();
    let sizes = |graph: &Graph| -> Vec<usize> {
        let named = graph.named().iter().map(|(_, named)| named.len());
        std::iter::once(graph.len()).chain(named).collect()
    };
    let refused = materialize_dataset(
        sparq_reason::Profile::Rdfs,
        &mut opened,
        Schema::DefaultGraph,
    );
    assert!(refused.unwrap_err().contains("store"));
    assert_eq!(sizes(&opened), [1, 1, 2, 2]);
    // A fork of it is in memory.
    let mut copy = opened.fork();
    materialize_dataset(sparq_reason::Profile::Rdfs, &mut copy, Schema::DefaultGraph).unwrap();
    assert_eq!(sizes(&copy), [1, 2, 2, 3]);
}
