//! The broker must not link the query engine, the store or the CRDT (design §7).

use std::process::Command;

fn cargo(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO"))
        .args(args)
        .arg("--locked")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo runs");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?} failed: {err}");
    String::from_utf8(out.stdout).expect("cargo prints UTF-8")
}

/// Of this workspace, the broker links the protocol crate and nothing else.
#[test]
fn the_protocol_crate_is_the_only_workspace_dependency() {
    let tree = cargo(&[
        "tree",
        "-p",
        "sparq-e2ee-ng-broker",
        "--all-features",
        "-e",
        "normal,build",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]);
    let mut ours: Vec<&str> = tree
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| name.starts_with("sparq"))
        .collect();
    ours.sort();
    ours.dedup();
    assert_eq!(ours, ["sparq-e2ee-ng", "sparq-e2ee-ng-broker"], "{tree}");
}

/// The broker is opt-in: no other member uses it except in tests, and a plain
/// `cargo build` leaves it out.
#[test]
fn nothing_else_brings_the_broker_in() {
    let root = "--manifest-path=../../Cargo.toml";
    let meta = cargo(&["metadata", root, "--no-deps", "--format-version", "1"]);
    // Whether a member depends on it, other than for its tests.
    let used = |name: &str| {
        let entry = format!(r#""name":"{name}","source":"#);
        let mut uses = meta.split(&entry).skip(1);
        uses.any(|rest| !rest.split_once('}').unwrap().0.contains(r#""kind":"dev""#))
    };
    assert!(used("sparq-e2ee-ng"), "the broker itself uses this one");
    assert!(!used("sparq-e2ee-ng-broker"));
    let defaults = meta
        .split(r#""workspace_default_members":["#)
        .nth(1)
        .unwrap();
    let defaults = defaults.split(']').next().unwrap();
    assert!(defaults.contains("sparq-core"));
    assert!(!defaults.contains("sparq-e2ee-ng-broker"));
}
