//! Makes a staged base durable as one tree instead of file by file.
//!
//! A swap writes its new base into a staging directory that nothing reads until the renames
//! that publish it: a crash before then keeps the live directory, and the next open discards
//! the staging. The order in which the staged files reach the disk is therefore free, as long
//! as all of them, and every directory entry naming them, are there before the first publishing
//! rename. [`StagedSync::begin`] postpones the syncs below the staging directory on the calling
//! thread, and [`StagedSync::finish`] is the one barrier that replaces them.
//!
//! - Linux 5.8 or later, on ext4 or xfs: the contents of each file are handed to the disk as
//!   the file is finished ([`sync_contents`]), without waiting for them, and `syncfs(2)` waits
//!   for all of them at once. It also writes out the inodes and commits the journal (ext4) or
//!   forces the log (xfs) that holds the new directory entries. See below for which errors
//!   each of the two reports.
//! - Everywhere else (other filesystems, where `syncfs` may do less or drop errors; older
//!   kernels; other platforms): each file is synced through the descriptor that wrote it,
//!   before its rename within the staging, and each directory once, leaves first, by the
//!   barrier. On Windows a directory cannot be synced; `publish_rename` writes its moves
//!   through, as it does for every other file.
//!
//! The base of one named graph is always synced file by file: it is a handful of files, while
//! `syncfs` would wait for whatever else is being written to the filesystem, the logs of every
//! other graph included.
//!
//! # Which errors `syncfs` reports
//!
//! `syncfs` does not return what writing out the dirty pages returned. It returns the errors
//! the kernel recorded for the filesystem since the descriptor was opened, and only since 5.8.
//! The descriptor is therefore opened before the first staged file, so that an I/O error met
//! in the background, on an inode the kernel dropped since, still fails the barrier.
//!
//! ext4 does not record every error there. It allocates the blocks of a written file only when
//! the file is written out. When that fails (an unreadable or corrupt block bitmap) it drops
//! the pages, and the error goes to whoever asked for the write or is recorded for that file
//! alone: `fsync` returns it, while `syncfs` answers success for a file that has lost its
//! contents. So each file's write-out is started by `sync_file_range(2)`, on the descriptor that
//! wrote it. That allocates the blocks and returns either error as `fsync` would, and what is
//! left for `syncfs` is I/O, whose errors it does report. The same is done on xfs, though that
//! records failed allocations for the filesystem too.
//!
//! `syncfs` drops the result of the journal commit on kernels before 5.17. The staging directory
//! itself is synced after it, which a shut-down xfs answers with an error. An ext4 whose journal
//! was aborted may pass both, but then refuses the first publishing rename, so the live
//! directory stays in place there too.
//!
//! On xfs `syncfs` does not flush the write cache of a realtime device, as `fsync` does. A store
//! directory whose files inherit the realtime flag needs a device without a volatile cache.
//!
//! # What must go through `FreshFile`
//!
//! Every file with contents that is put in the staging directory must be written and committed
//! as a [`FreshFile`](super::FreshFile), which calls [`sync_contents`]. The file-by-file barrier
//! would leave any other file unsynced, and `syncfs` could lose its contents unreported. Test
//! builds check this in [`StagedSync::finish`].
//!
//! Files written on another thread, or outside the staging directory, are synced as usual.

use super::Role;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

struct Scope {
    root: PathBuf,
    whole_filesystem: bool,
}

/// The files that need no more syncing than the barrier's, on whichever thread they were
/// written: a builder's helper threads sync theirs at once.
#[cfg(test)]
static HANDLED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

#[cfg(test)]
fn handled() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<PathBuf>> {
    HANDLED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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

/// Makes the contents of `file`, about to be published at `path`, durable; or, where the
/// barrier waits for them, starts writing them out. Either way an error means that they may be
/// lost. Returns the step taken, for [`fault_point`](super::fault_point).
pub(super) fn sync_contents(file: &std::fs::File, path: &Path) -> std::io::Result<&'static str> {
    let step = if in_scope(path, |scope| scope.whole_filesystem) {
        start_writeback(file)?;
        "writeback-started"
    } else {
        file.sync_all()?;
        "file-synced"
    };
    #[cfg(test)]
    handled().insert(path.to_path_buf());
    Ok(step)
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
    /// was synced before. `role` is that of the store to be staged there.
    pub(super) fn begin(root: &Path, role: Role) -> std::io::Result<Self> {
        let filesystem = if role.is_root() {
            whole_filesystem(root)?
        } else {
            None
        };
        SCOPE.with(|scope| {
            let previous = scope.borrow_mut().replace(Scope {
                root: root.to_path_buf(),
                whole_filesystem: filesystem.is_some(),
            });
            debug_assert!(previous.is_none(), "one staged base per thread at a time");
        });
        #[cfg(test)]
        {
            // The staging path is reused from swap to swap: forget what an earlier one held.
            let mut handled = handled();
            handled.retain(|file| !file.starts_with(root));
            handled.extend(files_with_contents(root));
        }
        Ok(Self {
            root: root.to_path_buf(),
            filesystem,
        })
    }

    /// The barrier: once this returns `Ok`, the staging directory and everything below it are
    /// durable.
    pub(super) fn finish(self) -> std::io::Result<()> {
        let root = self.root.clone();
        #[cfg(test)]
        assert_all_handled(&root);
        let filesystem = self
            .filesystem
            .as_ref()
            .map(|filesystem| sync_filesystem(filesystem, &root));
        drop(self); // the directory syncs below are due now
        match filesystem {
            Some(synced) => {
                synced?;
                super::fsync_dir(&root) // see the module's notes on the journal commit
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
#[cfg(target_os = "linux")]
fn whole_filesystem(dir: &Path) -> std::io::Result<Option<std::fs::File>> {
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
    // A sandbox may filter either call. The kernel refuses a path-only descriptor with EBADF
    // without syncing anything, so any other answer means that the call never reached it. This
    // is asked before the first file: once a write-out has failed, its pages may be gone, and
    // an `fsync` in its place would succeed.
    let path_only = path_only(dir)?;
    let reached =
        |answer: std::io::Result<()>| answer.is_err_and(|e| e.raw_os_error() == Some(libc::EBADF));
    let available = reached(syncfs(&path_only)) && reached(start_writeback(&path_only));
    Ok(available.then_some(file))
}

/// A descriptor that only names `path`, on which nothing can be synced.
#[cfg(target_os = "linux")]
fn path_only(path: &Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    Ok(fd.into())
}

#[cfg(not(target_os = "linux"))]
fn whole_filesystem(_dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    Ok(None)
}

/// Whether `syncfs` on the kernel `release` returns writeback errors (Linux 5.8).
#[cfg(target_os = "linux")]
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

/// Waits for everything written to the filesystem `file` is on, staged below `root` or not.
fn sync_filesystem(file: &std::fs::File, root: &Path) -> std::io::Result<()> {
    syncfs(file)?;
    #[cfg(test)]
    {
        super::crash::synced(root);
        super::fault_point("filesystem-synced", root)?;
        observe_synced(root)?;
    }
    #[cfg(not(test))]
    let _ = root;
    Ok(())
}

#[cfg(target_os = "linux")]
fn syncfs(file: &std::fs::File) -> std::io::Result<()> {
    Ok(rustix::fs::syncfs(file)?)
}

/// Starts writing out all of `file` and returns the error of what precedes the I/O: allocating
/// its blocks. This does not wait for the I/O.
#[cfg(target_os = "linux")]
fn start_writeback(file: &std::fs::File) -> std::io::Result<()> {
    use libc::{SYNC_FILE_RANGE_WAIT_BEFORE as WAIT, SYNC_FILE_RANGE_WRITE as WRITE};
    // Pages already being written out are waited for first: the kernel would skip them, and with
    // them the blocks added to such a page since. A length of 0 is up to the end of the file.
    sync_file_range(file, 0, 0, WAIT | WRITE)?;
    // Some failures (no space for the last extent) are only recorded in the file. Waiting
    // returns what is recorded, and there is nothing to wait for this far into the file.
    sync_file_range(file, 1 << 40, 1, WAIT)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn sync_file_range(
    file: &std::fs::File,
    offset: i64,
    length: i64,
    flags: libc::c_uint,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the whole call, through the borrow of `file`; the other
    // arguments are plain integers and the kernel gets no pointer.
    match unsafe { libc::sync_file_range(file.as_raw_fd(), offset, length, flags) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
fn syncfs(_file: &std::fs::File) -> std::io::Result<()> {
    unreachable!("no descriptor is opened on this platform")
}

#[cfg(not(target_os = "linux"))]
fn start_writeback(_file: &std::fs::File) -> std::io::Result<()> {
    unreachable!("no descriptor is opened on this platform")
}

#[cfg(test)]
thread_local! {
    /// Which barrier a test asks for, whatever the filesystem of its temporary directory.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Reports the files and directories below `dir` that one `syncfs` covered to the
/// fault-injection plan, as the file-by-file barrier would have, so the same tests check the
/// order of either.
#[cfg(test)]
fn observe_synced(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            observe_synced(&entry.path())?;
            super::fault_point("dir-synced", &entry.path())?;
        } else {
            super::fault_point("file-synced", &entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
fn files_with_contents(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            files.extend(files_with_contents(&entry.path()));
        } else if entry.metadata().unwrap().len() > 0 {
            files.push(entry.path());
        }
    }
    files
}

/// Every staged file was there before, or written as a `FreshFile`: no barrier would sync it
/// otherwise.
#[cfg(test)]
fn assert_all_handled(root: &Path) {
    let files = files_with_contents(root);
    let handled = handled();
    for file in files {
        assert!(
            handled.contains(&file),
            "{} was staged but not written as a `FreshFile`",
            file.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sparq-staged-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    /// The check of [`StagedSync::finish`] sees a helper thread's files, and nothing of an
    /// earlier swap at the same path.
    #[test]
    fn only_files_written_as_fresh_files_pass_the_check() {
        let dir = scratch("handled");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file");
        let sync = StagedSync::begin(&dir, Role::Root).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut fresh = crate::FreshFile::create(&file).unwrap();
                std::io::Write::write_all(&mut fresh, b"contents").unwrap();
                fresh.commit().unwrap();
            });
        });
        sync.finish().unwrap();
        std::fs::remove_file(&file).unwrap();
        let sync = StagedSync::begin(&dir, Role::Root).unwrap();
        std::fs::write(&file, b"contents").unwrap();
        let unsynced = std::panic::AssertUnwindSafe(|| sync.finish());
        assert!(std::panic::catch_unwind(unsynced).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_kernels_that_report_writeback_errors_use_syncfs() {
        for release in ["5.8.0", "5.10.0-28-amd64", "6.1", "6.18.44-custom", "10.0"] {
            assert!(reports_writeback_errors(release.as_bytes()), "{release}");
        }
        for release in ["4.4.0", "4.19.112+", "5.7.19", "5", "", "unknown", "5.x"] {
            assert!(!reports_writeback_errors(release.as_bytes()), "{release}");
        }
    }

    /// Both calls reach the kernel and return what it answers: it refuses a path-only
    /// descriptor, and syncs a file.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_sync_calls_reach_the_kernel() {
        let dir = scratch("calls");
        let path = dir.join("f");
        std::fs::write(&path, "contents").unwrap();
        let refused = path_only(&path).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        // Outside a staging, and where `syncfs` is not enough, the file itself is synced.
        let each = sync_contents(&refused, &path).map(|_| ());
        FORCED.set(Some(true));
        let mut staged = StagedSync::begin(&dir, Role::Root).unwrap();
        FORCED.set(None);
        sync_contents(&file, &path).unwrap();
        let contents = sync_contents(&refused, &path).map(|_| ());
        staged.filesystem = Some(refused);
        for result in [each, contents, staged.finish()] {
            assert_eq!(
                result
                    .expect_err("answered without the kernel")
                    .raw_os_error(),
                Some(libc::EBADF)
            );
        }
        sync_filesystem(&file, &dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The type of the filesystem at `dir`, from the kernel's list of mounts.
    #[cfg(target_os = "linux")]
    fn mounted_type(dir: &Path) -> String {
        let dir = dir.canonicalize().unwrap();
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        mounts
            .lines()
            .filter_map(|line| {
                let (mount, filesystem) = line.split_once(" - ")?;
                let point = mount.split(' ').nth(4)?;
                dir.starts_with(point)
                    .then(|| (point.len(), filesystem.split(' ').next().unwrap()))
            })
            .max_by_key(|(depth, _)| *depth) // the last of equals: the mount on top
            .unwrap()
            .1
            .to_owned()
    }

    /// Without a forced barrier: `syncfs` on ext4 and xfs, and nowhere else.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_filesystem_type_decides_the_barrier() {
        let release = std::fs::read("/proc/sys/kernel/osrelease").unwrap();
        let scratch = scratch("choice");
        let source = Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in [&scratch, source, Path::new("/dev/shm"), Path::new("/proc")] {
            if !dir.is_dir() {
                continue;
            }
            let kind = mounted_type(dir);
            let whole = matches!(kind.as_str(), "ext4" | "ext3" | "ext2" | "xfs");
            assert_eq!(
                whole_filesystem(dir).unwrap().is_some(),
                whole && reports_writeback_errors(&release),
                "{} is on {kind}",
                dir.display()
            );
        }
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_staged_file_that_no_barrier_would_sync_is_caught() {
        for fresh in [true, false] {
            let dir = scratch(&format!("rule-{fresh}"));
            std::fs::write(dir.join("before"), "contents").unwrap();
            let staged = StagedSync::begin(&dir, Role::Root).unwrap();
            if fresh {
                super::super::write_fresh(&dir.join("f"), b"contents").unwrap();
            } else {
                std::fs::write(dir.join("f"), "contents").unwrap();
            }
            let finished =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| staged.finish()));
            assert_eq!(finished.is_ok_and(|synced| synced.is_ok()), fresh);
            assert!(!covers_dir(&dir));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
