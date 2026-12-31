//! `reason --profile[=N]`: per-rule cost on stderr, without touching the closure or stdout.
//! The feature-off half of the contract is in `error_paths_cli.rs`.
#![cfg(feature = "reason-profile")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const DATA: &str = "\
<http://ex/p> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#TransitiveProperty> .
<http://ex/p> <http://www.w3.org/2000/01/rdf-schema#domain> <http://ex/Node> .
<http://ex/a> <http://ex/p> <http://ex/b> .
<http://ex/b> <http://ex/p> <http://ex/c> .
<http://ex/c> <http://ex/p> <http://ex/d> .
<http://ex/d> <http://ex/p> <http://ex/e> .
";

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sparq-cli"))
        .args(args)
        .output()
        .expect("spawning sparq-cli");
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn scratch(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reason-profile-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("data.nt"), DATA).unwrap();
    dir
}

/// The report's rows as `(derived, fired, rule)`.
fn rows(stderr: &str) -> Vec<(usize, usize, String)> {
    stderr
        .lines()
        .skip_while(|l| !l.starts_with("rule costs, top "))
        .skip(2)
        .map_while(|l| {
            let mut cells = l.split_whitespace();
            let derived = cells.next()?.parse().ok()?;
            let fired = cells.next()?.parse().ok()?;
            cells.next()?.parse::<f64>().ok()?;
            Some((derived, fired, cells.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

#[test]
fn reports_the_costliest_rules_and_keeps_the_closure() {
    let dir = scratch("owl");
    let data = dir.join("data.nt");
    let (plain, profiled) = (dir.join("plain.nt"), dir.join("profiled.nt"));
    let [data, plain, profiled] = [&data, &plain, &profiled].map(|p| p.to_str().unwrap());

    let (code, _, stderr) = run(&["reason", data, "ntriples", "owl", plain]);
    assert_eq!(code, Some(0));
    assert!(!stderr.contains("rule costs"), "{stderr}");
    // The flag is accepted anywhere, so it does not shift the output path.
    let started = Instant::now();
    let (code, stdout, stderr) = run(&["reason", "--profile=1", data, "ntriples", "owl", profiled]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "");
    assert_eq!(
        std::fs::read(plain).unwrap(),
        std::fs::read(profiled).unwrap()
    );
    let rounds: Vec<_> = stderr.lines().filter_map(|l| l.strip_prefix("  round ")).collect();
    let words: Vec<_> = rounds[0].split([' ', '(']).collect();
    assert_eq!(words[..2], ["1:", &format!("+{}", words[4])], "{stderr}");
    // One line a second at most.
    assert!(rounds.len() as u64 <= 1 + started.elapsed().as_secs(), "{stderr}");
    let rows = rows(&stderr);
    assert_eq!(rows.len(), 2, "one rule and the remainder: {stderr}");
    // Five nodes have ten ordered pairs, four of them asserted.
    assert_eq!((rows[0].0, rows[0].2.as_str()), (6, "prp-trp"));
    // The remainder is the domain typing of a, b, c and d.
    assert_eq!(rows[1].0, 4);
    assert!(rows[1].2.ends_with("more)"), "{stderr}");
}

#[test]
fn default_shows_every_rule_of_a_small_run() {
    let dir = scratch("rdfs");
    let data = dir.join("data.nt");
    let (code, stdout, stderr) = run(&[
        "reason",
        data.to_str().unwrap(),
        "ntriples",
        "rdfs",
        "--profile",
    ]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "10 triples after rdfs reasoning\n");
    assert_eq!(rows(&stderr)[0], (4, 4, "rdfs2 / prp-dom".to_string()));
}

#[test]
fn unsupported_profiles_and_counts_are_usage_errors() {
    let dir = scratch("errors");
    let data = dir.join("data.nt");
    let data = data.to_str().unwrap();
    let (code, _, stderr) = run(&["reason", data, "ntriples", "n3", "--proof", "--profile"]);
    assert_eq!(code, Some(2));
    assert!(
        stderr.contains("covers the rdfs and owl profiles"),
        "{stderr}"
    );
    for bad in ["--profile=0", "--profile=x", "--profile="] {
        let (code, _, stderr) = run(&["reason", data, "ntriples", "owl", bad]);
        assert_eq!(code, Some(2), "{bad}: {stderr}");
        assert!(stderr.contains("expected a positive number"), "{stderr}");
    }
}
