//! Prepare one synthetic fixture for the resumable measurement driver.
#[path = "../tests/fixture/mod.rs"]
mod fixture;
use fixture::{Fixture, DIGEST, SALT};
use serde_json::{json, Value};
use sparq_zk_acir::emit;
use sparq_zk_query::{codegen, witness};
use std::{fs, path::Path, time::Instant};

fn run(mut case: Value, dir: &Path, controls: bool) -> Result<Value, Box<dyn std::error::Error>> {
    if let Some(name) = case.as_str() {
        case = fixture::catalogue(name);
    }
    let p = fixture::plan(&case)?;
    let start = Instant::now();
    let prepared = emit(&p, None)?;
    let prepare = start.elapsed().as_secs_f64();
    let f = Fixture::new(&case)?;
    let start = Instant::now();
    let acir = emit(&f.plan, Some(f.input()))?;
    let witness = start.elapsed().as_secs_f64();
    assert_eq!(
        prepared.artifact, acir.artifact,
        "witness changed the program"
    );
    fs::write(dir.join("direct.json"), acir.artifact.to_string())?;
    fs::write(dir.join("direct.gz"), acir.witness.unwrap())?;
    fs::write(dir.join("expected"), &f.public)?;
    let start = Instant::now();
    let package = codegen::generate(&f.plan)?;
    let generate = start.elapsed().as_secs_f64();
    for (name, source) in package.files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
    }
    let start = Instant::now();
    let toml = witness::prover_toml_enveloped(
        &f.plan,
        &f.credentials,
        &f.trace,
        DIGEST,
        SALT,
        witness::EnvelopeInput {
            policy: &f.policy,
            evidence: &f.evidence,
            revealed: None,
        },
    )?;
    let render = start.elapsed().as_secs_f64();
    fs::write(dir.join(&package.name).join("Prover.toml"), toml)?;
    if controls {
        f.controls();
    }
    Ok(
        json!({"plan":package.name,"acir_generate_s":prepare,"acir_witness_s":witness,
        "noir_generate_s":generate,"noir_render_s":render,"opcodes":acir.opcodes,"sections":acir.sections}),
    )
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let case = serde_json::from_slice(&fs::read(args.next().unwrap()).unwrap()).unwrap();
    let path = args.next().unwrap();
    let result = run(case, Path::new(&path), args.next().is_some())
        .unwrap_or_else(|e| json!({"error":e.to_string()}));
    println!("{result}");
}
