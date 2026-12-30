//! Native, create-only object storage for opaque LWS blob keys.
//!
//! This crate is independent of the server. The optional server adapter implements its
//! `BlobStore` trait and maps these errors to the server's opaque error vocabulary.
#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;
use std::time::SystemTime;

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{StreamExt, TryStreamExt};
use object_store::path::Path;
use object_store::{ObjectMeta, ObjectStore, ObjectStoreExt, PutMode};

mod records;
mod shared_log;
pub use records::{Record, Records, Version, Written};
pub use shared_log::{
    Follower, Image, Images, Lease, Next, Place, SharedLog, Step, Stream, Takeover, Upload,
};

/// An opaque error: backend diagnostic strings can contain configuration and URLs.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// The key does not match the blob-key grammar.
    #[error("invalid blob key")]
    InvalidKey,
    /// The constructor configuration is invalid or its provider feature is disabled.
    #[error("invalid blob-store configuration or disabled provider")]
    Configuration,
    /// No object exists at this key.
    #[error("blob not found")]
    NotFound,
    /// A create would replace an existing object.
    #[error("blob already exists")]
    AlreadyExists,
    /// An object-store operation failed.
    #[error("object-store operation failed")]
    Backend,
    /// The object store cannot do a conditional write, or does not check the condition.
    #[error("the object store does not support conditional writes")]
    Unconditional,
    /// An object of the shared log is not what its name says.
    #[error("an object of the shared log is damaged")]
    Damaged,
}

fn opaque_error(error: object_store::Error) -> Error {
    match error {
        object_store::Error::NotFound { .. } => Error::NotFound,
        object_store::Error::AlreadyExists { .. } | object_store::Error::Precondition { .. } => {
            Error::AlreadyExists
        }
        object_store::Error::NotImplemented { .. } | object_store::Error::NotSupported { .. } => {
            Error::Unconditional
        }
        _ => Error::Backend,
    }
}

fn validate_key(key: &str) -> Result<(&str, bool), Error> {
    sparq_lws_blob_key::parse(key).ok_or(Error::InvalidKey)
}

/// Whether `id` can name a key list. Snapshots are named by decimal timestamps.
fn decimal(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

/// A listed key and its backend-recorded modification time. No delete generation is advertised.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The original logical key, including `$pool$` for a pooled object.
    pub key: String,
    /// Backend modification time, used by the reconciler's grace window.
    pub last_modified: SystemTime,
}

/// A create-only byte plane under a dedicated object prefix.
///
/// Keys must never be reused, including after deletion. `PutMode::Create` prevents replacing
/// extant bytes; callers retain responsibility for minting fresh keys for every write.
#[derive(Clone)]
pub struct ObjectBlobStore {
    store: Arc<dyn ObjectStore>,
    prefix: Path,
}

// Do not expose provider Display/Debug implementations or configured URLs.
impl std::fmt::Debug for ObjectBlobStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectBlobStore").finish_non_exhaustive()
    }
}

impl ObjectBlobStore {
    /// Wrap an existing backend, isolating this store under `prefix`.
    pub fn new(store: Arc<dyn ObjectStore>, prefix: impl AsRef<str>) -> Result<Self, Error> {
        let prefix = Path::parse(prefix.as_ref()).map_err(|_| Error::Configuration)?;
        Ok(Self { store, prefix })
    }

    /// Open `file://`, `s3://` (`aws`), `az://` (`azure`), or `gs://` (`gcp`).
    ///
    /// Options are the pinned object_store provider's configuration key/value pairs;
    /// unknown options are rejected. Provider credential discovery may consult local files,
    /// environment variables or instance metadata unless explicit credentials are supplied.
    /// Query strings, fragments, and URL user information are refused.
    pub fn from_url<I, K, V>(url: &str, options: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: Into<String>,
    {
        let url = url::Url::parse(url).map_err(|_| Error::Configuration)?;
        if !matches!(url.scheme(), "file" | "s3" | "az" | "gs")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Configuration);
        }
        let options = options
            .into_iter()
            .map(|(key, value)| {
                let key = key.as_ref();
                let known = match url.scheme() {
                    #[cfg(feature = "aws")]
                    "s3" => key.parse::<object_store::aws::AmazonS3ConfigKey>().is_ok(),
                    #[cfg(feature = "azure")]
                    "az" => key.parse::<object_store::azure::AzureConfigKey>().is_ok(),
                    #[cfg(feature = "gcp")]
                    "gs" => key.parse::<object_store::gcp::GoogleConfigKey>().is_ok(),
                    _ => false,
                };
                if !known {
                    return Err(Error::Configuration);
                }
                Ok((key.to_owned(), value.into()))
            })
            .collect::<Result<Vec<(String, String)>, _>>()?;
        let (store, prefix) =
            object_store::parse_url_opts(&url, options).map_err(|_| Error::Configuration)?;
        Ok(Self {
            store: store.into(),
            prefix,
        })
    }

    fn path(&self, key: &str) -> Result<Path, Error> {
        let (bare, pooled) = validate_key(key)?;
        Ok(if pooled {
            self.prefix.clone().join("pool").join(bare)
        } else {
            self.prefix.clone().join(bare)
        })
    }

    /// Create fresh bytes, refusing an existing key atomically at the backend.
    pub async fn put(&self, key: &str, body: Bytes) -> Result<(), Error> {
        let path = self.path(key)?;
        self.store
            .put_opts(&path, body.into(), PutMode::Create.into())
            .await
            .map_err(opaque_error)?;
        Ok(())
    }

    /// Read a blob's bytes.
    pub async fn get(&self, key: &str) -> Result<Bytes, Error> {
        self.read(&self.path(key)?).await
    }

    /// Test existence through HEAD, mapping only NotFound to false.
    pub async fn exists(&self, key: &str) -> Result<bool, Error> {
        Ok(self.stat(key).await?.is_some())
    }

    /// Unconditionally remove a key, succeeding when it is already absent.
    pub async fn delete(&self, key: &str) -> Result<(), Error> {
        self.remove(&self.path(key)?).await
    }

    /// Return one object's current metadata through HEAD.
    pub async fn stat(&self, key: &str) -> Result<Option<Entry>, Error> {
        let path = self.path(key)?;
        match self.store.head(&path).await {
            Ok(meta) => Ok(Some(Entry {
                key: key.into(),
                last_modified: meta.last_modified.into(),
            })),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(opaque_error(e)),
        }
    }

    /// Stream backend pages lazily, yielding only valid keys in this store's namespace.
    ///
    /// Objects outside the key grammar or in nested foreign directories are left alone.
    pub fn list(&self) -> BoxStream<'_, Result<Entry, Error>> {
        self.store
            .list(Some(&self.prefix))
            .filter_map(move |meta| async move {
                match meta {
                    Ok(meta) => self.entry(meta).map(Ok),
                    Err(e) => Some(Err(opaque_error(e))),
                }
            })
            .boxed()
    }

    /// Where the key list `id` is stored. Blob listings pass over this directory.
    fn key_list_path(&self, id: &str) -> Result<Path, Error> {
        if !decimal(id) {
            return Err(Error::InvalidKey);
        }
        Ok(self.key_lists().join(id))
    }

    fn key_lists(&self) -> Path {
        self.prefix.clone().join("pins")
    }

    /// Store the key list `id` as `pins/<id>`. A key list says which blobs a snapshot needs. It
    /// never changes: storing the same bytes again succeeds, and different bytes are refused with
    /// [`Error::AlreadyExists`].
    pub async fn put_key_list(&self, id: &str, body: Bytes) -> Result<(), Error> {
        let path = self.key_list_path(id)?;
        let created = self
            .store
            .put_opts(&path, body.clone().into(), PutMode::Create.into())
            .await;
        match created.map_err(opaque_error) {
            Ok(_) => Ok(()),
            // The answer to an earlier attempt may have been lost.
            Err(Error::AlreadyExists) if self.key_list(id).await? == body => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Read the key list `id`.
    pub async fn key_list(&self, id: &str) -> Result<Bytes, Error> {
        self.read(&self.key_list_path(id)?).await
    }

    /// The ids of all key lists, in no particular order. Objects with other names are passed over.
    pub async fn key_list_ids(&self) -> Result<Vec<String>, Error> {
        let root = self.key_lists();
        self.store
            .list(Some(&root))
            .try_filter_map(|meta| {
                let mut parts = meta.location.prefix_match(&root).into_iter().flatten();
                let id = match (parts.next(), parts.next()) {
                    (Some(id), None) if decimal(id.as_ref()) => Some(id.as_ref().to_owned()),
                    _ => None,
                };
                std::future::ready(Ok(id))
            })
            .try_collect()
            .await
            .map_err(opaque_error)
    }

    /// Remove the key list `id`, succeeding when it is already absent.
    pub async fn delete_key_list(&self, id: &str) -> Result<(), Error> {
        self.remove(&self.key_list_path(id)?).await
    }

    async fn read(&self, path: &Path) -> Result<Bytes, Error> {
        self.store
            .get(path)
            .await
            .map_err(opaque_error)?
            .bytes()
            .await
            .map_err(opaque_error)
    }

    async fn remove(&self, path: &Path) -> Result<(), Error> {
        match self.store.delete(path).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(opaque_error(e)),
        }
    }

    fn entry(&self, meta: ObjectMeta) -> Option<Entry> {
        let mut parts = meta.location.prefix_match(&self.prefix)?;
        let first = parts.next()?;
        let key = if first.as_ref() == "pool" {
            format!(
                "{}{}",
                sparq_lws_blob_key::POOL_MARK,
                parts.next()?.as_ref()
            )
        } else {
            first.as_ref().to_string()
        };
        if parts.next().is_some() {
            return None;
        }
        validate_key(&key).ok()?;
        // Only the canonical physical layout can supply a logical key's metadata.
        if self.path(&key).ok()? != meta.location {
            return None;
        }
        Some(Entry {
            key,
            last_modified: meta.last_modified.into(),
        })
    }
}
