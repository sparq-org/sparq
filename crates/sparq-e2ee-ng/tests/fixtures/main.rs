//! Runs the fixtures for the draft `site/specs/e2ee-sparql.typ` against this crate. Their format,
//! and where the expected values come from, is in the README beside this file.
//!
//! `UPDATE_FIXTURES=1 cargo test -p sparq-e2ee-ng --features crdt --test fixtures` seals the
//! descriptions again after a change.
#![cfg(feature = "crdt")]

mod capabilities;
mod objects;
mod record;
mod replay;
mod seal;

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn load(path: &str) -> Value {
    let text = fs::read(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

pub fn text(value: &Value) -> &str {
    let text = value.as_str();
    text.unwrap_or_else(|| panic!("{value} is not a string"))
}

pub fn number(value: &Value) -> u64 {
    let number = value.as_u64();
    number.unwrap_or_else(|| panic!("{value} is not a number"))
}

pub fn list(value: &Value) -> &[Value] {
    let list = value.as_array();
    list.unwrap_or_else(|| panic!("{value} is not a list"))
}

pub fn texts(value: &Value) -> Vec<&str> {
    list(value).iter().map(text).collect()
}

/// A member that can be left out.
pub fn maybe<'a, T>(value: &'a Value, read: impl FnOnce(&'a Value) -> T) -> Option<T> {
    (!value.is_null()).then(|| read(value))
}

fn fixtures(class: &str) -> Vec<Value> {
    let files = load("manifest.json");
    let files = texts(&files["classes"][class]);
    files.into_iter().map(load).collect()
}

/// What was generated for a fixture, after checking that it belongs to its description.
fn generated(fixture: &Value, seal: impl FnOnce(&Value) -> Value) -> Value {
    let path = format!("{}.sealed.json", text(&fixture["id"]));
    let sealed = seal(fixture);
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        let text = serde_json::to_string_pretty(&sealed).unwrap();
        fs::write(root().join(&path), text + "\n").unwrap();
    }
    let stored = load(&path);
    assert!(stored == sealed, "{path} is not what the description says");
    stored
}

#[test]
fn the_manifest_lists_every_fixture() {
    let manifest = load("manifest.json");
    let classes = manifest["classes"].as_object().unwrap();
    for (class, files) in classes {
        let listed: BTreeSet<String> = texts(files).into_iter().map(String::from).collect();
        assert_eq!(listed.len(), list(files).len());
        let files = fs::read_dir(root().join(class)).unwrap();
        let files = files.map(|f| format!("{class}/{}", f.unwrap().file_name().to_str().unwrap()));
        let files: BTreeSet<_> = files.filter(|f| !f.ends_with(".sealed.json")).collect();
        assert_eq!(files, listed);
        for path in listed {
            let fixture = load(&path);
            assert_eq!(format!("{}.json", text(&fixture["id"])), path);
            assert!(!text(&fixture["why"]).is_empty());
            assert!(!list(&fixture["requirements"]).is_empty());
        }
    }
}

/// Says what a relay must not offer or claim, so there is nothing to run.
const NOT_TESTABLE: &str = "RL-4";

/// Each clause that a fixture names is in the draft, and the ones that this crate or the
/// broker implements are covered.
#[test]
fn the_fixtures_cover_the_draft() {
    let draft = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/specs/e2ee-sparql.typ");
    let draft = fs::read_to_string(draft).unwrap();
    let clauses = draft.lines().filter_map(|line| {
        let (id, by) = line.strip_prefix("#req(\"")?.split_once("\", ")?;
        Some((id, by.trim_end_matches(")[")))
    });
    let clauses: Vec<_> = clauses.collect();
    let manifest = load("manifest.json");
    let classes = manifest["classes"].as_object().unwrap().keys();
    let named: BTreeSet<String> = classes
        .flat_map(|class| fixtures(class))
        .flat_map(|f| {
            texts(&f["requirements"])
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect();
    for id in &named {
        assert!(clauses.iter().any(|(known, _)| known == id), "{id}");
    }
    let missing = clauses
        .iter()
        .filter(|(id, by)| ["ng", "broker"].contains(by) && !named.contains(*id));
    let missing: Vec<_> = missing.map(|(id, _)| *id).collect();
    assert_eq!(missing, [NOT_TESTABLE], "clauses without a fixture");
}
