//! A publication is one atomic view of the history and readable byte ranges.
//! Reading the head never waits for journal or checkpoint I/O.

use super::log::Segment;
use super::{format, invalid, History, Inclusion, Position};
use std::collections::VecDeque;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// Published state and retention boundary, sampled together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShipHead {
    /// The state whose entries may be served.
    pub history: History,
    /// Predecessor of the first retained entry, or the head if the log is empty.
    /// The position must also be on this history to resume.
    pub oldest: Position,
}

/// A feed read could not be satisfied.
#[derive(Debug)]
pub enum ReadError {
    /// The requested sequence is ahead on the current timeline.
    NotYet,
    /// Divergent or unknown timeline. Bootstrap from a new image.
    NotOnHistory,
    /// The next entry is no longer retained. Bootstrap from a new image.
    Gone,
    /// The writer closed or changed role. Obtain a reader from the current writer.
    Closed,
    /// Storage or format error. No partial batch is returned.
    Io(io::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotYet => f.write_str("position has not been published yet"),
            Self::NotOnHistory => f.write_str("position is not on this writer's history"),
            Self::Gone => f.write_str("position is outside ship retention"),
            Self::Closed => f.write_str("shipping writer closed"),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ReadError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

struct Published {
    head: ShipHead,
    segments: VecDeque<Segment>,
}

struct Shared {
    dir: PathBuf,
    published: RwLock<Option<Published>>,
}

/// A cloneable, thread-safe feed independent of the writer's commit lock.
/// Obtained from [`Graph::ship_reader`](crate::Graph::ship_reader). It neither
/// pins retention nor keeps a closed writer's directory locked.
#[derive(Clone)]
pub struct ShipReader(Arc<Shared>);

/// Only the owning writer can publish. Closing it retires all cloned readers.
pub(super) struct Publication(Arc<Shared>);

impl Publication {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Shared {
            dir,
            published: RwLock::new(None),
        }))
    }

    pub(super) fn reader(&self) -> ShipReader {
        ShipReader(self.0.clone())
    }

    pub(super) fn publish(&self, history: &History, segments: &VecDeque<Segment>) {
        let head = ShipHead {
            history: history.clone(),
            oldest: segments.front().map_or(history.position(), |s| s.before),
        };
        let mut state = self.0.published.write().unwrap_or_else(|e| e.into_inner());
        // Between rotations just the last readable offset and the head change.
        if let Some(previous) = state.as_mut() {
            if let (Some(last), Some(new)) = (previous.segments.back_mut(), segments.back()) {
                if last.before == new.before && previous.head.oldest == head.oldest {
                    *last = new.clone();
                    previous.head = head;
                    return;
                }
            }
        }
        *state = Some(Published {
            head,
            segments: segments.clone(),
        });
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        *self.0.published.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl ShipReader {
    /// Read the published position, history and retention boundary from memory.
    pub fn head(&self) -> Result<ShipHead, ReadError> {
        let state = self.0.published.read().unwrap_or_else(|e| e.into_inner());
        Ok(state.as_ref().ok_or(ReadError::Closed)?.head.clone())
    }

    /// Return consecutive SPQSHIP1 **entries** after `after`, without segment
    /// headers, ready for [`Graph::apply_shipped`](crate::Graph::apply_shipped).
    /// Return an empty batch at the head. Always deliver at least one available
    /// entry, even when it alone exceeds the requested byte budget.
    pub fn read_after(&self, after: Position, max_bytes: usize) -> Result<Vec<u8>, ReadError> {
        let segments = {
            let state = self.0.published.read().unwrap_or_else(|e| e.into_inner());
            let published = state.as_ref().ok_or(ReadError::Closed)?;
            match published.head.history.classify(after) {
                Inclusion::NotOnHistory => return Err(ReadError::NotOnHistory),
                Inclusion::NotYet => return Err(ReadError::NotYet),
                Inclusion::Included => {}
            }
            if after.seq < published.head.oldest.seq {
                return Err(ReadError::Gone);
            }
            let first = published
                .segments
                .partition_point(|s| s.last.seq <= after.seq);
            published
                .segments
                .range(first..)
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut batch = Vec::new();
        let mut cursor = after.seq;
        for segment in segments {
            // Acquire a descriptor while this writer still owns the directory.
            // Release the publication lock before reading any data.
            let mut file = {
                let state = self.0.published.read().unwrap_or_else(|e| e.into_inner());
                let published = state.as_ref().ok_or(ReadError::Closed)?;
                if segment.before.seq < published.head.oldest.seq {
                    return Err(ReadError::Gone);
                }
                match File::open(segment.path(&self.0.dir)) {
                    Ok(file) => file,
                    // Retention may unlink an old segment just before publishing a new cut.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ReadError::Gone),
                    Err(e) => return Err(e.into()),
                }
            };
            let mut header = [0; format::HEADER];
            read_exact(&mut file, &mut header)?;
            if header != format::header(0, segment.before.seq + 1) {
                return Err(invalid("invalid ship segment header").into());
            }
            let (seq, offset) = segment.seek_point(cursor + 1);
            file.seek(SeekFrom::Start(offset))?;
            let mut input = file.take(segment.len - offset);
            let mut previous = seq - 1;
            while input.limit() > 0 {
                let mut prefix = [0; format::PREFIX];
                read_exact(&mut input, &mut prefix)?;
                let len = format::entry_len(&prefix)?;
                if (len - prefix.len()) as u64 > input.limit() {
                    return Err(invalid("short published ship entry").into());
                }
                let start = batch.len();
                if start != 0 && len > max_bytes - start {
                    return Ok(batch);
                }
                // Reuse the output allocation for entries skipped since the
                // seek point. Even these must form a valid envelope chain.
                batch.try_reserve(len).map_err(io::Error::other)?;
                batch.extend_from_slice(&prefix);
                batch.resize(start + len, 0);
                read_exact(&mut input, &mut batch[start + prefix.len()..])?;
                let entry = format::Entry::parse(&batch[start..])?;
                if previous.checked_add(1) != Some(entry.seq) {
                    return Err(invalid("discontinuous ship segment").into());
                }
                previous = entry.seq;
                if previous <= cursor {
                    batch.truncate(start);
                    continue;
                }
                cursor = previous;
                if batch.len() >= max_bytes {
                    return Ok(batch);
                }
            }
            if previous != segment.last.seq {
                return Err(invalid("published ship segment end mismatch").into());
            }
        }
        Ok(batch)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static BYTES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read_exact(input: &mut impl Read, bytes: &mut [u8]) -> io::Result<()> {
    input.read_exact(bytes)?;
    #[cfg(test)]
    BYTES_READ.set(BYTES_READ.get() + bytes.len());
    Ok(())
}
