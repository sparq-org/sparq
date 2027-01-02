// written while Fable 5 unavailable — re-review when Fable returns.
//! End-to-end + tamper tests for sparq-zk-compose.
//!
//! Fast tests (default): manifest serde round-trip, structural verification,
//! and tamper/negative cases that the structural gate must reject WITHOUT
//! invoking bb. They also exercise nargo witness generation (cheap) on a small
//! filter circuit to prove the relation is satisfiable end-to-end in the
//! engine seam.
//!
//! Slow tests (`#[ignore]`): full bb prove -> verify, plus a bb tamper case.
//! Run with `cargo test -p sparq-zk-compose -- --ignored`.
//!
//! At least one NON-ignored test runs a real (small) full prove+verify:
//! `full_prove_verify_filter_int_d1`. It is gated behind the `nargo`/`bb`
//! toolchain being on PATH. The gate (`tests/support/mod.rs`) FAILS LOUD when a
//! tool is missing, so a toolchain-free run can no longer report `ok` for a body
//! that never executed; a lane that deliberately has no toolchain declares that
//! with `SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN=1` and gets a printed, named skip.

use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_zk::commit::commit_triples;
use sparq_zk::encode::salt_from_bytes;
use sparq_zk_compose::build::{
    build_filter_decimal, build_filter_f64, build_filter_int, build_filter_signed_int, build_scan,
    encode_decimal_literal, encode_double_literal, encode_int_literal, encode_signed_int_literal,
    Pattern, Slot,
};
use sparq_zk_compose::driver::CircuitProver;
use sparq_zk_compose::manifest::{
    AttestedHolderBinding, AttestedStatusRef, BindingEdge, BindingMode, CircuitId,
    CommitmentAttestation, EntailmentRegime, FieldHex, FilterOp, FullyHiddenRevocation,
    HiddenIndexRevocation, HiddenIssuerAttestation, ProofInputs, ProofManifest, RevocationStatus,
    StatusListSnapshot, SubProof,
};
// sq-3e5 + sq-h2v: hidden-index revocation host helpers.
// sq-kndw: + the fully-hidden (IRI + version) revocation host helpers.
use sparq_zk_compose::revocation::{
    accepted_set_root, hidden_ref_witness, merkle_root, merkle_witness,
    revoke_hidden_ref_prover_toml, revoke_prover_toml,
};
// sq-z9l: hidden-issuer-attestation host helpers.
use sparq_zk_compose::issuer::{
    hidden_issuer_prover_toml, key_membership_witness, key_set_root, HiddenIssuerWitness,
};
use sparq_zk_compose::toml::prover_toml_for;
use sparq_zk_compose::verifier::{
    encode_artifacts, verify_manifest, prefilter_manifest_structure, CheckError, EntailmentPolicy,
    HolderBindingPolicy, HolderRegistry, InMemorySeenNonces, KeySet, RevocationPolicy, VerifierNonce,
};
use sparq_zk::field::Fr;
// sq-z8s7 (HolderPoP T3 / B1): holder-key digest + parse for the
// clear-key holder-binding tests.
use sparq_zk::sig::{
    holder_key_digest, public_key_from_hex, public_key_to_hex, SecretKey, SignatureScheme,
};

// audit #12: revocation/freshness plumbing. The fixtures bind a
// status-list reference (list `http://ex/status/1`, index 3, version 1) under the
// issuer signature. The relying party's policy accepts version 1 (`fresh_policy`)
// AND carries the AUTHORITATIVE snapshot (re-audit Option B): the liveness bit is
// read from the relying party's own snapshot, NOT the prover's. Tests that probe a
// DIFFERENT gate get a fresh, non-revoked AUTHORITATIVE snapshot so they reach the
// gate under test; the #12-specific forges set the AUTHORITATIVE bit / drop the
// field / stale the version / disagree the prover snapshot.
//
// audit #12 re-audit: the bitstring is now an EXTERNAL relying-party
// input (in the policy), authenticated out of band like the trusted key-set K —
// it is NEVER read from `manifest.status_snapshots` for the bit decision. The
// `revoked` flag in these fixtures therefore lives in the POLICY snapshot.

/// The status-list IRI the fixtures bind/disclose.
const FIXTURE_STATUS_LIST: &str = "http://ex/status/1";
/// The credential's index in the fixture status list.
const FIXTURE_STATUS_INDEX: u64 = 3;
/// The status-list version the fixtures bind + the relying party accepts.
const FIXTURE_STATUS_VERSION: u64 = 1;

/// The STRING-CANONICAL commitment method's `zk:scheme` digest -- the method
/// every fixture here commits under, and the one its issuer now ATTESTS.
///
/// The fixtures sign the METHOD-BOUND shapes (`ZKSIG_M5` for a bearer
/// attestation, `ZKSIG_M4` for a holder-bound one) rather than the
/// method-unbound `ZKSIG_C3` / `ZKSIG_C4`, because `MethodPolicy::current` now
/// refuses an unbound attestation. A test whose SUBJECT is legacy unbound
/// material keeps an unbound fixture and states `MethodPolicy::admit_unbound`
/// explicitly instead.
fn string_canonical_scheme() -> Fr {
    sparq_zk::sig::scheme_iri_to_field(
        sparq_zk::commit::CommitmentMethod::StringCanonicalV1.scheme_iri(),
    )
}


/// The relying party's revocation policy accepting the fixture version (window 0)
/// AND carrying a fresh, NON-revoked AUTHORITATIVE snapshot. This is the external
/// authoritative bitstring the verifier reads the liveness bit from (re-audit
/// Option B) — tests probing a different gate use this so the revocation gate
/// passes. The #12 forges build a policy with a REVOKED authoritative snapshot
/// (`revoked_policy`) or no snapshot at all.
fn fresh_policy() -> RevocationPolicy {
    RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION).with_snapshot(fixture_snapshot(false))
}

/// The relying party's policy whose AUTHORITATIVE snapshot has the credential's
/// status bit SET (revoked). The verifier reads ITS OWN (this) snapshot's bit, so
/// a credential is rejected as revoked here NO MATTER what snapshot the prover
/// attaches. This is the re-audit forge anchor.
// audit #12 re-audit: authoritative REVOKED snapshot in the policy.
fn revoked_policy() -> RevocationPolicy {
    RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION).with_snapshot(fixture_snapshot(true))
}

/// The disclosed status-list snapshot the fixtures attach: a single byte with
/// bit `FIXTURE_STATUS_INDEX` UNSET (so the credential is ACTIVE). `revoked`
/// flips that one bit (so the credential reads REVOKED).
fn fixture_snapshot(revoked: bool) -> StatusListSnapshot {
    // One byte covers indices 0..=7; index 3 is bit (1<<3)=0x08.
    let bits = if revoked { vec![1u8 << FIXTURE_STATUS_INDEX] } else { vec![0u8] };
    StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits,
    }
}

/// The issuer-bound revocation reference for the fixtures.
fn fixture_revocation() -> RevocationStatus {
    RevocationStatus {
        ref_commitment: None,
        status_list: Some(FIXTURE_STATUS_LIST.to_string()),
        index: Some(FIXTURE_STATUS_INDEX),
        version: Some(FIXTURE_STATUS_VERSION),
        index_commitment: None,
    }
}

// audit #3 codex #1: the EXTERNAL relying-party trust anchor K. Tests
// build it from the issuer keys the *relying party* decides to trust — NOT from
// the manifest. `trusted_k(&sk)` trusts exactly that one issuer; `empty_k()`
// trusts none (the fail-closed default). The #3 negative tests pass a K that
// deliberately does/doesn't contain the signing key to exercise the gate.

/// External trust anchor containing exactly the public key of `sk`.
fn trusted_k(sk: &SecretKey) -> KeySet {
    KeySet::from_hex_keys([public_key_to_hex(&sk.public_key())])
}

/// External trust anchor trusting no issuer (fail-closed).
fn empty_k() -> KeySet {
    KeySet::empty()
}

// --- audit #4: verifier-issued nonce + single-use plumbing ----------------
// The honest happy-path challenge in these tests is 0x2a, so the
// verifier nonce is the field 0x2a (it is what the proof committed as field 0
// AND what manifest.binding declares). `nonce_for("0x2a")` mints it; each
// verify_manifest call gets a FRESH single-use store unless a test deliberately
// re-presents the same store to probe single-use.

/// Mint a verifier nonce from a challenge hex (the value the proof committed and
/// the manifest binding declares).
fn nonce_for(hex: &str) -> VerifierNonce {
    VerifierNonce::from_hex(hex).expect("valid nonce hex")
}

// --- issuer-signature test plumbing (audit #3) ----------------------------
// A fixed deterministic test issuer key + helpers that attest a
// committed graph, so every manifest carrying a scan can present a valid,
// in-key-set issuer attestation over its commitment(s). Tests that probe a
// DIFFERENT gate (#1/#2/#5/#6/#10) attach a valid attestation so they reach the
// gate under test; the #3-specific tests deliberately omit/forge it.

fn test_issuer_sk(seed: u64) -> SecretKey {
    SecretKey::from_seed(seed)
}

/// Sign a commitment field element with `sk`, returning an attestation.
fn attest(commitment: Fr, sk: &SecretKey) -> CommitmentAttestation {
    CommitmentAttestation {
        commitment: FieldHex::from_field(&commitment),
        issuer_public_key: public_key_to_hex(&sk.public_key()),
        // Legacy unbound attestation fixture retained for negative tests.
        signature: sk.sign_commitment(&commitment), // codex #4: deterministic nonce
        cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().to_string(),
        salt: None, // audit #9: salt-unbound legacy attestation
        status: None, // audit #12: status-unbound legacy attestation
        holder: None, // sq-h8rg (HolderPoP T2): non-holder-bound (bearer)
    }
}

/// audit #9/#12: a SALT- AND STATUS-BOUND attestation — the issuer
/// signs `(commitment, salt, status_ref_digest)` where the status digest folds
/// `H(FIXTURE_STATUS_LIST)`, the fixture index, and version. The manifest
/// discloses `salt` AND (separately) the matching `RevocationStatus`, so the
/// verifier recomputes the status-bound message, rejects salt reuse, and checks
/// the (issuer-bound) status reference. This is the scan-verify-path attestation:
/// a scan-covering commitment MUST be status-bound (audit #12).
fn attest_with_salt(commitment: Fr, salt: Fr, sk: &SecretKey) -> CommitmentAttestation {
    attest_with_status(
        commitment,
        salt,
        FIXTURE_STATUS_LIST,
        FIXTURE_STATUS_INDEX,
        FIXTURE_STATUS_VERSION,
        sk,
    )
}

/// audit #12: a salt- AND status-bound attestation over an explicit
/// status-list reference (list IRI + index + version). The issuer signs the
/// status-bound message and the attestation carries the signed
/// `AttestedStatusRef` so the verifier cross-checks the disclosed
/// `manifest.revocation` against it.
fn attest_with_status(
    commitment: Fr,
    salt: Fr,
    list_iri: &str,
    index: u64,
    version: u64,
    sk: &SecretKey,
) -> CommitmentAttestation {
    let list_id = sparq_zk::sig::status_list_id_to_field(list_iri);
    let status_ref = sparq_zk::sig::status_ref_digest(&list_id, index, version);
    CommitmentAttestation {
        commitment: FieldHex::from_field(&commitment),
        issuer_public_key: public_key_to_hex(&sk.public_key()),
        signature: sk.sign_presentation_with_status_and_scheme(
            &commitment,
            &salt,
            &status_ref,
            &string_canonical_scheme(),
        ),
        cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().to_string(),
        salt: Some(FieldHex::from_field(&salt)),
        status: Some(AttestedStatusRef {
            index: Some(index),
            version: Some(version),
            index_commitment: None,
            ref_commitment: None,
        }),
        holder: None, // sq-h8rg (HolderPoP T2): non-holder-bound (bearer)
    }
}

/// Collect the per-graph commitments of every scan sub-proof in a manifest, as
/// field elements (for attesting them).
fn scan_commitments(m: &ProofManifest) -> Vec<Fr> {
    let mut out = Vec::new();
    for sp in &m.sub_proofs {
        if let ProofInputs::Scan { commitments, .. } = &sp.inputs {
            for c in commitments {
                if let Some(f) = c.to_field() {
                    out.push(f);
                }
            }
        }
    }
    out
}

/// Attach valid, in-K, SALT-BOUND issuer attestations for EVERY scan commitment
/// in `m` under a fixed test issuer key + the per-graph `salt` they were
/// committed under, and disclose that key in K. After this the manifest passes
/// the #3 + #9 attestation gate, so a test can reach whatever OTHER gate it is
/// probing.
///
/// codex 2221 HIGH: a scan-covering attestation MUST be salt-bound,
/// so this signs `commitment_message_with_salt(C(G), salt)`. The single-graph
/// fixtures that call this all commit under one fixed salt, passed here. (A
/// distinct salt per graph would defeat the salt-uniqueness check; the
/// multi-graph fixtures use `attest_with_salt` per commitment directly.)
fn attest_all(m: &mut ProofManifest, sk: &SecretKey, salt: Fr) {
    let pk_hex = public_key_to_hex(&sk.public_key());
    let mut seen = std::collections::BTreeSet::new();
    for c in scan_commitments(m) {
        let key = sparq_zk::field::field_to_hex(&c);
        if seen.insert(key) {
            m.commitment_attestations.push(attest_with_salt(c, salt, sk));
        }
    }
    if !m.key_set.contains(&pk_hex) {
        m.key_set.push(pk_hex);
    }
}

/// sq-ayv: a salt- AND COMMITTED-STATUS-bound attestation — the issuer
/// signs `(commitment, salt, status_ref_commit_digest(H(list), index_commitment,
/// version))`, binding a HIDING commitment to the index instead of the clear
/// index. The attestation's `AttestedStatusRef` carries `index_commitment` (NOT a
/// clear `index`), so the verifier recomputes the committed-status message and
/// the clear index is absent from the signed object.
fn attest_with_status_commit(
    commitment: Fr,
    salt: Fr,
    index_commitment: &Fr,
    version: u64,
    sk: &SecretKey,
) -> CommitmentAttestation {
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    let status_ref = sparq_zk::sig::status_ref_commit_digest(&list_id, index_commitment, version);
    CommitmentAttestation {
        commitment: FieldHex::from_field(&commitment),
        issuer_public_key: public_key_to_hex(&sk.public_key()),
        signature: sk.sign_presentation_with_status_and_scheme(
            &commitment,
            &salt,
            &status_ref,
            &string_canonical_scheme(),
        ),
        cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().to_string(),
        salt: Some(FieldHex::from_field(&salt)),
        status: Some(AttestedStatusRef {
            index: None,
            version: Some(version),
            index_commitment: Some(FieldHex::from_field(index_commitment)),
            ref_commitment: None,
        }),
        holder: None, // sq-h8rg (HolderPoP T2): non-holder-bound (bearer)
    }
}

/// A committed-index `RevocationStatus` (sq-ayv): the clear index is WITHHELD and
/// a hiding `index_commitment` is disclosed instead.
fn fixture_revocation_committed(index_commitment: &Fr) -> RevocationStatus {
    RevocationStatus {
        ref_commitment: None,
        status_list: Some(FIXTURE_STATUS_LIST.to_string()),
        index: None,
        version: Some(FIXTURE_STATUS_VERSION),
        index_commitment: Some(FieldHex::from_field(index_commitment)),
    }
}

/// Attach COMMITTED-status attestations (sq-ayv) for every scan commitment under
/// `sk` + `salt` + the fixture `index_commitment`, disclosing `sk` in K. The clear
/// index never enters any signed object or disclosed field.
fn attest_all_committed(m: &mut ProofManifest, sk: &SecretKey, salt: Fr, index_commitment: &Fr) {
    let pk_hex = public_key_to_hex(&sk.public_key());
    let mut seen = std::collections::BTreeSet::new();
    for c in scan_commitments(m) {
        let key = sparq_zk::field::field_to_hex(&c);
        if seen.insert(key) {
            m.commitment_attestations.push(attest_with_status_commit(
                c,
                salt,
                index_commitment,
                FIXTURE_STATUS_VERSION,
                sk,
            ));
        }
    }
    if !m.key_set.contains(&pk_hex) {
        m.key_set.push(pk_hex);
    }
}

// --- small credential-style graph helpers --------------------------------

fn iri(s: &str) -> NamedNode {
    NamedNode::new(s).unwrap()
}

fn int_lit(v: u64) -> Term {
    Term::Literal(Literal::new_typed_literal(
        v.to_string(),
        iri("http://www.w3.org/2001/XMLSchema#integer"),
    ))
}

/// A tiny named-graph credential: subject `alice` with an age and a role.
fn credential_graph() -> Vec<Triple> {
    let alice = NamedOrBlankNode::NamedNode(iri("http://ex/alice"));
    vec![
        Triple::new(alice.clone(), iri("http://ex/age"), int_lit(25)),
        Triple::new(
            alice,
            iri("http://ex/role"),
            Term::NamedNode(iri("http://ex/admin")),
        ),
    ]
}

mod support;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sparq_zk_compose_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// --- manifest serde -------------------------------------------------------

fn sample_manifest() -> ProofManifest {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let operand_enc = match &scan.inputs {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    let (filter, _digits) =
        build_filter_int(operand_enc, 25, FilterOp::Ge, 18, true).expect("filter builds");

    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge {
            challenge: FieldHex("0x2a".into()),
        },
        // audit #12: issuer-bound revocation reference + a fresh,
        // non-revoked disclosed snapshot, so the sample manifest passes the
        // revocation gate (tests that probe #12 strip/forge/stale/revoke this).
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan.inputs, proof_hex: String::new() },
            SubProof { inputs: filter, proof_hex: String::new() },
        ],
        binding_edges: vec![BindingEdge {
            filter: None, from_proof: 0,
            from_row: 0,
            from_slot: 2,
            to_proof: 1,
        }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // audit #3/#9/#12: attest the scan commitment (salt- AND
    // status-bound) so the sample manifest passes the issuer-signature +
    // revocation gates (tests that probe those strip/forge this).
    attest_all(&mut m, &test_issuer_sk(1), salt);
    m
}

#[test]
fn manifest_serde_round_trip() {
    let m = sample_manifest();
    let json = m.to_json().unwrap();
    let back = ProofManifest::from_json(&json).expect("round-trips");
    assert_eq!(m, back);
    // Spot-check the public shape is present.
    assert!(json.contains("did:key:zSampleIssuer"));
    assert!(json.contains("\"entailment_regime\": \"simple\""));
}

// --- structural verification (fast) --------------------------------------

#[test]
fn structure_accepts_well_formed_manifest() {
    let m = sample_manifest();
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()).expect("structure verifies");
}

#[test]
fn structure_rejects_binding_edge_filter_index_zero() {
    let mut m = sample_manifest();
    assert_eq!(m.binding_edges[0].filter, None);
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("the None control still passes the structural prefilter");
    m.binding_edges[0].filter = Some(0);
    assert!(matches!(
        prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()),
        Err(CheckError::EdgeFilterIndexOnNonValueProof { edge: 0 })
    ));
}

#[test]
fn structure_rejects_binding_edge_filter_index_out_of_range() {
    let mut m = sample_manifest();
    m.binding_edges[0].filter = Some(99);
    assert!(matches!(
        prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()),
        Err(CheckError::EdgeFilterIndexOnNonValueProof { edge: 0 })
    ));
}

#[test]
fn structure_rejects_inconsistent_binding_edge() {
    let mut m = sample_manifest();
    // Tamper: point the filter's operand at a different encoding than the
    // scanned column the binding edge claims.
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut m.sub_proofs[1].inputs {
        *operand_enc = FieldHex("0xdeadbeef".into());
    }
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::BindingInconsistent { edge: 0 }) => {}
        other => panic!("expected BindingInconsistent, got {other:?}"),
    }
}

#[test]
fn structure_rejects_arity_mismatch() {
    let mut m = sample_manifest();
    // The query has 1 BGP pattern; declare 2 attributions.
    m.attributions = vec![vec![0], vec![0]];
    assert!(prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()).is_err());
}

#[test]
fn structure_rejects_circuit_id_mismatch() {
    let mut m = sample_manifest();
    // Swap the declared scan id's k to a value its commitments don't support.
    if let ProofInputs::Scan { id, .. } = &mut m.sub_proofs[0].inputs {
        *id = CircuitId::Scan { k: 2, n: 16, r: 4 };
    }
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::CircuitIdMismatch { proof: 0, .. }) => {}
        other => panic!("expected CircuitIdMismatch, got {other:?}"),
    }
}

#[test]
fn structure_rejects_cross_graph_bnode_join() {
    // Two patterns sharing a variable, each attributable to a different graph,
    // with no declared non-bnode obligation: the sparq-zk Q6 guard must fire.
    let mut m = sample_manifest();
    m.query =
        "SELECT ?x WHERE { ?x <http://ex/age> ?a . ?x <http://ex/role> ?r }".into();
    m.attributions = vec![vec![0], vec![1]];
    m.join_obligations = vec![]; // omit the obligation on ?x
    assert!(matches!(
        prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()),
        Err(CheckError::Sparqzk(_))
    ));
}

// --- nargo witness generation (cheap relation check) ---------------------

#[test]
fn witness_gen_filter_int_satisfiable() {
    let Some(live) = support::gate("witness_gen_filter_int_satisfiable", &["nargo", "bb"]) else {
        return;
    };
    // tag-isolated witness gen: previously this relied on targeting a
    // member (filter_int_d4) no other concurrent test touches, because the
    // witness path was shared per package. The driver now isolates the
    // prover-input toml + witness by tag, so concurrency is safe regardless of
    // member overlap (roborev job 2180). 1234 >= 18 is true.
    let operand_enc = encode_int_literal(1234);
    let (filter, digits) =
        build_filter_int(operand_enc, 1234, FilterOp::Ge, 18, true).unwrap();
    let (id, toml) = prover_toml_for(
        &filter,
        &FieldHex("0x2a".into()),
        &[],
        &[],
        &digits, None, None
    ).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("compiles");
    prover
        .gen_witness_tagged(&id, &toml, "wg_filter_d4")
        .expect("witness satisfiable");
    support::complete(live);
}

#[test]
fn witness_gen_filter_int_rejects_false_verdict() {
    let Some(live) = support::gate(
        "witness_gen_filter_int_rejects_false_verdict",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // 17 >= 18 is false; claim true -> witness generation must fail.
    // tag-isolated: this targets filter_int_d1, shared with the
    // forge/full-prove tests, so it MUST NOT use the shared witness path.
    let operand_enc = encode_int_literal(17);
    let (filter, digits) =
        build_filter_int(operand_enc, 17, FilterOp::Ge, 18, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).unwrap();
    assert!(
        prover.gen_witness_tagged(&id, &toml, "wg_filter_d1_false").is_err(),
        "a lying verdict must be unsatisfiable"
    );
    support::complete(live);
}

// roborev codex 2207: end-to-end `!=` (FilterCmp/FilterOp::Ne).
// The verifier-side parser now binds SPARQL `?v != c` (spargebra
// `Not(Equal(..))`) to `Ne`; these confirm the `Ne` op code drives the real
// `filter_int` circuit's `!eq` verdict branch through the engine seam.
#[test]
fn witness_gen_filter_int_ne_satisfiable() {
    let Some(live) = support::gate("witness_gen_filter_int_ne_satisfiable", &["nargo", "bb"])
    else {
        return;
    };
    // 30 != 18 is true. Tag-isolated witness gen (filter_int_d2, value "30").
    let operand_enc = encode_int_literal(30);
    let (filter, digits) =
        build_filter_int(operand_enc, 30, FilterOp::Ne, 18, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("compiles");
    prover
        .gen_witness_tagged(&id, &toml, "wg_filter_ne_d2")
        .expect("30 != 18 witness satisfiable");
    support::complete(live);
}

#[test]
fn witness_gen_filter_int_ne_rejects_false_verdict() {
    let Some(live) = support::gate(
        "witness_gen_filter_int_ne_rejects_false_verdict",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // Forge: 18 != 18 is FALSE; claim the `!=` verdict is true -> witness
    // generation must fail (the circuit's `!eq` branch cannot be satisfied).
    // Tag-isolated (filter_int_d2, value "18"), distinct from the satisfiable
    // case's tag so concurrent runs are independent.
    let operand_enc = encode_int_literal(18);
    let (filter, digits) =
        build_filter_int(operand_enc, 18, FilterOp::Ne, 18, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).unwrap();
    assert!(
        prover.gen_witness_tagged(&id, &toml, "wg_filter_ne_d2_false").is_err(),
        "a lying `!=` verdict (18 != 18 claimed true) must be unsatisfiable"
    );
    support::complete(live);
}

#[test]
fn witness_gen_scan_satisfiable() {
    let Some(live) = support::gate("witness_gen_scan_satisfiable", &["nargo", "bb"]) else {
        return;
    };
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &FieldHex("0x2a".into()),
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("compiles");
    // tag-isolated witness gen.
    prover
        .gen_witness_tagged(&id, &toml, "wg_scan")
        .expect("scan witness satisfiable");
    support::complete(live);
}

// --- full bb prove -> verify ---------------------------------------------

/// NON-ignored full prove+verify on the smallest member (gated on toolchain).
#[test]
fn full_prove_verify_filter_int_d1() {
    let Some(live) = support::gate("full_prove_verify_filter_int_d1", &["nargo", "bb"]) else {
        return;
    };
    let operand_enc = encode_int_literal(5);
    let (filter, digits) =
        build_filter_int(operand_enc, 5, FilterOp::Lt, 10, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    assert_eq!(id, CircuitId::FilterInt { d: 1 });

    let prover = CircuitProver::from_crate_root();
    let out = scratch("full_d1");
    // tag-isolated prove (shares filter_int_d1 with the forge tests).
    let art = prover.prove_in(&id, &toml, &out, "full_d1").expect("prove succeeds");
    assert!(!art.proof.is_empty());
    let ok = prover.verify(&art, &out.join("verify")).expect("verify runs");
    assert!(ok, "valid proof must verify");

    // Tamper: flip a proof byte -> bb must reject.
    let mut bad = art.clone();
    let mid = bad.proof.len() / 2;
    bad.proof[mid] ^= 0xff;
    let rejected = prover
        .verify(&bad, &out.join("verify_bad"))
        .expect("verify runs");
    assert!(!rejected, "tampered proof must be rejected");
    support::complete(live);
}

/// roborev codex 2207: NON-ignored full prove+verify of a `Ne`
/// FILTER on the smallest member. Confirms `FilterOp::Ne` drives an honest
/// proof that bb actually verifies (the "binds + verifies" positive for the
/// newly-bound `!=` fragment), and that a flipped proof byte is rejected.
/// Tag-isolated (shares filter_int_d1 with the other full-prove/forge tests).
#[test]
fn full_prove_verify_filter_int_ne_d1() {
    let Some(live) = support::gate("full_prove_verify_filter_int_ne_d1", &["nargo", "bb"]) else {
        return;
    };
    // 5 != 9 is true.
    let operand_enc = encode_int_literal(5);
    let (filter, digits) =
        build_filter_int(operand_enc, 5, FilterOp::Ne, 9, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    assert_eq!(id, CircuitId::FilterInt { d: 1 });

    let prover = CircuitProver::from_crate_root();
    let out = scratch("full_ne_d1");
    let art = prover.prove_in(&id, &toml, &out, "full_ne_d1").expect("prove succeeds");
    assert!(!art.proof.is_empty());
    let ok = prover.verify(&art, &out.join("verify")).expect("verify runs");
    assert!(ok, "valid `!=` proof must verify");

    // Tamper: flip a proof byte -> bb must reject.
    let mut bad = art.clone();
    let mid = bad.proof.len() / 2;
    bad.proof[mid] ^= 0xff;
    let rejected = prover
        .verify(&bad, &out.join("verify_bad"))
        .expect("verify runs");
    assert!(!rejected, "tampered `!=` proof must be rejected");
    support::complete(live);
}

/// Full manifest prove -> verify with the artifact-bundling path.
#[test]
#[ignore = "slow: full bb prove of a scan member"]
fn full_manifest_prove_verify_scan() {
    let Some(live) = support::gate("full_manifest_prove_verify_scan", &["nargo", "bb"]) else {
        return;
    };
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("manifest_scan");
    // tag-isolated prove.
    let art = prover.prove_in(&id, &toml, &out, "manifest_scan").unwrap();

    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        // audit #12: issuer-bound, non-revoked, fresh.
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof {
            inputs: scan.inputs,
            proof_hex: encode_artifacts(&art),
        }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut manifest, &test_issuer_sk(1), salt); // audit #3/#9/#12 (salt+status-bound)
    // audit #4: the verifier issues the nonce that the proof committed
    // (0x2a) and a fresh single-use store; the happy path verifies.
    verify_manifest(
        &manifest,
        &prover,
        &scratch("manifest_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("manifest verifies");
    support::complete(live);
}

// --- forge-and-verify NEGATIVE tests (audit #1/#2) ------------------------
//
// These are the binding-soundness tests the audit + test-bench
// design (§5.1) require: construct a GENUINE bb proof of statement A, then lie
// in the manifest (declare statement B, or bundle a non-canonical vk) while
// leaving proof_hex pointing at the real proof, and assert verify_manifest
// returns Err. Before fixes #1/#2 every one of these returned Ok(()). They are
// LIVE: they need nargo/bb and fail loud without them unless the lane declares
// itself toolchain-free, like the happy-path full prove+verify.

use sparq_zk_compose::driver::ProofArtifacts;

/// Build a real filter_int_d1 proof over (operand=value, op, bound, expected)
/// and the matching honest ProofInputs. Returns (inputs, artifacts).
fn honest_filter_d1(
    value: u64,
    op: FilterOp,
    bound: u64,
    expected: bool,
    challenge: &FieldHex,
    prover: &CircuitProver,
    tag: &str,
) -> (ProofInputs, ProofArtifacts) {
    let operand_enc = encode_int_literal(value);
    let (filter, digits) =
        build_filter_int(operand_enc, value, op, bound, expected).unwrap();
    let (id, toml) = prover_toml_for(&filter, challenge, &[], &[], &digits, None, None).unwrap();
    assert_eq!(id, CircuitId::FilterInt { d: 1 });
    let out = scratch(tag);
    // tag-isolated prove: every forge test targets filter_int_d1, so
    // under default parallel `cargo test` they'd otherwise race on the shared
    // Prover.toml / witness and prove the WRONG statement (roborev job 2180).
    let art = prover.prove_in(&id, &toml, &out, tag).expect("prove succeeds");
    (filter, art)
}

/// Prove a REAL scan over `{ ?s <http://ex/age> ?o }` on the credential graph
/// (one active age row). The query-correctness binding (#10) now requires every
/// query BGP pattern to have a backing scan sub-proof, so the #1/#2 FILTER
/// crypto-forge tests below carry this honest scan at index 0 and forge only the
/// (unreferenced) FILTER sub-proof at index 1 — stage 2b passes on the scan,
/// stage 2c is a no-op (the query has no FILTER), and stage 3 still byte-compares
/// the forged FILTER => the original #1/#2 assertions are preserved. Returns
/// (scan inputs, scan proof_hex).
fn honest_age_scan(
    challenge: &FieldHex,
    prover: &CircuitProver,
    tag: &str,
) -> (ProofInputs, String) {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).expect("scan prove succeeds");
    (scan.inputs, encode_artifacts(&art))
}

/// A composed manifest carrying an honest age scan (index 0) + a FILTER sub-proof
/// (index 1). The query is a plain 1-pattern scan query with NO FILTER, so the
/// FILTER sub-proof is unreferenced by the query (no binding edge): the #1/#2
/// tests forge the FILTER's public inputs and stage 3 byte-compares it.
fn filter_manifest(
    scan_inputs: ProofInputs,
    scan_hex: String,
    inputs: ProofInputs,
    proof_hex: String,
    challenge: FieldHex,
) -> ProofManifest {
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        // audit #12: non-revoked, fresh, issuer-bound — so the #1/#2/#4
        // forge tests reach the gate they probe (not the revocation gate).
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan_inputs, proof_hex: scan_hex },
            SubProof { inputs, proof_hex },
        ],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // audit #3/#9/#12: attest the honest scan (salt- AND status-bound)
    // so the #1/#2 forge tests reach the crypto gate (the FILTER forge they
    // probe), not the #3/#12 attestation/revocation gate. The scan comes from
    // `honest_age_scan`, which commits under salt byte 7 — so the attestation
    // salt must match.
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[7u8; 32]));
    m
}

/// Positive control: an honest filter proof verifies through the full
/// verify_manifest path (reconstruction byte-matches, canonical vk verifies).
#[test]
fn forge_positive_honest_filter_verifies() {
    let Some(live) = support::gate("forge_positive_honest_filter_verifies", &["nargo", "bb"])
    else {
        return;
    };
    let challenge = FieldHex("0x2a".into());
    let prover = CircuitProver::from_crate_root();
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "forge_pos_scan");
    // 5 < 10 is true.
    let (inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &challenge, &prover, "forge_pos");
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    verify_manifest(
        &m,
        &prover,
        &scratch("forge_pos_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("honest manifest verifies");
    support::complete(live);
}

/// Audit #1: a GENUINE proof over statement A (5 < 10 = true) presented under a
/// manifest declaring a DIFFERENT statement B (5 < 99) must be REJECTED. The
/// proof_hex is the real proof of A; only the declared `bound` is changed. The
/// reconstructed public-input vector (bound=99) cannot byte-match the proof's
/// (bound=10) => PublicInputMismatch. Before #1 this returned Ok(()).
#[test]
fn forge_reject_statement_substitution() {
    let Some(live) = support::gate("forge_reject_statement_substitution", &["nargo", "bb"]) else {
        return;
    };
    let challenge = FieldHex("0x2a".into());
    let prover = CircuitProver::from_crate_root();
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "forge_sub_scan");
    let (mut inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &challenge, &prover, "forge_sub");
    // Lie: declare bound=99 while proof_hex still proves 5 < 10.
    if let ProofInputs::FilterInt { bound, .. } = &mut inputs {
        *bound = 99;
    }
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    match verify_manifest(
        &m,
        &prover,
        &scratch("forge_sub_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::PublicInputMismatch { proof: 1 }) => {}
        other => panic!("expected PublicInputMismatch, got {other:?}"),
    }
    support::complete(live);
}

/// Audit #1: substituting the declared verdict (claim 5 >= 10 is true, while the
/// proof is for the genuine false verdict) is rejected by the byte-compare.
#[test]
fn forge_reject_verdict_substitution() {
    let Some(live) = support::gate("forge_reject_verdict_substitution", &["nargo", "bb"]) else {
        return;
    };
    let challenge = FieldHex("0x2a".into());
    let prover = CircuitProver::from_crate_root();
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "forge_verdict_scan");
    // Honest: 5 >= 10 is FALSE.
    let (mut inputs, art) =
        honest_filter_d1(5, FilterOp::Ge, 10, false, &challenge, &prover, "forge_verdict");
    // Lie: flip the declared verdict to true.
    if let ProofInputs::FilterInt { expected, .. } = &mut inputs {
        *expected = true;
    }
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    match verify_manifest(
        &m,
        &prover,
        &scratch("forge_verdict_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::PublicInputMismatch { proof: 1 }) => {}
        other => panic!("expected PublicInputMismatch, got {other:?}"),
    }
    support::complete(live);
}

/// Audit #4 (challenge byte-binding): a proof committed under challenge 0x2a,
/// re-presented under a DIFFERENT verifier nonce (0xdead) with a consistent
/// 0xdead manifest binding, is rejected by the byte-compare. The reconstruction
/// uses the VERIFIER'S nonce (0xdead) as field 0, but the proof committed 0x2a,
/// so the first-checked sub-proof (scan, proof 0) mismatches. This is the core
/// #4 replay defence: a captured proof cannot be replayed under a fresh nonce.
#[test]
fn forge_reject_challenge_rebind() {
    let Some(live) = support::gate("forge_reject_challenge_rebind", &["nargo", "bb"]) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let proof_challenge = FieldHex("0x2a".into());
    let (scan_inputs, scan_hex) = honest_age_scan(&proof_challenge, &prover, "forge_chal_scan");
    let (inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &proof_challenge, &prover, "forge_chal");
    // The manifest binding is consistent with the verifier's nonce (both 0xdead),
    // so NonceBindingMismatch does NOT fire; the proof, however, committed 0x2a,
    // so the byte-compare against the 0xdead-reconstructed field 0 rejects.
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), FieldHex("0xdead".into()));
    match verify_manifest(
        &m,
        &prover,
        &scratch("forge_chal_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0xdead"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::PublicInputMismatch { proof: 0 }) => {}
        other => panic!("expected PublicInputMismatch, got {other:?}"),
    }
    support::complete(live);
}

// --- audit #4: replay / freshness / single-use end-to-end tests -----------
//
// The three forges the test-bench design requires for #4. They run a
// REAL bb prove (toolchain-gated) so the binding is exercised cryptographically:
// (a) a captured manifest replayed under a NEW verifier nonce => REJECT (the
//     proof committed the OLD nonce; the byte-compare against the new nonce
//     fails);
// (b) the SAME (nonce, manifest) submitted twice to the SAME single-use store
//     => the 2nd is REJECTED (NonceReplay);
// (c) the happy path: the verifier issues a fresh nonce, the prover proves under
//     it, and verify_manifest accepts.

/// Build an honest composed manifest (honest age scan + an honest, unreferenced
/// filter sub-proof) whose proofs were generated under `proof_challenge`. The
/// manifest binding declares `binding_challenge` (normally == proof_challenge).
/// Toolchain-gated; returns the manifest + the prover.
fn honest_nonce_manifest(
    prover: &CircuitProver,
    proof_challenge: &FieldHex,
    binding_challenge: FieldHex,
    tag: &str,
) -> ProofManifest {
    let (scan_inputs, scan_hex) = honest_age_scan(proof_challenge, prover, &format!("{tag}_scan"));
    let (inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, proof_challenge, prover, tag);
    filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), binding_challenge)
}

/// Audit #4 (c) HAPPY PATH: verifier issues a fresh nonce, the prover proves
/// under it, verify_manifest accepts (real bb prove+verify).
#[test]
#[ignore = "slow: full bb prove of a scan + filter member (audit #4 happy path)"]
fn nonce_happy_path_fresh_nonce_verifies() {
    let Some(live) = support::gate("nonce_happy_path_fresh_nonce_verifies", &["nargo", "bb"])
    else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    // The relying party's fresh nonce for THIS session. The prover proves under
    // it (challenge == the nonce) and the binding declares it.
    let nonce_hex = "0x2a";
    let challenge = FieldHex(nonce_hex.into());
    let m = honest_nonce_manifest(&prover, &challenge, challenge.clone(), "nonce_happy");
    verify_manifest(
        &m,
        &prover,
        &scratch("nonce_happy_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for(nonce_hex),
        &InMemorySeenNonces::new(),
    )
    .expect("fresh-nonce honest manifest verifies");
    support::complete(live);
}

/// Audit #4 (a) REPLAY UNDER A NEW NONCE: a manifest+proof captured from an
/// earlier session (proof committed 0x2a) is replayed to a verifier that issues
/// a DIFFERENT fresh nonce (0xbeef). The reconstruction uses 0xbeef as field 0,
/// which cannot byte-match the proof's committed 0x2a => REJECT. (The binding is
/// set consistent with the new nonce, so the rejection is the cryptographic
/// byte-compare, not the JSON consistency check.)
#[test]
#[ignore = "slow: full bb prove (audit #4 replay-under-new-nonce)"]
fn nonce_replay_under_new_nonce_rejected() {
    let Some(live) = support::gate("nonce_replay_under_new_nonce_rejected", &["nargo", "bb"])
    else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    // Captured proof: committed challenge 0x2a. The adversary re-presents it to a
    // fresh verifier whose nonce is 0xbeef, forging a consistent 0xbeef binding.
    let captured_proof_challenge = FieldHex("0x2a".into());
    let m = honest_nonce_manifest(
        &prover,
        &captured_proof_challenge,
        FieldHex("0xbeef".into()),
        "nonce_replay",
    );
    match verify_manifest(
        &m,
        &prover,
        &scratch("nonce_replay_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0xbeef"),
        &InMemorySeenNonces::new(),
    ) {
        // First sub-proof (scan, proof 0) committed 0x2a; field 0 reconstructed
        // with 0xbeef => mismatch.
        Err(CheckError::PublicInputMismatch { proof: 0 }) => {}
        other => panic!("expected PublicInputMismatch (replay under fresh nonce), got {other:?}"),
    }
    support::complete(live);
}

/// Audit #4 (b) SINGLE-USE: the SAME (nonce, manifest) presented twice to the
/// SAME single-use store. The first verify accepts; the second is REJECTED with
/// NonceReplay (the store has already seen the nonce). Models a captured bearer
/// proof replayed to the same verifier session.
#[test]
#[ignore = "slow: full bb prove (audit #4 single-use store)"]
fn nonce_single_use_second_presentation_rejected() {
    let Some(live) = support::gate(
        "nonce_single_use_second_presentation_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let nonce_hex = "0x2a";
    let challenge = FieldHex(nonce_hex.into());
    let m = honest_nonce_manifest(&prover, &challenge, challenge.clone(), "nonce_single_use");
    // ONE store shared across both presentations (a persistent verifier session).
    let seen = InMemorySeenNonces::new();
    let nonce = nonce_for(nonce_hex);
    // First presentation: fresh nonce => accepts.
    verify_manifest(
        &m,
        &prover,
        &scratch("nonce_single_use_verify1"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce,
        &seen,
    )
    .expect("first presentation under a fresh nonce verifies");
    // Second presentation of the SAME (nonce, manifest) => REJECT (single-use).
    match verify_manifest(
        &m,
        &prover,
        &scratch("nonce_single_use_verify2"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce,
        &seen,
    ) {
        Err(CheckError::NonceReplay) => {}
        other => panic!("expected NonceReplay on the second presentation, got {other:?}"),
    }
    support::complete(live);
}

/// Audit #4 (consistency + replay policy): a manifest whose declared binding
/// challenge does NOT equal the verifier's nonce is rejected with
/// NonceBindingMismatch — fail-closed JSON consistency. No toolchain needed: the
/// nonce/binding consistency check runs before the per-sub-proof crypto loop, so a
/// witness-only (empty proof_hex) manifest reaches it.
///
/// # sq-3v2: the freshness/replay policy on a binding-mismatch — BURN-ON-MISMATCH
/// `verify_manifest` calls `seen.record_fresh(nonce)` BEFORE the nonce/binding
/// consistency check (and before the crypto gate). So the verifier nonce is
/// CONSUMED even when the manifest is rejected for NonceBindingMismatch. This is
/// INTENTIONAL and the test asserts it:
///   - The verifier nonce is single-use and verifier-issued (out of band, fresh per
///     session). Once it has been PRESENTED in any verify attempt — successful or
///     not — it is spent; the honest flow always uses a brand-new nonce.
///   - Recording first means a rejection (binding mismatch, malformed proof, a bb
///     failure, …) is NOT a free retry: an attacker who captured a nonce cannot use
///     a binding-mismatch (or any other) rejection as an oracle to probe-and-retry
///     the SAME nonce. A second presentation under that nonce is a flat
///     NonceReplay, regardless of what it carries.
///   - Burning a nonce on a mismatched binding cannot harm an honest prover: an
///     honest prover's binding == nonce, so it never hits this path; and a fresh
///     session always mints a new nonce, so there is nothing to "retry" with the
///     burnt one anyway.
///
/// The cost is that a transient/buggy submission (wrong binding) consumes the
/// nonce — the relying party simply issues a new one. We accept that in exchange
/// for the strict no-retry-after-rejection replay property.
#[test]
fn nonce_binding_mismatch_rejected() {
    let prover = CircuitProver::from_crate_root();
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let make = || {
        let mut m = ProofManifest {
            fully_hidden_revocation: None,
            r#type: "urn:sparq:zk:ProofManifest".into(),
            query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
            issuers: vec![],
            key_set: vec![],
            commitment_attestations: vec![],
            attributions: vec![vec![0]],
            pattern_scans: vec![],
            join_obligations: vec![],
            entailment_regime: EntailmentRegime::Simple,
            derivation_steps: vec![],
            // Binding declares 0x2a...
            binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
            // audit #12: non-revoked, fresh, so the prefilter (incl. the
            // revocation gate) passes and the nonce/binding check is reached.
            revocation: Some(fixture_revocation()),
            status_snapshots: vec![fixture_snapshot(false)],
            sub_proofs: vec![SubProof { inputs: scan.clone(), proof_hex: String::new() }],
            binding_edges: vec![],
            join_edges: vec![],
            hidden_revocation: None,
            hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
        };
        attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
        m
    };

    // ...but the verifier issues nonce 0x99 (!= 0x2a). The consistency check fires
    // before any bb call. CRUCIALLY: share ONE single-use store across both
    // presentations so we can observe whether the FIRST (mismatched) presentation
    // already burned the nonce.
    let seen = InMemorySeenNonces::new();
    let nonce = nonce_for("0x99");

    // First presentation: binding 0x2a != nonce 0x99 => NonceBindingMismatch. But
    // record_fresh ran FIRST, so the nonce 0x99 is now BURNED.
    match verify_manifest(
        &make(),
        &prover,
        &scratch("nonce_binding_mismatch_1"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce,
        &seen,
    ) {
        Err(CheckError::NonceBindingMismatch) => {}
        other => panic!("expected NonceBindingMismatch on first presentation, got {other:?}"),
    }

    // sq-3v2 policy assertion: the nonce was CONSUMED on the mismatch rejection.
    // A second presentation under the SAME nonce + SAME store is therefore a flat
    // NonceReplay — NOT NonceBindingMismatch again. This proves the burn-on-
    // mismatch policy: a binding-mismatch rejection is not a free retry of the
    // nonce.
    match verify_manifest(
        &make(),
        &prover,
        &scratch("nonce_binding_mismatch_2"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce,
        &seen,
    ) {
        Err(CheckError::NonceReplay) => {}
        other => panic!(
            "expected NonceReplay on re-presentation (nonce burned on the prior \
             binding-mismatch rejection), got {other:?}"
        ),
    }
}

// --- sq-cwq: HolderPop proof-of-possession (implemented + fail-closed) ---------
//
// sq-cwq. The HolderPop binding used to be a placeholder: verify_manifest
// extracted its `challenge` exactly like a bare Challenge and IGNORED the holder
// field — a HolderPop binding was SILENTLY ACCEPTED with no proof of possession.
// It is now a real challenge-bound Schnorr PoP, fail-closed: an empty holder
// registry, an untrusted holder, or a malformed/invalid PoP all REJECT. These
// tests pin both directions. The NEGATIVE cases fail at `bind_holder_pop` (after
// the cheap structural prefilter + nonce checks, BEFORE any bb call), so they need
// no toolchain; the POSITIVE end-to-end case is toolchain-gated.

/// Build a HolderPop-bound manifest over the credential graph whose structural
/// prefilter passes (valid attestations + revocation), so verify_manifest reaches
/// the holder-PoP gate. `pop`/`holder`/`cryptosuite` are caller-supplied so a test
/// can present a valid, forged, or malformed PoP. `proof_hex` is left empty: the
/// holder-PoP gate runs BEFORE the sub-proof loop, so the negative PoP cases fire
/// without bb.
fn holder_pop_manifest(holder_hex: &str, pop_hex: &str, cryptosuite: &str) -> ProofManifest {
    let salt = salt_from_bytes(&[9u8; 32]);
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::HolderPop {
            challenge: FieldHex("0x2a".into()),
            holder: holder_hex.to_string(),
            pop: pop_hex.to_string(),
            cryptosuite: cryptosuite.to_string(),
        },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut m, &test_issuer_sk(1), salt);
    m
}

/// A holder's valid PoP over challenge 0x2a (the nonce these tests issue).
fn holder_pop_over_2a(holder_sk: &SecretKey) -> String {
    let challenge_fr = FieldHex("0x2a".into()).to_field().unwrap();
    holder_sk.sign_holder_pop(&challenge_fr)
}

/// sq-cwq (fail-closed #1): a HolderPop binding presented against an EMPTY holder
/// registry is REJECTED (`HolderRegistryEmpty`) — the verifier has no trust anchor
/// to check the holder against and must NOT silently accept (the old placeholder
/// did). No toolchain needed.
#[test]
fn holder_pop_empty_registry_rejected() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let m = holder_pop_manifest(
        &holder_hex,
        &holder_pop_over_2a(&holder_sk),
        SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri(),
    );
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_pop_empty_reg"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(), // no authorised holders
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderRegistryEmpty) => {}
        other => panic!(
            "a HolderPop binding under an EMPTY holder registry must be \
             HolderRegistryEmpty (no silent accept), got {other:?}"
        ),
    }
}

/// sq-cwq (fail-closed #2): a HolderPop whose holder key is NOT in the relying
/// party's registry is REJECTED (`HolderNotTrusted`), even with a cryptographically
/// VALID PoP. No toolchain needed.
#[test]
fn holder_pop_untrusted_holder_rejected() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    // Registry trusts a DIFFERENT holder.
    let other = SecretKey::from_seed(888);
    let registry = HolderRegistry::from_hex_keys([public_key_to_hex(&other.public_key())]);
    let m = holder_pop_manifest(
        &holder_hex,
        &holder_pop_over_2a(&holder_sk), // valid PoP, but holder not trusted
        SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri(),
    );
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_pop_untrusted"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderNotTrusted { .. }) => {}
        other => panic!("an untrusted holder must be HolderNotTrusted, got {other:?}"),
    }
}

/// sq-cwq (fail-closed #3): a HolderPop with a FORGED/INVALID pop signature (here a
/// PoP over a DIFFERENT challenge — replay attempt) is REJECTED
/// (`HolderPopInvalid`) even though the holder IS trusted. The PoP is bound to the
/// VERIFIER'S nonce, so a PoP minted for another challenge cannot pass. No
/// toolchain needed.
#[test]
fn holder_pop_invalid_signature_rejected() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex.clone()]);
    // A PoP over a DIFFERENT challenge (0xdead) — does not match the issued nonce 0x2a.
    let wrong_challenge = FieldHex("0xdead".into()).to_field().unwrap();
    let stale_pop = holder_sk.sign_holder_pop(&wrong_challenge);
    let m = holder_pop_manifest(
        &holder_hex,
        &stale_pop,
        SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri(),
    );
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_pop_invalid"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderPopInvalid { .. }) => {}
        other => panic!(
            "a PoP over a different challenge (replay) must be HolderPopInvalid, got {other:?}"
        ),
    }
}

/// sq-cwq (fail-closed #4): a HolderPop with an unknown `cryptosuite` (or
/// unparseable pop) is REJECTED (`HolderPopMalformed`) before any signature check.
/// No toolchain needed.
#[test]
fn holder_pop_unknown_cryptosuite_rejected() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex.clone()]);
    let m = holder_pop_manifest(
        &holder_hex,
        &holder_pop_over_2a(&holder_sk),
        "https://example.org/ns#unsupported-suite", // unknown cryptosuite
    );
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_pop_badsuite"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderPopMalformed) => {}
        other => panic!("an unknown cryptosuite must be HolderPopMalformed, got {other:?}"),
    }
}

// --- sq-z8s7 (HolderPoP T3 / B1): issuer-attested clear-key holder binding ----
//
// sq-z8s7 (T3 / B1). The sq-cwq HolderPop above binds the presenter to
// the verifier's NONCE but NOT to the CREDENTIAL the issuer issued, so trusted
// holder A could present trusted holder B's credential (the trusted-holder gap,
// `research/zk-holder-pop-design.md` §0). B1 closes it at the clear-key tier:
// `bind_holder_binding` cross-checks the PRESENTED holder key against the
// issuer-attested `holder_pk_digest` the issuer folded into THIS credential's
// `commitment_message_with_holder` (ZKSIG_C4) signature, verified under the
// external trusted K, and fail-closes on mismatch / required-but-absent binding /
// identity key. These tests fire at `bind_holder_pop` (BEFORE the bb sub-proof
// loop), so the negative cases need no toolchain; the POSITIVE-binding cases pass
// the holder gate and then stop at `MissingProof` (empty `proof_hex`), which proves
// the holder binding was ACCEPTED (the full forge-and-verify suite is T4/sq-ncz0).

/// A SALT-, STATUS- AND HOLDER-bound attestation (T3/sq-z8s7 B1): the issuer signs
/// `commitment_message_with_holder(C(G), salt, status_ref, holder_pk_digest)` (the
/// ZKSIG_C4 variant), binding the holder key `hpk` into THIS credential. The
/// `status_ref` folds the fixture `(H(list), index, version)` exactly as the
/// status-bound attestation does, so the verifier recomputes the same message from
/// the disclosed `manifest.revocation`. `disclose_key` selects the clear-key tier
/// (B1, `Some(holder_public_key)`); a hidden-tier binding would pass `false`.
fn attest_with_holder(
    commitment: Fr,
    salt: Fr,
    hpk: &sparq_zk::sig::PublicKey,
    disclose_key: bool,
    sk: &SecretKey,
) -> CommitmentAttestation {
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    let status_ref =
        sparq_zk::sig::status_ref_digest(&list_id, FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION);
    let holder_digest = holder_key_digest(hpk).expect("non-identity holder key digests");
    CommitmentAttestation {
        commitment: FieldHex::from_field(&commitment),
        issuer_public_key: public_key_to_hex(&sk.public_key()),
        signature: sk.sign_commitment_with_holder_and_scheme(
            &commitment,
            &salt,
            &status_ref,
            &holder_digest,
            &string_canonical_scheme(),
        ),
        cryptosuite: SignatureScheme::Poseidon2SchnorrV1
            .cryptosuite_iri()
            .to_string(),
        salt: Some(FieldHex::from_field(&salt)),
        status: Some(AttestedStatusRef {
            ref_commitment: None,
            index: Some(FIXTURE_STATUS_INDEX),
            version: Some(FIXTURE_STATUS_VERSION),
            index_commitment: None,
        }),
        holder: Some(
            AttestedHolderBinding::from_holder_key(hpk, disclose_key)
                .expect("non-identity holder key binds"),
        ),
    }
}

/// Attach a HOLDER-bound issuer attestation for every scan commitment in `m` under
/// the fixed test issuer key + the per-graph `salt`, binding `hpk` as the
/// issuer-attested holder, and disclose the issuer key in K. The analogue of
/// `attest_all` but for the holder-bound (ZKSIG_C4) message variant, so the
/// manifest reaches the T3/B1 cross-check with a credential the issuer bound to
/// `hpk`.
fn attest_all_holder(
    m: &mut ProofManifest,
    sk: &SecretKey,
    salt: Fr,
    hpk: &sparq_zk::sig::PublicKey,
    disclose_key: bool,
) {
    let pk_hex = public_key_to_hex(&sk.public_key());
    let mut seen = std::collections::BTreeSet::new();
    for c in scan_commitments(m) {
        let key = sparq_zk::field::field_to_hex(&c);
        if seen.insert(key) {
            m.commitment_attestations
                .push(attest_with_holder(c, salt, hpk, disclose_key, sk));
        }
    }
    if !m.key_set.contains(&pk_hex) {
        m.key_set.push(pk_hex);
    }
}

/// Build a HolderPop-bound manifest whose credential is ISSUER-ATTESTED-HOLDER-bound
/// to `attested_holder` (the issuer folds `holder_key_digest(attested_holder)` into
/// the signature), while the PRESENTED holder key + PoP are `presented_holder`'s.
/// When `presented_holder == attested_holder` the B1 cross-check passes; when they
/// differ it is the A-presents-B forge. `disclose_key` controls whether the
/// attestation carries the clear `hpk` (clear-key tier). `proof_hex` is empty so
/// the holder gate fires before any bb call.
fn holder_bound_manifest(
    presented_holder: &SecretKey,
    attested_holder: &sparq_zk::sig::PublicKey,
    disclose_key: bool,
) -> ProofManifest {
    let salt = salt_from_bytes(&[9u8; 32]);
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let presented_hex = public_key_to_hex(&presented_holder.public_key());
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::HolderPop {
            challenge: FieldHex("0x2a".into()),
            holder: presented_hex,
            pop: holder_pop_over_2a(presented_holder),
            cryptosuite: SignatureScheme::Poseidon2SchnorrV1
                .cryptosuite_iri()
                .to_string(),
        },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof {
            inputs: scan,
            proof_hex: String::new(),
        }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all_holder(
        &mut m,
        &test_issuer_sk(1),
        salt,
        attested_holder,
        disclose_key,
    );
    m
}

/// sq-z8s7 (B1 POSITIVE): a correctly-bound presentation — the PRESENTED holder
/// key digest == the issuer-attested digest (and the disclosed clear key matches) —
/// PASSES the holder-binding gate. With an empty `proof_hex` the verifier then
/// stops at `MissingProof` (the bb sub-proof loop), which is downstream of and
/// distinct from any holder-binding rejection: the credential↔holder binding was
/// ACCEPTED. No toolchain needed.
#[test]
fn holder_binding_correctly_bound_passes_binding_gate() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex]);
    // Issuer bound THIS holder; the presenter IS that holder.
    let m = holder_bound_manifest(&holder_sk, &holder_sk.public_key(), true);
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_ok"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::require_binding(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        // Passed the holder-binding gate; stops at the (absent) bb proof.
        Err(CheckError::MissingProof { proof: 0 }) => {}
        Ok(()) => panic!("unexpected Ok without a bb proof"),
        other => panic!(
            "a correctly-bound holder presentation must PASS the binding gate \
             (reaching MissingProof), got {other:?}"
        ),
    }
}

/// sq-z8s7 (B1 — THE CORE TRUSTED-HOLDER-GAP CLOSURE): "A presents B's credential".
/// The credential is issuer-attested-holder-bound to holder B, but the presentation
/// is by trusted holder A (A's key, A's valid PoP). A is a member of the registry
/// and A's PoP over the nonce verifies — exactly the gap sq-cwq left open — yet the
/// presentation is REJECTED because A's `holder_key_digest` != B's issuer-attested
/// digest (`HolderKeyMismatch`). This is the load-bearing test. No toolchain needed.
#[test]
fn holder_binding_a_presents_b_rejected() {
    let prover = CircuitProver::from_crate_root();
    let holder_a = SecretKey::from_seed(777); // the presenter (trusted)
    let holder_b = SecretKey::from_seed(888); // the credential's true subject
    let a_hex = public_key_to_hex(&holder_a.public_key());
    // BOTH A and B are authorised holders (registry membership is NOT the gap).
    let registry =
        HolderRegistry::from_hex_keys([a_hex, public_key_to_hex(&holder_b.public_key())]);
    // Issuer bound B, but A presents (A's key + A's valid PoP over the nonce).
    let m = holder_bound_manifest(&holder_a, &holder_b.public_key(), true);
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_a_presents_b"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        // Even the back-compatible policy MUST reject: when a binding is PRESENT
        // the cross-check always runs (the policy only governs the bearer-absent
        // case).
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderKeyMismatch) => {}
        other => panic!(
            "trusted holder A presenting trusted holder B's credential MUST be \
             rejected HolderKeyMismatch (the trusted-holder gap), got {other:?}"
        ),
    }
}

/// The Baby-JubJub IDENTITY point in compressed hex (`public_key_to_hex` of the
/// curve identity). `public_key_from_hex` REJECTS it fail-closed (the identity has
/// no usable key / `holder_key_digest` errors with
/// [`sparq_zk::sig::HolderKeyError::IdentityKey`]; verified in sparq-zk's own
/// `identity_holder_key_digest_rejected`), so a `HolderPop` presenting it cannot be
/// honoured. Hardcoded (the compressed encoding is a stable constant) to avoid
/// pulling the raw ark curve types into this crate's deps.
// sq-z8s7 (HolderPoP T3 / B1): identity-key compressed encoding.
const IDENTITY_HOLDER_HEX: &str =
    "0100000000000000000000000000000000000000000000000000000000000000";

/// sq-z8s7 (B1): the IDENTITY holder key is rejected fail-closed. The identity
/// point has no affine coordinates, so `holder_key_digest` errors — the guard
/// `bind_holder_binding` relies on so a degenerate key can never match an
/// issuer-attested digest (design §4.1: the identity-key guard rules out the
/// degenerate forgery). At the presentation boundary an identity holder key in the
/// `HolderPop` binding never parses to a usable key (`public_key_from_hex` => None),
/// so the Schnorr PoP cannot be checked under it and it is refused
/// (`HolderPopMalformed`) before the B1 cross-check is even reached. There is NO
/// path on which an identity holder key is honoured. No toolchain needed.
#[test]
fn holder_binding_identity_key_rejected() {
    // Sanity: the identity hex really is the rejected identity key — it does NOT
    // parse to a usable holder key, and a HolderRegistry REFUSES to store it (so it
    // can never be a trusted/authorised holder, fail-closed at construction).
    assert!(
        public_key_from_hex(IDENTITY_HOLDER_HEX).is_none(),
        "the identity key must NOT parse to a usable holder key (fail-closed)"
    );
    assert!(
        HolderRegistry::from_hex_keys([IDENTITY_HOLDER_HEX.to_string()]).is_empty(),
        "a HolderRegistry must drop the identity key (it can never be a real holder)"
    );

    let prover = CircuitProver::from_crate_root();
    // A real, trusted holder + a holder-bound credential, then swap the PRESENTED
    // key to the identity. The registry only trusts the real holder; the identity
    // cannot even be added to it (dropped above), so the identity presentation is
    // refused fail-closed.
    let holder_sk = SecretKey::from_seed(777);
    let registry = HolderRegistry::from_hex_keys([
        public_key_to_hex(&holder_sk.public_key()),
        IDENTITY_HOLDER_HEX.to_string(), // dropped — the identity is not storable
    ]);
    let mut m = holder_bound_manifest(&holder_sk, &holder_sk.public_key(), true);
    if let BindingMode::HolderPop { holder, .. } = &mut m.binding {
        *holder = IDENTITY_HOLDER_HEX.to_string();
    }
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_identity"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::require_binding(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        // Refused fail-closed. The identity is never a trusted holder (the registry
        // dropped it => HolderNotTrusted), never parses to a usable key for the PoP
        // (=> HolderPopMalformed), and could never match an issuer-attested digest
        // (=> HolderKeyMismatch in `bind_holder_binding`). ANY of these is a correct
        // fail-closed rejection; there is NO path on which the identity is honoured.
        Err(CheckError::HolderNotTrusted { .. })
        | Err(CheckError::HolderPopMalformed)
        | Err(CheckError::HolderKeyMismatch) => {}
        other => panic!("an identity holder key must be rejected fail-closed, got {other:?}"),
    }
}

/// sq-z8s7 (B1 bearer policy): a BEARER credential (no `AttestedHolderBinding` on
/// any attestation) presented under HolderPop is REJECTED when the relying party
/// mandates binding (`require_binding` => `HolderBindingMissing`), and ACCEPTED
/// past the holder gate under the back-compatible default (`allow_bearer`, reaching
/// `MissingProof`). The two directions of the design's "bearer must be rejectable"
/// policy. No toolchain needed.
#[test]
fn holder_binding_bearer_policy_required_vs_allowed() {
    let prover = CircuitProver::from_crate_root();
    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex.clone()]);
    // A BEARER HolderPop manifest: `holder_pop_manifest` uses `attest_all` (status-
    // bound, holder: None) — no issuer-attested holder binding.
    let m = holder_pop_manifest(
        &holder_hex,
        &holder_pop_over_2a(&holder_sk),
        SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri(),
    );

    // (a) require_binding: a bearer credential is rejected fail-closed.
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_bearer_required"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::require_binding(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderBindingMissing) => {}
        other => panic!(
            "a bearer credential under require_binding must be HolderBindingMissing, got {other:?}"
        ),
    }

    // (b) allow_bearer (default): the bearer credential passes the holder gate
    // (sq-cwq registry + nonce-PoP) and stops at the absent bb proof.
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_bearer_allowed"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::MissingProof { proof: 0 }) => {}
        Ok(()) => panic!("unexpected Ok without a bb proof"),
        other => panic!(
            "a bearer credential under allow_bearer must PASS the holder gate \
             (reaching MissingProof), got {other:?}"
        ),
    }
}

/// sq-z8s7 (B1 — THE LOAD-BEARING SCOPING TEST, Copilot review on #142): a holder
/// binding on an UNRELATED attestation (one covering NO scan-referenced commitment)
/// must NOT satisfy the holder-binding check for the credential actually presented.
///
/// The earlier `bind_holder_binding` treated the presentation as "bound" if ANY
/// `manifest.commitment_attestations` entry carried `holder: Some(_)`, regardless of
/// whether that attestation covered a scan-referenced commitment. So a holder
/// binding on a stray, unrelated attestation could pass the check while the
/// credential genuinely presented (the scan's covering attestation) was bearer — the
/// A-presents-B closure would silently lapse. THE FIX ties the binding to the
/// attestation that COVERS the scan-referenced commitment (the same
/// attestation→commitment mapping `bind_issuer_attestations` uses).
///
/// This fixture builds a manifest whose ONLY scan-referenced commitment has a BEARER
/// (status-only, `holder: None`) covering attestation, then ADDS an UNRELATED
/// holder-bound attestation over a DIFFERENT commitment value bound to the
/// presenter's own key. Under the buggy "any attestation" path the unrelated binding
/// (whose digest == the presenter) would PASS; under the scoped fix the scan's
/// covering attestation is bearer, so under `require_binding` the presentation is
/// REJECTED `HolderBindingMissing` (bearer-where-binding-required). The loose
/// "any attestation" path is closed. No toolchain needed.
#[test]
fn holder_binding_unrelated_attestation_does_not_satisfy_scoped_check() {
    let prover = CircuitProver::from_crate_root();
    let salt = salt_from_bytes(&[9u8; 32]);
    let holder_sk = SecretKey::from_seed(777); // the presenter (trusted)
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex.clone()]);
    let issuer = test_issuer_sk(1);

    // A BEARER HolderPop manifest: the scan's covering attestation is status-only
    // (`holder: None`) via `attest_all`, and the presented key + PoP are the
    // trusted holder's (so registry + nonce-PoP succeed; only the credential↔holder
    // binding is at issue).
    let mut m = holder_pop_manifest(
        &holder_hex,
        &holder_pop_over_2a(&holder_sk),
        SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri(),
    );

    // Sanity: the scan's covering attestation must really be BEARER (no holder
    // binding) — the precondition the scoping bug would otherwise let an unrelated
    // binding paper over.
    let scan_commitment = scan_commitments(&m)[0];
    let scan_hex = sparq_zk::field::field_to_hex(&scan_commitment);
    assert!(
        m.commitment_attestations
            .iter()
            .filter(|a| a.commitment.to_field() == Some(scan_commitment))
            .all(|a| a.holder.is_none()),
        "fixture precondition: the scan's covering attestation is bearer (holder: None)"
    );

    // ADD an UNRELATED holder-bound attestation over a DIFFERENT commitment value
    // (NOT any scan-referenced commitment), bound to the PRESENTER'S OWN key — the
    // exact shape that would falsely satisfy the buggy "any attestation has a
    // holder" shortcut. Its commitment is a distinct field element (scan + 1), so it
    // covers no scan sub-proof.
    let unrelated_commitment = scan_commitment + Fr::from(1u64);
    assert_ne!(
        sparq_zk::field::field_to_hex(&unrelated_commitment),
        scan_hex,
        "the unrelated attestation must cover a DIFFERENT commitment than the scan"
    );
    m.commitment_attestations.push(attest_with_holder(
        unrelated_commitment,
        salt,
        &holder_sk.public_key(),
        true,
        &issuer,
    ));

    // Under `require_binding`: the SCAN-REFERENCED commitment's covering attestation
    // is bearer, so the presentation is bearer-where-binding-required and REJECTED —
    // the unrelated holder binding does NOT rescue it (the scoping bug is closed).
    match verify_manifest(
        &m,
        &prover,
        &scratch("holder_binding_unrelated_scope"),
        &trusted_k(&issuer),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::require_binding(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HolderBindingMissing) => {}
        other => panic!(
            "a holder binding on an UNRELATED attestation must NOT satisfy the scoped \
             check for a bearer scan-referenced credential under require_binding \
             (expected HolderBindingMissing — the scoping bug is closed), got {other:?}"
        ),
    }
}

/// sq-cwq (POSITIVE, end-to-end): a HolderPop with a trusted holder + a VALID PoP
/// over the verifier nonce, atop a real scan+filter proof, verifies end-to-end.
/// Toolchain-gated (full bb prove of the sub-proof). This is the "implemented"
/// half of the brief: a holder PoP that actually participates in a verified
/// composed proof.
#[test]
#[ignore = "slow: full bb prove of a scan member under a HolderPop binding (sq-cwq)"]
fn holder_pop_valid_verifies_end_to_end() {
    let Some(live) = support::gate("holder_pop_valid_verifies_end_to_end", &["nargo", "bb"]) else {
        return;
    };
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("holder_pop_scan");
    let art = prover.prove_in(&id, &toml, &out, "holder_pop_scan").unwrap();

    let holder_sk = SecretKey::from_seed(777);
    let holder_hex = public_key_to_hex(&holder_sk.public_key());
    let registry = HolderRegistry::from_hex_keys([holder_hex.clone()]);

    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::HolderPop {
            challenge: challenge.clone(),
            holder: holder_hex,
            pop: holder_pop_over_2a(&holder_sk),
            cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().to_string(),
        },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut manifest, &test_issuer_sk(1), salt);
    verify_manifest(
        &manifest,
        &prover,
        &scratch("holder_pop_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &registry,
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("a valid HolderPop manifest must verify end-to-end");
    support::complete(live);
}

/// sq-dua (audit hardening): a MALFORMED `proof_hex` blob is prover-controlled and
/// reaches the verifier BEFORE any bb call. Under the release `panic = "abort"`
/// profile a panic here aborts the whole verifier (a DoS), so the decode MUST route
/// through `CheckError::MalformedProof` and NEVER panic / slice-overflow.
///
/// This drives the PUBLIC `verify_manifest` entry point (not just the internal
/// hex_decode/take_lp helpers): the manifest passes the structural pre-filter,
/// single-use, and nonce/binding checks (binding challenge == nonce), so it reaches
/// the per-sub-proof decode loop — where each malformed input below must come back
/// as a clean `Err(MalformedProof { proof: 0 })`. No nargo/bb needed: a malformed
/// blob is rejected before any bb subprocess.
#[test]
fn malformed_proof_hex_rejected_not_panicked() {
    let prover = CircuitProver::from_crate_root();
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");

    // Build a manifest that PASSES the pre-filter + nonce/binding checks, so the
    // only thing left to reject is the malformed proof_hex. Binding challenge ==
    // the verifier nonce (0x2a) so we don't trip NonceBindingMismatch first.
    let make = |proof_hex: &str| {
        let mut m = ProofManifest {
            fully_hidden_revocation: None,
            r#type: "urn:sparq:zk:ProofManifest".into(),
            query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
            issuers: vec![],
            key_set: vec![],
            commitment_attestations: vec![],
            attributions: vec![vec![0]],
            pattern_scans: vec![],
            join_obligations: vec![],
            entailment_regime: EntailmentRegime::Simple,
            derivation_steps: vec![],
            binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
            revocation: Some(fixture_revocation()),
            status_snapshots: vec![fixture_snapshot(false)],
            sub_proofs: vec![SubProof { inputs: scan.clone(), proof_hex: proof_hex.into() }],
            binding_edges: vec![],
            join_edges: vec![],
            hidden_revocation: None,
            hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
        };
        attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
        m
    };

    // Each of these is a distinct malformation class of attacker-controlled bytes.
    let malformed = [
        ("non-hex nibble", "zz"),
        ("odd-length hex", "abc"),
        ("truncated length prefix (<4 bytes)", "000000"),
        ("oversized length prefix overruns the buffer", "000000ff0102"),
        ("valid proof LP but truncated public-inputs prefix", "0000000109"),
    ];

    for (label, bad) in malformed {
        // Must NOT panic (this very call would abort under panic=abort) and must
        // return the REJECT channel for prover-controlled bytes.
        match verify_manifest(
            &make(bad),
            &prover,
            &scratch("malformed_proof_hex"),
            &trusted_k(&test_issuer_sk(1)),
            &fresh_policy(),
            &HolderRegistry::empty(),
            &HolderBindingPolicy::allow_bearer(),
            &EntailmentPolicy::simple_only(),
            &nonce_for("0x2a"),
            &InMemorySeenNonces::new(),
        ) {
            Err(CheckError::MalformedProof { proof: 0 }) => {}
            other => panic!(
                "malformed proof_hex ({label}) must yield MalformedProof, got {other:?}"
            ),
        }
    }
}

/// Audit #2: a prover-supplied NON-CANONICAL vk is never used — an attacker
/// circuit with the same public-input arity as filter_int_d1 but zero soundness
/// constraints lets the prover "prove" a false statement under its OWN vk. The
/// declared ProofInputs match the attacker's fabricated public inputs (so #1's
/// byte-compare passes), but verify_manifest recomputes the CANONICAL d1 vk,
/// under which the attacker proof does not verify => ProofRejected. Before #2
/// (trusting art.vk) this returned Ok(()).
#[test]
fn forge_reject_noncanonical_vk() {
    let gate = match support::gate("forge_reject_noncanonical_vk", &["nargo", "bb"]) {
        Some(g) => g,
        None => return,
    };
    let challenge = FieldHex("0x2a".into());
    // The attacker's fabricated statement: operand_enc = Enc(17), op=Ge,
    // bound=18, expected=true (i.e. "17 >= 18 is true" — a lie). We declare
    // exactly this so the reconstructed public inputs byte-match the attacker's.
    let operand_enc = encode_int_literal(17);
    let inputs = ProofInputs::FilterInt {
        id: CircuitId::FilterInt { d: 1 },
        operand_enc: operand_enc.clone(),
        op: FilterOp::Ge,
        bound: 18,
        expected: true,
    };
    let art = attacker_filter_d1_artifacts(&gate, &challenge, &operand_enc, 3 /*Ge*/, 18, true);
    let prover = CircuitProver::from_crate_root();
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "forge_vk_scan");
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    match verify_manifest(
        &m,
        &prover,
        &scratch("forge_vk_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::ProofRejected { proof: 1 }) => {}
        other => panic!("expected ProofRejected (canonical vk defeats attacker vk), got {other:?}"),
    }
    support::complete(gate);
}

/// Audit #2 corollary: the prover-supplied `art.vk` is genuinely IGNORED — an
/// honest proof+statement verifies even when `art.vk` is replaced with garbage,
/// because verify_manifest recomputes the canonical vk. (Proves the canonical
/// vk, not art.vk, is the one bb uses.)
#[test]
fn forge_artvk_is_ignored() {
    let Some(live) = support::gate("forge_artvk_is_ignored", &["nargo", "bb"]) else {
        return;
    };
    let challenge = FieldHex("0x2a".into());
    let prover = CircuitProver::from_crate_root();
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "forge_ignorevk_scan");
    let (inputs, mut art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &challenge, &prover, "forge_ignorevk");
    // Corrupt the bundled vk — the verifier must not use it.
    for b in art.vk.iter_mut() {
        *b ^= 0xff;
    }
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    verify_manifest(
        &m,
        &prover,
        &scratch("forge_ignorevk_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("honest proof verifies despite a garbage bundled vk (canonical vk is used)");
    support::complete(live);
}

/// Compile + prove a trivial ATTACKER circuit that has the same 5 public inputs
/// as filter_int_d1 (challenge, operand_enc, op, bound, expected) but NO
/// soundness constraints, over the fabricated public values. Returns the
/// (attacker proof, its public_inputs, its attacker vk).
fn attacker_filter_d1_artifacts(
    gate: &support::LiveToolchain,
    challenge: &FieldHex,
    operand_enc: &FieldHex,
    op: u32,
    bound: u64,
    expected: bool,
) -> ProofArtifacts {
    let dir = scratch("attacker_circuit");
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        dir.join("Nargo.toml"),
        "[package]\nname = \"attacker_filter\"\ntype = \"bin\"\nauthors = [\"\"]\ncompiler_version = \">=1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(
        src.join("main.nr"),
        // Same arity as filter_int_d1's main; zero constraints.
        "fn main(challenge: pub Field, operand_enc: pub Field, op: pub u32, bound: pub u64, expected: pub bool) {\n    let _ = (challenge, operand_enc, op, bound, expected);\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Prover.toml"),
        format!(
            "challenge = \"{}\"\noperand_enc = \"{}\"\nop = \"{op}\"\nbound = \"{bound}\"\nexpected = {expected}\n",
            challenge.0, operand_enc.0
        ),
    )
    .unwrap();
    let nargo = |args: &[&str]| {
        let out = support::live_tool(gate, "nargo")
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("nargo runs");
        assert!(out.status.success(), "nargo {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    nargo(&["compile"]);
    nargo(&["execute", "attacker_w"]);
    let acir = dir.join("target/attacker_filter.json");
    let wit = dir.join("target/attacker_w.gz");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let bb = support::live_tool(gate, "bb")
        .args(["prove", "-b"])
        .arg(&acir)
        .arg("-w")
        .arg(&wit)
        .arg("-o")
        .arg(&out)
        .args(["--write_vk", "-t", "noir-recursive"])
        .output()
        .expect("bb runs");
    assert!(bb.status.success(), "bb prove: {}", String::from_utf8_lossy(&bb.stderr));
    ProofArtifacts {
        proof: std::fs::read(out.join("proof")).unwrap(),
        public_inputs: std::fs::read(out.join("public_inputs")).unwrap(),
        vk: std::fs::read(out.join("vk")).unwrap(),
    }
}

// --- query-correctness FILTER-binding NEGATIVE tests (audit #5/#6/#7/#10) -----
//
// These exercise the VERIFIER-SIDE query-correctness binding added in
// this phase. The bb public-input vector already cryptographically binds the
// scan pattern constants and the FILTER op/bound/expected/operand_enc (audit #1,
// landed on main); this stage checks those bound values MATCH the query the
// relying party reads. They are STRUCTURAL (`prefilter_manifest_structure`, no bb)
// because every value the gate inspects is in the declared ProofInputs — so they
// run in default CI without the toolchain, and they cannot be masked by a later
// crypto failure (the structural gate runs first). The happy-path composed
// manifest (a query WITH a FILTER + a correct edge) verifies — see
// `filter_binding_happy_path_structure`.

/// A credential graph with both an age and a salary numeric literal, for the
/// operand-slot / constant-swap forges.
fn pensioner_graph() -> Vec<Triple> {
    let p = NamedOrBlankNode::NamedNode(iri("http://ex/p"));
    // Salary fits the d=4 filter_int member (FILTER_INT_D_VALUES = [1,2,3,4]).
    vec![
        Triple::new(p.clone(), iri("http://ex/hasSalary"), int_lit(7000)),
        Triple::new(p, iri("http://ex/hasAge"), int_lit(40)),
    ]
}

/// Build a scan `ProofInputs` (no proving) for a single-constant-predicate
/// pattern `{ ?s <pred> ?o }` over `graph`.
fn scan_inputs_for(graph: &[Triple], pred: &str) -> ProofInputs {
    let salt = salt_from_bytes(&[9u8; 32]);
    let commit = commit_triples(graph, salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri(pred))),
        o: Slot::Var,
    };
    build_scan(&[commit], &pattern).expect("scan builds").inputs
}

/// A filter `ProofInputs` over an xsd:integer `value` (no proving).
fn filter_inputs(value: u64, op: FilterOp, bound: u64, expected: bool) -> ProofInputs {
    let operand_enc = encode_int_literal(value);
    build_filter_int(operand_enc, value, op, bound, expected)
        .expect("filter builds")
        .0
}

/// sq-j506: honestly attest every scan commitment of a FILTER-forge fixture and
/// return the key set that trusts the issuer.
///
/// Stage 2d — the issuer-attestation and method-authentication gate — now runs
/// AHEAD of the stage-1 query-binding gates, because the authenticated method is
/// what selects the encoder those gates compare pattern constants under. An
/// unattested fixture is therefore refused at stage 2d and never reaches the gate
/// under test, so these fixtures attest their scan commitment honestly: the forge
/// under test is the only thing wrong with each of them. Every `scan_inputs_for`
/// scan is committed under the same fixture salt.
fn attested_forge_key_set(m: &mut ProofManifest) -> KeySet {
    let sk = test_issuer_sk(1);
    // audit #12: a scan-covering attestation is status-bound, so the fixture
    // carries the same non-revoked fresh status the happy-path fixture carries.
    m.revocation = Some(fixture_revocation());
    m.status_snapshots = vec![fixture_snapshot(false)];
    attest_all(m, &sk, salt_from_bytes(&[9u8; 32]));
    trusted_k(&sk)
}

/// Audit #5 (comparison-substitution): a `filter_int` over (op=Ge, bound=17,
/// expected=true) — a genuinely-true `17 >= 17` instance — must NOT satisfy a
/// query `FILTER(?o >= 18)`. The bound (17) differs from the query constant
/// (18), so no edge matches => UnboundFilter. This is the headline age-17-vs-`>=18`
/// forge.
#[test]
fn filter_reject_comparison_substitution_17_vs_18() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let scan_operand = match &scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    // The honest filter proves 17 >= 17 (bound=17), but the query asks >= 18.
    let mut filt = filter_inputs(17, FilterOp::Ge, 17, true);
    // Point the operand at the scanned slot so stage-2 binding-edge equality holds.
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = scan_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "o" => {}
        other => panic!("expected UnboundFilter(o), got {other:?}"),
    }
}

/// Audit #10 (FILTER-add): a scan-ONLY manifest presented under a query that
/// carries a FILTER must be REJECTED — the disclosed (unfiltered) rows would be
/// read as satisfying the FILTER. No filter sub-proof => UnboundFilter.
#[test]
fn filter_reject_filter_add_on_scan_only() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "o" => {}
        other => panic!("expected UnboundFilter(o), got {other:?}"),
    }
}

/// Audit #10 (constant-swap): an age scan (pattern_const_enc = Enc(<hasAge>))
/// presented under a query whose pattern uses <hasSalary> must be REJECTED — the
/// query pattern's constant has no scan binding it => UnboundPattern.
#[test]
fn filter_reject_constant_swap_age_as_salary() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/salary> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundPattern { pattern: 0 }) => {}
        other => panic!("expected UnboundPattern(0), got {other:?}"),
    }
}

/// Audit #6 (operand-slot substitution): for `FILTER(?age >= 65)` over a
/// two-pattern query { ?p <hasSalary> ?sal . ?p <hasAge> ?age }, the prover
/// points the binding edge at the SALARY scan's object slot (a value that
/// satisfies >= 65) instead of the AGE scan's object slot. The edge's
/// (from_proof, from_slot) does not correspond to ?age's scanned column =>
/// UnboundFilter. (The salary scan answers pattern 0; ?age binds only in
/// pattern 1.)
#[test]
fn filter_reject_operand_slot_substitution() {
    let g = pensioner_graph();
    let salary_scan = scan_inputs_for(&g, "http://ex/hasSalary"); // pattern 0
    let age_scan = scan_inputs_for(&g, "http://ex/hasAge"); // pattern 1
    // Operand points at the SALARY object (7000 >= 65 is true).
    let salary_operand = match &salary_scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    let mut filt = filter_inputs(7000, FilterOp::Ge, 65, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = salary_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?p WHERE { ?p <http://ex/hasSalary> ?sal . ?p <http://ex/hasAge> ?age FILTER(?age >= \"65\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0], vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![
            SubProof { inputs: salary_scan, proof_hex: String::new() }, // proof 0
            SubProof { inputs: age_scan, proof_hex: String::new() },    // proof 1
            SubProof { inputs: filt, proof_hex: String::new() },        // proof 2
        ],
        // Edge points at proof 0 (salary scan) slot 2 — the WRONG column for ?age.
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 2 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "age" => {}
        other => panic!("expected UnboundFilter(age), got {other:?}"),
    }
}

/// Audit #5/#6 (verdict gating): a FILTER row whose honest verdict is FALSE
/// (expected=false) may not be presented as passing. The filter declares
/// expected=false; stage 2c requires expected==true => UnboundFilter.
#[test]
fn filter_reject_false_verdict_row() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let scan_operand = match &scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    // age=25, query FILTER(?o >= 18): the honest verdict is TRUE, but the prover
    // declares expected=false (e.g. to mis-gate). A false-verdict row must not
    // satisfy the FILTER's row-inclusion obligation.
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, false);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = scan_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "o" => {}
        other => panic!("expected UnboundFilter(o), got {other:?}"),
    }
}

/// A typed literal comparison without a matching lane proof stays unbound.
#[test]
fn filter_reject_unbindable_filter_fragment() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age");
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\") }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "o" => {}
        other => panic!("expected UnboundFilter(o), got {other:?}"),
    }
}

/// Happy path (structural): a query WITH a correct FILTER, a matching scan, a
/// matching filter (op/bound/verdict), and a correct binding edge (operand slot =
/// the FILTER variable's scanned slot) — all the query-correctness gates pass.
#[test]
fn filter_binding_happy_path_structure() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age"); // age=25
    let scan_operand = match &scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    // 25 >= 18 is true.
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = scan_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // audit #12: non-revoked, fresh, issuer-bound.
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // audit #3/#9/#12: attest the scan (salt- AND status-bound).
    // `scan_inputs_for` commits under salt byte 9, so the attestation salt must
    // match.
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("correct composed FILTER manifest verifies structurally");
}

/// Two-subject graph: one age passes the FILTER, one fails. Used to exercise
/// per-row verdict gating (a multi-row disclosed result).
fn two_age_graph() -> Vec<Triple> {
    vec![
        Triple::new(
            NamedOrBlankNode::NamedNode(iri("http://ex/alice")),
            iri("http://ex/age"),
            int_lit(25), // passes >= 18
        ),
        Triple::new(
            NamedOrBlankNode::NamedNode(iri("http://ex/bob")),
            iri("http://ex/age"),
            int_lit(15), // FAILS >= 18 — must not be disclosed as passing
        ),
    ]
}

/// Audit #5/#6 (per-row verdict gating): a scan disclosing TWO age rows (25 and
/// 15) under FILTER(?o >= 18), where the prover supplies a true-verdict filter
/// proof ONLY for the passing row (25). The failing row (15) is still disclosed
/// but has no true-verdict edge => UnboundFilter. Without per-row gating a prover
/// could disclose the failing row as if it passed.
#[test]
fn filter_reject_unproven_failing_row() {
    let scan = scan_inputs_for(&two_age_graph(), "http://ex/age");
    let (rows, row_count) = match &scan {
        ProofInputs::Scan { rows, row_count, .. } => (rows.clone(), *row_count),
        _ => unreachable!(),
    };
    assert_eq!(row_count, 2, "two disclosed age rows");
    // A true-verdict filter for the FIRST disclosed row only (whichever it is).
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = rows[0][2].clone();
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        // Edge only for row 0 — row 1 has no true-verdict filter proof.
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    let k = attested_forge_key_set(&mut m);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "o" => {}
        other => panic!("expected UnboundFilter(o) for the unproven failing row, got {other:?}"),
    }
}

/// Per-row gating positive: BOTH disclosed rows carry a true-verdict filter
/// proof over their own operand slot => the composed FILTER manifest verifies.
#[test]
fn filter_two_rows_both_gated_verifies() {
    let scan = scan_inputs_for(&two_age_graph(), "http://ex/age");
    let rows = match &scan {
        ProofInputs::Scan { rows, row_count, .. } => {
            assert_eq!(*row_count, 2);
            rows.clone()
        }
        _ => unreachable!(),
    };
    // Each disclosed row's age (25 and 15) is >= 15, so use bound=15 so BOTH
    // verdicts are honestly true; one filter proof per row, one edge per row.
    let mut filt0 = filter_inputs(25, FilterOp::Ge, 15, true);
    let mut filt1 = filter_inputs(15, FilterOp::Ge, 15, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt0 {
        *operand_enc = rows[0][2].clone();
    }
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt1 {
        *operand_enc = rows[1][2].clone();
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o FILTER(?o >= \"15\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // audit #12: non-revoked, fresh, issuer-bound.
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },  // proof 0
            SubProof { inputs: filt0, proof_hex: String::new() }, // proof 1
            SubProof { inputs: filt1, proof_hex: String::new() }, // proof 2
        ],
        binding_edges: vec![
            BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 },
            BindingEdge { filter: None, from_proof: 0, from_row: 1, from_slot: 2, to_proof: 2 },
        ],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // audit #3/#9: attest the scan (salt-bound). `scan_inputs_for`
    // commits under salt byte 9.
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("both rows gated true => verifies");
}

/// L-1 / `sq-q9r5e` (`research/zk-audit-gpt56-2026-07.md`): a filtered variable
/// may occupy MORE THAN ONE slot within the SAME scan. Two query patterns with
/// the same constant layout (`(?, <age>, ?)`) are BOTH answered by one scan
/// sub-proof (pattern→scan is resolved by constant MEMBERSHIP, not an explicit
/// mapping — see `bind_attributions`), and here they place `?v` at slot 2
/// (pattern 0, object) and slot 0 (pattern 1, subject).
///
/// The prover gates only slot 2, with an HONEST `25 >= 18` filter proof. Slot 0
/// — the column `?v` binds to under pattern 1, disclosed in the same row — is
/// left ungated, so the relying party reads a solution binding `?v` to a term
/// the FILTER was never proven over. Every slot the variable occupies within a
/// matching scan must be gated => REJECT (`UnboundFilter`).
///
/// RED before the sq-q9r5e fix: `bind_query_correctness` used `find_map` over
/// the variable's `(pattern, slot)` positions, so only the FIRST matching
/// pattern's slot (2) was gated and this manifest verified structurally.
#[test]
fn filter_reject_ungated_second_slot_within_scan() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age"); // age=25
    let scan_operand = match &scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    // An honest, bb-valid `25 >= 18` filter proof over the OBJECT slot only.
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = scan_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?v ?o WHERE { ?s <http://ex/age> ?v . ?v <http://ex/age> ?o FILTER(?v >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0], vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() }, // proof 0
            SubProof { inputs: filt, proof_hex: String::new() }, // proof 1
        ],
        // Slot 2 gated; slot 0 (where ?v binds under pattern 1) NOT gated.
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "v" => {}
        other => panic!(
            "L-1/sq-q9r5e: a filtered variable's SECOND slot within the same scan \
             must be gated too; expected UnboundFilter(v), got {other:?}"
        ),
    }
}

/// `sq-q9r5e` positive control: when the two patterns one scan answers place the
/// filtered variable at the SAME slot, the every-slot rule must collapse to the
/// single slot and NOT demand a second, non-existent gating edge. `?v` is at slot
/// 2 in both `(?a <age> ?v)` and `(?b <age> ?v)`, so one true-verdict edge per
/// disclosed row is the whole obligation => verifies.
#[test]
fn filter_same_slot_in_two_patterns_needs_one_edge() {
    let scan = scan_inputs_for(&credential_graph(), "http://ex/age"); // age=25
    let scan_operand = match &scan {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = scan_operand;
    }
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?a ?b ?v WHERE { ?a <http://ex/age> ?v . ?b <http://ex/age> ?v FILTER(?v >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0], vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("same-slot-in-both-patterns needs only the one gating edge");
}

// --- WITHIN-pattern repeated variable (`{ ?v <p> ?v }`) -------------------
//
// #5240 (follow-up raised while fixing audit L-1 / sq-q9r5e). The
// cross-pattern analogues of "a variable used twice must bind ONE term" are
// covered — `recheck`/`join_obligations` for the disclosed path and `bind_joins`
// for the hidden path — but both iterate pattern PAIRS (`i < j`) over per-pattern
// variable SETS, so a variable repeated at two slots of the SAME pattern is
// invisible to them. `scan_matches_pattern` only compares per-slot const-ness and
// the constant encodings, and the scan circuit binds only the CONSTANT slots to
// `pattern_const_enc`, so nothing made a disclosed row satisfy `row[i] == row[j]`.
//
// The witness below was empirically confirmed reachable against
// `prefilter_manifest_structure` (the same method used for L-1) before the gate
// landed: the `(alice, knows, bob)` manifest was ACCEPTED under the query
// `{ ?v <knows> ?v }`. NOT externally audited (sq-qhy4).

/// A one-triple credential `<subject> <http://ex/knows> <object>` for the
/// within-pattern slot-equality witnesses.
fn knows_graph(subject: &str, object: &str) -> Vec<Triple> {
    vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri(subject)),
        iri("http://ex/knows"),
        Term::NamedNode(iri(object)),
    )]
}

/// The self-loop query: `?v` occupies BOTH the subject and the object slot of the
/// single BGP pattern, so any disclosed row answering it must have
/// `row[0] == row[2]`.
const SELF_LOOP_QUERY: &str = "SELECT ?v WHERE { ?v <http://ex/knows> ?v }";

/// Build the flat self-loop manifest over a single `<knows>` scan (no FILTER, no
/// joins) so the only gate that can decide it is the within-pattern slot-equality
/// check.
fn self_loop_manifest(graph: &[Triple]) -> ProofManifest {
    let scan = scan_inputs_for(graph, "http://ex/knows");
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: SELF_LOOP_QUERY.into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };
    attest_all(&mut m, &test_issuer_sk(1), salt_from_bytes(&[9u8; 32]));
    m
}

/// #5240 FORGE: a scan row `(alice, knows, bob)` with `alice != bob` presented as
/// answering `{ ?v <http://ex/knows> ?v }`. The relying party would read a
/// solution binding `?v` to two DIFFERENT terms at once — a row that does not
/// satisfy the pattern it is disclosed under => REJECT.
///
/// RED before the #5240 gate: `prefilter_manifest_structure` returned `Ok` (the
/// empirical witness that made this a real gap rather than a deliberate omission).
#[test]
fn repeated_pattern_var_rejects_a_row_whose_slots_disagree() {
    let m = self_loop_manifest(&knows_graph("http://ex/alice", "http://ex/bob"));
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::RepeatedSlotMismatch {
            pattern: 0,
            proof: 0,
            row: 0,
            ref variable,
            slots: (0, 2),
        }) if variable == "v" => {}
        other => panic!(
            "#5240: a disclosed row whose two ?v slots differ must not answer \
             {{ ?v <knows> ?v }}; expected RepeatedSlotMismatch, got {other:?}"
        ),
    }
}

/// #5240 positive control: the SAME shape with a genuine self-loop row
/// `(alice, knows, alice)` must still VERIFY — the new gate must not reject an
/// honest repeated-variable manifest.
#[test]
fn repeated_pattern_var_accepts_a_genuine_self_loop_row() {
    let m = self_loop_manifest(&knows_graph("http://ex/alice", "http://ex/alice"));
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("a genuine self-loop row satisfies { ?v <knows> ?v }");
}

/// #5240 scope control: a pattern with NO repeated variable is untouched by the
/// new gate — `(alice, knows, bob)` legitimately answers `{ ?s <knows> ?o }`.
#[test]
fn distinct_pattern_vars_are_unaffected_by_the_repeated_slot_gate() {
    let mut m = self_loop_manifest(&knows_graph("http://ex/alice", "http://ex/bob"));
    m.query = "SELECT ?s ?o WHERE { ?s <http://ex/knows> ?o }".into();
    prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy())
        .expect("distinct subject/object variables impose no slot equality");
}

fn field_spelling_scans(second_object: &str) -> ProofManifest {
    let graph_a = knows_graph("http://ex/alice", "http://ex/alice");
    let graph_b = knows_graph("http://ex/alice", second_object);
    let mut m = self_loop_manifest(&graph_a);
    m.query = "SELECT ?v ?p WHERE { ?v ?p ?v }".into();
    m.sub_proofs.clear();
    m.commitment_attestations.clear();
    for (graph, salt_byte) in [(&graph_a, 9u8), (&graph_b, 11u8)] {
        let salt = salt_from_bytes(&[salt_byte; 32]);
        let commitment = commit_triples(graph, salt).unwrap();
        m.commitment_attestations.push(attest_with_salt(commitment.commitment, salt, &test_issuer_sk(1)));
        let pattern = Pattern { s: Slot::Var, p: Slot::Var, o: Slot::Var };
        let scan = build_scan(&[commitment], &pattern).unwrap();
        m.sub_proofs.push(SubProof { inputs: scan.inputs, proof_hex: String::new() });
    }
    m
}

#[test]
fn pattern_constant_spellings_compare_by_value() {
    let honest = field_spelling_scans("http://ex/alice");
    let run = |m: &ProofManifest| prefilter_manifest_structure(m, &trusted_k(&test_issuer_sk(1)), &fresh_policy());
    run(&honest).expect("both scans satisfy the repeated variable");
    let mut different = field_spelling_scans("http://ex/bob");
    let check = |m: &ProofManifest| {
        assert!(matches!(run(m), Err(CheckError::RepeatedSlotMismatch {
            pattern: 0, proof: 1, row: 0, variable, slots: (0, 2),
        }) if variable == "v"));
    };
    check(&different);
    if let ProofInputs::Scan { pattern_const_enc, .. } = &mut different.sub_proofs[1].inputs {
        pattern_const_enc[0] = FieldHex("0x00".into());
    }
    check(&different);
}

#[test]
fn pattern_constant_spellings_keep_filter_obligations() {
    let mut m = same_layout_manifest();
    m.query = "SELECT ?x ?v WHERE { ?x <http://ex/age> ?v FILTER(?v >= 18) }".into();
    m.attributions = vec![vec![0]];
    m.join_obligations.clear();
    let (scan, commitment, salt) = age_scan("http://ex/alice", 35, 11);
    m.sub_proofs[1].inputs = scan;
    m.commitment_attestations[1] = attest_with_salt(commitment, salt, &test_issuer_sk(1));
    let filter = filter_over_slot(scan_row_slot(&m.sub_proofs[1].inputs, 0, 2));
    m.sub_proofs.push(SubProof { inputs: filter, proof_hex: String::new() });
    m.binding_edges.push(BindingEdge { filter: None, from_proof: 1, from_row: 0, from_slot: 2, to_proof: 3 });
    let run = |m: &ProofManifest| prefilter_manifest_structure(m, &trusted_k(&test_issuer_sk(1)), &fresh_policy());
    run(&m).expect("both scans carry the required true FILTER");
    m.sub_proofs.pop();
    m.binding_edges.pop();
    let check = |m: &ProofManifest| {
        assert!(matches!(run(m), Err(CheckError::UnboundFilter { variable }) if variable == "v"));
    };
    check(&m);
    if let ProofInputs::Scan { pattern_const_enc, .. } = &mut m.sub_proofs[1].inputs {
        pattern_const_enc[0] = FieldHex("0x00".into());
    }
    check(&m);
}

// --- explicit pattern→scan mapping (`manifest.pattern_scans`) -------------
//
// sq-q9r5e follow-up. The sq-q9r5e fix closed audit L-1 by demanding
// the FILTER be discharged at EVERY slot the filtered variable occupies across
// EVERY pattern a scan MATCHES BY CONSTANTS. That is an over-demand where two
// query patterns share a constant layout — but narrowing it to a prover-DECLARED
// pattern→scan mapping is UNSOUND, because SPARQL evaluates each pattern over
// every compatible committed row and the query text authorises no prover-chosen
// partition of the data. So `manifest.pattern_scans` is recorded and re-checked
// for well-formedness, and carries NO verification weight: every obligation
// still runs over constant membership.
//
// These tests pin BOTH halves: the declaration never buys an acceptance
// (`pattern_scans_do_not_narrow_the_filter_obligation` and friends), and a
// malformed declaration is an ADDITIONAL rejection.
//
// They are STRUCTURAL (no bb): the declaration is checked against the same
// bb-bound `pattern_is_const`/`pattern_const_enc` the audit-#1 reconstruction
// binds, so the structural stage decides it on its own.

/// The `{ ?x <age> ?v . ?x <age> ?c }` shape: TWO query patterns with the SAME
/// constant layout `(?, <ex/age>, ?)`, JOINED on `?x` (slot 0 of both), with the
/// FILTER on `?v` — which occurs only in pattern 0, at slot 2.
///
/// This shape is the one the over-demand blocks: the two scans below disclose
/// `(alice, age, 25)` and `(alice, age, 5)`, which AGREE on the join variable
/// `?x`, so `(?x=alice, ?v=25, ?c=5)` is a solution of this BGP over the
/// committed union and `FILTER(25 >= 18)` holds on it. It is nevertheless
/// REJECTED: `{alice age 5}` is a constant-compatible row of pattern 0 too, and
/// nothing in the manifest proves it does not contribute there, so its `5` needs
/// a `?v >= 18` proof it cannot have. That over-demand is the price of not
/// letting the prover partition the data by declaration.
const SAME_LAYOUT_QUERY: &str = "SELECT ?x ?v ?c WHERE { ?x <http://ex/age> ?v . ?x <http://ex/age> ?c FILTER(?v >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }";

/// The `{ ?s <age> ?v . ?v <age> ?o }` shape, which places the FILTERED variable
/// `?v` at slot 2 (pattern 0) AND slot 0 (pattern 1). Used by the L-1 REJECTION
/// witnesses only: `?v` at a subject slot cannot bind an `xsd:integer`, so this
/// query has no solution over any real RDF and is not a valid happy path.
const L1_CROSS_SLOT_QUERY: &str = "SELECT ?s ?v ?o WHERE { ?s <http://ex/age> ?v . ?v <http://ex/age> ?o FILTER(?v >= \"18\"^^<http://www.w3.org/2001/XMLSchema#integer>) }";

/// A one-triple `<ex/age>` credential committed under its OWN salt (audit #9
/// requires distinct salts for distinct committed graphs), plus the scan over
/// `(?, <ex/age>, ?)` that answers it.
fn age_scan(subject: &str, age: u64, salt_byte: u8) -> (ProofInputs, Fr, Fr) {
    let graph = vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri(subject)),
        iri("http://ex/age"),
        int_lit(age),
    )];
    let salt = salt_from_bytes(&[salt_byte; 32]);
    let commit = commit_triples(&graph, salt).unwrap();
    let commitment = commit.commitment;
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let inputs = build_scan(&[commit], &pattern).expect("scan builds").inputs;
    (inputs, commitment, salt)
}

/// A witness-only `filter_int` whose `operand_enc` is pinned to `slot_enc` (the
/// scanned column the binding edge consumes), so stage 2's edge equality holds.
fn filter_over_slot(slot_enc: FieldHex) -> ProofInputs {
    let mut filt = filter_inputs(25, FilterOp::Ge, 18, true);
    if let ProofInputs::FilterInt { operand_enc, .. } = &mut filt {
        *operand_enc = slot_enc;
    }
    filt
}

fn scan_row_slot(inputs: &ProofInputs, row: usize, slot: usize) -> FieldHex {
    match inputs {
        ProofInputs::Scan { rows, .. } => rows[row][slot].clone(),
        _ => unreachable!("scan inputs"),
    }
}

/// The honest two-scan, same-constant-layout manifest over [`SAME_LAYOUT_QUERY`].
///
/// Scan 0 = `{alice age 25}` is the intended answer for pattern 0 (`?x` slot 0,
/// `?v` slot 2); scan 1 = `{alice age 5}` for pattern 1 (`?x` slot 0, `?c` slot
/// 2). The two rows AGREE on the join variable `?x` (`alice`), so the intended
/// reading `(?x=alice, ?v=25, ?c=5)` is a real solution of this BGP satisfying
/// `FILTER(?v >= 18)`.
///
/// Exactly one true-verdict FILTER edge is carried: scan 0's slot 2 (`25`). Scan
/// 1's slot 2 (`5`) is a filter-VIOLATING value, deliberately: it is the row
/// membership also places at pattern 0, and the whole point of the tests below is
/// that no declaration lets the prover drop it out of pattern 0's obligation.
/// `pattern_scans` is left EMPTY here; each test sets it as it wants.
fn same_layout_manifest() -> ProofManifest {
    let (scan_a, commit_a, salt_a) = age_scan("http://ex/alice", 25, 9);
    let (scan_b, commit_b, salt_b) = age_scan("http://ex/alice", 5, 11);
    let filt_a = filter_over_slot(scan_row_slot(&scan_a, 0, 2));
    let sk = test_issuer_sk(1);
    ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: SAME_LAYOUT_QUERY.into(),
        issuers: vec![],
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![
            attest_with_salt(commit_a, salt_a, &sk),
            attest_with_salt(commit_b, salt_b, &sk),
        ],
        attributions: vec![vec![0], vec![0]],
        pattern_scans: vec![],
        // The two scans are over DISTINCT committed graphs, so `?x` joining
        // patterns 0/1 is a genuine cross-graph join and the Q6 gate (sq-en5dx,
        // keyed on committed-graph identity) requires the non-bnode obligation.
        join_obligations: vec![("x".to_string(), 0, 1)],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan_a, proof_hex: String::new() }, // proof 0 -> pattern 0
            SubProof { inputs: scan_b, proof_hex: String::new() }, // proof 1 -> pattern 1
            SubProof { inputs: filt_a, proof_hex: String::new() }, // proof 2
        ],
        binding_edges: vec![BindingEdge {
            filter: None, from_proof: 0,
            from_row: 0,
            from_slot: 2,
            to_proof: 2,
        }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    }
}

/// THE load-bearing witness of the round-2 review finding: a `pattern_scans`
/// declaration must not suppress a query-semantic FILTER obligation.
///
/// [`same_layout_manifest`] discloses `{alice age 25}` and `{alice age 5}` under
/// `FILTER(?v >= 18)`, with only the `25` gated. The `5` is a constant-compatible
/// row of pattern 0 (where `?v` binds), so membership demands a `?v >= 18` proof
/// over it and the manifest is rejected. EVERY declaration a prover could write —
/// including the "obvious" one that assigns each scan to the pattern it was meant
/// to answer, and the opposite assignment that hides the failing slot behind
/// pattern 1 — leaves that rejection standing, because the obligations are
/// derived from constant membership and never from the declaration.
///
/// Deleting the `check_pattern_scans` call does NOT turn this test red (it never
/// asserts a `PatternScan*` error) — that is deliberate: it asserts the ABSENCE
/// of narrowing, so it goes red exactly when `bind_query_correctness` starts
/// reading `pattern_scans`, which is the regression worth catching. The four
/// tests below cover `check_pattern_scans` itself.
#[test]
fn pattern_scans_do_not_narrow_the_filter_obligation() {
    let mut m = same_layout_manifest();
    let expect_reject = |m: &ProofManifest, case: &str| {
        match prefilter_manifest_structure(m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
            Err(CheckError::UnboundFilter { variable }) if variable == "v" => {}
            other => panic!(
                "{}: the ungated `5` matches pattern 0 by constants, so the FILTER \
                 obligation must stand; expected UnboundFilter(v), got {:?}",
                case, other
            ),
        }
    };

    // No declaration: the membership over-demand, unchanged.
    expect_reject(&m, "no declaration");

    // The intended reading — scan 0 answers pattern 0, scan 1 answers pattern 1.
    // Accepting this is exactly the soundness gap the round-2 review named: it
    // would let the prover drop scan 1's rows out of pattern 0's FILTER on its
    // own say-so, with nothing proving they cannot contribute there.
    m.pattern_scans = vec![vec![0], vec![1]];
    expect_reject(&m, "declaration excluding the failing scan from pattern 0");

    // The cross assignment — the prover hides the failing slot by pointing the
    // declaration at the opposite pattern.
    m.pattern_scans = vec![vec![1], vec![0]];
    expect_reject(&m, "cross declaration");

    // Widening pattern 0 to cover both scans changes nothing either.
    m.pattern_scans = vec![vec![0, 1], vec![0, 1]];
    expect_reject(&m, "declaration naming both scans for both patterns");
}

/// The round-1 reviewer's "declarations hide the opposite failing slots" witness,
/// on the CROSS-SHAPED query [`L1_CROSS_SLOT_QUERY`] where the filtered variable
/// sits at a DIFFERENT slot in each pattern (`?v` at slot 2 of pattern 0, slot 0
/// of pattern 1).
///
/// Two scans disclose `{alice age 25}` and `{bob age 17}`, and the manifest
/// gates EXACTLY the slot each scan's intended pattern binds `?v` at: scan 0's
/// slot 2 and scan 1's slot 0. Every OTHER slot the query reads `?v` off — scan
/// 0's subject and scan 1's `17` — is ungated. So the declaration `[[0], [1]]` is
/// precisely a declaration engineered to hide the failing slots, and it must be
/// REJECTED: membership demands slots {0, 2} of BOTH scans, so the ungated `17`
/// is caught. Narrowing to the declared mapping would ACCEPT it (verified by
/// mutation: making `bind_query_correctness` read `pattern_scans` turns this
/// test red).
///
/// (The reviewer's literal `(17, age, 25)` / `(25, age, 17)` rows are not
/// constructible: an integer literal cannot occupy an RDF subject slot, so the
/// commit/scan builders cannot produce such a graph. Two cross-read scans carry
/// the same property — each scan's rows are read at both slots `?v` occupies —
/// which is what this pins.)
#[test]
fn pattern_scans_do_not_narrow_the_cross_slot_filter_obligation() {
    let (scan_a, commit_a, salt_a) = age_scan("http://ex/alice", 25, 13);
    let (scan_b, commit_b, salt_b) = age_scan("http://ex/bob", 17, 15);
    // One true-verdict edge per scan, over the slot that scan's INTENDED pattern
    // binds `?v` at — and nothing else.
    let filt_a = filter_over_slot(scan_row_slot(&scan_a, 0, 2));
    let filt_b = filter_over_slot(scan_row_slot(&scan_b, 0, 0));
    let sk = test_issuer_sk(1);
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: L1_CROSS_SLOT_QUERY.into(),
        issuers: vec![],
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![
            attest_with_salt(commit_a, salt_a, &sk),
            attest_with_salt(commit_b, salt_b, &sk),
        ],
        attributions: vec![vec![0], vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![("v".to_string(), 0, 1)],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan_a, proof_hex: String::new() },
            SubProof { inputs: scan_b, proof_hex: String::new() },
            SubProof { inputs: filt_a, proof_hex: String::new() },
            SubProof { inputs: filt_b, proof_hex: String::new() },
        ],
        binding_edges: vec![
            BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 2 },
            BindingEdge { filter: None, from_proof: 1, from_row: 0, from_slot: 0, to_proof: 3 },
        ],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };

    for decl in [vec![], vec![vec![0], vec![1]], vec![vec![1], vec![0]]] {
        m.pattern_scans = decl.clone();
        match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
            Err(CheckError::UnboundFilter { variable }) if variable == "v" => {}
            other => panic!(
                "declaration {:?} must not ungate the opposite slot on a cross-shaped \
                 query; expected UnboundFilter(v), got {:?}",
                decl, other
            ),
        }
    }
}

/// The declaration must not become an ESCAPE HATCH for audit L-1. In the L-1
/// witness shape ONE scan answers both same-layout patterns; declaring it for
/// both keeps both slots in the obligation, so the ungated second slot is still
/// rejected. (Declaring it for only one pattern is impossible: the other pattern
/// would be left unanswered — `PatternScanUnbound`, pinned below.)
#[test]
fn pattern_scans_cannot_ungate_the_l1_second_slot() {
    let (scan, commit, salt) = age_scan("http://ex/alice", 25, 9);
    let filt = filter_over_slot(scan_row_slot(&scan, 0, 2));
    let sk = test_issuer_sk(1);
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: L1_CROSS_SLOT_QUERY.into(),
        issuers: vec![],
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![attest_with_salt(commit, salt, &sk)],
        attributions: vec![vec![0], vec![0]],
        // One scan, declared as answering BOTH same-layout patterns.
        pattern_scans: vec![vec![0], vec![0]],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan, proof_hex: String::new() },
            SubProof { inputs: filt, proof_hex: String::new() },
        ],
        // Slot 2 gated; slot 0 (where ?v binds under pattern 1) NOT gated.
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "v" => {}
        other => panic!(
            "declaring one scan for both same-layout patterns must keep BOTH slots in \
             the FILTER obligation (L-1); expected UnboundFilter(v), got {other:?}"
        ),
    }

    // …and dropping pattern 1 from the declaration is not an escape either.
    m.pattern_scans = vec![vec![0], vec![]];
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::PatternScanUnbound { pattern: 1 }) => {}
        other => panic!("an empty declared entry must reject; got {other:?}"),
    }
}

/// A scan sub-proof named by NO pattern is rejected: the manifest discloses its
/// rows while its own declared reading gives them no pattern, which is
/// incoherent. This makes a declaration TOTAL over the disclosed scans. It is an
/// ADDITIONAL rejection, not a step toward narrowing — the FILTER obligations are
/// membership-derived either way
/// (`pattern_scans_do_not_narrow_the_filter_obligation`).
#[test]
fn pattern_scans_reject_a_dangling_scan() {
    let mut m = same_layout_manifest();
    // Scan 1 is left out of the declaration while still disclosing its rows.
    m.pattern_scans = vec![vec![0], vec![0]];
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::PatternScanUndeclared { proof: 1 }) => {}
        other => panic!(
            "a scan declared for no pattern must reject; expected \
             PatternScanUndeclared{{proof:1}}, got {other:?}"
        ),
    }
}

/// A declaration must not contradict the proof-bound constants: naming a
/// sub-proof that is not a scan, is out of range, or whose bb-bound pattern
/// constants do not answer the pattern (audit #10) is rejected — a recorded
/// reading that a scan of a different predicate answers this pattern is a false
/// statement about the proofs, whatever weight the field carries.
#[test]
fn pattern_scans_reject_a_declaration_contradicting_the_bound_constants() {
    let mut m = same_layout_manifest();
    // sub-proof 2 is the `filter_int`, not a scan.
    m.pattern_scans = vec![vec![2], vec![1]];
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::PatternScanMismatch { pattern: 0, proof: 2 }) => {}
        other => panic!("declaring a non-scan must reject; got {other:?}"),
    }

    // …and an out-of-range index is the same rejection.
    m.pattern_scans = vec![vec![0], vec![99]];
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::PatternScanMismatch { pattern: 1, proof: 99 }) => {}
        other => panic!("an out-of-range declared index must reject; got {other:?}"),
    }

    // …and a scan whose bound predicate constant answers a DIFFERENT pattern:
    // an `<ex/role>` scan cannot be declared as answering an `<ex/age>` pattern.
    // sq-j506: stage 2d — and with it the audit-#9 salt-uniqueness check — now
    // runs ahead of the declaration gate, so this extra scan is committed under
    // its OWN salt. Reusing another graph's salt would be refused as a reused
    // salt before the declaration is read, which is not what this case is about.
    let role_salt = salt_from_bytes(&[13u8; 32]);
    let role_commit = commit_triples(&credential_graph(), role_salt).unwrap();
    let role_scan = build_scan(
        &[role_commit],
        &Pattern {
            s: Slot::Var,
            p: Slot::Const(Term::NamedNode(iri("http://ex/role"))),
            o: Slot::Var,
        },
    )
    .expect("scan builds")
    .inputs;
    let mut m = same_layout_manifest();
    m.sub_proofs.push(SubProof { inputs: role_scan, proof_hex: String::new() });
    let sk = test_issuer_sk(1);
    for c in scan_commitments(&m) {
        if !m
            .commitment_attestations
            .iter()
            .any(|a| a.commitment == FieldHex::from_field(&c))
        {
            m.commitment_attestations
                .push(attest_with_salt(c, role_salt, &sk));
        }
    }
    m.pattern_scans = vec![vec![3], vec![1]];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::PatternScanMismatch { pattern: 0, proof: 3 }) => {}
        other => panic!(
            "declaring a constant-mismatched scan must reject (audit #10); got {other:?}"
        ),
    }
}

/// The declaration is indexed per query pattern in query order (like
/// `attributions`), so a mis-sized vector cannot be interpreted — it is rejected
/// rather than silently recorded.
#[test]
fn pattern_scans_reject_an_arity_mismatch() {
    let mut m = same_layout_manifest();
    m.pattern_scans = vec![vec![0]]; // one entry for two query patterns
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::PatternScanArityMismatch { patterns: 2, declared: 1 }) => {}
        other => panic!(
            "a mis-sized pattern_scans must reject; expected \
             PatternScanArityMismatch{{patterns:2,declared:1}}, got {other:?}"
        ),
    }
}

/// `pattern_scans` is `#[serde(default)]`, so a legacy manifest that never heard
/// of the field parses with an EMPTY declaration and skips the well-formedness
/// checks. The FILTER/attribution obligations are membership-derived either way,
/// so omitting the field neither weakens nor strengthens a gate.
#[test]
fn pattern_scans_absent_in_json_means_no_declaration() {
    let m = same_layout_manifest();
    let json = m.to_json().unwrap();
    assert!(json.contains("\"pattern_scans\""), "the field serialises");
    let stripped: serde_json::Value = {
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v.as_object_mut().unwrap().remove("pattern_scans");
        v
    };
    let legacy = ProofManifest::from_json(&stripped.to_string())
        .expect("a manifest with no pattern_scans still parses");
    assert!(legacy.pattern_scans.is_empty());
    match prefilter_manifest_structure(&legacy, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::UnboundFilter { variable }) if variable == "v" => {}
        other => panic!(
            "with no declaration the fail-closed membership over-demand must stand; \
             got {other:?}"
        ),
    }
}

// --- issuer-signature / key-set NEGATIVE tests (audit #3) -----------------
//
// The forge-and-verify suite the brief + test-bench design (§5.1 #3)
// require. These are STRUCTURAL (no bb): stage 2d inspects the declared
// commitments[] + commitment_attestations + key_set, all of which are also
// byte-bound into the proof's public inputs by the audit #1 reconstruction.
// They run in default CI without the toolchain, and cannot be masked by a later
// crypto failure (the structural gate runs first). The minimum bar:
//   (a) unsigned / no-valid-issuer-sig commitment        => REJECT
//   (b) drop-a-triple-and-recommit (truncated-leaf)      => REJECT
//   (c) signature by a key NOT in K                       => REJECT
//   (d) happy path (issuer-signed commitment, key in K)   => VERIFIES

/// A scan-only manifest over `{ ?s <http://ex/age> ?o }` on `graph` under
/// `salt`, with NO attestation/key-set yet (the caller wires #3). Returns the
/// manifest, its single commitment, and the salt it was committed under — the
/// salt is needed because a scan-covering attestation MUST now be salt-bound
/// (codex 2221 HIGH), so the caller builds it with `attest_with_salt(c, salt, ..)`.
fn scan_only_manifest(graph: &[Triple], salt_byte: u8) -> (ProofManifest, Fr, Fr) {
    let salt = salt_from_bytes(&[salt_byte; 32]);
    let commit = commit_triples(graph, salt).unwrap();
    let commitment_fr = commit.commitment;
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // audit #12: a non-revoked, fresh, issuer-bound reference so a
        // status-bound attestation (`attest_with_salt`) reaches the signature
        // gate the #3 tests probe. Tests that probe an EARLIER gate (unsigned,
        // key-not-in-K, salt-missing) still hit it first; the #12 forges override
        // this (drop/revoke/stale it).
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    (m, commitment_fr, salt)
}

/// (a) An unsigned commitment (no attestation present) must be REJECTED: the
/// prover-invented commitment has no issuer backing.
#[test]
fn issuer_reject_unsigned_commitment() {
    let (m, _c, _salt) = scan_only_manifest(&credential_graph(), 7);
    // No commitment_attestations, no key_set. The external K trusts a real
    // issuer, so the rejection is "unattested", not "untrusted".
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fresh_policy()) {
        Err(CheckError::UnattestedCommitment { proof: 0, .. }) => {}
        other => panic!("expected UnattestedCommitment, got {other:?}"),
    }
}

/// sq-xxg (FAIL-CLOSED, never-neither): a scan commitment covered by
/// NEITHER a clear attestation NOR a hidden-issuer entry is REJECTED as unattested
/// — even when the relying party ENABLED the hidden-issuer path. The hidden path
/// only RELAXES the clear-attestation requirement for commitments a hidden entry
/// actually covers; a commitment with no coverage at all still fails closed.
/// (Structural, no bb.)
#[test]
fn issuer_xxg_neither_clear_nor_hidden_rejected() {
    let (m, _c, _salt) = scan_only_manifest(&credential_graph(), 7);
    // KeySet WITH the hidden-issuer path enabled, but the manifest carries NO
    // hidden_issuer_attestations and NO clear commitment_attestations.
    let k = KeySet::from_hex_keys([public_key_to_hex(&test_issuer_sk(1).public_key())])
        .with_hidden_issuer_depth(HI_DEPTH);
    match prefilter_manifest_structure(&m, &k, &fresh_policy()) {
        Err(CheckError::UnattestedCommitment { proof: 0, .. }) => {}
        other => panic!(
            "a commitment with neither a clear attestation nor a hidden-issuer entry must be UnattestedCommitment (never-neither), got {other:?}"
        ),
    }
}

/// sq-xxg (clear-attestation OPTIONAL when hidden covers it): a scan
/// commitment with NO clear attestation but WITH a hidden-issuer entry over it
/// (and the hidden path enabled) passes the STRUCTURAL clear-attestation gate —
/// the `UnattestedCommitment` rejection is NOT raised. (The hidden proof's own
/// cryptographic verification is the bb-stage gate, exercised by the slow
/// `hidden_issuer_only_*` e2e test; here we assert only that the structural
/// prefilter no longer demands a clear entry for a hidden-covered commitment.)
#[test]
fn issuer_xxg_hidden_covered_relaxes_clear_requirement_structurally() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    // A hidden-issuer entry over `c` (dummy proof — the structural prefilter does
    // not run bb), carrying the salt so message reconstruction has a source.
    m.hidden_issuer_attestations = vec![HiddenIssuerAttestation {
        commitment: FieldHex::from_field(&c),
        depth: HI_DEPTH,
        key_set_root: FieldHex("0x0".into()),
        message: FieldHex("0x0".into()),
        salt: Some(FieldHex::from_field(&salt)),
        proof_hex: String::new(),
    }];
    let k = KeySet::from_hex_keys([public_key_to_hex(&test_issuer_sk(1).public_key())])
        .with_hidden_issuer_depth(HI_DEPTH);
    // The clear-attestation gate must NOT raise UnattestedCommitment for `c`.
    // (Any other structural result is acceptable here — we are isolating the
    // clear-attestation optionality, not the bb gate.)
    if let Err(CheckError::UnattestedCommitment { .. }) =
        prefilter_manifest_structure(&m, &k, &fresh_policy())
    {
        panic!(
            "a hidden-covered commitment must NOT be rejected as UnattestedCommitment (clear attestation is optional when hidden covers it)"
        );
    }
}

/// (a') A commitment with an attestation whose SIGNATURE is invalid (wrong
/// commitment signed) must be REJECTED — an attestation present but not
/// cryptographically valid is no attestation.
#[test]
fn issuer_reject_invalid_signature() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    // Attest a DIFFERENT commitment value (salt-bound, so it reaches the
    // signature check rather than the salt-missing gate), then relabel it as
    // `c` — the signature is over the wrong message, so it cannot verify
    // against `c`.
    let wrong = attest_with_salt(c + Fr::from(1u64), salt, &sk);
    m.commitment_attestations.push(CommitmentAttestation {
        commitment: FieldHex::from_field(&c), // claim it covers `c`
        ..wrong
    });
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // External K trusts sk (so the declared key_set is a valid subset); the
    // failure is the invalid signature, not the trust anchor.
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::InvalidIssuerSignature { .. }) => {}
        other => panic!("expected InvalidIssuerSignature, got {other:?}"),
    }
}

/// (b) Drop-a-triple-and-recommit (truncated-leaf suppression): the issuer
/// signs the FULL credential's commitment; the prover drops the role triple,
/// recommits over the truncated leaves, and presents the truncated commitment.
/// The truncated `C(G')` differs from the signed `C(G)`, so the only
/// attestation in K does not cover it => REJECT.
#[test]
fn issuer_reject_drop_triple_recommit_suppression() {
    let sk = test_issuer_sk(1);
    let salt = salt_from_bytes(&[7u8; 32]);
    // Issuer attests the FULL credential (age + role).
    let full = commit_triples(&credential_graph(), salt).unwrap();
    let full_attestation = attest(full.commitment, &sk);

    // Prover truncates: keep only the age triple, recommit, build a scan.
    let truncated: Vec<Triple> = vec![credential_graph()[0].clone()];
    let trunc_commit = commit_triples(&truncated, salt).unwrap();
    assert_ne!(
        trunc_commit.commitment, full.commitment,
        "truncation must change the commitment"
    );
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[trunc_commit], &pattern).expect("scan builds");
    let m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        // The issuer's key is in K and its attestation over the FULL commitment
        // is present and valid — but it does not cover the truncated commitment.
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![full_attestation],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::UnattestedCommitment { proof: 0, .. }) => {}
        other => panic!("expected UnattestedCommitment for the truncated recommit, got {other:?}"),
    }
}

/// (c) A signature by a key NOT in the disclosed key-set K must be REJECTED,
/// even though the signature itself is cryptographically valid.
#[test]
fn issuer_reject_key_not_in_keyset() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let signer = test_issuer_sk(2); // a real, valid signature ...
    m.commitment_attestations.push(attest_with_salt(c, salt, &signer));
    // ... but the EXTERNAL trust anchor K trusts a DIFFERENT issuer (sk3). The
    // manifest's declared key_set lists sk3 too (a valid subset of external K),
    // so the rejection is specifically that the ATTESTATION's key (sk2) is not in
    // the external K — not a subset violation.
    let trusted = test_issuer_sk(3);
    m.key_set.push(public_key_to_hex(&trusted.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&trusted), &fresh_policy()) {
        Err(CheckError::IssuerKeyNotInKeySet { .. }) => {}
        other => panic!("expected IssuerKeyNotInKeySet, got {other:?}"),
    }
}

/// (c') An empty key-set K trusts no issuer: even a valid, present attestation
/// is rejected (fail closed).
#[test]
fn issuer_reject_empty_keyset() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let signer = test_issuer_sk(2);
    m.commitment_attestations.push(attest_with_salt(c, salt, &signer));
    // The EXTERNAL K is empty (trusts no issuer); the declared key_set is empty
    // too, so the subset check is vacuous and the attestation key falls outside K.
    match prefilter_manifest_structure(&m, &empty_k(), &fresh_policy()) {
        Err(CheckError::IssuerKeyNotInKeySet { .. }) => {}
        other => panic!("expected IssuerKeyNotInKeySet (empty K), got {other:?}"),
    }
}

/// (d) Happy path: an issuer-signed commitment whose key is in K VERIFIES
/// (structurally). The positive control for the #3 gate.
#[test]
fn issuer_accept_signed_commitment_in_keyset() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // The relying party's EXTERNAL K trusts exactly this issuer.
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("issuer-signed, in-K commitment verifies");
}

/// (d') An unknown cryptosuite is unverifiable => REJECT (fail closed), even
/// with a key in K — the verifier will not silently accept a scheme it cannot
/// check.
#[test]
fn issuer_reject_unknown_cryptosuite() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    let mut att = attest_with_salt(c, salt, &sk);
    att.cryptosuite = "https://sparq.dev/ns/zk#some-future-scheme".into();
    m.commitment_attestations.push(att);
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::InvalidIssuerSignature { .. }) => {}
        other => panic!("expected InvalidIssuerSignature (unknown cryptosuite), got {other:?}"),
    }
}

// --- codex #1: the PROVER-CONTROLLED-TRUST-ANCHOR forge (the soundness hole) --
//
// This is the test the prior round was MISSING. Before the fix the
// verifier read `manifest.key_set` (PROVER-supplied) as the trusted issuer set,
// so a malicious prover could: (1) generate its OWN issuer key, (2) sign a
// forged commitment with it, (3) self-list that key in `manifest.key_set`, and
// the attestation gate passed — giving NO real "authoritative source"
// guarantee. The fix makes K an EXTERNAL relying-party input; the prover's
// self-listed key is not in it, so the manifest is REJECTED.

/// codex #1 (headline): a prover signs a forged commitment with its OWN key and
/// self-lists that key in `manifest.key_set`, but the EXTERNAL trusted K does
/// NOT contain it ⇒ MUST be REJECTED. The prover may not widen the trust anchor:
/// declaring its own key in `key_set` is a subset violation against the external
/// K, caught as `UntrustedDeclaredKey`. (Before the fix this verified — the hole.)
#[test]
fn issuer_reject_prover_self_signed_key_not_in_external_k() {
    // The prover's OWN issuer key — a perfectly valid keypair it controls.
    let prover_key = test_issuer_sk(42);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    // A cryptographically VALID, salt-bound signature over the real commitment,
    // under the prover's own key — so the per-attestation signature check would
    // pass; the rejection is purely the trust-anchor (declared-key) violation.
    m.commitment_attestations.push(attest_with_salt(c, salt, &prover_key));
    // The prover self-lists its key, exactly as the old prover-trusts-manifest
    // path required. This is the forge.
    m.key_set.push(public_key_to_hex(&prover_key.public_key()));

    // The relying party's EXTERNAL K trusts a DIFFERENT, real issuer (the DMV,
    // say) — it has never heard of the prover's self-minted key.
    let real_issuer = test_issuer_sk(1);
    match prefilter_manifest_structure(&m, &trusted_k(&real_issuer), &fresh_policy()) {
        // The prover tried to WIDEN the external trust anchor with its own key.
        Err(CheckError::UntrustedDeclaredKey { .. }) => {}
        other => panic!(
            "expected UntrustedDeclaredKey (prover self-listed key not in external K), got {other:?}"
        ),
    }
}

/// codex #1 (variant): even if the prover does NOT declare its self-minted key
/// in `manifest.key_set` (leaving the subset check vacuous), the ATTESTATION's
/// key is still checked against the EXTERNAL K — so a forged self-signed
/// commitment is rejected as `IssuerKeyNotInKeySet`. This proves the gate does
/// not depend on the manifest's key_set at all: the external K is the only
/// anchor for the accept decision.
#[test]
fn issuer_reject_prover_self_signed_empty_declared_keyset() {
    let prover_key = test_issuer_sk(42);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    m.commitment_attestations.push(attest_with_salt(c, salt, &prover_key));
    // manifest.key_set deliberately EMPTY (no subset violation to lean on).
    assert!(m.key_set.is_empty());
    let real_issuer = test_issuer_sk(1);
    match prefilter_manifest_structure(&m, &trusted_k(&real_issuer), &fresh_policy()) {
        Err(CheckError::IssuerKeyNotInKeySet { .. }) => {}
        other => panic!(
            "expected IssuerKeyNotInKeySet (forged self-signed key not in external K), got {other:?}"
        ),
    }
}

/// codex #1 (positive control): the SAME forged manifest VERIFIES once the
/// relying party's EXTERNAL K is widened to trust the prover's key — confirming
/// the only thing that changed the verdict is the external anchor, not anything
/// in the prover-controlled manifest. (Sanity: the signature itself was always
/// valid; trust is what the fix gates on.)
#[test]
fn issuer_accept_when_external_k_trusts_the_key() {
    let key = test_issuer_sk(42);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    m.commitment_attestations.push(attest_with_salt(c, salt, &key));
    m.key_set.push(public_key_to_hex(&key.public_key()));
    // The relying party DECIDES to trust this issuer, out of band.
    prefilter_manifest_structure(&m, &trusted_k(&key), &fresh_policy())
        .expect("verifies once the EXTERNAL K trusts the signing key");
}

// --- codex 2216 LOW: declared-key_set consistency -------------------------
//
// When the prover DECLARES a narrowed `manifest.key_set` (non-empty),
// an accepted attestation key must ALSO be a member of it. The accept decision
// stays anchored on the EXTERNAL K (an attestation key is always required to be
// in K); this rule additionally forbids advertising a tighter issuer set than
// was actually used. A declared set that omits the real signing key is an
// inconsistent narrowing and is rejected.

/// codex 2216 LOW (headline): the external K trusts BOTH issuer A and issuer B,
/// the commitment is genuinely signed by B (whose key IS in external K, so the
/// soundness anchor is satisfied), but the prover's DECLARED `manifest.key_set`
/// lists only A. The declared narrowing is inconsistent with the proven
/// attestation ⇒ REJECT with `AttestationKeyNotInDeclaredSet`.
#[test]
fn issuer_reject_declared_keyset_omits_attestation_key() {
    let signer = test_issuer_sk(2); // issuer B — actually signs
    let declared_only = test_issuer_sk(3); // issuer A — declared but unused
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    m.commitment_attestations.push(attest_with_salt(c, salt, &signer));
    // The prover declares a NARROWED set that omits the real signer B.
    m.key_set.push(public_key_to_hex(&declared_only.public_key()));
    // External K trusts BOTH A and B (so the external-K anchor for B passes, and
    // the declared key A is a valid subset of K — no UntrustedDeclaredKey).
    let trusted = KeySet::from_hex_keys([
        public_key_to_hex(&signer.public_key()),
        public_key_to_hex(&declared_only.public_key()),
    ]);
    match prefilter_manifest_structure(&m, &trusted, &fresh_policy()) {
        Err(CheckError::AttestationKeyNotInDeclaredSet { .. }) => {}
        other => panic!(
            "expected AttestationKeyNotInDeclaredSet (declared narrowing omits real signer), got {other:?}"
        ),
    }
}

/// codex 2216 LOW (positive control): the SAME manifest VERIFIES once the
/// declared `key_set` is widened to include the real signer's key — proving the
/// only thing the rejection turned on was the declared-set consistency, and the
/// external-K anchor is unchanged.
#[test]
fn issuer_accept_declared_keyset_includes_attestation_key() {
    let signer = test_issuer_sk(2);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    m.commitment_attestations.push(attest_with_salt(c, salt, &signer));
    m.key_set.push(public_key_to_hex(&signer.public_key()));
    prefilter_manifest_structure(&m, &trusted_k(&signer), &fresh_policy())
        .expect("verifies once the declared key_set contains the real signer");
}

/// codex 2216 LOW (no-narrowing control): an EMPTY declared `key_set` means "no
/// narrowing declared" — the external K alone governs, so a valid in-K
/// attestation still VERIFIES even though `manifest.key_set` does not list it.
#[test]
fn issuer_accept_empty_declared_keyset_skips_consistency_check() {
    let signer = test_issuer_sk(2);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    m.commitment_attestations.push(attest_with_salt(c, salt, &signer));
    // Deliberately leave the declared key_set empty (no narrowing).
    assert!(m.key_set.is_empty());
    prefilter_manifest_structure(&m, &trusted_k(&signer), &fresh_policy())
        .expect("empty declared key_set => external K governs, in-K attestation verifies");
}

/// Serde: the new key-set + attestation fields round-trip through JSON.
#[test]
fn issuer_attestation_serde_round_trip() {
    let (mut m, c, _salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    // keep a salt-LESS attestation here on purpose: this is a pure
    // JSON round-trip (no verify), so it still exercises that the legacy
    // `salt: None` shape serdes correctly even though the verifier now rejects it
    // on a scan-covering path (codex 2221 HIGH).
    m.commitment_attestations.push(attest(c, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    let json = m.to_json().unwrap();
    assert!(json.contains("commitment_attestations"));
    assert!(json.contains("key_set"));
    assert!(json.contains("poseidon2-schnorr-v1"));
    let back = ProofManifest::from_json(&json).expect("round-trips");
    assert_eq!(m, back);
}

// ===========================================================================
// audit #8: per-row source-graph attribution binding.
// ===========================================================================
//
// The hole (issue #8): the Q6 cross-graph-bnode-join obligation gate decided
// obligations purely from `manifest.attributions` — a PROVER-controlled JSON
// field, unbound to any proof. A prover whose data joins a bnode-valued variable
// across two genuinely-distinct graphs could declare both joined patterns as
// drawn from the SAME graph (`[[0],[0]]`), so `|{0}| = 1`, no obligation, and the
// forbidden cross-graph bnode correlation slipped through.
//
// The fix: `scan.nr` step 4 constrains a PUBLIC per-graph `attribution[g]` bit to
// the true matched-graph set; the verifier byte-binds it (audit #1) and Stage 2e
// (`bind_attributions`) requires `manifest.attributions[pattern]` to be a SUPERSET
// of the proof-bound set. Under-declaring (the forge) is rejected.

/// Two single-graph credentials that share an entity (`alice`) but live in
/// SEPARATE committed graphs — the cross-graph join setup. G0 holds the age
/// triple, G1 the role triple.
fn alice_age_graph() -> Vec<Triple> {
    vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/alice")),
        iri("http://ex/age"),
        int_lit(25),
    )]
}
fn alice_role_graph() -> Vec<Triple> {
    vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/alice")),
        iri("http://ex/role"),
        Term::NamedNode(iri("http://ex/admin")),
    )]
}

/// Build a two-pattern cross-graph manifest: pattern 0 `?x <age> ?a`, pattern 1
/// `?x <role> ?r`, each scanning BOTH committed graphs (K=2). Pattern 0 matches
/// only in G0, pattern 1 only in G1 — so each scan's in-circuit attribution is a
/// singleton, and the honest declared attributions are `[[0],[1]]`. `declared`
/// is the (possibly dishonest) `manifest.attributions`; `obligations` the
/// declared non-bnode join obligations.
fn cross_graph_manifest(
    declared: Vec<Vec<usize>>,
    obligations: Vec<(String, usize, usize)>,
    sk: &SecretKey,
) -> ProofManifest {
    let salt0 = salt_from_bytes(&[10u8; 32]);
    let salt1 = salt_from_bytes(&[11u8; 32]);
    let g0 = commit_triples(&alice_age_graph(), salt0).unwrap();
    let g1 = commit_triples(&alice_role_graph(), salt1).unwrap();
    let commits = [g0.clone(), g1.clone()];

    let age_pat = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let role_pat = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/role"))),
        o: Slot::Var,
    };
    let scan_age = build_scan(&commits, &age_pat).expect("age scan builds");
    let scan_role = build_scan(&commits, &role_pat).expect("role scan builds");

    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?x WHERE { ?x <http://ex/age> ?a . ?x <http://ex/role> ?r }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: declared,
        pattern_scans: vec![],
        join_obligations: obligations,
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // audit #12: a non-revoked, fresh, issuer-bound reference for
        // BOTH graphs (both attestations bind the same fixture index/version), so
        // tests reach the gate they probe (#8 attribution / #9 salt / #3 sig).
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan_age.inputs, proof_hex: String::new() },
            SubProof { inputs: scan_role.inputs, proof_hex: String::new() },
        ],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // Salt- AND status-bound attestations for BOTH commitments (audit #3+#9+#12),
    // distinct salts, shared fixture status reference.
    m.commitment_attestations.push(attest_with_salt(g0.commitment, salt0, sk));
    m.commitment_attestations.push(attest_with_salt(g1.commitment, salt1, sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    m
}

/// The minimum-bar #8 forge: two genuinely-distinct committed graphs joined on a
/// bnode-capable variable `?x`, declared `[[0],[0]]` to collapse them so the Q6
/// gate demands NO non-bnode obligation. The in-circuit attribution of the
/// role-pattern scan proves it drew from graph 1, which `[[0],[0]]` omits ⇒
/// REJECT with `AttributionUnderDeclared`. (Before #8 this PASSED — the hole.)
#[test]
fn attribution_lie_collapse_two_graphs_rejected() {
    let sk = test_issuer_sk(1);
    let m = cross_graph_manifest(vec![vec![0], vec![0]], vec![], &sk);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::AttributionUnderDeclared { proof_graph: 1, .. }) => {}
        other => panic!(
            "expected AttributionUnderDeclared (the [[0],[0]] collapse-two-graphs forge), got {other:?}"
        ),
    }
}

/// Companion: even the OTHER collapse direction (`[[1],[1]]`, hiding graph 0) is
/// rejected — the age-pattern scan proves a graph-0 contribution `[[1]]` omits.
#[test]
fn attribution_lie_collapse_onto_graph_one_rejected() {
    let sk = test_issuer_sk(1);
    let m = cross_graph_manifest(vec![vec![1], vec![1]], vec![], &sk);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::AttributionUnderDeclared { pattern: 0, proof_graph: 0 }) => {}
        other => panic!("expected AttributionUnderDeclared on pattern 0, got {other:?}"),
    }
}

/// Happy path: HONEST `[[0],[1]]` cross-graph attribution, distinct salts, WITH
/// the required non-bnode obligation on `?x` ⇒ VERIFIES (structurally). The
/// positive control: honest attribution that matches the proof-bound sets and
/// satisfies the Q6 obligation passes.
#[test]
fn attribution_honest_cross_graph_with_obligation_verifies() {
    let sk = test_issuer_sk(1);
    let m = cross_graph_manifest(
        vec![vec![0], vec![1]],
        vec![("x".to_string(), 0, 1)], // the required non-bnode obligation on ?x
        &sk,
    );
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("honest [[0],[1]] cross-graph with a satisfied obligation verifies");
}

/// Honest `[[0],[1]]` WITHOUT the obligation ⇒ the Q6 gate (stage 1a) rejects the
/// undeclared cross-graph edge. Confirms the attribution binding does not
/// short-circuit the obligation gate — the two layers compose.
#[test]
fn attribution_honest_cross_graph_without_obligation_rejected() {
    let sk = test_issuer_sk(1);
    let m = cross_graph_manifest(vec![vec![0], vec![1]], vec![], &sk);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::Sparqzk(_)) => {} // MissingObligation
        other => panic!("expected Sparqzk(MissingObligation), got {other:?}"),
    }
}

/// Over-declaring is conservative-safe: declaring `[[0,1],[1]]` (pattern 0 may
/// draw from BOTH graphs though it only matched in 0) is a SUPERSET of the
/// proof-bound set, so attribution binding accepts it — but the wider set demands
/// the obligation, which here IS declared ⇒ VERIFIES. (Confirms superset, not
/// equality, is the gate.)
#[test]
fn attribution_over_declared_is_accepted() {
    let sk = test_issuer_sk(1);
    let m = cross_graph_manifest(
        vec![vec![0, 1], vec![1]],
        vec![("x".to_string(), 0, 1)],
        &sk,
    );
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("over-declared (superset) attribution with obligation verifies");
}

// ===========================================================================
// audit #9: cross-graph bnode salt separation.
// ===========================================================================
//
// The hole (issue #9): the Q6 "bnodes from different graphs are distinct by
// construction" guarantee rests on each graph having a globally-unique per-graph
// salt, but the salt never entered any circuit and the verifier never compared
// salts — a salt-reusing ingester could make a same-label bnode encode
// identically across two graphs (a cross-graph correlation handle).
//
// The fix (leveraging #3): the issuer signs `(commitment, salt)` so the salt is
// ISSUER-ATTESTED, and the verifier rejects two DISTINCT commitments sharing a
// salt. A salt-reusing ingester cannot get a valid issuer signature over the
// reused salt, nor pass the verifier's salt-uniqueness check.

/// Salt-reuse cross-graph correlation: two genuinely-distinct committed graphs
/// presented under the SAME salt ⇒ REJECT with `SaltReused`. This is the
/// correlation channel #9 closes.
#[test]
fn salt_reuse_across_distinct_graphs_rejected() {
    let sk = test_issuer_sk(1);
    let reused = salt_from_bytes(&[42u8; 32]);
    // Two distinct graphs, BOTH committed under the same salt.
    let g0 = commit_triples(&alice_age_graph(), reused).unwrap();
    let g1 = commit_triples(&alice_role_graph(), reused).unwrap();
    assert_ne!(g0.commitment, g1.commitment, "distinct content => distinct C(G)");

    let mut m = cross_graph_manifest(vec![vec![0], vec![1]], vec![("x".into(), 0, 1)], &sk);
    // Re-commit the two sub-proofs + attestations under the reused salt so the
    // manifest's commitments and salts are the salt-reuse case.
    let age_pat = Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/age"))), o: Slot::Var };
    let role_pat = Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/role"))), o: Slot::Var };
    let commits = [g0.clone(), g1.clone()];
    m.sub_proofs[0].inputs = build_scan(&commits, &age_pat).unwrap().inputs;
    m.sub_proofs[1].inputs = build_scan(&commits, &role_pat).unwrap().inputs;
    m.commitment_attestations = vec![
        attest_with_salt(g0.commitment, reused, &sk),
        attest_with_salt(g1.commitment, reused, &sk),
    ];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::SaltReused { .. }) => {}
        other => panic!("expected SaltReused (cross-graph salt collision), got {other:?}"),
    }
}

/// codex 2223 LOW: an UNRELATED extra attestation that reuses a salt
/// must NOT false-reject an otherwise-valid proof. The #9 salt-uniqueness
/// property only concerns committed graphs a VERIFIED SCAN actually drew from;
/// an attestation over a commitment NO scan references is out of scope.
///
/// Here a single-scan manifest carries a valid salt-bound attestation over its
/// scan commitment, PLUS a second valid salt-bound attestation over a DIFFERENT
/// (unreferenced) commitment under the SAME salt. Before the scoping fix the
/// salt-uniqueness loop iterated every `commitment_attestations` entry and would
/// reject this with `SaltReused`; after the fix only the scan-referenced
/// commitment's salt participates, so it verifies.
#[test]
fn unrelated_extra_attestation_reusing_salt_does_not_reject() {
    let sk = test_issuer_sk(1);
    let salt = salt_from_bytes(&[7u8; 32]);
    let (mut m, c, _salt) = scan_only_manifest(&credential_graph(), 7);
    // The genuine, scan-referenced commitment's salt-bound attestation.
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    // An UNRELATED commitment (no scan references it) attested under the SAME
    // salt by the same trusted issuer. This is not the #9 channel: no verified
    // scan draws bnodes from it, so reusing the salt cannot correlate anything.
    let unrelated = c + Fr::from(12345u64);
    assert_ne!(unrelated, c, "the extra attestation must cover a different commitment");
    m.commitment_attestations.push(attest_with_salt(unrelated, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("an unrelated extra attestation reusing a salt must not false-reject");
}

/// codex 2223 LOW companion: the scoping does NOT weaken the real #9
/// guard — a salt reused across TWO SCAN-REFERENCED commitments still rejects.
/// Two distinct committed graphs, each answering a query pattern (so BOTH are
/// scan-referenced), share one salt ⇒ REJECT with `SaltReused`. (This is the
/// same security property as `salt_reuse_across_distinct_graphs_rejected`, kept
/// alongside the negative control so the pair documents the exact scope.)
#[test]
fn salt_reuse_across_two_scan_referenced_commitments_still_rejects() {
    let sk = test_issuer_sk(1);
    let reused = salt_from_bytes(&[42u8; 32]);
    let g0 = commit_triples(&alice_age_graph(), reused).unwrap();
    let g1 = commit_triples(&alice_role_graph(), reused).unwrap();
    assert_ne!(g0.commitment, g1.commitment, "distinct content => distinct C(G)");
    let mut m = cross_graph_manifest(vec![vec![0], vec![1]], vec![("x".into(), 0, 1)], &sk);
    let age_pat = Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/age"))), o: Slot::Var };
    let role_pat = Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/role"))), o: Slot::Var };
    let commits = [g0.clone(), g1.clone()];
    m.sub_proofs[0].inputs = build_scan(&commits, &age_pat).unwrap().inputs;
    m.sub_proofs[1].inputs = build_scan(&commits, &role_pat).unwrap().inputs;
    m.commitment_attestations = vec![
        attest_with_salt(g0.commitment, reused, &sk),
        attest_with_salt(g1.commitment, reused, &sk),
    ];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::SaltReused { .. }) => {}
        other => panic!("expected SaltReused (two scan-referenced graphs sharing a salt), got {other:?}"),
    }
}

/// A salt-bound attestation whose disclosed salt does NOT match the salt the
/// issuer signed ⇒ the salt-bound signature does not verify ⇒ REJECT. Confirms
/// the salt is genuinely issuer-attested (a prover cannot swap in a different
/// salt to dodge the uniqueness check). Single-scan manifest so the ONLY fault
/// is the salt swap (attribution/obligation gates are satisfied).
#[test]
fn salt_swap_breaks_issuer_signature() {
    let sk = test_issuer_sk(1);
    let salt = salt_from_bytes(&[7u8; 32]);
    let (mut m, c, _salt) = scan_only_manifest(&credential_graph(), 7);
    // Attestation signed over the TRUE salt, but DISCLOSING a different salt —
    // the salt-bound message the verifier recomputes (over the disclosed salt)
    // won't match the signature (made over the true salt).
    let mut att = attest_with_salt(c, salt, &sk);
    att.salt = Some(FieldHex::from_field(&salt_from_bytes(&[99u8; 32]))); // swapped
    m.commitment_attestations = vec![att];
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::InvalidIssuerSignature { .. }) => {}
        other => panic!("expected InvalidIssuerSignature (salt swap), got {other:?}"),
    }
}

/// Happy path: distinct issuer-attested salts across the two graphs ⇒ the salt
/// gate passes (and the manifest verifies structurally). Positive control for #9.
#[test]
fn distinct_salts_verify() {
    let sk = test_issuer_sk(1);
    // cross_graph_manifest already uses distinct salts (10 vs 11) and salt-bound
    // attestations; with the obligation declared it verifies end to end.
    let m = cross_graph_manifest(vec![vec![0], vec![1]], vec![("x".into(), 0, 1)], &sk);
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("distinct issuer-attested salts verify");
}

// ===========================================================================
// codex 2221 HIGH/MEDIUM: fail-closed on omittable security fields.
// ===========================================================================
//
// Two "optional field ⇒ the new check is skipped" holes:
//   HIGH  — a scan-covering attestation could omit `salt` (`salt: None`) and pass
//           via the legacy bare-commitment_message path, bypassing the #9
//           salt-separation guarantee entirely. The fix: a scan-covering
//           attestation MUST be salt-bound; `salt: None` ⇒ REJECT.
//   MEDIUM — `ProofInputs::Scan.attribution` is `#[serde(default)]` (empty vec)
//           and `bind_attributions` only checks the bits PROVIDED, so an
//           omitted/short attribution makes the #8 cross-check vacuous (the
//           `[[0],[0]]` collapse forge resurfaces). The fix: attribution MUST be
//           present and EXACTLY `CircuitId.k` bits; missing/short/long ⇒ REJECT.

/// HIGH forge: a scan-covering attestation with `salt: None` (the legacy
/// salt-less shape) ⇒ REJECT with `ScanCommitmentSaltMissing`. Before the fix
/// this passed via the bare `commitment_message` path, silently bypassing #9.
/// The signature here is a VALID salt-less signature (so the only fault is the
/// missing salt, not a bad signature) — proving the rejection is the
/// fail-closed salt-mandatory gate, not an incidental signature failure.
#[test]
fn forge_scan_covering_attestation_salt_none_rejected() {
    let sk = test_issuer_sk(1);
    let (mut m, c, _salt) = scan_only_manifest(&credential_graph(), 7);
    // A cryptographically valid SALT-LESS attestation over the scan commitment
    // (signs the bare `commitment_message`), key in K. The ONLY defect is that a
    // scan-covering attestation may no longer be salt-less.
    m.commitment_attestations.push(attest(c, &sk)); // salt: None
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::ScanCommitmentSaltMissing { proof: 0, .. }) => {}
        other => panic!(
            "expected ScanCommitmentSaltMissing (salt-less scan-covering attestation must be rejected), got {other:?}"
        ),
    }
}

/// MEDIUM forge (omitted attribution): a scan whose `attribution` vector is
/// EMPTY (the `#[serde(default)]` default a prover gets by omitting the field)
/// ⇒ REJECT with `AttributionMalformed`. Before the fix `bind_attributions`
/// iterated zero bits, so the #8 under-declaration cross-check was vacuous.
#[test]
fn forge_omitted_attribution_rejected() {
    let sk = test_issuer_sk(1);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    // Strip the attribution to empty (k=1 here), as a hand-crafted / omitted-field
    // manifest would have it.
    if let ProofInputs::Scan { attribution, .. } = &mut m.sub_proofs[0].inputs {
        attribution.clear();
        assert!(attribution.is_empty());
    } else {
        unreachable!("sub-proof 0 is a scan");
    }
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::AttributionMalformed { proof: 0, expected: 1, got: 0 }) => {}
        other => panic!(
            "expected AttributionMalformed (omitted attribution must be rejected), got {other:?}"
        ),
    }
}

/// MEDIUM forge (wrong-length attribution): a scan over k=1 graph whose
/// `attribution` carries 2 bits ⇒ REJECT with `AttributionMalformed`. A
/// mismatched length is rejected up front (it would also fail the audit #1 byte
/// reconstruction, but the structural gate catches it without bb).
#[test]
fn forge_wrong_length_attribution_rejected() {
    let sk = test_issuer_sk(1);
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    // k is 1 (single commitment); push a spurious extra bit.
    if let ProofInputs::Scan { attribution, .. } = &mut m.sub_proofs[0].inputs {
        attribution.push(true);
        assert_eq!(attribution.len(), 2);
    } else {
        unreachable!("sub-proof 0 is a scan");
    }
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::AttributionMalformed { proof: 0, expected: 1, got: 2 }) => {}
        other => panic!(
            "expected AttributionMalformed (wrong-length attribution must be rejected), got {other:?}"
        ),
    }
}

/// PROBE (ignored): re-dump the real bb `public_inputs` for the new
/// scan_k1_n16_r4 layout (now carrying `attribution[k]`) so the
/// `reconstruct_scan_matches_real_bb_public_inputs` unit-test constant stays an
/// honest empirical anchor. Run with `--ignored` when the toolchain is present;
/// paste the printed hex into the unit test.
#[test]
#[ignore = "probe: prints real bb public_inputs hex for the scan reconstruct unit test"]
fn probe_scan_public_inputs_hex() {
    let Some(live) = support::gate("probe_scan_public_inputs_hex", &["nargo", "bb"]) else {
        return;
    };
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) =
        prover_toml_for(&scan.inputs, &challenge, &scan.witness.counts, &scan.witness.enc, &[], None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("probe_scan_pi");
    let art = prover.prove_in(&id, &toml, &out, "probe_scan_pi").unwrap();
    let hex: String = art.public_inputs.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("SCAN_PUBLIC_INPUTS_LEN={}", art.public_inputs.len());
    eprintln!("SCAN_PUBLIC_INPUTS_HEX={hex}");
    eprintln!("SCAN_INPUTS_JSON={}", serde_json::to_string(&scan.inputs).unwrap());
    // Independent reconstruction: the member's `pub` parameters in the declaration
    // order of its `main.nr`, one 32-byte big-endian field each. It is built here
    // from the statement, not by the verifier's reconstruction, so bb's emitted
    // bytes are pinned against the circuit ABI on every toolchain run.
    let field = |h: &FieldHex| {
        sparq_zk::field::field_to_be_bytes_32(&h.to_field().expect("a canonical field"))
    };
    let small = |v: u64| sparq_zk::field::field_to_be_bytes_32(&Fr::from(v));
    let ProofInputs::Scan {
        commitments,
        pattern_is_const,
        pattern_const_enc,
        rows,
        row_count,
        attribution,
        ..
    } = &scan.inputs
    else {
        panic!("scan_k1: scan inputs");
    };
    // zk/compose/scan_k1_n16_r4/src/main.nr: challenge, commitments, pattern_is_const,
    // pattern_const_enc, rows, row_count, attribution.
    let mut want = vec![field(&challenge)];
    want.extend(commitments.iter().map(field));
    want.extend(pattern_is_const.iter().map(|b| small(u64::from(*b))));
    want.extend(pattern_const_enc.iter().map(field));
    let CircuitId::Scan { r, .. } = scan.inputs.circuit_id() else {
        panic!("scan probe requires a scan circuit id");
    };
    assert!(rows.len() <= *r as usize, "scan rows exceed circuit capacity");
    want.extend(rows.iter().flatten().map(field));
    want.extend(std::iter::repeat_n([0; 32], (*r as usize - rows.len()) * 3));
    want.push(small(u64::from(*row_count)));
    want.extend(attribution.iter().map(|b| small(u64::from(*b))));
    assert_eq!(
        art.public_inputs,
        want.concat(),
        "scan_k1: bb public_inputs differ from the scan_k1_n16_r4 ABI reconstruction"
    );
    support::complete(live);
}

/// sq-f9tl (NEW-1): PROBE (ignored) that dumps the real bb
/// `public_inputs` for a `filter_f64_d{d}` member, so the
/// `reconstruct_filter_f64_matches_real_bb_public_inputs` unit-test constant in
/// `verifier.rs` is an EMPIRICAL anchor (not self-referential layout reasoning).
/// The re-audit (NEW-1) flagged that only `filter_int_d1` + `scan_k1_n16_r4` had
/// captured golden vectors; this closes the f64 family. Run with `--ignored`
/// when the toolchain is present; paste the printed hex into the unit test.
#[test]
#[ignore = "probe: prints real bb public_inputs hex for the filter_f64 reconstruct unit test"]
fn probe_filter_f64_public_inputs_hex() {
    let Some(live) = support::gate("probe_filter_f64_public_inputs_hex", &["nargo", "bb"]) else {
        return;
    };
    // operand = 25.0 (xsd:double), FILTER(?o >= 18.0) -> true. value has 2
    // digits => filter_f64_d2 member.
    let value: u64 = 25;
    let operand_enc = encode_double_literal(value);
    let (inputs, digits) =
        build_filter_f64(operand_enc, value, FilterOp::Ge, 18.0_f64, true).expect("d2 builds");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterF64 { d: 2 });
    let challenge = FieldHex("0x2a".into());
    let (id, toml) = prover_toml_for(&inputs, &challenge, &[], &[], &digits, None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("probe_filter_f64_pi");
    let art = prover.prove_in(&id, &toml, &out, "probe_filter_f64_pi").unwrap();
    let hex: String = art.public_inputs.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("FILTER_F64_PUBLIC_INPUTS_LEN={}", art.public_inputs.len());
    eprintln!("FILTER_F64_PUBLIC_INPUTS_HEX={hex}");
    eprintln!("FILTER_F64_INPUTS_JSON={}", serde_json::to_string(&inputs).unwrap());
    // Independent reconstruction: the member's `pub` parameters in the declaration
    // order of its `main.nr`, one 32-byte big-endian field each. It is built here
    // from the statement, not by the verifier's reconstruction, so bb's emitted
    // bytes are pinned against the circuit ABI on every toolchain run.
    let field = |h: &FieldHex| {
        sparq_zk::field::field_to_be_bytes_32(&h.to_field().expect("a canonical field"))
    };
    let small = |v: u64| sparq_zk::field::field_to_be_bytes_32(&Fr::from(v));
    let ProofInputs::FilterF64 {
        operand_enc,
        op,
        b_bits,
        expected,
        ..
    } = &inputs
    else {
        panic!("filter_f64 inputs");
    };
    // zk/compose/filter_f64_d2/src/main.nr: challenge, operand_enc, op, b_bits, expected.
    let want = [
        field(&challenge),
        field(operand_enc),
        small(u64::from(op.code())),
        small(*b_bits),
        small(u64::from(*expected)),
    ];
    assert_eq!(
        art.public_inputs,
        want.concat(),
        "filter_f64: bb public_inputs differ from the filter_f64_d2 ABI reconstruction"
    );
    support::complete(live);
}

/// sq-7lrq: PROBE (ignored) that dumps the real bb `public_inputs` for a
/// `filter_signed_int_d{md}` member, so the
/// `reconstruct_filter_signed_int_matches_real_bb_public_inputs` unit-test constant
/// in `verifier.rs` is an EMPIRICAL anchor (not self-referential layout reasoning),
/// exactly like the f64 probe (sq-f9tl NEW-1). Run with `--ignored` when the
/// toolchain is present; paste the printed hex into the unit test.
#[test]
#[ignore = "probe: prints real bb public_inputs hex for the filter_signed_int reconstruct unit test"]
fn probe_filter_signed_int_public_inputs_hex() {
    let Some(live) = support::gate(
        "probe_filter_signed_int_public_inputs_hex",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // operand = -42 (xsd:integer, md=2), FILTER(?o < 1) -> true.
    let operand_enc = encode_signed_int_literal(-42);
    let (inputs, witness) =
        build_filter_signed_int(operand_enc, -42, FilterOp::Lt, 1, true).expect("d2 builds");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterSignedInt { md: 2 });
    let challenge = FieldHex("0x2a".into());
    let (id, toml) =
        prover_toml_for(&inputs, &challenge, &[], &[], &[], None, Some(&witness)).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("probe_filter_signed_int_pi");
    let art = prover.prove_in(&id, &toml, &out, "probe_filter_signed_int_pi").unwrap();
    let hex: String = art.public_inputs.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("FILTER_SIGNED_INT_PUBLIC_INPUTS_LEN={}", art.public_inputs.len());
    eprintln!("FILTER_SIGNED_INT_PUBLIC_INPUTS_HEX={hex}");
    eprintln!("FILTER_SIGNED_INT_INPUTS_JSON={}", serde_json::to_string(&inputs).unwrap());
    // Independent reconstruction: the member's `pub` parameters in the declaration
    // order of its `main.nr`, one 32-byte big-endian field each. It is built here
    // from the statement, not by the verifier's reconstruction, so bb's emitted
    // bytes are pinned against the circuit ABI on every toolchain run.
    let field = |h: &FieldHex| {
        sparq_zk::field::field_to_be_bytes_32(&h.to_field().expect("a canonical field"))
    };
    let small = |v: u64| sparq_zk::field::field_to_be_bytes_32(&Fr::from(v));
    let ProofInputs::FilterSignedInt {
        operand_enc,
        op,
        bound_neg,
        bound,
        expected,
        ..
    } = &inputs
    else {
        panic!("filter_signed_int inputs");
    };
    // zk/compose/filter_signed_int_d2/src/main.nr: challenge, operand_enc, op,
    // bound_neg, bound, expected.
    let want = [
        field(&challenge),
        field(operand_enc),
        small(u64::from(op.code())),
        small(u64::from(*bound_neg)),
        small(*bound),
        small(u64::from(*expected)),
    ];
    assert_eq!(
        art.public_inputs,
        want.concat(),
        "filter_signed_int: bb public_inputs differ from the filter_signed_int_d2 ABI \
         reconstruction"
    );
    support::complete(live);
}

/// sq-7lrq: PROBE (ignored) that dumps the real bb `public_inputs` for a
/// `filter_decimal_i{id}_f{fd}` member, the empirical anchor for the
/// `reconstruct_filter_decimal_matches_real_bb_public_inputs` unit test. Run with
/// `--ignored` when the toolchain is present; paste the printed hex into the test.
#[test]
#[ignore = "probe: prints real bb public_inputs hex for the filter_decimal reconstruct unit test"]
fn probe_filter_decimal_public_inputs_hex() {
    let Some(live) = support::gate("probe_filter_decimal_public_inputs_hex", &["nargo", "bb"])
    else {
        return;
    };
    // operand = 123.45 (xsd:decimal, i3 f2), FILTER(?o > 123.40) -> true.
    // bound_scaled = round(123.40 * 100) = 12340.
    let operand_enc = encode_decimal_literal(false, 123, "45");
    let (inputs, witness) =
        build_filter_decimal(operand_enc, false, "123", "45", FilterOp::Gt, false, 12340, true)
            .expect("i3_f2 builds");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterDecimal { id: 3, fd: 2 });
    let challenge = FieldHex("0x2a".into());
    let (id, toml) =
        prover_toml_for(&inputs, &challenge, &[], &[], &[], None, Some(&witness)).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("probe_filter_decimal_pi");
    let art = prover.prove_in(&id, &toml, &out, "probe_filter_decimal_pi").unwrap();
    let hex: String = art.public_inputs.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("FILTER_DECIMAL_PUBLIC_INPUTS_LEN={}", art.public_inputs.len());
    eprintln!("FILTER_DECIMAL_PUBLIC_INPUTS_HEX={hex}");
    eprintln!("FILTER_DECIMAL_INPUTS_JSON={}", serde_json::to_string(&inputs).unwrap());
    // Independent reconstruction: the member's `pub` parameters in the declaration
    // order of its `main.nr`, one 32-byte big-endian field each. It is built here
    // from the statement, not by the verifier's reconstruction, so bb's emitted
    // bytes are pinned against the circuit ABI on every toolchain run.
    let field = |h: &FieldHex| {
        sparq_zk::field::field_to_be_bytes_32(&h.to_field().expect("a canonical field"))
    };
    let small = |v: u64| sparq_zk::field::field_to_be_bytes_32(&Fr::from(v));
    let ProofInputs::FilterDecimal {
        operand_enc,
        op,
        bound_neg,
        bound_scaled,
        expected,
        ..
    } = &inputs
    else {
        panic!("filter_decimal inputs");
    };
    // zk/compose/filter_decimal_i3_f2/src/main.nr: challenge, operand_enc, op,
    // bound_neg, bound_scaled, expected.
    let want = [
        field(&challenge),
        field(operand_enc),
        small(u64::from(op.code())),
        small(u64::from(*bound_neg)),
        small(*bound_scaled),
        small(u64::from(*expected)),
    ];
    assert_eq!(
        art.public_inputs,
        want.concat(),
        "filter_decimal: bb public_inputs differ from the filter_decimal_i3_f2 ABI \
         reconstruction"
    );
    support::complete(live);
}

/// sq-f9tl (NEW-1): PROBE (ignored) that dumps the real bb
/// `public_inputs` for a k=2 scan member (`scan_k2_n16_r8`), the other family the
/// re-audit (NEW-1) flagged as un-anchored. Two named-graph credentials (k=2), each
/// carrying 3 matching `ex:age` triples (see `multi_age` / `0..3` below) => 6 active
/// rows, which overflows the r=4 bucket and so reaches the only compiled k=2 member
/// (r=8), with both credentials contributing (two true attribution bits) and the 6
/// rows padded out to r=8. Run with `--ignored` when the toolchain is present; paste
/// into the unit test.
#[test]
#[ignore = "probe: prints real bb public_inputs hex for the scan_k2 reconstruct unit test"]
fn probe_scan_k2_public_inputs_hex() {
    let Some(live) = support::gate("probe_scan_k2_public_inputs_hex", &["nargo", "bb"]) else {
        return;
    };
    // Two distinct named-graph credentials, each committed under its OWN salt
    // (mirrors real ingest), each carrying SEVERAL `ex:age` triples so the union
    // of matched rows exceeds the r=4 bucket and the build derives the r=8 member
    // (`scan_k2_n16_r8` is the only compiled k=2 member: r buckets are {4,8} but
    // no k2_r4 member is compiled — a >4-row match is what reaches a real member).
    let multi_age = |base: u64| -> Vec<Triple> {
        let subj = NamedOrBlankNode::NamedNode(iri("http://ex/alice"));
        (0..3)
            .map(|i| Triple::new(subj.clone(), iri("http://ex/age"), int_lit(base + i)))
            .collect()
    };
    let salt_a = salt_from_bytes(&[7u8; 32]);
    let salt_b = salt_from_bytes(&[9u8; 32]);
    let commit_a = commit_triples(&multi_age(20), salt_a).unwrap();
    let commit_b = commit_triples(&multi_age(30), salt_b).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit_a, commit_b], &pattern).unwrap();
    assert!(
        matches!(scan.inputs.circuit_id(), CircuitId::Scan { k: 2, r: 8, .. }),
        "two multi-age commitments must derive the compiled k=2, r=8 scan member"
    );
    let challenge = FieldHex("0x2a".into());
    let (id, toml) =
        prover_toml_for(&scan.inputs, &challenge, &scan.witness.counts, &scan.witness.enc, &[], None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    let out = scratch("probe_scan_k2_pi");
    let art = prover.prove_in(&id, &toml, &out, "probe_scan_k2_pi").unwrap();
    let hex: String = art.public_inputs.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("SCAN_K2_ID={:?}", scan.inputs.circuit_id());
    eprintln!("SCAN_K2_PUBLIC_INPUTS_LEN={}", art.public_inputs.len());
    eprintln!("SCAN_K2_PUBLIC_INPUTS_HEX={hex}");
    eprintln!("SCAN_K2_INPUTS_JSON={}", serde_json::to_string(&scan.inputs).unwrap());
    // Independent reconstruction: the member's `pub` parameters in the declaration
    // order of its `main.nr`, one 32-byte big-endian field each. It is built here
    // from the statement, not by the verifier's reconstruction, so bb's emitted
    // bytes are pinned against the circuit ABI on every toolchain run.
    let field = |h: &FieldHex| {
        sparq_zk::field::field_to_be_bytes_32(&h.to_field().expect("a canonical field"))
    };
    let small = |v: u64| sparq_zk::field::field_to_be_bytes_32(&Fr::from(v));
    let ProofInputs::Scan {
        commitments,
        pattern_is_const,
        pattern_const_enc,
        rows,
        row_count,
        attribution,
        ..
    } = &scan.inputs
    else {
        panic!("scan_k2: scan inputs");
    };
    // zk/compose/scan_k2_n16_r8/src/main.nr: challenge, commitments, pattern_is_const,
    // pattern_const_enc, rows, row_count, attribution.
    let mut want = vec![field(&challenge)];
    want.extend(commitments.iter().map(field));
    want.extend(pattern_is_const.iter().map(|b| small(u64::from(*b))));
    want.extend(pattern_const_enc.iter().map(field));
    let CircuitId::Scan { r, .. } = scan.inputs.circuit_id() else {
        panic!("scan probe requires a scan circuit id");
    };
    assert!(rows.len() <= *r as usize, "scan rows exceed circuit capacity");
    want.extend(rows.iter().flatten().map(field));
    want.extend(std::iter::repeat_n([0; 32], (*r as usize - rows.len()) * 3));
    want.push(small(u64::from(*row_count)));
    want.extend(attribution.iter().map(|b| small(u64::from(*b))));
    assert_eq!(
        art.public_inputs,
        want.concat(),
        "scan_k2: bb public_inputs differ from the scan_k2_n16_r8 ABI reconstruction"
    );
    support::complete(live);
}

// ===========================================================================
// audit #12: revocation / freshness (forge-and-verify).
// ===========================================================================
//
// The hole (issue #12): revocation was entirely unimplemented — `verify_manifest`
// ignored `manifest.revocation`, the status-list index was disclosed in the clear
// (linkability), and a REVOKED/SUSPENDED credential still verified. There was no
// status-list inclusion / bit-unset check and no freshness window.
//
// The fix (verifier-side interim, leveraging #3): the issuer signature — which
// already binds C(G) + salt — ALSO binds the credential's status-list reference
// (H(list IRI), index, version) via `commitment_message_with_status`. So a
// scan-covering attestation MUST carry an issuer-bound status reference
// (mandatory / fail-closed), the disclosed `manifest.revocation` must match it,
// the credential's status bit must be UNSET, and the version must be within the
// relying party's freshness window.
//
// RE-AUDIT FIX (Option B): the issuer signature binds the REFERENCE
// but NOT the bit VALUES, so the status bitstring is read from the relying party's
// OWN AUTHORITATIVE snapshot (external, in `RevocationPolicy`) — never the
// prover's `manifest.status_snapshots`. See the dedicated re-audit section below.
//
// Minimum bar (all asserted below):
//   - a REVOKED credential (authoritative bit set) => REJECT (CredentialRevoked)
//   - a revoked credential whose prover OMITS the
//     revocation field                             => REJECT (status-bound sig
//                                                     can't be checked => fail)
//   - a STALE reference (outside the window)        => REJECT (StatusListStale)
//   - no AUTHORITATIVE snapshot for the reference   => REJECT (StatusSnapshotMissing)
//   - a non-revoked credential, fresh, authoritative=> VERIFIES
//
// The status check is MANDATORY: there is no path that accepts a scan-covering
// commitment without an issuer-bound status reference + a fresh AUTHORITATIVE,
// bit-unset snapshot. The privacy upgrade (in-circuit HIDDEN-index inclusion +
// bit-unset, removing the clear-index linkability channel) is the documented
// remaining step.

/// (1) A REVOKED credential ⇒ REJECT. The relying party's AUTHORITATIVE snapshot
/// (in the policy) has the credential's status bit SET; everything else (issuer
/// signature, salt, reference, freshness) is honest, so the ONLY fault is
/// revocation. The prover's `manifest.status_snapshots` is left as the (active)
/// fixture default — IRRELEVANT to the bit decision (re-audit Option B): the
/// verifier reads the AUTHORITATIVE bit, not the prover's.
#[test]
fn revocation_revoked_credential_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // The AUTHORITATIVE snapshot (in the policy) has bit 3 SET => REVOKED. The
    // prover's snapshot is the active fixture default (and is ignored for the bit).
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &revoked_policy()) {
        Err(CheckError::CredentialRevoked { index, .. }) if index == FIXTURE_STATUS_INDEX => {}
        other => panic!("expected CredentialRevoked, got {other:?}"),
    }
}

/// (2a) A revoked credential whose prover OMITS `manifest.revocation` ⇒ REJECT.
/// This is THE optional-field-bypass forge (the one that bit #3/#8/#9/#4): the
/// issuer signed a STATUS-BOUND message, so dropping the disclosed reference
/// leaves the verifier unable to recompute the signed digest — and because a
/// scan-covering attestation MUST be status-bound, the missing reference is
/// rejected (`RevocationReferenceMissing`), NOT silently un-checked. The prover
/// cannot evade the revocation check by simply not disclosing it.
#[test]
fn revocation_omitted_field_still_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    // A STATUS-BOUND attestation (as the issuer issued it) ...
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // ... but the prover DROPS the disclosed revocation reference (and any
    // snapshot), trying to skip the bit-unset check.
    m.revocation = None;
    m.status_snapshots = vec![];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::RevocationReferenceMissing { proof: 0 }) => {}
        other => panic!("expected RevocationReferenceMissing (omitted revocation field), got {other:?}"),
    }
}

/// (2b) The other omission path: the prover strips the issuer-bound STATUS
/// reference off the attestation (`status: None`), reverting to a status-unbound
/// (legacy) attestation, to dodge the mandatory status binding ⇒ REJECT with
/// `ScanCommitmentStatusMissing`. A scan-covering attestation MUST bind a status
/// reference — a status-unbound one is never accepted on the scan-verify path.
#[test]
fn revocation_status_unbound_attestation_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    // A salt-bound but STATUS-UNBOUND attestation (status: None). It would have
    // verified before #12; now a scan-covering attestation must be status-bound.
    let mut att = attest_with_salt(c, salt, &sk);
    att.status = None;
    // Re-sign salt-only so the (now status-unbound) attestation is otherwise
    // internally valid — proving the REJECT is the missing status binding, not a
    // bad signature.
    // Legacy unbound attestation fixture retained for negative tests.
    att.signature = sk.sign_commitment_with_salt(&c, &salt);
    m.commitment_attestations.push(att);
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::ScanCommitmentStatusMissing { proof: 0, .. }) => {}
        other => panic!("expected ScanCommitmentStatusMissing (status-unbound attestation), got {other:?}"),
    }
}

/// (2c) The prover discloses a DIFFERENT reference than the issuer signed (e.g.
/// pointing the index at another slot whose bit is unset) ⇒ REJECT. The disclosed
/// index/version no longer match the attestation's issuer-signed `AttestedStatusRef`.
#[test]
fn revocation_reference_mismatch_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // Disclose a different index than the issuer signed (3); also disclose a
    // matching unset snapshot for the lied-about index, so the only fault is the
    // reference mismatch.
    m.revocation = Some(RevocationStatus {
        ref_commitment: None,
        status_list: Some(FIXTURE_STATUS_LIST.to_string()),
        index: Some(5),
        version: Some(FIXTURE_STATUS_VERSION),
        index_commitment: None,
    });
    m.status_snapshots = vec![StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits: vec![0u8],
    }];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::RevocationReferenceMismatch { .. }) => {}
        other => panic!("expected RevocationReferenceMismatch, got {other:?}"),
    }
}

/// (3) A STALE status reference (issuer-signed version outside the verifier
/// freshness window) ⇒ REJECT. The credential would be non-revoked at that old
/// version, but the relying party will not trust a revocation view that old (a
/// revoked-since-version credential must not slip through on a stale "active"
/// view). The freshness gate is checked on the ISSUER-SIGNED reference version
/// (re-audit Option B), so it fires regardless of whether the relying party still
/// holds that old version's authoritative snapshot; the policy only accepts a
/// newer version.
#[test]
fn revocation_stale_status_list_rejected() {
    let sk = test_issuer_sk(1);
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let c = commit.commitment;
    let scan = build_scan(
        &[commit],
        &Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/age"))), o: Slot::Var },
    )
    .unwrap();
    // The issuer signed the reference at an OLD version (1).
    let old_version = 1u64;
    let att = attest_with_status(c, salt, FIXTURE_STATUS_LIST, FIXTURE_STATUS_INDEX, old_version, &sk);
    let m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![att],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // Disclose the (issuer-signed) old-version reference + a non-revoked
        // snapshot at that old version.
        revocation: Some(RevocationStatus {
            ref_commitment: None,
            status_list: Some(FIXTURE_STATUS_LIST.to_string()),
            index: Some(FIXTURE_STATUS_INDEX),
            version: Some(old_version),
            index_commitment: None,
        }),
        status_snapshots: vec![StatusListSnapshot {
            status_list: FIXTURE_STATUS_LIST.to_string(),
            version: old_version,
            bits: vec![0u8], // bit 3 UNSET (genuinely "active" in this old view)
        }],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // The relying party only trusts version 5 (window 0): the old-version
    // snapshot is STALE.
    let policy = RevocationPolicy::accept_version(5);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &policy) {
        Err(CheckError::StatusListStale { version, .. }) if version == old_version => {}
        other => panic!("expected StatusListStale, got {other:?}"),
    }
}

/// (3b) The relying party has NO AUTHORITATIVE snapshot for the credential's
/// (issuer-bound) reference ⇒ REJECT: the verifier cannot AUTHENTICATE the
/// liveness view, so it fails closed (re-audit Option B — the bit is read from the
/// relying party's own resolved snapshot, so an unresolved reference is the
/// verifier's missing trust input). The prover attaching its own snapshot does
/// NOT help — it is not the bit source.
#[test]
fn revocation_missing_snapshot_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // The prover attaches its OWN (active) snapshot — irrelevant: the policy has
    // NO authoritative snapshot for the referenced (list, version).
    m.status_snapshots = vec![fixture_snapshot(false)];
    // Policy accepts the version but holds NO authoritative snapshot for it.
    let policy = RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &policy) {
        Err(CheckError::StatusSnapshotMissing { version, .. }) if version == FIXTURE_STATUS_VERSION => {}
        other => panic!("expected StatusSnapshotMissing, got {other:?}"),
    }
}

/// (4) Happy path (structural): a non-revoked credential with a fresh,
/// issuer-bound status reference + matching unset snapshot VERIFIES. The positive
/// control for the #12 gate. (`scan_only_manifest` already carries the fixture
/// revocation + snapshot; we just attach the in-K status-bound attestation.)
#[test]
fn revocation_non_revoked_fresh_verifies_structurally() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("non-revoked, fresh, issuer-bound credential verifies");
}

// ===========================================================================
// audit #12 RE-AUDIT (Option B): authenticated status bits.
// ===========================================================================
//
// The re-audit hole (confirmed BROKEN before this fix): `StatusListSnapshot.bits`
// were UNAUTHENTICATED. The issuer signature binds only the status-list REFERENCE
// (`status_ref_digest(H(list IRI), index, version)`) — NOT the bit values. So a
// prover could present a GENUINE issuer-signed reference for a REVOKED credential
// together with a FORGED all-zero `manifest.status_snapshots` entry, and the old
// `bind_revocation` — which read `snapshot.bit(index)` from the PROVER's bytes —
// would see bit==0 and let the revoked credential VERIFY. The liveness decision
// rested on prover-controlled bytes.
//
// The fix (Option B, mirrors the audit-#3 external-K precedent): the authoritative
// status bitstring is an EXTERNAL relying-party input (in `RevocationPolicy`,
// attached via `.with_snapshot(..)`), resolved + authenticated out of band. The
// verifier reads ITS OWN snapshot's `bit[index]`; the prover's snapshot is NEVER
// the bit source (it is only a tamper tripwire: if present for the referenced
// (list, version) it must byte-equal the authoritative one).
//
// The MANDATORY re-audit forge (this test): a REVOKED credential (authoritative
// bit SET) + a genuine issuer-signed reference + a FORGED all-zero prover snapshot
// ⇒ MUST be REJECTED (the authoritative bit is read, not the prover's).

/// THE re-audit forge (structural): a REVOKED credential — the relying party's
/// AUTHORITATIVE snapshot has bit[index] SET — is presented with a genuine
/// issuer-signed reference AND a FORGED all-zero (active) prover snapshot. Before
/// the fix this VERIFIED (the verifier read the prover's all-zero bit). Now the
/// verifier reads the AUTHORITATIVE bit and REJECTS (`CredentialRevoked`). The
/// forged prover snapshot is irrelevant to the verdict.
#[test]
fn revocation_reaudit_forged_active_snapshot_cannot_unrevoke() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    // Genuine, in-K, status-bound attestation over the real (revoked) reference.
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // The prover FORGES an all-zero (active) snapshot — claiming the credential is
    // live. This is exactly the re-audit break.
    m.status_snapshots = vec![fixture_snapshot(false)];
    // But the relying party's AUTHORITATIVE snapshot (in the policy) has bit 3 SET.
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &revoked_policy()) {
        Err(CheckError::CredentialRevoked { index, .. }) if index == FIXTURE_STATUS_INDEX => {}
        other => panic!(
            "RE-AUDIT FORGE: a revoked credential with a forged all-zero prover snapshot \
             MUST be rejected on the authoritative bit, got {other:?}"
        ),
    }
}

/// THE re-audit forge, variant: the prover OMITS the snapshot entirely (empty
/// `status_snapshots`) for a REVOKED credential. The bit decision does not depend
/// on the prover's snapshot at all, so this still REJECTS on the authoritative
/// bit (`CredentialRevoked`) — there is no "no prover snapshot => skip the check"
/// path.
#[test]
fn revocation_reaudit_omitted_prover_snapshot_still_revoked() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // No prover snapshot at all — irrelevant; the authoritative bit governs.
    m.status_snapshots = vec![];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &revoked_policy()) {
        Err(CheckError::CredentialRevoked { index, .. }) if index == FIXTURE_STATUS_INDEX => {}
        other => panic!("expected CredentialRevoked (authoritative bit set, no prover snapshot), got {other:?}"),
    }
}

/// Tamper tripwire: a NON-revoked credential (authoritative bit UNSET) whose
/// prover discloses a snapshot for the referenced (list, version) that DISAGREES
/// with the authoritative one (here the prover claims REVOKED — the opposite lie)
/// ⇒ REJECT with `StatusSnapshotTampered`. The liveness verdict did not depend on
/// the prover snapshot, but a disagreeing one is surfaced as a forgery signal
/// rather than silently ignored.
#[test]
fn revocation_reaudit_disagreeing_prover_snapshot_rejected() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // Authoritative snapshot is ACTIVE (`fresh_policy`); the prover discloses a
    // REVOKED snapshot for the same (list, version) — a disagreement.
    m.status_snapshots = vec![fixture_snapshot(true)];
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy()) {
        Err(CheckError::StatusSnapshotTampered { version, .. }) if version == FIXTURE_STATUS_VERSION => {}
        other => panic!("expected StatusSnapshotTampered (prover snapshot ≠ authoritative), got {other:?}"),
    }
}

/// Positive control for Option B: a NON-revoked credential whose prover snapshot
/// AGREES with the authoritative one (both active) VERIFIES. (Distinguishes the
/// tamper tripwire from a blanket "any prover snapshot rejects".)
#[test]
fn revocation_reaudit_agreeing_prover_snapshot_verifies() {
    let (mut m, c, salt) = scan_only_manifest(&credential_graph(), 7);
    let sk = test_issuer_sk(1);
    m.commitment_attestations.push(attest_with_salt(c, salt, &sk));
    m.key_set.push(public_key_to_hex(&sk.public_key()));
    // Prover snapshot matches the authoritative active snapshot.
    m.status_snapshots = vec![fixture_snapshot(false)];
    prefilter_manifest_structure(&m, &trusted_k(&sk), &fresh_policy())
        .expect("an agreeing (active) prover snapshot + active authoritative snapshot verifies");
}

/// (4b) A snapshot WITHIN a freshness window (not just the exact version)
/// verifies: the relying party accepts versions in `[now-window, now]`.
#[test]
fn revocation_within_window_verifies() {
    let sk = test_issuer_sk(1);
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let c = commit.commitment;
    let scan = build_scan(
        &[commit],
        &Pattern { s: Slot::Var, p: Slot::Const(Term::NamedNode(iri("http://ex/age"))), o: Slot::Var },
    )
    .unwrap();
    let ver = 3u64; // issuer-signed version 3
    let att = attest_with_status(c, salt, FIXTURE_STATUS_LIST, FIXTURE_STATUS_INDEX, ver, &sk);
    let m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![public_key_to_hex(&sk.public_key())],
        commitment_attestations: vec![att],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(RevocationStatus {
            ref_commitment: None,
            status_list: Some(FIXTURE_STATUS_LIST.to_string()),
            index: Some(FIXTURE_STATUS_INDEX),
            version: Some(ver),
            index_commitment: None,
        }),
        status_snapshots: vec![StatusListSnapshot {
            status_list: FIXTURE_STATUS_LIST.to_string(),
            version: ver,
            bits: vec![0u8],
        }],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    // now=5, window=3 => accepts [2, 5]; version 3 is fresh. The AUTHORITATIVE
    // snapshot for (list, version=3) is non-revoked (re-audit Option B: the bit is
    // read from this policy snapshot, not the prover's).
    let policy = RevocationPolicy::up_to(5, 3).with_snapshot(StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: ver,
        bits: vec![0u8],
    });
    prefilter_manifest_structure(&m, &trusted_k(&sk), &policy)
        .expect("a snapshot within the freshness window verifies");
}

/// (5) HAPPY PATH (slow, real bb prove+verify): a non-revoked credential with a
/// fresh, issuer-bound status reference verifies through the FULL
/// `verify_manifest` path (reconstruction byte-match + canonical vk + bb verify +
/// the #12 revocation gate). The full-pipeline positive control for #12.
#[test]
#[ignore = "slow: full bb prove of a scan + filter member (audit #12 happy path)"]
fn revocation_full_prove_verify_non_revoked_verifies() {
    let Some(live) = support::gate(
        "revocation_full_prove_verify_non_revoked_verifies",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let challenge = FieldHex("0x2a".into());
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "rev_happy_scan");
    let (inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &challenge, &prover, "rev_happy");
    // `filter_manifest` already attaches the fixture revocation + snapshot +
    // status-bound attestation (honest_age_scan commits under salt byte 7).
    let m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    verify_manifest(
        &m,
        &prover,
        &scratch("rev_happy_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("non-revoked, fresh credential verifies through the full pipeline");
    support::complete(live);
}

/// (6) FORGE (slow, real bb prove+verify): a REVOKED credential presented with a
/// genuine bb proof of the scan still REJECTS through the FULL pipeline — the
/// crypto gate passes (the scan IS a real proof) but the #12 revocation gate
/// fires on the AUTHORITATIVE (relying-party) snapshot. Confirms revocation is
/// enforced END-TO-END, not just structurally.
///
/// audit #12 re-audit: this is the EXACT re-audit break end-to-end —
/// the prover attaches a FORGED all-zero (active) `manifest.status_snapshots`
/// alongside a genuine issuer-signed reference, but the relying party's
/// AUTHORITATIVE snapshot (in `revoked_policy`) has the bit SET, so the verifier
/// reads ITS OWN bytes and rejects (`CredentialRevoked`). The forged prover
/// snapshot is irrelevant to the verdict.
#[test]
#[ignore = "slow: full bb prove (audit #12 revoked-end-to-end forge)"]
fn revocation_full_prove_verify_revoked_rejected() {
    let Some(live) = support::gate(
        "revocation_full_prove_verify_revoked_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let challenge = FieldHex("0x2a".into());
    let (scan_inputs, scan_hex) = honest_age_scan(&challenge, &prover, "rev_forge_scan");
    let (inputs, art) =
        honest_filter_d1(5, FilterOp::Lt, 10, true, &challenge, &prover, "rev_forge");
    let mut m = filter_manifest(scan_inputs, scan_hex, inputs, encode_artifacts(&art), challenge);
    // The prover attaches a FORGED all-zero (active) snapshot — the re-audit break.
    // It is IGNORED for the bit; the verdict comes from the AUTHORITATIVE policy.
    m.status_snapshots = vec![fixture_snapshot(false)];
    match verify_manifest(
        &m,
        &prover,
        &scratch("rev_forge_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &revoked_policy(), // AUTHORITATIVE snapshot has bit 3 SET => REVOKED.
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::CredentialRevoked { .. }) => {}
        other => panic!("expected CredentialRevoked end-to-end (authoritative bit set), got {other:?}"),
    }
    support::complete(live);
}

// ===========================================================================
// sq-3e5 + sq-h2v: HIDDEN-INDEX revocation (bit-unset) proof.
// ===========================================================================
//
// These exercise the privacy upgrade: prove the credential's status
// bit at its HIDDEN index is unset, disclosing neither the index nor the other
// bits. The proof binds to the relying party's OWN authoritative Merkle root
// (the audit-#12 re-audit trust anchor is preserved); the clear-index path is
// unchanged. The depth-10 `revoke_unset_d10` member covers 1024 indices.

/// The hidden-index Merkle depth the fixtures use (matches `revoke_unset_d10`).
const HIDDEN_DEPTH: u32 = 10;

/// Build the AUTHORITATIVE depth-10 snapshot for the fixture list: index 3
/// (FIXTURE_STATUS_INDEX) is UNSET (active); pass `revoked=true` to set it.
/// The snapshot covers 1024 leaves; only the first byte is populated, so all
/// other indices read 0 (active) and the padding past the bytes reads SET (the
/// fail-closed convention) -- index 3 is what the proof targets.
fn hidden_snapshot(revoked: bool) -> StatusListSnapshot {
    let bits = if revoked {
        vec![1u8 << FIXTURE_STATUS_INDEX]
    } else {
        vec![0u8]
    };
    StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits,
    }
}

/// A relying-party policy that accepts the fixture version, carries a fresh
/// NON-revoked authoritative snapshot, AND enables the hidden-index path at
/// depth 10 (so the verifier derives its authoritative Merkle root from that
/// snapshot and binds the hidden-index proof to it).
fn hidden_policy(revoked: bool) -> RevocationPolicy {
    RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION)
        .with_snapshot(hidden_snapshot(revoked))
        .with_hidden_index_depth(HIDDEN_DEPTH)
}

/// Build a complete, attested age-scan manifest (no FILTER) carrying an
/// issuer-bound, fresh, non-revoked clear reference -- the same shape as
/// `full_manifest_prove_verify_scan`. Returns (manifest, prover, salt) so a
/// hidden-index proof can be attached and verified.
fn hidden_scan_manifest(prover: &CircuitProver, tag: &str) -> (ProofManifest, Fr) {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).unwrap();
    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        // sq-ayv: COMMITTED-index reference — the clear index is
        // withheld; revocation is checked via the hidden-index proof cross-bound
        // to this commitment.
        revocation: Some(fixture_revocation_committed(&fixture_index_commitment())),
        status_snapshots: vec![hidden_snapshot(false)],
        sub_proofs: vec![SubProof {
            inputs: scan.inputs,
            proof_hex: encode_artifacts(&art),
        }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all_committed(&mut manifest, &test_issuer_sk(1), salt, &fixture_index_commitment());
    (manifest, salt)
}

/// The per-credential index-commitment blinding the fixtures use (the holder's
/// hiding randomness; in production it is OS-random per credential).
fn fixture_blinding() -> Fr {
    Fr::from(0x00b1_1d1c_0de5_u64)
}

/// The hiding index commitment for the fixture credential (sq-ayv): the value the
/// issuer signs (via `status_ref_commit_digest`) and the hidden-revocation proof
/// cross-binds to the proven-unset index.
fn fixture_index_commitment() -> Fr {
    sparq_zk::sig::status_index_commitment(FIXTURE_STATUS_INDEX, &fixture_blinding())
}

/// Prove the `revoke_unset_d10` circuit for `index` against the depth-10 tree of
/// `snapshot`, returning the assembled [`HiddenIndexRevocation`] manifest field.
/// `challenge` is the verifier nonce the proof commits as public field 0.
/// sq-ayv: the proof now cross-binds a hiding index commitment
/// (recomputed in-circuit from `index` + `blinding`); the assembled field carries
/// it so the verifier can byte-match it against the issuer-signed commitment.
fn prove_hidden_revocation(
    prover: &CircuitProver,
    snapshot: &StatusListSnapshot,
    index: u64,
    blinding: &Fr,
    challenge: &Fr,
    tag: &str,
) -> HiddenIndexRevocation {
    let root = merkle_root(snapshot, HIDDEN_DEPTH).expect("root");
    let index_commitment = sparq_zk::sig::status_index_commitment(index, blinding);
    let witness = merkle_witness(snapshot, HIDDEN_DEPTH, index).expect("witness");
    let toml = revoke_prover_toml(challenge, &root, &index_commitment, index, blinding, &witness);
    let id = CircuitId::RevokeUnset { depth: HIDDEN_DEPTH };
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).expect("hidden-revocation prove succeeds");
    HiddenIndexRevocation {
        depth: HIDDEN_DEPTH,
        root: FieldHex::from_field(&root),
        index_commitment: Some(FieldHex::from_field(&index_commitment)),
        proof_hex: encode_artifacts(&art),
    }
}

/// sq-ayv (FAIL-CLOSED, never-skip-revocation): a COMMITTED-index
/// reference (clear index withheld) with a valid committed attestation but NO
/// `manifest.hidden_revocation` proof is REJECTED — the committed-index path moves
/// the liveness decision to the hidden-index proof, so without it revocation would
/// be unchecked. (Structural, no bb: reaches the gate in the prefilter.)
#[test]
fn committed_index_without_hidden_revocation_rejected() {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let commitment_fr = commit.commitment;
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let ic = fixture_index_commitment();
    let sk = test_issuer_sk(1);
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation_committed(&ic)),
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None, // <- MISSING; committed-index requires it
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
        derivation_steps: vec![],
    };
    attest_all_committed(&mut m, &sk, salt, &ic);
    let _ = commitment_fr;
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &hidden_policy(false)) {
        Err(CheckError::HiddenRevocationRequired { .. }) => {}
        other => panic!(
            "a committed-index reference without a hidden-revocation proof must be HiddenRevocationRequired (never skip revocation), got {other:?}"
        ),
    }
}

/// sq-ayv: a committed attestation whose DISCLOSED `index_commitment`
/// differs from the ISSUER-SIGNED one is REJECTED — the recomputed status-commit
/// digest then differs and the issuer signature fails. (Structural, no bb.)
#[test]
fn committed_index_disclosed_commitment_mismatch_rejected() {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let signed_ic = fixture_index_commitment(); // what the issuer signs
    let disclosed_ic = sparq_zk::sig::status_index_commitment(999, &fixture_blinding()); // a DIFFERENT one
    assert_ne!(signed_ic, disclosed_ic);
    let sk = test_issuer_sk(1);
    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        // Disclose a DIFFERENT commitment than the issuer signed.
        revocation: Some(fixture_revocation_committed(&disclosed_ic)),
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
        derivation_steps: vec![],
    };
    // The issuer signs over `signed_ic`, but the disclosed reference carries
    // `disclosed_ic` — the digests differ, so cross-check / signature fails.
    attest_all_committed(&mut m, &sk, salt, &signed_ic);
    match prefilter_manifest_structure(&m, &trusted_k(&sk), &hidden_policy(false)) {
        Err(CheckError::RevocationReferenceMismatch { .. }) => {}
        other => panic!(
            "a disclosed index commitment that differs from the issuer-signed one must be RevocationReferenceMismatch, got {other:?}"
        ),
    }
}

/// HAPPY PATH: an UNREVOKED hidden index verifies end-to-end. sq-ayv:
/// the proof's public inputs are (challenge, root, index_commitment) -- the clear
/// INDEX is NOT disclosed in any public input NOR in the manifest (committed-index
/// mode: `RevocationStatus.index` is withheld), closing the residual index leak.
#[test]
#[ignore = "slow: full bb prove of a scan + the hidden-revocation member"]
fn hidden_revocation_unrevoked_verifies_and_index_is_private() {
    let Some(live) = support::gate(
        "hidden_revocation_unrevoked_verifies_and_index_is_private",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let (mut manifest, _salt) = hidden_scan_manifest(&prover, "hidden_scan_ok");
    let challenge = Fr::from(0x2au64); // the proof commits 0x2a as field 0
    let snapshot = hidden_snapshot(false); // index 3 UNSET (active)
    let blinding = fixture_blinding();
    let hidden = prove_hidden_revocation(
        &prover, &snapshot, FIXTURE_STATUS_INDEX, &blinding, &challenge, "--hidden_ok-v1.2",
    );

    // --- INDEX-NOT-DISCLOSED assertion (the privacy goal). ---
    // The bb public_inputs blob is exactly three 32-byte words: challenge, root,
    // index_commitment. The CLEAR index (3) appears in NONE of them (the
    // index_commitment is a hiding Poseidon2 commitment, not the index).
    use sparq_zk::field::{field_to_be_bytes_32, field_from_hex_str};
    let blob = {
        // proof_hex layout is len|proof|len|pi|vk; pull out the pi segment.
        let bytes = (0..hidden.proof_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hidden.proof_hex[i..i + 2], 16).unwrap())
            .collect::<Vec<u8>>();
        let plen = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let pi_off = 4 + plen;
        let pilen = u32::from_be_bytes([
            bytes[pi_off], bytes[pi_off + 1], bytes[pi_off + 2], bytes[pi_off + 3],
        ]) as usize;
        bytes[pi_off + 4..pi_off + 4 + pilen].to_vec()
    };
    assert_eq!(blob.len(), 96, "revoke public inputs = (challenge, root, index_commitment) = 3 words; the clear index is NOT a public input");
    let index_word = field_to_be_bytes_32(&Fr::from(FIXTURE_STATUS_INDEX));
    let root_fr = field_from_hex_str(&hidden.root.0).unwrap();
    let ic_fr = sparq_zk::sig::status_index_commitment(FIXTURE_STATUS_INDEX, &blinding);
    assert_eq!(&blob[0..32], &field_to_be_bytes_32(&challenge), "word 0 is the challenge");
    assert_eq!(&blob[32..64], &field_to_be_bytes_32(&root_fr), "word 1 is the root");
    assert_eq!(&blob[64..96], &field_to_be_bytes_32(&ic_fr), "word 2 is the index commitment");
    for w in blob.chunks(32) {
        assert_ne!(w, &index_word[..], "the CLEAR index must NOT be a public input");
    }
    // The clear index is withheld from the manifest entirely (committed-index mode):
    // `RevocationStatus.index` is None and (with skip_serializing_if) absent from JSON.
    assert!(manifest.revocation.as_ref().unwrap().index.is_none(), "clear index withheld");
    let json = manifest.to_json().unwrap();
    assert!(!json.contains("\"index\""), "no clear `index` field in the committed-index manifest JSON");

    manifest.hidden_revocation = Some(hidden);
    verify_manifest(
        &manifest,
        &prover,
        &scratch("hidden_verify_ok"),
        &trusted_k(&test_issuer_sk(1)),
        &hidden_policy(false),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("unrevoked hidden-index credential verifies end-to-end (clear index withheld)");
    support::complete(live);
}

/// REVOKED index: the holder of a REVOKED credential CANNOT produce the proof.
/// `revoke_unset_d10` asserts the leaf bit is 0; for a set bit the witness is
/// unsatisfiable, so `nargo execute` fails to produce a witness.
#[test]
#[ignore = "requires pinned nargo and bb; executes honest and revoked witnesses"]
fn hidden_revocation_revoked_index_is_unprovable() {
    use sparq_zk_compose::driver::DriverError;
    let Some(live) = support::gate(
        "hidden_revocation_revoked_index_is_unprovable",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let challenge = Fr::from(0x2au64);
    // Authoritative snapshot with index 3 SET (revoked).
    let snapshot = hidden_snapshot(true);
    let root = merkle_root(&snapshot, HIDDEN_DEPTH).unwrap();
    // The witness for the revoked index carries bit==1; the circuit's bit-unset
    // assertion is unsatisfiable, so nargo produces NO witness.
    let witness = merkle_witness(&snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX).unwrap();
    assert_eq!(witness.bit, Fr::from(1u64), "revoked index has bit set");
    let blinding = fixture_blinding();
    let index_commitment = sparq_zk::sig::status_index_commitment(FIXTURE_STATUS_INDEX, &blinding);
    let honest_snapshot = hidden_snapshot(false);
    let honest_root = merkle_root(&honest_snapshot, HIDDEN_DEPTH).unwrap();
    let honest_witness = merkle_witness(&honest_snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX).unwrap();
    assert_eq!(honest_witness.bit, Fr::from(0u64), "honest index has bit unset");
    let honest_toml = revoke_prover_toml(
        &challenge, &honest_root, &index_commitment, FIXTURE_STATUS_INDEX, &blinding, &honest_witness,
    );
    let honest_id = CircuitId::RevokeUnset { depth: HIDDEN_DEPTH };
    prover.compile(&honest_id).expect("hidden-index revocation member compiles");
    let control = prover.gen_witness_tagged(&honest_id, &honest_toml, "hidden_revoked_control")
        .expect("honest unrevoked hidden-index witness executes");
    assert!(control.is_file(), "honest hidden-index assignment must produce a witness");
    let toml = revoke_prover_toml(
        &challenge, &root, &index_commitment, FIXTURE_STATUS_INDEX, &blinding, &witness,
    );
    let id = CircuitId::RevokeUnset { depth: HIDDEN_DEPTH };
    assert_eq!(id, honest_id, "control and revoked index must use the same member");
    // revoke_unset_check_committed calls the bit-unset assert before any path or opening checks.
    match prover.gen_witness_tagged(&id, &toml, "hidden_revoked") {
        Err(DriverError::Tool { tool, stderr }) => assert!(
            tool == "nargo execute"
                && stderr.contains("credential is revoked: status bit is set"),
            "revoked index must fail the bit-unset constraint, got {tool}: {stderr}"
        ),
        other => panic!("expected the revoked-status-bit diagnostic, got {other:?}"),
    }
    support::complete(live);
}

/// FORGED ROOT: a prover proves bit-unset against its OWN all-zero tree (a forged
/// status list where everything is active), whose root differs from the relying
/// party's AUTHORITATIVE root. The verifier rejects (root mismatch) -- the
/// liveness fact must bind to the relying party's authenticated bytes.
#[test]
#[ignore = "slow: full bb prove of a scan + a forged-root hidden-revocation proof"]
fn hidden_revocation_forged_root_rejected() {
    let Some(live) = support::gate("hidden_revocation_forged_root_rejected", &["nargo", "bb"])
    else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let (mut manifest, _salt) = hidden_scan_manifest(&prover, "hidden_scan_forge");
    let challenge = Fr::from(0x2au64);
    // The prover builds an ALL-ZERO tree (every index active) -- a forged status
    // list. Index 3's bit is 0 there too, so the proof is internally valid, but
    // the forged root differs from the relying party's authoritative root.
    let forged = StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits: vec![0u8; 128], // 1024 explicit zero bits -> a DIFFERENT (all-active) tree
    };
    // The relying party's authoritative snapshot has padding past byte 0 read as
    // SET, so its root differs from the all-explicit-zero forged root.
    let auth = hidden_snapshot(false);
    assert_ne!(
        merkle_root(&forged, HIDDEN_DEPTH).unwrap(),
        merkle_root(&auth, HIDDEN_DEPTH).unwrap(),
        "the forged all-zero tree must have a different root than the authoritative snapshot"
    );
    let hidden = prove_hidden_revocation(
        &prover, &forged, FIXTURE_STATUS_INDEX, &fixture_blinding(), &challenge, "hidden_forge",
    );
    manifest.hidden_revocation = Some(hidden);
    match verify_manifest(
        &manifest,
        &prover,
        &scratch("hidden_verify_forge"),
        &trusted_k(&test_issuer_sk(1)),
        &hidden_policy(false), // authoritative root derived from the real snapshot
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HiddenRevocationRootMismatch) => {}
        other => panic!("a forged-root hidden-revocation proof must be HiddenRevocationRootMismatch, got {other:?}"),
    }
    support::complete(live);
}

// ===========================================================================
// sq-kndw (#2992, the deferred remainder of sq-6qe): FULLY-HIDDEN
// REVOCATION. The privacy upgrade over the sq-ayv committed-index path: the
// status-list IRI and the VERSION are hidden too, so a presentation discloses
// NOTHING holder-identifying about its revocation status -- only that SOME
// (list, version) in the relying party's committed accepted set, at or above its
// public epoch floor, has the issuer-committed index unset.
//
// The member is `revoke_hidden_ref_d10_a4`; public inputs are
// (challenge, ref_commitment, index_commitment, accepted_set_root, min_version).
// The verifier derives BOTH anchors from its OWN curated policy and rebuilds the
// public-input vector from them, so the prover chooses neither.
//
// NOT externally audited (sq-qhy4); no soundness / privacy property is asserted.
// ===========================================================================

/// The accepted-set Merkle depth the fixtures use (matches `revoke_hidden_ref_d10_a4`).
const FH_SET_DEPTH: u32 = 4;
/// The per-credential ref-commitment blinding the fixtures use. In production this
/// is OS-random and RE-SAMPLED PER PRESENTATION (with a fresh issuer signature) --
/// a reused pair is a cross-presentation linkage handle (design sec 4).
fn fixture_ref_blinding() -> Fr {
    Fr::from(0x00fe_ed5e_c0de_u64)
}

/// The fixture credential's hiding (list, version) reference commitment.
fn fixture_ref_commitment() -> Fr {
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    sparq_zk::sig::status_ref_commitment(&list_id, FIXTURE_STATUS_VERSION, &fixture_ref_blinding())
}

/// The relying party's FULLY-HIDDEN policy: the same authoritative snapshot the
/// hidden-index fixtures use, plus the accepted-set anchor depth. `min_version` is
/// pinned explicitly so the public epoch floor is a stable policy constant rather
/// than a rolling window (it is a PUBLIC input of every proof).
fn fully_hidden_policy(revoked: bool) -> RevocationPolicy {
    RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION)
        .with_snapshot(hidden_snapshot(revoked))
        .with_hidden_index_depth(HIDDEN_DEPTH)
        .with_accepted_set_depth(FH_SET_DEPTH)
        .with_min_version(FIXTURE_STATUS_VERSION)
}

/// A FULLY-HIDDEN `RevocationStatus`: no list IRI, no index, no version -- only the
/// two hiding commitments the issuer signed.
fn fixture_revocation_fully_hidden(ref_commitment: &Fr, index_commitment: &Fr) -> RevocationStatus {
    RevocationStatus::fully_hidden(ref_commitment, index_commitment)
}

/// A salt- AND FULLY-COMMITTED-STATUS-bound attestation: the issuer signs
/// `(commitment, salt, status_ref_fully_committed_digest(ref_commitment,
/// index_commitment))` -- a digest folding NEITHER a clear list id NOR a clear
/// version, so neither appears in any signed object or disclosed field.
fn attest_with_status_fully_hidden(
    commitment: Fr,
    salt: Fr,
    ref_commitment: &Fr,
    index_commitment: &Fr,
    sk: &SecretKey,
) -> CommitmentAttestation {
    let status_ref =
        sparq_zk::sig::status_ref_fully_committed_digest(ref_commitment, index_commitment);
    CommitmentAttestation {
        commitment: FieldHex::from_field(&commitment),
        issuer_public_key: public_key_to_hex(&sk.public_key()),
        signature: sk.sign_presentation_with_status_and_scheme(
            &commitment,
            &salt,
            &status_ref,
            &string_canonical_scheme(),
        ),
        cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().to_string(),
        salt: Some(FieldHex::from_field(&salt)),
        status: Some(AttestedStatusRef::fully_hidden(ref_commitment, index_commitment)),
        holder: None,
    }
}

/// Attach fully-hidden attestations for every scan commitment, disclosing `sk` in K.
fn attest_all_fully_hidden(
    m: &mut ProofManifest,
    sk: &SecretKey,
    salt: Fr,
    ref_commitment: &Fr,
    index_commitment: &Fr,
) {
    let pk_hex = public_key_to_hex(&sk.public_key());
    let mut seen = std::collections::BTreeSet::new();
    for c in scan_commitments(m) {
        let key = sparq_zk::field::field_to_hex(&c);
        if seen.insert(key) {
            m.commitment_attestations.push(attest_with_status_fully_hidden(
                c,
                salt,
                ref_commitment,
                index_commitment,
                sk,
            ));
        }
    }
    if !m.key_set.contains(&pk_hex) {
        m.key_set.push(pk_hex);
    }
}

/// Build a complete, attested age-scan manifest carrying a FULLY-HIDDEN reference.
/// Mirrors `hidden_scan_manifest`, but the attestation binds the fully-committed
/// digest and the disclosed reference withholds the IRI + version as well.
fn fully_hidden_scan_manifest(
    prover: &CircuitProver,
    tag: &str,
    challenge_hex: &str,
) -> (ProofManifest, Fr) {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex(challenge_hex.into());
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None,
    )
    .unwrap();
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).unwrap();
    let rc = fixture_ref_commitment();
    let ic = fixture_index_commitment();
    let mut manifest = ProofManifest {
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        revocation: Some(fixture_revocation_fully_hidden(&rc, &ic)),
        // NOTE: no status_snapshots -- a fully-hidden presentation cannot disclose
        // one without naming (list, version), which is exactly what it hides.
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        fully_hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };
    attest_all_fully_hidden(&mut manifest, &test_issuer_sk(1), salt, &rc, &ic);
    (manifest, salt)
}

/// Prove `revoke_hidden_ref_d10_a4` for the fixture credential against `policy`'s
/// accepted set, returning the assembled [`FullyHiddenRevocation`] manifest field.
fn prove_fully_hidden_revocation(
    prover: &CircuitProver,
    policy: &RevocationPolicy,
    snapshot: &StatusListSnapshot,
    index: u64,
    challenge: &Fr,
    tag: &str,
) -> FullyHiddenRevocation {
    let entries = policy.accepted_entries().expect("policy derives accepted entries");
    let witness = hidden_ref_witness(&entries, FH_SET_DEPTH, snapshot, HIDDEN_DEPTH, index)
        .expect("the fixture (list, version) is a curated accepted-set member");
    let rc = fixture_ref_commitment();
    let ic = sparq_zk::sig::status_index_commitment(index, &fixture_blinding());
    let anchor = policy.accepted_set_root().expect("policy derives the accepted-set root");
    let list_id = sparq_zk::sig::status_list_id_to_field(&snapshot.status_list);
    let toml = revoke_hidden_ref_prover_toml(
        challenge,
        &rc,
        &ic,
        &anchor,
        policy.min_version(),
        &list_id,
        snapshot.version,
        &fixture_ref_blinding(),
        index,
        &fixture_blinding(),
        &witness,
    );
    let id = CircuitId::RevokeHiddenRef { depth: HIDDEN_DEPTH, set_depth: FH_SET_DEPTH };
    let out = scratch(tag);
    let art = prover
        .prove_in(&id, &toml, &out, tag)
        .expect("fully-hidden revocation prove succeeds");
    FullyHiddenRevocation {
        depth: HIDDEN_DEPTH,
        set_depth: FH_SET_DEPTH,
        ref_commitment: FieldHex::from_field(&rc),
        index_commitment: FieldHex::from_field(&ic),
        accepted_set_root: FieldHex::from_field(&anchor),
        min_version: policy.min_version(),
        proof_hex: encode_artifacts(&art),
    }
}

/// HAPPY PATH (real bb prove + verify). A fully-hidden presentation VERIFIES, and
/// the manifest JSON discloses NEITHER the status-list IRI, NOR the version, NOR
/// the index, NOR any status snapshot.
///
/// This is also the EMPIRICAL ANCHOR for the public-input layout that
/// `bind_fully_hidden_revocation` reconstructs by hand: five 32-byte BE field
/// words in `main()` declaration order, with the `u64` `min_version` serialized as
/// a field element like every other input. A field-order / arity / integer-encoding
/// slip in the reconstruction fails here.
#[test]
#[ignore = "slow: full bb prove of a scan + a fully-hidden revocation proof"]
fn full_manifest_fully_hidden_revocation() {
    let Some(live) = support::gate("full_manifest_fully_hidden_revocation", &["nargo", "bb"])
    else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let (mut manifest, _salt) = fully_hidden_scan_manifest(&prover, "fh_scan", "0x2a");
    let policy = fully_hidden_policy(false);
    manifest.fully_hidden_revocation = Some(prove_fully_hidden_revocation(
        &prover,
        &policy,
        &hidden_snapshot(false),
        FIXTURE_STATUS_INDEX,
        &Fr::from(0x2au64),
        "fh_revoke",
    ));

    // DISCLOSURE FLOOR: the serialized manifest must not name the list, the
    // version, or the index anywhere.
    let json = manifest.to_json().unwrap();
    assert!(
        !json.contains(FIXTURE_STATUS_LIST),
        "a fully-hidden presentation must not disclose the status-list IRI:\n{json}"
    );
    assert!(
        !json.contains("\"status_list\""),
        "a fully-hidden presentation must not carry a status_list field"
    );
    assert!(
        !json.contains("\"version\""),
        "a fully-hidden presentation must not carry a version field"
    );
    assert!(
        !json.contains("\"index\""),
        "a fully-hidden presentation must not carry a clear index field"
    );

    verify_manifest(
        &manifest,
        &prover,
        &scratch("fh_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &policy,
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("a well-formed fully-hidden revocation presentation verifies");
    support::complete(live);
}

/// A REVOKED credential cannot even PRODUCE the proof: the in-circuit `bit == 0`
/// assertion is unsatisfiable. The liveness fact is cryptographic, not advisory.
#[test]
#[ignore = "requires pinned nargo and bb; executes honest and revoked fully-hidden witnesses"]
fn fully_hidden_revocation_revoked_credential_unprovable() {
    use sparq_zk_compose::driver::DriverError;
    let Some(live) = support::gate(
        "fully_hidden_revocation_revoked_credential_unprovable",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let policy = fully_hidden_policy(true); // authoritative snapshot has the bit SET
    let snapshot = hidden_snapshot(true);
    let entries = policy.accepted_entries().expect("entries");
    let witness = hidden_ref_witness(&entries, FH_SET_DEPTH, &snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX)
        .expect("witness");
    let rc = fixture_ref_commitment();
    let ic = fixture_index_commitment();
    let anchor = policy.accepted_set_root().expect("anchor");
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    let honest_policy = fully_hidden_policy(false);
    let honest_snapshot = hidden_snapshot(false);
    let honest_entries = honest_policy.accepted_entries().expect("honest entries");
    let honest_witness = hidden_ref_witness(
        &honest_entries, FH_SET_DEPTH, &honest_snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX,
    ).expect("honest witness");
    assert_eq!(honest_witness.merkle.bit, Fr::from(0u64), "honest index has bit unset");
    assert_eq!(witness.merkle.bit, Fr::from(1u64), "revoked index has bit set");
    let honest_anchor = honest_policy.accepted_set_root().expect("honest anchor");
    let honest_toml = revoke_hidden_ref_prover_toml(
        &Fr::from(0x2au64), &rc, &ic, &honest_anchor, honest_policy.min_version(),
        &list_id, FIXTURE_STATUS_VERSION, &fixture_ref_blinding(),
        FIXTURE_STATUS_INDEX, &fixture_blinding(), &honest_witness,
    );
    let honest_id = CircuitId::RevokeHiddenRef { depth: HIDDEN_DEPTH, set_depth: FH_SET_DEPTH };
    prover.compile(&honest_id).expect("fully-hidden revocation member compiles");
    let control = prover.gen_witness_tagged(&honest_id, &honest_toml, "fh_revoked_control")
        .expect("honest unrevoked fully-hidden witness executes");
    assert!(control.is_file(), "honest fully-hidden assignment must produce a witness");
    let toml = revoke_hidden_ref_prover_toml(
        &Fr::from(0x2au64), &rc, &ic, &anchor, policy.min_version(),
        &list_id, FIXTURE_STATUS_VERSION, &fixture_ref_blinding(),
        FIXTURE_STATUS_INDEX, &fixture_blinding(), &witness,
    );
    let id = CircuitId::RevokeHiddenRef { depth: HIDDEN_DEPTH, set_depth: FH_SET_DEPTH };
    assert_eq!(id, honest_id, "control and revoked credential must use the same member");
    // The revoked snapshot has matching ref opening, fresh version and accepted-set path;
    // revoke_hidden_ref_check then fails at revoke_unset_check_committed's bit-unset assert.
    match prover.gen_witness_tagged(&id, &toml, "fh_revoked") {
        Err(DriverError::Tool { tool, stderr }) => assert!(
            tool == "nargo execute"
                && stderr.contains("credential is revoked: status bit is set"),
            "revoked credential must fail the bit-unset constraint, got {tool}: {stderr}"
        ),
        other => panic!("expected the revoked-status-bit diagnostic, got {other:?}"),
    }
    support::complete(live);
}

/// FORGED ANCHOR: a prover proves membership in its OWN accepted set (one whose
/// single entry is an all-active forged list) and declares that root. The verifier
/// rebuilds the anchor from ITS OWN curated policy and rejects -- the liveness fact
/// must bind to the relying party's authenticated bytes, exactly as on the
/// committed-index path. This is the sq-kndw analogue of
/// `hidden_revocation_forged_root_rejected`.
#[test]
#[ignore = "slow: full bb prove of a scan + a forged-anchor fully-hidden proof"]
fn fully_hidden_revocation_forged_anchor_rejected() {
    let Some(live) = support::gate(
        "fully_hidden_revocation_forged_anchor_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let (mut manifest, _salt) = fully_hidden_scan_manifest(&prover, "fh_scan_forge", "0x2a");
    // The prover's OWN policy over a FORGED all-active status list -- same (list,
    // version), different bits, hence a different status-list root and a different
    // accepted-set root.
    let forged_snapshot = StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits: vec![0u8; 128],
    };
    let forged_policy = RevocationPolicy::accept_version(FIXTURE_STATUS_VERSION)
        .with_snapshot(forged_snapshot.clone())
        .with_hidden_index_depth(HIDDEN_DEPTH)
        .with_accepted_set_depth(FH_SET_DEPTH)
        .with_min_version(FIXTURE_STATUS_VERSION);
    let honest_policy = fully_hidden_policy(false);
    assert_ne!(
        forged_policy.accepted_set_root().unwrap(),
        honest_policy.accepted_set_root().unwrap(),
        "the forged accepted set must have a different root than the authoritative one"
    );
    manifest.fully_hidden_revocation = Some(prove_fully_hidden_revocation(
        &prover, &forged_policy, &forged_snapshot, FIXTURE_STATUS_INDEX,
        &Fr::from(0x2au64), "fh_forge",
    ));
    match verify_manifest(
        &manifest,
        &prover,
        &scratch("fh_verify_forge"),
        &trusted_k(&test_issuer_sk(1)),
        &honest_policy,
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::FullyHiddenRevocationAnchorMismatch) => {}
        other => panic!(
            "a forged-anchor fully-hidden proof must be FullyHiddenRevocationAnchorMismatch, got {other:?}"
        ),
    }
    support::complete(live);
}

/// RE-BLINDING ENFORCEMENT (design sec 4, the single most important operational
/// requirement). Two presentations under DIFFERENT verifier nonces but the SAME
/// (ref_commitment, index_commitment) pair -- i.e. a holder that did NOT re-blind
/// -- are rejected on the second, against a shared single-use store. Without this
/// the pair is a perfect cross-presentation correlation handle and the whole mode
/// buys nothing.
#[test]
#[ignore = "slow: two full bb proves of a scan + fully-hidden revocation proof"]
fn fully_hidden_revocation_linkage_reuse_rejected() {
    let Some(live) = support::gate(
        "fully_hidden_revocation_linkage_reuse_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let policy = fully_hidden_policy(false);
    let seen = InMemorySeenNonces::new();
    let verify_under = |challenge_hex: &str, tag: &str| {
        let (mut manifest, _salt) =
            fully_hidden_scan_manifest(&prover, &format!("{tag}_scan"), challenge_hex);
        let challenge = FieldHex(challenge_hex.into()).to_field().unwrap();
        manifest.fully_hidden_revocation = Some(prove_fully_hidden_revocation(
            &prover, &policy, &hidden_snapshot(false), FIXTURE_STATUS_INDEX, &challenge, tag,
        ));
        verify_manifest(
            &manifest,
            &prover,
            &scratch(&format!("{tag}_verify")),
            &trusted_k(&test_issuer_sk(1)),
            &policy,
            &HolderRegistry::empty(),
            &HolderBindingPolicy::allow_bearer(),
            &EntailmentPolicy::simple_only(),
            &nonce_for(challenge_hex),
            &seen,
        )
    };
    verify_under("0x2a", "fh_link1").expect("the first presentation verifies");
    match verify_under("0x2b", "fh_link2") {
        Err(CheckError::FullyHiddenRevocationLinkageReplay) => {}
        other => panic!(
            "re-presenting the SAME (ref_commitment, index_commitment) pair under a fresh nonce must be FullyHiddenRevocationLinkageReplay (the holder must re-blind), got {other:?}"
        ),
    }
    support::complete(live);
}

// --- structural (no bb) fully-hidden gates --------------------------------

/// A minimal fully-hidden manifest with an unattested, empty scan -- enough to
/// reach the structural revocation gates without proving.
fn fh_structural_manifest(rev: RevocationStatus) -> ProofManifest {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let sk = test_issuer_sk(1);
    let rc = fixture_ref_commitment();
    let ic = fixture_index_commitment();
    let mut m = ProofManifest {
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(rev),
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        fully_hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };
    attest_all_fully_hidden(&mut m, &sk, salt, &rc, &ic);
    m
}

/// FAIL-CLOSED, never-skip-revocation: a FULLY-HIDDEN reference with a valid
/// attestation but NO `fully_hidden_revocation` proof is REJECTED. That mode moves
/// the entire liveness decision into the proof, so accepting without it would
/// leave revocation unchecked.
#[test]
fn fully_hidden_reference_without_proof_rejected() {
    let m = fh_structural_manifest(RevocationStatus::fully_hidden(
        &fixture_ref_commitment(),
        &fixture_index_commitment(),
    ));
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fully_hidden_policy(false)) {
        Err(CheckError::FullyHiddenRevocationRequired) => {}
        other => panic!(
            "a fully-hidden reference without its proof must be FullyHiddenRevocationRequired, got {other:?}"
        ),
    }
}

/// A fully-hidden reference that ALSO discloses the clear list IRI (or version, or
/// index) is a malformed mode: the fully-committed digest does not cover those
/// fields, so they would be unbound prover metadata. Rejected.
#[test]
fn fully_hidden_reference_with_disclosed_clear_fields_rejected() {
    let rc = fixture_ref_commitment();
    let ic = fixture_index_commitment();
    for (label, rev) in [
        (
            "list IRI disclosed",
            RevocationStatus {
                status_list: Some(FIXTURE_STATUS_LIST.to_string()),
                index: None,
                version: None,
                index_commitment: Some(FieldHex::from_field(&ic)),
                ref_commitment: Some(FieldHex::from_field(&rc)),
            },
        ),
        (
            "version disclosed",
            RevocationStatus {
                status_list: None,
                index: None,
                version: Some(FIXTURE_STATUS_VERSION),
                index_commitment: Some(FieldHex::from_field(&ic)),
                ref_commitment: Some(FieldHex::from_field(&rc)),
            },
        ),
        (
            "clear index disclosed",
            RevocationStatus {
                status_list: None,
                index: Some(FIXTURE_STATUS_INDEX),
                version: None,
                index_commitment: Some(FieldHex::from_field(&ic)),
                ref_commitment: Some(FieldHex::from_field(&rc)),
            },
        ),
    ] {
        let m = fh_structural_manifest(rev);
        match prefilter_manifest_structure(
            &m,
            &trusted_k(&test_issuer_sk(1)),
            &fully_hidden_policy(false),
        ) {
            Err(CheckError::RevocationReferenceModeInvalid { .. }) => {}
            other => panic!(
                "a fully-hidden reference with {label} must be RevocationReferenceModeInvalid, got {other:?}"
            ),
        }
    }
}

/// DISCLOSURE FLOOR: a fully-hidden presentation that ALSO attaches a status-list
/// snapshot is REJECTED. The snapshot names its `(status_list, version)` in the
/// clear -- exactly what the mode hides -- so a buggy holder implementation cannot
/// silently leak the credential's list + epoch by attaching one "for completeness".
#[test]
fn fully_hidden_reference_with_prover_snapshot_rejected() {
    let mut m = fh_structural_manifest(RevocationStatus::fully_hidden(
        &fixture_ref_commitment(),
        &fixture_index_commitment(),
    ));
    m.fully_hidden_revocation = Some(FullyHiddenRevocation {
        depth: HIDDEN_DEPTH,
        set_depth: FH_SET_DEPTH,
        ref_commitment: FieldHex::from_field(&fixture_ref_commitment()),
        index_commitment: FieldHex::from_field(&fixture_index_commitment()),
        accepted_set_root: FieldHex::from_field(
            &fully_hidden_policy(false).accepted_set_root().unwrap(),
        ),
        min_version: FIXTURE_STATUS_VERSION,
        proof_hex: String::new(),
    });
    m.status_snapshots = vec![hidden_snapshot(false)];
    match prefilter_manifest_structure(
        &m,
        &trusted_k(&test_issuer_sk(1)),
        &fully_hidden_policy(false),
    ) {
        Err(CheckError::FullyHiddenRevocationSnapshotDisclosed) => {}
        other => panic!(
            "a fully-hidden presentation carrying a prover snapshot must be FullyHiddenRevocationSnapshotDisclosed, got {other:?}"
        ),
    }
}

/// A `fully_hidden_revocation` proof attached to a NON-fully-hidden reference has
/// no issuer-signed commitments to cross-bind to. Rejected rather than ignored.
#[test]
fn fully_hidden_proof_without_fully_hidden_reference_rejected() {
    let ic = fixture_index_commitment();
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");
    let mut m = ProofManifest {
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation_committed(&ic)),
        status_snapshots: vec![],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        fully_hidden_revocation: Some(FullyHiddenRevocation {
            depth: HIDDEN_DEPTH,
            set_depth: FH_SET_DEPTH,
            ref_commitment: FieldHex::from_field(&fixture_ref_commitment()),
            index_commitment: FieldHex::from_field(&ic),
            accepted_set_root: FieldHex::from_field(&Fr::from(0u64)),
            min_version: FIXTURE_STATUS_VERSION,
            proof_hex: String::new(),
        }),
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };
    attest_all_committed(&mut m, &test_issuer_sk(1), salt, &ic);
    match prefilter_manifest_structure(&m, &trusted_k(&test_issuer_sk(1)), &fully_hidden_policy(false)) {
        Err(CheckError::FullyHiddenRevocationUnbound) => {}
        other => panic!(
            "a fully-hidden proof without a fully-hidden reference must be FullyHiddenRevocationUnbound, got {other:?}"
        ),
    }
}

/// `derive_revoke_hidden_ref_id` is EXACT-match against the compiled family: an
/// uncompiled `(depth, set_depth)` derives `None` (fail-closed, no wrong bucket),
/// and the compiled one names the on-disk package.
#[test]
fn revoke_hidden_ref_member_family_is_exact_match() {
    use sparq_zk_compose::build::derive_revoke_hidden_ref_id;
    assert_eq!(
        derive_revoke_hidden_ref_id(HIDDEN_DEPTH, FH_SET_DEPTH),
        Some(CircuitId::RevokeHiddenRef { depth: HIDDEN_DEPTH, set_depth: FH_SET_DEPTH })
    );
    assert_eq!(
        CircuitId::RevokeHiddenRef { depth: 10, set_depth: 4 }.package().unwrap(),
        "revoke_hidden_ref_d10_a4"
    );
    for (d, a) in [(10u32, 5u32), (9, 4), (17, 4), (0, 0)] {
        assert_eq!(
            derive_revoke_hidden_ref_id(d, a),
            None,
            "an uncompiled ({d}, {a}) member must derive None, never a wrong bucket"
        );
    }
}

/// The prover's `hidden_ref_witness` FOLDS to the relying party's accepted-set
/// anchor -- the host-side half of the in-circuit membership relation. And it is
/// FAIL-CLOSED on the three ways it can be inconsistent.
#[test]
fn hidden_ref_witness_folds_to_the_policy_anchor_and_fails_closed() {
    let policy = fully_hidden_policy(false);
    let entries = policy.accepted_entries().expect("entries");
    let snapshot = hidden_snapshot(false);
    let w = hidden_ref_witness(&entries, FH_SET_DEPTH, &snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX)
        .expect("the fixture (list, version) is a curated member");

    // Re-fold the accepted-set path exactly as the circuit does and require the
    // relying party's anchor.
    let leaf = sparq_zk::sig::accepted_status_leaf(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_VERSION,
        &w.status_list_root,
    );
    let mut node = leaf;
    let mut pos = w.set_index;
    for sib in &w.set_siblings {
        node = if pos & 1 == 1 {
            sparq_zk::poseidon2::hash(&[*sib, node])
        } else {
            sparq_zk::poseidon2::hash(&[node, *sib])
        };
        pos >>= 1;
    }
    assert_eq!(
        node,
        accepted_set_root(&entries, FH_SET_DEPTH).unwrap(),
        "the prover's membership path must fold to the relying party's accepted-set root"
    );
    assert_eq!(
        node,
        policy.accepted_set_root().unwrap(),
        "and that root must be the policy's own derived anchor"
    );

    // FAIL-CLOSED (a): a (list, version) that is not a curated member.
    let stranger = StatusListSnapshot {
        status_list: "http://ex/status/other".to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits: vec![0u8],
    };
    assert_eq!(
        hidden_ref_witness(&entries, FH_SET_DEPTH, &stranger, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX),
        None,
        "a non-member (list, version) must not yield a witness"
    );
    // FAIL-CLOSED (b): the prover's bitstring disagrees with the entry's root.
    let divergent = StatusListSnapshot {
        status_list: FIXTURE_STATUS_LIST.to_string(),
        version: FIXTURE_STATUS_VERSION,
        bits: vec![0u8; 128],
    };
    assert_eq!(
        hidden_ref_witness(&entries, FH_SET_DEPTH, &divergent, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX),
        None,
        "a snapshot whose root disagrees with the accepted entry must not yield a witness"
    );
    // FAIL-CLOSED (c): an out-of-range index.
    assert_eq!(
        hidden_ref_witness(&entries, FH_SET_DEPTH, &snapshot, HIDDEN_DEPTH, 1u64 << HIDDEN_DEPTH),
        None,
        "an out-of-range index must not yield a witness"
    );
}

/// The `Prover.toml` renderer emits EXACTLY the member's parameter names in
/// `main()` DECLARATION order -- the order the verifier reconstructs public inputs
/// in. A reorder here is a silent verification break, so it is pinned.
#[test]
fn revoke_hidden_ref_prover_toml_shape_matches_main_declaration_order() {
    let policy = fully_hidden_policy(false);
    let entries = policy.accepted_entries().expect("entries");
    let snapshot = hidden_snapshot(false);
    let w = hidden_ref_witness(&entries, FH_SET_DEPTH, &snapshot, HIDDEN_DEPTH, FIXTURE_STATUS_INDEX)
        .expect("witness");
    let toml = revoke_hidden_ref_prover_toml(
        &Fr::from(0x2au64),
        &fixture_ref_commitment(),
        &fixture_index_commitment(),
        &policy.accepted_set_root().unwrap(),
        policy.min_version(),
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_VERSION,
        &fixture_ref_blinding(),
        FIXTURE_STATUS_INDEX,
        &fixture_blinding(),
        &w,
    );
    let keys: Vec<&str> = toml
        .lines()
        .filter_map(|l| l.split('=').next())
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .collect();
    assert_eq!(
        keys,
        vec![
            // public, in main() declaration order
            "challenge", "ref_commitment", "index_commitment", "accepted_set_root", "min_version",
            // private
            "list_id", "version", "ref_blinding", "status_list_root", "set_index", "set_siblings",
            "index", "bit", "blinding", "siblings",
        ],
        "Prover.toml key order must match revoke_hidden_ref_d10_a4/src/main.nr"
    );
    // The two integer-typed inputs are rendered as decimal strings (the form nargo
    // parses for integer types), not 0x-hex.
    assert!(toml.contains(&format!("min_version = \"{}\"\n", FIXTURE_STATUS_VERSION)));
    assert!(toml.contains(&format!("version = \"{}\"\n", FIXTURE_STATUS_VERSION)));
    // The status-list root is PRIVATE -- it must appear as a witness, never as a
    // public input line.
    assert!(toml.contains("status_list_root = "));
}

/// `with_min_version` is ONE floor: it drives `min_version()`, the freshness
/// window, AND the accepted-set curation together, so the clear path, the anchor,
/// and the circuit's public input can never disagree.
#[test]
fn explicit_min_version_drives_freshness_and_curation_together() {
    let base = RevocationPolicy::up_to(10, 5)
        .with_snapshot(StatusListSnapshot {
            status_list: FIXTURE_STATUS_LIST.to_string(),
            version: 6,
            bits: vec![0u8],
        })
        .with_hidden_index_depth(HIDDEN_DEPTH)
        .with_accepted_set_depth(FH_SET_DEPTH);
    assert_eq!(base.min_version(), 5, "derived floor is now - window");
    assert_eq!(
        base.accepted_entries().unwrap().len(),
        1,
        "version 6 is inside [5, 10] so it is curated in"
    );
    // Raising the floor above the snapshot's version curates it OUT — and the
    // anchor changes with it, so a proof against the old anchor cannot verify.
    let tightened = base.clone().with_min_version(7);
    assert_eq!(tightened.min_version(), 7);
    assert!(
        tightened.accepted_entries().unwrap().is_empty(),
        "version 6 is below the explicit floor 7, so it must be curated OUT"
    );
    assert_ne!(
        base.accepted_set_root(),
        tightened.accepted_set_root(),
        "curating an entry out must change the published anchor"
    );
}

// ===========================================================================
// sq-z9l: HIDDEN-ISSUER ATTESTATION (in-circuit Schnorr-over-
// Baby-JubJub + hidden-key set membership). The privacy upgrade over the
// clear-key bind_issuer_attestations: prove a scan-covering commitment was
// signed by SOME issuer in the committed key set K, WITHOUT disclosing which.
// The proof's PUBLIC inputs are (challenge, m, key_set_root) only -- the issuer
// key, the signature, and the membership index are PRIVATE. The verifier binds
// key_set_root to its OWN authoritative KeySet (canonical order) and m to the
// recomputed issuer-signed message. The depth-4 hidden_issuer_d4 member covers
// up to 16 issuers. The clear-key path is unchanged (no soundness regression).
// ===========================================================================

/// The hidden-issuer Merkle depth the fixtures use (matches hidden_issuer_d4).
const HI_DEPTH: u32 = 4;

/// The depth for key sets that don't fit into [`HI_DEPTH`] (matches hidden_issuer_d10).
const HI_DEPTH_LARGE: u32 = 10;

/// The smallest compiled depth whose tree holds `keys` issuers.
fn hi_depth_for(keys: usize) -> u32 {
    if keys <= 1 << HI_DEPTH {
        HI_DEPTH
    } else {
        HI_DEPTH_LARGE
    }
}

/// A key set K of 4 trusted issuers (seeds 1, 5, 6, 7), the relying party's
/// EXTERNAL trust anchor, with the hidden-issuer path enabled at depth 4. The
/// signing issuer (seed 1, the fixture issuer attest_all uses) is one member; the
/// proof hides WHICH of the 4 signed.
fn hi_keyset() -> KeySet {
    KeySet::from_hex_keys([
        public_key_to_hex(&test_issuer_sk(1).public_key()),
        public_key_to_hex(&test_issuer_sk(5).public_key()),
        public_key_to_hex(&test_issuer_sk(6).public_key()),
        public_key_to_hex(&test_issuer_sk(7).public_key()),
    ])
    .with_hidden_issuer_depth(HI_DEPTH)
}

/// Build a complete, attested age-scan manifest (no FILTER) carrying an
/// issuer-bound, fresh, non-revoked clear reference, signed by `signer_sk`.
/// Returns (manifest, the single commitment Fr, salt). Mirrors hidden_scan_manifest
/// but lets the caller choose the signing issuer (so a hidden-issuer proof under a
/// chosen in-set or out-of-set key can be attached).
fn hi_scan_manifest(prover: &CircuitProver, signer_sk: &SecretKey, tag: &str) -> (ProofManifest, Fr, Fr) {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let c = commit.commitment; // the single per-graph commitment C(G)
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) = prover_toml_for(&scan.inputs, &challenge, &scan.witness.counts, &scan.witness.enc, &[], None, None).unwrap();
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).unwrap();
    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut manifest, signer_sk, salt);
    (manifest, c, salt)
}

/// The issuer-signed status-bound message for `commitment` + `salt` (the SAME
/// message the clear path and the circuit bind).
fn hi_message(commitment: &Fr, salt: &Fr) -> Fr {
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    let status_ref = sparq_zk::sig::status_ref_digest(&list_id, FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION);
    sparq_zk::sig::presentation_message_with_status_and_scheme(
        commitment,
        salt,
        &status_ref,
        &string_canonical_scheme(),
    )
}

/// The LEGACY method-UNBOUND (`ZKSIG_C3`) counterpart of [`hi_message`] -- the
/// message a credential issued before the method-bound shapes existed carries.
/// Used only by the test whose SUBJECT is the method policy's treatment of such
/// a credential.
fn hi_message_unbound(commitment: &Fr, salt: &Fr) -> Fr {
    let list_id = sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST);
    let status_ref = sparq_zk::sig::status_ref_digest(&list_id, FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION);
    sparq_zk::sig::commitment_message_with_status(commitment, salt, &status_ref)
}

/// Prove the hidden_issuer circuit that fits the key set: `signer_sk` signed `m` (the status-bound
/// message over `commitment`/`salt`; METHOD-BOUND unless `method_bound` is
/// false, which selects the legacy unbound message); membership is proved against the tree of
/// `keyset`. `keyset` MUST be the canonical-order key set both prover and verifier
/// use; the signer's index is its position there. Returns the assembled manifest
/// field. (For the out-of-set test, the signer is NOT in `keyset` and we must
/// supply SOME index/path; we use index 0's path -- which cannot fold to the root
/// for a non-member key, the rejection under test.)
#[allow(clippy::too_many_arguments)] // test helper threading the full witness
fn prove_hidden_issuer(
    prover: &CircuitProver,
    keyset: &KeySet,
    keys_in_order: &[SecretKey],
    signer_sk: &SecretKey,
    signer_index: u64,
    commitment: &Fr,
    salt: &Fr,
    challenge: &Fr,
    method_bound: bool,
    tag: &str,
) -> HiddenIssuerAttestation {
    let status_ref = sparq_zk::sig::status_ref_digest(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_INDEX,
        FIXTURE_STATUS_VERSION,
    );
    let (m, sig_hex) = if method_bound {
        (
            hi_message(commitment, salt),
            signer_sk.sign_presentation_with_status_and_scheme(
                commitment,
                salt,
                &status_ref,
                &string_canonical_scheme(),
            ),
        )
    } else {
        (
            hi_message_unbound(commitment, salt),
            // Legacy unbound attestation fixture retained for negative tests.
            signer_sk.sign_commitment_with_status(commitment, salt, &status_ref),
        )
    };
    let sig = sparq_zk::sig::signature_from_hex(&sig_hex).unwrap();
    let schnorr = sparq_zk::sig::in_circuit_witness(&signer_sk.public_key(), &m, &sig).unwrap();
    let pks: Vec<_> = keys_in_order.iter().map(|s| s.public_key()).collect();
    let depth = hi_depth_for(pks.len());
    let root = key_set_root(&pks, depth).expect("root");
    let siblings = key_membership_witness(&pks, depth, signer_index).expect("path");
    let witness = HiddenIssuerWitness { schnorr, index: signer_index, siblings };
    let toml = hidden_issuer_prover_toml(challenge, &m, &root, &witness);
    let id = CircuitId::HiddenIssuer { depth };
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).expect("hidden-issuer prove succeeds");
    // The public root we ATTACH is the verifier's authoritative root (the keyset
    // the verifier trusts); for the in-set case this equals `root`.
    let auth_root = keyset.hidden_issuer_root(depth).expect("auth root");
    HiddenIssuerAttestation {
        commitment: FieldHex::from_field(commitment),
        depth,
        key_set_root: FieldHex::from_field(&auth_root),
        message: FieldHex::from_field(&m),
        // sq-xxg: carry the salt so this attestation is self-contained
        // and usable on the HIDDEN-ONLY path (no clear attestation to read it from).
        salt: Some(FieldHex::from_field(salt)),
        proof_hex: encode_artifacts(&art),
    }
}

/// The trusted issuers in the KeySet's canonical (sorted-hex) order, as SecretKeys.
/// Both the prover (membership path) and the verifier (authoritative root) commit
/// K in this order, so the index/path/root agree.
fn hi_canonical_signers() -> Vec<SecretKey> {
    canonical_signers(&[1, 5, 6, 7])
}

/// The secret keys of `seeds`, in the order of a `KeySet`: sorted by normalized hex.
fn canonical_signers(seeds: &[u64]) -> Vec<SecretKey> {
    let mut seeds: Vec<(String, u64)> = seeds
        .iter()
        .map(|s| {
            let hex = public_key_to_hex(&test_issuer_sk(*s).public_key());
            (hex.strip_prefix("0x").unwrap_or(&hex).to_ascii_lowercase(), *s)
        })
        .collect();
    seeds.sort();
    seeds.into_iter().map(|(_, s)| test_issuer_sk(s)).collect()
}

/// HAPPY PATH: a valid signature by an IN-SET issuer verifies end-to-end, and the
/// proof's public inputs are exactly (challenge, m, key_set_root) -- the issuer
/// KEY is NOT among them (privacy goal: WHICH issuer is hidden).
#[test]
#[ignore = "slow: full bb prove of a scan + the hidden-issuer member"]
fn hidden_issuer_in_set_verifies_and_key_is_private() {
    let Some(live) = support::gate(
        "hidden_issuer_in_set_verifies_and_key_is_private",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1); // the fixture issuer, a member of K
    let (mut manifest, c, salt) = hi_scan_manifest(&prover, &signer, "hi_scan_ok");
    let challenge = Fr::from(0x2au64);
    let keyset = hi_keyset();
    let signers = hi_canonical_signers();
    let signer_hex = public_key_to_hex(&signer.public_key());
    let signer_index = keyset.member_index(&signer_hex).expect("signer in K") as u64;

    let hidden = prove_hidden_issuer(
        &prover, &keyset, &signers, &signer, signer_index, &c, &salt, &challenge, true, "hi_ok",
    );

    // --- KEY-NOT-DISCLOSED assertion (the privacy goal). ---
    // The bb public_inputs blob is exactly three 32-byte words: challenge, m,
    // key_set_root. The issuer pk coordinates appear in NONE of them.
    use sparq_zk::field::field_to_be_bytes_32;
    let blob = {
        let bytes = (0..hidden.proof_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hidden.proof_hex[i..i + 2], 16).unwrap())
            .collect::<Vec<u8>>();
        let plen = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let pi_off = 4 + plen;
        let pilen = u32::from_be_bytes([bytes[pi_off], bytes[pi_off + 1], bytes[pi_off + 2], bytes[pi_off + 3]]) as usize;
        bytes[pi_off + 4..pi_off + 4 + pilen].to_vec()
    };
    assert_eq!(blob.len(), 96, "hidden-issuer public inputs = (challenge, m, key_set_root) = 3 words; the issuer key is NOT public");
    let (pkx, pky) = signer.public_key().coords().unwrap();
    let pkx_w = field_to_be_bytes_32(&pkx);
    let pky_w = field_to_be_bytes_32(&pky);
    for w in blob.chunks(32) {
        assert_ne!(w, &pkx_w[..], "issuer pk.x must NOT be a public input");
        assert_ne!(w, &pky_w[..], "issuer pk.y must NOT be a public input");
    }

    manifest.hidden_issuer_attestations = vec![hidden];
    verify_manifest(
        &manifest, &prover, &scratch("hi_verify_ok"),
        &keyset, &fresh_policy(), &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(), &EntailmentPolicy::simple_only(), &nonce_for("0x2a"), &InMemorySeenNonces::new(),
    )
    .expect("in-set hidden-issuer attestation verifies end-to-end");
    support::complete(live);
}

/// More than 16 trusted issuers: the set doesn't fit into hidden_issuer_d4, and the
/// proof of hidden_issuer_d10 verifies end to end for a signer beyond index 15.
#[test]
#[ignore = "slow: full bb prove of a scan + the hidden-issuer member for 1,024 keys"]
fn hidden_issuer_in_a_set_of_more_than_sixteen_keys_verifies() {
    let Some(live) = support::gate(
        "hidden_issuer_in_a_set_of_more_than_sixteen_keys_verifies",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let seeds: Vec<u64> = (1..=20).collect();
    let signers = canonical_signers(&seeds);
    let trusted = KeySet::from_hex_keys(signers.iter().map(|s| public_key_to_hex(&s.public_key())));
    assert!(trusted.hidden_issuer_root(HI_DEPTH).is_none(), "20 keys don't fit into depth 4");
    let keyset = trusted.clone().with_hidden_issuer_depth(HI_DEPTH_LARGE);
    let signer_index = 17;
    let signer = &signers[signer_index];
    let signer_hex = public_key_to_hex(&signer.public_key());
    assert_eq!(keyset.member_index(&signer_hex), Some(signer_index));

    let prover = CircuitProver::from_crate_root();
    let (mut manifest, c, salt) = hi_scan_manifest(&prover, signer, "hi_large_scan");
    let hidden = prove_hidden_issuer(
        &prover, &keyset, &signers, signer, signer_index as u64, &c, &salt, &Fr::from(0x2au64), true, "hi_large",
    );
    assert_eq!(hidden.depth, HI_DEPTH_LARGE);
    manifest.hidden_issuer_attestations = vec![hidden];
    let verify = |keyset: &KeySet, tag: &str| {
        verify_manifest(
            &manifest, &prover, &scratch(tag),
            keyset, &fresh_policy(), &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(), &EntailmentPolicy::simple_only(), &nonce_for("0x2a"), &InMemorySeenNonces::new(),
        )
    };
    verify(&keyset, "hi_large_ok").expect("the signer is one of 20 trusted issuers");
    // One trusted issuer less gives another root, although the signer is still trusted.
    let others = signers[1..].iter().map(|s| public_key_to_hex(&s.public_key()));
    let smaller = KeySet::from_hex_keys(others).with_hidden_issuer_depth(HI_DEPTH_LARGE);
    verify(&smaller, "hi_large_other_set").expect_err("the proof is about another key set");
    support::complete(live);
}

/// Build a scan manifest with NO clear `commitment_attestations` and NO declared
/// `key_set` (sq-xxg HIDDEN-ONLY): the commitment is attested SOLELY by a
/// hidden-issuer proof attached by the caller. Returns (manifest, commitment, salt).
fn hi_scan_manifest_no_clear_attestation(
    prover: &CircuitProver,
    tag: &str,
) -> (ProofManifest, Fr, Fr) {
    let salt = salt_from_bytes(&[7u8; 32]);
    let commit = commit_triples(&credential_graph(), salt).unwrap();
    let c = commit.commitment;
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let (id, toml) =
        prover_toml_for(&scan.inputs, &challenge, &scan.witness.counts, &scan.witness.enc, &[], None, None).unwrap();
    let out = scratch(tag);
    let art = prover.prove_in(&id, &toml, &out, tag).unwrap();
    let manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],                  // no declared narrowing
        commitment_attestations: vec![],  // NO clear attestation — hidden-only
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        binding: BindingMode::Challenge { challenge },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
        derivation_steps: vec![],
    };
    (manifest, c, salt)
}

/// sq-xxg HAPPY PATH (HIDDEN-ONLY): a presentation that provides ONLY
/// the hidden-issuer proof for a commitment — NO clear `commitment_attestations`
/// entry, NO declared `key_set` — verifies end-to-end. The clear issuer key is
/// ABSENT from the manifest; the commitment is attested solely by the in-circuit
/// "signed by SOME key in K" proof (key_set_root bound to the relying party's
/// authoritative KeySet, m bound to the issuer-signed status message recomputed
/// from the salt carried on the hidden entry). This is the deanonymisation-leak
/// suppression: WHICH issuer signed is never disclosed AND the clear key is gone.
#[test]
#[ignore = "slow: full bb prove of a scan + the hidden-issuer member (sq-xxg hidden-only)"]
fn hidden_issuer_only_verifies_with_clear_key_absent() {
    let Some(live) = support::gate(
        "hidden_issuer_only_verifies_with_clear_key_absent",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1); // a member of K; WHICH is hidden by the proof
    let (mut manifest, c, salt) =
        hi_scan_manifest_no_clear_attestation(&prover, "hi_only_scan");
    let challenge = Fr::from(0x2au64);
    let keyset = hi_keyset();
    let signers = hi_canonical_signers();
    let signer_hex = public_key_to_hex(&signer.public_key());
    let signer_index = keyset.member_index(&signer_hex).expect("signer in K") as u64;

    // Sanity: the manifest carries NO clear attestation and NO declared key_set,
    // so the issuer key is NOT disclosed anywhere in the clear.
    assert!(manifest.commitment_attestations.is_empty(), "no clear attestation");
    assert!(manifest.key_set.is_empty(), "no declared key_set");

    let hidden = prove_hidden_issuer(
        &prover, &keyset, &signers, &signer, signer_index, &c, &salt, &challenge, true, "hi_only",
    );
    // The hidden entry MUST carry the salt so the verifier can recompute m for a
    // hidden-only commitment (no clear attestation to read it from).
    assert!(hidden.salt.is_some(), "hidden-only entry must carry the salt");
    manifest.hidden_issuer_attestations = vec![hidden];

    verify_manifest(
        &manifest, &prover, &scratch("hi_only_verify"),
        &keyset, &fresh_policy(),
        &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(), &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"), &InMemorySeenNonces::new(),
    )
    .expect("hidden-only presentation (clear key absent) verifies end-to-end");

    // The clear issuer key never appears in any disclosed field — the
    // deanonymisation leak is suppressed (not merely hidden in-circuit).
    let signer_hex_norm = signer_hex.strip_prefix("0x").unwrap_or(&signer_hex).to_ascii_lowercase();
    let json = manifest.to_json().unwrap();
    assert!(
        !json.to_ascii_lowercase().contains(&signer_hex_norm),
        "the clear issuer key must not appear anywhere in the hidden-only manifest"
    );
    support::complete(live);
}

/// HIDDEN-ONLY, METHOD POLICY: the manifest's `hidden_issuer_attestations[i].message`
/// is a FREE field, so it has to be held to the candidate set — it is what selects
/// the commitment method the hidden-issuer gate is then required to bind.
///
/// Over the same valid hidden-only proof as the happy path above:
/// - the honest method-UNBOUND message verifies under `admit_unbound`, and is
///   refused with `MethodNotAuthenticated` under the default policy
///   (the credential attests none);
/// - that same message replaced by a value matching NO candidate is refused with
///   `HiddenIssuerMessageMismatch` under BOTH policies, so a declared message
///   outside the candidate set cannot carry a presentation past the policy.
#[test]
#[ignore = "slow: full bb prove of a scan + the hidden-issuer member (hidden-only method policy)"]
fn hidden_issuer_only_message_is_held_to_the_method_policy() {
    use sparq_zk_compose::MethodPolicy;
    let Some(live) = support::gate(
        "hidden_issuer_only_message_is_held_to_the_method_policy",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1);
    let (mut manifest, c, salt) =
        hi_scan_manifest_no_clear_attestation(&prover, "hi_policy_scan");
    let challenge = Fr::from(0x2au64);
    let keyset = hi_keyset();
    let signers = hi_canonical_signers();
    let signer_index = keyset
        .member_index(&public_key_to_hex(&signer.public_key()))
        .expect("signer in K") as u64;
    let hidden = prove_hidden_issuer(
        &prover, &keyset, &signers, &signer, signer_index, &c, &salt, &challenge, false, "hi_policy",
    );
    manifest.hidden_issuer_attestations = vec![hidden];
    // The hidden entry declares the LEGACY method-UNBOUND message, so the
    // default policy must refuse it and only the written-down downgrade accepts.
    let permissive = hi_keyset().with_method_policy(MethodPolicy::current().admit_unbound());

    let run = |m: &ProofManifest, ks: &KeySet, tag: &str| {
        verify_manifest(
            m, &prover, &scratch(tag), ks, &fresh_policy(),
            &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(),
            &EntailmentPolicy::simple_only(),
            &nonce_for("0x2a"), &InMemorySeenNonces::new(),
        )
    };

    match run(&manifest, &keyset, "hi_policy_default") {
        Err(CheckError::MethodNotAuthenticated { .. }) => {}
        other => panic!("expected MethodNotAuthenticated under the default policy, got {other:?}"),
    }
    run(&manifest, &permissive, "hi_policy_permissive")
        .expect("admit_unbound accepts the honest method-unbound hidden-only presentation");

    // The SAME proof, with the declared message replaced by a non-candidate value.
    let mut mutated = manifest.clone();
    mutated.hidden_issuer_attestations[0].message = FieldHex::from_field(&Fr::from(1u64));
    // It is wire-expressible: it survives a JSON round-trip unchanged.
    let round_tripped =
        ProofManifest::from_json(&mutated.to_json().unwrap()).expect("the mutated manifest parses");
    assert_eq!(
        round_tripped.hidden_issuer_attestations[0].message,
        mutated.hidden_issuer_attestations[0].message
    );
    for (label, ks) in [("default", keyset.clone()), ("admit_unbound", permissive.clone())] {
        match run(&round_tripped, &ks, "hi_policy_mutated") {
            Err(CheckError::HiddenIssuerMessageMismatch { .. }) => {}
            other => panic!("[{label}] expected HiddenIssuerMessageMismatch, got {other:?}"),
        }
    }
    support::complete(live);
}

/// OUT-OF-SET KEY: a REAL signature by an issuer NOT in K. Its signature is valid
/// (the schnorr gadget accepts it), but the key is not a member of the committed
/// set, so the in-circuit membership fold cannot recompute key_set_root -- the
/// proof is UNPROVABLE (nargo produces no witness). This is the in-circuit analogue
/// of the clear-path IssuerKeyNotInKeySet forge.
#[test]
#[ignore = "requires pinned nargo and bb; executes honest and out-of-set issuer witnesses"]
fn hidden_issuer_out_of_set_key_is_unprovable() {
    use sparq_zk_compose::driver::DriverError;
    let Some(live) = support::gate(
        "hidden_issuer_out_of_set_key_is_unprovable",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let outsider = test_issuer_sk(99); // NOT in K
    let signers = hi_canonical_signers();
    let c = commit_triples(&credential_graph(), salt_from_bytes(&[7u8; 32])).unwrap().commitment;
    let salt = salt_from_bytes(&[7u8; 32]);
    let challenge = Fr::from(0x2au64);
    let m = hi_message(&c, &salt);
    let sref = sparq_zk::sig::status_ref_digest(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION,
    );
    let sig = sparq_zk::sig::signature_from_hex(&outsider.sign_presentation_with_status_and_scheme(&c, &salt, &sref, &string_canonical_scheme())).unwrap();
    // The outsider's signature is itself VALID (control: verify it).
    assert!(sparq_zk::sig::verify(&outsider.public_key(), &m, &sig), "outsider's sig is valid");
    let schnorr = sparq_zk::sig::in_circuit_witness(&outsider.public_key(), &m, &sig).unwrap();
    // The prover must claim SOME index in K and present that slot's path. Use
    // index 0's path; the outsider's leaf is not there, so the fold misses the root.
    let pks: Vec<_> = signers.iter().map(|s| s.public_key()).collect();
    let root = key_set_root(&pks, HI_DEPTH).unwrap();
    let siblings = key_membership_witness(&pks, HI_DEPTH, 0).unwrap();
    // Canonical slot 0's own signer is the honest control for this same path.
    let signer = &signers[0];
    let honest_sig = sparq_zk::sig::signature_from_hex(
        &signer.sign_presentation_with_status_and_scheme(&c, &salt, &sref, &string_canonical_scheme()),
    ).unwrap();
    let honest_schnorr = sparq_zk::sig::in_circuit_witness(&signer.public_key(), &m, &honest_sig).unwrap();
    let honest_witness = HiddenIssuerWitness { schnorr: honest_schnorr, index: 0, siblings: siblings.clone() };
    let honest_toml = hidden_issuer_prover_toml(&challenge, &m, &root, &honest_witness);
    let honest_id = CircuitId::HiddenIssuer { depth: HI_DEPTH };
    prover.compile(&honest_id).expect("hidden-issuer member compiles");
    let control = prover.gen_witness_tagged(&honest_id, &honest_toml, "hi_outset_control")
        .expect("honest in-set issuer witness executes");
    assert!(control.is_file(), "honest in-set issuer must produce a witness");
    let witness = HiddenIssuerWitness { schnorr, index: 0, siblings };
    let toml = hidden_issuer_prover_toml(&challenge, &m, &root, &witness);
    let id = CircuitId::HiddenIssuer { depth: HI_DEPTH };
    assert_eq!(id, honest_id, "control and out-of-set issuer must use the same member");
    // The outsider's valid signature passes schnorr_verify before key_set_membership fails.
    match prover.gen_witness_tagged(&id, &toml, "hi_outset") {
        Err(DriverError::Tool { tool, stderr }) => assert!(
            tool == "nargo execute"
                && stderr.contains("issuer key is not a member of the committed key set"),
            "out-of-set issuer must fail the membership constraint, got {tool}: {stderr}"
        ),
        other => panic!("expected the issuer-key membership diagnostic, got {other:?}"),
    }
    support::complete(live);
}

/// FORGED SIGNATURE: a tampered signature scalar makes the in-circuit verification
/// equation s*G == R + e*pk unsatisfiable, so the proof is UNPROVABLE.
#[test]
#[ignore = "requires pinned nargo and bb; executes honest and forged signature witnesses"]
fn hidden_issuer_forged_signature_is_unprovable() {
    use sparq_zk_compose::driver::DriverError;
    let Some(live) = support::gate(
        "hidden_issuer_forged_signature_is_unprovable",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1);
    let signers = hi_canonical_signers();
    let keyset = hi_keyset();
    let c = commit_triples(&credential_graph(), salt_from_bytes(&[7u8; 32])).unwrap().commitment;
    let salt = salt_from_bytes(&[7u8; 32]);
    let challenge = Fr::from(0x2au64);
    let m = hi_message(&c, &salt);
    let sref = sparq_zk::sig::status_ref_digest(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION,
    );
    let sig = sparq_zk::sig::signature_from_hex(&signer.sign_presentation_with_status_and_scheme(&c, &salt, &sref, &string_canonical_scheme())).unwrap();
    let schnorr = sparq_zk::sig::in_circuit_witness(&signer.public_key(), &m, &sig).unwrap();
    let signer_index = keyset.member_index(&public_key_to_hex(&signer.public_key())).unwrap() as u64;
    let pks: Vec<_> = signers.iter().map(|s| s.public_key()).collect();
    let root = key_set_root(&pks, HI_DEPTH).unwrap();
    let siblings = key_membership_witness(&pks, HI_DEPTH, signer_index).unwrap();
    let mut witness = HiddenIssuerWitness { schnorr, index: signer_index, siblings };
    let honest_toml = hidden_issuer_prover_toml(&challenge, &m, &root, &witness);
    let honest_id = CircuitId::HiddenIssuer { depth: HI_DEPTH };
    prover.compile(&honest_id).expect("hidden-issuer member compiles");
    let control = prover.gen_witness_tagged(&honest_id, &honest_toml, "hi_forgesig_control")
        .expect("honest issuer signature witness executes");
    assert!(control.is_file(), "honest issuer signature must produce a witness");
    // Tamper only s after the honest assignment has executed.
    // This fixture's s + 1 is still canonical; pk, R and the challenge are unchanged.
    witness.schnorr.s += Fr::from(1u64);
    let toml = hidden_issuer_prover_toml(&challenge, &m, &root, &witness);
    let id = CircuitId::HiddenIssuer { depth: HI_DEPTH };
    assert_eq!(id, honest_id, "control and forged signature must use the same member");
    match prover.gen_witness_tagged(&id, &toml, "hi_forgesig") {
        Err(DriverError::Tool { tool, stderr }) => assert!(
            tool == "nargo execute"
                && stderr.contains("schnorr verification equation failed"),
            "forged signature must fail the Schnorr equation, got {tool}: {stderr}"
        ),
        other => panic!("expected the Schnorr-equation diagnostic, got {other:?}"),
    }
    support::complete(live);
}

/// FORGED KEY-SET ROOT: a prover proves membership in its OWN (forged) key set
/// whose root differs from the relying party's authoritative root. The proof is
/// internally valid but the verifier rejects (root mismatch) -- the "in K" fact is
/// bound to the relying party's trust anchor, not the prover's claim.
#[test]
#[ignore = "slow: full bb prove of a scan + a forged-root hidden-issuer proof"]
fn hidden_issuer_forged_root_rejected() {
    let Some(live) = support::gate("hidden_issuer_forged_root_rejected", &["nargo", "bb"]) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1);
    let (mut manifest, c, salt) = hi_scan_manifest(&prover, &signer, "hi_scan_forge");
    let challenge = Fr::from(0x2au64);
    // The prover builds a FORGED key set containing its key alongside OTHER keys
    // the relying party does NOT trust -- a different root than K's.
    let forged_signers: Vec<SecretKey> = vec![
        test_issuer_sk(1), test_issuer_sk(900), test_issuer_sk(901), test_issuer_sk(902),
    ];
    let forged_pks: Vec<_> = forged_signers.iter().map(|s| s.public_key()).collect();
    let forged_root = key_set_root(&forged_pks, HI_DEPTH).unwrap();
    let keyset = hi_keyset();
    let auth_root = keyset.hidden_issuer_root(HI_DEPTH).unwrap();
    assert_ne!(forged_root, auth_root, "forged key set must have a different root");

    let m = hi_message(&c, &salt);
    let sref = sparq_zk::sig::status_ref_digest(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_INDEX, FIXTURE_STATUS_VERSION,
    );
    let sig = sparq_zk::sig::signature_from_hex(&signer.sign_presentation_with_status_and_scheme(&c, &salt, &sref, &string_canonical_scheme())).unwrap();
    let schnorr = sparq_zk::sig::in_circuit_witness(&signer.public_key(), &m, &sig).unwrap();
    let siblings = key_membership_witness(&forged_pks, HI_DEPTH, 0).unwrap();
    let witness = HiddenIssuerWitness { schnorr, index: 0, siblings };
    let toml = hidden_issuer_prover_toml(&challenge, &m, &forged_root, &witness);
    let id = CircuitId::HiddenIssuer { depth: HI_DEPTH };
    let out = scratch("hi_forgeroot");
    let art = prover.prove_in(&id, &toml, &out, "hi_forgeroot").expect("forged-root proof is internally valid");
    manifest.hidden_issuer_attestations = vec![HiddenIssuerAttestation {
        commitment: FieldHex::from_field(&c),
        depth: HI_DEPTH,
        key_set_root: FieldHex::from_field(&forged_root), // the forged root the prover used
        message: FieldHex::from_field(&m),
        salt: None, // clear attestation present (hi_scan_manifest); salt read from it
        proof_hex: encode_artifacts(&art),
    }];
    match verify_manifest(
        &manifest, &prover, &scratch("hi_verify_forge"),
        &keyset, &fresh_policy(), &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(), &EntailmentPolicy::simple_only(), &nonce_for("0x2a"), &InMemorySeenNonces::new(),
    ) {
        Err(CheckError::HiddenIssuerRootMismatch) => {}
        other => panic!("a forged-root hidden-issuer proof must be HiddenIssuerRootMismatch, got {other:?}"),
    }
    support::complete(live);
}

/// Empty sub-proof bytes are refused before hidden-issuer policy checks or tools.
#[test]
fn missing_subproof_precedes_hidden_issuer_policy_check() {
    let prover = CircuitProver::from_crate_root();
    let mut m = sample_manifest();
    m.hidden_issuer_attestations = vec![HiddenIssuerAttestation {
        commitment: FieldHex("0x1".into()),
        depth: HI_DEPTH,
        key_set_root: FieldHex("0x2".into()),
        message: FieldHex("0x3".into()),
        salt: None,
        proof_hex: "00".into(),
    }];
    // KeySet WITHOUT the hidden-issuer opt-in.
    let k = KeySet::from_hex_keys([public_key_to_hex(&test_issuer_sk(1).public_key())]);
    // This pins only the earlier empty-proof refusal; it does not reach the
    // hidden-issuer policy check.
    let res = verify_manifest(
        &m, &prover, &scratch("hi_notenabled"),
        &k, &fresh_policy(), &HolderRegistry::empty(), &HolderBindingPolicy::allow_bearer(), &EntailmentPolicy::simple_only(), &nonce_for("0x2a"), &InMemorySeenNonces::new(),
    );
    assert!(
        matches!(res, Err(CheckError::MissingProof { .. })),
        "empty sub-proof bytes must be refused as MissingProof before tool use: {res:?}"
    );
}

// --- sq-q7e + sq-tat: MANIFEST-COMPOSABLE xsd:double FILTER ---------------------
//
// sq-q7e / sq-tat (duplicates). filter_f64 was a v1 BUILDING BLOCK
// that could not be assembled into a proof manifest (its `a_bits` was prover-free
// and there was no `ProofInputs::FilterF64` variant). It is now manifest-composable
// over the INTEGER-VALUED double fragment: the operand is bound to the committed
// literal via the canonical token (blake3, like filter_int) and the IEEE bits are
// DERIVED in-circuit from the bound value (`f64::from(value)`), so no free a_bits.
// These tests cover the soundness (honest proves, lies rejected) and the end-to-end
// composition (a float-FILTER sub-proof participates in a real prove/verify with a
// binding edge to a scan).

const XSD_DOUBLE: &str = "http://www.w3.org/2001/XMLSchema#double";

/// A double-typed integer-valued literal term (plain lexical form, e.g. "42").
fn double_lit(v: u64) -> Term {
    Term::Literal(Literal::new_typed_literal(v.to_string(), iri(XSD_DOUBLE)))
}

/// A credential graph whose `<http://ex/score>` object is an integer-valued
/// xsd:double (so the composable filter_f64 fragment applies).
fn double_credential_graph(score: u64) -> Vec<Triple> {
    let alice = NamedOrBlankNode::NamedNode(iri("http://ex/alice"));
    vec![Triple::new(alice, iri("http://ex/score"), double_lit(score))]
}

/// sq-q7e/sq-tat (soundness): the honest xsd:double FILTER witness PROVES and the
/// FLIPPED verdict is UNprovable. This also exercises the in-circuit
/// `f64::from(value)` bits derivation — a witness that lies about the verdict
/// cannot satisfy the circuit (the bits are a constrained function of the bound
/// operand, not a free input). Toolchain-gated (real nargo execute).
#[test]
fn filter_f64_witness_honest_proves_lie_rejected() {
    let Some(live) = support::gate(
        "filter_f64_witness_honest_proves_lie_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // operand = 25.0 (xsd:double), FILTER(?o >= 18.0) — true.
    let value: u64 = 25;
    let operand_enc = encode_double_literal(value);
    let bound = 18.0_f64;
    let (inputs, digits) =
        build_filter_f64(operand_enc.clone(), value, FilterOp::Ge, bound, true)
            .expect("25.0 >= 18.0 builds (d=2 member)");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterF64 { d: 2 });
    let (id, toml) = prover_toml_for(&inputs, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("filter_f64_d2 compiles");
    prover
        .gen_witness_tagged(&id, &toml, "f64_honest")
        .expect("the honest xsd:double FILTER verdict must PROVE");

    // The FLIPPED verdict (false) must be UNprovable — soundness.
    let (lie_inputs, lie_digits) =
        build_filter_f64(operand_enc, value, FilterOp::Ge, bound, false).expect("builds");
    let (lid, ltoml) = prover_toml_for(&lie_inputs, &FieldHex("0x2a".into()), &[], &[], &lie_digits, None, None).unwrap();
    let lie = prover.gen_witness_tagged(&lid, &ltoml, "f64_lie");
    assert!(
        lie.is_err(),
        "SOUNDNESS: a FALSE xsd:double FILTER verdict (25.0 >= 18.0 = false) must be UNprovable"
    );
    support::complete(live);
}

/// sq-q7e/sq-tat (soundness): a prover cannot substitute a DIFFERENT operand than
/// the one the scan committed — the canonical-token binding ties `operand_enc` to
/// the exact committed literal. Witnessing digits for a different value than
/// `operand_enc` encodes fails the in-circuit `operand encoding mismatch` assert.
#[test]
fn filter_f64_operand_binding_rejects_substituted_value() {
    let Some(live) = support::gate(
        "filter_f64_operand_binding_rejects_substituted_value",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // operand_enc is for 25.0, but the prover witnesses digits for 99 (two digits,
    // same member d=2) and claims 99 >= 18 = true. The token rebuilt from "99"
    // hashes to a DIFFERENT operand_enc than the committed "25", so the binding
    // assert fails => no witness.
    let operand_enc_25 = encode_double_literal(25);
    let (inputs, _digits) =
        build_filter_f64(operand_enc_25.clone(), 99, FilterOp::Ge, 18.0, true).expect("builds");
    // Force the operand_enc to the committed 25's encoding while the digits witness
    // says 99 (build_filter_f64 already set operand_enc to the passed value; here we
    // pass operand_enc_25 but value=99 so the digit witness is "99").
    let (id, toml) = prover_toml_for(&inputs, &FieldHex("0x2a".into()), &[], &[], b"99", None, None).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("compiles");
    let res = prover.gen_witness_tagged(&id, &toml, "f64_subst");
    assert!(
        res.is_err(),
        "SOUNDNESS: witnessing a value (99) different from the operand_enc the scan \
         committed (25) must fail the canonical-token binding (operand encoding mismatch)"
    );
    support::complete(live);
}

/// sq-7lrq (soundness, composable path): the COMPOSABLE signed-int host
/// emitter (`build_filter_signed_int` -> `prover_toml_for`'s FilterSignedInt arm)
/// produces a witness that PROVES for an honest verdict and is UNprovable for the
/// flipped verdict. This anchors the NEW manifest-composable wiring against the same
/// real `sparq_zk::encode` binding the standalone `filter_signed_binding.rs` test
/// pins — but exercising the host build/render path the manifest actually uses.
#[test]
fn filter_signed_int_composable_witness_honest_proves_lie_rejected() {
    let Some(live) = support::gate(
        "filter_signed_int_composable_witness_honest_proves_lie_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // operand = -42 (xsd:integer, md=2), FILTER(?o < 1) — true (a negative is < +1).
    let operand_enc = encode_signed_int_literal(-42);
    let (inputs, witness) =
        build_filter_signed_int(operand_enc.clone(), -42, FilterOp::Lt, 1, true)
            .expect("-42 < 1 builds (md=2 member)");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterSignedInt { md: 2 });
    let (id, toml) =
        prover_toml_for(&inputs, &FieldHex("0x2a".into()), &[], &[], &[], None, Some(&witness)).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("filter_signed_int_d2 compiles");
    prover
        .gen_witness_tagged(&id, &toml, "signed_honest")
        .expect("the honest signed-int FILTER verdict must PROVE");

    // The FLIPPED verdict (false) must be UNprovable — soundness.
    let (lie_inputs, lie_witness) =
        build_filter_signed_int(operand_enc, -42, FilterOp::Lt, 1, false).expect("builds");
    let (lid, ltoml) =
        prover_toml_for(&lie_inputs, &FieldHex("0x2a".into()), &[], &[], &[], None, Some(&lie_witness)).unwrap();
    let lie = prover.gen_witness_tagged(&lid, &ltoml, "signed_lie");
    assert!(
        lie.is_err(),
        "SOUNDNESS: a FALSE signed-int FILTER verdict (-42 < 1 = false) must be UNprovable"
    );
    support::complete(live);
}

/// sq-7lrq (soundness, composable path): the COMPOSABLE decimal host
/// emitter (`build_filter_decimal` -> `prover_toml_for`'s FilterDecimal arm) proves
/// an honest verdict and rejects the flipped verdict, anchoring the new
/// manifest-composable wiring against the real decimal token binding.
#[test]
fn filter_decimal_composable_witness_honest_proves_lie_rejected() {
    let Some(live) = support::gate(
        "filter_decimal_composable_witness_honest_proves_lie_rejected",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // operand = 123.45 (xsd:decimal, i3 f2), FILTER(?o > 123.40) — true.
    // bound_scaled = round(123.40 * 100) = 12340.
    let operand_enc = encode_decimal_literal(false, 123, "45");
    let (inputs, witness) =
        build_filter_decimal(operand_enc.clone(), false, "123", "45", FilterOp::Gt, false, 12340, true)
            .expect("123.45 > 123.40 builds (i3_f2 member)");
    assert_eq!(*inputs.circuit_id(), CircuitId::FilterDecimal { id: 3, fd: 2 });
    let (id, toml) =
        prover_toml_for(&inputs, &FieldHex("0x2a".into()), &[], &[], &[], None, Some(&witness)).unwrap();
    let prover = CircuitProver::from_crate_root();
    prover.compile(&id).expect("filter_decimal_i3_f2 compiles");
    prover
        .gen_witness_tagged(&id, &toml, "decimal_honest")
        .expect("the honest decimal FILTER verdict must PROVE");

    // The FLIPPED verdict (false) must be UNprovable — soundness.
    let (lie_inputs, lie_witness) =
        build_filter_decimal(operand_enc, false, "123", "45", FilterOp::Gt, false, 12340, false)
            .expect("builds");
    let (lid, ltoml) =
        prover_toml_for(&lie_inputs, &FieldHex("0x2a".into()), &[], &[], &[], None, Some(&lie_witness)).unwrap();
    let lie = prover.gen_witness_tagged(&lid, &ltoml, "decimal_lie");
    assert!(
        lie.is_err(),
        "SOUNDNESS: a FALSE decimal FILTER verdict (123.45 > 123.40 = false) must be UNprovable"
    );
    support::complete(live);
}

/// sq-q7e/sq-tat (END-TO-END composition): a float-FILTER sub-proof participates in
/// a composed, cryptographically-verified manifest. A scan over a double-valued
/// credential discloses the object; a filter_f64 sub-proof proves `?o >= 18.0`
/// over that disclosed encoding, tied by a binding edge; the whole manifest
/// verifies (real bb prove + verify_manifest). This is the deliverable both sq-q7e
/// and sq-tat ask for: a float FILTER assembled into a proof manifest.
#[test]
#[ignore = "slow: full bb prove of a scan + composable filter_f64 member (sq-q7e/sq-tat)"]
fn filter_f64_composes_end_to_end() {
    let Some(live) = support::gate("filter_f64_composes_end_to_end", &["nargo", "bb"]) else {
        return;
    };
    let salt = salt_from_bytes(&[7u8; 32]);
    let score: u64 = 25;
    let commit = commit_triples(&double_credential_graph(score), salt).unwrap();
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/score"))),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).unwrap();
    let challenge = FieldHex("0x2a".into());
    let prover = CircuitProver::from_crate_root();

    // Prove the scan sub-proof.
    let (scan_id, scan_toml) = prover_toml_for(
        &scan.inputs,
        &challenge,
        &scan.witness.counts,
        &scan.witness.enc,
        &[], None, None
    ).unwrap();
    let scan_out = scratch("f64_compose_scan");
    let scan_art = prover.prove_in(&scan_id, &scan_toml, &scan_out, "f64_compose_scan").unwrap();

    // The disclosed object encoding the scan revealed (row 0, slot 2) — the float
    // filter's operand anchor (the binding edge ties them).
    let operand_enc = match &scan.inputs {
        ProofInputs::Scan { rows, .. } => rows[0][2].clone(),
        _ => unreachable!(),
    };

    // Prove the composable float-FILTER sub-proof: ?score >= 18.0 (true).
    let (filter_inputs, fdigits) =
        build_filter_f64(operand_enc, score, FilterOp::Ge, 18.0, true).expect("filter builds");
    let (fid, ftoml) = prover_toml_for(&filter_inputs, &challenge, &[], &[], &fdigits, None, None).unwrap();
    let f_out = scratch("f64_compose_filter");
    let filter_art = prover.prove_in(&fid, &ftoml, &f_out, "f64_compose_filter").unwrap();

    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/score> ?o }".into(),
        issuers: vec!["did:key:zSampleIssuer".into()],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![
            SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&scan_art) },
            SubProof { inputs: filter_inputs, proof_hex: encode_artifacts(&filter_art) },
        ],
        // Binding edge: scan proof 0, row 0, object slot (2) -> float filter proof 1.
        binding_edges: vec![BindingEdge { filter: None, from_proof: 0, from_row: 0, from_slot: 2, to_proof: 1 }],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut manifest, &test_issuer_sk(1), salt);
    verify_manifest(
        &manifest,
        &prover,
        &scratch("f64_compose_verify"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
    .expect("a composed manifest with a float-FILTER sub-proof must verify end-to-end");
    support::complete(live);
}

/// sq-q7e/sq-tat: a 5-digit (out-of-family) integer-valued double operand errors
/// cleanly (None) from build_filter_f64 — clean error, never a wrong-D member
/// (the sq-wto exact-match discipline applied to the f64 family). No toolchain.
#[test]
fn filter_f64_out_of_family_errors_cleanly() {
    let operand_enc = encode_double_literal(54321); // 5 digits, no compiled member
    let built = build_filter_f64(operand_enc, 54321, FilterOp::Lt, 99999.0, true);
    assert!(
        built.is_none(),
        "an out-of-family (5-digit) double operand must yield None — clean error, \
         never a silently-unprovable wrong-D member"
    );
}

// --- sq-314: entailment regime + derivation steps, end-to-end -----------------
//
// sq-314. `entailment_regime` used to be FREE METADATA (the verifier
// never checked it). It is now ENFORCED: a regime the relying party's
// EntailmentPolicy rejects, a Simple manifest carrying inference steps, a
// non-Simple regime with no/ungrounded steps, all REJECT (fail-closed). These
// tests exercise the structural enforcement (no toolchain — they reject/progress
// at bind_entailment, before the bb gate).

use sparq_zk_compose::derivation::{DerivationStep, EntailmentRule};

/// An IRI's term encoding, the way scans disclose IRIs (salt-independent).
fn enc_iri(s: &str) -> FieldHex {
    let enc = sparq_zk::encode::encode_term(
        &Term::NamedNode(NamedNode::new(s).unwrap()),
        &Fr::from(0u64),
    )
    .unwrap();
    FieldHex(sparq_zk::field::field_to_hex(&enc))
}

/// A scan-only manifest whose disclosed rows are the `rdf:type` triples of a tiny
/// graph (so `(alice type Student)` is in the asserted base), under a chosen
/// regime + derivation steps. Witness-only (empty proof_hex) so the entailment
/// gate — which runs BEFORE the bb sub-proof loop — is what the test observes.
fn entailment_manifest(regime: EntailmentRegime, steps: Vec<DerivationStep>) -> ProofManifest {
    let rdf_type = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let subclassof = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
    let salt = salt_from_bytes(&[3u8; 32]);
    let alice = NamedOrBlankNode::NamedNode(iri("http://ex/alice"));
    let triples = vec![
        Triple::new(
            alice,
            NamedNode::new(rdf_type).unwrap(),
            Term::NamedNode(iri("http://ex/Student")),
        ),
        Triple::new(
            NamedOrBlankNode::NamedNode(iri("http://ex/Student")),
            NamedNode::new(subclassof).unwrap(),
            Term::NamedNode(iri("http://ex/Person")),
        ),
    ];
    let commit = commit_triples(&triples, salt).unwrap();
    // Scan `{ ?s <rdf:type> ?o }` discloses the (alice type Student) row only.
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(NamedNode::new(rdf_type).unwrap())),
        o: Slot::Var,
    };
    let scan = build_scan(&[commit], &pattern).expect("scan builds");

    let mut m = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ?o }"
            .into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![vec![0]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: regime,
        derivation_steps: steps,
        binding: BindingMode::Challenge { challenge: FieldHex("0x2a".into()) },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: String::new() }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
            holder_pok_proofs: vec![],
            holder_set_proofs: vec![],
    };
    attest_all(&mut m, &test_issuer_sk(1), salt);
    m
}

fn run_entailment(m: &ProofManifest, policy: &EntailmentPolicy) -> Result<(), CheckError> {
    let prover = CircuitProver::from_crate_root();
    verify_manifest(
        m,
        &prover,
        &scratch("entail"),
        &trusted_k(&test_issuer_sk(1)),
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        policy,
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    )
}

/// sq-314: an `Rdfs` manifest under a `Simple`-only policy REJECTS
/// (EntailmentRegimeNotAccepted) — the regime is enforced, not free metadata.
#[test]
fn entailment_rdfs_rejected_under_simple_only_policy() {
    let m = entailment_manifest(EntailmentRegime::Rdfs, vec![]);
    match run_entailment(&m, &EntailmentPolicy::simple_only()) {
        Err(CheckError::EntailmentRegimeNotAccepted { .. }) => {}
        other => panic!("Rdfs under simple-only must be EntailmentRegimeNotAccepted, got {other:?}"),
    }
}

/// sq-314: a `Simple` manifest that nonetheless carries derivation steps REJECTS
/// (UnexpectedDerivationSteps).
#[test]
fn entailment_simple_with_steps_rejected() {
    let t = enc_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let sc = enc_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    let step = DerivationStep {
        rule: EntailmentRule::Rdfs9SubClassType,
        antecedents: vec![
            [enc_iri("http://ex/alice"), t.clone(), enc_iri("http://ex/Student")],
            [enc_iri("http://ex/Student"), sc, enc_iri("http://ex/Person")],
        ],
        derived: [enc_iri("http://ex/alice"), t, enc_iri("http://ex/Person")],
    };
    let m = entailment_manifest(EntailmentRegime::Simple, vec![step]);
    match run_entailment(&m, &EntailmentPolicy::simple_only()) {
        Err(CheckError::UnexpectedDerivationSteps) => {}
        other => panic!("Simple with steps must be UnexpectedDerivationSteps, got {other:?}"),
    }
}

/// sq-314: an `Rdfs` manifest with NO derivation steps REJECTS
/// (MissingDerivationSteps) even when the policy accepts Rdfs.
#[test]
fn entailment_rdfs_without_steps_rejected() {
    let m = entailment_manifest(EntailmentRegime::Rdfs, vec![]);
    match run_entailment(&m, &EntailmentPolicy::simple_only().with_rdfs()) {
        Err(CheckError::MissingDerivationSteps { .. }) => {}
        other => panic!("Rdfs with no steps must be MissingDerivationSteps, got {other:?}"),
    }
}

/// sq-314: an `Rdfs` step whose `(Student subClassOf Person)` antecedent is NOT in
/// the disclosed base (the scan discloses only the `rdf:type` row) is UNGROUNDED
/// => UngroundedDerivationAntecedent.
#[test]
fn entailment_rdfs_ungrounded_antecedent_rejected() {
    let t = enc_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let sc = enc_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    let step = DerivationStep {
        rule: EntailmentRule::Rdfs9SubClassType,
        antecedents: vec![
            [enc_iri("http://ex/alice"), t.clone(), enc_iri("http://ex/Student")],
            // NOT disclosed by the rdf:type scan -> ungrounded.
            [enc_iri("http://ex/Student"), sc, enc_iri("http://ex/Person")],
        ],
        derived: [enc_iri("http://ex/alice"), t, enc_iri("http://ex/Person")],
    };
    let m = entailment_manifest(EntailmentRegime::Rdfs, vec![step]);
    match run_entailment(&m, &EntailmentPolicy::simple_only().with_rdfs()) {
        Err(CheckError::UngroundedDerivationAntecedent { .. }) => {}
        other => panic!(
            "an ungrounded antecedent must be UngroundedDerivationAntecedent, got {other:?}"
        ),
    }
}

/// sq-rsd3v.6: an `owl:sameAs` fact may NOT ride the fixed-shape RDFS path.
///
/// This is the forge the equality guard exists for, and it is deliberately
/// SHAPE-VALID: `rdfs7` with `p1 = owl:sameAs` is a legitimate RDFS instance
/// (`(sameAs subPropertyOf knows), (alice sameAs bob) ⊢ (alice knows bob)`) that
/// CONSUMES an equality, and both its antecedents are genuinely disclosed by the
/// scan — so neither `is_well_formed` nor the grounding check would stop it.
/// Only `EqualityReasoningUnsupported` does. Equality reasoning needs the
/// separate in-circuit canonicalisation member (`sparq_zk_compose::sameas`),
/// which nothing dispatches yet; refusing here is the fail-closed direction.
#[test]
fn entailment_owl_sameas_step_rejected_from_the_fixed_shape_path() {
    let sp = enc_iri("http://www.w3.org/2000/01/rdf-schema#subPropertyOf");
    let same = enc_iri(sparq_zk_compose::sameas::OWL_SAME_AS);
    let step = DerivationStep {
        rule: EntailmentRule::Rdfs7SubProperty,
        antecedents: vec![
            [same.clone(), sp, enc_iri("http://ex/knows")],
            [enc_iri("http://ex/alice"), same, enc_iri("http://ex/bob")],
        ],
        derived: [
            enc_iri("http://ex/alice"),
            enc_iri("http://ex/knows"),
            enc_iri("http://ex/bob"),
        ],
    };
    let m = entailment_manifest(EntailmentRegime::Rdfs, vec![step]);
    match run_entailment(&m, &EntailmentPolicy::simple_only().with_rdfs()) {
        Err(CheckError::EqualityReasoningUnsupported { step: 0 }) => {}
        other => panic!(
            "an owl:sameAs derivation step must be EqualityReasoningUnsupported, got {other:?}"
        ),
    }
}

#[test]
fn equality_predicate_spellings_have_the_same_refusal() {
    let same = enc_iri(sparq_zk_compose::sameas::OWL_SAME_AS);
    let modulus = "30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f0000001";
    let mut carry = 0;
    let digits: Vec<u8> = same.0[2..].bytes().rev().zip(modulus.bytes().rev()).map(|(a, b)| {
        let value = (a as char).to_digit(16).unwrap() + (b as char).to_digit(16).unwrap() + carry;
        carry = value / 16;
        char::from_digit(value % 16, 16).unwrap() as u8
    }).collect();
    assert_eq!(carry, 0);
    let above = FieldHex(format!("0x{}", String::from_utf8(digits.into_iter().rev().collect()).unwrap()));
    assert_eq!(above.to_field(), None);
    for predicate in [same.clone(), FieldHex(same.0[2..].to_uppercase()), above] {
        let step = DerivationStep {
            rule: EntailmentRule::Rdfs7SubProperty,
            antecedents: vec![
                [enc_iri("http://ex/q"), enc_iri("http://www.w3.org/2000/01/rdf-schema#subPropertyOf"), predicate.clone()],
                [enc_iri("http://ex/alice"), enc_iri("http://ex/q"), enc_iri("http://ex/bob")],
            ],
            derived: [enc_iri("http://ex/alice"), predicate, enc_iri("http://ex/bob")],
        };
        let m = entailment_manifest(EntailmentRegime::Rdfs, vec![step]);
        assert!(matches!(run_entailment(&m, &EntailmentPolicy::simple_only().with_rdfs()),
            Err(CheckError::EqualityReasoningUnsupported { step: 0 })));
    }
    let ordinary = entailment_manifest(EntailmentRegime::Rdfs, vec![rdfs9_step_for_fixture()]);
    assert!(matches!(run_entailment(&ordinary, &EntailmentPolicy::simple_only().with_rdfs()),
        Err(CheckError::UngroundedDerivationAntecedent { .. })));
}

/// sq-rsd3v.6 (the precision half): the guard must not over-fire. An ordinary
/// `rdfs9` step that mentions NO `owl:sameAs` predicate reaches the ordinary
/// grounding check — here it is ungrounded, which proves the equality guard let
/// it past rather than short-circuiting every `Rdfs` manifest.
#[test]
fn entailment_equality_guard_leaves_ordinary_rdfs_steps_alone() {
    let t = enc_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let sc = enc_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    let step = DerivationStep {
        rule: EntailmentRule::Rdfs9SubClassType,
        antecedents: vec![
            [enc_iri("http://ex/alice"), t.clone(), enc_iri("http://ex/Student")],
            [enc_iri("http://ex/Student"), sc, enc_iri("http://ex/Person")],
        ],
        derived: [enc_iri("http://ex/alice"), t, enc_iri("http://ex/Person")],
    };
    let m = entailment_manifest(EntailmentRegime::Rdfs, vec![step]);
    match run_entailment(&m, &EntailmentPolicy::simple_only().with_rdfs()) {
        Err(CheckError::UngroundedDerivationAntecedent { .. }) => {}
        other => panic!("the equality guard must not fire on an rdfs9 step, got {other:?}"),
    }
}

/// sq-314: a `Simple` manifest with no steps PASSES the entailment gate (it then
/// progresses to the bb loop and stops at MissingProof — proving the entailment
/// gate ACCEPTED it rather than rejecting it).
#[test]
fn entailment_simple_accepted_progresses_past_gate() {
    let m = entailment_manifest(EntailmentRegime::Simple, vec![]);
    match run_entailment(&m, &EntailmentPolicy::simple_only()) {
        Err(CheckError::MissingProof { .. }) => {}
        other => panic!(
            "a Simple manifest must pass the entailment gate (then hit MissingProof), got {other:?}"
        ),
    }
}

// --- sq-rsd3v.7: completeness-under-entailment is UNBUILT — the enforced deferral -
//
// sq-rsd3v.7. SOUNDNESS of derivation ("every derived triple IS entailed",
// sq-314 above + the in-circuit relation sq-rsd3v.2) and COMPLETENESS under
// entailment ("no entailed answer is MISSING") are two obligations that must never
// be conflated. Completeness needs BOTH an in-circuit closure-sweep over the flat
// full graph AND a fixpoint-SATURATION proof; the saturation half exists nowhere in
// sparq, so the property is NOT claimed. A relying party that demands it is REFUSED
// fail-closed rather than handed a soundness-only accept it could misread.

/// A well-formed rdfs9 step over this fixture's graph. Its `subClassOf` antecedent
/// is NOT in the disclosed base (the scan discloses only the `rdf:type` row), so
/// WITHOUT the completeness demand this manifest rejects as
/// `UngroundedDerivationAntecedent` — which is exactly what makes the tests below
/// non-vacuous: the completeness refusal must PRE-EMPT a different, later rejection,
/// proving the new gate fired rather than riding an error that was coming anyway.
fn rdfs9_step_for_fixture() -> DerivationStep {
    let t = enc_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let sc = enc_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    DerivationStep {
        rule: EntailmentRule::Rdfs9SubClassType,
        antecedents: vec![
            [enc_iri("http://ex/alice"), t.clone(), enc_iri("http://ex/Student")],
            [enc_iri("http://ex/Student"), sc, enc_iri("http://ex/Person")],
        ],
        derived: [enc_iri("http://ex/alice"), t, enc_iri("http://ex/Person")],
    }
}

/// sq-rsd3v.7: a relying party that REQUIRES completeness under entailment is
/// REFUSED on every non-`Simple` regime — `CompletenessUnderEntailmentUnavailable`,
/// naming the regime — even when its policy accepts that regime. Non-vacuity: the
/// SAME manifest under the SAME regime-acceptance but WITHOUT the demand rejects
/// with a DIFFERENT error, so the refusal is attributable to the new gate.
#[test]
fn completeness_demand_refuses_every_inference_regime() {
    for (regime, name, accepting) in [
        (EntailmentRegime::Rdfs, "rdfs", EntailmentPolicy::simple_only().with_rdfs()),
        (EntailmentRegime::Owl, "owl", EntailmentPolicy::simple_only().with_owl()),
    ] {
        let m = entailment_manifest(regime, vec![rdfs9_step_for_fixture()]);
        // Baseline (no demand): rejected for an unrelated, LATER reason.
        match run_entailment(&m, &accepting) {
            Err(CheckError::UngroundedDerivationAntecedent { .. }) => {}
            other => panic!(
                "baseline for {name} must reject at the grounding check (keeps the \
                 completeness test non-vacuous), got {other:?}"
            ),
        }
        // With the demand: refused FIRST, as a capability gap.
        match run_entailment(&m, &accepting.clone().require_completeness_under_entailment()) {
            Err(CheckError::CompletenessUnderEntailmentUnavailable { regime: r }) => {
                assert_eq!(r, name, "the refusal must name the manifest's regime");
            }
            other => panic!(
                "a demand for completeness under `{name}` must be refused as \
                 CompletenessUnderEntailmentUnavailable (sq-rsd3v.7 is UNBUILT), got {other:?}"
            ),
        }
    }
}

/// sq-rsd3v.7: the demand does NOT brick the `Simple` path — a `Simple` manifest
/// carries no entailment for completeness to range over, so it still passes the
/// entailment gate (and stops later, at MissingProof). Passing it is NOT an
/// assertion that its answer set is complete: that rests on the rest of the
/// (NOT externally audited — sq-qhy4) verifier, and an off-circuit materialised
/// closure presented as `Simple` is a distinct trust model this dial cannot see
/// (design §3.6(a)).
#[test]
fn completeness_demand_leaves_simple_regime_verifiable() {
    let m = entailment_manifest(EntailmentRegime::Simple, vec![]);
    let policy = EntailmentPolicy::simple_only().require_completeness_under_entailment();
    match run_entailment(&m, &policy) {
        Err(CheckError::MissingProof { .. }) => {}
        other => panic!(
            "Simple must still pass the entailment gate under a completeness demand \
             (then hit MissingProof), got {other:?}"
        ),
    }
}

/// INTEGRATION (hidden-only DEFERRAL, sq-xxg + the member resolution): a scan
/// bound to BOTH a hidden-only commitment and a clear-attested one defers its
/// member resolution out of the per-sub-proof loop — a hidden-only commitment's
/// map entry is the method its declared hidden-issuer message SELECTS, and only
/// `bind_hidden_issuer_attestations` byte-binds a proof to it — and is then
/// resolved after that gate has run.
///
/// Here the two bound commitments authenticate DIFFERENT things: the hidden-only
/// one attests the string-canonical method, the clear one attests NO method (the
/// legacy unbound shape, admitted only under the written-down
/// `MethodPolicy::admit_unbound` downgrade). So there is no single authenticated
/// method to select a member against, and the manifest is REFUSED — by the
/// DEFERRED pass, after the hidden-issuer gate has verified the hidden proof.
///
/// Why this reaches the deferred pass and not the loop: the loop sees the
/// hidden-only commitment as a candidate and defers; everything between (the
/// canonical vk + `bb verify` of the real `scan_k2` proof, the hidden revocation
/// gates, and the hidden-issuer gate's own `bb verify`) must PASS for the
/// deferred pass to run at all. Removing that pass leaves the deferral
/// unresolved and the manifest ACCEPTED, so this case goes red.
#[cfg(feature = "dual-leaf")]
#[test]
#[ignore = "slow: full bb prove of a k=2 scan + the hidden-issuer member \
            (the deferred member resolution)"]
fn a_deferred_member_resolution_is_refused_after_the_hidden_issuer_gate() {
    use sparq_zk_compose::MethodPolicy;
    let Some(live) = support::gate(
        "a_deferred_member_resolution_is_refused_after_the_hidden_issuer_gate",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let prover = CircuitProver::from_crate_root();
    let signer = test_issuer_sk(1);
    let challenge_hex = FieldHex("0x2a".into());
    let challenge = Fr::from(0x2au64);

    // Two committed graphs over the same triples under DISTINCT salts, so the
    // commitments differ (and the audit-#9 salt-uniqueness gate is satisfied).
    // The `scan_k2` member asserts its per-graph commitments are STRICTLY
    // INCREASING (the duplicate-inclusion / COUNT forge guard), so the pair is
    // ordered by commitment value and the HIDDEN-ONLY role goes to whichever ends
    // up first. Which of the two is hidden is immaterial to what is under test:
    // either way one bound commitment is hidden-only and the other clear.
    // DISTINCT triples (the commitment is over the canonical triples, so two
    // graphs with the same content commit to the same value whatever their
    // salts), under DISTINCT salts (the audit-#9 salt-uniqueness gate).
    let second_graph = vec![Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/bob")),
        iri("http://ex/age"),
        int_lit(26),
    )];
    let salt_a = salt_from_bytes(&[7u8; 32]);
    let salt_b = salt_from_bytes(&[9u8; 32]);
    let ca = commit_triples(&credential_graph(), salt_a).unwrap();
    let cb = commit_triples(&second_graph, salt_b).unwrap();
    use sparq_zk::field::field_to_be_bytes_32 as be32;
    let ((c_hidden, salt_hidden), (c_clear, salt_clear)) =
        if be32(&ca.commitment) < be32(&cb.commitment) {
            ((ca, salt_a), (cb, salt_b))
        } else {
            ((cb, salt_b), (ca, salt_a))
        };
    let pattern = Pattern {
        s: Slot::Var,
        p: Slot::Const(Term::NamedNode(iri("http://ex/age"))),
        o: Slot::Var,
    };
    // ONE k=2 scan bound to both graphs: its member's leaf-shape assumption
    // applies to each, so both are resolved.
    let scan = build_scan(&[c_hidden.clone(), c_clear.clone()], &pattern).unwrap();
    let (id, toml) = prover_toml_for(
        &scan.inputs,
        &challenge_hex,
        &scan.witness.counts,
        &scan.witness.enc,
        &[],
        None,
        None,
    )
    .unwrap();
    let art = prover
        .prove_in(&id, &toml, &scratch("defer_scan"), "defer_scan")
        .expect("the k=2 scan proves");

    // The CLEAR attestation over the second graph attests NO method (the legacy
    // `ZKSIG_C3` shape).
    let status_ref = sparq_zk::sig::status_ref_digest(
        &sparq_zk::sig::status_list_id_to_field(FIXTURE_STATUS_LIST),
        FIXTURE_STATUS_INDEX,
        FIXTURE_STATUS_VERSION,
    );
    let mut clear = attest_with_salt(c_clear.commitment, salt_clear, &signer);
    clear.signature =
        // Legacy unbound attestation fixture retained for negative tests.
        signer.sign_commitment_with_status(&c_clear.commitment, &salt_clear, &status_ref);

    let mut manifest = ProofManifest {
        fully_hidden_revocation: None,
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: "SELECT ?s ?o WHERE { ?s <http://ex/age> ?o }".into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![clear],
        attributions: vec![vec![0, 1]],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge: challenge_hex },
        revocation: Some(fixture_revocation()),
        status_snapshots: vec![fixture_snapshot(false)],
        sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) }],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    };

    // The FIRST graph is covered ONLY by a hidden-issuer proof, whose declared
    // message attests the string-canonical METHOD.
    let keyset = hi_keyset();
    let signers = hi_canonical_signers();
    let signer_index = keyset
        .member_index(&public_key_to_hex(&signer.public_key()))
        .expect("signer in K") as u64;
    manifest.hidden_issuer_attestations = vec![prove_hidden_issuer(
        &prover,
        &keyset,
        &signers,
        &signer,
        signer_index,
        &c_hidden.commitment,
        &salt_hidden,
        &challenge,
        true,
        "defer_hi",
    )];

    // The downgrade is what lets the unattested clear entry past stage 2d, which
    // is what makes the disagreement reachable at all.
    let k = hi_keyset().with_method_policy(MethodPolicy::current().admit_unbound());
    match verify_manifest(
        &manifest,
        &prover,
        &scratch("defer_verify"),
        &k,
        &fresh_policy(),
        &HolderRegistry::empty(),
        &HolderBindingPolicy::allow_bearer(),
        &EntailmentPolicy::simple_only(),
        &nonce_for("0x2a"),
        &InMemorySeenNonces::new(),
    ) {
        // The REASON is asserted, not just the variant: the refusal must be the
        // one the fixture is built to provoke — the two bound commitments of the
        // k=2 scan authenticated DIFFERENT methods (the hidden-only one a method,
        // the clear one none) — and not some other way of failing to derive a
        // single method, which the same variant also reports.
        Err(CheckError::SubProofMethodUnresolved { ref proof, ref reason })
            if proof == "sub_proofs[0]"
                && reason.contains("authenticated different commitment methods") => {}
        other => panic!(
            "the deferred member resolution must refuse this manifest after the \
             hidden-issuer gate, because its bound commitments authenticated \
             different methods, got {other:?}"
        ),
    }
    support::complete(live);
}

#[cfg(feature = "dual-leaf")]
#[path = "support/v2_members.rs"]
mod v2_members;

// Keep live gate call sites in this Cargo test target for the ledger inventory.
#[cfg(feature = "dual-leaf")]
mod v2_members_live {
    use super::v2_members::{check, cross_vk, fixture, prove_all, scan_toml};
    use super::*;

    #[test]
    #[ignore = "real V2 scan proof and full manifest verification"]
    fn live_v2_scan_verifies_end_to_end() {
        let Some(live) = support::gate("live_v2_scan_verifies_end_to_end", &["nargo", "bb"]) else {
            return;
        };
        let (mut m, graphs) = fixture(true, false);
        prove_all(&mut m, &graphs, false, "live_v2_scan");
        check(&m, "live_v2_scan_verify").expect("honest V2 scan verifies end to end");
        support::complete(live);
    }

    #[test]
    #[ignore = "real V2 scan and join proofs and full manifest verification"]
    fn live_v2_join_verifies_end_to_end() {
        let Some(live) = support::gate("live_v2_join_verifies_end_to_end", &["nargo", "bb"]) else {
            return;
        };
        let (mut m, graphs) = fixture(true, true);
        prove_all(&mut m, &graphs, true, "live_v2_join");
        check(&m, "live_v2_join_verify").expect("honest V2 join verifies end to end");
        support::complete(live);
    }

    #[test]
    #[ignore = "real V2 scan proof checked directly against the opaque member VK"]
    fn live_v2_scan_cross_vk_is_refused() {
        let Some(live) = support::gate("live_v2_scan_cross_vk_is_refused", &["nargo", "bb"]) else {
            return;
        };
        cross_vk(true);
        support::complete(live);
    }

    #[test]
    #[ignore = "real V2 join proof checked directly against the opaque member VK"]
    fn live_v2_join_cross_vk_is_refused() {
        let Some(live) = support::gate("live_v2_join_cross_vk_is_refused", &["nargo", "bb"]) else {
            return;
        };
        cross_vk(false);
        support::complete(live);
    }

    #[test]
    #[ignore = "real opaque scan over V2 encodings checked against the V2 member VK"]
    fn live_opaque_scan_cross_v2_vk_is_refused() {
        let Some(live) = support::gate("live_opaque_scan_cross_v2_vk_is_refused", &["nargo", "bb"])
        else {
            return;
        };
        let (m, graphs) = fixture(true, false);
        let p = CircuitProver::from_crate_root();
        let opaque = CircuitId::Scan { k: 1, n: 16, r: 4 };
        let art = p.prove_in(&opaque, &scan_toml(&graphs[0], &m.sub_proofs[0].inputs, false),
            &scratch("opaque_over_v2"), "opaque_over_v2").unwrap();
        let honest_vk = p.canonical_vk(&opaque, &scratch("opaque_v2_control_vk")).unwrap();
        assert!(p.verify_with(&art.proof, &art.public_inputs, &honest_vk,
            &scratch("opaque_v2_control")).unwrap(), "honest opaque VK verifies this proof");
        let wrong_vk = p.canonical_vk(&CircuitId::scan_v2_dl(1, 16, 4).unwrap(),
            &scratch("opaque_v2_wrong_vk")).unwrap();
        assert!(!p.verify_with(&art.proof, &art.public_inputs, &wrong_vk,
            &scratch("opaque_v2_wrong")).unwrap(), "bb must refuse the V2 VK for an opaque proof");
        support::complete(live);
    }
}

#[cfg(feature = "dual-leaf")]
#[path = "support/value_filters.rs"]
mod value_filters;

#[cfg(feature = "dual-leaf")]
mod value_filters_live {
    use super::*;
    use super::value_filters::{built, fixture, honest, literal, prove};
    use super::v2_members::check;

    #[test]
    #[ignore = "real V2 credential scan and value FILTER proofs"]
    fn live_v2_integer_filter_verifies_end_to_end() {
        let Some(gate) = support::gate("live_v2_integer_filter_verifies_end_to_end", &["nargo", "bb"]) else { return };
        honest("integer", "25", "18", "live_v2_integer_filter_verifies_end_to_end");
        support::complete(gate);
    }

    #[test]
    #[ignore = "real V2 credential scan and value FILTER proofs"]
    fn live_v2_decimal_filter_verifies_end_to_end() {
        let Some(gate) = support::gate("live_v2_decimal_filter_verifies_end_to_end", &["nargo", "bb"]) else { return };
        honest("decimal", "2.50", "1.5", "live_v2_decimal_filter_verifies_end_to_end");
        support::complete(gate);
    }

    #[test]
    #[ignore = "real V2 credential scan and value FILTER proofs"]
    fn live_v2_datetime_filter_verifies_end_to_end() {
        let Some(gate) = support::gate("live_v2_datetime_filter_verifies_end_to_end", &["nargo", "bb"]) else { return };
        honest("dateTime", "2024-01-02T03:04:05Z", "2024-01-01T00:00:00Z", "live_v2_datetime_filter_verifies_end_to_end");
        support::complete(gate);
    }

    #[test]
    #[ignore = "real V2 credential scan and value FILTER proofs"]
    fn live_v2_double_filter_verifies_end_to_end() {
        let Some(gate) = support::gate("live_v2_double_filter_verifies_end_to_end", &["nargo", "bb"]) else { return };
        honest("double", "2.5E0", "1.5E0", "live_v2_double_filter_verifies_end_to_end");
        support::complete(gate);
    }

    #[test]
    #[ignore = "real V2 credential scan and value FILTER proofs"]
    fn live_v2_boolean_filter_verifies_end_to_end() {
        let Some(gate) = support::gate("live_v2_boolean_filter_verifies_end_to_end", &["nargo", "bb"]) else { return };
        honest("boolean", "true", "true", "live_v2_boolean_filter_verifies_end_to_end");
        support::complete(gate);
    }

    #[test]
    #[ignore = "real value proof anchored to a different active row"]
    fn live_v2_value_filter_wrong_row_is_refused() {
        let Some(gate) = support::gate("live_v2_value_filter_wrong_row_is_refused", &["nargo", "bb"]) else { return };
        let (mut m, scan, proofs) = fixture(&[literal("25", "integer"), literal("26", "integer")], &literal("18", "integer"));
        prove(&mut m, &scan, &proofs, "value_wrong_row");
        check(&m, "value_wrong_row_control").unwrap();
        m.binding_edges[0].from_row = 1;
        assert!(matches!(check(&m, "value_wrong_row_bad"), Err(CheckError::BindingInconsistent { edge: 0 })));
        support::complete(gate);
    }

    #[test]
    #[ignore = "real value proof of a false comparison"]
    fn live_v2_value_filter_false_verdict_is_refused() {
        let Some(gate) = support::gate("live_v2_value_filter_false_verdict_is_refused", &["nargo", "bb"]) else { return };
        let value = literal("25", "integer");
        let (mut m, scan, proofs) = fixture(std::slice::from_ref(&value), &literal("18", "integer"));
        prove(&mut m, &scan, &proofs, "value_false_control");
        check(&m, "value_false_control_verify").unwrap();
        let (inputs, proof) = built(&value, &literal("99", "integer"));
        assert!(matches!(inputs, ProofInputs::FilterValueDl { expected: false, .. }));
        m.sub_proofs[1].inputs = inputs;
        prove(&mut m, &scan, &[proof], "value_false_bad");
        m.query = "SELECT ?s WHERE { ?s <http://ex/p> ?o FILTER(?o >= 99) }".into();
        assert!(matches!(check(&m, "value_false_bad_verify"), Err(CheckError::ValueObligation(
            sparq_zk_compose::value_obligation::ObligationError::PinMismatch { .. }))));
        support::complete(gate);
    }

    #[test]
    #[ignore = "real value proof generated for another query constant"]
    fn live_v2_value_filter_different_constant_is_refused() {
        let Some(gate) = support::gate("live_v2_value_filter_different_constant_is_refused", &["nargo", "bb"]) else { return };
        let value = literal("25", "integer");
        let (mut m, scan, proofs) = fixture(std::slice::from_ref(&value), &literal("18", "integer"));
        prove(&mut m, &scan, &proofs, "value_constant_control");
        check(&m, "value_constant_control_verify").unwrap();
        let (inputs, proof) = built(&value, &literal("17", "integer"));
        m.sub_proofs[1].inputs = inputs;
        prove(&mut m, &scan, &[proof], "value_constant_bad");
        assert!(matches!(check(&m, "value_constant_bad_verify"), Err(CheckError::ValueObligation(
            sparq_zk_compose::value_obligation::ObligationError::PinMismatch { .. }))));
        support::complete(gate);
    }

    #[test]
    #[ignore = "bb must verify every challenge-bound value proof"]
    fn live_v2_value_filter_crypto_is_reached() {
        let Some(gate) = support::gate("live_v2_value_filter_crypto_is_reached", &["nargo", "bb"]) else { return };
        let (mut m, scan, proofs) = fixture(&[literal("25", "integer")], &literal("18", "integer"));
        let mut artifacts = prove(&mut m, &scan, &proofs, "value_crypto");
        check(&m, "value_crypto_control").unwrap();
        let art = &mut artifacts[0];
        let mid = art.proof.len() / 2; art.proof[mid] ^= 0xff;
        m.sub_proofs[1].proof_hex = encode_artifacts(art);
        assert!(matches!(check(&m, "value_crypto_bad"), Err(CheckError::ProofRejected { proof: 1 })),
            "bb must reject changed value proof bytes after public input equality passes");
        // Re-prove the same statement under another challenge. Its genuine proof
        // must fail public-input binding under the verifier's original nonce.
        let art = CircuitProver::from_crate_root().prove_value_lane(
            sparq_zk::commit::CommitmentMethod::DualLeafV2, sparq_zk::commit::MethodUse::NewIssuance,
            &FieldHex::from_field(&Fr::from(43u64)), &proofs[0], &scratch("value_crypto_nonce"), "value_crypto_nonce").unwrap();
        m.sub_proofs[1].proof_hex = encode_artifacts(&art);
        assert!(matches!(check(&m, "value_crypto_nonce_bad"), Err(CheckError::PublicInputMismatch { proof: 1 })));
        support::complete(gate);
    }
}
