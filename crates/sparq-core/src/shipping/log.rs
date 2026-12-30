//! Retained journal segments. Only the writer sees the growing end of the
//! active segment. The reader gets a separate, atomically published cut.

use super::format::{self, Entry, Frame};
use super::reader::Publication;
use super::{invalid, History, Position, ShipReader};
use crate::{fault_point, fsync_dir, hard_links, sync_log_data, TxnJournal};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// File size targets in bytes, including headers and checksums. Both must
/// be positive. The current segment is retained even for one oversized frame.
#[derive(Clone, Copy, Debug)]
pub struct ShipConfig {
    /// Rotate before an entry would exceed this size or the total cap. Defaults to 16 MiB.
    pub segment_bytes: u64,
    /// Remove oldest closed segments while the retained log exceeds this size. Defaults to 1 GiB.
    pub max_bytes: u64,
}

impl Default for ShipConfig {
    fn default() -> Self {
        Self {
            segment_bytes: 16 << 20,
            max_bytes: 1 << 30,
        }
    }
}

impl ShipConfig {
    pub(super) fn validate(self) -> io::Result<()> {
        if self.segment_bytes == 0 || self.max_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ship sizes must be positive",
            ));
        }
        Ok(())
    }
}

pub(super) const INDEX_STEP: u64 = 64 * 1024;

/// Metadata for a nonempty segment. A reader may read exactly the bytes
/// through `len`, even if another complete entry already follows.
#[derive(Clone, Debug)]
pub(super) struct Segment {
    pub before: Position,
    pub last: Position,
    pub len: u64,
    // Append-only. Older publications share the points but may seek only
    // within their own last sequence and read only through their own len.
    points: Arc<RwLock<Vec<(u64, u64)>>>,
    next_point: u64,
}

impl Segment {
    fn new(before: Position) -> Self {
        Self {
            before,
            last: before,
            len: format::HEADER as u64,
            points: Arc::default(),
            next_point: format::HEADER as u64,
        }
    }

    fn record(&mut self, seq: u64, size: u64) {
        if self.len >= self.next_point {
            self.points
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .push((seq, self.len));
            // Include the header read in the bound on bytes skipped per seek.
            self.next_point = self.len.saturating_add(INDEX_STEP - format::HEADER as u64);
        }
        self.len += size;
    }

    pub(super) fn seek_point(&self, seq: u64) -> (u64, u64) {
        debug_assert!(self.before.seq < seq && seq <= self.last.seq);
        let points = self.points.read().unwrap_or_else(|e| e.into_inner());
        let end = points.partition_point(|&(key, _)| key <= seq);
        points[end - 1]
    }

    /// Keep the contiguous envelope prefix. Only the two endpoints need
    /// RDF decoding to recover the positions on either side of the segment.
    fn scan(bytes: &[u8], first: u64, prior: Option<Position>) -> io::Result<Option<Self>> {
        let Some(rest) = bytes.strip_prefix(&format::header(0, first)) else {
            return Ok(None);
        };
        let Ok(mut last) = Entry::parse(rest) else {
            return Ok(None);
        };
        if last.seq != first {
            return Ok(None);
        }
        let Some(Frame { before, after, .. }) = decode_kept(last)? else {
            return Ok(None);
        };
        if prior.is_some_and(|p| p != before) {
            return Ok(None);
        }
        let mut segment = Self::new(before);
        segment.record(first, last.bytes.len() as u64);
        let mut rest = &rest[last.bytes.len()..];
        while !rest.is_empty() {
            let Ok(entry) = Entry::parse(rest) else { break };
            if last.seq.checked_add(1) != Some(entry.seq) {
                break;
            }
            segment.record(entry.seq, entry.bytes.len() as u64);
            rest = &rest[entry.bytes.len()..];
            last = entry;
        }
        segment.last = if last.seq == first {
            after
        } else {
            match decode_kept(last)? {
                Some(frame) => frame.after,
                None => return Ok(None),
            }
        };
        Ok(Some(segment))
    }

    pub(super) fn path(&self, dir: &Path) -> PathBuf {
        segment_path(dir, self.before.seq + 1)
    }
}

/// A frame this build cannot read is cut like a damaged one, so that the log can never keep the
/// writer from opening: replicas start again from an image. Any other failure may pass, and
/// must not discard valid history.
fn decode_kept(entry: Entry) -> io::Result<Option<Frame>> {
    match entry.decode() {
        Ok(frame) => Ok(Some(frame)),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(None),
        Err(e) => Err(e),
    }
}

fn segment_path(dir: &Path, first: u64) -> PathBuf {
    dir.join(format!("{first:020}.seg"))
}

pub(super) struct ShipLog {
    dir: PathBuf,
    config: ShipConfig,
    segments: VecDeque<Segment>,
    bytes: u64,
    active: Option<File>,
    dirty: bool,
    publication: Publication,
}

impl ShipLog {
    /// Reset an ordinary root, or reconcile a shipping writer with its replayed
    /// state *before* allowing the root journal to be checkpointed.
    pub(super) fn open(
        index: &Path,
        config: ShipConfig,
        restart: Option<&History>,
    ) -> io::Result<Self> {
        let dir = index.with_file_name("ship");
        let files = segment_files(&dir)?;
        let mut log = Self {
            publication: Publication::new(dir.clone()),
            dir,
            config,
            segments: VecDeque::new(),
            bytes: 0,
            active: None,
            dirty: false,
        };
        if let Some(history) = restart {
            log.scan(&files)?;
            log.repair(index, history.position())?;
            log.sync()?;
            log.trim()?;
        } else {
            for seq in files {
                log.remove(seq)?;
            }
        }
        // Covers removals and segment creation left by an interrupted repair.
        fsync_dir(&log.dir)?;
        Ok(log)
    }

    fn remove(&self, first: u64) -> io::Result<()> {
        let path = segment_path(&self.dir, first);
        fault_point("ship-remove", &path)?;
        fs::remove_file(path)
    }

    fn scan(&mut self, files: &[u64]) -> io::Result<()> {
        let mut cut = false;
        for &first in files {
            let prior = self.segments.back().map(|s| s.last);
            if cut || prior.is_some_and(|p| p.seq.checked_add(1) != Some(first)) {
                cut = true;
                self.remove(first)?;
                continue;
            }
            let path = segment_path(&self.dir, first);
            let bytes = fs::read(&path)?;
            let Some(segment) = Segment::scan(&bytes, first, prior)? else {
                // The next append may need exactly this file name.
                cut = true;
                self.remove(first)?;
                continue;
            };
            if segment.len < bytes.len() as u64 {
                cut = true;
                fault_point("ship-cut", &path)?;
                OpenOptions::new()
                    .write(true)
                    .open(&path)?
                    .set_len(segment.len)?;
            }
            self.bytes += segment.len;
            self.segments.push_back(segment);
        }
        if let Some(last) = self.segments.back() {
            self.active = Some(OpenOptions::new().append(true).open(last.path(&self.dir))?);
            // A complete last entry may still be dirty after a process crash.
            self.dirty = true;
        }
        Ok(())
    }

    fn repair(&mut self, index: &Path, at: Position) -> io::Result<()> {
        let tip = self.segments.back().map(|s| s.last);
        if tip == Some(at) {
            return Ok(());
        }
        let journal = fs::read(TxnJournal::path(index))?;
        let tail = journal_tail(&journal, at)?;
        let start = match tail.iter().position(|(before, _, _)| Some(*before) == tip) {
            Some(start) => start,
            None => {
                // The gap is older than the journal. Keep only the proven suffix.
                self.active = None;
                self.dirty = false;
                while let Some(segment) = self.segments.pop_back() {
                    self.remove(segment.before.seq + 1)?;
                }
                self.bytes = 0;
                0
            }
        };
        for &(before, after, bytes) in &tail[start..] {
            fault_point("ship-repair", &self.dir)?;
            self.append(before, after, bytes)?;
        }
        Ok(())
    }

    pub(super) fn append(
        &mut self,
        before: Position,
        after: Position,
        frame: &[u8],
    ) -> io::Result<()> {
        if self.segments.back().is_some_and(|s| s.last != before)
            || before.seq.checked_add(1) != Some(after.seq)
        {
            return Err(invalid("ship append is not contiguous"));
        }
        let entry = format::encode(after.seq, frame)?;
        let size = entry.len() as u64;
        let limit = self.config.segment_bytes.min(self.config.max_bytes);
        if self
            .segments
            .back()
            .is_none_or(|s| s.len.saturating_add(size) > limit)
        {
            self.sync()?;
            let path = segment_path(&self.dir, after.seq);
            fault_point("ship-create", &path)?;
            let mut file = File::create_new(&path)?;
            file.write_all(&format::header(0, after.seq))?;
            fault_point("ship-header", &path)?;
            fsync_dir(&self.dir)?;
            self.active = Some(file);
            self.segments.push_back(Segment::new(before));
            self.bytes += format::HEADER as u64;
        }
        let segment = self.segments.back_mut().expect("created segment");
        let file = self.active.as_mut().expect("open segment");
        fault_point("ship-write", &self.dir)?;
        #[cfg(test)]
        if let Some(drop_tail) = crate::io_fault::take(&crate::io_fault::SHIP_DROP_TAIL) {
            file.write_all(&entry[..entry.len().saturating_sub(drop_tail)])?;
            return Err(io::Error::other("injected partial ship entry"));
        }
        file.write_all(&entry)?;
        fault_point("ship-written", &self.dir)?;
        segment.record(after.seq, size);
        segment.last = after;
        self.bytes += size;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn sync(&mut self) -> io::Result<()> {
        if self.dirty {
            let path = self.segments.back().expect("dirty segment").path(&self.dir);
            sync_log_data(self.active.as_ref().expect("open segment"), &path)?;
            self.dirty = false;
        }
        Ok(())
    }

    fn trim(&mut self) -> io::Result<()> {
        let mut removed = false;
        while self.bytes > self.config.max_bytes && self.segments.len() > 1 {
            let segment = self.segments.pop_front().unwrap();
            self.remove(segment.before.seq + 1)?;
            self.bytes -= segment.len;
            removed = true;
        }
        if removed {
            fsync_dir(&self.dir)?;
        }
        Ok(())
    }

    pub(super) fn publish(&mut self, history: &History) -> io::Result<()> {
        if self
            .segments
            .back()
            .is_some_and(|s| s.last != history.position())
        {
            return Err(invalid("ship log does not end at the index position"));
        }
        self.trim()?;
        fault_point("ship-publish", &self.dir)?;
        self.publication.publish(history, &self.segments);
        Ok(())
    }

    pub(super) fn reader(&self) -> ShipReader {
        self.publication.reader()
    }
}

/// Writable journal replay has already cut any torn frame. A parentless
/// opening or a discontinuity resets the suffix, never bridging a gap.
fn journal_tail(bytes: &[u8], at: Position) -> io::Result<Vec<(Position, Position, &[u8])>> {
    let mut bytes = bytes;
    let mut tail = Vec::new();
    let mut previous = None;
    while !bytes.is_empty() {
        let raw = format::take_frame(&mut bytes)?;
        match Frame::decode(raw) {
            Ok(frame) => {
                if previous != Some(frame.before) {
                    tail.clear();
                }
                tail.push((frame.before, frame.after, raw));
                previous = Some(frame.after);
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                tail.clear();
                previous = None;
            }
            Err(e) => return Err(e),
        }
    }
    if previous != Some(at) {
        tail.clear();
    }
    Ok(tail)
}

/// Only canonical private segment files are ever opened in place or removed.
/// Never follow a link or delete an unrelated sibling on first activation.
fn segment_files(dir: &Path) -> io::Result<Vec<u64>> {
    match fs::create_dir(dir) {
        Ok(()) => fsync_dir(dir.parent().expect("ship parent"))?,
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists && fs::symlink_metadata(dir)?.is_dir() => {}
        Err(e) => return Err(e),
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let first = entry
            .file_name()
            .to_str()
            .and_then(|s| s.strip_suffix(".seg"))
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&first| first > 0 && segment_path(dir, first) == path)
            .ok_or_else(|| invalid(format!("unexpected ship file {}", path.display())))?;
        if !entry.file_type()?.is_file() || hard_links(&path, &entry.metadata()?)? != 1 {
            return Err(invalid(format!(
                "not a private segment: {}",
                path.display()
            )));
        }
        files.push(first);
    }
    files.sort_unstable();
    Ok(files)
}
