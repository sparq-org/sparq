//! The command `sparq-wrapper-gen`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const PEOPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/people.ttl");
const GENERATED: &str = include_str!("fixtures/people.rs");

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sparq-wrapper-gen")).args(args).output().unwrap()
}

/// An empty directory for one test.
fn directory(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn error(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// `fixtures/people.rs` is what `roundtrip.rs` compiles and uses.
#[test]
fn the_output_is_the_same_each_time() {
    let directory = directory("same");
    let file = directory.join("people.rs");
    let args = [PEOPLE, "--output", file.to_str().unwrap()];
    for _ in 0..2 {
        assert!(run(&args).status.success());
        assert!(fs::read_to_string(&file).unwrap() == GENERATED);
        let printed = run(&[PEOPLE]);
        assert!(printed.status.success() && printed.stdout == GENERATED.as_bytes());
    }
    // A file with the right text isn't written again.
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    let written = fs::metadata(&file).unwrap().modified().unwrap();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    assert!(run(&args).status.success());
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
}

#[test]
fn a_failure_leaves_the_output_as_it_was() {
    let directory = directory("failure");
    let file = directory.join("types.rs");
    fs::write(&file, "as it was").unwrap();
    let shapes = directory.join("shapes.ttl");
    let output = ["--output", file.to_str().unwrap(), shapes.to_str().unwrap()];
    let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> .";
    for (text, reason) in [
        ("ex:S a sh:NodeShape", "shapes.ttl: "),
        ("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:minCount \"x\" ] .", "is ill-formed"),
        ("ex:S ex:p ex:o .", "there is no node shape"),
        ("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:minCount 1 ; sh:maxCount 0 ] .", "can conform"),
        ("ex:S a sh:NodeShape ; sh:property [ sh:path ex:p ; sh:pattern \"x\" ] .", "sh:pattern"),
    ] {
        fs::write(&shapes, format!("{prefixes} {text}")).unwrap();
        let error = error(&run(&output));
        assert!(error.starts_with("sparq-wrapper-gen: ") && error.contains(reason), "{error}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "as it was");
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
    }
    // The last one is allowed on request.
    let mut allowed = output.to_vec();
    allowed.push("--allow-unchecked");
    assert!(run(&allowed).status.success());
    assert!(fs::read_to_string(&file).unwrap().contains("Not checked: `sh:pattern`."));
    // A directory can't become a file.
    let place = directory.join("place");
    fs::create_dir(&place).unwrap();
    error(&run(&["-o", place.to_str().unwrap(), PEOPLE]));
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 3);
}

/// Each file has its own blank nodes and base, and one can say something about the shapes of
/// another.
#[test]
fn several_files_are_one_graph() {
    let directory = directory("several files");
    let prefix = "@prefix sh: <http://www.w3.org/ns/shacl#> .";
    let (first, second) = (directory.join("a.ttl"), directory.join("b.ttl"));
    fs::write(&first, format!("{prefix} <#S> sh:property _:p . _:p sh:path <#one> .")).unwrap();
    let base = format!("file://{}#S", first.to_str().unwrap().replace(' ', "%20"));
    let more = format!("<{base}> a sh:NodeShape ; sh:codeIdentifier \"T\" ; sh:property _:p . _:p sh:path <#two> .");
    fs::write(&second, format!("{prefix} {more}")).unwrap();
    let output = run(&[first.to_str().unwrap(), second.to_str().unwrap()]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(&format!("/// The shape `<{base}>`.")), "{text}");
    for part in ["pub struct T {", "a.ttl#one>`\n    pub one:", "b.ttl#two>`\n    pub two:"] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

#[test]
fn wrong_arguments_are_explained() {
    for (args, reason) in [
        (&[][..], "no shapes file is given"),
        (&["--output"], "--output needs a file"),
        (&["--wrong", PEOPLE], "unknown option --wrong"),
        (&["/no/such/file.ttl"], "/no/such/file.ttl: "),
    ] {
        let error = error(&run(args));
        assert!(error.contains(reason), "{error}");
    }
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().contains("Usage: sparq-wrapper-gen"));
}
