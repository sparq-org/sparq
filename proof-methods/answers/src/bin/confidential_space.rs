//! The Confidential Space workload and its measurement driver. It runs as the
//! container a Confidential Space VM launches. For Q1-Q5 over 1 and 4
//! credentials it measures two entries:
//!
//! - `answers`: the protocol entry point, the `TeeAttestation` method of this
//!   crate through [`prove`] and [`verify`]. The request nonce is the digest
//!   of the query request (query, audience, validity window, challenge), and
//!   the verifier accepts each challenge once. Inside the workload it times
//!   evaluation and the token fetch; outside, the holder's whole [`prove`]
//!   and the verifier's whole [`verify`]. A query the method refuses gets a
//!   line with `admitted: false` and the refusal.
//! - `building-block`: evaluation, token fetch and
//!   [`cs::verify_attested`] over a model request whose nonce is a counter,
//!   as measured before the request envelope existed. It binds no audience,
//!   window or challenge.
//!
//! The issuer's signing keys are fetched once at start-up over HTTPS (OIDC
//! discovery, then its `jwks_uri`); verification itself uses no network.
//!
//! The driver's verifier accepts the image digest that its own first token
//! states, and reports it. Compare that digest with the image you launched.
//!
//! For measurement only. At start-up the driver requests one token over fixed
//! inputs to learn that digest, so its image is not a conforming enclave
//! program. Never add its digest to a verifier's approved images.
//!
//! Environment, set only in the image config. The launch policy lets the
//! operator set no variable, and the verifier refuses a token that lists one:
//! - `REPS`: repetitions per query and credential count (default 21).
//! - `AUDIENCE`: the token audience (default the method identifier).
//! - `SSL_CERT_FILE`: PEM CA bundle (default
//!   `/etc/ssl/certs/ca-certificates.crt`).
//! - `TEE_SOCKET`: the launcher socket (default
//!   [`confidential_space::LAUNCHER_SOCKET`](cs::LAUNCHER_SOCKET)).
//! - `ALLOW_DEBUG_IMAGE=1`: test only, accept tokens from the debug image.
//!
//! Output, on stdout (the serial console under `tee-container-log-redirect`):
//! one line per (entry, query, n), `SPARQ-TEE-RESULT ` followed by a JSON
//! object, then one `SPARQ-TEE-DONE ` line with a JSON status object, also on
//! failure.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand_core::RngCore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf as auth;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::confidential_space::{
    self as cs, DISCOVERY_URL, Jwks, TOKEN_PATH, TokenAttester, TokenTransport, TrustPolicy,
};
use sparq_vcq_tee::protocol::Attester;
use sparq_vcq_tee::{Statement, TeeProof, http, protocol};
use sparq_zk_answers::{
    Challenge32, ChallengeOutcome, ChallengeStore, ChallengeStoreError, Enclave, EnclaveRequest,
    EnclaveResponse, IssuerKey, Key, Mode, Options, Outcome, ProofMethod, Rejection, Request,
    TeeAttestation, Verifier, Wallet, prove, verify,
};

const RESULT_MARKER: &str = "SPARQ-TEE-RESULT ";
const DONE_MARKER: &str = "SPARQ-TEE-DONE ";
const TIMEOUT: Duration = Duration::from_secs(60);
/// The verifier's identity in the query request (`sec:domain`).
const REQUEST_AUDIENCE: &str = "https://lender.example/";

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
    // Deprecated for its lack of post-quantum key exchange. This client only downloads the
    // issuer's public signing keys, so it has nothing to keep secret.
    #[allow(deprecated)]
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

/// The digest of the running image, from a token that attests nothing else.
fn image_digest(attester: &mut TokenAttester<LauncherSocket>) -> Result<String, String> {
    let token = attester.attest(&[0; 32], &[0; 32]).map_err(|e| {
        let detail = attester.last_error.take().unwrap_or_default();
        format!("image digest: {e}: {detail}")
    })?;
    cs::stated_image_digest(&token).map_err(|e| e.to_string())
}

/// What the workload timed and returned in its last run as the
/// `TeeAttestation` method's enclave.
#[derive(Default)]
struct Observed {
    evaluation: f64,
    token_fetch: f64,
    run: Option<(auth::Request, Statement, TeeProof)>,
    error: Option<String>,
}

/// This workload as the [`Enclave`] of the `TeeAttestation` method: the same
/// evaluation and token request as the building-block entry, timed apart.
struct Workload {
    attester: RefCell<TokenAttester<LauncherSocket>>,
    observed: Rc<RefCell<Observed>>,
}

impl Enclave for Workload {
    fn run(&self, input: &EnclaveRequest) -> Outcome<EnclaveResponse> {
        let mut observed = self.observed.borrow_mut();
        *observed = Observed::default();
        let credentials = input.credentials.clone();
        let start = Instant::now();
        let statement = match protocol::evaluate(&input.request, credentials, input.salt) {
            Ok(statement) => statement,
            Err(e) => return Ok(EnclaveResponse::Rejected(e.to_string())),
        };
        observed.evaluation = ms(start);
        let mut attester = self.attester.borrow_mut();
        let start = Instant::now();
        let proof = protocol::attest(cs::PLATFORM, &input.request, &statement, &mut *attester)
            .map_err(|e| {
                let detail = attester.last_error.take().unwrap_or_default();
                observed.error = Some(format!("{e}: {detail}"));
                Rejection::BackendUnavailable
            })?;
        observed.token_fetch = ms(start);
        observed.run = Some((input.request.clone(), statement.clone(), proof.clone()));
        Ok(EnclaveResponse::Presentation {
            statement: Box::new(statement),
            proof,
        })
    }
}

/// Everything [`measure_answers`] needs across queries.
struct Context<'a> {
    reps: usize,
    policy: &'a TrustPolicy,
    observed: &'a Rc<RefCell<Observed>>,
    prover: TeeAttestation,
    verifier: TeeAttestation,
}

/// One in-memory challenge store for the verifier.
#[derive(Default)]
struct Challenges(std::sync::Mutex<std::collections::HashSet<[u8; 32]>>);

impl ChallengeStore for Challenges {
    fn consume(&self, c: &Challenge32) -> Result<ChallengeOutcome, ChallengeStoreError> {
        let fresh = self.0.lock().expect("unpoisoned").insert(*c.as_bytes());
        Ok(if fresh {
            ChallengeOutcome::Fresh
        } else {
            ChallengeOutcome::AlreadyConsumed
        })
    }
}

fn now_s() -> u64 {
    now_ms() / 1000
}

/// A query request for `query` offering only `method`, with a fresh
/// challenge, valid for an hour, and limits that no fixture reaches.
fn query_request(query: &str, method: &dyn ProofMethod) -> Request {
    let mut challenge = [0; 32];
    rand_core::OsRng.fill_bytes(&mut challenge);
    let start = now_s();
    Request {
        query: query.into(),
        challenge,
        audience: REQUEST_AUDIENCE.into(),
        valid_from: start,
        valid_until: start + 3600,
        max_presentation_bytes: 1 << 24,
        max_result_size: 1000,
        keys: vec![IssuerKey {
            issuer: fixtures::ISSUER.into(),
            verification_method: fixtures::VERIFICATION_METHOD.into(),
            key: Key::Ed25519(fixtures::signing_key().verifying_key().to_bytes()),
        }],
        modes: vec![Mode::Hidden],
        methods: vec![method.declaration()],
        commitment: None,
        required_checks: vec![],
    }
}

/// Whether `prove` declined the query rather than failed.
fn is_refusal(rejection: Rejection) -> bool {
    matches!(
        rejection,
        Rejection::UnsupportedQuery
            | Rejection::ResultForm
            | Rejection::RequiresCompleteDataset
            | Rejection::Credential
    )
}

/// `reps` request-bound answers to `query` over `n` credentials through
/// [`prove`] and [`verify`], each under its own request and challenge.
fn measure_answers(c: &Context<'_>, query: &str, n: usize) -> Result<serde_json::Value, String> {
    let wallet = Wallet {
        ed25519: fixtures::credentials(n),
        ..Wallet::default()
    };
    let challenges = Challenges::default();
    let options = Options {
        now: &now_s,
        salt: None,
    };
    let verifier = Verifier {
        audience: REQUEST_AUDIENCE,
        now: &now_s,
        challenges: &challenges,
    };
    let (mut round_trip, mut evaluation, mut token_fetch, mut verification) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut attestation_bytes, mut presentation_bytes) = (0, 0);
    let mut hardware_models = BTreeSet::new();
    let mut key_ids = BTreeSet::new();
    let mut result = serde_json::Value::Null;
    for rep in 0..c.reps {
        let request = query_request(query, &c.prover);
        let start = Instant::now();
        let proved = prove(&c.prover, &request, &wallet, &options).map(|p| {
            let bytes = p.encode();
            (p, bytes)
        });
        let proved_ms = ms(start);
        let observed = std::mem::take(&mut *c.observed.borrow_mut());
        let (presentation, bytes) = match proved {
            Ok(proved) => proved,
            Err(rejection) if rep == 0 && observed.error.is_none() && is_refusal(rejection) => {
                return Ok(serde_json::json!({
                    "admitted": false,
                    "refusal": format!("{rejection:?}"),
                }));
            }
            Err(rejection) => {
                return Err(format!(
                    "prove: {rejection:?} {}",
                    observed.error.unwrap_or_default()
                ));
            }
        };
        let start = Instant::now();
        verify(&c.verifier, &request, &bytes, &verifier)
            .map_err(|rejection| format!("verify: {rejection:?}"))?;
        verification.push(ms(start));
        round_trip.push(proved_ms);
        evaluation.push(observed.evaluation);
        token_fetch.push(observed.token_fetch);
        presentation_bytes = bytes.len();
        result = serde_json::to_value(&presentation.result).map_err(|e| e.to_string())?;

        // The token's facts, for the record; not timed.
        let (expected, statement, proof) = observed.run.ok_or("no enclave run")?;
        attestation_bytes = proof.attestation.len();
        let (_, attestation) =
            cs::verify_attested(&expected, &statement, &proof, c.policy, now_ms())
                .map_err(|e| e.to_string())?;
        hardware_models.insert(attestation.hardware_model);
        key_ids.insert(attestation.key_id);
    }
    Ok(serde_json::json!({
        "admitted": true,
        "result": result,
        "holder_round_trip": median_iqr(round_trip),
        "evaluation": median_iqr(evaluation),
        "token_fetch": median_iqr(token_fetch),
        "verifier_verify": median_iqr(verification),
        "attestation_bytes": attestation_bytes,
        "presentation_bytes": presentation_bytes,
        "hwmodel": hardware_models.into_iter().collect::<Vec<_>>().join(","),
        "key_ids": key_ids.into_iter().collect::<Vec<_>>(),
    }))
}

fn run() -> Result<serde_json::Value, String> {
    let reps: usize = env_or("REPS", "21")
        .parse()
        .ok()
        .filter(|reps| *reps > 0)
        .ok_or("REPS is not a positive integer")?;
    let audience = env_or("AUDIENCE", sparq_vcq_tee::METHOD_ID);
    let socket = env_or("TEE_SOCKET", cs::LAUNCHER_SOCKET);
    let mut attester = TokenAttester::new(audience.clone(), LauncherSocket(socket.clone()));
    let image_digest = image_digest(&mut attester)?;

    let tls = tls_config()?;
    let jwks_uri = cs::jwks_uri(&https_get(DISCOVERY_URL, &tls)?).map_err(|e| e.to_string())?;
    let jwks = Jwks::from_json(&https_get(&jwks_uri, &tls)?).map_err(|e| e.to_string())?;
    let jwks_key_ids: Vec<String> = jwks.key_ids().map(str::to_owned).collect();
    let mut policy = TrustPolicy::new(jwks, audience.clone(), vec![image_digest.clone()]);
    policy.allow_debug_image = std::env::var("ALLOW_DEBUG_IMAGE").is_ok_and(|v| v == "1");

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
                    "entry": "building-block",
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
    let workload = Workload {
        attester: RefCell::new(TokenAttester::new(audience, LauncherSocket(socket))),
        observed: Rc::default(),
    };
    let observed = workload.observed.clone();
    let context = Context {
        reps,
        policy: &policy,
        observed: &observed,
        prover: TeeAttestation::confidential_space(policy.clone())
            .map_err(|e| format!("Confidential Space entry: {e:?}"))?
            .with_enclave(Box::new(workload)),
        verifier: TeeAttestation::confidential_space(policy.clone())
            .map_err(|e| format!("Confidential Space entry: {e:?}"))?,
    };
    for n in [1, 4] {
        for q in QUERIES {
            let mut line = measure_answers(&context, q.text, n)
                .map_err(|e| format!("answers {} n={n}: {e}", q.id))?;
            line["method"] = sparq_vcq_tee::METHOD_ID.into();
            line["platform"] = cs::PLATFORM.into();
            line["entry"] = "answers".into();
            line["query"] = q.id.into();
            line["credentials"] = n.into();
            line["reps"] = reps.into();
            line["unit"] = "milliseconds".into();
            line["image_digest"] = image_digest.clone().into();
            line["jwks_uri"] = jwks_uri.clone().into();
            line["jwks_key_ids"] = jwks_key_ids.clone().into();
            println!("{RESULT_MARKER}{line}");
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
