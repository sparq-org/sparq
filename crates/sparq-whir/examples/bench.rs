//! Prove/verify timing and proof size for a circuit file.
//!
//! ```text
//! cargo run --release -p sparq-whir --example bench -- <circuit.bin> [num_public]
//! cargo run --release -p sparq-whir --example bench -- <constraints>
//! ```
//!
//! With a number, the circuit is a chain of that many squarings with a public result.
//!
//! The file holds, ark-serialize compressed: `u64 num_variables`, then
//! `Vec<Vec<Vec<(Fr, usize)>>>` = `[A, B, C]` as row-major sparse rows of
//! `(coefficient, column)`, then `Vec<Fr>` = the full assignment `z` (`z[0] = 1`,
//! public inputs next). `num_public` defaults to 1.
//!
//! With `RAW=1` the file is the same without the assignment and uncompressed; the
//! bench then proves a random assignment without the satisfaction check (the same
//! work as a real proof), so the proofs do not verify and verification stops at the
//! final check.
//!
//! Environment overrides of [`Params::default`]: `RATE`, `F0`, `F1`, `KNEE`,
//! `HASH=sha2|blake3`; `REPS` sets the repetition count (default 5).

use std::{sync::Arc, time::Instant};

use ark_ff::UniformRand;
use ark_serialize::CanonicalDeserialize;
use sparq_whir::{Circuit, Fr, Hash, Key, Params};

type Rows = Vec<Vec<(Fr, usize)>>;

fn env<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

/// `z = [1, y, x, x², x⁴, …]`, where `y` closes the chain, with one row per squaring.
fn squarings(constraints: usize) -> (usize, Vec<Rows>, Vec<Fr>) {
    let one = Fr::from(1u64);
    let mut z = vec![one, one, Fr::from(3u64)];
    let mut factors = Rows::new();
    let mut products = Rows::new();
    for i in 0..constraints {
        let (from, square) = (2 + i, z[2 + i] * z[2 + i]);
        factors.push(vec![(one, from)]);
        if i + 1 == constraints {
            z[1] = square;
            products.push(vec![(one, 1)]);
        } else {
            z.push(square);
            products.push(vec![(one, from + 1)]);
        }
    }
    (z.len(), vec![factors.clone(), factors, products], z)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: bench <circuit.bin> [num_public] | bench <constraints>")?;
    let num_public: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(1);
    let raw = std::env::var_os("RAW").is_some();
    let generated = path.parse().ok();
    let bytes = if generated.is_some() { Vec::new() } else { std::fs::read(path)? };
    let mut reader = &bytes[..];
    let (num_variables, matrices, z) = if let Some(constraints) = generated {
        squarings(constraints)
    } else if raw {
        let n = usize::try_from(u64::deserialize_uncompressed_unchecked(&mut reader)?)?;
        let matrices: Vec<Rows> = Vec::deserialize_uncompressed_unchecked(&mut reader)?;
        let mut rng = ark_std::test_rng();
        let mut z: Vec<Fr> = (0..n).map(|_| Fr::rand(&mut rng)).collect();
        z[0] = Fr::from(1u64);
        (n, matrices, z)
    } else {
        let n = usize::try_from(u64::deserialize_compressed(&mut reader)?)?;
        let matrices: Vec<Rows> = Vec::deserialize_compressed_unchecked(&mut reader)?;
        let z: Vec<Fr> = Vec::deserialize_compressed_unchecked(&mut reader)?;
        (n, matrices, z)
    };
    let [a, b, c]: [Rows; 3] = matrices
        .try_into()
        .map_err(|_| "expected exactly three matrices")?;

    let mut params = Params::default();
    if let Some(rate) = env("RATE") {
        params.rate = rate;
    }
    if let Some(f) = env("F0") {
        params.folds[0] = f;
    }
    if let Some(f) = env("F1") {
        params.folds[1] = f;
    }
    if let Some(knee) = env("KNEE") {
        params.knee = knee;
    }
    match std::env::var("HASH").as_deref() {
        Ok("sha2") => params.hash = Hash::Sha2,
        Ok("blake3") => params.hash = Hash::Blake3,
        _ => {}
    }
    let reps: usize = env("REPS").unwrap_or(5);

    let t = Instant::now();
    let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, num_variables, num_public)?);
    let build = t.elapsed();
    let t = Instant::now();
    let key = Key::new(circuit.clone(), params)?;
    let key_time = t.elapsed();
    let rewritten = circuit.rewritten();
    println!(
        "constraints {} variables {} build {build:?} key {key_time:?} {params:?}",
        circuit.constraints(),
        circuit.variables(),
    );
    println!("{rewritten:?}");
    println!("{key:?} worst-case bytes {}", key.worst_case_proof_bytes());

    let public = &z[1..=num_public];
    let (mut prove_ms, mut verify_ms, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
    let mut laps_total: Vec<(&'static str, f64)> = Vec::new();
    for _ in 0..reps {
        let t = Instant::now();
        let proof = if raw {
            key.prove_unchecked(&z, b"bench")?
        } else {
            key.prove(&z, b"bench")?
        };
        prove_ms.push(t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        let laps = match key.verify_profiled(public, b"bench", &proof) {
            Ok(laps) => laps,
            Err(_) if raw => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        verify_ms.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(proof.len(), key.proof_bytes());
        // Unpadded payload: both length prefixes plus NARG and hints.
        let narg = u32::from_be_bytes(proof[..4].try_into()?) as usize;
        let hints = u32::from_be_bytes(proof[4 + narg..8 + narg].try_into()?) as usize;
        sizes.push(8 + narg + hints);
        for (i, (name, d)) in laps.into_iter().enumerate() {
            if laps_total.len() <= i {
                laps_total.push((name, 0.0));
            }
            laps_total[i].1 += d.as_secs_f64() * 1e3 / reps as f64;
        }
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    println!(
        "prove {:.1} ms  verify {:.2} ms  proof {} bytes (fixed; unpadded payload max {})",
        median(&mut prove_ms),
        median(&mut verify_ms),
        key.proof_bytes(),
        sizes.iter().max().copied().unwrap_or(0),
    );
    let laps: Vec<String> = laps_total
        .iter()
        .map(|(n, ms)| format!("{n} {ms:.2}"))
        .collect();
    println!("verify phases (mean ms): {}", laps.join(", "));
    Ok(())
}
