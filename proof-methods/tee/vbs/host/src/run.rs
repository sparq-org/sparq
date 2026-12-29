//! Subcommand dispatch.

use std::time::Instant;

use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::protocol::EnclaveRequest;

use crate::enclave::{self, Enclave};
use crate::tpm::{self, Tpm};

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

pub fn arg(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(2);
    while let Some(a) = args.next() {
        if a == name {
            return args.next();
        }
    }
    None
}

pub fn flag(name: &str) -> bool {
    std::env::args().skip(2).any(|a| a == name)
}

pub fn certificate_summary(der_bytes: &[u8]) -> serde_json::Value {
    use der::Decode;
    match x509_cert::Certificate::from_der(der_bytes) {
        Ok(cert) => serde_json::json!({
            "subject": cert.tbs_certificate.subject.to_string(),
            "issuer": cert.tbs_certificate.issuer.to_string(),
            "signature_algorithm": cert.signature_algorithm.oid.to_string(),
            "public_key_algorithm": cert.tbs_certificate.subject_public_key_info.algorithm.oid.to_string(),
            "not_before": cert.tbs_certificate.validity.not_before.to_string(),
            "not_after": cert.tbs_certificate.validity.not_after.to_string(),
            "der_bytes": der_bytes.len(),
        }),
        Err(e) => serde_json::json!({"error": e.to_string(), "der_bytes": der_bytes.len()}),
    }
}

fn probe() -> Result<serde_json::Value, String> {
    let image = arg("--enclave").unwrap_or_else(|| "sparq_vcq_tee_vbs_enclave_std.dll".into());
    let debug = flag("--debug");
    let mut out = serde_json::Map::new();
    out.insert(
        "vbs_enclave_supported".into(),
        enclave::vbs_supported().into(),
    );

    let start = Instant::now();
    let loaded = Enclave::load(&image, [0u8; 32], debug);
    out.insert("enclave_load_ms".into(), ms(start).into());
    match loaded {
        Ok(enclave) => {
            let start = Instant::now();
            enclave.ping()?;
            out.insert("ping_ms".into(), ms(start).into());
            let start = Instant::now();
            let report = enclave.probe_report()?;
            out.insert("report_ms".into(), ms(start).into());
            out.insert("report_bytes".into(), report.len().into());
            let f = enclave::parse_report(&report)?;
            out.insert(
                "report".into(),
                serde_json::json!({
                    "package_size": f.package_size, "version": f.version,
                    "signature_scheme": f.signature_scheme,
                    "signed_statement_size": f.signed_statement_size,
                    "signature_size": f.signature_size, "report_version": f.report_version,
                    "enclave_data": hex(&f.enclave_data), "owner_id": hex(&f.owner_id),
                    "unique_id": hex(&f.unique_id), "author_id": hex(&f.author_id),
                    "family_id": hex(&f.family_id), "image_id": hex(&f.image_id),
                    "enclave_svn": f.enclave_svn, "secure_kernel_svn": f.secure_kernel_svn,
                    "platform_svn": f.platform_svn, "flags": f.flags,
                    "signing_level": f.signing_level, "enclave_type": f.enclave_type,
                }),
            );
        }
        Err(e) => {
            out.insert("enclave_error".into(), e.into());
        }
    }

    let mut t = serde_json::Map::new();
    match Tpm::open() {
        Ok(tpm) => {
            match tpm.read_public(tpm::AZURE_AK_HANDLE) {
                Ok(ak) => {
                    t.insert("ak_modulus_bits".into(), (ak.modulus.len() * 8).into());
                    t.insert("ak_exponent".into(), ak.exponent.into());
                    t.insert(
                        "ak_scheme".into(),
                        format!("0x{:04x}/0x{:04x}", ak.scheme, ak.scheme_hash).into(),
                    );
                    let start = Instant::now();
                    match tpm.quote(tpm::AZURE_AK_HANDLE, ak.scheme, &[7u8; 32]) {
                        Ok(q) => {
                            t.insert("quote_ms".into(), ms(start).into());
                            t.insert("quote_attest_bytes".into(), q.attest.len().into());
                            t.insert("quote_signature_bytes".into(), q.signature.len().into());
                        }
                        Err(e) => {
                            t.insert("quote_error".into(), e.into());
                        }
                    }
                }
                Err(e) => {
                    t.insert("ak_error".into(), e.into());
                }
            }
            match tpm.nv_read(tpm::AZURE_AK_CERT_NV) {
                Ok(cert) => {
                    t.insert("ak_cert".into(), certificate_summary(&cert));
                }
                Err(e) => {
                    t.insert("ak_cert_error".into(), e.into());
                }
            }
            match tpm.pcrs_sha256() {
                Ok(p) => {
                    t.insert("pcrs_read".into(), p.len().into());
                    t.insert(
                        "pcr7".into(),
                        p.iter().find(|(i, _)| *i == 7).map(|(_, v)| hex(v)).into(),
                    );
                }
                Err(e) => {
                    t.insert("pcr_error".into(), e.into());
                }
            }
        }
        Err(e) => {
            t.insert("open_error".into(), e.into());
        }
    }
    match tpm::tcg_log() {
        Ok(log) => {
            t.insert("tcg_log_bytes".into(), log.len().into());
        }
        Err(e) => {
            t.insert("tcg_log_error".into(), e.into());
        }
    }
    out.insert("tpm".into(), t.into());
    Ok(out.into())
}

pub fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|e| e.to_string())
}

pub fn jwt_parts(token: &str) -> Result<(serde_json::Value, serde_json::Value), String> {
    let mut parts = token.split('.');
    let header = b64url_decode(parts.next().unwrap_or_default())?;
    let claims = b64url_decode(parts.next().unwrap_or_default())?;
    Ok((
        serde_json::from_slice(&header).map_err(|e| e.to_string())?,
        serde_json::from_slice(&claims).map_err(|e| e.to_string())?,
    ))
}

fn attest_once() -> Result<serde_json::Value, String> {
    let image = arg("--enclave").unwrap_or_else(|| "sparq_vcq_tee_vbs_enclave_std.dll".into());
    let instance = arg("--instance").ok_or("--instance is required")?;
    let out_dir = arg("--out").unwrap_or_else(|| "C:\\work\\out".into());
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let enclave = Enclave::load(&image, [0u8; 32], flag("--debug"))?;
    let mut attester = crate::maa::Attester::new(&instance)?;
    let nonce = [3u8; 32];
    let input = EnclaveRequest {
        request: fixtures::request(QUERIES[0].text, DatasetAuthority::HolderDeclared, nonce),
        credentials: fixtures::credentials(1),
        salt: [0xa5; 32],
    };
    let input = serde_json::to_vec(&input).map_err(|e| e.to_string())?;
    let (_, digest) = enclave.evaluate(&input)?;
    let (token, t) = attester.attest(&digest, nonce, |request| enclave.bind(request))?;
    std::fs::write(format!("{out_dir}\\token.jwt"), &token).map_err(|e| e.to_string())?;
    for (path, file) in [
        ("/certs", "certs.json"),
        ("/.well-known/openid-configuration", "openid.json"),
    ] {
        match attester.get(path) {
            Ok(body) => {
                std::fs::write(format!("{out_dir}\\{file}"), body).map_err(|e| e.to_string())?
            }
            Err(e) => eprintln!("{e}"),
        }
    }
    let (header, claims) = jwt_parts(&token)?;
    let keys: Vec<String> = claims
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    Ok(serde_json::json!({
        "token_bytes": token.len(),
        "header_alg": header["alg"], "header_kid": header["kid"], "header_jku": header["jku"],
        "claim_names": keys,
        "timings_ms": {"maa_init": t.maa_init, "tpm_evidence": t.tpm_evidence, "enclave_attest": t.enclave_attest, "jws_sign": t.jws_sign, "maa_attest": t.maa_attest},
        "request_bytes": t.request_bytes, "report_bytes": t.report_bytes,
    }))
}

pub fn main() {
    let command = std::env::args().nth(1).unwrap_or_default();
    let result = match command.as_str() {
        "probe" => probe(),
        "attest-once" => attest_once(),
        "bench" => crate::bench::run(),
        _ => Err("usage: sparq-vcq-tee-vbs probe|attest-once|bench [options]".into()),
    };
    match result {
        Ok(value) => println!("{value}"),
        Err(e) => {
            println!("{}", serde_json::json!({"status": "error", "error": e}));
            std::process::exit(1);
        }
    }
}
