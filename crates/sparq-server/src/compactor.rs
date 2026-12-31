//! Compacts the `--persist` store in the background, so that its log doesn't grow without bound.
//!
//! The writer thread has the store, and commits go on while a thread of the [`Compactor`] writes
//! the new base: the writer only starts the compaction and puts the finished base in place.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use sparq_core::{Compaction, StoreSize, WrittenCompaction};

/// A compaction writes the whole store anew, so it waits for logs of this part of its size.
const PART_OF_BASE: u64 = 4;

/// How many changes a graph that is served from the files of the store holds in memory at most
/// before they go into the files: every commit copies them.
const MAX_PENDING: usize = if cfg!(test) { 100 } else { 1 << 20 };

/// How often the thread looks at the logs.
const INTERVAL: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 60_000 });

/// The thread spends at most one part in this many on looking, however many graphs there are.
const REST: u32 = 100;

/// How many intervals pass after a compaction that failed.
const PAUSE: u32 = 60;

/// What the writer thread is asked to do to the store on disk.
pub(crate) enum StoreTask {
    /// Remove everything that is no longer in the store, for `/admin/compact`.
    Vacuum,
    Begin,
    Finish(Box<WrittenCompaction>),
}

/// The way of a [`StoreTask`] to the writer thread, whose maintenance requests carry nothing.
#[derive(Default)]
pub(crate) struct StoreTasks {
    /// Held by whoever rewrites the store, from beginning to end.
    turn: Mutex<()>,
    task: Mutex<Option<StoreTask>>,
    begun: Mutex<Option<Compaction>>,
    /// Whether something was committed since the thread last looked.
    pub(crate) changed: AtomicBool,
    /// Whether the store is so large that it is served from its files. If not, the server folds
    /// the changes that it holds in memory into indexes in memory, and serves those.
    in_files: AtomicBool,
    /// The changes that the served graph holds in memory if the store is `in_files`.
    pending: AtomicUsize,
}

impl StoreTasks {
    /// Waits until no one else rewrites the store.
    pub(crate) fn turn(&self) -> Turn<'_> {
        Turn { tasks: self, _turn: lock(&self.turn) }
    }

    /// What the writer is to do now.
    pub(crate) fn take(&self) -> StoreTask {
        lock(&self.task).take().unwrap_or(StoreTask::Vacuum)
    }

    pub(crate) fn in_files(&self) -> bool {
        self.in_files.load(Ordering::Relaxed)
    }

    fn set_in_files(&self, in_files: bool) {
        self.in_files.store(in_files, Ordering::Relaxed);
    }

    /// Decides whether the store in `dir`, whose files are being served, stays in them, as it
    /// does from a size of `in_files` on.
    pub(crate) fn look_at(&self, dir: &Path, in_files: u64) -> Result<(), String> {
        let size = StoreSize::of(dir).map_err(|e| format!("the size of {}: {e}", dir.display()))?;
        self.set_in_files(size.base >= in_files);
        Ok(())
    }

    /// The writer reports what the served graph now holds in memory.
    pub(crate) fn set_pending(&self, changes: usize) {
        self.pending.store(changes, Ordering::Relaxed);
    }

    /// The writer's answer to [`StoreTask::Begin`].
    pub(crate) fn begun(&self, compaction: Option<Compaction>) {
        *lock(&self.begun) = compaction;
    }
}

/// The right to rewrite the store.
pub(crate) struct Turn<'a> {
    tasks: &'a StoreTasks,
    _turn: MutexGuard<'a, ()>,
}

impl Turn<'_> {
    /// Has `maintain`, which asks the writer for maintenance and waits for it, do `task`.
    pub(crate) fn run<R>(&self, task: StoreTask, maintain: impl FnOnce() -> R) -> R {
        *lock(&self.tasks.task) = Some(task);
        let answer = maintain();
        // Still there if the writer is gone.
        lock(&self.tasks.task).take();
        answer
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the writer thread for maintenance.
pub(crate) trait Maintain: Send + Sync + 'static {
    fn run_maintenance(&self) -> Result<(), String>;
}

/// Ends its thread when dropped. A base that the thread is writing then is of no use: the next
/// open or compaction of the store removes it.
pub(crate) struct Compactor {
    _running: mpsc::Sender<()>,
}

impl Compactor {
    /// Compacts the store in `dir` whenever its logs have at least `bytes`, and a quarter of the
    /// size of the rest. From a size of `in_files` on it is served from its files, and also
    /// compacted when there are many changes in memory.
    pub(crate) fn spawn<W: Maintain>(
        dir: PathBuf,
        bytes: u64,
        in_files: u64,
        writer: Weak<W>,
        tasks: Arc<StoreTasks>,
    ) -> std::io::Result<Self> {
        let (running, ended) = mpsc::channel();
        // The logs may be long from before this start.
        tasks.changed.store(true, Ordering::Relaxed);
        std::thread::Builder::new().name("sparq-compactor".to_owned()).spawn(move || {
            let mut wait = INTERVAL;
            while ended.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                wait = INTERVAL;
                if !tasks.changed.swap(false, Ordering::Acquire) {
                    continue;
                }
                let started = Instant::now();
                let size = StoreSize::of(&dir).map_err(|e| e.to_string());
                let pending = tasks.pending.load(Ordering::Relaxed);
                let compacted = match size.and_then(|size| due(&size, bytes, pending)) {
                    Ok(false) => {
                        wait = INTERVAL.max(started.elapsed() * REST);
                        continue;
                    }
                    Ok(true) => compact(&writer, &tasks, in_files),
                    Err(e) => Err(e),
                };
                match compacted {
                    Ok(()) => tracing::info!(
                        target: "sparq_server",
                        seconds = started.elapsed().as_secs(),
                        "compacted the --persist store"
                    ),
                    Err(e) => {
                        tracing::warn!(
                            target: "sparq_server",
                            detail = %e,
                            "the --persist store was not compacted, and keeps its log"
                        );
                        tasks.changed.store(true, Ordering::Relaxed);
                        wait = INTERVAL * PAUSE;
                    }
                }
            }
        })?;
        Ok(Self { _running: running })
    }
}

/// Whether the logs are long enough, or enough changes are in memory. An error if the new base
/// would take the space that updates need.
fn due(size: &StoreSize, bytes: u64, pending: usize) -> Result<bool, String> {
    if size.logs < bytes.max(size.base / PART_OF_BASE) && pending < MAX_PENDING {
        return Ok(false);
    }
    match size.free {
        Some(free) if free < size.needed() => {
            Err(format!("the volume has {free} bytes left, and the new files can take {}", size.needed()))
        }
        _ => Ok(true),
    }
}

fn compact<W: Maintain>(writer: &Weak<W>, tasks: &StoreTasks, in_files: u64) -> Result<(), String> {
    let turn = tasks.turn();
    // The writer must be able to end while the base is written.
    let run = |task| match writer.upgrade() {
        Some(writer) => turn.run(task, || writer.run_maintenance()),
        None => Err("the server is shutting down".to_owned()),
    };
    run(StoreTask::Begin)?;
    let Some(begun) = lock(&tasks.begun).take() else {
        return Ok(()); // nothing was pending
    };
    // A store that is served from its files may not fit into memory.
    let begun = if tasks.in_files() {
        Ok(begun)
    } else {
        begun.without_unused_terms()
    };
    let written = begun
        .and_then(Compaction::write)
        .map_err(|e| e.to_string())?;
    let size = written.size().map_err(|e| e.to_string())?;
    let before = tasks.in_files();
    tasks.set_in_files(size.base >= in_files);
    run(StoreTask::Finish(Box::new(written))).inspect_err(|_| tasks.set_in_files(before))
}

#[cfg(test)]
#[path = "compactor_tests.rs"]
mod tests;
