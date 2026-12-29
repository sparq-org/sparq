//! A planned change of the writer, both directions on stopped commits.
//! The marker is the only step that decides: before it the directory opens as
//! what it was, after it as what it becomes.

use super::{invalid, Position, Session};
use crate::{fault_point, read_store_marker, write_store_marker, Graph, Role};
use std::io;
use std::path::Path;

/// A writer keeps its log in `ship` beside a directory of exactly this name.
pub(super) fn require_index_name(dir: &Path) -> io::Result<()> {
    if dir.file_name().is_some_and(|name| name == "index") {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected <data>/index beside <data>/ship",
    ))
}

impl Graph {
    /// Give up the writer role at `at`, so that a replica which has applied `at` can
    /// continue this history with [`Graph::promote_replica`]. The directory becomes a
    /// `root-replica` at that position. It can follow the new writer, or be promoted.
    ///
    /// Return `false`, and change nothing, when `at` is not the published position.
    /// Afterwards this handle still reads and its feed still answers, but it
    /// accepts no commit. Must be between transactions and groups.
    ///
    /// After an error the directory is either a writer still, and this handle goes on, or
    /// this handle is frozen and the marker says which of the two the directory is.
    pub fn hand_over_writer(&mut self, at: Position) -> io::Result<bool> {
        let tree = self.tree.clone();
        let _permit = tree.write_permit();
        self.begin_durable_write().map_err(io::Error::other)?;
        let session = tree
            .shipping
            .get()
            .filter(|s| self.txn.as_ref().is_some_and(|j| j.dir == s.index))
            .ok_or_else(|| invalid("expected a shipping writer"))?;
        if tree.materializing() || tree.grouping() {
            return Err(invalid("finish the transaction or group before a handover"));
        }
        if !session.at(at)? {
            return Ok(false);
        }
        // Leave nothing to recover for whoever opens the directory next.
        self.clear_txn().map_err(io::Error::other)?;
        fault_point("handover-checkpointed", &session.index)?;
        if let Err(e) = write_store_marker(&session.index, Role::Replica) {
            // The rename may have happened before the error. Go on as the writer
            // only if the marker proves that it has not.
            if !matches!(read_store_marker(&session.index), Ok(Some(Role::Writer))) {
                tree.poison();
            }
            return Err(e);
        }
        session.hand_over();
        Ok(true)
    }

    /// Make this replica the writer that continues the shared history after `at`. The next
    /// [`Graph::open_writer`] opens a new timeline there. Refuse any other position: a
    /// replica that is behind would lose commits that the last writer has confirmed.
    ///
    /// The caller has to make sure that no other directory continues from `at`.
    /// After an error the directory is a replica still, or a writer if the marker says so.
    pub fn promote_replica(mut self, at: Position) -> io::Result<()> {
        let tree = self.tree.clone();
        let _permit = tree.write_permit();
        self.begin_durable_write().map_err(io::Error::other)?;
        let session = tree
            .shipping
            .get()
            .filter(|s| {
                s.role == Role::Replica && self.txn.as_ref().is_some_and(|j| j.dir == s.index)
            })
            .ok_or_else(|| invalid("expected a writable replica"))?;
        require_index_name(&session.index)?;
        let position = self.shipping_history()?.position();
        if position != at {
            return Err(invalid(format!(
                "this replica is at {position} and cannot continue from {at}"
            )));
        }
        self.clear_txn().map_err(io::Error::other)?;
        fault_point("promote-checkpointed", &session.index)?;
        write_store_marker(&session.index, Role::Writer)?;
        Ok(())
    }
}

impl Session {
    fn at(&self, at: Position) -> io::Result<bool> {
        let writer = self
            .writer()
            .ok_or_else(|| invalid("expected a shipping writer"))?;
        writer.refuse_handed_over().map_err(invalid)?;
        Ok(writer.is_at(at))
    }

    fn hand_over(&self) {
        self.writer().expect("shipping writer").hand_over();
    }
}
