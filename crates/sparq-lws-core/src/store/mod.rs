// AUTHORED-BY Claude Opus 4.8
//! The composite [`Store`] — the LDP handler's single view of storage.
//!
//! A [`Store`] reads/writes RDF + metadata via [`SparqClient`] (authoritative) and bytes via
//! [`BlobStore`] (backup), mirroring prod-solid-server's S3+index composite. The default impl,
//! [`CompositeStore`], wires the two seams together; both seams have in-memory test doubles so the
//! whole stack is testable without a running SPARQ or S3.

#[cfg(test)]
mod append_tests;
pub mod blob;
#[cfg(any(test, feature = "test-support"))]
pub mod blob_contract;
#[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
pub mod blob_crypt;
#[cfg(all(feature = "blob-fs", not(target_arch = "wasm32")))]
pub mod blob_fs;
#[cfg(all(feature = "blob-object", not(target_arch = "wasm32")))]
pub mod blob_object;
// The blob-body LRU cache (read-4 — backend-read-path.md §3.4): `(blob_key, etag)`-keyed,
// byte-budgeted, sat in front of BlobStore::get inside CompositeStore so a hot unchanged
// resource's repeat read pays zero blob round-trips. Immutable-by-construction (unique-per-write
// blob keys), so a hit can never be stale — see the module docs.
pub mod body_cache;
pub mod history;
// Deterministic backend round-trip counters at the SparqClient/BlobStore seams (read-1 of the
// read-path perf plan — `research/lws-design-records.md` §7). Decorators used by the pinned counter
// tests + the bench harness; zero-cost when not wired in.
pub mod counting;
// The in-process embedded SPARQ backend (`embedded-sparq` feature, ON BY DEFAULT — sq-gg0qq.3): the
// FIRST-CLASS `SparqClient` impl now that this crate lives in the sparq workspace. Build with
// `--no-default-features` for the engine-free profile (the in-memory double only). See [`embedded`]
// + `research/lws-design-records.md` §3.
#[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
pub mod embedded;
// The live SPARQL-over-HTTP client (opt-in `http-sparq` feature — sq-gg0qq.3): the REMOTE
// shared-service backend, `PSS_SPARQ_BACKEND=http`. Off by default — in-workspace builds bind the
// engine in-process (`embedded` above) instead of paying an HTTP round-trip per index operation.
#[cfg(all(feature = "http-sparq", not(target_arch = "wasm32")))]
pub mod http;
mod limits;
mod reclaim;
pub mod reconcile;
mod replica;
pub mod sparq;
pub mod sparql;
// SystemTime ↔ `xsd:dateTime` round-trip for the `pss:modified` index timestamp (jx3c). Kept in the
// storage layer (where the timestamp is written + read), dependency-free — see the module doc.
pub mod timestamp;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use oxrdf::NamedNode;

/// The lease one running service holds over a backend for as long as it runs: shared by every
/// handle to that backend (see [`Store::lifecycle`]), and held by at most one service at a time,
/// so a second one built over the same backend is refused rather than run with a registry of
/// its own beside the first. Within one process only.
#[derive(Debug, Default)]
pub struct Lifecycle {
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    pub(crate) crypt_job: Arc<tokio::sync::Mutex<()>>,
    /// Set when a drain or shutdown begins. A re-encryption pass ends before its next body or reclaim.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    pub(crate) crypt_stop: std::sync::atomic::AtomicBool,
    #[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
    role: replica::Role,
    held: std::sync::atomic::AtomicBool,
    /// The backend has stopped for good: every later operation fails until the process restarts.
    #[cfg(not(target_arch = "wasm32"))]
    stopped: std::sync::atomic::AtomicBool,
    /// Keys owned by an in-flight write or by the sweep, one at a time. A leaf
    /// lock: taken for one set operation, never across an await or with the
    /// snapshot pins' lock. Reservations are only tried, so none waits for another.
    reserved: Mutex<std::collections::HashSet<String>>,
    #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
    snapshots: Option<embedded::Snapshots>,
    /// One timer queue per backend, shared with the periodic orphan sweep.
    #[cfg(not(target_arch = "wasm32"))]
    reclaims: std::sync::OnceLock<reclaim::Queue>,
    /// Last reclaim attempted by the history worker, shared by all handles
    /// to this backend. Only the pending markers need to survive a restart.
    #[cfg(not(target_arch = "wasm32"))]
    reclaim_cursor: std::sync::Mutex<String>,
    #[cfg(test)]
    released: tokio::sync::Notify,
}

struct BlobReservation<'a> {
    lifecycle: &'a Lifecycle,
    key: String,
}

impl Drop for BlobReservation<'_> {
    fn drop(&mut self) {
        self.lifecycle
            .reserved
            .lock()
            .expect("blob reservations")
            .remove(&self.key);
    }
}

impl Lifecycle {
    /// Wait for any running key maintenance to finish.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    pub async fn wait_for_crypt(&self) {
        drop(self.crypt_job.lock().await);
    }

    /// End re-encryption before its next body or reclaim, or a rewrap before its next key, and
    /// wait for it, once a drain or shutdown has begun. The next pass picks up the rest.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    pub async fn stop_crypt(&self) {
        self.crypt_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.wait_for_crypt().await;
    }

    /// An error once [`Self::stop_crypt`] has been called: maintenance ends here.
    fn check_stop(&self) -> ServerResult<()> {
        #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
        if self.crypt_stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ServerError::Storage("stopped by shutdown".into()));
        }
        Ok(())
    }

    /// Own `key` until the guard drops, also when its operation is cancelled. A
    /// commit such an operation had already queued runs before any later query,
    /// as the embedded actor is first in, first out: the sweep reserves a key,
    /// then queries, so it sees that commit.
    fn try_reserve(&self, key: &str) -> Option<BlobReservation<'_>> {
        let mut reserved = self.reserved.lock().expect("blob reservations");
        reserved.insert(key.to_owned()).then(|| BlobReservation {
            lifecycle: self,
            key: key.to_owned(),
        })
    }

    /// Whether a retained snapshot names `key`. Pins are added in the actor job
    /// that publishes the snapshot, so a query after that job finds them here.
    fn pinned(&self, key: &str) -> bool {
        #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
        return self.snapshots.as_ref().is_some_and(|s| s.contains(key));
        #[cfg(not(all(feature = "embedded-sparq", not(target_arch = "wasm32"))))]
        {
            let _ = key;
            false
        }
    }

    /// Take the lease, unless it is held: the guard gives it back when dropped.
    #[cfg(any(not(target_arch = "wasm32"), test))]
    pub(crate) fn acquire(self: &std::sync::Arc<Self>) -> Option<LifecycleGuard> {
        use std::sync::atomic::Ordering;
        self.held
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| LifecycleGuard {
                lease: self.clone(),
            })
    }

    /// Records that the backend has stopped and will serve nothing more in this process.
    #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
    pub(crate) fn stop(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether the backend has stopped for good: readiness then reports 503, so an operator or
    /// load balancer replaces the instance.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Wait until the stopped service has released its lease.
    #[cfg(test)]
    pub(crate) async fn wait_for_release(self: &std::sync::Arc<Self>, caller: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let released = self.released.notified();
                tokio::pin!(released);
                released.as_mut().enable();
                if self.acquire().is_some() {
                    return;
                }
                released.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{caller}: timed out waiting for the lifecycle lease release"));
    }
}

/// A held [`Lifecycle`] lease: the authority of the one service running over a backend, which
/// alone may reset a marker ([`Store::reset_marker`]) or begin a writer epoch
/// ([`Store::begin_epoch`]). Only this crate makes one.
#[derive(Debug)]
pub struct LifecycleGuard {
    lease: std::sync::Arc<Lifecycle>,
}

impl LifecycleGuard {
    /// Whether this guard holds the supplied backend's lifecycle lease.
    /// Store and raw index implementations check this before resetting a marker or
    /// beginning a durable writer epoch.
    ///
    /// ```
    /// use sparq_lws_core::store::{LifecycleGuard, SparqClient};
    ///
    /// fn matches_backend(client: &impl SparqClient, guard: &LifecycleGuard) -> bool {
    ///     guard.belongs_to(&client.lifecycle())
    /// }
    /// ```
    pub fn belongs_to(&self, lifecycle: &std::sync::Arc<Lifecycle>) -> bool {
        std::sync::Arc::ptr_eq(&self.lease, lifecycle)
    }
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        self.lease
            .held
            .store(false, std::sync::atomic::Ordering::Release);
        #[cfg(test)]
        self.lease.released.notify_waiters();
    }
}

pub use blob::{BlobEntry, BlobError, BlobScope, BlobStore, InMemoryBlobStore};
pub use body_cache::{BodyCache, DEFAULT_BODY_CACHE_BYTES};
pub use counting::{
    BackendCounters, CounterSnapshot, CountingBlobStore, CountingSparqClient, MeasureScope,
};
#[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
pub use embedded::EmbeddedSparqClient;
#[cfg(all(feature = "http-sparq", not(target_arch = "wasm32")))]
pub use http::{HttpSparqClient, SparqHttpError};
pub use limits::{
    in_service_pool, is_data_key_record, is_hold_record, is_pooled_blob_key, is_service_marker,
    InMemoryStoreLimits, StoreUsage, DEFAULT_IN_MEMORY_MAX_POOL_BYTES,
    DEFAULT_IN_MEMORY_MAX_POOL_RESOURCE_COUNT, DEFAULT_IN_MEMORY_MAX_RESOURCE_COUNT,
    DEFAULT_IN_MEMORY_MAX_TOTAL_BYTES, POOLED_BLOB_KEY_MARK, SERVICE_MARKER_FRAGMENT,
    SERVICE_POOL_PATH, STORE_CALL_TIMEOUT,
};
#[cfg(not(target_arch = "wasm32"))]
pub use reconcile::spawn_periodic;
pub use reconcile::{
    reconcile_orphans, ReconcileError, ReconcileOptions, ReconcileReport, DEFAULT_GRACE,
};
pub use sparq::{
    DeleteOutcome, Fence, InMemorySparqClient, ReadPlan, ResourceMeta, SparqClient, SparqError,
};
pub use sparql::{BodyObject, BuildError};

use crate::error::{ServerError, ServerResult};

/// A failed marker write, as the store reports it.
fn marker_error(e: SparqError) -> ServerError {
    match e {
        SparqError::QuotaExceeded | SparqError::ServicePoolFull => ServerError::InsufficientStorage,
        SparqError::Unsettled { detail, fence } => ServerError::Unsettled { detail, fence },
        other => ServerError::Storage(format!("{other}")),
    }
}

/// A resource as the LDP handler sees it: bytes + the authoritative metadata.
#[derive(Debug, Clone)]
pub struct Resource {
    pub body: Bytes,
    pub meta: ResourceMeta,
}

/// A container child IRI **validated as RFC-3987 at the [`Store::list_children`] boundary** — the
/// architecturally-correct home for child-IRI validation (bead wg3).
///
/// # Why this newtype exists (the invariant it carries)
/// The container-listing render (`ldp::handler`) serialises each child IRI into a Turtle/N-Triples
/// `<...>` term. Previously it did so on the hot path behind a *cheap structural* guard plus a
/// `debug_assert!` — which left a residual: an invalid-but-serialisable IRI (e.g. a bad percent-escape)
/// could slip into a release build's output. Validating **once, here, at the store boundary** — where a
/// malformed/injected row from storage first crosses into the server's own logic — makes "every child
/// IRI that reaches the render is a full RFC-3987-valid IRI" a **type-level invariant**: the render
/// receives `ValidatedChildIri` values and can construct the RDF term with NO per-child re-parse and NO
/// structural guard. A malformed row is FAIL-CLOSED **omitted** at the boundary (see
/// [`ValidatedChildIri::parse`] / the [`CompositeStore`] impl), so it never flows unchecked into a
/// response.
///
/// It wraps a validated [`NamedNode`], so a consumer that needs the RDF term (the render) gets it for
/// free (`as_named_node`/`into_named_node`) without re-parsing, and one that needs the string form uses
/// `as_str`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedChildIri(NamedNode);

impl ValidatedChildIri {
    /// Validate a raw child IRI (full RFC-3987 via oxrdf/oxiri's `NamedNode::new`). Returns `None` for a
    /// malformed IRI, so the caller can FAIL CLOSED (omit it) rather than let it flow unchecked.
    pub fn parse(raw: &str) -> Option<Self> {
        NamedNode::new(raw).ok().map(Self)
    }

    /// The validated IRI as a string slice.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Borrow the validated [`NamedNode`] (for building an RDF term without a re-parse).
    pub fn as_named_node(&self) -> &NamedNode {
        &self.0
    }

    /// Consume into the validated [`NamedNode`] (moved into an RDF term on the render path).
    pub fn into_named_node(self) -> NamedNode {
        self.0
    }
}

/// The composite storage seam used by the LDP handlers.
///
/// M1 covered the single-resource GET/HEAD/PUT path. M2 adds DELETE, containment (POST mints a child
/// + records membership; an empty-container check governs DELETE), and the metadata needed for the
/// conditional-write ETag CAS (the [`ResourceMeta::etag`] the handler compares).
///
/// Next: the reconciler that GCs orphaned bytes/index rows after a crash between the byte and index
/// writes. Container delete is supported for EMPTY containers — the handler refuses a non-empty one
/// with 409 (the conservative spec choice); an opt-in recursive/cascade delete is intentionally not
/// offered yet.
///
/// # Consistency: read your writes
///
/// Once a mutating call (`write`, `append`, `create_in_container`, `restore`, `delete`,
/// `delete_container_if_empty`) has completed, every later read of current state
/// ([`read`](Store::read), [`meta`](Store::meta), [`exists`](Store::exists),
/// [`list_children`](Store::list_children)) must see what it committed. ([`read_at`](Store::read_at)
/// is not a read of current state: it serves the version earlier metadata names.) A call has
/// completed when it returns successfully, or returns an error after which nothing it started
/// can still commit. An error does not always mean that: an HTTP update that times out can keep
/// running on the server and commit later. After such an error the write's outcome is unknown,
/// and a read that does not see it is not final.
///
/// The LWS service containers (access grants and requests, subscriptions) rely on this: when a
/// create reports a failure, the server reads the container listing to tell whether the record
/// was stored anyway, answering `201` if it is listed and `500` (releasing the client's quota) if
/// it is not. That answer is exact only when the failed create had completed; one that failed
/// [unsettled](crate::error::ServerError::Unsettled) is fenced first ([`Store::fence`]). The in-memory and embedded backends read their own writes, as does one
/// `sparq-server` behind the `http-sparq` client. A backend that cannot (an eventually
/// consistent or replicated remote store, whose listing can lag a completed write) must not be
/// used for an LWS server.
#[async_trait]
pub trait Store: Send + Sync {
    /// Shared encrypted-store administration, absent on plaintext backends.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    fn crypt_admin(&self) -> Option<std::sync::Arc<dyn crate::store::blob_crypt::CryptAdmin>>
    where
        Self: 'static,
    {
        None
    }

    /// Read a resource by IRI: its authoritative metadata (SPARQ) + its bytes (blob store).
    async fn read(&self, iri: &str) -> ServerResult<Resource>;

    /// Enabled version/trash policy for the protocol adapters.
    fn history_config(&self) -> history::HistoryConfig {
        Default::default()
    }
    async fn versions(&self, original: Option<&str>) -> ServerResult<Vec<history::VersionEntry>> {
        let _ = original;
        Ok(Vec::new())
    }
    async fn trash_entries(&self) -> ServerResult<Vec<history::TrashEntry>> {
        Ok(Vec::new())
    }
    async fn version_entry(&self, member: &str) -> ServerResult<Option<history::VersionEntry>> {
        Ok(self
            .versions(None)
            .await?
            .into_iter()
            .find(|v| v.member == member))
    }
    async fn trash_entry(&self, member: &str) -> ServerResult<Option<history::TrashEntry>> {
        Ok(self
            .trash_entries()
            .await?
            .into_iter()
            .find(|t| t.member == member))
    }
    /// Atomically move a data resource to trash and return its private member IRI.
    async fn trash_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
        fields: history::TrashFields,
    ) -> ServerResult<String> {
        let _ = (iri, parent, fields);
        Err(ServerError::Storage("atomic trash unsupported".into()))
    }
    /// Commit the complete locked subtree or leave every record unchanged.
    #[cfg(not(target_arch = "wasm32"))]
    async fn change_subtree(
        &self,
        tree: &history::Subtree,
        op: history::SubtreeOp,
    ) -> ServerResult<()> {
        let _ = (tree, op);
        Err(ServerError::Storage(
            "atomic subtree trash unsupported".into(),
        ))
    }
    async fn restore_trash(&self, member: &str, target: &str, parent: &str) -> ServerResult<()> {
        let _ = (member, target, parent);
        Err(ServerError::Storage("atomic restore unsupported".into()))
    }
    async fn purge_trash(&self, member: &str) -> ServerResult<()> {
        let _ = member;
        Err(ServerError::Storage("trash unsupported".into()))
    }
    /// Remove at most `limit` expired records, oldest first. Live records are never swept.
    async fn sweep_history(&self, now: std::time::SystemTime, limit: usize) -> ServerResult<usize> {
        let _ = (now, limit);
        Ok(0)
    }

    /// Fetch just the authoritative metadata for a resource IRI (no bytes), or `None` if absent.
    ///
    /// Used by the conditional-request path to learn the current ETag without paying for the body.
    async fn meta(&self, iri: &str) -> ServerResult<Option<ResourceMeta>>;

    /// Whether a resource exists (the authoritative SPARQ existence check — never an S3 HEAD).
    async fn exists(&self, iri: &str) -> ServerResult<bool>;

    /// Create-or-replace a resource: write the bytes, then the authoritative metadata.
    async fn write(&self, iri: &str, body: Bytes, content_type: &str)
        -> ServerResult<ResourceMeta>;

    /// Create a resource AND record it as a child of `container` (the POST containment path). The
    /// `child` IRI is the server-minted target. Returns the new resource's metadata.
    async fn create_in_container(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        content_type: &str,
    ) -> ServerResult<ResourceMeta>;

    /// Atomically create a child and its containment edge if the child is absent.
    /// Returns `false` when the child is already present. The default refuses.
    async fn create_in_container_if_absent(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        content_type: &str,
    ) -> ServerResult<bool> {
        let _ = (container, child, body, content_type);
        Err(ServerError::Storage(
            "conditional child creation unsupported".into(),
        ))
    }

    /// Put a record back as it was: `body` under `meta`'s content type, entity tag and
    /// modification time (its blob key is minted afresh), as a member of `container` when one is
    /// given (the [`create_in_container`](Store::create_in_container) path) and in place otherwise
    /// (the [`write`](Store::write) path). This is how a mutation that fails partway is undone
    /// without changing what it reports as unchanged: a restored resource keeps its validators.
    ///
    /// The default refuses: a store that cannot keep a record's validators cannot undo a change
    /// faithfully, and says so rather than restoring something that looks newer.
    async fn restore(
        &self,
        iri: &str,
        container: Option<&str>,
        body: Bytes,
        meta: &ResourceMeta,
    ) -> ServerResult<ResourceMeta> {
        let _ = (iri, container, body, meta);
        Err(ServerError::Storage(
            "this store cannot restore a record as it was".into(),
        ))
    }

    /// Hold, for `holder`, the bytes `iri`'s record points at now: until `holder`
    /// [`release`](Store::release)s them, the store keeps them, whatever later rewrites or removes
    /// the record, so the record can be put back as it was ([`reinstate`](Store::reinstate))
    /// without its bytes being copied or read. Returns the record's metadata (its blob key names
    /// the held bytes), or `None` when `iri` has no record. Each holder's hold is its own, so one
    /// holder's release never ends another's, and the bytes go only once none holds them,
    /// whichever instance over the same backends took the holds. A hold is itself stored, so it
    /// outlives the process: a process that starts over the store finds the holds a stop left
    /// with [`holds`](Store::holds), each with its holder.
    ///
    /// The default refuses: a store that cannot keep bytes past their record cannot put a record
    /// back by reference.
    async fn hold(&self, iri: &str, holder: &str) -> ServerResult<Option<ResourceMeta>> {
        let _ = (iri, holder);
        Err(ServerError::Storage(
            "this store cannot hold a record's bytes".into(),
        ))
    }

    /// Put `iri`'s record back as `held` says, pointing at the bytes a [`hold`](Store::hold)
    /// kept, validators included: as a member of `container` when one is given (the
    /// [`create_in_container`](Store::create_in_container) path), in place otherwise (the
    /// [`write`](Store::write) path). The hold stays until released. A record that is put back
    /// this way may be removed or rewritten again, and put back again, as long as the hold stands.
    /// Reinstate restores a held record only to its original resource. A hold without a
    /// recorded original IRI cannot be reinstated.
    ///
    /// The default refuses (see [`hold`](Store::hold)).
    async fn reinstate(
        &self,
        iri: &str,
        container: Option<&str>,
        held: &ResourceMeta,
    ) -> ServerResult<ResourceMeta> {
        let _ = (iri, container, held);
        Err(ServerError::Storage(
            "this store cannot hold a record's bytes".into(),
        ))
    }

    /// End `holder`'s [`hold`](Store::hold): the held bytes go now unless a record still names
    /// them (the record was put back on them, or another hold stands). Idempotent.
    async fn release(&self, held: &ResourceMeta, holder: &str) -> ServerResult<()> {
        let _ = (held, holder);
        Err(ServerError::Storage(
            "this store cannot hold a record's bytes".into(),
        ))
    }

    /// Every hold that stands ([`hold`](Store::hold)), whichever storage's: its holder, and what
    /// it holds (its blob key), so a process that starts over the store can release those of its
    /// own that nothing needs any longer. The container of a key no hold is left on (a release
    /// cut short between its two steps) is removed as it is found.
    async fn holds(&self) -> ServerResult<Vec<(String, ResourceMeta)>> {
        Err(ServerError::Storage(
            "this store cannot hold a record's bytes".into(),
        ))
    }

    /// Finish every reclaim a stop cut short: bytes the index names as being reclaimed (no record
    /// can name them again) are submitted for cleanup. A failed delete leaves the marker for
    /// the next pass. The default does nothing.
    async fn finish_reclaims(&self) -> ServerResult<()> {
        Ok(())
    }

    /// `Ok` when this store's index is this process's alone while the store lives (see
    /// [`SparqClient::exclusive`]). The default says it is not.
    fn exclusive(&self) -> ServerResult<()> {
        Err(ServerError::Storage(
            "this store's index may be written by other processes too".into(),
        ))
    }

    /// Delete a resource: remove its index record + its bytes, and detach it from `parent`'s
    /// containment (if `parent` is given). The caller is responsible for the existence (404) and
    /// empty-container (409) decisions; this performs the removal.
    ///
    /// This is the NON-container delete path. A CONTAINER delete must instead go through
    /// [`delete_container_if_empty`](Store::delete_container_if_empty), which folds the empty-check
    /// into the delete atomically.
    async fn delete(&self, iri: &str, parent: Option<&str>) -> ServerResult<()>;

    /// ATOMICALLY delete a container ONLY if it is empty (the container-DELETE path).
    ///
    /// The membership check (`ldp:contains` empty?), the record delete, AND the detach of the
    /// container's edge in `parent`'s containment graph are performed as ONE store operation with NO
    /// interleaving, so neither (a) a child POSTed concurrently can slip between an empty-check and the
    /// delete and be orphaned under a deleted container (the TOCTOU the separate `list_children` +
    /// `delete` had), NOR (b) a concurrent POST can recreate the child under the parent in a window
    /// between the graph delete and a separate parent-edge detach and then be orphaned by that stale
    /// detach. Once that index delete has committed, the container's own bytes are submitted for reclaim,
    /// best effort (see [`CompositeStore`]'s `delete_container_if_empty`): blob keys are minted UNIQUE
    /// per write, so a concurrent same-IRI recreate writes under a DIFFERENT key and the delete
    /// can never clobber it. If that blob delete fails, the bytes stay as an orphan for the
    /// reconciler's sweep — space only, never an observable inconsistency. Returns:
    /// - [`DeleteOutcome::Deleted`] — it existed, was empty, and is gone;
    /// - [`DeleteOutcome::NotEmpty`] — it existed with members; NOTHING was deleted (⇒ 409);
    /// - [`DeleteOutcome::NotFound`] — it did not exist (⇒ 404).
    async fn delete_container_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> ServerResult<DeleteOutcome>;

    /// Delete a document or an empty container together with its own access rules, stored at
    /// `rules`, in ONE index operation ([`SparqClient::delete_with_rules`]): the Solid surface's
    /// DELETE. Only the surface knows that a document of that name belongs to `iri` (on the LWS
    /// surface it may be a resource of its own), so it names it.
    ///
    /// The default refuses: two separate deletes could leave the one without the other.
    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> ServerResult<DeleteOutcome> {
        let _ = (iri, parent, rules);
        Err(ServerError::Storage(
            "atomic delete with access rules unsupported".into(),
        ))
    }

    /// List the direct children of a container — the authoritative `ldp:contains` membership — each as a
    /// [`ValidatedChildIri`] (RFC-3987-validated at THIS boundary, so a malformed/injected row never
    /// flows unchecked into the container-listing render; see [`ValidatedChildIri`]).
    ///
    /// SCOPE (load-bearing): this method is for the container-listing **render ONLY**. Because a
    /// malformed stored membership row is FAIL-CLOSED OMITTED here, this list is NOT authoritative for
    /// **emptiness** — a container with a (malformed) membership edge would appear shorter/empty in
    /// THIS filtered view. The empty-container DELETE decision therefore does NOT use this method: it
    /// goes through [`delete_container_if_empty`](Store::delete_container_if_empty) →
    /// `SparqClient::delete_meta_if_empty`, which counts ALL raw membership edges at the SPARQ level
    /// (atomically, with no filtering), so a malformed edge still keeps the container non-empty and it
    /// is NOT deleted. Do NOT introduce an emptiness check over this filtered list — use the atomic
    /// path.
    ///
    /// The listing must reflect every write that has completed (see the trait's "read your
    /// writes" section): the LWS service containers read it to settle a create that reported a
    /// failure.
    async fn list_children(&self, container: &str) -> ServerResult<Vec<ValidatedChildIri>>;

    /// Make the outcome of a write that failed with [`ServerError::Unsettled`] final: once this
    /// succeeds, that write has committed or never will, and a read tells which (and no longer
    /// changes). Idempotent: retried until it succeeds by whoever must know the outcome.
    ///
    /// The default refuses: a store whose failed writes are always settled never reports one
    /// unsettled.
    async fn fence(&self, fence: &Fence) -> ServerResult<()> {
        let _ = fence;
        Err(ServerError::Storage(
            "this store has no unsettled writes to fence".into(),
        ))
    }

    /// Store N-Triples insert lines beside the current document, charging their own
    /// bytes and record to quota. Only Turtle, N-Triples and N-Quads admit inserts;
    /// an initially absent target is `NotFound`. The composite store retries a
    /// publication that raced a fold once, reusing the insert bytes. The default refuses.
    async fn append(&self, iri: &str, ntriples: Bytes) -> ServerResult<()> {
        let _ = (iri, ntriples);
        Err(ServerError::Forbidden)
    }

    /// The value last stored under `iri` by [`raise_marker`](Store::raise_marker), as written,
    /// or `None` when none is. A record under `iri` that is not a marker reads as an empty value.
    ///
    /// The default refuses, as [`raise_marker`](Store::raise_marker) does.
    async fn read_marker(&self, iri: &str) -> ServerResult<Option<String>> {
        let _ = iri;
        Err(ServerError::Storage("this store keeps no markers".into()))
    }

    /// Whether [`raise_marker`](Store::raise_marker) is atomic here. The default is `false`.
    fn raises_markers(&self) -> bool {
        false
    }

    /// How long one call to this store may take before the store itself gives it up: what a
    /// caller that retries a call in the background (a removal's [`fence`](Store::fence)) lets an
    /// attempt run for at most. The default is [`STORE_CALL_TIMEOUT`]; a store whose calls are
    /// bounded otherwise says so (a [`CompositeStore`] says its index's,
    /// [`SparqClient::call_timeout`], which for the HTTP index is the per-request timeout it was
    /// built with, `HttpSparqClient::with_timeout`).
    fn call_timeout(&self) -> std::time::Duration {
        STORE_CALL_TIMEOUT
    }

    /// Begin the index's writer epoch under the held lifecycle lease, before recovery.
    /// Wrappers that support LWS startup forward this to their backend. In-process stores need no
    /// durable epoch.
    async fn begin_epoch(&self, lease: &LifecycleGuard) -> ServerResult<u64> {
        let _ = lease;
        Ok(0)
    }

    /// The lease shared by every handle to this backend.
    ///
    /// Implementations retain one lease; wrappers forward their inner store's lease and
    /// clones return the same `Arc`. A service acquires it before any backend work.
    fn lifecycle(&self) -> std::sync::Arc<Lifecycle>;

    /// Raise the time stored under `iri` to `value`, unless a later one is stored, in one
    /// indivisible step under the index's own write lock, and return the time stored once it is
    /// done. A raise never lowers what is stored, whatever order raises land in: one that fails
    /// and lands late is a no-op once a later time is stored. With nothing stored under `iri`,
    /// or nothing that reads as a time, `value` is stored. The value is kept in the index alone,
    /// with no bytes, so it takes no blob capacity.
    ///
    /// The default refuses: a store that cannot raise atomically says so.
    ///
    /// The notification service's marker ([`is_service_marker`]) changes only through this and
    /// [`reset_marker`](Store::reset_marker): [`CompositeStore`]'s generic mutators (`write`, `append`,
    /// `create_in_container`, `restore`, `hold`, `reinstate`, `delete`,
    /// `delete_container_if_empty`) refuse an IRI of its shape with [`ServerError::Forbidden`].
    async fn raise_marker(&self, iri: &str, value: i64) -> ServerResult<i64> {
        let _ = (iri, value);
        Err(ServerError::Storage(
            "this store cannot raise a marker atomically".into(),
        ))
    }

    /// Store `value` under `iri` as a marker in one step, whatever is stored there, earlier or
    /// later: the one write that may lower a marker, for a start that finds the stored one
    /// unusable and has removed what it decided ([`raise_marker`](Store::raise_marker) keeps
    /// every other write from lowering it). Only the service holding the backend's
    /// [`Lifecycle`] lease may make it: `lease` is its guard, which no caller outside this crate
    /// can make. Implementations check [`LifecycleGuard::belongs_to`] against their retained lease
    /// before writing.
    ///
    /// The default refuses, as [`raise_marker`](Store::raise_marker) does.
    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &LifecycleGuard,
    ) -> ServerResult<()> {
        let _ = (iri, value, lease);
        Err(ServerError::Storage(
            "this store cannot raise a marker atomically".into(),
        ))
    }

    /// [`list_children`](Store::list_children) while it fits (see
    /// [`SparqClient::list_children_within`]): `None` when it does not, without the whole
    /// listing having been held. A store that cannot bound its read refuses the call.
    async fn list_children_within(
        &self,
        _container: &str,
        _max_bytes: usize,
    ) -> ServerResult<Option<Vec<ValidatedChildIri>>> {
        Err(ServerError::Storage(
            "this store cannot read a listing within a bound".into(),
        ))
    }

    /// ONE combined read-plan lookup for the read path (read-2 — `research/lws-design-records.md`
    /// §7): the target's authoritative metadata + the presence/etag of every ACL candidate, in a
    /// single index round-trip. See [`SparqClient::read_plan`] for the contract (candidate
    /// ordering, the two IRI roles, fail-closed on any backend error).
    ///
    /// The DEFAULT implementation loops [`meta`](Store::meta) (one round-trip per IRI) so every
    /// [`Store`] impl — including the handler-level test doubles — keeps its exact per-IRI
    /// error/presence semantics unchanged; [`CompositeStore`] overrides it to delegate to the
    /// [`SparqClient`] seam, where the live client answers it in ONE combined query.
    async fn read_plan(&self, target: &str, acl_candidates: &[String]) -> ServerResult<ReadPlan> {
        let target_meta = self.meta(target).await?;
        let mut acls = Vec::with_capacity(acl_candidates.len());
        for candidate in acl_candidates {
            let etag = self.meta(candidate).await?.map(|m| m.etag);
            acls.push((candidate.clone(), etag));
        }
        Ok(ReadPlan {
            target: target_meta,
            acls,
        })
    }

    /// Fetch a resource's bytes through ALREADY-HELD authoritative metadata (from THIS request's
    /// [`read_plan`](Store::read_plan) round) — the §3.3 `read_at`: no second `get_meta` on the
    /// common path. Blob keys are minted UNIQUE PER WRITE (`CompositeStore::mint_blob_key`), so
    /// bytes fetched through a held pointer are exactly the bytes that pointer committed with.
    ///
    /// `read_at` serves ONLY the version `meta` names — the one the caller authorized. The held
    /// pointer can go stale: a concurrent rewrite or delete commits and the store reclaims the
    /// superseded blob. Then:
    /// - the resource is gone ⇒ [`ServerError::NotFound`];
    /// - a DIFFERENT version is current ⇒ [`ServerError::ResourceChanged`]. Its bytes are NOT
    ///   returned: the caller authorized the old version, and a rewrite can change the governing
    ///   ACL along with the body (public → private). The caller must restart its read,
    ///   authorization included (see [`READ_RACE_RETRIES`]).
    ///
    /// The DEFAULT implementation re-reads via [`read`](Store::read) (metadata + bytes — the
    /// pre-read-2 cost) and applies the same rule by etag, so non-composite [`Store`] impls (test
    /// doubles) never substitute a newer version either; [`CompositeStore`] overrides it with the
    /// direct blob fetch.
    async fn read_at(&self, iri: &str, meta: &ResourceMeta) -> ServerResult<Bytes> {
        let current = self.read(iri).await?;
        if current.meta.etag != meta.etag {
            return Err(ServerError::ResourceChanged);
        }
        Ok(current.body)
    }
}

/// How many times a read starts over after finding its blob reclaimed by a concurrent rewrite/delete:
/// [`Store::read`] re-reads the metadata (see `CompositeStore::read_through`), and a planned read
/// that gets [`ServerError::ResourceChanged`] from [`Store::read_at`] restarts its read plan AND its
/// authorization. Each retry needs ANOTHER commit to land in the window between its metadata read
/// and its blob fetch, so a small bound suffices.
pub const READ_RACE_RETRIES: usize = 3;

/// A reader folds an append snapshot once its sequence reaches this threshold.
/// Folding preserves bytes and validators, and retires the old key through reclamation.
/// Failed index switches defer another attempt for the same snapshot briefly.
pub const APPEND_FOLD_THRESHOLD: u64 = 32;
const APPEND_FETCH_CONCURRENCY: usize = 16;
const FOLD_RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_FAILED_FOLDS: usize = 64;

struct FailedFold {
    iri: String,
    meta: ResourceMeta,
    at: SystemTime,
}

async fn collect_concurrently<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    use std::task::Poll;
    let mut pending: Vec<_> = futures.into_iter().map(|f| Some(Box::pin(f))).collect();
    let mut results: Vec<_> = (0..pending.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (future, output) in pending.iter_mut().zip(&mut results) {
            if let Some(f) = future {
                if let Poll::Ready(value) = std::future::Future::poll(f.as_mut(), cx) {
                    *output = Some(value);
                    *future = None;
                }
            }
        }
        if pending.iter().all(Option::is_none) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    results
        .into_iter()
        .map(|value| value.expect("completed future"))
        .collect()
}

/// How a record IRI determines the pod for a body write.
#[derive(Debug, Clone, Default)]
pub enum BlobScopePolicy {
    /// Solid pods use the first path segment below the origin.
    #[default]
    Solid,
    /// Linked Web Storage pods use the storage root (the origin).
    Lws,
    /// An explicit Linked Web Storage root, including a deployment path prefix.
    LwsStorage(BlobScope),
    /// A deployment with one Solid pod can specify its stable identity explicitly.
    Fixed(BlobScope),
}

impl BlobScopePolicy {
    fn scope(&self, iri: &str) -> BlobScope {
        match self {
            Self::LwsStorage(scope) => return scope.clone(),
            Self::Fixed(scope) if !in_service_pool(iri) => return scope.clone(),
            _ => {}
        }
        let Some((scheme, rest)) = iri.split_once("://") else {
            // Internal hold containers own their own bytes, never a resource's DEK.
            return BlobScope(iri.to_owned());
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let root = format!("{scheme}://{authority}/");
        if matches!(self, Self::Lws) || path.starts_with(".lws/") {
            return BlobScope(root);
        }
        let segment = path.split(['/', '?', '#']).next().unwrap_or("");
        BlobScope(if segment.is_empty() {
            root
        } else {
            format!("{root}{segment}/")
        })
    }
}

/// The default [`Store`]: SPARQ (authoritative metadata) + a blob store (backup bytes), with a
/// [`BodyCache`] (read-4 — `backend-read-path.md` §3.4) in front of the blob byte-fetch.
pub struct CompositeStore<S: SparqClient, B: BlobStore> {
    sparq: std::sync::Arc<S>,
    blob: std::sync::Arc<B>,
    blob_scope: BlobScopePolicy,
    lifecycle: std::sync::Arc<Lifecycle>,
    /// The `(blob_key, etag)`-keyed blob-body LRU (read-4). Every lookup is keyed with THIS
    /// request's authoritative index metadata, so a hit is provably the bytes that metadata
    /// committed with — never stale, never an authz surface (see [`body_cache`]'s module docs).
    body_cache: std::sync::Arc<BodyCache>,
    failed_folds: Arc<Mutex<VecDeque<FailedFold>>>,
    history: history::HistoryConfig,
    /// The holds ([`Store::hold`]) taken through this instance and not yet released, counted by
    /// the blob key they hold: bytes this names are held, without asking the index. Bytes it does
    /// not name may still be held, through another instance over the same backends, so whether
    /// they are is then asked of the index (see [`CompositeStore::reclaim_blob`]).
    holding: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
}

impl<S: SparqClient, B: BlobStore> Clone for CompositeStore<S, B> {
    fn clone(&self) -> Self {
        Self {
            sparq: self.sparq.clone(),
            blob: self.blob.clone(),
            blob_scope: self.blob_scope.clone(),
            lifecycle: self.lifecycle.clone(),
            body_cache: self.body_cache.clone(),
            failed_folds: self.failed_folds.clone(),
            history: self.history.clone(),
            holding: self.holding.clone(),
        }
    }
}

/// The container every hold's record is a member of ([`Store::hold`]): outside every storage (a
/// `urn:`), so no request can name it and no listing shows it.
pub const HELD_CONTAINER: &str = "urn:x-sparq-lws:held/";

/// The media type a hold's records are stored with.
const HELD_TYPE: &str = "application/x-sparq-lws-held";

const APPEND_ROOT: &str = "urn:x-sparq-lws:appends/";

/// The internal directory of insert records belonging to one immutable blob key.
pub fn append_dir(blob_key: &str) -> String {
    format!("{APPEND_ROOT}{}/", sha_hex(blob_key))
}

fn sha_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The container of the holds on the bytes under `blob_key`: there while any stands, so whether
/// they are held is one lookup.
fn held_dir(blob_key: &str) -> String {
    format!("{HELD_CONTAINER}{}/", sha_hex(blob_key))
}

/// The record of `holder`'s hold on the bytes under `blob_key`: one per holder and key, so a
/// holder only ever withdraws its own.
fn held_record(blob_key: &str, holder: &str) -> String {
    format!("{}{}", held_dir(blob_key), sha_hex(holder))
}

impl<S: SparqClient, B: BlobStore> CompositeStore<S, B> {
    /// Build with the DEFAULT-ON body cache ([`DEFAULT_BODY_CACHE_BYTES`] budget) — mirroring the
    /// default-on `AclCache`. Use [`with_body_cache`](Self::with_body_cache) to size or disable it
    /// (`BodyCache::disabled()` ⇒ byte-identical pre-cache behaviour).
    pub fn new(sparq: S, blob: B) -> Self {
        Self::with_body_cache(sparq, blob, BodyCache::new(DEFAULT_BODY_CACHE_BYTES))
    }

    /// Build with an explicitly-configured [`BodyCache`] (the `SOLID_SERVER_BODY_CACHE_BYTES` /
    /// `SOLID_SERVER_BODY_CACHE_MAX_ENTRY_BYTES` boot wiring, or a disabled sentinel in tests).
    pub fn with_body_cache(sparq: S, blob: B, body_cache: BodyCache) -> Self {
        let lifecycle = sparq.lifecycle();
        Self {
            sparq: std::sync::Arc::new(sparq),
            blob: std::sync::Arc::new(blob),
            blob_scope: BlobScopePolicy::Solid,
            body_cache: std::sync::Arc::new(body_cache),
            failed_folds: Default::default(),
            lifecycle,
            history: Default::default(),
            holding: Default::default(),
        }
    }

    /// Select how resource IRIs identify a pod for scoped body writes.
    pub fn with_blob_scope(mut self, policy: BlobScopePolicy) -> Self {
        self.blob_scope = policy;
        self
    }

    /// Configure retention before exposing the store to either protocol adapter.
    pub fn with_history(mut self, config: history::HistoryConfig) -> ServerResult<Self> {
        if config.enabled() {
            self.sparq.exclusive().map_err(map_sparq)?;
        }
        self.history = config;
        Ok(self)
    }

    /// Fetch a resource's bytes through its AUTHORITATIVE metadata: body-cache first (keyed by this
    /// request's `(blob_key, append_seq, etag)` — read-4), then the blob store on a miss (inserting the fetched
    /// bytes so the next same-version read hits). A HIT skips only the blob round-trip (blob-gets/op
    /// 1 → 0), never a decision — authorization has already run upstream of every caller (see
    /// [`body_cache`]'s no-bypass argument). `Ok(None)` means the blob is absent — see
    /// [`read_through`](Self::read_through) for why that is usually a benign race.
    async fn fetch_snapshot_bytes(
        &self,
        iri: &str,
        meta: &ResourceMeta,
    ) -> ServerResult<Option<Bytes>> {
        self.check_decoder(&meta.blob_key)?;
        let scope = self.body_scope(iri).await?;
        let scoped = self.blob.requires_envelope();
        // Plaintext history can restore an immutable body at a new resource IRI.
        // Only a decoder that authenticates the pod needs a pod-bound cache entry.
        let cache_pod = if scoped { scope.0.as_str() } else { "" };
        if let Some(body) = self
            .body_cache
            .get_snapshot(cache_pod, &meta.blob_key, meta.append_seq, &meta.etag)
            .map_err(|e| ServerError::Storage(e.to_string()))?
        {
            return Ok(Some(body));
        }
        let body = match self.blob.get_scoped(&scope, &meta.blob_key).await {
            Ok(body) => body,
            Err(BlobError::NotFound) => return Ok(None),
            Err(BlobError::QuotaExceeded | BlobError::ServicePoolFull) => {
                return Err(ServerError::InsufficientStorage)
            }
            Err(BlobError::Backend(msg)) => return Err(ServerError::Storage(msg)),
            Err(BlobError::UnknownDataKey) => {
                return Err(ServerError::Storage("UnknownDataKey".into()));
            }
        };
        let body = self.merge_appends(&scope, meta, body).await?;
        self.body_cache.insert_snapshot(
            cache_pod,
            &meta.blob_key,
            meta.append_seq,
            &meta.etag,
            &body,
        );
        Ok(Some(body))
    }

    async fn body_scope(&self, iri: &str) -> ServerResult<BlobScope> {
        // Retained records keep their original body's pod identity. Their internal
        // member IRIs identify index records, not a new scope for those bytes.
        if !self.blob.requires_envelope() {
            return Ok(self.blob_scope.scope(iri));
        }
        let version;
        let mut original = iri;
        if iri.starts_with(history::VERSIONS) {
            version = self
                .sparq
                .version_entry(iri)
                .await
                .map_err(map_sparq)?
                .ok_or(ServerError::NotFound)?;
            original = &version.original;
        }
        if original.starts_with(history::TRASH) {
            let root = history::trash_root(original);
            let entry = self
                .sparq
                .trash_entry(root)
                .await
                .map_err(map_sparq)?
                .ok_or(ServerError::NotFound)?;
            return Ok(self.blob_scope.scope(&format!(
                "{}{}",
                entry.fields.original,
                &original[root.len()..]
            )));
        }
        Ok(self.blob_scope.scope(original))
    }

    async fn maybe_fold_appends(&self, iri: &str, meta: &ResourceMeta, body: &Bytes) {
        if self.lifecycle.is_replica()
            || meta.append_seq < APPEND_FOLD_THRESHOLD
            || !sparq::appendable(&meta.content_type)
        {
            return;
        }
        let now = crate::clock::now();
        if self
            .failed_folds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|failure| {
                failure.iri == iri
                    && failure.meta == *meta
                    && now
                        .duration_since(failure.at)
                        .is_ok_and(|age| age < FOLD_RETRY_DELAY)
            })
        {
            return;
        }
        let Ok(scope) = self.body_scope(iri).await else {
            return;
        };
        let Ok((blob_key, _reservation)) = self.reserve_blob_key(iri) else {
            return;
        };
        // A read still succeeds when the shared write ceiling refuses maintenance.
        if self
            .blob
            .put_scoped(&scope, &blob_key, body.clone())
            .await
            .is_err()
        {
            return;
        }
        if self.replace_snapshot(iri, meta, &blob_key).await.is_ok() {
            let pod = if self.blob.requires_envelope() {
                scope.0.as_str()
            } else {
                ""
            };
            self.body_cache
                .insert_for_pod(pod, &blob_key, &meta.etag, body);
            return;
        }
        {
            let mut failures = self.failed_folds.lock().unwrap_or_else(|e| e.into_inner());
            failures.retain(|failure| failure.iri != iri || failure.meta != *meta);
            if failures.len() == MAX_FAILED_FOLDS {
                failures.pop_front();
            }
            failures.push_back(FailedFold {
                iri: iri.to_owned(),
                meta: meta.clone(),
                at: crate::clock::now(),
            });
        }
    }

    // The conditional replace_meta path. A concurrent append, write or delete must
    // win over maintenance, even if it preserves the same content-derived ETag.
    // The loser reclaims its candidate and reports `ResourceChanged`.
    async fn replace_snapshot(
        &self,
        iri: &str,
        meta: &ResourceMeta,
        blob_key: &str,
    ) -> ServerResult<()> {
        match self.sparq.fold_appends(iri, meta, blob_key).await {
            Ok(true) => {
                self.reclaim_blob(&meta.blob_key).await;
                Ok(())
            }
            Ok(false) => {
                self.reclaim_blob(blob_key).await;
                Err(ServerError::ResourceChanged)
            }
            Err(error) => {
                self.reclaim_failed_write(blob_key, &error).await;
                Err(map_sparq(error))
            }
        }
    }

    /// Resolve `iri`'s bytes starting from a just-read metadata row, tolerating the reclaim race.
    ///
    /// A rewrite or delete can reclaim the superseded blob after its index commit. A reader that
    /// read the metadata just BEFORE that commit can therefore find its blob gone. That is not an
    /// inconsistency: the index has moved on. So on a missing blob this re-reads the metadata and
    /// retries through the CURRENT pointer, at most [`READ_RACE_RETRIES`] times, and returns the
    /// metadata the bytes were actually read through so the caller's validators match the body. A
    /// resource deleted meanwhile is [`ServerError::NotFound`]. A blob missing under a pointer the
    /// index STILL holds (the re-read returns the same key) is a genuine byte/index inconsistency.
    ///
    /// Serving the CURRENT version is correct here only because [`Store::read`] holds no prior
    /// version: it promises "the latest committed version", not a version a caller authorized.
    /// [`Store::read_at`] — which does hold one — never comes through here (see its doc).
    async fn read_through(&self, iri: &str, mut meta: ResourceMeta) -> ServerResult<Resource> {
        let mut retries = 0;
        loop {
            match self.try_fetch_body(iri, &meta).await {
                Ok(Some(body)) => {
                    self.maybe_fold_appends(iri, &meta, &body).await;
                    return Ok(Resource { body, meta });
                }
                Err(e) if self.lifecycle.is_replica() => return Err(e),
                Ok(None) | Err(ServerError::ResourceChanged) => {}
                Err(e) => return Err(e),
            }
            if retries == READ_RACE_RETRIES {
                // The resource kept being rewritten under us: transient, so retryable (503).
                return Err(ServerError::ResourceChanged);
            }
            retries += 1;
            let current = self.get_meta_mapped(iri).await?;
            if current.blob_key == meta.blob_key {
                // The index still points at the missing blob: not a race, a real inconsistency.
                return Err(self.lifecycle.missing_object());
            }
            meta = current;
        }
    }

    /// Follow immutable predecessor links from the snapshot's append head. This
    /// keeps a put-back's abandoned suffix hidden when a later insert branches
    /// from that snapshot, without deleting records another hold may still need.
    async fn merge_appends(
        &self,
        scope: &BlobScope,
        meta: &ResourceMeta,
        body: Bytes,
    ) -> ServerResult<Bytes> {
        if meta.append_seq == 0 || !sparq::appendable(&meta.content_type) {
            return Ok(body);
        }
        let dir = append_dir(&meta.blob_key);
        let records = self.sparq.list_children(&dir).await.map_err(map_sparq)?;
        let mut names = std::collections::BTreeMap::new();
        for name in records {
            if let Some(seq) = name
                .strip_prefix(&dir)
                .and_then(|tail| tail.split_once('-'))
                .and_then(|(seq, _)| seq.parse::<u64>().ok())
                .filter(|&seq| seq <= meta.append_seq)
            {
                if names.insert(seq, name).is_some() {
                    return Err(ServerError::Storage("duplicate append sequence".into()));
                }
            }
        }
        let names: Vec<_> = names.into_iter().collect();
        let mut records = std::collections::BTreeMap::new();
        for chunk in names.chunks(APPEND_FETCH_CONCURRENCY) {
            let fetched =
                collect_concurrently(
                    chunk
                        .iter()
                        .map(|(sequence, name)| async move {
                            (*sequence, self.sparq.get_meta(name).await)
                        })
                        .collect(),
                )
                .await;
            records.extend(fetched);
        }
        let mut sequence = meta.append_seq;
        let mut chain = Vec::new();
        while sequence > 0 {
            let record = records
                .remove(&sequence)
                .ok_or(ServerError::ResourceChanged)?
                .map_err(|e| match e {
                    SparqError::NotFound => ServerError::ResourceChanged,
                    other => map_sparq(other),
                })?;
            if record.append_seq >= sequence {
                return Err(ServerError::Storage("invalid append predecessor".into()));
            }
            sequence = record.append_seq;
            chain.push(record);
        }
        let mut inserts = Vec::new();
        for chunk in chain.chunks(APPEND_FETCH_CONCURRENCY) {
            let fetched = collect_concurrently(
                chunk
                    .iter()
                    .map(|record| async move {
                        self.check_decoder(&record.blob_key)?;
                        self.blob
                            .get_scoped(scope, &record.blob_key)
                            .await
                            .map_err(|e| match e {
                                BlobError::NotFound => ServerError::ResourceChanged,
                                other => ServerError::Storage(other.to_string()),
                            })
                    })
                    .collect(),
            )
            .await;
            for bytes in fetched {
                inserts.push(bytes?);
            }
        }
        let mut merged = body.to_vec();
        for bytes in inserts.into_iter().rev() {
            if !merged.is_empty() && !merged.ends_with(b"\n") {
                merged.push(b'\n');
            }
            merged.extend_from_slice(&bytes);
        }
        Ok(Bytes::from(merged))
    }

    /// [`SparqClient::get_meta`] with the read path's error mapping (absent ⇒ [`ServerError::NotFound`]).
    async fn get_meta_mapped(&self, iri: &str) -> ServerResult<ResourceMeta> {
        if limits::is_data_key_record(iri) {
            return Err(ServerError::NotFound);
        }
        self.sparq.get_meta(iri).await.map_err(map_sparq)
    }

    /// Reclaim a blob no record names any longer, best effort.
    ///
    /// Called only AFTER the index commit that dropped the reference has succeeded, so a crash before
    /// this point leaves an unreferenced orphan (the reconciler's job), never an index row pointing at
    /// missing bytes. A failed delete is ignored: the bytes stay as an orphan for the reconciler.
    ///
    /// Two steps, the index the one arbiter whatever instance acts over it. First the index names
    /// the bytes as being reclaimed, in one atomic step that finds no record naming them
    /// ([`SparqClient::begin_reclaim`]): a resource's record (the bytes were put back), or a
    /// hold's ([`Store::hold`]: every hold is a record naming them). Keys are minted per write,
    /// and only a holder, while its own hold's record names them, puts a record back on them; a
    /// hold is taken by committing its record, then checking that the resource still names the
    /// bytes. So once named, no record ever names them again: no hold can then find them current,
    /// and none is left to put them back. After any delay, cleanup deletes the bytes unless a snapshot pins
    /// them, and withdraws the marker. A reclaim cut short in between is finished at start
    /// ([`Store::finish_reclaims`]). A count of
    /// the holds taken through this instance may say they are held without asking (never that
    /// they are not).
    async fn reclaim_blob(&self, key: &str) {
        if self.holds_locally(key) {
            return;
        }
        let _ = reclaim::claim(&*self.sparq, &*self.blob, key, None).await;
    }

    async fn reclaim_blobs(&self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            self.reclaim_blob(&key).await;
        }
    }

    /// Retry a separate batch after expiry. Advance before waiting so even a
    /// cancelled pass gives the next pending key a turn. The index retains a
    /// claim until the blob and any append records are gone.
    #[cfg(not(target_arch = "wasm32"))]
    async fn retry_reclaims(&self, mut keys: Vec<String>, limit: usize) {
        use tokio::time::{timeout_at, Instant};

        let budget = history::HISTORY_SWEEP_TIMEOUT / 4;
        let deadline = Instant::now() + budget;
        // Neither index promises a stable order, and successful keys disappear.
        keys.sort_unstable();
        let cursor = || {
            self.lifecycle
                .reclaim_cursor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        };
        let start = {
            let last = cursor();
            keys.partition_point(|key| *key <= *last)
        };
        keys.rotate_left(start);
        for key in keys.iter().take(limit) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            cursor().clone_from(key);
            let until = deadline.min(now + budget / 2);
            let _ = timeout_at(until, self.reclaim_blob(key)).await;
        }
    }

    // A settled failure cannot publish another reference later. The index's reclaim
    // guard preserves a record that committed before an error reply, and any holds.
    // An unsettled commit may still publish the key, so its bytes must remain.
    async fn reclaim_failed_write(&self, key: &str, error: &SparqError) {
        if !matches!(error, SparqError::Unsettled { .. }) {
            self.reclaim_blob(key).await;
        }
    }

    async fn store_child(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        content_type: &str,
        only_if_absent: bool,
    ) -> ServerResult<(ResourceMeta, bool)> {
        refuse_marker(&[Some(container), Some(child)])?;
        let (blob_key, _reservation) = self.reserve_blob_key(child)?;
        let etag = Self::etag_for(content_type, &body);
        self.blob
            .put_scoped(&self.blob_scope.scope(child), &blob_key, body)
            .await
            .map_err(|e| match e {
                BlobError::QuotaExceeded => ServerError::InsufficientStorage,
                BlobError::ServicePoolFull => ServerError::ServicePoolFull,
                other => ServerError::Storage(format!("{other}")),
            })?;
        let meta = ResourceMeta {
            content_type: content_type.to_string(),
            blob_key,
            etag,
            last_modified: Some(crate::clock::now()),
            append_seq: 0,
        };
        let result = if only_if_absent {
            self.sparq
                .create_child_if_absent(container, child, meta.clone())
                .await
                .map(|created| (created, None))
        } else {
            self.sparq
                .replace_child(container, child, meta.clone())
                .await
                .map(|previous| (true, previous))
        };
        match result {
            Ok((true, previous)) => {
                if let Some(old) = previous.filter(|old| old.blob_key != meta.blob_key) {
                    self.reclaim_blob(&old.blob_key).await;
                }
                Ok((meta, true))
            }
            Ok((false, _)) => {
                self.reclaim_blob(&meta.blob_key).await;
                Ok((meta, false))
            }
            Err(e) => {
                self.reclaim_failed_write(&meta.blob_key, &e).await;
                Err(match e {
                    SparqError::ServicePoolFull => ServerError::ServicePoolFull,
                    other => map_sparq(other),
                })
            }
        }
    }

    /// Whether a hold taken through this instance on the bytes under `key` stands.
    fn holds_locally(&self, key: &str) -> bool {
        self.holding
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(key)
    }

    /// Count a hold taken through this instance (`up`), or uncount one released.
    fn count_hold(&self, key: &str, up: bool) {
        let mut holding = self.holding.lock().unwrap_or_else(|e| e.into_inner());
        if up {
            *holding.entry(key.to_string()).or_default() += 1;
        } else if let Some(n) = holding.get_mut(key) {
            *n -= 1;
            if *n == 0 {
                holding.remove(key);
            }
        }
    }

    /// Commit `holder`'s record of a hold on `key`, creating the holds' containers when absent.
    async fn publish_hold(&self, key: &str, holder: &str, iri: &str) -> ServerResult<()> {
        let record = |blob_key: &str, etag: &str| ResourceMeta {
            content_type: HELD_TYPE.to_string(),
            blob_key: blob_key.to_string(),
            // A child records its holder; its directory records the original resource.
            etag: etag.to_string(),
            last_modified: None,
            append_seq: 0,
        };
        let dir = held_dir(key);
        for attempt in 0..3 {
            match self
                .sparq
                .create_child(&dir, &held_record(key, holder), record(key, holder))
                .await
            {
                Ok(()) => return Ok(()),
                Err(SparqError::NotFound) => {}
                Err(e) => return Err(map_sparq(e)),
            }
            // Absent again with its container just created: that was removed meanwhile, or
            // the embedded index refused the hold as the resource no longer names the key.
            if attempt > 0 {
                match self.sparq.get_meta(iri).await {
                    Ok(now) if now.blob_key == key => {}
                    Ok(_) | Err(SparqError::NotFound) => return Err(ServerError::ResourceChanged),
                    Err(e) => return Err(map_sparq(e)),
                }
            }
            // The key's container is absent (no hold stood, or the last one's release removed
            // it meanwhile): created, under the holds' container, created first if need be.
            match self
                .sparq
                // It names no bytes: only its records keep them from the orphan sweep.
                // Its metadata records the original resource for reinstatement.
                .create_child(HELD_CONTAINER, &dir, record("", iri))
                .await
            {
                Ok(()) => {}
                Err(SparqError::NotFound) => {
                    self.write(HELD_CONTAINER, Bytes::new(), HELD_TYPE).await?;
                }
                Err(e) => return Err(map_sparq(e)),
            }
        }
        Err(ServerError::Storage(
            "the holds' container could not be created".into(),
        ))
    }

    /// Remove `holder`'s record of a hold on `key` (absent is fine), and the key's container once
    /// no hold is left in it.
    async fn withdraw_hold(&self, key: &str, holder: &str) -> ServerResult<()> {
        let dir = held_dir(key);
        self.sparq
            .delete_meta_if_empty(&held_record(key, holder), Some(&dir))
            .await
            .map_err(map_sparq)?;
        // Removed only while empty: a hold published meanwhile keeps it (or recreates it).
        self.sparq
            .delete_meta_if_empty(&dir, Some(HELD_CONTAINER))
            .await
            .map_err(map_sparq)?;
        Ok(())
    }

    // Reserve before the backend can expose the key to a listing. The caller
    // retains the guard until the index operation has settled.
    fn reserve_blob_key(&self, iri: &str) -> ServerResult<(String, BlobReservation<'_>)> {
        self.lifecycle.require_writer().map_err(map_sparq)?;
        let key = Self::mint_blob_key(iri, self.blob.requires_envelope())?;
        let guard = self
            .lifecycle
            .try_reserve(&key)
            .ok_or_else(|| ServerError::Storage("blob key already reserved".into()))?;
        Ok((key, guard))
    }

    /// Mint a fresh, **unique-per-write** opaque blob-store key for an IRI.
    ///
    /// # The root fix: unique keys retire the deterministic-key race class
    /// The earlier `blob_key_for` derived the key DETERMINISTICALLY from the IRI (a percent-flatten),
    /// so every write to the same logical resource REUSED the same blob key. That single design choice
    /// was the source of a whole race class: two concurrent writes to the same IRI collided on one key
    /// (the loser's bytes could interleave with / clobber the winner's), and a delete's inline
    /// `blob.delete(key)` raced a concurrent same-IRI recreate that had just rewritten the SAME key —
    /// forcing the elaborate `generation`-CAS + grace-window + snapshot-threading machinery in
    /// [`super::blob`] and [`super::reconcile`] to exist purely to make a reused key safe.
    ///
    /// This mints a NEW opaque key on EVERY write: `b1-` (or `e1-` when an envelope
    /// is required) followed by a
    /// **128-bit cryptographically-random suffix** from the OS RNG. No resource IRI is
    /// encoded in the key. Service-pool keys retain their `$pool$` mark. So:
    ///
    /// - **Two concurrent writes to the same IRI get DIFFERENT keys** — they write to disjoint blob
    ///   objects and can never collide or interleave. The "latest committed" winner is decided solely by
    ///   which write's index `put_meta` commits last (SPARQ is authoritative); whichever metadata pointer
    ///   wins, a read resolves through it to that write's own bytes. The superseded key is reclaimed
    ///   after the index commit (best effort; a concurrent loser's key the reclaim cannot see
    ///   stays as an orphan for the reconciler) — never a clobber of live bytes.
    /// - **A blob delete can no longer race a recreate.** A recreate mints a brand-new
    ///   key, so deleting the OLD key's bytes can never touch the recreate's bytes. (The collision the
    ///   `generation`-CAS existed to catch simply cannot arise once keys are never reused.)
    ///
    /// The metadata pointer ([`ResourceMeta::blob_key`]) records the minted key, and every read already
    /// resolves bytes THROUGH that pointer (`read` does `get(&meta.blob_key)`), so correctness
    /// (read-after-write returns the latest committed blob) is preserved unchanged — the only difference
    /// is that the pointer now names a unique object rather than a shared one.
    ///
    /// 128 bits of OS entropy makes a key collision across independent writes cryptographically
    /// negligible; the `b1-` and `e1-` prefixes distinguish plaintext and envelope keys.
    ///
    /// # Why this FAILS CLOSED on RNG failure (the Medium fix)
    /// Minting is **fallible**: if the OS CSPRNG ([`getrandom`]) cannot fill the 128-bit suffix, this
    /// returns a [`ServerError::Storage`] and the write is failed — it NEVER mints a key from a
    /// weak-entropy fallback. The earlier code fell back to a timestamp-only suffix, but the wall clock is
    /// NOT unique per call: two concurrent mints in the same clock tick would derive the SAME suffix and
    /// thus the SAME key — reintroducing the exact collision class the unique-per-write keys exist to
    /// eliminate. `getrandom` does not fail on any platform we target (it reads `getrandom(2)`/`/dev/urandom`
    /// on Linux, `getentropy` on the BSDs/macOS, `BCryptGenRandom` on Windows), so failing the write on the
    /// theoretical error is correct: a genuinely unavailable OS RNG is an environment fault, and failing
    /// closed (no key minted) is strictly safer than minting a key that could collide.
    fn mint_blob_key(iri: &str, envelope: bool) -> ServerResult<String> {
        let mut suffix = [0u8; 16];
        // The OS CSPRNG. `getrandom` is the de-facto OS-entropy source and does not fail on any platform
        // we target. On the (effectively unreachable) error we FAIL CLOSED — the write errors rather than
        // minting a key from non-unique fallback entropy that could collide with a concurrent same-tick
        // mint. There is no safe "still-unique" fallback that does not require either a CSPRNG or a
        // process-wide monotonic counter, and failing the write is the correct, simplest response to a
        // missing OS RNG.
        getrandom::getrandom(&mut suffix).map_err(|e| {
            ServerError::Storage(format!("OS RNG unavailable for blob-key minting: {e}"))
        })?;
        // A record in the service pool ([`in_service_pool`]) is marked here, where the IRI says
        // which it is: the blob store admits it against the pool's ceilings and never against
        // stored content's, and it has only the key to go on.
        Ok(sparq_lws_blob_key::format(
            suffix,
            limits::in_service_pool(iri),
            envelope,
        ))
    }

    /// A deterministic strong ETag for a stored representation: its byte length and an FNV-1a hash
    /// over the media type, a `0xFF` separator (never part of a header value) and the bytes.
    ///
    /// The media type is part of the representation (RFC 9110 §8.8.3), so re-storing the same bytes
    /// under a different `Content-Type` must change the validator: otherwise a cache or an `If-Match`
    /// holder of the old tag would treat the relabelled resource as unchanged. M2: derive it from the
    /// SPARQ index state so it participates in the conditional-request CAS (If-None-Match/If-Match).
    fn etag_for(content_type: &str, body: &Bytes) -> String {
        let hash = fnv1a_chain(
            content_type
                .as_bytes()
                .iter()
                .chain(std::iter::once(&0xFF))
                .chain(body.iter()),
        );
        format!("\"{}-{}\"", body.len(), hash)
    }
}

#[cfg(test)]
impl
    CompositeStore<CountingSparqClient<InMemorySparqClient>, CountingBlobStore<InMemoryBlobStore>>
{
    pub(crate) async fn plant_marker(&self, iri: &str, value: &str) {
        self.sparq.plant_marker(iri, value).await.expect("planted");
    }
}

// The concrete wasm/dev-store pair exposes one combined limits and usage view without
// widening the production backend traits, whose remote stores have backend-specific quota models.
impl CompositeStore<InMemorySparqClient, InMemoryBlobStore> {
    /// Build a bounded in-memory store with the same limits enforced at both storage seams.
    pub fn in_memory_with_limits(limits: InMemoryStoreLimits) -> Self {
        Self::new(
            InMemorySparqClient::with_limits(limits),
            InMemoryBlobStore::with_limits(limits),
        )
    }

    /// Return physical byte usage and the fuller storage map's occupied-entry count.
    pub fn usage(&self) -> ServerResult<StoreUsage> {
        let blob = self.blob.usage().map_err(|error| match error {
            BlobError::NotFound => ServerError::Storage("blob usage lookup failed".into()),
            BlobError::QuotaExceeded | BlobError::ServicePoolFull => {
                ServerError::InsufficientStorage
            }
            BlobError::Backend(message) => ServerError::Storage(message),
            BlobError::UnknownDataKey => ServerError::Storage("UnknownDataKey".into()),
        })?;
        let indexed = self.sparq.usage().map_err(|error| match error {
            SparqError::NotFound => ServerError::Storage("index usage lookup failed".into()),
            SparqError::QuotaExceeded | SparqError::ServicePoolFull => {
                ServerError::InsufficientStorage
            }
            SparqError::Unsupported => ServerError::Storage("atomic operation unsupported".into()),
            SparqError::Backend(message) => ServerError::Storage(message),
            SparqError::Unsettled { detail, fence } => ServerError::Unsettled { detail, fence },
        })?;
        Ok(StoreUsage {
            total_bytes: blob.total_bytes,
            resource_count: blob.resource_count.max(indexed),
        })
    }

    /// Return the effective limits; mismatched manually-constructed backends report the tighter cap.
    pub fn quota(&self) -> InMemoryStoreLimits {
        let blob = self.blob.quota();
        let index = self.sparq.quota();
        InMemoryStoreLimits::new(
            blob.max_total_bytes,
            blob.max_resource_count.min(index.max_resource_count),
        )
    }
}

/// Refuse generic mutations of lifecycle records. The notification marker
/// ([`is_service_marker`]) changes through [`Store::raise_marker`] and [`Store::reset_marker`];
/// the writer epoch changes through [`Store::begin_epoch`].
fn refuse_marker(iris: &[Option<&str>]) -> ServerResult<()> {
    if iris
        .iter()
        .flatten()
        .any(|iri| limits::is_data_key_record(iri))
    {
        return Err(ServerError::NotFound);
    }
    if iris
        .iter()
        .flatten()
        .any(|iri| is_service_marker(iri) || *iri == sparql::WRITER_EPOCH)
    {
        return Err(ServerError::Forbidden);
    }
    Ok(())
}

#[async_trait]
impl<S: SparqClient, B: BlobStore> Store for CompositeStore<S, B> {
    /// Shared encrypted-store administration, absent on plaintext backends.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    fn crypt_admin(&self) -> Option<std::sync::Arc<dyn crate::store::blob_crypt::CryptAdmin>>
    where
        Self: 'static,
    {
        self.blob.key_admin()?;
        Some(Arc::new(self.clone()))
    }

    async fn begin_epoch(&self, lease: &LifecycleGuard) -> ServerResult<u64> {
        self.sparq.begin_epoch(lease).await.map_err(map_sparq)
    }

    fn lifecycle(&self) -> std::sync::Arc<Lifecycle> {
        self.lifecycle.clone()
    }
    fn history_config(&self) -> history::HistoryConfig {
        self.history.clone()
    }
    async fn versions(&self, original: Option<&str>) -> ServerResult<Vec<history::VersionEntry>> {
        self.sparq.versions(original).await.map_err(map_sparq)
    }
    async fn trash_entries(&self) -> ServerResult<Vec<history::TrashEntry>> {
        self.sparq.trash_entries().await.map_err(map_sparq)
    }
    async fn version_entry(&self, member: &str) -> ServerResult<Option<history::VersionEntry>> {
        self.sparq.version_entry(member).await.map_err(map_sparq)
    }
    async fn trash_entry(&self, member: &str) -> ServerResult<Option<history::TrashEntry>> {
        self.sparq.trash_entry(member).await.map_err(map_sparq)
    }
    async fn trash_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
        fields: history::TrashFields,
    ) -> ServerResult<String> {
        if !self.history.trash || !history::data_resource(iri) {
            return Err(ServerError::Forbidden);
        }
        let member = history::mint(history::TRASH).map_err(map_sparq)?;
        self.sparq
            .move_to_trash(iri, parent, &member, fields)
            .await
            .map_err(map_sparq)?;
        Ok(member)
    }
    #[cfg(not(target_arch = "wasm32"))]
    async fn change_subtree(
        &self,
        tree: &history::Subtree,
        op: history::SubtreeOp,
    ) -> ServerResult<()> {
        if !self.history.trash && op != history::SubtreeOp::Purge {
            return Err(ServerError::Forbidden);
        }
        let retired = self
            .sparq
            .change_subtree(tree, op)
            .await
            .map_err(|e| match e {
                SparqError::Backend(reason) if reason.starts_with("Conflict:") => {
                    ServerError::Conflict(reason)
                }
                e => map_sparq(e),
            })?;
        self.reclaim_blobs(retired).await;
        Ok(())
    }
    async fn restore_trash(&self, member: &str, target: &str, parent: &str) -> ServerResult<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if member.ends_with('/') {
            let entry = self
                .trash_entry(member)
                .await?
                .ok_or(ServerError::NotFound)?;
            let tree = history::Subtree::retained(self, entry).await?;
            if tree.entry.fields.original != target || tree.parent != parent {
                return Err(ServerError::Conflict("subtree restore location".into()));
            }
            return self
                .change_subtree(&tree, history::SubtreeOp::Restore)
                .await;
        }
        self.sparq
            .restore_from_trash(member, target, parent)
            .await
            .map_err(|e| match e {
                SparqError::Backend(s) if s.starts_with("Conflict:") => ServerError::Conflict(
                    "restore requires an absent target without access rules of its own and an existing parent".into(),
                ),
                e => map_sparq(e),
            })
    }
    async fn purge_trash(&self, member: &str) -> ServerResult<()> {
        if !member.starts_with(history::TRASH) || history::trash_root(member) != member {
            return Err(ServerError::NotFound);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if member.ends_with('/') {
            let entry = self
                .trash_entry(member)
                .await?
                .ok_or(ServerError::NotFound)?;
            let tree = history::Subtree::retained(self, entry).await?;
            return self.change_subtree(&tree, history::SubtreeOp::Purge).await;
        }
        // With the rules kept beside it; an entry already gone took them along.
        self.delete_with_rules(member, None, &crate::authz::mode::acl_of(member))
            .await
            .map(|_| ())
    }
    async fn sweep_history(&self, now: std::time::SystemTime, limit: usize) -> ServerResult<usize> {
        self.lifecycle.require_writer().map_err(map_sparq)?;
        let versions_before = now
            .checked_sub(self.history.versions_retention)
            .unwrap_or(std::time::UNIX_EPOCH);
        let trash_before = now
            .checked_sub(self.history.trash_retention)
            .unwrap_or(std::time::UNIX_EPOCH);
        let expired = self
            .sparq
            .expired_history(versions_before, trash_before, limit)
            .await
            .map_err(map_sparq)?;
        let mut removed = 0;
        for entry in expired {
            if entry.trash {
                self.purge_trash(&entry.member).await?;
            } else {
                self.sparq
                    .delete_meta(&entry.member)
                    .await
                    .map_err(map_sparq)?;
                self.reclaim_blob(&entry.blob_key).await;
            }
            removed += 1;
        }
        // A disconnected purge can leave claims even on an empty pass.
        // Never make normal expiry wait behind a previous pass's cleanup.
        let pending = self.sparq.reclaiming().await.map_err(map_sparq)?;
        #[cfg(not(target_arch = "wasm32"))]
        self.retry_reclaims(pending, limit).await;
        #[cfg(target_arch = "wasm32")]
        self.reclaim_blobs(pending).await;
        Ok(removed)
    }

    async fn read(&self, iri: &str) -> ServerResult<Resource> {
        // Authoritative existence + metadata FIRST (SPARQ), then fetch the bytes it points at —
        // through the read-4 body cache, keyed by THIS lookup's authoritative `(blob_key, etag)`
        // (a hit is exactly the bytes this metadata committed with; a miss is the pre-cache path).
        // If a concurrent rewrite/delete reclaims the blob between the two reads, `read_through`
        // re-reads the metadata and returns the current version (validators matching its bytes).
        let meta = self.get_meta_mapped(iri).await?;
        self.read_through(iri, meta).await
    }

    async fn meta(&self, iri: &str) -> ServerResult<Option<ResourceMeta>> {
        if limits::is_data_key_record(iri) {
            return Ok(None);
        }
        match self.sparq.get_meta(iri).await {
            Ok(m) => Ok(Some(m)),
            Err(SparqError::NotFound) => Ok(None),
            Err(SparqError::QuotaExceeded | SparqError::ServicePoolFull) => {
                Err(ServerError::InsufficientStorage)
            }
            Err(SparqError::Unsupported) => Err(map_sparq(SparqError::Unsupported)),
            Err(SparqError::Backend(e)) => Err(ServerError::Storage(e)),
            Err(SparqError::Unsettled { detail, fence }) => {
                Err(ServerError::Unsettled { detail, fence })
            }
        }
    }

    async fn exists(&self, iri: &str) -> ServerResult<bool> {
        if limits::is_data_key_record(iri) {
            return Ok(false);
        }
        self.sparq
            .exists(iri)
            .await
            .map_err(|e| ServerError::Storage(format!("{e}")))
    }

    async fn write(
        &self,
        iri: &str,
        body: Bytes,
        content_type: &str,
    ) -> ServerResult<ResourceMeta> {
        refuse_marker(&[Some(iri)])?;
        // Crash-consistency: bytes FIRST, then the authoritative index (spike §6). On an index-write
        // failure prod-solid-server issues a compensating delete; M2 ports that + the reconciler.
        //
        // The blob key is minted UNIQUE PER WRITE (`mint_blob_key`): a concurrent same-IRI write gets a
        // DIFFERENT key and so writes a disjoint object — no collision/interleave on a shared key. The
        // "latest committed" winner is whichever write's `put_meta` commits last (SPARQ authoritative);
        // a read then resolves through that winner's pointer to ITS bytes (never a clobber of the live
        // bytes). A re-write of an existing resource likewise lands on a NEW key; the key it replaced is
        // submitted for reclaim AFTER the index commit below (best effort — on failure, or for a concurrent
        // loser's key this commit never observed, the bytes stay as an orphan for the reconciler).
        //
        // Minting FAILS CLOSED if the OS RNG is unavailable (rather than minting a weak, possibly-colliding
        // key) — the write errors instead, so the no-two-writes-share-a-key invariant holds even then.
        let (blob_key, _reservation) = self.reserve_blob_key(iri)?;
        let etag = Self::etag_for(content_type, &body);
        self.blob
            .put_scoped(&self.blob_scope.scope(iri), &blob_key, body)
            .await
            .map_err(|e| match e {
                BlobError::QuotaExceeded | BlobError::ServicePoolFull => {
                    ServerError::InsufficientStorage
                }
                other => ServerError::Storage(format!("{other}")),
            })?;
        let meta = ResourceMeta {
            content_type: content_type.to_string(),
            blob_key,
            etag,
            // Stamp the write instant so `If-Modified-Since` sees a real Last-Modified: a re-write
            // bumps it, so a later conditional GET correctly re-serves the changed representation.
            last_modified: Some(crate::clock::now()),
            append_seq: 0,
        };
        if self.history.versions && history::data_resource(iri) {
            let member = history::mint(&history::version_dir(iri)).map_err(map_sparq)?;
            let pruned_keys = match self
                .sparq
                .replace_meta_retaining(
                    iri,
                    meta.clone(),
                    &member,
                    history::VersionFields {
                        original: iri.to_string(),
                        max_versions: self.history.versions_max,
                    },
                )
                .await
            {
                Ok(pruned_keys) => pruned_keys,
                Err(e) => {
                    self.reclaim_failed_write(&meta.blob_key, &e).await;
                    return Err(map_sparq(e));
                }
            };
            self.reclaim_blobs(pruned_keys).await;
            return Ok(meta);
        }
        let previous = match self.sparq.replace_meta(iri, meta.clone()).await {
            Ok(previous) => previous,
            Err(e) => {
                self.reclaim_failed_write(&meta.blob_key, &e).await;
                return Err(map_sparq(e));
            }
        };
        // The index now points at `blob_key`; the superseded body is unreferenced. Reclaim it so
        // sustained rewrites cannot fill the blob store with dead versions.
        if let Some(old) = previous.filter(|old| old.blob_key != meta.blob_key) {
            self.reclaim_blob(&old.blob_key).await;
        }
        Ok(meta)
    }

    async fn append(&self, iri: &str, ntriples: Bytes) -> ServerResult<()> {
        refuse_marker(&[Some(iri)])?;
        // Check only the index row. Publish the visible sequence together with
        // the insert record after its bytes exist, never before publication.
        let target = self.sparq.get_meta(iri).await.map_err(map_sparq)?;
        if !sparq::appendable(&target.content_type) {
            return Err(ServerError::Forbidden);
        }
        let (blob_key, _reservation) = self.reserve_blob_key(iri)?;
        self.blob
            .put_scoped(&self.blob_scope.scope(iri), &blob_key, ntriples)
            .await
            .map_err(|e| match e {
                BlobError::QuotaExceeded | BlobError::ServicePoolFull => {
                    ServerError::InsufficientStorage
                }
                other => ServerError::Storage(other.to_string()),
            })?;
        let result = self
            .sparq
            .publish_append(iri, &target.blob_key, &blob_key)
            .await;
        let result = if matches!(result, Err(SparqError::NotFound)) {
            match self.sparq.fold_successor(iri, &target.blob_key).await {
                Ok(Some(key)) => self.sparq.publish_append(iri, &key, &blob_key).await,
                Ok(None) => result,
                Err(e) => Err(e),
            }
        } else {
            result
        };
        if let Err(e) = result {
            self.reclaim_failed_write(&blob_key, &e).await;
            return Err(match e {
                // The target changed after the initial lookup. Keep this distinct from
                // initial absence, which is the handler's signal to try creating a child.
                SparqError::NotFound => ServerError::ResourceChanged,
                SparqError::Unsupported => ServerError::Forbidden,
                other => map_sparq(other),
            });
        }
        Ok(())
    }

    async fn create_in_container(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        content_type: &str,
    ) -> ServerResult<ResourceMeta> {
        self.store_child(container, child, body, content_type, false)
            .await
            .map(|(meta, _)| meta)
    }

    async fn create_in_container_if_absent(
        &self,
        container: &str,
        child: &str,
        body: Bytes,
        content_type: &str,
    ) -> ServerResult<bool> {
        self.store_child(container, child, body, content_type, true)
            .await
            .map(|(_, created)| created)
    }

    async fn restore(
        &self,
        iri: &str,
        container: Option<&str>,
        body: Bytes,
        meta: &ResourceMeta,
    ) -> ServerResult<ResourceMeta> {
        refuse_marker(&[Some(iri), container])?;
        // As `write` and `create_in_container`, with the record's own validators kept.
        let (blob_key, _reservation) = self.reserve_blob_key(iri)?;
        self.blob
            .put_scoped(&self.blob_scope.scope(iri), &blob_key, body)
            .await
            .map_err(|e| match e {
                BlobError::QuotaExceeded | BlobError::ServicePoolFull => {
                    ServerError::InsufficientStorage
                }
                other => ServerError::Storage(format!("{other}")),
            })?;
        let meta = ResourceMeta {
            blob_key,
            append_seq: 0,
            ..meta.clone()
        };
        let committed = match container {
            Some(c) => self.sparq.replace_child(c, iri, meta.clone()).await,
            None => self.sparq.replace_meta(iri, meta.clone()).await,
        };
        match committed {
            Ok(previous) => {
                if let Some(old) = previous.filter(|old| old.blob_key != meta.blob_key) {
                    self.reclaim_blob(&old.blob_key).await;
                }
                Ok(meta)
            }
            Err(e) => {
                // A restore is retried until it lands, each attempt under a fresh key: the bytes
                // of one whose record did not land are reclaimed here, so failed attempts do not
                // pile up in the blob store. A record that did land (a lost reply) is kept; when
                // that cannot be told, the bytes are left to the reconciler.
                // A record whose commit is not settled may still land pointing at the bytes:
                // they are left to the reconciler.
                match self.sparq.get_meta(iri).await {
                    Ok(now) if now.blob_key == meta.blob_key => return Ok(meta),
                    _ if matches!(e, SparqError::Unsettled { .. }) => {}
                    Ok(_) | Err(SparqError::NotFound) => self.reclaim_blob(&meta.blob_key).await,
                    Err(_) => {}
                }
                Err(match e {
                    SparqError::NotFound => ServerError::NotFound,
                    SparqError::QuotaExceeded | SparqError::ServicePoolFull => {
                        ServerError::InsufficientStorage
                    }
                    SparqError::Unsupported => {
                        ServerError::Storage("atomic operation unsupported".into())
                    }
                    SparqError::Backend(e) => ServerError::Storage(e),
                    SparqError::Unsettled { detail, fence } => {
                        ServerError::Unsettled { detail, fence }
                    }
                })
            }
        }
    }

    async fn hold(&self, iri: &str, holder: &str) -> ServerResult<Option<ResourceMeta>> {
        refuse_marker(&[Some(iri)])?;
        // Published, then checked: a reclaim after the commit that leaves these bytes runs after
        // this hold's record is visible, or this sees the record moved on (see `reclaim_blob`).
        for _ in 0..=READ_RACE_RETRIES {
            let meta = match self.sparq.get_meta(iri).await {
                Ok(meta) => meta,
                Err(SparqError::NotFound) => return Ok(None),
                Err(e) => return Err(map_sparq(e)),
            };
            // Counted before it is published, so no reclaim through this instance meanwhile
            // misses it.
            self.count_hold(&meta.blob_key, true);
            if let Err(e) = self.publish_hold(&meta.blob_key, holder, iri).await {
                // It may have landed (a lost reply): released, best effort, as the holder is
                // told nothing is held (else the next start's sweep releases it). Released, not
                // only withdrawn: a reclaim through this instance meanwhile skipped these bytes
                // for the count, and they are reclaimed here unless a record names them.
                let _ = self.release(&meta, holder).await;
                if matches!(e, ServerError::ResourceChanged) {
                    continue;
                }
                return Err(e);
            }
            match self.sparq.get_meta(iri).await {
                Ok(now) if now.blob_key == meta.blob_key => return Ok(Some(meta)),
                // Rewritten or removed meanwhile: what was held may already be gone.
                Ok(_) | Err(SparqError::NotFound) => {
                    let _ = self.release(&meta, holder).await;
                }
                Err(e) => {
                    let _ = self.release(&meta, holder).await;
                    return Err(map_sparq(e));
                }
            }
        }
        Err(ServerError::ResourceChanged)
    }

    async fn reinstate(
        &self,
        iri: &str,
        container: Option<&str>,
        held: &ResourceMeta,
    ) -> ServerResult<ResourceMeta> {
        refuse_marker(&[Some(iri), container])?;
        let origin = self
            .sparq
            .get_meta(&held_dir(&held.blob_key))
            .await
            .map_err(|e| match e {
                SparqError::NotFound => {
                    ServerError::Storage("held record has no recorded original IRI".into())
                }
                other => map_sparq(other),
            })?;
        if origin.content_type != HELD_TYPE || !origin.blob_key.is_empty() || origin.etag.is_empty()
        {
            return Err(ServerError::Storage(
                "held record has no recorded original IRI".into(),
            ));
        }
        if origin.etag != iri {
            return Err(ServerError::Storage(
                "reinstate restores a held record only to its original resource".into(),
            ));
        }
        // As `restore`, pointing at the held bytes rather than a copy: the hold keeps them.
        let committed = match container {
            Some(c) => self.sparq.replace_child(c, iri, held.clone()).await,
            None => self.sparq.replace_meta(iri, held.clone()).await,
        };
        let previous = committed.map_err(map_sparq)?;
        if let Some(old) = previous.filter(|old| old.blob_key != held.blob_key) {
            self.reclaim_blob(&old.blob_key).await;
        }
        Ok(held.clone())
    }

    async fn release(&self, held: &ResourceMeta, holder: &str) -> ServerResult<()> {
        // Uncounted whatever the withdrawal's outcome: a record left behind still holds them,
        // through the index.
        let withdrawn = self.withdraw_hold(&held.blob_key, holder).await;
        self.count_hold(&held.blob_key, false);
        withdrawn?;
        self.reclaim_blob(&held.blob_key).await;
        Ok(())
    }

    async fn holds(&self) -> ServerResult<Vec<(String, ResourceMeta)>> {
        let list = |c: String| async move {
            match self.sparq.list_children(&c).await {
                Ok(children) => Ok(children),
                Err(SparqError::NotFound) => Ok(Vec::new()),
                Err(e) => Err(map_sparq(e)),
            }
        };
        let mut held = Vec::new();
        for dir in list(HELD_CONTAINER.to_string()).await? {
            let records = list(dir.clone()).await?;
            if records.is_empty() {
                // Left by a release or a publication cut short: removed (best effort) while
                // still empty, as a hold published meanwhile recreates it.
                let _ = self
                    .sparq
                    .delete_meta_if_empty(&dir, Some(HELD_CONTAINER))
                    .await;
            }
            for record in records {
                match self.sparq.get_meta(&record).await {
                    Ok(mut meta) => {
                        let holder = std::mem::take(&mut meta.etag);
                        held.push((holder, meta));
                    }
                    Err(SparqError::NotFound) => {}
                    Err(e) => return Err(map_sparq(e)),
                }
            }
        }
        Ok(held)
    }

    fn exclusive(&self) -> ServerResult<()> {
        self.sparq.exclusive().map_err(map_sparq)
    }

    async fn finish_reclaims(&self) -> ServerResult<()> {
        reclaim::recover(&*self.sparq, &*self.blob).await
    }

    async fn delete(&self, iri: &str, parent: Option<&str>) -> ServerResult<()> {
        refuse_marker(&[Some(iri), parent])?;
        // Let the index return the pointer it removed; embedded and in-memory clients also
        // detach containment in that same job, so a concurrent overwrite cannot change the key.
        // Index-before-bytes keeps the invariant "if it's indexed, its bytes exist" — a crash after
        // the index delete leaves orphaned bytes (the reconciler GCs them), never an index row
        // pointing at missing bytes. The byte delete is best effort: the resource is already gone
        // from the index, so a failed blob delete must not fail the request; it stays an orphan.
        let retired = match self.sparq.delete_resource_retiring(iri, parent).await {
            Ok(retired) => retired,
            Err(SparqError::Unsupported) if !self.history.enabled() => history::RetiredResource {
                live_key: self
                    .sparq
                    .delete_resource(iri, parent)
                    .await
                    .map_err(map_sparq)?,
                version_keys: Vec::new(),
            },
            Err(error) => return Err(map_sparq(error)),
        };
        self.reclaim_blobs(retired.live_key.into_iter().chain(retired.version_keys))
            .await;
        Ok(())
    }

    async fn delete_container_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> ServerResult<DeleteOutcome> {
        refuse_marker(&[Some(iri), parent])?;
        // The ATOMIC empty-check + record delete + PARENT-edge detach in ONE index op (no interleaving
        // — see `delete_meta_if_empty`). The parent-edge detach is folded INTO this single op (it is no
        // longer a separate `remove_child` afterwards) so there is no window in which the container
        // graph is gone but the parent still `ldp:contains` it — a window a concurrent recreate could
        // exploit to be orphaned by a stale detach.
        //
        // Bytes: the container's blob key is read from the index FIRST, and its bytes are reclaimed
        // only AFTER the atomic index delete has committed (best effort — a failed delete, or a
        // crash in between, leaves an orphan for the reconciler's sweep, never an index row pointing at
        // missing bytes). The blob store's `delete` is unconditional, but keys are UNIQUE PER WRITE
        // (`mint_blob_key`): a concurrent same-IRI rewrite or recreate between the lookup and the index
        // delete writes under a DIFFERENT key, so this can never clobber live bytes — at worst that
        // other key is the orphan the reconciler collects.
        let blob_key = match self.sparq.get_meta(iri).await {
            Ok(m) => Some(m.blob_key),
            Err(SparqError::NotFound) => None,
            Err(SparqError::QuotaExceeded | SparqError::ServicePoolFull) => {
                return Err(ServerError::InsufficientStorage)
            }
            Err(SparqError::Unsupported) => return Err(map_sparq(SparqError::Unsupported)),
            Err(SparqError::Backend(e)) => return Err(ServerError::Storage(e)),
            Err(SparqError::Unsettled { detail, fence }) => {
                return Err(ServerError::Unsettled { detail, fence })
            }
        };
        // A failure is reported as what it was (`map_sparq`): a refused admission stays
        // `InsufficientStorage`, and one not known yet keeps its fence, so the caller can
        // settle it.
        let outcome = self
            .sparq
            .delete_meta_if_empty(iri, parent)
            .await
            .map_err(map_sparq)?;
        // NotEmpty / NotFound: nothing was deleted, so the bytes stay. Deleted: the record AND the parent
        // edge are gone atomically (above), so the bytes are unreferenced — submit them for reclaim.
        if outcome == DeleteOutcome::Deleted {
            if let Some(key) = blob_key {
                self.reclaim_blob(&key).await;
            }
        }
        Ok(outcome)
    }

    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> ServerResult<DeleteOutcome> {
        refuse_marker(&[Some(iri), parent, Some(rules)])?;
        let (outcome, keys) = self
            .sparq
            .delete_with_rules(iri, parent, rules)
            .await
            .map_err(map_sparq)?;
        self.reclaim_blobs(keys).await;
        Ok(outcome)
    }

    async fn fence(&self, fence: &Fence) -> ServerResult<()> {
        self.sparq
            .fence(fence)
            .await
            .map_err(|e| ServerError::Storage(format!("{e}")))
    }

    async fn read_marker(&self, iri: &str) -> ServerResult<Option<String>> {
        if limits::is_data_key_record(iri) {
            return Err(ServerError::NotFound);
        }
        match self.sparq.get_meta(iri).await {
            Ok(m) if sparq::is_marker(&m) => Ok(Some(m.etag)),
            Ok(_) => Ok(Some(String::new())),
            Err(SparqError::NotFound) => Ok(None),
            Err(e) => Err(ServerError::Storage(format!("{e}"))),
        }
    }

    fn raises_markers(&self) -> bool {
        self.sparq.raises_markers()
    }

    /// The index's: a fence, the call retried in the background, is the index's.
    fn call_timeout(&self) -> std::time::Duration {
        self.sparq.call_timeout()
    }

    async fn raise_marker(&self, iri: &str, value: i64) -> ServerResult<i64> {
        if limits::is_data_key_record(iri) {
            return Err(ServerError::NotFound);
        }
        self.sparq
            .raise_marker(iri, value)
            .await
            .map_err(marker_error)
    }

    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &LifecycleGuard,
    ) -> ServerResult<()> {
        if limits::is_data_key_record(iri) {
            return Err(ServerError::NotFound);
        }
        if !lease.belongs_to(&self.lifecycle) {
            return Err(ServerError::Forbidden);
        }
        if !self.sparq.raises_markers() {
            return Err(ServerError::Storage(
                "this store cannot raise a marker atomically".into(),
            ));
        }
        // One record put: the index admits a marker's record apart from every ceiling.
        self.sparq
            .reset_marker(iri, value, lease)
            .await
            .map_err(marker_error)
    }

    async fn read_plan(&self, target: &str, acl_candidates: &[String]) -> ServerResult<ReadPlan> {
        if limits::is_data_key_record(target)
            || acl_candidates
                .iter()
                .any(|iri| limits::is_data_key_record(iri))
        {
            return Err(ServerError::NotFound);
        }
        // Delegate to the SparqClient seam: the live HTTP client answers this with ONE combined
        // SELECT (§3.1); the in-memory double with one atomic index pass. Fail-closed: any backend
        // error fails the whole plan.
        self.sparq
            .read_plan(target, acl_candidates)
            .await
            .map_err(|e| match e {
                SparqError::NotFound => ServerError::NotFound,
                SparqError::QuotaExceeded | SparqError::ServicePoolFull => {
                    ServerError::InsufficientStorage
                }
                SparqError::Unsupported => {
                    ServerError::Storage("atomic operation unsupported".into())
                }
                SparqError::Backend(msg) => ServerError::Storage(msg),
                SparqError::Unsettled { detail, fence } => ServerError::Unsettled { detail, fence },
            })
    }

    async fn read_at(&self, iri: &str, meta: &ResourceMeta) -> ServerResult<Bytes> {
        if limits::is_data_key_record(iri) {
            return Err(ServerError::NotFound);
        }
        // The §3.3 direct byte fetch through the held pointer — NO second `get_meta` on the common
        // path — through the read-4 body cache: the held `(blob_key, etag)` came from THIS request's
        // authoritative read-plan round, so a hit is exactly the bytes that metadata committed with
        // (the unique-per-write blob key names an immutable object).
        if let Some(body) = self.try_fetch_body(iri, meta).await? {
            self.maybe_fold_appends(iri, meta, &body).await;
            return Ok(body);
        }
        // The blob is gone. Only now (the race path) re-read the index to say why — and NEVER serve
        // the current version's bytes in place of the authorized one (see the trait doc).
        let current = self.get_meta_mapped(iri).await?;
        if current.blob_key == meta.blob_key {
            // The index still points at the missing blob: not a race, a real inconsistency.
            return Err(self.lifecycle.missing_object());
        }
        Err(ServerError::ResourceChanged)
    }

    async fn list_children(&self, container: &str) -> ServerResult<Vec<ValidatedChildIri>> {
        if limits::is_data_key_record(container) {
            return Err(ServerError::NotFound);
        }
        let raw = self
            .sparq
            .list_children(container)
            .await
            .map_err(|e| ServerError::Storage(format!("{e}")))?;
        Ok(validated_children(raw))
    }

    async fn list_children_within(
        &self,
        container: &str,
        max_bytes: usize,
    ) -> ServerResult<Option<Vec<ValidatedChildIri>>> {
        if limits::is_data_key_record(container) {
            return Err(ServerError::NotFound);
        }
        let raw = self
            .sparq
            .list_children_within(container, max_bytes)
            .await
            .map_err(|e| ServerError::Storage(format!("{e}")))?;
        Ok(raw.map(validated_children))
    }
}

/// An index error as the server reports it: an absent record is [`ServerError::NotFound`], a
/// refused admission [`ServerError::InsufficientStorage`], and a write that failed unsettled
/// keeps its detail and its fence, so the caller can settle it ([`Store::fence`]) rather than
/// read the failure as a plain backend fault.
fn map_sparq(e: SparqError) -> ServerError {
    match e {
        SparqError::NotFound => ServerError::NotFound,
        SparqError::QuotaExceeded | SparqError::ServicePoolFull => ServerError::InsufficientStorage,
        SparqError::Unsupported => ServerError::Storage("atomic operation unsupported".into()),
        SparqError::Backend(e) => ServerError::Storage(e),
        SparqError::Unsettled { detail, fence } => ServerError::Unsettled { detail, fence },
    }
}

/// The child IRIs of `raw` that are RFC 3987 IRIs.
fn validated_children(raw: Vec<String>) -> Vec<ValidatedChildIri> {
    // Validate each raw child IRI (full RFC-3987) at THIS boundary — the point where a
    // malformed/injected row from storage first crosses into the server's own logic. A malformed
    // IRI is FAIL-CLOSED OMITTED (never flows unchecked into the render), preserving the render's
    // prior skip-on-invalid behaviour but moving the guarantee to the architecturally-correct place.
    // Unreachable via the validated LDP write path (every stored child IRI is RFC-3987-valid by
    // construction); a store-layer bug that produced one is caught in debug/test by the assert.
    let mut out = Vec::with_capacity(raw.len());
    for iri in raw {
        if limits::is_data_key_record(&iri) {
            continue;
        }
        match ValidatedChildIri::parse(&iri) {
            Some(v) => out.push(v),
            None => {
                debug_assert!(false, "store yielded a non-RFC-3987 child IRI: {iri}");
                eprintln!("  STORE: omitting non-RFC-3987 child IRI from list_children: {iri:?}");
            }
        }
    }
    out
}

/// A tiny FNV-1a hash used only for the placeholder ETag (NOT a cryptographic digest).
fn fnv1a_chain<'a>(bytes: impl Iterator<Item = &'a u8>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_arch = "wasm32"))]
    mod blob_lifecycle;
    #[cfg(not(target_arch = "wasm32"))]
    #[path = "../../../tests/common/mod.rs"]
    pub(super) mod common;
    use super::*;
    use crate::store::blob::InMemoryBlobStore;
    use crate::store::sparq::InMemorySparqClient;

    type S = CompositeStore<InMemorySparqClient, InMemoryBlobStore>;

    /// The marker the notification service keeps, and an IRI of the same shape.
    const MARKER: &str = "https://pod.example/.lws/subscriptions/#high-water";
    const MARKER_CONTAINER: &str = "https://pod.example/.lws/subscriptions/";

    /// A store holding the marker at `7` beside the container it is a fragment of.
    async fn with_marker() -> S {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        store
            .write("https://pod.example/", Bytes::new(), "application/lws+json")
            .await
            .unwrap();
        store
            .write(MARKER_CONTAINER, Bytes::new(), "application/lws+json")
            .await
            .unwrap();
        assert_eq!(store.raise_marker(MARKER, 7).await.unwrap(), 7);
        store
    }

    /// What a mutator that names the marker must leave: the marker as it was, refused.
    async fn marker_kept(store: &S, r: ServerResult<impl std::fmt::Debug>) {
        assert!(matches!(r, Err(ServerError::Forbidden)), "{r:?}");
        assert_eq!(
            store.read_marker(MARKER).await.unwrap().as_deref(),
            Some("7")
        );
        // And it can still be raised, only upward.
        assert_eq!(store.raise_marker(MARKER, 3).await.unwrap(), 7);
    }

    fn lower() -> ResourceMeta {
        sparq::marker_meta("1")
    }

    #[tokio::test]
    async fn write_cannot_reach_the_marker() {
        let store = with_marker().await;
        let r = store
            .write(MARKER, Bytes::from_static(b"1"), "text/plain")
            .await;
        marker_kept(&store, r).await;
    }

    #[tokio::test]
    async fn create_in_container_cannot_reach_the_marker() {
        let store = with_marker().await;
        let r = store
            .create_in_container(
                MARKER_CONTAINER,
                MARKER,
                Bytes::from_static(b"1"),
                "text/plain",
            )
            .await;
        marker_kept(&store, r).await;
        let r = store
            .create_in_container(MARKER, &format!("{MARKER}x"), Bytes::new(), "text/plain")
            .await;
        marker_kept(&store, r).await;
    }

    #[tokio::test]
    async fn restore_cannot_reach_the_marker() {
        let store = with_marker().await;
        for container in [None, Some(MARKER_CONTAINER)] {
            let r = store
                .restore(MARKER, container, Bytes::from_static(b"1"), &lower())
                .await;
            marker_kept(&store, r).await;
        }
    }

    #[tokio::test]
    async fn reinstate_cannot_reach_the_marker() {
        let store = with_marker().await;
        for container in [None, Some(MARKER_CONTAINER)] {
            let r = store.reinstate(MARKER, container, &lower()).await;
            marker_kept(&store, r).await;
        }
    }

    #[tokio::test]
    async fn hold_cannot_reach_the_marker() {
        let store = with_marker().await;
        let r = store.hold(MARKER, "urn:me").await;
        marker_kept(&store, r).await;
        assert!(store.holds().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_cannot_reach_the_marker() {
        let store = with_marker().await;
        for parent in [None, Some(MARKER_CONTAINER)] {
            let r = store.delete(MARKER, parent).await;
            marker_kept(&store, r).await;
        }
    }

    #[tokio::test]
    async fn delete_container_if_empty_cannot_reach_the_marker() {
        let store = with_marker().await;
        for parent in [None, Some(MARKER_CONTAINER)] {
            let r = store.delete_container_if_empty(MARKER, parent).await;
            marker_kept(&store, r).await;
        }
    }

    /// A marker named as the parent of an ordinary removal is refused too: the marker is no
    /// container, and nothing is detached from it.
    #[tokio::test]
    async fn a_removal_cannot_name_the_marker_as_its_parent() {
        let store = with_marker().await;
        let child = "https://pod.example/.lws/subscriptions/a";
        let r = store.delete(child, Some(MARKER)).await;
        marker_kept(&store, r).await;
        let r = store.delete_container_if_empty(child, Some(MARKER)).await;
        marker_kept(&store, r).await;
    }

    /// Review finding: every attempt at a restore uploaded its bytes under a fresh key, and an
    /// attempt whose record did not land left them behind, so a restore retried against a
    /// failing index could fill the blob store. They are reclaimed now.
    #[tokio::test]
    async fn a_restore_that_does_not_land_leaves_no_bytes() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let meta = ResourceMeta {
            content_type: "text/plain".into(),
            blob_key: String::new(),
            etag: "\"e\"".into(),
            last_modified: None,
            append_seq: 0,
        };
        for _ in 0..3 {
            let r = store
                .restore(
                    "https://pod.example/missing/a",
                    Some("https://pod.example/missing/"),
                    Bytes::from_static(b"x"),
                    &meta,
                )
                .await;
            assert!(matches!(r, Err(ServerError::NotFound)), "{r:?}");
        }
        assert!(store.blob.list().await.unwrap().is_empty());
    }

    /// A hold keeps a record's bytes through a rewrite and a removal, so the record is put back
    /// pointing at them, validators included, with nothing copied; released, the bytes go unless
    /// the record points at them again, and a hold that outlives its process is found again,
    /// with its holder.
    #[tokio::test]
    async fn held_bytes_outlive_their_record_until_released() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let (c, x, me) = (
            "https://pod.example/c/",
            "https://pod.example/c/x",
            "urn:me",
        );
        store.write(c, Bytes::new(), "text/turtle").await.unwrap();
        let first = store
            .create_in_container(c, x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        assert!(store
            .hold("https://pod.example/c/none", me)
            .await
            .unwrap()
            .is_none());
        let held = store.hold(x, me).await.unwrap().expect("held");
        assert_eq!(held.blob_key, first.blob_key);
        // Rewritten, then removed: the held bytes stay.
        let second = store
            .write(x, Bytes::from_static(b"two"), "text/plain")
            .await
            .unwrap();
        store.delete_container_if_empty(x, Some(c)).await.unwrap();
        assert_eq!(&store.read_at(x, &held).await.unwrap()[..], b"one");
        // The rewrite's own bytes, held by nothing, went with the removal.
        assert!(!store.blob.exists(&second.blob_key).await.unwrap());
        let holds: Vec<(String, String)> = store
            .holds()
            .await
            .unwrap()
            .into_iter()
            .map(|(holder, h)| (holder, h.blob_key))
            .collect();
        assert_eq!(holds, [(me.to_string(), held.blob_key.clone())]);
        // Put back by reference, as it was.
        store.reinstate(x, Some(c), &held).await.unwrap();
        let back = store.read(x).await.unwrap();
        assert_eq!(&back.body[..], b"one");
        assert_eq!(back.meta.etag, first.etag);
        assert!(store
            .list_children(c)
            .await
            .unwrap()
            .iter()
            .any(|m| m.as_str() == x));
        // Released while the record points at them, they stay; released after a rewrite, they
        // go.
        store.release(&held, me).await.unwrap();
        assert!(store.holds().await.unwrap().is_empty());
        assert!(store.blob.exists(&held.blob_key).await.unwrap());
        let again = store.hold(x, me).await.unwrap().expect("held");
        store
            .write(x, Bytes::from_static(b"three"), "text/plain")
            .await
            .unwrap();
        assert!(store.blob.exists(&again.blob_key).await.unwrap());
        store.release(&again, me).await.unwrap();
        assert!(!store.blob.exists(&again.blob_key).await.unwrap());
        // Releasing again does nothing.
        store.release(&again, me).await.unwrap();
        assert_eq!(&store.read(x).await.unwrap().body[..], b"three");
    }

    #[tokio::test]
    async fn reinstate_restores_only_the_original_resource() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let alice = "https://pod.example/alice/file";
        let bob = "https://pod.example/bob/file";
        let original = store
            .write(alice, Bytes::from_static(b"alice"), "text/plain")
            .await
            .unwrap();
        let held = store.hold(alice, "urn:holder").await.unwrap().unwrap();
        assert_eq!(
            store
                .sparq
                .get_meta(&held_dir(&held.blob_key))
                .await
                .unwrap()
                .etag,
            alice
        );
        store
            .write(bob, Bytes::from_static(b"bob"), "text/plain")
            .await
            .unwrap();
        for container in [None, Some("https://pod.example/bob/")] {
            let result = store.reinstate(bob, container, &held).await;
            assert!(
                matches!(result, Err(ServerError::Storage(ref e)) if e.contains("original resource")),
                "{result:?}"
            );
            assert_eq!(store.read(bob).await.unwrap().body, b"bob"[..]);
        }
        store.delete(alice, None).await.unwrap();
        store.reinstate(alice, None, &held).await.unwrap();
        let restored = store.read(alice).await.unwrap();
        assert_eq!(restored.body, b"alice"[..]);
        assert_eq!(restored.meta, original);
        store.release(&held, "urn:holder").await.unwrap();
    }

    #[tokio::test]
    async fn reinstate_requires_a_recorded_original_iri() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let iri = "https://pod.example/alice/file";
        store
            .write(iri, Bytes::from_static(b"alice"), "text/plain")
            .await
            .unwrap();
        let held = store.hold(iri, "urn:holder").await.unwrap().unwrap();
        let dir = held_dir(&held.blob_key);
        let mut legacy = store.sparq.get_meta(&dir).await.unwrap();
        legacy.etag.clear();
        store.sparq.replace_meta(&dir, legacy).await.unwrap();
        store.delete(iri, None).await.unwrap();
        let result = store.reinstate(iri, None, &held).await;
        assert!(
            matches!(result, Err(ServerError::Storage(ref e)) if e.contains("no recorded original IRI")),
            "{result:?}"
        );
        assert!(!store.exists(iri).await.unwrap());
        assert_eq!(store.holds().await.unwrap().len(), 1);
        store.release(&held, "urn:holder").await.unwrap();
        assert!(!store.blob.exists(&held.blob_key).await.unwrap());
    }

    /// A release cut short after its record went leaves the key's container: it names no bytes
    /// (so the orphan sweep may collect them), and a start's listing of the holds removes it.
    #[tokio::test]
    async fn a_holds_container_left_behind_names_no_bytes_and_goes_at_start() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let x = "https://pod.example/x";
        store
            .write(x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        let held = store.hold(x, "urn:me").await.unwrap().expect("held");
        // Only the record is withdrawn: the process stops before the container goes.
        store
            .sparq
            .delete_meta_if_empty(
                &held_record(&held.blob_key, "urn:me"),
                Some(&held_dir(&held.blob_key)),
            )
            .await
            .unwrap();
        store.count_hold(&held.blob_key, false);
        store
            .write(x, Bytes::from_static(b"two"), "text/plain")
            .await
            .unwrap();
        assert!(store.sparq.exists(&held_dir(&held.blob_key)).await.unwrap());
        assert!(!store
            .sparq
            .referenced_blob_keys()
            .await
            .unwrap()
            .contains(&held.blob_key));
        assert!(store.holds().await.unwrap().is_empty());
        assert!(!store.sparq.exists(&held_dir(&held.blob_key)).await.unwrap());
    }

    /// Two holders of the same bytes each hold them: the first to release, however late, never
    /// ends the other's hold, and the bytes go only once both have.
    #[tokio::test]
    async fn one_holders_release_never_ends_anothers_hold() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let (c, x) = ("https://pod.example/c/", "https://pod.example/c/x");
        store.write(c, Bytes::new(), "text/turtle").await.unwrap();
        store
            .create_in_container(c, x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        let a = store.hold(x, "urn:a").await.unwrap().expect("held");
        let b = store.hold(x, "urn:b").await.unwrap().expect("held");
        assert_eq!(a.blob_key, b.blob_key);
        store.delete_container_if_empty(x, Some(c)).await.unwrap();
        // The earlier holder's release comes late, after the record went.
        store.release(&a, "urn:a").await.unwrap();
        let holds: Vec<(String, String)> = store
            .holds()
            .await
            .unwrap()
            .into_iter()
            .map(|(holder, h)| (holder, h.blob_key))
            .collect();
        assert_eq!(
            holds,
            [("urn:b".to_string(), b.blob_key.clone())],
            "b's record went"
        );
        assert!(
            store.blob.exists(&b.blob_key).await.unwrap(),
            "b's hold ended"
        );
        store.reinstate(x, Some(c), &b).await.unwrap();
        assert_eq!(&store.read(x).await.unwrap().body[..], b"one");
        store.release(&b, "urn:b").await.unwrap();
        assert!(
            store.blob.exists(&b.blob_key).await.unwrap(),
            "put back, yet gone"
        );
        store
            .write(x, Bytes::from_static(b"two"), "text/plain")
            .await
            .unwrap();
        assert!(
            !store.blob.exists(&b.blob_key).await.unwrap(),
            "never released"
        );
    }

    /// A [`SparqClient`] over which another instance puts a record back on bytes just before
    /// the next reclaim decides on them.
    struct PutBackFirst {
        inner: InMemorySparqClient,
        put_back: std::sync::Mutex<Option<(String, ResourceMeta)>>,
    }

    #[async_trait]
    impl SparqClient for PutBackFirst {
        async fn fold_successor(
            &self,
            iri: &str,
            previous_key: &str,
        ) -> Result<Option<String>, SparqError> {
            self.inner.fold_successor(iri, previous_key).await
        }

        async fn fold_appends(
            &self,
            iri: &str,
            expected: &ResourceMeta,
            blob_key: &str,
        ) -> Result<bool, SparqError> {
            self.inner.fold_appends(iri, expected, blob_key).await
        }

        async fn publish_append(
            &self,
            iri: &str,
            key: &str,
            blob_key: &str,
        ) -> Result<(), SparqError> {
            self.inner.publish_append(iri, key, blob_key).await
        }

        fn lifecycle(&self) -> std::sync::Arc<Lifecycle> {
            self.inner.lifecycle()
        }

        fn call_timeout(&self) -> std::time::Duration {
            self.inner.call_timeout()
        }

        fn raises_markers(&self) -> bool {
            self.inner.raises_markers()
        }

        async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
            self.inner.raise_marker(iri, value).await
        }

        async fn reset_marker(
            &self,
            iri: &str,
            value: i64,
            lease: &crate::store::LifecycleGuard,
        ) -> Result<(), SparqError> {
            self.inner.reset_marker(iri, value, lease).await
        }

        async fn fence(&self, fence: &crate::store::Fence) -> Result<(), SparqError> {
            self.inner.fence(fence).await
        }

        async fn delete_resource(
            &self,
            iri: &str,
            parent: Option<&str>,
        ) -> Result<Option<String>, SparqError> {
            self.inner.delete_resource(iri, parent).await
        }

        async fn list_children_within(
            &self,
            container: &str,
            max_bytes: usize,
        ) -> Result<Option<Vec<String>>, SparqError> {
            self.inner.list_children_within(container, max_bytes).await
        }

        async fn read_plan(
            &self,
            target: &str,
            acl_candidates: &[String],
        ) -> Result<crate::store::ReadPlan, SparqError> {
            self.inner.read_plan(target, acl_candidates).await
        }

        fn exclusive(&self) -> Result<(), SparqError> {
            self.inner.exclusive()
        }
        async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
            self.inner.get_meta(iri).await
        }
        async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
            self.inner.put_meta(iri, meta).await
        }
        async fn replace_meta(
            &self,
            iri: &str,
            meta: ResourceMeta,
        ) -> Result<Option<ResourceMeta>, SparqError> {
            self.inner.replace_meta(iri, meta).await
        }
        async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
            self.inner.exists(iri).await
        }
        async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
            // Another instance puts a record back on the bytes just before this reclaim decides.
            let put_back = self.put_back.lock().unwrap().take();
            if let Some((iri, meta)) = put_back {
                self.inner.put_meta(&iri, meta).await?;
            }
            self.inner.begin_reclaim(blob_key).await
        }
        async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
            self.inner.end_reclaim(blob_key).await
        }
        async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
            self.inner.reclaiming().await
        }
        async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
            self.inner.delete_meta(iri).await
        }
        async fn delete_meta_if_empty(
            &self,
            iri: &str,
            parent: Option<&str>,
        ) -> Result<DeleteOutcome, SparqError> {
            self.inner.delete_meta_if_empty(iri, parent).await
        }
        async fn create_child(
            &self,
            container: &str,
            child: &str,
            meta: ResourceMeta,
        ) -> Result<(), SparqError> {
            self.inner.create_child(container, child, meta).await
        }
        async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
            self.inner.remove_child(container, child).await
        }
        async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
            self.inner.list_children(container).await
        }
        async fn referenced_blob_keys(
            &self,
        ) -> Result<std::collections::HashSet<String>, SparqError> {
            self.inner.referenced_blob_keys().await
        }
    }

    /// Loop review: a release read the record, then another holder put it back on the bytes
    /// and released, then the first deleted them. The decision to reclaim is now one atomic
    /// step of the index, so a record put back up to that step keeps them.
    #[tokio::test]
    async fn bytes_put_back_up_to_the_reclaim_stay() {
        let store = CompositeStore::new(
            PutBackFirst {
                inner: InMemorySparqClient::new(),
                put_back: Default::default(),
            },
            InMemoryBlobStore::new(),
        );
        let x = "https://pod.example/x";
        store
            .write(x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        let held = store.hold(x, "urn:a").await.unwrap().expect("held");
        store.delete(x, None).await.unwrap();
        *store.sparq.put_back.lock().unwrap() = Some((x.to_string(), held.clone()));
        store.release(&held, "urn:a").await.unwrap();
        assert_eq!(&store.read(x).await.unwrap().body[..], b"one");
        assert!(store.sparq.reclaiming().await.unwrap().is_empty());
    }

    /// Bytes are named as being reclaimed only while no record names them, a hold's included;
    /// a reclaim a stop cut short, once named, is finished at start.
    #[tokio::test]
    async fn a_reclaim_is_named_only_on_unnamed_bytes_and_finished_at_start() {
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let x = "https://pod.example/x";
        let first = store
            .write(x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        assert!(!store.sparq.begin_reclaim(&first.blob_key).await.unwrap());
        let held = store.hold(x, "urn:a").await.unwrap().expect("held");
        // Removed from the index alone, as a write would, the hold still names the bytes.
        store.sparq.delete_meta(x).await.unwrap();
        assert!(!store.sparq.begin_reclaim(&held.blob_key).await.unwrap());
        // The hold's record withdrawn and the process stopped before reclaiming:
        store
            .sparq
            .delete_meta_if_empty(
                &held_record(&held.blob_key, "urn:a"),
                Some(&held_dir(&held.blob_key)),
            )
            .await
            .unwrap();
        assert!(store.sparq.begin_reclaim(&held.blob_key).await.unwrap());
        assert!(store.blob.exists(&held.blob_key).await.unwrap());
        store.finish_reclaims().await.unwrap();
        assert!(!store.blob.exists(&held.blob_key).await.unwrap());
        assert!(store.sparq.reclaiming().await.unwrap().is_empty());
    }

    /// One backend shared by several stores, as several processes share one.
    struct Shared<T>(std::sync::Arc<T>);

    impl<T> Clone for Shared<T> {
        fn clone(&self) -> Self {
            Self(self.0.clone())
        }
    }

    #[async_trait]
    impl<T: SparqClient> SparqClient for Shared<T> {
        async fn fold_successor(
            &self,
            iri: &str,
            previous_key: &str,
        ) -> Result<Option<String>, SparqError> {
            self.0.fold_successor(iri, previous_key).await
        }

        async fn begin_reclaim_with_appends(&self, key: &str) -> Result<(bool, bool), SparqError> {
            self.0.begin_reclaim_with_appends(key).await
        }

        async fn fold_appends(
            &self,
            iri: &str,
            expected: &ResourceMeta,
            blob_key: &str,
        ) -> Result<bool, SparqError> {
            self.0.fold_appends(iri, expected, blob_key).await
        }

        async fn publish_append(
            &self,
            iri: &str,
            key: &str,
            blob_key: &str,
        ) -> Result<(), SparqError> {
            self.0.publish_append(iri, key, blob_key).await
        }

        fn lifecycle(&self) -> std::sync::Arc<Lifecycle> {
            self.0.lifecycle()
        }

        fn call_timeout(&self) -> std::time::Duration {
            self.0.call_timeout()
        }

        fn raises_markers(&self) -> bool {
            self.0.raises_markers()
        }

        async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
            self.0.raise_marker(iri, value).await
        }

        async fn fence(&self, fence: &crate::store::Fence) -> Result<(), SparqError> {
            self.0.fence(fence).await
        }

        async fn list_children_within(
            &self,
            container: &str,
            max_bytes: usize,
        ) -> Result<Option<Vec<String>>, SparqError> {
            self.0.list_children_within(container, max_bytes).await
        }

        async fn read_plan(
            &self,
            target: &str,
            acl_candidates: &[String],
        ) -> Result<crate::store::ReadPlan, SparqError> {
            self.0.read_plan(target, acl_candidates).await
        }

        async fn reset_marker(
            &self,
            iri: &str,
            value: i64,
            lease: &crate::store::LifecycleGuard,
        ) -> Result<(), SparqError> {
            self.0.reset_marker(iri, value, lease).await
        }
        async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
            self.0.get_meta(iri).await
        }
        async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
            self.0.put_meta(iri, meta).await
        }
        async fn replace_meta(
            &self,
            iri: &str,
            meta: ResourceMeta,
        ) -> Result<Option<ResourceMeta>, SparqError> {
            self.0.replace_meta(iri, meta).await
        }
        async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
            self.0.exists(iri).await
        }
        fn exclusive(&self) -> Result<(), SparqError> {
            self.0.exclusive()
        }
        async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
            self.0.begin_reclaim(blob_key).await
        }
        async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
            self.0.end_reclaim(blob_key).await
        }
        async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
            self.0.reclaiming().await
        }
        async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
            self.0.delete_meta(iri).await
        }
        async fn delete_resource(
            &self,
            iri: &str,
            parent: Option<&str>,
        ) -> Result<Option<String>, SparqError> {
            self.0.delete_resource(iri, parent).await
        }
        async fn delete_meta_if_empty(
            &self,
            iri: &str,
            parent: Option<&str>,
        ) -> Result<DeleteOutcome, SparqError> {
            self.0.delete_meta_if_empty(iri, parent).await
        }
        async fn delete_with_rules(
            &self,
            iri: &str,
            parent: Option<&str>,
            rules: &str,
        ) -> Result<(DeleteOutcome, Vec<String>), SparqError> {
            self.0.delete_with_rules(iri, parent, rules).await
        }
        async fn create_child(
            &self,
            container: &str,
            child: &str,
            meta: ResourceMeta,
        ) -> Result<(), SparqError> {
            self.0.create_child(container, child, meta).await
        }
        async fn replace_child(
            &self,
            container: &str,
            child: &str,
            meta: ResourceMeta,
        ) -> Result<Option<ResourceMeta>, SparqError> {
            self.0.replace_child(container, child, meta).await
        }
        async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
            self.0.remove_child(container, child).await
        }
        async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
            self.0.list_children(container).await
        }
        async fn referenced_blob_keys(
            &self,
        ) -> Result<std::collections::HashSet<String>, SparqError> {
            self.0.referenced_blob_keys().await
        }
    }

    #[async_trait]
    impl<T: BlobStore> BlobStore for Shared<T> {
        fn requires_envelope(&self) -> bool {
            self.0.requires_envelope()
        }
        async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
            self.0.get(key).await
        }
        async fn get_scoped(&self, scope: &BlobScope, key: &str) -> Result<Bytes, BlobError> {
            self.0.get_scoped(scope, key).await
        }
        async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
            self.0.put(key, body).await
        }
        async fn put_scoped(
            &self,
            scope: &BlobScope,
            key: &str,
            body: Bytes,
        ) -> Result<(), BlobError> {
            self.0.put_scoped(scope, key, body).await
        }
        async fn exists(&self, key: &str) -> Result<bool, BlobError> {
            self.0.exists(key).await
        }
        async fn delete(&self, key: &str) -> Result<(), BlobError> {
            self.0.delete(key).await
        }
        async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
            self.0.list().await
        }
        async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
            self.0.delete_if_unchanged(key, generation).await
        }
    }

    /// A hold taken through one instance keeps the bytes from a reclaim through another over the
    /// same backends: whether bytes are held is asked of the index, not of the instance.
    #[tokio::test]
    async fn a_hold_through_one_instance_keeps_bytes_from_another() {
        let (sparq, blob) = (
            std::sync::Arc::new(InMemorySparqClient::new()),
            std::sync::Arc::new(InMemoryBlobStore::new()),
        );
        let one = CompositeStore::new(Shared(sparq.clone()), Shared(blob.clone()));
        let two = CompositeStore::new(Shared(sparq), Shared(blob.clone()));
        let (c, x) = ("https://pod.example/c/", "https://pod.example/c/x");
        one.write(c, Bytes::new(), "text/turtle").await.unwrap();
        one.create_in_container(c, x, Bytes::from_static(b"one"), "text/plain")
            .await
            .unwrap();
        let held = one.hold(x, "urn:a").await.unwrap().expect("held");
        // Rewritten through the other instance, which reclaims what it replaced.
        two.write(x, Bytes::from_static(b"two"), "text/plain")
            .await
            .unwrap();
        assert!(
            blob.exists(&held.blob_key).await.unwrap(),
            "reclaimed while held"
        );
        one.release(&held, "urn:a").await.unwrap();
        assert!(!blob.exists(&held.blob_key).await.unwrap());
    }

    /// An index whose detaching steps fail with the error set for each (taken when it is used),
    /// every other call answered by a working in-memory index.
    struct FailsDetaching {
        inner: InMemorySparqClient,
        on_remove_child: std::sync::Mutex<Option<SparqError>>,
        on_delete_meta: std::sync::Mutex<Option<SparqError>>,
        on_delete_meta_if_empty: std::sync::Mutex<Option<SparqError>>,
    }

    impl FailsDetaching {
        fn new() -> Self {
            Self {
                inner: InMemorySparqClient::new(),
                on_remove_child: std::sync::Mutex::new(None),
                on_delete_meta: std::sync::Mutex::new(None),
                on_delete_meta_if_empty: std::sync::Mutex::new(None),
            }
        }
    }

    #[async_trait]
    impl SparqClient for FailsDetaching {
        async fn fold_successor(
            &self,
            iri: &str,
            previous_key: &str,
        ) -> Result<Option<String>, SparqError> {
            self.inner.fold_successor(iri, previous_key).await
        }

        async fn fold_appends(
            &self,
            iri: &str,
            expected: &ResourceMeta,
            blob_key: &str,
        ) -> Result<bool, SparqError> {
            self.inner.fold_appends(iri, expected, blob_key).await
        }

        async fn publish_append(
            &self,
            iri: &str,
            key: &str,
            blob_key: &str,
        ) -> Result<(), SparqError> {
            self.inner.publish_append(iri, key, blob_key).await
        }

        fn lifecycle(&self) -> std::sync::Arc<Lifecycle> {
            self.inner.lifecycle()
        }

        // Keep the default delete_resource so detach/delete fault injection is observed.
        async fn replace_meta(
            &self,
            iri: &str,
            meta: ResourceMeta,
        ) -> Result<Option<ResourceMeta>, SparqError> {
            self.inner.replace_meta(iri, meta).await
        }

        async fn read_plan(
            &self,
            target: &str,
            acl_candidates: &[String],
        ) -> Result<crate::store::ReadPlan, SparqError> {
            self.inner.read_plan(target, acl_candidates).await
        }

        fn call_timeout(&self) -> std::time::Duration {
            self.inner.call_timeout()
        }

        fn raises_markers(&self) -> bool {
            self.inner.raises_markers()
        }

        async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
            self.inner.raise_marker(iri, value).await
        }

        async fn reset_marker(
            &self,
            iri: &str,
            value: i64,
            lease: &crate::store::LifecycleGuard,
        ) -> Result<(), SparqError> {
            self.inner.reset_marker(iri, value, lease).await
        }

        async fn fence(&self, fence: &crate::store::Fence) -> Result<(), SparqError> {
            self.inner.fence(fence).await
        }

        async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
            self.inner.begin_reclaim(blob_key).await
        }

        async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
            self.inner.end_reclaim(blob_key).await
        }

        async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
            self.inner.reclaiming().await
        }

        async fn list_children_within(
            &self,
            container: &str,
            max_bytes: usize,
        ) -> Result<Option<Vec<String>>, SparqError> {
            self.inner.list_children_within(container, max_bytes).await
        }

        fn exclusive(&self) -> Result<(), SparqError> {
            self.inner.exclusive()
        }
        async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
            self.inner.get_meta(iri).await
        }
        async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
            self.inner.put_meta(iri, meta).await
        }
        async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
            self.inner.exists(iri).await
        }
        async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
            let set = self.on_delete_meta.lock().unwrap().take();
            match set {
                Some(e) => Err(e),
                None => self.inner.delete_meta(iri).await,
            }
        }
        async fn delete_meta_if_empty(
            &self,
            iri: &str,
            parent: Option<&str>,
        ) -> Result<crate::store::sparq::DeleteOutcome, SparqError> {
            let set = self.on_delete_meta_if_empty.lock().unwrap().take();
            match set {
                Some(e) => Err(e),
                None => self.inner.delete_meta_if_empty(iri, parent).await,
            }
        }
        async fn create_child(
            &self,
            container: &str,
            child: &str,
            meta: ResourceMeta,
        ) -> Result<(), SparqError> {
            self.inner.create_child(container, child, meta).await
        }
        async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
            let set = self.on_remove_child.lock().unwrap().take();
            match set {
                Some(e) => Err(e),
                None => self.inner.remove_child(container, child).await,
            }
        }
        async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
            self.inner.list_children(container).await
        }
        async fn referenced_blob_keys(
            &self,
        ) -> Result<std::collections::HashSet<String>, SparqError> {
            self.inner.referenced_blob_keys().await
        }
    }

    /// A delete whose detach or record step fails reports the failure as what it was, as the
    /// metadata read that precedes them does: a refused admission stays `InsufficientStorage`,
    /// and a write that failed unsettled keeps its fence, so the caller can settle it.
    #[tokio::test]
    async fn a_delete_reports_each_failure_as_what_it_was() {
        let container = "https://pod.example/c/";
        let child = "https://pod.example/c/note";
        let build = || async {
            let store = CompositeStore::new(FailsDetaching::new(), InMemoryBlobStore::new());
            store
                .write(container, Bytes::from_static(b""), "text/turtle")
                .await
                .expect("mint container");
            store
                .create_in_container(container, child, Bytes::from_static(b"x"), "text/turtle")
                .await
                .expect("add child");
            store
        };
        // A refused admission stays one.
        let store = build().await;
        *store.sparq.on_remove_child.lock().unwrap() = Some(SparqError::QuotaExceeded);
        let r = store.delete(child, Some(container)).await;
        assert!(matches!(r, Err(ServerError::InsufficientStorage)), "{r:?}");
        // A write that failed unsettled keeps its fence, so the caller can settle it.
        let store = build().await;
        *store.sparq.on_delete_meta.lock().unwrap() = Some(SparqError::Unsettled {
            detail: "the update timed out".into(),
            fence: Fence::new("n1".to_string(), vec![child.to_string()]),
        });
        let r = store.delete(child, Some(container)).await;
        match r {
            Err(ServerError::Unsettled { fence, .. }) => assert_eq!(fence.nonce(), "n1"),
            other => panic!("{:?}", other),
        }
    }

    /// The atomic removal (`delete_container_if_empty`) reports its index step's failure as
    /// what it was, as `delete` does: a refused admission stays `InsufficientStorage`, a write
    /// that failed unsettled keeps its fence, and the resource is left in place either way.
    #[tokio::test]
    async fn an_atomic_removal_reports_each_failure_as_what_it_was() {
        let container = "https://pod.example/c/";
        let child = "https://pod.example/c/note";
        let store = CompositeStore::new(FailsDetaching::new(), InMemoryBlobStore::new());
        store
            .write(container, Bytes::from_static(b""), "text/turtle")
            .await
            .expect("mint container");
        store
            .create_in_container(container, child, Bytes::from_static(b"x"), "text/turtle")
            .await
            .expect("add child");
        *store.sparq.on_delete_meta_if_empty.lock().unwrap() = Some(SparqError::QuotaExceeded);
        let r = store
            .delete_container_if_empty(child, Some(container))
            .await;
        assert!(matches!(r, Err(ServerError::InsufficientStorage)), "{r:?}");
        *store.sparq.on_delete_meta_if_empty.lock().unwrap() = Some(SparqError::Unsettled {
            detail: "the update timed out".into(),
            fence: Fence::new("n2".to_string(), vec![child.to_string()]),
        });
        let r = store
            .delete_container_if_empty(child, Some(container))
            .await;
        match r {
            Err(ServerError::Unsettled { fence, .. }) => assert_eq!(fence.nonce(), "n2"),
            other => panic!("{:?}", other),
        }
        assert!(store.exists(child).await.unwrap());
        let r = store
            .delete_container_if_empty(child, Some(container))
            .await;
        assert!(matches!(r, Ok(DeleteOutcome::Deleted)), "{r:?}");
    }

    #[test]
    fn validated_child_iri_accepts_valid_rejects_malformed() {
        // The fail-closed gate (bead wg3): full RFC-3987 validation. A valid IRI parses (and exposes
        // both the string + the NamedNode without a re-parse); a malformed one returns None so the
        // caller omits it rather than letting it flow unchecked.
        let v = ValidatedChildIri::parse("https://pod.example/c/item-0042")
            .expect("a valid http IRI must parse");
        assert_eq!(v.as_str(), "https://pod.example/c/item-0042");
        assert_eq!(
            v.as_named_node().as_str(),
            "https://pod.example/c/item-0042"
        );
        assert_eq!(
            v.clone().into_named_node(),
            NamedNode::new_unchecked("https://pod.example/c/item-0042")
        );

        // Malformed / injected forms RFC-3987 forbids in an IRI ⇒ None (fail-closed).
        for bad in [
            "",                              // empty
            "not an iri",                    // spaces
            "https://pod.example/c/a b",     // embedded space
            "https://pod.example/c/a\nb",    // control (newline)
            "https://pod.example/c/<a>",     // angle brackets (would corrupt a term)
            "https://pod.example/c/a\u{7f}", // DEL control
            "https://pod.example/c/a`b",     // backtick delimiter
        ] {
            assert!(
                ValidatedChildIri::parse(bad).is_none(),
                "malformed child IRI {bad:?} must be rejected (parse ⇒ None)"
            );
        }
    }

    #[test]
    fn composite_list_children_returns_validated_iris() {
        // The Store boundary yields RFC-3987-validated children. Written through the authoritative path,
        // then listed back — each child is a ValidatedChildIri whose string matches what was stored.
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let container = "https://pod.example/c/";
        let child = "https://pod.example/c/note1";
        tokio_test_block_on(async {
            store
                .write(container, Bytes::from_static(b""), "text/turtle")
                .await
                .expect("mint container");
            store
                .create_in_container(container, child, Bytes::from_static(b"x"), "text/turtle")
                .await
                .expect("add child");
            let kids = store.list_children(container).await.expect("list");
            assert_eq!(
                kids.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                vec![child],
                "list_children returns the child as a validated IRI"
            );
        });
    }

    #[test]
    fn mint_blob_key_is_unique_per_call_for_the_same_iri() {
        // The ROOT-fix unit invariant: minting a key for the SAME IRI twice yields DIFFERENT keys (no
        // deterministic reuse). A handful of repeats makes a chance collision of the 128-bit random
        // suffix astronomically unlikely, so a single `assert_ne!` is enough; we mint a batch and assert
        // all-distinct to be thorough. MUTATION-CHECK: revert to the old deterministic `iri.replace(...)`
        // and every minted key is identical ⇒ this fails.
        let iri = "https://pod.example/alice/data";
        let mut keys: Vec<String> = (0..32)
            .map(|_| S::mint_blob_key(iri, false).expect("the OS RNG must be available in tests"))
            .collect();
        let total = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys.len(),
            total,
            "every mint for the same IRI must be unique (the deterministic-key reuse is gone)"
        );
    }

    #[test]
    fn mint_blob_key_has_an_opaque_versioned_format() {
        for (iri, pooled) in [
            (
                "https://pod.example/alice/private-report?secret=yes#section",
                false,
            ),
            ("https://pod.example/.lws/subscriptions/private-topic", true),
        ] {
            let key = S::mint_blob_key(iri, false).expect("OS RNG available");
            let (_, actual_pooled) = sparq_lws_blob_key::parse(&key).expect("canonical blob key");
            assert_eq!(actual_pooled, pooled);
            for part in [
                "https",
                "pod.example",
                "alice",
                "private",
                "secret",
                "section",
                "subscriptions",
            ] {
                assert!(!key.contains(part), "resource information in blob key");
            }
        }
    }

    #[test]
    fn mint_blob_key_is_fallible_and_succeeds_on_a_working_os_rng() {
        let result: Result<String, ServerError> =
            S::mint_blob_key("https://pod.example/alice/data", false);
        let key = result.expect("the OS RNG must be available in tests");
        assert_eq!(sparq_lws_blob_key::parse(&key), Some((key.as_str(), false)));
    }

    #[test]
    fn write_persists_an_opaque_blob_pointer() {
        let iri = "https://pod.example/alice/private-report";
        let store = S::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        tokio_test_block_on(async {
            let meta = store
                .write(iri, Bytes::from_static(b"body"), "text/turtle")
                .await
                .expect("write with a working RNG");
            assert_eq!(
                sparq_lws_blob_key::parse(&meta.blob_key),
                Some((meta.blob_key.as_str(), false))
            );
            for part in ["https", "pod.example", "alice", "private-report"] {
                assert!(!meta.blob_key.contains(part));
            }
            assert_eq!(
                store.read(iri).await.unwrap().body,
                Bytes::from_static(b"body")
            );
        });
    }

    /// A tiny single-thread block-on so the test above can drive the async `Store` API without pulling in
    /// the `#[tokio::test]` macro for this otherwise-synchronous module.
    fn tokio_test_block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime")
            .block_on(f)
    }
    /// Every raw mutator refuses either marker operand before touching its backend.
    async fn check_raw_mutators_refuse_a_marker(client: &impl SparqClient, retains_history: bool) {
        let refused = |r: Result<(), SparqError>| {
            assert!(
                matches!(r, Err(SparqError::Backend(ref e))
                    if e == "service markers require the lifecycle lease"),
                "{r:?}"
            );
        };
        let mut records: Vec<_> = [
            "https://pod.example",
            "https://pod.example/alice",
            "https://pod.example/teams/alice",
        ]
        .into_iter()
        .map(|root| {
            let container = format!("{root}{SERVICE_POOL_PATH}");
            let marker = format!("{container}{SERVICE_MARKER_FRAGMENT}");
            (container, marker)
        })
        .collect();
        records.push((MARKER_CONTAINER.into(), sparql::WRITER_EPOCH.into()));
        for (container, marker) in records {
            refused(client.put_meta(&marker, lower()).await);
            refused(client.replace_meta(&marker, lower()).await.map(|_| ()));
            refused(client.delete_meta(&marker).await);
            for (iri, parent) in [(&marker, None), (&container, Some(marker.as_str()))] {
                refused(client.delete_meta_if_empty(iri, parent).await.map(|_| ()));
                refused(client.delete_resource(iri, parent).await.map(|_| ()));
            }
            for (iri, rules) in [(&marker, &container), (&container, &marker)] {
                refused(client.delete_with_rules(iri, None, rules).await.map(|_| ()));
            }
            for (container, child) in [(&marker, &container), (&container, &marker)] {
                refused(client.create_child(container, child, lower()).await);
                refused(
                    client
                        .replace_child(container, child, lower())
                        .await
                        .map(|_| ()),
                );
                refused(client.remove_child(container, child).await);
            }
            if retains_history {
                let ordinary = "https://pod.example/doc";
                for (iri, member) in [(marker.as_str(), ordinary), (ordinary, marker.as_str())] {
                    refused(
                        client
                            .replace_meta_retaining(
                                iri,
                                lower(),
                                member,
                                history::VersionFields {
                                    original: ordinary.into(),
                                    max_versions: 2,
                                },
                            )
                            .await
                            .map(|_| ()),
                    );
                }
                for (iri, parent, member) in [
                    (marker.as_str(), ordinary, ordinary),
                    (ordinary, marker.as_str(), ordinary),
                    (ordinary, ordinary, marker.as_str()),
                ] {
                    refused(
                        client
                            .move_to_trash(
                                iri,
                                Some(parent),
                                member,
                                history::TrashFields {
                                    original: ordinary.into(),
                                    trashed_at: std::time::SystemTime::UNIX_EPOCH,
                                    deleted_by: None,
                                    deleter_could_read: false,
                                    rules: None,
                                },
                            )
                            .await,
                    );
                    refused(client.restore_from_trash(iri, parent, member).await);
                }
                for (iri, parent) in [(marker.as_str(), ordinary), (ordinary, marker.as_str())] {
                    refused(
                        client
                            .delete_resource_retiring(iri, Some(parent))
                            .await
                            .map(|_| ()),
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn generic_store_writes_refuse_the_writer_epoch_record() {
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        assert!(matches!(
            store
                .write(sparql::WRITER_EPOCH, Bytes::new(), "text/plain")
                .await,
            Err(ServerError::Forbidden)
        ));
        assert!(store.blob.list().await.unwrap().is_empty());
        assert!(!store.sparq.exists(sparql::WRITER_EPOCH).await.unwrap());
    }

    #[tokio::test]
    async fn raw_mutators_refuse_a_marker_in_memory() {
        let client = InMemorySparqClient::new();
        client.raise_marker(MARKER, 7).await.unwrap();
        check_raw_mutators_refuse_a_marker(&client, true).await;
        assert_eq!(client.get_meta(MARKER).await.unwrap().etag, "7");
        let lease = client.lifecycle().acquire().unwrap();
        client.reset_marker(MARKER, 2, &lease).await.unwrap();
        assert_eq!(client.get_meta(MARKER).await.unwrap().etag, "2");
    }

    #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn raw_mutators_refuse_a_marker_embedded() {
        let client = EmbeddedSparqClient::in_memory().unwrap();
        client.raise_marker(MARKER, 7).await.unwrap();
        let before = client.engine_round_trips();
        check_raw_mutators_refuse_a_marker(&client, true).await;
        assert_eq!(
            client.engine_round_trips(),
            before,
            "refusal reached the engine"
        );
        assert_eq!(client.get_meta(MARKER).await.unwrap().etag, "7");
        let lease = client.lifecycle().acquire().unwrap();
        client.reset_marker(MARKER, 2, &lease).await.unwrap();
        assert_eq!(client.get_meta(MARKER).await.unwrap().etag, "2");
    }

    #[cfg(all(feature = "http-sparq", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn raw_mutators_refuse_a_marker_http() {
        // A backend that cannot be reached: only the fixed local refusal may answer.
        let client = HttpSparqClient::new("http://127.0.0.1:1/sparql");
        check_raw_mutators_refuse_a_marker(&client, false).await;
    }

    #[tokio::test]
    async fn a_shared_client_forwards_a_marker_reset() {
        let client = Shared(std::sync::Arc::new(InMemorySparqClient::new()));
        let lease = client.lifecycle().acquire().unwrap();
        client.0.raise_marker(MARKER, 42).await.unwrap();
        client.reset_marker(MARKER, 2, &lease).await.unwrap();
        assert_eq!(client.get_meta(MARKER).await.unwrap().etag, "2");
    }

    async fn check_composites_share_backend_lease<C: SparqClient + Clone + 'static>(client: C) {
        let counters = std::sync::Arc::new(BackendCounters::default());
        let store = CompositeStore::new(
            CountingSparqClient::new(client.clone(), counters.clone()),
            CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
        );
        let mut second_store = CompositeStore::new(
            CountingSparqClient::new(client, counters.clone()),
            CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
        );
        second_store.blob = store.blob.clone();
        let resource = "https://pod.example/alice/shared";
        store
            .write(resource, Bytes::from_static(b"shared"), "text/plain")
            .await
            .unwrap();
        assert_eq!(second_store.read(resource).await.unwrap().body, "shared");
        let mut cfg = crate::lws::LwsConfig::new("https://pod.example/alice");
        cfg.open = true;
        let first = crate::lws::LwsState::new(store.clone(), cfg.clone())
            .await
            .unwrap();
        first.notify.pause_sweeper();
        counters.take_methods();
        let second = crate::lws::LwsState::new(second_store.clone(), cfg.clone());
        tokio::pin!(second);
        let refused =
            std::future::poll_fn(|cx| match std::future::Future::poll(second.as_mut(), cx) {
                std::task::Poll::Ready(result) => std::task::Poll::Ready(result.err()),
                std::task::Poll::Pending => panic!("a second state must be refused before I/O"),
            })
            .await;
        assert_eq!(
            refused.as_deref(),
            Some("another LWS service is running over this store")
        );
        assert!(counters.take_methods().is_empty());
        drop(first);
        store
            .lifecycle()
            .wait_for_release("check_composites_share_backend_lease")
            .await;
        let replacement = crate::lws::LwsState::new(second_store, cfg).await.unwrap();
        replacement.notify.pause_sweeper();
        assert_eq!(
            replacement.store.read(resource).await.unwrap().body,
            "shared"
        );
        drop(replacement);
        store
            .lifecycle()
            .wait_for_release("check_composites_share_backend_lease replacement")
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn composites_share_in_memory_backend_lease() {
        check_composites_share_backend_lease(InMemorySparqClient::new()).await;
    }

    #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
    #[tokio::test(start_paused = true)]
    async fn composites_share_embedded_backend_lease() {
        let dir = std::env::temp_dir().join(format!(
            "lws-backend-lease-{}",
            S::mint_blob_key("lease", false).unwrap()
        ));
        let client = EmbeddedSparqClient::open_or_create(&dir.join("index")).unwrap();
        check_composites_share_backend_lease(client).await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    async fn check_marker_reset_uses_backend_lease<C: SparqClient + 'static>(client: C) {
        let store = CompositeStore::new(client, InMemoryBlobStore::new());
        let mut cfg = crate::lws::LwsConfig::new("https://pod.example");
        cfg.open = true;
        let other = crate::lws::LwsState::new(
            CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new()),
            cfg.clone(),
        )
        .await
        .unwrap();
        let state = crate::lws::LwsState::new(store.clone(), cfg).await.unwrap();
        let foreign = other.notify.lease().unwrap();
        let marker = "https://pod.example/alice/.lws/subscriptions/#high-water";
        store.raise_marker(marker, 7).await.unwrap();
        assert!(matches!(
            store.reset_marker(marker, 2, foreign).await,
            Err(ServerError::Forbidden)
        ));
        assert!(matches!(store.sparq.reset_marker(marker, 2, foreign).await,
            Err(SparqError::Backend(ref message))
                if message == "marker reset requires this backend's lifecycle lease"));
        assert_eq!(store.sparq.get_meta(marker).await.unwrap().etag, "7");
        store
            .reset_marker(marker, 2, state.notify.lease().unwrap())
            .await
            .unwrap();
        assert_eq!(store.sparq.get_meta(marker).await.unwrap().etag, "2");
    }

    #[tokio::test]
    async fn marker_reset_uses_in_memory_backend_lease() {
        check_marker_reset_uses_backend_lease(InMemorySparqClient::new()).await;
    }

    #[cfg(all(feature = "embedded-sparq", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn marker_reset_uses_embedded_backend_lease() {
        check_marker_reset_uses_backend_lease(EmbeddedSparqClient::in_memory().unwrap()).await;
    }

    #[cfg(all(feature = "http-sparq", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn marker_reset_uses_http_backend_lease() {
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().route(
            "/sparql",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
                let sent = sent.clone();
                async move {
                    use axum::response::IntoResponse;
                    let query =
                        headers[axum::http::header::CONTENT_TYPE] == "application/sparql-query";
                    sent.send((headers, body)).unwrap();
                    if query {
                        axum::Json(serde_json::json!({"boolean": true})).into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client =
            HttpSparqClient::new(format!("http://{}/sparql", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let other = InMemorySparqClient::new();
        let foreign = other.lifecycle().acquire().unwrap();
        assert!(matches!(client.reset_marker(MARKER, 2, &foreign).await,
            Err(SparqError::Backend(ref message))
                if message == "marker reset requires this backend's lifecycle lease"));
        assert!(received.try_recv().is_err());
        let lease = client.lifecycle().acquire().unwrap();
        client
            .clone()
            .reset_marker(MARKER, 2, &lease)
            .await
            .unwrap();
        let (headers, update) = received.try_recv().unwrap();
        assert_eq!(
            headers[axum::http::header::CONTENT_TYPE],
            "application/sparql-update"
        );
        assert!(update.contains("https://pod.example/.lws/subscriptions/#high-water"));
        assert!(update.contains("\"2\""));
        let (headers, confirm) = received.try_recv().unwrap();
        assert_eq!(
            headers[axum::http::header::CONTENT_TYPE],
            "application/sparql-query"
        );
        assert!(confirm.starts_with("ASK"));
        assert!(confirm.contains("deleteMarker"));
        let (headers, cleanup) = received.try_recv().unwrap();
        assert_eq!(
            headers[axum::http::header::CONTENT_TYPE],
            "application/sparql-update"
        );
        assert!(cleanup.starts_with("DELETE"));
        assert!(cleanup.contains("deleteMarker"));
        assert!(received.try_recv().is_err());
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn two_states_over_one_composite_store_are_refused() {
        let counters = std::sync::Arc::new(BackendCounters::default());
        let store = CompositeStore::new(
            CountingSparqClient::new(InMemorySparqClient::new(), counters.clone()),
            CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
        );
        let mut cfg = crate::lws::LwsConfig::new("https://pod.example");
        cfg.open = true;
        let first = crate::lws::LwsState::new(store.clone(), cfg.clone())
            .await
            .unwrap();
        first.notify.pause_sweeper();
        counters.take_methods();
        let second = crate::lws::LwsState::new(store.clone(), cfg.clone());
        tokio::pin!(second);
        assert!(
            std::future::poll_fn(|cx| match std::future::Future::poll(second.as_mut(), cx) {
                std::task::Poll::Ready(result) => std::task::Poll::Ready(result),
                std::task::Poll::Pending => panic!("a second state must be refused before any I/O"),
            })
            .await
            .is_err()
        );
        assert!(counters.take_methods().is_empty());
        drop(first);
        store
            .lifecycle()
            .wait_for_release("two_states_over_one_composite_store_are_refused")
            .await;
        assert!(crate::lws::LwsState::new(store, cfg).await.is_ok());
    }
}
