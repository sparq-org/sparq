//! Test-only stable log images. Unsynced tails may persist independently per file.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Images {
    // Each image records the synced byte range 0..bytes.len(); log syncs cover the whole file.
    stable: BTreeMap<PathBuf, Vec<u8>>,
    syncs: usize,
}
thread_local! {
    static IMAGES: RefCell<Option<Images>> = const { RefCell::new(None) };
}

fn tracked_log(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|s| s.to_str()),
        Some("wal.log" | "txn.log")
    ) || (cfg!(feature = "log-shipping") && path.extension().is_some_and(|ext| ext == "seg"))
}

pub(super) fn synced(path: &Path) {
    IMAGES.with(|images| {
        if let Some(images) = images.borrow_mut().as_mut() {
            if tracked_log(path) {
                images
                    .stable
                    .insert(path.to_path_buf(), std::fs::read(path).unwrap());
            }
            images.syncs += 1;
        }
    });
}

/// The directory `from` is now `to`: its logs moved with it, what was at `to` before is gone.
pub(super) fn renamed(from: &Path, to: &Path) {
    if !to.is_dir() {
        return;
    }
    IMAGES.with(|images| {
        if let Some(images) = images.borrow_mut().as_mut() {
            images.stable = std::mem::take(&mut images.stable)
                .into_iter()
                .filter(|(path, _)| !path.starts_with(to))
                .map(|(path, bytes)| match path.strip_prefix(from) {
                    Ok(rest) => (to.join(rest), bytes),
                    Err(_) => (path, bytes),
                })
                .collect();
        }
    });
}

#[cfg(test)]
pub(super) fn start(root: &Path) {
    fn visit(root: &Path, images: &mut Images) {
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                visit(&entry.path(), images);
            } else if tracked_log(&entry.path()) {
                images
                    .stable
                    .insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut images = Images::default();
    visit(root, &mut images);
    IMAGES.with(|state| *state.borrow_mut() = Some(images));
}

pub(super) fn syncs() -> usize {
    IMAGES.with(|state| state.borrow().as_ref().unwrap().syncs)
}

pub(super) fn synced_len(path: &Path) -> Option<usize> {
    IMAGES.with(|state| {
        state
            .borrow()
            .as_ref()
            .and_then(|images| images.stable.get(path).map(Vec::len))
    })
}

/// Whether this thread records what is synced.
#[cfg(feature = "parallel")]
pub(super) fn is_recording() -> bool {
    IMAGES.with(|images| images.borrow().is_some())
}

pub(super) fn stop() {
    IMAGES.with(|state| *state.borrow_mut() = None);
}

pub(super) fn crash(root: &Path, mut seed: u64) {
    fn logs(root: &Path, paths: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                logs(&entry.path(), paths);
            } else if tracked_log(&entry.path()) {
                paths.push(entry.path());
            }
        }
    }
    let images = IMAGES.with(|state| state.borrow_mut().take().unwrap());
    let mut paths = Vec::new();
    logs(root, &mut paths);
    // The seed advances per file, so a listing order would make the outcome depend on the filesystem.
    paths.sort();
    for path in paths {
        let stable = images.stable.get(&path).map(Vec::as_slice).unwrap_or(&[]);
        let bytes = std::fs::read(&path).unwrap();
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        // A ship segment can tear at any byte, including within its header.
        if path.extension().is_some_and(|ext| ext == "seg") {
            let keep =
                stable.len() + seed as usize % (bytes.len().saturating_sub(stable.len()) + 1);
            std::fs::write(
                path,
                if keep <= bytes.len() {
                    &bytes[..keep]
                } else {
                    stable
                },
            )
            .unwrap();
            continue;
        }
        let mut boundaries = vec![stable.len()];
        let mut end = stable.len();
        while end + 12 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[end + 8..end + 12].try_into().unwrap()) as usize;
            end += 24 + len;
            if end <= bytes.len() {
                boundaries.push(end);
            }
        }
        let keep = boundaries[seed as usize % boundaries.len()];
        let mut persisted = stable.to_vec();
        if keep > stable.len() {
            persisted.extend_from_slice(&bytes[stable.len()..keep]);
        }
        std::fs::write(path, persisted).unwrap();
    }
}
