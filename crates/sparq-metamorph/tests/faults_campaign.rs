use sparq_metamorph::{
    from_jsonl, generate_case, run_window, to_jsonl, validate_entry, BugClass, ConfirmationStatus,
    FoundBug, OracleKind,
};
use std::process::Command;

fn bug() -> FoundBug {
    FoundBug {
        id: "finding-one".into(),
        engine: "test".into(),
        engine_version: "example".into(),
        oracle: OracleKind::Norec,
        seed: None,
        query: "SELECT * WHERE {}".into(),
        data_ref: String::new(),
        classification: BugClass::WrongResult,
        summary: "Missing solution".into(),
        upstream_issue: "https://tracker.example/issues/7".into(),
        confirmation: ConfirmationStatus::Reported,
        notes: None,
    }
}

#[test]
fn issue_links_need_a_valid_http_host() {
    let mut entry = bug();
    for url in [
        "https://",
        "ftp://tracker.example/issue/7",
        "http:///issue",
        "http://:8080",
        "https://example.org/bad path",
        "http://host:invalid",
    ] {
        entry.upstream_issue = url.into();
        let message = validate_entry(&entry).unwrap_err().to_string();
        assert!(message.contains("upstream_issue") && message.contains("finding-one"));
    }
    for url in ["HTTP://example.org/42", "https://[::1]:8080/issue/1"] {
        entry.upstream_issue = url.into();
        validate_entry(&entry).unwrap();
    }
}

#[test]
fn duplicate_identifiers_abort_writes() {
    let mut second = bug();
    second.engine = "other".into();
    assert!(to_jsonl(&[bug(), second]).is_err());
}

#[test]
fn duplicate_identifiers_abort_reads() {
    let line = to_jsonl(&[bug()]).unwrap();
    let err = from_jsonl(&line.repeat(2)).unwrap_err();
    assert!(err.to_string().contains("finding-one"));
}

#[test]
fn a_blank_ledger_record_reports_its_line() {
    let line = to_jsonl(&[bug()]).unwrap();
    let err = from_jsonl(&format!("{line} \n")).unwrap_err();
    assert!(err.to_string().contains("line 2"));
    assert!(from_jsonl("").unwrap().is_empty());
}

#[test]
fn a_summary_fits_on_one_line() {
    let mut entry = bug();
    entry.summary = "first\nsecond".into();
    assert!(validate_entry(&entry).is_err());
}

#[test]
fn last_seed_is_checked_once() {
    let mut out = Vec::new();
    let report = run_window(u64::MAX, 1, false, &mut out).unwrap();
    assert_eq!(report.start, u64::MAX);
    assert_eq!(report.checked, 1);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("18446744073709551615..18446744073709551616"));
}

#[test]
fn invalid_window_fails_before_running_any_seed() {
    let mut out = Vec::new();
    let err = run_window(u64::MAX, 2, true, &mut out).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(out.is_empty());
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_metamorph-driver"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn driver_distinguishes_usage_empty_and_passing_windows() {
    assert_eq!(run(&["bad", "1"]).status.code(), Some(2));
    assert_eq!(run(&["2", "0"]).status.code(), Some(1));
    assert_eq!(run(&["2", "1"]).status.code(), Some(0));
}

#[test]
fn injected_failure_can_be_replayed_from_the_log() {
    let failure = run(&["7", "1", "--inject-filter-drops-row"]);
    assert_eq!(failure.status.code(), Some(1));
    let log = String::from_utf8(failure.stdout).unwrap();
    let args = log
        .lines()
        .find_map(|line| {
            line.strip_prefix("replay: cargo run -p sparq-metamorph --bin metamorph-driver -- ")
        })
        .unwrap();
    let replay = run(&args.split_whitespace().collect::<Vec<_>>());
    assert_eq!(replay.status.code(), Some(1));
    assert_eq!(replay.stdout, log.as_bytes());
}

#[test]
fn generated_cases_include_each_kind_of_object_and_filter() {
    let mut predicates = String::new();
    let mut data = String::new();
    for seed in 0..200 {
        let case = generate_case(seed);
        predicates.push_str(&case.predicate);
        predicates.push('\n');
        for line in case
            .data_ntriples
            .lines()
            .filter(|line| line.contains("<http://example.org/v>"))
        {
            data.push_str(line);
            data.push('\n');
        }
    }
    for kind in [
        "#integer>",
        "#decimal>",
        "#double>",
        "\"str",
        "@fr",
        "#boolean>",
        "<http://example.org/o",
    ] {
        assert!(data.contains(kind), "{kind}");
    }
    assert!(predicates.lines().any(|p| p.starts_with("?v < ")));
    for atom in [
        "?v < ",
        "?v = ",
        "?v >= ",
        "?w < ",
        "BOUND(?w)",
        "?v + ",
        "COALESCE(?w,",
        " && ",
        " || ",
    ] {
        assert!(predicates.contains(atom), "{atom}");
    }
}

#[test]
fn seed_zero_replays_the_optional_bindings() {
    let case = generate_case(0);
    assert!(!case
        .data_ntriples
        .contains("<http://example.org/s0> <http://example.org/w>"));
    assert!(case
        .data_ntriples
        .contains("<http://example.org/s1> <http://example.org/w> \"9\""));
}

#[test]
fn injected_window_reports_each_seed_and_the_right_oracle() {
    let mut out = Vec::new();
    let report = run_window(0, 1, true, &mut out).unwrap();
    assert_eq!(report.tlp_violations, 1);
    assert_eq!(report.norec_violations, 0);
    out.clear();
    run_window(7, 2, true, &mut out).unwrap();
    let log = String::from_utf8(out).unwrap();
    assert!(log.contains("VIOLATION seed=8 oracle=tlp"));
}

#[test]
fn driver_explains_an_invalid_window() {
    let result = run(&["18446744073709551615", "2"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8(result.stderr)
        .unwrap()
        .contains("seed window"));
}
