//! A snapshot directory as one stream of bytes, for a replica that downloads it.
//!
//! An index can have a directory for each resource, so one request per file would be slow. The
//! order is fixed and a published snapshot never changes, so the same offset always means the
//! same place, and an interrupted download goes on where it stopped. TLS protects the stream
//! against changes on the way. The checksums find damage on either disk.
//!
//! ```text
//! "SPQIMAG1", then entries, a directory before what is in it:
//! 1  name length (u16)  name                               a directory
//! 2  name length (u16)  name  length (u64)  bytes  SHA-256  a file
//! 0  0 (u16)            number of entries (u64)            the end
//! ```
//! Numbers are little-endian. A name is relative to the snapshot, with `/` between its parts.

use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"SPQIMAG1";
const END: u8 = 0;
const DIRECTORY: u8 = 1;
const FILE: u8 = 2;
/// Kind and name length.
const HEAD: usize = 3;
const COUNT: usize = 8;
const SUM: usize = 32;
/// How much is read before it is passed on.
const PIECE: usize = 256 << 10;
const INDEX: &str = "index";
/// All that a replica needs of a snapshot. Lock files beside the index stay behind.
const PARTS: [&str; 5] = [
    "blob-keys.sha256",
    "blob-keys.txt",
    "format.json",
    INDEX,
    "position",
];

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Visit every entry below `image` in the order of the stream, with a file's length.
fn walk(
    image: &Path,
    visit: &mut dyn FnMut(&str, &Path, Option<u64>) -> io::Result<()>,
) -> io::Result<()> {
    fn entry(
        path: &Path,
        name: &mut String,
        visit: &mut dyn FnMut(&str, &Path, Option<u64>) -> io::Result<()>,
    ) -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if meta.is_file() {
            return visit(name, path, Some(meta.len()));
        }
        if !meta.is_dir() {
            return Err(invalid("unexpected entry in a snapshot"));
        }
        visit(name, path, None)?;
        let mut children = fs::read_dir(path)?
            .map(|child| {
                let name = child?.file_name();
                name.into_string()
                    .map_err(|_| invalid("unexpected name in a snapshot"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        children.sort_unstable();
        let parent = name.len();
        for child in children {
            name.push('/');
            name.push_str(&child);
            entry(&path.join(&child), name, visit)?;
            name.truncate(parent);
        }
        Ok(())
    }
    PARTS
        .iter()
        .try_for_each(|part| entry(&image.join(part), &mut (*part).to_owned(), visit))
}

fn encoded(name: &str, file: Option<u64>) -> u64 {
    let body = file.map_or(0, |bytes| 8 + bytes + SUM as u64);
    HEAD as u64 + name.len() as u64 + body
}

/// The length of the whole stream of `image`.
pub(super) fn length(image: &Path) -> io::Result<u64> {
    let mut total = (MAGIC.len() + HEAD + COUNT) as u64;
    walk(image, &mut |name, _, file| {
        total += encoded(name, file);
        Ok(())
    })?;
    Ok(total)
}

/// Pass the stream of `image` from `offset` on to `sink`, in pieces.
pub(super) fn send(
    image: &Path,
    offset: u64,
    sink: impl FnMut(Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    struct Out<F> {
        skip: u64,
        ready: Vec<u8>,
        sink: F,
    }
    impl<F: FnMut(Vec<u8>) -> io::Result<()>> Out<F> {
        fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
            let skip = self.skip.min(bytes.len() as u64);
            self.skip -= skip;
            self.ready.extend_from_slice(&bytes[skip as usize..]);
            if self.ready.len() >= PIECE {
                self.flush()?;
            }
            Ok(())
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.ready.is_empty() {
                return Ok(());
            }
            (self.sink)(std::mem::take(&mut self.ready))
        }

        fn head(&mut self, kind: u8, name: &str) -> io::Result<()> {
            let length = u16::try_from(name.len())
                .map_err(|_| invalid("a name in a snapshot is too long"))?;
            self.put(&[kind])?;
            self.put(&length.to_le_bytes())?;
            self.put(name.as_bytes())
        }
    }

    let mut out = Out {
        skip: offset,
        ready: Vec::new(),
        sink,
    };
    let mut entries = 0u64;
    let mut buffer = vec![0; PIECE];
    out.put(MAGIC)?;
    walk(image, &mut |name, path, file| {
        entries += 1;
        let whole = encoded(name, file);
        if out.skip >= whole {
            out.skip -= whole;
            return Ok(());
        }
        let Some(length) = file else {
            return out.head(DIRECTORY, name);
        };
        out.head(FILE, name)?;
        out.put(&length.to_le_bytes())?;
        // Read from the start even when some of it is skipped: the checksum covers it all.
        let mut source = File::open(path)?.take(length);
        let mut sum = Sha256::new();
        let mut left = length;
        while left > 0 {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                return Err(invalid("a file in a snapshot became shorter"));
            }
            sum.update(&buffer[..n]);
            out.put(&buffer[..n])?;
            left -= n as u64;
        }
        out.put(&sum.finalize())
    })?;
    out.head(END, "")?;
    out.put(&entries.to_le_bytes())?;
    out.flush()
}

enum Next {
    Magic,
    Head,
    /// The name, then a length or a count unless it is a directory.
    Name(u8, usize),
    Body(File, u64, Sha256),
    Sum(Sha256),
    Nothing,
}

/// Writes a stream back into a directory, from pieces of any size.
pub(super) struct Unpack {
    image: PathBuf,
    taken: u64,
    entries: u64,
    held: Vec<u8>,
    next: Next,
}

impl Unpack {
    /// `image` must be a new, empty directory.
    pub(super) fn new(image: PathBuf) -> Self {
        Self {
            image,
            taken: 0,
            entries: 0,
            held: Vec::new(),
            next: Next::Magic,
        }
    }

    /// Where the stream has to go on.
    pub(super) fn offset(&self) -> u64 {
        self.taken
    }

    /// Whether the end of the stream was seen, and with it every file.
    pub(super) fn complete(&self) -> bool {
        matches!(self.next, Next::Nothing)
    }

    /// Take the next bytes. After an error the directory is useless.
    pub(super) fn push(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        self.taken += bytes.len() as u64;
        loop {
            if let Next::Body(file, left, sum) = &mut self.next {
                let n = (*left).min(bytes.len() as u64);
                let (part, rest) = bytes.split_at(n as usize);
                file.write_all(part)?;
                sum.update(part);
                *left -= n;
                bytes = rest;
                if *left > 0 {
                    return Ok(());
                }
                self.next = Next::Sum(std::mem::take(sum));
            }
            let wanted = match &self.next {
                Next::Magic => MAGIC.len(),
                Next::Head => HEAD,
                Next::Name(DIRECTORY, name) => *name,
                Next::Name(_, name) => name + COUNT,
                Next::Sum(_) => SUM,
                Next::Body(..) => unreachable!("handled above"),
                Next::Nothing if bytes.is_empty() => return Ok(()),
                Next::Nothing => return Err(invalid("a snapshot goes on after its end")),
            };
            let n = (wanted - self.held.len()).min(bytes.len());
            let (part, rest) = bytes.split_at(n);
            self.held.extend_from_slice(part);
            bytes = rest;
            if self.held.len() < wanted {
                return Ok(());
            }
            let held = std::mem::take(&mut self.held);
            self.next = self.step(&held)?;
        }
    }

    fn step(&mut self, held: &[u8]) -> io::Result<Next> {
        match std::mem::replace(&mut self.next, Next::Nothing) {
            Next::Magic if held == MAGIC => Ok(Next::Head),
            Next::Magic => Err(invalid("not a snapshot stream")),
            Next::Head => {
                let name = usize::from(u16::from_le_bytes([held[1], held[2]]));
                match held[0] {
                    END if name == 0 => Ok(Next::Name(END, 0)),
                    kind @ (DIRECTORY | FILE) => Ok(Next::Name(kind, name)),
                    _ => Err(invalid("unknown entry in a snapshot stream")),
                }
            }
            Next::Name(kind, name) => {
                let (name, number) = held.split_at(name);
                let number = || u64::from_le_bytes(number.try_into().expect("8 bytes"));
                if kind == END {
                    if number() != self.entries {
                        return Err(invalid("a snapshot stream lacks entries"));
                    }
                    return Ok(Next::Nothing);
                }
                self.entries += 1;
                let path = self.image.join(checked(name, kind)?);
                if kind == DIRECTORY {
                    sparq_lws_core::store::embedded::owner_only_dirs().create(path)?;
                    return Ok(Next::Head);
                }
                Ok(Next::Body(File::create_new(path)?, number(), Sha256::new()))
            }
            Next::Sum(sum) => {
                if sum.finalize()[..] != *held {
                    return Err(invalid("checksum mismatch in a snapshot stream"));
                }
                Ok(Next::Head)
            }
            Next::Body(..) | Next::Nothing => unreachable!("no header expected"),
        }
    }
}

/// The name of an entry, if it stays inside a snapshot directory on every system.
fn checked(name: &[u8], kind: u8) -> io::Result<&str> {
    let plain = |part: &str| {
        !part.bytes().all(|b| b == b'.')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    std::str::from_utf8(name)
        .ok()
        .filter(|name| match name.split_once('/') {
            Some((part, below)) => part == INDEX && below.split('/').all(plain),
            None => PARTS.contains(name) && (*name == INDEX) == (kind == DIRECTORY),
        })
        .ok_or_else(|| invalid("unexpected name in a snapshot stream"))
}

#[cfg(test)]
#[path = "image_stream_tests.rs"]
mod tests;
