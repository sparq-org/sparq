//! Private paths and authenticated scan inputs, in the same order as the hints.
use super::*;
use crate::{
    credential::{Credential, SuiteEncoder},
    indexed::{depth, Access, Scan},
};
use serde_json::json;
use sparq_merkle_suite::indexed::Index;
use sparq_zk::field::field_to_hex;

pub(super) fn offsets(
    plan: &Plan,
    access: &Access,
    scan: &Scan,
    rows: &[[Cell; 4]],
    params: &[Option<Cell>],
) -> Result<Vec<usize>, Error> {
    let mut offsets = access.select(plan, scan, rows, params)?;
    offsets.sort_by_key(|&i| {
        let [s, p, o, _] = rows[i];
        (p.enc, o.key, o.enc, s.enc)
    });
    Ok(offsets)
}

pub(super) fn render(
    out: &mut String,
    plan: &Plan,
    access: &Access,
    c: usize,
    credential: Option<&Credential>,
    cells: Option<&CredentialCells>,
) -> Result<(), Error> {
    let slot = credential.map(|v| &v.credential);
    let index = slot
        .map(|v| Index::build(&v.document, v.salt))
        .transpose()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let header = if let (Some(tree), Some(v)) = (&index, slot) {
        json!({"root":field_to_hex(&v.root),"pos":field_to_hex(&tree.root()),"issuer":field_to_hex(&tree.issuer_digest())})
    } else {
        json!({"root":"0","pos":"0","issuer":"0"})
    };
    writeln!(out, "header_{c} = {}", json_toml(&header)).unwrap();
    let params = crate::interp::parameter_cells(plan.parameters(), &SuiteEncoder)?;
    let siblings_len = depth(plan.credential_quad_capacities()[c]) as usize;
    let size = plan.opening_profile().limits().object as usize;
    let quads = credential
        .map(Credential::quads)
        .transpose()?
        .unwrap_or_default();
    let rows = cells.map_or(&[][..], |s| s.quads.as_slice());
    let order = index.as_ref().map_or(&[][..], Index::offsets);
    let leaf = |pos: Option<usize>| -> Result<serde_json::Value, Error> {
        let mut siblings = vec![];
        let mut position = 0;
        let mut quad = None;
        if let Some(p) = pos {
            let path = index
                .as_ref()
                .and_then(|t| t.path(p))
                .ok_or_else(|| Error::Invalid("index path".into()))?;
            siblings.extend(path.iter().map(field_to_hex));
            position = p;
            quad = Some(&quads[order[p]]);
        }
        siblings.resize(siblings_len, "0".into());
        Ok(json!({"raw":quad_opening(quad,size)?,"position":position,"siblings":siblings}))
    };
    for scan in &access.scans {
        let i = scan.node;
        let selected = offsets(plan, access, scan, rows, &params)?;
        let mut entries = vec![];
        for offset in selected {
            entries.push(leaf(order.iter().position(|&r| r == offset))?);
        }
        let len = entries.len();
        writeln!(out, "length_{i}_{c} = {len}").unwrap();
        entries.resize(access.run.unwrap() as usize, leaf(None)?);
        writeln!(out, "entries_{i}_{c} = {}", json_toml(&entries.into())).unwrap();
        if !access.presence {
            let start = order.partition_point(|&r| scan.compare(&rows[r], &params).is_lt());
            writeln!(out, "start_{i}_{c} = {start}").unwrap();
            writeln!(
                out,
                "before_{i}_{c} = {}",
                json_toml(&leaf(start.checked_sub(1))?)
            )
            .unwrap();
            let end = start + len;
            writeln!(
                out,
                "after_{i}_{c} = {}",
                json_toml(&leaf((end < order.len()).then_some(end))?)
            )
            .unwrap();
        }
    }
    Ok(())
}
