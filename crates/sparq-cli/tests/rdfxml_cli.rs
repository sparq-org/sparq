//! RDF/XML input: in the default build every loading subcommand reads it; a build without the
//! `rdfxml` feature refuses the format instead of parsing the file as something else.

use std::path::{Path, PathBuf};
use std::process::Command;

const DOC: &str = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
         xml:base="http://ex/onto">
  <rdf:Description rdf:about="#Cat">
    <rdfs:label xml:lang="en">cat</rdfs:label>
    <rdfs:subClassOf rdf:resource="#Animal"/>
  </rdf:Description>
</rdf:RDF>"##;

fn fixture(tag: &str) -> (PathBuf, PathBuf) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rdfxml-cli-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("onto.rdf");
    std::fs::write(&file, DOC).unwrap();
    (dir, file)
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const QUERY: &str =
    "SELECT ?o { <http://ex/onto#Cat> <http://www.w3.org/2000/01/rdf-schema#subClassOf> ?o }";

/// `rdfxml` is in the default feature set. The tests below are compiled out without the
/// feature, so they cannot notice it leaving the defaults.
#[test]
fn rdfxml_is_a_default_feature() {
    let default = include_str!("../Cargo.toml")
        .lines()
        .find(|line| line.starts_with("default = ["))
        .unwrap();
    assert!(default.contains("\"rdfxml\""), "{default}");
}

#[cfg(feature = "rdfxml")]
#[test]
fn query_and_build_read_rdfxml() {
    use std::io::Write;
    let (dir, file) = fixture("load");
    let gz = dir.join("onto.rdf.gz");
    let mut encoder =
        flate2::write::GzEncoder::new(std::fs::File::create(&gz).unwrap(), Default::default());
    encoder.write_all(DOC.as_bytes()).unwrap();
    encoder.finish().unwrap();
    for (path, format) in [
        (&file, "rdfxml"),
        (&file, "rdf-xml"),
        (&file, "application/rdf+xml"),
        (&gz, "rdfxml"),
    ] {
        let (code, out, err) = run(&[
            "query",
            path.to_str().unwrap(),
            format,
            QUERY,
            "--format",
            "csv",
        ]);
        assert_eq!(code, 0, "{format}: {err}");
        assert!(out.contains("http://ex/onto#Animal"), "{format}: {out}");
        // `build` streams the file through its own parser dispatch.
        let index = dir.join("idx");
        let _ = std::fs::remove_dir_all(&index);
        let index = index.to_str().unwrap();
        let (code, _, err) = run(&["build", path.to_str().unwrap(), format, index]);
        assert_eq!(code, 0, "{format}: {err}");
        let (code, out, err) = run(&["query-mmap", index, QUERY, "--format", "csv"]);
        assert_eq!(code, 0, "{format}: {err}");
        assert!(out.contains("http://ex/onto#Animal"), "{format}: {out}");
    }
}

#[cfg(all(feature = "rdfxml", feature = "diff"))]
#[test]
fn diff_infers_rdfxml_from_rdf_and_owl() {
    let (dir, file) = fixture("diff");
    let owl = dir.join("onto.owl");
    std::fs::write(&owl, DOC.replace("#Animal", "#Pet")).unwrap();
    let (code, out, err) = run(&["diff", file.to_str().unwrap(), owl.to_str().unwrap()]);
    assert_eq!(code, 1, "{err}");
    assert_eq!(out.lines().count(), 2, "{out}");
}

#[cfg(not(feature = "rdfxml"))]
#[test]
fn rdfxml_without_the_feature_is_a_usage_error() {
    let (dir, file) = fixture("off");
    let index = dir.join("idx");
    let query = run(&["query", file.to_str().unwrap(), "rdfxml", QUERY]);
    let build = run(&[
        "build",
        file.to_str().unwrap(),
        "rdfxml",
        index.to_str().unwrap(),
    ]);
    for (code, out, err) in [query, build] {
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(err.contains("unknown format 'rdfxml'"), "{err}");
    }
}
