//! Holder ↔ enclave messages over vsock, and the enclave's request handler.
//!
//! Each message is a 4-byte big-endian length followed by that many bytes of
//! JSON. The holder sends one [`EnclaveRequest`]; the enclave answers with one
//! [`EnclaveResponse`].

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use sparq_proved_evaluator_model::authenticated_rdf::{Request, SignedCredential};

use crate::{METHOD_VERSION, PLATFORM, Rejected, Statement, TeeProof, statement_digest};

/// vsock port the enclave listens on.
pub const PORT: u32 = 5005;
/// Largest message accepted in either direction.
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;

/// What the holder sends the enclave.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnclaveRequest {
    pub request: Request,
    pub credentials: Vec<SignedCredential>,
    pub salt: [u8; 32],
}

/// What the enclave answers.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum EnclaveResponse {
    Presentation {
        /// Boxed: the journal dwarfs the rejection variant.
        statement: Box<Statement>,
        proof: TeeProof,
    },
    Rejected(String),
}

/// Produces evidence over `user_data` (the statement digest) and `nonce` (the
/// request nonce): the Nitro Secure Module inside an enclave, the Confidential
/// Space launcher ([`crate::confidential_space::TokenAttester`]), or a test
/// double.
pub trait Attester {
    fn attest(&mut self, user_data: &[u8; 32], nonce: &[u8; 32]) -> Result<Vec<u8>, Rejected>;
}

/// Enclave side: evaluates the request over the credentials with the same
/// admission checks and relation as `disclosed-reevaluation`, then attests
/// the statement digest.
pub fn handle(message: &[u8], attester: &mut impl Attester) -> EnclaveResponse {
    let request: EnclaveRequest = match serde_json::from_slice(message) {
        Ok(request) => request,
        Err(_) => return EnclaveResponse::Rejected("malformed enclave request".into()),
    };
    let result =
        evaluate(&request.request, request.credentials, request.salt).and_then(|statement| {
            let proof = attest(PLATFORM, &request.request, &statement, attester)?;
            Ok(EnclaveResponse::Presentation {
                statement: Box::new(statement),
                proof,
            })
        });
    result.unwrap_or_else(|Rejected(reason)| EnclaveResponse::Rejected(reason.into()))
}

/// Evaluates `request` over `credentials` with the same admission checks and
/// relation as `disclosed-reevaluation`; every platform runs this unchanged.
///
/// # Errors
/// Whatever `disclosed-reevaluation` rejects.
pub fn evaluate(
    request: &Request,
    credentials: Vec<SignedCredential>,
    salt: [u8; 32],
) -> Result<Statement, Rejected> {
    sparq_vcq_disclosed::evaluate_private(request, credentials, salt)
}

/// Asks `attester` for evidence over the [statement digest](statement_digest)
/// of `statement` and `request.nonce`, and wraps it as a `platform` proof.
///
/// # Errors
/// The attester's refusal.
pub fn attest(
    platform: &str,
    request: &Request,
    statement: &Statement,
    attester: &mut impl Attester,
) -> Result<TeeProof, Rejected> {
    let attestation = attester.attest(&statement_digest(statement), &request.nonce)?;
    Ok(TeeProof {
        version: METHOD_VERSION,
        platform: platform.into(),
        attestation,
    })
}

/// Draws a fresh commitment salt from the operating system's random number
/// generator. A holder draws one for each presentation, so the dataset
/// commitment reveals nothing about credentials it has committed to before.
/// Commitments refuse the all-zero salt, so it draws again on that value.
///
/// # Errors
/// The operating system has no randomness to give.
pub fn draw_salt() -> Result<[u8; 32], Rejected> {
    use ring::rand::{SecureRandom, SystemRandom};
    let random = SystemRandom::new();
    nonzero_salt(|salt| {
        random
            .fill(salt)
            .map_err(|_| Rejected("no operating-system randomness for the salt"))
    })
}

fn nonzero_salt(
    mut fill: impl FnMut(&mut [u8; 32]) -> Result<(), Rejected>,
) -> Result<[u8; 32], Rejected> {
    let mut salt = [0; 32];
    while salt == [0; 32] {
        fill(&mut salt)?;
    }
    Ok(salt)
}

/// Writes one length-prefixed message.
pub fn write_message(stream: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(body.len())
        .ok()
        .filter(|n| *n as usize <= MAX_MESSAGE_BYTES)
        .ok_or_else(|| std::io::Error::other("message too long"))?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// Reads one length-prefixed message, rejecting one longer than
/// [`MAX_MESSAGE_BYTES`] before allocating for it.
pub fn read_message(stream: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_MESSAGE_BYTES {
        return Err(std::io::Error::other("message too long"));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_all_zero_salt_is_drawn_again() {
        let mut draws = [[0; 32], [0; 32], [7; 32], [8; 32]].into_iter();
        let salt = nonzero_salt(|salt| {
            *salt = draws.next().unwrap();
            Ok(())
        });
        assert_eq!(salt.unwrap(), [7; 32]);
        assert_eq!(draws.next(), Some([8; 32]));
    }

    #[test]
    fn a_failed_draw_is_an_error() {
        assert!(nonzero_salt(|_| Err(Rejected("no randomness"))).is_err());
    }
}
