//! Get the writer's newest snapshot over its own route: to fill a new data directory at the
//! first start, and to go on when this replica is too far behind for the log.

use super::{
    client::{Failure, Writer},
    config,
    image::Unpack,
    invalid, StorageConfig, ENV_REPLICA_OF,
};
use crate::storage_runtime::write_format;
use sparq_core::{
    dir_lock::{DirLock, LockLocation},
    shipping::History,
    Graph,
};
use sparq_lws_core::store::{
    embedded::{owner_only_dirs, ReplicaAccess},
    EmbeddedSparqClient,
};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Beside the index, so that the finished copy can be renamed into place.
const INCOMING: &str = "incoming";
/// What only a directory that has been a writer holds. The rest is a copy of the writer's.
const WRITERS_OWN: [&str; 4] = ["ship", "snapshots", "blobs", "owner"];

/// Waits that get longer, for a writer that is away or has no snapshot yet.
struct Pause(Duration);

impl Pause {
    const FIRST: Duration = Duration::from_millis(100);
    const LONGEST: Duration = Duration::from_secs(10);

    fn new() -> Self {
        Self(Self::FIRST)
    }

    async fn wait(&mut self) {
        tokio::time::sleep(self.0).await;
        self.0 = (self.0 * 2).min(Self::LONGEST);
    }
}

/// A snapshot in `<data>/incoming`, removed when this is dropped.
struct Download {
    dir: PathBuf,
    image: PathBuf,
    /// Keeps a second process from using the same directory. An index lock cannot, because at
    /// a first start there is no index yet.
    _lock: DirLock,
}

impl Download {
    fn start(data: &Path) -> io::Result<Self> {
        let dir = data.join(INCOMING);
        let lock = DirLock::acquire(LockLocation::sibling_of(&dir)?)?;
        // Left by a stop during a download.
        match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        owner_only_dirs().create(&dir)?;
        let download = Self {
            image: dir.join("image"),
            dir,
            _lock: lock,
        };
        owner_only_dirs().create(&download.image)?;
        Ok(download)
    }
}

/// The directory of the snapshot itself.
impl AsRef<Path> for Download {
    fn as_ref(&self) -> &Path {
        &self.image
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.dir) {
            eprintln!("replica: cannot remove {}: {error}", self.dir.display());
        }
    }
}

const STORAGE: &str = "cannot store the writer's snapshot";
const INVALID: &str = "invalid snapshot from the writer";

fn storage(error: io::Error) -> &'static str {
    eprintln!("replica: {STORAGE}: {error}");
    match error.kind() {
        // A name twice, or one below a directory that was not sent.
        io::ErrorKind::InvalidData | io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => {
            INVALID
        }
        _ => STORAGE,
    }
}

const WAITING: &str = "waiting for a snapshot that the writer's log continues";
const LOADING: &str = "loading a snapshot from the writer";

/// Download the writer's newest snapshot. Waits as long as the writer is away or has none that
/// its log still continues, and goes on with an interrupted download where it stopped.
/// Passes to `state` what it is doing.
async fn fetch(
    writer: &Writer,
    data: &Path,
    state: impl Fn(&'static str),
) -> Result<Download, &'static str> {
    let mut pause = Pause::new();
    let mut told = "";
    let mut tell = |what: &'static str| {
        if std::mem::replace(&mut told, what) != what {
            eprintln!("replica: {what}");
        }
    };
    loop {
        let timestamp = match writer.latest_image().await {
            Ok(Some(timestamp)) => timestamp,
            Ok(None) => {
                state(WAITING);
                tell(WAITING);
                pause.wait().await;
                continue;
            }
            Err(Failure::Stop(reason)) => return Err(reason),
            Err(_) => {
                tell("waiting for the writer to answer");
                pause.wait().await;
                continue;
            }
        };
        let download = Download::start(data).map_err(storage)?;
        let mut unpack = Unpack::new(download.image.clone());
        state(LOADING);
        tell(LOADING);
        loop {
            let before = unpack.offset();
            let (rest, result) = receive(writer, &timestamp, unpack).await;
            unpack = rest;
            match result {
                Err(Failure::Stop(reason)) => return Err(reason),
                // Also when the connection broke after the last byte.
                _ if unpack.complete() => {
                    eprintln!("replica: loaded {} bytes", unpack.offset());
                    return Ok(download);
                }
                // Removed on the writer, or the log no longer reaches back to it.
                Err(Failure::Gone) => break,
                Ok(()) | Err(Failure::Retry | Failure::Timeout) => {}
            }
            if unpack.offset() > before {
                pause = Pause::new();
            }
            pause.wait().await;
        }
        drop(download);
        pause.wait().await;
    }
}

/// How much is collected before a blocking thread writes it.
const WRITE: usize = 1 << 20;

async fn receive(
    writer: &Writer,
    timestamp: &str,
    mut unpack: Unpack,
) -> (Unpack, Result<(), Failure>) {
    let mut reply = match writer.image(timestamp, unpack.offset()).await {
        Ok(reply) => reply,
        Err(failure) => return (unpack, Err(failure)),
    };
    loop {
        let mut bytes = Vec::new();
        let ended = loop {
            match reply.chunk().await {
                Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                Ok(None) => break Some(Ok(())),
                Err(error) => break Some(Err(error.into())),
            }
            if bytes.len() >= WRITE {
                break None;
            }
        };
        let written = tokio::task::spawn_blocking(move || {
            let result = unpack.push(&bytes);
            (unpack, result)
        });
        let (rest, result) = written.await.expect("the writing thread panicked");
        unpack = rest;
        if let Err(error) = result {
            return (unpack, Err(Failure::Stop(storage(error))));
        }
        if let Some(result) = ended {
            return (unpack, result);
        }
    }
}

/// What a running replica needs to go on from a newer snapshot.
pub(super) struct Refresh {
    pub data: PathBuf,
    pub encrypted: bool,
    pub blob_url: Option<String>,
}

impl Refresh {
    /// Replace the content of the running replica with the writer's newest snapshot. Requests
    /// wait or are refused meanwhile. The bodies are not looked up as at a first start,
    /// because this process already reads them from the same object store.
    pub(super) async fn run(
        &self,
        writer: &Writer,
        index: &EmbeddedSparqClient,
        access: &ReplicaAccess,
        state: impl Fn(&'static str),
    ) -> Result<History, &'static str> {
        let download = fetch(writer, &self.data, state).await?;
        let (encrypted, url) = (self.encrypted, self.blob_url.clone());
        let download = tokio::task::spawn_blocking(move || {
            config::format(&download.image, encrypted, url.as_deref())?;
            EmbeddedSparqClient::open_shipping_image(&download.image)?;
            Ok(download)
        })
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)))
        .map_err(|error| {
            eprintln!("replica: the downloaded snapshot: {error}");
            INVALID
        })?;
        access.advance(index, download).await.map_err(|error| {
            eprintln!("replica: {error}");
            "cannot continue from the writer's snapshot"
        })
    }
}

impl StorageConfig {
    /// Fill a replica's data directory from its writer, if it has no index yet. The index is
    /// put in place by one rename at the end, so an interrupted start begins again.
    pub(crate) async fn seed_replica(&self, base_url: &str) -> io::Result<()> {
        let (true, Some(settings), Some(data)) =
            (self.is_replica(), &self.shipping, &self.data_dir)
        else {
            return Ok(());
        };
        if data.join("index").try_exists()? {
            return Ok(());
        }
        for name in WRITERS_OWN {
            if data.join(name).try_exists()? {
                return Err(invalid(format!(
                    "{} has no index but {name}/ of a writer. A replica of {ENV_REPLICA_OF} needs a new directory",
                    data.display()
                )));
            }
        }
        owner_only_dirs().recursive(true).create(data)?;
        let writer = Writer::new(
            settings,
            self.configured_fingerprint(base_url)?,
            Duration::ZERO,
        )?;
        let download = fetch(&writer, data, |_| {})
            .await
            .map_err(io::Error::other)?;
        let (marker, position) = self.check_image(&download.image).await.map_err(|error| {
            invalid(format!("cannot start from the writer's snapshot: {error}"))
        })?;
        let staged = download.dir.join("index");
        let replica = Graph::bootstrap_replica(&download.image.join("index"), &staged)?;
        if replica.shipping_history()?.position() != position {
            return Err(invalid("the snapshot changed during the first start"));
        }
        drop(replica);
        write_format(
            data,
            &marker,
            true,
            self.encryption_enabled(),
            self.blob_url.as_deref(),
        )?;
        fs::rename(staged, data.join("index"))?;
        File::open(data)?.sync_all()
    }
}
