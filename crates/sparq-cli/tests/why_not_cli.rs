//! `why-not` prints the part of a query that keeps an answer out.
#![cfg(feature = "why-not")]

use std::process::Command;

const DATA: &str = "
    @prefix : <urn:ex:> .
    :alice :name \"Alice\" ; :age 17 .
    :bob :name \"Bob\" ; :age 40 .
";
const QUERY: &str = "PREFIX : <urn:ex:> SELECT ?person ?name {
    ?person :name ?name ; :age ?age FILTER(?age >= 18)
}";

fn why_not(args: &[&str]) -> (Option<i32>, String, String) {
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{}.ttl", std::thread::current().name().unwrap()));
    std::fs::write(&file, DATA).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .arg("why-not")
        .arg(&file)
        .args(args)
        .output()
        .unwrap();
    std::fs::remove_file(file).unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn the_reason_is_printed() {
    let rejected =
        "FILTER (?age >= 18) rejects every solution that reaches it, for example ?age = 17\n";
    for (query, values, expected) in [
        (QUERY, &["?name=\"Alice\""][..], rejected),
        (QUERY, &["person = :alice", "?name=\"Alice\""], rejected),
        (
            QUERY,
            &["?name=\"Bob\""],
            "The query returns this answer.\n",
        ),
        (
            QUERY,
            &[],
            "The query returns answers. Give values of the one that you miss.\n",
        ),
        (
            "ASK { ?s <urn:ex:nam> \"Bob\" }",
            &[],
            "nothing matches ?s <urn:ex:nam> \"Bob\"; no triple has the predicate <urn:ex:nam>\n",
        ),
    ] {
        let (status, out, err) = why_not(&[&["turtle", query], values].concat());
        assert_eq!(status, Some(0), "{err}");
        assert_eq!(out, expected, "{query} {values:?}");
    }
}

#[test]
fn wrong_arguments_are_refused_before_the_data_is_read() {
    let remote = "SELECT * { SERVICE <urn:s> { ?s ?p ?o } }";
    for (args, status, message) in [
        (&["turtle"][..], 2, "usage: sparq-cli why-not"),
        (&["turtle", QUERY, "Alice"], 2, "write 'Alice' like this"),
        (
            &["turtle", QUERY, "?name=Alice"],
            2,
            "?name = Alice: not one term",
        ),
        (
            &["turtle", QUERY, "?name=1", "$name=2"],
            2,
            "?name has two values",
        ),
        (&["turtle", "SELECT", "?name=1"], 1, "query error"),
        (&["turtle", remote], 1, "SERVICE"),
    ] {
        let (code, out, err) = why_not(args);
        assert_eq!(code, Some(status), "{args:?} {err}");
        assert!(out.is_empty() && err.contains(message), "{args:?} {err}");
        assert_eq!(err.contains("loaded"), args.contains(&remote), "{err}");
    }
}
