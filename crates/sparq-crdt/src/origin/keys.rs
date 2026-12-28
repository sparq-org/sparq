//! The idempotency log: which request committed which envelope under an
//! application key (`CRDT-UPD-RETRY-1`).
//!
//! A log of checksummed records in the journal's framing, each holding the
//! request digest, the key, and the canonical bytes of the envelope. It keeps
//! the bytes because the journal may prune an envelope while the application
//! can still retry its request.
//!
//! A record is written *before* the journal commits its envelope, so a commit
//! never goes without its key. A crash in between leaves a last record whose
//! envelope was never committed; opening the log drops it. The journal tells
//! which case it is, so before it is pruned a marker confirms the last record.
//! Every earlier record is confirmed by the one after it, whole or torn.

use crate::envelope::{Admission, DeltaEnvelope, Limits};
use crate::journal::{frame, sync_parent_dir, RecordReader};
use crate::replica::Replica;
use crate::CrdtError;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

const REC_KEY: u8 = 4;
/// Every record before this one belongs to a committed envelope.
const REC_SETTLED: u8 = 5;

pub(super) const MAX_KEY_BYTES: usize = 1024;

/// SHA-256 of the request text, which tells a retry from another request that
/// was given the same key.
pub(super) type RequestDigest = [u8; 32];

pub(super) fn digest(request: &str) -> RequestDigest {
    Sha256::digest(request.as_bytes()).into()
}

#[derive(Debug)]
struct Entry {
    request: RequestDigest,
    sequence: u64,
    /// Where the envelope bytes lie in the file.
    offset: u64,
    len: usize,
}

#[derive(Debug)]
pub(super) struct KeyLog {
    path: PathBuf,
    /// `None` until the first key is recorded.
    file: Option<File>,
    end: u64,
    /// Whether a [`REC_SETTLED`] record follows the last key.
    settled: bool,
    entries: BTreeMap<String, Entry>,
}

impl KeyLog {
    /// Opens the log at `path`, which may not exist yet, and reconciles it
    /// with what `replica` has committed.
    pub(super) fn open(
        path: PathBuf,
        replica: &mut Replica,
        limits: &Limits,
    ) -> Result<Self, CrdtError> {
        let mut log = KeyLog {
            path,
            file: None,
            end: 0,
            settled: true,
            entries: BTreeMap::new(),
        };
        if !log.path.try_exists()? {
            return Ok(log);
        }
        let file = OpenOptions::new().read(true).write(true).open(&log.path)?;
        // An earlier attempt to make this very file durable may have failed.
        sync_parent_dir(&log.path)?;
        let len = file.metadata()?.len();
        let mut scan = RecordReader::new(BufReader::new(&file), len);
        let mut uncommitted = None;
        // The last record, if its envelope is pruned and no marker follows.
        let mut unconfirmed = None;
        loop {
            let start = scan.offset;
            let Some((record_type, payload_offset)) = scan.next_record()? else {
                break;
            };
            let corrupt = |reason: &str| CrdtError::CorruptJournal {
                offset: start,
                reason: format!("idempotency log: {reason}"),
            };
            if let Some(offset) = uncommitted {
                return Err(CrdtError::CorruptJournal {
                    offset,
                    reason: "idempotency log: names an envelope the journal does not have".into(),
                });
            }
            unconfirmed = None;
            log.settled = record_type == REC_SETTLED;
            if log.settled && scan.payload.is_empty() {
                continue;
            }
            if record_type != REC_KEY {
                return Err(corrupt("unexpected record type"));
            }
            let (request, key, bytes) =
                parse_payload(&scan.payload).ok_or_else(|| corrupt("malformed record"))?;
            let envelope = decode_recorded(bytes, replica.admission(), limits)?;
            let id = envelope.id();
            if id.replica() != replica.id() {
                return Err(corrupt("belongs to another replica"));
            }
            match replica.envelope_bytes(&id)? {
                Some(journalled) if journalled == bytes => {}
                None if replica.frontier().contains(&id) => {
                    unconfirmed = Some((start, format!("{key:?} (sequence {})", id.counter())));
                }
                _ => {
                    uncommitted = Some(start);
                    continue;
                }
            }
            let entry = Entry {
                request,
                sequence: id.counter(),
                offset: payload_offset + (scan.payload.len() - bytes.len()) as u64,
                len: bytes.len(),
            };
            log.entries.insert(key.to_owned(), entry);
        }
        log.end = uncommitted.unwrap_or(scan.offset);
        if log.end < len {
            // What is cut off here is what confirmed the record before it.
            log.file = Some(file);
            log.rewrite()?;
            return Ok(log);
        }
        if let Some((offset, key)) = unconfirmed {
            return Err(CrdtError::CorruptJournal {
                offset,
                reason: format!(
                    "idempotency log {}: the journal was pruned without it, so the last key, \
                     {key}, may stand for an envelope that was never committed",
                    log.path.display()
                ),
            });
        }
        log.file = Some(file);
        Ok(log)
    }

    /// The digest of the request `key` was used for and the envelope it
    /// committed.
    pub(super) fn get(&mut self, key: &str) -> Result<Option<(RequestDigest, Vec<u8>)>, CrdtError> {
        let Some(entry) = self.entries.get(key) else {
            return Ok(None);
        };
        let file = self.file.as_mut().expect("entries come from the file");
        Ok(Some((entry.request, read(file, entry)?)))
    }

    /// Durably records that `key` stands for `envelope`, which must be the
    /// next thing the replica commits.
    pub(super) fn record(
        &mut self,
        key: &str,
        request: RequestDigest,
        envelope: &DeltaEnvelope,
    ) -> Result<(), CrdtError> {
        let bytes = envelope.encode();
        let payload = payload(&request, key, &bytes);
        let record = frame(REC_KEY, &payload);
        let file = match &mut self.file {
            Some(file) => file,
            None => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&self.path)?;
                sync_parent_dir(&self.path)?;
                self.file.insert(file)
            }
        };
        append(file, &mut self.end, &record)?;
        self.settled = false;
        let entry = Entry {
            request,
            sequence: envelope.sequence(),
            offset: self.end - bytes.len() as u64,
            len: bytes.len(),
        };
        self.entries.insert(key.to_owned(), entry);
        Ok(())
    }

    /// Durably confirms the last key, whose envelope is committed. Call it before
    /// the journal is pruned.
    pub(super) fn settle(&mut self) -> Result<(), CrdtError> {
        if let Some(file) = self.file.as_mut().filter(|_| !self.settled) {
            append(file, &mut self.end, &frame(REC_SETTLED, &[]))?;
            self.settled = true;
        }
        Ok(())
    }

    /// Forgets the keys `keep` rejects, given each key and the sequence it
    /// committed. Returns how many. After an error the log must be opened again.
    pub(super) fn retain(
        &mut self,
        mut keep: impl FnMut(&str, u64) -> bool,
    ) -> Result<usize, CrdtError> {
        let before = self.entries.len();
        self.entries.retain(|key, entry| keep(key, entry.sequence));
        let dropped = before - self.entries.len();
        if dropped > 0 {
            self.rewrite()?;
        }
        Ok(dropped)
    }

    /// Atomically replaces the file by one with exactly the present entries, all
    /// of them confirmed.
    fn rewrite(&mut self) -> Result<(), CrdtError> {
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        let tmp_path = self.path.with_extension("log.tmp");
        let mut tmp = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)?;
        let mut end = 0;
        for (key, entry) in &mut self.entries {
            let bytes = read(file, entry)?;
            let record = frame(REC_KEY, &payload(&entry.request, key, &bytes));
            tmp.write_all(&record)?;
            end += record.len() as u64;
            entry.offset = end - bytes.len() as u64;
        }
        append(&mut tmp, &mut end, &frame(REC_SETTLED, &[]))?;
        std::fs::rename(&tmp_path, &self.path)?;
        self.file = Some(tmp);
        self.end = end;
        self.settled = true;
        sync_parent_dir(&self.path)
    }
}

/// Decodes an envelope from this replica's own records, whatever the epoch it
/// was committed in.
pub(super) fn decode_recorded(
    bytes: &[u8],
    admission: &Admission,
    limits: &Limits,
) -> Result<DeltaEnvelope, CrdtError> {
    DeltaEnvelope::decode_with(bytes, admission, limits, Admission::check_recorded)
}

/// Durably writes `record` at `end` and moves `end` behind it.
fn append(file: &mut File, end: &mut u64, record: &[u8]) -> Result<(), CrdtError> {
    file.seek(SeekFrom::Start(*end))?;
    file.write_all(record)?;
    file.sync_data()?;
    *end += record.len() as u64;
    Ok(())
}

fn read(file: &mut File, entry: &Entry) -> Result<Vec<u8>, CrdtError> {
    let mut bytes = vec![0; entry.len];
    file.seek(SeekFrom::Start(entry.offset))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// `request digest || key length (u32 BE) || key || envelope`.
fn payload(request: &RequestDigest, key: &str, envelope: &[u8]) -> Vec<u8> {
    let len = u32::try_from(key.len()).expect("keys are bounded by MAX_KEY_BYTES");
    [request, &len.to_be_bytes()[..], key.as_bytes(), envelope].concat()
}

fn parse_payload(payload: &[u8]) -> Option<(RequestDigest, &str, &[u8])> {
    let (request, rest) = payload.split_at_checked(32)?;
    let (len, rest) = rest.split_at_checked(4)?;
    let len = u32::from_be_bytes(len.try_into().ok()?) as usize;
    let (key, envelope) = rest.split_at_checked(len)?;
    Some((
        request.try_into().ok()?,
        std::str::from_utf8(key).ok()?,
        envelope,
    ))
}
