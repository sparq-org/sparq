//! Writer lifecycle and the three journal barriers (finish, clear and group).

use super::handover::require_index_name;
use super::log::ShipLog;
use super::{format, invalid, position, History, Position, Session, ShipConfig, ShipReader};
use crate::{
    check_store_internals, claim_store, fault_point, holds_store_files, refuse_foreign_descendants,
    validate_named_container, write_store_marker, Claim, Graph, Role, TreeState, TxnOp,
};
use std::io;
use std::path::Path;
use std::sync::MutexGuard;

/// Re-intern only this small slot at a completed checkpoint. Its live state
/// is bounded, but the dictionary would otherwise retain every prior position.
const POSITION_REWRITE_TERMS: usize = 4096;

/// Stores a segment of the log somewhere that survives this host. It returns only when the
/// segment is stored, or with an error after which the graph has to be opened again.
pub type CommitTo = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

struct Shared {
    epoch: u64,
    commit: CommitTo,
}

struct Pending {
    ops: Vec<TxnOp>,
    frame: Vec<u8>,
}

pub(super) struct Writer {
    log: ShipLog,
    history: History,
    published: Position,
    pending: Option<Pending>,
    /// Another directory may continue this history: nothing more is committed here.
    handed_over: bool,
    /// Where a group is committed before the local journal has it.
    shared: Option<Shared>,
}

impl Writer {
    pub(super) fn refuse_handed_over(&self) -> Result<(), &'static str> {
        if self.handed_over {
            return Err("this writer was handed over");
        }
        Ok(())
    }

    /// Whether `at` is the last commit, and is published.
    pub(super) fn is_at(&self, at: Position) -> bool {
        self.pending.is_none() && self.published == at && self.history.position() == at
    }

    pub(super) fn hand_over(&mut self) {
        self.handed_over = true;
    }

    /// The next segment of the log with these journal frames.
    fn segment(&self, epoch: u64, mut frames: &[u8]) -> io::Result<Vec<u8>> {
        let mut seq = self.published.next_seq()?;
        let mut segment = format::header(epoch, seq).to_vec();
        while !frames.is_empty() {
            segment.extend(format::encode(seq, format::take_frame(&mut frames)?)?);
            seq += 1;
        }
        Ok(segment)
    }

    fn append(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        let tip = self.history.position();
        let mut before = self.published;
        // A restart frame is a standalone commit. All frames in a user
        // group therefore have the same timeline, including after a restart.
        while !bytes.is_empty() {
            let frame = format::take_frame(&mut bytes)?;
            let after = Position {
                timeline: tip.timeline,
                seq: before.next_seq()?,
            };
            self.log.append(before, after, frame)?;
            before = after;
        }
        if before != tip {
            return Err(invalid(
                "journal group does not reach its assigned position",
            ));
        }
        Ok(())
    }
}

impl Session {
    // For writes, take the tree permit first. Checkpoint flush may take
    // this mutex to sync the ship log. Never enter journal, redo or
    // checkpoint code with it held. The permit serializes the whole update.
    pub(super) fn writer(&self) -> Option<MutexGuard<'_, Writer>> {
        self.writer
            .as_ref()
            .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Graph {
    /// Open a shipping writer at `<data>/index`, creating an empty store if
    /// absent. Reserve the sibling `<data>/ship` exclusively for this index.
    /// An ordinary root starts a new history. Reopening a writer repairs the
    /// log and commits a new timeline descended from the recovered position.
    /// Replica and image directories are refused.
    ///
    /// Use [`Graph::commit_txn_ops`] for writes. Direct, unjournaled mutations
    /// and operations naming [`super::POSITION_GRAPH`] are refused. A failed
    /// durable commit requires dropping and reopening the graph.
    pub fn open_writer(index: &Path, config: ShipConfig) -> io::Result<Graph> {
        config.validate()?;
        let owned = claim_store(index, Claim::Writer, |dir, _| require_index_name(dir))?;
        let dir = owned.dir;
        check_store_internals(&dir)?;
        let role = owned.role;
        if role == Role::Root && !holds_store_files(&dir) {
            refuse_foreign_descendants(&dir)?;
            Graph::new().save_unlocked(&dir, Role::Root)?;
        }
        // Redo may have just created slots absent from the on-disk manifest.
        // Only sweep undeclared directories after the deferred checkpoint.
        validate_named_container(&dir)?;
        let mut graph = Self::open_dir_unswept(&dir, Some(owned.lock), true, role)?;
        let restart = role == Role::Writer;
        let previous = restart.then(|| History::load(&graph)).transpose()?;
        let mut log = ShipLog::open(&dir, config, previous.as_ref())?;
        let history = if let Some(history) = previous {
            // Repair has synced any frames which depended on this journal.
            graph.clear_txn().map_err(io::Error::other)?;
            graph.reclaim_positions().map_err(io::Error::other)?;
            history
        } else {
            // Leave the ordinary marker in place through the entire opening
            // commit. A crash before the marker change must start over.
            fault_point("ship-reset", &dir)?;
            if graph
                .named_index
                .positions(&graph.named, &position::graph_name())
                .is_some_and(|slot| !slot.duplicates.is_empty())
            {
                return Err(invalid("multiple graphs with the reserved name"));
            }
            let (history, ops) = History::initial();
            graph
                .commit_records(&ops, &[])
                .map_err(|(_, e)| io::Error::other(e))?;
            fault_point("ship-initial-journal", &dir)?;
            for op in ops {
                graph.redo_txn_op(op).map_err(io::Error::other)?;
            }
            graph.clear_txn().map_err(io::Error::other)?;
            if History::load(&graph)? != history {
                return Err(invalid("ambiguous position graph after activation"));
            }
            fault_point("ship-initial-committed", &dir)?;
            write_store_marker(&dir, Role::Writer)?;
            history
        };
        graph.sweep_undeclared_named(&dir)?;
        log.publish(&history)?;
        let published = history.position();
        graph.attach_session(
            dir,
            Role::Writer,
            Some(Writer {
                log,
                history,
                published,
                pending: None,
                handed_over: false,
                shared: None,
            }),
        );
        if restart {
            graph.open_timeline(position::new_timeline())?;
        }
        Ok(graph)
    }

    fn open_timeline(&mut self, timeline: u128) -> io::Result<()> {
        self.stage_position(&[], Some(timeline))
            .map_err(|(_, e)| io::Error::other(e))?;
        self.finish_txn().map_err(io::Error::other)
    }

    /// Open the replica at `<data>/index` as the writer of `epoch` in a log that several hosts
    /// share. Each group of commits goes to `commit` first, as one segment of that log, and
    /// reaches the local journal only when `commit` has returned. So this directory never has
    /// anything that the shared log lacks, whenever the process stops.
    ///
    /// It stays a `root-replica`: only the shared log says who may write. Open it with
    /// [`Graph::open_replica`] to apply what the log has got since. `epoch` must be above that of
    /// every writer before, whose stream must have ended at the position of this replica. The
    /// first segment opens a timeline with this epoch, see [`Position::epoch`].
    ///
    /// When `commit` fails, the graph is frozen, and nothing of that group is on the disk.
    pub fn open_shared_writer(
        index: &Path,
        config: ShipConfig,
        epoch: u64,
        commit: CommitTo,
    ) -> io::Result<Graph> {
        config.validate()?;
        let owned = claim_store(index, Claim::Replica, |dir, _| require_index_name(dir))?;
        let dir = owned.dir;
        let mut graph = Self::open_dir(&dir, Some(owned.lock), true, Role::Replica)?;
        let history = History::load(&graph)?;
        if epoch == 0 || epoch == history.position().epoch() {
            return Err(invalid(format!("epoch {epoch} cannot begin here")));
        }
        graph.reclaim_positions().map_err(io::Error::other)?;
        let mut log = ShipLog::open(&dir, config, Some(&history))?;
        log.publish(&history)?;
        let published = history.position();
        graph.attach_session(
            dir,
            Role::Replica,
            Some(Writer {
                log,
                history,
                published,
                pending: None,
                handed_over: false,
                shared: Some(Shared { epoch, commit }),
            }),
        );
        graph.open_timeline(position::timeline_of(epoch))?;
        Ok(graph)
    }

    /// Explicitly stop shipping and open an ordinary writable root. The root
    /// marker is durable before any unpositioned write. A later writer starts
    /// a new, unrelated history. Never downgrades a replica or an image.
    pub fn open_without_shipping(index: &Path) -> io::Result<Graph> {
        let owned = claim_store(index, Claim::DisableShipping, |_, _| Ok(()))?;
        check_store_internals(&owned.dir)?;
        write_store_marker(&owned.dir, Role::Root)?;
        Self::open_dir(&owned.dir, Some(owned.lock), true, Role::Root)
    }

    /// A feed for an active writer. Clones can read during a commit and see
    /// only the last successfully published position and byte boundary.
    pub fn ship_reader(&self) -> Option<ShipReader> {
        let session = self.tree.shipping.get()?;
        if self.txn.as_ref()?.dir != session.index {
            return None;
        }
        Some(session.writer()?.log.reader())
    }

    pub(crate) fn commit_shipping(&mut self, ops: &[TxnOp]) -> Result<(), (bool, String)> {
        self.stage_position(ops, None)
    }

    fn stage_position(
        &mut self,
        ops: &[TxnOp],
        opening: Option<u128>,
    ) -> Result<(), (bool, String)> {
        let tree = self.tree.clone();
        let _permit = tree.write_permit();
        self.begin_durable_write().map_err(|e| (false, e))?;
        let session = tree.shipping.get().expect("shipping tree");
        let writer = session
            .writer()
            .ok_or_else(|| (false, "only a shipping writer accepts local commits".into()))?;
        writer
            .refuse_handed_over()
            .map_err(|e| (false, e.into()))?;
        if self.txn.as_ref().is_none_or(|j| j.dir != session.index) || tree.materializing() {
            return Err((
                false,
                "finish the previous transaction on the index root".into(),
            ));
        }
        if ops.iter().any(position::targets_position) {
            return Err((false, "the position graph is reserved".into()));
        }
        if opening.is_none() && ops.is_empty() {
            return Ok(());
        }
        let current = writer.history.position();
        if opening == Some(current.timeline) {
            return Err((false, "timeline already used".into()));
        }
        let (history, suffix) = writer
            .history
            .advance(opening.unwrap_or(current.timeline))
            .map_err(|e| (false, e.to_string()))?;
        drop(writer);
        let frame = self.commit_records(ops, &suffix)?;
        let mut writer = session.writer().expect("shipping writer");
        writer.pending = Some(Pending { ops: suffix, frame });
        writer.history = history;
        Ok(())
    }

    pub(crate) fn finish_position(&mut self) -> Result<(), String> {
        let tree = self.tree.clone();
        let Some(session) = tree.shipping.get() else {
            return Ok(());
        };
        let Some(pending) = session.writer().and_then(|mut w| w.pending.take()) else {
            return Ok(());
        };
        for op in pending.ops {
            if let Err(e) = self.redo_txn_op(op) {
                tree.poison();
                return Err(e);
            }
        }
        if !tree.grouping() {
            let result = session
                .writer()
                .expect("shipping writer")
                .append(&pending.frame);
            self.freeze_on_err(result.map_err(|e| e.to_string()), "ship append")?;
        }
        Ok(())
    }

    pub(super) fn reclaim_positions(&mut self) -> Result<(), String> {
        let i = self
            .named_graph_index(&position::graph_name())
            .ok_or("missing position graph")?;
        let slot = self.named_mut(i)?;
        if slot.dict().len() >= POSITION_REWRITE_TERMS {
            slot.vacuum()?;
        }
        Ok(())
    }

    pub(crate) fn publish_shipping(&mut self) -> Result<(), String> {
        let tree = self.tree.clone();
        let Some(session) = tree.shipping.get() else {
            return Ok(());
        };
        if self.txn.as_ref().is_none_or(|j| j.dir != session.index) {
            return Ok(());
        }
        if tree.checkpointed() {
            let result = self.reclaim_positions();
            self.freeze_on_err(result, "position checkpoint")?;
        }
        if let Some(mut writer) = session.writer() {
            let writer = &mut *writer;
            if writer.published != writer.history.position() {
                self.freeze_on_err(
                    writer
                        .log
                        .publish(&writer.history)
                        .map_err(|e| e.to_string()),
                    "ship publication",
                )?;
                writer.published = writer.history.position();
            }
        }
        Ok(())
    }
}

impl TreeState {
    /// The commit point of a shared log: everything after it only repeats what is stored there.
    pub(crate) fn commit_shared(&self, frames: &[u8]) -> io::Result<()> {
        let Some(session) = self.shipping.get().filter(|_| !frames.is_empty()) else {
            return Ok(());
        };
        let taken = session.writer().and_then(|mut writer| {
            let shared = writer.shared.take()?;
            Some((writer.segment(shared.epoch, frames), shared))
        });
        let Some((segment, mut shared)) = taken else {
            return Ok(());
        };
        // Without the lock: this may take long, and others read the published state meanwhile.
        (shared.commit)(&segment?)?;
        fault_point("shared-commit", &session.index)?;
        if let Some(mut writer) = session.writer() {
            writer.shared = Some(shared);
        }
        Ok(())
    }

    pub(crate) fn append_shipped_group(&self, bytes: &[u8]) -> io::Result<()> {
        if let Some(mut writer) = self.shipping.get().and_then(|s| s.writer()) {
            writer.append(bytes)?;
        }
        Ok(())
    }

    pub(crate) fn sync_ship_log(&self) -> io::Result<()> {
        if let Some(mut writer) = self.shipping.get().and_then(|s| s.writer()) {
            writer.log.sync()?;
        }
        Ok(())
    }
}
