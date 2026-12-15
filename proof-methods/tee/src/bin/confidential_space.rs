//! The Confidential Space workload and its measurement driver. It runs as the
//! container a Confidential Space VM launches: for Q1-Q5 over 1 and 4
//! credentials it evaluates each request exactly as the Nitro enclave does,
//! asks the launcher for an attestation token binding the statement digest
//! and request nonce, and verifies the token as a verifier would, timing the
//! three separately.
//!
//! The issuer's signing keys are fetched once at start-up over HTTPS (OIDC
//! discovery, then its `jwks_uri`); verification itself uses no network.
//!
//! Environment:
//! - `IMAGE_DIGEST` (required): the approved image digest, `sha256:<hex>`.
//! - `REPS`: repetitions per query and credential count (default 21).
//! - `AUDIENCE`: the token audience (default the method identifier).
//! - `SSL_CERT_FILE`: PEM CA bundle (default
//!   `/etc/ssl/certs/ca-certificates.crt`).
//! - `TEE_SOCKET`: the launcher socket (default
//!   [`confidential_space::LAUNCHER_SOCKET`]).
//! - `ALLOW_DEBUG_IMAGE=1`: test only, accept tokens from the debug image.
//!
//! Output, on stdout (the serial console under `tee-container-log-redirect`):
//! one line per (query, n), `SPARQ-TEE-RESULT ` followed by a JSON object,
//! then one `SPARQ-TEE-DONE ` line with a JSON status object, also on
//! failure.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::confidential_space::{
    self as cs, DISCOVERY_URL, Jwks, TOKEN_PATH, TokenAttester, TokenTransport, TrustPolicy,
};
use sparq_vcq_tee::{http, protocol};

const RESULT_MARKER: &str = "SPARQ-TEE-RESULT ";
const DONE_MARKER: &str = "SPARQ-TEE-DONE ";
const TIMEOUT: Duration = Duration::from_secs(60);

/// The launcher's HTTP server on its Unix socket.
struct LauncherSocket(String);

impl TokenTransport for LauncherSocket {
    fn post_token(&mut self, body: &[u8]) -> Result<Vec<u8>, String> {
        let mut stream =
            UnixStream::connect(&self.0).map_err(|e| format!("connect {}: {e}", self.0))?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .and_then(|()| stream.set_write_timeout(Some(TIMEOUT)))
            .map_err(|e| e.to_string())?;
        let request = http::request(
            "POST",
            "localhost",
            TOKEN_PATH,
            Some(("application/json", body)),
        );
        stream
            .write_all(&request)
            .map_err(|e| format!("send token request: {e}"))?;
        let (status, body) = http::parse_response(&read_all(&mut stream)?)?;
        if status != 200 {
            let text = String::from_utf8_lossy(&body[..body.len().min(512)]).into_owned();
            return Err(format!("launcher answered {status}: {text}"));
        }
        Ok(body)
    }
}

/// Reads to the end of the stream. A TLS peer that closes without
/// close_notify ends the stream too; the HTTP framing check then decides
/// whether the body is complete.
fn read_all(stream: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                out.extend_from_slice(&buffer[..n]);
                if out.len() > http::MAX_RESPONSE_BYTES {
                    return Err("response too long".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !out.is_empty() => {
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("read: {e}")),
        }
    }
}

fn tls_config() -> Result<Arc<ClientConfig>, String> {
    let path = env_or("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt");
    let certificates: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&path)
        .map_err(|e| format!("CA bundle {path}: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("CA bundle {path}: {e}"))?;
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certificates);
    if added == 0 {
        return Err(format!("CA bundle {path} has no usable certificate"));
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn https_get(url: &str, tls: &Arc<ClientConfig>) -> Result<Vec<u8>, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("{url} is not HTTPS"))?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| format!("port in {url}"))?),
        None => (authority, 443u16),
    };
    let name = ServerName::try_from(host.to_owned()).map_err(|e| format!("{host}: {e}"))?;
    let connection = ClientConnection::new(tls.clone(), name).map_err(|e| e.to_string())?;
    let tcp = TcpStream::connect((host, port)).map_err(|e| format!("connect {host}: {e}"))?;
    tcp.set_read_timeout(Some(TIMEOUT))
        .and_then(|()| tcp.set_write_timeout(Some(TIMEOUT)))
        .map_err(|e| e.to_string())?;
    let mut stream = StreamOwned::new(connection, tcp);
    stream
        .write_all(&http::request("GET", authority, path, None))
        .map_err(|e| format!("GET {url}: {e}"))?;
    let (status, body) = http::parse_response(&read_all(&mut stream)?)?;
    if status != 200 {
        return Err(format!("GET {url}: status {status}"));
    }
    Ok(body)
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as u64
}

fn median_iqr(mut v: Vec<f64>) -> serde_json::Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    serde_json::json!({"median": at(0.5), "q1": at(0.25), "q3": at(0.75)})
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

fn image_digest() -> Result<String, String> {
    let digest = std::env::var("IMAGE_DIGEST").map_err(|_| "IMAGE_DIGEST is not set")?;
    let hex = digest
        .strip_prefix("sha256:")
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("IMAGE_DIGEST is not sha256:<64 hex>")?;
    Ok(format!("sha256:{}", hex.to_ascii_lowercase()))
}

fn run() -> Result<serde_json::Value, String> {
    let reps: usize = env_or("REPS", "21")
        .parse()
        .ok()
        .filter(|reps| *reps > 0)
        .ok_or("REPS is not a positive integer")?;
    let audience = env_or("AUDIENCE", sparq_vcq_tee::METHOD_ID);
    let image_digest = image_digest()?;
    let socket = env_or("TEE_SOCKET", cs::LAUNCHER_SOCKET);

    let tls = tls_config()?;
    let jwks_uri = cs::jwks_uri(&https_get(DISCOVERY_URL, &tls)?).map_err(|e| e.to_string())?;
    let jwks = Jwks::from_json(&https_get(&jwks_uri, &tls)?).map_err(|e| e.to_string())?;
    let jwks_key_ids: Vec<String> = jwks.key_ids().map(str::to_owned).collect();
    let mut policy = TrustPolicy::new(jwks, audience.clone(), vec![image_digest.clone()]);
    policy.allow_debug_image = std::env::var("ALLOW_DEBUG_IMAGE").is_ok_and(|v| v == "1");
    let mut attester = TokenAttester::new(audience, LauncherSocket(socket));

    let mut counter = 0u64;
    let mut lines = 0;
    for n in [1, 4] {
        let credentials = fixtures::credentials(n);
        for q in QUERIES {
            let (mut round_trip, mut evaluation, mut token_fetch, mut verifier) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut attestation_bytes = 0;
            let mut hardware_models = BTreeSet::new();
            let mut key_ids = BTreeSet::new();
            for _ in 0..reps {
                counter += 1;
                let nonce: [u8; 32] = Sha256::digest(counter.to_le_bytes()).into();
                let request = fixtures::request(q.text, DatasetAuthority::HolderDeclared, nonce);
                let credentials = credentials.clone();

                let salt = protocol::draw_salt().map_err(|e| e.to_string())?;
                let start = Instant::now();
                let statement = protocol::evaluate(&request, credentials, salt)
                    .map_err(|e| format!("{} n={n}: {e}", q.id))?;
                let evaluated = ms(start);
                let start = Instant::now();
                let proof = protocol::attest(cs::PLATFORM, &request, &statement, &mut attester)
                    .map_err(|e| {
                        let detail = attester.last_error.take().unwrap_or_default();
                        format!("{} n={n}: {e}: {detail}", q.id)
                    })?;
                let fetched = ms(start);
                evaluation.push(evaluated);
                token_fetch.push(fetched);
                round_trip.push(evaluated + fetched);
                attestation_bytes = proof.attestation.len();

                let start = Instant::now();
                let (_, attestation) =
                    cs::verify_attested(&request, &statement, &proof, &policy, now_ms())
                        .map_err(|e| format!("{} n={n}: {e}", q.id))?;
                verifier.push(ms(start));
                hardware_models.insert(attestation.hardware_model);
                key_ids.insert(attestation.key_id);
            }
            println!(
                "{RESULT_MARKER}{}",
                serde_json::json!({
                    "method": sparq_vcq_tee::METHOD_ID,
                    "platform": cs::PLATFORM,
                    "query": q.id,
                    "credentials": n,
                    "reps": reps,
                    "unit": "milliseconds",
                    "holder_round_trip": median_iqr(round_trip),
                    "evaluation": median_iqr(evaluation),
                    "token_fetch": median_iqr(token_fetch),
                    "verifier_verify": median_iqr(verifier),
                    "attestation_bytes": attestation_bytes,
                    "image_digest": image_digest,
                    "hwmodel": hardware_models.into_iter().collect::<Vec<_>>().join(","),
                    "key_ids": key_ids.into_iter().collect::<Vec<_>>(),
                    "jwks_uri": jwks_uri,
                    "jwks_key_ids": jwks_key_ids,
                })
            );
            lines += 1;
        }
    }
    Ok(serde_json::json!({
        "status": "ok",
        "platform": cs::PLATFORM,
        "lines": lines,
        "image_digest": image_digest,
        "jwks_uri": jwks_uri,
        "jwks_key_ids": jwks_key_ids,
    }))
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        println!(
            "{DONE_MARKER}{}",
            serde_json::json!({"status": "error", "error": info.to_string()})
        );
    }));
    match run() {
        Ok(done) => println!("{DONE_MARKER}{done}"),
        Err(error) => {
            println!(
                "{DONE_MARKER}{}",
                serde_json::json!({"status": "error", "error": error})
            );
            std::process::exit(1);
        }
    }
}
