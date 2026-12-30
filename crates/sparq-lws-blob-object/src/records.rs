//! Small objects that change only under a condition: the base for a writer's lease and log.
//!
//! The condition is checked by the object store, so it also holds against a process that was
//! paused and goes on much later. No clock is involved.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::{future::join, TryStreamExt};
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt, PutMode, PutPayload, PutResult, UpdateVersion};

use crate::{opaque_error, Error, ObjectBlobStore};

/// How often a create is sent when the store reports a conflict but holds no object. S3 answers
/// so while another request for the same name is under way.
const CREATE_ATTEMPTS: usize = 5;

/// Which content of an object a replacement is meant for, as the store names it.
#[derive(Clone, PartialEq, Eq)]
pub struct Version {
    e_tag: Option<String>,
    version: Option<String>,
}

// Written by the store, so it is not shown.
impl std::fmt::Debug for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Version").finish_non_exhaustive()
    }
}

impl From<PutResult> for Version {
    fn from(put: PutResult) -> Self {
        Self {
            e_tag: put.e_tag,
            version: put.version,
        }
    }
}

/// What a record holds, and the version to name when replacing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Its bytes.
    pub body: Bytes,
    /// Pass this to [`Records::replace`].
    pub version: Version,
}

/// How a conditional write ended. An error instead means that nobody knows: the write may have
/// been lost, or may still arrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    /// The record holds the bytes of this call.
    Done(Version),
    /// Another write came first. This is what the record holds now.
    Lost(Record),
}

/// Records below `<prefix>/writer/`, which blob listings pass over.
///
/// **No two writes of one name may have the same bytes**, over all processes and for ever. After
/// an unclear answer, a record that holds the bytes of the call counts as written by it. An ETag
/// can also be a digest of the content, so a repeated content would revive an old version. Put
/// an epoch, a random owner or a counter into each record.
#[derive(Clone)]
pub struct Records {
    store: Arc<dyn ObjectStore>,
    root: Path,
}

impl std::fmt::Debug for Records {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Records").finish_non_exhaustive()
    }
}

impl ObjectBlobStore {
    /// The records beside these blobs. Call [`Records::check_conditions`] before relying on them.
    pub fn records(&self) -> Records {
        Records {
            store: self.store.clone(),
            root: self.prefix.clone().join("writer"),
        }
    }
}

impl Records {
    /// `name` has parts of `a-z`, `0-9` and `-`, joined by `/`.
    pub(crate) fn path(&self, name: &str) -> Result<Path, Error> {
        if !name.split('/').all(plain) {
            return Err(Error::InvalidKey);
        }
        Ok(name
            .split('/')
            .fold(self.root.clone(), |path, part| path.join(part)))
    }

    pub(crate) fn store(&self) -> &dyn ObjectStore {
        &*self.store
    }

    /// Read a record, or `None` when there is none.
    pub async fn read(&self, name: &str) -> Result<Option<Record>, Error> {
        self.read_path(&self.path(name)?).await
    }

    async fn read_path(&self, path: &Path) -> Result<Option<Record>, Error> {
        let found = match self.store.get(path).await {
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            found => found.map_err(opaque_error)?,
        };
        let version = Version {
            e_tag: found.meta.e_tag.clone(),
            version: found.meta.version.clone(),
        };
        let body = found.bytes().await.map_err(opaque_error)?;
        Ok(Some(Record { body, version }))
    }

    /// The last parts of all names directly below `name`, in no particular order.
    pub async fn list(&self, name: &str) -> Result<Vec<String>, Error> {
        let under = self.path(name)?;
        self.store
            .list(Some(&under))
            .try_filter_map(|meta| {
                let mut parts = meta.location.prefix_match(&under).into_iter().flatten();
                let last = match (parts.next(), parts.next()) {
                    (Some(last), None) if plain(last.as_ref()) => Some(last.as_ref().to_owned()),
                    _ => None,
                };
                std::future::ready(Ok(last))
            })
            .try_collect()
            .await
            .map_err(opaque_error)
    }

    /// Create a record, unless there is one.
    ///
    /// After an error, call this again with the same bytes, or never use the name again: the
    /// first write may still arrive.
    pub async fn create(&self, name: &str, body: Bytes) -> Result<Written, Error> {
        let path = self.path(name)?;
        for _ in 0..CREATE_ATTEMPTS {
            let refused = match self.put(&path, &body, PutMode::Create).await {
                Ok(version) => return Ok(Written::Done(version)),
                Err(Error::Unconditional) => return Err(Error::Unconditional),
                Err(error) => error,
            };
            // Whatever the answer was, the record itself says who wrote it.
            match self.read_path(&path).await? {
                Some(record) => return Ok(settled(record, &body)),
                None if refused == Error::AlreadyExists => {}
                None => return Err(refused),
            }
        }
        Err(Error::Backend)
    }

    /// Replace a record that still has the version `expected`. [`Error::NotFound`] means that
    /// there is no record any more.
    ///
    /// After an error, read the record before anything else is decided. The write may still
    /// arrive, but only while the record has the version `expected`.
    pub async fn replace(
        &self,
        name: &str,
        body: Bytes,
        expected: &Version,
    ) -> Result<Written, Error> {
        let path = self.path(name)?;
        let mode = PutMode::Update(UpdateVersion {
            e_tag: expected.e_tag.clone(),
            version: expected.version.clone(),
        });
        match self.put(&path, &body, mode).await {
            Ok(version) => return Ok(Written::Done(version)),
            Err(Error::Unconditional) => return Err(Error::Unconditional),
            Err(_) => {}
        }
        match self.read_path(&path).await? {
            None => Err(Error::NotFound),
            // Neither this write nor another one is there.
            Some(record) if record.version == *expected => Err(Error::Backend),
            Some(record) => Ok(settled(record, &body)),
        }
    }

    /// Remove a record, succeeding when there is none. A removed name can be created again, also
    /// by a write that was sent long ago.
    pub async fn delete(&self, name: &str) -> Result<(), Error> {
        match self.store.delete(&self.path(name)?).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(opaque_error(e)),
        }
    }

    async fn put(&self, path: &Path, body: &Bytes, mode: PutMode) -> Result<Version, Error> {
        self.store
            .put_opts(path, PutPayload::from(body.clone()), mode.into())
            .await
            .map(Version::from)
            .map_err(opaque_error)
    }

    /// Refuse a store that does not check conditions, or whose reads do not show the last write,
    /// with [`Error::Unconditional`]. Races two creates and two replacements of `probe/<id>`,
    /// tries a create and a replacement that come too late, and removes the record. `id` must
    /// be new and random.
    pub async fn check_conditions(&self, id: &str) -> Result<(), Error> {
        let name = format!("probe/{id}");
        self.path(&name)?;
        let checked = self.race(&name, id).await;
        let removed = self.delete(&name).await;
        checked.and(removed)
    }

    async fn race(&self, name: &str, id: &str) -> Result<(), Error> {
        let body = |what: &str| Bytes::from(format!("{id} {what}"));
        let first = join(
            self.create(name, body("create 1")),
            self.create(name, body("create 2")),
        );
        let first = self.one_winner(name, first.await).await?;
        // A version that the store does not name cannot be a condition.
        if first.version.e_tag.is_none() && first.version.version.is_none() {
            return Err(Error::Unconditional);
        }
        lost(self.create(name, body("create 3")).await?, &first)?;
        let second = join(
            self.replace(name, body("replace 1"), &first.version),
            self.replace(name, body("replace 2"), &first.version),
        );
        let second = self.one_winner(name, second.await).await?;
        let late = self.replace(name, body("replace 3"), &first.version);
        lost(late.await?, &second)
    }

    /// What the record holds after a race that exactly one write has won.
    async fn one_winner(
        &self,
        name: &str,
        race: (Result<Written, Error>, Result<Written, Error>),
    ) -> Result<Record, Error> {
        let race = (race.0?, race.1?);
        let now = self.read(name).await?.ok_or(Error::Unconditional)?;
        match race {
            (Written::Done(version), Written::Lost(seen))
            | (Written::Lost(seen), Written::Done(version))
                if seen == now && version == now.version =>
            {
                Ok(now)
            }
            _ => Err(Error::Unconditional),
        }
    }
}

fn plain(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// What a write with an unclear answer turned out to be.
fn settled(record: Record, body: &Bytes) -> Written {
    if record.body == *body {
        Written::Done(record.version)
    } else {
        Written::Lost(record)
    }
}

fn lost(written: Written, holder: &Record) -> Result<(), Error> {
    match written {
        Written::Lost(record) if record == *holder => Ok(()),
        _ => Err(Error::Unconditional),
    }
}
