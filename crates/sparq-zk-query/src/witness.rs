//! Render the interpreter's complete table trace for generated-package execution.

use crate::{
    interp::{row_key, Cell, CredentialCells, EncodeTerm, ResultValue, Trace},
    plan::{GenerationMode, Operator, Parameter, Plan, ResultForm, Schema, Slot},
    Error,
};
use std::{collections::HashMap, fmt::Write};

#[path = "witness_indexed.rs"]
mod indexed;

/// A research execution input. The method layer supplies its stored request digest.
pub fn prover_toml(
    plan: &Plan,
    credentials: &[CredentialCells],
    encoder: &impl EncodeTerm,
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
) -> Result<String, Error> {
    plan.access_for_mode(GenerationMode::Operator)?;
    prover_toml_with_scan_dataset(
        plan,
        credentials,
        encoder,
        trace,
        request_digest,
        presentation_salt,
        || {
            let cap = plan.capacity();
            padded_scan_dataset(
                credentials,
                std::iter::repeat_n(cap.quads_per_credential, cap.credentials as usize),
            )
        },
    )
}

fn prover_toml_with_scan_dataset(
    plan: &Plan,
    credentials: &[CredentialCells],
    encoder: &impl EncodeTerm,
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    scan_dataset: impl FnOnce() -> Vec<Option<[Cell; 3]>>,
) -> Result<String, Error> {
    if trace.tables.len() != plan.nodes().len() {
        return Err(Error::Invalid("trace node count".into()));
    }
    let input_commitment = crate::statement::dataset_commitment(credentials, presentation_salt)?;
    let statement = crate::statement::Statement {
        request_digest,
        input_commitment,
        signature_mode: 0,
        result: trace.witness_result(plan)?,
        result_digest: [0; 32],
    };
    let words = crate::statement::Layout::new(plan).reconstruct(plan, &statement, encoder)?;
    let statement_binding = words.last().expect("statement binding");
    let mut out = String::new();
    writeln!(
        out,
        "input_commitment = {}",
        array(input_commitment.iter().map(u8::to_string))
    )
    .unwrap();
    writeln!(out, "signature_mode = 0").unwrap();
    writeln!(out, "statement_binding = {}", field(*statement_binding)).unwrap();
    writeln!(
        out,
        "presentation_salt = {}",
        array(presentation_salt.iter().map(u8::to_string))
    )
    .unwrap();
    writeln!(
        out,
        "request_digest = {}",
        array(request_digest.iter().map(u8::to_string))
    )
    .unwrap();
    let bounds = plan.bounds();
    writeln!(
        out,
        "bounds = [{}, {}, {}]",
        bounds.credentials, bounds.quads_per_credential, bounds.rows_per_table
    )
    .unwrap();
    let mut parameters = plan
        .parameters()
        .iter()
        .filter_map(|p| {
            if let Parameter::Term(t) = p {
                Some(encoder.encode(t).map(cell))
            } else {
                None
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    if parameters.is_empty() {
        parameters.push(cell(Cell::default()));
    }
    writeln!(out, "parameters = {}", array(parameters)).unwrap();
    let mut indices: Vec<_> = plan
        .parameters()
        .iter()
        .filter_map(|p| {
            if let Parameter::Index(n) = p {
                Some(n.to_string())
            } else {
                None
            }
        })
        .collect();
    if indices.is_empty() {
        indices.push("0".into());
    }
    writeln!(out, "indices = {}", array(indices)).unwrap();
    let result = match (plan.form(), &statement.result) {
        (ResultForm::Ask, ResultValue::Ask(v)) => v.to_string(),
        (ResultForm::Construct, ResultValue::Construct(rows)) => {
            let labels = array(
                trace
                    .graph_labels
                    .iter()
                    .map(|pair| array(pair.map(|n| n.to_string()))),
            );
            writeln!(out, "graph_labels = {labels}").unwrap();
            padded_table(rows, plan.graph_capacity(), 3)
        }
        (ResultForm::Select, ResultValue::Select { rows, variables }) => {
            let expected: Vec<_> = plan
                .result_schema()
                .variables
                .iter()
                .map(|&v| plan.variable_names()[v as usize].clone())
                .collect();
            if *variables != expected {
                return Err(Error::Invalid("result variables".into()));
            }
            table(rows, plan.result_schema())?
        }
        _ => return Err(Error::Invalid("result form".into())),
    };
    writeln!(out, "result = {result}").unwrap();
    let cap = plan.capacity();
    if credentials.len() > cap.credentials as usize
        || credentials
            .iter()
            .any(|c| c.quads.len() > cap.quads_per_credential as usize)
    {
        return Err(Error::Capacity("witness credentials".into()));
    }
    let mut padded = vec![];
    let mut counts = vec![];
    for c in 0..cap.credentials as usize {
        let quads = credentials.get(c).map_or(&[][..], |c| c.quads.as_slice());
        counts.push(quads.len().to_string());
        let mut encoded = vec![];
        for q in 0..cap.quads_per_credential as usize {
            encoded.push(array(
                quads
                    .get(q)
                    .copied()
                    .unwrap_or([Cell::default(); 4])
                    .into_iter()
                    .map(cell),
            ));
        }
        padded.push(array(encoded));
    }
    writeln!(
        out,
        "credentials = {}\ncounts = {}\ncredential_count = {}",
        array(padded),
        array(counts),
        credentials.len()
    )
    .unwrap();
    for (i, (t, node)) in trace.tables.iter().zip(plan.nodes()).enumerate() {
        writeln!(out, "t{i} = {}", table(&t.rows, &node.output)?).unwrap();
    }
    if plan
        .nodes()
        .iter()
        .any(|node| matches!(node.operator, Operator::Scan(_)))
    {
        let access = plan.indexed();
        if access.scans.is_empty() {
            append_scan_hints(plan, encoder, trace, &scan_dataset(), &mut out)?;
        } else {
            let params = crate::interp::parameter_cells(plan.parameters(), encoder)?;
            for scan in &access.scans {
                let mut rows = vec![];
                let run = access.run.unwrap() as usize;
                for c in 0..plan.capacity().credentials as usize {
                    if let Some(slot) = credentials.get(c) {
                        for i in indexed::offsets(plan, &access, scan, &slot.quads, &params)? {
                            let [s, p, o, _] = slot.quads[i];
                            rows.push(Some([s, p, o]));
                        }
                    }
                    rows.resize((c + 1) * run, None);
                }
                append_one_scan(plan, encoder, trace, &rows, &mut out, scan.node)?;
            }
        }
    }
    Ok(out)
}

fn padded_scan_dataset(
    credentials: &[CredentialCells],
    capacities: impl IntoIterator<Item = u32>,
) -> Vec<Option<[Cell; 3]>> {
    #[cfg(test)]
    SCAN_DATASET_BUILDS.set(SCAN_DATASET_BUILDS.get() + 1);
    capacities
        .into_iter()
        .enumerate()
        .flat_map(|(c, capacity)| {
            (0..capacity as usize).map(move |q| {
                credentials
                    .get(c)
                    .and_then(|credential| credential.quads.get(q))
                    .map(|quad| [quad[0], quad[1], quad[2]])
            })
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    static SCAN_DATASET_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn append_scan_hints(
    plan: &Plan,
    encoder: &impl EncodeTerm,
    trace: &Trace,
    dataset: &[Option<[Cell; 3]>],
    out: &mut String,
) -> Result<(), Error> {
    for node_id in 0..plan.nodes().len() {
        append_one_scan(plan, encoder, trace, dataset, out, node_id)?;
    }
    Ok(())
}

fn append_one_scan(
    plan: &Plan,
    encoder: &impl EncodeTerm,
    trace: &Trace,
    dataset: &[Option<[Cell; 3]>],
    out: &mut String,
    node_id: usize,
) -> Result<(), Error> {
    let node = &plan.nodes()[node_id];
    let Operator::Scan(pattern) = &node.operator else {
        return Ok(());
    };
    let mut constants = [Cell::default(); 3];
    for (p, slot) in pattern.iter().enumerate() {
        if let Slot::Parameter(id) = slot {
            let Parameter::Term(term) = &plan.parameters()[*id as usize] else {
                return Err(Error::Invalid("scan term parameter".into()));
            };
            constants[p] = encoder.encode(term)?;
        }
    }
    let mut target = vec![0; dataset.len()];
    let mut source = vec![0; node.output.capacity as usize];
    let mut seen = vec![false; source.len()];
    let rows = &trace.tables[node_id].rows;
    let mut positions = HashMap::with_capacity(rows.len());
    for (r, row) in rows.iter().enumerate() {
        positions.entry(row_key(row)).or_insert(r);
    }
    for (i, triple) in dataset.iter().enumerate() {
        let Some(triple) = triple else { continue };
        let mut row = vec![Cell::default(); node.output.variables.len()];
        let mut matches = true;
        for (p, slot) in pattern.iter().enumerate() {
            match slot {
                Slot::Parameter(_) => matches &= triple[p].same_term(constants[p]),
                Slot::Variable(v) => {
                    let col = node
                        .output
                        .variables
                        .iter()
                        .position(|a| a == v)
                        .expect("scan column");
                    matches &= row[col].bind_scan_cell(triple[p]);
                }
            }
        }
        if !matches {
            continue;
        }
        if let Some(&r) = positions.get(&row_key(&row)) {
            target[i] = r as u32;
            if !seen[r] {
                source[r] = i as u32;
                seen[r] = true;
            }
        }
    }
    writeln!(
        out,
        "target_{node_id} = {}",
        array(target.iter().map(u32::to_string))
    )
    .unwrap();
    writeln!(
        out,
        "source_{node_id} = {}",
        array(source.iter().map(u32::to_string))
    )
    .unwrap();
    Ok(())
}

fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(", "))
}
fn field(word: [u8; 32]) -> String {
    format!(
        "\"0x{}\"",
        word.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
fn cell(c: Cell) -> String {
    format!("{{ bound = {}, kind = {}, enc = {}, key_class = {}, key = {}, dt = {}, lang = {}, scope = {} }}",c.bound,c.kind,field(c.enc),c.key_class,field(c.key),field(c.dt),field(c.lang),c.scope)
}
fn table(rows: &[Vec<Cell>], schema: &Schema) -> Result<String, Error> {
    if rows.len() > schema.capacity as usize {
        return Err(Error::Capacity("witness table".into()));
    }
    if rows.iter().any(|r| r.len() != schema.variables.len()) {
        return Err(Error::Invalid("witness row width".into()));
    }
    Ok(padded_table(
        rows,
        schema.capacity as usize,
        schema.abi_width(),
    ))
}

fn padded_table(rows: &[Vec<Cell>], capacity: usize, width: usize) -> String {
    let mut padded: Vec<_> = rows
        .iter()
        .map(|r| {
            if r.is_empty() {
                array([cell(Cell::default())])
            } else {
                array(r.iter().copied().map(cell))
            }
        })
        .collect();
    padded.resize(
        capacity,
        array(std::iter::repeat_n(cell(Cell::default()), width)),
    );
    format!("{{ len = {}, rows = {} }}", rows.len(), array(padded))
}

/// Render a canonical issuer-only witness with the compiled trust-set depth.
/// Credentials carry canonical trust-member paths supplied independently of the proof.
pub fn prover_toml_authenticated(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    issuer_root: [u8; 32],
) -> Result<String, Error> {
    prover_toml_authenticated_with_envelope(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        &crate::statement::EnvelopeInputs::issuer_only(issuer_root),
    )
}

/// Render canonical issuer and envelope inputs with no private holder/status evidence.
/// Use `prover_toml_enveloped` when the stored policy requires private evidence.
pub fn prover_toml_authenticated_with_envelope(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
) -> Result<String, Error> {
    envelope::render_canonical(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        envelope::CanonicalInput {
            public: envelope,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        },
    )
}

/// Render the canonical envelope in revealed mode after native signature checks.
pub fn prover_toml_revealed(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
) -> Result<String, Error> {
    let revealed = revealed_inputs(plan, credentials)?;
    envelope::render_canonical(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        envelope::CanonicalInput {
            public: envelope,
            evidence: &EnvelopeWitness::default(),
            revealed: Some(&revealed),
        },
    )
}

/// Render the suite-opening fixture, without canonical envelope claims.
pub fn prover_toml_suite_fixture(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    issuer_root: [u8; 32],
) -> Result<String, Error> {
    prover_toml_suite_fixture_with_envelope(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        &crate::statement::EnvelopeInputs::issuer_only(issuer_root),
    )
}

/// Encode public words for the suite-opening fixture.
pub fn prover_toml_suite_fixture_with_envelope(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
) -> Result<String, Error> {
    plan.access_for_mode(GenerationMode::Suite)?;
    prover_toml_authenticated_mode(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        envelope,
        Authentication {
            revealed: None,
            canonical_envelope: false,
        },
    )
}

/// Render the suite-opening fixture in revealed-signature mode.
pub fn prover_toml_suite_fixture_revealed(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
) -> Result<String, Error> {
    plan.access_for_mode(GenerationMode::Suite)?;
    let revealed = revealed_inputs(plan, credentials)?;
    prover_toml_authenticated_mode(
        plan,
        credentials,
        trace,
        request_digest,
        presentation_salt,
        envelope,
        Authentication {
            revealed: Some(&revealed),
            canonical_envelope: false,
        },
    )
}

fn revealed_inputs(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
) -> Result<crate::statement::RevealedInputs, Error> {
    let issuers = crate::issuer_policy::IssuerPolicy::Listed;
    let signatures = crate::statement::RevealedSignature::collect(credentials, &issuers)?;
    let members = credentials
        .iter()
        .map(crate::credential::Credential::trust_member)
        .collect::<Result<Vec<_>, _>>()?;
    crate::statement::RevealedInputs::verify_for_profile(
        plan.opening_profile(),
        &signatures,
        &issuers,
        &members,
    )
}

struct Authentication<'a> {
    revealed: Option<&'a crate::statement::RevealedInputs>,
    canonical_envelope: bool,
}
fn prover_toml_authenticated_mode(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
    authentication: Authentication<'_>,
) -> Result<String, Error> {
    let Authentication {
        revealed,
        canonical_envelope,
    } = authentication;
    let issuer_root = envelope.issuer_root;
    use crate::credential::SuiteEncoder;
    use sha2::{Digest, Sha256};
    use sparq_merkle_suite::poseidon as suite;
    use sparq_zk::{field::field_to_hex, sig};
    let cells = credentials
        .iter()
        .enumerate()
        .map(|(i, c)| c.cells_with_profile(i as u32, plan.opening_profile()))
        .collect::<Result<Vec<_>, _>>()?;
    plan.check_credential_counts(&cells.iter().map(|c| c.quads.len()).collect::<Vec<_>>())?;
    let input_commitment = crate::credential::dataset_commitment(credentials, presentation_salt)?;
    let capacities = plan.credential_quad_capacities();
    let opening = plan.opening_profile().limits();
    let access = plan.validated_access()?;
    let mut index_inputs = String::new();
    let mut raw = vec![];
    let mut proofs = vec![];
    for (c, &capacity) in capacities.iter().enumerate() {
        if access.run.is_some() {
            indexed::render(
                &mut index_inputs,
                plan,
                &access,
                c,
                credentials.get(c),
                cells.get(c),
            )?;
        }
        let mut quads = vec![];
        if let Some(credential) = credentials.get(c) {
            if !canonical_envelope && credential.issuer_root()? != issuer_root {
                return Err(Error::Invalid("issuer membership root".into()));
            }
            if access.scans.is_empty() {
                for q in credential.quads()? {
                    quads.push(quad_opening(Some(&q), opening.object as usize)?);
                }
            }
            let config: [u8; 32] =
                Sha256::digest(credential.credential.proof_config.as_bytes()).into();
            let w = sig::in_circuit_witness(
                &credential.issuer,
                &credential.signed_message()?,
                &credential.credential.signature,
            )
            .ok_or_else(|| Error::Invalid("suite signature witness".into()))?;
            let salts = (0..capacity)
                .map(|i| {
                    field_to_hex(&if i < credential.credential.count {
                        suite::leaf_salt(credential.credential.salt, i)
                    } else {
                        sparq_merkle_suite::Fr::from(0u64)
                    })
                })
                .collect::<Vec<_>>();
            let metadata = credential.metadata()?;
            let created = metadata_opening(
                metadata.created.as_ref(),
                crate::credential::CREATION_CAPACITY,
            )?;
            let method = resource_opening(
                metadata.verification_method.as_ref(),
                crate::credential::METHOD_CAPACITY,
            )?;
            let mut proof = serde_json::json!({"created":created,"method":method,"salt":field_to_hex(&credential.credential.salt),"salts":salts,
            "config":[u128::from_be_bytes(config[..16].try_into().unwrap()).to_string(),u128::from_be_bytes(config[16..].try_into().unwrap()).to_string()],
            "pk":{"x":field_to_hex(&w.pk_x),"y":field_to_hex(&w.pk_y)},"r":{"x":field_to_hex(&w.r_x),"y":field_to_hex(&w.r_y)},
            "s":field_to_hex(&w.s),"e":field_to_hex(&w.e),"e_k":field_to_hex(&w.e_k),"issuer_index":credential.issuer_index,
            "issuer_siblings":({
                let mut path=credential.issuer_siblings.iter().map(field_to_hex).collect::<Vec<_>>();path.resize(4,"0".into());path
            })});
            if revealed.is_some() {
                proof["r"] = serde_json::json!({"x":"0","y":"0"});
                for name in ["s", "e", "e_k"] {
                    proof[name] = serde_json::json!("0");
                }
            }
            proofs.push(proof);
        } else {
            proofs.push(serde_json::json!({"created":metadata_opening(None, crate::credential::CREATION_CAPACITY)?,
                "method":resource_opening(None, crate::credential::METHOD_CAPACITY)?,"salt":"0","salts":vec!["0";capacity as usize],"config":["0","0"],
                "pk":{"x":"0","y":"0"},"r":{"x":"0","y":"0"},"s":"0","e":"0","e_k":"0","issuer_index":0,"issuer_siblings":vec!["0";4]}));
        }
        if access.scans.is_empty() {
            quads.resize(
                capacity as usize,
                quad_opening(None, opening.object as usize)?,
            );
            raw.push(serde_json::Value::Array(quads));
        }
    }
    let mut literals = Vec::new();
    for credential in credentials {
        for quad in credential.quads()? {
            if let oxrdf::Term::Literal(_) = &quad.object {
                literals.push((SuiteEncoder.encode(&quad.object)?, quad.object));
            }
        }
    }
    render_slots(
        plan,
        trace,
        request_digest,
        presentation_salt,
        envelope,
        Slots {
            out: index_inputs,
            cells: &cells,
            input_commitment,
            revealed,
            canonical_envelope,
            raw,
            proofs,
            literals,
        },
    )
}

struct Slots<'a> {
    out: String,
    cells: &'a [CredentialCells],
    input_commitment: [u8; 32],
    revealed: Option<&'a crate::statement::RevealedInputs>,
    canonical_envelope: bool,
    raw: Vec<serde_json::Value>,
    proofs: Vec<serde_json::Value>,
    literals: Vec<(Cell, oxrdf::Term)>,
}

fn render_slots(
    plan: &Plan,
    trace: &Trace,
    request_digest: [u8; 32],
    presentation_salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
    slots: Slots<'_>,
) -> Result<String, Error> {
    use crate::credential::SuiteEncoder;
    let Slots {
        mut out,
        cells,
        input_commitment,
        revealed,
        canonical_envelope,
        raw,
        proofs,
        literals,
    } = slots;
    let issuer_root = envelope.issuer_root;
    let opening = plan.opening_profile().limits();
    let statement = crate::statement::Statement {
        request_digest,
        input_commitment,
        signature_mode: u8::from(revealed.is_none()),
        result: trace.witness_result(plan)?,
        result_digest: trace.result_digest,
    };
    let words = crate::statement::Layout::new(plan)
        .reconstruct_authenticated_mode(plan, &statement, envelope, revealed)?;
    let cap = plan.capacity();
    let capacities = plan.credential_quad_capacities();
    let base = prover_toml_with_scan_dataset(
        plan,
        cells,
        &SuiteEncoder,
        trace,
        request_digest,
        presentation_salt,
        || {
            let mut scan_dataset = padded_scan_dataset(cells, capacities.iter().copied());
            if canonical_envelope {
                // The default-graph view masks the reserved issuer slots while
                // preserving the full physical length of the target array.
                scan_dataset.extend(std::iter::repeat_n(None, cap.credentials as usize));
            }
            scan_dataset
        },
    )?;
    for line in base.lines() {
        if line.starts_with("credentials = ") {
            for (c, credential) in raw.iter().enumerate() {
                writeln!(out, "credential_{c} = {}", json_toml(credential)).unwrap();
            }
        } else if line.starts_with("input_commitment = ") {
            writeln!(
                out,
                "input_commitment = {}",
                array(input_commitment.iter().map(u8::to_string))
            )
            .unwrap();
        } else if line.starts_with("signature_mode = ") {
            writeln!(out, "signature_mode = {}", statement.signature_mode).unwrap();
        } else if line.starts_with("statement_binding = ") {
            writeln!(out, "statement_binding = {}", field(*words.last().unwrap())).unwrap();
        } else {
            writeln!(out, "{line}").unwrap();
        }
    }
    writeln!(out, "issuer_root = {}", field(issuer_root)).unwrap();
    writeln!(out, "issuer_depth = {}", envelope.issuer_depth).unwrap();
    writeln!(out, "holder_required = {}", envelope.holder_required).unwrap();
    writeln!(
        out,
        "holder_issuers_present = {}",
        envelope.holder_issuers_present
    )
    .unwrap();
    writeln!(
        out,
        "holder_issuer_count = {}",
        envelope.holder_issuer_count
    )
    .unwrap();
    writeln!(
        out,
        "holder_issuers = {}",
        array(envelope.holder_issuers.iter().copied().map(field))
    )
    .unwrap();
    writeln!(out, "status_required = {}", envelope.status_required).unwrap();
    writeln!(
        out,
        "allow_missing_status = {}",
        envelope.allow_missing_status
    )
    .unwrap();
    writeln!(out, "snapshot_root = {}", field(envelope.snapshot_root)).unwrap();
    writeln!(out, "snapshot_depth = {}", envelope.snapshot_depth).unwrap();
    writeln!(out, "validity_required = {}", envelope.validity_required).unwrap();
    writeln!(out, "now = {}", envelope.now).unwrap();
    writeln!(out, "freshness_required = {}", envelope.freshness_required).unwrap();
    writeln!(out, "earliest_created = {}", envelope.earliest_created).unwrap();
    writeln!(
        out,
        "result_digest = {}",
        array(statement.result_digest.iter().map(u8::to_string))
    )
    .unwrap();
    let (count, blocks) = match revealed {
        Some(revealed) => revealed.words(plan)?,
        None => crate::statement::RevealedInputs::hidden(cap.credentials as usize),
    };
    writeln!(out, "revealed_count = {count}").unwrap();
    for (name, block) in crate::statement::REVEALED_BLOCKS.iter().zip(blocks) {
        writeln!(out, "{name} = {}", array(block.into_iter().map(field))).unwrap();
    }
    for (c, proof) in proofs.iter().enumerate() {
        writeln!(out, "credential_proof_{c} = {}", json_toml(proof)).unwrap();
    }
    let mut quad_bounds = plan.credential_quad_bounds();
    quad_bounds.resize(cap.credentials as usize, 0);
    writeln!(
        out,
        "credential_quad_bounds = {}",
        array(quad_bounds.iter().map(u32::to_string))
    )
    .unwrap();
    // The table encoding is the binding, so no private location selects the source.
    // Include request literals as VALUES can also feed a value-consuming operator.
    let mut public_literals = Vec::new();
    for parameter in plan.parameters() {
        if let Parameter::Term(term @ oxrdf::Term::Literal(_)) = parameter {
            public_literals.push(SuiteEncoder.encode(term)?);
        }
    }
    let string_datatype = SuiteEncoder
        .encode(&oxrdf::Literal::new_simple_literal("").into())?
        .dt;
    for (i, node) in plan.nodes().iter().enumerate() {
        if let Operator::Filter(input, expr) = &node.operator {
            let input = *input as usize;
            let columns = crate::codegen::read_columns(expr, &plan.nodes()[input].output.variables);
            if columns.is_empty() {
                continue;
            }
            let mut reads = Vec::new();
            for r in 0..plan.nodes()[input].output.capacity as usize {
                let mut row = Vec::new();
                for &column in &columns {
                    let cell = trace.tables[input].rows.get(r).map(|row| row[column]);
                    let term = if let Some(cell) = cell.filter(|c| {
                        c.bound
                            && c.kind == 3
                            && !public_literals.contains(c)
                            && !(crate::codegen::identity_string_reads(expr)
                                && c.dt == string_datatype)
                    }) {
                        Some(match literals.iter().find(|(c, _)| *c == cell) {
                            Some((_, term)) => term.clone(),
                            None => crate::witness_closed::computed(cell).map_err(|e| match e {
                                Error::Capacity(_) => e,
                                _ => Error::Invalid("expression read opening".into()),
                            })?,
                        })
                    } else {
                        None
                    };
                    row.push(read_opening(plan)(term.as_ref(), opening.object as usize)?);
                }
                reads.push(serde_json::Value::Array(row));
            }
            writeln!(
                out,
                "reads_{i} = {}",
                json_toml(&serde_json::Value::Array(reads))
            )
            .unwrap();
        }
    }
    Ok(out)
}

/// The value-read opening renderer of one plan. Under an indexed opening a read
/// renders the full object backing and admits the comparison-key classes the
/// circuit reads as values; every other profile renders the scalar read.
/// Ordinary and closed value reads select the same way, as the generated read
/// checkers do (`codegen::read_checker`).
pub(crate) type ReadOpening = fn(Option<&oxrdf::Term>, usize) -> Result<serde_json::Value, Error>;
pub(crate) fn read_opening(plan: &Plan) -> ReadOpening {
    if matches!(
        plan.opening_profile(),
        crate::capacity::OpeningProfile::Indexed { .. }
    ) {
        indexed_read_opening
    } else {
        value_read_opening
    }
}

/// A filter read under an indexed opening. The circuit reads as values the
/// `xsd:string` literals and the literals whose comparison key carries the
/// decimal, date, date-time or boolean class, so a literal outside those is
/// refused by name rather than opened. The admitted set is read by class rather
/// than by datatype name, so the integer subtypes are admitted by class; a
/// datatype IRI longer than the 41-byte datatype capacity, such as
/// `xsd:unsignedInt`, is refused as `term opening datatype bytes` (examples in
/// `skills/zk-query-proofs/SKILL.md`). A
/// selector's own literals go through the key check instead, under
/// `codegen_indexed`, and carry no rule of their own here.
pub(crate) fn indexed_read_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    if let Some(oxrdf::Term::Literal(literal)) = term {
        use sparq_merkle_suite::key_class::{BOOLEAN, DATE, DATE_TIME, DECIMAL};
        let string = literal.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string";
        let class = sparq_merkle_suite::comparison_key(literal)[0];
        if !string && !matches!(class, DECIMAL | DATE | DATE_TIME | BOOLEAN) {
            return Err(Error::Unsupported("indexed read datatype".into()));
        }
    }
    term_opening_with_capacity(term, capacity)
}

// Identity-only source terms do not need the narrower scalar parser profile.
// Admit those bounds only when a private lexical opening is consumed as a value.
pub(crate) fn value_read_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    if let Some(oxrdf::Term::Literal(literal)) = term {
        match literal.datatype().as_str() {
            "http://www.w3.org/2001/XMLSchema#string" => {}
            "http://www.w3.org/2001/XMLSchema#integer"
            | "http://www.w3.org/2001/XMLSchema#decimal"
            | "http://www.w3.org/2001/XMLSchema#date"
            | "http://www.w3.org/2001/XMLSchema#dateTime"
            | "http://www.w3.org/2001/XMLSchema#boolean" => {
                if literal.value().len() > crate::credential::SCALAR_CAPACITY {
                    return Err(Error::Capacity("read scalar lexical bytes".into()));
                }
            }
            _ => return Err(Error::Unsupported("N0 credential value datatype".into())),
        }
    }
    term_opening_with_capacity(term, capacity)
}

fn quad_opening(quad: Option<&oxrdf::Quad>, size: usize) -> Result<serde_json::Value, Error> {
    let mut object = term_opening_with_capacity(quad.map(|q| &q.object), size)?;
    object.as_object_mut().unwrap().remove("bound");
    Ok(serde_json::json!({
        "subject":resource_digest(quad.map(|q|oxrdf::Term::from(q.subject.clone())).as_ref())?,
        "predicate":resource_digest(quad.map(|q|oxrdf::Term::NamedNode(q.predicate.clone())).as_ref())?,
        "object":object,
    }))
}

/// A credential subject or predicate as `{kind, framed}`: the suite's framed term
/// digest, which the signed root binds; padding is all zero.
fn resource_digest(term: Option<&oxrdf::Term>) -> Result<serde_json::Value, Error> {
    let Some(term) = term else {
        return Ok(serde_json::json!({"kind":0,"framed":"0"}));
    };
    let kind = match term {
        oxrdf::Term::NamedNode(_) => 1,
        oxrdf::Term::BlankNode(_) => 2,
        _ => return Err(Error::Invalid("credential resource term".into())),
    };
    let framed = sparq_merkle_suite::poseidon::resource_digest(term)
        .map_err(|_| Error::Invalid("credential resource digest".into()))?;
    Ok(serde_json::json!({"kind":kind,"framed":sparq_zk::field::field_to_hex(&framed)}))
}
fn resource_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    let mut raw = term_opening_with_capacity(term, capacity)?;
    let fields = raw.as_object_mut().unwrap();
    for key in [
        "bound",
        "datatype",
        "datatype_len",
        "language",
        "language_len",
        "key",
    ] {
        fields.remove(key);
    }
    Ok(raw)
}
fn metadata_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    let mut opening = term_opening_with_capacity(term, capacity)?;
    if term.is_none() {
        opening["bound"] = serde_json::json!(false);
    }
    Ok(opening)
}
fn term_opening_with_capacity(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    term_opening(
        term,
        capacity,
        (
            crate::credential::DATATYPE_CAPACITY,
            "term opening datatype bytes",
        ),
        (
            crate::credential::LANGUAGE_CAPACITY,
            "term opening language bytes",
        ),
    )
}
fn term_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
    (datatype, datatype_limit): (usize, &'static str),
    (language, language_limit): (usize, &'static str),
) -> Result<serde_json::Value, Error> {
    let (kind, text, dt, lang, key) = match term {
        None => (0, "", "", "", [0; 31]),
        Some(oxrdf::Term::NamedNode(n)) => (1, n.as_str(), "", "", [0; 31]),
        Some(oxrdf::Term::BlankNode(n)) => (2, n.as_str(), "", "", [0; 31]),
        Some(oxrdf::Term::Literal(l)) => (
            3,
            l.value(),
            l.datatype().as_str(),
            l.language().unwrap_or(""),
            sparq_merkle_suite::comparison_key(l),
        ),
        Some(oxrdf::Term::Triple(_)) => return Err(Error::Excluded("triple term".into())),
    };
    // The caller supplies the lexical, datatype and language bounds of this opening.
    let pad = |text: &str, capacity: usize, name: &'static str| -> Result<Vec<u8>, Error> {
        if text.len() > capacity {
            return Err(Error::Capacity(name.into()));
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.resize(capacity, 0);
        Ok(bytes)
    };
    let lexical = pad(text, capacity, "term opening bytes")?;
    let datatype = pad(dt, datatype, datatype_limit)?;
    let language = pad(lang, language, language_limit)?;
    Ok(
        serde_json::json!({"bound":term.is_some(),"kind":kind,"lexical":lexical,"lexical_len":text.len(),
        "datatype":datatype,"datatype_len":dt.len(),"language":language,"language_len":lang.len(),"key":key.as_slice()}),
    )
}
fn json_toml(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Array(values) => array(values.iter().map(json_toml)),
        serde_json::Value::Object(values) => format!(
            "{{ {} }}",
            values
                .iter()
                .map(|(k, v)| format!("{k} = {}", json_toml(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => value.to_string(),
    }
}

#[path = "witness_envelope.rs"]
mod envelope;
#[path = "witness_pq.rs"]
pub(crate) mod pq;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use envelope::{authenticated_issuers, authorize, render_authorized, CanonicalInput};
pub use envelope::{
    prover_toml_enveloped, CredentialEvidence, EnvelopeInput, EnvelopeWitness, HolderWitness,
    StatusWitness,
};
pub use pq::{envelope_inputs as pq_envelope_inputs, prover_toml_pq, HashHolderWitness, PqInput};

#[cfg(not(target_arch = "wasm32"))]
/// Render only after the native request has authorized the signing keys.
pub(crate) fn render_ecdsa(
    plan: &Plan,
    dataset: &crate::ecdsa::Dataset<'_>,
    trace: &Trace,
    digest: [u8; 32],
    salt: [u8; 32],
    envelope: &crate::statement::EnvelopeInputs,
    revealed: Option<&crate::statement::RevealedInputs>,
) -> Result<String, Error> {
    use crate::credential::SuiteEncoder;
    use serde_json::json;
    let limits = plan.opening_profile().limits();
    let bytes = plan
        .opening_profile()
        .ecdsa_bounds()
        .ok_or_else(|| Error::Invalid("RDFC profile".into()))?;
    let quad = |q: Option<&oxrdf::Quad>| -> Result<_, Error> {
        Ok(json!({
            "subject":resource_opening(q.map(|q|oxrdf::Term::from(q.subject.clone())).as_ref(), limits.resource as usize)?,
            "predicate":resource_opening(q.map(|q|oxrdf::Term::from(q.predicate.clone())).as_ref(),limits.resource as usize)?,
            "object":term_opening(
                q.map(|q| &q.object),
                limits.object as usize,
                (limits.datatype as usize, "term opening bytes"),
                (limits.language as usize, "term opening bytes"),
            )?,
        }))
    };
    let mut raw = vec![];
    let mut proofs = vec![];
    let mut literals = vec![];
    for (slot, n) in plan.credential_quad_capacities().into_iter().enumerate() {
        let mut rows = vec![];
        let mut document = vec![0; bytes.document_bytes as usize];
        let mut config = vec![0; bytes.config_bytes as usize];
        let mut x = [0; 32];
        let mut y = [0; 32];
        let mut signature = [0; 64];
        let mut siblings = vec!["0".to_string(); 4];
        let opening = dataset.openings.get(slot);
        let mut document_len = 0;
        let mut config_len = 0;
        if let Some(o) = opening {
            for q in &o.quads {
                rows.push(quad(Some(q))?);
                if matches!(q.object, oxrdf::Term::Literal(_)) {
                    literals.push((SuiteEncoder.encode(&q.object)?, q.object.clone()));
                }
            }
            let c = o.credential;
            document_len = c.document.len();
            config_len = c.proof_config.len();
            bytes.check(document_len, config_len)?;
            document[..document_len].copy_from_slice(c.document.as_bytes());
            config[..config_len].copy_from_slice(c.proof_config.as_bytes());
            x.copy_from_slice(&o.point.as_bytes()[1..33]);
            y.copy_from_slice(&o.point.as_bytes()[33..]);
            if revealed.is_none() {
                signature = o.normalized;
            }
            for (dst, w) in siblings.iter_mut().zip(&o.siblings) {
                *dst = crate::statement::hex(*w);
            }
        }
        if rows.len() > n as usize {
            return Err(Error::Capacity("per-credential quad count".into()));
        }
        rows.resize(n as usize, quad(None)?);
        raw.push(serde_json::Value::Array(rows));
        proofs.push(json!({
            "document":document,"document_len":document_len,"config":config,"config_len":config_len,
            "method":resource_opening(opening.map(|o|&o.method),limits.method as usize)?,
            "created":metadata_opening(opening.and_then(|o|o.created.as_ref()),limits.created as usize)?,
            "x":x,"y":y,"signature":signature.as_slice(),
            "membership":{"index":opening.map_or(0,|o|o.index).to_string(),"siblings":siblings}
        }));
    }
    let mut out = String::new();
    crate::witness_closed::append_reads(plan, &literals, trace, &mut out)?;
    render_slots(
        plan,
        trace,
        digest,
        salt,
        envelope,
        Slots {
            out,
            cells: &dataset.cells,
            input_commitment: dataset.commitment,
            canonical_envelope: true,
            revealed,
            raw,
            proofs,
            literals,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capacity::Bounds,
        credential::SuiteEncoder,
        interp::{evaluate, SAME_TERM_CHECKS},
        lower::lower,
    };
    use oxrdf::NamedNode;

    /// The key relation reads a selector literal as an integer, a decimal, a
    /// date, a date-time, a boolean or a string. Removing the check in
    /// `indexed_read_opening` makes the refusals below fail.
    #[test]
    fn an_indexed_value_read_admits_the_key_relation_s_selector_datatypes() {
        let typed = |value: &str, datatype: &str| {
            oxrdf::Term::Literal(oxrdf::Literal::new_typed_literal(
                value,
                NamedNode::new_unchecked(format!("http://www.w3.org/2001/XMLSchema#{}", datatype)),
            ))
        };
        let read = |term: oxrdf::Term| indexed_read_opening(Some(&term), 65);
        for (value, datatype) in [
            ("1", "int"),
            ("1", "long"),
            ("1", "byte"),
            ("1", "integer"),
            ("1.5", "decimal"),
            ("2026-01-01", "date"),
            ("2026-01-01T00:00:00Z", "dateTime"),
            ("true", "boolean"),
            ("a", "string"),
        ] {
            assert!(read(typed(value, datatype)).is_ok(), "{}", datatype);
        }
        // A plain literal is a string, and an IRI carries no key at all.
        assert!(
            read(oxrdf::Term::Literal(oxrdf::Literal::new_simple_literal(
                "a"
            )))
            .is_ok()
        );
        assert!(read(oxrdf::Term::NamedNode(NamedNode::new_unchecked("urn:s"))).is_ok());
        assert!(indexed_read_opening(None, 65).is_ok());
        for (value, datatype) in [
            ("1.5", "double"),
            ("1.5", "float"),
            ("urn:s", "anyURI"),
            // An invalid lexical form carries no key either.
            ("not-a-date", "date"),
        ] {
            assert_eq!(
                read(typed(value, datatype)).err(),
                Some(Error::Unsupported("indexed read datatype".into())),
                "{}",
                datatype
            );
        }
        assert_eq!(
            read(oxrdf::Term::Literal(
                oxrdf::Literal::new_language_tagged_literal_unchecked("a", "en",)
            ))
            .err(),
            Some(Error::Unsupported("indexed read datatype".into()))
        );
    }

    #[test]
    fn operator_witness_without_a_scan_skips_dataset_build() {
        let plan = lower(
            "ASK {}",
            Bounds {
                credentials: 1,
                quads_per_credential: 16,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let term = SuiteEncoder
            .encode(&NamedNode::new_unchecked("urn:term").into())
            .unwrap();
        let credentials = [CredentialCells::supplied(vec![[
            term,
            term,
            term,
            Cell::default(),
        ]])];
        let trace = evaluate(&plan, &credentials, &SuiteEncoder).unwrap();
        let before = SCAN_DATASET_BUILDS.get();
        let input =
            prover_toml(&plan, &credentials, &SuiteEncoder, &trace, [7; 32], [3; 32]).unwrap();
        assert_eq!(SCAN_DATASET_BUILDS.get(), before);
        assert!(input.lines().any(|line| line == "result = true"));
        assert!(!input
            .lines()
            .any(|line| line.starts_with("target_") || line.starts_with("source_")));
    }

    #[test]
    fn distinct_scan_bindings_only_compare_the_pattern_for_each_triple() {
        let plan = lower(
            "SELECT ?s ?o WHERE {?s <urn:p> ?o}",
            Bounds {
                credentials: 1,
                quads_per_credential: 64,
                rows_per_table: 32,
            },
        )
        .unwrap();
        let encode = |iri| {
            SuiteEncoder
                .encode(&NamedNode::new_unchecked(iri).into())
                .unwrap()
        };
        let predicate = encode("urn:p");
        let object = encode("urn:o");
        let mut quads = Vec::new();
        for value in (1..=32).rev() {
            let mut subject = encode("urn:s");
            subject.enc[31] = value;
            quads.push([subject, predicate, object, Cell::default()]);
        }
        quads.push(quads[0]);
        let credentials = [CredentialCells::supplied(quads)];
        let dataset = padded_scan_dataset(&credentials, [64]);
        let trace = evaluate(&plan, &credentials, &SuiteEncoder).unwrap();
        let mut hints = String::new();
        let before = SAME_TERM_CHECKS.get();
        append_scan_hints(&plan, &SuiteEncoder, &trace, &dataset, &mut hints).unwrap();
        assert_eq!(SAME_TERM_CHECKS.get() - before, 33);
        let source = array((0..32).rev().map(|i| i.to_string()));
        let source_line = format!("source_0 = {source}");
        assert!(hints.lines().any(|line| line == source_line));
    }
}
