//! Where a client keeps what has to survive a restart.
//!
//! A store holds the sealed commits, exactly as they travel, and one record with
//! the branch and the client's replica id. It never sees a key, a quad or a
//! query, but the records of the client's own commits say which ones they are.

use std::collections::BTreeMap;
use std::future::{ready, Future};
use std::io;
use std::pin::Pin;

/// Named records. The names a client uses are short and consist of ASCII letters,
/// digits and `-`.
pub trait Store {
    /// The names of all records, in any order.
    fn names(&self) -> io::Result<Vec<String>>;

    /// Read one record.
    fn read(&self, name: &str) -> io::Result<Vec<u8>>;

    /// Create or replace a record as a whole: a reader, also after a crash, finds
    /// the old bytes or the new ones. With `durable`, the new ones are on disk on
    /// return. Without it a crash may damage the record, and the client then
    /// fetches it again.
    fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()>;

    /// Remove a record, if there is one. It may come back after a crash, but not without the
    /// `durable` writes before it.
    fn remove(&mut self, name: &str) -> io::Result<()>;

    /// For a store that cannot wait in [`Self::write`], such as a database in a browser.
    /// It has to read back what it was told to write, write to the disk in the same order,
    /// and be done here once all `durable` writes so far are on disk. When one fails, this
    /// and all later writes have to fail, too.
    fn persisted(&self) -> Pin<Box<dyn Future<Output = io::Result<()>>>> {
        Box::pin(ready(Ok(())))
    }
}

impl<S: Store + ?Sized> Store for &mut S {
    fn names(&self) -> io::Result<Vec<String>> {
        (**self).names()
    }
    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        (**self).read(name)
    }
    fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
        (**self).write(name, bytes, durable)
    }
    fn remove(&mut self, name: &str) -> io::Result<()> {
        (**self).remove(name)
    }
    fn persisted(&self) -> Pin<Box<dyn Future<Output = io::Result<()>>>> {
        (**self).persisted()
    }
}

/// A store in memory: it lasts as long as the value.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore(BTreeMap<String, Vec<u8>>);

impl Store for MemoryStore {
    fn names(&self) -> io::Result<Vec<String>> {
        Ok(self.0.keys().cloned().collect())
    }
    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        self.0
            .get(name)
            .cloned()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
    fn write(&mut self, name: &str, bytes: &[u8], _durable: bool) -> io::Result<()> {
        self.0.insert(name.to_owned(), bytes.to_vec());
        Ok(())
    }
    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.0.remove(name);
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
pub use file::FileStore;

#[cfg(not(target_family = "wasm"))]
mod file {
    use super::Store;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, ErrorKind, Write};
    use std::path::{Path, PathBuf};

    const LOCK: &str = "lock";
    /// Of files that are being written. No record name contains a dot.
    const PARTIAL: &str = "partial.tmp";

    /// One file per record in a directory of its own, held under an exclusive
    /// lock.
    ///
    /// Do not copy a directory and use both copies: the two clients would give the
    /// same identity to different changes.
    #[derive(Debug)]
    pub struct FileStore {
        dir: PathBuf,
        /// Released by the operating system when the process ends.
        lock: File,
    }

    impl FileStore {
        /// Use `dir`, creating it if needed. [`ErrorKind::WouldBlock`] means that
        /// it is in use, here or in another process.
        pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
            let dir = dir.into();
            let parents = parents_of_new(&dir);
            fs::create_dir_all(&dir)?;
            for parent in parents {
                sync_dir(parent)?;
            }
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(LOCK))?;
            match fs4::FileExt::try_lock(&lock) {
                Ok(()) => Ok(FileStore { dir, lock }),
                Err(fs4::TryLockError::WouldBlock) => Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    format!("{} is in use by another client", dir.display()),
                )),
                Err(fs4::TryLockError::Error(e)) => Err(e),
            }
        }

        fn path(&self, name: &str) -> io::Result<PathBuf> {
            let ok = !name.is_empty()
                && name != LOCK
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if ok {
                Ok(self.dir.join(name))
            } else {
                Err(io::Error::new(ErrorKind::InvalidInput, "not a record name"))
            }
        }
    }

    impl Drop for FileStore {
        fn drop(&mut self) {
            // Closing alone would leave the lock with a child process that still
            // has the descriptor.
            let _ = fs4::FileExt::unlock(&self.lock);
        }
    }

    /// The directories that get a new entry when `dir` is created.
    fn parents_of_new(dir: &Path) -> Vec<&Path> {
        let new = dir.ancestors().take_while(|d| !d.is_dir());
        let parents = new.filter_map(Path::parent);
        parents
            .map(|p| match p.as_os_str().is_empty() {
                true => Path::new("."),
                false => p,
            })
            .collect()
    }

    /// Make a new entry or a renaming in `dir` durable.
    fn sync_dir(dir: &Path) -> io::Result<()> {
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    }

    impl Store for FileStore {
        fn names(&self) -> io::Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in fs::read_dir(&self.dir)? {
                // What is not a record name was not written as a record.
                if let Ok(name) = entry?.file_name().into_string() {
                    if self.path(&name).is_ok() {
                        names.push(name);
                    }
                }
            }
            Ok(names)
        }

        fn read(&self, name: &str) -> io::Result<Vec<u8>> {
            fs::read(self.path(name)?)
        }

        fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
            let (path, partial) = (self.path(name)?, self.dir.join(PARTIAL));
            let mut file = File::create(&partial)?;
            file.write_all(bytes)?;
            if durable {
                file.sync_all()?;
            }
            drop(file);
            fs::rename(&partial, &path)?;
            if durable {
                sync_dir(&self.dir)?;
            }
            Ok(())
        }

        fn remove(&mut self, name: &str) -> io::Result<()> {
            match fs::remove_file(self.path(name)?) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                done => done,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn records_survive_and_the_directory_is_exclusive() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("new");
            let mut a = FileStore::open(&dir).unwrap();
            a.write("own-1", b"old", true).unwrap();
            a.write("own-1", b"new", true).unwrap();
            a.write("commit-2", b"x", false).unwrap();
            let second = FileStore::open(&dir).unwrap_err();
            assert_eq!(second.kind(), ErrorKind::WouldBlock);
            drop(a);
            // As a crash in the middle of a write leaves it.
            fs::write(dir.join(PARTIAL), b"ha").unwrap();
            let mut a = FileStore::open(&dir).unwrap();
            let mut names = a.names().unwrap();
            names.sort();
            assert_eq!(names, ["commit-2", "own-1"]);
            assert_eq!(a.read("own-1").unwrap(), b"new");
            for _ in 0..2 {
                a.remove("own-1").unwrap();
                assert_eq!(a.names().unwrap(), ["commit-2"]);
            }
            assert!(a.remove(LOCK).is_err());
        }

        #[test]
        fn a_new_directory_is_made_durable_in_each_of_its_parents() {
            let tmp = tempfile::tempdir().unwrap();
            let (a, b, c) = (tmp.path(), tmp.path().join("b"), tmp.path().join("b/c"));
            assert_eq!(parents_of_new(&c), [&b, a]);
            assert!(parents_of_new(a).is_empty());
            let here = Path::new(".");
            let expected = [Path::new("no-such-dir"), here];
            assert_eq!(parents_of_new(Path::new("no-such-dir/x")), expected);
        }

        #[test]
        fn a_name_cannot_leave_the_directory() {
            let tmp = tempfile::tempdir().unwrap();
            let mut a = FileStore::open(tmp.path()).unwrap();
            for name in ["", "lock", "../x", "a/b", "partial.tmp"] {
                let e = a.write(name, b"", true).unwrap_err();
                assert_eq!(e.kind(), ErrorKind::InvalidInput, "{name:?}");
            }
        }
    }
}
