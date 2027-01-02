//! `unlinkable_example.nr` and `delegated_example.nr` in `zk/compose/compose_core/src`:
//! presentations for the tests of the circuits. `SPARQ_UNLINKABLE_REGENERATE=1 cargo test -p
//! sparq-zk-unlinkable --test noir_example` writes them again.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use oxrdf::{Literal, NamedNode, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::field::Fr;
use sparq_zk::nullifier::epoch;
use sparq_zk::sig::SecretKey;
use sparq_zk_compose::manifest::StatusListSnapshot;
use sparq_zk_unlinkable::{delegated, inputs, Credential, Place, Policy, Presentation, Request};

/// The lines of a `Prover.toml`, by table. The first table has no name.
type Tables = BTreeMap<String, Vec<(String, String)>>;

fn tables(presentation: &Presentation) -> Tables {
    let mut tables = Tables::new();
    let mut name = String::new();
    for line in presentation.prover_toml.lines() {
        if let Some(table) = line.strip_prefix('[') {
            name = table.trim_end_matches(']').to_owned();
        } else if let Some((field, value)) = line.split_once(" = ") {
            let lines = tables.entry(name.clone()).or_default();
            lines.push((field.to_owned(), value.replace('"', "")));
        }
    }
    tables
}

/// A value of a struct, with one line for each field.
fn value(tables: &Tables, table: &str, of: &str) -> String {
    let mut text = format!("{of} {{\n");
    for (field, value) in &tables[table] {
        writeln!(text, "    {field}: {value},").unwrap();
    }
    for part in ["key", "holder", "r"] {
        if let Some(fields) = tables.get(&format!("{table}.{part}")) {
            let fields: Vec<String> = fields.iter().map(|(f, v)| format!("{f}: {v}")).collect();
            writeln!(text, "    {part}: Point {{ {} }},", fields.join(", ")).unwrap();
        }
    }
    text + "}"
}

fn iri(name: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://example.org/{name}"))
}

fn holder(i: usize) -> SecretKey {
    SecretKey::from_seed(21 + i as u64)
}

const SHOP: &str = "https://shop.example";
const DAY: &str = "2027-01-31";

/// Two credentials of two issuers for two holders on two lists, and one policy and request.
fn example() -> ([Credential; 2], Policy, Request) {
    let issuers = [SecretKey::from_seed(11), SecretKey::from_seed(12)];
    let lists = ["a", "b"].map(|name| StatusListSnapshot {
        status_list: format!("https://example.org/lists/{name}"),
        version: 3,
        bits: vec![0; 128],
    });
    let keys = issuers.each_ref().map(SecretKey::public_key);
    let policy = Policy::new(&keys, &lists, 3).unwrap();
    let request = Request {
        challenge: Fr::from(42u64),
        epoch: epoch(SHOP, DAY),
        claims: vec![
            (iri("ageOver"), Literal::from(18).into()),
            (iri("livesIn"), iri("Oxford").into()),
        ],
    };
    let credentials = [0, 1].map(|i| {
        // Both people are in both graphs, and only the first has both claims.
        let facts = [
            Triple::new(iri("alice"), iri("ageOver"), Literal::from(18)),
            Triple::new(iri("alice"), iri("livesIn"), iri("Oxford")),
            Triple::new(iri("bob"), iri("ageOver"), Literal::from(18)),
            Triple::new(iri("bob"), iri("livesIn"), iri("Leeds")),
        ];
        let place = Place {
            list: lists[i].status_list.clone(),
            version: 3,
            index: 5 + i as u64,
            list_blinding: Fr::from(8 + i as u64),
            index_blinding: Fr::from(9 + i as u64),
        };
        let graph = commit_triples(&facts, Fr::from(7 + i as u64)).unwrap();
        Credential::issue(&issuers[i], graph, &holder(i).public_key(), place).unwrap()
    });
    (credentials, policy, request)
}

fn presentations() -> [Presentation; 2] {
    let (credentials, policy, request) = example();
    [0, 1].map(|i| inputs(&credentials[i], &holder(i), &policy, &request).unwrap())
}

/// The first credential of the example, shown by a delegate under these terms.
fn delegated(verifier: Option<&str>, predicates: Option<&[&str]>) -> Tables {
    let ([credential, _], policy, request) = example();
    let delegate = SecretKey::from_seed(31);
    let terms = delegated::Terms {
        verifier: verifier.map(str::to_owned),
        until: 1_801_440_000,
        predicates: predicates.map(|names| names.iter().map(|name| iri(name)).collect()),
    };
    let key = delegate.public_key();
    let delegation = delegated::Delegation::sign(&credential, &holder(0), &key, terms).unwrap();
    let mut request = delegated::Request {
        challenge: request.challenge,
        verifier: SHOP.into(),
        period: DAY.into(),
        now: 1_801_353_600,
        claims: request.claims,
    };
    // The inputs for a delegation that allows less are honest for fewer claims.
    if predicates == Some(&["ageOver"]) {
        request.claims.truncate(1);
    }
    tables(&delegated::inputs(&credential, &delegation, &delegate, &policy, &request).unwrap())
}

fn noir() -> String {
    let [first, second] = presentations().each_ref().map(tables);
    let mut text = String::from(
        "// Generated by crates/sparq-zk-unlinkable/tests/noir_example.rs, do not edit.\n\n\
         use crate::issuer::Point;\n\
         use crate::unlinkable::{Graph, Issuer, Policy, Status};\n",
    );
    let mut global = |name: &str, kind: &str, value: &str| {
        write!(text, "\npub global {name}: {kind} = {value};\n").unwrap();
    };
    for (field, value) in &first[""] {
        match field.as_str() {
            "challenge" => {}
            "claims" => global("CLAIMS", "[[Field; 2]; 4]", value),
            _ => global(&field.to_uppercase(), "Field", value),
        }
    }
    for (prefix, tables) in [("", &first), ("OTHER_", &second)] {
        if !prefix.is_empty() {
            let secret = tables[""].iter().find(|(field, _)| field == "hsk").unwrap();
            global("OTHER_HSK", "Field", &secret.1);
        }
        for (table, name, kind) in [
            ("policy", "Policy", "Policy"),
            ("graph", "Graph", "Graph<16>"),
            ("hpk", "Point", "Point"),
            ("issuer", "Issuer", "Issuer<4>"),
            ("status", "Status", "Status<10, 4>"),
        ] {
            // The policy is the same for both.
            if prefix.is_empty() || table != "policy" {
                let name_of = format!("{prefix}{}", table.to_uppercase());
                global(&name_of, kind, &value(tables, table, name));
            }
        }
    }
    text
}

fn delegated_noir() -> String {
    let mut text = String::from(
        "// Generated by crates/sparq-zk-unlinkable/tests/noir_example.rs, do not edit.\n\
         // The credential and the claims are those of `unlinkable_example.nr`.\n\n\
         use crate::delegated::Delegation;\n\
         use crate::issuer::Point;\n",
    );
    let mut global = |name: &str, kind: &str, value: &str| {
        write!(text, "\npub global {name}: {kind} = {value};\n").unwrap();
    };
    let first = delegated(Some(SHOP), Some(&["ageOver", "livesIn"]));
    for (field, value) in &first[""] {
        match field.as_str() {
            "now" => global("NOW", "Field", value),
            "verifier" | "nullifier" | "dsk" => global(&field.to_uppercase(), "Field", value),
            _ => {}
        }
    }
    global("DPK", "Point", &value(&first, "dpk", "Point"));
    for (name, tables) in [
        ("DELEGATION", &first),
        ("FOR_ALL", &delegated(None, None)),
        ("FOR_AGE", &delegated(Some(SHOP), Some(&["ageOver"]))),
    ] {
        global(
            name,
            "Delegation",
            &value(tables, "delegation", "Delegation"),
        );
    }
    text
}

#[test]
fn the_examples_for_the_circuits_are_current() {
    // Whole paths, so that `scripts/ci_audit_inputs.py` sees which files this test reads.
    for (path, expected) in [
        (
            "../../zk/compose/compose_core/src/unlinkable_example.nr",
            noir(),
        ),
        (
            "../../zk/compose/compose_core/src/delegated_example.nr",
            delegated_noir(),
        ),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        if std::env::var_os("SPARQ_UNLINKABLE_REGENERATE").is_some() {
            std::fs::write(&path, &expected).unwrap();
        }
        let found = std::fs::read_to_string(&path).unwrap();
        assert!(
            found == expected,
            "{} is out of date, see the top of this file",
            path.display()
        );
    }
}
