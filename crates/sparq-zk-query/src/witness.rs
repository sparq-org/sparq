//! Render the interpreter's complete table trace for generated-package execution.

use crate::{
    capacity::OpeningLimits,
    interp::{row_key, Cell, CredentialCells, EncodeTerm, ResultValue, Trace},
    plan::{GenerationMode, Operator, Parameter, Plan, ResultForm, Schema, Slot},
    Error,
};
use std::{collections::HashMap, fmt::Write};

#[path = "witness_indexed.rs"]
mod indexed;

/// A research execution input, including private pair indices for indexed joins.
/// The method layer supplies its stored request digest.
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
    plan.check_final_shape()?;
    for (&id, term) in &trace.lexical.derived {
        if encoder.encode(term)?.enc != id {
            return Err(Error::Invalid("derived term identity".into()));
        }
    }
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
    crate::statement::Layout::new(plan).reconstruct(plan, &statement, encoder)?;
    let mut out = String::new();
    writeln!(
        out,
        "input_commitment = {}",
        array(input_commitment.iter().map(u8::to_string))
    )
    .unwrap();
    writeln!(out, "signature_mode = 0").unwrap();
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
    if plan.label_shape().is_some() {
        let labels = array(
            trace
                .labels
                .iter()
                .map(|row| array(row.iter().map(u32::to_string))),
        );
        writeln!(out, "labels = {labels}").unwrap();
    }
    let result = match (plan.form(), &statement.result) {
        (ResultForm::Ask, ResultValue::Ask(v)) => v.to_string(),
        (ResultForm::Construct, ResultValue::Construct(rows)) => {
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
    let widths = plan.read_capacities()?;
    for (i, (t, node)) in trace.tables.iter().zip(plan.nodes()).enumerate() {
        if plan.table_of(i as u32) != i as u32 {
            continue;
        }
        writeln!(out, "t{i} = {}", table(&t.rows, &node.output)?).unwrap();
        if let Some(site) = &widths[i].text {
            use crate::plan_reads::TextOperand;
            let read =
                |cell: Cell| lexical_read(cell.literal_operand(), widths[i].widths, &trace.lexical);
            let n = plan.nodes()[site.input as usize].output.capacity as usize;
            let members = &trace.tables[site.input as usize].rows;
            for (k, operand) in site.operands.iter().enumerate() {
                let name = operand.name(i, k);
                let value = match *operand {
                    TextOperand::Parameter(id) => {
                        let Parameter::Term(term) = &plan.parameters()[id as usize] else {
                            unreachable!("string filter constant")
                        };
                        read(encoder.encode(term)?)?
                    }
                    TextOperand::Column(col) => read_array((0..n).map(|r| {
                        read(
                            members
                                .get(r)
                                .and_then(|row| row.get(col))
                                .copied()
                                .unwrap_or_default(),
                        )
                    }))?,
                };
                writeln!(out, "{name} = {value}").unwrap();
            }
        }
        if let Operator::Concat { input, column, .. } = &node.operator {
            let params = crate::interp::parameter_cells(plan.parameters(), encoder)?;
            let (members, mut order) = crate::interp::concat_members(
                plan,
                *input,
                &trace.tables[*input as usize].rows,
                &params,
                *column,
                &trace.lexical,
            );
            let src = &plan.nodes()[*input as usize];
            let n = src.concat_capacity();
            order.extend(members.len()..n);
            writeln!(out, "permutation_{i} = {order:?}").unwrap();
            let reads = read_array(order.into_iter().map(|index| {
                let c = members
                    .get(index)
                    .and_then(|row| row.get(*column))
                    .copied()
                    .unwrap_or_default();
                lexical_read(c.literal_operand(), widths[i].widths, &trace.lexical)
            }))?;
            writeln!(out, "members_{i} = {reads}").unwrap();
        }
        if let Operator::Ordered { input, keys, .. } = &node.operator {
            let rows = &trace.tables[*input as usize].rows;
            let n = plan.nodes()[*input as usize].output.capacity as usize;
            let mut permutation = crate::value_order::permutation(
                rows,
                &plan.nodes()[*input as usize].output.variables,
                &node.output.variables,
                keys,
                &trace.lexical,
            )?;
            permutation.extend(rows.len()..n);
            writeln!(out, "permutation_{i} = {permutation:?}").unwrap();
            let columns = plan.ordered_columns(node);
            let reads = read_array(permutation.iter().map(|&index| {
                read_array(columns.iter().map(|&column| {
                    let row = rows.get(index);
                    let c = row
                        .and_then(|row| row.get(column))
                        .copied()
                        .unwrap_or_default();
                    lexical_read(c.without_label(), widths[i].widths, &trace.lexical)
                }))
            }))?;
            writeln!(out, "ordered_{i} = {reads}").unwrap();
        }
        use crate::plan_closed::ClosedOperator as C;
        if let Operator::Closed(op @ (C::Compute { input, .. } | C::Group { input, .. })) =
            &node.operator
        {
            let schema = &plan.nodes()[*input as usize].output;
            for (variable, column) in &crate::lexical::columns(op, &schema.variables) {
                let ordered = op.orders_operand(*variable);
                let (source, col, _) = plan.lexical_source(*input, *column);
                let rows = &trace.tables[source as usize].rows;
                let limits = widths[*input as usize].operand(*column);
                let dimensions =
                    [limits.object, limits.datatype, limits.language].map(|x| x as usize);
                let source_schema = &plan.nodes()[source as usize].output;
                let capacity = source_schema.capacity as usize;
                if ordered {
                    // The circuit verifies this permutation and derives the
                    // ranks. Ties are settled in the original member order.
                    let operands = rows.iter().map(|row| trace.lexical.term(row[col]));
                    let operands = operands.collect::<Result<Vec<_>, _>>()?;
                    let mut order =
                        crate::value_order::ranking(operands.iter().map(|t| t.as_deref()));
                    order.extend(rows.len()..capacity);
                    writeln!(out, "ranks_{i}_{column} = {order:?}").unwrap();
                }
                let openings = read_array((0..capacity).map(|r| {
                    let cell = rows.get(r).map(|row| row[col]).unwrap_or_default();
                    lexical_read(cell.without_label(), dimensions, &trace.lexical)
                }))?;
                writeln!(out, "lexical_{i}_{column} = {openings}").unwrap();
            }
        }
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
    crate::witness_closed::append_join_pairs(plan, trace, &mut out)?;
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
    plan.check_final_shape()?;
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
    plan.check_final_shape()?;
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
    let input_commitment = crate::credential::dataset_commitment_with(
        credentials,
        presentation_salt,
        plan.commitment_hash(),
    )?;
    let capacities = plan.credential_quad_capacities();
    let access = plan.validated_access()?;
    let mut index_inputs = String::new();
    let mut raw = vec![];
    let mut proofs = vec![];
    for (c, &capacity) in capacities.iter().enumerate() {
        let credential = credentials.get(c);
        let quads = credential
            .map(crate::credential::Credential::quads)
            .transpose()?
            .unwrap_or_default();
        if access.run.is_some() {
            indexed::render(
                &mut index_inputs,
                plan,
                &access,
                c,
                credential,
                &quads,
                cells.get(c),
            )?;
        }
        if access.scans.is_empty() {
            raw.push(quad_openings(quads, capacity)?);
        }
        if let Some(credential) = credential {
            if !canonical_envelope && credential.issuer_root()? != issuer_root {
                return Err(Error::Invalid("issuer membership root".into()));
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
            let created = object_digest(metadata.created.as_ref())?;
            let method = resource_digest(metadata.verification_method.as_ref())?;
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
            proofs.push(serde_json::json!({"created":object_digest(None)?,
                "method":resource_digest(None)?,"salt":"0","salts":vec!["0";capacity as usize],"config":["0","0"],
                "pk":{"x":"0","y":"0"},"r":{"x":"0","y":"0"},"s":"0","e":"0","e_k":"0","issuer_index":0,"issuer_siblings":vec!["0";4]}));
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
    let widths = plan.read_capacities()?;
    let statement = crate::statement::Statement {
        request_digest,
        input_commitment,
        signature_mode: u8::from(revealed.is_none()),
        result: trace.witness_result(plan)?,
        result_digest: trace.result_digest,
    };
    crate::statement::Layout::new(plan)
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
    for (i, node) in plan.nodes().iter().enumerate() {
        if widths[i].text.is_some() {
            continue;
        }
        if let Operator::Filter(input, expr) = &node.operator {
            let [columns, _] = crate::codegen::filter_columns(plan, *input, expr);
            let input = *input as usize;
            if columns.is_empty() {
                continue;
            }
            let opening = widths[input].limits(&columns);
            let mut reads = Vec::new();
            for r in 0..plan.nodes()[input].output.capacity as usize {
                let mut row = Vec::new();
                for &column in &columns {
                    let cell = trace.tables[input].rows.get(r).map(|row| row[column]);
                    let term =
                        if let Some(cell) = cell.filter(|c| needs_opening(*c, &public_literals)) {
                            Some(
                                crate::witness_closed::recover(cell, &literals, trace).map_err(
                                    |e| match e {
                                        Error::Capacity(_) => e,
                                        _ => Error::Invalid("expression read opening".into()),
                                    },
                                )?,
                            )
                        } else {
                            None
                        };
                    row.push(object_opening(term.as_ref(), opening)?);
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
    // Code generation checks closed reads in every authenticated mode,
    // including a signed suite fixture without a credential graph registry.
    crate::witness_closed::append_reads(plan, &literals, trace, &mut out)?;
    Ok(out)
}

// Equality with a public cell establishes the key. A literal without a
// compact key still needs its lexical bytes to be compared, and the key of a
// string does not show whether the string has a value.
pub(crate) fn needs_opening(cell: Cell, parameters: &[Cell]) -> bool {
    cell.bound
        && cell.kind == 3
        && (matches!(cell.key_class, 0 | 6 | 7 | 0x7f) || !parameters.contains(&cell))
}

pub(crate) fn object_opening(
    term: Option<&oxrdf::Term>,
    opening: OpeningLimits,
) -> Result<serde_json::Value, Error> {
    term_opening(
        term,
        opening.object as usize,
        opening.datatype as usize,
        opening.language as usize,
    )
}

fn quad_openings(quads: Vec<oxrdf::Quad>, capacity: u32) -> Result<serde_json::Value, Error> {
    use serde_json::{json, Value};
    if quads.len() > capacity as usize {
        return Err(Error::Capacity("credential quad openings".into()));
    }
    let mut raw = Vec::with_capacity(capacity as usize);
    for q in quads {
        raw.push(json!({
            "subject": resource_digest(Some(&oxrdf::Term::from(q.subject)))?,
            "predicate": resource_digest(Some(&oxrdf::Term::NamedNode(q.predicate)))?,
            "object": object_digest(Some(&q.object))?,
        }));
    }
    let resource = resource_digest(None)?;
    raw.resize(
        capacity as usize,
        json!({"subject": resource, "predicate": resource, "object": object_digest(None)?}),
    );
    Ok(Value::Array(raw))
}

/// A credential object or creation time as the values its signed leaf binds (kind, framed term
/// digest and comparison key) and the literal metadata its readers open.
fn object_digest(term: Option<&oxrdf::Term>) -> Result<serde_json::Value, Error> {
    use sparq_merkle_suite::poseidon as suite;
    use sparq_zk::field::field_to_hex;
    let Some(term) = term else {
        return Ok(
            serde_json::json!({"kind":0,"framed":"0","key":"0","key_class":0,
            "datatype":"0","language":"0"}),
        );
    };
    let cell = suite::term_cell(term, 0).map_err(|e| Error::Invalid(e.to_string()))?;
    let key = match term {
        oxrdf::Term::Literal(l) => crate::temporal::comparison_key(l),
        _ => [0; 31],
    };
    let mut word = [0; 32];
    word[1..].copy_from_slice(&key);
    Ok(serde_json::json!({
        "kind": cell.kind,
        "framed": field_to_hex(&suite::hash_bytes(suite::TERM_DOMAIN, &cell.bytes)),
        "key": crate::statement::hex(word),
        "key_class": key[0],
        "datatype": field_to_hex(&cell.dt),
        "language": field_to_hex(&cell.lang),
    }))
}

/// A credential subject, predicate or verification method as `{kind, framed}`: the suite's framed term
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
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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
fn read_array(items: impl Iterator<Item = Result<String, Error>>) -> Result<String, Error> {
    Ok(array(items.collect::<Result<Vec<_>, _>>()?))
}

fn lexical_read(
    cell: Cell,
    widths: [usize; 3],
    derived: &crate::lexical::Terms,
) -> Result<String, Error> {
    let parts = derived
        .get(cell)
        .map(crate::interp::Lexical::spellings)
        .unwrap_or_else(|| cell.opening.parts());
    crate::numeric::check_digits(parts[0], parts[1])?;
    let fields = opening_fields(cell.bound, cell.kind, parts, &cell.key[1..], widths)?;
    Ok(json_toml(&serde_json::Value::Object(
        fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    )))
}

#[cfg(not(target_arch = "wasm32"))]
fn term_opening_with_capacity(
    term: Option<&oxrdf::Term>,
    capacity: usize,
) -> Result<serde_json::Value, Error> {
    term_opening(
        term,
        capacity,
        crate::credential::DATATYPE_CAPACITY,
        crate::credential::LANGUAGE_CAPACITY,
    )
}
fn term_opening(
    term: Option<&oxrdf::Term>,
    capacity: usize,
    datatype: usize,
    language: usize,
) -> Result<serde_json::Value, Error> {
    let fields = term_opening_fields(term, capacity, datatype, language)?;
    Ok(serde_json::Value::Object(
        fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    ))
}

// Keep the canonical field order for generated Noir independent of
// serde_json's map implementation. Witnesses use the same field values.
pub(crate) fn term_opening_fields(
    term: Option<&oxrdf::Term>,
    capacity: usize,
    datatype: usize,
    language: usize,
) -> Result<[(&'static str, serde_json::Value); 9], Error> {
    let (kind, text, dt, lang, key) = match term {
        None => (0, "", "", "", [0; 31]),
        Some(oxrdf::Term::NamedNode(n)) => (1, n.as_str(), "", "", [0; 31]),
        Some(oxrdf::Term::BlankNode(n)) => (2, n.as_str(), "", "", [0; 31]),
        Some(oxrdf::Term::Literal(l)) => (
            3,
            l.value(),
            l.datatype().as_str(),
            l.language().unwrap_or(""),
            crate::temporal::comparison_key(l),
        ),
        Some(oxrdf::Term::Triple(_)) => return Err(Error::Excluded("triple term".into())),
    };
    crate::numeric::check_digits(text, dt)?;
    opening_fields(
        term.is_some(),
        kind,
        [text, dt, lang],
        &key,
        [capacity, datatype, language],
    )
}

fn opening_fields(
    bound: bool,
    kind: u8,
    [text, dt, lang]: [&str; 3],
    key: &[u8],
    [capacity, datatype, language]: [usize; 3],
) -> Result<[(&'static str, serde_json::Value); 9], Error> {
    let pad = |text: &str, capacity: usize, name: &str| -> Result<Vec<u8>, Error> {
        if text.len() > capacity {
            return Err(Error::Capacity(name.into()));
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.resize(capacity, 0);
        Ok(bytes)
    };
    Ok([
        ("bound", bound.into()),
        (
            "datatype",
            pad(dt, datatype, "term opening datatype bytes")?.into(),
        ),
        ("datatype_len", dt.len().into()),
        ("key", key.to_vec().into()),
        ("kind", kind.into()),
        (
            "language",
            pad(lang, language, "term opening language bytes")?.into(),
        ),
        ("language_len", lang.len().into()),
        ("lexical", pad(text, capacity, "term opening bytes")?.into()),
        ("lexical_len", text.len().into()),
    ])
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
            "object":term_opening(q.map(|q|&q.object),limits.object as usize, limits.datatype as usize,limits.language as usize)?,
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
    render_slots(
        plan,
        trace,
        digest,
        salt,
        envelope,
        Slots {
            out: String::new(),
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
