//! Key changes and resumable, one-snapshot-at-a-time body migration.

use std::collections::HashSet;

use futures_util::StreamExt;

use super::*;
use crate::error::{ServerError, ServerResult};
use crate::store::{
    append_dir, is_data_key_record, is_hold_record, is_service_marker, map_sparq, Store,
    APPEND_ROOT, HELD_CONTAINER, READ_RACE_RETRIES,
};

/// Whether a long operation may go on.
pub type Proceed<'a> = &'a (dyn Fn() -> Result<(), BlobError> + Sync);

/// Operations requiring the decorator's key slots and authenticated envelope information.
#[async_trait]
pub trait KeyAdmin: Send + Sync {
    /// Publish a fresh current key, retaining the old key for reads.
    async fn rotate_dek(&self, scope: &BlobScope) -> Result<(), BlobError>;
    /// Whether a data key of `scope`, current or retired, exists.
    async fn has_dek(&self, scope: &BlobScope) -> Result<bool, BlobError>;
    /// Rewrap current and retired DEKs without accessing resource bytes. `proceed` is asked
    /// before each one, and its error ends the operation there.
    async fn rewrap(&self, proceed: Proceed<'_>) -> Result<(), BlobError>;
    /// Read through the decoder, returning whether the body uses a current DEK.
    async fn read_for_reseal(
        &self,
        scope: &BlobScope,
        key: &str,
    ) -> Result<(Bytes, bool), BlobError>;
}

#[async_trait]
impl<B: BlobStore, K: KeyProvider> KeyAdmin for EncryptingBlobStore<B, K> {
    async fn rotate_dek(&self, scope: &BlobScope) -> Result<(), BlobError> {
        if scope.0.is_empty() {
            return Err(invalid_record());
        }
        let pod = self.pod_slot(&scope.0).await;
        let mut state = pod.lock().await;
        if let Some(id) = self.resolve_current(scope, &mut state.value).await? {
            let slot = self.key_slot(id).await;
            let observed = slot.observed();
            let mut cached = slot.lock().await;
            self.refresh(id, &slot, &mut cached, observed).await?;
            self.retire(scope, &mut state.value, &mut cached).await?;
        }
        self.generate(scope, &mut state.value).await?;
        Ok(())
    }

    async fn has_dek(&self, scope: &BlobScope) -> Result<bool, BlobError> {
        let slot = self.pods.lock().await.get(&scope.0).cloned();
        if let Some(slot) = slot {
            if matches!(slot.lock().await.value, Some(PodKey::Current(_))) {
                return Ok(true);
            }
        }
        // A pod can be left with retired keys only.
        let records = self.records.all().await?;
        Ok(records.iter().any(|record| record.pod == scope.0))
    }

    async fn rewrap(&self, proceed: Proceed<'_>) -> Result<(), BlobError> {
        for record in self.records.all().await? {
            proceed()?;
            let id = record.id()?;
            let result = self.rewrap_record(id, &record.pod).await;
            self.release_empty(Some(id), Some(&record.pod)).await;
            result?;
        }
        self.sweep_expired_keys().await;
        Ok(())
    }

    async fn read_for_reseal(
        &self,
        scope: &BlobScope,
        key: &str,
    ) -> Result<(Bytes, bool), BlobError> {
        self.decrypt(Some(scope), key).await
    }
}

impl<B: BlobStore, K: KeyProvider> EncryptingBlobStore<B, K> {
    async fn rewrap_record(&self, id: [u8; 16], pod: &str) -> Result<(), BlobError> {
        // Same lock order as seal. Reload under both locks so a reservation
        // extension or retirement after enumeration cannot be rolled back.
        let pod = self.pod_slot(pod).await;
        let _writer = pod.lock().await;
        let slot = self.key_slot(id).await;
        let mut cached = slot.lock().await;
        let mut latest = self.records.load(&id).await?;
        let old = WrappedKey::from_bytes(&latest.wrapped).map_err(crypt_error)?;
        let new = self
            .provider
            .rewrap(&old, &latest.context())
            .await
            .map_err(crypt_error)?;
        if old != new {
            latest.wrapped = new.to_bytes().map_err(crypt_error)?;
            // Remove stale wrapping before the commit await, even on cancellation.
            let mut saved = cached.value.take();
            self.records.update(&latest).await?;
            if let Some(c) = &mut saved {
                c.record = latest;
            }
            cached.value = saved;
        }
        Ok(())
    }
}

/// Encrypted composite store shared by the two native protocol adapters.
#[async_trait]
pub trait CryptAdmin: Send + Sync {
    /// Whether the configured scope policy can produce this pod at this root.
    fn accepts_pod(&self, root: &str, pod: &BlobScope) -> bool;
    /// Whether this storage knows the pod, so that a mistyped one is not reported as done.
    /// True for the pod of the storage root itself, and for one that has a data key, an
    /// index entry for its own IRI, or a retained version or trashed resource. Every
    /// write through a protocol adapter leaves one of those. Live resources are not scanned.
    async fn has_pod(&self, root: &str, pod: &BlobScope) -> ServerResult<bool>;
    /// Switch subsequent writes to a fresh DEK. Creates a key for a pod without one, so
    /// check [`has_pod`](Self::has_pod) first.
    async fn rotate_dek(&self, scope: &BlobScope) -> ServerResult<()>;
    /// Move all key records to the provider's active KEK version.
    async fn rewrap(&self) -> ServerResult<()>;
    /// Re-seal legacy and retired-key snapshots. Already migrated snapshots are skipped.
    /// `Ok` means the blob store holds no plaintext body of this pod any longer. Anything
    /// left over is an error, and a repeat pass continues from there. The error counts
    /// bodies kept only by a retained snapshot apart from those that failed.
    async fn reencrypt(&self, scope: &BlobScope) -> ServerResult<()>;
}

/// Whether a record names a body that is re-sealed on its own. A hold must keep its
/// original immutable pointer. Insert records migrate with their owning snapshot,
/// including versions and trash.
fn names_body(iri: &str) -> bool {
    !(is_hold_record(iri)
        || is_data_key_record(iri)
        || is_service_marker(iri)
        || iri.starts_with(APPEND_ROOT))
}

fn storage(error: BlobError) -> ServerError {
    ServerError::Storage(error.to_string())
}

impl<S: SparqClient, B: BlobStore> CompositeStore<S, B> {
    fn keys(&self) -> ServerResult<&dyn KeyAdmin> {
        self.blob
            .key_admin()
            .ok_or_else(|| ServerError::Storage("encryption disabled".into()))
    }

    // Whether the `listed` key needs no more work: it belongs to another pod, or
    // `iri` still names it and its body is current. A replaced or superseded key
    // reports false, since another record may name it by now.
    async fn reseal(
        &self,
        keys: &dyn KeyAdmin,
        iri: &str,
        listed: &str,
        scope: &BlobScope,
    ) -> ServerResult<bool> {
        if self.body_scope(iri).await? != *scope {
            return Ok(true);
        }
        let meta = self.get_meta_mapped(iri).await?;
        if meta.blob_key.is_empty() {
            return Ok(false);
        }
        // Bypass the body cache. Check even current envelopes before skipping.
        let (body, current) =
            keys.read_for_reseal(scope, &meta.blob_key)
                .await
                .map_err(|error| match error {
                    BlobError::NotFound => ServerError::ResourceChanged,
                    other => storage(other),
                })?;
        if current && meta.append_seq == 0 {
            return Ok(meta.blob_key == listed);
        }
        let body = self.merge_appends(scope, &meta, body).await?;
        let (key, _reservation) = self.reserve_blob_key(iri)?;
        self.blob
            .put_scoped(scope, &key, body)
            .await
            .map_err(storage)?;
        self.replace_snapshot(iri, &meta, &key).await?;
        Ok(false)
    }

    // Re-seal what `iri` names, re-reading it when a concurrent change wins.
    async fn settle(
        &self,
        keys: &dyn KeyAdmin,
        iri: &str,
        listed: &str,
        scope: &BlobScope,
    ) -> ServerResult<bool> {
        let mut retries = 0;
        loop {
            match self.reseal(keys, iri, listed, scope).await {
                Err(ServerError::ResourceChanged) if retries < READ_RACE_RETRIES => retries += 1,
                // Deleted or moved meanwhile. A row that stands is an inconsistency.
                Err(ServerError::NotFound) if matches!(self.sparq.exists(iri).await, Ok(false)) => {
                    return Ok(false)
                }
                other => return other,
            }
        }
    }

    // The records that name each plaintext body.
    async fn legacy_records(&self) -> ServerResult<HashMap<String, Vec<String>>> {
        let mut named = HashMap::<String, Vec<String>>::new();
        for (iri, key) in self.sparq.blob_records().await.map_err(map_sparq)? {
            if !envelope_key(&key) {
                named.entry(key).or_default().push(iri);
            }
        }
        Ok(named)
    }

    // Look for stored plaintext the scan could not replace: bodies no record names,
    // left by a write or reclaim cut short, are removed. Bodies a hold or a put-back
    // still names under this pod are added to `unfinished`. Returns how many bodies only
    // a retained snapshot keeps, and how many wait for their delayed deletion, of any pod:
    // nothing live says which pod those belong to.
    async fn find_legacy(
        &self,
        scope: &BlobScope,
        unfinished: &mut HashSet<String>,
    ) -> ServerResult<(usize, usize)> {
        let mut legacy = Vec::new();
        let mut stored = self.blob.list_stream().await.map_err(storage)?;
        while let Some(entry) = stored.next().await {
            self.lifecycle.check_stop()?;
            let key = entry.map_err(storage)?.key;
            if !envelope_key(&key) {
                legacy.push(key);
            }
        }
        drop(stored);
        if legacy.is_empty() {
            return Ok((0, 0));
        }
        let named = self.legacy_records().await?;
        for key in legacy.iter().filter(|key| !named.contains_key(*key)) {
            self.lifecycle.check_stop()?;
            // The decorator refuses plaintext writes, so none is in flight here
            // and no grace period applies. The index still has the last word.
            self.reclaim_blob(key).await;
        }
        // Reclaiming a base withdraws its inserts' records too, but keeps the bytes a
        // snapshot pins. So judge what is left by the records as they are now.
        let named = self.legacy_records().await?;
        let extended: HashSet<_> = named.keys().map(|key| append_dir(key)).collect();
        let queue = self.lifecycle.reclaims.get();
        let queued = queue.map(|queue| queue.waiting()).unwrap_or_default();
        let queued_dirs: HashSet<_> = queued.iter().map(|key| append_dir(key)).collect();
        let (mut pinned, mut waiting) = (0, 0);
        for key in legacy {
            self.lifecycle.check_stop()?;
            let mut waits = queued.contains(&key);
            let mut live = false;
            let mut ours = false;
            for iri in named.get(&key).into_iter().flatten() {
                if iri.starts_with(APPEND_ROOT) {
                    // An insert goes with the base it extends, while a record names that.
                    let dir = &iri[..=iri.rfind('/').unwrap_or_default()];
                    live |= extended.contains(dir);
                    waits |= queued_dirs.contains(dir);
                } else {
                    live = true;
                    ours = ours || self.names_body_in(iri, scope).await;
                }
            }
            if !live {
                if self.lifecycle.pinned(&key) {
                    pinned += 1;
                    continue;
                }
                if waits && self.blob.exists(&key).await.map_err(storage)? {
                    waiting += 1;
                    continue;
                }
                ours = true;
            }
            if ours && self.blob.exists(&key).await.map_err(storage)? {
                unfinished.insert(key);
            }
        }
        Ok((pinned, waiting))
    }

    // Unknown ownership counts as this pod's, so a pass never overstates its result.
    async fn names_body_in(&self, iri: &str, scope: &BlobScope) -> bool {
        let owner = if iri == HELD_CONTAINER {
            // The holds' container is empty.
            return false;
        } else if is_hold_record(iri) {
            // A hold's directory records the resource it was taken on.
            let directory = &iri[..=iri.rfind('/').unwrap_or_default()];
            match self.sparq.get_meta(directory).await {
                Ok(meta) if !meta.etag.is_empty() => meta.etag,
                _ => return true,
            }
        } else {
            iri.to_owned()
        };
        self.body_scope(&owner).await.map_or(true, |s| s == *scope)
    }
}

#[async_trait]
impl<S: SparqClient, B: BlobStore> CryptAdmin for CompositeStore<S, B> {
    fn accepts_pod(&self, root: &str, pod: &BlobScope) -> bool {
        match &self.blob_scope {
            // The reserved service pool keeps the origin's scope even with an override.
            BlobScopePolicy::Fixed(fixed) => {
                pod == fixed || *pod == BlobScopePolicy::Lws.scope(root)
            }
            BlobScopePolicy::LwsStorage(_) | BlobScopePolicy::Lws => {
                *pod == self.blob_scope.scope(root)
            }
            BlobScopePolicy::Solid => {
                // A path-prefixed base already determines the first segment.
                pod.0.starts_with(&self.blob_scope.scope(root).0)
                    && *pod == self.blob_scope.scope(&pod.0)
                    && oxiri::Iri::parse(pod.0.as_str()).is_ok()
                    && !pod.0.split('/').any(|part| matches!(part, "." | ".."))
            }
        }
    }

    async fn has_pod(&self, root: &str, pod: &BlobScope) -> ServerResult<bool> {
        // Covers every configured identity: `accepts_pod` admits no other for those.
        if *pod == self.blob_scope.scope(root) || *pod == BlobScopePolicy::Lws.scope(root) {
            return Ok(true);
        }
        // The pod's container, or a resource directly below the origin.
        for iri in [pod.0.as_str(), pod.0.trim_end_matches('/')] {
            if self.sparq.exists(iri).await.map_err(map_sparq)? {
                return Ok(true);
            }
        }
        if self.keys()?.has_dek(pod).await.map_err(storage)? {
            return Ok(true);
        }
        let owns = |original: &str| self.blob_scope.scope(original) == *pod;
        let trash = self.sparq.trash_entries().await.map_err(map_sparq)?;
        if trash.iter().any(|entry| owns(&entry.fields.original)) {
            return Ok(true);
        }
        let versions = self.sparq.versions(None).await.map_err(map_sparq)?;
        Ok(versions.iter().any(|version| owns(&version.original)))
    }

    async fn rotate_dek(&self, scope: &BlobScope) -> ServerResult<()> {
        self.keys()?.rotate_dek(scope).await.map_err(storage)
    }

    async fn rewrap(&self) -> ServerResult<()> {
        let proceed = || match self.lifecycle.check_stop() {
            Ok(()) => Ok(()),
            Err(error) => Err(BlobError::Backend(error.to_string())),
        };
        self.keys()?.rewrap(&proceed).await.map_err(storage)
    }

    async fn reencrypt(&self, scope: &BlobScope) -> ServerResult<()> {
        let keys = self.keys()?;
        let mut unfinished = HashSet::new();
        // Versioning, trash and restores can hand a body to a record the scan has
        // already passed or never listed. Follow the bodies present at the start
        // until no record names one that still needs work.
        let mut open: Option<HashSet<String>> = None;
        for round in 0.. {
            let mut records = self.sparq.blob_records().await.map_err(map_sparq)?;
            records.retain(|(iri, _)| names_body(iri));
            let open = open.get_or_insert_with(|| records.iter().map(|r| r.1.clone()).collect());
            records.retain(|(_, key)| open.contains(key));
            if records.is_empty() {
                break;
            }
            if round > READ_RACE_RETRIES {
                unfinished.extend(records.into_iter().map(|(_, key)| key));
                break;
            }
            for (iri, key) in records {
                self.lifecycle.check_stop()?;
                match self.settle(keys, &iri, &key, scope).await {
                    Ok(false) => {}
                    Ok(true) => {
                        open.remove(&key);
                    }
                    Err(_) => {
                        open.remove(&key);
                        unfinished.insert(key);
                    }
                }
                tokio::task::yield_now().await;
            }
        }
        // The claim outlives a base whose inserts remain, from this pass or from one
        // cut short. The scan cannot see those, so finish every claim before looking
        // for what is left. A claim that fails does not keep the others from that.
        let reclaimed = self.finish_reclaims().await;
        let (pinned, waiting) = self.find_legacy(scope, &mut unfinished).await?;
        reclaimed.map_err(|_| ServerError::Storage("blob cleanup incomplete".into()))?;
        let failed = unfinished.len();
        if (failed, pinned, waiting) == (0, 0, 0) {
            return Ok(());
        }
        let mut left = format!("{failed} bodies not re-encrypted");
        if pinned > 0 {
            left += &format!(
                "; {pinned} plaintext bodies of any pod are kept only by retained snapshots: \
                 remove those snapshots, restart and repeat"
            );
        }
        if waiting > 0 {
            left += &format!(
                "; {waiting} replaced plaintext bodies of any pod wait for the reclaim delay: \
                 repeat after it"
            );
        }
        Err(ServerError::Storage(left))
    }
}
