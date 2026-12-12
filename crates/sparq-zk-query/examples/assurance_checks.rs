// Export fixture plans and inputs. The wiring checker is a separate Python program.
#[path = "../tests/support/authenticated.rs"]
#[allow(dead_code)]
mod authenticated;
#[path = "../tests/support/fixture.rs"]
#[allow(dead_code)]
mod fixture;

use serde_json::{json, Value};
use sparq_zk_query::{
    capacity::Bounds,
    codegen,
    credential::{assemble_issuer_dataset, SuiteEncoder},
    interp::{evaluate, evaluate_dataset, Cell, EncodeTerm},
    lower::lower,
    plan::{Expr, GenerationMode, Operator, Parameter, Plan, Slot},
    plan_closed::{ClosedOperator as C, Predicate},
    statement::{binding, hex},
    witness::{prover_toml, prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
};
use std::{env, fs, io, path::Path};

fn slot(s: &Slot) -> Value {
    match s {
        Slot::Variable(v) => json!({"v":v}),
        Slot::Parameter(p) => json!({"p":p}),
    }
}
fn expr(e: &Expr) -> Value {
    match e {
        Expr::Term(s) => slot(s),
        Expr::Compare(op, l, r) => json!([format!("{op:?}"), expr(l), expr(r)]),
        _ => panic!("expression outside scope: {e:?}"),
    }
}
fn predicate(p: &Predicate) -> Value {
    match p {
        Predicate::Not(x) => json!(["not", predicate(x)]),
        Predicate::SemiJoin(i) => json!(["semi", i]),
        Predicate::Exists(ids) => json!(["exists", ids]),
        _ => panic!("predicate outside scope: {p:?}"),
    }
}
fn cell(c: Cell) -> Value {
    json!({"bound":c.bound, "kind":c.kind,"enc":hex(c.enc),"key_class":c.key_class,
        "key":hex(c.key),"dt":hex(c.dt),"lang":hex(c.lang),"scope":c.scope})
}
fn export(plan: &Plan, auth: bool) -> Value {
    let b = plan.bounds();
    let mode = if auth {
        GenerationMode::CanonicalEnvelope
    } else {
        GenerationMode::Operator
    };
    let nodes: Vec<_> = plan
        .nodes()
        .iter()
        .map(|node| {
            let op = match &node.operator {
                Operator::Scan(p) => json!(["scan", p.each_ref().map(slot)]),
                Operator::Project(i) => json!(["project", i]),
                Operator::Join(i, j) => json!(["join", i, j]),
                Operator::Filter(i, e) => json!(["filter", i, expr(e)]),
                Operator::Closed(C::Filter {
                    input,
                    predicate: p,
                    context: None,
                }) => json!(["closed", input, predicate(p)]),
                Operator::Values(rows) => json!(["values", rows]),
                x => panic!("operator outside scope: {x:?}"),
            };
            json!({"op":op, "vars":node.output.variables, "capacity":node.output.capacity})
        })
        .collect();
    let params: Vec<_> = plan
        .parameters()
        .iter()
        .map(|p| match p {
            Parameter::Term(t) => {
                json!({"term":t.to_string(),"cell":cell(SuiteEncoder.encode(t).unwrap())})
            }
            Parameter::Index(i) => json!({"index":i}),
        })
        .collect();
    json!({"mode":format!("{mode:?}"), "bounds":[b.credentials,b.quads_per_credential,b.rows_per_table],
        "quad_bounds":plan.credential_quad_bounds(),"features":plan.envelope_features().mask(),
        "profile":plan.opening_profile().name(),"nodes":nodes, "names":plan.variable_names(),
        "parameters":params,"result":plan.result_node(),"form":format!("{:?}",plan.form()),
        "plan_hash":hex(plan.hash_for(mode))})
}

fn main() {
    let dest = env::args().nth(1).unwrap();
    if dest == "bind" {
        let words: Vec<[u8; 32]> = serde_json::from_reader(io::stdin()).unwrap();
        println!("{}", hex(binding(&words).unwrap()));
        return;
    }
    let cases = fixture::n0_cases();
    let by_id = |id| cases.iter().find(|c| c.name == id).unwrap();
    let ask = by_id("ask-true");
    let join = by_id("join-one-credential");
    let absence = "SELECT ?s WHERE { ?s <urn:p> ?o FILTER NOT EXISTS { ?s <urn:q> ?x } }";
    let one = "<urn:a> <urn:p> <urn:x> .\n";
    let pair = "<urn:a> <urn:p> <urn:x> .\n<urn:a> <urn:q> <urn:y> .\n";
    let bag = "<urn:a> <urn:p> <urn:x> .\n<urn:a> <urn:p> <urn:z> .\n<urn:a> <urn:q> <urn:y> .\n";
    let anti = "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:z> .\n<urn:a> <urn:q> <urn:y> .\n";
    let digest = [7; 32];
    let salt = [3; 32];
    for (id, query, rdf, auth, q, r) in [
        ("ask", ask.query, ask.sources[0].as_str(), false, 4, 2),
        ("join", join.query, join.sources[0].as_str(), false, 4, 4),
        ("absence", absence, anti, false, 4, 4),
        ("signed", ask.query, one, true, 4, 2),
        ("bag", join.query, bag, false, 4, 4),
        ("pair", join.query, pair, false, 4, 4),
        ("empty", ask.query, "", false, 4, 2),
        (
            "ground",
            "ASK { <urn:a> <urn:p> <urn:x> }",
            one,
            false,
            4,
            2,
        ),
        ("single", ask.query, one, false, 4, 2),
        (
            "filtered",
            by_id("ask-false").query,
            ask.sources[0].as_str(),
            false,
            4,
            2,
        ),
        (
            "signed_filter",
            by_id("ask-false").query,
            ask.sources[0].as_str(),
            true,
            8,
            2,
        ),
        ("signed_join", join.query, pair, true, 8, 2),
        ("signed_absence", absence, pair, true, 8, 2),
        (
            "multiplicity",
            "SELECT ?s WHERE {?s <urn:p> ?x VALUES ?s {<urn:a> <urn:a>}}",
            one,
            false,
            4,
            4,
        ),
    ] {
        eprintln!("exporting {id}");
        let base = Path::new(&dest).join(id);
        fs::create_dir_all(&base).unwrap();
        let plan = lower(
            query,
            Bounds {
                credentials: 1,
                quads_per_credential: q,
                rows_per_table: r,
            },
        )
        .unwrap();
        let mut spec = export(&plan, auth);
        let (package, toml) = if auth {
            let creds = [authenticated::canonical_sign(rdf, 0)];
            let policy = authenticated::canonical_policy();
            let dataset = assemble_issuer_dataset(&creds, &policy.trust_members, digest).unwrap();
            let trace = evaluate_dataset(&plan, &dataset, &SuiteEncoder).unwrap();
            spec["document"] = json!(creds[0].credential.document);
            spec["config"] = json!(creds[0].credential.proof_config);
            spec["cells"] = json!(creds[0]
                .cells(0)
                .unwrap()
                .quads
                .iter()
                .map(|quad| quad.map(cell))
                .collect::<Vec<_>>());
            let input = prover_toml_enveloped(
                &plan,
                &creds,
                &trace,
                digest,
                salt,
                EnvelopeInput {
                    policy: &policy,
                    evidence: &EnvelopeWitness::default(),
                    revealed: None,
                },
            )
            .unwrap();
            (codegen::generate(&plan).unwrap(), input)
        } else {
            let (cells, _) = fixture::dataset(rdf);
            let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
            spec["cells"] = json!(cells[0]
                .quads
                .iter()
                .map(|quad| quad.map(cell))
                .collect::<Vec<_>>());
            (
                codegen::generate_operator_fixture(&plan).unwrap(),
                prover_toml(&plan, &cells, &SuiteEncoder, &trace, digest, salt).unwrap(),
            )
        };
        spec["package"] = json!(package.name);
        spec["query"] = json!(query);
        spec["rdf"] = json!(rdf);
        for (path, source) in package.files {
            let path = base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        fs::write(
            base.join("plan.json"),
            serde_json::to_vec_pretty(&spec).unwrap(),
        )
        .unwrap();
        fs::write(base.join("honest.toml"), toml).unwrap();
    }
}
