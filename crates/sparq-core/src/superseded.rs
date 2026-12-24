//! Removes the tree a directory swap replaced, on a thread of its own, so that the swap's
//! caller (and the writers it blocks) need not wait for it.
//!
//! The tree is already aside as the store's `compact-old` staging, with its record, before its
//! removal starts, and keeps both to the end ([`remove_staging_dir`](super::remove_staging_dir)).
//! So a process killed part-way leaves what any interrupted swap leaves, and the next writable
//! open removes it. Until the removal ends:
//!
//! - its thread holds the store's lock, so no other holder opens the store, recovers it or
//!   swaps it, even once the graph and every view of it are gone;
//! - the tree state of the graph holds the thread ([`Removal`]): the next swap of the store
//!   waits for it before it looks at the staging paths, and so does dropping the graph.
//!
//! Nothing else uses the replaced tree. Maps of it (a fork's, a snapshot's) stay valid on Unix
//! once their files are unlinked. On Windows a mapped file cannot be removed and its directory
//! cannot be renamed, so a swap with such maps has failed before this point; the removal runs on
//! the calling thread there, and wherever no thread can be started (wasm).

use std::sync::{Arc, Mutex, PoisonError};

/// A replaced tree, still to be removed. Dropped without that, it is left for the next swap or
/// writable open.
pub(super) struct Superseded {
    dir: std::path::PathBuf,
    /// The replaced tree's own inside lock, held until the tree is gone.
    _inside: Option<super::dir_lock::InsideLock>,
    /// The store's lock; `None` for a named graph's directory, which is inside its root's: a
    /// walk of the root must not meet a tree being removed, so that one goes at once.
    lock: Option<Arc<super::dir_lock::DirLock>>,
}

impl Superseded {
    pub(super) fn new(
        dir: std::path::PathBuf,
        inside: Option<super::dir_lock::InsideLock>,
        lock: Option<Arc<super::dir_lock::DirLock>>,
    ) -> Self {
        Self {
            dir,
            _inside: inside,
            lock,
        }
    }

    /// Removes the tree, then lets go of the locks. The swap is done, so a failure is not its
    /// failure: what is left is removed, or reported, by the next swap or writable open.
    fn remove(self) {
        super::remove_staging_dir(&self.dir).ok();
    }
}

/// The removal running for a graph tree, if any. Dropping this waits for it.
#[derive(Default)]
pub(super) struct Removal(Mutex<Option<Running>>);

struct Running {
    thread: std::thread::JoinHandle<()>,
    process: u32,
}

impl Removal {
    /// Removes `old`: in the background where that is safe, else before this returns.
    pub(super) fn start(&self, old: Superseded) {
        #[cfg(test)]
        let arm = super::fault::take_for_removal();
        #[cfg(test)]
        if super::fault_point("retire", &old.dir).is_err() {
            return;
        }
        if cfg!(windows) || old.lock.is_none() {
            #[cfg(test)]
            arm();
            return old.remove();
        }
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        join(&mut slot);
        let dir = old.dir.clone();
        let spawned = std::thread::Builder::new()
            .name("sparq-cleanup".to_owned())
            .spawn(move || {
                #[cfg(test)]
                arm();
                old.remove();
            });
        match spawned {
            Ok(thread) => {
                *slot = Some(Running {
                    thread,
                    process: std::process::id(),
                });
            }
            // The caller's graph still holds the store's lock.
            Err(_) => {
                super::remove_staging_dir(&dir).ok();
            }
        }
    }

    /// Waits for the running removal, if any.
    pub(super) fn wait(&self) {
        join(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        join(self.0.get_mut().unwrap_or_else(PoisonError::into_inner));
    }
}

fn join(slot: &mut Option<Running>) {
    if let Some(Running { thread, process }) = slot.take() {
        if process == std::process::id() {
            thread.join().ok();
        } else {
            // A child made by `fork()` has a copy of the handle but not the thread.
            std::mem::forget(thread);
        }
    }
}
