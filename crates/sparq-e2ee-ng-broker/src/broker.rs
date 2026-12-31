//! The broker as a state machine: frames in, frames out, time as an argument.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use sparq_e2ee_ng::broker_protocol::{
    peek_request_id, Cursor, EpochAdvance, ErrorCode, HelloAck, OpaqueBlock, OpenAuth,
    PublishEvent, Request, Response, WireLimits, HEADER_MODE_OPAQUE, MAX_HANDSHAKE_BYTES,
    PROTOCOL_V0,
};
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, Limits, Reader};
use sparq_e2ee_ng::ids::{BlockId, Challenge, CommitId, Epoch, LogId, TopicId};
use sparq_e2ee_ng::sign::PUBLIC_KEY_LEN;
use sparq_e2ee_ng::{Error, SUITE_V0};

use crate::journal::Journal;
use crate::log::LogRecord;
use crate::state::{Entry, Mutation, State, Topic};

/// Limits, quotas and policy of one broker.
#[derive(Debug, Clone)]
pub struct BrokerConfig {
    /// Per-connection ceilings, stated to every client.
    pub limits: WireLimits,
    /// Most connections at once.
    pub max_connections: usize,
    /// Most topics. A topic that was retired or ever pinned counts for ever:
    /// forgetting one would let an old grant bring it back, or somebody else
    /// become its admin.
    pub max_topics: usize,
    /// Most stored bytes per topic.
    pub max_topic_bytes: u64,
    /// Most stored bytes overall, counting encoded blocks. Blocks are held in
    /// memory, also with a journal, and with the smallest blocks the bookkeeping
    /// is larger than the blocks. A [`crate::Server`] needs more for messages in
    /// transit, see [`crate::ServerConfig::max_unsent_bytes`].
    pub max_total_bytes: u64,
    /// Seconds after its last upload at which an unpinned block is dropped;
    /// `u64::MAX` keeps everything.
    pub unpinned_ttl_secs: u64,
    /// Admin keys whose grants and advances are accepted, also for topics that
    /// exist already. With `None` the first valid grant for an unknown topic
    /// decides who its admin is, so anyone who can connect can use up the quotas,
    /// and anyone who knows the id of an expired topic that was never pinned can
    /// take it over.
    pub admins: Option<BTreeSet<[u8; PUBLIC_KEY_LEN]>>,
}

impl Default for BrokerConfig {
    fn default() -> Self {
        BrokerConfig {
            limits: WireLimits::default(),
            max_connections: 256,
            max_topics: 1 << 16,
            max_topic_bytes: 256 << 20,
            max_total_bytes: 1 << 30,
            unpinned_ttl_secs: 7 * 24 * 3600,
            admins: None,
        }
    }
}

/// A connection of one [`Broker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ConnectionId(u64);

/// What to do after a frame was handled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// The frame to send back.
    pub reply: Vec<u8>,
    /// Whether to close the connection after sending it.
    pub close: bool,
}

/// What one retention pass dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Blocks dropped.
    pub blocks: u64,
    /// Their bytes.
    pub bytes: u64,
}

/// What a connection may do on an open topic.
#[derive(Debug, Clone, Copy)]
enum Role {
    Reader,
    Publisher([u8; PUBLIC_KEY_LEN], Validity),
    Admin(Validity),
}

#[derive(Debug)]
struct Open {
    role: Role,
    /// The log of the topic for which `role` was granted. A topic that expired
    /// and was created again may have another admin.
    log: LogId,
    /// With a subscription, the last log position looked at.
    subscribed: Option<Cursor>,
}

#[derive(Debug)]
struct Connection {
    challenge: Challenge,
    negotiated: bool,
    open: BTreeMap<TopicId, Open>,
    /// Topic served last by [`Broker::poll`], for a fair turn.
    last_polled: Option<TopicId>,
    window_start: u64,
    requests: u64,
    bytes: u64,
}

type LogSink = Box<dyn FnMut(&LogRecord) + Send>;
type Handled = Result<Response, ErrorCode>;

/// An opaque broker without IO: [`Self::receive`] handles one frame and
/// [`Self::poll`] yields unrequested ones. It keeps no queue per connection. A
/// subscription is a position in the topic's log, so a slow subscriber costs
/// nothing and misses nothing that is still stored.
///
/// Times are unix seconds supplied by the caller.
pub struct Broker {
    cfg: BrokerConfig,
    state: State,
    connections: BTreeMap<u64, Connection>,
    next_connection: u64,
    journal: Option<Journal>,
    log: Option<LogSink>,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Broker")
            .field("connections", &self.connections.len())
            .field("topics", &self.state.topics.len())
            .field("bytes", &self.state.bytes)
            .field("durable", &self.journal.is_some())
            .finish_non_exhaustive()
    }
}

/// One journal record: the changes of one request.
fn encode_batch(changes: &[Mutation]) -> Vec<u8> {
    let items: Vec<Vec<u8>> = changes.iter().map(|m| enc_bytes(&m.encode())).collect();
    enc_array(&items)
}

fn replay_batch(state: &mut State, payload: &[u8]) -> Result<(), Error> {
    let limits = Limits {
        max_str_len: payload.len(),
        max_array_len: payload.len(),
        ..Limits::default()
    };
    let mut r = Reader::new(payload, limits);
    for _ in 0..r.array_header()? {
        state.apply(Mutation::decode(r.bytes()?)?)?;
    }
    r.finish()
}

/// Bytes an id takes in a message.
const ID_BYTES: usize = 34;

impl Broker {
    /// A broker that stores in memory only: a restart loses everything, and
    /// clients upload again. Fails on limits that contradict each other.
    pub fn new(cfg: BrokerConfig) -> Result<Self, Error> {
        cfg.limits.validate()?;
        Ok(Broker {
            cfg,
            state: State::default(),
            connections: BTreeMap::new(),
            next_connection: 1,
            journal: None,
            log: None,
        })
    }

    /// A broker that appends every change to the journal at `path`, creating it
    /// if needed, and answers a change only once it is on disk.
    ///
    /// This survives a crash of the process or the machine, as far as the disk
    /// keeps what it reports as synced. It is one file on one disk: neither
    /// replication nor a backup. A last record that is incomplete or fails its
    /// checksum is dropped, see [`Self::dropped_on_open`]; damage elsewhere is an
    /// error. Only one broker may use a journal at a time.
    ///
    /// Opening writes the state to a new file, because the end of the old one may
    /// never have reached the disk. That needs room for a second copy, as does
    /// each later rewrite by [`Self::collect_garbage`].
    ///
    /// Fails if a stored block is larger than `cfg` allows.
    pub fn open(cfg: BrokerConfig, path: &Path) -> io::Result<Self> {
        let mut broker = Broker::new(cfg).map_err(io::Error::other)?;
        let state = &mut broker.state;
        let replay = |p: &[u8]| replay_batch(state, p).map_err(|e| e.to_string());
        let mut journal = Journal::read(path, replay)?;
        // Clients refuse blocks over the limit they were told.
        let largest = state.largest_block();
        if largest > broker.cfg.limits.max_block_bytes {
            let msg = format!("a stored block has {largest} bytes, over the block limit");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
        }
        journal.rewrite(state.dump().map(|m| encode_batch(&[m])))?;
        broker.journal = Some(journal);
        Ok(broker)
    }

    /// Bytes at the end of the journal that [`Self::open`] dropped as an
    /// unusable last record. Normally this is a change that was being written
    /// during a crash and was never acknowledged, but a disk error in the last
    /// record looks the same.
    pub fn dropped_on_open(&self) -> u64 {
        self.journal.as_ref().map_or(0, Journal::dropped)
    }

    /// Send a [`LogRecord`] per request to `sink`.
    pub fn with_log(mut self, sink: impl FnMut(&LogRecord) + Send + 'static) -> Self {
        self.log = Some(Box::new(sink));
        self
    }

    /// Admit a connection, or `None` when [`BrokerConfig::max_connections`] are
    /// open.
    pub fn connect(&mut self, now: u64) -> Option<ConnectionId> {
        if self.connections.len() >= self.cfg.max_connections {
            return None;
        }
        let id = self.next_connection;
        self.next_connection += 1;
        let c = Connection {
            challenge: Challenge::random(),
            negotiated: false,
            open: BTreeMap::new(),
            last_polled: None,
            window_start: now,
            requests: 0,
            bytes: 0,
        };
        self.connections.insert(id, c);
        Some(ConnectionId(id))
    }

    /// Forget a connection.
    pub fn disconnect(&mut self, id: ConnectionId) {
        self.connections.remove(&id.0);
    }

    pub(crate) fn limits(&self) -> WireLimits {
        self.cfg.limits
    }

    /// Whether the connection has completed a `Hello`.
    pub(crate) fn is_negotiated(&self, id: ConnectionId) -> bool {
        self.connections.get(&id.0).is_some_and(|c| c.negotiated)
    }

    /// The largest frame this connection may send now. A transport checks a
    /// declared length against it before it buffers the frame. Only an admitted
    /// publisher, who can upload, gets the full message size.
    pub fn frame_limit(&self, id: ConnectionId) -> u64 {
        let limits = &self.cfg.limits;
        match self.connections.get(&id.0) {
            Some(c) if c.negotiated => {
                let publishes = |o: &Open| matches!(o.role, Role::Publisher(..));
                if c.open.values().any(publishes) {
                    limits.max_message_bytes
                } else {
                    limits.max_blockless_bytes()
                }
            }
            _ => MAX_HANDSHAKE_BYTES,
        }
    }

    /// Handle one frame.
    pub fn receive(&mut self, id: ConnectionId, now: u64, frame: &[u8]) -> Turn {
        let received = frame.len() as u64;
        let request_id = peek_request_id(frame).unwrap_or(0);
        let mut kind = "frame";
        let mut close = false;
        let result = if received > self.frame_limit(id) {
            close = true;
            Err(ErrorCode::LimitExceeded)
        } else {
            self.charge(id, now, 1, received)
                .and_then(|()| self.decode(id, frame))
                .and_then(|req| {
                    kind = req.name();
                    self.dispatch(id, now, req)
                })
        };
        let error = result.as_ref().err().copied();
        let reply = result.unwrap_or_else(Response::Error).encode(request_id);
        if let Some(c) = self.connections.get_mut(&id.0) {
            c.bytes = c.bytes.saturating_add(reply.len() as u64);
            // Refused frames cost work too. A client that keeps sending through
            // its refusals is cut off.
            close |= c.requests > self.cfg.limits.max_requests_per_window.saturating_mul(2);
        } else {
            close = true;
        }
        if let Some(log) = &mut self.log {
            log(&LogRecord {
                connection: id.0,
                kind,
                received,
                sent: reply.len() as u64,
                error,
            });
        }
        Turn { reply, close }
    }

    /// Start a new window if the old one is over, then use up `requests` and
    /// `bytes` of it.
    fn charge(
        &mut self,
        id: ConnectionId,
        now: u64,
        requests: u64,
        bytes: u64,
    ) -> Result<(), ErrorCode> {
        let limits = &self.cfg.limits;
        let c = self
            .connections
            .get_mut(&id.0)
            .ok_or(ErrorCode::NotNegotiated)?;
        // A clock set back also starts a new window.
        if now < c.window_start || now - c.window_start >= limits.rate_window_secs {
            (c.window_start, c.requests, c.bytes) = (now, 0, 0);
        }
        c.requests = c.requests.saturating_add(requests);
        if c.requests > limits.max_requests_per_window || c.bytes >= limits.max_bytes_per_window {
            return Err(ErrorCode::RateLimited);
        }
        c.bytes = c.bytes.saturating_add(bytes);
        Ok(())
    }

    fn decode(&self, id: ConnectionId, frame: &[u8]) -> Result<Request, ErrorCode> {
        let limits = match self.connections.get(&id.0) {
            Some(c) if c.negotiated => self.cfg.limits.parser_limits(),
            _ => WireLimits::handshake_parser_limits(),
        };
        match Request::decode(frame, limits) {
            Ok((0, _)) => Err(ErrorCode::Protocol),
            Ok((_, req)) => Ok(req),
            Err(Error::LimitExceeded(_)) => Err(ErrorCode::LimitExceeded),
            Err(Error::UnknownSuite) => Err(ErrorCode::Unsupported),
            Err(_) => Err(ErrorCode::Protocol),
        }
    }

    fn dispatch(&mut self, id: ConnectionId, now: u64, req: Request) -> Handled {
        let conn = self
            .connections
            .get(&id.0)
            .ok_or(ErrorCode::NotNegotiated)?;
        if let Request::Hello {
            versions,
            suites,
            header_modes,
        } = &req
        {
            return self.hello(id, versions, suites, header_modes);
        }
        if !conn.negotiated {
            return Err(ErrorCode::NotNegotiated);
        }
        match req {
            Request::OpenRepo { topic, epoch, auth } => {
                self.open_topic(id, now, topic, epoch, auth)
            }
            Request::PinRepo { topic, pinned } => self.pin(id, now, topic, pinned),
            Request::RepoPinStatus { topic } => {
                let t = self.opened(id, &topic)?;
                Ok(Response::PinStatus {
                    pinned: t.pinned,
                    blocks: t.blocks.len() as u64,
                    bytes: t.bytes,
                })
            }
            Request::TopicSub { topic, after } => {
                let t = self.opened(id, &topic)?;
                let from = Cursor {
                    log: t.log_id,
                    seq: after.map_or(t.last_seq, |c| resume(t, c)),
                };
                if let Some(o) = self.open_mut(id, &topic) {
                    o.subscribed = Some(from);
                }
                Ok(Response::Ok)
            }
            Request::TopicUnsub { topic } => {
                if let Some(c) = self.connections.get_mut(&id.0) {
                    c.open.remove(&topic);
                }
                Ok(Response::Ok)
            }
            Request::TopicSyncReq { topic, after } => {
                let t = self.opened(id, &topic)?;
                Ok(sync_page(t, after, self.cfg.limits.max_ids_per_request))
            }
            Request::BlocksExist { topic, ids } => {
                let t = self.opened(id, &topic)?;
                let present = ids.iter().map(|b| t.blocks.contains_key(b)).collect();
                Ok(Response::Exist { present })
            }
            Request::BlocksGet { topic, ids } => {
                let t = self.opened(id, &topic)?;
                let get = |b: &BlockId| t.blocks.get(b).map(|b| b.block.clone());
                let (found, missing, deferred) = self.fill(ids, get);
                Ok(Response::Blocks {
                    found,
                    missing,
                    deferred,
                })
            }
            Request::CommitGet { topic, commits } => {
                let t = self.opened(id, &topic)?;
                let get = |c: &CommitId| Some(t.blocks.get(t.digests.get(c)?)?.block.clone());
                let (found, missing, deferred) = self.fill(commits, get);
                Ok(Response::Commits {
                    found,
                    missing,
                    deferred,
                })
            }
            Request::BlocksPut { topic, blocks } => self.put(id, now, topic, blocks),
            Request::PublishEvent(p) => self.publish(id, now, p),
            Request::EpochAdvance(a) => self.advance(now, a),
            _ => Err(ErrorCode::Unsupported),
        }
    }

    fn hello(
        &mut self,
        id: ConnectionId,
        versions: &[u64],
        suites: &[String],
        header_modes: &[String],
    ) -> Handled {
        if !versions.contains(&PROTOCOL_V0)
            || !suites.iter().any(|s| s == SUITE_V0)
            || !header_modes.iter().any(|m| m == HEADER_MODE_OPAQUE)
        {
            return Err(ErrorCode::Unsupported);
        }
        let c = self
            .connections
            .get_mut(&id.0)
            .ok_or(ErrorCode::NotNegotiated)?;
        c.negotiated = true;
        Ok(Response::HelloAck(HelloAck {
            limits: self.cfg.limits,
            challenge: c.challenge,
            unpinned_ttl_secs: self.cfg.unpinned_ttl_secs,
            max_topic_bytes: self.cfg.max_topic_bytes,
        }))
    }

    fn open_topic(
        &mut self,
        id: ConnectionId,
        now: u64,
        topic: TopicId,
        epoch: Epoch,
        auth: Option<OpenAuth>,
    ) -> Handled {
        let conn = self
            .connections
            .get(&id.0)
            .ok_or(ErrorCode::NotNegotiated)?;
        let max_open = self.cfg.limits.max_open_topics;
        if !conn.open.contains_key(&topic) && conn.open.len() as u64 >= max_open {
            return Err(ErrorCode::LimitExceeded);
        }
        let known = self.state.topics.get(&topic);
        if known.is_some_and(|t| t.epoch != epoch) {
            return Err(ErrorCode::EpochMismatch);
        }
        let mut role = Role::Reader;
        if let Some(a) = auth {
            let g = &a.grant;
            if g.topic != topic || g.epoch != epoch || !g.is_valid_at(now) {
                return Err(ErrorCode::NotAdmitted);
            }
            if !self.accepts_admin(&g.admin) {
                return Err(ErrorCode::NotAdmitted);
            }
            a.verify(&conn.challenge)
                .map_err(|_| ErrorCode::BadSignature)?;
            role = match g.publisher {
                Some(p) => Role::Publisher(p, g.validity),
                None => Role::Admin(g.validity),
            };
            match known {
                Some(t) if t.admin != g.admin => return Err(ErrorCode::NotAdmitted),
                Some(_) => {}
                None => {
                    if self.state.topics.len() >= self.cfg.max_topics {
                        return Err(ErrorCode::QuotaExceeded);
                    }
                    let admin = g.admin;
                    self.commit(vec![Mutation::Topic {
                        topic,
                        epoch,
                        admin,
                        at: now,
                    }])?;
                }
            }
        } else if known.is_none() {
            return Err(ErrorCode::NotFound);
        }
        let log = self
            .state
            .topics
            .get(&topic)
            .ok_or(ErrorCode::Unavailable)?
            .log_id;
        if let Some(c) = self.connections.get_mut(&id.0) {
            c.open
                .entry(topic)
                .and_modify(|o| (o.role, o.log) = (role, log))
                .or_insert(Open {
                    role,
                    log,
                    subscribed: None,
                });
        }
        Ok(Response::Ok)
    }

    fn accepts_admin(&self, admin: &[u8; PUBLIC_KEY_LEN]) -> bool {
        self.cfg.admins.as_ref().is_none_or(|a| a.contains(admin))
    }

    fn pin(&mut self, id: ConnectionId, now: u64, topic: TopicId, pinned: bool) -> Handled {
        let t = self.opened(id, &topic)?;
        match self.role(id, &topic, now)? {
            Role::Admin(_) => {}
            // Members removed by the epoch change still hold old grants.
            Role::Publisher(..) if t.retired.is_some() => return Err(ErrorCode::Retired),
            Role::Publisher(..) => {}
            Role::Reader => return Err(ErrorCode::NotAdmitted),
        }
        if t.pinned != pinned {
            self.commit(vec![Mutation::Pin { topic, pinned }])?;
        }
        Ok(Response::Ok)
    }

    fn put(
        &mut self,
        id: ConnectionId,
        now: u64,
        topic: TopicId,
        blocks: Vec<OpaqueBlock>,
    ) -> Handled {
        let t = self.opened(id, &topic)?;
        if t.retired.is_some() {
            return Err(ErrorCode::Retired);
        }
        if !matches!(self.role(id, &topic, now)?, Role::Publisher(..)) {
            return Err(ErrorCode::NotAdmitted);
        }
        let total = blocks.len() as u64;
        let mut added = 0u64;
        let mut fresh: BTreeMap<BlockId, OpaqueBlock> = BTreeMap::new();
        let mut changes = Vec::with_capacity(blocks.len());
        for block in blocks {
            let block_id = block.id();
            let stored = t.blocks.get(&block_id).map(|b| &b.block);
            match stored.or(fresh.get(&block_id)) {
                Some(b) if *b != block => return Err(ErrorCode::Conflict),
                Some(_) => changes.push(Mutation::Touch {
                    topic,
                    id: block_id,
                    at: now,
                }),
                None => {
                    added += block.bytes().len() as u64;
                    fresh.insert(block_id, block.clone());
                    changes.push(Mutation::Block {
                        topic,
                        block,
                        at: now,
                    });
                }
            }
        }
        if added > 0
            && (t.bytes.saturating_add(added) > self.cfg.max_topic_bytes
                || self.state.bytes.saturating_add(added) > self.cfg.max_total_bytes)
        {
            return Err(ErrorCode::QuotaExceeded);
        }
        let stored = fresh.len() as u64;
        self.commit(changes)?;
        Ok(Response::Stored {
            stored,
            duplicate: total - stored,
        })
    }

    fn publish(&mut self, id: ConnectionId, now: u64, p: PublishEvent) -> Handled {
        let t = self.opened(id, &p.topic)?;
        if t.epoch != p.epoch {
            return Err(ErrorCode::EpochMismatch);
        }
        match self.role(id, &p.topic, now)? {
            Role::Publisher(key, _) if key == p.publisher => {}
            _ => return Err(ErrorCode::NotAdmitted),
        }
        let commit = p.commit;
        let published = |t: &Topic| {
            let (seq, _) = t.announcement(&commit)?;
            let cursor = Cursor {
                log: t.log_id,
                seq: *seq,
            };
            Some(Response::Published { commit, cursor })
        };
        // Also after retirement: this is the answer to a repeated request.
        if let Some(r) = published(t) {
            return Ok(r);
        }
        if t.retired.is_some() {
            return Err(ErrorCode::Retired);
        }
        p.verify().map_err(|_| ErrorCode::BadSignature)?;
        let root = t.blocks.get(&p.root_block).ok_or(ErrorCode::NotFound)?;
        if root.commit != commit {
            return Err(ErrorCode::Conflict);
        }
        let topic = p.topic;
        self.commit(vec![Mutation::Announce(p)])?;
        self.state
            .topics
            .get(&topic)
            .and_then(published)
            .ok_or(ErrorCode::Unavailable)
    }

    /// The admin signature is the authority here; the topic need not be open.
    fn advance(&mut self, now: u64, a: EpochAdvance) -> Handled {
        let old = self
            .state
            .topics
            .get(&a.old_topic)
            .ok_or(ErrorCode::NotFound)?;
        if !self.accepts_admin(&old.admin) {
            return Err(ErrorCode::NotAdmitted);
        }
        a.verify(&old.admin).map_err(|_| ErrorCode::BadSignature)?;
        match &old.retired {
            Some(done) if *done == a => return Ok(Response::Ok),
            Some(_) => return Err(ErrorCode::Retired),
            None if old.epoch != a.old_epoch => return Err(ErrorCode::EpochMismatch),
            None => {}
        }
        let mut changes = Vec::new();
        match self.state.topics.get(&a.new_topic) {
            // A member of the new epoch may have opened its topic already, and another device
            // of the admin may have ended that epoch, too.
            Some(t) if t.admin == old.admin && t.epoch == a.new_epoch => {}
            Some(_) => return Err(ErrorCode::Conflict),
            None if self.state.topics.len() >= self.cfg.max_topics => {
                return Err(ErrorCode::QuotaExceeded)
            }
            None => changes.push(Mutation::Topic {
                topic: a.new_topic,
                epoch: a.new_epoch,
                admin: old.admin,
                at: now,
            }),
        }
        if old.pinned {
            // The pin goes on to the last epoch, as if they had ended in order.
            let mut ended = Some(&a);
            while let Some(step) = ended {
                changes.push(Mutation::Pin {
                    topic: step.new_topic,
                    pinned: true,
                });
                if step.release_old {
                    changes.push(Mutation::Pin {
                        topic: step.old_topic,
                        pinned: false,
                    });
                }
                let next = self.state.topics.get(&step.new_topic);
                ended = next.and_then(|t| t.retired.as_ref());
            }
        }
        changes.push(Mutation::Retire(a));
        self.commit(changes)?;
        Ok(Response::Ok)
    }

    /// Look up as many items as fit into one frame. A repeated id counts once.
    fn fill<T: Ord + Copy>(
        &self,
        ids: Vec<T>,
        get: impl Fn(&T) -> Option<OpaqueBlock>,
    ) -> (Vec<OpaqueBlock>, Vec<T>, Vec<T>) {
        let wanted: BTreeSet<T> = ids.into_iter().collect();
        // Room for every id in a list, and for the frame around them.
        let reserved = (wanted.len() * ID_BYTES) as u64 + 64;
        let mut room = self.cfg.limits.max_message_bytes.saturating_sub(reserved);
        let (mut found, mut missing, mut deferred) = (Vec::new(), Vec::new(), Vec::new());
        for id in wanted {
            match get(&id) {
                None => missing.push(id),
                Some(b) => {
                    // At most a 5-byte string head per block.
                    let n = b.bytes().len() as u64 + 5;
                    if n <= room {
                        room -= n;
                        found.push(b);
                    } else {
                        deferred.push(id);
                    }
                }
            }
        }
        (found, missing, deferred)
    }

    /// The next unrequested frame for a connection. Call it until it returns
    /// `None`, and only when the connection can take more.
    pub fn poll(&mut self, id: ConnectionId, now: u64) -> Option<Vec<u8>> {
        self.charge(id, now, 0, 0).ok()?;
        let c = self.connections.get_mut(&id.0)?;
        let start = c.last_polled;
        // Topics after the last one served, then the rest.
        let after = c.open.iter().filter(|(t, _)| Some(**t) > start);
        let rest = c.open.iter().filter(|(t, _)| Some(**t) <= start);
        let order: Vec<TopicId> = after
            .chain(rest)
            .filter(|(_, o)| o.subscribed.is_some())
            .map(|(t, _)| *t)
            .collect();
        for topic in order {
            // A topic that expired may come back under the same grant.
            let Some(t) = self.state.topics.get(&topic) else {
                continue;
            };
            let open = c.open.get_mut(&topic)?;
            let after = resume(t, open.subscribed?);
            let next = t.announced.range(after + 1..).next();
            let next = next.and_then(|(_, root)| t.blocks.get(root)?.announced.as_ref());
            let cursor = Cursor {
                log: t.log_id,
                seq: next.map_or(t.last_seq, |(seq, _)| *seq),
            };
            open.subscribed = Some(cursor);
            let mut push = next.map(|(_, p)| Response::Event {
                announcement: p.clone(),
                cursor,
            });
            if push.is_none() {
                if let Some(a) = &t.retired {
                    open.subscribed = None;
                    push = Some(Response::TopicRetired {
                        topic,
                        transition_commit: a.transition_commit,
                    });
                }
            }
            if let Some(p) = push {
                let frame = p.encode(0);
                c.last_polled = Some(topic);
                c.bytes = c.bytes.saturating_add(frame.len() as u64);
                return Some(frame);
            }
        }
        None
    }

    /// Drop what the retention policy allows. Rewrite the journal once most of it
    /// is history, or after a failed write, which until then makes the broker
    /// refuse changes. Call it from time to time.
    ///
    /// Dropped blocks stay in the journal file until it is rewritten. Between two
    /// calls the file grows with every change that is accepted, also by repeated
    /// uploads and pin changes, which add no stored bytes.
    pub fn collect_garbage(&mut self, now: u64) -> io::Result<GcReport> {
        let mut report = GcReport::default();
        if let Some(cutoff) = now.checked_sub(self.cfg.unpinned_ttl_secs) {
            let (blocks, bytes, any) = self.state.collectable(cutoff);
            if any {
                let collect = Mutation::Collect { cutoff };
                if let Some(j) = &mut self.journal {
                    // If this fails, for instance on a full disk, the rewrite
                    // below records the smaller state instead. Expired blocks
                    // that come back after a crash before that do no harm.
                    let _ = j.append(&encode_batch(std::slice::from_ref(&collect)));
                }
                self.state.apply(collect).map_err(io::Error::other)?;
                report = GcReport { blocks, bytes };
            }
        }
        if let Some(j) = &mut self.journal {
            if j.needs_rewrite() {
                j.rewrite(self.state.dump().map(|m| encode_batch(&[m])))?;
            }
        }
        Ok(report)
    }

    /// Make changes durable, then apply them. The caller has checked that they
    /// follow from the current state.
    fn commit(&mut self, changes: Vec<Mutation>) -> Result<(), ErrorCode> {
        if changes.is_empty() {
            return Ok(());
        }
        if let Some(j) = &mut self.journal {
            j.append(&encode_batch(&changes))
                .map_err(|_| ErrorCode::Unavailable)?;
        }
        for m in changes {
            self.state.apply(m).map_err(|_| ErrorCode::Unavailable)?;
        }
        Ok(())
    }

    fn opened(&self, id: ConnectionId, topic: &TopicId) -> Result<&Topic, ErrorCode> {
        let open = self.connections.get(&id.0).map(|c| &c.open);
        if !open.is_some_and(|o| o.contains_key(topic)) {
            return Err(ErrorCode::NotOpen);
        }
        self.state.topics.get(topic).ok_or(ErrorCode::NotFound)
    }

    fn open_mut(&mut self, id: ConnectionId, topic: &TopicId) -> Option<&mut Open> {
        self.connections.get_mut(&id.0)?.open.get_mut(topic)
    }

    /// The role on an open topic, while its grant is valid.
    fn role(&self, id: ConnectionId, topic: &TopicId, now: u64) -> Result<Role, ErrorCode> {
        let open = self
            .connections
            .get(&id.0)
            .and_then(|c| c.open.get(topic))
            .ok_or(ErrorCode::NotOpen)?;
        let t = self.state.topics.get(topic).ok_or(ErrorCode::NotFound)?;
        if open.log != t.log_id {
            return Err(ErrorCode::NotAdmitted);
        }
        match open.role {
            Role::Publisher(_, v) | Role::Admin(v) if now < v.not_before || now > v.not_after => {
                Err(ErrorCode::NotAdmitted)
            }
            r => Ok(r),
        }
    }
}

/// Where to continue from a client's cursor: the start, if it belongs to
/// another log.
fn resume(t: &Topic, c: Cursor) -> u64 {
    if c.log == t.log_id && c.seq <= t.last_seq {
        c.seq
    } else {
        0
    }
}

fn sync_page(t: &Topic, after: Option<Cursor>, max: u64) -> Response {
    let start = LogId([0; 32]);
    let mut seq = resume(t, after.unwrap_or(Cursor { log: start, seq: 0 }));
    let (mut events, mut block_ids) = (Vec::new(), Vec::new());
    let mut entries = t.log.range(seq + 1..);
    for (s, e) in entries.by_ref().take(max as usize) {
        seq = *s;
        match e {
            Entry::Uploaded(id) => block_ids.push(*id),
            Entry::Announced(root) => {
                let announced = t.blocks.get(root).and_then(|b| b.announced.as_ref());
                events.extend(announced.map(|(_, p)| p.clone()));
            }
        }
    }
    Response::SyncResp {
        events,
        block_ids,
        cursor: Cursor { log: t.log_id, seq },
        more: entries.next().is_some(),
        retired_by: t.retired.as_ref().map(|a| a.transition_commit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::tests::fail_sync_after;
    use sparq_e2ee_ng::broker_protocol::AdmissionGrant;
    use sparq_e2ee_ng::sign::SecretSigningKey;
    use std::path::PathBuf;

    const OK: Response = Response::Ok;
    const REFUSED: Response = Response::Error(ErrorCode::Unavailable);

    /// A journaled broker with one negotiated connection.
    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
        admin: SecretSigningKey,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Fixture {
                path: dir.path().join("j"),
                _dir: dir,
                admin: SecretSigningKey::generate(),
            }
        }

        fn broker(&self) -> io::Result<Broker> {
            Broker::open(BrokerConfig::default(), &self.path)
        }

        /// Create a topic, or pin it if it exists.
        fn change(&self, b: &mut Broker, topic: TopicId) -> Response {
            let id = b.connect(0).unwrap();
            let limits = WireLimits::default().parser_limits();
            let ask = |b: &mut Broker, r: Request| {
                let turn = b.receive(id, 0, &r.encode(1));
                Response::decode(&turn.reply, limits).unwrap().1
            };
            let Response::HelloAck(ack) = ask(b, Request::hello()) else {
                panic!()
            };
            let (epoch, exists) = (Epoch(0), b.state.topics.contains_key(&topic));
            let validity = Validity {
                not_before: 0,
                not_after: 1,
            };
            let grant = AdmissionGrant::sign(&self.admin, topic, epoch, None, validity).unwrap();
            let auth = Some(OpenAuth::sign(grant, &self.admin, &ack.challenge).unwrap());
            let mut answer = ask(b, Request::OpenRepo { topic, epoch, auth });
            if exists {
                assert_eq!(answer, OK, "opening changes nothing");
                let pinned = true;
                answer = ask(b, Request::PinRepo { topic, pinned });
            }
            b.disconnect(id);
            answer
        }
    }

    fn topics(b: &Broker) -> Vec<TopicId> {
        b.state.topics.keys().copied().collect()
    }

    #[test]
    fn a_change_that_cannot_be_synced_is_neither_acknowledged_nor_made() {
        let f = Fixture::new();
        let mut b = f.broker().unwrap();
        let (kept, lost) = (TopicId::random(), TopicId::random());
        assert_eq!(f.change(&mut b, kept), OK);
        fail_sync_after(0);
        assert_eq!(f.change(&mut b, lost), REFUSED);
        assert_eq!(topics(&b), [kept]);
        // The end of the file is unknown now, so nothing may follow it.
        assert_eq!(f.change(&mut b, lost), REFUSED);
        assert_eq!(f.change(&mut b, kept), REFUSED);

        // The next retention pass writes a new file.
        b.collect_garbage(0).unwrap();
        assert_eq!(f.change(&mut b, kept), OK);
        drop(b);
        let b = f.broker().unwrap();
        assert_eq!(topics(&b), [kept]);
        assert!(b.state.topics[&kept].pinned);
    }

    /// What was read may be in the page cache only, so it must not be served
    /// before a new copy and its directory entry are on disk.
    #[test]
    fn a_journal_is_written_again_before_it_is_used() {
        let f = Fixture::new();
        let topic = TopicId::random();
        assert_eq!(f.change(&mut f.broker().unwrap(), topic), OK);
        let before = std::fs::read(&f.path).unwrap();
        fail_sync_after(0);
        assert!(f.broker().is_err(), "the new file");
        assert_eq!(std::fs::read(&f.path).unwrap(), before);
        if cfg!(unix) {
            fail_sync_after(1);
            assert!(f.broker().is_err(), "the directory");
        }
        assert_eq!(topics(&f.broker().unwrap()), [topic]);
    }

    /// As on a full disk: the record that says what expired does not fit, but the
    /// smaller journal does.
    #[test]
    fn retention_frees_space_although_it_cannot_append() {
        let f = Fixture::new();
        let mut b = f.broker().unwrap();
        assert_eq!(f.change(&mut b, TopicId::random()), OK);
        fail_sync_after(0);
        b.collect_garbage(u64::MAX).unwrap();
        assert_eq!(topics(&b), []);
        let topic = TopicId::random();
        assert_eq!(f.change(&mut b, topic), OK);
        drop(b);
        assert_eq!(topics(&f.broker().unwrap()), [topic]);
    }

    #[test]
    fn a_failed_rewrite_leaves_no_file_behind() {
        let f = Fixture::new();
        let mut b = f.broker().unwrap();
        fail_sync_after(0);
        assert_eq!(f.change(&mut b, TopicId::random()), REFUSED);
        fail_sync_after(0);
        assert!(b.collect_garbage(0).is_err());
        let files = std::fs::read_dir(f.path.parent().unwrap()).unwrap();
        let mut names: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["j", "j.lock"]);
    }
}
