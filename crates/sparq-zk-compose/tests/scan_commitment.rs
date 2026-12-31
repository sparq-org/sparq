use sparq_zk_compose::{ProofInputs, ProofManifest};

#[test]
fn scan_commitment_rejects_values_at_or_above_the_modulus() {
    let read = |hex: &str| {
        let json = serde_json::json!({
            "query": "SELECT * WHERE { ?s ?p ?o }",
            "attributions": [[0]],
            "entailment_regime": "simple",
            "binding": {"mode": "challenge", "challenge": "0x1"},
            "sub_proofs": [{"inputs": {
                "circuit": "scan",
                "id": {"kind": "scan", "k": 1, "n": 16, "r": 4},
                "commitments": [hex],
                "pattern_is_const": [false, false, false],
                "pattern_const_enc": ["0", "0", "0"],
                "rows": [],
                "row_count": 0,
                "attribution": [false]
            }}]
        });
        let manifest = ProofManifest::from_json(&json.to_string()).unwrap();
        let ProofInputs::Scan { commitments, .. } = &manifest.sub_proofs[0].inputs else {
            panic!("expected a scan");
        };
        // The manifest preserves the text. Reading the field checks its range.
        commitments[0].to_field()
    };

    let below = "0x30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f0000000";
    let modulus = "0x30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f0000001";
    let above = "0x30644e72e131a029b85045b68181585d2833e84879b9709143e1f593f0000002";
    assert_eq!(sparq_zk::field::field_to_hex(&read(below).unwrap()), below);
    assert_eq!(read(modulus), None);
    assert_eq!(read(above), None);
}
