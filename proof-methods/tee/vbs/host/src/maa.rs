//! Client of the Microsoft Azure Attestation TPM + VBS enclave protocol
//! (request message v2, `att_type` "vsm"), endpoint `POST /attest/Tpm`.
//! The service's documented example uses `att_type` "vbs", which this
//! service answered with 400 InvalidDataField; "vsm" is accepted.
//!
//! Per attestation: an init message returns a challenge and service context;
//! the TPM quotes all SHA-256 PCRs with qualifyingData =
//! SHA-256(UTF8(request_key jwk) || 0x00 || challenge); the host assembles
//! `report_signed` with `rp_data` = BASE64URL(statement digest || nonce);
//! the enclave checks that binding and returns a VBS report over
//! SHA-512(`report_signed`); the request is a PS256 JWS by the request key;
//! the response carries the attestation token (a JWT).

use std::sync::Arc;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use rsa::RsaPrivateKey;
use rsa::pss::BlindedSigningKey;
use rsa::signature::{RandomizedSigner, SignatureEncoding};
use rsa::traits::PublicKeyParts;
use rustls::ClientConfig;
use sha2::{Digest, Sha256};

use crate::enclave::Enclave;
use crate::https;
use crate::run::ms;
use crate::tpm::{self, Tpm};

pub const API_VERSION: &str = "2022-08-01";
/// `rp_id` sent in every request.
pub const RP_ID: &str = "urn:sparq:vcq:method:tee-attestation";

/// Per-attestation timings, in milliseconds.
#[derive(Default, Clone, Debug)]
pub struct Timings {
    pub maa_init: f64,
    pub tpm_evidence: f64,
    pub enclave_attest: f64,
    pub jws_sign: f64,
    pub maa_attest: f64,
    pub request_bytes: usize,
    pub report_bytes: usize,
}

pub struct Attester {
    pub instance: String,
    tls: Arc<ClientConfig>,
    bearer: String,
    tpm: Tpm,
    ak_jwk: String,
    ak_scheme: u16,
    ak_cert_b64: String,
    request_key: RsaPrivateKey,
    request_jwk: String,
}

fn jwk(n: &[u8], e: &[u8]) -> String {
    format!(
        r#"{{"kty":"RSA","n":"{}","e":"{}"}}"#,
        B64.encode(n),
        B64.encode(e)
    )
}

fn trim_exponent(e: u32) -> Vec<u8> {
    let bytes = e.to_be_bytes();
    let first = bytes.iter().position(|b| *b != 0).unwrap_or(3);
    bytes[first..].to_vec()
}

fn json_field<'a>(value: &'a serde_json::Value, path: &[&str]) -> Result<&'a str, String> {
    let mut v = value;
    for p in path {
        v = &v[*p];
    }
    v.as_str()
        .ok_or_else(|| format!("MAA response lacks {}", path.join(".")))
}

impl Attester {
    /// Opens the TPM, reads the Azure vTPM AK and its certificate, generates
    /// the RSA-2048 request key and gets a managed-identity bearer token.
    pub fn new(instance: &str) -> Result<Self, String> {
        let tpm = Tpm::open()?;
        let ak = tpm.read_public(tpm::AZURE_AK_HANDLE)?;
        let ak_cert = tpm.nv_read(tpm::AZURE_AK_CERT_NV)?;
        let request_key = RsaPrivateKey::new(&mut rand::thread_rng(), 2048)
            .map_err(|e| format!("request key: {e}"))?;
        let request_jwk = jwk(
            &request_key.n().to_bytes_be(),
            &request_key.e().to_bytes_be(),
        );
        let bearer = https::imds_token("https://attest.azure.net")?;
        Ok(Self {
            instance: instance.trim_end_matches('/').to_owned(),
            tls: https::tls_config(),
            bearer,
            ak_jwk: jwk(&ak.modulus, &trim_exponent(ak.exponent)),
            ak_scheme: ak.scheme,
            ak_cert_b64: B64.encode(&ak_cert),
            tpm,
            request_key,
            request_jwk,
        })
    }

    fn post(&self, message: &str) -> Result<serde_json::Value, String> {
        let body = format!(r#"{{"data":"{}"}}"#, B64.encode(message.as_bytes()));
        let url = format!("{}/attest/Tpm?api-version={API_VERSION}", self.instance);
        let auth = format!("Bearer {}", self.bearer);
        let (status, response) = https::https(
            &self.tls,
            "POST",
            &url,
            &[("Authorization", &auth)],
            Some(("application/json", body.as_bytes())),
        )?;
        if status != 200 {
            let text = String::from_utf8_lossy(&response[..response.len().min(1500)]).into_owned();
            return Err(format!("MAA answered {status}: {text}"));
        }
        let outer: serde_json::Value =
            serde_json::from_slice(&response).map_err(|e| format!("MAA response: {e}"))?;
        let data = B64
            .decode(json_field(&outer, &["data"])?.trim_end_matches('='))
            .map_err(|e| format!("MAA data: {e}"))?;
        serde_json::from_slice(&data).map_err(|e| format!("MAA data JSON: {e}"))
    }

    /// Rung 2: one attestation of `statement_json` and `nonce`, the enclave
    /// recomputing the digest; returns the token.
    pub fn attest(
        &mut self,
        enclave: &Enclave,
        statement_json: &[u8],
        nonce: [u8; 32],
        digest: &[u8; 32],
    ) -> Result<(String, Timings), String> {
        self.attest_with(digest, nonce, |report_signed| {
            let (report, enclave_digest) = enclave.attest(statement_json, nonce, report_signed)?;
            if &enclave_digest != digest {
                return Err("enclave computed another statement digest".into());
            }
            Ok(report)
        })
    }

    /// One attestation with `rp_data` = BASE64URL(`digest` || `nonce`);
    /// `report` turns the `report_signed` JSON into the enclave's VBS report.
    pub fn attest_with(
        &mut self,
        digest: &[u8; 32],
        nonce: [u8; 32],
        report: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
    ) -> Result<(String, Timings), String> {
        let mut t = Timings::default();

        let start = Instant::now();
        let init = self
            .post(r#"{"payload":{"type":"aikcert"}}"#)
            .map_err(|e| format!("init: {e}"))?;
        t.maa_init = ms(start);
        let challenge_b64 = json_field(&init, &["payload", "challenge"])?.to_owned();
        let service_context = json_field(&init, &["payload", "service_context"])?.to_owned();
        let challenge = B64
            .decode(challenge_b64.trim_end_matches('='))
            .map_err(|e| format!("challenge: {e}"))?;

        let start = Instant::now();
        let mut qualifying = Sha256::new();
        qualifying.update(self.request_jwk.as_bytes());
        qualifying.update([0u8]);
        qualifying.update(&challenge);
        let quote = self
            .tpm
            .quote(tpm::AZURE_AK_HANDLE, self.ak_scheme, &qualifying.finalize())?;
        let pcrs = self.tpm.pcrs_sha256()?;
        let log = tpm::tcg_log()?;
        let pcr_values: Vec<String> = pcrs
            .iter()
            .map(|(i, d)| format!(r#"{{"index":{i},"digest":"{}"}}"#, B64.encode(d)))
            .collect();
        let mut bound = [0u8; 64];
        bound[..32].copy_from_slice(digest);
        bound[32..].copy_from_slice(&nonce);
        let report_signed = format!(
            concat!(
                r#"{{"rp_id":"{rp_id}","rp_data":"{rp_data}","challenge":"{challenge}","#,
                r#""tpm_att_data":{{"current_attestation":{{"logs":[{{"type":"TCG","log":"{log}"}}],"#,
                r#""aik_cert":"{aik_cert}","aik_pub":{aik_pub},"pcrs":[{{"algorithm":11,"values":[{pcrs}]}}],"#,
                r#""quote":"{quote}","signature":"{signature}"}}}},"#,
                r#""request_key":{{"jwk":{jwk},"info":{{"tpm_quote":{{"hash_alg":"sha-256"}}}}}},"#,
                r#""custom_claims":[],"service_context":"{service_context}"}}"#
            ),
            rp_id = RP_ID,
            rp_data = B64.encode(bound),
            challenge = challenge_b64,
            log = B64.encode(&log),
            aik_cert = self.ak_cert_b64,
            aik_pub = self.ak_jwk,
            pcrs = pcr_values.join(","),
            quote = B64.encode(&quote.attest),
            signature = B64.encode(&quote.signature),
            jwk = self.request_jwk,
            service_context = service_context,
        );
        t.tpm_evidence = ms(start);

        let start = Instant::now();
        let report = report(report_signed.as_bytes())?;
        t.enclave_attest = ms(start);
        t.report_bytes = report.len();

        let start = Instant::now();
        let payload = if std::env::var("MAA_TYPE").as_deref() == Ok("basic") {
            format!(r#"{{"att_type":"basic","att_data":{report_signed}}}"#)
        } else {
            let att_type = std::env::var("MAA_VBS_TYPE").unwrap_or_else(|_| "vsm".into());
            let vsm = if std::env::var("MAA_VSM_FORMAT").as_deref() == Ok("string") {
                format!(r#""{}""#, B64.encode(&report))
            } else {
                format!(r#"{{"enclave":{{"report":"{}"}}}}"#, B64.encode(&report))
            };
            format!(
                r#"{{"att_type":"{att_type}","att_data":{{"report_signed":{report_signed},"vsm_report":{vsm}}}}}"#
            )
        };
        let header = r#"{"alg":"PS256","typ":"attReqV2"}"#;
        let signing_input = format!("{}.{}", B64.encode(header), B64.encode(payload.as_bytes()));
        let key = BlindedSigningKey::<Sha256>::new(self.request_key.clone());
        let signature = key.sign_with_rng(&mut rand::thread_rng(), signing_input.as_bytes());
        let jws = format!("{signing_input}.{}", B64.encode(signature.to_bytes()));
        t.jws_sign = ms(start);

        let message = if std::env::var("MAA_WRAP").as_deref() == Ok("none") {
            format!(r#"{{"request":"{jws}"}}"#)
        } else {
            format!(r#"{{"payload":{{"request":"{jws}"}}}}"#)
        };
        t.request_bytes = message.len();
        let start = Instant::now();
        let response = self.post(&message).map_err(|e| format!("request: {e}"))?;
        t.maa_attest = ms(start);
        let token = json_field(&response, &["payload", "report"])?.to_owned();
        Ok((token, t))
    }

    /// GET a path of the instance (e.g. `/certs`).
    pub fn get(&self, path: &str) -> Result<Vec<u8>, String> {
        let (status, body) = https::https(
            &self.tls,
            "GET",
            &format!("{}{path}", self.instance),
            &[],
            None,
        )?;
        if status != 200 {
            return Err(format!("GET {path}: status {status}"));
        }
        Ok(body)
    }
}
