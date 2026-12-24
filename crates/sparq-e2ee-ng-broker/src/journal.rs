//! An append-only file of state changes.
//!
//! Layout: a magic line, then records of `length (u64 BE) | SHA-256(length)[..8]
//! | SHA-256(payload) | payload`. One request's changes are one record, so they
//! survive a crash together or not at all.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MAGIC: &[u8; 16] = b"e2ee-ng-broker1\n";
const HEAD_LEN: u64 = 48;

#[derive(Debug)]
pub(crate) struct Journal {
    path: PathBuf,
    file: File,
    len: u64,
    /// Length after the last rewrite by this process.
    compact_len: u64,
    /// A failed write leaves the end of the file unknown. Nothing is appended
    /// after that until a restart has read the file again.
    broken: bool,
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

/// Make a created or renamed file survive a crash.
fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        File::open(dir.unwrap_or(Path::new(".")))?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn damaged(offset: u64, what: &str) -> io::Error {
    let msg = format!("journal damaged at byte {offset}: {what}");
    io::Error::new(ErrorKind::InvalidData, msg)
}

impl Journal {
    /// Open or create a journal and pass every record to `replay`.
    ///
    /// An incomplete or unreadable *last* record is what a crash during an
    /// append leaves; it was never acknowledged, and it is cut off. Damage before
    /// the last record is an error: cutting there would lose acknowledged data.
    /// So is a tail of zeros, which some file systems leave after a power loss.
    pub(crate) fn open(
        path: &Path,
        mut replay: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> io::Result<Self> {
        let lock = private().truncate(false).open(beside(path, ".lock"))?;
        fs4::FileExt::try_lock(&lock)
            .map_err(|_| io::Error::new(ErrorKind::WouldBlock, "journal is in use"))?;
        let mut file = private().truncate(false).open(path)?;
        let size = file.metadata()?.len();

        let mut magic = Vec::new();
        (&file).take(MAGIC.len() as u64).read_to_end(&mut magic)?;
        let mut len = MAGIC.len() as u64;
        if magic != MAGIC {
            if !MAGIC.starts_with(&magic) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "not a broker journal",
                ));
            }
            // New, or a crash while it was created.
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(MAGIC)?;
            file.sync_all()?;
            sync_dir(path)?;
        } else {
            let mut r = BufReader::new(&mut file);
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
            if len < size {
                file.set_len(len)?;
                file.sync_all()?;
            }
        }
        file.seek(SeekFrom::Start(len))?;
        Ok(Journal {
            path: path.to_owned(),
            file,
            len,
            compact_len: 0,
            broken: false,
            _lock: lock,
        })
    }

    /// Whether rewriting would probably shrink the file a good deal.
    pub(crate) fn is_mostly_history(&self) -> bool {
        self.len > (1 << 20) + self.compact_len.saturating_mul(2)
    }

    /// Append one record and wait until it is on disk.
    pub(crate) fn append(&mut self, payload: &[u8]) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("journal had a write error"));
        }
        let done = self
            .file
            .write_all(&head(payload))
            .and_then(|()| self.file.write_all(payload))
            .and_then(|()| self.file.sync_data());
        self.broken = done.is_err();
        done?;
        self.len += HEAD_LEN + payload.len() as u64;
        Ok(())
    }

    /// Make every later write fail.
    #[cfg(test)]
    pub(crate) fn make_read_only(&mut self) {
        self.file = File::open(&self.path).expect("the journal exists");
    }

    /// Replace the whole journal by `records`. On error the old file stays.
    pub(crate) fn rewrite(&mut self, records: impl Iterator<Item = Vec<u8>>) -> io::Result<()> {
        let tmp = beside(&self.path, ".tmp");
        let mut w = BufWriter::new(private().truncate(true).open(&tmp)?);
        let mut len = MAGIC.len() as u64;
        w.write_all(MAGIC)?;
        for p in records {
            w.write_all(&head(&p))?;
            w.write_all(&p)?;
            len += HEAD_LEN + p.len() as u64;
        }
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)?;
        self.file = file;
        self.len = len;
        self.compact_len = len;
        self.broken = false;
        // If this fails, a crash may bring back the old file, without what is
        // appended from now on. Refuse appends rather than risk that.
        sync_dir(&self.path).inspect_err(|_| self.broken = true)
    }
}
