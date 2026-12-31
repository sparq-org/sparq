//! Folds the logs of a serving index into it, one named graph at a time.
//!
//! Every update of a resource is logged in that resource's named graph, so the logs grow with
//! the writes and only a compaction empties them. A whole compaction rewrites the index, and
//! every request waits for it. A running server folds single graphs instead: each fold is one
//! job on the index actor, with a pause after it for the requests that queued up. The whole
//! compaction is left to the shutdown.

use std::future::Future;
use std::io;
use std::path::Path;
use std::time::Duration;

use sparq_lws_core::store::{EmbeddedSparqClient, SparqClient};
use tokio::time::Instant;

const CHECK_INTERVAL: Duration = Duration::from_secs(60);
const CHECK_MAX_DELAY: Duration = Duration::from_secs(3600);

/// A smaller log is neither folded nor counted: a fold writes several files, which take more
/// room than this.
const SMALLEST_LOG: u64 = 4 * 1024;

/// How many times as long as a fold took the index is left to the requests after it.
const PAUSE: u32 = 4;

/// Space to leave free on top of the copy a fold makes, for what else writes to the volume.
const MARGIN: u64 = 64 * 1024 * 1024;

/// How many of the graphs that kept their logs a warning names.
const NAMED_FAILURES: usize = 3;

/// `None` for what is not there: checkpoints, swaps and drops go on while the index is walked.
fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

/// The logs of an index that are large enough to count.
#[derive(Debug, Default, PartialEq)]
struct Logs {
    /// The size of the default graph's log.
    root: u64,
    /// The size and slot of each named graph's log, largest first.
    named: Vec<(u64, u32)>,
}

impl Logs {
    fn read(index: &Path) -> io::Result<Self> {
        let counted = |graph: &Path| -> io::Result<Option<u64>> {
            let log = present(std::fs::metadata(graph.join("wal.log")))?;
            Ok(log
                .map(|log| log.len())
                .filter(|&bytes| bytes >= SMALLEST_LOG))
        };
        let mut named = Vec::new();
        for entry in present(std::fs::read_dir(index.join("named")))?
            .into_iter()
            .flatten()
        {
            let Some(entry) = present(entry)? else {
                continue;
            };
            // Swaps have their staging directories and lock files beside the slots.
            let slot = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok());
            let Some(slot) = slot else {
                continue;
            };
            if let Some(bytes) = counted(&entry.path())? {
                named.push((bytes, slot));
            }
        }
        named.sort_unstable_by(|a, b| b.cmp(a));
        Ok(Self {
            root: counted(index)?.unwrap_or(0),
            named,
        })
    }

    fn total(&self) -> u64 {
        self.root + self.named.iter().map(|(bytes, _)| bytes).sum::<u64>()
    }
}

/// The space the files below `dir` take.
fn tree_bytes(dir: &Path) -> io::Result<u64> {
    let mut total = 0;
    for entry in present(std::fs::read_dir(dir))?.into_iter().flatten() {
        let Some(entry) = present(entry)? else {
            continue;
        };
        let Some(meta) = present(entry.metadata())? else {
            continue;
        };
        // Small files take far more blocks than bytes.
        #[cfg(unix)]
        let blocks = std::os::unix::fs::MetadataExt::blocks(&meta) * 512;
        #[cfg(not(unix))]
        let blocks = 0;
        total += meta.len().max(blocks);
        if meta.is_dir() {
            total += tree_bytes(&entry.path())?;
        }
    }
    Ok(total)
}

/// Bytes this process may still write in `dir`, or `None` when the platform cannot say.
fn available(dir: &Path) -> Option<u64> {
    #[cfg(any(unix, windows))]
    return fs4::available_space(dir).ok();
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

/// Why a graph kept its log.
struct Kept {
    reason: String,
    /// The index serves nothing more, so no other graph can be folded either.
    stopped: bool,
}

/// How a round went.
#[derive(Debug, Default, PartialEq)]
struct Round {
    folded: usize,
    kept: usize,
    /// Why the first of the graphs that kept their logs did.
    reasons: Vec<String>,
}

impl Round {
    /// Calls `fold` with one slot at a time, that with the largest log first, until the logs left
    /// are under half of `threshold`: the next round is then some time away. A graph that keeps
    /// its log does not hold up the others.
    async fn run<F>(logs: &Logs, threshold: u64, mut fold: impl FnMut(u32) -> F) -> Self
    where
        F: Future<Output = Result<bool, Kept>>,
    {
        let mut round = Self::default();
        let mut left = logs.total();
        let mut pause = Duration::ZERO;
        for &(bytes, slot) in &logs.named {
            if left.saturating_mul(2) < threshold {
                break;
            }
            tokio::time::sleep(pause).await;
            let started = Instant::now();
            let folded = fold(slot).await;
            pause = started.elapsed() * PAUSE;
            match folded {
                // `false`: the graph was dropped, or its log emptied, after the walk.
                Ok(folded) => {
                    left -= bytes;
                    round.folded += usize::from(folded);
                }
                Err(Kept { reason, stopped }) => {
                    round.kept += 1;
                    if round.reasons.len() < NAMED_FAILURES {
                        round.reasons.push(format!("named/{slot}: {reason}"));
                    }
                    if stopped {
                        break;
                    }
                }
            }
        }
        round
    }

    /// What to warn of: the graphs that kept their logs, and `root`, the size of the default
    /// graph's log, when that alone reaches the threshold.
    fn outcome(self, root: Option<u64>) -> Result<(), String> {
        let mut warnings = Vec::new();
        if self.kept > 0 {
            let mut reasons = self.reasons.join("; ");
            if self.kept > self.reasons.len() {
                reasons.push_str(&format!("; and {} more", self.kept - self.reasons.len()));
            }
            warnings.push(format!("{} graph(s) kept their logs: {reasons}", self.kept));
        }
        if let Some(bytes) = root {
            warnings.push(format!(
                "the default graph's log of {bytes} bytes waits for the next shutdown: it can \
                 only be folded with the whole index"
            ));
        }
        match warnings.is_empty() {
            true => Ok(()),
            false => Err(format!("incomplete: {}", warnings.join("; "))),
        }
    }
}

/// Folds one graph if the volume has room for the copy it makes.
async fn fold(
    client: &EmbeddedSparqClient,
    index: &Path,
    slot: u32,
    available: fn(&Path) -> Option<u64>,
) -> Result<bool, Kept> {
    let index = index.to_owned();
    let space = tokio::task::spawn_blocking(move || {
        let size = tree_bytes(&index.join("named").join(slot.to_string()))?;
        Ok((size + size / 4 + MARGIN, available(&index)))
    });
    let kept = |reason| Kept {
        reason,
        stopped: false,
    };
    let (needed, free) = space
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)))
        .map_err(|error| kept(format!("size check failed: {error}")))?;
    if let Some(free) = free.filter(|&free| free < needed) {
        return Err(kept(format!(
            "its copy needs {needed} bytes free on the volume, which has {free}"
        )));
    }
    client.compact_graph(slot).await.map_err(|error| Kept {
        reason: error.to_string(),
        stopped: client.lifecycle().has_stopped(),
    })
}

/// Folds the largest logs below `index` once they add up to `threshold` bytes.
pub(super) async fn check(
    client: &EmbeddedSparqClient,
    index: &Path,
    threshold: u64,
    available: fn(&Path) -> Option<u64>,
) -> Result<(), String> {
    let walked = index.to_owned();
    let logs = tokio::task::spawn_blocking(move || Logs::read(&walked))
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)))
        .map_err(|error| format!("failed: the logs could not be measured: {error}"))?;
    let bytes = logs.total();
    if bytes < threshold {
        return Ok(());
    }
    let mut round = Round::default();
    if !logs.named.is_empty() {
        eprintln!(
            "  STORAGE: WAL compaction started: {} graph(s), {bytes} bytes of logs",
            logs.named.len()
        );
        let started = Instant::now();
        round = Round::run(&logs, threshold, |slot| {
            fold(client, index, slot, available)
        })
        .await;
        eprintln!(
            "  STORAGE: WAL compaction complete: folded {} graph(s) in {:.1} seconds",
            round.folded,
            started.elapsed().as_secs_f64()
        );
    }
    round.outcome(Some(logs.root).filter(|&root| root >= threshold))
}

/// Runs `check` at a steady interval, waiting twice as long after each failure in a row.
async fn repeat<F>(mut check: impl FnMut() -> F) -> std::convert::Infallible
where
    F: Future<Output = Result<(), String>>,
{
    let mut delay = CHECK_INTERVAL;
    loop {
        tokio::time::sleep(delay).await;
        delay = match check().await {
            Ok(()) => CHECK_INTERVAL,
            Err(reason) => {
                let next = (delay * 2).min(CHECK_MAX_DELAY);
                eprintln!(
                    "  STORAGE: WARNING: WAL compaction {reason}; next check in {} seconds",
                    next.as_secs()
                );
                next
            }
        };
    }
}

/// Keeps the logs of the index that `client` serves from `index` under `threshold` bytes.
/// Dropping this ends a round between two folds: a fold already begun ends on the index actor.
pub(super) async fn watch(
    client: &EmbeddedSparqClient,
    index: &Path,
    threshold: u64,
) -> std::convert::Infallible {
    repeat(|| check(client, index, threshold, available)).await
}

#[cfg(all(test, feature = "blob-fs"))]
#[path = "wal_compaction_tests.rs"]
mod tests;
