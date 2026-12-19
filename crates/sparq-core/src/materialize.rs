//! Only the journal owner can advance an unfinished frame. The tree-wide flag
//! excludes independent writers, including descendants with their own journals.

use super::{Graph, Term, TxnOp};
use std::sync::atomic::Ordering;

const PENDING: &str = "finish the pending transaction on its owning graph first";

impl Graph {
    pub(super) fn start_materialization(&mut self, ops: Vec<TxnOp>) {
        let journal = self.txn.as_mut().expect("attached journal");
        self.tree.retain_journal(journal);
        journal.remaining = Some(ops.into_iter());
        self.tree.materializing.store(true, Ordering::Release);
    }

    /// The split commit API also permits the owner to apply a prefix by hand.
    /// Check the complete call before consuming anything. Never pass this
    /// permission to another entry point, even on the same thread.
    pub(super) fn record_write<T>(
        &mut self,
        matches: impl FnOnce(&[TxnOp]) -> Option<usize>,
        write: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.begin_durable_write()?;
        let journal = self.txn.as_mut().ok_or(PENDING)?;
        let remaining = journal.remaining.as_ref().ok_or(PENDING)?;
        let count = matches(remaining.as_slice()).ok_or(PENDING)?;
        // Take the cursor out during the write. An unwind must leave no
        // permission to finish a partially materialized frame.
        let mut cursor = journal.remaining.take().expect("checked frame");
        let result = write(self);
        let value = self.freeze_on_err(result, "transaction materialization")?;
        if count > 0 {
            cursor.nth(count - 1);
        }
        self.txn.as_mut().expect("owning journal").remaining = Some(cursor);
        Ok(value)
    }

    pub(super) fn record_delta(
        &mut self,
        index: Option<usize>,
        inserts: &[[Term; 3]],
        deletes: &[[Term; 3]],
    ) -> Result<(), String> {
        let name = index.map(|i| self.named[i].0.clone());
        if let Some(name) = &name {
            // Journal slots resolve by name to the first occurrence.
            if self.named_graph_index(name) != index {
                return Err(PENDING.to_owned());
            }
        }
        self.record_write(
            |ops| {
                let mut ops = ops.iter();
                for t in deletes {
                    if !matches!(ops.next(), Some(TxnOp::Delete { slot, triple }) if slot == &name && triple == t) {
                        return None;
                    }
                }
                for t in inserts {
                    if !matches!(ops.next(), Some(TxnOp::Insert { slot, triple }) if slot == &name && triple == t) {
                        return None;
                    }
                }
                Some(inserts.len() + deletes.len())
            },
            |g| match index {
                Some(i) => g.named[i].1.apply_delta_inner(inserts, deletes),
                None => g.apply_delta_inner(inserts, deletes),
            },
        )
    }

    /// Both live commits and recovery use the same ordered materialization.
    /// The caller holds the writer permit through the following checkpoint.
    pub(super) fn finish_materialization(&mut self) -> Result<(), String> {
        if self.txn.is_some() {
            self.begin_durable_write()?;
        }
        if self.tree.materializing() {
            let remaining = self
                .txn
                .as_mut()
                .and_then(|j| j.remaining.take())
                .ok_or(PENDING)?;
            let result = self.redo_txn_ops(remaining);
            self.freeze_on_err(result, "transaction materialization")?;
            // Release the reservation list even if no more frames follow.
            self.txn.as_mut().expect("owning journal").layout = Default::default();
            self.tree.materializing.store(false, Ordering::Release);
        }
        Ok(())
    }

    /// Batch adjacent writes to one slot without crossing a change of
    /// direction or a structural operation.
    pub(super) fn redo_txn_ops(&mut self, ops: impl Iterator<Item = TxnOp>) -> Result<(), String> {
        let mut ops = ops.peekable();
        let mut batch = Vec::new();
        while let Some(op) = ops.next() {
            let (insert, slot, first) = match op {
                TxnOp::Insert { slot, triple } => (true, slot, triple),
                TxnOp::Delete { slot, triple } => (false, slot, triple),
                TxnOp::Create(name) => {
                    self.ensure_named_inner(&name)?;
                    continue;
                }
                TxnOp::Drop(name) => {
                    self.drop_named_inner(&name)?;
                    continue;
                }
            };
            batch.clear();
            batch.push(first);
            while let Some(op) = ops.next_if(|op| match op {
                TxnOp::Insert { slot: s, .. } => insert && *s == slot,
                TxnOp::Delete { slot: s, .. } => !insert && *s == slot,
                _ => false,
            }) {
                if let TxnOp::Insert { triple, .. } | TxnOp::Delete { triple, .. } = op {
                    batch.push(triple);
                }
            }
            let target = match slot {
                None => &mut *self,
                Some(name) => {
                    let idx = if insert {
                        self.ensure_named_inner(&name)?
                    } else if let Some(i) = self.named_graph_index(&name) {
                        i
                    } else {
                        continue;
                    };
                    &mut self.named[idx].1
                }
            };
            if insert {
                target.apply_delta_inner(&batch, &[])?;
            } else {
                target.apply_delta_inner(&[], &batch)?;
            }
        }
        Ok(())
    }
}
