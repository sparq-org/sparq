//! Prepare one synthetic fixture for one backend of the measurement driver.
#[path = "../tests/fixture/mod.rs"]
mod fixture;
use fixture::Fixture;
use serde_json::{json, Value};
use sparq_zk_acir::emit;
use sparq_zk_query::{codegen, statement, Error};
use std::{fs, path::Path, time::Instant};

fn run(
    mut case: Value,
    dir: &Path,
    backend: &str,
    controls: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    if let Some(name) = case.as_str() {
        case = fixture::catalogue(name);
    }
    let f = Fixture::new(&case)?;
    let terms = case["resultTerms"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|value| value.as_str().unwrap().parse::<oxrdf::Term>())
        .collect::<Result<Vec<_>, _>>()?;
    let answer_verify = f.check_release(&terms)?.as_secs_f64();
    fs::write(dir.join("expected"), &f.public)?;
    if backend == "acir" {
        let start = Instant::now();
        let prepared = emit(&f.plan, None)?;
        let prepare = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let acir = emit(&f.plan, Some(f.input()))?;
        let witness = start.elapsed().as_secs_f64();
        assert_eq!(
            prepared.artifact, acir.artifact,
            "witness changed the program"
        );
        fs::write(dir.join("direct.json"), acir.artifact.to_string())?;
        fs::write(dir.join("direct.gz"), acir.witness.unwrap())?;
        let outputs = if controls { f.controls() } else { Vec::new() };
        return Ok(json!({
            "operator_controls": outputs,
            "plan": format!("query_{}", &statement::hex(f.plan.hash())[2..]),
            "answer_verify_s": answer_verify,
            "acir_generate_s": prepare, "acir_witness_s": witness,
            "opcodes": acir.opcodes, "sections": acir.sections
        }));
    }
    assert_eq!(backend, "noir");
    let start = Instant::now();
    let package = codegen::generate(&f.plan)?;
    let generate = start.elapsed().as_secs_f64();
    for (name, source) in package.files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
    }
    let start = Instant::now();
    let toml = f.noir_toml()?;
    let render = start.elapsed().as_secs_f64();
    fs::write(dir.join(&package.name).join("Prover.toml"), toml)?;
    let mut outputs = Vec::new();
    if controls {
        fs::write(
            dir.join(&package.name).join("Result.toml"),
            f.noir_trace(&f.altered_result())?,
        )?;
        for (label, trace) in f.altered_outputs() {
            let path = dir
                .join(&package.name)
                .join(format!("Output{}.toml", outputs.len()));
            fs::write(path, f.noir_trace(&trace)?)?;
            outputs.push(label);
        }
    }
    Ok(
        json!({"plan": package.name, "noir_generate_s": generate, "noir_render_s": render,
        "answer_verify_s": answer_verify, "operator_controls": outputs}),
    )
}

fn error_status(error: &(dyn std::error::Error + 'static)) -> &'static str {
    match error.downcast_ref::<Error>() {
        Some(
            Error::Unsupported(_)
            | Error::Excluded(_)
            | Error::Capacity(_)
            | Error::Parse(_)
            | Error::EvaluationCapacity
            | Error::RowBucketsNotAllowed
            | Error::DuplicateCredential,
        ) => "refused",
        Some(Error::Invalid(reason)) if reason == "issuer authorization set" => "refused",
        _ => "failed",
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let case = serde_json::from_slice(&fs::read(args.next().unwrap()).unwrap()).unwrap();
    let path = args.next().unwrap();
    let backend = args.next().expect("specify acir or noir");
    let result = run(case, Path::new(&path), &backend, args.next().is_some()).unwrap_or_else(|e| {
        let status = error_status(e.as_ref());
        json!({"status":status, "error":e.to_string()})
    });
    println!("{result}");
}

#[test]
fn duplicate_credentials_are_refused_by_the_campaign() {
    assert_eq!(error_status(&Error::DuplicateCredential), "refused");
    assert_eq!(
        error_status(&Error::Infrastructure("tool".into())),
        "failed"
    );
}
