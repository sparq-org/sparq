//! Applying a batch is a single local change. The storage engine checks all
//! framing, checksums and ancestry before committing any entry.

use super::{engine_err, refuse_frozen, EmbeddedSparqClient, Graph, SparqError};
use crate::{
    drain::{self, Drain},
    ldp::{handler::LdpState, write_gate::WriteGate},
    store::{Lifecycle, Store},
};
use sparq_core::shipping::History;
use std::{io, path::Path, sync::Arc, time::Duration};

impl EmbeddedSparqClient {
    /// Open only an existing replica index. No snapshot, seeding or reclaim
    /// work is performed. The core recovers any committed journal prefix.
    pub fn open_replica(data: &Path) -> io::Result<Self> {
        let graph = Graph::open_replica(&data.join("index"))?;
        Self::over(graph).map_err(io::Error::other)
    }

    /// Current verified replica history, for starting or resuming a pull.
    pub async fn replica_history(&self) -> Result<History, SparqError> {
        if !self.lifecycle.is_replica() {
            return Err(SparqError::Backend("expected a replica".into()));
        }
        self.dispatch(|graph| {
            graph
                .shipping_history()
                .map_err(|e| engine_err("replica history", e.to_string()))
        })
        .await
    }
}

/// The change gate and query deadline of the Solid state actually serving
/// this replica. Keep this handle with the pull loop, separate from HTTP reads.
pub struct ReplicaAccess {
    lifecycle: Arc<Lifecycle>,
    writes: Arc<WriteGate>,
    drain: Option<Drain>,
    deadline: Duration,
    barrier: Duration,
}

impl ReplicaAccess {
    /// Check the configured authorization and query limits before starting.
    /// An ordinary server needs no replica handle.
    pub fn for_server<S: Store>(state: &LdpState<S>) -> io::Result<Option<Self>> {
        let lifecycle = state.store.lifecycle();
        if !lifecycle.is_replica() {
            return Ok(None);
        }
        #[cfg(feature = "odrl-authz")]
        if state.odrl_gate.is_some() {
            return Err(io::Error::other(
                "an ODRL gate cannot follow the writer's index",
            ));
        }
        #[cfg(feature = "sparql-endpoint")]
        let deadline = state
            .sparql_limits
            .timeout
            .filter(|v| !v.is_zero())
            .ok_or_else(|| {
                io::Error::other(
                    "replica queries require a positive SOLID_SERVER_REQUEST_TIMEOUT_SECS",
                )
            })?;
        #[cfg(feature = "sparql-endpoint")]
        let barrier = state.sparql_limits.barrier_budget.ok_or_else(|| {
            io::Error::other("replica queries require a limit on how long they hold back changes")
        })?;
        #[cfg(not(feature = "sparql-endpoint"))]
        let (deadline, barrier) = (Duration::ZERO, Duration::ZERO);
        Ok(Some(Self {
            lifecycle,
            writes: state.writes.clone(),
            drain: state.drain.clone(),
            deadline,
            barrier,
        }))
    }

    /// How long one query may hold back the feed, or zero in builds without
    /// the query route.
    pub fn barrier_budget(&self) -> Duration {
        self.barrier
    }

    /// The configured query deadline, or zero in builds without the query route.
    pub fn query_deadline(&self) -> Duration {
        self.deadline
    }

    /// Apply one complete response from the authenticated feed. The actor
    /// replies only after the durable commit and side-index refresh.
    pub async fn apply(
        &self,
        index: &EmbeddedSparqClient,
        entries: Vec<u8>,
    ) -> Result<History, SparqError> {
        self.change(index, move |graph| {
            graph
                .apply_shipped(&entries)
                .map_err(|e| engine_err("apply shipped", e.to_string()))?;
            // apply_shipped keeps the decoded operations private. WTX2
            // encodes an IRI slot as tag 0, a u32 length and the raw
            // name, even for DROP. Check the tag too so a version IRI
            // in ordinary text does not trigger a rebuild.
            let prefix = crate::store::history::VERSIONS.as_bytes();
            if entries
                .windows(5 + prefix.len())
                .any(|slot| slot[0] == 0 && &slot[5..] == prefix)
            {
                graph.version_members = super::version_names(graph);
            }
            Ok(())
        })
        .await
    }

    /// Continue from the index of a newer snapshot of the writer, in place. `image` is its
    /// directory, checked before with [`EmbeddedSparqClient::open_shipping_image`]. It is kept
    /// until the change has ended, also when the caller goes away.
    ///
    /// Refused, without a change, when this replica has commits that the snapshot lacks.
    pub async fn advance(
        &self,
        index: &EmbeddedSparqClient,
        image: impl AsRef<Path> + Send + 'static,
    ) -> Result<History, SparqError> {
        self.change(index, move |graph| {
            graph
                .advance_replica(&image.as_ref().join("index"))
                .map_err(|e| engine_err("newer snapshot", e.to_string()))?;
            graph.refresh_all();
            Ok(())
        })
        .await
    }

    async fn change(
        &self,
        index: &EmbeddedSparqClient,
        job: impl FnOnce(&mut super::ActorGraph) -> Result<(), SparqError> + Send + 'static,
    ) -> Result<History, SparqError> {
        if !Arc::ptr_eq(&self.lifecycle, &index.lifecycle) {
            return Err(SparqError::Backend(
                "replica gate belongs to another store".into(),
            ));
        }
        let guard = drain::background(self.drain.as_ref())
            .ok_or_else(|| SparqError::Backend("replica is draining".into()))?;
        let writes = self.writes.clone();
        let actor = index.actor.clone();
        // Cancellation of a pull cannot release admission or the drain
        // barrier while an already submitted actor job is still running.
        tokio::spawn(async move {
            let _admitted = guard;
            // A query may be waiting for this actor while it holds a barrier.
            // Never enqueue the change until we own the gate.
            let _change = writes.change().await;
            actor
                .call_barrier(move |graph| {
                    refuse_frozen(graph)?;
                    job(graph)?;
                    graph
                        .shipping_history()
                        .map_err(|e| engine_err("applied history", e.to_string()))
                })
                .await
        })
        .await
        .map_err(|e| engine_err("replica change task", e.to_string()))?
    }
}

#[cfg(test)]
#[path = "replica_index_tests.rs"]
mod tests;
