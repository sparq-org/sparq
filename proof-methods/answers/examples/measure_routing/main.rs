//! Measures the routing set (a driving licence and four questions a wine shop
//! asks about its holder, `sparq_vcq_disclosed::fixtures::licence`) through
//! the answer protocol under full disclosure, selective disclosure
//! (`ecdsa-sd-2023`, `bbs-2023`), zkRDF and the circuit method, over one
//! credential. Prints one line per (method, query): `SPARQ-BENCH-RESULT `
//! followed by a JSON object, as `measure_answers` does.
//!
//! `cargo run --release -p sparq-zk-answers --example measure_routing -- [reps] [methods] [circuit-reps]`
//!
//! `reps` defaults to the `REPS` environment variable, else 21. `methods` is
//! a comma-separated subset of `full,ecdsa-sd,bbs,zkrdf,exact-g16,circuit` (default all,
//! or `METHODS`). `circuit-reps` (or `CIRCUIT_REPS`, default 5) applies to the
//! circuit method. The circuit needs the pinned `nargo` and `bb` on `PATH`;
//! `SPARQ_CRS` names bb's CRS directory (default `sparq_noir_query_crs` in the
//! system temporary directory), `CIRCUIT_QUADS` the compiled statement bound
//! per credential (default 64) and `CIRCUIT_ROWS` the row buckets tried in
//! order (default `2,4,8,16,32`). `ROUTING_QUERIES` limits the run to a
//! comma-separated list of query ids. `SPARQ_BENCH_LABEL` is copied into each
//! object as `label`. If set, `EXACT_PROVER` must match the executable's
//! exact backend (`portable` or `arkworks`).
//!
//! Timed regions, as in `measure_answers`: `issuer` signs the one licence;
//! `holder` is [`prove`] and [`AnswerPresentation::encode`]; `verifier` is
//! [`verify`] with a fresh challenge store. For the circuit, compiling the
//! query's program and key (`prepare_s`) is outside the holder region, and
//! the row bucket is the smallest one in `CIRCUIT_ROWS` the query fits.
//!
//! The [`Circuit`] comparison adapter refuses CONSTRUCT. Both [`ExactG16`]
//! and [`ZkRdfMatches`] support it under their respective query profiles.
//! For a CONSTRUCT query the circuit row instead uses the native method API
//! (`sparq_zk_query::method::Compiler::prove` and `verify` over the same
//! credential, bounds, key and hidden mode) and is marked `"api": "native"`;
//! its bytes are the native presentation encoding, without the answer
//! envelope.
//!
//! The exact-g16 rows separate template generation and holder key validation.
//! Additional age-* rows use the stored draft carrier for requested checks.
//! join-absence, payment-bag and group-count use independently compiled
//! draft plans with signed payment pages and a plain engine comparison.
//! The age and payment workloads also emit linkable Ed25519 and ML-DSA-44 rows.
//! Its nested draft measurement uses a fresh stored request for each sample.
//!
//! A query a method refuses is reported with `admitted: false` and the
//! refusal; any other failure aborts the run.

#[path = "../measure_answers/bench.rs"]
mod bench;
mod checked;
mod fixtures;
#[path = "../../../routing_output.rs"]
mod routing_output;

use bench::{RESULT_MARKER, arg_or_env, is_refusal, stats, time};
use fixtures::{Authority, Method, Store, options, request, verifier};
use sparq_query_protocol as protocol;
use sparq_vcq_disclosed::fixtures::licence::{self, RoutingQuery, Variant};
use sparq_zk_answers::*;
use sparq_zk_query::{
    answer::Answer as NativeAnswer,
    capacity::{Bounds, BucketPolicy},
    credential::SuiteEncoder,
    envelope_policy::{PolicyInput, TrustMember},
    method::{Compiler, Prepared},
    request::{self as native, SignatureMode},
};
use std::path::{Path, PathBuf};
use std::time::Instant;

struct CircuitConfig {
    crs: PathBuf,
    quads: u32,
    rows: Vec<u32>,
    work: tempfile::TempDir,
}

impl CircuitConfig {
    fn from_env() -> Self {
        let crs = std::env::var_os("SPARQ_CRS")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("sparq_noir_query_crs"));
        let quads = std::env::var("CIRCUIT_QUADS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(64);
        let rows = std::env::var("CIRCUIT_ROWS")
            .unwrap_or_else(|_| "2,4,8,16,32".into())
            .split(',')
            .map(|s| s.trim().parse().expect("CIRCUIT_ROWS: integers"))
            .collect();
        Self {
            crs,
            quads,
            rows,
            work: tempfile::tempdir().expect("work directory"),
        }
    }

    fn bounds(&self, rows: u32) -> Bounds {
        Bounds {
            credentials: 1,
            quads_per_credential: self.quads,
            rows_per_table: rows,
        }
    }

    /// The repository's trusted Noir library tree.
    fn zk() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk")
    }

    /// A compiler whose bucket policy admits exactly `query` at `bounds`.
    fn compiler(&self, query: &str, bounds: Bounds) -> Result<Compiler, Rejection> {
        let plan =
            sparq_zk_query::lower::lower(query, bounds).map_err(|_| Rejection::UnsupportedQuery)?;
        let mut allowed = BucketPolicy::default();
        allowed.allow_plan(&plan);
        Ok(Compiler::new(self.work.path(), Self::zk())
            .expect("compiler")
            .with_crs_path(&self.crs)
            .with_bucket_policy(allowed))
    }
}

/// Runs `q` under `pm` and returns the line's measured fields, or the
/// refusal.
fn measure(
    pm: &dyn ProofMethod,
    req: &Request,
    wallet: &Wallet,
    reps: usize,
) -> Result<serde_json::Value, Rejection> {
    let first = prove(pm, req, wallet, &options())?;
    let bytes = first.encode();
    let checked = verify(pm, req, &bytes, &verifier(&Store::default()))
        .unwrap_or_else(|e| panic!("verifier refuses an honest presentation: {e:?}"));
    let holder = if req.methods[0].iri == sparq_zk_exact::METHOD {
        time(
            reps,
            || {
                let mut fresh = req.clone();
                rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut fresh.challenge);
                fresh
            },
            |fresh| {
                prove(pm, &fresh, wallet, &options())
                    .expect("proves")
                    .encode()
            },
        )
    } else {
        time(
            reps,
            || (),
            |()| prove(pm, req, wallet, &options()).expect("proves").encode(),
        )
    };
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let store = Store::default();
        let v = verifier(&store);
        let start = Instant::now();
        let out = std::hint::black_box(verify(pm, req, &bytes, &v).expect("verifies"));
        samples.push(start.elapsed().as_secs_f64() * 1e3);
        drop(out);
    }
    Ok(serde_json::json!({
        "reps": reps,
        "unit": "milliseconds",
        "holder": holder,
        "verifier": stats(samples),
        "presentation_bytes": bytes.len(),
        "result_kind": checked.result_kind,
        "result": checked.result,
    }))
}

/// The native request for a CONSTRUCT under the circuit: what
/// `Circuit::inner` builds for ASK and SELECT, with the graph contract.
fn native_request(
    prepared: &Prepared,
    query: &str,
    bounds: Bounds,
    key: sparq_zk::sig::PublicKey,
) -> native::Request {
    use protocol::*;
    let id = |s: &str| Identifier::new(s).expect("identifier");
    let profile = id(native::PROFILE);
    let mut challenge = [0; 32];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut challenge);
    let start = fixtures::now();
    let requirements = QueryRequirements::new(RequirementsSpec {
        contract: ResultContract::GraphRdfc10,
        mode: EvaluationMode::ExactBounded,
        authority: ScopeAuthority::HolderDeclared,
        anchor: None,
        source_evidence: Some(SourceEvidence::IssuerAuthenticated),
        status: Some(StatusPolicy::NotRequested),
        holder: Some(HolderPolicy::BearerAccepted),
        assembly: DatasetAssembly::UnionDefaultGraph,
        query_profile: protocol::QueryProfile {
            dialect: id(native::DIALECT),
            fragment: profile.clone(),
        },
        accepted_suites: vec![id(native::SUITE)],
        accepted_mappings: vec![profile.clone()],
        accepted_linking: vec![profile],
        resources: ResourceBounds::new(64, 1 << 24).expect("resource bounds"),
        methods: vec![prepared.descriptor.clone()],
    })
    .expect("requirements");
    let stored = StoredRequest::new(StoredRequestSpec {
        requirements,
        query: query.into(),
        form: QueryForm::Construct,
        challenge: Challenge32::new(challenge).expect("challenge"),
        audience: id(fixtures::AUDIENCE),
        not_before: start,
        not_after: start + 3600,
        base_iri: None,
        describe_policy: None,
    })
    .expect("stored request");
    let mut policy = PolicyInput::default();
    policy.trust_members.push(TrustMember {
        issuer: oxrdf::NamedNode::new(licence::ISSUER).expect("issuer IRI"),
        verification_method: oxrdf::NamedNode::new(fixtures::CIRCUIT_VM).expect("method IRI"),
        key,
    });
    native::Request::new_authenticated_with_envelope(
        stored,
        bounds,
        prepared.verification_key.clone(),
        policy,
        None,
    )
    .and_then(|r| r.with_signature_mode(SignatureMode::Hidden))
    .expect("native request")
}

/// CONSTRUCT under the circuit through the native method API; see the
/// module documentation.
fn measure_native_construct(
    config: &CircuitConfig,
    authority: &Authority,
    q: &RoutingQuery,
    wallet: &Wallet,
    reps: usize,
    line: &mut serde_json::Value,
) -> Result<serde_json::Value, Rejection> {
    let text = q.query.text;
    let audience = protocol::Identifier::new(fixtures::AUDIENCE).expect("audience");
    let prove_once = |compiler: &Compiler, request: &native::Request| {
        let mut salt = [0; 32];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut salt);
        compiler.prove(
            request,
            &wallet.circuit,
            &[],
            &SuiteEncoder,
            salt,
            fixtures::now,
        )
    };
    let mut tried = Vec::new();
    for &rows in &config.rows {
        let bounds = config.bounds(rows);
        let start = Instant::now();
        let unrestricted = Compiler::new(config.work.path(), CircuitConfig::zk())
            .expect("compiler")
            .with_crs_path(&config.crs);
        let prepared = match unrestricted.prepare(text, bounds) {
            Ok(p) => p,
            Err(e) => {
                let capacity = matches!(e, sparq_zk_query::Error::Capacity(_));
                tried.push(serde_json::json!({"rows_per_table": rows, "refusal": e.to_string()}));
                if capacity {
                    continue;
                }
                line["row_bucket_refusals"] = tried.into();
                return Err(Rejection::UnsupportedQuery);
            }
        };
        let mut allowed = BucketPolicy::default();
        allowed.allow_plan(&prepared.plan);
        let compiler = unrestricted.with_bucket_policy(allowed);
        let request = native_request(&prepared, text, bounds, authority.circuit_key());
        let first = match prove_once(&compiler, &request) {
            Ok(p) => p,
            Err(e) => {
                let capacity = matches!(
                    e,
                    sparq_zk_query::Error::Capacity(_) | sparq_zk_query::Error::EvaluationCapacity
                );
                tried.push(serde_json::json!({"rows_per_table": rows, "refusal": e.to_string()}));
                if capacity {
                    continue;
                }
                panic!("circuit {}: native prove fails: {e}", q.query.id);
            }
        };
        let prepare_s = start.elapsed().as_secs_f64();
        let bytes = first.encoded().expect("encodes");
        let check = |p: &sparq_zk_query::method::Presentation| {
            compiler.verify(
                &request,
                p,
                &SuiteEncoder,
                &audience,
                &Store::default(),
                fixtures::now,
            )
        };
        let answer = check(&first).expect("an honest native presentation verifies");
        let NativeAnswer::Construct { ntriples } = &answer else {
            panic!("CONSTRUCT answered {answer:?}");
        };
        let ntriples = ntriples.clone();
        let holder = time(
            reps,
            || (),
            |()| {
                prove_once(&compiler, &request)
                    .expect("proves")
                    .encoded()
                    .expect("encodes")
            },
        );
        let mut samples = Vec::with_capacity(reps);
        for _ in 0..reps {
            let start = Instant::now();
            let out = std::hint::black_box(check(&first).expect("verifies"));
            samples.push(start.elapsed().as_secs_f64() * 1e3);
            drop(out);
        }
        return Ok(serde_json::json!({
            "api": "native",
            "reps": reps,
            "unit": "milliseconds",
            "holder": holder,
            "verifier": stats(samples),
            "presentation_bytes": bytes.len(),
            "result_kind": "exact",
            "result": {"Graph": {"ntriples": ntriples}},
            "prepare_s": prepare_s,
            "bounds": {
                "credentials": bounds.credentials,
                "quads_per_credential": bounds.quads_per_credential,
                "rows_per_table": bounds.rows_per_table,
            },
            "row_bucket_refusals": tried,
        }));
    }
    line["row_bucket_refusals"] = tried.into();
    Err(Rejection::Capacity)
}

/// The circuit: the smallest row bucket the query fits, then [`measure`].
fn measure_circuit(
    config: &CircuitConfig,
    authority: &Authority,
    q: &RoutingQuery,
    wallet: &Wallet,
    reps: usize,
    line: &mut serde_json::Value,
) -> Result<serde_json::Value, Rejection> {
    let keys = authority.keys(Method::Circuit);
    let mut last = Rejection::Capacity;
    let mut tried = Vec::new();
    for &rows in &config.rows {
        let bounds = config.bounds(rows);
        let start = Instant::now();
        let compiler = match config.compiler(q.query.text, bounds) {
            Ok(c) => c,
            Err(e) => {
                tried
                    .push(serde_json::json!({"rows_per_table": rows, "refusal": format!("{e:?}")}));
                last = e;
                break;
            }
        };
        let circuit = match Circuit::prepare(&compiler, q.query.text, bounds, SignatureMode::Hidden)
        {
            Ok(c) => c,
            Err(e) => {
                // The adapter maps errors to refusals; keep the compiler's own
                // message for the record.
                let detail = compiler
                    .prepare(q.query.text, bounds)
                    .err()
                    .map(|e| e.to_string());
                tried.push(serde_json::json!({
                    "rows_per_table": rows,
                    "refusal": format!("{e:?}"),
                    "detail": detail,
                }));
                let retry = e == Rejection::Capacity;
                last = e;
                if retry {
                    continue;
                }
                break;
            }
        };
        let prepare_s = start.elapsed().as_secs_f64();
        let req = request(q.query.text, &keys, circuit.declaration());
        match measure(&circuit, &req, wallet, reps) {
            Ok(mut fields) => {
                fields["prepare_s"] = prepare_s.into();
                fields["bounds"] = serde_json::json!({
                    "credentials": bounds.credentials,
                    "quads_per_credential": bounds.quads_per_credential,
                    "rows_per_table": bounds.rows_per_table,
                });
                fields["row_bucket_refusals"] = tried.into();
                return Ok(fields);
            }
            Err(e) => {
                tried
                    .push(serde_json::json!({"rows_per_table": rows, "refusal": format!("{e:?}")}));
                let retry = e == Rejection::Capacity;
                last = e;
                if !retry {
                    break;
                }
            }
        }
    }
    line["row_bucket_refusals"] = tried.into();
    Err(last)
}

fn measure_draft(
    method: &ExactG16,
    req: &Request,
    wallet: &Wallet,
    reps: usize,
) -> serde_json::Value {
    measure_selection(
        method.verifier(),
        method.approved(),
        &draft_request(method, req),
        wallet,
        &sparq_zk_exact::Inputs::default(),
        None,
        reps,
    )
}
fn draft_request(method: &ExactG16, req: &Request) -> sparq_zk_exact::Request {
    use sparq_zk_exact::{Issuer, Request as Draft};
    Draft {
        domain: req.audience.clone(),
        query: req.query.clone(),
        digest: [0; 32],
        challenge: [0; 32],
        verification_key: method.verifier().digest(),
        from: req.valid_from,
        until: req.valid_until,
        max_bytes: req.max_presentation_bytes,
        max_results: req.max_result_size,
        allowed_types: vec![sparq_merkle_suite::columns::LICENCE.into()],
        min_credentials: 1,
        max_credentials: 1,
        checks: Default::default(),
        trust_list: None,
        input_commitment: None,
        issuers: req
            .keys
            .iter()
            .map(|k| {
                let Key::Columns(key) = k.key else {
                    panic!("column key")
                };
                Issuer {
                    schema: sparq_merkle_suite::columns::SCHEMA,
                    iri: k.issuer.clone(),
                    method: k.verification_method.clone(),
                    key: key.into(),
                }
            })
            .collect(),
    }
}
fn measure_selection(
    v: &sparq_zk_exact::VerifierKey,
    holder: &sparq_zk_exact::Approved,
    template: &sparq_zk_exact::Request,
    wallet: &Wallet,
    inputs: &sparq_zk_exact::Inputs<'_>,
    oracle: Option<&sparq_core::Graph>,
    reps: usize,
) -> serde_json::Value {
    use sparq_zk_exact::service::StoredRequest;
    let mut result = serde_json::Value::Null;
    let mut proof_bytes = 0;
    let mut proving = Vec::new();
    let mut verifying = Vec::new();
    let mut size = 0;
    let store = Store::default();
    for _ in 0..reps {
        let stored =
            StoredRequest::create(template.clone(), v, template.challenge).expect("stored request");
        let start = Instant::now();
        let local = match &template.trust_list {
            Some(t) => StoredRequest::read_pinned(stored.bytes(), t.content.clone(), holder),
            None => StoredRequest::read(stored.bytes(), template.issuers.clone(), holder),
        }
        .expect("read request");
        let bytes = local
            .present_many(
                holder,
                fixtures::AUDIENCE,
                &wallet.columns,
                inputs,
                sparq_zk_exact::service::ReleaseSlot {
                    at: fixtures::now() + 1,
                    clock: &FixtureClock(std::cell::Cell::new(fixtures::now())),
                    consent: &|_, _| true,
                },
                |_| Some((0..wallet.columns.len()).collect()),
            )
            .expect("presentation");
        proving.push(start.elapsed().as_secs_f64() * 1e3);
        let start = Instant::now();
        let answer = stored
            .verify(v, &bytes, &template.domain, &store)
            .expect("verified");
        verifying.push(start.elapsed().as_secs_f64() * 1e3);
        if let Some(graph) = oracle {
            if let Some(rows) = &answer.select {
                let expected = sparq_engine::query(graph, &template.query).unwrap();
                assert_eq!(
                    rows.variables,
                    expected.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>()
                );
                let normalize = |mut rows: Vec<Vec<Option<oxrdf::Term>>>| {
                    if !template.query.to_ascii_uppercase().contains("ORDER BY") {
                        rows.sort_by_cached_key(|row| {
                            row.iter()
                                .map(|v| v.as_ref().map(ToString::to_string))
                                .collect::<Vec<_>>()
                        });
                    }
                    rows
                };
                assert_eq!(answer.answer, !expected.rows.is_empty());
                assert_eq!(normalize(rows.rows.clone()), normalize(expected.rows));
            } else {
                assert_eq!(
                    answer.answer,
                    sparq_engine::ask(graph, &template.query).unwrap()
                );
            }
        } else {
            assert!(answer.answer);
        }
        result = answer
            .select
            .as_ref()
            .map_or_else(|| serde_json::json!({"Ask":answer.answer}), |s| s.json());
        assert_eq!(answer.session, template.challenge);
        use base64::Engine;
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let proof = wire["proof"]["proofValue"]
            .as_str()
            .unwrap()
            .strip_prefix('u')
            .unwrap();
        proof_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(proof)
            .unwrap()
            .len();
        size = bytes.len();
    }
    serde_json::json!({"api":"draft","prover":sparq_zk_exact::PROVER,"constraints":holder.constraints(),"result":result,"proof_bytes":proof_bytes,"presentation_bytes":size,"holder":stats(proving),"verifier":stats(verifying)})
}

fn main() {
    let reps: usize = arg_or_env(1, "REPS")
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(21);
    let methods: Vec<Method> = match arg_or_env(2, "METHODS") {
        None => Method::ALL.to_vec(),
        Some(list) => list
            .split(',')
            .map(|name| {
                *Method::ALL
                    .iter()
                    .find(|m| m.name() == name.trim())
                    .unwrap_or_else(|| panic!("unknown method {name}"))
            })
            .collect(),
    };
    if methods.contains(&Method::ExactG16) {
        // The shell can request a different backend from the one in this
        // executable if another build replaced it in the target directory.
        if std::env::var_os("EXACT_PROVER").is_some_and(|name| name != sparq_zk_exact::PROVER) {
            eprintln!(
                "EXACT_PROVER does not match the running executable ({})",
                sparq_zk_exact::PROVER
            );
            std::process::exit(1);
        }
    }
    let circuit_reps: usize = arg_or_env(3, "CIRCUIT_REPS")
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(5);
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    let circuit = methods
        .contains(&Method::Circuit)
        .then(CircuitConfig::from_env);
    let only: Option<Vec<String>> = std::env::var("ROUTING_QUERIES")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.split(',').map(|id| id.trim().to_owned()).collect());
    let authority = Authority::generate();
    for &method in &methods {
        let reps = if method == Method::Circuit {
            circuit_reps
        } else {
            reps
        };
        let exact = (method == Method::ExactG16).then(|| {
            // Cargo feature unification must not silently change a comparison.
            let expected = if cfg!(feature = "fast-prover") {
                "portable"
            } else {
                "arkworks"
            };
            assert_eq!(
                sparq_zk_exact::PROVER,
                expected,
                "check the exact feature tree"
            );
            let start = Instant::now();
            let setup = sparq_zk_exact::Setup::generate().expect("local verifier setup");
            let owner = setup.verifier().expect("own key");
            let setup_s = start.elapsed().as_secs_f64();
            let bytes = setup.encode();
            let mut cache = sparq_zk_exact::HolderCache::default();
            let start = Instant::now();
            cache
                .prefetch(owner.digest(), &bytes)
                .expect("holder validation");
            let cold_s = start.elapsed().as_secs_f64();
            let start = Instant::now();
            let approved = cache
                .prefetch(owner.digest(), &bytes)
                .expect("cached validation");
            let cached_s = start.elapsed().as_secs_f64();
            (
                ExactG16::new(
                    owner,
                    approved,
                    fixtures::AUDIENCE,
                    |_| Some(0),
                    |_, _| true,
                )
                .expect("matching keys"),
                setup_s,
                cold_s,
                cached_s,
                bytes.len(),
            )
        });
        if let Some((base, ..)) = &exact {
            checked::rows(&authority, base, reps, only.as_deref(), label.as_deref());
        }
        let issued = [Variant::Base, Variant::AgeFlag].map(|variant| {
            let cost = if method == Method::ExactG16 {
                time(reps, || (), |()| authority.issue_columns(variant))
            } else {
                time(reps, || (), |()| authority.issue(method, variant))
            };
            (variant, cost, authority.issue(method, variant))
        });
        for q in licence::QUERIES.iter().filter(|q| {
            only.as_ref()
                .is_none_or(|ids| ids.iter().any(|id| id == q.query.id))
        }) {
            let (_, issuer, wallet) = issued
                .iter()
                .find(|(v, ..)| *v == q.variant)
                .expect("wallet for each variant");
            let mut line = serde_json::json!({
                "set": "routing",
                "method_name": method.name(),
                "query": q.query.id,
                "question": q.question,
                "variant": match q.variant {
                    Variant::Base => "base",
                    Variant::AgeFlag => "age-flag",
                },
                "query_text": q.query.text,
                "credentials": 1,
                "issuers": 1,
            });
            let pm: Option<&dyn ProofMethod> = match method {
                Method::Full => Some(&FullDisclosure),
                Method::EcdsaSd => Some(&SelectiveDisclosure),
                Method::Bbs => Some(&SelectiveDisclosureBbs),
                Method::ZkRdf => Some(&ZkRdf),
                Method::ExactG16 => {
                    let (pm, setup, cold, cached, size) =
                        exact.as_ref().expect("approved template");
                    line["setup_s"] = (*setup).into();
                    line["key_validation_s"] = (*cold).into();
                    line["key_generation_s"] = (*setup).into();
                    line["key_check_cold_s"] = (*cold).into();
                    line["key_check_cached_s"] = (*cached).into();
                    line["key_bytes"] = (*size).into();
                    line["shape"] = sparq_zk_exact::PROFILE.into();
                    line["prover"] = sparq_zk_exact::PROVER.into();
                    line["prepare_s"] = (*setup + *cold).into();
                    line["api"] = "answers".into();
                    line["bounds"] = serde_json::json!({"credentials":1,"quads_per_credential":64});
                    Some(pm)
                }
                Method::Circuit => None,
            };
            let outcome = if let Some(pm) = pm {
                let declaration = pm.declaration();
                line["method"] = declaration.iri.into();
                line["suite"] = declaration.suite.into();
                let req = request(q.query.text, &authority.keys(method), declaration);
                measure(pm, &req, wallet, reps).map(|mut row| {
                    if let Some((method, ..)) = &exact {
                        // Evidence only, including assignment and mandatory self-check.
                        row["proving_ms"] = time(
                            reps,
                            || {
                                let mut fresh = req.clone();
                                rand_core::RngCore::fill_bytes(
                                    &mut rand_core::OsRng,
                                    &mut fresh.challenge,
                                );
                                let digest = fresh.digest().expect("request");
                                (fresh, digest)
                            },
                            |(fresh, digest)| {
                                method
                                    .make_evidence(&fresh, digest, wallet, [0; 32], &fixtures::now)
                                    .expect("evidence")
                            },
                        );
                        row["draft"] = measure_draft(method, &req, wallet, reps);
                    }
                    row
                })
            } else {
                let config = circuit.as_ref().expect("circuit configuration");
                line["method"] = sparq_zk_query::request::METHOD.into();
                line["suite"] = "schnorr-poseidon2-merkle-2026".into();
                if q.query.text.trim_start().starts_with("CONSTRUCT") {
                    measure_native_construct(config, &authority, q, wallet, reps, &mut line)
                } else {
                    measure_circuit(config, &authority, q, wallet, reps, &mut line)
                }
            };
            match outcome {
                Ok(fields) => {
                    line["admitted"] = true.into();
                    line["issuer"] = issuer.clone();
                    for (k, v) in fields.as_object().expect("object") {
                        line[k] = v.clone();
                    }
                }
                Err(e) => {
                    assert!(
                        is_refusal(&e)
                            || (method == Method::ExactG16
                                && e == Rejection::Refused
                                && !sparq_zk_exact::Plan::lower(q.query.text)
                                    .is_ok_and(|p| p.is_age_profile())),
                        "{} {}: holder fails: {e:?} {}",
                        method.name(),
                        q.query.id,
                        line["row_bucket_refusals"]
                    );
                    line["admitted"] = false.into();
                    line["reason"] = format!("{e:?}").into();
                }
            }
            if let Some(label) = &label {
                line["label"] = label.as_str().into();
            }
            routing_output::emit(&line);
        }
    }
}

#[test]
#[ignore = "local Groth16 setup, run with --release"]
fn exact_adapter() {
    let authority = Authority::generate();
    let setup = sparq_zk_exact::Setup::generate().unwrap();
    let owner = setup.verifier().unwrap();
    let key = sparq_zk_exact::HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let method = ExactG16::new(owner, key, fixtures::AUDIENCE, |_| Some(0), |_, _| true).unwrap();
    let declaration = method.declaration();
    assert_eq!(declaration.mode, Mode::Hidden);
    assert_eq!(declaration.result_kind, ResultKind::Exact);
    assert_eq!(declaration.disclosure, Disclosure::OnlyResult);
    let keys = authority.keys(Method::ExactG16);
    let mut req = request(licence::QUERIES[0].query.text, &keys, declaration);
    let wallet = authority.issue(Method::ExactG16, Variant::AgeFlag);
    let store = Store::default();
    let check =
        |r: &Request, p: &AnswerPresentation| verify(&method, r, &p.encode(), &verifier(&store));
    let deny = ExactG16::new(
        method.verifier().clone(),
        method.approved().clone(),
        fixtures::AUDIENCE,
        |_| None,
        |_, _| true,
    )
    .unwrap();
    let relay = ExactG16::new(
        method.verifier().clone(),
        method.approved().clone(),
        "https://relay.example/",
        |_| panic!("origin before consent"),
        |_, _| true,
    )
    .unwrap();
    for m in [&deny, &relay] {
        for w in [&wallet, &Wallet::default()] {
            assert_eq!(prove(m, &req, w, &options()), Err(Rejection::Refused));
        }
    }
    let mut p = prove(&method, &req, &wallet, &options()).unwrap();
    assert_eq!(p.result, Answer::Ask(true));
    let mut foreign = p.clone();
    foreign.result_kind = ResultKind::AuthenticatedMatches;
    foreign.request_digest[0] ^= 1;
    assert_eq!(check(&req, &foreign), Err(Rejection::Malformed));
    let no_lookup = ExactG16::new(
        method.verifier().clone(),
        method.approved().clone(),
        fixtures::AUDIENCE,
        |_| panic!("public checks before consent"),
        |_, _| true,
    )
    .unwrap();
    let mut short = req.clone();
    short.max_presentation_bytes = p.encode().len() as u32;
    let mut wrong_type = req.clone();
    wrong_type.methods[0]
        .parameters
        .insert("allowedTypes", r#"["urn:other"]"#.into());
    for bad in [short, wrong_type] {
        assert_eq!(
            prove(&no_lookup, &bad, &wallet, &options()),
            Err(Rejection::Refused)
        );
        assert!(check(&bad, &p).is_err());
    }
    let fresh = prove(&method, &req, &wallet, &options()).unwrap();
    assert_eq!(fresh.encode().len(), p.encode().len());
    assert_ne!(fresh.commitment, p.commitment);
    assert_ne!(fresh.proof, p.proof);
    p.result = Answer::Ask(false);
    assert_eq!(check(&req, &p), Err(Rejection::InvalidProof));
    assert_eq!(check(&req, &fresh), Ok(fresh.clone()));
    assert_eq!(check(&req, &fresh), Err(Rejection::Replay));
    req.query = req.query.replace("2009-05-23", "1990-04-11");
    req.challenge[0] ^= 1;
    let negative = prove(&method, &req, &wallet, &options()).unwrap();
    assert_eq!(check(&req, &negative).unwrap().result, Answer::Ask(false));
    let mut mixed = req.clone();
    mixed.methods.push(FullDisclosure.declaration());
    assert_eq!(
        prove(&method, &mixed, &wallet, &options()),
        Err(Rejection::Refused)
    );
    let mut mixed = req.clone();
    mixed.keys.extend(authority.keys(Method::Full));
    assert_eq!(
        prove(&method, &mixed, &wallet, &options()),
        Err(Rejection::Refused)
    );
    let mut many = authority.issue(Method::ExactG16, Variant::Base);
    many.columns.extend(wallet.columns.clone());
    let selected = prove(&method, &req, &many, &options()).unwrap();
    assert_eq!(selected.result, negative.result);
    assert_eq!(selected.encode().len(), negative.encode().len());
    many.columns.clear();
    assert_eq!(
        prove(&method, &req, &many, &options()),
        Err(Rejection::Refused)
    );
    req.required_checks.push("validityTime".into());
    assert_eq!(
        prove(&method, &req, &wallet, &options()),
        Err(Rejection::Refused)
    );
}

#[test]
#[ignore = "local Groth16 setup and SELECT carrier, run with --release"]
fn exact_select_adapter() {
    use sparq_zk_exact::{HolderCache, Setup};
    let authority = Authority::generate();
    let keys = authority.keys(Method::ExactG16);
    for query in [
        "SELECT (COUNT(*) AS ?n) { VALUES ?x { 1 1 2 } }",
        "SELECT DISTINCT ?n { VALUES ?n { 1 3 3 } } ORDER BY DESC(?n) LIMIT 1",
        "SELECT DISTINCT ?n { VALUES ?n { 1 3 3 } } ORDER BY DESC(?n) LIMIT 3",
        "CONSTRUCT { _:t <urn:p> ?v } WHERE { VALUES ?v { 1 1 } }",
        "CONSTRUCT { <urn:s> <urn:p> ?v } WHERE { VALUES ?v {} }",
    ] {
        let mut template = sparq_zk_exact::Request {
            query: query.into(),
            domain: fixtures::AUDIENCE.into(),
            digest: [0; 32],
            challenge: [1; 32],
            verification_key: [0; 32],
            from: 1,
            until: 2,
            max_bytes: 65536,
            max_results: 64,
            min_credentials: 1,
            max_credentials: 1,
            issuers: vec![],
            checks: Default::default(),
            allowed_types: vec![],
            trust_list: None,
            input_commitment: None,
        };
        let setup = Setup::generate_for(&template).unwrap();
        let owner = setup.verifier().unwrap();
        template.verification_key = owner.digest();
        let holder = HolderCache::default()
            .prefetch(template.verification_key, &setup.encode())
            .unwrap();
        let pm =
            ExactG16::new(owner, holder, fixtures::AUDIENCE, |_| Some(0), |_, _| true).unwrap();
        let req = request(query, &keys, pm.declaration());
        let wallet = authority.issue(Method::ExactG16, Variant::Base);
        let mut p = prove(&pm, &req, &wallet, &options()).unwrap();
        let store = Store::default();
        let checked = verify(&pm, &req, &p.encode(), &verifier(&store)).unwrap();
        if let Answer::Construct { nquads } = &mut p.result {
            if query.contains("VALUES ?v {}") {
                assert!(nquads.is_empty());
                *nquads = "<urn:s> <urn:p> <urn:t> .\n".into();
            } else {
                assert_eq!(nquads.lines().count(), 2);
                *nquads = nquads.replace("urn:p", "urn:q");
            }
            assert!(verify(&pm, &req, &p.encode(), &verifier(&Store::default())).is_err());
            continue;
        }
        let Answer::Select { variables, rows } = &mut p.result else {
            panic!("expected bag")
        };
        assert_eq!(variables, &["n"]);
        assert_eq!(
            rows[0][0].as_deref(),
            Some("\"3\"^^<http://www.w3.org/2001/XMLSchema#integer>")
        );
        rows.push(rows[0].clone());
        assert_ne!(checked.result, p.result);
        assert!(verify(&pm, &req, &p.encode(), &verifier(&Store::default())).is_err());
    }
}

// Advance the public clock without charging intentional waiting to proving.
struct FixtureClock(std::cell::Cell<u64>);
impl sparq_zk_exact::service::ReleaseClock for FixtureClock {
    fn now(&self) -> u64 {
        self.0.get()
    }
    fn wait_until(&self, second: u64) {
        self.0.set(second);
    }
}
