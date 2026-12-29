//! Native data-directory snapshots. The graph actor is the serialization point
//! for publishing a new image and the pins that protect its immutable bytes.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use super::super::{append_dir, sha_hex, sparql, Lifecycle, APPEND_ROOT};
use super::{
    engine_err, graph_blob_keys, graph_children, graph_meta, graph_reclaiming, owner_only_dirs,
    refuse_frozen, EmbeddedSparqClient, Graph, SparqError,
};

#[derive(Debug)]
pub(in crate::store) struct Snapshots {
    data: PathBuf,
    pins: RwLock<HashSet<String>>,
    #[cfg(feature = "log-shipping")]
    latest: RwLock<Option<(String, sparq_core::shipping::Position)>>,
}

impl EmbeddedSparqClient {
    #[cfg(feature = "log-shipping")]
    /// Open a journal-shipping writer and load the retained snapshot pins.
    pub fn open_shipping_writer(
        data: &Path,
        config: sparq_core::shipping::ShipConfig,
    ) -> io::Result<Self> {
        // The journal holds what the index holds, so it is just as private.
        match owner_only_dirs().create(data.join("ship")) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        let graph = open_index(data, |index| Graph::open_writer(index, config))?;
        Self::with_snapshots(data, graph)
    }

    #[cfg(feature = "log-shipping")]
    /// A memory-only handle to this writer's publication. It does not keep the directory open.
    pub fn ship_reader(&self) -> Option<sparq_core::shipping::ShipReader> {
        self.feed.clone()
    }

    #[cfg(feature = "log-shipping")]
    /// Timestamp and position of the newest retained shipping snapshot, sampled from memory.
    pub fn latest_shipping_image(&self) -> Option<(String, sparq_core::shipping::Position)> {
        self.lifecycle
            .snapshots
            .as_ref()?
            .latest
            .read()
            .expect("image position")
            .clone()
    }

    /// Open the native `index/` and load all retained snapshot pins under its
    /// writer lock. Call after validating the data directory's format marker.
    pub fn open_data_dir(data: &Path) -> io::Result<Self> {
        let graph = open_index(data, |index| {
            let graph = Graph::open_or_create(index, &Graph::new());
            // The ordinary open refuses a writer marker before touching any data.
            // Only the explicit downgrade can admit it, under the core's lock.
            #[cfg(feature = "log-shipping")]
            if matches!(&graph, Err(e) if e.kind() == io::ErrorKind::InvalidInput) {
                return Graph::open_without_shipping(index);
            }
            graph
        })?;
        Self::with_snapshots(data, graph)
    }

    fn with_snapshots(data: &Path, graph: Graph) -> io::Result<Self> {
        let snapshots = Snapshots::load(data)?;
        Self::with_lifecycle(
            graph,
            Lifecycle {
                snapshots: Some(snapshots),
                ..Lifecycle::default()
            },
        )
        .map_err(io::Error::other)
    }

    /// Compact and publish a snapshot of a store opened by [Self::open_data_dir].
    /// Returns the decimal timestamp naming the retained snapshot directory.
    pub async fn snapshot(&self) -> Result<String, SparqError> {
        let lifecycle = self.lifecycle.clone();
        self.actor
            .call_barrier(move |graph| {
                refuse_frozen(graph)?;
                let snapshots = lifecycle.snapshots.as_ref().ok_or_else(|| {
                    SparqError::Backend("snapshot requires a native data directory".into())
                })?;
                graph.compact().map_err(|e| engine_err("compact", e))?;
                let keys = image_blob_keys(graph)?;
                snapshots
                    .publish(keys, graph)
                    .map_err(|e| engine_err("snapshot", e.to_string()))
            })
            .await
    }

    /// Finish staging an encrypted snapshot fork. Retain wrapped keys for reads
    /// and let the first new write in each pod select a fresh key. Requires the
    /// only handle on an actor over a fork, never a live directory.
    #[cfg(feature = "crypt")]
    pub async fn into_restore_image(self) -> io::Result<Graph> {
        if std::sync::Arc::strong_count(&self.actor) != 1
            || self
                .dispatch(|graph| Ok(graph.is_directory_backed()))
                .await
                .map_err(io::Error::other)?
        {
            return Err(invalid("expected an isolated snapshot fork"));
        }
        crate::store::blob_crypt::retire_write_keys(std::sync::Arc::new(self.clone()))
            .await
            .map_err(io::Error::other)?;
        self.dispatch(|graph| Ok(graph.fork()))
            .await
            .map_err(io::Error::other)
    }

    /// Read a retained image as a writable fork, without changing the snapshot directory.
    /// It leaves out insert records of documents that had already ended when it was saved.
    /// The offline caller must hold the live index lock, validate its format and
    /// check the returned keys against its blob backend before restoring the graph.
    pub fn open_snapshot(data: &Path, id: &str) -> io::Result<(Graph, HashSet<String>)> {
        if !timestamp(id) {
            return Err(invalid("expected a decimal snapshot timestamp"));
        }
        let root = data.join("snapshots");
        check_dir(&root)?;
        let dir = root.join(id);
        check_dir(&dir)?;
        if fs::read(dir.join("format.json"))? != fs::read(data.join("format.json"))? {
            return Err(invalid(
                "snapshot format.json differs from the data directory",
            ));
        }
        let (graph, keys) = Self::read_image(&dir)?;
        Ok((without_ended_inserts(&graph)?, keys))
    }

    /// Verify a copied shipping snapshot, including its blob inventory and
    /// position. Unlike a restore it keeps every record, because the writer's journal continues
    /// from exactly this image. The offline installer also checks the object backend and
    /// format before invoking the core's replica bootstrap.
    #[cfg(feature = "log-shipping")]
    pub fn open_shipping_image(dir: &Path) -> io::Result<(Graph, HashSet<String>)> {
        check_dir(dir)?;
        let (graph, keys) = Self::read_image(dir)?;
        if graph.shipping_history()?.position().to_string()
            != fs::read_to_string(dir.join("position"))?
        {
            return Err(invalid("image position does not match its index"));
        }
        Ok((graph, keys))
    }

    fn read_image(dir: &Path) -> io::Result<(Graph, HashSet<String>)> {
        let keys = read_keys(dir)?;
        check_dir(&dir.join("index"))?;
        let graph = Graph::open_read_only(&dir.join("index"))?;
        // The whole image is restored, so a named graph that does not open fails here.
        graph.open_all_named()?;
        if image_blob_keys(&graph).map_err(io::Error::other)? != keys {
            return Err(invalid("snapshot blob keys do not match its index"));
        }
        Ok((graph, keys))
    }
}

/// A fork of a saved image without the insert records of documents that had ended but whose
/// reclaim was not yet marked. The live server has reclaimed those bases since, and only a
/// base's own bytes or marker lead any later cleanup to its inserts. Without the records, the
/// orphan sweep finds the insert bytes once no snapshot pins them.
fn without_ended_inserts(graph: &Graph) -> io::Result<Graph> {
    let mut image = graph.fork();
    let mut bases = graph_blob_keys(graph).map_err(io::Error::other)?;
    bases.extend(graph_reclaiming(graph).map_err(io::Error::other)?);
    let live: HashSet<String> = bases.iter().map(|key| append_dir(key)).collect();
    // A directory's records are named below it, so each record's own name decides.
    let drops: Vec<String> = graph
        .named()
        .iter()
        .filter_map(|(name, _)| match name {
            oxrdf::Term::NamedNode(name) => Some(name.as_str()),
            _ => None,
        })
        .filter(|name| {
            name.starts_with(APPEND_ROOT)
                && !live.contains(&name[..=name.rfind('/').unwrap_or_default()])
        })
        .map(sparql::update_delete_resource)
        .collect::<Result<_, _>>()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if !drops.is_empty() {
        sparq_engine::update_in_place_atomic(&mut image, &drops.join("; "))
            .map_err(io::Error::other)?;
    }
    Ok(image)
}

/// Open or create `<data>/index` with `open`, owner-only when this call creates it.
fn open_index(data: &Path, open: impl FnOnce(&Path) -> io::Result<Graph>) -> io::Result<Graph> {
    let index = data.join("index");
    #[cfg(unix)]
    let fresh = {
        use std::os::unix::fs::OpenOptionsExt;
        // The index, and where a swap stages its replacement. The core creates each one's
        // lock file beside it with the default mode, unless it is there already.
        let mut fresh = true;
        for name in ["index", "index.compact-new", "index.compact-old"] {
            fresh &= fs::symlink_metadata(data.join(name)).is_err();
            // Best effort: the core reports a lock it needs and cannot create.
            let _ = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(data.join(format!("{name}.lock")));
        }
        fresh
    };
    let graph = open(&index)?;
    // Narrowed under the lock rather than created ahead of it: an empty directory at this
    // path could hide the staging of a swap another process is part way through.
    #[cfg(unix)]
    if fresh {
        use std::os::unix::fs::PermissionsExt;
        // Without the setgid bit too, which some service sandboxes refuse to set.
        let mode = fs::metadata(&index)?.permissions().mode() & !0o2077;
        if let Err(error) = fs::set_permissions(&index, PermissionsExt::from_mode(mode)) {
            eprintln!("  WARNING: cannot make the index directory owner-only: {error}");
        }
    }
    Ok(graph)
}

/// The keys whose bytes an image of `graph` needs. Cleaning up a reclaimed document
/// removes each insert's bytes before the insert's record, so the records left under
/// a key marked as being reclaimed may name bytes already gone. No reader reaches
/// them, and a restored image finishes that cleanup as an interrupted server does.
fn image_blob_keys(graph: &Graph) -> Result<HashSet<String>, SparqError> {
    let mut keys = graph_blob_keys(graph)?;
    for base in graph_reclaiming(graph)? {
        let dir = append_dir(&base);
        let name = oxrdf::Term::NamedNode(oxrdf::NamedNode::new_unchecked(&dir));
        if graph.named_graph_index(&name).is_none() {
            continue;
        }
        for insert in
            graph_children(graph, &sparql::select_children(&dir)?, usize::MAX)?.unwrap_or_default()
        {
            match graph_meta(graph, &sparql::select_meta(&insert)?) {
                Ok(record) => {
                    keys.remove(&record.blob_key);
                }
                Err(SparqError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(keys)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Prefix of a snapshot being written. Only its rename to a timestamp commits it.
const PENDING: &str = ".pending-";

fn timestamp(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit())
}

fn check_dir(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("expected a snapshot directory"));
    }
    Ok(())
}

fn read_keys(dir: &Path) -> io::Result<HashSet<String>> {
    let manifest = fs::read_to_string(dir.join("blob-keys.txt"))?;
    // Detect even a clean truncation between lines without opening every
    // historical index on each boot.
    if sha_hex(&manifest) != fs::read_to_string(dir.join("blob-keys.sha256"))? {
        return Err(invalid("snapshot blob key checksum mismatch"));
    }
    Ok(manifest.lines().map(str::to_owned).collect())
}

impl Snapshots {
    fn load(data: &Path) -> io::Result<Self> {
        let root = data.join("snapshots");
        let mut pins = HashSet::new();
        #[cfg(feature = "log-shipping")]
        let mut latest = None;
        match check_dir(&root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(()) => {
                for entry in fs::read_dir(root)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else { continue };
                    if timestamp(name) {
                        check_dir(&entry.path())?;
                        pins.extend(read_keys(&entry.path())?);
                        #[cfg(feature = "log-shipping")]
                        if entry.path().join("position").try_exists()?
                            && latest.as_ref().is_none_or(|(id, _): &(String, _)| {
                                (name.len(), name) > (id.len(), id.as_str())
                            })
                        {
                            let position = fs::read_to_string(entry.path().join("position"))?;
                            latest = Some((name.to_owned(), position.parse()?));
                        }
                    } else if name.strip_prefix(PENDING).is_some_and(timestamp) {
                        // Left by a stop while copying. The writer lock is held, so
                        // no other process is still writing it.
                        if let Err(error) = fs::remove_dir_all(entry.path()) {
                            eprintln!("  WARNING: cannot remove unfinished snapshot: {error}");
                        }
                    }
                }
            }
        }
        Ok(Self {
            data: data.to_owned(),
            pins: RwLock::new(pins),
            #[cfg(feature = "log-shipping")]
            latest: RwLock::new(latest),
        })
    }

    pub(in crate::store) fn contains(&self, key: &str) -> bool {
        self.pins.read().expect("snapshot pins").contains(key)
    }

    fn publish(&self, keys: HashSet<String>, _graph: &Graph) -> io::Result<String> {
        let root = self.data.join("snapshots");
        match owner_only_dirs().create(&root) {
            Ok(()) => File::open(&self.data)?.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => check_dir(&root)?,
            Err(e) => return Err(e),
        }
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos()
            .to_string();
        let target = root.join(&id);
        if target.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "snapshot already exists",
            ));
        }
        let stage = root.join(format!("{PENDING}{id}"));
        owner_only_dirs().create(&stage)?;
        let result = (|| {
            // The compacted tree includes mutable journals. A hard link would
            // allow later commits to change the retained image.
            check_dir(&self.data.join("index"))?;
            copy_index(&self.data.join("index"), &stage.join("index"))?;
            #[cfg(feature = "log-shipping")]
            let position = if let Some(feed) = _graph.ship_reader() {
                let position = feed.head().map_err(io::Error::other)?.history.position();
                Graph::mark_shipping_image(&stage.join("index"))?;
                write_synced(&stage.join("position"), position.to_string().as_bytes())?;
                Some(position)
            } else {
                None
            };
            write_synced(
                &stage.join("format.json"),
                &fs::read(self.data.join("format.json"))?,
            )?;
            let mut sorted: Vec<_> = keys.iter().collect();
            sorted.sort_unstable();
            let mut manifest = String::new();
            for key in sorted {
                if sparq_lws_blob_key::parse(key).is_none() {
                    return Err(invalid("invalid snapshot blob key"));
                }
                manifest.push_str(key);
                manifest.push('\n');
            }
            write_synced(&stage.join("blob-keys.txt"), manifest.as_bytes())?;
            write_synced(
                &stage.join("blob-keys.sha256"),
                sha_hex(&manifest).as_bytes(),
            )?;
            File::open(&stage)?.sync_all()?;
            fs::rename(&stage, target)?;
            // Pin before the actor processes another detach, even when the
            // parent sync fails or the HTTP caller has already disconnected.
            self.pins.write().expect("snapshot pins").extend(keys);
            #[cfg(feature = "log-shipping")]
            if let Some(position) = position {
                *self.latest.write().expect("image position") = Some((id.clone(), position));
            }
            File::open(&root)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(stage);
        }
        result.map(|()| id)
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn copy_index(source: &Path, dest: &Path) -> io::Result<()> {
    owner_only_dirs().create(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let out = dest.join(entry.file_name());
        if kind.is_dir() {
            copy_index(&entry.path(), &out)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &out)?;
            File::open(out)?.sync_all()?;
        } else {
            return Err(invalid("unexpected entry in snapshot index"));
        }
    }
    File::open(dest)?.sync_all()
}

#[cfg(all(test, feature = "blob-fs"))]
mod tests;
