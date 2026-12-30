//! The `report_signed` member of a Microsoft Azure Attestation TPM + VBS
//! request, and what the enclave reports over it.
//!
//! The host fills in a [`ReportSigned`]. The enclave calls [`report_data`] on
//! the bytes it receives: it accepts only the compact JSON encoding of a
//! `ReportSigned`, with no other member at any level, so every JSON parser reads
//! the same `rp_data` from the bytes the report covers.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};

/// `enclaveFamilyId` of the enclave: "sparq-vcq-tee", zero padded to 16 bytes.
pub const FAMILY_ID: [u8; 16] = *b"sparq-vcq-tee\0\0\0";
/// `enclaveImageId` of the enclave: "vbs-rung1", zero padded to 16 bytes.
pub const IMAGE_ID: [u8; 16] = *b"vbs-rung1\0\0\0\0\0\0\0";
/// `enclaveSvn` of the enclave and the lowest that the verifier accepts. Raise
/// it with every change that affects security.
pub const ENCLAVE_SVN: u32 = 2;
/// Domain tag of the statement digest, as `sparq_vcq_tee::STATEMENT_DIGEST_TAG`.
pub const STATEMENT_DIGEST_TAG: &[u8] = b"sparq:vcq:tee-attestation:journal:v1\0";

/// Domain tag of the report the enclave makes to measure report generation and
/// to show its identity. A [`ReportSigned`] encoding starts with `{`, so
/// no request hashes to the same data.
const PROBE_TAG: &[u8] = b"sparq:vcq:tee-attestation:vbs-probe:v1\0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportSigned {
    pub rp_id: String,
    /// BASE64URL(statement digest || request nonce), see [`rp_data`].
    pub rp_data: String,
    pub challenge: String,
    pub tpm_att_data: TpmAttData,
    pub request_key: RequestKey,
    pub custom_claims: [(); 0],
    pub service_context: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TpmAttData {
    pub current_attestation: CurrentAttestation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentAttestation {
    pub logs: Vec<Log>,
    pub aik_cert: String,
    pub aik_pub: Jwk,
    pub pcrs: Vec<PcrBank>,
    pub quote: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Log {
    #[serde(rename = "type")]
    pub kind: String,
    pub log: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jwk {
    pub kty: String,
    pub n: String,
    pub e: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PcrBank {
    pub algorithm: u16,
    pub values: Vec<PcrValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PcrValue {
    pub index: u32,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKey {
    pub jwk: Jwk,
    pub info: RequestKeyInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKeyInfo {
    pub tpm_quote: TpmQuote,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TpmQuote {
    pub hash_alg: String,
}

/// BASE64URL(statement digest || request nonce).
pub fn rp_data(digest: &[u8; 32], nonce: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode([*digest, *nonce].concat())
}

/// The 64 bytes the enclave reports over: SHA-512 of `request`, if `request` is
/// exactly the encoding of a [`ReportSigned`] whose `rp_data` is `expected`.
pub fn report_data(request: &[u8], expected: &str) -> Option<[u8; 64]> {
    let parsed: ReportSigned = serde_json::from_slice(request).ok()?;
    let exact = serde_json::to_vec(&parsed).ok()? == request;
    (exact && parsed.rp_data == expected).then(|| Sha512::digest(request).into())
}

/// The fixed 64 bytes of the probe report. The host has no influence on them.
pub fn probe_report_data() -> [u8; 64] {
    Sha512::digest(PROBE_TAG).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(rp_data: &str) -> ReportSigned {
        let jwk = |n: &str| Jwk {
            kty: "RSA".into(),
            n: n.into(),
            e: "AQAB".into(),
        };
        ReportSigned {
            rp_id: "urn:x".into(),
            rp_data: rp_data.into(),
            challenge: "Y2g".into(),
            tpm_att_data: TpmAttData {
                current_attestation: CurrentAttestation {
                    logs: vec![Log {
                        kind: "TCG".into(),
                        log: "bG9n".into(),
                    }],
                    aik_cert: "Y2VydA".into(),
                    aik_pub: jwk("YWlr"),
                    pcrs: vec![PcrBank {
                        algorithm: 11,
                        values: vec![PcrValue {
                            index: 7,
                            digest: "cGNy".into(),
                        }],
                    }],
                    quote: "cXVvdGU".into(),
                    signature: "c2ln".into(),
                },
            },
            request_key: RequestKey {
                jwk: jwk("a2V5"),
                info: RequestKeyInfo {
                    tpm_quote: TpmQuote {
                        hash_alg: "sha-256".into(),
                    },
                },
            },
            custom_claims: [],
            service_context: "Y3R4".into(),
        }
    }

    fn encode(rp_data: &str) -> String {
        serde_json::to_string(&request(rp_data)).unwrap()
    }

    #[test]
    fn encoding_is_the_one_the_service_accepts() {
        assert_eq!(
            encode("RP"),
            concat!(
                r#"{"rp_id":"urn:x","rp_data":"RP","challenge":"Y2g","#,
                r#""tpm_att_data":{"current_attestation":{"logs":[{"type":"TCG","log":"bG9n"}],"#,
                r#""aik_cert":"Y2VydA","aik_pub":{"kty":"RSA","n":"YWlr","e":"AQAB"},"#,
                r#""pcrs":[{"algorithm":11,"values":[{"index":7,"digest":"cGNy"}]}],"#,
                r#""quote":"cXVvdGU","signature":"c2ln"}},"#,
                r#""request_key":{"jwk":{"kty":"RSA","n":"a2V5","e":"AQAB"},"#,
                r#""info":{"tpm_quote":{"hash_alg":"sha-256"}}},"#,
                r#""custom_claims":[],"service_context":"Y3R4"}"#
            )
        );
    }

    #[test]
    fn reports_over_the_request_that_binds_the_statement() {
        let bound = rp_data(&[1; 32], &[2; 32]);
        let bytes = encode(&bound).into_bytes();
        let expected: [u8; 64] = Sha512::digest(&bytes).into();
        assert_eq!(report_data(&bytes, &bound), Some(expected));
        assert_ne!(probe_report_data(), expected);
        assert_eq!(report_data(&bytes, &rp_data(&[1; 32], &[3; 32])), None);
    }

    #[test]
    fn refuses_every_encoding_that_could_be_read_differently() {
        let good = encode("GOOD");
        let forged = encode("FORGED");
        let cases = [
            // The expected value only in a nested or repeated member.
            forged.replacen('{', r#"{"x":{"rp_data":"GOOD"},"#, 1),
            forged.replacen(r#""rp_data":"#, r#""rp_data":"GOOD","rp_data":"#, 1),
            good.replacen(r#""rp_data":"#, r#""rp_data":"FORGED","rp_data":"#, 1),
            good.replacen('{', r#"{"rp_data" :"FORGED","#, 1),
            good.replacen('{', r#"{"rp_\u0064ata":"FORGED","#, 1),
            // One member, but not in the exact encoding.
            good.replacen(r#""rp_data":"#, r#""rp_\u0064ata":"#, 1),
            good.replacen(r#""rp_data":"#, r#""rp_data" :"#, 1),
            good.replacen("GOOD", r"G\u004fOD", 1),
            good.replacen(r#""logs":[{"#, r#""logs":[{"x":1,"#, 1),
            format!("{good} "),
            format!(" {good}"),
            format!("{good}{forged}"),
            forged.clone(),
            String::new(),
        ];
        for case in cases {
            assert_ne!(case, good);
            assert_eq!(report_data(case.as_bytes(), "GOOD"), None, "{case}");
        }
        assert!(report_data(good.as_bytes(), "GOOD").is_some());
    }
}
