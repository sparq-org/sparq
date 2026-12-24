//! Makes a staged base durable as one tree instead of file by file.
//!
//! A swap writes its new base into a staging directory that nothing reads until the renames
//! that publish it: a crash before then keeps the live directory, and the next open discards
//! the staging. The order in which the staged files reach the disk is therefore free, as long
//! as all of them, and every directory entry naming them, are there before the first publishing
//! rename. [`StagedSync::begin`] postpones the syncs below the staging directory on the calling
//! thread, and [`StagedSync::finish`] is the one barrier that replaces them.
//!
//! - Linux 5.8 or later, on ext4 or xfs: `syncfs(2)`. It writes out and waits for the data and
//!   inodes of the filesystem, then commits the journal (ext4) or forces the log (xfs) that
//!   holds the new directory entries, and flushes the device. Since 5.8 it reports each
//!   writeback error since its descriptor was opened, which is why the descriptor is opened
//!   before the first staged file: an error the kernel met in the background, on an inode it
//!   dropped since, still fails the barrier.
//! - Everywhere else (other filesystems, where `syncfs` may do less or drop errors; older
//!   kernels; other platforms): each file is synced through the descriptor that wrote it,
//!   before its rename within the staging, and each directory once, leaves first, by the
//!   barrier. On Windows a directory cannot be synced; `publish_rename` writes its moves
//!   through, as it does for every other file.
//!
//! Files written on another thread, or outside the staging directory, are synced as usual.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

struct Scope {
    root: PathBuf,
    whole_filesystem: bool,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

fn in_scope(path: &Path, matches: impl FnOnce(&Scope) -> bool) -> bool {
    SCOPE.with(|scope| {
        scope
            .borrow()
            .as_ref()
            .is_some_and(|scope| path.starts_with(&scope.root) && matches(scope))
    })
}

/// Whether the barrier covers the directory at `path`, or the tree below it, so that syncing
/// it now is redundant.
pub(super) fn covers_dir(path: &Path) -> bool {
    in_scope(path, |_| true)
}

/// Whether the barrier covers the contents of the file at `path` too.
pub(super) fn covers_file(path: &Path) -> bool {
    in_scope(path, |scope| scope.whole_filesystem)
}

/// The postponed syncs of one staging directory. Dropped without [`finish`](Self::finish), it
/// ends the postponement and syncs nothing: the staging must then not be published.
#[must_use = "the staged base is durable only once finished"]
pub(super) struct StagedSync {
    root: PathBuf,
    filesystem: Option<std::fs::File>,
}

impl StagedSync {
    /// Postpones the syncs below `root`, an existing directory with nothing in it yet but what
    /// was synced before.
    pub(super) fn begin(root: &Path) -> std::io::Result<Self> {
        let filesystem = whole_filesystem(root)?;
        SCOPE.with(|scope| {
            let previous = scope.borrow_mut().replace(Scope {
                root: root.to_path_buf(),
                whole_filesystem: filesystem.is_some(),
            });
            debug_assert!(previous.is_none(), "one staged base per thread at a time");
        });
        Ok(Self {
            root: root.to_path_buf(),
            filesystem,
        })
    }

    /// The barrier: once this returns `Ok`, everything below the staging directory is durable.
    pub(super) fn finish(self) -> std::io::Result<()> {
        let root = self.root.clone();
        let filesystem = self.filesystem.as_ref().map(sync_filesystem);
        drop(self); // the directory syncs below are due now
        match filesystem {
            Some(synced) => {
                synced?;
                #[cfg(test)]
                {
                    super::crash::synced(&root);
                    super::fault_point("filesystem-synced", &root)?;
                    observe_synced(&root)?;
                }
                Ok(())
            }
            None => sync_dirs(&root),
        }
    }
}

impl Drop for StagedSync {
    fn drop(&mut self) {
        SCOPE.with(|scope| scope.borrow_mut().take());
    }
}

/// Syncs the directories of a tree whose files are already synced, leaves first.
fn sync_dirs(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_dirs(&entry.path())?;
        }
    }
    super::fsync_dir(dir)
}

/// A descriptor on the filesystem holding `dir` when `syncfs` is a sufficient barrier there.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn whole_filesystem(dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    use rustix::fs::{Mode, OFlags};
    const EXT4: u64 = 0xEF53; // shared with ext2 and ext3, which the ext4 driver serves
    const XFS: u64 = 0x5846_5342;

    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced.then(|| std::fs::File::open(dir)).transpose();
    }
    if !reports_writeback_errors(rustix::system::uname().release().to_bytes()) {
        return Ok(None);
    }
    let file = std::fs::File::open(dir)?;
    let Ok(stat) = rustix::fs::fstatfs(&file) else {
        return Ok(None);
    };
    if !matches!(stat.f_type as u64, EXT4 | XFS) {
        return Ok(None);
    }
    // A sandbox may filter the call. The kernel refuses a path-only descriptor with EBADF
    // without syncing anything, so any other answer means the call never reached it.
    let path_only = rustix::fs::open(dir, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let available = rustix::fs::syncfs(&path_only) == Err(rustix::io::Errno::BADF);
    Ok(available.then_some(file))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn whole_filesystem(_dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    Ok(None)
}

/// Whether `syncfs` on the kernel `release` returns writeback errors (Linux 5.8).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn reports_writeback_errors(release: &[u8]) -> bool {
    let mut numbers = release.split(|b| !b.is_ascii_digit()).map(|digits| {
        std::str::from_utf8(digits)
            .ok()
            .and_then(|digits| digits.parse::<u32>().ok())
    });
    matches!(
        (numbers.next().flatten(), numbers.next().flatten()),
        (Some(major), Some(minor)) if (major, minor) >= (5, 8)
    )
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn sync_filesystem(file: &std::fs::File) -> std::io::Result<()> {
    Ok(rustix::fs::syncfs(file)?)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn sync_filesystem(_file: &std::fs::File) -> std::io::Result<()> {
    unreachable!("no descriptor is opened on this platform")
}

#[cfg(test)]
thread_local! {
    /// Which barrier a test asks for, whatever the filesystem of its temporary directory.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Reports every file and directory one `syncfs` covered to the fault-injection plan, as the
/// file-by-file barrier would have, so the same tests check the order of either.
#[cfg(test)]
fn observe_synced(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            observe_synced(&entry.path())?;
        } else {
            super::fault_point("file-synced", &entry.path())?;
        }
    }
    super::fault_point("dir-synced", dir)
}

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
#[test]
fn only_kernels_that_report_writeback_errors_use_syncfs() {
    for release in ["5.8.0", "5.10.0-28-amd64", "6.1", "6.18.44-custom", "10.0"] {
        assert!(reports_writeback_errors(release.as_bytes()), "{release}");
    }
    for release in ["4.4.0", "4.19.112+", "5.7.19", "5", "", "unknown", "5.x"] {
        assert!(!reports_writeback_errors(release.as_bytes()), "{release}");
    }
}
