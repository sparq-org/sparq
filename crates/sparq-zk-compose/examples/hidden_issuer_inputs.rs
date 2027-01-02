//! Prints honest inputs of the hidden-issuer relation as a `Prover.toml`: one key from a set
//! of 16 has signed a commitment. `proof-methods/vole/circuits/gen.py` reads them. All keys
//! are test keys.

use sparq_zk::field::Fr;
use sparq_zk::sig::{commitment_message, in_circuit_witness, signature_from_hex, SecretKey};
use sparq_zk_compose::issuer::{
    hidden_issuer_prover_toml, key_membership_witness, key_set_root, HiddenIssuerWitness,
};

const DEPTH: u32 = 4;
const SIGNER: u64 = 5;

fn main() {
    let secrets: Vec<_> = (100..116).map(SecretKey::from_seed).collect();
    let keys: Vec<_> = secrets.iter().map(SecretKey::public_key).collect();
    let signer = SIGNER as usize;

    let commitment = Fr::from(0xc0ffeeu64);
    let message = commitment_message(&commitment);
    let signature = signature_from_hex(&secrets[signer].sign_commitment(&commitment))
        .expect("a signature that was just made");
    let witness = HiddenIssuerWitness {
        schnorr: in_circuit_witness(&keys[signer], &message, &signature)
            .expect("the signature of this key"),
        index: SIGNER,
        siblings: key_membership_witness(&keys, DEPTH, SIGNER).expect("a key of the set"),
    };
    let root = key_set_root(&keys, DEPTH).expect("16 keys fit the tree");
    print!(
        "{}",
        hidden_issuer_prover_toml(&Fr::from(42u64), &message, &root, &witness)
    );
}
