//! What the commands make of the names, encodings and arguments that people give them.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const DATASET: &str = "\
<http://ex/s> <http://ex/p> \"default\" .
<http://ex/s> <http://ex/p> \"one\" <http://ex/g> .
";
const GRAPHS: &str = "SELECT ?g ?o { GRAPH ?g { ?s ?p ?o } }";
const OBJECTS: &str = "SELECT ?o { ?s ?p ?o } ORDER BY ?o";
const CLASSES: &str = "\
@prefix : <http://ex/> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
:A rdfs:subClassOf :B . :i a :A .
";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("input-cli-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(name), content).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-cli"));
        command.current_dir(&self.0).args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> (String, String) {
        let output = self.run(args);
        let [out, err] = [output.stdout, output.stderr].map(|b| String::from_utf8(b).unwrap());
        assert!(output.status.success(), "{args:?}: {err}");
        (out.replace("\r\n", " ").trim_end().to_owned(), err)
    }

    fn csv(&self, file: &str, format: &str, query: &str) -> String {
        self.ok(&["query", file, format, query, "--format", "csv"])
            .0
    }
}

fn gzip(text: &str) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn every_name_of_a_format_means_the_same() {
    let dir = Dir::new("names");
    dir.file("d.nq", DATASET);
    dir.file("d.ttl", CLASSES);
    for format in ["nquads", "n-quads", "nq", "application/n-quads"] {
        assert_eq!(
            dir.csv("d.nq", format, GRAPHS),
            "g,o http://ex/g,one",
            "{format}"
        );
        let index = format!("index-{}", format.replace('/', "-"));
        dir.ok(&["build", "d.nq", format, &index]);
        let found = dir.ok(&["query-mmap", &index, GRAPHS, "--format", "csv"]).0;
        assert_eq!(found, "g,o http://ex/g,one", "{format}");
    }
    for format in ["turtle", "ttl", "text/turtle", "application/turtle"] {
        dir.ok(&["build", "d.ttl", format, "turtle-index"]);
        assert_eq!(
            dir.ok(&["query-mmap", "turtle-index", "ASK { ?s a ?o }"]).0,
            "true"
        );
    }
    let refused = dir.run(&["query", "d.ttl", "trutle", GRAPHS, "--reason", "rdfs"]);
    assert_eq!(refused.status.code(), Some(2));
}

#[test]
fn messages_count_the_triples_of_all_graphs() {
    let dir = Dir::new("counts");
    dir.file("d.nq", DATASET);
    let size = "2 triples (1 of them in 1 named graph(s))";
    for args in [
        &["query", "d.nq", "nquads", GRAPHS][..],
        &["save", "d.nq", "nquads", "index"],
        &["query-mmap", "index", GRAPHS],
        &["recompress", "index", "small"],
        &["compact", "index"],
    ] {
        let err = dir.ok(args).1;
        assert!(err.contains(size), "{args:?}: {err}");
    }
}

#[test]
fn a_relative_iri_resolves_against_the_file() {
    let dir = Dir::new("base");
    let turtle = "<> <http://ex/p> <other#x> .";
    let xml = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:e="http://ex/"><r:Description r:about=""><e:p r:resource="other#x"/></r:Description></r:RDF>"#;
    let folder = format!("file://{}", dir.0.to_str().unwrap());
    let all = "SELECT ?s ?o { ?s <http://ex/p> ?o }";
    for (name, format, content) in [
        ("a b.ttl", "turtle", turtle.into()),
        ("a b.ttl.gz", "turtle", gzip(turtle)),
        ("a b.trig", "trig", turtle.into()),
        ("a b.rdf", "rdfxml", xml.into()),
        (
            "a b.jsonld",
            "jsonld",
            br#"{"@id":"","http://ex/p":{"@id":"other#x"}}"#.to_vec(),
        ),
    ] {
        if format == "rdfxml" && !cfg!(feature = "rdfxml")
            || format == "jsonld" && !cfg!(feature = "jsonld")
        {
            continue;
        }
        dir.file(name, content);
        let expected = format!("s,o {folder}/{},{folder}/other#x", name.replace(' ', "%20"));
        assert_eq!(dir.csv(name, format, all), expected, "{format}");
        let reasoned = [
            "query", name, format, all, "--reason", "rdfs", "--format", "csv",
        ];
        assert_eq!(dir.ok(&reasoned).0, expected, "{format}");
        if matches!(format, "turtle" | "trig") {
            dir.ok(&["build", name, format, "index"]);
            assert_eq!(
                dir.ok(&["query-mmap", "index", all, "--format", "csv"]).0,
                expected
            );
        }
    }
    dir.file(
        "r.n3",
        "<> <http://ex/p> <other#x> . { ?s ?p ?o } => { ?o ?p ?s } .",
    );
    let closure = dir
        .ok(&[
            "query", "r.n3", "n3", all, "--reason", "n3", "--format", "csv",
        ])
        .0;
    assert!(
        closure.contains(&format!("{folder}/other#x,{folder}/r.n3")),
        "{closure}"
    );

    // Data from a pipe has no location, and an error elsewhere in a document is still reported.
    let child = dir
        .command(&["query", "/dev/stdin", "turtle", all])
        .stdin(std::fs::File::open(dir.0.join("a b.ttl")).unwrap())
        .output();
    if cfg!(target_os = "linux") {
        assert_eq!(child.unwrap().status.code(), Some(1));
    }
    dir.file(
        "bad.ttl",
        "<> <http://ex/p> <other#x> .\n<http://ex/s> oops .",
    );
    let error = dir.run(&["query", "bad.ttl", "turtle", all]);
    assert_eq!(error.status.code(), Some(1));
    assert!(String::from_utf8(error.stderr).unwrap().contains("line 2"));
}

#[test]
fn a_byte_order_mark_is_not_data() {
    let dir = Dir::new("mark");
    let triple = "<http://ex/s> <http://ex/p> \"o\" .\n";
    for (format, text) in [("turtle", triple), ("ntriples", triple), ("nquads", triple)] {
        dir.file("data", format!("\u{feff}{text}"));
        assert_eq!(dir.csv("data", format, OBJECTS), "o o", "{format}");
        dir.ok(&["build", "data", format, "index"]);
        assert_eq!(
            dir.ok(&["query-mmap", "index", OBJECTS, "--format", "csv"])
                .0,
            "o o"
        );
    }
    dir.file("empty", "");
    assert_eq!(dir.csv("empty", "turtle", OBJECTS), "o");
}

#[test]
fn reasoning_reads_what_a_plain_query_reads() {
    let dir = Dir::new("reason");
    dir.file("c.ttl.gz", gzip(CLASSES));
    let types = "SELECT ?c { <http://ex/i> a ?c } ORDER BY ?c";
    let args = [
        "query", "c.ttl.gz", "turtle", types, "--reason", "rdfs", "--format", "csv",
    ];
    assert_eq!(dir.ok(&args).0, "c http://ex/A http://ex/B");

    dir.file("d.nq", DATASET);
    let (found, err) = dir.ok(&[
        "query", "d.nq", "nq", OBJECTS, "--reason", "rdfs", "--format", "csv",
    ]);
    assert_eq!(found, "o default one");
    assert!(err.contains("works on one graph"), "{err}");
}

#[test]
fn surplus_arguments_are_refused_before_opening_the_input() {
    let dir = Dir::new("surplus");
    for args in [
        &["ingest", "missing.nt", "parse", "1", "--typo"][..],
        &["build", "missing.nt", "nt", "index", "1", "extra"],
        &["save", "missing.nt", "nt", "index", "compressed", "extra"],
        &["memstat", "missing.nt", "nt", "compressed", "extra"],
        &["bench", "missing.nt", "nt", ".", "1", "count", "extra"],
        &[
            "bench-mmap",
            "index",
            ".",
            "1",
            "count",
            "decompress",
            "extra",
        ],
        &["scaling", "missing.nt", "nt", ".", "1", "1", "extra"],
    ] {
        let output = dir.run(args);
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {err}");
        assert!(
            err.contains("usage:") && err.contains(args.last().unwrap()),
            "{err}"
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn an_argument_that_a_command_does_not_know_is_refused() {
    let dir = Dir::new("arguments");
    dir.file("d.nq", DATASET);
    dir.file("a.rq", GRAPHS);
    dir.ok(&["save", "d.nq", "nq", "index"]);
    for args in [
        &["query", "d.nq", "nq", GRAPHS, "--fromat", "csv"][..],
        &["query", "d.nq", "nq", GRAPHS, "csv"],
        &["query-mmap", "index", GRAPHS, "--reason", "rdfs"],
        &["save", "d.nq", "nq", "other", "compresed"],
        &["memstat", "d.nq", "nq", "compresed"],
        &["build", "d.nq", "nq", "other", "0"],
        &["build", "d.nq", "nq", "other", "many"],
        &["build", "d.nq", "jsonld", "other"],
        &["ingest", "d.nq", "all"],
        &["ingest", "d.nq", "parse", "all"],
        &["bench", "d.nq", "nq", ".", "0"],
        &["bench-mmap", "index", ".", "1", "all"],
        &["bench-mmap", "index", ".", "1", "json", "decompres"],
        &["scaling", "d.nq", "nq", ".", "1,x"],
        &["scaling", "d.nq", "nq", ".", "1", "0"],
    ] {
        let output = dir.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    assert!(!dir.0.join("other").exists());
    let before = ["query", "--format", "csv", "d.nq", "nq", "--count", GRAPHS];
    assert!(dir.ok(&before).0.starts_with("1 solutions"));
}

#[test]
fn a_failed_query_of_a_suite_stays_on_its_line() {
    let dir = Dir::new("suite");
    dir.file("d.nq", DATASET);
    dir.file("a.rq", GRAPHS);
    dir.file("b.rq", "SELECT * {\n ?s ?p ");
    let (out, _) = dir.ok(&["bench", "d.nq", "nq", ".", "1"]);
    let names: Vec<_> = out
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect();
    assert_eq!(names, ["a", "b"]);
}

#[test]
fn two_stores_are_compared_from_a_compressed_file() {
    let dir = Dir::new("compare");
    dir.file("d.nq.gz", gzip(DATASET));
    let (out, _) = dir.ok(&["compare-compress", "d.nq.gz", "nq", OBJECTS]);
    assert!(out.contains("bytes of JSON"), "{out}");
    let refused = dir.run(&["compare-compress", "d.nq.gz", "nq", "SELECT"]);
    assert_eq!(refused.status.code(), Some(1));
}

/// `sparq-cli … | head` ends without a panic message.
#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    use std::io::Read;
    let dir = Dir::new("pipe");
    let triples = |n: usize| format!("<http://ex/{n}> <http://ex/p> \"{}\" .\n", "x".repeat(200));
    dir.file("d.nt", (0..5000).map(triples).collect::<String>());
    let query = |text: &'static str| vec!["query", "d.nt", "nt", text];
    let mut runs = vec![
        query("CONSTRUCT WHERE { ?s ?p ?o }"),
        query("SELECT * { ?s ?p ?o }"),
    ];
    for format in ["tsv", "csv", "xml", "json"] {
        runs.push([query("SELECT * { ?s ?p ?o }"), vec!["--format", format]].concat());
    }
    if cfg!(feature = "serialize-rdf") {
        runs.push(vec!["dump", "d.nt", "nt", "nq"]);
        runs.push(vec!["dump", "d.nt", "nt", "turtle"]);
    }
    for args in runs {
        let mut child = dir
            .command(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut [0; 10])
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            output.status.success() && !err.contains("panicked"),
            "{args:?}: {err}"
        );
    }
}

#[cfg(feature = "serialize-rdf")]
#[test]
fn a_dump_says_which_graphs_it_leaves_out() {
    let dir = Dir::new("dump");
    dir.file("d.nq", DATASET);
    for format in ["turtle", "turtle-pretty", "ntriples", "nt"] {
        let (out, err) = dir.ok(&["dump", "d.nq", "nq", format]);
        assert!(
            out.contains("default") && !out.contains("one"),
            "{format}: {out}"
        );
        assert!(err.contains("dropping 1 named graph(s)"), "{format}: {err}");
    }
    for format in ["trig", "nquads", "nq", "jsonld"] {
        let (out, err) = dir.ok(&["dump", "d.nq", "nq", format]);
        assert!(
            out.contains("one") && !err.contains("dropping"),
            "{format}: {err}"
        );
    }
}
