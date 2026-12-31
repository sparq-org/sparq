//! Compaction of a store that takes updates meanwhile. The new base is written from a fork, on
//! another thread, and what changed since then goes into its log before it is swapped in.

use super::*;

/// A compaction that [`Graph::begin_compaction`] started. [`write`](Self::write) does the work,
/// on any thread.
///
/// Until the compaction ends, the store cannot be compacted, vacuumed or restored otherwise.
/// What a dropped one leaves beside the store is removed by the next compaction or open.
#[must_use = "the new base is still to be written"]
pub struct Compaction {
    staging: Staging,
    image: Graph,
    /// What to write in place of `image`, which [`Graph::finish_compaction`] compares with.
    renumbered: Option<Graph>,
}

/// What a store in a directory takes up, to decide when to compact it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreSize {
    /// The logs of all graphs, which a compaction empties, in bytes.
    pub logs: u64,
    /// Everything else in the directory, in bytes.
    pub base: u64,
    /// What the process may still write to the volume, or `None` where the platform can't say.
    pub free: Option<u64>,
}

impl StoreSize {
    /// Reads the sizes of the files in `dir`, also while the store there is in use.
    ///
    /// # Errors
    /// The directory cannot be read.
    pub fn of(dir: &std::path::Path) -> std::io::Result<Self> {
        let mut size = Self { free: fs4::available_space(dir).ok(), ..Self::default() };
        size.add(dir)?;
        Ok(size)
    }

    fn add(&mut self, dir: &std::path::Path) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let Some(meta) = unless_gone(entry.metadata())? else { continue };
            if meta.is_dir() {
                unless_gone(self.add(&entry.path()))?;
            } else if entry.file_name() == "wal.log" {
                self.logs += meta.len();
            } else {
                self.base += meta.len();
            }
        }
        Ok(())
    }

    /// What a compaction may take on the volume while it writes the new base beside the old one:
    /// room for all of the store again, and for as much of a log as it has now.
    pub fn needed(&self) -> u64 {
        self.base.saturating_add(self.logs.saturating_mul(2))
    }
}

/// `None` for a file that is gone: graphs are dropped while the directory is read.
pub(crate) fn unless_gone<T>(found: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match found {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        found => found.map(Some),
    }
}

/// The new base of a store, for [`Graph::finish_compaction`].
#[must_use = "the new base is still to be put in place"]
pub struct WrittenCompaction {
    base: StagedBase,
    image: Graph,
}

impl Compaction {
    /// Leaves the terms that no triple uses any more out of the new base, if they are most of
    /// the terms. The new dictionary and indexes are then built in memory first.
    ///
    /// This keeps a store small whose values change all the time. It is no promise that a
    /// deleted value is gone: that is [`Graph::vacuum`].
    ///
    /// # Errors
    /// A named graph cannot be read. The store is as it was.
    pub fn without_unused_terms(mut self) -> std::io::Result<Self> {
        if self.image.unused_terms() > self.image.stored_terms() / 2 {
            let mut renumbered = self.image.try_fork()?;
            renumbered.vacuum_in_memory()?;
            self.renumbered = Some(renumbered);
        }
        Ok(self)
    }

    /// Writes the new base beside the store. This takes as long as [`Graph::compact`], and the
    /// store can be read and changed meanwhile.
    ///
    /// # Errors
    /// The base cannot be written. The store is as it was.
    pub fn write(self) -> std::io::Result<WrittenCompaction> {
        let Self {
            staging,
            image,
            renumbered,
        } = self;
        let written = renumbered.as_ref().unwrap_or(&image);
        let base = staging
            .write(|dir, role| written.save_image(dir, role, ImageLayout::Compact))
            .map_err(std::io::Error::from)?;
        Ok(WrittenCompaction { base, image })
    }
}

impl WrittenCompaction {
    /// The size of the new base.
    ///
    /// # Errors
    /// Its directory cannot be read.
    pub fn size(&self) -> std::io::Result<StoreSize> {
        StoreSize::of(&self.base.new_dir)
    }
}

impl Graph {
    /// Starts to compact a store that goes on to take updates, where [`compact`](Self::compact)
    /// blocks it until the new base is written. [`Compaction::write`] writes that on another
    /// thread, and [`finish_compaction`](Self::finish_compaction) puts it in place:
    ///
    /// ```no_run
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let mut store = sparq_core::Graph::open(std::path::Path::new("store"))?;
    /// if let Some(compaction) = store.begin_compaction()? {
    ///     let writer = std::thread::spawn(move || compaction.write());
    ///     store.insert_triple(
    ///         oxrdf::NamedNode::new("http://example.org/s")?,
    ///         oxrdf::NamedNode::new("http://example.org/p")?,
    ///         oxrdf::NamedNode::new("http://example.org/o")?,
    ///     )?;
    ///     store.finish_compaction(writer.join().expect("no panic")?)?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The new base is written from a [`fork`](Self::fork), so this opens every named graph.
    /// `None` when no change is pending: the logs are then emptied at once.
    ///
    /// # Errors
    /// The graph is not a store of its own in a directory, it refuses writes, a named graph
    /// cannot be opened, or another compaction has not ended. Nothing changed.
    pub fn begin_compaction(&mut self) -> std::io::Result<Option<Compaction>> {
        let tree = std::sync::Arc::clone(&self.tree);
        let _permit = tree.write_permit();
        let dir = self.dir_to_compact()?;
        self.checkpoint_before_base_rewrite()?;
        self.open_all_named_mut()?;
        if !self.tree_has_overlay() {
            self.compact_tree_in_one_swap(None).map_err(std::io::Error::other)?;
            return Ok(None);
        }
        let image = self.try_fork()?;
        let staging = prepare_staging(&dir, self.lock.as_deref())?;
        Ok(Some(Compaction {
            staging,
            image,
            renumbered: None,
        }))
    }

    /// Puts the new base in place that [`Compaction::write`] wrote. What changed in the store
    /// since [`begin_compaction`](Self::begin_compaction) is put into its log first, which takes
    /// time in proportion to those changes.
    ///
    /// The swap is that of [`compact`](Self::compact): after a crash at any point the next open
    /// finds the store with every committed update, in the old base or the new one.
    ///
    /// # Errors
    /// `written` is not of this store, the store refuses writes, or the changes cannot be
    /// written: the store is as it was, and the new base is discarded. If the swap itself fails,
    /// see [`restore_in_place`](Self::restore_in_place).
    pub fn finish_compaction(&mut self, written: WrittenCompaction) -> std::io::Result<()> {
        let tree = std::sync::Arc::clone(&self.tree);
        let _permit = tree.write_permit();
        let WrittenCompaction { base, image } = written;
        let caught_up = self.dir_to_compact().and_then(|dir| {
            if dir != base.dir {
                return Err(refused(format!("the new base is of {}", base.dir.display())));
            }
            // The old base is removed after the swap, with the graphs created meanwhile.
            refuse_foreign_descendants(&dir)?;
            self.tree.checkpoint()?;
            self.catch_up(&image, &base)
        });
        // The files that the fork has open would keep Windows from renaming the directory.
        drop(image);
        if let Err(error) = caught_up {
            base.discard();
            return Err(error);
        }
        self.publish_or_freeze(base)
    }

    /// The directory of a store that can be compacted.
    fn dir_to_compact(&self) -> std::io::Result<std::path::PathBuf> {
        self.refuse_while_txn_poisoned().map_err(std::io::Error::other)?;
        self.wal.refuse_if_poisoned("a compaction").map_err(std::io::Error::other)?;
        self.begin_durable_write().map_err(std::io::Error::other)?;
        let dir = self.persist_dir().ok_or_else(|| refused("the graph is not directory-backed"))?;
        match read_store_marker(&dir)? {
            // A shipping log refers to the base below it.
            None | Some(Role::Root) => Ok(dir),
            Some(role) => Err(refused(format!("{} is a {} store", dir.display(), role.name()))),
        }
    }

    /// Writes what changed since `image` into the logs of the new base.
    fn catch_up(&self, image: &Graph, base: &StagedBase) -> std::io::Result<()> {
        let mut ops = Vec::new();
        for (name, _) in &image.named {
            if self.named_graph_index(name).is_none() {
                ops.push(TxnOp::Drop(name.clone()));
            }
        }
        for (name, _) in &self.named {
            if image.named_graph_index(name).is_none() {
                ops.push(TxnOp::Create(name.clone()));
            }
        }
        let changes = self.changes_since(image)?;
        for GraphChanges { name, inserts, deletes } in &changes {
            if name.as_ref().is_some_and(|name| self.named_graph_index(name).is_none()) {
                continue; // dropped above
            }
            let slot = || name.clone();
            ops.extend(deletes.iter().map(|t| TxnOp::Delete { slot: slot(), triple: t.clone() }));
            ops.extend(inserts.iter().map(|t| TxnOp::Insert { slot: slot(), triple: t.clone() }));
        }
        if ops.is_empty() {
            return Ok(());
        }
        // Whoever holds the store's lock and those of its staging paths has this directory alone.
        let mut new = Graph::open_dir_recovered(&base.new_dir, self.lock.clone(), true, base.role)?;
        let applied = new.commit_txn_ops(&ops).and_then(|()| {
            new.redo_txn_ops(ops)?;
            new.finish_txn()?;
            new.close()
        });
        applied.map_err(std::io::Error::other)
    }
}

impl StagedBase {
    /// Gives back the space of a base that is not put in place. The next compaction or open
    /// would remove it too.
    fn discard(self) {
        let _ = remove_staging(&self.new_dir, "compact-new", Some(&self.id), &self.dir);
    }
}

fn refused(why: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, why.into())
}
