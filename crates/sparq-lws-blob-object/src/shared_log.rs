//! The commit log of a writer in the object store, for automatic failover.
//!
//! One record is the [`Lease`]. Its epoch says who may write, and only ever rises. Each writer
//! has a stream of log objects under its own epoch, and creates each of them only if there is
//! none. A successor ends that stream with a seal in the next free slot. The seal is never
//! deleted, so the writer that was replaced finds it there whenever it goes on. No clock decides
//! who may write.
//!
//! `research/shared-durable-index.md` §7 has the reasons. `tests/failover_model/` checks the rules
//! in every order of events: change them there first.

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt};
use object_store::path::Path;

use crate::{opaque_error, records::Written, Error, ObjectBlobStore, Records, Version};

const LEASE: &str = "lease";
const IMAGE: &str = "image";
const LOG: &str = "log";
/// How often one conditional write is sent before its outcome counts as unknown.
const ATTEMPTS: usize = 5;
/// How often a takeover reads one slot that neither has an object nor takes its seal.
const SEAL_ATTEMPTS: usize = 5;
/// The most entries in one object, so that a look back for its beginning ends.
const MAX_ENTRIES: u64 = 1024;

const ENTRIES_MAGIC: &[u8] = b"SPQSHIP1";
const ENTRIES_HEADER: usize = 32;
const SEAL_MAGIC: &[u8] = b"SPQSEAL1";
const SEAL_LEN: usize = 32;

/// Where one object of the log is, and the order of the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    /// The epoch of the writer whose stream it is in.
    pub epoch: u64,
    /// The sequence number of the first entry in it. A seal has the number that comes next.
    pub seq: u64,
}

impl Place {
    fn name(self) -> String {
        format!("{LOG}/{:020}/{:020}", self.epoch, self.seq)
    }
}

/// Who may write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    /// Raised by each new writer.
    pub epoch: u64,
    /// The random id of the process that holds it.
    pub holder: String,
    /// How often the holder has renewed it.
    pub renewal: u64,
    /// Where others reach the holder.
    pub address: String,
    version: Version,
}

impl Lease {
    fn body(epoch: u64, holder: &str, renewal: u64, address: &str) -> Bytes {
        Bytes::from(format!("{epoch} {renewal} {holder} {address}\n"))
    }

    fn parse(record: crate::Record) -> Result<Self, Error> {
        let lease = std::str::from_utf8(&record.body).ok().and_then(|text| {
            let mut parts = text.strip_suffix('\n')?.split(' ');
            let lease = Self {
                epoch: parts.next()?.parse().ok()?,
                renewal: parts.next()?.parse().ok()?,
                holder: parts.next()?.to_owned(),
                address: parts.next()?.to_owned(),
                version: record.version,
            };
            parts.next().is_none().then_some(lease)
        });
        lease.ok_or(Error::Damaged)
    }
}

/// The newest image of the index in the object store, and where the log goes on after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// The random name under which it was stored.
    pub id: String,
    /// The first object of the log that is not in the image.
    pub from: Place,
    version: Version,
}

impl Image {
    fn body(id: &str, from: Place) -> Bytes {
        Bytes::from(format!("{} {} {id}\n", from.epoch, from.seq))
    }

    fn parse(record: crate::Record) -> Result<Self, Error> {
        let image = std::str::from_utf8(&record.body).ok().and_then(|text| {
            let mut parts = text.strip_suffix('\n')?.split(' ');
            let from = Place {
                epoch: parts.next()?.parse().ok()?,
                seq: parts.next()?.parse().ok()?,
            };
            let id = parts.next()?.to_owned();
            let version = record.version;
            parts.next().is_none().then_some(Self { id, from, version })
        });
        image.ok_or(Error::Damaged)
    }
}

enum Object {
    /// The number of the last entry, and all entries without the header.
    Entries(u64, Bytes),
    /// The log goes on in the stream of this epoch.
    Seal(u64),
}

fn number(bytes: &[u8], at: usize) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(8)?)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

fn seal(place: Place, next: u64) -> Bytes {
    let mut body = Vec::with_capacity(SEAL_LEN);
    body.extend_from_slice(SEAL_MAGIC);
    for number in [place.epoch, place.seq, next] {
        body.extend_from_slice(&number.to_le_bytes());
    }
    Bytes::from(body)
}

impl Object {
    /// The checksums of the entries are left to the index that applies them.
    fn parse(place: Place, body: Bytes) -> Option<Self> {
        if number(&body, 8)? != place.epoch || number(&body, 16)? != place.seq {
            return None;
        }
        if body.starts_with(SEAL_MAGIC) {
            let next = number(&body, 24)?;
            return (body.len() == SEAL_LEN && next > place.epoch).then_some(Self::Seal(next));
        }
        if !body.starts_with(ENTRIES_MAGIC) {
            return None;
        }
        let (mut at, mut next) = (ENTRIES_HEADER, place.seq);
        while at < body.len() {
            if number(&body, at)? != next {
                return None;
            }
            let len = body.get(at + 8..at + 12)?;
            // A number, a length, the frame and a checksum.
            let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
            at = at.checked_add(len)?.checked_add(20)?;
            next = next.checked_add(1)?;
        }
        (at == body.len() && next > place.seq)
            .then(|| Self::Entries(next - 1, body.slice(ENTRIES_HEADER..)))
    }
}

/// Entries from the one with this number on. They were checked when the object was read.
fn entries_from(entries: Bytes, seq: u64) -> Option<Bytes> {
    let mut at = 0;
    while number(&entries, at)? != seq {
        let len = entries.get(at + 8..at + 12)?;
        at += u32::from_le_bytes(len.try_into().ok()?) as usize + 20;
    }
    Some(entries.slice(at..))
}

/// The lease, the log and the newest image beside the blobs of a server.
#[derive(Clone, Debug)]
pub struct SharedLog {
    records: Records,
}

impl ObjectBlobStore {
    /// The shared log beside these blobs. Call [`Records::check_conditions`] before relying on it.
    pub fn shared_log(&self) -> SharedLog {
        SharedLog {
            records: self.records(),
        }
    }
}

fn one_word(text: &str) -> bool {
    !text.is_empty() && !text.contains(|c: char| c.is_whitespace() || c.is_control())
}

impl SharedLog {
    /// The lease, or `None` before the first writer.
    pub async fn lease(&self) -> Result<Option<Lease>, Error> {
        let record = self.records.read(LEASE).await?;
        record.map(Lease::parse).transpose()
    }

    /// Become the holder of the next epoch, if the lease is still as in `seen`. `None` means that
    /// somebody else was faster. `holder` must be new and random for each call.
    pub async fn claim(
        &self,
        seen: Option<&Lease>,
        holder: &str,
        address: &str,
    ) -> Result<Option<Lease>, Error> {
        if !one_word(holder) || !one_word(address) {
            return Err(Error::Configuration);
        }
        let epoch = seen.map_or(1, |lease| lease.epoch + 1);
        let body = Lease::body(epoch, holder, 0, address);
        let written = self
            .write(LEASE, body, seen.map(|lease| &lease.version))
            .await?;
        Ok(match written {
            Written::Done(version) => Some(Lease {
                epoch,
                holder: holder.to_owned(),
                renewal: 0,
                address: address.to_owned(),
                version,
            }),
            Written::Lost(_) => None,
        })
    }

    /// Tell the others that the holder is alive. `false` means that somebody else has the lease.
    /// After an error, call this again with the same lease.
    pub async fn renew(&self, lease: &mut Lease) -> Result<bool, Error> {
        let renewal = lease.renewal + 1;
        let body = Lease::body(lease.epoch, &lease.holder, renewal, &lease.address);
        match self.write(LEASE, body, Some(&lease.version)).await? {
            Written::Done(version) => {
                lease.version = version;
                lease.renewal = renewal;
                Ok(true)
            }
            Written::Lost(_) => Ok(false),
        }
    }

    /// The newest image, or `None` before [`Self::begin`].
    pub async fn image(&self) -> Result<Option<Image>, Error> {
        let record = self.records.read(IMAGE).await?;
        record.map(Image::parse).transpose()
    }

    /// Set up the log after the stored image `id`, which contains everything before `from`.
    /// `false` means that there is a log already. `id` must be new and random.
    pub async fn begin(&self, id: &str, from: Place) -> Result<bool, Error> {
        if !one_word(id) {
            return Err(Error::Configuration);
        }
        let written = self.write(IMAGE, Image::body(id, from), None).await?;
        Ok(matches!(written, Written::Done(_)))
    }

    /// Bring an index to the end of the log and end the log there, for the holder of `lease`.
    /// `at` is the epoch of the last entry in the index and the number after it, or `None` for an
    /// index that has to be loaded first.
    pub fn take_over(&self, lease: &Lease, at: Option<Place>) -> Takeover {
        Takeover {
            log: self.clone(),
            epoch: lease.epoch,
            at,
            whole: false,
        }
    }

    /// Write until the outcome is known. Sending the same write again does no harm: at most one
    /// of them takes effect.
    async fn write(
        &self,
        name: &str,
        body: Bytes,
        expected: Option<&Version>,
    ) -> Result<Written, Error> {
        let mut attempts = 1;
        loop {
            let written = match expected {
                Some(version) => self.records.replace(name, body.clone(), version).await,
                None => self.records.create(name, body.clone()).await,
            };
            match written {
                Err(Error::Backend) if attempts < ATTEMPTS => attempts += 1,
                written => return written,
            }
        }
    }

    async fn read(&self, place: Place) -> Result<Option<Object>, Error> {
        let Some(record) = self.records.read(&place.name()).await? else {
            return Ok(None);
        };
        let object = Object::parse(place, record.body);
        object.map(Some).ok_or(Error::Damaged)
    }
}

/// What a process does next on its way to becoming the writer.
#[derive(Debug)]
pub enum Step {
    /// Replace the index by this image.
    Load(Image),
    /// Apply these entries to the index, durably.
    Apply(Bytes),
    /// The index has all of the log, and nobody else can add to it. Begin a timeline whose first
    /// entry goes into this stream.
    Begin(Stream),
    /// Another process has a higher epoch. The index is right, but it is not the writer's.
    Lost,
}

/// The way of an index to the end of the log. A process may stop at any step and begin again
/// later from the index that it has then.
#[derive(Debug)]
pub struct Takeover {
    log: SharedLog,
    epoch: u64,
    at: Option<Place>,
    /// Whether an object begins at `at`, or will begin there. An index may end inside a group,
    /// when its process stopped while it wrote one to its journal.
    whole: bool,
}

impl Takeover {
    /// The next step. The one before must be complete. After an error, call this again.
    pub async fn next(&mut self) -> Result<Step, Error> {
        let Some(mut at) = self.at else {
            let image = self.log.image().await?.ok_or(Error::NotFound)?;
            return Ok(self.load(image));
        };
        let mut attempts = 0;
        loop {
            match self.log.read(at).await? {
                Some(Object::Entries(last, entries)) => return Ok(self.apply(at, last, entries)),
                Some(Object::Seal(next)) if next > self.epoch => return Ok(Step::Lost),
                Some(Object::Seal(next)) => {
                    // Retention may have emptied this slot before the seal came. Then the
                    // image is past it, and what the seal says is not true.
                    let image = self.log.image().await?.ok_or(Error::NotFound)?;
                    if image.from > at {
                        return Ok(self.load(image));
                    }
                    at.epoch = next;
                    if next == self.epoch {
                        self.at = None;
                        return Ok(Step::Begin(Stream {
                            log: self.log.clone(),
                            next: at,
                            image,
                            sent: None,
                        }));
                    }
                    self.at = Some(at);
                    self.whole = true;
                }
                None if !self.whole => {
                    if let Some(step) = self.finish_group(at).await? {
                        return Ok(step);
                    }
                    self.whole = true;
                }
                None if attempts < SEAL_ATTEMPTS => {
                    attempts += 1;
                    let end = seal(at, self.epoch);
                    // Whoever wins this slot, the next read says what is there.
                    match self.log.records.create(&at.name(), end).await {
                        Ok(_) | Err(Error::Backend) => {}
                        Err(error) => return Err(error),
                    }
                }
                None => return Err(Error::Backend),
            }
        }
    }

    /// No object begins where the index ends. Find the one with its last entry, and return what
    /// the index lacks of it, if anything.
    async fn finish_group(&mut self, at: Place) -> Result<Option<Step>, Error> {
        let mut seen: Option<Image> = None;
        loop {
            let image = self.log.image().await?.ok_or(Error::NotFound)?;
            if image.from > at {
                return Ok(Some(self.load(image)));
            }
            if image.from == at {
                return Ok(None);
            }
            if seen.as_ref() == Some(&image) {
                // Nothing was deleted, and yet the log does not have what the index has.
                return Err(Error::Damaged);
            }
            // Nothing from the image on is deleted, unless there is a newer one by now.
            let first = match image.from.epoch == at.epoch {
                true => image.from.seq,
                false => 1,
            };
            for seq in (first.max(at.seq.saturating_sub(MAX_ENTRIES))..at.seq).rev() {
                match self.log.read(Place { seq, ..at }).await? {
                    None => {}
                    Some(Object::Entries(last, entries)) if last >= at.seq => {
                        let rest = entries_from(entries, at.seq).ok_or(Error::Damaged)?;
                        return Ok(Some(self.apply(at, last, rest)));
                    }
                    Some(Object::Entries(last, _)) if last + 1 == at.seq => return Ok(None),
                    Some(_) => break,
                }
            }
            seen = Some(image);
        }
    }

    fn apply(&mut self, mut at: Place, last: u64, entries: Bytes) -> Step {
        at.seq = last + 1;
        self.at = Some(at);
        self.whole = true;
        Step::Apply(entries)
    }

    fn load(&mut self, image: Image) -> Step {
        if image.from.epoch > self.epoch {
            return Step::Lost;
        }
        self.at = Some(image.from);
        self.whole = true;
        Step::Load(image)
    }
}

/// The part of the log that belongs to one writer.
#[derive(Debug)]
pub struct Stream {
    log: SharedLog,
    next: Place,
    image: Image,
    /// Sent to `next` without a clear answer.
    sent: Option<Bytes>,
}

impl Stream {
    /// Where the next object goes.
    pub fn next(&self) -> Place {
        self.next
    }

    /// Store the next entries, at most 1,024, with their segment header. Only when this returns
    /// `true` are they committed. `false` means that a successor has ended the stream. Nothing
    /// else can ever be added to it.
    ///
    /// After an error, nobody knows. Call this again with the same bytes, or stop for good: a
    /// takeover then finds out.
    pub async fn append(&mut self, segment: Bytes) -> Result<bool, Error> {
        let Some(Object::Entries(last, _)) = Object::parse(self.next, segment.clone()) else {
            return Err(Error::Damaged);
        };
        if last - self.next.seq >= MAX_ENTRIES {
            return Err(Error::Configuration);
        }
        if self.sent.as_ref().is_some_and(|sent| *sent != segment) {
            return Err(Error::AlreadyExists);
        }
        self.sent = Some(segment.clone());
        let written = self.log.write(&self.next.name(), segment, None).await?;
        match written {
            Written::Done(_) => {
                self.sent = None;
                self.next.seq = last + 1;
                Ok(true)
            }
            Written::Lost(record) => match Object::parse(self.next, record.body) {
                Some(Object::Seal(_)) => Ok(false),
                _ => Err(Error::Damaged),
            },
        }
    }

    /// Whether nobody else can have committed anything until now. An answer that depends on it
    /// must not be older than this call.
    pub async fn is_current(&self) -> Result<bool, Error> {
        let lease = self.log.lease().await?.ok_or(Error::NotFound)?;
        Ok(lease.epoch == self.next.epoch)
    }

    /// Make the stored image `id`, which contains everything before `from`, the newest one.
    /// `false` means that a successor has already stored another. `id` must be new and random.
    /// After an error, call this again with the same image.
    pub async fn publish(&mut self, id: &str, from: Place) -> Result<bool, Error> {
        let forward = self.image.from <= from && from <= self.next;
        if !one_word(id) || !forward {
            return Err(Error::Configuration);
        }
        let body = Image::body(id, from);
        let expected = Some(&self.image.version);
        match self.log.write(IMAGE, body, expected).await? {
            Written::Done(version) => {
                self.image = Image {
                    id: id.to_owned(),
                    from,
                    version,
                };
                Ok(true)
            }
            Written::Lost(_) => Ok(false),
        }
    }

    /// The newest image that this writer knows.
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// Delete the log before `place`, except for the seals. No image after the newest one may
    /// begin before it. Returns the number of deleted objects.
    pub async fn forget_before(&self, place: Place) -> Result<usize, Error> {
        if place > self.image.from {
            return Err(Error::Configuration);
        }
        let store = self.log.records.store();
        let root = self.log.records.path(LOG)?;
        let old = store
            .list(Some(&root))
            .try_filter_map(move |meta| {
                let seal = meta.size == SEAL_LEN as u64;
                let old = place_of(&meta.location, &root).is_some_and(|at| at < place);
                std::future::ready(Ok((old && !seal).then_some(meta.location)))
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

fn place_of(path: &Path, root: &Path) -> Option<Place> {
    let mut parts = path.prefix_match(root)?;
    let place = Place {
        epoch: parts.next()?.as_ref().parse().ok()?,
        seq: parts.next()?.as_ref().parse().ok()?,
    };
    parts.next().is_none().then_some(place)
}
