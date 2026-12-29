use super::*;
use sparq_merkle_suite::{poseidon, Fr};
use sparq_zk::sig;
use sparq_zk_query::{capacity::OpeningProfile, credential::Credential};

pub(super) fn probes(run: &Run, output: &mut report::Output) -> AnyResult<()> {
    for resource in ["credentials", "quads", "rows"] {
        let mut bounds = Bounds {
            credentials: 1,
            quads_per_credential: 1,
            rows_per_table: 1,
        };
        // Public admission bounds are monotone. Probe the first rejected integer.
        let reason = loop {
            match bounds.capacity() {
                Ok(_) => match resource {
                    "credentials" => bounds.credentials += 1,
                    "quads" => bounds.quads_per_credential += 1,
                    _ => bounds.rows_per_table += 1,
                },
                Err(error @ Error::Capacity(_)) => break error.to_string(),
                Err(error) => return Err(error.into()),
            }
        };
        append(
            run,
            output,
            resource,
            json!({
                "credentials": bounds.credentials, "quads_per_credential": bounds.quads_per_credential,
                "rows_per_table": bounds.rows_per_table,
            }),
            &reason,
        )?;
    }
    let profile = OpeningProfile::Extended;
    let capacity = profile.limits().object as usize;
    let key = sig::SecretKey::from_seed(19);
    let opening = |len| -> AnyResult<Credential> {
        let object = format!("urn:{}", "a".repeat(len - "urn:".len()));
        let signed = poseidon::issue(
            &format!(
                "{}<urn:vc> <urn:p> <{object}> .\n",
                cases::root_quads("urn:vc", "urn:issuer", "urn:subject")
            ),
            &cases::proof_config("urn:method", None),
            &key,
            Fr::from(101u64),
        )?;
        Ok(Credential {
            credential: signed,
            issuer: key.public_key(),
            issuer_index: 0,
            issuer_siblings: vec![],
        })
    };
    opening(capacity)?.cells_with_profile(0, profile)?;
    let reason = match opening(capacity + 1)?.cells_with_profile(0, profile) {
        Err(error @ Error::Capacity(_)) => error.to_string(),
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("largest opening profile admitted an over-bound IRI".into()),
    };
    append(
        run,
        output,
        "opening-profile",
        json!({
            "opening_profile": profile.name(), "object_iri_bytes": capacity + 1,
        }),
        &reason,
    )?;

    if run.options.pinned_crs_only {
        let pinned = measure::pinned_crs_g1_bytes(&run.root)?;
        let mut domain = 1u64;
        loop {
            let required = measure::required_crs_g1_bytes(domain)?;
            if let Err(reason) = measure::check_pinned_crs_g1(pinned, required) {
                append(
                    run,
                    output,
                    "reference-string",
                    json!({
                        "crs_policy":"fixed pinned G1 prefix", "available_g1_bytes":pinned,
                        "required_g1_bytes":required, "gates_dyadic_circuit_size":domain,
                    }),
                    &reason,
                )?;
                break;
            }
            domain = domain.checked_mul(2).ok_or("CRS domain overflow")?;
        }
    }
    Ok(())
}

fn append(
    run: &Run,
    output: &mut report::Output,
    resource: &str,
    input: Value,
    reason: &str,
) -> AnyResult<()> {
    let id = format!("first-refusal-{resource}");
    if output.contains("scaling", &id, 0) {
        return Ok(());
    }
    output.append(&json!({
        "schema": SCHEMA, "schema_revision": SCHEMA_REVISION, "suite":"scaling",
        "run_id": run.options.run_id, "case_id": id, "rep": 0, "record_type":"capacity-probe",
        "resource":resource, "first_refused_input":input, "status":"refused",
        "refusal_stage":"admission", "refusal":reason, "environment":run.environment,
        "build_commit":BUILD_COMMIT, "build_dirty":build_dirty(),
        "circuit_library":run.circuit_library,
    }))
}
