//! A planned handover: a writer ends at a position, and a replica at that position goes on
//! as the writer. The snapshots of the old writer keep their bytes, because the two agree on
//! the key lists in the blob store.

use super::*;
use crate::store::embedded::owner;
use sparq_core::shipping::Position;
use sparq_lws_blob_object::ObjectBlobStore;
use std::sync::atomic::Ordering;

/// Beside `index/`: where the last handover from this directory ended. The marker of the
/// index decides whether that handover took place.
const RECORD: &str = "handover";

/// What the old writer prints and [`EmbeddedSparqClient::promote`] checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoverToken {
    /// The last commit of the old writer.
    pub position: Position,
    /// The number of the old writer's claim on the object store. No writer came after it.
    pub owner: u64,
    /// The SHA-256 digest of all stored snapshot key lists.
    pub lists: String,
}

impl std::fmt::Display for HandoverToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.position, self.owner, self.lists)
    }
}

impl std::str::FromStr for HandoverToken {
    type Err = io::Error;

    fn from_str(token: &str) -> io::Result<Self> {
        let malformed = || invalid("not a handover token");
        let (rest, lists) = token.trim().rsplit_once('.').ok_or_else(malformed)?;
        let (position, owner) = rest.rsplit_once('.').ok_or_else(malformed)?;
        let digest = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if lists.len() != 64 || !lists.bytes().all(digest) {
            return Err(malformed());
        }
        Ok(Self {
            position: position.parse().map_err(|_| malformed())?,
            owner: owner.parse().map_err(|_| malformed())?,
            lists: lists.to_owned(),
        })
    }
}

impl Snapshots {
    /// A digest of every stored key list. Fails when one cannot be read, or when a snapshot
    /// in this directory has none or another one.
    async fn digest(&self, lists: &ObjectBlobStore) -> io::Result<String> {
        let stored = stored_ids(lists).await?;
        let mut all = String::new();
        for id in &stored {
            let (manifest, _) = self.stored_list(lists, id).await?;
            all.push_str(&format!("{id} {}\n", sha_hex(&manifest)));
        }
        for id in self.published()? {
            if !stored.contains(&id) {
                return Err(list_error(&id, &"missing"));
            }
        }
        Ok(sha_hex(&all))
    }

    fn record(&self, token: &HandoverToken) -> io::Result<()> {
        let mut file = File::create(self.data.join(RECORD))?;
        writeln!(file, "{token}")?;
        file.sync_all()?;
        File::open(&self.data)?.sync_all()
    }
}

impl EmbeddedSparqClient {
    /// Whether a snapshot is copied and not yet published. Take no new one meanwhile.
    pub async fn snapshot_running(&self) -> Result<bool, SparqError> {
        // Behind every job that was sent before this one.
        self.snapshot_job(|snapshots, _| {
            Ok(!snapshots
                .pins
                .read()
                .expect("snapshot pins")
                .staged
                .is_empty())
        })
        .await
    }

    /// The digest of all stored snapshot key lists, for a [`HandoverToken`]. Requires
    /// [`Self::share_snapshot_pins`]. Fails when a snapshot in this directory has no list.
    pub async fn snapshot_lists(&self) -> io::Result<String> {
        let snapshots = self.lifecycle.snapshots.as_ref();
        let lists = snapshots.and_then(|s| s.lists.get().map(|lists| (s, lists)));
        let (snapshots, lists) = lists.ok_or_else(|| invalid("snapshot pins are not shared"))?;
        snapshots.digest(lists).await
    }

    /// End this shipping writer at `token.position`: its directory becomes a replica, and
    /// [`Self::promote`] can make a writer of another replica at that position, or of this
    /// one. Reads and the feed go on in this process, and every change fails.
    ///
    /// `false`, and nothing has changed, when another commit came first. After an error the
    /// writer goes on, unless the backend has stopped: then only the directory can tell
    /// whether it was handed over ([`Self::handover_token`]).
    pub async fn hand_over(&self, token: HandoverToken) -> Result<bool, SparqError> {
        let lifecycle = self.lifecycle.clone();
        self.snapshot_job(move |snapshots, graph| {
            let failed = |e: io::Error| engine_err("handover", e.to_string());
            if !snapshots
                .pins
                .read()
                .expect("snapshot pins")
                .staged
                .is_empty()
            {
                return Err(failed(invalid("a snapshot is still being written")));
            }
            let published = graph.shipping_history().map_err(failed)?.position();
            if published != token.position {
                return Ok(false);
            }
            // Until the marker changes, this record has no effect.
            snapshots.record(&token).map_err(failed)?;
            let done = graph.hand_over_writer(token.position).map_err(failed)?;
            lifecycle.handed_over.store(done, Ordering::Release);
            Ok(done)
        })
        .await
    }

    /// Whether [`Self::hand_over`] has ended this writer. Its directory needs no checkpoint.
    pub fn handed_over(&self) -> bool {
        self.lifecycle.handed_over.load(Ordering::Acquire)
    }

    /// The token of the handover that ended the writer in the stopped data directory `data`,
    /// and whether the stored key lists have changed since. The token names the lists as they
    /// are now. Fails when the directory is a writer still, or has moved on since.
    pub async fn handover_token(
        data: &Path,
        lists: &ObjectBlobStore,
    ) -> io::Result<(HandoverToken, bool)> {
        let graph = Graph::open_replica(&data.join("index"))?;
        let position = graph.shipping_history()?.position();
        let record = match fs::read_to_string(data.join(RECORD)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            record => Some(record?.parse::<HandoverToken>()?),
        };
        let Some(record) = record.filter(|record| record.position == position) else {
            return Err(invalid(
                "this replica is not a writer that was handed over, or it has applied changes since",
            ));
        };
        let token = HandoverToken {
            position,
            owner: record.owner,
            lists: Snapshots::load(data)?.digest(lists).await?,
        };
        let changed = token != record;
        Ok((token, changed))
    }

    /// Make the replica in the stopped data directory `data` the writer that goes on after
    /// `token.position`. Fails, and changes nothing, unless the replica is at that position
    /// and `lists` holds exactly the key lists that the old writer has seen: without them,
    /// the new writer would delete bytes that a snapshot needs.
    ///
    /// Fails as well when a writer has started since on another directory that was promoted
    /// with this token. The caller makes sure that none is about to start.
    pub async fn promote(
        data: &Path,
        lists: &ObjectBlobStore,
        token: &HandoverToken,
    ) -> io::Result<()> {
        // The graph keeps the directory locked until the role has changed.
        let graph = Graph::open_replica(&data.join("index"))?;
        let position = graph.shipping_history()?.position();
        if position != token.position {
            return Err(invalid(&format!(
                "this replica is at {position}, and the handover was at {}",
                token.position
            )));
        }
        let claim = owner::unclaimed_since(lists, token.owner).await?;
        if Snapshots::load(data)?.digest(lists).await? != token.lists {
            return Err(invalid(
                "the stored snapshot key lists differ from those at the handover",
            ));
        }
        // The next start of this directory goes on from the old writer's claim.
        claim.store(data)?;
        graph.promote_replica(token.position)
    }
}
