//! Proves the input of one holder of an MPC run, and verifies the proof.
//!
//! ```text
//! prove_mpc_input FILE LOCAL_R0VM            prints times and the size of the proof
//! prove_mpc_input FILE LOCAL_R0VM cycles     only counts the cycles of the guest
//! ```
//!
//! `FILE` is from the example `flatmates` in `proof-methods/mpc-input`. A real verifier builds the
//! request and the statement by itself, and approves the guest image. This program takes the first two
//! from the file and approves its own image. The times are of one machine.

use sparq_mpc_input::Witness;
use sparq_proved_evaluator::AcceptedGuest;
use sparq_proved_evaluator::mpc_input::{embedded_artifact, embedded_pin, prove, verify};
use std::error::Error;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (file, r0vm, only_cycles) = match &args[..] {
        [file, r0vm] => (file, r0vm, false),
        [file, r0vm, cycles] if cycles == "cycles" => (file, r0vm, true),
        _ => return Err("usage: prove_mpc_input FILE LOCAL_R0VM [cycles]".into()),
    };
    let (commitments, witness): (Vec<[[u64; 4]; 3]>, Witness) =
        serde_json::from_slice(&std::fs::read(file)?)?;
    if only_cycles {
        let env = risc0_zkvm::ExecutorEnv::builder().write(&witness)?.build()?;
        let executor = risc0_zkvm::ExternalProver::new("local", r0vm);
        let session = risc0_zkvm::Executor::execute(&executor, env, embedded_artifact())?;
        let cycles: u64 = session.segments.iter().map(|s| u64::from(s.cycles)).sum();
        println!("{{\"cycles\":{cycles},\"segments\":{}}}", session.segments.len());
        return Ok(());
    }
    let guest = AcceptedGuest::from_artifact(embedded_artifact().to_vec(), &embedded_pin())?;
    let begin = Instant::now();
    let proof = prove(&witness, Path::new(r0vm), &guest)?;
    let prove_seconds = begin.elapsed().as_secs_f64();
    let begin = Instant::now();
    let request = &witness.credentials.request;
    verify(&proof, request, &witness.statement, &commitments, &guest)?;
    println!(
        "{{\"prove_seconds\":{prove_seconds:.1},\"verify_seconds\":{:.4},\"proof_bytes\":{}}}",
        begin.elapsed().as_secs_f64(),
        bincode::serialize(&proof)?.len()
    );
    Ok(())
}
