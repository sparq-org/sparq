//! The commands of a planned handover, on stopped data directories.

use super::super::{invalid, NativeBlobs, StorageConfig, ENV_DATA_DIR};
use super::config::format;
use sparq_lws_core::store::{
    blob_object::ObjectBlobStore, embedded::HandoverToken, EmbeddedSparqClient,
};
use std::{io, path::Path};

impl StorageConfig {
    /// The data directory and the store of the key lists. Accepts the settings of a writer
    /// and those of a replica, because the directory changes from one to the other.
    fn stopped(&self) -> io::Result<(&Path, ObjectBlobStore)> {
        let data = self
            .data_dir
            .as_ref()
            .ok_or_else(|| invalid(format!("this command requires {ENV_DATA_DIR}")))?;
        format(data, self.encryption_enabled(), self.blob_url.as_deref())?;
        match self.native_blobs(None)? {
            NativeBlobs::Object(blobs) => Ok((data, blobs.0)),
            _ => Err(invalid("a handover requires the shared object backend")),
        }
    }

    /// The token of the handover that ended this writer, and whether the stored key lists
    /// have changed since.
    pub(crate) async fn handover_token(&self) -> io::Result<(HandoverToken, bool)> {
        let (data, lists) = self.stopped()?;
        EmbeddedSparqClient::handover_token(data, &lists).await
    }

    /// Make a writer of this replica, at exactly the end of the last one.
    pub(crate) async fn promote(&self, token: &HandoverToken) -> io::Result<()> {
        let (data, lists) = self.stopped()?;
        EmbeddedSparqClient::promote(data, &lists, token).await
    }
}
