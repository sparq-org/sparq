//! Incremental named-graph manifests for journal checkpoints.
//!
//! Version 3 starts with a version-2 image, followed by checksummed frames of
//! slot additions and removals. Slots are never reused. A full image rewrite
//! (save, compaction or direct layout change) replaces the file atomically.

use super::*;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub(super) const VERSION: u32 = 3;
const FRAME_MAGIC: u32 = u32::from_le_bytes(*b"NMD1");

#[derive(Default)]
pub(super) struct Changes {
    pub(super) added: Vec<(u32, Term)>,
    pub(super) dropped: Vec<u32>,
}

enum Change {
    Add(u32, Term),
    Drop(u32),
}

impl Changes {
    pub(super) fn publish(&self, dir: &Path) -> std::io::Result<()> {
        let path = dir.join(NAMED_MANIFEST);
        let appendable = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                let mut header = [0; 8];
                std::fs::File::open(&path)?.read_exact(&mut header)?;
                header[..4] == NAMED_MANIFEST_MAGIC.to_le_bytes()
                    && header[4..] == VERSION.to_le_bytes()
                    && !meta.permissions().readonly()
                    && hard_links(&path, &meta)? == 1
            }
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is not a regular manifest file", path.display()),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !appendable {
            // Convert legacy images and detach shared or read-only files by replacement.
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
            return write_named_manifest_version(dir, &base.entries, base.next_slot, VERSION);
        }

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
        let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(&frame)?;
        sync_log_data(&file, &path)
    }
}

pub(super) fn read_tail(
    path: &Path,
    tail: &[u8],
    base_len: usize,
    mut entries: Vec<(u32, Term)>,
    mut next_slot: u32,
    repair_tail: bool,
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
        let dir = path.parent().expect("manifest parent");
        // The journal is retained until after the manifest sync. It is needed
        // to recover changes that were in an incomplete checkpoint append.
        let recoverable = match std::fs::metadata(TxnJournal::path(dir)) {
            Ok(meta) => meta.len() != 0,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !recoverable {
            return Err(committed_body_error(
                path,
                "incomplete named manifest without redo",
            ));
        }
        if repair_tail {
            let meta = std::fs::metadata(path)?;
            if !meta.permissions().readonly() && hard_links(path, &meta)? == 1 {
                let file = std::fs::OpenOptions::new().write(true).open(path)?;
                file.set_len((base_len + valid) as u64)?;
                sync_log_data(&file, path)?;
            } else {
                write_named_manifest_version(dir, &entries, next_slot, VERSION)?;
            }
        }
    }
    Ok(NamedManifest { entries, next_slot })
}
