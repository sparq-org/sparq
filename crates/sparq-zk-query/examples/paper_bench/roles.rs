use super::*;
use sparq_merkle_suite::{poseidon, Fr};
use sparq_zk::sig;
use sparq_zk_query::credential::Credential;

pub(super) fn proof_config() -> String {
    format!(
        "_:proof <https://w3id.org/security#cryptosuite> \"{}\" .\n\
         _:proof <https://w3id.org/security#verificationMethod> <urn:method> .\n",
        poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
    )
}

pub(super) fn signing(root: &Path, options: &Options) -> AnyResult<()> {
    let catalogue: Value =
        serde_json::from_slice(&fs::read(root.join("js/zk-query/assets/catalogue.json"))?)?;
    let mut sizes = BTreeSet::new();
    for entry in catalogue["entries"]
        .as_array()
        .ok_or("missing catalogue entries")?
    {
        sizes.insert(
            entry["example"]["bounds"]["quadsPerCredential"]
                .as_u64()
                .ok_or("missing catalogue quad bound")?,
        );
        for bound in entry["example"]["credentialQuadBounds"]
            .as_array()
            .into_iter()
            .flatten()
        {
            sizes.insert(
                bound
                    .as_u64()
                    .ok_or("invalid catalogue credential slot bound")?,
            );
        }
    }
    if let Some(filters) = &options.case {
        sizes.retain(|size| {
            filters
                .split(',')
                .any(|filter| filter == format!("sign-q{size}"))
        });
    }
    if sizes.is_empty() {
        return Err("no issuer signing sizes match the selection".into());
    }
    let mut output = report::Output::open(&options.out, options.resume, None)?;
    let key = sig::SecretKey::from_seed(19);
    let public_key = key.public_key();
    let environment = measure::environment(root, None);
    let config = proof_config();
    let mut failed = false;
    for size in sizes {
        let id = format!("sign-q{size}");
        let mut source = "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
            <urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n".to_owned();
        for i in 2..size {
            use std::fmt::Write;
            writeln!(source, "<urn:vc> <urn:claim> <urn:claim:{i}> .")?;
        }
        for rep in 0..options.reps {
            if output.contains("issuer-signing", &id, rep) {
                continue;
            }
            let mut record = json!({
                "schema": SCHEMA, "schema_revision": SCHEMA_REVISION, "suite": "issuer-signing",
                "case_id": id, "run_id": options.run_id, "rep": rep,
                "build_commit": BUILD_COMMIT, "build_dirty": build_dirty(),
                "cryptosuite":poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
                "driver":"native sparq-merkle-suite Poseidon2 Merkle issuance and Schnorr signer",
                "credentials": 1, "quads_per_credential":size,
                "environment": environment, "status":"ok",
            });
            record["environment"]["timestamp_utc"] = measure::timestamp(root);
            if let Err(error) = sign(&source, &config, &key, public_key, rep, size, &mut record) {
                failed = true;
                record["status"] = json!("failed");
                record["failure_stage"] = json!("admission");
                record["error"] = json!(error.to_string());
            }
            output.append(&record)?;
        }
    }
    if failed {
        return Err("one or more issuer signing records failed; see the JSONL output".into());
    }
    Ok(())
}

fn sign(
    source: &str,
    config: &str,
    key: &sig::SecretKey,
    public_key: sig::PublicKey,
    rep: usize,
    quads: u64,
    record: &mut Value,
) -> AnyResult<()> {
    let salt = Fr::from(rep as u64 + 101);
    let start = Instant::now();
    let issued = poseidon::issue(source, config, key, salt);
    record["issuance_s"] = json!(start.elapsed().as_secs_f64());
    let issued = issued?;
    let count = issued.count;
    let credential = Credential {
        credential: issued,
        issuer: public_key,
        issuer_index: 0,
        issuer_siblings: vec![],
    };
    let message = credential.signed_message()?;
    let start = Instant::now();
    let signature = sig::sign_deterministic(key, &message);
    record["signing_s"] = json!(start.elapsed().as_secs_f64());
    record["credential_quad_counts"] = json!([count]);
    record["credential_details"] =
        json!([{"issuer":"urn:issuer","quads_present":count,"quad_bound":quads}]);
    if u64::from(count) != quads
        || signature != credential.credential.signature
        || !poseidon::verify(&credential.credential, &public_key)
    {
        return Err("issued credential count or signature differs".into());
    }
    Ok(())
}
