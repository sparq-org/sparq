use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::{broadcast, mpsc, Mutex};
use tokio::time::Instant;
use yrs::merge_updates_v1;
use yrs::sync::{Message, SyncMessage};
use yrs::updates::encoder::Encode;

use crate::room::{messages, Document};
use crate::{load, Fault, LogFile, LogKind};

/// Authenticated request identity, retained without credentials.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(Default))]
pub struct Agent {
    pub subject: String,
    pub client: Option<String>,
    /// Who authenticated `subject`.
    pub issuer: Option<String>,
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct Access {
    pub read: bool,
    /// Authority required by ordinary creation of a room member.
    pub write: bool,
    /// Authority required by ordinary deletion of a room member. Judge it for a member, not for
    /// the room alone: a rule can cover the room and not what is in it.
    pub delete: bool,
}

#[async_trait]
pub trait Authorizer: Send + Sync + 'static {
    /// Include room validation and existence in the read decision.
    async fn access(&self, room: &str, agent: &Agent) -> Result<Access, Fault>;
}

#[async_trait]
pub trait RoomStore: Send + Sync + 'static {
    async fn list(&self, room: &str) -> Result<Vec<String>, Fault>;
    /// Return `Fault::NotFound` only when the resource is confirmed absent.
    async fn read(&self, file: &str) -> Result<Vec<u8>, Fault>;
    /// Ordinary member creation attributed to `agent`; return only after confirmed creation.
    async fn create(&self, room: &str, agent: &Agent, file: &LogFile) -> Result<String, Fault>;
    /// Return `Fault::NotFound` when an authorized deletion finds the member absent.
    async fn delete(&self, room: &str, agent: &Agent, file: &str) -> Result<(), Fault>;
}

/// Per-service finite bounds. Durations are fixed protocol deadlines.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_rooms: usize,
    pub peers_per_room: usize,
    pub message_bytes: usize,
    pub frame_messages: usize,
    pub document_bytes: usize,
    pub tickets_per_agent: usize,
    pub max_tickets: usize,
    pub max_log_files: usize,
    pub awareness_clients: usize,
    pub compact_after: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rooms: 128,
            peers_per_room: 32,
            message_bytes: 1024 * 1024,
            frame_messages: 32,
            document_bytes: 16 * 1024 * 1024,
            tickets_per_agent: 8,
            max_tickets: 1024,
            max_log_files: 4096,
            awareness_clients: 256,
            compact_after: 64,
        }
    }
}

impl Limits {
    // Ordinary writes leave space for confirmed snapshot creation before source deletion.
    fn replay_limit(&self, reserve_snapshot: bool) -> usize {
        let full = self.document_bytes.saturating_mul(4);
        if reserve_snapshot {
            full.saturating_sub(self.document_bytes.saturating_add(16))
        } else {
            full
        }
    }
}

/// Internal container-create feed. No network subscription or polling is involved.
#[derive(Clone, Default)]
pub struct Changes(Arc<StdMutex<HashMap<String, broadcast::Sender<String>>>>);

impl Changes {
    fn subscribe(&self, room: &str) -> broadcast::Receiver<String> {
        let mut topics = self.0.lock().expect("change lock");
        topics.retain(|_, tx| tx.receiver_count() > 0);
        topics
            .entry(room.to_string())
            .or_insert_with(|| broadcast::channel(128).0)
            .subscribe()
    }

    pub fn created(&self, room: &str, file: &str) {
        if let Some(tx) = self.0.lock().expect("change lock").get(room) {
            let _ = tx.send(file.to_string());
        }
    }
}

struct Ticket {
    room: String,
    agent: Agent,
    write: bool,
    expires: Instant,
}

struct Peer {
    write: bool,
    tx: mpsc::Sender<Result<Arc<[u8]>, Fault>>,
    end: tokio::sync::watch::Sender<Option<Fault>>,
}

struct Pending {
    update: Vec<u8>,
    revision: u64,
    file: LogFile,
    retry: Instant,
    delay: Duration,
    attempts: Option<CreateAttempts>,
}

impl Pending {
    fn back_off(&mut self) {
        self.retry = Instant::now() + self.delay;
        self.delay = (self.delay * 2).min(Duration::from_secs(30));
    }
}

struct CreateAttempts {
    revision: u64,
    nonce: u32,
    timestamps: Vec<u64>,
    calls: usize,
    bytes: usize,
}

#[derive(Default)]
struct AttemptStatus {
    unseen_files: usize,
    unseen_bytes: usize,
    replayable: bool,
}

impl CreateAttempts {
    fn record_timestamp(&mut self, millis: u64, cutoff: Option<(u64, u32)>) {
        // A file below the cutoff cannot account for a new attempt's reservation.
        if let Some((since, _)) = cutoff {
            self.timestamps.retain(|&ms| ms >= since);
        }
        // Keep the first eligible attempt and recent retries through a long outage.
        const MAX_TIMESTAMPS: usize = 16;
        if self.timestamps.last() == Some(&millis) {
            return;
        }
        if self.timestamps.len() == MAX_TIMESTAMPS {
            self.timestamps.remove(1);
        }
        self.timestamps.push(millis);
    }

    // One replayable record confirms a revision. Each retained name accounts
    // for just one create, even if several resources share that record's key.
    fn status(
        &self,
        files: &HashMap<String, Retained>,
        cutoff: Option<(u64, u32)>,
    ) -> AttemptStatus {
        let mut status = AttemptStatus {
            unseen_files: self.calls,
            unseen_bytes: self.bytes,
            replayable: false,
        };
        for file in files.values() {
            if file.kind == LogKind::Update
                && file.key.1 == self.nonce
                && self.timestamps.contains(&file.key.0)
            {
                status.unseen_files = status.unseen_files.saturating_sub(1);
                status.unseen_bytes = status.unseen_bytes.saturating_sub(file.bytes);
                status.replayable |= cutoff.is_none_or(|cutoff| file.key.0 >= cutoff.0);
            }
        }
        status
    }
}

#[derive(Clone, Copy)]
struct Retained {
    kind: LogKind,
    key: (u64, u32),
    bytes: usize,
}

struct Loaded {
    files: HashMap<String, Retained>,
    state: Vec<u8>,
    newest: u64,
    update_files: usize,
    bytes: usize,
    cutoff: Option<(u64, u32)>,
}

#[derive(Clone)]
struct Cleanup {
    snapshot: String,
    folded: Vec<(String, LogKind)>,
}

struct Room {
    doc: Document,
    peers: HashMap<u64, Peer>,
    pending: HashMap<Agent, Pending>,
    flushing: Option<(Agent, u64, usize)>,
    compacting: bool,
    files: HashMap<String, Retained>,
    retained_bytes: usize,
    cutoff: Option<(u64, u32)>,
    cleanup: Option<Cleanup>,
    update_files: usize,
    writers: Vec<Agent>,
    writers_revision: u64,
    compact_retry: Instant,
    compact_delay: Duration,
    last_left: Instant,
    sequence: u64,
    newest_ms: u64,
    needs_reload: bool,
    unloading: bool,
}

impl Room {
    // No room left in the log for this update.
    fn blocked(&self, limits: &Limits, update: &[u8]) -> bool {
        self.files.len() >= limits.max_log_files
            || self
                .retained_bytes
                .saturating_add(update.len().saturating_add(16))
                > limits.replay_limit(true)
    }

    // Waiting cannot store any more of this room's updates. Each one left has never been sent and
    // has no room in the log, and there are no folded files left to delete.
    fn settled(&self, limits: &Limits) -> bool {
        if self.flushing.is_some() || self.compacting {
            return false;
        }
        self.pending.is_empty()
            || !self.needs_reload
                && self.cleanup.is_none()
                && self
                    .pending
                    .values()
                    .all(|batch| batch.attempts.is_none() && self.blocked(limits, &batch.update))
    }

    // Storage reserved in addition to the retained log and the incoming revision.
    fn write_reservations(&self, editing: &Agent) -> (usize, usize) {
        let mut files = 0usize;
        let mut bytes = 0;
        if let Some((author, revision, size)) = &self.flushing {
            let pending = self.pending.get(author);
            if author == editing || pending.is_none_or(|p| p.revision != *revision) {
                files += 1;
            }
            bytes = *size;
        }
        for (author, batch) in &self.pending {
            if let Some(attempts) = &batch.attempts {
                let status = attempts.status(&self.files, self.cutoff);
                files = files.saturating_add(status.unseen_files);
                bytes = bytes.saturating_add(status.unseen_bytes);

                // A queued revision can use its own reservation. An in-flight
                // retry or a newer revision still needs a separate one.
                let retrying = self.flushing.as_ref().is_some_and(|(a, _, _)| a == author);
                if !retrying
                    && attempts.revision == batch.revision
                    && (status.unseen_files > 0 || status.replayable)
                {
                    continue;
                }
            }
            if author != editing {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(batch.update.len().saturating_add(16));
            }
        }
        (files, bytes)
    }

    fn remember_writer(&mut self, agent: &Agent, limit: usize) {
        if limit == 0 {
            return;
        }
        if !self.writers.contains(agent) {
            self.writers_revision = self.writers_revision.wrapping_add(1);
            self.compact_retry = Instant::now();
            self.compact_delay = Duration::from_secs(1);
        }
        self.writers.retain(|writer| writer != agent);
        if self.writers.len() >= limit {
            self.writers.remove(0);
        }
        self.writers.push(agent.clone());
    }

    fn broadcast(&mut self, except: u64, bytes: Vec<u8>) {
        let bytes: Arc<[u8]> = bytes.into();
        for (id, peer) in &self.peers {
            if *id != except && peer.tx.try_send(Ok(bytes.clone())).is_err() {
                let _ = peer.end.send(Some(Fault::Capacity));
            }
        }
    }
}

struct Inner<B> {
    backend: B,
    limits: Limits,
    changes: Changes,
    tickets: Mutex<HashMap<[u8; 32], Ticket>>,
    rooms: Mutex<HashMap<String, RoomReady>>,
    settling: AtomicBool,
}

type RoomReady = tokio::sync::watch::Receiver<Option<Result<Arc<Mutex<Room>>, Fault>>>;

/// One service instance. Each mode must have its own instance and ticket table.
pub struct Relay<B>(Arc<Inner<B>>);

impl<B> Clone for Relay<B> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// An admitted peer. Call `leave` after transport closure, including write errors.
pub struct Session {
    pub incoming: mpsc::Receiver<Result<Arc<[u8]>, Fault>>,
    pub ended: tokio::sync::watch::Receiver<Option<Fault>>,
    room: Arc<Mutex<Room>>,
    room_url: String,
    agent: Agent,
    id: u64,
}

impl<B: RoomStore + Authorizer> Relay<B> {
    pub fn new(backend: B, limits: Limits, changes: Changes) -> Self {
        Self(Arc::new(Inner {
            backend,
            limits,
            changes,
            tickets: Mutex::new(HashMap::new()),
            rooms: Mutex::new(HashMap::new()),
            settling: AtomicBool::new(false),
        }))
    }

    pub fn limits(&self) -> &Limits {
        &self.0.limits
    }

    /// The adapter supplies exactly 32 bytes from its cryptographic random source.
    pub async fn ticket(&self, secret: [u8; 32], room: &str, agent: Agent) -> Result<(), Fault> {
        let access = self.0.backend.access(room, &agent).await?;
        if !access.read {
            return Err(Fault::Forbidden);
        }
        let mut tickets = self.0.tickets.lock().await;
        tickets.retain(|_, t| t.expires > Instant::now());
        if tickets.len() >= self.0.limits.max_tickets
            || tickets
                .values()
                .filter(|t| t.agent.subject == agent.subject)
                .count()
                >= self.0.limits.tickets_per_agent
        {
            return Err(Fault::Capacity);
        }
        tickets.insert(
            secret,
            Ticket {
                room: room.into(),
                agent,
                write: access.write,
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        Ok(())
    }

    /// Validate a browser upgrade's Origin against the identity retained by its ticket.
    /// An absent Origin permits non-browser clients.
    pub async fn check_origin(
        &self,
        secret: [u8; 32],
        room: &str,
        origin: Option<&str>,
    ) -> Result<(), Fault> {
        let tickets = self.0.tickets.lock().await;
        let ticket = tickets.get(&secret).ok_or(Fault::Ticket)?;
        if ticket.room != room || ticket.expires <= Instant::now() {
            return Err(Fault::Ticket);
        }
        if origin.is_some()
            && ticket
                .agent
                .origin
                .as_deref()
                .is_some_and(|held| Some(held) != origin)
        {
            return Err(Fault::Forbidden);
        }
        Ok(())
    }

    pub async fn join(&self, secret: [u8; 32], room_url: &str) -> Result<Session, Fault> {
        // Removal is atomic even on mismatched or expired use.
        let ticket = self
            .0
            .tickets
            .lock()
            .await
            .remove(&secret)
            .ok_or(Fault::Ticket)?;
        if ticket.room != room_url || ticket.expires <= Instant::now() {
            return Err(Fault::Ticket);
        }
        let access = self.0.backend.access(room_url, &ticket.agent).await?;
        if !access.read {
            return Err(Fault::Forbidden);
        }
        let mut ready = {
            let mut rooms = self.0.rooms.lock().await;
            if let Some(ready) = rooms.get(room_url) {
                ready.clone()
            } else {
                if rooms.len() >= self.0.limits.max_rooms {
                    return Err(Fault::Capacity);
                }
                let (tx, ready) = tokio::sync::watch::channel(None);
                rooms.insert(room_url.into(), ready.clone());
                let relay = self.clone();
                let name = room_url.to_string();
                // Loading owns its reservation independently of any joining socket's deadline.
                tokio::spawn(async move {
                    let result =
                        tokio::time::timeout(Duration::from_secs(10), relay.open_room(&name))
                            .await
                            .unwrap_or(Err(Fault::Store));
                    let failed = result.is_err();
                    let _ = tx.send(Some(result));
                    if failed {
                        relay.0.rooms.lock().await.remove(&name);
                    }
                });
                ready
            }
        };
        let room = ready
            .wait_for(|r| r.is_some())
            .await
            .map_err(|_| Fault::Store)?
            .as_ref()
            .unwrap()
            .clone()?;
        let mut guard = room.lock().await;
        if guard.unloading {
            return Err(Fault::Capacity);
        }
        if guard.needs_reload {
            return Err(Fault::Store);
        }
        if guard.peers.len() >= self.0.limits.peers_per_room {
            return Err(Fault::Capacity);
        }
        guard.sequence += 1;
        let id = guard.sequence;
        let (tx, incoming) = mpsc::channel(16);
        let (end, ended) = tokio::sync::watch::channel(None);
        for frame in guard.doc.start() {
            let _ = tx.try_send(Ok(frame.into()));
        }
        if ticket.write && access.write {
            guard.remember_writer(&ticket.agent, self.0.limits.peers_per_room);
        }
        guard.peers.insert(
            id,
            Peer {
                write: ticket.write && access.write,
                tx,
                end,
            },
        );
        drop(guard);
        Ok(Session {
            room,
            room_url: room_url.into(),
            agent: ticket.agent,
            id,
            incoming,
            ended,
        })
    }

    async fn open_room(&self, name: &str) -> Result<Arc<Mutex<Room>>, Fault> {
        // Subscribe before listing so an overlapping committed append cannot be missed.
        let changes = self.0.changes.subscribe(name);
        let loaded = self.read_room(name, &BTreeSet::new()).await?;
        let room = Arc::new(Mutex::new(Room {
            doc: Document::new(loaded.state)?,
            peers: HashMap::new(),
            pending: HashMap::new(),
            flushing: None,
            compacting: false,
            files: loaded.files,
            retained_bytes: loaded.bytes,
            cutoff: loaded.cutoff,
            cleanup: None,
            update_files: loaded.update_files,
            writers: Vec::new(),
            writers_revision: 0,
            compact_retry: Instant::now(),
            compact_delay: Duration::from_secs(1),
            last_left: Instant::now(),
            sequence: 0,
            newest_ms: loaded.newest,
            needs_reload: false,
            unloading: false,
        }));
        self.spawn(name.to_string(), room.clone(), changes);
        Ok(room)
    }

    async fn read_room(&self, room: &str, known: &BTreeSet<String>) -> Result<Loaded, Fault> {
        let files = self.0.backend.list(room).await?;
        match self.read_listed_room(&files, known).await {
            Err(Fault::NotFound) => {
                // A refresh may reveal a replacement snapshot but omit other
                // members, including names we hadn't reached on the first pass.
                let refreshed = self.0.backend.list(room).await?;
                let mut known = known.clone();
                known.extend(files);
                self.read_listed_room(&refreshed, &known).await
            }
            result => result,
        }
    }

    async fn read_listed_room(
        &self,
        files: &[String],
        known: &BTreeSet<String>,
    ) -> Result<Loaded, Fault> {
        if files.len() > self.0.limits.max_log_files {
            return Err(Fault::Capacity);
        }
        let mut seen = HashSet::new();
        let mut decoded = Vec::new();
        let mut logs = HashMap::new();
        let mut cutoff = None;
        let mut bytes = 0usize;
        let mut newest = 0;
        let mut update_files = 0;
        // Replay breaks snapshot ties in listing order. Recheck omitted names in
        // lexical order afterwards, since notifications can precede visibility.
        let listed = files.iter().map(|name| (name, true));
        let known = known.iter().map(|name| (name, false));
        for (name, listed) in listed.chain(known) {
            if !seen.insert(name) {
                continue;
            }
            let body = match self.0.backend.read(name).await {
                Ok(body) => body,
                Err(Fault::NotFound) if !listed => continue,
                Err(error) => return Err(error),
            };
            if !body.starts_with(b"JYU1") && !body.starts_with(b"JYS1") {
                continue;
            }
            if logs.len() >= self.0.limits.max_log_files {
                return Err(Fault::Capacity);
            }
            bytes = bytes.saturating_add(body.len());
            if body.len() > self.0.limits.document_bytes.saturating_add(16)
                || bytes > self.0.limits.replay_limit(false)
            {
                return Err(Fault::TooLarge);
            }
            let file = LogFile::decode(&body)?;
            update_files += usize::from(file.kind == LogKind::Update);
            newest = newest.max(file.millis);
            if file.kind == LogKind::Snapshot {
                cutoff = cutoff.max(Some((file.millis, file.nonce)));
            }
            logs.insert(
                name.clone(),
                Retained {
                    kind: file.kind,
                    key: (file.millis, file.nonce),
                    bytes: body.len(),
                },
            );
            decoded.push(file);
        }
        Ok(Loaded {
            files: logs,
            state: load(decoded, self.0.limits.document_bytes)?,
            newest,
            update_files,
            bytes,
            cutoff,
        })
    }

    /// Handle all messages in one binary frame under the room's serialization lock.
    pub async fn handle(&self, session: &Session, bytes: &[u8]) -> Result<(), Fault> {
        if bytes.len() > self.0.limits.message_bytes {
            return Err(Fault::TooLarge);
        }
        let messages = messages(bytes, self.0.limits.frame_messages)?;
        let mut room = session.room.lock().await;
        let mut response_bytes = 0usize;
        for message in messages {
            let peer = room.peers.get(&session.id).ok_or(Fault::Forbidden)?;
            let writable = peer.write;
            match message {
                Message::Sync(SyncMessage::SyncStep2(update) | SyncMessage::Update(update)) => {
                    let Some((state, doc)) =
                        room.doc
                            .candidate(&update, writable, self.0.limits.document_bytes)?
                    else {
                        continue;
                    };
                    let existing = room.pending.get(&session.agent);
                    let (reserved_files, reserved_bytes) = room.write_reservations(&session.agent);
                    if room.files.len().saturating_add(reserved_files)
                        >= self.0.limits.max_log_files
                    {
                        return Err(Fault::Capacity);
                    }
                    if existing.is_none() && room.pending.len() >= self.0.limits.peers_per_room {
                        return Err(Fault::Capacity);
                    }
                    let pending = merge_updates_v1([
                        existing.map(|p| p.update.as_slice()).unwrap_or(&[0, 0]),
                        &update,
                    ])
                    .map_err(|_| Fault::Malformed)?;
                    let total: usize = room.pending.values().map(|p| p.update.len()).sum();
                    if room
                        .retained_bytes
                        .saturating_add(reserved_bytes)
                        .saturating_add(pending.len().saturating_add(16))
                        > self.0.limits.replay_limit(true)
                    {
                        return Err(Fault::Capacity);
                    }
                    if total
                        .saturating_sub(existing.map_or(0, |p| p.update.len()))
                        .saturating_add(pending.len())
                        > self.0.limits.document_bytes
                    {
                        return Err(Fault::Capacity);
                    }
                    {
                        let random = nonce()?;
                        let (retry, delay, attempts) = room
                            .pending
                            .remove(&session.agent)
                            .map(|p| (p.retry, p.delay, p.attempts))
                            .unwrap_or((Instant::now(), Duration::from_millis(500), None));
                        room.doc.replace(state, doc);
                        room.sequence += 1;
                        let revision = room.sequence;
                        let millis = millis().max(room.newest_ms);
                        let file = LogFile {
                            kind: LogKind::Update,
                            millis,
                            nonce: random,
                            update: pending.clone(),
                        };
                        room.pending.insert(
                            session.agent.clone(),
                            Pending {
                                update: pending,
                                revision,
                                file,
                                retry,
                                delay,
                                attempts,
                            },
                        );
                        room.remember_writer(&session.agent, self.0.limits.peers_per_room);
                        room.broadcast(
                            session.id,
                            Message::Sync(SyncMessage::Update(update)).encode_v1(),
                        );
                    }
                }
                Message::Awareness(update) => {
                    let frame = room.doc.presence(
                        session.id,
                        update,
                        self.0.limits.awareness_clients,
                        self.0.limits.message_bytes,
                    )?;
                    room.broadcast(session.id, frame);
                }
                other => {
                    let reply = room.doc.reply(other)?;
                    response_bytes = response_bytes.saturating_add(reply.len());
                    if response_bytes
                        > self
                            .0
                            .limits
                            .document_bytes
                            .saturating_add(self.0.limits.message_bytes)
                    {
                        return Err(Fault::Capacity);
                    }
                    if !reply.is_empty()
                        && room.peers[&session.id]
                            .tx
                            .try_send(Ok(reply.into()))
                            .is_err()
                    {
                        return Err(Fault::Capacity);
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn recheck(&self, session: &Session) -> Result<(), Fault> {
        let access = self
            .0
            .backend
            .access(&session.room_url, &session.agent)
            .await?;
        if !access.read {
            return Err(Fault::Forbidden);
        }
        if let Some(peer) = session.room.lock().await.peers.get_mut(&session.id) {
            // A ticket never upgrades; a revoked writer stays an observer for this connection.
            peer.write &= access.write;
        }
        Ok(())
    }

    pub async fn leave(&self, session: &Session) {
        let mut room = session.room.lock().await;
        room.peers.remove(&session.id);
        let removal = room.doc.leave(session.id);
        room.broadcast(session.id, removal);
        if room.peers.is_empty() {
            room.last_left = Instant::now();
        }
    }

    /// Stop compaction, then wait until every loaded room has stored the updates it accepted and
    /// writes nothing more. Call once no session can submit updates, before a final checkpoint
    /// of the store. Queued updates are retried at once; later failures keep their usual
    /// backoff. Returns the URLs of rooms that still hold unstored updates: after `limit`, or
    /// sooner when a room's log has no space for them.
    pub async fn settle(&self, limit: Duration) -> Vec<String> {
        self.0.settling.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + limit;
        let rooms: Vec<_> = {
            let rooms = self.0.rooms.lock().await;
            rooms
                .iter()
                .filter_map(|(name, ready)| Some((name.clone(), ready.borrow().clone()?.ok()?)))
                .collect()
        };
        for (_, room) in &rooms {
            let mut room = room.lock().await;
            let now = Instant::now();
            room.compact_retry = room.compact_retry.min(now);
            for batch in room.pending.values_mut() {
                batch.retry = batch.retry.min(now);
            }
        }
        let mut unstored = Vec::new();
        for (name, room) in rooms {
            loop {
                {
                    let room = room.lock().await;
                    if room.settled(&self.0.limits) || Instant::now() >= deadline {
                        if !room.pending.is_empty() {
                            unstored.push(name);
                        }
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        unstored.sort();
        unstored
    }

    fn spawn(
        &self,
        name: String,
        room: Arc<Mutex<Room>>,
        mut changes: broadcast::Receiver<String>,
    ) {
        let weak = Arc::downgrade(&self.0);
        let (stopped, mut stop) = tokio::sync::oneshot::channel::<()>();
        let listener_room = Arc::downgrade(&room);
        let listener_inner = weak.clone();
        let listener_name = name.clone();
        tokio::spawn(async move {
            loop {
                let change = tokio::select! {
                    _ = &mut stop => break,
                    change = changes.recv() => change,
                };
                let (Some(inner), Some(room)) = (listener_inner.upgrade(), listener_room.upgrade())
                else {
                    break;
                };
                let relay = Relay(inner);
                let result = match change {
                    Ok(file) => relay.ingest(&listener_name, &room, &file).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        relay.reload(&listener_name, &room).await.map(drop)
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if let Err(error) = result {
                    let mut guard = room.lock().await;
                    guard.needs_reload = true;
                    for peer in guard.peers.values() {
                        let _ = peer.end.send(Some(error));
                    }
                }
            }
        });
        tokio::spawn(async move {
            let _stopped = stopped;
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut retry = Instant::now();
            let mut backoff = Duration::from_millis(500);
            loop {
                tick.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let relay = Relay(inner);
                if Instant::now() >= retry {
                    let needs_reload = room.lock().await.needs_reload;
                    let result = if needs_reload {
                        relay.reload(&name, &room).await.map(drop)
                    } else {
                        relay.flush(&name, &room).await;
                        Ok(())
                    };
                    match result {
                        Ok(()) => {
                            backoff = Duration::from_millis(500);
                            retry = Instant::now();
                        }
                        Err(_) => {
                            retry = Instant::now() + backoff;
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                        }
                    }
                }
                let compact = {
                    let mut guard = room.lock().await;
                    let limits = &relay.0.limits;
                    let due = !relay.0.settling.load(Ordering::SeqCst)
                        && guard.pending.is_empty()
                        && (guard.update_files >= limits.compact_after
                            || guard.retained_bytes >= limits.document_bytes.saturating_mul(2))
                        && guard.update_files > 0;
                    // An interrupted cleanup can hold the space that a queued update needs.
                    let relieve = guard.cleanup.is_some()
                        && guard
                            .pending
                            .values()
                            .any(|batch| guard.blocked(limits, &batch.update));
                    guard.compacting = !guard.needs_reload
                        && Instant::now() >= guard.compact_retry
                        && (due || relieve);
                    guard.compacting
                };
                if compact {
                    let revision = room.lock().await.writers_revision;
                    let progressed = relay.compact(&name, &room).await.unwrap_or(false);
                    let mut guard = room.lock().await;
                    guard.compacting = false;
                    // A newly remembered writer may now be eligible; preserve its reset.
                    if guard.writers_revision == revision {
                        if progressed {
                            guard.compact_retry = Instant::now();
                            guard.compact_delay = Duration::from_secs(1);
                        } else {
                            guard.compact_retry = Instant::now() + guard.compact_delay;
                            guard.compact_delay =
                                (guard.compact_delay * 2).min(Duration::from_secs(60));
                        }
                    }
                }
                let mut guard = room.lock().await;
                if guard.peers.is_empty()
                    && guard.pending.is_empty()
                    && !guard.needs_reload
                    && guard.last_left.elapsed() >= Duration::from_secs(60)
                {
                    guard.unloading = true;
                    drop(guard);
                    relay.0.rooms.lock().await.remove(&name);
                    break;
                }
            }
        });
    }

    async fn compact(&self, name: &str, room: &Arc<Mutex<Room>>) -> Result<bool, Fault> {
        let writers = room.lock().await.writers.clone();
        let mut compactor = None;
        for agent in writers.into_iter().rev() {
            if self
                .0
                .backend
                .access(name, &agent)
                .await
                .is_ok_and(|a| a.read && a.write && a.delete)
            {
                compactor = Some(agent);
                break;
            }
        }
        let Some(agent) = compactor else {
            return Ok(false);
        };
        // Only an eligible compactor refreshes the folded set.
        let lone_snapshot = self.reload(name, room).await?;
        // Preserve the current-authority check after the refresh as well.
        if !self
            .0
            .backend
            .access(name, &agent)
            .await
            .is_ok_and(|a| a.read && a.write && a.delete)
        {
            return Ok(false);
        }
        let cleanup = {
            let guard = room.lock().await;
            guard
                .cleanup
                .clone()
                .filter(|c| guard.files.contains_key(&c.snapshot))
        };
        if let Some(cleanup) = cleanup {
            self.delete_folded(name, room, &agent, &cleanup.folded)
                .await?;
            return Ok(true);
        }
        let (snapshot, folded) = {
            let guard = room.lock().await;
            if !guard.pending.is_empty()
                || guard.needs_reload
                || self.0.settling.load(Ordering::SeqCst)
            {
                return Ok(false);
            }
            if let Some((name, state)) = lone_snapshot {
                // Check the current document after the authority check. Merge into
                // the snapshot so block boundaries are stable and deletions count.
                if guard.files.len() == 1
                    && guard.files.contains_key(&name)
                    && merge_updates_v1([state.as_slice(), &guard.doc.state])
                        .map_err(|_| Fault::Malformed)?
                        == state
                {
                    return Ok(true);
                }
            }
            let key = match guard.cutoff {
                Some((ms, suffix)) => match suffix.checked_add(1) {
                    Some(next) => (ms, next),
                    None => {
                        let Some(next_ms) = ms.checked_add(1) else {
                            return Ok(false);
                        };
                        if guard
                            .files
                            .values()
                            .any(|f| f.kind == LogKind::Update && f.key.0 == next_ms)
                        {
                            return Ok(false);
                        }
                        (next_ms, 0)
                    }
                },
                None => (guard.newest_ms, 0),
            };
            let snapshot = LogFile {
                kind: LogKind::Snapshot,
                millis: key.0,
                nonce: key.1,
                update: guard.doc.state.clone(),
            };
            let bytes = snapshot.update.len().saturating_add(16);
            if guard.retained_bytes.saturating_add(bytes) > self.0.limits.replay_limit(false)
                || guard.files.len() >= self.0.limits.max_log_files
            {
                return Ok(false);
            }
            (
                snapshot,
                guard
                    .files
                    .iter()
                    .map(|(n, f)| (n.clone(), f.kind))
                    .collect::<Vec<_>>(),
            )
        };
        // Reserve the confirmed snapshot's storage while ordinary admission continues.
        {
            let mut guard = room.lock().await;
            let bytes = snapshot.update.len().saturating_add(16);
            let pending: usize = guard
                .pending
                .values()
                .map(|p| p.update.len().saturating_add(16))
                .sum();
            if guard
                .retained_bytes
                .saturating_add(pending)
                .saturating_add(bytes)
                > self.0.limits.replay_limit(false)
                || guard.files.len().saturating_add(guard.pending.len())
                    >= self.0.limits.max_log_files
            {
                return Ok(false);
            }
            guard.flushing = Some((agent.clone(), 0, bytes));
        }
        let created = self.0.backend.create(name, &agent, &snapshot).await;
        let mut guard = room.lock().await;
        guard.flushing = None;
        let file = created?;
        Self::retain(&mut guard, file.clone(), &snapshot);
        guard.cleanup = Some(Cleanup {
            snapshot: file,
            folded: folded.clone(),
        });
        guard.cutoff = guard.cutoff.max(Some((snapshot.millis, snapshot.nonce)));
        drop(guard);
        self.delete_folded(name, room, &agent, &folded).await?;
        Ok(true)
    }

    async fn delete_folded(
        &self,
        name: &str,
        room: &Arc<Mutex<Room>>,
        agent: &Agent,
        folded: &[(String, LogKind)],
    ) -> Result<(), Fault> {
        // Delete folded snapshots first so a failure there preserves all folded updates.
        for kind in [LogKind::Snapshot, LogKind::Update] {
            for (file, _) in folded.iter().filter(|(_, k)| *k == kind) {
                let held = {
                    let guard = room.lock().await;
                    if self.0.settling.load(Ordering::SeqCst) && guard.pending.is_empty() {
                        // Replay tolerates the rest, and a later start folds them again.
                        return Ok(());
                    }
                    guard.files.contains_key(file)
                };
                if held {
                    match self.0.backend.delete(name, agent, file).await {
                        Ok(()) | Err(Fault::NotFound) => {}
                        Err(error) => return Err(error),
                    }
                }
                let mut guard = room.lock().await;
                if let Some(removed) = guard.files.remove(file) {
                    guard.retained_bytes = guard.retained_bytes.saturating_sub(removed.bytes);
                    guard.update_files -= usize::from(removed.kind == LogKind::Update);
                }
                if let Some(cleanup) = &mut guard.cleanup {
                    cleanup.folded.retain(|(n, _)| n != file);
                }
            }
        }
        room.lock().await.cleanup = None;
        Ok(())
    }

    fn retain(room: &mut Room, name: String, file: &LogFile) {
        if let std::collections::hash_map::Entry::Vacant(entry) = room.files.entry(name) {
            let bytes = file.update.len().saturating_add(16);
            entry.insert(Retained {
                kind: file.kind,
                key: (file.millis, file.nonce),
                bytes,
            });
            room.retained_bytes = room.retained_bytes.saturating_add(bytes);
            room.update_files += usize::from(file.kind == LogKind::Update);
        }
        room.newest_ms = room.newest_ms.max(file.millis);
    }

    async fn flush(&self, name: &str, room: &Arc<Mutex<Room>>) {
        let authors: Vec<_> = room.lock().await.pending.keys().cloned().collect();
        for agent in authors {
            let reconcile = {
                let guard = room.lock().await;
                let Some(batch) = guard.pending.get(&agent) else {
                    continue;
                };
                if batch.retry > Instant::now() {
                    continue;
                }
                batch.attempts.is_some()
            };
            // Refresh before reserving another copy, even when it would exceed the bounds.
            if reconcile && self.reload(name, room).await.is_err() {
                if let Some(held) = room.lock().await.pending.get_mut(&agent) {
                    held.back_off();
                }
                continue;
            }
            let (file, revision, status) = {
                let guard = &mut *room.lock().await;
                let blocked = guard
                    .pending
                    .get(&agent)
                    .is_some_and(|batch| guard.blocked(&self.0.limits, &batch.update));
                let Some(batch) = guard.pending.get_mut(&agent) else {
                    continue;
                };
                let status = if let Some(attempts) = &batch.attempts {
                    let status = attempts.status(&guard.files, guard.cutoff);
                    if attempts.revision == batch.revision && status.replayable {
                        guard.pending.remove(&agent);
                        continue;
                    }
                    status
                } else {
                    AttemptStatus::default()
                };
                let bytes = batch.update.len().saturating_add(16);
                if blocked {
                    // A listing may lag the create. Keep its keys until we can retry.
                    if reconcile {
                        batch.back_off();
                    }
                    continue;
                }
                // A snapshot can commit after the listing but before this create.
                batch.file.millis = millis().max(batch.file.millis).max(guard.newest_ms);
                guard.flushing = Some((agent.clone(), batch.revision, bytes));
                (batch.file.clone(), batch.revision, status)
            };
            // Keep previous failures visible to admission throughout the create.
            let created = self.0.backend.create(name, &agent, &file).await;
            let mut guard = room.lock().await;
            guard.flushing = None;
            let cutoff = guard.cutoff;
            let failed = created.is_err();
            if let Ok(path) = created {
                Self::retain(&mut guard, path, &file);
            }
            let Some(held) = guard.pending.get_mut(&agent) else {
                continue;
            };
            let previous = held.attempts.take();
            if failed || status.unseen_files > 0 {
                // Carry only unobserved copies forward, even across revisions.
                // Count this call separately even when it repeats a timestamp.
                let mut attempts = CreateAttempts {
                    revision,
                    nonce: file.nonce,
                    timestamps: previous
                        .filter(|attempts| attempts.revision == revision)
                        .map(|attempts| attempts.timestamps)
                        .unwrap_or_default(),
                    calls: status.unseen_files.saturating_add(1),
                    bytes: status
                        .unseen_bytes
                        .saturating_add(file.update.len().saturating_add(16)),
                };
                attempts.record_timestamp(file.millis, cutoff);
                held.attempts = Some(attempts);
                // A successful retry can refresh the inventory on the next tick.
                if failed {
                    held.back_off();
                }
            } else if let Some(cutoff) = cutoff.filter(|cutoff| file.millis < cutoff.0) {
                held.file.millis = held.file.millis.max(cutoff.0);
                held.retry = Instant::now();
            } else if held.revision == revision {
                guard.pending.remove(&agent);
            }
        }
    }

    async fn ingest(&self, name: &str, room: &Arc<Mutex<Room>>, file: &str) -> Result<(), Fault> {
        if room.lock().await.files.contains_key(file) {
            return Ok(());
        }
        let bytes = match self.0.backend.read(file).await {
            Ok(bytes) => bytes,
            Err(_) => return self.reload(name, room).await.map(drop),
        };
        if !bytes.starts_with(b"JYU1") && !bytes.starts_with(b"JYS1") {
            return Ok(());
        }
        if bytes.len() > self.0.limits.document_bytes.saturating_add(16) {
            return Err(Fault::TooLarge);
        }
        let log = LogFile::decode(&bytes)?;
        let mut guard = room.lock().await;
        // The notification may race completion of our own create.
        if guard.files.contains_key(file) {
            return Ok(());
        }
        if guard.files.len() >= self.0.limits.max_log_files {
            return Err(Fault::Capacity);
        }
        if guard.retained_bytes.saturating_add(bytes.len()) > self.0.limits.replay_limit(false) {
            return Err(Fault::TooLarge);
        }
        let skip = guard.cutoff.is_some_and(|cutoff| match log.kind {
            LogKind::Update => log.millis < cutoff.0,
            LogKind::Snapshot => (log.millis, log.nonce) < cutoff,
        });
        if !skip
            && guard
                .doc
                .merge(&log.update, true, self.0.limits.document_bytes)?
        {
            guard.broadcast(
                0,
                Message::Sync(SyncMessage::Update(log.update.clone())).encode_v1(),
            );
        }
        if log.kind == LogKind::Snapshot {
            guard.cutoff = guard.cutoff.max(Some((log.millis, log.nonce)));
        }
        Self::retain(&mut guard, file.into(), &log);
        Ok(())
    }

    // Return a lone snapshot for the compactor to compare with the live document.
    async fn reload(
        &self,
        name: &str,
        room: &Arc<Mutex<Room>>,
    ) -> Result<Option<(String, Vec<u8>)>, Fault> {
        let started: BTreeSet<_> = room.lock().await.files.keys().cloned().collect();
        let mut loaded = self.read_room(name, &started).await?;
        let snapshot = if loaded.update_files == 0 && loaded.files.len() == 1 {
            loaded.files.keys().next().cloned()
        } else {
            None
        };
        let mut guard = room.lock().await;
        // Retain files committed and recorded after this read's starting inventory.
        for (file, retained) in &guard.files {
            if !started.contains(file) {
                loaded.files.entry(file.clone()).or_insert(*retained);
            }
        }
        // A compaction may have deleted a starting file after this read observed it.
        loaded
            .files
            .retain(|file, _| !started.contains(file) || guard.files.contains_key(file));
        let retained_bytes = loaded.files.values().map(|file| file.bytes).sum();
        let update_files = loaded
            .files
            .values()
            .filter(|file| file.kind == LogKind::Update)
            .count();
        guard.files = loaded.files;
        guard.retained_bytes = retained_bytes;
        guard.update_files = update_files;
        if guard.files.len() > self.0.limits.max_log_files {
            return Err(Fault::Capacity);
        }
        if guard.retained_bytes > self.0.limits.replay_limit(false) {
            return Err(Fault::TooLarge);
        }
        if guard
            .doc
            .merge(&loaded.state, true, self.0.limits.document_bytes)?
        {
            let update = if snapshot.is_some() {
                loaded.state.clone()
            } else {
                std::mem::take(&mut loaded.state)
            };
            guard.broadcast(0, Message::Sync(SyncMessage::Update(update)).encode_v1());
        }
        guard.cutoff = guard.cutoff.max(loaded.cutoff);
        guard.needs_reload = false;
        guard.newest_ms = guard.newest_ms.max(loaded.newest);
        Ok(snapshot.map(|name| (name, loaded.state)))
    }
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn nonce() -> Result<u32, Fault> {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).map_err(|_| Fault::Store)?;
    Ok(u32::from_be_bytes(bytes))
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
