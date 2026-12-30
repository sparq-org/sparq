//! Shared checkpoint state, including slots not yet published in the manifest.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};

// Bound retained redo during graph-heavy writes while amortizing checkpoints
// across small updates. One atomic frame may exceed this policy limit.
pub(crate) const JOURNAL_CHECKPOINT_BYTES: u64 = 128 * 1024;

#[derive(Default)]
pub(super) struct Pending {
    wals: BTreeMap<PathBuf, DirtyWal>,
    journals: BTreeSet<PathBuf>,
    manifests: BTreeMap<PathBuf, named_append::Changes>,
    created: BTreeSet<PathBuf>,
    removed: BTreeSet<PathBuf>,
}

struct DirtyWal {
    needs_entry_sync: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl TreeState {
    pub(super) fn prepare_journal(&self, journal: &TxnJournal) -> std::io::Result<()> {
        let path = TxnJournal::path(&journal.dir);
        let different = self
            .checkpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .journals
            .iter()
            .any(|pending| *pending != path);
        if different {
            if self.materializing() {
                return Err(std::io::Error::other(
                    "finish the earlier tree transaction first",
                ));
            }
            // Child journals replay before their parent's. Checkpoint when switching
            // journals so recovery cannot reverse the order of two writers in one tree.
            self.checkpoint()?;
        }
        Ok(())
    }

    pub(super) fn materializing(&self) -> bool {
        self.materializing
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn dirty_wal(&self, wal: &Wal) {
        let mut pending = self.checkpoint.lock().unwrap_or_else(|e| e.into_inner());
        let path = Wal::path(&wal.dir);
        if let std::collections::btree_map::Entry::Vacant(entry) = pending.wals.entry(path) {
            entry.insert(DirtyWal {
                needs_entry_sync: std::sync::Arc::clone(&wal.needs_entry_sync),
            });
        }
    }

    pub(super) fn retain_journal(&self, journal: &TxnJournal) {
        let mut pending = self.checkpoint.lock().unwrap_or_else(|e| e.into_inner());
        pending.journals.insert(TxnJournal::path(&journal.dir));
    }

    pub(super) fn defer_create(&self, dir: &Path, slot: u32, name: &Term, live_bytes: u64) -> std::io::Result<()> {
        let mut pending = self.checkpoint.lock().unwrap_or_else(|e| e.into_inner());
        let changes = pending.layout_changes(dir)?;
        changes.added.push((slot, name.clone()));
        changes.live_bytes = live_bytes;
        pending
            .created
            .insert(dir.join(NAMED_SUBDIR).join(slot.to_string()));
        Ok(())
    }

    pub(super) fn defer_drop(&self, dir: &Path, slot: u32, live_bytes: u64) -> std::io::Result<()> {
        let path = dir.join(NAMED_SUBDIR).join(slot.to_string());
        check_dir_tree_removable(&path)?;
        let mut pending = self.checkpoint.lock().unwrap_or_else(|e| e.into_inner());
        let changes = pending.layout_changes(dir)?;
        changes.dropped.push(slot);
        changes.live_bytes = live_bytes;
        pending.removed.insert(path.clone());
        self.record_replacement(&path);
        Ok(())
    }

    #[cfg(feature = "log-shipping")]
    pub(super) fn checkpointed(&self) -> bool {
        self.checkpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .journals
            .is_empty()
    }

    pub(super) fn checkpoint_if_due(&self) -> std::io::Result<()> {
        let due = self
            .checkpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .journals
            .iter()
            .try_fold(false, |due, path| {
                Ok::<_, std::io::Error>(
                    due || std::fs::metadata(path)?.len() >= JOURNAL_CHECKPOINT_BYTES,
                )
            })?;
        if due {
            self.checkpoint()?;
        }
        Ok(())
    }

    pub(super) fn checkpoint(&self) -> std::io::Result<()> {
        let _permit = self.write_permit();
        if self.materializing() || self.grouping() {
            return Err(std::io::Error::other(
                "finish transaction materialization and commit the group before checkpoint",
            ));
        }
        if self.poisoned() {
            return Err(std::io::Error::other(
                "checkpoint refused: reopen the frozen tree",
            ));
        }
        let result = self
            .checkpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush(self);
        if result.is_err() {
            self.poison();
        } else {
            self.checkpoint_on_drop
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }
}

impl Pending {
    fn layout_changes(&mut self, dir: &Path) -> std::io::Result<&mut named_append::Changes> {
        // FreshFile cannot publish through a directory at its temporary path. Detect
        // that obstruction while materializing, preserving the caller's fail-closed
        // response even though the actual manifest publication is deferred.
        let temporary = dir.join(format!("{NAMED_MANIFEST}.tmp"));
        match std::fs::symlink_metadata(&temporary) {
            Ok(meta) if meta.is_dir() => {
                return Err(std::io::Error::other(format!(
                    "manifest publication refused: {} is a directory",
                    temporary.display()
                )))
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        Ok(self.manifests.entry(dir.to_path_buf()).or_default())
    }

    fn retired(&self, dir: &Path) -> bool {
        dir.ancestors().any(|path| self.removed.contains(path))
    }

    fn flush(&mut self, _tree: &TreeState) -> std::io::Result<()> {
        if self.journals.is_empty() {
            return Ok(());
        }
        // Publish the empty-base marker before the slot is declared. Its WAL
        // represents the slot's contents until a base rewrite.
        for dir in &self.created {
            if !self.retired(dir) {
                write_fresh(
                    &dir.join(STORE_MARKER),
                    format!("child-wal {}\n", random_id()).as_bytes(),
                )?;
            }
        }
        for (path, wal) in &self.wals {
            let file = open_log(path)?;
            sync_log_data(&file, path)?;
            sync_log_entry(&file, path, &wal.needs_entry_sync)?;
        }
        // Children first: no parent manifest may publish an incomplete child tree.
        let mut manifests: Vec<_> = self.manifests.iter().collect();
        manifests.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.components().count()));
        // prepare_journal checkpoints before switching writers within the tree.
        let journal = self.journals.first().expect("pending journal");
        debug_assert_eq!(self.journals.len(), 1);
        let mut redo = None;
        for (dir, manifest) in manifests {
            if !self.retired(dir) {
                fsync_dir(&dir.join(NAMED_SUBDIR))?;
                fsync_dir(dir)?;
                manifest.publish(dir, journal, &mut redo)?;
            }
        }
        // WAL synchronization is complete before removing slots.
        self.wals.clear();
        for dir in &self.removed {
            if dir.exists() {
                remove_dir_tree_checked(dir)?;
                fsync_dir(dir.parent().expect("slot parent"))?;
            }
        }
        // The ship log borrows durability from the journal until this barrier.
        #[cfg(feature = "log-shipping")]
        _tree.sync_ship_log()?;
        // All materialization is durable. Only now may the recovery records disappear.
        for path in &self.journals {
            let mut file = open_log(path)?;
            let bytes = std::fs::read(path)?;
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            if let Err(error) = sync_log_data(&file, path) {
                // Publish a complete copy through a fresh descriptor. Rewriting this
                // truncated file in place could expose only an old frame-prefix after
                // another crash, overwriting the already-checkpointed WAL state.
                // Never sync the failed descriptor again.
                #[cfg(windows)]
                write_fresh_journal(path, &bytes)?;
                #[cfg(not(windows))]
                write_fresh(path, &bytes)?;
                return Err(error);
            }
            fault_point("journal-truncated", path.parent().expect("journal parent"))?;
        }
        *self = Self::default();
        Ok(())
    }
}

impl Drop for TreeState {
    fn drop(&mut self) {
        if !self.poisoned()
            && !self.materializing()
            && !self.grouping()
            && !std::thread::panicking()
            && self
                .checkpoint_on_drop
                .load(std::sync::atomic::Ordering::Acquire)
        {
            // Explicit Graph::close reports errors; drop keeps the journal on failure.
            let _ = self.checkpoint();
        }
    }
}
