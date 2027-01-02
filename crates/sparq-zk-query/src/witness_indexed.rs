//! Private paths and authenticated scan inputs, in the same order as the hints.
use super::*;
use crate::{
    credential::{Credential, SuiteEncoder},
    indexed::{depth, Access, Scan},
};
use serde_json::json;
use sparq_merkle_suite::indexed::Index;
use sparq_zk::field::field_to_hex;

/// The byte capacity of the creation time in the slot header.
const CREATED: usize = 32;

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
    quads: &[oxrdf::Quad],
    cells: Option<&CredentialCells>,
) -> Result<(), Error> {
    let slot = credential.map(|v| &v.credential);
    let index = slot
        .map(|v| Index::build(&v.document, v.salt))
        .transpose()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let created = credential.map(Credential::metadata).transpose()?;
    let created = match created.and_then(|metadata| metadata.created) {
        Some(oxrdf::Term::Literal(created)) => created.value().to_owned(),
        _ => String::new(),
    };
    let mut text = created.clone().into_bytes();
    if text.len() > CREATED {
        return Err(Error::Capacity("term opening bytes".into()));
    }
    text.resize(CREATED, 0);
    let [root, pos, issuer] = match (&index, slot) {
        (Some(tree), Some(v)) => {
            [v.root, tree.root(), tree.issuer_digest()].map(|word| field_to_hex(&word))
        }
        _ => ["0"; 3].map(String::from),
    };
    let header =
        json!({"root":root,"pos":pos,"issuer":issuer,"created":text,"created_len":created.len()});
    writeln!(out, "header_{c} = {}", json_toml(&header)).unwrap();
    let params = crate::interp::parameter_cells(plan.parameters(), &SuiteEncoder)?;
    let siblings_len = depth(plan.credential_quad_capacities()[c]) as usize;
    let limits = plan.opening_profile().limits();
    let rows = cells.map_or(&[][..], |s| s.quads.as_slice());
    let order = index.as_ref().map_or(&[][..], Index::offsets);
    let leaf = |pos: Option<usize>| -> Result<serde_json::Value, Error> {
        let mut siblings = vec![];
        let mut quad = vec![];
        if let Some(p) = pos {
            let path = index
                .as_ref()
                .and_then(|t| t.path(p))
                .ok_or_else(|| Error::Invalid("index path".into()))?;
            siblings.extend(path.iter().map(field_to_hex));
            quad.push(quads[order[p]].clone());
        }
        siblings.resize(siblings_len, "0".into());
        let raw = quad_openings(quad, 1)?[0].take();
        Ok(json!({"raw":raw,"position":pos.unwrap_or(0),"siblings":siblings}))
    };
    // The bytes of a literal whose key the selector reads.
    let object = |pos: Option<usize>| -> Result<serde_json::Value, Error> {
        let object = pos.map(|p| &quads[order[p]].object);
        object_opening(
            object.filter(|o| matches!(o, oxrdf::Term::Literal(_))),
            limits,
        )
    };
    for scan in &access.scans {
        let i = scan.node;
        let run = access.run.unwrap() as usize;
        let mut positions = vec![];
        for offset in offsets(plan, access, scan, rows, &params)? {
            positions.push(order.iter().position(|&r| r == offset));
        }
        let len = positions.len();
        writeln!(out, "length_{i}_{c} = {len}").unwrap();
        positions.resize(run, None);
        let entries = positions.iter().map(|&p| Ok(json_toml(&leaf(p)?)));
        writeln!(out, "entries_{i}_{c} = {}", read_array(entries)?).unwrap();
        if !access.presence {
            let start = order.partition_point(|&r| scan.compare(&rows[r], &params).is_lt());
            let end = start + len;
            let before = start.checked_sub(1);
            let after = (end < order.len()).then_some(end);
            writeln!(out, "start_{i}_{c} = {start}").unwrap();
            writeln!(out, "before_{i}_{c} = {}", json_toml(&leaf(before)?)).unwrap();
            writeln!(out, "after_{i}_{c} = {}", json_toml(&leaf(after)?)).unwrap();
            if scan.reads_object_key() {
                positions.extend([before, after]);
                let objects = positions.iter().map(|&p| Ok(json_toml(&object(p)?)));
                writeln!(out, "objects_{i}_{c} = {}", read_array(objects)?).unwrap();
            }
        }
    }
    Ok(())
}
