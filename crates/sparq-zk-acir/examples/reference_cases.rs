//! Opt-in synthetic workload for the unaudited direct ACIR benchmark.
//! Emit only fixtures whose complete released answers match hand-derived RDF.
#[path = "../tests/fixture/mod.rs"]
pub mod fixture;

use fixture::Fixture;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_zk_query::{answer::Answer, statement, Error};

const STOCK: &str = r#"<urn:a> <urn:part> <urn:red> .
<urn:b> <urn:part> <urn:red> .
<urn:c> <urn:part> <urn:blue> .
<urn:a> <urn:bin> "north" .
<urn:c> <urn:bin> "south" .
"#;

fn cases() -> Vec<(&'static str, &'static str, Answer)> {
    let red = Some("<urn:red>".parse().unwrap());
    let blue = Some("<urn:blue>".parse().unwrap());
    vec![
        (
            "stock-bag",
            "SELECT ?part WHERE { ?item <urn:part> ?part } ORDER BY ?part",
            Answer::Select {
                variables: vec!["part".into()],
                rows: vec![vec![blue.clone()], vec![red.clone()], vec![red.clone()]],
            },
        ),
        (
            "stock-distinct",
            "SELECT DISTINCT ?part WHERE { ?item <urn:part> ?part } ORDER BY ?part",
            Answer::Select {
                variables: vec!["part".into()],
                rows: vec![vec![blue], vec![red]],
            },
        ),
        (
            "stock-optional",
            "SELECT ?item ?bin WHERE { ?item <urn:part> <urn:red> OPTIONAL { ?item <urn:bin> ?bin } } ORDER BY ?item",
            Answer::Select {
                variables: vec!["item".into(), "bin".into()],
                rows: vec![
                    vec![Some("<urn:a>".parse().unwrap()), Some("\"north\"".parse().unwrap())],
                    vec![Some("<urn:b>".parse().unwrap()), None],
                ],
            },
        ),
        (
            "stock-available",
            "ASK { ?item <urn:part> <urn:blue> ; <urn:bin> \"south\" }",
            Answer::Ask(true),
        ),
        (
            "stock-empty",
            "ASK { ?item <urn:part> <urn:blue> ; <urn:bin> \"north\" }",
            Answer::Ask(false),
        ),
    ]
}

fn checked_cases() -> Result<Vec<Value>, Error> {
    let mut checked = Vec::new();
    for (name, query, expected) in cases() {
        let case = json!({
            "query": query, "sources": [STOCK],
            "bounds": {"credentials": 1, "quadsPerCredential": 8, "rowsPerTable": 4}
        });
        let mut f = Fixture::new(&case)?;
        assert_eq!(f.release(&[])?, expected, "{name}");
        f.check_release(&[])?;
        checked.push(json!({
            "name": name, "case": case,
            "plan": &statement::hex(f.plan.hash())[2..],
            "statement_sha256": format!("{:x}", Sha256::digest(&f.public))
        }));
    }
    Ok(checked)
}

fn main() -> Result<(), Error> {
    println!("{}", json!(checked_cases()?));
    Ok(())
}

#[test]
fn stock_releases_match() {
    assert_eq!(checked_cases().unwrap().len(), 5);
}
