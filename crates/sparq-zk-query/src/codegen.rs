//! Byte-deterministic gadget wiring. No constraint expressions are emitted here.

#[path = "codegen_closed.rs"]
mod closed;
#[path = "codegen_indexed.rs"]
mod indexed;

use crate::{plan::*, Error};
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// Relative paths and UTF-8 source, in deterministic path order.
    pub files: BTreeMap<String, String>,
}

/// Generate the query program with complete suite authentication.
pub fn generate(plan: &Plan) -> Result<Package, Error> {
    generate_enveloped(plan)
}

/// Suite-opening fixture without the canonical envelope or dataset assertion.
/// Native preparation uses `generate`.
pub fn generate_suite_fixture(plan: &Plan) -> Result<Package, Error> {
    generate_inner(plan, GenerationMode::Suite)
}

/// Operator-relation fixture. It has no credential-authentication claim.
pub fn generate_operator_fixture(plan: &Plan) -> Result<Package, Error> {
    generate_inner(plan, GenerationMode::Operator)
}

/// Generate canonical issuer and envelope consumer wiring.
pub fn generate_enveloped(plan: &Plan) -> Result<Package, Error> {
    generate_inner(plan, GenerationMode::CanonicalEnvelope)
}

/// Emission state shared by the main program and closed operators.
struct Wiring<'a> {
    plan: &'a Plan,
    widths: &'a [crate::plan_reads::ReadShape],
    mode: GenerationMode,
    inputs: String,
    /// Complete dataset before selecting the default graph.
    source: String,
    capacities: Vec<u32>,
    fixture_issuers: bool,
    graphs_emitted: bool,
    uses_unbound: bool,
}

impl Wiring<'_> {
    fn unbound(&mut self) -> String {
        self.uses_unbound = true;
        "unbound()".into()
    }

    fn has_issuer_graph(&self) -> bool {
        self.mode == GenerationMode::CanonicalEnvelope || self.fixture_issuers
    }
}

fn columns(from: &[Var], to: &[Var]) -> String {
    if to.is_empty() {
        return array([from.len().max(1).to_string()]);
    }
    array(to.iter().map(|v| {
        from.iter()
            .position(|x| x == v)
            .unwrap_or(from.len().max(1))
            .to_string()
    }))
}

fn revealed_slot(c: usize) -> String {
    array(
        crate::statement::REVEALED_BLOCKS
            .iter()
            .map(|name| format!("{name}[{c}]")),
    )
}

fn generate_inner(plan: &Plan, mode: GenerationMode) -> Result<Package, Error> {
    plan.check_final_shape()?;
    // No emitted comparison may depend on a spelling that it cannot read.
    plan.check_openings()?;
    let authenticated = mode != GenerationMode::Operator;
    if !authenticated && plan.commitment_hash() != CommitmentHash::Sha256 {
        return Err(Error::Unsupported(
            "Poseidon2 commitment over supplied cells".into(),
        ));
    }
    let canonical_envelope = mode == GenerationMode::CanonicalEnvelope;
    let fixture_issuers = crate::credential_graphs::is_profile(plan);
    if canonical_envelope && fixture_issuers {
        return Err(Error::Unsupported(
            "credential graph fixture profile in canonical generation".into(),
        ));
    }
    let access = plan.access_for_mode(mode)?;
    let indexed = access.run.is_some();
    let partial = !access.scans.is_empty();
    let ecdsa = plan.opening_profile().ecdsa_bounds();
    if let Some(bytes) = ecdsa {
        bytes.check(0, 0)?;
        if !canonical_envelope || plan.envelope_features().mask() != 0 {
            return Err(Error::Unsupported("ecdsa-rdfc-2019 opening mode".into()));
        }
    }
    // Opt-in post-quantum members reuse the canonical envelope with their own
    // opening, issuer key and hash-preimage holder evidence.
    let suite = plan.issuer_suite();
    let pq = suite.post_quantum();
    if pq {
        let f = plan.envelope_features();
        if !canonical_envelope || ecdsa.is_some() || f.status || f.validity {
            return Err(Error::Unsupported(format!("{} generation", suite.name())));
        }
    }
    let (pq_proof, pq_open) = match suite {
        crate::plan::IssuerSuite::HashBased => ("HbsCredentialProof", "open_slot_selected"),
        _ => ("MlDsaCredentialProof", "open_released_slot_selected"),
    };
    let hash: String = plan
        .hash_for(mode)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let name = format!("query_{hash}");
    // Closed operators can add witness inputs while emitting their calls.
    // Build the parameter list and function body separately to retain ABI order.
    let mut inputs = String::new();
    let term_ids: Vec<_> = plan
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(i, p)| matches!(p, Parameter::Term(_)).then_some(i as u32))
        .collect();
    let index_ids: Vec<_> = plan
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(i, p)| matches!(p, Parameter::Index(_)).then_some(i as u32))
        .collect();
    let term = |p: u32| -> String {
        format!(
            "parameters[{}]",
            term_ids
                .iter()
                .position(|&id| id == p)
                .expect("term parameter")
        )
    };
    let index = |p: u32| -> String {
        format!(
            "indices[{}]",
            index_ids
                .iter()
                .position(|&id| id == p)
                .expect("index parameter")
        )
    };
    crate::lexical::check_widths(plan)?;
    let cap = plan.capacity;
    let reads = plan.read_capacities()?;
    let features = plan.envelope_features();
    let (holder, status, validity, freshness) = (
        u8::from(features.holder),
        u8::from(features.status),
        u8::from(features.validity),
        u8::from(features.freshness),
    );
    let layout = crate::statement::Layout::new(plan);
    let capacities = if authenticated {
        plan.credential_quad_capacities()
    } else {
        vec![cap.quads_per_credential; cap.credentials as usize]
    };
    let scan_capacity = if partial {
        cap.credentials * access.run.unwrap()
    } else {
        capacities.iter().sum::<u32>()
            + if canonical_envelope {
                cap.credentials
            } else {
                0
            }
    };
    inputs.push_str(&if authenticated {
        layout.declarations_authenticated()
    } else {
        layout.declarations()
    });
    if authenticated {
        for (c, &n) in capacities.iter().enumerate() {
            if let Some(bytes) = ecdsa {
                writeln!(inputs, "    credential_{c}: [core::rdfc::Quad; {n}],\n    credential_proof_{c}: core::ecdsa::Proof<{}, {}>,", bytes.document_bytes, bytes.config_bytes).unwrap();
                continue;
            }
            let proof = if pq {
                format!("suite_pq::{pq_proof}")
            } else {
                "ops_core_suite::BoundedCredentialProof".into()
            };
            if indexed {
                indexed::declare(&mut inputs, plan, &access, c, n);
            }
            if !partial {
                writeln!(
                    inputs,
                    "    credential_{c}: [core::ops_core_profile::QuadOpening; {n}],"
                )
                .unwrap();
            }
            writeln!(inputs, "    credential_proof_{c}: core::{proof}<{n}>,").unwrap();
        }
        writeln!(
            inputs,
            "    counts: [u32; {}],\n    credential_count: u32,\n    presentation_salt: [u8; 32],",
            cap.credentials
        )
        .unwrap();
    } else {
        writeln!(inputs,"    credentials: [[[TermCell; 4]; {}]; {}],\n    counts: [u32; {}],\n    credential_count: u32,\n    presentation_salt: [u8; 32],",cap.quads_per_credential,cap.credentials,cap.credentials).unwrap();
    }
    let merkle_envelope = canonical_envelope && !partial && ecdsa.is_none();
    if merkle_envelope {
        let evidence = if pq {
            "core::suite_pq::HashHolderEvidence"
        } else {
            "core::envelope::HolderEvidence"
        };
        writeln!(
            inputs,
            "    holder_evidence: [{evidence}; {}],",
            cap.credentials
        )
        .unwrap();
        for (c, n) in capacities.iter().enumerate() {
            writeln!(
                inputs,
                "    envelope_{c}: core::ops_core_envelope::CredentialEvidence<{n}>,"
            )
            .unwrap();
        }
    }
    let labels = if let Some([rows, width]) = plan.label_shape() {
        writeln!(inputs, "    labels: [[u32; {width}]; {rows}],").unwrap();
        "labels, "
    } else {
        ""
    };
    for (i, node) in plan.nodes.iter().enumerate() {
        if plan.table_of(i as NodeId) != i as NodeId {
            continue;
        }
        writeln!(
            inputs,
            "    t{i}: Table<{}, {}>,",
            node.output.capacity,
            node.output.abi_width()
        )
        .unwrap();
        if matches!(node.operator, Operator::Scan(_)) {
            writeln!(
                inputs,
                "    target_{i}: [u32; {scan_capacity}],\n    source_{i}: [u32; {}],",
                node.output.capacity
            )
            .unwrap();
        }
        if authenticated && reads[i].text.is_none() {
            if let Operator::Filter(input, expr) = &node.operator {
                let [columns, _] = filter_columns(plan, *input, expr);
                if !columns.is_empty() {
                    emit_read_input(
                        &mut inputs,
                        &format!("reads_{i}"),
                        plan,
                        &reads,
                        *input,
                        &columns,
                    )?;
                }
            }
        }
    }
    let mut source = String::new();
    writeln!(source,") {{\n    ops_core::check_parameters(parameters, {});\n    ops_core::check_indices(indices, {});",term_ids.len(),index_ids.len()).unwrap();
    let marked = plan.marked_terms();
    if !marked.is_empty() {
        let positions = array(marked.iter().map(|p| {
            let position = term_ids.iter().position(|id| id == p);
            position.expect("term parameter").to_string()
        }));
        writeln!(
            source,
            "    let operands = ops_core_expr::operands(parameters, {positions});"
        )
        .unwrap();
    }
    let operands = operands(plan);
    let needs_dataset = plan.nodes.iter().any(|n| {
        matches!(
            n.operator,
            Operator::Scan(_)
                | Operator::Closed(
                    crate::plan_closed::ClosedOperator::DatasetScan { .. }
                        | crate::plan_closed::ClosedOperator::Scan {
                            credential: None,
                            ..
                        }
                        | crate::plan_closed::ClosedOperator::PathReach { scope: None, .. }
                        | crate::plan_closed::ClosedOperator::PathNegated { scope: None, .. }
                )
        )
    });
    let dataset_name = if needs_dataset { "dataset" } else { "_dataset" };
    let mut wiring = Wiring {
        plan,
        widths: &reads,
        mode,
        inputs,
        source: if authenticated {
            format!("dataset_{}", capacities.len() - 1)
        } else {
            dataset_name.into()
        },
        capacities,
        fixture_issuers,
        graphs_emitted: false,
        uses_unbound: false,
    };
    if authenticated {
        if canonical_envelope {
            source.push_str("    let policy_inputs=core::envelope::PublicPolicy {issuer_root,issuer_depth,holder_required,holder_issuers_present,holder_issuer_count,holder_issuers,status_required,allow_missing_status,snapshot_root,snapshot_depth,validity_required,now,freshness_required,earliest_created};\n");
            writeln!(source,"    let policy=core::ops_core_envelope::select_policy::<{holder},{status},{validity},{freshness}>(policy_inputs);").unwrap();
            if merkle_envelope {
                writeln!(
                    source,
                    "    let holder_used_start=[false;{}];",
                    cap.credentials
                )
                .unwrap();
            }
        }
        writeln!(source,"    let credential_flags = core::ops_core_suite::credential_mode_flags::<{}>(credential_count, bounds[0], signature_mode, {});",cap.credentials,crate::statement::Layout::revealed_arguments()).unwrap();
    }
    if partial {
        indexed::open(&mut source, plan, &access, term, &mut wiring);
    } else if authenticated {
        let capacities = &wiring.capacities;
        let total: u32 = capacities.iter().sum();
        let mut offset = 0;
        writeln!(
            source,
            "    let dataset_start = core::ops_core_suite::empty_dataset::<{scan_capacity}>();"
        )
        .unwrap();
        for (c, n) in capacities.iter().enumerate() {
            writeln!(source, "    let credential_index_{c}: u32 = {c};").unwrap();
            let revealed = revealed_slot(c);
            if ecdsa.is_some() {
                writeln!(source,"    let (opened_{c}, issuer_{c})=core::ecdsa::open_slot(credential_{c},credential_proof_{c},counts[{c}],credential_flags[{c}],credential_quad_bounds[{c}],credential_index_{c},request_digest,signature_mode,{revealed},policy);").unwrap();
            } else if canonical_envelope {
                let (opener, header) = if pq {
                    (format!("suite_pq::{pq_open}"), String::new())
                } else if indexed {
                    ("indexed::full".into(), format!(",header_{c}"))
                } else {
                    (
                        "ops_core_envelope::open_slot_selected".into(),
                        String::new(),
                    )
                };
                writeln!(source,"    let (opened_{c}, issuer_{c}, used_{c})=core::{opener}::<{n},{},{holder},{status},{validity},{freshness}>(credential_{c},credential_proof_{c},counts[{c}],credential_flags[{c}],credential_quad_bounds[{c}],credential_index_{c},request_digest,signature_mode,{revealed},policy,envelope_{c},holder_evidence{header});",cap.credentials).unwrap();
                let previous = if c == 0 {
                    "holder_used_start".into()
                } else {
                    format!("holder_used_{}", c - 1)
                };
                writeln!(source,"    let holder_used_{c}=core::ops_core_envelope::merge_coverage({previous},used_{c});").unwrap();
            } else {
                writeln!(source,"    let opened_{c} = core::ops_core_suite::open_profile_mode_one::<{n}>(credential_{c}, credential_proof_{c}, counts[{c}], credential_flags[{c}], credential_quad_bounds[{c}], credential_index_{c}, issuer_root, request_digest, signature_mode, {revealed});").unwrap();
            }
            let prior = if c == 0 {
                "dataset_start".to_owned()
            } else {
                format!("dataset_{}", c - 1)
            };
            if canonical_envelope {
                writeln!(source,"    let facts_{c}=core::ops_core_suite::append_credential({prior},opened_{c},{offset});").unwrap();
                writeln!(source,"    let dataset_{c}=core::ops_core_suite::append_verified_issuer(facts_{c},opened_{c},issuer_{c},credential_flags[{c}],{});",total+c as u32).unwrap();
            } else {
                writeln!(source,"    let dataset_{c} = core::ops_core_suite::append_credential({prior}, opened_{c}, {offset});").unwrap();
            }
            offset += n;
        }
        let assembled = format!("dataset_{}", capacities.len() - 1);
        if canonical_envelope && needs_dataset {
            writeln!(
                source,
                "    let dataset = core::ops_closed_dataset::named({assembled}, 0, {total});"
            )
            .unwrap();
        } else {
            writeln!(source, "    let {dataset_name} = {assembled};").unwrap();
        }
        if canonical_envelope {
            if pq {
                writeln!(source,"    core::suite_pq::check_selected_holders::<{holder},{}>(holder_used_{},holder_evidence);",cap.credentials,capacities.len()-1).unwrap();
            } else if ecdsa.is_none() {
                writeln!(source,"    core::ops_core_envelope::check_selected_holders::<{holder},{}>(request_digest,holder_used_{},holder_evidence);",cap.credentials,capacities.len()-1).unwrap();
            }
            if plan.nodes.iter().any(|n| {
                matches!(
                    n.operator,
                    Operator::Closed(
                        crate::plan_closed::ClosedOperator::GraphScan { .. }
                            | crate::plan_closed::ClosedOperator::GraphSeed { .. }
                    )
                )
            }) {
                wiring.graphs_emitted = true;
                writeln!(
                    source,
                    "    let closed_named_dataset = ops_core::named_view(dataset_{});",
                    capacities.len() - 1
                )
                .unwrap();
            }
        }
        let messages = array((0..capacities.len()).map(|c| format!("opened_{c}.message()")));
        let issuers = array((0..capacities.len()).map(|c| {
            if canonical_envelope {
                format!("issuer_{c}.enc()")
            } else {
                format!("opened_{c}.fixture_issuer()")
            }
        }));
        let contents = array((0..capacities.len()).map(|c| format!("opened_{c}.content()")));
        let check = plan.commitment_hash().circuit_check();
        writeln!(source,"    core::ops_core_statement::{check}({messages}, {issuers}, {contents}, credential_count, presentation_salt, input_commitment);").unwrap();
    } else {
        writeln!(source,"    let {dataset_name} = ops_core::open_dataset::<{}, {}, {}>(credentials, counts, credential_count, bounds);",cap.credentials,cap.quads_per_credential,cap.credentials*cap.quads_per_credential).unwrap();
        source.push_str("    ops_core_statement::check_dataset(credentials, counts, credential_count, presentation_salt, input_commitment, signature_mode);\n");
    }
    let evaluator = if wiring.fixture_issuers {
        "core::ops_closed_expr"
    } else {
        "ops_core_expr"
    };
    let bound_checker = if plan.supports_bucket_bound_check() {
        "ops_core"
    } else {
        "core::ops_closed_common"
    };
    if plan.renders_numbers() {
        writeln!(
            source,
            "    let scales: core::ops_number_format::Scales = {:?};",
            crate::float_output::packed()
        )
        .unwrap();
    }
    if let Some(mapping) = plan.unicode_mapping() {
        for (op, name, table) in [
            (crate::plan::TermOp::LCase, "lower", &mapping.lower),
            (crate::plan::TermOp::UCase, "upper", &mapping.upper),
        ] {
            if plan.uses_lexical(|used| used == op) {
                writeln!(
                    source,
                    "    let {name}_table: [u64; {}] = {table:?};",
                    table.len()
                )
                .unwrap();
            }
        }
    }
    for (i, node) in plan.nodes.iter().enumerate() {
        let schema = &node.output.variables;
        let [read, datatype, language] = reads[i].widths;
        match &node.operator {
            _ if reads[i].text.is_some() => {
                closed::text_filter(
                    reads[i].text.as_ref().unwrap(),
                    i,
                    &mut wiring,
                    &term_ids,
                    &mut source,
                )?;
            }
            Operator::Closed(op) => closed::generate(op, i, &mut wiring, &term_ids, &mut source)?,
            Operator::Unit => writeln!(source, "    ops_core::unit(t{i});").unwrap(),
            Operator::Scan(slots) => {
                let mapping = array(slots.iter().map(|slot| {
                    match slot {
                        Slot::Variable(v) => schema
                            .iter()
                            .position(|a| a == v)
                            .expect("scan schema")
                            .to_string(),
                        Slot::Parameter(_) => node.output.abi_width().to_string(),
                    }
                }));
                let constants = array(slots.iter().map(|slot| match slot {
                    Slot::Variable(_) => wiring.unbound(),
                    Slot::Parameter(p) => term(*p),
                }));
                let data = if partial {
                    format!("dataset_{i}")
                } else {
                    "dataset".into()
                };
                writeln!(source,"    ops_core::scan({data}.rows, {data}.active, {mapping}, {constants}, t{i}, target_{i}, source_{i});").unwrap();
            }
            Operator::Join(a, b) => {
                closed::indexed_join(i, *a, *b, "join", &mut wiring, &mut source)
            }
            Operator::Ordered {
                input,
                keys,
                distinct,
                offset,
                limit,
            } => {
                let src = &plan.nodes[*input as usize].output;
                let n = src.capacity;
                writeln!(wiring.inputs, "    permutation_{i}: [u32; {n}],").unwrap();
                let opened = plan.ordered_columns(node);
                let index_of = |column: Option<usize>| {
                    let at = column.and_then(|c| opened.iter().position(|&o| o == c));
                    at.unwrap_or(opened.len())
                };
                writeln!(wiring.inputs, "    ordered_{i}: [[core::suite_entry::BoundedTermOpening<{read}, {datatype}, {language}>; {}]; {n}],", opened.len()).unwrap();
                let specs =
                    array(keys.iter().map(|key| {
                        format!(
                    "core::ops_sequence::Key {{ column: {}, absolute: {}, descending: {} }}",
                    index_of(key.column), key.absolute, key.descending
                )
                    }));
                let projected = array(
                    schema
                        .iter()
                        .map(|v| index_of(src.variables.iter().position(|x| x == v)).to_string()),
                );
                let opened = array(opened.iter().map(usize::to_string));
                let sequence = node.output.order == CanonicalOrder::Sequence;
                let offset = index(*offset);
                let limit = limit.map(&index).unwrap_or_else(|| "4294967295".into());
                writeln!(source, "    core::ops_sequence::ordered(t{input}, permutation_{i}, ordered_{i}, {opened}, {specs}, {projected}, {distinct}, {offset}, {limit}, {sequence}, t{i});").unwrap();
            }
            Operator::Project(_) if plan.table_of(i as NodeId) != i as NodeId => {
                writeln!(source, "    let t{i} = t{};", plan.table_of(i as NodeId)).unwrap()
            }
            Operator::Project(a) => writeln!(
                source,
                "    ops_core::project(t{a}, {}, t{i});",
                columns(&plan.nodes[*a as usize].output.variables, schema)
            )
            .unwrap(),
            Operator::Distinct(a) => {
                let gadget = if i == plan.result as usize && plan.released_set() {
                    format!("released_set(t{a}, {labels}t{i})")
                } else {
                    format!("distinct(t{a}, t{i})")
                };
                writeln!(source, "    ops_core::{gadget};").unwrap()
            }
            Operator::Filter(a, expr) => {
                let [read_columns, flags] = filter_columns(plan, *a, expr);
                let checked = authenticated && !read_columns.is_empty();
                let view = if authenticated && !(read_columns.is_empty() && flags.is_empty()) {
                    format!("view_{i}")
                } else {
                    format!("t{a}")
                };
                if authenticated {
                    source.push_str(&flag_view(&view, *a, &flags));
                }
                if checked {
                    let profiles = filter_read_profiles(plan, *a, expr, &read_columns);
                    let columns = array(read_columns.iter().map(usize::to_string));
                    writeln!(
                        source,
                        "    let {view} = core::ops_core_reads::check_profiled({}, reads_{i}, {columns}, {}, {operands});",
                        if flags.is_empty() { format!("t{a}") } else { view.clone() },
                        array(profiles.iter().map(u32::to_string))
                    )
                    .unwrap();
                }
                let mut steps = vec![];
                expression(
                    expr,
                    &plan.nodes[*a as usize].output.variables,
                    &term_ids,
                    &index_ids,
                    &mut steps,
                );
                let program = array(steps.iter().map(Step::source));
                let opened = authenticated
                    .then(|| parameter_reads(&steps, &read_columns, &term_ids, plan))
                    .flatten();
                let call = if let Some(reads) = opened {
                    format!(
                        "{evaluator}::evaluate_opened({view}, {operands}, indices, {program}, reads_{i}, {reads})"
                    )
                } else {
                    format!("{evaluator}::evaluate_indexed({view}, {operands}, indices, {program})")
                };
                writeln!(source, "    let predicate_{i} = {call};").unwrap();
                writeln!(source, "    ops_core::filter(t{a}, predicate_{i}, t{i});").unwrap();
            }
            Operator::Slice {
                input,
                offset,
                limit,
            } => writeln!(
                source,
                "    ops_core::slice(t{input}, {}, {}, {}, t{i});",
                index(*offset),
                limit.is_some(),
                limit.map(&index).unwrap_or_else(|| "0".into())
            )
            .unwrap(),
            Operator::Values(rows) => {
                let items = array(rows.iter().map(|r| {
                    if r.is_empty() {
                        return array([wiring.unbound()]);
                    }
                    array(
                        r.iter()
                            .map(|p| p.map(&term).unwrap_or_else(|| wiring.unbound())),
                    )
                }));
                // Only a direct GROUP_CONCAT operand also needs the public source order.
                let items = if node.concat_bindings().is_some()
                    && plan.nodes.iter().any(|consumer| {
                        matches!(consumer.operator, Operator::Concat { input, .. } if input as usize == i)
                    })
                {
                    writeln!(source, "    let values_{i} = {items};").unwrap();
                    format!("values_{i}")
                } else {
                    items
                };
                writeln!(source, "    ops_core::values({items}, t{i});").unwrap();
            }
            Operator::Concat {
                input,
                groups,
                keys,
                column,
                distinct,
                separator,
            } => {
                let src = &plan.nodes[*input as usize];
                let n = src.concat_capacity();
                let members = if src.concat_bindings().is_some() {
                    format!("Table {{ len: {n}, rows: values_{input} }}")
                } else {
                    format!("t{input}")
                };
                let keys = array(keys.iter().map(usize::to_string));
                let sep = array(separator.bytes().map(|byte| byte.to_string()));
                let inline = src.concat_bindings().is_some();
                writeln!(wiring.inputs, "    permutation_{i}: [u32; {n}],").unwrap();
                writeln!(wiring.inputs, "    members_{i}: [core::suite_entry::BoundedTermOpening<{read}, {datatype}, {language}>; {n}],").unwrap();
                writeln!(source, "    core::ops_concat::concat({members}, t{groups}, {keys}, {column}, {distinct}, {sep}, {inline}, permutation_{i}, members_{i}, t{i});").unwrap();
            }
        }
        let ceiling = match plan.member_scans.get(&i) {
            None => "bounds[2]".to_owned(),
            Some(1) => "bounds[0] * bounds[1]".to_owned(),
            Some(n) => format!("bounds[0] * bounds[1] * {n}"),
        };
        writeln!(source, "    {bound_checker}::check_bound(t{i}, {ceiling});").unwrap();
    }
    let result = plan.result;
    match plan.form {
        ResultForm::Construct => {
            let template = crate::construct::wiring(plan, term);
            writeln!(
                source,
                "    core::ops_construct::construct(t{result}, {template}, labels, result);"
            )
            .unwrap();
        }
        ResultForm::Ask => writeln!(source, "    ops_core::ask(t{result}, result);").unwrap(),
        ResultForm::Select if plan.result_schema().order == CanonicalOrder::Sequence => {
            writeln!(source, "    ops_core::select_sequence(t{result}, result);").unwrap()
        }
        ResultForm::Select if plan.released_set() => writeln!(
            source,
            "    core::table::assert_ordered(t{result}, result);"
        )
        .unwrap(),
        ResultForm::Select if ground_scalar_plan(plan) => writeln!(
            source,
            "    ops_core_expr::select_ground(t{result}, result);"
        )
        .unwrap(),
        ResultForm::Select => {
            writeln!(source, "    ops_core::select(t{result}, {labels}result);").unwrap()
        }
    }
    if authenticated {
        writeln!(
            source,
            "    ops_core_statement::check_policy({});",
            crate::statement::Layout::policy_arguments()
        )
        .unwrap();
    }
    source.push_str("}\n\n");
    let mut program = String::from(
        "// Research query program; the selected library entry point defines its credential contract.\n\
         use core::table::{TermCell, Table};\n\
         use core::{ops_core, ops_core_statement};\n\n",
    );
    if source.contains("ops_core_expr::") {
        program.push_str("use core::ops_core_expr;\n");
    }
    if wiring.uses_unbound {
        program.push_str("use core::table::unbound;\n");
    }
    program.push_str("fn main(\n");
    program.push_str(&wiring.inputs);
    program.push_str(&source);
    let files=BTreeMap::from([
        ("Nargo.toml".into(),format!("[workspace]\nmembers = [\"{name}\"]\n")),
        (format!("{name}/Nargo.toml"),format!("[package]\nname = \"{name}\"\ntype = \"bin\"\nauthors = [\"sparq\"]\ncompiler_version = \">=1.0.0\"\n\n[dependencies]\ncore = {{ path = \"../zk/noir-query/core\" }}\n")),
        (format!("{name}/src/main.nr"),program),
    ]);
    Ok(Package { name, files })
}

// Ground VALUES and deterministic scalar constructors cannot produce blank
// nodes. Keep the full relabeling path whenever a source could supply one.
pub(crate) fn ground_scalar_plan(plan: &Plan) -> bool {
    use crate::plan_closed::ClosedOperator as C;
    plan.scalar_program
        && plan.nodes.iter().all(|node| {
            matches!(
                node.operator,
                Operator::Unit
                    | Operator::Values(_)
                    | Operator::Project(_)
                    | Operator::Filter(..)
                    | Operator::Distinct(_)
                    | Operator::Slice { .. }
                    | Operator::Closed(
                        C::Compute { .. }
                            | C::Filter { .. }
                            | C::Group { .. }
                            | C::Extend { .. }
                            | C::BindBoolean { .. }
                    )
            )
        })
}

/// Openings of the credential quads authenticate term identities. A consumer of
/// values opens its entire bounded input through this read-site adapter.
fn emit_read_input(
    inputs: &mut String,
    name: &str,
    plan: &Plan,
    reads: &[crate::plan_reads::ReadShape],
    input: NodeId,
    columns: &[usize],
) -> Result<(), Error> {
    let limits = reads[input as usize].limits(columns);
    let columns = columns.len();
    let rows = plan.nodes[input as usize].output.capacity;
    writeln!(
        inputs,
        "    {name}: [[core::suite_entry::BoundedTermOpening<{}, {}, {}>; {columns}]; {rows}],",
        limits.object, limits.datatype, limits.language
    )
    .unwrap();
    Ok(())
}

/// Static variable columns consumed by an expression, checked on its entire input.
/// Parameter cells are public and reconstructed by the verifier from the request.
pub(crate) fn read_columns(expr: &Expr, schema: &[Var]) -> Vec<usize> {
    let mut typed = BTreeMap::new();
    read_profiles(expr, &[], &mut typed);
    schema
        .iter()
        .enumerate()
        .filter_map(|(i, v)| typed.contains_key(v).then_some(i))
        .collect()
}

/// Variables that an expression reads only as an operand of its AND, OR and NOT.
/// A column that this method computed as a Boolean is no claim there: its cell
/// is one of two public terms, so it needs no opening.
pub(crate) fn flags(expr: &Expr, out: &mut BTreeMap<Var, bool>) {
    match expr {
        Expr::Term(Slot::Variable(v)) => {
            out.entry(*v).or_insert(true);
        }
        Expr::And(a, b) | Expr::Or(a, b) => {
            flags(a, out);
            flags(b, out);
        }
        Expr::Not(a) => flags(a, out),
        _ => expr.visit_variables(&mut |v| {
            out.insert(v, false);
        }),
    }
}

/// The columns that a FILTER opens, and its Boolean ones that need no opening.
pub(crate) fn filter_columns(plan: &Plan, input: NodeId, expr: &Expr) -> [Vec<usize>; 2] {
    let mut flagged = BTreeMap::new();
    flags(expr, &mut flagged);
    let schema = &plan.nodes()[input as usize].output.variables;
    let (known, opened) = read_columns(expr, schema).into_iter().partition(|&c| {
        flagged.get(&schema[c]) == Some(&true) && plan.boolean_column(input, schema[c])
    });
    [opened, known]
}

/// The table in which the Boolean columns are known.
pub(crate) fn flag_view(view: &str, input: NodeId, columns: &[usize]) -> String {
    if columns.is_empty() {
        return String::new();
    }
    let columns = array(columns.iter().map(usize::to_string));
    format!("    let {view} = core::ops_core_reads::flags(t{input}, {columns});\n")
}

/// Value-read datatype profile bits, equal to `ops_core_suite::READ_*` in the Noir core.
pub(crate) const READ_STRING: u32 = 1;
pub(crate) const READ_BOOLEAN: u32 = 32;
pub(crate) const READ_ALL: u32 = 63;
/// Validate lexical membership without requiring a representable scalar key.
pub(crate) const READ_NUMERIC_VALID: u32 = 64;

/// Reads only the constant's [`ConstantClass`], which `Plan::canonical_bytes` encodes.
fn constant_profile(parameter: Option<&Parameter>) -> u32 {
    let Some(Parameter::Term(term)) = parameter else {
        return READ_ALL;
    };
    match ConstantClass::of(term) {
        ConstantClass::Numeric => 2 | 4,
        // Check both temporal keys before evaluating a mixed pair as an expression error.
        ConstantClass::Date | ConstantClass::DateTime => 8 | 16,
        ConstantClass::Boolean => READ_BOOLEAN,
        ConstantClass::String => READ_STRING,
        ConstantClass::NonLiteral | ConstantClass::OtherLiteral => READ_ALL,
    }
}

/// Ordering against a constant narrows the read to its datatype family.
/// Term tests use identity or numeric validity. Equality and IN consume typed
/// keys of the resulting terms. Identity-only sites strip the plain-string bit
/// after combining all uses.
pub(crate) fn read_profiles(expr: &Expr, parameters: &[Parameter], out: &mut BTreeMap<Var, u32>) {
    term_reads(expr, parameters, out, READ_ALL)
}

/// Track the consumer of a returned term. IF conditions always consume EBV.
/// Branches and COALESCE arguments inherit the outer consumer, which can
/// just copy an authenticated term, check numeric validity or need its key.
pub(crate) fn term_reads(
    expr: &Expr,
    parameters: &[Parameter],
    out: &mut BTreeMap<Var, u32>,
    required: u32,
) {
    match expr {
        Expr::Term(Slot::Variable(v)) if required != 0 => {
            *out.entry(*v).or_default() |= required;
        }
        Expr::Term(_) => (),
        // The numeric predicate checks raw openings, including values
        // that cannot be represented in the table comparison key.
        Expr::Call(TermOp::NumericPredicate | TermOp::LiteralComparison, _) => (),
        Expr::Call(op, args) => {
            for (i, arg) in args.iter().enumerate() {
                let profile = match op {
                    TermOp::Numeric => READ_NUMERIC_VALID,
                    TermOp::If if i == 0 => READ_ALL,
                    TermOp::If | TermOp::Coalesce => required,
                    _ => 0,
                };
                term_reads(arg, parameters, out, profile);
            }
        }
        Expr::Compare(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            if matches!(expr, Expr::Compare(op, ..) if *op != Compare::Equal) {
                if let (Expr::Term(Slot::Variable(v)), Expr::Term(Slot::Parameter(p)))
                | (Expr::Term(Slot::Parameter(p)), Expr::Term(Slot::Variable(v))) = (&**a, &**b)
                {
                    *out.entry(*v).or_default() |= constant_profile(parameters.get(*p as usize));
                    return;
                }
            }
            // A comparison of a predicate's Boolean result does not turn the
            // predicate's input into a scalar read.
            read_profiles(a, parameters, out);
            read_profiles(b, parameters, out);
        }
        Expr::Not(a) | Expr::InList { value: a, .. } => read_profiles(a, parameters, out),
        Expr::In(value, list) => {
            read_profiles(value, parameters, out);
            for arg in list {
                read_profiles(arg, parameters, out);
            }
        }
    }
}

// A known Boolean column has no other possible datatype. Limit
// its consumer to that parser even if it uses EBV or equality.
pub(crate) fn column_profile(plan: &Plan, input: NodeId, var: Var, required: u32) -> u32 {
    if plan.boolean_column(input, var) {
        READ_BOOLEAN
    } else {
        required
    }
}

/// Profiles for a canonical FILTER's read columns (identity-mode strings never reach a check).
pub(crate) fn filter_read_profiles(
    plan: &Plan,
    input: NodeId,
    expr: &Expr,
    columns: &[usize],
) -> Vec<u32> {
    let mut typed = BTreeMap::new();
    read_profiles(expr, plan.parameters(), &mut typed);
    let strip = if identity_string_reads(expr) {
        READ_STRING
    } else {
        0
    };
    columns
        .iter()
        .map(|&c| {
            let v = plan.nodes()[input as usize].output.variables[c];
            column_profile(
                plan,
                input,
                v,
                typed.get(&v).copied().unwrap_or(READ_ALL) & !strip,
            )
        })
        .collect()
}

/// The parameter array of the evaluators. It marks the constants whose
/// comparison keys alone give the wrong comparison.
pub(crate) fn operands(plan: &Plan) -> &'static str {
    if plan.marked_terms().is_empty() {
        "parameters"
    } else {
        "operands"
    }
}

/// Plain strings use identity only when every use is a term equality or a
/// membership whose error and false are the same to the FILTER. A string
/// without a value is an error against another literal, so a negation reads it.
/// Typed literals still require value keys under this mode.
pub(crate) fn identity_string_reads(expr: &Expr) -> bool {
    match expr {
        Expr::Compare(Compare::Equal, a, b) => {
            matches!((&**a, &**b), (Expr::Term(_), Expr::Term(_)))
        }
        Expr::InList { value, .. } => matches!(&**value, Expr::Term(_)),
        Expr::In(value, list) => {
            matches!(&**value, Expr::Term(_)) && list.iter().all(|e| matches!(e, Expr::Term(_)))
        }
        Expr::And(a, b) | Expr::Or(a, b) => identity_string_reads(a) && identity_string_reads(b),
        _ => false,
    }
}

pub(crate) fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(", "))
}

#[derive(Default)]
struct Step {
    op: u8,
    a: usize,
    b: usize,
    parameter: usize,
    comparison: u8,
}
impl Step {
    fn source(&self) -> String {
        format!(
            "ops_core_expr::Step {{ op: {}, a: {}, b: {}, parameter: {}, comparison: {} }}",
            self.op, self.a, self.b, self.parameter, self.comparison
        )
    }
}

// Reusable parameters carry a class and operand order. Lists carry no
// element classes, so every direct membership test supplies the needle's
// read column. An unavailable temporal key needs the checked spelling.
fn parameter_reads(
    steps: &[Step],
    columns: &[usize],
    terms: &[u32],
    plan: &Plan,
) -> Option<String> {
    let mut reads = vec![None; steps.len()];
    let column = |v: &Step| columns.iter().position(|c| *c == v.parameter);
    let opened = |v: &Step| column(v).map(|k| format!("(1, {k}, false)"));
    for (i, s) in steps.iter().enumerate() {
        if s.op == 8 && steps[s.a].op == 0 {
            reads[i] = opened(&steps[s.a]);
        }
        // An expression-list member (6) consumes the same operands as
        // binary equality (2). Its needle can be shared by several steps.
        if !matches!(s.op, 2 | 6) {
            continue;
        }
        let (a, b) = (&steps[s.a], &steps[s.b]);
        let (variable, constant, reverse) = match (a.op, b.op) {
            (0, 0) if s.comparison == 0 => {
                // Mark both columns when either may need a lexical comparison.
                reads[s.a] = opened(a);
                reads[s.b] = opened(b);
                continue;
            }
            (0, 1) => (a, b, false),
            (1, 0) => (b, a, true),
            _ => continue,
        };
        let Some(k) = column(variable) else { continue };
        let Parameter::Term(term) = &plan.parameters()[terms[constant.parameter] as usize] else {
            unreachable!("term constant")
        };
        let class = ConstantClass::of(term);
        if s.comparison == 0
            && !matches!(
                class,
                ConstantClass::Numeric
                    | ConstantClass::Date
                    | ConstantClass::DateTime
                    | ConstantClass::OtherLiteral
            )
        {
            continue;
        }
        // Zero denotes an instruction without a lexical read.
        let family = class as u8 + 1;
        reads[i] = Some(format!("({family}, {k}, {reverse})"));
    }
    reads.iter().any(Option::is_some).then(|| {
        array(
            reads
                .into_iter()
                .map(|r| r.unwrap_or_else(|| "(0, 0, false)".into())),
        )
    })
}

fn expression(
    e: &Expr,
    schema: &[Var],
    parameters: &[u32],
    indices: &[u32],
    steps: &mut Vec<Step>,
) -> usize {
    let step = match e {
        Expr::Call(op, args) => {
            let mut arg = args
                .iter()
                .map(|e| expression(e, schema, parameters, indices, steps));
            let a = arg.next().expect("nonempty term instruction");
            Step {
                op: *op as u8,
                a,
                b: arg.next().unwrap_or(a),
                parameter: arg.next().unwrap_or(0),
                ..Step::default()
            }
        }
        Expr::Term(Slot::Variable(v)) => Step {
            op: 0,
            parameter: schema.iter().position(|a| a == v).unwrap_or(schema.len()),
            ..Step::default()
        },
        Expr::Term(Slot::Parameter(p)) => Step {
            op: 1,
            parameter: parameters
                .iter()
                .position(|a| a == p)
                .expect("term parameter"),
            ..Step::default()
        },
        Expr::Compare(op, a, b) => Step {
            op: 2,
            a: expression(a, schema, parameters, indices, steps),
            b: expression(b, schema, parameters, indices, steps),
            comparison: match op {
                Compare::Equal => 0,
                Compare::Less => 1,
                Compare::LessOrEqual => 2,
                Compare::Greater => 3,
                Compare::GreaterOrEqual => 4,
            },
            ..Step::default()
        },
        Expr::And(a, b) | Expr::Or(a, b) => Step {
            op: if matches!(e, Expr::And(..)) { 3 } else { 4 },
            a: expression(a, schema, parameters, indices, steps),
            b: expression(b, schema, parameters, indices, steps),
            ..Step::default()
        },
        Expr::Not(a) => {
            let a = expression(a, schema, parameters, indices, steps);
            Step {
                op: 5,
                a,
                b: a,
                ..Step::default()
            }
        }
        Expr::InList {
            value,
            start,
            count,
        } => Step {
            op: 8,
            a: expression(value, schema, parameters, indices, steps),
            b: indices
                .iter()
                .position(|p| p == count)
                .expect("IN length parameter"),
            parameter: parameters
                .iter()
                .position(|p| p == start)
                .expect("IN term parameter"),
            ..Step::default()
        },
        Expr::In(a, bs) => {
            let operand = expression(a, schema, parameters, indices, steps);
            let mut accumulator = steps.len();
            steps.push(Step {
                op: 7,
                ..Step::default()
            });
            for b in bs {
                let rhs = expression(b, schema, parameters, indices, steps);
                let comparison = steps.len();
                steps.push(Step {
                    op: 6,
                    a: operand,
                    b: rhs,
                    ..Step::default()
                });
                let next = steps.len();
                steps.push(Step {
                    op: 4,
                    a: accumulator,
                    b: comparison,
                    ..Step::default()
                });
                accumulator = next;
            }
            return accumulator;
        }
    };
    let index = steps.len();
    steps.push(step);
    index
}

#[cfg(test)]
mod read_profile_tests {
    use super::*;

    #[test]
    fn branch_read_profiles_follow_the_result_consumer() {
        let var = |v| Expr::Term(Slot::Variable(v));
        let expr = Expr::Call(
            TermOp::If,
            vec![
                var(0),
                var(1),
                Expr::Call(TermOp::Coalesce, vec![var(2), var(3)]),
            ],
        );
        let mut reads = BTreeMap::new();
        term_reads(&expr, &[], &mut reads, 0);
        assert_eq!(reads, BTreeMap::from([(0, READ_ALL)]));
        read_profiles(
            &Expr::Call(TermOp::Numeric, vec![expr.clone()]),
            &[],
            &mut reads,
        );
        for v in 1..4 {
            assert_eq!(reads[&v], READ_NUMERIC_VALID);
        }
        let mut ebv = BTreeMap::new();
        read_profiles(&expr, &[], &mut ebv);
        for v in 0..4 {
            assert_eq!(ebv[&v], READ_ALL);
        }
    }

    #[test]
    fn ordering_against_either_temporal_constant_checks_both_keys() {
        use oxrdf::{vocab::xsd, Literal};

        for (lexical, datatype) in [
            ("1970-01-01", xsd::DATE),
            ("1970-01-01T00:00:00Z", xsd::DATE_TIME),
        ] {
            let parameters = [Parameter::Term(
                Literal::new_typed_literal(lexical, datatype).into(),
            )];
            let variable = Expr::Term(Slot::Variable(0));
            let constant = Expr::Term(Slot::Parameter(0));
            let order = Expr::Compare(Compare::Less, Box::new(variable), Box::new(constant));
            let mut profiles = BTreeMap::new();
            read_profiles(&order, &parameters, &mut profiles);
            assert_eq!(profiles[&0], 8 | 16);
        }
    }

    #[test]
    fn only_ordering_can_narrow_a_constant_comparison() {
        let parameters = [Parameter::Term(oxrdf::Literal::from(1).into())];
        let variable = Box::new(Expr::Term(Slot::Variable(0)));
        let constant = Box::new(Expr::Term(Slot::Parameter(0)));
        let order = Expr::Compare(Compare::Less, variable.clone(), constant.clone());
        let equal = Expr::Compare(Compare::Equal, constant.clone(), variable.clone());
        let member = Expr::In(variable.clone(), vec![*constant]);
        let indexed = Expr::InList {
            value: variable,
            start: 0,
            count: 1,
        };
        for expr in [equal, member, indexed] {
            let negated = Expr::Not(Box::new(expr));
            let mut profiles = BTreeMap::new();
            read_profiles(&order, &parameters, &mut profiles);
            assert_eq!(profiles[&0], 2 | 4);
            read_profiles(&negated, &parameters, &mut profiles);
            assert_eq!(profiles[&0], READ_ALL, "{negated:?}");
        }
    }

    #[test]
    fn read_profile_bits_match_the_noir_core() {
        // The XSD local names a read profile admits, in bit order.
        const READ_DATATYPES: [&str; 6] = [
            "string", "integer", "decimal", "date", "dateTime", "boolean",
        ];
        let core = include_str!("../../../zk/noir-query/core/src/ops_core_suite.nr");
        for (bit, name) in READ_DATATYPES.iter().enumerate() {
            let global = format!(
                "pub global READ_{}:u32={};",
                name.to_uppercase(),
                1u32 << bit
            );
            assert!(core.contains(&global), "{global}");
        }
        assert!(core.contains(&format!("pub global READ_ALL:u32={};", super::READ_ALL)));
        assert_eq!(super::READ_ALL, (1 << READ_DATATYPES.len()) - 1);
    }
}
