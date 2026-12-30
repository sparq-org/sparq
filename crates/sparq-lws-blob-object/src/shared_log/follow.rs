//! The way of an index through the log: behind a writer, or to its end to become the next one.

use std::sync::{atomic::AtomicU64, Arc};

use bytes::Bytes;

use super::{number, seal, Image, Images, Lease, Object, Place, SharedLog, Stream, MAX_ENTRIES};
use crate::Error;

/// How often a takeover reads one slot that neither has an object nor takes its seal.
const SEAL_ATTEMPTS: usize = 5;

/// What an index that follows the log does next.
#[derive(Debug)]
pub enum Next {
    /// Replace the index by this image.
    Load(Image),
    /// Apply these entries to the index, durably.
    Apply(Bytes),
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
    Begin(Stream, Box<Images>),
    /// Another process has a higher epoch. The index is right, but it is not the writer's.
    Lost,
}

/// Reads the log in order. A process may stop at any step and begin again later from the index
/// that it has then.
#[derive(Debug)]
pub struct Follower {
    log: SharedLog,
    at: Option<Place>,
    /// Whether an object begins at `at`, or will begin there. An index may end inside a group,
    /// when its process stopped while it wrote one to its journal.
    whole: bool,
}

enum Found {
    Next(Next),
    /// The log goes on in the stream of this epoch, unless an image is past this place.
    Seal(u64),
    /// Nothing is here yet, or not any more.
    Nothing(Place),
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

impl SharedLog {
    /// Follow the log with an index. `at` is the epoch of its last entry and the number after
    /// it, or `None` for an index that has to be loaded first.
    pub fn follow(&self, at: Option<Place>) -> Follower {
        Follower {
            log: self.clone(),
            at,
            whole: false,
        }
    }
}

impl Follower {
    /// The next step, or `None` when the index has every entry that was committed before this
    /// call. The step before must be complete. After an error, call this again.
    pub async fn next(&mut self) -> Result<Option<Next>, Error> {
        loop {
            match self.find().await? {
                Found::Next(next) => return Ok(Some(next)),
                Found::Seal(next) => {
                    if let Err(image) = self.pass_seal(next).await? {
                        return Ok(Some(self.load(image)));
                    }
                }
                Found::Nothing(at) => {
                    // Read after the slot: an object may have been there and be deleted by now.
                    let image = self.log.newest().await?;
                    return Ok((image.from > at).then(|| self.load(image)));
                }
            }
        }
    }

    /// Bring the index to the end of the log and end the log there, for the holder of `lease`.
    pub fn take_over(self, lease: &Lease) -> Takeover {
        Takeover {
            follower: self,
            epoch: lease.epoch,
        }
    }

    async fn find(&mut self) -> Result<Found, Error> {
        let Some(at) = self.at else {
            let image = self.log.newest().await?;
            return Ok(Found::Next(self.load(image)));
        };
        Ok(match self.log.read(at).await? {
            Some(Object::Entries(last, entries)) => Found::Next(self.apply(at, last, entries)),
            Some(Object::Seal(next)) => Found::Seal(next),
            None if self.whole => Found::Nothing(at),
            None => match self.finish_group(at).await? {
                Some(next) => Found::Next(next),
                None => {
                    self.whole = true;
                    // The slot may have been filled in between.
                    Found::Nothing(at)
                }
            },
        })
    }

    /// Go on in the stream of the epoch `next`. Retention may have emptied this slot before the
    /// seal came. Then the newest image is past it, and what the seal says is not true: that
    /// image is the inner error.
    async fn pass_seal(&mut self, next: u64) -> Result<Result<(Place, Image), Image>, Error> {
        let image = self.log.newest().await?;
        let at = self.at.ok_or(Error::NotFound)?;
        if image.from > at {
            return Ok(Err(image));
        }
        let at = Place { epoch: next, ..at };
        self.at = Some(at);
        self.whole = true;
        Ok(Ok((at, image)))
    }

    /// No object begins where the index ends. Find the one with its last entry, and return what
    /// the index lacks of it, if anything.
    async fn finish_group(&mut self, at: Place) -> Result<Option<Next>, Error> {
        let mut seen: Option<Image> = None;
        loop {
            let image = self.log.newest().await?;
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

    fn apply(&mut self, at: Place, last: u64, entries: Bytes) -> Next {
        self.at = Some(Place {
            seq: last + 1,
            ..at
        });
        self.whole = true;
        Next::Apply(entries)
    }

    fn load(&mut self, image: Image) -> Next {
        self.at = Some(image.from);
        self.whole = true;
        Next::Load(image)
    }
}

/// The way of an index to the end of the log, for the holder of a lease.
#[derive(Debug)]
pub struct Takeover {
    follower: Follower,
    epoch: u64,
}

impl Takeover {
    /// The next step. The one before must be complete. After an error, call this again.
    pub async fn next(&mut self) -> Result<Step, Error> {
        let mut attempts = 0;
        loop {
            match self.follower.find().await? {
                Found::Next(Next::Apply(entries)) => return Ok(Step::Apply(entries)),
                Found::Next(Next::Load(image)) => return Ok(self.load(image)),
                Found::Seal(next) if next > self.epoch => return Ok(Step::Lost),
                Found::Seal(next) => match self.follower.pass_seal(next).await? {
                    Err(image) => {
                        self.follower.load(image.clone());
                        return Ok(self.load(image));
                    }
                    Ok((at, image)) if next == self.epoch => return Ok(self.begin(at, image)),
                    Ok(_) => {}
                },
                Found::Nothing(at) if attempts < SEAL_ATTEMPTS => {
                    attempts += 1;
                    let end = seal(at, self.epoch);
                    // Whoever wins this slot, the next read says what is there.
                    match self.follower.log.records.create(&at.name(), end).await {
                        Ok(_) | Err(Error::Backend) => {}
                        Err(error) => return Err(error),
                    }
                }
                Found::Nothing(_) => return Err(Error::Backend),
            }
        }
    }

    fn load(&self, image: Image) -> Step {
        if image.from.epoch > self.epoch {
            return Step::Lost;
        }
        Step::Load(image)
    }

    fn begin(&mut self, next: Place, image: Image) -> Step {
        let log = self.follower.log.clone();
        let end = Arc::new(AtomicU64::new(next.seq));
        let stream = Stream {
            log: log.clone(),
            next,
            end: end.clone(),
            sent: None,
        };
        let images = Box::new(Images {
            log,
            epoch: next.epoch,
            end,
            newest: image,
            before: None,
        });
        // Only the stream can add to the log now.
        self.follower.at = None;
        Step::Begin(stream, images)
    }
}
