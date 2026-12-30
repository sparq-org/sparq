//! Runs the `requests` fixtures of `crates/sparq-e2ee-ng/tests/fixtures` against the client. Their
//! format, and where the expected values come from, is in the README there.

mod common;

use common::{rows, unlimited, World};
use serde_json::Value;
use sparq_e2ee_sync::MemoryStore;
use std::fs;
use std::path::Path;

fn load(path: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sparq-e2ee-ng/tests/fixtures");
    let text = fs::read(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_slice(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn request_fixtures() {
    let manifest = load("manifest.json");
    let files = manifest["classes"]["requests"].as_array().unwrap();
    assert!(!files.is_empty());
    for path in files {
        let fixture = load(path.as_str().unwrap());
        for case in fixture["cases"].as_array().unwrap() {
            let mut client = World::new(1).open(MemoryStore::default(), 0);
            let refused = if let Some(query) = case["query"].as_str() {
                client.query(query, &unlimited()).map(|_| ()).err()
            } else {
                let update = case["update"].as_str().unwrap();
                client.update(update, &unlimited()).map(|_| ()).err()
            };
            println!("{case}: {refused:?}");
            // For the reason that the clause gives, and not because it does not parse.
            let refused = refused.map(|e| e.to_string());
            match case["expect"].as_str().unwrap() {
                "evaluated" => assert_eq!(refused, None, "{case}"),
                "refused" => {
                    let because = refused.unwrap_or_else(|| panic!("{case}"));
                    let known = ["SERVICE", "LOAD"]
                        .iter()
                        .any(|word| because.contains(word));
                    assert!(known, "{case}: {because}");
                    assert!(rows(&client).is_empty(), "{case}");
                }
                other => panic!("{other}"),
            }
        }
    }
}
