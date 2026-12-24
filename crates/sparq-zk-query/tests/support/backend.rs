//! Research-grade, externally unaudited end-to-end backend control.
use super::*;
use sparq_zk_query::{codegen, credential, interp, witness};

pub(super) fn check_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let zk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk");
    #[cfg(feature = "provekit")]
    let compiler = || {
        let cli = std::env::var_os("SPARQ_PROVEKIT_CLI").expect("set SPARQ_PROVEKIT_CLI");
        Compiler::provekit(tmp.path(), &zk, cli).unwrap()
    };
    #[cfg(not(feature = "provekit"))]
    let compiler = || {
        Compiler::new(tmp.path(), &zk)
            .unwrap()
            .with_crs_path(std::env::temp_dir().join("sparq_noir_query_crs"))
    };
    let verifier = compiler();
    let query = "ASK { <urn:a> <urn:p> ?o }";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let prepared = verifier.prepare(query, bounds).unwrap();
    #[cfg(feature = "provekit")]
    assert!(prepared
        .descriptor
        .backend()
        .as_str()
        .ends_with(":spread-btree:sha256:zk"));
    let mut buckets = BucketPolicy::default();
    buckets.allow_plan(&prepared.plan);
    let holder = compiler().with_bucket_policy(buckets);
    let request = |challenge| {
        authenticated_request(
            stored(&prepared, query, challenge, "urn:verifier", None),
            bounds,
            prepared.verification_key.clone(),
        )
        .unwrap()
    };
    let original = request(7);
    let data = [authenticated::canonical_sign(
        "<urn:a> <urn:p> <urn:b> .\n",
        0,
    )];
    let presentation = holder
        .prove(&original, &data, &[], &FixtureEncoder, [3; 32], || NOW)
        .unwrap();
    assert_eq!(presentation.result, Answer::Ask(true));
    assert!(presentation.revealed_signatures.is_empty());

    let store = Store::default();
    let check = |r: &Request, p: &_| {
        verifier.verify(r, p, &FixtureEncoder, &id("urn:verifier"), &store, || NOW)
    };
    let mut changed = presentation.clone();
    changed.result = Answer::Ask(false);
    assert_eq!(
        check(&original, &changed),
        Err(Error::Invalid("query proof".into()))
    );
    let other = request(8);
    changed = presentation.clone();
    changed.request_digest = other.digest();
    assert_eq!(
        check(&other, &changed),
        Err(Error::Invalid("query proof".into()))
    );

    changed = presentation.clone();
    #[cfg(feature = "provekit")]
    {
        let mut proof: serde_json::Value = serde_json::from_slice(&presentation.proof).unwrap();
        proof["whir_r1cs_proof"]["narg_string"] = serde_json::json!("");
        changed.proof = serde_json::to_vec(&proof).unwrap();
    }
    #[cfg(not(feature = "provekit"))]
    {
        changed.proof[0] ^= 1;
    }
    assert_eq!(
        check(&original, &changed),
        Err(Error::Invalid("query proof".into()))
    );
    assert_eq!(check(&original, &presentation).unwrap(), Answer::Ask(true));
    assert!(check(&original, &presentation).is_err());

    // Exercise the same generated relation and credential with the native
    // witness controls. Recompute the public binding on the changed answer.
    let plan = &prepared.plan;
    let policy = canonical_policy();
    let digest = original.digest();
    let dataset =
        credential::assemble_issuer_dataset(&data, &policy.trust_members, digest).unwrap();
    let trace = interp::evaluate_dataset(plan, &dataset, &FixtureEncoder).unwrap();
    let render = |t: &interp::Trace, d| {
        witness::prover_toml_enveloped(
            plan,
            &data,
            t,
            d,
            [3; 32],
            witness::EnvelopeInput {
                policy: &policy,
                evidence: &Default::default(),
                revealed: None,
            },
        )
        .unwrap()
    };
    let package = codegen::generate(plan).unwrap();
    let ws = fixture_support::Workspace::new(&package);
    let driver = sparq_zk_compose::driver::ProgramProver::new(&ws.0, &package.name).unwrap();
    let honest = render(&trace, digest);
    driver.execute(&honest, "honest").unwrap();
    let mut changed = trace.clone();
    assert!(changed.tables[0].rows.pop().is_some());
    fixture_support::assert_execution_refused(
        &driver,
        &render(&changed, digest),
        "altered_table",
        "scan completeness or capacity",
    );
    fixture_support::assert_result_refused(&driver, &trace, |t| render(t, digest));
    fixture_support::assert_digest_refused(&driver, &honest, &render(&trace, other.digest()));
}
