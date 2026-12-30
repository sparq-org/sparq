//! Log-shipped directory-backed graphs (opt in with `log-shipping`).
//!
//! [`Graph::open_writer`] retains the original WTX2 frames in `ship/` beside
//! `index/`. Local updates use the ordinary commit, materialize, finish protocol.
//! The writer adds the position operations automatically. Release results only
//! after [`Graph::finish_txn`] or the enclosing [`Graph::commit_group`] succeeds.
//! Use [`Graph::ship_reader`] on another thread to read the published prefix.
//!
//! Seed a replica with [`Graph::save_shipping_image`] and [`Graph::bootstrap_replica`],
//! then pass successive [`ShipReader::read_after`] results to [`Graph::apply_shipped`].
//! The feed includes the entire dataset. Checksums detect damage only. Authenticate
//! the source and protect the transport. To move the writer to a replica, stop the commits,
//! let the replica apply the last one, then call [`Graph::hand_over_writer`] on the writer and
//! [`Graph::promote_replica`] on the replica, both with that position.
//!
//! ```
//! use oxrdf::{NamedNode, Term};
//! use sparq_core::{Graph, TxnOp, shipping::ShipConfig};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let data = std::env::temp_dir().join(format!("sparq-feed-{}", std::process::id()));
//! # std::fs::create_dir(&data)?;
//! let mut writer = Graph::open_writer(&data.join("index"), ShipConfig::default())?;
//! let feed = writer.ship_reader().unwrap();
//! let image = data.join("image");
//! writer.save_shipping_image(&image)?;
//! let mut replica = Graph::bootstrap_replica(&image, &data.join("copy"))?;
//!
//! let name: Term = NamedNode::new("urn:example:articles")?.into();
//! writer.commit_txn_ops(&[TxnOp::Create(name.clone())])?;
//! writer.ensure_named(&name)?;
//! writer.finish_txn()?;
//!
//! let cursor = replica.shipping_history()?.position();
//! let entries = feed.read_after(cursor, 64 * 1024)?;
//! let applied = replica.apply_shipped(&entries)?;
//! assert_eq!(applied, feed.head()?.history.position());
//! assert!(replica.named_graph(&name).is_some());
//! # replica.close()?;
//! # writer.close()?;
//! # std::fs::remove_dir_all(data)?;
//! # Ok(())
//! # }
//! ```

mod format;
mod handover;
mod log;
mod position;
mod reader;
mod replica;
mod writer;

pub use log::ShipConfig;
pub use position::{History, Inclusion, Position, POSITION_GRAPH};
pub use reader::{ReadError, ShipHead, ShipReader};
pub use writer::CommitTo;
pub(super) use replica::claim_fresh;

use crate::{read_store_marker, Graph, Role, TreeState};
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use writer::Writer;

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// One per durable tree, including unopened named slots. Forks start with
/// independent, unpositioned trees. Compaction reattaches this same session.
pub(super) struct Session {
    index: PathBuf,
    role: Role,
    writer: Option<Mutex<Writer>>,
}

impl Graph {
    fn attach_session(&self, index: PathBuf, role: Role, writer: Option<Writer>) {
        let session = Session {
            index,
            role,
            writer: writer.map(Mutex::new),
        };
        assert!(self.tree.shipping.set(Box::new(session)).is_ok());
    }

    pub(super) fn attach_read_only_role(&self, dir: PathBuf, role: Role) {
        if matches!(role, Role::Image | Role::Replica | Role::Writer) {
            self.attach_session(dir, role, None);
        }
    }

    /// Read the last published writer state, or the position and history in a
    /// replica or read-only image. Ordinary roots and forks have no trusted position.
    /// A poisoned graph must be reopened before it reports an applied position.
    pub fn shipping_history(&self) -> io::Result<History> {
        let session = self
            .tree
            .shipping
            .get()
            .ok_or_else(|| invalid("unpositioned graph"))?;
        if self.tree.poisoned() {
            return Err(io::Error::other("reopen the frozen tree"));
        }
        if let Some(reader) = self.ship_reader() {
            return reader.head().map(|h| h.history).map_err(io::Error::other);
        }
        if self.wal.is_durable() && self.persist_dir().as_ref() != Some(&session.index) {
            return Err(invalid("position belongs to the index root"));
        }
        History::load(self)
    }

    /// Called at the operation that would otherwise write directly to a WAL
    /// or layout. Journal creation and physical maintenance use different gates.
    pub(super) fn require_frame(&self, name: Option<&crate::Term>) -> Result<(), String> {
        if self.tree.shipping.get().is_some() {
            if !self.tree.materializing() {
                return Err("log shipping requires a journal frame".into());
            }
            if name.is_some_and(position::reserved) {
                return Err("the position graph is reserved".into());
            }
        }
        Ok(())
    }

    pub(super) fn refuse_unframed_replacement(&self) -> Result<(), String> {
        if self.tree.shipping.get().is_some() {
            return Err("cannot replace graph contents or drop all graphs while shipping".into());
        }
        Ok(())
    }

    pub(super) fn refuse_replica_restore(&self) -> io::Result<()> {
        if self
            .tree
            .shipping
            .get()
            .is_some_and(|s| s.role == Role::Replica)
        {
            return Err(invalid("a replica only accepts shipped frames"));
        }
        Ok(())
    }

    /// The canonical directory can already be new even when a late swap step
    /// reported an error. Follow the surviving marker, including on rollback.
    pub(super) fn finish_restore(&mut self, result: io::Result<()>) -> io::Result<()> {
        if let Some(session) = self.tree.shipping.get() {
            if session.writer.is_some() && !self.tree.poisoned() {
                match read_store_marker(&session.index) {
                    Ok(Some(Role::Root)) => {
                        self.tree = TreeState::detached();
                        self.share_tree();
                    }
                    Ok(Some(Role::Writer)) if result.is_err() => {}
                    _ => {
                        self.tree.poison();
                        return Err(invalid("cannot establish store role after restore"));
                    }
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests;
