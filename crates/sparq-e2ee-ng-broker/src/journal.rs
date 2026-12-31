//! An append-only file of state changes.
//!
//! Layout: a magic line, then records of `length (u64 BE) | SHA-256(length)[..8]
//! | SHA-256(payload) | payload`. One request's changes are one record, so they
//! survive a crash together or not at all.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MAGIC: &[u8; 16] = b"e2ee-ng-broker1\n";
const HEAD_LEN: u64 = 48;

#[derive(Debug)]
pub(crate) struct Journal {
    path: PathBuf,
    /// Where to append. `None` when what is on disk is unknown: after reading an
    /// existing file, whose end may never have been synced, and after a failed
    /// write. Only [`Self::rewrite`] ends that.
    file: Option<File>,
    len: u64,
    /// Length after the last rewrite.
    compact_len: u64,
    /// Bytes of an unusable last record that [`Self::read`] left out.
    dropped: u64,
    /// Holds the lock; the lock file itself is never replaced or removed.
    _lock: File,
}

fn head(payload: &[u8]) -> [u8; HEAD_LEN as usize] {
    let len = (payload.len() as u64).to_be_bytes();
    let mut h = [0; HEAD_LEN as usize];
    h[..8].copy_from_slice(&len);
    h[8..16].copy_from_slice(&Sha256::digest(len)[..8]);
    h[16..].copy_from_slice(&Sha256::digest(payload));
    h
}

fn private() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true);
    // The journal lists topics and ties epochs together.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Wait until a file's content is on disk.
fn sync(file: &File) -> io::Result<()> {
    #[cfg(test)]
    tests::before_sync()?;
    file.sync_all()
}

/// Make a renamed file survive a crash.
fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        sync(&File::open(dir.unwrap_or(Path::new(".")))?)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Write a complete journal to a new file and wait until it is on disk.
fn write_new(path: &Path, records: impl Iterator<Item = Vec<u8>>) -> io::Result<(File, u64)> {
    let mut w = BufWriter::new(private().truncate(true).open(path)?);
    let mut len = MAGIC.len() as u64;
    w.write_all(MAGIC)?;
    for p in records {
        w.write_all(&head(&p))?;
        w.write_all(&p)?;
        len += HEAD_LEN + p.len() as u64;
    }
    let file = w.into_inner().map_err(|e| e.into_error())?;
    sync(&file)?;
    Ok((file, len))
}

fn damaged(offset: u64, what: &str) -> io::Error {
    let msg = format!("journal damaged at byte {offset}: {what}");
    io::Error::new(ErrorKind::InvalidData, msg)
}

impl Journal {
    /// Lock a journal and pass every record to `replay`. The file need not exist.
    /// Nothing can be appended before a [`Self::rewrite`].
    ///
    /// A last record that is incomplete or fails its checksum is what a crash
    /// during an append leaves, and is left out. Damage before the last record is
    /// an error: going on would lose acknowledged data. So is a tail of zeros,
    /// which some file systems leave after a power loss.
    pub(crate) fn read(
        path: &Path,
        mut replay: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> io::Result<Self> {
        // One name per file, or a symbolic link would escape the lock and be
        // replaced by a rewrite.
        let path = match fs::canonicalize(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => path.to_owned(),
            other => other?,
        };
        let lock = private().truncate(false).open(beside(&path, ".lock"))?;
        fs4::FileExt::try_lock(&lock)
            .map_err(|_| io::Error::new(ErrorKind::WouldBlock, "journal is in use"))?;
        let mut journal = Journal {
            path,
            file: None,
            len: 0,
            compact_len: 0,
            dropped: 0,
            _lock: lock,
        };
        let file = match File::open(&journal.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(journal),
            other => other?,
        };
        let size = file.metadata()?.len();
        let mut r = BufReader::new(file);
        let mut magic = Vec::new();
        r.by_ref()
            .take(MAGIC.len() as u64)
            .read_to_end(&mut magic)?;
        if magic != MAGIC {
            // An empty file is a new journal.
            return if magic.is_empty() {
                Ok(journal)
            } else {
                Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "not a broker journal",
                ))
            };
        }
        let mut len = MAGIC.len() as u64;
        loop {
            let rest = size - len;
            if rest < HEAD_LEN {
                break;
            }
            let mut h = [0; HEAD_LEN as usize];
            r.read_exact(&mut h)?;
            let (n, digest) = (&h[..8], &h[16..]);
            if Sha256::digest(n)[..8] != h[8..16] {
                return Err(damaged(len, "record length"));
            }
            let n = u64::from_be_bytes(h[..8].try_into().unwrap_or_default());
            if n > rest - HEAD_LEN {
                break;
            }
            let mut payload = vec![0; n as usize];
            r.read_exact(&mut payload)?;
            if Sha256::digest(&payload)[..] != *digest {
                if n == rest - HEAD_LEN {
                    break;
                }
                return Err(damaged(len, "record checksum"));
            }
            replay(&payload).map_err(|e| damaged(len, &e))?;
            len += HEAD_LEN + n;
        }
        journal.dropped = size - len;
        Ok(journal)
    }

    /// Bytes of an unusable last record that were left out.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether a rewrite is due: to accept changes again after a failed write, or
    /// because it would probably shrink the file a good deal.
    pub(crate) fn needs_rewrite(&self) -> bool {
        self.file.is_none() || self.len > (1 << 20) + self.compact_len.saturating_mul(2)
    }

    /// Append one record and wait until it is on disk.
    pub(crate) fn append(&mut self, payload: &[u8]) -> io::Result<()> {
        // Taken, so that a failure leaves none.
        let mut file = self
            .file
            .take()
            .ok_or_else(|| io::Error::other("journal had a write error"))?;
        file.write_all(&head(payload))?;
        file.write_all(payload)?;
        sync(&file)?;
        self.file = Some(file);
        self.len += HEAD_LEN + payload.len() as u64;
        Ok(())
    }

    /// Replace the whole journal by `records`. On error the old file stays, or
    /// the new one if only the directory could not be synced.
    pub(crate) fn rewrite(&mut self, records: impl Iterator<Item = Vec<u8>>) -> io::Result<()> {
        let tmp = beside(&self.path, ".tmp");
        let (file, len) = write_new(&tmp, records)
            .and_then(|new| fs::rename(&tmp, &self.path).map(|()| new))
            .inspect_err(|_| {
                let _ = fs::remove_file(&tmp);
            })?;
        // Until the directory is synced, a crash may bring back the old file,
        // without what is appended from now on.
        self.file = None;
        sync_dir(&self.path)?;
        self.file = Some(file);
        self.len = len;
        self.compact_len = len;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local!(static SYNCS_UNTIL_FAILURE: Cell<u32> = const { Cell::new(u32::MAX) });

    /// Let the sync after `n` more fail, once, on this thread.
    pub(crate) fn fail_sync_after(n: u32) {
        SYNCS_UNTIL_FAILURE.set(n);
    }

    pub(super) fn before_sync() -> io::Result<()> {
        let n = SYNCS_UNTIL_FAILURE.get();
        SYNCS_UNTIL_FAILURE.set(n.checked_sub(1).unwrap_or(u32::MAX));
        if n == 0 {
            return Err(io::Error::other("injected"));
        }
        Ok(())
    }

    /// Or a rewrite comes too often, or never.
    #[test]
    fn a_journal_knows_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j");
        let on_disk = || fs::metadata(&path).unwrap().len();
        let mut j = Journal::read(&path, |_| Ok(())).unwrap();
        j.rewrite([vec![1; 5], vec![2; 700]].into_iter()).unwrap();
        assert_eq!([j.len, j.compact_len], [on_disk(); 2]);
        let before = j.len;
        j.append(&[3; 40]).unwrap();
        assert_eq!([j.len, j.compact_len], [on_disk(), before]);
        drop(j);
        let j = Journal::read(&path, |_| Ok(())).unwrap();
        assert_eq!((j.len, j.dropped), (0, 0), "not yet rewritten");
    }

    /// Twice as long as after the last rewrite, and not for less than a mebibyte.
    #[test]
    fn a_journal_is_rewritten_once_it_has_grown_enough() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::read(&dir.path().join("j"), |_| Ok(())).unwrap();
        for compact in [10, 300_000] {
            j.rewrite([vec![0; compact]].into_iter()).unwrap();
            let enough = 2 * j.len + (1 << 20);
            let left = enough - j.len - HEAD_LEN;
            j.append(&vec![1; left as usize]).unwrap();
            assert_eq!((j.len, j.needs_rewrite()), (enough, false));
            j.append(&[]).unwrap();
            assert!(j.needs_rewrite());
        }
    }

    /// After the rename, a crash may still bring back the old file.
    #[cfg(unix)]
    #[test]
    fn nothing_is_appended_until_a_rewritten_journal_has_its_directory_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j");
        let mut j = Journal::read(&path, |_| Ok(())).unwrap();
        j.rewrite(std::iter::empty()).unwrap();
        j.append(b"a").unwrap();
        fail_sync_after(1);
        assert!(j.rewrite([b"a".to_vec()].into_iter()).is_err());
        assert!(j.append(b"b").is_err());
        assert!(j.needs_rewrite());
        j.rewrite([b"a".to_vec()].into_iter()).unwrap();
        j.append(b"b").unwrap();
        drop(j);
        let mut seen = Vec::new();
        Journal::read(&path, |p| {
            seen.push(p.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [b"a", b"b"]);
    }
}
