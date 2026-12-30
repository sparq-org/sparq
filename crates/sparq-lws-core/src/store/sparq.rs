// AUTHORED-BY Claude Opus 4.8
//! The SPARQ client seam — the **authoritative** source for RDF data, metadata, and containment.
//!
//! Per the maintainer's directive, SPARQ (queried over its HTTP API) is the system of record for the
//! resource graph and its metadata (existence, content type, the `s3Key` byte-pointer). Read paths
//! consult SPARQ, **not** an S3 LIST/HEAD (the same "QLever/SPARQ is the source of truth" invariant
//! as the production server). This module defines the [`SparqClient`] trait + an in-memory test impl.
//!
//! M2: the live HTTP client (a SPARQL Query/Update client over SPARQ's endpoint, with the bearer
//! gating SPARQ requires for UPDATE) plugs in behind this trait. It needs a running SPARQ instance,
//! so it is exercised by an integration test, not the M1 unit tests.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use async_trait::async_trait;

use super::history::{TrashEntry, TrashFields, VersionEntry, VersionFields};
use super::InMemoryStoreLimits;
use crate::authz::mode::acl_of;

/// The authoritative metadata SPARQ holds for a resource (the index record, not the bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceMeta {
    /// The RDF content type the resource was stored as (e.g. `text/turtle`).
    pub content_type: String,
    /// The opaque blob-store key the bytes live under (the `pss:s3Key` pointer).
    pub blob_key: String,
    /// An opaque entity tag for conditional requests. M2: derived from the SPARQ index state.
    pub etag: String,
    /// Append sequence for a metadata snapshot. CompositeStore publishes it with
    /// the insert record; an insert record stores its predecessor, and an internal
    /// append directory stores the allocation high-water mark.
    pub append_seq: u64,
    /// The resource's server-recorded modification time (the `pss:modified` `xsd:dateTime` in the
    /// index), or `None` when the index holds no modification time for this resource.
    ///
    /// This is what makes conditional `If-Modified-Since` (RFC 9110 §13.1.3) LIVE: the read path
    /// threads it into [`crate::ldp::conditional::evaluate_read`], which serves a 304 iff this time
    /// is `≤` the header date. `None` ⇒ the modification time is unknown ⇒ the evaluator serves a
    /// fresh 200 (never a spurious 304). A write ([`super::Store::write`] /
    /// [`super::Store::create_in_container`]) stamps it to the write instant, so a re-write bumps it
    /// and a subsequent `If-Modified-Since` correctly re-serves the changed representation.
    pub last_modified: Option<SystemTime>,
}

/// Whether N-Triples insert lines can be represented by this stored type.
pub(crate) fn appendable(content_type: &str) -> bool {
    matches!(
        crate::ldp::content::stored_format(content_type),
        Some(
            crate::ldp::content::RdfFormat::Turtle
                | crate::ldp::content::RdfFormat::NTriples
                | crate::ldp::content::RdfFormat::NQuads
        )
    )
}

/// Prepare an append's index row without inspecting its bytes.
pub(crate) fn advance_append(meta: &mut ResourceMeta) -> Result<(), SparqError> {
    if !appendable(&meta.content_type) {
        return Err(SparqError::Unsupported);
    }
    let seq = meta
        .append_seq
        .checked_add(1)
        .ok_or_else(|| SparqError::Backend("append sequence exhausted".into()))?;
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| SparqError::Backend(format!("append ETag entropy: {e}")))?;
    use std::fmt::Write as _;
    let mut tag = String::from("\"append-");
    for byte in nonce {
        let _ = write!(tag, "{byte:02x}");
    }
    tag.push('"');
    meta.etag = tag;
    meta.append_seq = seq;
    meta.last_modified = Some(crate::clock::now());
    Ok(())
}

/// The result of ONE combined read-plan lookup ([`SparqClient::read_plan`]) — the whole per-read
/// metadata round-trip of the read path (`research/lws-design-records.md` §7): the target's
/// authoritative metadata AND the presence/etag of every ACL candidate on its resolution chain,
/// answered together.
///
/// Two distinct IRI roles (load-bearing for `.acl` targets — the design's "two roles" note): the
/// **target** is the RAW request target (for a GET of `foo.acl` that is `foo.acl` itself — the
/// bytes to serve), while the **candidates** are derived from the PROTECTED resource (`foo`), so
/// the ACL chain starts at `foo.acl`, never probes a non-existent `foo.acl.acl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPlan {
    /// The target's authoritative metadata, or `None` if it is not indexed (⇒ 404 — decided by the
    /// caller AFTER authorization, exactly as the sequential path did).
    pub target: Option<ResourceMeta>,
    /// One entry PER candidate, in the caller's (nearest-first) order: `(acl IRI, Some(etag))` when
    /// that ACL is indexed, `(acl IRI, None)` when authoritatively absent. Presence here came from
    /// SPARQ itself (never a cache), so an absent row is authoritatively absent — the "SPARQ is the
    /// source of truth" invariant is intact.
    pub acls: Vec<(String, Option<String>)>,
}

/// The result of an atomic empty-container delete ([`SparqClient::delete_meta_if_empty`] /
/// [`super::Store::delete_container_if_empty`]).
///
/// The three variants are what let the LDP handler map the HTTP status WITHOUT a separate pre-read
/// that could race the delete: the existence + empty check and the delete are decided in ONE store
/// operation, so a child POSTed concurrently is either observed (⇒ [`NotEmpty`](Self::NotEmpty),
/// nothing deleted) or arrives strictly after the container's record is gone (⇒ its create then
/// fails the container-EXISTS guard) — never a window where an empty-check passes and the delete
/// then orphans a just-created child (the TOCTOU the separate `list_children` + `delete` had).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// The container existed, was empty, and was deleted.
    Deleted,
    /// The container existed but had members — NOTHING was deleted (the handler maps this to 409).
    NotEmpty,
    /// The container did not exist (the handler maps this to 404).
    NotFound,
}

/// A SPARQ-client error (opaque — never leaks backend detail to a client).
#[derive(Debug, thiserror::Error)]
pub enum SparqError {
    /// This backend or stored resource does not support the requested operation.
    #[error("operation unsupported by this index backend")]
    Unsupported,
    #[error("resource not indexed")]
    NotFound,
    /// The configured in-memory resource-count ceiling would be exceeded.
    #[error("in-memory index quota exceeded")]
    QuotaExceeded,
    /// The service pool's own entry ceiling would be exceeded.
    #[error("service pool is full")]
    ServicePoolFull,
    #[error("sparq backend error: {0}")]
    Backend(String),
    /// A write failed in a way after which it may still commit (an HTTP update that timed out),
    /// and it could not be fenced yet: whether it committed is not known, and may change, until
    /// [`SparqClient::fence`] with `fence` has succeeded. After that, a read tells.
    #[error("sparq backend error: {detail}; whether the write committed is not known yet")]
    Unsettled {
        /// What failed.
        detail: String,
        /// What settles it.
        fence: Fence,
    },
}

/// What settles a write whose outcome is not known ([`SparqError::Unsettled`],
/// [`ServerError::Unsettled`](crate::error::ServerError::Unsettled)): once
/// [`SparqClient::fence`] (or [`Store::fence`](super::Store::fence)) has succeeded with it, the
/// write has either committed or never will, so a read tells which and that no longer changes.
/// Opaque: only the client that failed the write can use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fence {
    nonce: String,
    touches: Vec<String>,
}

impl Fence {
    /// The fence of the write tagged `nonce`, which changes the resources `touches` (a create's
    /// container and child; a delete's resource and parent).
    pub fn new(nonce: impl Into<String>, touches: Vec<String>) -> Self {
        Self {
            nonce: nonce.into(),
            touches,
        }
    }

    /// The nonce of the write it fences.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// The resources the write it fences changes, if it lands.
    pub fn touches(&self) -> &[String] {
        &self.touches
    }
}

/// A query-build failure (an IRIREF-invalid untrusted IRI) is a FATAL backend error — fail-closed,
/// never silently escaped/aliased.
impl From<super::sparql::BuildError> for SparqError {
    fn from(e: super::sparql::BuildError) -> Self {
        SparqError::Backend(format!("fatal: {e}"))
    }
}

/// The authoritative RDF index over SPARQ.
///
/// M1 defined only the metadata-record operations needed by GET/HEAD/PUT. M2 adds DELETE
/// ([`SparqClient::delete_meta`]) and containment membership ([`SparqClient::create_child`] /
/// [`remove_child`](SparqClient::remove_child) / [`list_children`](SparqClient::list_children)) —
/// SPARQ is authoritative for containment, so POST (mint a child) + the empty-container DELETE check
/// flow through it, never an S3 LIST. The in-memory implementation exposes its concrete
/// `usage()` and `quota()` views without imposing that backend-specific model on this trait. M2-next
/// retains the WAC/ACP ACL-document graphs the (future) access-evaluation step reads.
#[async_trait]
pub trait SparqClient: Send + Sync {
    /// Snapshot of every record IRI and the blob key it names, including retained bodies.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    async fn blob_records(&self) -> Result<Vec<(String, String)>, SparqError> {
        Err(SparqError::Unsupported)
    }

    /// The lifecycle lease retained by this backend. Clones share the same `Arc` and wrappers
    /// forward their inner client's lease, including when building a new composite store.
    fn lifecycle(&self) -> std::sync::Arc<super::Lifecycle>;

    /// Fetch the authoritative metadata for a resource IRI, or [`SparqError::NotFound`].
    async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError>;

    /// Upsert the authoritative metadata record for a resource IRI.
    async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError>;

    /// Upsert the metadata record for `iri` and return the record it REPLACED (`None` on a create).
    ///
    /// The composite store uses the returned record's `blob_key` to reclaim the superseded bytes
    /// once this commit has succeeded. The DEFAULT implementation is a [`get_meta`](Self::get_meta)
    /// followed by a [`put_meta`](Self::put_meta), without atomicity: a concurrent writer
    /// can commit between them, in which case the returned record is that writer's predecessor and
    /// the concurrent writer's own key is left for the reconciler. That is still safe to delete:
    /// blob keys are minted unique per write and an index pointer never moves BACK to a key it has
    /// left, so a key observed here is unreferenced once this commit lands. Backends that can do
    /// both in one indivisible step (the in-memory double, the embedded engine) override this.
    async fn replace_meta(
        &self,
        iri: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let previous = match self.get_meta(iri).await {
            Ok(m) => Some(m),
            Err(SparqError::NotFound) => None,
            Err(e) => return Err(e),
        };
        self.put_meta(iri, meta).await?;
        Ok(previous)
    }

    /// Atomically retain the current pointer and replace live metadata, returning pruned blob keys.
    /// Never emulated; keys are returned only after the transaction commits.
    async fn replace_meta_retaining(
        &self,
        iri: &str,
        new_meta: ResourceMeta,
        version_member: &str,
        fields: VersionFields,
    ) -> Result<Vec<String>, SparqError> {
        let _ = (iri, new_meta, version_member, fields);
        Err(SparqError::Unsupported)
    }
    /// Atomically transfer a live record and detach containment, without reclaiming its bytes.
    /// A record stored at `fields.rules` moves in the same step, to the `.acl` name of
    /// `trash_member`.
    async fn move_to_trash(
        &self,
        iri: &str,
        parent: Option<&str>,
        trash_member: &str,
        fields: TrashFields,
    ) -> Result<(), SparqError> {
        let _ = (iri, parent, trash_member, fields);
        Err(SparqError::Unsupported)
    }
    /// Exchange a whole LWS tree and its history in one commit. A purge also
    /// marks every unreferenced key for recovery in that commit and returns
    /// the retired keys for immediate reclamation.
    #[cfg(not(target_arch = "wasm32"))]
    async fn change_subtree(
        &self,
        tree: &super::history::Subtree,
        op: super::history::SubtreeOp,
    ) -> Result<Vec<String>, SparqError> {
        let _ = (tree, op);
        Err(SparqError::Unsupported)
    }
    /// Atomically restore to an absent target below an existing parent, with the access rules
    /// kept beside the entry. An entry that names where its rules were ([`TrashFields::rules`])
    /// is refused as a conflict while the target has rules of its own: replacing them would lose
    /// what somebody stored since, and keeping them could open the document wider than it was.
    async fn restore_from_trash(
        &self,
        trash_member: &str,
        target: &str,
        parent: &str,
    ) -> Result<(), SparqError> {
        let _ = (trash_member, target, parent);
        Err(SparqError::Unsupported)
    }
    /// Typed retained records. The default backend supports none.
    async fn versions(&self, original: Option<&str>) -> Result<Vec<VersionEntry>, SparqError> {
        let _ = original;
        Ok(Vec::new())
    }
    async fn trash_entries(&self) -> Result<Vec<TrashEntry>, SparqError> {
        Ok(Vec::new())
    }

    /// Look up one private record without enumerating the service.
    async fn version_entry(&self, member: &str) -> Result<Option<VersionEntry>, SparqError> {
        Ok(self
            .versions(None)
            .await?
            .into_iter()
            .find(|v| v.member == member))
    }
    async fn trash_entry(&self, member: &str) -> Result<Option<TrashEntry>, SparqError> {
        Ok(self
            .trash_entries()
            .await?
            .into_iter()
            .find(|t| t.member == member))
    }

    /// The permanent-delete operation with every retired history key returned by its transaction.
    /// Unsupported backends retain their legacy delete only while history is disabled.
    async fn delete_resource_retiring(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<super::history::RetiredResource, SparqError> {
        let _ = (iri, parent);
        Err(SparqError::Unsupported)
    }

    /// Select no more than `limit` expired records, oldest first.
    async fn expired_history(
        &self,
        versions_before: SystemTime,
        trash_before: SystemTime,
        limit: usize,
    ) -> Result<Vec<super::history::ExpiredEntry>, SparqError> {
        let _ = (versions_before, trash_before, limit);
        Err(SparqError::Unsupported)
    }

    /// Whether the resource is indexed (the authoritative existence check — never an S3 HEAD).
    async fn exists(&self, iri: &str) -> Result<bool, SparqError>;

    /// Begin reclamation and report `(claimed, has_append_directory)`. The
    /// directory observation belongs to the same index step as the claim, so a
    /// document with no stored inserts needs no extra cleanup lookup. The default
    /// conservatively asks the store to check the directory after a successful claim.
    async fn begin_reclaim_with_appends(&self, blob_key: &str) -> Result<(bool, bool), SparqError> {
        let claimed = self.begin_reclaim(blob_key).await?;
        Ok((claimed, claimed))
    }

    /// Name the bytes under `blob_key` as being reclaimed, in one atomic step that also finds no
    /// record naming them as its bytes (a resource's, or a hold's): `Ok(false)`, with nothing
    /// named, when one does. Keys are minted per write and only a record already naming them
    /// (a hold's, by its holder) can bring a record back to them, so once named no record ever
    /// names them again and they may be deleted; then [`end_reclaim`](Self::end_reclaim). A
    /// reclaim cut short is found again with [`reclaiming`](Self::reclaiming).
    ///
    /// The DEFAULT never names any (the bytes are left to the orphan sweep).
    async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
        let _ = blob_key;
        Ok(false)
    }

    /// `Ok` when this index is this process's alone while the client lives, so nothing another
    /// process does changes it: one held in memory, or one opened from a directory this process
    /// holds locked. A server that keeps state of its own over the index (as the LWS service
    /// does) starts only over such an index. The DEFAULT says it is not: an index another
    /// process may also write (a remote endpoint) gives no such assurance.
    fn exclusive(&self) -> Result<(), SparqError> {
        Err(SparqError::Backend(
            "this index may be written by other processes too".into(),
        ))
    }

    /// Begin a writer epoch while the service holds its lifecycle lease, before recovery.
    /// HTTP clients check that the guard belongs to their backend before raising a durable epoch,
    /// so earlier processes' writes become final before replay.
    /// In-process backends have no writes that outlive the process and return zero without I/O.
    async fn begin_epoch(&self, lease: &super::LifecycleGuard) -> Result<u64, SparqError> {
        let _ = lease;
        Ok(0)
    }

    /// Stop naming `blob_key` as being reclaimed ([`begin_reclaim`](Self::begin_reclaim)).
    async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
        let _ = blob_key;
        Ok(())
    }

    /// Every blob key named as being reclaimed.
    async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
        Ok(Vec::new())
    }

    /// Remove a resource's metadata record. Idempotent: deleting an absent IRI is `Ok(())` (the
    /// caller's existence check governs the 404, so this is a no-op-on-absent at the index layer).
    async fn delete_meta(&self, iri: &str) -> Result<(), SparqError>;

    /// Delete a resource and its parent edge, returning the removed record's blob key.
    ///
    /// Embedded and in-memory clients read the key and remove both index entries atomically.
    /// The default uses separate read, detach, and delete operations; HTTP overrides it with one
    /// fenced write.
    /// `None` means the resource was absent; an existing parent edge is still removed.
    ///
    /// # Errors
    ///
    /// Returns the backend's read or mutation error without reclaiming any bytes.
    async fn delete_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<Option<String>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri), parent])?;
        let key = match self.get_meta(iri).await {
            Ok(meta) => Some(meta.blob_key),
            Err(SparqError::NotFound) => None,
            Err(e) => return Err(e),
        };
        if let Some(parent) = parent {
            self.remove_child(parent, iri).await?;
        }
        self.delete_meta(iri).await?;
        Ok(key)
    }

    /// ATOMICALLY delete a container's record + its (empty) containment set + its edge in the PARENT's
    /// graph, ONLY if it is empty — all in ONE index operation.
    ///
    /// The existence check, the `ldp:contains`-empty check, the record delete, AND the parent-edge
    /// detach (`<parent> ldp:contains <container>`, which lives in the PARENT's graph) are ONE index
    /// operation with NO interleaving. This closes BOTH TOCTOU windows: (1) a concurrent `create_child`
    /// adding a member between a separate empty-check and a separate delete, and (2) — the reason the
    /// parent edge is folded in here rather than detached by the caller afterwards — a concurrent POST
    /// recreating the child under the parent in the window between the graph delete and a separate, later
    /// parent-edge detach (which would then orphan the just-recreated child). On the live SPARQ path
    /// this is a SINGLE `DELETE { container-graph ; parent-edge } INSERT { marker } WHERE { exists+empty
    /// guard }` modify whose WHERE is evaluated once pre-modification (see
    /// [`super::sparql::update_delete_container_if_empty`]).
    ///
    /// `parent` is `None` for a root/parentless container (nothing to detach). Returns
    /// [`DeleteOutcome::Deleted`] if it existed + was empty + is now gone, [`DeleteOutcome::NotEmpty`]
    /// if it had members (nothing deleted), or [`DeleteOutcome::NotFound`] if it was not indexed.
    async fn delete_meta_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<DeleteOutcome, SparqError>;

    /// Delete `iri`, its edge in `parent`, its retained versions and the record stored at `rules`
    /// (its own access rules) in ONE index operation, or change nothing: when `iri` is not indexed
    /// ([`DeleteOutcome::NotFound`]) or still has members ([`DeleteOutcome::NotEmpty`]). Returns
    /// the blob keys the deleted records named.
    ///
    /// Deleted apart, rules that outlive their resource would govern whatever is created there
    /// next, and rules deleted first would leave the resource under those it inherits. So the
    /// default refuses, and no caller falls back to separate deletes.
    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> Result<(DeleteOutcome, Vec<String>), SparqError> {
        let _ = (iri, parent, rules);
        Err(SparqError::Unsupported)
    }

    /// ATOMICALLY create a child resource record: in a SINGLE index operation, verify `container` is
    /// indexed (else [`SparqError::NotFound`]) and commit BOTH `child`'s metadata record AND the
    /// `container`→`child` containment edge together.
    ///
    /// Committing the metadata and the membership in one atomic step is what makes the POST path
    /// race-free: there is NO window in which the edge exists without the child's metadata (or vice
    /// versa), so no removal-based compensation is needed and a concurrent same-IRI creator cannot
    /// observe — or have removed — a half-built containment. (The live impl is one SPARQL UPDATE with
    /// a `container`-EXISTS guard that inserts both triples.) The blob bytes are written by the caller
    /// BEFORE this call; the caller reclaims them if the commit fails with a settled outcome.
    async fn create_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<(), SparqError>;

    /// Commit a new child record and containment together only if the parent exists
    /// and the child is absent. A missing parent returns [`SparqError::NotFound`].
    /// An existing parent with an occupied child returns `false`. The default refuses.
    async fn create_child_if_absent(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<bool, SparqError> {
        let _ = (container, child, meta);
        Err(SparqError::Unsupported)
    }

    /// Commit a child record and containment together, reporting the replaced record when supported.
    ///
    /// The default calls `create_child` and returns `None` without reading the previous record.
    /// Clients without an override, such as the remote HTTP client, do not report the replaced
    /// record; any superseded blob key is left to the reconciler. The in-memory and embedded
    /// clients return the replaced record in the same index operation.
    async fn replace_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.create_child(container, child, meta).await?;
        Ok(None)
    }

    /// Remove `child` from `container`'s membership. Idempotent on an absent edge.
    async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError>;

    /// List the IRIs of `container`'s direct children (its `ldp:contains` members).
    /// Make the outcome of a write that failed with [`SparqError::Unsettled`] final: once this
    /// succeeds, that write has committed or never will. Idempotent; may be retried until it
    /// succeeds.
    ///
    /// The default refuses: a client whose failed writes are always settled (one in process, or
    /// one that waits for its writes) never reports one unsettled.
    async fn fence(&self, fence: &Fence) -> Result<(), SparqError> {
        let _ = fence;
        Err(SparqError::Backend(
            "this index has no unsettled writes to fence".into(),
        ))
    }

    /// Replace an exactly matching appended snapshot with already-stored merged
    /// bytes. Retain its validators and type, switch the key and clear the chain
    /// in one index step. Record the previous key for
    /// [`fold_successor`](Self::fold_successor) in the same step.
    /// A changed or missing target returns `false`.
    /// The default refuses without changing anything.
    async fn fold_appends(
        &self,
        iri: &str,
        expected: &ResourceMeta,
        blob_key: &str,
    ) -> Result<bool, SparqError> {
        let _ = (iri, expected, blob_key);
        Err(SparqError::Unsupported)
    }

    /// Return the current blob key if a fold at this IRI directly replaced
    /// `previous_key`. Inserts preserve this record, and replacement or deletion
    /// clears it. The default reports no known successor.
    async fn fold_successor(
        &self,
        iri: &str,
        previous_key: &str,
    ) -> Result<Option<String>, SparqError> {
        let _ = (iri, previous_key);
        Ok(None)
    }

    /// Publish already-stored insert bytes together with a fresh sequence and
    /// validators in one index step. `key` must still be the target's blob key;
    /// otherwise return `NotFound`. The record's sequence is allocated here,
    /// after all bytes exist, so no older snapshot can gain a late insert.
    /// The default refuses without changing the index.
    async fn publish_append(&self, iri: &str, key: &str, blob_key: &str) -> Result<(), SparqError> {
        let _ = (iri, key, blob_key);
        Err(SparqError::Unsupported)
    }

    /// Whether [`raise_marker`](SparqClient::raise_marker) is atomic here. The default is
    /// `false`.
    fn raises_markers(&self) -> bool {
        false
    }

    /// How long one call to this index may take before it is given up (see
    /// `Store::call_timeout`). The default is [`crate::store::STORE_CALL_TIMEOUT`].
    fn call_timeout(&self) -> std::time::Duration {
        crate::store::STORE_CALL_TIMEOUT
    }

    /// Reset a marker under the running service's lifecycle lease.
    ///
    /// # Errors
    /// Refuses by default; clients supporting resets check that `lease` belongs to their
    /// backend with [`super::LifecycleGuard::belongs_to`] before writing the marker in one operation.
    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &super::LifecycleGuard,
    ) -> Result<(), SparqError> {
        let _ = (iri, value, lease);
        Err(SparqError::Backend(
            "this index cannot reset markers".into(),
        ))
    }

    /// Raise the time stored as a marker under `iri` to `value`, unless a later one is stored,
    /// reading and writing in one step under this index's own write lock, and return the time
    /// stored once it is done (see `Store::raise_marker`). The marker is an index record with no
    /// blob, its value in its tag.
    ///
    /// The default refuses: a client whose read and write are separate requests (the HTTP one)
    /// cannot keep a late, lower raise from landing over a later one.
    async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
        let _ = (iri, value);
        Err(SparqError::Backend(
            "this index cannot raise a marker atomically".into(),
        ))
    }

    async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError>;

    /// [`list_children`](SparqClient::list_children) while it fits: at most
    /// `max_rows``(container, max_bytes)` members whose IRIs come to at most `max_bytes`;
    /// `None` past either. A backend reads no more of the listing than that, and establishes
    /// that nothing was left out (an exact count, or one row past the bound asked for), so a
    /// listing too large to keep is refused without being held whole. A backend that cannot
    /// bound its read refuses the call.
    async fn list_children_within(
        &self,
        _container: &str,
        _max_bytes: usize,
    ) -> Result<Option<Vec<String>>, SparqError> {
        Err(SparqError::Backend(
            "this backend cannot read a listing within a bound".into(),
        ))
    }

    /// The set of blob-store keys that ANY index record currently references (the `pss:blobKey`
    /// pointers across every resource graph). Keys that only a retained snapshot pins are not
    /// among them: the reconciler keeps those through the shared lifecycle.
    ///
    /// This is the authoritative answer to "which bytes are still referenced?", the half of the orphan
    /// sweep that only SPARQ can give: the reconciler enumerates the physically-stored blobs (via
    /// [`super::BlobStore::list`]) and treats any stored key NOT in this set as a candidate orphan.
    /// Returned as ONE set (computed once per sweep) rather than a per-key `is_referenced` check, so a
    /// GC is O(1) backend calls, not O(N-blobs) — see [`super::sparql::select_referenced_blob_keys`].
    /// Fail-closed: any backend error propagates, so the reconciler ABORTS rather than treating a
    /// failed referenced-set query as "nothing is referenced" (which would delete the whole pod).
    async fn referenced_blob_keys(&self) -> Result<std::collections::HashSet<String>, SparqError>;

    /// ONE combined read-plan lookup (read-2 — `research/lws-design-records.md` §7): the target's
    /// metadata + the presence/etag of every ACL candidate, in one backend round-trip.
    ///
    /// The candidate set is computed up front by the caller (pure string work over the PROTECTED
    /// resource); probing every candidate is semantically identical to the sequential child→root
    /// walk because each probe is an independent read and "nearest present wins" is decided by the
    /// caller's ORDERING over the returned rows, not by call sequence.
    ///
    /// The DEFAULT implementation loops [`get_meta`](SparqClient::get_meta) — semantically exact,
    /// one round-trip per IRI — so every existing impl (the embedded engine) works unchanged. The
    /// in-memory double overrides it with one atomic index pass and the HTTP client overrides it
    /// with one combined SELECT over balanced branches or VALUES. Fail-closed: any backend error
    /// on any part of the plan fails the WHOLE plan — there is no per-candidate partial-degrade
    /// path (design invariant 4).
    async fn read_plan(
        &self,
        target: &str,
        acl_candidates: &[String],
    ) -> Result<ReadPlan, SparqError> {
        let target_meta = match self.get_meta(target).await {
            Ok(m) => Some(m),
            Err(SparqError::NotFound) => None,
            Err(e) => return Err(e),
        };
        let mut acls = Vec::with_capacity(acl_candidates.len());
        for candidate in acl_candidates {
            let etag = match self.get_meta(candidate).await {
                Ok(m) => Some(m.etag),
                Err(SparqError::NotFound) => None,
                Err(e) => return Err(e),
            };
            acls.push((candidate.clone(), etag));
        }
        Ok(ReadPlan {
            target: target_meta,
            acls,
        })
    }
}

/// An in-memory [`SparqClient`] for tests and the M1/M2 boot-without-SPARQ path.
///
/// Holds the metadata records AND the containment edges (container IRI → ordered child IRIs) behind
/// a single lock, so a POST/DELETE that touches both stays internally consistent under the test
/// double's coarse locking. Clones share the index and its lifecycle lease.
#[derive(Clone)]
pub struct InMemorySparqClient {
    inner: std::sync::Arc<Mutex<Index>>,
    lifecycle: std::sync::Arc<super::Lifecycle>,
    /// Immutable admission ceiling, enforced under the index lock.
    limits: InMemoryStoreLimits,
}

impl Default for InMemorySparqClient {
    fn default() -> Self {
        Self::with_limits(InMemoryStoreLimits::default())
    }
}

/// The content type of a marker ([`SparqClient::raise_marker`]): an index record with no bytes,
/// its value in its tag.
pub(crate) const MARKER_TYPE: &str = "application/x-sparq-marker";

/// The index record of a marker holding `value`.
pub(crate) fn marker_meta(value: &str) -> ResourceMeta {
    ResourceMeta {
        content_type: MARKER_TYPE.to_string(),
        blob_key: String::new(),
        etag: value.to_string(),
        last_modified: None,
        append_seq: 0,
    }
}

/// Whether `meta` is a marker's record.
pub(crate) fn is_marker(meta: &ResourceMeta) -> bool {
    meta.content_type == MARKER_TYPE && meta.blob_key.is_empty()
}

/// The time a marker's record holds, when it is one and holds one.
pub(crate) fn marker_time(meta: &ResourceMeta) -> Option<i64> {
    is_marker(meta).then(|| meta.etag.parse().ok()).flatten()
}

/// The metadata records, with how many of them are in the service pool
/// ([`super::in_service_pool`]) kept as they change, so admission can hold the pool to its own
/// ceiling without walking the map.
#[derive(Default)]
struct Meta {
    map: HashMap<String, ResourceMeta>,
    pooled: usize,
    /// Records of holds ([`super::is_hold_record`]), admitted apart from every ceiling.
    holds: usize,
    /// Zero-byte append directory rows; their content records remain charged.
    append_directories: usize,
    /// Reserved wrapped-key records, admitted apart from content.
    data_keys: usize,
    /// The one notification marker ([`super::is_service_marker`]) holding the slot kept for it,
    /// admitted apart from every ceiling and counted in none: the first stored. Any other IRI of
    /// that shape (another origin's) is an ordinary pool record.
    marker: Option<String>,
}

impl Meta {
    fn get(&self, iri: &str) -> Option<&ResourceMeta> {
        self.map.get(iri)
    }

    fn contains_key(&self, iri: &str) -> bool {
        self.map.contains_key(iri)
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    /// Records in the service pool.
    fn pooled(&self) -> usize {
        self.pooled
    }

    /// Records of holds.
    fn holds(&self) -> usize {
        self.holds
    }

    /// Records in the marker's slot: none or one.
    fn markers(&self) -> usize {
        usize::from(self.marker.is_some())
    }

    /// Whether `iri` is the marker holding its slot, or would take it as a new record: the slot
    /// is taken only by a first insert while no marker holds it, so a record admitted to the pool
    /// stays in the pool, whatever is removed after.
    fn is_marker_slot(&self, iri: &str) -> bool {
        match self.marker.as_deref() {
            Some(m) => m == iri,
            None => super::is_service_marker(iri) && !self.map.contains_key(iri),
        }
    }

    fn values(&self) -> std::collections::hash_map::Values<'_, String, ResourceMeta> {
        self.map.values()
    }

    fn insert(&mut self, iri: String, meta: ResourceMeta) -> Option<ResourceMeta> {
        let marker = self.is_marker_slot(&iri);
        let pooled = super::in_service_pool(&iri) && !marker;
        let hold = super::is_hold_record(&iri);
        let append_directory = is_append_directory(&iri);
        let data_key = super::limits::is_data_key_record(&iri);
        if marker && self.marker.is_none() {
            self.marker = Some(iri.clone());
        }
        let replaced = self.map.insert(iri, meta);
        if replaced.is_none() {
            self.pooled += usize::from(pooled);
            self.holds += usize::from(hold);
            self.append_directories += usize::from(append_directory);
            self.data_keys += usize::from(data_key);
        }
        replaced
    }

    fn remove(&mut self, iri: &str) -> Option<ResourceMeta> {
        let gone = self.map.remove(iri)?;
        if self.marker.as_deref() == Some(iri) {
            self.marker = None;
        } else if super::in_service_pool(iri) {
            self.pooled -= 1;
        }
        if super::is_hold_record(iri) {
            self.holds -= 1;
        }
        if is_append_directory(iri) {
            self.append_directories -= 1;
        }
        if super::limits::is_data_key_record(iri) {
            self.data_keys -= 1;
        }
        Some(gone)
    }
}

fn is_append_directory(iri: &str) -> bool {
    iri.strip_prefix(super::APPEND_ROOT)
        .and_then(|tail| tail.strip_suffix('/'))
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The in-memory index state: metadata records + containment membership.
#[derive(Default)]
struct Index {
    meta: Meta,
    fold_predecessors: HashMap<String, String>,
    versions: HashMap<String, VersionEntry>,
    trash: HashMap<String, TrashEntry>,
    version_order: u64,
    // Commit order breaks timestamp ties before random member IDs.
    version_times: std::collections::BTreeSet<(SystemTime, u64, String)>,
    trash_times: std::collections::BTreeSet<(SystemTime, String)>,
    /// container IRI → its direct children, kept in insertion order (a `Vec`, de-duplicated).
    children: HashMap<String, Vec<String>>,
    /// The blob keys named as being reclaimed ([`SparqClient::begin_reclaim`]).
    reclaiming: std::collections::BTreeSet<String>,
}

impl Index {
    fn replace_meta(&mut self, iri: &str, meta: ResourceMeta) -> Option<ResourceMeta> {
        self.fold_predecessors.remove(iri);
        self.meta.insert(iri.to_owned(), meta)
    }

    fn remove_meta(&mut self, iri: &str) -> Option<ResourceMeta> {
        self.fold_predecessors.remove(iri);
        self.meta.remove(iri)
    }

    fn begin_reclaim(&mut self, key: &str) -> bool {
        if self.meta.values().any(|m| m.blob_key == key) {
            return false;
        }
        self.reclaiming.insert(key.to_owned());
        true
    }

    fn rekey_versions(&mut self, from: &str, to: &str) {
        let prefix = super::history::version_dir(from);
        let entries: Vec<_> = self
            .versions
            .values()
            .filter(|v| v.member.starts_with(&prefix))
            .cloned()
            .collect();
        for entry in entries {
            self.rekey_version(entry, to);
        }
    }

    fn rekey_version(&mut self, mut entry: VersionEntry, to: &str) {
        self.remove_history(&entry.member);
        entry.member = super::history::rekey_member(&entry.member, to);
        entry.original = to.to_string();
        if let Some(at) = entry.meta.last_modified {
            self.version_times
                .insert((at, entry.order, entry.member.clone()));
        }
        self.replace_meta(&entry.member, entry.meta.clone());
        self.versions.insert(entry.member.clone(), entry);
    }

    /// Remove `iri`, its edge in `parent` and its retained versions.
    fn retire(&mut self, iri: &str, parent: Option<&str>) -> super::history::RetiredResource {
        let prefix = super::history::version_dir(iri);
        let history: Vec<_> = self
            .versions
            .values()
            .filter(|v| v.member.starts_with(&prefix))
            .map(|v| (v.member.clone(), v.meta.blob_key.clone()))
            .collect();
        let mut version_keys = Vec::new();
        for (member, key) in history {
            self.remove_history(&member);
            version_keys.push(key);
        }
        let live_key = self.meta.get(iri).map(|meta| meta.blob_key.clone());
        self.remove_history(iri);
        self.children.remove(iri);
        self.detach(parent, iri);
        super::history::RetiredResource {
            live_key,
            version_keys,
        }
    }

    fn detach(&mut self, parent: Option<&str>, iri: &str) {
        if let Some(children) = parent.and_then(|p| self.children.get_mut(p)) {
            children.retain(|c| c != iri);
        }
    }

    fn remove_history(&mut self, member: &str) {
        if let Some(v) = self.versions.remove(member) {
            if let Some(at) = v.meta.last_modified {
                self.version_times
                    .remove(&(at, v.order, member.to_string()));
            }
        }
        if let Some(t) = self.trash.remove(member) {
            self.trash_times
                .remove(&(t.fields.trashed_at, member.to_string()));
        }
        self.remove_meta(member);
    }
}

impl InMemorySparqClient {
    fn commit_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
        only_if_absent: bool,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(container), Some(child)])?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        // Keep both existence checks, the record, and containment under the same lock.
        if !guard.meta.contains_key(container) {
            return Err(SparqError::NotFound);
        }
        if only_if_absent {
            if let Some(previous) = guard.meta.get(child) {
                return Ok(Some(previous.clone()));
            }
        }
        self.admit_resource(&guard, child)?;
        let previous = guard.replace_meta(child, meta);
        let entry = guard.children.entry(container.to_string()).or_default();
        if !entry.iter().any(|c| c == child) {
            entry.push(child.to_string());
        }
        Ok(previous)
    }

    /// Build with the bounded default limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build with an explicit resource-count limit.
    pub fn with_limits(limits: InMemoryStoreLimits) -> Self {
        Self {
            inner: std::sync::Arc::new(Mutex::new(Index::default())),
            lifecycle: Default::default(),
            limits,
        }
    }

    /// Return the exact number of indexed resources.
    pub fn usage(&self) -> Result<usize, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.meta.len())
    }

    /// Return the immutable admission limits configured for this index.
    pub fn quota(&self) -> InMemoryStoreLimits {
        self.limits
    }

    /// Reserve a metadata slot for a new IRI, or fail without mutating the index.
    ///
    /// A record in the service pool ([`super::in_service_pool`]) is admitted against the pool's
    /// own ceiling and counts towards nothing else, so no number of them makes a write of
    /// content fail. The notification marker ([`super::is_service_marker`]) has a slot of its
    /// own, as holds do: however full the pool, it is admitted. The slot is one: the first marker
    /// stored holds it, and no other IRI of that shape is admitted in it.
    fn admit_resource(&self, index: &Index, iri: &str) -> Result<(), SparqError> {
        if index.meta.contains_key(iri)
            || super::is_hold_record(iri)
            || is_append_directory(iri)
            || super::limits::is_data_key_record(iri)
            || index.meta.is_marker_slot(iri)
        {
            return Ok(());
        }
        let pooled = index.meta.pooled();
        let (held, ceiling) = if super::in_service_pool(iri) {
            (pooled, self.limits.max_pool_resource_count)
        } else {
            (
                index.meta.len()
                    - pooled
                    - index.meta.holds()
                    - index.meta.markers()
                    - index.meta.append_directories
                    - index.meta.data_keys,
                self.limits.max_resource_count,
            )
        };
        if held >= ceiling {
            return Err(if super::in_service_pool(iri) {
                SparqError::ServicePoolFull
            } else {
                SparqError::QuotaExceeded
            });
        }
        Ok(())
    }
}

/// The most members a listing of `container` read within `max_bytes` may have: a member lies
/// below its container, so its IRI is longer, and more of them than this cannot fit. A listing
/// with more (members that are not below it included) is refused, never cut short.
pub(crate) fn max_rows(container: &str, max_bytes: usize) -> usize {
    max_bytes / (container.len() + 1)
}

impl InMemorySparqClient {
    async fn delete_meta_unchecked(&self, iri: &str) -> Result<(), SparqError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        guard.remove_history(iri);
        // Parity with the live SPARQ path (`DROP SILENT GRAPH <iri>`): a resource's named graph
        // holds BOTH its index record AND — for a container — its `ldp:contains` edges, so dropping
        // record drops the containment set too. Mirror that here by clearing `iri`'s own children
        // entry, so a delete-then-recreate of a container at the same IRI cannot inherit a stale
        // (empty-or-not) membership list. (The empty-container DELETE check has already run in the
        // handler, so any surviving entry would be a leak, not a live member.)
        guard.children.remove(iri);
        Ok(())
    }

    async fn put_meta_unchecked(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        self.admit_resource(&guard, iri)?;
        guard.replace_meta(iri, meta);
        Ok(())
    }
}

#[async_trait]
impl SparqClient for InMemorySparqClient {
    /// Snapshot of every record IRI and the blob key it names, including retained bodies.
    #[cfg(all(feature = "crypt", not(target_arch = "wasm32")))]
    async fn blob_records(&self) -> Result<Vec<(String, String)>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(index
            .meta
            .map
            .iter()
            .filter(|(_, meta)| !meta.blob_key.is_empty())
            .map(|(iri, meta)| (iri.clone(), meta.blob_key.clone()))
            .collect())
    }

    fn lifecycle(&self) -> std::sync::Arc<super::Lifecycle> {
        self.lifecycle.clone()
    }

    async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        guard.meta.get(iri).cloned().ok_or(SparqError::NotFound)
    }

    async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        self.put_meta_unchecked(iri, meta).await
    }

    async fn reset_marker(
        &self,
        iri: &str,
        value: i64,
        lease: &super::LifecycleGuard,
    ) -> Result<(), SparqError> {
        if !lease.belongs_to(&self.lifecycle) {
            return Err(SparqError::Backend(
                "marker reset requires this backend's lifecycle lease".into(),
            ));
        }
        self.put_meta_unchecked(iri, super::sparq::marker_meta(&value.to_string()))
            .await
    }

    async fn replace_meta(
        &self,
        iri: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        // One step under the single lock: the returned record is exactly the one this insert replaced.
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        self.admit_resource(&guard, iri)?;
        Ok(guard.replace_meta(iri, meta))
    }

    async fn replace_meta_retaining(
        &self,
        iri: &str,
        new_meta: ResourceMeta,
        member: &str,
        fields: VersionFields,
    ) -> Result<Vec<String>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri), Some(member)])?;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        self.admit_resource(&index, iri)?;
        let previous = index.meta.get(iri).cloned();
        let mut pruned_keys = Vec::new();
        if let Some(meta) = previous {
            let prefix = super::history::version_dir(iri);
            let mut versions: Vec<_> = index
                .versions
                .values()
                .filter(|v| v.member.starts_with(&prefix))
                .cloned()
                .collect();
            super::history::sort_versions(&mut versions);
            let mut drop_count = versions
                .len()
                .saturating_add(1)
                .saturating_sub(fields.max_versions);
            if self.admit_resource(&index, member).is_err() {
                drop_count = drop_count.max(1);
            }
            // No retained slot exists to exchange at a full index: keep only the new live state.
            if drop_count > versions.len() {
                index.replace_meta(iri, new_meta);
                return Ok(vec![meta.blob_key]);
            }
            for old in versions.into_iter().take(drop_count) {
                index.remove_history(&old.member);
                pruned_keys.push(old.meta.blob_key);
            }
            index.version_order += 1;
            let v = VersionEntry {
                member: member.to_string(),
                original: fields.original,
                meta,
                order: index.version_order,
            };
            if let Some(at) = v.meta.last_modified {
                index
                    .version_times
                    .insert((at, v.order, member.to_string()));
            }
            index.replace_meta(member, v.meta.clone());
            index.versions.insert(member.to_string(), v);
        }
        index.replace_meta(iri, new_meta);
        Ok(pruned_keys)
    }
    async fn move_to_trash(
        &self,
        iri: &str,
        parent: Option<&str>,
        member: &str,
        fields: TrashFields,
    ) -> Result<(), SparqError> {
        let rules = fields.rules.as_deref();
        super::limits::refuse_marker_operands(&[Some(iri), parent, Some(member), rules])?;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let meta = index.remove_meta(iri).ok_or(SparqError::NotFound)?;
        index.rekey_versions(iri, member);
        index.children.remove(iri);
        index.detach(parent, iri);
        index.replace_meta(member, meta.clone());
        if let Some(rules) = rules {
            if let Some(kept) = index.remove_meta(rules) {
                index.detach(parent, rules);
                index.replace_meta(&acl_of(member), kept);
            }
        }
        index
            .trash_times
            .insert((fields.trashed_at, member.to_string()));
        index.trash.insert(
            member.to_string(),
            TrashEntry {
                member: member.to_string(),
                meta,
                fields,
            },
        );
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    async fn change_subtree(
        &self,
        tree: &super::history::Subtree,
        op: super::history::SubtreeOp,
    ) -> Result<Vec<String>, SparqError> {
        use super::history::SubtreeOp;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let plan = tree.plan(
            op,
            index.trash.get(tree.member()),
            |key| Ok(index.meta.get(key).cloned()),
            |key| Ok(index.children.get(key).cloned().unwrap_or_default()),
            index.versions.values(),
        )?;
        // Nothing fallible after validation. Each destination consumes exactly
        // the ordinary content slot its source releases, even at the ceiling.
        let mut retired = Vec::new();
        for (from, to, meta) in plan.records {
            index.remove_history(&from);
            index.children.remove(&from);
            if op == SubtreeOp::Purge {
                retired.push(meta.blob_key);
            } else {
                index.replace_meta(&to, meta);
            }
        }
        for (entry, to) in plan.versions {
            if op == SubtreeOp::Purge {
                index.remove_history(&entry.member);
                retired.push(entry.meta.blob_key);
            } else {
                index.rekey_version(entry, &to);
            }
        }
        if let Some(parent_meta) = plan.parent {
            index.replace_meta(&tree.parent, parent_meta);
            for (parent, child) in plan.edges {
                index.children.entry(parent).or_default().push(child);
            }
            let root = &tree.entry.fields.original;
            let siblings = index.children.entry(tree.parent.clone()).or_default();
            if op == SubtreeOp::Trash {
                siblings.retain(|iri| iri != root);
                index
                    .trash_times
                    .insert((tree.entry.fields.trashed_at, tree.member().into()));
                index.trash.insert(tree.member().into(), tree.entry.clone());
            } else {
                siblings.push(root.clone());
            }
        }
        // Check surviving references (including holds) after all removals,
        // while the purge still owns the index lock.
        for key in &retired {
            index.begin_reclaim(key);
        }
        Ok(retired)
    }
    async fn restore_from_trash(
        &self,
        member: &str,
        target: &str,
        parent: &str,
    ) -> Result<(), SparqError> {
        super::limits::refuse_marker_operands(&[Some(member), Some(target), Some(parent)])?;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        if member.ends_with('/')
            || index.meta.contains_key(target)
            || !index.meta.contains_key(parent)
        {
            return Err(SparqError::Backend(
                "Conflict: restore target or parent".into(),
            ));
        }
        let t = index.trash.get(member).ok_or(SparqError::NotFound)?;
        let own_rules = t.fields.rules_of(target);
        if own_rules
            .as_ref()
            .is_some_and(|own| index.meta.contains_key(own))
        {
            return Err(SparqError::Backend("Conflict: restore rules".into()));
        }
        let t = index.trash.remove(member).ok_or(SparqError::NotFound)?;
        index.rekey_versions(member, target);
        index
            .trash_times
            .remove(&(t.fields.trashed_at, member.to_string()));
        index.remove_meta(member);
        index.replace_meta(target, t.meta);
        if let Some(own_rules) = own_rules {
            if let Some(kept) = index.remove_meta(&acl_of(member)) {
                index.replace_meta(&own_rules, kept);
            }
        }
        let children = index.children.entry(parent.to_string()).or_default();
        if !children.iter().any(|c| c == target) {
            children.push(target.to_string());
        }
        Ok(())
    }
    async fn versions(&self, original: Option<&str>) -> Result<Vec<VersionEntry>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let prefix = original.map(super::history::version_dir);
        let mut v: Vec<_> = index
            .versions
            .values()
            .filter(|v| prefix.as_ref().is_none_or(|p| v.member.starts_with(p)))
            .cloned()
            .collect();
        super::history::sort_versions(&mut v);
        Ok(v)
    }
    async fn trash_entries(&self) -> Result<Vec<TrashEntry>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let mut v: Vec<_> = index.trash.values().cloned().collect();
        v.sort_by_key(|t| t.fields.trashed_at);
        Ok(v)
    }

    async fn version_entry(&self, member: &str) -> Result<Option<VersionEntry>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(index.versions.get(member).cloned())
    }
    async fn trash_entry(&self, member: &str) -> Result<Option<TrashEntry>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(index.trash.get(member).cloned())
    }
    async fn expired_history(
        &self,
        versions_before: SystemTime,
        trash_before: SystemTime,
        limit: usize,
    ) -> Result<Vec<super::history::ExpiredEntry>, SparqError> {
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let mut candidates = Vec::new();
        for (at, _, member) in index
            .version_times
            .iter()
            .take_while(|(at, _, _)| *at <= versions_before)
            .take(limit)
        {
            if let Some(v) = index.versions.get(member) {
                candidates.push(super::history::ExpiredEntry {
                    member: member.clone(),
                    blob_key: v.meta.blob_key.clone(),
                    at: *at,
                    trash: false,
                });
            }
        }
        for (at, member) in index
            .trash_times
            .iter()
            .take_while(|(at, _)| *at <= trash_before)
            .take(limit)
        {
            if let Some(t) = index.trash.get(member) {
                candidates.push(super::history::ExpiredEntry {
                    member: member.clone(),
                    blob_key: t.meta.blob_key.clone(),
                    at: *at,
                    trash: true,
                });
            }
        }
        candidates.sort_by_key(|c| c.at);
        candidates.truncate(limit);
        Ok(candidates)
    }

    fn raises_markers(&self) -> bool {
        true
    }

    async fn raise_marker(&self, iri: &str, value: i64) -> Result<i64, SparqError> {
        // Read and written under the one index lock: no other write lands in between.
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let stored = guard.meta.get(iri).and_then(marker_time);
        let raised = stored.map_or(value, |t| t.max(value));
        if stored != Some(raised) {
            self.admit_resource(&guard, iri)?;
            guard.replace_meta(iri, marker_meta(&raised.to_string()));
        }
        Ok(raised)
    }

    async fn fold_appends(
        &self,
        iri: &str,
        expected: &ResourceMeta,
        blob_key: &str,
    ) -> Result<bool, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        if index.meta.get(iri) != Some(expected) {
            return Ok(false);
        }
        let mut meta = expected.clone();
        meta.blob_key = blob_key.to_owned();
        meta.append_seq = 0;
        if let Some(version) = index.versions.get_mut(iri) {
            version.meta = meta.clone();
        }
        if let Some(trash) = index.trash.get_mut(iri) {
            trash.meta = meta.clone();
        }
        index.replace_meta(iri, meta);
        index
            .fold_predecessors
            .insert(iri.to_owned(), expected.blob_key.clone());
        Ok(true)
    }

    async fn fold_successor(
        &self,
        iri: &str,
        previous_key: &str,
    ) -> Result<Option<String>, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(index
            .meta
            .get(iri)
            .filter(|_| index.fold_predecessors.get(iri).map(String::as_str) == Some(previous_key))
            .map(|meta| meta.blob_key.clone()))
    }

    async fn publish_append(&self, iri: &str, key: &str, blob_key: &str) -> Result<(), SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        let mut index = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let mut meta = index
            .meta
            .get(iri)
            .cloned()
            .filter(|m| m.blob_key == key)
            .ok_or(SparqError::NotFound)?;
        let dir = super::append_dir(key);
        let predecessor = meta.append_seq;
        meta.append_seq = meta
            .append_seq
            .max(index.meta.get(&dir).map_or(0, |m| m.append_seq));
        advance_append(&mut meta)?;
        let record = format!(
            "{dir}{:020}-{}",
            meta.append_seq,
            meta.etag.trim_matches('"')
        );
        self.admit_resource(&index, &dir)?;
        let directory = ResourceMeta {
            content_type: "application/n-triples".into(),
            blob_key: String::new(),
            etag: String::new(),
            last_modified: None,
            append_seq: meta.append_seq,
        };
        let previous_dir = index.meta.insert(dir.clone(), directory);
        if let Err(e) = self.admit_resource(&index, &record) {
            match previous_dir {
                Some(previous) => {
                    index.meta.insert(dir, previous);
                }
                None => {
                    index.meta.remove(&dir);
                }
            }
            return Err(e);
        }
        index.meta.insert(
            record.clone(),
            ResourceMeta {
                content_type: "application/n-triples".into(),
                blob_key: blob_key.into(),
                etag: String::new(),
                last_modified: meta.last_modified,
                append_seq: predecessor,
            },
        );
        index.children.entry(dir).or_default().push(record);
        index.meta.insert(iri.into(), meta);
        Ok(())
    }

    async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.meta.contains_key(iri))
    }

    /// Held in this process's memory: nobody else's.
    fn exclusive(&self) -> Result<(), SparqError> {
        Ok(())
    }

    async fn begin_reclaim_with_appends(&self, blob_key: &str) -> Result<(bool, bool), SparqError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        if !guard.begin_reclaim(blob_key) {
            return Ok((false, false));
        }
        Ok((true, guard.meta.contains_key(&super::append_dir(blob_key))))
    }

    async fn begin_reclaim(&self, blob_key: &str) -> Result<bool, SparqError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.begin_reclaim(blob_key))
    }

    async fn end_reclaim(&self, blob_key: &str) -> Result<(), SparqError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        guard.reclaiming.remove(blob_key);
        Ok(())
    }

    async fn reclaiming(&self) -> Result<Vec<String>, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.reclaiming.iter().cloned().collect())
    }

    async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri)])?;
        self.delete_meta_unchecked(iri).await
    }

    async fn delete_resource(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<Option<String>, SparqError> {
        self.delete_resource_retiring(iri, parent)
            .await
            .map(|r| r.live_key)
    }

    async fn delete_resource_retiring(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<super::history::RetiredResource, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri), parent])?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.retire(iri, parent))
    }

    async fn delete_with_rules(
        &self,
        iri: &str,
        parent: Option<&str>,
        rules: &str,
    ) -> Result<(DeleteOutcome, Vec<String>), SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri), parent, Some(rules)])?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        if !guard.meta.contains_key(iri) {
            return Ok((DeleteOutcome::NotFound, Vec::new()));
        }
        if guard.children.get(iri).is_some_and(|kids| !kids.is_empty()) {
            return Ok((DeleteOutcome::NotEmpty, Vec::new()));
        }
        let mut keys = Vec::new();
        for gone in [iri, rules] {
            let retired = guard.retire(gone, parent);
            keys.extend(retired.live_key.into_iter().chain(retired.version_keys));
        }
        Ok((DeleteOutcome::Deleted, keys))
    }

    async fn delete_meta_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<DeleteOutcome, SparqError> {
        super::limits::refuse_marker_operands(&[Some(iri), parent])?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        // ONE atomic step under the SINGLE lock — there is no `await` between the checks, the delete,
        // and the parent-edge detach, so no concurrent `create_child` (which takes the same lock) can
        // interleave a member between the empty-check and the delete, NOR recreate the child under the
        // parent between the delete and the detach: a concurrent create either runs fully BEFORE this
        // (its child is then observed ⇒ NotEmpty, nothing deleted) or fully AFTER (the container
        // record is gone ⇒ its container-EXISTS guard rejects it). No orphaning window exists. This
        // mirrors the live path's SINGLE atomic modify (container graph + parent edge + marker).
        if !guard.meta.contains_key(iri) {
            return Ok(DeleteOutcome::NotFound);
        }
        // Empty iff there is no non-empty `ldp:contains` set for this container.
        let has_members = guard.children.get(iri).is_some_and(|kids| !kids.is_empty());
        if has_members {
            return Ok(DeleteOutcome::NotEmpty);
        }
        // Empty + present ⇒ drop the record AND its (empty) containment entry together — parity with
        // the live `DROP SILENT GRAPH`, so a re-created container at the same IRI inherits no stale set.
        guard.remove_meta(iri);
        guard.children.remove(iri);
        // ...and detach the parent edge in the SAME atomic step (folded in, per Finding 2), so there is
        // no window in which the container graph is gone but the parent still `ldp:contains` it.
        if let Some(p) = parent {
            if let Some(entry) = guard.children.get_mut(p) {
                entry.retain(|c| c != iri);
            }
        }
        Ok(DeleteOutcome::Deleted)
    }

    async fn create_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<(), SparqError> {
        self.replace_child(container, child, meta).await.map(|_| ())
    }

    async fn replace_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<Option<ResourceMeta>, SparqError> {
        self.commit_child(container, child, meta, false)
    }

    async fn create_child_if_absent(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<bool, SparqError> {
        self.commit_child(container, child, meta, true)
            .map(|previous| previous.is_none())
    }

    async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
        super::limits::refuse_marker_operands(&[Some(container), Some(child)])?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        if let Some(entry) = guard.children.get_mut(container) {
            entry.retain(|c| c != child);
        }
        Ok(())
    }

    async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(guard.children.get(container).cloned().unwrap_or_default())
    }

    async fn list_children_within(
        &self,
        container: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<String>>, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        let Some(all) = guard.children.get(container) else {
            return Ok(Some(Vec::new()));
        };
        if all.len() > max_rows(container, max_bytes) {
            return Ok(None);
        }
        let mut out = Vec::new();
        let mut bytes = 0usize;
        for c in all {
            bytes = bytes.saturating_add(c.len());
            if bytes > max_bytes {
                return Ok(None);
            }
            out.push(c.clone());
        }
        Ok(Some(out))
    }

    async fn referenced_blob_keys(&self) -> Result<std::collections::HashSet<String>, SparqError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        // Every metadata record's `blob_key` is a live reference. Mirrors the live path's
        // `SELECT DISTINCT ?bk` over the `pss:blobKey` predicate across all graphs.
        Ok(guard
            .meta
            .values()
            .filter(|m| !m.blob_key.is_empty())
            .map(|m| m.blob_key.clone())
            .collect())
    }

    async fn read_plan(
        &self,
        target: &str,
        acl_candidates: &[String],
    ) -> Result<ReadPlan, SparqError> {
        // ONE atomic index pass under the single lock — the in-memory analogue of the live
        // client's ONE combined SELECT (one consistent snapshot of target + all candidates), so the
        // counting decorator's 1-query model holds for this double too.
        let guard = self
            .inner
            .lock()
            .map_err(|_| SparqError::Backend("poisoned".into()))?;
        Ok(ReadPlan {
            target: guard.meta.get(target).cloned(),
            acls: acl_candidates
                .iter()
                .map(|c| (c.clone(), guard.meta.get(c).map(|m| m.etag.clone())))
                .collect(),
        })
    }
}

#[cfg(test)]
impl InMemorySparqClient {
    pub(crate) async fn plant_marker(&self, iri: &str, value: &str) -> Result<(), SparqError> {
        self.put_meta_unchecked(iri, marker_meta(value)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn meta(blob_key: &str) -> ResourceMeta {
        ResourceMeta {
            content_type: "text/plain".into(),
            blob_key: blob_key.into(),
            etag: "\"etag\"".into(),
            last_modified: None,
            append_seq: 0,
        }
    }

    #[tokio::test]
    async fn ordinary_delete_returns_the_removed_key_and_detaches_even_an_absent_record() {
        let index = InMemorySparqClient::new();
        index.put_meta("urn:parent", meta("parent")).await.unwrap();
        index
            .create_child("urn:parent", "urn:child", meta("old"))
            .await
            .unwrap();
        index.replace_meta("urn:child", meta("new")).await.unwrap();
        assert_eq!(
            index
                .delete_resource("urn:child", Some("urn:parent"))
                .await
                .unwrap(),
            Some("new".into())
        );
        assert!(!index.exists("urn:child").await.unwrap());
        assert!(index.list_children("urn:parent").await.unwrap().is_empty());
        index
            .create_child("urn:parent", "urn:child", meta("again"))
            .await
            .unwrap();
        index.delete_meta("urn:child").await.unwrap();
        assert_eq!(
            index
                .delete_resource("urn:child", Some("urn:parent"))
                .await
                .unwrap(),
            None
        );
        assert!(index.list_children("urn:parent").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn resource_limit_rejects_new_records_but_allows_replacement() {
        // Mutation witness: removing `admit_resource` makes the second IRI succeed and
        // changes usage from the configured one-resource ceiling.
        let limits = InMemoryStoreLimits::new(usize::MAX, 1);
        let index = InMemorySparqClient::with_limits(limits);

        index.put_meta("urn:a", meta("a1")).await.unwrap();
        assert_eq!(index.usage().unwrap(), 1);
        assert!(matches!(
            index.put_meta("urn:b", meta("b")).await,
            Err(SparqError::QuotaExceeded)
        ));
        assert_eq!(index.usage().unwrap(), 1);

        index.put_meta("urn:a", meta("a2")).await.unwrap();
        assert_eq!(index.get_meta("urn:a").await.unwrap().blob_key, "a2");
        assert_eq!(index.quota(), limits);
    }

    /// The marker's slot is kept for one IRI: the first marker stored. Another of the same shape
    /// (another origin, or with user information) takes room in the pool like any record of it.
    #[tokio::test]
    async fn the_marker_slot_holds_one_marker_alone() {
        let limits = InMemoryStoreLimits::default().with_pool(1, usize::MAX);
        let index = InMemorySparqClient::with_limits(limits);
        let pooled = "http://a.example/.lws/subscriptions/";
        index.put_meta(pooled, meta("")).await.unwrap();
        let marker = "http://a.example/.lws/subscriptions/#high-water";
        assert_eq!(index.raise_marker(marker, 5).await.unwrap(), 5);
        for other in [
            "http://b.example/.lws/subscriptions/#high-water",
            "http://u@a.example/.lws/subscriptions/#high-water",
        ] {
            assert!(
                matches!(
                    index.raise_marker(other, 5).await,
                    Err(SparqError::ServicePoolFull)
                ),
                "{other}"
            );
        }
        assert_eq!(index.raise_marker(marker, 9).await.unwrap(), 9);
        for not in [
            "http://:/.lws/subscriptions/#high-water",
            "http://a b/.lws/subscriptions/#high-water",
            "http:// /.lws/subscriptions/#high-water",
            "http://[garbage]/.lws/subscriptions/#high-water",
            "http://[::1]x/.lws/subscriptions/#high-water",
            "http://a%zz/.lws/subscriptions/#high-water",
        ] {
            assert!(!crate::store::is_service_marker(not), "{not}");
        }
        assert!(crate::store::is_service_marker(
            "https://127.0.0.1:8443/.lws/subscriptions/#high-water"
        ));
        assert!(!crate::store::is_service_marker(
            "http://a.example:x/.lws/subscriptions/#high-water"
        ));
        assert!(crate::store::is_service_marker(
            "http://a.example:3000/.lws/subscriptions/#high-water"
        ));
        assert!(crate::store::is_service_marker(
            "http://[::1]:3000/.lws/subscriptions/#high-water"
        ));
        assert!(!crate::store::is_service_marker(
            "http://u@a.example/.lws/subscriptions/#high-water"
        ));
        assert!(crate::store::is_service_marker(
            "http://a.example/x/.lws/subscriptions/#high-water"
        ));
        for ordinary in [
            "http://a.example/x/.lws/subscriptions/record",
            "http://a.example/x/.lws/subscriptions/#other",
            "http://a.example/x?next=/.lws/subscriptions/#high-water",
            "http://a.example/x#part/.lws/subscriptions/#high-water",
        ] {
            assert!(!crate::store::is_service_marker(ordinary), "{ordinary}");
        }
    }

    /// A marker admitted to the pool (the slot held by another) stays in it when the slot's
    /// holder is removed and it is written again: the pool's count is exact throughout, so it
    /// frees its room when removed and never wraps.
    #[tokio::test]
    async fn a_pooled_marker_is_never_moved_into_the_slot() {
        let limits = InMemoryStoreLimits::default().with_pool(2, usize::MAX);
        let index = InMemorySparqClient::with_limits(limits);
        let a = "http://a.example/.lws/subscriptions/#high-water";
        let b = "http://b.example/.lws/subscriptions/#high-water";
        let pooled = |index: &InMemorySparqClient| index.inner.lock().unwrap().meta.pooled();
        index.raise_marker(a, 1).await.unwrap();
        index.raise_marker(b, 1).await.unwrap();
        assert_eq!(pooled(&index), 1);
        // Exercise internal accounting for a legacy marker removal; public mutators refuse it.
        index.delete_meta_unchecked(a).await.unwrap();
        index.raise_marker(b, 2).await.unwrap();
        assert_eq!(pooled(&index), 1, "moved into the slot");
        index.delete_meta_unchecked(b).await.unwrap();
        assert_eq!(pooled(&index), 0);
        // The pool's two places are both free again, and the slot takes a new marker apart.
        for at in ["x", "y"] {
            let iri = format!("http://a.example/.lws/subscriptions/{at}");
            index.put_meta(&iri, meta("")).await.unwrap();
        }
        index.raise_marker(a, 3).await.unwrap();
        assert_eq!(pooled(&index), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn concurrent_metadata_writes_cannot_over_admit_resource_limit() {
        // Admission and insertion happen under one lock, so racing writers cannot each
        // observe a spare final slot.
        let index = Arc::new(InMemorySparqClient::with_limits(InMemoryStoreLimits::new(
            usize::MAX,
            8,
        )));
        let mut handles = Vec::new();
        for n in 0..64 {
            let index = Arc::clone(&index);
            handles.push(tokio::spawn(async move {
                index.put_meta(&format!("urn:{n}"), meta("blob")).await
            }));
        }

        let mut admitted = 0;
        for handle in handles {
            match handle.await.unwrap() {
                Ok(()) => admitted += 1,
                Err(SparqError::QuotaExceeded) => {}
                Err(other) => panic!("unexpected index error: {other}"),
            }
        }
        assert_eq!(admitted, 8);
        assert_eq!(index.usage().unwrap(), 8);
    }
}
