//! The exit codes and the output of `sparq-bench` that scripts rely on.

use std::process::Command;

fn run(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-bench"))
        .args(args)
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.code(), String::from_utf8(text).unwrap())
}

#[test]
fn diff_fails_if_the_answers_differ() {
    let data = std::env::temp_dir().join(format!("sparq-bench-diff-{}.ttl", std::process::id()));
    std::fs::write(&data, "<http://ex/a> <http://ex/v> \"one\" .").unwrap();
    let diff = |query| run(&["diff", data.to_str().unwrap(), query]);

    let (code, text) = diff("CONSTRUCT WHERE { ?s ?p ?o }");
    assert_eq!(
        (code, text.as_str()),
        (Some(0), "sparq=1 oxi=1 match=true\n")
    );
    // Class `cross-family-eq-type-error` of bench/differential-divergences.json.
    let (code, text) = diff("SELECT * { ?s ?p ?o FILTER(?o != 1) }");
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.starts_with("sparq=0 sparq_count=0 oxi=1 match=false\n"),
        "{text}"
    );
    std::fs::remove_file(&data).unwrap();
}

/// An ASK counts as its row, as in `sparq-cli bench … count`.
#[test]
fn bench_corpus_reports_both_answers_of_an_ask() {
    let dir = std::env::temp_dir().join(format!("sparq-bench-corpus-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_string()
    };
    let data = file("data.nt", "<http://ex/a> <http://ex/v> \"one\" .\n");
    file("no.rq", "ASK { ?s ?p 2 }");
    file("yes.rq", "ASK { ?s ?p ?o }");
    let (code, text) = run(&["bench-corpus", &data, "nt", dir.to_str().unwrap(), "1"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("no\t0\t") && text.contains("yes\t1\t"),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A run with another scale than the one asked for looks like a valid result.
#[test]
fn arguments_that_cannot_be_read_are_refused() {
    for args in [
        &["--scale", "5k"] as &[&str],
        &["--scale", "5", "--iters"],
        &["dump", "2_000", "/dev/null"],
        &["update-fuzz", "--seed-count", "-1"],
        &["compare", "--scale", "5"],
    ] {
        let (code, text) = run(args);
        assert_eq!(code, Some(2), "{args:?}: {text}");
        assert!(text.starts_with("error: "), "{args:?}: {text}");
    }
}

#[test]
fn the_comparison_reads_its_scale() {
    let (code, text) = run(&["--scale", "50", "--iters", "1"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("50 entities") && text.contains("queries agree"),
        "{text}"
    );
}

/// The comparison starts one process per engine, and has both datasets in memory by then.
#[test]
fn the_memory_of_an_engine_is_its_own() {
    let large = vec![1u8; 256 << 20];
    let (code, text) = run(&["--mem", "sparq", "--scale", "10"]);
    assert_eq!(code, Some(0), "{text}");
    let peak: usize = text.split_whitespace().next().unwrap().parse().unwrap();
    assert!(peak < large.len() / 2, "{peak} bytes");
}
