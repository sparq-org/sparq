//! Native data-directory snapshots. The graph actor is the serialization point
//! for publishing a new image and the pins that protect its immutable bytes.

use std::collections::{HashMap, HashSet};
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

#[cfg(feature = "log-shipping")]
mod handover;
#[cfg(feature = "log-shipping")]
pub use handover::HandoverToken;

#[derive(Debug)]
pub(in crate::store) struct Snapshots {
    data: PathBuf,
    pins: RwLock<Pins>,
    #[cfg(feature = "log-shipping")]
    latest: RwLock<Option<(String, sparq_core::shipping::Position)>>,
    /// Where a snapshot's key list is stored before the snapshot is published.
    #[cfg(feature = "blob-object")]
    lists: std::sync::OnceLock<sparq_lws_blob_object::ObjectBlobStore>,
}

/// The keys whose bytes stay in the blob store.
#[derive(Debug, Default)]
struct Pins {
    retained: HashSet<String>,
    /// The keys of snapshots that are copied and not yet published, by snapshot.
    staged: HashMap<String, HashSet<String>>,
}

/// A complete copy of the index and its manifest, before the rename that publishes it.
struct Staged {
    id: String,
    /// The keys, sorted, one per line.
    #[cfg(feature = "blob-object")]
    manifest: String,
    #[cfg(feature = "log-shipping")]
    position: Option<sparq_core::shipping::Position>,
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

    #[cfg(feature = "log-shipping")]
    /// Directory and position of the retained shipping snapshot `timestamp`, or `None` when
    /// there is none. Reads its files, so call it where blocking is allowed.
    pub fn shipping_image(
        &self,
        timestamp: &str,
    ) -> io::Result<Option<(PathBuf, sparq_core::shipping::Position)>> {
        let Some(snapshots) = self.lifecycle.snapshots.as_ref() else {
            return Ok(None);
        };
        if !self::timestamp(timestamp) {
            return Ok(None);
        }
        let dir = snapshots.root().join(timestamp);
        match fs::read_to_string(dir.join("position")) {
            Ok(position) => Ok(Some((dir, position.parse()?))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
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
    /// After [Self::share_snapshot_pins] the snapshot's key list is stored first.
    pub async fn snapshot(&self) -> Result<String, SparqError> {
        #[cfg(feature = "blob-object")]
        if let Some(lists) = self
            .lifecycle
            .snapshots
            .as_ref()
            .and_then(|s| s.lists.get())
        {
            // A task of its own: when the caller goes away, this still ends in a published
            // snapshot or in none, and never leaves the copy's keys pinned.
            let task = self.clone().snapshot_with_list(lists.clone());
            return tokio::spawn(task)
                .await
                .map_err(|e| engine_err("snapshot", e.to_string()))?;
        }
        self.snapshot_job(|snapshots, graph| {
            let staged = snapshots.stage(graph)?;
            snapshots.or_abandon(&staged.id, snapshots.publish(&staged))
        })
        .await
    }

    /// The copy and the rename are jobs of their own, so that writes go on while the list is
    /// stored. Both run under the index lock.
    #[cfg(feature = "blob-object")]
    async fn snapshot_with_list(
        self,
        lists: sparq_lws_blob_object::ObjectBlobStore,
    ) -> Result<String, SparqError> {
        let staged = self.snapshot_job(Snapshots::stage).await?;
        let id = staged.id.clone();
        let list = encode_list(&staged.manifest);
        let published = match lists.put_key_list(&id, list).await {
            Ok(()) => {
                self.snapshot_job(move |snapshots, _| snapshots.publish(&staged))
                    .await
            }
            // The list may be there all the same, when only the answer was lost.
            Err(e) => Err(engine_err(
                &format!("storing the key list of snapshot {id}"),
                e.to_string(),
            )),
        };
        let snapshots = self.lifecycle.snapshots.as_ref().expect("staged above");
        snapshots.or_abandon(&id, published)
    }

    async fn snapshot_job<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Snapshots, &mut Graph) -> Result<T, SparqError> + Send + 'static,
    ) -> Result<T, SparqError> {
        let lifecycle = self.lifecycle.clone();
        self.actor
            .call_barrier(move |graph| {
                refuse_frozen(graph)?;
                let snapshots = lifecycle.snapshots.as_ref().ok_or_else(|| {
                    SparqError::Backend("snapshot requires a native data directory".into())
                })?;
                job(snapshots, graph)
            })
            .await
    }

    /// Keep the key lists of this store's snapshots in `lists`, the store of its blobs, so that
    /// a writer with another data directory keeps the bytes that they need. Call it after
    /// [Self::open_data_dir] or [Self::open_shipping_writer], before anything can delete a blob.
    ///
    /// Stores each list that a snapshot in this directory still lacks, then pins the keys of
    /// every list found there. Fails when one cannot be read, or differs from the snapshot in
    /// this directory: without all of them, bytes that a snapshot needs could be deleted.
    /// Returns the timestamps of the lists without a snapshot in this directory.
    #[cfg(feature = "blob-object")]
    pub async fn share_snapshot_pins(
        &self,
        lists: sparq_lws_blob_object::ObjectBlobStore,
    ) -> io::Result<Vec<String>> {
        let snapshots = self
            .lifecycle
            .snapshots
            .as_ref()
            .ok_or_else(|| invalid("snapshot pins require a native data directory"))?;
        let elsewhere = snapshots.exchange(&lists).await?;
        snapshots
            .lists
            .set(lists)
            .map_err(|_| invalid("snapshot pins are shared already"))?;
        Ok(elsewhere)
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
        let mut retained = HashSet::new();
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
                        retained.extend(read_keys(&entry.path())?);
                        #[cfg(feature = "log-shipping")]
                        if entry.path().join("position").try_exists()?
                            && latest
                                .as_ref()
                                .is_none_or(|(id, _): &(String, _)| newer(name, id))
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
            pins: RwLock::new(Pins {
                retained,
                staged: HashMap::new(),
            }),
            #[cfg(feature = "log-shipping")]
            latest: RwLock::new(latest),
            #[cfg(feature = "blob-object")]
            lists: std::sync::OnceLock::new(),
        })
    }

    pub(in crate::store) fn contains(&self, key: &str) -> bool {
        let pins = self.pins.read().expect("snapshot pins");
        pins.retained.contains(key) || pins.staged.values().any(|keys| keys.contains(key))
    }

    /// Compact, copy the index with the keys that it needs, and pin those keys.
    fn stage(&self, graph: &mut Graph) -> Result<Staged, SparqError> {
        graph.compact().map_err(|e| engine_err("compact", e))?;
        let keys = image_blob_keys(graph)?;
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| engine_err("snapshot", e.to_string()))?
            .as_nanos()
            .to_string();
        let staged = self
            .copy(&id, &keys, graph)
            .map_err(|e| engine_err("snapshot", e.to_string()));
        let staged = self.or_abandon(&id, staged)?;
        // Pin before the actor processes another detach.
        let mut pins = self.pins.write().expect("snapshot pins");
        pins.staged.insert(id, keys);
        Ok(staged)
    }

    fn copy(&self, id: &str, keys: &HashSet<String>, _graph: &Graph) -> io::Result<Staged> {
        let root = self.root();
        match owner_only_dirs().create(&root) {
            Ok(()) => File::open(&self.data)?.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => check_dir(&root)?,
            Err(e) => return Err(e),
        }
        let stage = self.stage_dir(id);
        owner_only_dirs().create(&stage)?;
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
        Ok(Staged {
            id: id.to_owned(),
            #[cfg(feature = "blob-object")]
            manifest,
            #[cfg(feature = "log-shipping")]
            position,
        })
    }

    /// Publish a staged copy by renaming it to its timestamp.
    fn publish(&self, staged: &Staged) -> Result<String, SparqError> {
        self.commit(staged)
            .map(|()| staged.id.clone())
            .map_err(|e| engine_err("snapshot", e.to_string()))
    }

    fn commit(&self, staged: &Staged) -> io::Result<()> {
        let root = self.root();
        let target = root.join(&staged.id);
        if target.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "snapshot already exists",
            ));
        }
        fs::rename(self.stage_dir(&staged.id), target)?;
        // Retain the pins even when the parent sync fails: the directory is there.
        {
            let mut pins = self.pins.write().expect("snapshot pins");
            let keys = pins.staged.remove(&staged.id).unwrap_or_default();
            pins.retained.extend(keys);
        }
        #[cfg(feature = "log-shipping")]
        if let Some(position) = staged.position {
            let mut latest = self.latest.write().expect("image position");
            // A snapshot staged later can be published first.
            if latest.as_ref().is_none_or(|(id, _)| newer(&staged.id, id)) {
                *latest = Some((staged.id.clone(), position));
            }
        }
        File::open(&root)?.sync_all()
    }

    /// Pass `result` on. After a failure, first remove the copy of `id` and its pins, unless
    /// it is already published.
    fn or_abandon<T>(&self, id: &str, result: Result<T, SparqError>) -> Result<T, SparqError> {
        if result.is_err() {
            let _ = fs::remove_dir_all(self.stage_dir(id));
            self.pins.write().expect("snapshot pins").staged.remove(id);
        }
        result
    }

    fn root(&self) -> PathBuf {
        self.data.join("snapshots")
    }

    fn stage_dir(&self, id: &str) -> PathBuf {
        self.root().join(format!("{PENDING}{id}"))
    }

    /// Store the lists that `lists` lacks and pin the keys of all that it has. Returns the
    /// timestamps without a snapshot in this directory.
    #[cfg(feature = "blob-object")]
    async fn exchange(
        &self,
        lists: &sparq_lws_blob_object::ObjectBlobStore,
    ) -> io::Result<Vec<String>> {
        let stored = stored_ids(lists).await?;
        let mut elsewhere = Vec::new();
        for id in &stored {
            let (manifest, local) = self.stored_list(lists, id).await?;
            if !local {
                elsewhere.push(id.clone());
            }
            let mut pins = self.pins.write().expect("snapshot pins");
            pins.retained.extend(manifest.lines().map(str::to_owned));
        }
        for id in self.published()? {
            if stored.contains(&id) {
                continue;
            }
            let manifest = fs::read_to_string(self.root().join(&id).join("blob-keys.txt"))?;
            lists
                .put_key_list(&id, encode_list(&manifest))
                .await
                .map_err(|e| list_error(&id, &e))?;
        }
        Ok(elsewhere)
    }

    /// The lines of a stored list, and whether the snapshot is in this directory too. Fails
    /// when the two differ.
    #[cfg(feature = "blob-object")]
    async fn stored_list(
        &self,
        lists: &sparq_lws_blob_object::ObjectBlobStore,
        id: &str,
    ) -> io::Result<(String, bool)> {
        let list = lists.key_list(id).await.map_err(|e| list_error(id, &e))?;
        let manifest = decode_list(&list).map_err(|e| list_error(id, &e))?;
        let dir = self.root().join(id);
        let local = dir.try_exists()?;
        if local && fs::read_to_string(dir.join("blob-keys.txt"))? != manifest {
            return Err(list_error(
                id,
                &"differs from the snapshot in this directory",
            ));
        }
        Ok((manifest.to_owned(), local))
    }

    /// The timestamps of the snapshots in this directory.
    #[cfg(feature = "blob-object")]
    fn published(&self) -> io::Result<Vec<String>> {
        let root = self.root();
        if !root.try_exists()? {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for entry in fs::read_dir(root)? {
            if let Some(id) = entry?.file_name().to_str().filter(|name| timestamp(name)) {
                found.push(id.to_owned());
            }
        }
        Ok(found)
    }
}

#[cfg(feature = "blob-object")]
fn list_error(id: &str, e: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!("the stored key list of snapshot {id}: {e}"))
}

/// The timestamps of all stored lists, oldest first.
#[cfg(feature = "blob-object")]
async fn stored_ids(lists: &sparq_lws_blob_object::ObjectBlobStore) -> io::Result<Vec<String>> {
    let mut stored = lists
        .key_list_ids()
        .await
        .map_err(|e| io::Error::other(format!("the stored snapshot key lists: {e}")))?;
    stored.sort_unstable_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    Ok(stored)
}

/// Whether the timestamp `id` is later than `other`.
#[cfg(feature = "log-shipping")]
fn newer(id: &str, other: &str) -> bool {
    (id.len(), id) > (other.len(), other)
}

/// A key list in the blob store: the SHA-256 of a snapshot's `blob-keys.txt`, then its lines.
#[cfg(feature = "blob-object")]
fn encode_list(manifest: &str) -> bytes::Bytes {
    format!("{}\n{manifest}", sha_hex(manifest)).into()
}

#[cfg(feature = "blob-object")]
fn decode_list(list: &[u8]) -> io::Result<&str> {
    let text = std::str::from_utf8(list).map_err(|_| invalid("not a key list"))?;
    let (checksum, manifest) = text
        .split_once('\n')
        .ok_or_else(|| invalid("not a key list"))?;
    if sha_hex(manifest) != checksum {
        return Err(invalid("checksum mismatch"));
    }
    Ok(manifest)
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
