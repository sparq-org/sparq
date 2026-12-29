// Proves the relation of `sparq-mpc-input` for all input tables of one holder.
#![no_main]

risc0_zkvm::guest::entry!(main);

use risc0_zkvm::sha::{Impl, Sha256};
use sparq_mpc_input::{MAX_WITNESS_BYTES, Witness, evaluate_with};
use std::io::Read;

fn main() {
    let mut bytes = Vec::new();
    let read = risc0_zkvm::guest::env::stdin()
        .take((MAX_WITNESS_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > MAX_WITNESS_BYTES {
        reject();
    }
    let witness: Witness = risc0_zkvm::serde::from_slice(&bytes).unwrap_or_else(|_| reject());
    let journal = evaluate_with(&witness, sha256).unwrap_or_else(|_| reject());
    risc0_zkvm::guest::env::commit(&journal);
}

/// The accelerated SHA-256 of the machine.
fn sha256(bytes: &[u8]) -> [u8; 32] {
    (*Impl::hash_bytes(bytes)).into()
}

fn reject() -> ! {
    risc0_zkvm::guest::abort("the MPC input does not follow from the credentials")
}
