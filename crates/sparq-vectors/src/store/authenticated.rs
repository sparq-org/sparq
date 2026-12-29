//! Keyed authentication of `.spqv` files (feature `authenticated`, issue #4421).
//!
//! The tag is **detached**: 32 raw bytes in `<file>.tag`, beside a `.spqv` that is not changed. So
//! a tagged store opens in every build that could open it before, an untagged one is unaffected,
//! and the plain open path neither reads the tag nor pays for it.
//!
//! The tag is a keyed BLAKE3 digest of the whole file: header, graph fingerprint, provenance,
//! metadata, vectors and index. The MAC key is derived from the caller's key under
//! [`KEY_CONTEXT`], so a tag made here is valid for no other use of the same key.

use super::{write_atomically, AlignedBytes, Backing, Bytes, VectorStore};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Names what a tag covers and how. A change to either needs a new context string.
const KEY_CONTEXT: &str = "sparq-vectors 2026-12-24 .spqv whole-file tag v1";
const TAG_LEN: usize = blake3::OUT_LEN;

fn tag_path(path: &Path) -> PathBuf {
    let mut tag = path.as_os_str().to_os_string();
    tag.push(".tag");
    PathBuf::from(tag)
}

fn tag_of(bytes: &[u8], key: &[u8; 32]) -> blake3::Hash {
    blake3::keyed_hash(&blake3::derive_key(KEY_CONTEXT, key), bytes)
}

fn verify(bytes: &[u8], key: &[u8; 32], tag: [u8; TAG_LEN], origin: &str) -> Result<(), String> {
    // `blake3::Hash` compares in constant time.
    if tag_of(bytes, key) == blake3::Hash::from_bytes(tag) {
        Ok(())
    } else {
        Err(format!(
            "{origin}: authentication failed (the store or its tag was altered, or the key is not \
             the one it was tagged with)"
        ))
    }
}

/// Reads exactly one tag; a shorter or longer file is an error.
fn read_tag(path: &Path) -> Result<[u8; TAG_LEN], String> {
    let mut bytes = Vec::with_capacity(TAG_LEN + 1);
    std::fs::File::open(path)
        .and_then(|file| file.take(TAG_LEN as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("authentication tag {}: {e}", path.display()))?;
    bytes.try_into().map_err(|_| {
        format!(
            "authentication tag {}: not {TAG_LEN} bytes long",
            path.display()
        )
    })
}

/// Reads a whole file into aligned owned memory, without mapping it. A length that cannot be
/// allocated and a file whose length changes during the read are errors.
fn read_store(path: &Path) -> Result<Bytes, String> {
    let read = || -> std::io::Result<AlignedBytes> {
        let mut file = std::fs::File::open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| std::io::ErrorKind::FileTooLarge)?;
        let mut words = Vec::new();
        words.try_reserve_exact(len.div_ceil(4))?;
        words.resize(len.div_ceil(4), 0u32);
        let mut bytes = AlignedBytes { words, len };
        file.read_exact(bytes.as_bytes_mut())?;
        if file.take(1).read_to_end(&mut Vec::new())? != 0 {
            return Err(std::io::Error::other("the file grew while it was read"));
        }
        Ok(bytes)
    };
    read()
        .map(Bytes::Owned)
        .map_err(|e| format!("read {}: {e}", path.display()))
}

impl VectorStore {
    /// Tags this finalized store under `key`: writes the 32-byte tag to `<store path>.tag`, which
    /// [`open_authenticated`](Self::open_authenticated) checks, and returns it for a caller that
    /// ships the bytes another way
    /// ([`open_from_bytes_authenticated`](Self::open_from_bytes_authenticated)).
    ///
    /// Call it on the handle that built the store (`finalize`, [`StreamingWriter`], an import or
    /// `compact`), once per build. The `.spqv` itself is not changed.
    ///
    /// **It vouches for the file as it is on disk now**, not as it was built: a finalized store is
    /// read back from its file. So build and tag where nobody else can write, and only then move the
    /// store and its tag to the storage you do not trust. Never call it on a store you did not build.
    ///
    /// Rebuilding a file in place leaves its old tag not matching, so
    /// [`open_authenticated`](Self::open_authenticated) refuses the store until it is tagged again,
    /// also after a crash between the two steps. Give each build of a store that is in use a new file
    /// name.
    ///
    /// Reads the whole file. Errors on a store not yet finalized, one opened from bytes (it has no
    /// path), and one with a pending delta (the tag covers the file, which the delta is not in).
    ///
    /// [`StreamingWriter`]: crate::StreamingWriter
    pub fn write_authentication_tag(&self, key: &[u8; 32]) -> Result<[u8; 32], String> {
        if cfg!(target_endian = "big") {
            // The backing is byte-swapped here, so its digest would not be the file's.
            return Err(".spqv writers do not support big-endian targets".into());
        }
        let Backing::Map(bytes) = &self.backing else {
            return Err("finalize the store before tagging it".into());
        };
        if self.path.as_os_str().is_empty() {
            return Err("a store opened from bytes has no path to write a tag beside".into());
        }
        #[cfg(feature = "delta")]
        if self.has_delta() {
            return Err("the store has a pending delta; `compact` it, then tag the result".into());
        }
        let tag = *tag_of(bytes, key).as_bytes();
        let path = tag_path(&self.path);
        write_atomically(&path, &tag).map_err(|e| format!("write {}: {e}", path.display()))?;
        Ok(tag)
    }

    /// Opens the `.spqv` at `path` only if `<path>.tag` authenticates every byte of it under `key`.
    /// A missing, malformed or wrong tag, a wrong `key`, and a file altered, truncated or extended
    /// in any way are all an `Err`, before anything in the file is parsed.
    ///
    /// **Cost.** Unlike [`open`](Self::open), this reads the whole file and holds it in memory
    /// rather than mapping it: what was checked is what is served, also when the file is changed
    /// afterwards. A file too large to allocate is an `Err`. One that just fits is read in full before
    /// it can be refused, so check its size first if whoever can write it might exhaust memory.
    ///
    /// **What it does not say.** Anyone holding `key` can write a tag, so it does not help against an
    /// author you do not trust, only against whoever can change a trusted author's file on its way.
    /// Nor does it say *which* store this is. Every store tagged under the same key opens:
    ///
    /// - an older build: use a new key to retire old files;
    /// - one for another graph: call [`check_graph`](Self::check_graph) as usual;
    /// - another one for the same graph, such as one from another embedding model with the same
    ///   dimension: `check_graph` accepts it, so call [`check_provenance`](Self::check_provenance)
    ///   or use a key for each store.
    ///
    /// Only the `.spqv` is covered, not a `.spqg` index or a `.spqd` delta beside it.
    pub fn open_authenticated<P: AsRef<Path>>(
        path: P,
        key: &[u8; 32],
    ) -> Result<VectorStore, String> {
        let path = path.as_ref();
        let origin = path.display().to_string();
        let tag = read_tag(&tag_path(path))?;
        let bytes = read_store(path)?;
        verify(&bytes, key, tag, &origin)?;
        Self::open_validated(bytes, path.to_path_buf(), &origin)
    }

    /// [`open_authenticated`](Self::open_authenticated) for a store held in memory (wasm, or bytes
    /// fetched by the caller), with the `tag`
    /// [`write_authentication_tag`](Self::write_authentication_tag) returned for it.
    pub fn open_from_bytes_authenticated(
        bytes: Vec<u8>,
        tag: &[u8; 32],
        key: &[u8; 32],
    ) -> Result<VectorStore, String> {
        verify(&bytes, key, *tag, "<bytes>")?;
        Self::open_from_bytes(bytes)
    }
}
