//! Full-text search with the `text:` predicates in `query`, `query-mmap` and `tabular --query`.
#![cfg(feature = "text")]

use std::path::PathBuf;
use std::process::Command;

const DATA: &str = "<urn:a> <urn:p> \"red fox\" .
<urn:b> <urn:p> \"blue whale\" .
<urn:c> <urn:p> \"red panda\" <urn:g1> .
<urn:d> <urn:p> \"grey fox\" <urn:g1> .
<urn:e> <urn:p> \"arctic fox\" <urn:g2> .\n";
const PREFIX: &str = "PREFIX text: <http://sparq.dev/text#>";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("sparq-text-cli-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    fn file(&self, name: &str, text: &str) -> String {
        std::fs::write(self.path(name), text).unwrap();
        self.path(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-cli"));
    let out = command.args(args).output().expect("spawning sparq-cli");
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// What the program prints for a query that has to work.
fn print(args: &[&str]) -> String {
    let (code, out, err) = run(args);
    assert_eq!(code, 0, "{args:?}: {err}");
    assert!(!err.contains("note:"), "{err}");
    out
}

#[test]
fn every_form_of_query_searches() {
    let dir = Dir::new("forms");
    let data = dir.file("data.nq", DATA);
    let found = "?s ?p ?t . ?t text:matches \"fox\"";
    let copy = "CONSTRUCT { ?s <urn:found> ?t } WHERE";
    for (query, format, expected) in [
        (format!("SELECT ?s {{ {found} }}"), "tsv", "?s\n<urn:a>\n"),
        (format!("SELECT ?s {{ {found} }}"), "csv", "s\r\nurn:a\r\n"),
        (
            format!("SELECT ?s {{ GRAPH ?g {{ {found} }} }} ORDER BY ?s"),
            "tsv",
            "?s\n<urn:d>\n<urn:e>\n",
        ),
        (
            format!("SELECT ?s FROM <urn:g2> {{ {found} }}"),
            "json",
            "{\"head\":{\"vars\":[\"s\"]},\"results\":{\"bindings\":[{\"s\":{\"type\":\"uri\",\"value\":\"urn:e\"}}]}}\n",
        ),
        (format!("ASK {{ {found} }}"), "table", "true\n"),
        (format!("ASK {{ {found} , \"none\" }}"), "table", "false\n"),
        (
            format!("{copy} {{ {found} }}"),
            "table",
            "<urn:a> <urn:found> \"red fox\" .\n",
        ),
        (
            format!("{copy} {{ GRAPH <urn:g1> {{ {found} }} }}"),
            "table",
            "<urn:d> <urn:found> \"grey fox\" .\n",
        ),
        (
            format!("DESCRIBE ?s {{ {found} }}"),
            "table",
            "<urn:a> <urn:p> \"red fox\" .\n",
        ),
    ] {
        let query = format!("{PREFIX} {query}");
        let out = print(&["query", &data, "nquads", &query, "--format", format]);
        assert_eq!(out, expected, "{query}");
    }
    for (form, unit) in [("SELECT *", "solutions"), (copy, "triples")] {
        let query = format!("{PREFIX} {form} {{ {found} }}");
        let out = print(&["query", &data, "nquads", &query, "--count"]);
        assert!(out.starts_with(&format!("1 {unit} in ")), "{query}: {out}");
    }
}

#[test]
fn a_search_sees_what_was_inferred() {
    let dir = Dir::new("reason");
    let sub = "http://www.w3.org/2000/01/rdf-schema#subPropertyOf";
    let data = dir.file(
        "data.nt",
        &format!("<urn:p> <{sub}> <urn:q> .\n<urn:a> <urn:p> \"fox\" .\n"),
    );
    let query = format!("{PREFIX} SELECT ?s {{ ?s <urn:q> ?t . ?t text:matches \"fox\" }}");
    let mut args = vec!["query", &data, "ntriples", &query, "--format", "tsv"];
    assert_eq!(print(&args), "?s\n");
    args.extend(["--reason", "rdfs"]);
    assert_eq!(print(&args), "?s\n<urn:a>\n");
}

/// `VERSION` chooses the rules of the language, here for a number that is not one.
#[test]
fn a_query_keeps_its_version() {
    let dir = Dir::new("version");
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    let more = format!("<urn:a> <urn:q> \"many\"^^<{integer}> .\n");
    let data = dir.file("data.nq", &(DATA.to_owned() + &more));
    for (form, row) in [
        ("SELECT ?s", "?s\n<urn:a>\n"),
        ("CONSTRUCT { ?s <urn:x> ?s }", "<urn:a> <urn:x> <urn:a> .\n"),
    ] {
        for (version, found) in [("1.1", true), ("1.2", false)] {
            let query = format!(
                "VERSION \"{version}\" {PREFIX} {form} WHERE {{
                    ?s <urn:p> ?t ; <urn:q> ?n . ?t text:matches \"fox\" FILTER(!?n) }}"
            );
            let out = print(&["query", &data, "nquads", &query, "--format", "tsv"]);
            assert_eq!(out == row, found, "{query}: {out}");
        }
    }
}

#[test]
fn a_saved_index_and_a_table_are_searched_too() {
    let dir = Dir::new("stores");
    let data = dir.file("data.nq", DATA);
    let index = dir.path("index");
    assert_eq!(run(&["save", &data, "nquads", &index]).0, 0);
    let query =
        format!("{PREFIX} SELECT ?s {{ GRAPH ?g {{ ?s ?p ?t . ?t text:matches \"red\" }} }}");
    let out = print(&["query-mmap", &index, &query, "--format", "tsv"]);
    assert_eq!(out, "?s\n<urn:c>\n");

    #[cfg(feature = "tabular")]
    {
        let table = dir.file("animals.csv", "id,name\n1,red fox\n2,blue whale\n");
        let query = format!("{PREFIX} SELECT ?t {{ ?s ?p ?t . ?t text:matches \"whale\" }}");
        let out = print(&["tabular", &table, "--query", &query, "--format", "tsv"]);
        assert_eq!(out, "?t\n\"blue whale\"\n");
    }
}

/// The index takes time and memory, so only a query that searches makes one.
#[test]
fn only_a_search_makes_an_index() {
    let dir = Dir::new("index");
    let data = dir.file("data.nq", DATA);
    for (query, made) in [
        ("SELECT * { ?s ?p ?t }", false),
        ("SELECT * { ?s ?p ?t . ?t text:matches \"fox\" }", true),
    ] {
        let query = format!("{PREFIX} {query}");
        let (code, _, err) = run(&["query", &data, "nquads", &query]);
        assert_eq!(
            (code, err.contains("indexed the texts")),
            (0, made),
            "{err}"
        );
    }
}

#[test]
fn a_malformed_search_is_an_error() {
    let dir = Dir::new("malformed");
    let data = dir.file("data.nq", DATA);
    let query = format!("{PREFIX} SELECT * {{ ?t text:matches ?u }}");
    let (code, out, err) = run(&["query", &data, "nquads", &query]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("query error: text: "), "{err}");
}

/// The rewriting for OWL 2 QL works on the triples of the query and knows no other sources.
#[cfg(feature = "ql")]
#[test]
fn a_ql_query_gets_a_note() {
    let dir = Dir::new("ql");
    let data = dir.file("data.nq", DATA);
    for (query, noted) in [
        (
            "SELECT ?s { ?s <urn:p> ?t . ?t text:matches \"fox\" }",
            true,
        ),
        ("SELECT ?s { ?s <urn:p> ?t }", false),
    ] {
        let query = query.replace("text:matches", "<http://sparq.dev/text#matches>");
        let (_, _, err) = run(&["query", &data, "nquads", &query, "--reason", "ql"]);
        assert_eq!(err.contains("--reason ql can't"), noted, "{err}");
    }
}
