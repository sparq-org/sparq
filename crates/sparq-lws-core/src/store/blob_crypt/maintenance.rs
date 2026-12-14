//! Key changes and resumable, one-snapshot-at-a-time body migration.

use super::*;
use crate::error::{ServerError, ServerResult};
use crate::store::{is_data_key_record, is_hold_record, is_service_marker, map_sparq};

/// Operations requiring the decorator's key slots and authenticated envelope information.
#[async_trait]
pub trait KeyAdmin: Send + Sync {
    /// Publish a fresh current key, retaining the old key for reads.
    async fn rotate_dek(&self, scope: &BlobScope) -> Result<(), BlobError>;
    /// Rewrap current and retired DEKs without accessing resource bytes.
    async fn rewrap(&self) -> Result<(), BlobError>;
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

    async fn rewrap(&self) -> Result<(), BlobError> {
        for record in self.records.all().await? {
            // Same lock order as seal. Reload under both locks so a reservation
            // extension or retirement after enumeration cannot be rolled back.
            let pod = self.pod_slot(&record.pod).await;
            let _writer = pod.lock().await;
            let id = record.id()?;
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
                self.records.save(&latest).await?;
                if let Some(c) = &mut saved {
                    c.record = latest;
                }
                cached.value = saved;
            }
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

/// Encrypted composite store shared by the two native protocol adapters.
#[async_trait]
pub trait CryptAdmin: Send + Sync {
    /// Whether the configured scope policy can produce this pod at this root.
    fn accepts_pod(&self, root: &str, pod: &BlobScope) -> bool;
    /// Switch subsequent writes to a fresh DEK.
    async fn rotate_dek(&self, scope: &BlobScope) -> ServerResult<()>;
    /// Move all key records to the provider's active KEK version.
    async fn rewrap(&self) -> ServerResult<()>;
    /// Re-seal legacy and retired-key snapshots. Already migrated snapshots are skipped.
    async fn reencrypt(&self, scope: &BlobScope) -> ServerResult<()>;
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

    async fn reseal(&self, keys: &dyn KeyAdmin, iri: &str, scope: &BlobScope) -> ServerResult<()> {
        if self.body_scope(iri).await? != *scope {
            return Ok(());
        }
        let meta = self.get_meta_mapped(iri).await?;
        if meta.blob_key.is_empty() {
            return Ok(());
        }
        // Bypass the body cache. Check even current envelopes before skipping.
        let (body, current) = keys
            .read_for_reseal(scope, &meta.blob_key)
            .await
            .map_err(storage)?;
        if current && meta.append_seq == 0 {
            return Ok(());
        }
        let body = self.merge_appends(scope, &meta, body).await?;
        let key = Self::mint_blob_key(iri, true)?;
        self.blob
            .put_scoped(scope, &key, body.clone())
            .await
            .map_err(storage)?;
        self.replace_snapshot(iri, scope, &meta, &key, &body)
            .await
            .map_err(map_sparq)
    }
}

#[async_trait]
impl<S: SparqClient, B: BlobStore> CryptAdmin for CompositeStore<S, B> {
    fn accepts_pod(&self, root: &str, pod: &BlobScope) -> bool {
        match &self.blob_scope {
            // The reserved service pool retains its root scope even with an override.
            BlobScopePolicy::Fixed(fixed) => pod == fixed || pod.0 == root,
            BlobScopePolicy::LwsStorage(_) | BlobScopePolicy::Lws => {
                *pod == self.blob_scope.scope(root)
            }
            BlobScopePolicy::Solid => {
                pod.0.starts_with(root)
                    && *pod == self.blob_scope.scope(&pod.0)
                    && oxiri::Iri::parse(pod.0.as_str()).is_ok()
                    && !pod.0.split('/').any(|part| matches!(part, "." | ".."))
            }
        }
    }

    async fn rotate_dek(&self, scope: &BlobScope) -> ServerResult<()> {
        self.keys()?.rotate_dek(scope).await.map_err(storage)
    }

    async fn rewrap(&self) -> ServerResult<()> {
        self.keys()?.rewrap().await.map_err(storage)
    }

    async fn reencrypt(&self, scope: &BlobScope) -> ServerResult<()> {
        let keys = self.keys()?;
        let mut failures = 0usize;
        for iri in self.sparq.blob_resources().await.map_err(map_sparq)? {
            // A hold must keep its original immutable pointer. Insert records
            // migrate with their owning snapshot, including versions and trash.
            if is_hold_record(&iri)
                || is_data_key_record(&iri)
                || is_service_marker(&iri)
                || iri.starts_with(crate::store::APPEND_ROOT)
            {
                continue;
            }
            match self.reseal(keys, &iri, scope).await {
                Ok(()) | Err(ServerError::NotFound) => {}
                Err(_) => failures += 1,
            }
            tokio::task::yield_now().await;
        }
        if failures > 0 {
            return Err(ServerError::Storage(format!(
                "failed to re-encrypt {failures} snapshots"
            )));
        }
        Ok(())
    }
}
