//! Retain existing fuzz seeds and native storage observations, never proofs.

use std::collections::BTreeMap;
use std::path::Path;

use oxigraph::store::Store;
use serde_json::{json, Value};
use sparq_core::Graph;

use super::oracle::Oxigraph;
use super::review::{derive, Class, DivergenceAllowlist, Review};
use super::triage::{assess, Verdict};
use super::{generate, query_form, sparq_answer, Case, Form, CATEGORIES};
use sparq_difftest::answer::{Answer, Compared};

const MODES: &[&str] = &[
    "dense",
    "fork",
    "compressed",
    "mmap",
    "mmap-compressed",
    "dict-spill",
];

fn diagnostic(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn dataset(g: &Graph) -> Vec<String> {
    let scan = g.store().scan(&[None, None, None]);
    let mut triples: Vec<_> = scan
        .rows
        .iter()
        .map(|row| {
            let spo = scan.to_spo(row);
            format!(
                "{} {} {} .",
                g.dict().term(spo[0]),
                g.dict().term(spo[1]),
                g.dict().term(spo[2])
            )
        })
        .collect();
    triples.sort();
    triples
}

fn storage(ttl: &str, mode: &str, path: &Path) -> Result<Graph, String> {
    let graph = Graph::load_str(ttl, "turtle").map_err(diagnostic)?;
    match mode {
        "dense" => Ok(graph),
        "fork" => Ok(graph.fork()),
        "compressed" => Ok(graph.into_compressed()),
        "mmap" | "mmap-compressed" => {
            if mode == "mmap" {
                graph.save(path).map_err(diagnostic)?;
            } else {
                graph.save_compressed(path).map_err(diagnostic)?;
            }
            Graph::open(path).map_err(diagnostic)
        }
        "dict-spill" => {
            // Same tiny dictionary-spill budget as the original fuzz mode.
            let nt = dataset(&graph).join("\n") + "\n";
            let config = sparq_core::dictspill::SpillConfig {
                mem_budget: 1,
                disk_floor: 0,
            };
            Graph::build_external_spill(nt.as_bytes(), "ntriples", path, 64, &config)
                .map_err(diagnostic)?;
            Graph::open(path).map_err(diagnostic)
        }
        _ => Err(format!("unknown storage mode: {mode}")),
    }
}

// Preserve exact RDF spelling, row multiplicity, unbound cells and observed order.
// This is intentionally separate from the neutral comparator's value normalization.
fn native_result(graph: &Graph, query: &str) -> Result<Value, String> {
    match query_form(query) {
        Form::Select => {
            let result = sparq_engine::query(graph, query).map_err(diagnostic)?;
            let variables: Vec<_> = result.vars.iter().map(|v| v.as_str()).collect();
            let rows: Vec<BTreeMap<_, _>> = result
                .rows
                .iter()
                .map(|row| {
                    variables
                        .iter()
                        .zip(row)
                        .map(|(v, t)| (*v, t.as_ref().map(ToString::to_string)))
                        .collect()
                })
                .collect();
            Ok(json!({"kind":"select", "variables":variables, "rows":rows}))
        }
        Form::Ask => {
            Ok(json!({"kind":"ask", "value":sparq_engine::ask(graph, query).map_err(diagnostic)?}))
        }
        Form::Graph => {
            let mut triples: Vec<_> = sparq_engine::construct_or_describe(graph, query)
                .map_err(diagnostic)?
                .iter()
                .map(ToString::to_string)
                .collect();
            triples.sort();
            Ok(json!({"kind":"graph", "triples":triples}))
        }
    }
}

fn oracle_result(store: &Store, query: &str) -> Result<Value, String> {
    match Oxigraph::execute(store, query).map_err(|e| format!("{e:?}"))? {
        oxigraph::sparql::QueryResults::Solutions(solutions) => {
            let variables: Vec<String> = solutions
                .variables()
                .iter()
                .map(|v| v.as_str().to_owned())
                .collect();
            let mut rows = Vec::new();
            for solution in solutions {
                let solution = solution.map_err(diagnostic)?;
                let row: BTreeMap<_, _> = variables
                    .iter()
                    .map(|v| (v, solution.get(v.as_str()).map(ToString::to_string)))
                    .collect();
                rows.push(row);
            }
            Ok(json!({"kind":"select", "variables":variables, "rows":rows}))
        }
        oxigraph::sparql::QueryResults::Boolean(value) => Ok(json!({"kind":"ask", "value":value})),
        oxigraph::sparql::QueryResults::Graph(triples) => {
            let mut rows = Vec::new();
            for triple in triples {
                rows.push(triple.map_err(diagnostic)?.to_string());
            }
            rows.sort();
            Ok(json!({"kind":"graph", "triples":rows}))
        }
    }
}

fn verdict(result: Verdict) -> Value {
    match result {
        Verdict::Agree(Compared::Multiset) => {
            json!({"status":"agreement", "comparator":"multiset"})
        }
        Verdict::Agree(Compared::Ordered) => {
            json!({"status":"agreement", "comparator":"order-equivalence-classes"})
        }
        Verdict::Agree(Compared::Isomorphic) => {
            json!({"status":"agreement", "comparator":"global-blank-isomorphism-order-unchecked"})
        }
        Verdict::Agree(Compared::AskBoolean) => {
            json!({"status":"agreement", "comparator":"ask-boolean"})
        }
        Verdict::Agree(Compared::GraphIsomorphic) => {
            json!({"status":"agreement", "comparator":"graph-isomorphism"})
        }
        Verdict::Agree(Compared::SkippedRowChoice) => {
            json!({"status":"no-agreement", "reason":"arbitrary-window-row-choice"})
        }
        Verdict::TriageIso(reason) | Verdict::Agree(Compared::TriageIso(reason)) => {
            json!({"status":"no-agreement", "reason":"isomorphism-triage", "detail":reason})
        }
        Verdict::NoOracle => {
            json!({"status":"unclassified-execution", "reason":"existing-comparator-could-not-decode"})
        }
        _ => json!({"status":"mismatch"}),
    }
}

fn compare(graph: &Graph, store: &Store, case: &Case, allow: &DivergenceAllowlist) -> Value {
    let data = case.data.as_str();
    let query = case.query.as_str();
    let (Ok(native), Ok(reference)) = (
        sparq_answer(graph, query),
        Oxigraph::query(store, case.oxi_query()),
    ) else {
        if query_form(query) == Form::Select {
            return json!({"status":"unclassified-execution", "reason":"cardinality-evaluation-failed"});
        }
        return verdict(Verdict::NoOracle);
    };
    if let Answer::Solutions(rows) = &native {
        match sparq_engine::count(graph, query) {
            Ok(count) if count == rows.rows.len() => {}
            Ok(count) => {
                return json!({"status":"mismatch", "reason":"count-path", "native_count":rows.rows.len(), "count":count})
            }
            Err(error) => {
                return json!({"status":"unclassified-execution", "reason":"count-path", "detail":error})
            }
        }
    }
    let (pairs, outcome) = assess(allow, data, query, &native, &[("oxigraph", &reference)]);
    // Preserve the v1 count fields even though review now checks whole bags.
    if let (Answer::Solutions(a), Answer::Solutions(b)) = (&native, &reference) {
        if a.rows.len() != b.rows.len() {
            let spec = derive(data, query).map(|models| models.expected.rows.len());
            return match outcome {
                Verdict::Reviewed(Review {
                    class: Class::CrossFamily,
                    correct: true,
                }) => {
                    json!({"status":"adjudicated-count-only", "class":"cross-family-eq-type-error",
                        "native_count":a.rows.len(), "reference_count":b.rows.len(), "spec_count":spec})
                }
                Verdict::Reviewed(Review {
                    class: Class::BnodeIri,
                    correct: true,
                }) => json!({"status":"no-agreement", "reason":"adjudicated-bnode-iri-inequality"}),
                _ => json!({"status":"mismatch", "native_count":a.rows.len(),
                            "reference_count":b.rows.len(), "spec_count":spec}),
            };
        }
    }
    match outcome {
        Verdict::SparqMismatch | Verdict::Reviewed(_) => {
            json!({"status":"mismatch","detail":format!("{pairs:?}")})
        }
        _ => verdict(outcome),
    }
}

/// Run one original seed through one explicit storage mode.
///
/// Errors retain partial files and never report native execution as a proof.
pub(crate) fn run(args: &[String]) -> Result<(), String> {
    if args.len() != 4 {
        return Err("usage: fuzz-replay SEED CATEGORY MODE NEW_OUTPUT_DIRECTORY".into());
    }
    let seed: u64 = args[0].parse().map_err(diagnostic)?;
    let category = args[1].as_str();
    let mode = args[2].as_str();
    if category != "all" && !CATEGORIES.contains(&category) {
        return Err(format!("unknown original category: {category}"));
    }
    if !MODES.contains(&mode) {
        return Err(format!("unknown storage mode: {mode}"));
    }
    let output = Path::new(&args[3]);
    std::fs::create_dir(output).map_err(diagnostic)?;
    let case = generate(seed, category);
    std::fs::write(output.join("data.ttl"), &case.data).map_err(diagnostic)?;
    std::fs::write(output.join("query.rq"), &case.query).map_err(diagnostic)?;
    let path = output.join("store");
    let graph = storage(&case.data, mode, &path)?;
    let data = dataset(&graph);
    let graph = case.dataset(graph)?;
    let store = Oxigraph::store(&case.data, case.named)?;
    let allow = DivergenceAllowlist::load()?;
    let native = native_result(&graph, &case.query);
    let reference = oracle_result(&store, case.oxi_query());
    let comparison = compare(&graph, &store, &case, &allow);
    let record = json!({
        "schema":"sparq.engine-seed-replay.v1", "seed":seed, "category":category, "storage":mode,
        "input":{"query":case.query, "oxigraph_query":case.oxi_query(), "dataset":case.data,
            "format":"turtle", "named_graph_catalog":case.named.as_slice()},
        "observed_ntriples":data, "native_result":native.as_ref().ok(), "reference_result":reference.as_ref().ok(),
        "native_error":native.as_ref().err(), "reference_error":reference.as_ref().err(),
        "comparison":comparison, "divergence_registry":{
            "source":allow.source, "cross_family_eq_type_error":allow.contains(Class::CrossFamily),
            "bnode_iri_inequality":allow.contains(Class::BnodeIri)},
        "proof_bridge":{"status":"not-prepared", "backend":null, "authority":null,
            "public_statement_sha256":null, "private_witness_sha256":null, "reuse_allowed":false},
        "proof_count":0, "verified_proof_count":0
    });
    std::fs::write(
        output.join("record.json"),
        serde_json::to_vec_pretty(&record).map_err(diagnostic)?,
    )
    .map_err(diagnostic)?;
    drop(graph);
    // Remove only the store created inside this new output; retain replay inputs/results.
    if path.exists() {
        std::fs::remove_dir_all(path).map_err(diagnostic)?;
    }
    if native.is_err()
        || reference.is_err()
        || matches!(
            comparison["status"].as_str(),
            Some("mismatch" | "unclassified-execution")
        )
    {
        return Err("retained native/oracle failure; inspect record.json".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::case;

    #[test]
    fn gaps_never_become_full_result_agreement() {
        for compared in [
            Verdict::Agree(Compared::SkippedRowChoice),
            Verdict::NoOracle,
            Verdict::TriageIso("budget".into()),
        ] {
            assert_ne!(verdict(compared)["status"], "agreement");
        }
        assert_eq!(verdict(Verdict::SparqMismatch)["status"], "mismatch");
    }

    #[test]
    fn path_replay_records_the_reference_query_and_graph_scope() {
        let base =
            std::env::temp_dir().join(format!("sparq_path_replay_test_{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        for named in [false, true] {
            let (seed, case) = (0..512)
                .map(|seed| (seed, generate(seed, "path")))
                .find(|(_, c)| {
                    if named {
                        c.named.is_some()
                    } else {
                        c.oxigraph.is_some()
                    }
                })
                .expect("path generator includes named graphs and reference queries");
            let mode = if named { "dict-spill" } else { "dense" };
            let output = base.join(mode);
            run(&[
                seed.to_string(),
                "path".into(),
                mode.into(),
                output.display().to_string(),
            ])
            .unwrap();
            let record: Value =
                serde_json::from_slice(&std::fs::read(output.join("record.json")).unwrap())
                    .unwrap();
            assert_eq!(record["input"]["query"], case.query);
            assert_eq!(record["input"]["oxigraph_query"], case.oxi_query());
            assert_eq!(
                record["input"]["named_graph_catalog"],
                json!(case.named.as_slice())
            );
            assert_eq!(record["comparison"]["status"], "agreement");
            assert_eq!(record["comparison"]["comparator"], "multiset");
            assert!(!record["observed_ntriples"].as_array().unwrap().is_empty());
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn every_storage_mode_retains_original_seed_and_raw_dataset() {
        // Small original fixture, including raw typed literals; no new oracle.
        let (ttl, query) = case(0, "bgp");
        let original = Graph::load_str(&ttl, "turtle").unwrap();
        let expected = dataset(&original);
        let base =
            std::env::temp_dir().join(format!("sparq_seed_replay_test_{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        for mode in MODES {
            let output = base.join(mode);
            run(&[
                "0".into(),
                "bgp".into(),
                (*mode).into(),
                output.display().to_string(),
            ])
            .unwrap();
            let record: Value =
                serde_json::from_slice(&std::fs::read(output.join("record.json")).unwrap())
                    .unwrap();
            assert_eq!(record["input"]["query"], query);
            assert_eq!(record["input"]["dataset"], ttl);
            assert_eq!(record["observed_ntriples"], json!(expected));
            assert_eq!(record["comparison"]["status"], "agreement");
            assert_eq!(record["proof_count"], 0);
            assert!(!output.join("store").exists());
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
