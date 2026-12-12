//! Reparse RDF terms from public cells, then use the conformance bag comparator.
use oxrdf::Term;
use serde_json::{json, Value};
use spargebra::SparqlParser;
use sparq_conformance::{
    compare::{rows_equal, Row},
    results::{parse_expected, Expected},
};
use std::{
    collections::BTreeSet,
    io::{self, BufRead},
    path::Path,
};

fn term(v: &Value) -> Option<Term> {
    if v.is_null() {
        return None;
    }
    let text = format!("<urn:s> <urn:p> {} .", v.as_str().unwrap());
    let ts = oxttl::NTriplesParser::new()
        .for_slice(text.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(ts.len(), 1);
    Some(ts.into_iter().next().unwrap().object)
}
fn read_rows(v: &Value) -> (Vec<String>, Vec<Row>) {
    let vars = serde_json::from_value::<Vec<String>>(v["variables"].clone()).unwrap();
    assert_eq!(vars.len(), vars.iter().collect::<BTreeSet<_>>().len());
    let rows = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let cells = r.as_array().unwrap();
            assert_eq!(vars.len(), cells.len());
            cells.iter().map(term).collect()
        })
        .collect();
    (vars, rows)
}
fn compare(v: &Value) -> bool {
    let x = &v["actual"];
    let oracle = parse_expected(Path::new(v["result_file"].as_str().unwrap())).unwrap();
    match oracle {
        Expected::Boolean(b) => x.as_bool() == Some(b),
        Expected::Bindings { vars, rows, .. } => {
            if x.is_boolean() {
                return false;
            }
            let (cols, actual) = read_rows(x);
            if vars.iter().collect::<BTreeSet<_>>() != cols.iter().collect() {
                return false;
            }
            let expected: Vec<Row> = rows
                .iter()
                .map(|r| {
                    cols.iter()
                        .map(|c| r.iter().find(|(k, _)| k == c).map(|(_, t)| t.clone()))
                        .collect()
                })
                .collect();
            rows_equal(&expected, &actual, false).unwrap()
        }
    }
}
fn main() {
    for line in io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let ok = if let Some(query) = v["guest_query"].as_str() {
            let parse = |s: &str| SparqlParser::new().parse_query(s).unwrap();
            parse(query) == parse(v["circuit_query"].as_str().unwrap())
        } else {
            compare(&v)
        };
        println!("{}", json!({"id":v["id"],"equal":ok}));
    }
}
