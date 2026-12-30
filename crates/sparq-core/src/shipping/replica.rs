//! Offline images, marker-first bootstrap and prevalidated replica batches.

use super::{format, invalid, History, Inclusion, Position};
use crate::{
    claim_store, dir_lock, fault_point, fsync_dir, needs_writable_open, publish_rename,
    refuse_legacy_staging, retained_journal_under, something_at, staging_path, write_store_marker,
    Claim, Graph, Role, ScratchDir,
};
use std::io;
use std::path::Path;

/// Publish an already marked directory, even before creating the inside lock.
/// Until the rename there is no replica directory for another build to open.
pub(crate) fn claim_fresh(dir: &Path, lock: &dir_lock::DirLock, claim: Claim) -> io::Result<()> {
    // Check again under the outside lock. An absent target may be mid-swap.
    if !lock.holds_outside()
        || something_at(dir)?
        || something_at(&staging_path(dir, "compact-new"))?
        || something_at(&staging_path(dir, "compact-old"))?
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "replica or image requires a fresh directory under its outside lock",
        ));
    }
    refuse_legacy_staging(dir)?;
    let role = match claim {
        Claim::Bootstrap => Role::Replica,
        Claim::NewImage => Role::Image,
        _ => unreachable!("fresh protected directory"),
    };
    let parent = dir.parent().ok_or_else(|| invalid("missing parent"))?;
    // The scratch directory becomes the index. Set its mode before publishing
    // the role so even an operator-owned, shared parent is safe for bootstrap.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    if role == Role::Replica {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let scratch = ScratchDir::create_with(parent, role.name(), &builder)?;
    write_store_marker(scratch.path(), role)?;
    publish_rename(scratch.path(), dir)?;
    fsync_dir(parent)?;
    if role == Role::Replica {
        fault_point("replica-marked", dir)?;
    }
    Ok(())
}

impl Graph {
    /// Save an immutable `root-image` of this writer to a new index directory.
    /// The writer must be between transactions and groups. Use an ordinary
    /// [`Graph::save`] for an independent, unpositioned copy instead.
    pub fn save_shipping_image(&self, dir: &Path) -> io::Result<()> {
        if self.ship_reader().is_none() {
            return Err(invalid("expected a shipping writer"));
        }
        self.tree.checkpoint()?;
        let owned = claim_store(dir, Claim::NewImage, |_, _| Ok(()))?;
        self.save_unlocked(&owned.dir, Role::Image)
    }

    /// Mark a complete, checkpointed copy of a writer (or of a replica) as an immutable
    /// image before publishing an online snapshot. The copy must have independent
    /// log files. This verifies all slots and the position under its own lock.
    pub fn mark_shipping_image(dir: &Path) -> io::Result<()> {
        let owned = claim_store(dir, Claim::MarkImage, |_, _| Ok(()))?;
        if needs_writable_open(&owned.dir)?.is_some()
            || retained_journal_under(&owned.dir)?.is_some()
        {
            return Err(invalid("shipping image must be fully checkpointed"));
        }
        let mut graph = Self::open_dir(&owned.dir, Some(owned.lock), false, owned.role)?;
        graph.replay_logs_in_memory(&owned.dir)?;
        graph.open_all_named()?;
        History::load(&graph)?;
        write_store_marker(&owned.dir, Role::Image)?;
        Ok(())
    }

    /// Verify an immutable writer image and seed an independent
    /// `root-replica` at a previously absent index path. An interrupted copy
    /// is never writable as an ordinary root. Retry into a fresh directory.
    pub fn bootstrap_replica(image: &Path, index: &Path) -> io::Result<Graph> {
        let (fork, history) = Self::open_image(image)?;
        let owned = claim_store(index, Claim::Bootstrap, |_, _| Ok(()))?;
        fork.save_unlocked(&owned.dir, Role::Replica)?;
        let graph = Self::attach_replica(owned)?;
        if graph.shipping_history()? != history {
            return Err(invalid("replica position differs from the image"));
        }
        Ok(graph)
    }

    /// A fork of a complete `root-image`, and its history.
    fn open_image(image: &Path) -> io::Result<(Graph, History)> {
        let source = Self::open_read_only(image)?;
        if !source
            .tree
            .shipping
            .get()
            .is_some_and(|s| s.role == Role::Image)
        {
            return Err(invalid("bootstrap requires a root-image"));
        }
        let history = source.shipping_history()?;
        Ok((source.try_fork()?, history))
    }

    /// Replace the whole content of this open replica with a newer image of its writer, for
    /// a replica that is too far behind to follow the log. The directory, its lock and its
    /// role stay. The crash-safe swap of a compaction puts the new content in place, so an
    /// interrupted call leaves either the old state or the new one.
    ///
    /// Refuse an image whose history does not include this replica's position: the replica
    /// then has commits that the writer lacks, and only an operator may discard those.
    /// After an error the replica is unchanged, or frozen if the swap could not be undone.
    pub fn advance_replica(&mut self, image: &Path) -> io::Result<Position> {
        if !self.is_open_replica() {
            return Err(invalid("advance_replica requires a writable replica"));
        }
        self.refuse_while_txn_poisoned().map_err(io::Error::other)?;
        let (fork, history) = Self::open_image(image)?;
        let here = self.shipping_history()?.position();
        if history.classify(here) != Inclusion::Included {
            return Err(invalid(format!(
                "the image at {} does not include this replica's position {here}",
                history.position()
            )));
        }
        self.publish_staged_base_or_freeze(|_, dir, role| fork.save_unlocked(dir, role))?;
        if self.shipping_history()? != history {
            self.tree.poison();
            return Err(invalid("replica position differs from the image"));
        }
        Ok(history.position())
    }

    pub(super) fn is_open_replica(&self) -> bool {
        self.tree.shipping.get().is_some_and(|s| {
            s.role == Role::Replica
                && s.writer.is_none()
                && self.txn.as_ref().is_some_and(|j| j.dir == s.index)
        })
    }

    /// Reopen a replica, recovering the durable prefix of any interrupted batch.
    /// Local mutations are refused. Resume from [`Graph::shipping_history`].
    pub fn open_replica(index: &Path) -> io::Result<Graph> {
        Self::attach_replica(claim_store(index, Claim::Replica, |_, _| Ok(()))?)
    }

    fn attach_replica(owned: crate::Owned) -> io::Result<Graph> {
        let mut graph = Self::open_dir(&owned.dir, Some(owned.lock), true, Role::Replica)?;
        History::load(&graph)?;
        graph.reclaim_positions().map_err(io::Error::other)?;
        graph.attach_session(owned.dir, Role::Replica, None);
        Ok(graph)
    }

    /// Validate and commit a nonempty batch of consecutive SPQSHIP1 entries
    /// (no segment headers). Check every checksum, position and branch change
    /// before starting a group. Invalid input leaves the replica unchanged.
    /// On durable failure, reopen and read the recovered position before retrying.
    /// A crash can leave a complete prefix of the frames applied.
    pub fn apply_shipped(&mut self, mut entries: &[u8]) -> io::Result<Position> {
        if !self.is_open_replica() {
            return Err(invalid("apply_shipped requires a writable replica"));
        }
        if entries.is_empty() {
            return Err(invalid("empty ship batch"));
        }
        let mut history = self.shipping_history()?;
        let mut frames = Vec::new();
        while !entries.is_empty() {
            let (_, frame) = format::take_entry(&mut entries)?;
            history.accept(&frame)?;
            frames.push(frame.ops);
        }
        self.begin_group().map_err(io::Error::other)?;
        let apply = (|| {
            for ops in frames {
                self.commit_records(&ops, &[]).map_err(|(_, e)| e)?;
                for op in ops {
                    self.redo_txn_op(op)?;
                }
                self.finish_txn()?;
            }
            self.commit_group()
        })();
        if let Err(e) = apply {
            self.poison_txn();
            return Err(io::Error::other(e));
        }
        Ok(history.position())
    }
}
