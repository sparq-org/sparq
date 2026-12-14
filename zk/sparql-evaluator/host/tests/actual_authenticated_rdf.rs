// zkp-14.5: direct V5 guest execution; these are not receipts or proofs.
// The separate ML-DSA-44 receipt test below also runs the succinct prover.
// Rust guideline compliant 2026-02-21
//! Live tests are ignored and need `RISC0_SERVER_PATH` naming the real local
//! `r0vm`. Inputs go straight to the executor, bypassing every host precheck, so
//! each rejection here is enforced by the guest image itself. A rejection counts
//! only when one SDK error-chain entry equals the guest's own abort exactly, after
//! a positive execution on the same executor. Any other executor failure,
//! including the session ceiling, fails the test.
#![cfg(feature = "authenticated-rdf")]

#[path = "support/authenticated_rdf.rs"]
mod fixture;

use fixture::Expect;
use risc0_zkvm::{Executor, ExecutorEnv, ExitCode, ExternalProver};
use serde::Serialize;
use sparq_proved_evaluator::{embedded_artifact, embedded_authrdf_artifact};
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, SignedCredential};
use sparq_proved_evaluator_model::{DatasetAuthority, ProofContract, v3};
use std::path::PathBuf;

/// The V5 guest's `reject()` text (`methods/guest-authrdf`) as the pinned SDK
/// renders a guest abort; see `GUEST_ABORT` in `actual_engine_replay.rs`.
const AUTH_ABORT: &str = "Guest panicked: bounded authenticated-RDF relation rejected";
/// The exact V1–V3 guest's abort (`methods/guest`), rendered the same way.
const EXACT_ABORT: &str = "Guest panicked: bounded exact-dataset relation rejected";
/// The production prover's limits: `1 << 25` session cycles, `2^20` segments.
///
/// Whether valid V5 witnesses fit this ceiling has not been measured.
const SESSION_LIMIT: u64 = 1 << 25;
const SEGMENT_LIMIT_PO2: u32 = 20;
const NONCE: [u8; 32] = [0x4b; 32];

fn executor() -> ExternalProver {
    assert!(
        std::env::var_os("RISC0_DEV_MODE").is_none(),
        "RISC0_DEV_MODE must be unset"
    );
    let r0vm = PathBuf::from(
        std::env::var_os("RISC0_SERVER_PATH")
            .expect("RISC0_SERVER_PATH must name the installed real r0vm 3.0.6"),
    );
    assert!(r0vm.is_absolute() && r0vm.is_file(), "r0vm must be an absolute file");
    ExternalProver::new("actual-authrdf-guest", r0vm)
}

fn words(value: &impl Serialize) -> Vec<u32> {
    risc0_zkvm::serde::to_vec(value).expect("typed input encoding")
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn environment(input: &[u8]) -> ExecutorEnv<'_> {
    ExecutorEnv::builder()
        .session_limit(Some(SESSION_LIMIT))
        .segment_limit_po2(SEGMENT_LIMIT_PO2)
        .write_slice(input)
        .build()
        .expect("executor environment")
}

/// Executes raw input; requires `Halted(0)` and returns the committed journal bytes.
fn accepted(input: &[u8], artifact: &[u8], label: &str) -> risc0_zkvm::Journal {
    let session = executor()
        .execute(environment(input), artifact)
        .unwrap_or_else(|error| panic!("{label}: positive execution failed: {error:#}"));
    assert_eq!(session.exit_code, ExitCode::Halted(0), "{label}");
    session.journal
}

/// Requires one error-chain entry to equal `abort`; any other failure fails.
fn rejected(input: &[u8], artifact: &[u8], abort: &str, label: &str) {
    let Some(error) = executor().execute(environment(input), artifact).err() else {
        panic!("{label}: produced a journal");
    };
    // Not a substring: an IPC error, timeout, session limit, OOM or another
    // panic that merely mentions the text is a different failure.
    assert!(
        error.chain().any(|entry| entry.to_string() == abort),
        "{label}: not the guest relation rejection: {error:#}"
    );
}

fn agreed(salt: [u8; 32]) -> DatasetAuthority {
    DatasetAuthority::VerifierAgreed {
        commitment: fixture::anchor(salt),
    }
}

/// Runs the published vector once so later rejections cannot hide a broken executor.
fn positive_control() {
    let witness = fixture::witness(fixture::ASK_ISSUER, agreed(fixture::SALT), NONCE);
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "positive control",
    )
    .decode()
    .expect("V5 journal");
    auth::bind_journal(&journal, &witness.request).expect("positive control binds");
    assert_eq!(journal.result, Expect::Ask(true).result());
}

fn v3_witness() -> v3::Witness {
    v3::Witness {
        request: v3::Request {
            version: v3::VERSION,
            contract: ProofContract::ExactDataset,
            dialect: v3::Dialect::SparqSparql11GraphResultsV3,
            query: "ASK {}".into(),
            authority: DatasetAuthority::HolderDeclared,
            policy: v3::Policy::default(),
            nonce: NONCE,
        },
        dataset: v3::PrivateDataset {
            nquads: String::new(),
            named_graphs: vec![],
            salt: fixture::SALT,
        },
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_evaluates_the_published_vector_under_both_authorities() {
    fixture::check_published_vector();
    let cases = [
        (fixture::SELECT_BAG, Expect::Bag),
        (fixture::ASK_ISSUER, Expect::Ask(true)),
        (fixture::ASK_OTHER_ISSUER, Expect::Ask(false)),
        (fixture::CONSTRUCT, Expect::Graph),
    ];
    for authority in [agreed(fixture::SALT), DatasetAuthority::HolderDeclared] {
        for (query, expect) in cases {
            let witness = fixture::witness(query, authority.clone(), NONCE);
            let native = auth::evaluate(&witness).expect("native oracle");
            let label = format!("{query} / {authority:?}");
            let journal: auth::Journal =
                accepted(&bytes(&words(&witness)), embedded_authrdf_artifact(), &label)
                    .decode()
                    .expect("V5 journal");
            auth::bind_journal(&journal, &witness.request).unwrap();
            assert_eq!(journal, native, "{label}: guest vs native model");
            assert_eq!(journal.result, expect.result(), "{label}: hand-defined result");
            assert_eq!(journal.dataset_commitment, fixture::anchor(fixture::SALT));
        }
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_rejects_forged_spliced_and_unauthorized_credentials() {
    positive_control();
    let holder = DatasetAuthority::HolderDeclared;
    let base = || fixture::witness(fixture::ASK_ISSUER, holder.clone(), NONCE);
    let with_credential = |edit: &dyn Fn(&mut SignedCredential)| {
        let mut witness = base();
        edit(&mut witness.dataset.credentials[0]);
        witness
    };
    let proof_line = |line: &str| {
        with_credential(&|credential| credential.proof_config.push_str(line))
    };
    let mut cases = vec![
        (
            "forged_signature",
            with_credential(&|credential| credential.signature[0] ^= 1),
        ),
        (
            "short_signature",
            with_credential(&|credential| {
                credential.signature.pop();
            }),
        ),
        (
            "spliced_document_literal",
            with_credential(&|credential| {
                credential.document = credential
                    .document
                    .replace("The School of Examples", "The School of Exampled");
            }),
        ),
        (
            "spliced_document_statement",
            with_credential(&|credential| {
                credential
                    .document
                    .push_str("<did:example:abcdefgh> <https://schema.org/name> \"Mallory\" .\n");
            }),
        ),
        (
            "spliced_proof_created",
            with_credential(&|credential| {
                credential.proof_config = credential.proof_config.replace("23:36:38Z", "23:36:39Z");
            }),
        ),
        (
            "unsupported_option_challenge",
            proof_line("_:c14n0 <https://w3id.org/security#challenge> \"abc\" .\n"),
        ),
        (
            "unsupported_option_previous_proof",
            proof_line("_:c14n0 <https://w3id.org/security#previousProof> <urn:proof:1> .\n"),
        ),
        (
            "embedded_proof_value",
            proof_line("_:c14n0 <https://w3id.org/security#proofValue> \"z1\" .\n"),
        ),
    ];
    // Verifier-side table changes: the genuine credential no longer matches it.
    let mut other_issuer = base();
    other_issuer.request.policy.authorization[0].issuer = fixture::OTHER_ISSUER.into();
    cases.push(("issuer_mismatch", other_issuer));
    let mut other_method = base();
    other_method.request.policy.authorization[0].verification_method = fixture::OTHER_VM.into();
    cases.push(("verification_method_mismatch", other_method));
    let mut rekeyed = base();
    rekeyed.request.policy.authorization[0].public_key =
        fixture::hex::<32>(fixture::RFC8032_TEST1_PUBLIC_KEY).to_vec();
    cases.push(("other_authorized_key", rekeyed));
    // Anchors and blinding.
    let mut wrong_anchor = base();
    wrong_anchor.request.authority = DatasetAuthority::VerifierAgreed {
        commitment: [42; 32],
    };
    cases.push(("wrong_agreed_anchor", wrong_anchor));
    let mut other_salt = base();
    other_salt.request.authority = agreed(fixture::OTHER_SALT);
    cases.push(("anchor_under_other_salt", other_salt));
    let mut unblinded = base();
    unblinded.dataset.salt = [0; 32];
    cases.push(("zero_salt", unblinded));
    let mut empty = base();
    empty.dataset.credentials.clear();
    cases.push(("no_credentials", empty));
    let mut duplicated = base();
    duplicated.dataset.credentials.push(fixture::credential());
    cases.push(("duplicate_credential", duplicated));
    // Typed V5 layout carrying the V3 version word.
    let mut earlier = base();
    earlier.request.version = v3::VERSION;
    cases.push(("v3_version_in_v5_layout", earlier));

    for (label, witness) in cases {
        assert!(auth::evaluate(&witness).is_err(), "{label}: native model agrees");
        rejected(
            &bytes(&words(&witness)),
            embedded_authrdf_artifact(),
            AUTH_ABORT,
            label,
        );
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_rejects_noncanonical_and_foreign_wire_forms() {
    positive_control();
    let witness = fixture::witness(fixture::ASK_ISSUER, agreed(fixture::SALT), NONCE);
    let original = words(&witness);
    // Pin the SDK layout each corruption relies on, so none is a no-op.
    assert_eq!(original[0], auth::VERSION, "the version is the first word");
    let query = witness.request.query.as_bytes();
    assert_eq!(original[1] as usize, query.len(), "the query length follows");
    let padded_words = query.len().div_ceil(4);
    let mut padded = query.to_vec();
    padded.resize(4 * padded_words, 0);
    assert_eq!(
        bytes(&original[2..2 + padded_words]),
        padded,
        "the query is packed little-endian with zero padding"
    );
    assert_ne!(query.len() % 4, 0, "the padding control needs a padded query");
    // The salt is the final field, one word per byte.
    assert_eq!(
        original[original.len() - 32..],
        fixture::SALT.map(u32::from),
        "the salt is the final 32 words"
    );
    assert!(4 * original.len() < auth::MAX_WITNESS_BYTES);

    let mut invalid: Vec<(String, Vec<u8>)> = Vec::new();
    for version in [1, 2, 3, 4, 6] {
        let mut changed = original.clone();
        changed[0] = version;
        invalid.push((format!("version_word_{version}"), bytes(&changed)));
    }
    let mut trailing = original.clone();
    trailing.push(0);
    invalid.push(("trailing_word".into(), bytes(&trailing)));
    // A salt word above 255 is a narrowing alias of the same byte.
    let mut narrowing = original.clone();
    *narrowing.last_mut().unwrap() |= 0x100;
    invalid.push(("narrowing_alias".into(), bytes(&narrowing)));
    // The top byte of the last query word is padding (asserted above).
    let mut padding = original.clone();
    padding[1 + padded_words] |= 0xff << 24;
    invalid.push(("nonzero_string_padding".into(), bytes(&padding)));
    let mut truncated = bytes(&original);
    truncated.truncate(truncated.len() - 4);
    invalid.push(("truncated".into(), truncated));
    // One word past the raw bound; the guest must refuse it before decoding.
    let mut oversized = bytes(&original);
    oversized.resize(auth::MAX_WITNESS_BYTES + 4, 0);
    invalid.push(("oversized".into(), oversized));
    for short in [Vec::new(), vec![5], vec![5, 0, 0], vec![5, 0, 0, 0, 0]] {
        invalid.push((format!("unframed_{}_bytes", short.len()), short));
    }
    // A complete, valid V3 witness is not a V5 input.
    invalid.push(("v3_witness".into(), bytes(&words(&v3_witness()))));

    for (label, input) in invalid {
        rejected(&input, embedded_authrdf_artifact(), AUTH_ABORT, &label);
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_exact_guest_rejects_v5_input_and_still_accepts_v3() {
    // The exact guest is unchanged: V3 still executes, and V5 is not one of its versions.
    let journal: v3::Journal = accepted(
        &bytes(&words(&v3_witness())),
        embedded_artifact(),
        "exact guest V3 control",
    )
    .decode()
    .expect("V3 journal");
    assert_eq!(journal.result, v3::CanonicalResult::Ask(true));
    for authority in [agreed(fixture::SALT), DatasetAuthority::HolderDeclared] {
        let witness = fixture::witness(fixture::ASK_ISSUER, authority, NONCE);
        rejected(
            &bytes(&words(&witness)),
            embedded_artifact(),
            EXACT_ABORT,
            "v5_witness_in_exact_guest",
        );
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_binds_open_signing_keys() {
    use sha2::{Digest, Sha256};
    use sparq_proved_evaluator::authenticated_rdf::OpenIssuerRequest;

    let mut witness = fixture::witness(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    let signature = std::mem::take(&mut witness.dataset.credentials[0].signature);
    // An agreed commitment covers the signature mode as well as the key table.
    witness.request.policy.signature_mode = auth::SignatureMode::Revealed;
    let commitment = auth::dataset_commitment(&witness.dataset, &witness.request.policy).unwrap();
    let disclosed = witness.request.policy.authorization.clone();
    let request = OpenIssuerRequest {
        query: witness.request.query.clone(),
        authority: DatasetAuthority::VerifierAgreed { commitment },
        evaluation: witness.request.policy.evaluation.clone(),
        cryptosuite: witness.request.policy.cryptosuite,
        nonce: NONCE,
    };
    witness.request = request.guest_request(&disclosed).unwrap();
    let native = auth::evaluate(&witness).unwrap();
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "open issuers",
    )
    .decode()
    .expect("V5 journal");
    assert_eq!(journal, native);
    let expected = request.guest_request(&disclosed).unwrap();
    auth::bind_journal(&journal, &expected).unwrap();
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(auth::check_revealed_signatures(&journal, &expected, &[]).is_err());
    auth::check_revealed_signatures(&journal, &expected, &[signature]).unwrap();
    let mut changed = disclosed;
    changed[0].verification_method = fixture::OTHER_VM.into();
    assert!(auth::bind_journal(&journal, &request.guest_request(&changed).unwrap()).is_err());

    // Check the revealed message itself against independently escaped N-Quads.
    witness.request.authority = DatasetAuthority::HolderDeclared;
    witness.dataset.credentials[0]
        .document
        .push_str("_:x <urn:p> \"\u{fffe}\u{ffff}\" .\n");
    let canonical = format!(
        "{}_:c14n0 <urn:p> \"\\uFFFE\\uFFFF\" .\n",
        fixture::W3C_DOCUMENT
    );
    let expected = [
        Sha256::digest(fixture::W3C_PROOF),
        Sha256::digest(canonical),
    ]
    .concat();
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "Appendix A",
    )
    .decode()
    .unwrap();
    assert_eq!(journal.signed_messages[0].message, expected);
    assert_eq!(journal, auth::evaluate(&witness).unwrap());
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_checks_p256_inside_the_image() {
    let mut witness = fixture::p256_witness(NONCE);
    let artifact = embedded_authrdf_artifact();
    let journal: auth::Journal = accepted(&bytes(&words(&witness)), artifact, "P-256")
        .decode()
        .unwrap();
    assert_eq!(journal, auth::evaluate(&witness).unwrap());
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(journal.signed_messages.is_empty());
    for (label, bytes_for_key) in fixture::other_p256_encodings() {
        let mut changed = witness.clone();
        changed.request.policy.authorization[0].public_key = bytes_for_key;
        rejected(&bytes(&words(&changed)), artifact, AUTH_ABORT, label);
    }
    let mut altered = witness.clone();
    altered.dataset.credentials[0].document = fixture::W3C_DOCUMENT.replace("School", "College");
    let mut forged = witness.clone();
    forged.dataset.credentials[0].signature[0] ^= 1;
    witness.request.policy.authorization[0].public_key[0] ^= 1;
    for (label, bad) in [
        ("document", altered),
        ("signature", forged),
        ("key", witness),
    ] {
        rejected(&bytes(&words(&bad)), artifact, AUTH_ABORT, label);
    }
}

// Solid target 1a. Only the relation writes the issuer graph.
fn insurance(points: u8) -> auth::Witness {
    use sparq_vc::{MlDsa44SigningKey, ProofConfig, decode_mldsa44_proof_value, sign_mldsa44};
    let mut witness = fixture::witness(
        include_str!(
            "../../../../crates/sparq-zk-query/tests/fixtures/solid_paths/insurance-count.rq"
        ),
        DatasetAuthority::HolderDeclared,
        NONCE,
    );
    let policy = &mut witness.request.policy;
    policy.cryptosuite = auth::Cryptosuite::Mldsa44Rdfc2024;
    policy.mapping = auth::Mapping::VerifiedIssuerGraphs;
    policy.authorization.clear();
    witness.dataset.credentials.clear();
    let integer = |name: &str, value: u8| {
        format!(
            "<urn:subject> <urn:claim:{name}> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        )
    };
    for (seed, role, claims) in [
        (
            1,
            "licensing",
            integer("licence.years", 5) + &integer("licence.points", points),
        ),
        (
            2,
            "claims-register",
            integer("claims.five-year-count", 0)
                + "<urn:subject> <urn:claim:claims.five-year-complete> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
        ),
    ] {
        let issuer = format!("urn:fictional:insurance-quote:{role}");
        let document = format!(
            "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:vc> <https://www.w3.org/2018/credentials#issuer> <{issuer}> .\n{claims}"
        );
        let triples = oxttl::NTriplesParser::new()
            .for_slice(document.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = MlDsa44SigningKey::from_seed(&[seed; 32]);
        let method = format!("urn:method:{role}");
        let proof = sign_mldsa44(&triples, &key, &ProofConfig::new(&method)).unwrap();
        let config = proof.config.to_triples(&proof.cryptosuite).unwrap();
        policy.authorization.push(auth::AuthorizedKey {
            issuer,
            verification_method: method,
            public_key: key.verifying_key().to_vec(),
        });
        witness.dataset.credentials.push(SignedCredential {
            document,
            proof_config: sparq_canon::canonicalize_triples(&config)
                .unwrap()
                .to_nquads(),
            signature: decode_mldsa44_proof_value(&proof.proof_value).unwrap(),
        });
    }
    witness
}

fn check_insurance(witness: &auth::Witness, journal: &auth::Journal, value: bool) {
    auth::bind_journal(journal, &witness.request).unwrap();
    assert_eq!(journal.cryptosuite, "mldsa44-rdfc-2024");
    assert!(journal.signed_messages.is_empty());
    assert_eq!(
        journal.result,
        v3::CanonicalResult::Select {
            variables: vec!["result".into()],
            order: sparq_proved_evaluator_model::RowOrder::Bag,
            rows: vec![vec![Some(format!(
                "\"{value}\"^^<http://www.w3.org/2001/XMLSchema#boolean>"
            ))]],
        }
    );
}

#[test]
fn mldsa44_solid_target_and_policy_controls() {
    let witness = insurance(3);
    let mut journal = auth::evaluate(&witness).unwrap();
    check_insurance(&witness, &journal, true);
    let negative = insurance(4);
    check_insurance(&negative, &auth::evaluate(&negative).unwrap(), false);
    let mut reordered = witness.clone();
    reordered.dataset.credentials.reverse();
    assert_eq!(auth::evaluate(&reordered).unwrap(), journal);
    let mut changed = witness.request.clone();
    changed.policy.mapping = auth::Mapping::ScopedCanonicalUnion;
    assert!(auth::bind_journal(&journal, &changed).is_err());
    assert!(sparq_proved_evaluator::authenticated_rdf::check_query_profile(&changed).is_err());
    journal.cryptosuite = "eddsa-rdfc-2022".into();
    assert!(auth::bind_journal(&journal, &witness.request).is_err());
    let mut wrong = witness.clone();
    wrong.request.policy.authorization[0].public_key[0] ^= 1;
    assert!(auth::evaluate(&wrong).is_err());
    let mut wrong_issuer = witness.clone();
    wrong_issuer.request.policy.authorization[0].issuer = "urn:other".into();
    assert!(auth::evaluate(&wrong_issuer).is_err());
    let mut invalid = witness.clone();
    invalid.dataset.credentials[1].signature[100] ^= 1;
    assert!(auth::evaluate(&invalid).is_err());
    invalid.dataset.credentials[1].signature.truncate(64);
    assert!(auth::evaluate(&invalid).is_err());
}

#[test]
fn mldsa44_issuer_graphs_reserve_the_link_and_require_one_blank_proof_node() {
    let witness = insurance(3);
    let mut forged = witness.clone();
    forged.dataset.credentials[0]
        .document
        .push_str("<urn:source> <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:issuer> .\n");
    assert_eq!(
        auth::evaluate(&forged).unwrap_err().0,
        "verifiedIssuer is reserved for the verifier"
    );

    let config = &witness.dataset.credentials[0].proof_config;
    for (invalid, reason) in [
        (
            config.replace("_:c14n0", "<urn:proof>"),
            "proof configuration subject must be a blank node",
        ),
        (
            config.replacen("_:c14n0", "_:other", 1),
            "proof configuration must describe one proof node",
        ),
    ] {
        let mut changed = witness.clone();
        changed.dataset.credentials[0].proof_config = invalid;
        assert_eq!(auth::evaluate(&changed).unwrap_err().0, reason);
    }
}

// The CLI file transport requires no listener. Supply only the binary and the
// typed witness. Verify the resulting receipt through the normal host API.
#[test]
#[ignore = "real succinct proof with RISC0_SERVER_PATH"]
fn mldsa44_solid_succinct_receipt() {
    use sparq_proved_evaluator::authenticated_rdf::verify_with_artifact;
    use sparq_proved_evaluator::{AcceptedGuest, Presentation, embedded_authrdf_pin};
    use std::{fs, process::Command};
    assert!(std::env::var_os("RISC0_DEV_MODE").is_none());
    let server = PathBuf::from(std::env::var_os("RISC0_SERVER_PATH").unwrap());
    let artifact = embedded_authrdf_artifact();
    let guest = AcceptedGuest::from_artifact(artifact.to_vec(), &embedded_authrdf_pin()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let elf = dir.path().join("authrdf.bin");
    let input = dir.path().join("input");
    let receipt = dir.path().join("receipt");
    fs::write(&elf, artifact).unwrap();
    let run = |witness: &auth::Witness| {
        fs::write(&input, bytes(&words(witness))).unwrap();
        let mut cmd = Command::new(&server);
        cmd.arg("--elf")
            .arg(&elf)
            .arg("--initial-input")
            .arg(&input)
            .args(["--receipt-kind", "succinct", "--receipt"])
            .arg(&receipt)
            .env("RISC0_INFO", "1")
            .env("RUST_LOG", "risc0_zkvm::host::server::session=info");
        cmd
    };
    let witness = insurance(3);
    let mut forged = witness.clone();
    let credential = &mut forged.dataset.credentials[0];
    credential.document = credential.document.replace("\"3\"", "\"4\"");
    let failure = run(&forged).output().unwrap();
    let error = String::from_utf8_lossy(&failure.stderr);
    assert!(!failure.status.success() && !receipt.exists());
    assert!(
        error.lines().any(|line| line.trim().ends_with(AUTH_ABORT)),
        "{error}"
    );

    let start = std::time::Instant::now();
    assert!(run(&witness).status().unwrap().success());
    eprintln!("succinct proving elapsed {:?}", start.elapsed());
    let mut proof = Presentation {
        receipt: bincode::deserialize(&fs::read(receipt).unwrap()).unwrap(),
    };
    let mut nonces = fixture::CountingNonces::default();
    let journal = verify_with_artifact(&proof, &witness.request, &mut nonces, &guest).unwrap();
    check_insurance(&witness, &journal, true);
    assert_eq!(nonces.calls, 1);
    assert!(verify_with_artifact(&proof, &witness.request, &mut nonces, &guest).is_err());

    let mut nonces = fixture::CountingNonces::default();
    let mut changed = witness.request.clone();
    changed.policy.authorization[0].public_key[0] ^= 1;
    assert!(verify_with_artifact(&proof, &changed, &mut nonces, &guest).is_err());
    let mut altered = journal.clone();
    altered.request_digest[0] ^= 1;
    proof.receipt.journal.bytes = bytes(&words(&altered));
    assert!(verify_with_artifact(&proof, &witness.request, &mut nonces, &guest).is_err());
    let mut altered = journal;
    altered.result = auth::evaluate(&insurance(4)).unwrap().result;
    proof.receipt.journal.bytes = bytes(&words(&altered));
    assert!(verify_with_artifact(&proof, &witness.request, &mut nonces, &guest).is_err());
    assert_eq!(nonces.calls, 0);
}

#[test]
fn mldsa44_draft_vector_hidden_and_open_issuers() {
    use sparq_proved_evaluator::authenticated_rdf::OpenIssuerRequest;
    use sparq_vc::{decode_mldsa44_proof_value, did::mldsa44_multikey};

    let key = fixture::hex::<1312>(
        include_str!("../../../../crates/sparq-vc/tests/fixtures/mldsa44/public.hex").trim_end(),
    );
    let mut issuer = auth::AuthorizedKey {
        issuer: "did:key:zDnaegE6RR3atJtHKwTRTWHsJ3kNHqFwv7n9YjTgmU7TyfU76".into(),
        verification_method: format!("did:key:{}", mldsa44_multikey(&key)),
        public_key: key.to_vec(),
    };
    let mut witness = fixture::witness("ASK { ?s ?p ?o }", DatasetAuthority::HolderDeclared, NONCE);
    witness.request.policy = auth::Policy::new(vec![issuer.clone()])
        .with_cryptosuite(auth::Cryptosuite::Mldsa44Rdfc2024);
    witness.dataset.credentials[0] = SignedCredential {
        document: include_str!("../../../../crates/sparq-vc/tests/fixtures/mldsa44/document.nq")
            .into(),
        proof_config: include_str!("../../../../crates/sparq-vc/tests/fixtures/mldsa44/proof.nq")
            .into(),
        signature: decode_mldsa44_proof_value(
            include_str!("../../../../crates/sparq-vc/tests/fixtures/mldsa44/signature.txt")
                .trim_end(),
        )
        .unwrap(),
    };
    let journal = auth::evaluate(&witness).unwrap();
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(journal.signed_messages.is_empty());

    // The draft's did:key exceeds the standard disclosure configuration bound.
    assert!(auth::check_rdf_sizes(&witness.dataset.credentials).is_err());
    let mut padded = witness.clone();
    let limit = padded.request.policy.cryptosuite.config_bytes();
    let config = &mut padded.dataset.credentials[0].proof_config;
    config.push_str(&" ".repeat(limit - config.len()));
    assert_eq!(auth::evaluate(&padded).unwrap(), journal);
    padded.dataset.credentials[0].proof_config.push(' ');
    assert_eq!(
        auth::evaluate(&padded).unwrap_err().0,
        "authenticated credential input capacity"
    );

    let open = OpenIssuerRequest {
        query: witness.request.query,
        authority: witness.request.authority,
        evaluation: witness.request.policy.evaluation,
        cryptosuite: auth::Cryptosuite::Mldsa44Rdfc2024,
        nonce: NONCE,
    };
    witness.request = open.guest_request(std::slice::from_ref(&issuer)).unwrap();
    let mut detached = [std::mem::take(
        &mut witness.dataset.credentials[0].signature,
    )];
    let journal = auth::evaluate(&witness).unwrap();
    auth::bind_journal(&journal, &witness.request).unwrap();
    auth::check_revealed_signatures(&journal, &witness.request, &detached).unwrap();
    detached[0][2419] ^= 1;
    assert!(auth::check_revealed_signatures(&journal, &witness.request, &detached).is_err());
    issuer.public_key.pop();
    assert!(open.guest_request(&[issuer]).is_err());
}
