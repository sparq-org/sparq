//! (sq-vczh2, epic sq-2m6zm) The `terse <terse-query>` subcommand end-to-end.
//!
//! Spawns the *built* `sparq-cli` binary (via `CARGO_BIN_EXE_sparq-cli`, the same mechanism as
//! `dump_cli.rs` / `hdt_cli.rs`). The `terse` subcommand lives behind the opt-in `terse` feature,
//! so this whole file compiles and runs only under it:
//! `cargo test -p sparq-cli --features terse`.
#![cfg(feature = "terse")]

use std::io::Write;
use std::process::{Command, Stdio};

/// (exit code, stdout, stderr) from the built binary.
fn run3(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .args(args)
        .output()
        .expect("spawning sparq-cli");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// `terse` with a `K:<name>` keyword expands it to the canonical IRI and echoes the expansion —
/// the actual transpiler runs (not a stub).
#[test]
fn keyword_expands_to_canonical_sparql() {
    let (code, out, err) = run3(&["terse", "SELECT ?s WHERE { ?s K:derivedFrom ?o }"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(
        out.contains("<http://www.w3.org/ns/prov#wasDerivedFrom>"),
        "canonical SPARQL should carry the expanded IRI: {out}"
    );
    assert!(out.contains("\"keyword\":\"derivedFrom\""), "{out}");
    assert!(out.contains("\"legendVersion\":\"pkg-keywords/v1\""), "{out}");
    // No V() in the query.
    assert!(out.contains("\"resolutions\":[]"), "{out}");
}

/// Canonical SPARQL with no terse token round-trips unchanged with empty keywords.
#[test]
fn identity_passthrough() {
    let (code, out, err) = run3(&["terse", "SELECT ?s WHERE { ?s ?p ?o }"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("SELECT ?s WHERE { ?s ?p ?o }"), "{out}");
    assert!(out.contains("\"keywords\":[]"), "{out}");
}

/// An unknown keyword is a loud failure (non-zero exit, message on stderr) — never a silent guess.
#[test]
fn unknown_keyword_loud_fails() {
    let (code, out, err) = run3(&["terse", "SELECT ?s WHERE { ?s K:bogus ?o }"]);
    assert_eq!(code, 2, "stdout: {out}");
    assert!(err.contains("unknown keyword"), "stderr: {err}");
}

/// A `V("phrase")` construct loud-fails without data, and without the `terse-vectors` feature.
#[test]
fn v_construct_without_data_loud_fails() {
    let (code, out, err) = run3(&["terse", "SELECT ?s WHERE { ?s ?p V(\"some concept\") }"]);
    assert_eq!(code, 2, "stdout: {out}");
    assert!(err.contains("vectors"), "stderr: {err}");
}

/// `terse -` reads the query from stdin (so a shell-hostile query can be piped).
#[test]
fn reads_query_from_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .args(["terse", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawning sparq-cli");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"SELECT ?s WHERE { ?s K:type ?o }")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code().unwrap_or(-1), 0);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"),
        "{stdout}"
    );
}

/// `V("phrase")` with a data file, an index directory, and the vectors of an index directory.
#[cfg(feature = "terse-vectors")]
#[test]
fn phrases_become_entities_of_the_given_data() {
    use sparq_core::Graph;
    use sparq_vectors::store::VectorStore;

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("sparq-terse-cli-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = |name: &str| dir.0.join(name).to_str().unwrap().to_owned();
    let (file, index) = (path("data.ttl"), path("index"));
    let (store, vectors) = (path("terms.spqv"), path("vectors.json"));

    let label = "<http://www.w3.org/2000/01/rdf-schema#label>";
    let data = ["cat", "dog"].map(|name| format!("<http://e/{name}> {label} \"{name}\" .\n"));
    std::fs::write(&file, data.concat()).unwrap();
    let parsed = Graph::load_str(&data.concat(), "turtle").unwrap();
    let graph = Graph::open_or_create(index.as_ref(), &parsed).unwrap();
    let mut built = VectorStore::create(&store, 2)
        .unwrap()
        .with_fingerprint(&graph);
    for (name, vector) in [("cat", [1.0, 0.1]), ("dog", [0.1, 1.0])] {
        let iri = oxrdf::NamedNode::new(format!("http://e/{name}")).unwrap();
        built
            .put(graph.id_of(&iri.into()).unwrap(), &vector)
            .unwrap();
    }
    built.finalize().unwrap();
    drop(graph);
    std::fs::write(&vectors, r#"{"kitten": [0.9, 0.2]}"#).unwrap();

    let ask = |phrase: &str| format!("ASK {{ ?s ?p V(\"{phrase}\") }}");
    let (cat, kitten) = (ask("Cat"), ask("kitten"));
    let in_file: &[&str] = &[&file, "turtle"];
    let in_index: &[&str] = &[&index];
    let with_vectors: &[&str] = &[&index, "--vectors", &store, &vectors];
    for (query, data, method) in [
        (&cat, in_file, "lexical"),
        (&cat, in_index, "lexical"),
        (&cat, with_vectors, "lexical"),
        (&kitten, with_vectors, "vector"),
    ] {
        let (code, out, err) = run3(&[&["terse", query], data].concat());
        assert_eq!(code, 0, "{data:?}: {err}");
        assert!(out.contains("ASK { ?s ?p <http://e/cat> }"), "{out}");
        assert!(out.contains(&format!("\"method\":\"{method}\"")), "{out}");
    }
    for (data, message) in [
        (in_file, "no vector store"),
        (&[&index, "--vectors", &store], "unexpected arguments"),
        (
            &[&file, "turtle", "--vectors", &store, &vectors],
            "index directory",
        ),
        (&[&index, "--vectors", &vectors, &vectors], "truncated"),
        (&[&index, "--vectors", &store, &store], "terms.spqv"),
    ] {
        let (code, _, err) = run3(&[&["terse", &kitten], data].concat());
        assert_eq!(code, 2, "{data:?}: {err}");
        assert!(err.to_lowercase().contains(message), "{data:?}: {err}");
    }
}
