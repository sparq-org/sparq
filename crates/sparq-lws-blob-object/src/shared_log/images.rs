//! Whole copies of the index in the object store, so that the log before them can be deleted.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use bytes::Bytes;
use futures_util::{stream::BoxStream, StreamExt, TryStreamExt};
use object_store::{path::Path, GetOptions, GetRange, ObjectStoreExt, WriteMultipart};

use super::{one_word, place_of, Image, Place, SharedLog, IMAGE, LOG, SEAL_LEN};
use crate::{opaque_error, Error, Written};

const IMAGES: &str = "images";
/// How many parts of an upload are under way at once.
const UPLOADS: usize = 4;
const MIB: u64 = 1 << 20;
/// A store takes at most 10,000 parts, and all but the last must have 5 MiB or more.
const PARTS: u64 = 9_000;
const SMALLEST_PART: u64 = 8 * MIB;

/// An image on its way into the object store. Nobody sees it before [`Self::finish`].
///
/// Dropping it removes what was sent, as far as the process still runs. The rules of the bucket
/// should delete parts of uploads that never ended after some days.
#[derive(Debug)]
pub struct Upload(Option<WriteMultipart>);

const ENDED: &str = "an upload ends once";

impl Upload {
    /// Add bytes, and wait while many are under way.
    pub async fn write(&mut self, bytes: Bytes) -> Result<(), Error> {
        let upload = self.0.as_mut().expect(ENDED);
        let room = upload.wait_for_capacity(UPLOADS).await;
        room.map_err(opaque_error)?;
        upload.put(bytes);
        Ok(())
    }

    /// Store the image under its name.
    pub async fn finish(mut self) -> Result<(), Error> {
        let upload = self.0.take().expect(ENDED);
        upload.finish().await.map(drop).map_err(opaque_error)
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let Some(upload) = self.0.take() else { return };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(upload.abort());
        }
    }
}

/// The epoch in the name of an image.
fn epoch_of(id: &str) -> Option<u64> {
    id.split_once('-')?.0.parse().ok()
}

/// The size of each part but the last of an upload.
fn part_of(length: u64) -> u64 {
    SMALLEST_PART.max(length.div_ceil(PARTS).next_multiple_of(MIB))
}

impl SharedLog {
    fn image_path(&self, id: &str) -> Result<Path, Error> {
        if epoch_of(id).is_none() || id.contains('/') {
            return Err(Error::InvalidKey);
        }
        self.records.path(&format!("{IMAGES}/{id}"))
    }

    /// Store an image of about `length` bytes under the new name `id`. It has the epoch of its
    /// writer, `-`, and then a random part of `a-z`, `0-9` and `-`.
    pub async fn upload_image(&self, id: &str, length: u64) -> Result<Upload, Error> {
        let path = self.image_path(id)?;
        let part = usize::try_from(part_of(length)).map_err(|_| Error::Configuration)?;
        let upload = self.records.store().put_multipart(&path).await;
        let upload = upload.map_err(opaque_error)?;
        Ok(Upload(Some(WriteMultipart::new_with_chunk_size(
            upload, part,
        ))))
    }

    /// The bytes of an image from `offset` on. [`Error::NotFound`] means that it was deleted
    /// since [`Self::image`] named it, because there are newer ones.
    pub async fn read_image(
        &self,
        id: &str,
        offset: u64,
    ) -> Result<BoxStream<'static, Result<Bytes, Error>>, Error> {
        let options = GetOptions {
            range: (offset > 0).then_some(GetRange::Offset(offset)),
            ..Default::default()
        };
        let path = self.image_path(id)?;
        let found = self.records.store().get_opts(&path, options).await;
        let bytes = found.map_err(opaque_error)?.into_stream();
        Ok(bytes.map_err(opaque_error).boxed())
    }

    /// The length of an image.
    pub async fn image_length(&self, id: &str) -> Result<u64, Error> {
        let path = self.image_path(id)?;
        let found = self.records.store().head(&path).await;
        found.map(|meta| meta.size).map_err(opaque_error)
    }
}

/// Which image is the newest one, for one writer.
#[derive(Debug)]
pub struct Images {
    pub(super) log: SharedLog,
    pub(super) epoch: u64,
    /// Where the stream of this writer goes on.
    pub(super) end: Arc<AtomicU64>,
    pub(super) newest: Image,
    /// The one that this writer has replaced last. A follower may still load it.
    pub(super) before: Option<Image>,
}

impl Images {
    /// The newest image that this writer knows.
    pub fn newest(&self) -> &Image {
        &self.newest
    }

    /// How many entries the log has after the newest image.
    pub fn entries_after(&self) -> u64 {
        // The numbers have no gap from one stream to the next.
        let end = self.end.load(Ordering::Acquire);
        end.saturating_sub(self.newest.from.seq)
    }

    /// Make the stored image `id`, which contains everything before `from`, the newest one.
    /// `false` means that a successor has already stored another. After an error, call this
    /// again with the same image.
    pub async fn publish(&mut self, id: &str, from: Place) -> Result<bool, Error> {
        let end = Place {
            epoch: self.epoch,
            seq: self.end.load(Ordering::Acquire),
        };
        let forward = self.newest.from <= from && from <= end;
        let new = epoch_of(id) == Some(self.epoch) && id != self.newest.id;
        if !one_word(id) || !new || !forward {
            return Err(Error::Configuration);
        }
        let expected = Some(&self.newest.version);
        let body = Image::body(id, from);
        match self.log.write(IMAGE, body, expected).await? {
            Written::Done(version) => {
                let id = id.to_owned();
                let newest = Image { id, from, version };
                self.before = Some(std::mem::replace(&mut self.newest, newest));
                Ok(true)
            }
            Written::Lost(_) => Ok(false),
        }
    }

    /// Delete what nobody needs after [`Self::publish`]: the log before the image that was the
    /// newest one until then, except for the seals, and all older images. Returns the number of
    /// deleted objects. After an error, call this again or leave it to the next image.
    pub async fn delete_old(&self) -> Result<usize, Error> {
        let Some(before) = &self.before else {
            return Ok(0);
        };
        let (from, epoch) = (before.from, self.epoch);
        let log = self.log.records.path(LOG)?;
        let entries = self.delete(LOG, move |path, size| {
            size != SEAL_LEN as u64 && place_of(path, &log).is_some_and(|at| at < from)
        });
        let entries = entries.await?;
        let kept = [self.newest.id.clone(), before.id.clone()];
        let images = self.delete(IMAGES, move |path, _| {
            let id = path.filename().unwrap_or_default();
            // A successor may be about to publish one of its own.
            epoch_of(id).is_some_and(|by| by <= epoch) && !kept.iter().any(|kept| kept == id)
        });
        Ok(entries + images.await?)
    }

    async fn delete(
        &self,
        under: &str,
        old: impl Fn(&Path, u64) -> bool + Send + 'static,
    ) -> Result<usize, Error> {
        let store = self.log.records.store();
        let root = self.log.records.path(under)?;
        let old = store
            .list(Some(&root))
            .try_filter_map(move |meta| {
                let old = old(&meta.location, meta.size);
                std::future::ready(Ok(old.then_some(meta.location)))
            })
            .boxed();
        let deleted = store.delete_stream(old).filter_map(|deleted| {
            std::future::ready(match deleted {
                Ok(_) => Some(Ok(1)),
                Err(object_store::Error::NotFound { .. }) => None,
                Err(error) => Some(Err(error)),
            })
        });
        deleted
            .try_fold(0, |sum, one| std::future::ready(Ok(sum + one)))
            .await
            .map_err(opaque_error)
    }
}

#[test]
fn an_upload_has_few_enough_parts() {
    for length in [
        0,
        1,
        SMALLEST_PART * PARTS,
        (SMALLEST_PART * PARTS) + 1,
        5 << 40,
    ] {
        let part = part_of(length);
        assert!(
            part >= 5 * MIB && length.div_ceil(part) <= 10_000,
            "{length}"
        );
    }
    assert_eq!(part_of(1 << 30), SMALLEST_PART);
}
