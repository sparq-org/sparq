//! Check command exit codes and the log contract without depending on a JVM.

use std::process::{Command, Output};

fn fuzz() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-bench"));
    command.args(["fuzz", "0", "1", "ask", "--jena"]);
    for key in [
        "JENA_HOME",
        "SPARQ_FUZZ_DIVERGENCES",
        "SPARQ_FUZZ_COMPRESS",
        "SPARQ_FUZZ_MMAP",
        "SPARQ_FUZZ_DICTSPILL",
    ] {
        command.env_remove(key);
    }
    command
}

fn expect(output: Output, code: i32, messages: &[&str]) {
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(code), "{log}");
    for message in messages {
        assert!(log.contains(message), "missing {message:?} in {log}");
    }
}

#[test]
fn jena_requested_but_missing_is_a_setup_error() {
    expect(fuzz().output().unwrap(), 2, &["--jena", "JENA_HOME"]);
    expect(
        fuzz()
            .env("JENA_HOME", "no-such-distribution")
            .output()
            .unwrap(),
        2,
        &["--jena", "JENA_HOME"],
    );
}

#[cfg(unix)]
#[test]
fn one_answer_a_split_and_a_dead_worker_have_distinct_outcomes() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = std::env::temp_dir().join(format!("sparq-fake-jena-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    fs::create_dir(home.join("lib")).unwrap();
    let run = |reply: &str| {
        fuzz()
            .env("JENA_HOME", &home)
            .env("PATH", &home)
            .env("REPLY", reply)
            .output()
            .unwrap()
    };
    expect(run(""), 2, &["cannot launch java"]);
    let java = home.join("java");
    fs::write(
        &java,
        r#"#!/bin/sh
[ "$1" = "-cp" ] && [ "$2" = "$JENA_HOME/lib/*" ] || exit 2
case "$3" in */oracles/JenaOracle.java) ;; *) exit 2 ;; esac
read -r probe || exit 2
echo '{"id":0,"boolean":true}'
read -r request || exit 2
[ -n "$REPLY" ] || exit 9
printf '%s\n' "$REPLY"
"#,
    )
    .unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();

    // Both in-process engines answer true on seed 0.
    expect(
        run(r#"{"id":1,"unsupported":"test feature"}"#),
        0,
        &[
            "oxigraph_answered=1",
            "jena_unsupported=1",
            "agreed=1 single_oracle=1",
        ],
    );
    expect(
        run(r#"{"id":1,"boolean":false}"#),
        1,
        &[
            "UNREVIEWED-SPLIT seed=0",
            "oracle_split=1",
            "unreviewed_split=1",
            "FIRST FAILING CASE:",
            "category=ask",
            "--- query ---",
            "ASK WHERE",
            "--- graph ---",
            "@prefix ex:",
            "sparq: Boolean(true)",
            "oxigraph: Ok(Boolean(true))",
            "jena: Ok(Boolean(false))",
        ],
    );
    for failure in ["", "not JSON", r#"{"id":0,"boolean":true}"#] {
        expect(
            run(failure),
            1,
            &[
                "ENGINE-FAILURE seed=0 oracle=jena",
                "jena_unsupported=0 jena_failed=1",
                "agreed=0",
                "oracle_failure=1",
                "--- query ---",
                "--- graph ---",
            ],
        );
    }
    fs::remove_dir_all(home).unwrap();
}
