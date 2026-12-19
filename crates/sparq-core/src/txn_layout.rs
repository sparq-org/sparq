//! Slot identities for journaled layout changes. A journal has one owner
//! and checkpoint publishes its entire retained range in one manifest.

use super::*;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;

#[derive(Default)]
pub(super) struct Layout {
    // Allocations in materialization order, including graphs later dropped.
    pub(super) created: VecDeque<u32>,
    // A drop-only range needs one removed slot to identify publication.
    dropped: Option<u32>,
}

pub(super) fn after(slot: u32) -> Result<u32, String> {
    slot.checked_add(1).ok_or_else(|| {
        "no named-graph slot id is left in this store; re-save it with save() to renumber"
            .to_owned()
    })
}

impl Layout {
    /// Under the tree writer permit, choose unused IDs before the commit point.
    /// Count just the names touched by this frame, including duplicate members.
    pub(super) fn plan(graph: &Graph, dir: &Path, ops: &[TxnOp]) -> Result<Self, String> {
        let mut layout = Self::default();
        let mut next = graph.next_slot;
        let mut counts = HashMap::new();
        let named = dir.join(NAMED_SUBDIR);
        for op in ops {
            let name = match op {
                TxnOp::Create(name)
                | TxnOp::Insert {
                    slot: Some(name), ..
                }
                | TxnOp::Drop(name) => name,
                _ => continue,
            };
            let count = counts.entry(name).or_insert_with(|| {
                graph
                    .named_index
                    .positions(&graph.named, name)
                    .map_or(0, |p| 1 + p.duplicates.len())
            });
            if matches!(op, TxnOp::Drop(_)) {
                if *count > 0 {
                    if layout.dropped.is_none() && layout.created.is_empty() {
                        let slot = graph
                            .named_graph(name)
                            .and_then(|g| g.named_slot_in(&named));
                        layout.dropped = Some(slot.ok_or("named graph has no durable slot")?);
                    }
                    *count -= 1;
                }
            } else if *count == 0 {
                loop {
                    let slot = next;
                    next = after(slot)?;
                    if !something_at(&named.join(slot.to_string())).map_err(|e| e.to_string())? {
                        layout.created.push_back(slot);
                        break;
                    }
                }
                *count = 1;
            }
        }
        Ok(layout)
    }

    /// WTX3 prefixes the first operation with the allocation count and IDs.
    /// A zero count carries the first removed ID instead. Keep WTX2 for frames
    /// that do not change the layout.
    pub(super) fn encode(&self, body: &mut Vec<u8>) -> u32 {
        if !self.created.is_empty() {
            body.extend_from_slice(&(self.created.len() as u32).to_le_bytes());
            for slot in &self.created {
                body.extend_from_slice(&slot.to_le_bytes());
            }
        } else if let Some(slot) = self.dropped {
            body.extend_from_slice(&0u32.to_le_bytes());
            body.extend_from_slice(&slot.to_le_bytes());
        } else {
            return TxnJournal::TXN_MAGIC;
        }
        TxnJournal::TXN_MAGIC_LAYOUT
    }

    pub(super) fn decode(&mut self, path: &Path, body: &[u8], pos: &mut usize) -> io::Result<()> {
        let mut fields = body.chunks_exact(4);
        let mut field = || {
            fields
                .next()
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .ok_or_else(|| committed_body_error(path, "truncated journal slot list"))
        };
        let count = field()?;
        if count == 0 {
            self.dropped.get_or_insert(field()?);
        } else {
            for _ in 0..count {
                let slot = field()?;
                if slot == u32::MAX || self.created.back().is_some_and(|&last| slot <= last) {
                    return Err(committed_body_error(path, "invalid journal slot order"));
                }
                self.created.push_back(slot);
            }
        }
        *pos = 4 * (1 + count.max(1) as usize);
        Ok(())
    }

    /// WALs are durable before manifest publication. If the allocation cursor
    /// advanced past a reserved ID (even a subsequently dropped one), or the
    /// first drop-only slot disappeared, the whole journal is already reflected.
    pub(super) fn published(&self, dir: &Path) -> io::Result<bool> {
        if self.created.is_empty() && self.dropped.is_none() {
            return Ok(false);
        }
        let Some(manifest) = read_named_manifest(dir)? else {
            return Ok(false);
        };
        if let Some(&first) = self.created.front() {
            return Ok(manifest.next_slot > first);
        }
        Ok(!manifest
            .entries
            .iter()
            .any(|(slot, _)| Some(*slot) == self.dropped))
    }
}
