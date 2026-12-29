//! (sq-lsp7k.2.3) SHACL validation results in `query` and `query-mmap`, through
//! `SERVICE <urn:sparq:shacl:validate>` and `--shapes <file>`.
#![cfg(feature = "shacl")]

use std::path::PathBuf;
use std::process::Command;

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sparq-cli")).args(args).output().expect("spawning sparq-cli");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sparq-shacl-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DATA: &str = "<http://ex/a> a <http://ex/P> ; <http://ex/name> \"A\" .
<http://ex/b> a <http://ex/P> ; <http://ex/team> <http://ex/red> .\n";
const SHAPES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
<http://ex/S> sh:targetClass <http://ex/P> ; sh:property [ sh:path <http://ex/name> ; sh:minCount 1 ] .\n";
#[cfg(feature = "rdfxml")]
const SHAPES_XML: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:sh="http://www.w3.org/ns/shacl#">
<rdf:Description rdf:about="http://ex/S"><sh:targetClass rdf:resource="http://ex/P"/>
<sh:property rdf:parseType="Resource"><sh:path rdf:resource="http://ex/name"/>
<sh:minCount rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</sh:minCount></sh:property>
</rdf:Description></rdf:RDF>"#;
const QUERY: &str = "PREFIX sh: <http://www.w3.org/ns/shacl#> SELECT ?f ?t WHERE {
    SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f ; sh:resultSeverity ?s }
    ?f <http://ex/team> ?t FILTER(?s = sh:Violation) }";

#[test]
fn shapes_file_gives_violations_that_join_with_the_data() {
    let dir = Dir::new("file");
    let data = dir.file("data.ttl", DATA);
    let shapes = dir.file("shapes.ttl", SHAPES);
    let expected = "?f\t?t\n<http://ex/b>\t<http://ex/red>\n";
    let (code, out, err) = run(&["query", &data, "turtle", QUERY, "--shapes", &shapes, "--format", "tsv"]);
    assert_eq!((code, out.as_str()), (0, expected), "{err}");

    // `.rdf` and `.owl` are the usual names of RDF/XML files.
    #[cfg(feature = "rdfxml")]
    for name in ["shapes.rdf", "shapes.owl", "shapes.rdfxml"] {
        let shapes = dir.file(name, SHAPES_XML);
        let (code, out, err) = run(&["query", &data, "turtle", QUERY, "--shapes", &shapes, "--format", "tsv"]);
        assert_eq!((code, out.as_str()), (0, expected), "{name}: {err}");
    }

    let index = dir.0.join("index");
    let index = index.to_str().unwrap();
    let (code, _, err) = run(&["save", &data, "turtle", index]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run(&["query-mmap", index, QUERY, "--shapes", &shapes, "--format", "tsv"]);
    assert_eq!((code, out.as_str()), (0, expected), "{err}");
}

#[test]
fn a_dataset_can_carry_its_shapes() {
    let dir = Dir::new("named");
    let shapes = SHAPES.replacen("<http://ex/S>", "<http://ex/shapes> { <http://ex/S>", 1) + "}";
    let data = dir.file("data.trig", &format!("{shapes}\n{DATA}"));
    let query = QUERY.replace("?v sh:focusNode", "?v sh:shapesGraph <http://ex/shapes> ; sh:focusNode");
    let (code, out, err) = run(&["query", &data, "trig", &query, "--count"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("1 solutions"), "{out}");
    let (code, _, err) = run(&["query", &data, "trig", QUERY]);
    assert_eq!(code, 1);
    assert!(err.contains("no shapes"), "{err}");
}

/// The CLI always rewrites the algebra. A result without a value keeps its focus node.
#[test]
fn results_without_a_value_are_found_with_not_bound() {
    let dir = Dir::new("unbound");
    let data = dir.file("data.ttl", DATA);
    let shapes = dir.file("shapes.ttl", SHAPES);
    let query = "PREFIX sh: <http://www.w3.org/ns/shacl#> SELECT ?f WHERE { ?f <http://ex/team> ?t
        OPTIONAL { SERVICE <urn:sparq:shacl:validate> { ?v sh:focusNode ?f ; sh:value ?x } }
        FILTER(!BOUND(?x)) }";
    let (code, out, err) = run(&["query", &data, "turtle", query, "--shapes", &shapes, "--format", "tsv"]);
    assert_eq!((code, out.as_str()), (0, "?f\n<http://ex/b>\n"), "{err}");
}
