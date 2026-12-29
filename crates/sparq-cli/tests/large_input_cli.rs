//! Large N-Triples files are read in chunks on several threads. The graph, the error text and the
//! exit code are those of the streaming reader, also for redirected standard input.
#![cfg(unix)]

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Large enough for chunks, with few rows. The first line is short.
fn large() -> String {
    let long = "x".repeat(1 << 20);
    (0..10)
        .map(|i| format!("<urn:s{i}> <urn:q> _:b{i} .\n<urn:s{i}> <urn:p> \"{long}\" .\n"))
        .collect()
}

fn write(tag: &str, text: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!("large-input-cli-{tag}-{}.nt", std::process::id()));
    std::fs::write(&path, text).expect("write N-Triples fixture");
    path
}

fn count_rows(path: &str, threads: &str, stdin: Stdio) -> Output {
    let count = "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }";
    Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .args(["query", path, "ntriples", count, "--format", "csv"])
        .env("RAYON_NUM_THREADS", threads)
        .stdin(stdin)
        .output()
        .expect("spawning sparq-cli")
}

/// The output for standard input that is redirected from `file`, with its cursor at `offset`.
fn redirected(path: &Path, threads: &str, offset: u64) -> Output {
    let mut file = File::open(path).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    count_rows("/dev/stdin", threads, file.into())
}

/// The output for the text of `path` through a pipe, which only the reader can load.
fn piped(path: &Path, threads: &str) -> Output {
    let mut cat = Command::new("cat")
        .arg(path)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = count_rows("/dev/stdin", threads, cat.stdout.take().unwrap().into());
    let _ = cat.wait();
    output
}

fn rows(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    stdout.split_whitespace().last().unwrap().to_owned()
}

#[test]
fn redirected_standard_input_loads_as_through_the_reader() {
    let text = large();
    let path = write("redirected", &text);
    assert_eq!(rows(&redirected(&path, "3", 0)), "20");
    // Reading the file anew would include the row already consumed by the caller.
    let second = text.find('\n').unwrap() as u64 + 1;
    for threads in ["1", "3"] {
        assert_eq!(rows(&redirected(&path, threads, second)), "19");
        assert_eq!(rows(&redirected(&path, threads, text.len() as u64)), "0");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn invalid_large_files_keep_the_error_and_the_exit_code() {
    let invalid = "<urn:s> <urn:p> .\n";
    for (tag, text) in [
        ("small", invalid.to_owned()),
        ("first", format!("{invalid}{}", large())),
        ("last", format!("{}{invalid}", large())),
    ] {
        let path = write(tag, &text);
        // Use the reader itself as the reference. Two CLI paths could both
        // lose the same part of the diagnostic.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap();
        let message = pool.install(|| {
            sparq_core::Graph::load_reader_parallel(text.as_bytes(), "ntriples")
                .err()
                .unwrap()
        });
        for (name, output) in [
            ("/dev/stdin", piped(&path, "3")),
            ("/dev/stdin", redirected(&path, "3", 0)),
            (
                path.to_str().unwrap(),
                count_rows(path.to_str().unwrap(), "3", Stdio::null()),
            ),
        ] {
            assert_eq!(output.status.code(), Some(1), "{tag} {name}");
            assert!(output.stdout.is_empty(), "{tag} {name}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                stderr,
                format!("error loading {name}: {message}\n"),
                "{tag}"
            );
        }
        std::fs::remove_file(path).unwrap();
    }
}
