//! Proofs that what a holder shared in an MPC run follows from its signed credentials.
//!
//! The relation is [`sparq_mpc_input::evaluate`]. It runs in its own guest image, so that the images of
//! the query proofs do not change. Load the guest with [`AcceptedGuest::from_artifact`] from a pin that
//! the verifier has approved.
//!
//! Experimental, and not externally audited. See [`sparq_mpc_input`] for what a proof does not show.

use crate::{AcceptedGuest, ArtifactPin, Error, Presentation, prove_with_limit, verify_receipt};
use sha2::{Digest, Sha256};
use sparq_mpc_input::{Journal, MAX_WITNESS_BYTES, Statement, Witness, check_journal, evaluate};
use sparq_proved_evaluator_methods::{SPARQ_MPC_INPUT_GUEST_ELF, SPARQ_MPC_INPUT_GUEST_ID};
use sparq_proved_evaluator_model::authenticated_rdf::Request;
use std::path::Path;

/// The most cycles of one proof.
const SESSION_LIMIT: u64 = 1 << 28;

/// The locally built guest, for review and export.
pub fn embedded_artifact() -> &'static [u8] {
    SPARQ_MPC_INPUT_GUEST_ELF
}

/// The pin of the locally built guest. A verifier has to approve it.
pub fn embedded_pin() -> ArtifactPin {
    ArtifactPin {
        sha256: Sha256::digest(SPARQ_MPC_INPUT_GUEST_ELF).into(),
        image_id: SPARQ_MPC_INPUT_GUEST_ID,
    }
}

/// Proves the input of one holder. The commitments are in the journal.
///
/// # Errors
/// Rejects a witness outside the relation before it starts to prove, and failures of the prover.
pub fn prove(
    witness: &Witness,
    r0vm: &Path,
    guest: &AcceptedGuest,
) -> Result<Presentation, Error> {
    let expected = evaluate(witness).map_err(|e| Error(e.0))?;
    let words = risc0_zkvm::serde::to_vec(witness).map_err(|_| Error("the witness cannot be written"))?;
    if words.len() * 4 > MAX_WITNESS_BYTES {
        return Err(Error("the witness is too large for the guest"));
    }
    let presentation = prove_with_limit(witness, r0vm, &guest.artifact, SESSION_LIMIT)?;
    let request = &witness.credentials.request;
    let journal = verify(&presentation, request, &witness.statement, &expected.commitments, guest)?;
    if journal != expected {
        return Err(Error("the proof has another journal than the relation"));
    }
    Ok(presentation)
}

/// Verifies the proof of one holder. `request` and `statement` come from the verifier's own request
/// and plan. `commitments` are all those that the computing parties agreed on for this holder.
///
/// The run identifier makes a proof useless in any other run, so this needs no nonce store.
///
/// # Errors
/// Rejects proofs that do not verify, and proofs about anything else.
pub fn verify(
    presentation: &Presentation,
    request: &Request,
    statement: &Statement,
    commitments: &[[[u64; 4]; 3]],
    guest: &AcceptedGuest,
) -> Result<Journal, Error> {
    verify_receipt(presentation, guest.image_id)?;
    let journal: Journal =
        presentation.receipt.journal.decode().map_err(|_| Error("the journal cannot be read"))?;
    check_journal(&journal, request, statement, commitments).map_err(|e| Error(e.0))?;
    Ok(journal)
}
