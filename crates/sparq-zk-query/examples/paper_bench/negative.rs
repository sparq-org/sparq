use super::*;
use sparq_merkle_suite::poseidon;
use sparq_zk::sig;
use sparq_zk_compose::driver::DriverError;
use sparq_zk_query::{
    credential,
    interp::{self, ResultValue, Trace},
    plan::Operator,
    plan_closed::{ClosedOperator, Predicate},
    statement::EnvelopeInputs,
    witness::{prover_toml_enveloped, EnvelopeInput},
};

const ALTERATIONS: &[&str] = &[
    "public-result-true",
    "anti-join-row-removed",
    "credential-quad-omitted",
    "request-digest-altered",
    "dataset-commitment-altered",
    "issuer-key-outside-root",
];
const SALT: [u8; 32] = [3; 32];

pub(super) fn cases(graph: Option<&str>) -> AnyResult<Vec<Case>> {
    let baseline = cases::scoped(false, graph)
        .into_iter()
        .find(|case| case.id.starts_with("e2-q1-covering-returned-"))
        .ok_or("missing covering-returned ASK control")?;
    Ok(ALTERATIONS
        .iter()
        .map(|id| {
            let mut case = baseline.clone();
            case.id = format!("{}-{id}", baseline.id);
            case
        })
        .collect())
}

pub(super) fn alteration(case: &Case) -> Option<&'static str> {
    ALTERATIONS.iter().copied().find(|id| case.id.ends_with(id))
}

pub(super) struct Driver {
    program: ProgramProver,
    workspace: tempfile::TempDir,
    baseline_checked: bool,
}

impl Run {
    pub(super) fn run_negative(
        &mut self,
        case: &Case,
        fixture: &Fixture,
        prepared_run: &PreparedRun,
        record: &mut Value,
        rep: usize,
        alteration: &str,
    ) -> AnyResult<&'static str> {
        let prepared = &prepared_run.prepared;
        let tools = self.tools.as_ref().expect("negative lane needs tools");
        record["driver"] = json!("direct native nargo+bb via sparq-zk-compose ProgramProver");
        record["verifiers"] = measure::verifiers(false);
        let request = make_request(case, fixture, prepared, rep)?;
        record["request_digest"] = json!(hex(&request.digest()));
        record["failure_stage"] = json!("witness generation");
        let Witnesses {
            honest,
            altered,
            altered_inputs,
            expected_inputs,
            detail,
        } = witnesses(&prepared.plan, fixture, request.digest(), alteration)?;
        record["alteration_detail"] = detail;

        if self.negative_driver.is_none() {
            let workspace = scratch()?;
            let package = codegen::generate(&prepared.plan)?;
            stage_libraries(&self.options.zk, workspace.path())?;
            for (name, source) in package.files {
                write_source(&workspace.path().join(name), source)?;
            }
            let program = ProgramProver::new(workspace.path(), &package.name)?
                .with_crs_path(&self.options.crs);
            self.negative_driver = Some(Driver {
                program,
                workspace,
                baseline_checked: false,
            });
        }
        let driver = self.negative_driver.as_mut().expect("negative workspace");
        if !driver.baseline_checked {
            tools.phase(record, "baseline_witness", || {
                driver.program.execute(&honest, "honest")
            })?;
            driver.baseline_checked = true;
        }
        let proof = tools.phase(record, "prove", || {
            driver
                .program
                .prove(&altered, driver.workspace.path(), "altered")
        });
        let proof = match proof {
            Ok(proof) => proof,
            Err(error) => {
                if record["failure_stage"] == "witness generation"
                    && is_circuit_assertion(error.as_ref())
                {
                    return Ok(refuse(record, &error.to_string()));
                }
                return Err(error);
            }
        };
        record["proof_bytes"] = json!(proof.proof.len());
        measure::check_program_digest(record, &prepared_run.program_sha256)?;
        if proof.vk != prepared.verification_key || proof.public_inputs != altered_inputs {
            return Err(
                "negative control produced an unexpected key or public-input layout".into(),
            );
        }
        record["prover_public_inputs_match"] = json!(proof.public_inputs == expected_inputs);
        record["failure_stage"] = json!("verification");
        record["verify_scope"] = json!({
            "native_verify_s": {"backend":"native","scope":"raw proof against reconstructed public inputs","includes_process_start":true},
            "host_verify_s": {"backend":"native","scope":"raw proof against reconstructed public inputs","includes_process_start":true},
        });
        let verification = |inputs| measure::RawVerification {
            proof: &proof.proof,
            inputs,
            vk: &prepared.verification_key,
        };
        if altered_inputs != expected_inputs {
            let output = tools.verify_raw(
                record,
                "baseline_verify",
                driver.workspace.path(),
                verification(&altered_inputs),
                &self.options.crs,
            )?;
            measure::checked_output("bb verify against the altered statement", output)?;
        }
        let output = tools.verify_raw(
            record,
            "verify",
            driver.workspace.path(),
            verification(&expected_inputs),
            &self.options.crs,
        )?;
        let rejection = output.status.code() == Some(1)
            && (altered_inputs != expected_inputs
                || [output.stdout.as_slice(), output.stderr.as_slice()]
                    .iter()
                    .any(|text| {
                        String::from_utf8_lossy(text)
                            .to_ascii_lowercase()
                            .contains("verification failed")
                    }));
        match measure::checked_output("bb verify", output) {
            Ok(_) => {
                record["verifiers"][0]["outcome"] = json!("ok");
                record["error"] = json!("altered witness verified");
                Ok("accepted")
            }
            Err(error) => {
                record["verifiers"][0]["outcome"] = json!("failed");
                if rejection {
                    Ok(refuse(record, &error.to_string()))
                } else {
                    Err(error)
                }
            }
        }
    }
}

fn refuse(record: &mut Value, message: &str) -> &'static str {
    record["refusal_stage"] = record["failure_stage"].clone();
    record["refusal"] = json!(message);
    "refused"
}

fn is_circuit_assertion(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        error.downcast_ref::<DriverError>(),
        Some(DriverError::Tool { tool, stderr }) if tool == "nargo execute" && stderr.contains("Assertion failed:")
    )
}

fn render(plan: &Plan, fixture: &Fixture, digest: [u8; 32], trace: &Trace) -> AnyResult<String> {
    Ok(prover_toml_enveloped(
        plan,
        &fixture.credentials,
        trace,
        digest,
        SALT,
        EnvelopeInput {
            policy: &fixture.policy,
            evidence: &fixture.evidence(&digest),
            revealed: None,
        },
    )?)
}

fn trace(plan: &Plan, fixture: &Fixture, digest: [u8; 32]) -> AnyResult<Trace> {
    let dataset = credential::assemble_issuer_dataset(
        &fixture.credentials,
        &fixture.policy.trust_members,
        digest,
    )?;
    Ok(interp::evaluate_dataset(plan, &dataset, &SuiteEncoder)?)
}

struct Witnesses {
    honest: String,
    altered: String,
    altered_inputs: Vec<u8>,
    expected_inputs: Vec<u8>,
    detail: Value,
}

fn witnesses(
    plan: &Plan,
    fixture: &Fixture,
    digest: [u8; 32],
    alteration: &str,
) -> AnyResult<Witnesses> {
    let mut trace = trace(plan, fixture, digest)?;
    if trace.result != ResultValue::Ask(false) {
        return Err("covering-returned control must have a false ASK answer".into());
    }
    let honest = render(plan, fixture, digest, &trace)?;
    let envelope: EnvelopeInputs = sparq_zk_query::envelope_policy::derive(&fixture.policy)?.into();
    let commitment = credential::dataset_commitment(&fixture.credentials, SALT)?;
    let mut statement = Statement {
        request_digest: digest,
        input_commitment: commitment,
        signature_mode: 1,
        result: trace.result.clone(),
    };
    let (mut altered, detail) = match alteration {
        "public-result-true" => {
            statement.result = ResultValue::Ask(true);
            (
                replace_field(&honest, "result", "true")?,
                json!({"result":true}),
            )
        }
        "anti-join-row-removed" => {
            let table = anti_join_input(plan, &trace)?;
            let removed_row = trace.tables[table].rows.len() - 1;
            trace.tables[table].rows.pop();
            // Transplant only the changed table. All other hints and tables
            // still encode the honest trace.
            let changed = render(plan, fixture, digest, &trace)?;
            let name = format!("t{table}");
            (
                replace_field(&honest, &name, field(&changed, &name)?)?,
                json!({"table":table,"removed_row":removed_row}),
            )
        }
        "credential-quad-omitted" => {
            let credential = &fixture.credentials[0].credential;
            let index = oxttl::NQuadsParser::new()
                .for_slice(credential.document.as_bytes())
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .position(|q| {
                    q.predicate.as_str().ends_with("#paymentStatus")
                        && q.object.to_string().ends_with("#Returned>")
                })
                .ok_or("returned payment quad missing")?;
            let opening = field(&honest, "credential_0")?;
            let blank = &opening[opening_slot(opening, credential.count as usize)?];
            let quad = opening_slot(opening, index)?;
            let mut changed = opening.to_owned();
            changed.replace_range(quad, blank);
            (
                replace_field(&honest, "credential_0", &changed)?,
                json!({"credential":0,"omitted_quad":index}),
            )
        }
        "request-digest-altered" => {
            statement.request_digest[0] ^= 1;
            (
                replace_field(
                    &honest,
                    "request_digest",
                    &json!(statement.request_digest).to_string(),
                )?,
                json!({"altered_request_digest":hex(&statement.request_digest)}),
            )
        }
        "dataset-commitment-altered" => {
            statement.input_commitment[0] ^= 1;
            (
                replace_field(
                    &honest,
                    "input_commitment",
                    &json!(statement.input_commitment).to_string(),
                )?,
                json!({"altered_input_commitment":hex(&statement.input_commitment)}),
            )
        }
        "issuer-key-outside-root" => {
            let key = sig::SecretKey::from_seed(97);
            let mut outsider = fixture.clone();
            let credential = &mut outsider.credentials[0];
            if outsider
                .policy
                .trust_members
                .iter()
                .any(|m| m.key == key.public_key())
            {
                return Err("outsider key unexpectedly belongs to the request trust set".into());
            }
            let trusted_key = credential.issuer;
            let member = outsider
                .policy
                .trust_members
                .iter_mut()
                .find(|member| member.key == trusted_key)
                .ok_or("missing original signer")?;
            member.key = key.public_key();
            credential.issuer = member.key;
            credential.credential = poseidon::issue(
                &credential.credential.document,
                &credential.credential.proof_config,
                &key,
                credential.credential.salt,
            )?;
            // Render a complete signature and membership path under a temporary
            // policy, then restore the actual request root at the circuit ABI.
            let outsider_input = render(plan, &outsider, digest, &trace)?;
            statement.input_commitment =
                credential::dataset_commitment(&outsider.credentials, SALT)?;
            (
                replace_field(
                    &outsider_input,
                    "issuer_root",
                    field(&honest, "issuer_root")?,
                )?,
                json!({"accepted_issuer_root":hex(&envelope.issuer_root),"host_admission_bypassed":true}),
            )
        }
        other => return Err(format!("unknown alteration {other}").into()),
    };
    let layout = Layout::new(plan);
    let words = layout.reconstruct_authenticated_with_envelope(plan, &statement, &envelope)?;
    altered = replace_field(
        &altered,
        "statement_binding",
        &format!(
            "\"0x{}\"",
            hex(words.last().ok_or("missing statement binding")?)
        ),
    )?;
    if alteration == "request-digest-altered" {
        statement.request_digest = digest;
    }
    if alteration == "dataset-commitment-altered" {
        statement.input_commitment = commitment;
    }
    let expected = layout.reconstruct_authenticated_with_envelope(plan, &statement, &envelope)?;
    if altered == honest {
        return Err("alteration left the witness unchanged".into());
    }
    Ok(Witnesses {
        honest,
        altered,
        altered_inputs: public_input_bytes(&words),
        expected_inputs: public_input_bytes(&expected),
        detail,
    })
}

fn anti_join_input(plan: &Plan, trace: &Trace) -> AnyResult<usize> {
    fn inputs(predicate: &Predicate) -> Vec<u32> {
        match predicate {
            Predicate::Not(inner) => match inner.as_ref() {
                Predicate::Exists(inputs) => inputs.clone(),
                Predicate::SemiJoin(input) => vec![*input],
                _ => inputs(inner),
            },
            Predicate::And(left, right) | Predicate::Or(left, right) => {
                let mut result = inputs(left);
                result.extend(inputs(right));
                result
            }
            _ => vec![],
        }
    }
    for node in plan.nodes() {
        if let Operator::Closed(ClosedOperator::Filter { predicate, .. }) = &node.operator {
            if let Some(table) = inputs(predicate)
                .into_iter()
                .map(|id| id as usize)
                .find(|&id| !trace.tables[id].rows.is_empty())
            {
                return Ok(table);
            }
        }
    }
    Err("no nonempty NOT EXISTS input table in covering-returned witness".into())
}

fn field<'a>(input: &'a str, name: &str) -> AnyResult<&'a str> {
    let prefix = format!("{name} = ");
    let mut fields = input.lines().filter_map(|line| line.strip_prefix(&prefix));
    let value = fields
        .next()
        .ok_or_else(|| format!("missing witness field {name}"))?;
    if fields.next().is_some() {
        return Err(format!("duplicate witness field {name}").into());
    }
    Ok(value)
}

fn replace_field(input: &str, name: &str, replacement: &str) -> AnyResult<String> {
    let original = field(input, name)?;
    Ok(input.replacen(
        &format!("{name} = {original}\n"),
        &format!("{name} = {replacement}\n"),
        1,
    ))
}

fn opening_slot(opening: &str, index: usize) -> AnyResult<std::ops::Range<usize>> {
    // The renderer emits each raw quad as an inline table and its string
    // values as hex field words. Braces delimit nested structs.
    let mut start = 0;
    let mut depth = 0;
    let mut slot = 0;
    for (i, byte) in opening.bytes().enumerate() {
        if byte == b'{' {
            if depth == 0 {
                start = i;
            }
            depth += 1;
        } else if byte == b'}' {
            depth -= 1;
            if depth == 0 {
                if slot == index {
                    return Ok(start..i + 1);
                }
                slot += 1;
            }
        }
    }
    Err(format!("missing credential opening slot {index}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_execute_assertions_are_witness_refusals() {
        let error = |tool: &str, stderr: &str| DriverError::Tool {
            tool: tool.into(),
            stderr: stderr.into(),
        };
        assert!(is_circuit_assertion(&error(
            "nargo execute",
            "Assertion failed: bad binding"
        )));
        assert!(!is_circuit_assertion(&error(
            "nargo execute",
            "Failed to parse Prover.toml"
        )));
        assert!(!is_circuit_assertion(&error(
            "nargo",
            "Assertion failed: compiler error"
        )));
    }

    #[test]
    fn all_alterations_reach_the_circuit_witness_boundary() -> AnyResult<()> {
        for case in cases(None)? {
            let alteration = alteration(&case).unwrap();
            let fixture = case.issue()?;
            let (plan, _) = case.admit(&fixture, &mut json!({}))?;
            let Witnesses {
                honest,
                altered,
                altered_inputs,
                expected_inputs,
                detail,
            } = witnesses(&plan, &fixture, [7; 32], alteration)?;
            assert_ne!(honest, altered, "{alteration}");
            assert!(!expected_inputs.is_empty());
            assert_eq!(
                altered_inputs != expected_inputs,
                matches!(
                    alteration,
                    "request-digest-altered" | "dataset-commitment-altered"
                )
            );
            match alteration {
                "public-result-true" => assert_eq!(field(&altered, "result")?, "true"),
                "anti-join-row-removed" => {
                    let table = format!("t{}", detail["table"]);
                    assert!(field(&honest, &table)?.starts_with("{ len = 1,"));
                    assert!(field(&altered, &table)?.starts_with("{ len = 0,"));
                }
                "credential-quad-omitted" => {
                    let raw = field(&altered, "credential_0")?;
                    let omitted = detail["omitted_quad"].as_u64().unwrap() as usize;
                    let empty = fixture.credentials[0].credential.count as usize;
                    assert_eq!(
                        raw[opening_slot(raw, omitted)?],
                        raw[opening_slot(raw, empty)?]
                    );
                    assert_eq!(field(&altered, "counts")?, field(&honest, "counts")?);
                }
                "request-digest-altered" => assert_ne!(
                    field(&altered, "request_digest")?,
                    field(&honest, "request_digest")?
                ),
                "dataset-commitment-altered" => assert_ne!(
                    field(&altered, "input_commitment")?,
                    field(&honest, "input_commitment")?
                ),
                "issuer-key-outside-root" => {
                    assert_eq!(
                        field(&altered, "issuer_root")?,
                        field(&honest, "issuer_root")?
                    );
                    assert_ne!(
                        field(&altered, "credential_proof_0")?,
                        field(&honest, "credential_proof_0")?
                    );
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    }
}
