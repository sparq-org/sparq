//! Journal-first group commit. No materialized WAL bytes escape before the barrier.

use super::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) struct Group {
    owner: PathBuf,
    needs_entry_sync: std::sync::Arc<std::sync::atomic::AtomicBool>,
    frames: Vec<u8>,
    wals: BTreeMap<PathBuf, Vec<u8>>,
}

impl TreeState {
    pub(super) fn grouping(&self) -> bool {
        self.group_active.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn begin_group(&self, journal: &TxnJournal) -> std::io::Result<()> {
        if self.materializing() || self.grouping() {
            return Err(std::io::Error::other(
                "finish the earlier transaction or group first",
            ));
        }
        self.prepare_journal(journal)?;
        *self.group.lock().unwrap_or_else(|e| e.into_inner()) = Some(Group {
            owner: TxnJournal::path(&journal.dir),
            needs_entry_sync: std::sync::Arc::clone(&journal.needs_entry_sync),
            frames: Vec::new(),
            wals: BTreeMap::new(),
        });
        self.group_active
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Return the exact synced frame for an immediate commit. A group owns the
    /// encoded bytes until its barrier, so no extra frame copy is needed there.
    fn append_journal(&self, journal: &mut TxnJournal, frame: Vec<u8>) -> std::io::Result<Vec<u8>> {
        if !self.grouping() {
            journal.append_frame(&frame)?;
            return Ok(frame);
        }
        let mut group = self.group.lock().unwrap_or_else(|e| e.into_inner());
        let group = group
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no group is active"))?;
        if group.owner != TxnJournal::path(&journal.dir) {
            return Err(std::io::Error::other(
                "a group must use its owning graph's journal",
            ));
        }
        if group.frames.is_empty() {
            group.frames = frame;
        } else {
            group.frames.extend_from_slice(&frame);
        }
        Ok(Vec::new())
    }

    pub(super) fn append_wal(
        &self,
        wal: &mut Wal,
        inserts: &[[Term; 3]],
        deletes: &[[Term; 3]],
    ) -> std::io::Result<()> {
        if !self.grouping() {
            return wal.append_batch_deferred(inserts, deletes);
        }
        let mut group = self.group.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(group) = group.as_mut() {
            let bytes = Wal::frame(inserts, deletes)?;
            let path = Wal::path(&wal.dir);
            match group.wals.entry(path) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(bytes);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().extend_from_slice(&bytes);
                }
            }
            Ok(())
        } else {
            wal.append_batch_deferred(inserts, deletes)
        }
    }

    pub(super) fn commit_group(&self) -> std::io::Result<()> {
        if self.poisoned() || self.materializing() {
            self.poison();
            return Err(std::io::Error::other(
                "group commit refused: reopen the frozen tree",
            ));
        }
        let group = self
            .group
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| std::io::Error::other("no group is active"))?;
        let result = (|| {
            TxnJournal::write_frames(&group.owner, &group.needs_entry_sync, &group.frames)?;
            #[cfg(feature = "log-shipping")]
            self.append_shipped_group(&group.frames)?;
            for (path, bytes) in &group.wals {
                Wal::write_frame(&mut open_log(path)?, path, bytes)?;
            }
            self.group_active
                .store(false, std::sync::atomic::Ordering::Release);
            self.checkpoint_if_due()
        })();
        if result.is_err() {
            self.poison();
        }
        result
    }
}

impl Graph {
    /// Common journal path for local updates, opening frames and replica redo.
    /// Metadata is a suffix so a writer need not clone the caller's operations.
    pub(super) fn commit_records(
        &mut self,
        ops: &[TxnOp],
        suffix: &[TxnOp],
    ) -> Result<Vec<u8>, (bool, String)> {
        let tree = std::sync::Arc::clone(&self.tree);
        let _permit = tree.write_permit();
        if self.txn.is_none() {
            self.refuse_if_detached().map_err(|e| (false, e))?;
            return Ok(Vec::new());
        }
        self.begin_durable_write()
            .map_err(|e| (false, format!("txn journal commit failed: {e}")))?;
        // An interrupted materialization leaves its frame open: only a reopen redoes it.
        if tree.materializing() {
            return Err((false, UNFINISHED_FRAME.to_owned()));
        }
        if ops.is_empty() && suffix.is_empty() {
            return Ok(Vec::new());
        }
        self.check_slot_headroom(ops.iter().chain(suffix))
            .map_err(|e| (false, e))?;
        // An unreadable slot refuses the update before any frame is appended.
        self.open_for_write(ops.iter().chain(suffix).filter_map(|op| match op {
            TxnOp::Insert { slot, .. } | TxnOp::Delete { slot, .. } => Some((slot.as_ref()?, false)),
            TxnOp::Drop(name) => Some((name, true)),
            TxnOp::Create(_) => None,
        }))
        .map_err(|e| (false, format!("txn journal commit refused: {e}")))?;
        let journal = self.txn.as_mut().expect("attached journal");
        tree.prepare_journal(journal)
            .map_err(|e| (false, e.to_string()))?;
        let encoded = journal.frame_with_suffix(ops, suffix);
        // Validation precedes append. A refused positioned frame consumes
        // neither the number nor the rest of the group. Keep the existing
        // failure contract for unpositioned transactions.
        if let Err(error) = &encoded {
            if !suffix.is_empty() && error.kind() == std::io::ErrorKind::InvalidInput {
                return Err((false, error.to_string()));
            }
        }
        let appended = encoded
            .map_err(TornFrame::error)
            .and_then(|frame| tree.append_journal(journal, frame));
        let frame = match appended {
            Ok(frame) => frame,
            Err(e) => {
                self.poison_txn();
                let whole = !TornFrame::caused(&e);
                self.txn.as_mut().expect("attached journal").unsettled = whole;
                return Err((whole, format!("txn journal commit failed: {e}")));
            }
        };
        tree.retain_journal(journal);
        tree.materializing
            .store(true, std::sync::atomic::Ordering::Release);
        tree.checkpoint_on_drop
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(frame)
    }
}
