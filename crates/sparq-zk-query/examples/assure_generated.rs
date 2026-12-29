//! Line-oriented adapter for the generated supplied-cell assurance run.
use oxrdf::Term;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    codegen::generate_operator_fixture,
    credential::SuiteEncoder,
    interp::{evaluate, Cell, CredentialCells, EncodeTerm},
    lower::lower,
    plan::GenerationMode,
    witness::prover_toml,
    Error,
};
use std::{cell::RefCell, collections::HashMap, io::BufRead};

// Memoize only the deterministic term encoding, never a query or its answer.
#[derive(Default)]
struct Catalog(RefCell<HashMap<Term, Cell>>);
impl EncodeTerm for Catalog {
    fn encode(&self, term: &Term) -> Result<Cell, Error> {
        let mut cache = self.0.borrow_mut();
        if let Some(c) = cache.get(term) {
            return Ok(*c);
        }
        let c = SuiteEncoder.encode(term)?;
        cache.insert(term.clone(), c);
        Ok(c)
    }
}

#[path = "assurance/terms.rs"]
mod terms;

fn run(v: &Value, enc: &Catalog, out: &mut Value) -> Result<(), Error> {
    let text = v["query"].as_str().unwrap();
    let bounds = Bounds {
        credentials: v["bounds"][0].as_u64().unwrap() as u32,
        quads_per_credential: v["bounds"][1].as_u64().unwrap() as u32,
        rows_per_table: v["bounds"][2].as_u64().unwrap() as u32,
    };
    out["stage"] = json!("lower");
    let p = lower(text, bounds)?;
    out["plan"] = json!(blake3::Hash::from(p.hash_for(GenerationMode::Operator))
        .to_hex()
        .as_str());
    out["stage"] = json!("dataset");
    let mut vocabulary = Vec::new();
    let mut quads = Vec::new();
    for triple in oxttl::NTriplesParser::new().for_slice(v["data"].as_str().unwrap().as_bytes()) {
        let t = triple.map_err(|e| Error::Invalid(e.to_string()))?;
        let mut q = [Cell::default(); 4];
        for (i, term) in [Term::from(t.subject), t.predicate.into(), t.object]
            .into_iter()
            .enumerate()
        {
            q[i] = enc.encode(&term)?;
            if q[i].kind == 2 {
                q[i].scope = 1;
            }
            vocabulary.push(term);
        }
        quads.push(q);
    }
    let data = [CredentialCells::supplied(quads)];
    out["stage"] = json!("evaluate");
    let mut trace = evaluate(&p, &data, enc)?;
    out["lengths"] = json!(trace
        .tables
        .iter()
        .map(|t| t.rows.len())
        .collect::<Vec<_>>());
    out["stage"] = json!("release");
    let answer = trace.release(&p, &vocabulary, enc)?;
    out["answer"] = match &answer {
        Answer::Ask(v) => json!({"ask": v}),
        Answer::Construct { ntriples } => json!({"resultGraph": ntriples}),
        Answer::Select { variables, rows } => json!({
            "vars": variables,
            "rows": rows.iter().map(|r| r.iter().map(|c| c.as_ref().map(ToString::to_string))
                    .collect::<Vec<_>>()).collect::<Vec<_>>()
        }),
    };
    if v["emit"] == true {
        out["stage"] = json!("generate");
        let pkg = generate_operator_fixture(&p)?;
        out["files"] = json!(pkg.files);
        out["stage"] = json!("serialize");
        // Fixture binding only. No credential authentication or protocol request.
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        out["toml"] = json!(prover_toml(&p, &data, enc, &trace, digest, [3; 32])?);
        // Independent of the trace, give the harness a term -> cell dictionary
        // to decode result fields from the actual TOML passed to Nargo.
        let mut dictionary = json!({});
        for t in vocabulary {
            terms::encode(&t, &mut dictionary)?;
        }
        out["dictionary"] = dictionary;
    }
    out["stage"] = json!("ok");
    Ok(())
}

fn main() {
    let enc = Catalog::default();
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let mut out = json!({"id": v["id"]});
        if let Err(e) = run(&v, &enc, &mut out) {
            out["error"] = json!(format!("{e:?}"));
        }
        println!("{out}");
    }
}
