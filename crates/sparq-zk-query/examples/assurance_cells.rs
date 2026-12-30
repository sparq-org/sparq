//! Prepare supplied-cell W3C inputs and authenticated payment controls for Nargo.
//! The caller checks the serialized public result, independently of the trace.
#[path = "assurance/payments.rs"]
mod payments;
use oxrdf::Term;
use serde_json::{json, Value};
use sparq_zk_query::{
    capacity::Bounds,
    codegen,
    credential::{self, SuiteEncoder},
    interp::{self, Cell, CredentialCells, Trace},
    lower,
    plan::{Parameter, Plan},
    witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    witness_closed::operator_prover_toml,
};
use std::io::{self, Read};
type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

#[path = "assurance/terms.rs"]
mod terms;
use terms::encode;

fn save(
    row: &mut Value,
    plan: &Plan,
    trace: &Trace,
    package: codegen::Package,
    input: &str,
) -> AnyResult<()> {
    row["package"] = json!(package.name);
    row["variables"] = json!(plan
        .result_schema()
        .variables
        .iter()
        .map(|v| &plan.variable_names()[*v as usize])
        .collect::<Vec<_>>());
    row["tables"] = json!(trace
        .tables
        .iter()
        .map(|t| t.rows.len())
        .collect::<Vec<_>>());
    row["capacities"] = json!(plan
        .nodes()
        .iter()
        .map(|n| n.output.capacity)
        .collect::<Vec<_>>());
    row["files"] = json!(package.files);
    row["toml"] = json!(input);
    row["status"] = json!("ready");
    Ok(())
}
fn run(case: &Value, row: &mut Value) -> AnyResult<()> {
    let bounds = case["bounds"].as_array().unwrap();
    let n = |i: usize| bounds[i].as_u64().unwrap() as u32;
    row["stage"] = json!("lower");
    let plan = lower::lower(
        case["query"].as_str().unwrap(),
        Bounds {
            credentials: n(0),
            quads_per_credential: n(1),
            rows_per_table: n(2),
        },
    )?;
    row["stage"] = json!("encode");
    let mut quads = vec![];
    let mut vocabulary = vec![];
    for t in oxttl::NTriplesParser::new().for_slice(case["nt"].as_str().unwrap().as_bytes()) {
        let t = t?;
        let mut cell = |t: Term| {
            let encoded = encode(&t, &mut row["dictionary"]);
            vocabulary.push(t);
            encoded
        };
        quads.push([
            cell(t.subject.into())?,
            cell(t.predicate.into())?,
            cell(t.object)?,
            Cell::default(),
        ]);
    }
    quads.sort_by_key(|q| q.map(|c| c.enc));
    quads.dedup();
    assert_eq!(quads.len() as u64, case["quads"].as_u64().unwrap());
    let data = [CredentialCells::supplied(quads)];
    for p in plan.parameters() {
        if let Parameter::Term(t) = p {
            encode(t, &mut row["dictionary"])?;
        }
    }
    row["stage"] = json!("evaluate");
    let mut trace = interp::evaluate(&plan, &data, &SuiteEncoder)?;
    if matches!(trace.result, interp::ResultValue::Construct(_)) {
        trace.release(&plan, &vocabulary, &SuiteEncoder)?;
    }
    if case["corpus"] == true {
        row["stage"] = json!("engine");
        let graph = sparq_core::Graph::load_str(case["nt"].as_str().unwrap(), "ntriples")?;
        let query = case["query"].as_str().unwrap();
        row["engine"] = match trace.result {
            interp::ResultValue::Construct(_) => {
                let quads = sparq_engine::construct(&graph, query)?
                    .into_iter()
                    .map(|t| t.in_graph(oxrdf::GraphName::DefaultGraph))
                    .collect::<Vec<_>>();
                json!({"resultGraph": sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha256>(&quads, None)?})
            }
            interp::ResultValue::Ask(_) => json!(sparq_engine::ask(&graph, query)?),
            interp::ResultValue::Select { .. } => {
                let result = sparq_engine::query(&graph, query)?;
                json!({"variables":result.vars.iter().map(|v|v.as_str()).collect::<Vec<_>>(),
                      "rows":result.rows.iter().map(|r|r.iter().map(|v|v.as_ref().map(ToString::to_string)).collect::<Vec<_>>()).collect::<Vec<_>>()})
            }
        };
    }
    row["stage"] = json!("serialize");
    let input = operator_prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [3; 32])?;
    row["stage"] = json!("codegen");
    let pkg = codegen::generate_operator_fixture(&plan)?;
    save(row, &plan, &trace, pkg, &input)
}
fn authenticated(id: &str, row: &mut Value) -> AnyResult<()> {
    row["stage"] = json!("issue");
    let f = payments::fixture(id)?;
    row["query"] = json!(f.query);
    row["expected"] = f.expected;
    row["documents"] = json!(f
        .credentials
        .iter()
        .map(|c| &c.credential.document)
        .collect::<Vec<_>>());
    row["issuers"] = json!(f
        .policy
        .trust_members
        .iter()
        .map(|m| m.issuer.as_str())
        .collect::<Vec<_>>());
    row["stage"] = json!("admit");
    let plan = lower::lower(&f.query, payments::BOUNDS)?
        .with_opening_profile(sparq_zk_query::capacity::OpeningProfile::Extended);
    let digest = [7; 32];
    let dataset =
        credential::assemble_issuer_dataset(&f.credentials, &f.policy.trust_members, digest)?;
    let b = plan.bounds();
    row["bounds"] = json!([b.credentials, b.quads_per_credential, b.rows_per_table]);
    row["stage"] = json!("evaluate");
    let trace = interp::evaluate_dataset(&plan, &dataset, &SuiteEncoder)?;
    row["stage"] = json!("serialize");
    let input = prover_toml_enveloped(
        &plan,
        &f.credentials,
        &trace,
        digest,
        [3; 32],
        EnvelopeInput {
            policy: &f.policy,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        },
    )?;
    row["stage"] = json!("codegen");
    let pkg = codegen::generate(&plan)?;
    save(row, &plan, &trace, pkg, &input)
}
fn main() -> AnyResult<()> {
    let mut s = String::new();
    io::stdin().read_to_string(&mut s)?;
    let case: Value = serde_json::from_str(&s)?;
    let mut row = json!({"status":"unexpected-rejection","dictionary":{}});
    let result = if let Some(id) = case["control"].as_str() {
        authenticated(id, &mut row)
    } else {
        run(&case, &mut row)
    };
    if let Err(e) = result {
        if matches!(
            e.downcast_ref::<sparq_zk_query::Error>(),
            Some(
                sparq_zk_query::Error::Unsupported(_)
                    | sparq_zk_query::Error::Excluded(_)
                    | sparq_zk_query::Error::Capacity(_)
                    | sparq_zk_query::Error::Parse(_)
            )
        ) {
            row["status"] = json!("refused");
        }
        row["reason"] = json!(e.to_string());
    } else {
        // Extend the lookup only AFTER the witness is rendered. The expected
        // result is never an input to the interpreter or the circuit.
        let expected = case
            .get("expected")
            .cloned()
            .unwrap_or_else(|| row["expected"].clone());
        for v in expected["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r.as_array().unwrap())
            .filter_map(Value::as_str)
        {
            let nt = format!("<urn:s> <urn:p> {v} .");
            let t = oxttl::NTriplesParser::new()
                .for_slice(nt.as_bytes())
                .next()
                .ok_or("missing term")??;
            encode(&t.object, &mut row["dictionary"])?;
        }
    }
    println!("{row}");
    Ok(())
}
