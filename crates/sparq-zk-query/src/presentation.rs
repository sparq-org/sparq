//! Portable prepared-program and presentation values.

use crate::{
    answer::Answer, plan::Plan, request::SignatureMode, statement::RevealedSignature, Error,
};
use sparq_query_protocol::MethodDescriptor;

/// A locally compiled shape and its exact verification key.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub plan: Plan,
    pub verification_key: Vec<u8>,
    pub descriptor: MethodDescriptor,
    /// Locally compiled artifact, for reproducibility checks and export.
    pub artifact: serde_json::Value,
}

/// A presentation carries RDF results and evidence, never a plan, program,
/// verification key, ABI, capacity or public-input blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub request_digest: [u8; 32],
    pub input_commitment: [u8; 32],
    pub signature_mode: u8,
    /// Issuer evidence in credential-slot order, empty in hidden mode.
    pub revealed_signatures: Vec<RevealedSignature>,
    pub result: Answer,
    pub proof: Vec<u8>,
}
impl Presentation {
    /// Canonical local envelope for this draft primitive. The public adapter
    /// additionally applies its complete transport envelope's resource bound.
    pub fn encoded(&self) -> Result<Vec<u8>, Error> {
        let result = match &self.result {
            Answer::Construct { ntriples } => serde_json::json!(ntriples),
            Answer::Ask(value) => serde_json::json!({"boolean":value}),
            Answer::Select { variables, rows } => serde_json::json!({"variables":variables,
                "rows":rows.iter().map(|r|r.iter().map(|t|t.as_ref().map(ToString::to_string)).collect::<Vec<_>>()).collect::<Vec<_>>() }),
        };
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let field = if matches!(self.result, Answer::Construct { .. }) {
            "resultGraph"
        } else {
            "result"
        };
        let mut presentation = serde_json::json!({"requestDigest":URL_SAFE_NO_PAD.encode(self.request_digest),
            "inputCommitment":URL_SAFE_NO_PAD.encode(self.input_commitment),"signatureMode":self.signature_mode,
            (field):result,"proof":URL_SAFE_NO_PAD.encode(&self.proof)});
        if self.signature_mode == SignatureMode::Revealed.word()
            || !self.revealed_signatures.is_empty()
        {
            presentation["revealedSignatures"] = serde_json::json!(self
                .revealed_signatures
                .iter()
                .map(|s| {
                    serde_json::json!({"message": URL_SAFE_NO_PAD.encode(s.message),
                    "publicKey": sparq_zk::sig::public_key_to_hex(&s.key),
                    "signatureHex": sparq_zk::sig::signature_to_hex(&s.signature)})
                })
                .collect::<Vec<_>>());
        }
        serde_json::to_vec(&presentation).map_err(|e| Error::Infrastructure(e.to_string()))
    }
}
