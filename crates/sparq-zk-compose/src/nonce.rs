//! Nonces of a verifier, and the stores that let each of them be used once.

use crate::types::FieldHex;
use sparq_zk::field::{field_from_hex_str, field_to_hex, Fr};
use std::collections::BTreeSet;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

/// A fresh field element that a verifier draws and sends before the proof is made. The proof
/// shows it as its first public input, and the verifier compares that with the value it sent,
/// so a proof for one nonce is no proof for another.
///
/// It is kept as a field element: two spellings of the same value are the same nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierNonce(pub(crate) Fr);

impl VerifierNonce {
    /// The nonce with this value, or `None` if the text is no field element. The caller has to
    /// draw it at random and never twice.
    pub fn from_hex(hex: &str) -> Option<Self> {
        field_from_hex_str(hex).map(VerifierNonce)
    }

    /// The nonce with this value, for a caller that draws field elements itself.
    pub fn from_field(f: Fr) -> Self {
        VerifierNonce(f)
    }

    /// The nonce as the text that stands for a public input.
    pub fn as_field_hex(&self) -> FieldHex {
        FieldHex(field_to_hex(&self.0))
    }

    /// The key of the nonce in a store, the same for each spelling.
    pub(crate) fn canonical_key(&self) -> String {
        field_to_hex(&self.0)
    }
}

/// The nonces that a verifier has already seen. It asks before it checks a proof, and refuses
/// the proof if the nonce is not fresh.
///
/// A verifier that can be restarted needs a store that survives this: [`FileSeenNonces`], or a
/// database of its own with a `UNIQUE` constraint or a compare-and-set. [`InMemorySeenNonces`]
/// forgets everything when the process ends and is for tests and single sessions only.
pub trait SeenNonces {
    /// Record `nonce` and return `true` if it was not recorded before. This must be one atomic
    /// step, so that of two verifiers at the same time only one sees the nonce as fresh. After
    /// any error the answer is `false`.
    fn record_fresh(&self, nonce: &VerifierNonce) -> bool;
}

/// [`SeenNonces`] in the memory of this process, for tests and single sessions.
///
/// **Not for a verifier that can be restarted:** the nonces are lost then, and a proof that was
/// refused as a repetition is accepted again. Use [`FileSeenNonces`] or a database.
#[derive(Debug, Default)]
pub struct InMemorySeenNonces {
    seen: std::sync::Mutex<BTreeSet<String>>,
}

impl InMemorySeenNonces {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SeenNonces for InMemorySeenNonces {
    fn record_fresh(&self, nonce: &VerifierNonce) -> bool {
        // After a panic in another thread the lock is poisoned: refuse.
        match self.seen.lock() {
            Ok(mut set) => set.insert(nonce.canonical_key()),
            Err(_) => false,
        }
    }
}

/// [`SeenNonces`] in a file, with one nonce in each line. They survive a restart.
///
/// Each call holds an exclusive `flock` while it reads the whole file, appends the nonce and
/// waits until it is on the disk. So processes that share the path cannot both see a nonce as
/// fresh. A lock that fails, a file that cannot be read or written and a poisoned mutex all
/// count as "not fresh".
///
/// Two limits: `flock` works on one host only, so verifiers on several hosts need a database.
/// And the file grows with each nonce and is read each time, which suits a moderate load.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct FileSeenNonces {
    /// Open as long as the store lives, because the lock belongs to the open file. The mutex
    /// keeps the threads of this process apart.
    file: std::sync::Mutex<std::fs::File>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSeenNonces {
    /// Open the file at `path`, or create it. The nonces in it count as seen.
    ///
    /// A verifier that gets an error here has no store and must stop. It must not go on with
    /// [`InMemorySeenNonces`].
    pub fn open<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path.as_ref())?;
        Ok(FileSeenNonces { file: std::sync::Mutex::new(file) })
    }

    /// Append `key` to the locked file and return `true`, or `false` if it is there already.
    fn record_locked(file: &mut std::fs::File, key: &str) -> std::io::Result<bool> {
        use std::io::{Read, Seek, SeekFrom, Write};
        file.seek(SeekFrom::Start(0))?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        if text.lines().any(|line| line == key) {
            return Ok(false);
        }
        // An append that broke off leaves a line without an end. Start a new one after it.
        let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        file.write_all(format!("{gap}{key}\n").as_bytes())?;
        // On the disk before the caller goes on, or a crash would make the nonce fresh again.
        file.sync_all()?;
        Ok(true)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SeenNonces for FileSeenNonces {
    fn record_fresh(&self, nonce: &VerifierNonce) -> bool {
        use std::os::unix::io::AsRawFd;

        let Ok(mut file) = self.file.lock() else {
            return false;
        };
        let fd = file.as_raw_fd();
        // SAFETY: `fd` belongs to `file`, which the guard keeps open until the end.
        if unsafe { libc::flock(fd, libc::LOCK_EX) } != 0 {
            return false;
        }
        let fresh = Self::record_locked(&mut file, &nonce.canonical_key()).unwrap_or(false);
        // SAFETY: the same open file, locked above.
        let _ = unsafe { libc::flock(fd, libc::LOCK_UN) };
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PADDED: &str = "0x000000000000000000000000000000000000000000000000000000000000002a";

    fn nonce(hex: &str) -> VerifierNonce {
        VerifierNonce::from_hex(hex).unwrap()
    }

    #[test]
    fn a_nonce_is_its_value() {
        assert_eq!(nonce("0x2a"), nonce(PADDED));
        assert_eq!(nonce("0x2a"), VerifierNonce::from_field(Fr::from(42u64)));
        assert_eq!(nonce("0x2a").as_field_hex().0, PADDED);
        assert!(VerifierNonce::from_hex("0xzz").is_none());
        assert!(VerifierNonce::from_hex("").is_none());
    }

    #[test]
    fn a_nonce_in_memory_is_fresh_once() {
        let store = InMemorySeenNonces::new();
        assert!(store.record_fresh(&nonce(PADDED)));
        assert!(!store.record_fresh(&nonce("0x2a")));
        assert!(!store.record_fresh(&nonce(PADDED)));
        assert!(store.record_fresh(&nonce("0x2b")));
    }

    #[test]
    fn a_nonce_in_a_file_is_fresh_once_also_after_a_restart() {
        let path = std::env::temp_dir().join(format!("sparq_seen_nonces_{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let store = FileSeenNonces::open(&path).unwrap();
            assert!(store.record_fresh(&nonce(PADDED)));
            assert!(!store.record_fresh(&nonce("0x2a")));
        }
        {
            let store = FileSeenNonces::open(&path).unwrap();
            assert!(!store.record_fresh(&nonce("0x2a")));
            assert!(store.record_fresh(&nonce("0x2b")));
        }
        assert!(!FileSeenNonces::open(&path).unwrap().record_fresh(&nonce("0x2b")));

        // The next nonce after a broken line has a line of its own.
        std::fs::write(&path, "0x0000").unwrap();
        let store = FileSeenNonces::open(&path).unwrap();
        assert!(store.record_fresh(&nonce("0x2c")));
        assert!(!store.record_fresh(&nonce("0x2c")));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn two_stores_on_one_file_see_a_nonce_as_fresh_once() {
        let path = std::env::temp_dir().join(format!("sparq_shared_nonces_{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let fresh: usize = std::thread::scope(|scope| {
            let visits: Vec<_> = (0..8)
                .map(|_| {
                    let store = FileSeenNonces::open(&path).unwrap();
                    scope.spawn(move || usize::from(store.record_fresh(&nonce("0x2a"))))
                })
                .collect();
            visits.into_iter().map(|visit| visit.join().unwrap()).sum()
        });
        assert_eq!(fresh, 1);
        std::fs::remove_file(&path).unwrap();
    }
}
