//! Runs the MPC input guest in the executor. This makes no proof.
//!
//! The fixture is `holder-0.json` from the example `flatmates` in `proof-methods/mpc-input`. Its issuer,
//! credentials and amounts are synthetic. It needs a new copy when the encoding or the witness changes.
#![cfg(feature = "mpc-input")]

use risc0_zkvm::{Executor, ExecutorEnv, ExitCode, ExternalProver, SessionInfo};
use sparq_mpc_input::{Journal, Witness, check_journal, evaluate};
use sparq_proved_evaluator::mpc_input::embedded_artifact;

/// The message of `reject` in `methods/guest-mpc-input`, as the SDK shows it.
const ABORT: &str = "Guest panicked: the MPC input does not follow from the credentials";

fn fixture() -> (Vec<[[u64; 4]; 3]>, Witness) {
    serde_json::from_str(include_str!("fixtures/mpc_input_holder.json")).unwrap()
}

/// Goes to the guest without the checks of the host.
fn execute(witness: &Witness) -> Result<SessionInfo, Vec<String>> {
    let r0vm = std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH names r0vm 3.0.6");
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
