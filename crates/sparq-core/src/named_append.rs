//! Incremental named-graph manifests for journal checkpoints.
//!
//! Version 3 starts with a version-2 image, followed by checksummed frames of
//! slot additions and removals. Slots are never reused. A full image rewrite
//! (save, compaction or direct layout change) replaces the file atomically.

use super::*;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const APPEND_RECORD: &str = "named-append.bin";
const RECORD_MAGIC: &[u8; 4] = b"NMA1";
const HISTORY_SLACK: u64 = 4096;

pub(super) const VERSION: u32 = 3;
const FRAME_MAGIC: u32 = u32::from_le_bytes(*b"NMD1");

#[derive(Default)]
pub(super) struct Changes {
    pub(super) added: Vec<(u32, Term)>,
    pub(super) dropped: Vec<u32>,
    pub(super) live_bytes: u64,
}

enum Change {
    Add(u32, Term),
    Drop(u32),
}

// Slot id + graph-name kind and length + the raw name.
pub(super) fn entry_bytes(name: &Term) -> u64 {
    9 + match name {
        Term::NamedNode(n) => n.as_str().len() as u64,
        Term::BlankNode(b) => b.as_str().len() as u64,
        _ => 0, // In-memory graph names need not be persistable.
    }
}

impl Changes {
    pub(super) fn publish(
        &self,
        dir: &Path,
        journal: &Path,
        redo: &mut Option<RedoRange>,
    ) -> std::io::Result<()> {
        let path = dir.join(NAMED_MANIFEST);
        let image = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => Some(meta),
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is not a regular manifest file", path.display()),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(meta) = image {
            let mut header = [0; 8];
            std::fs::File::open(&path)?.read_exact(&mut header)?;
            if header[..4] == NAMED_MANIFEST_MAGIC.to_le_bytes()
                && header[4..] == VERSION.to_le_bytes()
            {
                let frame = self.frame()?;
                // The live size is maintained with the name index, so this decision
                // does not require decoding the manifest on ordinary appends.
                let limit = HISTORY_SLACK.saturating_add(self.live_bytes.saturating_mul(2));
                if meta.len().saturating_add(frame.len() as u64) <= limit {
                    if let Some(mut file) = open_in_place(&path, &meta)? {
                        let stable = file.seek(SeekFrom::End(0))?;
                        let redo = match *redo {
                            Some(range) => range,
                            None => {
                                let bytes = std::fs::read(journal)?;
                                if bytes.is_empty() {
                                    return Err(invalid(journal, "checkpoint has no redo"));
                                }
                                let range = RedoRange::of(&bytes);
                                *redo = Some(range);
                                range
                            }
                        };
                        AppendRecord::new(dir, journal, stable, frame.len() as u64, redo)?
                            .write(dir)?;
                        file.write_all(&frame)?;
                        sync_log_data(&file, &path)?;
                        return clear_record(dir);
                    }
                }
            }
        }

        // Fold history, convert legacy images, or detach a shared/unwritable file.
        let mut base = read_named_manifest(dir)?.unwrap_or(NamedManifest {
            entries: Vec::new(),
            next_slot: 0,
        });
        if let Some(&(slot, _)) = self.added.last() {
            base.next_slot = slot + 1;
        }
        base.entries.extend(self.added.iter().cloned());
        let dropped: rustc_hash::FxHashSet<_> = self.dropped.iter().copied().collect();
        base.entries.retain(|(slot, _)| !dropped.contains(slot));
        write_named_manifest_version(dir, &base.entries, base.next_slot, VERSION)
    }

    fn frame(&self) -> std::io::Result<Vec<u8>> {
        let count = u32::try_from(self.added.len() + self.dropped.len())
            .map_err(|_| std::io::Error::other("too many slot changes in one checkpoint"))?;
        let mut frame = Vec::new();
        frame.extend_from_slice(&FRAME_MAGIC.to_le_bytes());
        frame.extend_from_slice(&count.to_le_bytes());
        frame.extend_from_slice(&0u32.to_le_bytes());
        for (slot, name) in &self.added {
            frame.push(0);
            frame.extend_from_slice(&slot.to_le_bytes());
            encode_graph_name(&mut frame, name)?;
        }
        for slot in &self.dropped {
            frame.push(1);
            frame.extend_from_slice(&slot.to_le_bytes());
        }
        let body_len = u32::try_from(frame.len() - 12)
            .map_err(|_| std::io::Error::other("too many slot bytes in one checkpoint"))?;
        frame[8..12].copy_from_slice(&body_len.to_le_bytes());
        frame.extend_from_slice(&Wal::checksum(&frame).to_le_bytes());
        frame.extend_from_slice(&Wal::COMMIT_MARKER.to_le_bytes());
        Ok(frame)
    }
}

fn open_in_place(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<Option<std::fs::File>> {
    if !meta.is_file() {
        return Err(invalid(path, "expected a regular manifest file"));
    }
    if meta.permissions().readonly() || hard_links(path, meta)? != 1 {
        return Ok(None);
    }
    match fault_point("manifest-open-write", path)
        .and_then(|()| std::fs::OpenOptions::new().write(true).open(path))
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RedoRange {
    len: u64,
    checksum: u64,
}

impl RedoRange {
    fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            checksum: Wal::checksum(bytes),
        }
    }
}

/// A checkpoint owns only the bytes beyond a recorded stable boundary. The
/// journal range is 0..len because switching journals checkpoints the tree.
struct AppendRecord {
    stable: u64,
    end: u64,
    levels: u64,
    redo: RedoRange,
}

impl AppendRecord {
    fn new(
        dir: &Path,
        journal: &Path,
        stable: u64,
        append: u64,
        redo: RedoRange,
    ) -> std::io::Result<Self> {
        let mut ancestor = dir;
        let mut levels = 0;
        while ancestor != journal.parent().expect("journal parent") {
            ancestor = containing_graph(ancestor)
                .ok_or_else(|| invalid(dir, "checkpoint journal is outside the graph tree"))?;
            levels += 1;
        }
        let end = stable
            .checked_add(append)
            .ok_or_else(|| invalid(dir, "manifest size overflow"))?;
        Ok(Self {
            stable,
            end,
            levels,
            redo,
        })
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        let mut bytes = RECORD_MAGIC.to_vec();
        for value in [
            self.stable,
            self.end,
            self.levels,
            self.redo.len,
            self.redo.checksum,
        ] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&Wal::checksum(&bytes).to_le_bytes());
        write_fresh(&dir.join(APPEND_RECORD), &bytes)
    }
}

fn containing_graph(dir: &Path) -> Option<&Path> {
    let named = dir.parent()?;
    if named.file_name()? != NAMED_SUBDIR || parse_slot_name(dir.file_name()?.to_str()?).is_none() {
        return None;
    }
    named.parent()
}

/// Returns the proven stable byte boundary when an append was in flight.
pub(super) fn stable_boundary(
    path: &Path,
    file_len: usize,
    writable: bool,
) -> std::io::Result<Option<usize>> {
    let dir = path.parent().expect("manifest parent");
    let record = dir.join(APPEND_RECORD);
    let bytes = match std::fs::read(&record) {
        Ok(bytes) if bytes.is_empty() => {
            // A prior process may have stopped between the clearing rename and
            // its directory sync. Finish that barrier before dropping redo.
            if writable {
                fsync_dir(dir)?;
            }
            return Ok(None);
        }
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let field = |pos| u64::from_le_bytes(bytes[pos..pos + 8].try_into().expect("8 bytes"));
    if bytes.len() != 52 || &bytes[..4] != RECORD_MAGIC || field(44) != Wal::checksum(&bytes[..44])
    {
        return Err(invalid(&record, "invalid manifest append record"));
    }
    let (stable, end, levels) = (field(4), field(12), field(20));
    if stable < 16 || stable >= end || !(stable..=end).contains(&(file_len as u64)) {
        return Err(invalid(
            path,
            "manifest size does not match the append record",
        ));
    }
    let mut journal_dir = dir;
    for _ in 0..levels {
        if read_store_marker(journal_dir)? != Some(Role::Child) {
            return Err(invalid(&record, "invalid checkpoint journal location"));
        }
        journal_dir = containing_graph(journal_dir)
            .ok_or_else(|| invalid(&record, "invalid checkpoint journal location"))?;
    }
    let journal = TxnJournal::path(journal_dir);
    let expected = RedoRange {
        len: field(28),
        checksum: field(36),
    };
    let redo = std::fs::read(&journal)?;
    if redo.is_empty()
        || RedoRange::of(&redo) != expected
        || TxnJournal::scan(&journal, &redo, &mut Default::default())?.1 != redo.len()
    {
        return Err(invalid(&record, "checkpoint redo range does not match"));
    }
    Ok(Some(stable as usize))
}

pub(super) fn repair(path: &Path, stable: &[u8]) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if let Some(file) = open_in_place(path, &meta)? {
        file.set_len(stable.len() as u64)?;
        sync_log_data(&file, path)?;
    } else {
        // Preserve the exact stable prefix so another interrupted recovery
        // still matches the append record.
        write_fresh(path, stable)?;
    }
    clear_record(path.parent().expect("manifest parent"))
}

fn clear_record(dir: &Path) -> std::io::Result<()> {
    let path = dir.join(APPEND_RECORD);
    write_fresh(&path, &[])?;
    // The empty record is durable. A crash can undo its unlink without
    // reviving the active record.
    std::fs::remove_file(path).ok();
    Ok(())
}

fn invalid(path: &Path, reason: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{}: {reason}", path.display()),
    )
}

pub(super) fn read_tail(
    path: &Path,
    tail: &[u8],
    mut entries: Vec<(u32, Term)>,
    mut next_slot: u32,
) -> std::io::Result<NamedManifest> {
    if tail.is_empty() {
        return Ok(NamedManifest { entries, next_slot });
    }
    let (changes, valid) = scan_committed_frames(
        path,
        tail,
        5,
        |magic| Ok(magic == FRAME_MAGIC),
        |_, body, pos| {
            let record = body
                .get(*pos..*pos + 5)
                .ok_or_else(|| committed_body_error(path, "missing named slot record"))?;
            let slot = u32::from_le_bytes(record[1..].try_into().expect("4 bytes"));
            *pos += 5;
            match record[0] {
                0 => {
                    let (name, end) = decode_graph_name(body, *pos)
                        .map_err(|e| committed_body_error(path, &e))?;
                    *pos = end;
                    Ok(Change::Add(slot, name))
                }
                1 => Ok(Change::Drop(slot)),
                _ => Err(committed_body_error(path, "unknown named slot change")),
            }
        },
    )?;
    let mut live: rustc_hash::FxHashSet<_> = entries.iter().map(|(slot, _)| *slot).collect();
    for change in changes {
        match change {
            Change::Add(slot, name) if slot >= next_slot && slot < u32::MAX => {
                next_slot = slot + 1;
                live.insert(slot);
                entries.push((slot, name));
            }
            Change::Drop(slot) if live.remove(&slot) => {}
            _ => return Err(committed_body_error(path, "invalid named slot change")),
        }
    }
    entries.retain(|(slot, _)| live.contains(slot));
    if valid != tail.len() {
        return Err(invalid(
            path,
            "incomplete frame in the stable named manifest",
        ));
    }
    Ok(NamedManifest { entries, next_slot })
}
