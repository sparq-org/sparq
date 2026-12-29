use crate::codec::{bytes, err, hex, word, Result};
use serde::{
    de::{Error as _, SeqAccess, Visitor},
    Deserialize, Serialize,
};
use serde_json::{json, Value};
use sparq_zk::sig;
use sparq_zk_query::{
    answer::Answer,
    capacity::MAX_CREDENTIALS,
    method::Presentation,
    request::Request,
    statement::{RecordIdentifiers, RevealedSignature},
};
use std::fmt;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ask {
    pub boolean: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Select {
    pub variables: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum AnswerWire {
    Ask(Ask),
    Select(Select),
}
impl AnswerWire {
    pub fn from_answer(answer: &Answer) -> Result<Self> {
        Ok(match answer {
            Answer::Construct { .. } => {
                return Err("CONSTRUCT is outside the Node catalogue".into())
            }
            Answer::Ask(boolean) => Self::Ask(Ask { boolean: *boolean }),
            Answer::Select { variables, rows } => Self::Select(Select {
                variables: variables.clone(),
                rows: rows
                    .iter()
                    .map(|r| {
                        r.iter()
                            .map(|t| t.as_ref().map(ToString::to_string))
                            .collect()
                    })
                    .collect(),
            }),
        })
    }
    pub fn answer(&self) -> Result<Answer> {
        Ok(match self {
            Self::Ask(a) => Answer::Ask(a.boolean),
            Self::Select(a) => Answer::Select {
                variables: a.variables.clone(),
                rows: a
                    .rows
                    .iter()
                    .map(|r| {
                        r.iter()
                            .map(|t| t.as_deref().map(str::parse).transpose().map_err(err))
                            .collect()
                    })
                    .collect::<Result<_>>()?,
            },
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevealedSignatureWire {
    securing_mechanism: String,
    cryptosuite: String,
    verification_method: String,
    // Named exactly when the request accepts open issuers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issuer: Option<String>,
    message: String,
    public_key: String,
    signature_hex: String,
}
impl RevealedSignatureWire {
    fn native(&self) -> Result<RevealedSignature> {
        let message = word(&self.message)?;
        if self.public_key.len() != 64 || self.signature_hex.len() != 128 {
            return Err("revealed credential signature encoding".into());
        }
        let key =
            sig::public_key_from_hex(&self.public_key).ok_or("revealed issuer key encoding")?;
        let signature = sig::signature_from_hex(&self.signature_hex)
            .ok_or("revealed credential signature encoding")?;
        let iri = |s: &str| oxrdf::NamedNode::new(s).map_err(err);
        Ok(RevealedSignature {
            identifiers: RecordIdentifiers {
                securing_mechanism: iri(&self.securing_mechanism)?,
                cryptosuite: self.cryptosuite.clone(),
                verification_method: iri(&self.verification_method)?,
                issuer: self.issuer.as_deref().map(iri).transpose()?,
            },
            key,
            message,
            signature,
        })
    }
    fn from_native(s: &RevealedSignature) -> Self {
        let id = &s.identifiers;
        Self {
            securing_mechanism: id.securing_mechanism.as_str().into(),
            cryptosuite: id.cryptosuite.clone(),
            verification_method: id.verification_method.as_str().into(),
            issuer: id.issuer.as_ref().map(|i| i.as_str().into()),
            message: hex(&s.message),
            public_key: sig::public_key_to_hex(&s.key),
            signature_hex: sig::signature_to_hex(&s.signature),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PresentationWire {
    pub request_digest: String,
    pub input_commitment: String,
    pub signature_mode: u8,
    // Preserve explicit empty arrays for the compact JSON byte limit.
    #[serde(
        default,
        deserialize_with = "present_signatures",
        skip_serializing_if = "Option::is_none"
    )]
    revealed_signatures: Option<Vec<RevealedSignatureWire>>,
    pub result: AnswerWire,
    pub proof: String,
}

fn present_signatures<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Vec<RevealedSignatureWire>>, D::Error> {
    struct ExcessDisclosure;
    impl<'de> Deserialize<'de> for ExcessDisclosure {
        fn deserialize<D: serde::Deserializer<'de>>(_: D) -> std::result::Result<Self, D::Error> {
            Err(D::Error::custom(
                "capacity refusal: revealed credential count",
            ))
        }
    }

    struct Signatures;
    impl<'de> Visitor<'de> for Signatures {
        type Value = Vec<RevealedSignatureWire>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an array of revealed signatures")
        }

        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut signatures = Vec::new();
            for _ in 0..MAX_CREDENTIALS {
                let Some(signature) = seq.next_element()? else {
                    return Ok(signatures);
                };
                signatures.push(signature);
            }
            // Detect the next entry before reading any of its contents.
            seq.next_element::<ExcessDisclosure>().map(|_| signatures)
        }
    }
    deserializer.deserialize_seq(Signatures).map(Some)
}

impl PresentationWire {
    pub fn native(&self, request: &Request) -> Result<Presentation> {
        let signatures = self.revealed_signatures.as_deref().unwrap_or_default();
        request
            .check_signature_disclosure(self.signature_mode, signatures.len())
            .map_err(err)?;
        let limits = request.stored().requirements().resources();
        if serde_json::to_vec(self).map_err(err)?.len() > limits.presentation_bytes() as usize {
            return Err("presentation bytes capacity".into());
        }
        Ok(Presentation {
            request_digest: word(&self.request_digest)?,
            input_commitment: word(&self.input_commitment)?,
            signature_mode: self.signature_mode,
            revealed_signatures: signatures
                .iter()
                .map(RevealedSignatureWire::native)
                .collect::<Result<_>>()?,
            result: self.result.answer()?,
            proof: bytes(&self.proof)?,
        })
    }
    pub fn from_native(p: &Presentation) -> Result<Self> {
        Ok(Self {
            request_digest: hex(&p.request_digest),
            input_commitment: hex(&p.input_commitment),
            signature_mode: p.signature_mode,
            revealed_signatures: (!p.revealed_signatures.is_empty()).then(|| {
                p.revealed_signatures
                    .iter()
                    .map(RevealedSignatureWire::from_native)
                    .collect()
            }),
            result: AnswerWire::from_answer(&p.result)?,
            proof: hex(&p.proof),
        })
    }
}
pub(crate) fn refusal(reason: impl ToString) -> Value {
    json!({"verified":false,"released":[],"reason":reason.to_string()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disclosure_decoder_refuses_the_first_excess_record_even_if_malformed() {
        let record = json!({
            "securingMechanism":"", "cryptosuite":"", "verificationMethod":"",
            "message":"", "publicKey":"", "signatureHex":""
        });
        let mut wire = json!({
            "requestDigest":"", "inputCommitment":"", "signatureMode":0,
            "revealedSignatures":vec![record.clone(); MAX_CREDENTIALS as usize],
            "result":{"boolean":true}, "proof":""
        });
        assert!(serde_json::from_str::<PresentationWire>(&wire.to_string()).is_ok());
        let oversized = [record, json!({})].map(|excess| {
            let mut oversized = wire.clone();
            oversized["revealedSignatures"]
                .as_array_mut()
                .unwrap()
                .push(excess);
            oversized.to_string()
        });
        let full = wire["revealedSignatures"].to_string();
        let prefix = full.strip_suffix(']').unwrap();
        let unfinished = format!(r#"{{"revealedSignatures":{prefix},{{"#);
        for input in oversized.into_iter().chain([unfinished]) {
            let error = serde_json::from_str::<PresentationWire>(&input)
                .err()
                .unwrap();
            assert!(error
                .to_string()
                .starts_with("capacity refusal: revealed credential count"));
        }
        wire["revealedSignatures"] = Value::Null;
        assert!(serde_json::from_str::<PresentationWire>(&wire.to_string()).is_err());
    }
}
