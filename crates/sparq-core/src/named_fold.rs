//! Compaction of one named graph of a store: it rewrites the directory of that graph and no other.

use super::*;

impl Graph {
    /// Folds the write-ahead log of one named graph of a directory-backed store into that graph's
    /// base, as [`compact`](Self::compact) does for the whole store. No other graph is opened, and
    /// no other graph's files are read or changed, so the cost is that of the one graph however
    /// many the store holds. A long-running server can fold its graphs one by one and answer
    /// requests in between.
    ///
    /// `slot` is the number of the graph's directory, `named/<slot>` in the store. A slot keeps
    /// its graph until the graph is dropped, and is not given to another one. A whole
    /// [`compact`](Self::compact), a [`vacuum`](Self::vacuum) or a restore numbers the slots
    /// anew: a number read before it may then name another graph, whose fold is harmless.
    ///
    /// Returns whether the graph was folded: `Ok(false)` when no named graph has this slot (any
    /// more), or when its log is empty.
    ///
    /// The new base is swapped in like that of a whole compaction: after a crash at any point the
    /// next open finds the graph with every committed update. Updates that wait in the
    /// transaction journal are made durable in their graphs first.
    ///
    /// # Errors
    ///
    /// Refused without any change when the store refuses writes (its journal keeps a failed
    /// commit, it is read-only or frozen, or this handle is stale), while a group is open, and
    /// when the graph cannot be opened. When the swap fails and is rolled back, or its new base
    /// cannot be written, the store stays as it was and writable, and the fold can be tried
    /// again. When it cannot be rolled back the store is frozen ([`is_frozen`](Self::is_frozen)):
    /// drop it and open the directory again.
    pub fn compact_named_slot(&mut self, slot: u32) -> Result<bool, String> {
        let tree = std::sync::Arc::clone(&self.tree);
        let _permit = tree.write_permit();
        self.wal.refuse_if_poisoned("a compaction")?;
        self.begin_durable_write()?;
        let Some(named_dir) = self.persist_dir().map(|dir| dir.join(NAMED_SUBDIR)) else {
            return Ok(false);
        };
        let Some(i) = self.named_slot_position(&named_dir, slot) else {
            return Ok(false);
        };
        let graph = self.named[i].1.try_graph_mut().map_err(|e| e.to_string())?;
        let dir = named_dir.join(slot.to_string());
        if !graph.tree_has_overlay() && log_is_empty(&dir).map_err(|e| e.to_string())? {
            return Ok(false);
        }
        // A graph created since the last checkpoint has no marker yet, and its directory would
        // be taken for a root store's.
        tree.checkpoint().map_err(|e| e.to_string())?;
        self.compact_named_at(i)?;
        // The lock files of the two staging paths, released by now. The next whole compaction
        // would clear them, but would first have to look at each. No other process may use a
        // path in a store that this one holds.
        for lock in ["compact-new.lock", "compact-old.lock"] {
            std::fs::remove_file(staging_path(&dir, lock)).ok();
        }
        Ok(true)
    }

    /// The position in `named` of the graph in slot `slot` of `named_dir`, this store's container.
    /// The list is always in slot order: slots are handed out upwards, the manifest lists them in
    /// that order, and a removal keeps it.
    fn named_slot_position(&self, named_dir: &std::path::Path, slot: u32) -> Option<usize> {
        let slot_at = |g: &NamedGraph| g.slot_in(named_dir);
        let i = self
            .named
            .partition_point(|(_, g)| slot_at(g).is_some_and(|at| at < slot));
        let (_, found) = self.named.get(i)?;
        (slot_at(found) == Some(slot)).then_some(i)
    }

    /// Compacts the named graph at position `i`. One whose swap froze it has lost its log: this
    /// graph must not go on writing (a drop would save the frozen graph's view and lose its
    /// data), so it is frozen too.
    pub(super) fn compact_named_at(&mut self, i: usize) -> Result<(), String> {
        let (name, graph) = &mut self.named[i];
        let compacted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| graph.compact()));
        let failure = match &compacted {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => format!("the swap of a named graph ({name}) failed: {e}"),
            Err(_) => format!("the swap of a named graph ({name}) panicked"),
        };
        if graph.is_frozen() {
            self.detach(&format!(
                "{failure}; drop this graph and re-open the directory"
            ));
        }
        compacted.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}

/// Whether the store directory `dir` has no log, or an empty one.
fn log_is_empty(dir: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::metadata(Wal::path(dir)) {
        Ok(log) => Ok(log.len() == 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}
