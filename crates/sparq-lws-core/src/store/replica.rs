//! The index determines the role for every client sharing this backend.
//! Replica reads can race with the writer's remote object reclamation.

use super::{
    BlobStore, Bytes, CompositeStore, Lifecycle, ResourceMeta, ServerError, ServerResult,
    SparqClient, SparqError,
};

#[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Role {
    #[default]
    Ordinary,
    Writer,
    Replica,
}

#[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
impl Role {
    pub(super) fn of(graph: &sparq_core::Graph) -> Self {
        if graph.ship_reader().is_some() {
            Self::Writer
        } else if graph.shipping_history().is_ok() {
            // Also protect a read-only positioned image passed to over().
            Self::Replica
        } else {
            Self::Ordinary
        }
    }
}

impl Lifecycle {
    pub(super) fn missing_object(&self) -> ServerError {
        #[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
        match self.role {
            Role::Replica => return ServerError::ResourceChanged,
            Role::Writer => return ServerError::BytesUnavailable,
            Role::Ordinary => {}
        }
        ServerError::Storage("byte/index inconsistency".into())
    }

    /// True when changes to the index arrive exclusively from a shipping feed.
    pub fn is_replica(&self) -> bool {
        #[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
        return self.role == Role::Replica;
        #[cfg(not(all(feature = "log-shipping", not(target_arch = "wasm32"))))]
        false
    }

    pub(super) fn require_writer(&self) -> Result<(), SparqError> {
        if self.is_replica() {
            return Err(SparqError::Backend("a replica cannot write".into()));
        }
        Ok(())
    }
}

impl<S: SparqClient, B: BlobStore> CompositeStore<S, B> {
    // The underlying object API also serves the decoder, which needs raw
    // ciphertext. Check at the resource boundary before consulting any cache,
    // for both base bodies and each insert in a chain.
    pub(super) fn check_decoder(&self, key: &str) -> ServerResult<()> {
        if !self.blob.requires_envelope()
            && sparq_lws_blob_key::parse(key)
                .is_some_and(|(bare, _)| bare.starts_with(sparq_lws_blob_key::ENVELOPE_PREFIX))
        {
            return Err(ServerError::Storage(
                "encrypted blob requires a decoder".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn try_fetch_body(
        &self,
        iri: &str,
        meta: &ResourceMeta,
    ) -> ServerResult<Option<Bytes>> {
        let result = self.fetch_snapshot_bytes(iri, meta).await;
        #[cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]
        if self.lifecycle.role != Role::Ordinary {
            // We have a pointer. An unreadable object is never evidence that
            // the resource (in particular an ACL) was absent. Only a missing
            // object or a changed pointer calls for retrying authorization.
            return match result {
                Ok(None) if self.lifecycle.is_replica() => Err(ServerError::ResourceChanged),
                Err(ServerError::ResourceChanged) => Err(ServerError::ResourceChanged),
                Err(_) => Err(ServerError::BytesUnavailable),
                other => other,
            };
        }
        result
    }
}
