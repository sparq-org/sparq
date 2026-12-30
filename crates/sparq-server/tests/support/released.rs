use sparq_core::dir_lock::{DirLock, LockLocation};
use std::path::Path;
use std::time::{Duration, Instant};

/// Wait until nothing holds the store directory `dir`, as a reopen needs.
///
/// A server that has stopped can hold it a moment longer: the worker that streams an answer
/// refers to the store, and so to its lock, until it ends, and it sends the end of the answer
/// before that.
pub async fn released(dir: &Path) {
    let give_up = Instant::now() + Duration::from_secs(30);
    while let Err(e) = DirLock::acquire(LockLocation::sibling_of(dir).unwrap()) {
        assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock, "{e}");
        assert!(
            Instant::now() < give_up,
            "a stopped server still holds its store: {e}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
