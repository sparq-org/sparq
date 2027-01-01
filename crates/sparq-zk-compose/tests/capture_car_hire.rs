// sq-1s2.3 (FL1 follow-up): the CircuitProver -> capture seam for the
// fuller /showcase/zk-car-hire captured ProofManifest.
//
// ## NOT a soundness claim (load-bearing honesty)
// This exercises the PACKAGING of a native per-circuit proof into the
// browser-shippable captured shape; it makes NO claim the composition verifier is
// sound (NOT-yet-sound, sq-qhy4). `examples/site_car_hire_capture.rs` writes the
// presentation that the page checks, and the last test below checks those files.
//
// The real prove -> capture round-trip is `#[ignore]`-free but LIVE, mirroring
// `e2e.rs::full_prove_verify_filter_int_d1`. A runtime early return is NOT coverage of
// the real seam, so a missing nargo/bb is a HARD FAILURE: the shared gate in
// `tests/support/mod.rs` panics unless the lane declares itself toolchain-free with
// `SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN=1`, in which case the skip is printed and named.

use sparq_zk_compose::build::{build_filter_int, encode_int_literal};
use sparq_zk_compose::capture::{CapturedCarHireManifest, CapturedSubProof};
use sparq_zk_compose::driver::CircuitProver;
use sparq_zk_compose::manifest::{CircuitId, FieldHex, FilterOp};
use sparq_zk_compose::toml::prover_toml_for;
use std::collections::{BTreeMap, BTreeSet};

mod support;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sparq_zk_capture_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A REAL native filter_int_d1 proof packages into a captured sub-proof whose proof
/// bytes are non-empty and whose `publicInputs` split cleanly into `0x`-field-hex
/// words — the CircuitProver -> `capture` seam the fuller manifest is assembled
/// through. LIVE: it needs nargo+bb and FAILS unless the lane declares itself
/// toolchain-free (`support::ALLOW_MISSING_ENV`); the pure packaging correctness is
/// covered toolchain-free in `capture.rs`'s unit tests.
#[test]
fn native_filter_proof_captures_into_manifest() {
    let Some(live) = support::gate(
        "native_filter_proof_captures_into_manifest",
        &["nargo", "bb"],
    ) else {
        return;
    };
    // 5 < 10 is true — the same minimal, known-satisfiable member the e2e suite proves.
    let operand_enc = encode_int_literal(5);
    let (filter, digits) = build_filter_int(operand_enc, 5, FilterOp::Lt, 10, true).unwrap();
    let (id, toml) =
        prover_toml_for(&filter, &FieldHex("0x2a".into()), &[], &[], &digits, None, None).unwrap();
    assert_eq!(id, CircuitId::FilterInt { d: 1 });

    let prover = CircuitProver::from_crate_root();
    let out = scratch("filter_d1");
    let art = prover.prove_in(&id, &toml, &out, "capture_d1").expect("prove succeeds");

    let sp = CapturedSubProof::from_artifacts(id.package().unwrap(), "5 < 10 over a hidden integer", &art)
        .expect("packages the native artifacts");
    assert!(!sp.proof.is_empty(), "the captured proof carries the real transcript bytes");
    assert!(
        !sp.public_inputs.is_empty()
            && sp
                .public_inputs
                .iter()
                .all(|h| h.starts_with("0x") && h.len() == 66),
        "public inputs split into 0x + 64-nibble field words"
    );

    let manifest = CapturedCarHireManifest::new("2026-07-19", vec![sp]);
    let json = manifest.to_pretty_json();
    assert!(json.contains("\"subProofs\""));
    assert!(json.contains("filter_int_d1"));
    // The honest caveat travels with the fixture.
    assert!(manifest.note.contains("sq-qhy4"));
    support::complete(live);
}

/// The proofs, the keys and the circuit that the website ships fit the circuits as they are now.
///
/// The browser checks each proof with the key next to it, so it can't notice that a circuit
/// has changed since. This test does.
#[test]
fn the_proofs_on_the_website_fit_the_circuits() {
    let Some(live) =
        support::gate("the_proofs_on_the_website_fit_the_circuits", &["nargo", "bb"])
    else {
        return;
    };
    // One literal path in each statement: scripts/ci_audit_inputs.py reads them to check that
    // ci/path-ownership.toml runs this test when the files change.
    let keys = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public/zk/car-hire-keys.json");
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public/zk/car-hire-manifest.json");
    let circuit = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public/zk/filter_int_d2.json");
    let read = |path| std::fs::read_to_string(path).expect("read a file of the website");
    let keys: BTreeMap<String, String> =
        serde_json::from_str(&read(keys)).expect("an object from circuit to key");
    let manifest: serde_json::Value = serde_json::from_str(&read(manifest)).expect("JSON");
    let hint = "run `cargo run --release -p sparq-zk-compose --example site_car_hire_capture -- \
                <date>`";

    let prover = CircuitProver::from_crate_root();
    let out = scratch("site");
    let circuits = [
        CircuitId::Scan { k: 1, n: 16, r: 4 },
        CircuitId::FilterInt { d: 2 },
        CircuitId::JoinEq { n_a: 16, n_b: 16 },
        CircuitId::HiddenIssuer { depth: 4 },
        CircuitId::RevokeUnset { depth: 10 },
        CircuitId::HolderPok,
    ];
    let shipped: serde_json::Value = serde_json::from_str(&read(circuit)).expect("JSON");
    let compiled = prover.compile(&CircuitId::FilterInt { d: 2 }).expect("compiles");
    let compiled: serde_json::Value = serde_json::from_str(&read(compiled)).expect("JSON");
    for part in ["abi", "bytecode"] {
        assert_eq!(shipped[part], compiled[part], "the {part} of the circuit is old: {hint}");
    }

    let current: BTreeMap<String, Vec<u8>> = circuits
        .iter()
        .map(|id| (id.package().unwrap(), prover.canonical_vk(id, &out).expect("a key")))
        .collect();
    for (circuit, key) in &current {
        let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(keys.get(circuit), Some(&hex), "the key of {circuit} is out of date: {hint}");
    }

    let mut proved = BTreeSet::new();
    for proof in manifest["subProofs"].as_array().expect("a list of proofs") {
        let circuit = proof["member"].as_str().expect("the name of a circuit");
        let bytes: Vec<u8> = serde_json::from_value(proof["proof"].clone()).expect("bytes");
        let inputs: Vec<String> =
            serde_json::from_value(proof["publicInputs"].clone()).expect("field elements");
        let inputs: Vec<u8> = inputs
            .iter()
            .flat_map(|x| (2..x.len()).step_by(2).map(|i| u8::from_str_radix(&x[i..i + 2], 16)))
            .collect::<Result<_, _>>()
            .expect("hexadecimal digits");
        assert!(
            prover.verify_with(&bytes, &inputs, &current[circuit], &out).expect("bb runs"),
            "{circuit}, {}: {hint}",
            proof["relation"]
        );
        proved.insert(circuit);
    }
    assert!(proved.into_iter().eq(current.keys()), "every circuit has a proof: {hint}");
    support::complete(live);
}
