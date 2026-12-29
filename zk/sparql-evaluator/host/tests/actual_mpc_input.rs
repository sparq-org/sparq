//! Runs the MPC input guest in the executor. Only the last test makes a proof, and CI skips it.
//!
//! The fixture is `holder-0.json` from the example `flatmates` in `proof-methods/mpc-input`. Its issuer,
//! credentials and amounts are synthetic. It needs a new copy when the encoding or the witness changes.
#![cfg(feature = "mpc-input")]

use risc0_zkvm::{Executor, ExecutorEnv, ExitCode, ExternalProver, SessionInfo};
use sha2::{Digest, Sha256};
use sparq_mpc_input::{Journal, Witness, check_journal, evaluate};
use sparq_proved_evaluator::AcceptedGuest;
use sparq_proved_evaluator::mpc_input::{embedded_artifact, embedded_pin, prove, verify};
use sparq_proved_evaluator_model::authenticated_rdf::Cryptosuite;

/// The message of `reject` in `methods/guest-mpc-input`, as the SDK shows it.
const ABORT: &str = "Guest panicked: the MPC input does not follow from the credentials";

fn fixture() -> (Vec<[[u64; 4]; 3]>, Witness) {
    serde_json::from_str(include_str!("fixtures/mpc_input_holder.json")).unwrap()
}

/// Goes to the guest without the checks of the host.
fn execute(witness: &Witness) -> Result<SessionInfo, Vec<String>> {
    let r0vm = std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH names r0vm 3.2.0");
    let env = ExecutorEnv::builder().write(witness).unwrap().build().unwrap();
    ExternalProver::new("actual-mpc-input-guest", r0vm)
        .execute(env, embedded_artifact())
        .map_err(|error| error.chain().map(ToString::to_string).collect())
}

fn changed(change: impl FnOnce(&mut Witness)) -> Witness {
    let (_, mut witness) = fixture();
    change(&mut witness);
    witness
}

#[test]
fn the_fixture_is_current() {
    let (commitments, witness) = fixture();
    let journal = evaluate(&witness).unwrap();
    let request = &witness.credentials.request;
    check_journal(&journal, request, &witness.statement, &commitments).unwrap();
}

#[test]
#[ignore = "needs RISC0_SERVER_PATH"]
fn the_guest_accepts_what_the_relation_accepts() {
    let (_, witness) = fixture();
    let session = execute(&witness).unwrap();
    assert_eq!(session.exit_code, ExitCode::Halted(0));
    let journal: Journal = session.journal.decode().unwrap();
    assert_eq!(journal, evaluate(&witness).unwrap());
}

/// The guest replaces the hash function, but not the field code of P-256.
#[test]
#[ignore = "needs RISC0_SERVER_PATH"]
fn the_guest_checks_p256_signatures() {
    use p256::ecdsa::signature::Signer;
    let key = p256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let hash = |text: &str| Sha256::digest(sparq_canon::canonicalize_nquads(text).unwrap());
    let mut witness = changed(|w| {
        w.credentials.request.policy.cryptosuite = Cryptosuite::EcdsaRdfc2019;
        w.credentials.request.policy.authorization[0].public_key =
            key.verifying_key().to_sec1_point(true).as_bytes().to_vec();
        for c in &mut w.credentials.dataset.credentials {
            c.proof_config = c.proof_config.replace("eddsa-rdfc-2022", "ecdsa-rdfc-2019");
            let message = [hash(&c.proof_config), hash(&c.document)].concat();
            let signature: p256::ecdsa::Signature = key.sign(&message);
            c.signature = signature.to_bytes().to_vec();
        }
    });
    let journal: Journal = execute(&witness).unwrap().journal.decode().unwrap();
    assert_eq!(journal, evaluate(&witness).unwrap());

    witness.credentials.dataset.credentials[1].signature[40] ^= 1;
    let errors = execute(&witness).expect_err("a changed signature was accepted");
    assert!(errors.iter().any(|e| e == ABORT), "{errors:?}");
}

#[test]
#[ignore = "needs RISC0_SERVER_PATH"]
fn the_guest_refuses_a_changed_witness() {
    let cases = [
        ("a word of a part", changed(|w| w.openings[1].parts[0][0] ^= 1)),
        ("the signature", changed(|w| w.credentials.dataset.credentials[1].signature[0] ^= 1)),
        ("the run", changed(|w| w.statement.run[0] ^= 1)),
        ("the query", changed(|w| w.statement.query.push(' '))),
    ];
    for (what, witness) in cases {
        let errors = execute(&witness).err().unwrap_or_else(|| panic!("{what}: accepted"));
        assert!(errors.iter().any(|e| e == ABORT), "{what}: {errors:?}");
    }
}

/// CI runs all ignored tests, so this one also needs a variable.
#[test]
#[ignore = "makes a real proof, which needs RISC0_SERVER_PATH, a large machine and SPARQ_REAL_PROOF=1"]
fn a_real_proof_verifies_only_for_its_own_run() {
    if std::env::var_os("SPARQ_REAL_PROOF").is_none_or(|v| v != "1") {
        eprintln!("skipped: SPARQ_REAL_PROOF is not 1");
        return;
    }
    let r0vm = std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH names r0vm 3.2.0");
    let guest =
        AcceptedGuest::from_artifact(embedded_artifact().to_vec(), &embedded_pin()).unwrap();
    let (commitments, witness) = fixture();
    let (request, statement) = (&witness.credentials.request, &witness.statement);
    let proof = prove(&witness, r0vm.as_ref(), &guest).unwrap();
    let journal = verify(&proof, request, statement, &commitments, &guest).unwrap();
    assert_eq!(journal, evaluate(&witness).unwrap());

    let mut other_nonce = request.clone();
    other_nonce.nonce[0] ^= 1;
    assert!(verify(&proof, &other_nonce, statement, &commitments, &guest).is_err());
    let mut other_run = statement.clone();
    other_run.run[0] ^= 1;
    assert!(verify(&proof, request, &other_run, &commitments, &guest).is_err());
    let mut other_commitments = commitments.clone();
    other_commitments[0][0][0] ^= 1;
    assert!(verify(&proof, request, statement, &other_commitments, &guest).is_err());
    // Another accepted image.
    let exact = sparq_proved_evaluator::embedded_artifact();
    let pin = sparq_proved_evaluator::embedded_pin();
    let other_guest = AcceptedGuest::from_artifact(exact.to_vec(), &pin).unwrap();
    assert!(verify(&proof, request, statement, &commitments, &other_guest).is_err());
    // A receipt that fails only its own check: the journal still says what the verifier expects.
    let mut unproved = proof;
    let risc0_zkvm::InnerReceipt::Succinct(inner) = &mut unproved.receipt.inner else {
        panic!("the proof is succinct")
    };
    inner.seal[0] ^= 1;
    assert!(verify(&unproved, request, statement, &commitments, &guest).is_err());
}
