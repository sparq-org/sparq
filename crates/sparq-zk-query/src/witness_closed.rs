//! Closed graph-profile witness adapter over the shared authenticated ABI.
use crate::{
    credential::{Credential, SuiteEncoder},
    interp::{Cell, EncodeTerm, Trace},
    plan::{Parameter, Plan},
    Error,
};
use oxrdf::{Literal, Term};
use std::fmt::Write;
fn toml(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Array(v) => {
            format!("[{}]", v.iter().map(toml).collect::<Vec<_>>().join(","))
        }
        serde_json::Value::Object(v) => format!(
            "{{{}}}",
            v.iter()
                .map(|(k, v)| format!("{k}={}", toml(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => v.to_string(),
    }
}
/// Locate the authenticated spelling or reconstruct the producer's output.
/// A derived literal may exceed the spelling stored inline in a table cell.
pub(crate) fn recover(cell: Cell, literals: &[(Cell, Term)], trace: &Trace) -> Result<Term, Error> {
    if let Some(term) = trace.computed.get(&cell.enc) {
        if SuiteEncoder.encode(term)? != cell {
            return Err(Error::Invalid("computed value-read opening".into()));
        }
        return Ok(term.clone());
    }
    if let Some((_, term)) = literals.iter().find(|(c, _)| *c == cell) {
        return Ok(term.clone());
    }

    for value in [false, true] {
        let term = Term::Literal(Literal::from(value));
        if SuiteEncoder.encode(&term)? == cell {
            return Ok(term);
        }
    }
    if let Some(term) = cell.opening.exact_term() {
        if SuiteEncoder.encode(&term)? == cell {
            return Ok(term);
        }
    }
    Err(Error::Invalid("closed value-read opening".into()))
}
/// Produce complete suite openings and lexical reads for every closed value consumer.
/// This delegates the shared ABI, opening profiles and public statement to lane B.
pub fn prover_toml(
    plan: &Plan,
    credentials: &[Credential],
    trace: &Trace,
    digest: [u8; 32],
    salt: [u8; 32],
    issuer_root: [u8; 32],
) -> Result<String, Error> {
    crate::credential_graphs::check_issuer_registry(plan, credentials)?;
    crate::witness::prover_toml_suite_fixture(plan, credentials, trace, digest, salt, issuer_root)
}

pub(crate) fn append_reads(
    plan: &Plan,
    literals: &[(Cell, Term)],
    trace: &Trace,
    out: &mut String,
) -> Result<(), Error> {
    let widths = plan.read_capacities()?;
    let parameters = plan
        .parameters()
        .iter()
        .filter_map(|p| match p {
            Parameter::Term(t) => Some(SuiteEncoder.encode(t)),
            _ => None,
        })
        .collect::<Result<Vec<_>, _>>()?;
    let string_datatype = SuiteEncoder
        .encode(&Literal::new_simple_literal("").into())?
        .dt;
    for (i, shape) in widths.into_iter().enumerate() {
        let width = shape.widths[0];
        for site in shape.sites {
            let mut rows = vec![];
            for r in 0..plan.nodes()[site.input as usize].output.capacity as usize {
                let mut row = vec![];
                for &column in &site.columns {
                    let cell = trace.tables[site.input as usize]
                        .rows
                        .get(r)
                        .map(|row| row[column]);
                    let term = if let Some(cell) = cell.filter(|c| {
                        c.bound
                            && c.kind == 3
                            && !parameters.contains(c)
                            && !(site.identity_strings && c.dt == string_datatype)
                    }) {
                        Some(recover(cell, literals, trace)?)
                    } else {
                        None
                    };
                    row.push(crate::witness::value_read_opening(term.as_ref(), width)?);
                }
                rows.push(serde_json::Value::Array(row));
            }
            writeln!(
                out,
                "{} = {}",
                site.name(i),
                toml(&serde_json::Value::Array(rows))
            )
            .unwrap();
        }
    }
    Ok(())
}

pub(crate) fn append_join_pairs(plan: &Plan, trace: &Trace, out: &mut String) -> Result<(), Error> {
    for (i, node) in plan.nodes().iter().enumerate() {
        if let crate::plan::Operator::Closed(crate::plan_closed::ClosedOperator::Join {
            left,
            right,
        }) = node.operator
        {
            let pairs = crate::interp_closed_join::evaluate(
                &trace.tables[left as usize],
                &plan.nodes()[left as usize].output.variables,
                &trace.tables[right as usize],
                &plan.nodes()[right as usize].output.variables,
                &node.output.variables,
                node.output.capacity as usize,
            )?;
            let mut pairs = pairs.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
            pairs.resize(node.output.capacity as usize, [0, 0]);
            writeln!(
                out,
                "closed_pairs_{i} = {}",
                toml(&serde_json::json!(pairs))
            )
            .unwrap();
        }
    }
    Ok(())
}
/// Supplied-cell operator fixture, including private join inverse maps.
/// This entry point establishes no credential authentication.
pub use crate::witness::prover_toml as operator_prover_toml;
