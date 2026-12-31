//! CONSTRUCT and DESCRIBE with a PROV-O record, and the reason why a query lacks an answer,
//! for a local workspace snapshot.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::SystemTime;

use oxrdf::NamedNode;
use serde::{Deserialize, Serialize};
use sparq_core::meter::{Ledger, Limits};
use sparq_core::Graph;
use sparq_engine::{FunctionRegistry, QueryBudget};
use sparq_prov::{derive_construct_with_budget, explain_missing_with, parse_answer, ProvConfig};
use wasm_bindgen::prelude::*;

const MAX_DATA_BYTES: usize = 8 << 20;
const MAX_FORMAT_BYTES: usize = 64;
const MAX_QUERY_BYTES: usize = 64 << 10;
const MAX_OPTIONS_BYTES: usize = 64 << 10;
const MAX_INPUTS: usize = 256;
const MAX_ROWS: usize = 100_000;
const MAX_WORK_BYTES: usize = 32 << 20;
const MAX_RESULT_BYTES: usize = 16 << 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    inputs: Vec<String>,
    agent: Option<String>,
}

#[derive(Serialize)]
struct Output {
    triples: Vec<[String; 3]>,
    activity: String,
    entity: String,
    turtle: String,
    nquads: String,
}

#[cfg(target_arch = "wasm32")]
fn now() -> SystemTime {
    use std::time::{Duration, UNIX_EPOCH};
    // SystemTime::now is unavailable on wasm32-unknown-unknown.
    UNIX_EPOCH + Duration::from_millis(js_sys::Date::now() as u64)
}

#[cfg(not(target_arch = "wasm32"))]
fn now() -> SystemTime {
    SystemTime::now()
}

/// Returns JSON with N-Triples terms, activity and entity IRIs, and the record in two formats.
/// `options` is JSON with an array of input IRIs and an optional agent IRI.
#[wasm_bindgen]
pub fn derive(data: &str, format: &str, query: &str, options: &str) -> Result<String, String> {
    derive_json(data, format, query, options, now)
}

fn derive_json(
    data: &str,
    format: &str,
    query: &str,
    options: &str,
    clock: fn() -> SystemTime,
) -> Result<String, String> {
    check_sizes(data, format, query, "Options", options)?;
    let opts: Options =
        serde_json::from_str(options).map_err(|e| format!("Invalid options: {e}"))?;
    if opts.inputs.len() > MAX_INPUTS {
        return Err(format!("At most {MAX_INPUTS} input IRIs are supported"));
    }
    let config = ProvConfig {
        used: opts
            .inputs
            .into_iter()
            .enumerate()
            .map(|(index, iri)| {
                NamedNode::new(iri).map_err(|e| format!("Invalid input IRI {}: {e}", index + 1))
            })
            .collect::<Result<_, _>>()?,
        agent: opts
            .agent
            .map(NamedNode::new)
            .transpose()
            .map_err(|e| format!("Invalid agent IRI: {e}"))?,
        clock,
        ..Default::default()
    };

    let graph = load(data, format)?;
    let result = derive_construct_with_budget(&graph, query, config, &budget())?;
    let mut bytes = 0usize;
    let mut triples = Vec::new();
    for t in result.triples() {
        let row = [
            t.subject.to_string(),
            t.predicate.to_string(),
            t.object.to_string(),
        ];
        for term in &row {
            bytes = bytes.saturating_add(term.len());
        }
        if bytes > MAX_RESULT_BYTES {
            return Err(format!("Derived terms exceed {MAX_RESULT_BYTES} bytes"));
        }
        triples.push(row);
    }
    serde_json::to_string(&Output {
        triples,
        activity: result.activity().as_str().into(),
        entity: result.entity().as_str().into(),
        turtle: result.prov_turtle(),
        // N-Triples are default-graph N-Quads.
        nquads: result.prov_ntriples(),
    })
    .map_err(|e| e.to_string())
}

/// Says in English why `query` has no answer with the values in `answer`, or returns
/// `undefined` if it has one.
///
/// `answer` is a JSON object from the names of variables to terms as in SPARQL, which may use
/// the prefixes of the query: `{"name": "\"Alice\"", "person": "ex:alice"}`.
#[wasm_bindgen(js_name = explainMissing)]
pub fn explain_missing(
    data: &str,
    format: &str,
    query: &str,
    answer: &str,
) -> Result<Option<String>, String> {
    check_sizes(data, format, query, "Answer", answer)?;
    let answer: BTreeMap<String, String> =
        serde_json::from_str(answer).map_err(|e| format!("Invalid answer: {e}"))?;
    let answer = parse_answer(query, answer.iter().map(|(k, v)| (&**k, &**v)))?;
    let graph = load(data, format)?;
    let functions = FunctionRegistry::new();
    let reason = explain_missing_with(&graph, query, &answer, &budget(), &functions)
        .map_err(|e| e.to_string())?;
    Ok(reason.map(|reason| reason.to_string()))
}

fn check_sizes(
    data: &str,
    format: &str,
    query: &str,
    name: &str,
    input: &str,
) -> Result<(), String> {
    for (name, size, limit) in [
        ("Dataset", data.len(), MAX_DATA_BYTES),
        ("Format", format.len(), MAX_FORMAT_BYTES),
        ("Query", query.len(), MAX_QUERY_BYTES),
        (name, input.len(), MAX_OPTIONS_BYTES),
    ] {
        if size > limit {
            return Err(format!("{name} exceeds {limit} bytes"));
        }
    }
    Ok(())
}

fn load(data: &str, format: &str) -> Result<Graph, String> {
    let mut limits = Limits::default();
    limits.bytes = MAX_WORK_BYTES;
    limits.facts = MAX_ROWS;
    Graph::load_metered(data, format, &mut Ledger::new(limits)).map_err(|e| e.to_string())
}

fn budget() -> QueryBudget {
    QueryBudget {
        max_rows: Some(MAX_ROWS),
        max_bytes: Some(MAX_WORK_BYTES),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::time::UNIX_EPOCH;

    const DATA: &str = r#"<urn:g> { <urn:s> <urn:p> "a\nb"@en . }"#;
    const QUERY: &str = "CONSTRUCT { ?s <urn:q> ?o } WHERE { GRAPH ?g { ?s <urn:p> ?o } }";

    #[test]
    fn agrees_with_a_direct_derivation_including_the_clock() {
        let result = derive_json(
            DATA,
            "trig",
            QUERY,
            r#"{"inputs":["urn:g","urn:extra"],"agent":"urn:me"}"#,
            || UNIX_EPOCH,
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let direct = sparq_prov::derive_construct(
            &Graph::load_dataset(DATA, "trig").unwrap(),
            QUERY,
            ProvConfig {
                used: vec![
                    NamedNode::new("urn:g").unwrap(),
                    NamedNode::new("urn:extra").unwrap(),
                ],
                agent: Some(NamedNode::new("urn:me").unwrap()),
                clock: || UNIX_EPOCH,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(out["activity"], direct.activity().as_str());
        assert_eq!(out["entity"], direct.entity().as_str());
        assert_eq!(out["turtle"], direct.prov_turtle());
        assert_eq!(out["nquads"], direct.prov_ntriples());
        assert_eq!(
            out["triples"],
            json!([["<urn:s>", "<urn:q>", r#""a\nb"@en"#]])
        );
        assert_eq!(direct.triples().len(), 1);
        assert!(direct.prov_ntriples().contains("<urn:extra>"));
        assert!(direct.prov_ntriples().contains("<urn:me>"));
    }

    #[test]
    fn describe_and_empty_result() {
        let run = |q| {
            let text = derive_json("<urn:s> <urn:p> 5 .", "turtle", q, "{}", now).unwrap();
            serde_json::from_str::<Value>(&text).unwrap()
        };
        let out = run("DESCRIBE <urn:s>");
        assert_eq!(out["triples"][0][1], "<urn:p>");
        assert!(!out["turtle"]
            .as_str()
            .unwrap()
            .contains("wasAssociatedWith"));
        let empty = run(QUERY);
        assert_eq!(empty["triples"], json!([]));
        assert!(empty["turtle"].as_str().unwrap().contains("wasGeneratedBy"));
    }

    #[test]
    fn malformed_values_and_limits_are_errors() {
        for (opts, why) in [
            (r#"{"inputs":["urn:x","relative"]}"#, "input IRI 2"),
            (r#"{"agent":"urn:a>"}"#, "agent IRI"),
            (r#"{"other":true}"#, "options"),
            ("[", "options"),
        ] {
            assert!(derive_json(DATA, "trig", QUERY, opts, now)
                .unwrap_err()
                .contains(why));
        }
        let many = json!({"inputs": vec!["urn:x"; 257]}).to_string();
        for (data, query, options, why) in [
            (" ".repeat(8_388_609), QUERY, "{}", "Dataset"),
            (DATA.into(), &" ".repeat(65_537), "{}", "Query"),
            (DATA.into(), QUERY, &" ".repeat(65_537), "Options"),
            (DATA.into(), QUERY, &many, "input IRIs"),
            (DATA.into(), "SELECT * WHERE {}", "{}", "CONSTRUCT"),
        ] {
            assert!(derive_json(&data, "trig", query, options, now)
                .unwrap_err()
                .contains(why));
        }
        assert!(derive("not RDF", "turtle", QUERY, "{}").is_err());
        assert!(derive(DATA, "doc", QUERY, "{}").is_err());
        assert!(derive(DATA, &"x".repeat(65), QUERY, "{}")
            .unwrap_err()
            .contains("Format"));
    }

    #[test]
    fn a_missing_answer_has_a_reason() {
        let data = "@prefix ex: <http://e/> . GRAPH ex:g { ex:a ex:age 17 . ex:b ex:age 40 }";
        let query = "PREFIX ex: <http://e/> \
             SELECT ?s { GRAPH ?g { ?s ex:age ?age } FILTER(?age >= 18) }";
        let ask = |answer| explain_missing(data, "trig", query, answer);
        assert_eq!(ask(r#"{"s": "ex:b"}"#), Ok(None));
        assert_eq!(ask("{}"), Ok(None));
        assert_eq!(
            ask(r#"{"?s": "<http://e/a>"}"#).unwrap().unwrap(),
            "FILTER (?age >= 18) rejects every solution that reaches it, for example ?age = 17"
        );
        for (answer, why) in [
            (r#"{"s": "a"}"#, "?s = a: not one term"),
            (r#"{"s t": "1"}"#, "name of a variable"),
            (r#"{"s": 1}"#, "Invalid answer"),
            ("[]", "Invalid answer"),
            (&" ".repeat(65_537), "Answer exceeds"),
        ] {
            let error = ask(answer).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        for (data, format, query, why) in [
            (" ".repeat(8_388_609), "trig", query, "Dataset"),
            (data.into(), &*"x".repeat(65), query, "Format"),
            (data.into(), "trig", &" ".repeat(65_537), "Query"),
            (data.into(), "trig", "SELECT", "expected"),
            ("not RDF".into(), "trig", query, ""),
            (
                data.into(),
                "trig",
                "SELECT * { SERVICE <urn:s> { ?s ?p ?o } }",
                "SERVICE",
            ),
        ] {
            let error = explain_missing(&data, format, query, "{}").unwrap_err();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn an_explanation_has_limits() {
        // 400 times 400 pairs, and none of them passes.
        let data: String = (0..400)
            .map(|i| format!("<urn:s{i}> <urn:p> {i} .\n"))
            .collect();
        let query = "SELECT * { ?a <urn:p> ?x . ?b <urn:p> ?y FILTER(?x + ?y < 0) }";
        let error = explain_missing(&data, "turtle", query, "{}").unwrap_err();
        assert!(error.contains("budget"), "{error}");
    }
}
