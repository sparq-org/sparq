//! Requests, responses and the opaque block they carry.

use std::sync::Arc;

use super::auth::{EpochAdvance, OpenAuth, PublishEvent};
use super::wire::{array, boolean, decode_all, version, Enc, Fields};
use crate::cbor::{Limits, Reader};
use crate::envelope::{BlockEnvelope, PAD_CLASSES};
use crate::error::{Error, Result};
use crate::ids::{BlockId, Challenge, CommitId, Epoch, LogId, TopicId};
use crate::suite::{check_suite, SUITE_V0};
use sha2::{Digest, Sha256};

/// The protocol version of this module. Every frame carries it.
pub const PROTOCOL_V0: u64 = 0;

/// The only header mode this protocol implements: commit parents stay inside the
/// ciphertext and no message has a field for them (§5).
pub const HEADER_MODE_OPAQUE: &str = "opaque-header";

/// Largest frame either side accepts before negotiation has finished.
pub const MAX_HANDSHAKE_BYTES: u64 = 4096;

/// AEAD tag length of the v0 suite.
const TAG_LEN: u64 = 16;

fn frame_limits(max_str_len: u64, max_array_len: u64) -> Limits {
    Limits {
        max_str_len: usize::try_from(max_str_len).unwrap_or(usize::MAX),
        max_array_len: usize::try_from(max_array_len).unwrap_or(usize::MAX),
        max_map_len: 16,
        max_depth: 8,
    }
}

/// Ceilings the broker states in [`HelloAck`] and enforces on every connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireLimits {
    /// Largest frame in either direction.
    pub max_message_bytes: u64,
    /// Largest encoded block envelope.
    pub max_block_bytes: u64,
    /// Most ids, blocks or log entries in one message.
    pub max_ids_per_request: u64,
    /// Most topics one connection may have open.
    pub max_open_topics: u64,
    /// Requests per connection and window.
    pub max_requests_per_window: u64,
    /// Bytes, received plus sent, per connection and window.
    pub max_bytes_per_window: u64,
    /// Window length in seconds.
    pub rate_window_secs: u64,
}

impl Default for WireLimits {
    fn default() -> Self {
        WireLimits {
            max_message_bytes: 8 << 20,
            // Fits an envelope of the largest padding class.
            max_block_bytes: (4 << 20) + 1024,
            max_ids_per_request: 1024,
            max_open_topics: 64,
            max_requests_per_window: 4096,
            max_bytes_per_window: 1 << 30,
            rate_window_secs: 60,
        }
    }
}

impl WireLimits {
    /// Bytes that suffice for any message carrying at most
    /// [`Self::max_ids_per_request`] ids or log entries and no block.
    pub fn max_blockless_bytes(&self) -> u64 {
        // A log entry is a signed announcement of under 256 bytes; an id is 34.
        self.max_ids_per_request
            .saturating_mul(256)
            .saturating_add(MAX_HANDSHAKE_BYTES)
    }

    /// Check that the ceilings fit together: every message can be answered
    /// within [`Self::max_message_bytes`], and one block always fits.
    pub fn validate(&self) -> Result<()> {
        let bad = |what| Err(Error::Schema(what));
        if self.max_message_bytes > u32::MAX.into() {
            return bad("max_message_bytes exceeds the length prefix");
        }
        // The smallest padding class needs about half of this.
        if self.max_block_bytes < 1024 {
            return bad("max_block_bytes below one minimal envelope");
        }
        if self.max_ids_per_request == 0
            || self.max_open_topics == 0
            || self.max_requests_per_window == 0
            || self.max_bytes_per_window == 0
            || self.rate_window_secs == 0
        {
            return bad("limit is zero");
        }
        let need = self
            .max_blockless_bytes()
            .saturating_add(self.max_block_bytes);
        if self.max_message_bytes < need {
            return bad("max_message_bytes cannot carry one block and a full id list");
        }
        Ok(())
    }

    /// Parser limits for frames under these ceilings.
    pub fn parser_limits(&self) -> Limits {
        frame_limits(self.max_block_bytes, self.max_ids_per_request)
    }

    /// Parser limits before negotiation.
    pub fn handshake_parser_limits() -> Limits {
        frame_limits(256, 16)
    }

    fn write(&self, e: &mut Enc) {
        e.map(7);
        for (k, v) in [
            self.max_message_bytes,
            self.max_block_bytes,
            self.max_ids_per_request,
            self.max_open_topics,
            self.max_requests_per_window,
            self.max_bytes_per_window,
            self.rate_window_secs,
        ]
        .into_iter()
        .enumerate()
        {
            e.uint(k as u64 + 1).uint(v);
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        let l = WireLimits {
            max_message_bytes: f.req(1, Reader::uint)?,
            max_block_bytes: f.req(2, Reader::uint)?,
            max_ids_per_request: f.req(3, Reader::uint)?,
            max_open_topics: f.req(4, Reader::uint)?,
            max_requests_per_window: f.req(5, Reader::uint)?,
            max_bytes_per_window: f.req(6, Reader::uint)?,
            rate_window_secs: f.req(7, Reader::uint)?,
        };
        f.end()?;
        l.validate()?;
        Ok(l)
    }
}

/// The exact bytes of one encrypted block envelope. The holder can route, store
/// and hash it, but not read it.
#[derive(Clone, PartialEq, Eq)]
pub struct OpaqueBlock {
    id: BlockId,
    bytes: Arc<[u8]>,
}

impl core::fmt::Debug for OpaqueBlock {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "OpaqueBlock({:?}, {} bytes)", self.id, self.bytes.len())
    }
}

fn check_shape(env: &BlockEnvelope) -> Result<()> {
    check_suite(&env.suite)?;
    if !PAD_CLASSES.iter().any(|c| *c as u64 == env.pad_class)
        || env.ciphertext.len() as u64 != env.pad_class + TAG_LEN
    {
        return Err(Error::Malformed(
            "ciphertext does not fill its padding class",
        ));
    }
    if env.chunk_index >= env.chunk_count {
        return Err(Error::Malformed("chunk index outside the object"));
    }
    Ok(())
}

impl OpaqueBlock {
    /// Encode a sealed envelope for upload.
    pub fn from_envelope(env: &BlockEnvelope) -> Result<Self> {
        check_shape(env)?;
        Ok(OpaqueBlock {
            id: env.block_id,
            bytes: env.encode().into(),
        })
    }

    /// Accept received envelope bytes. They must be the canonical encoding of a
    /// v0 envelope without extension fields: `CommitId` hashes these bytes, so
    /// one envelope must have one encoding.
    pub fn from_bytes(bytes: &[u8], limits: Limits) -> Result<Self> {
        let env = BlockEnvelope::decode(bytes, limits)?;
        check_shape(&env)?;
        if env.encode() != bytes {
            return Err(Error::NonCanonical("envelope has extension fields"));
        }
        Ok(OpaqueBlock {
            id: env.block_id,
            bytes: bytes.into(),
        })
    }

    /// The block id inside the envelope.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// The envelope bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The `CommitId` this block has when it is the root block of a commit.
    pub fn commit_id(&self) -> CommitId {
        CommitId(Sha256::digest(&self.bytes).into())
    }

    /// Decode the envelope, to open it with the read secret.
    pub fn envelope(&self) -> Result<BlockEnvelope> {
        BlockEnvelope::decode(&self.bytes, frame_limits(self.bytes.len() as u64, 0))
    }
}

/// A position in a broker's log of one topic. The log records uploads and
/// announcements in arrival order. Sequence numbers restart with a new
/// [`LogId`], for instance when the broker restarts; the broker then serves the
/// topic from the beginning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Which log the position belongs to.
    pub log: LogId,
    /// Position of the last entry seen; `0` is before the first.
    pub seq: u64,
}

impl Cursor {
    fn write(&self, e: &mut Enc) {
        e.map(2).uint(1).bytes(self.log.as_bytes());
        e.uint(2).uint(self.seq);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut f = Fields::new(r)?;
        let c = Cursor {
            log: LogId(f.req(1, Reader::bytes_fixed)?),
            seq: f.req(2, Reader::uint)?,
        };
        f.end()?;
        Ok(c)
    }
}

/// What the broker states when it accepts a client. Version, suite and header
/// mode are fixed for v0 and checked while decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloAck {
    /// Ceilings of this connection.
    pub limits: WireLimits,
    /// Value to sign in [`OpenAuth`].
    pub challenge: Challenge,
    /// Seconds after its last upload at which an unpinned block may be removed;
    /// `u64::MAX` means never.
    pub unpinned_ttl_secs: u64,
    /// Bytes one topic may hold. Uploads beyond it are refused, never made room
    /// for by evicting older blocks.
    pub max_topic_bytes: u64,
}

/// Why a request failed. Codes are all a client gets: the broker adds no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorCode {
    /// Not a valid frame, or not valid in this state.
    Protocol = 1,
    /// No common version, suite or header mode.
    Unsupported = 2,
    /// The first request must be [`Request::Hello`].
    NotNegotiated = 3,
    /// The connection has not opened this topic.
    NotOpen = 4,
    /// A limit of [`WireLimits`] was exceeded.
    LimitExceeded = 5,
    /// The connection used up its window; wait and retry.
    RateLimited = 6,
    /// The broker does not have the topic or root block.
    NotFound = 7,
    /// No valid grant covers this request.
    NotAdmitted = 8,
    /// A signature did not verify.
    BadSignature = 9,
    /// The topic belongs to another epoch.
    EpochMismatch = 10,
    /// The topic was retired and is read-only.
    Retired = 11,
    /// Storage or topic quota is used up.
    QuotaExceeded = 12,
    /// The request contradicts what is stored: another block under this id, a
    /// commit id that is not the hash of its root block, or a new topic that
    /// already means something else.
    Conflict = 13,
    /// The broker cannot write its storage.
    Unavailable = 14,
}

const ERROR_CODES: [ErrorCode; 14] = [
    ErrorCode::Protocol,
    ErrorCode::Unsupported,
    ErrorCode::NotNegotiated,
    ErrorCode::NotOpen,
    ErrorCode::LimitExceeded,
    ErrorCode::RateLimited,
    ErrorCode::NotFound,
    ErrorCode::NotAdmitted,
    ErrorCode::BadSignature,
    ErrorCode::EpochMismatch,
    ErrorCode::Retired,
    ErrorCode::QuotaExceeded,
    ErrorCode::Conflict,
    ErrorCode::Unavailable,
];

/// Client to broker. Every request may be repeated without further effect, so a
/// client that lost an answer sends it again.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Request {
    /// Offer versions, suites and header modes. Must come first.
    Hello {
        /// Protocol versions.
        versions: Vec<u64>,
        /// Suite ids.
        suites: Vec<String>,
        /// Header modes.
        header_modes: Vec<String>,
    },
    /// Open a topic for this connection. Without `auth` it is opened for reading
    /// and must already exist; a valid grant creates it.
    OpenRepo {
        /// Topic to open.
        topic: TopicId,
        /// Its epoch.
        epoch: Epoch,
        /// Admission grant and key proof.
        auth: Option<OpenAuth>,
    },
    /// Keep a topic's blocks regardless of age, or stop keeping them. Needs a
    /// publisher or admin grant; on a retired topic, an admin grant.
    PinRepo {
        /// Topic.
        topic: TopicId,
        /// Keep or stop keeping.
        pinned: bool,
    },
    /// Ask for a topic's pin state and storage use.
    RepoPinStatus {
        /// Topic.
        topic: TopicId,
    },
    /// Receive announcements after a cursor, or from now on.
    TopicSub {
        /// Topic.
        topic: TopicId,
        /// Last position already seen.
        after: Option<Cursor>,
    },
    /// Close a topic on this connection, ending any subscription.
    TopicUnsub {
        /// Topic.
        topic: TopicId,
    },
    /// List announcements and block ids after a cursor, or from the beginning.
    TopicSyncReq {
        /// Topic.
        topic: TopicId,
        /// Last position already seen.
        after: Option<Cursor>,
    },
    /// Ask which blocks the broker has.
    BlocksExist {
        /// Topic.
        topic: TopicId,
        /// Ids asked about.
        ids: Vec<BlockId>,
    },
    /// Fetch blocks.
    BlocksGet {
        /// Topic.
        topic: TopicId,
        /// Ids wanted.
        ids: Vec<BlockId>,
    },
    /// Upload blocks: all are stored or none.
    BlocksPut {
        /// Topic.
        topic: TopicId,
        /// Blocks.
        blocks: Vec<OpaqueBlock>,
    },
    /// Fetch blocks by the digest of their bytes: the root blocks of commits, and
    /// those of the operation and snapshot objects that a commit names. Announced
    /// or not, every stored block is found. Asking tells the broker which blocks
    /// are the roots of objects.
    CommitGet {
        /// Topic.
        topic: TopicId,
        /// Digests wanted. For the root block of a commit it is the commit id.
        commits: Vec<CommitId>,
    },
    /// Announce an uploaded commit.
    PublishEvent(PublishEvent),
    /// Retire a topic for its successor.
    EpochAdvance(EpochAdvance),
}

/// Broker to client.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Response {
    /// Answer to [`Request::Hello`].
    HelloAck(HelloAck),
    /// Success without a result.
    Ok,
    /// Answer to [`Request::RepoPinStatus`].
    PinStatus {
        /// Whether the topic is pinned.
        pinned: bool,
        /// Stored blocks.
        blocks: u64,
        /// Stored bytes.
        bytes: u64,
    },
    /// Answer to [`Request::TopicSyncReq`]: one page of the topic's log. It is
    /// what this broker has, never a claim of completeness.
    SyncResp {
        /// Announcements in this page.
        events: Vec<PublishEvent>,
        /// Uploaded blocks in this page.
        block_ids: Vec<BlockId>,
        /// Where the next page starts.
        cursor: Cursor,
        /// Whether there is a next page now.
        more: bool,
        /// Set when the topic was retired: the commit with the transition. This is
        /// the broker's unsigned word, as in [`Response::TopicRetired`].
        retired_by: Option<CommitId>,
    },
    /// Answer to [`Request::BlocksExist`], in request order.
    Exist {
        /// One flag per requested id.
        present: Vec<bool>,
    },
    /// Answer to [`Request::BlocksGet`]. Every requested id is in exactly one
    /// list.
    Blocks {
        /// Blocks found.
        found: Vec<OpaqueBlock>,
        /// Ids the broker does not have.
        missing: Vec<BlockId>,
        /// Ids left out because the frame was full. Ask again for these.
        deferred: Vec<BlockId>,
    },
    /// Answer to [`Request::CommitGet`], split like [`Response::Blocks`].
    Commits {
        /// Root blocks found.
        found: Vec<OpaqueBlock>,
        /// Commits the broker does not have.
        missing: Vec<CommitId>,
        /// Commits left out because the frame was full. Ask again for these.
        deferred: Vec<CommitId>,
    },
    /// Answer to [`Request::BlocksPut`].
    Stored {
        /// Blocks added.
        stored: u64,
        /// Blocks that were already there with the same bytes.
        duplicate: u64,
    },
    /// Answer to [`Request::PublishEvent`]. A repeated announcement gets the
    /// position of the first, also if another admitted publisher made that one;
    /// subscribers then see that publisher's key. The author of a commit is
    /// whoever signed the commit, not whoever announced it.
    Published {
        /// Commit announced.
        commit: CommitId,
        /// Its position.
        cursor: Cursor,
    },
    /// Unrequested: a commit was announced on a subscribed topic.
    Event {
        /// The publisher's signed announcement.
        announcement: PublishEvent,
        /// Its position.
        cursor: Cursor,
    },
    /// Unrequested: a subscribed topic was retired, and its subscription ended.
    /// This is the broker's unsigned word. A client must verify the transition
    /// commit itself before it acts on a new epoch.
    TopicRetired {
        /// The retired topic.
        topic: TopicId,
        /// The commit with the transition.
        transition_commit: CommitId,
    },
    /// The request failed.
    Error(ErrorCode),
}

const BLOCKS_GET: u64 = 9;
const COMMIT_GET: u64 = 11;
const EVENT: u64 = 138;
const TOPIC_RETIRED: u64 = 139;

fn frame(request_id: u64, kind: u64, body: impl FnOnce(&mut Enc)) -> Vec<u8> {
    let mut e = Enc::default();
    e.map(4).uint(1).uint(PROTOCOL_V0);
    e.uint(2).uint(request_id);
    e.uint(3).uint(kind);
    e.uint(4);
    body(&mut e);
    e.0
}

fn unframe<'a, T>(
    bytes: &'a [u8],
    limits: Limits,
    body: impl FnOnce(u64, &mut Reader<'a>) -> Result<T>,
) -> Result<(u64, T)> {
    decode_all(bytes, limits, |r| {
        let mut f = Fields::new(r)?;
        f.req(1, version)?;
        let id = f.req(2, Reader::uint)?;
        let kind = f.req(3, Reader::uint)?;
        let v = f.req(4, |r| body(kind, r))?;
        f.end()?;
        Ok((id, v))
    })
}

/// The request id of a frame whose body may be unreadable, so that an error can
/// be matched to its request.
pub fn peek_request_id(bytes: &[u8]) -> Option<u64> {
    let mut r = Reader::new(bytes, WireLimits::handshake_parser_limits());
    let mut f = Fields::new(&mut r).ok()?;
    f.req(1, Reader::uint).ok()?;
    f.req(2, Reader::uint).ok()
}

/// Whether a request frame is of a kind whose answer carries blocks. Reads only
/// the start of the frame, so it costs the same however long the frame is.
pub fn peek_asks_for_blocks(bytes: &[u8]) -> bool {
    let mut r = Reader::new(bytes, WireLimits::handshake_parser_limits());
    let kind = Fields::new(&mut r).and_then(|mut f| {
        f.req(1, Reader::uint)?;
        f.req(2, Reader::uint)?;
        f.req(3, Reader::uint)
    });
    matches!(kind, Ok(BLOCKS_GET | COMMIT_GET))
}

fn topic(r: &mut Reader<'_>) -> Result<TopicId> {
    r.bytes_fixed().map(TopicId)
}
fn block_ids(r: &mut Reader<'_>) -> Result<Vec<BlockId>> {
    array(r, |r| r.bytes_fixed().map(BlockId))
}
fn commit_ids(r: &mut Reader<'_>) -> Result<Vec<CommitId>> {
    array(r, |r| r.bytes_fixed().map(CommitId))
}
fn texts(r: &mut Reader<'_>) -> Result<Vec<String>> {
    array(r, |r| r.text().map(str::to_owned))
}

impl Request {
    /// The offer of this implementation.
    pub fn hello() -> Self {
        Request::Hello {
            versions: vec![PROTOCOL_V0],
            suites: vec![SUITE_V0.to_owned()],
            header_modes: vec![HEADER_MODE_OPAQUE.to_owned()],
        }
    }

    /// A fixed name for logs.
    pub fn name(&self) -> &'static str {
        match self {
            Request::Hello { .. } => "Hello",
            Request::OpenRepo { .. } => "OpenRepo",
            Request::PinRepo { .. } => "PinRepo",
            Request::RepoPinStatus { .. } => "RepoPinStatus",
            Request::TopicSub { .. } => "TopicSub",
            Request::TopicUnsub { .. } => "TopicUnsub",
            Request::TopicSyncReq { .. } => "TopicSyncReq",
            Request::BlocksExist { .. } => "BlocksExist",
            Request::BlocksGet { .. } => "BlocksGet",
            Request::BlocksPut { .. } => "BlocksPut",
            Request::CommitGet { .. } => "CommitGet",
            Request::PublishEvent(_) => "PublishEvent",
            Request::EpochAdvance(_) => "EpochAdvance",
        }
    }

    /// Encode as a frame. Id `0` is reserved for the broker's own messages.
    pub fn encode(&self, request_id: u64) -> Vec<u8> {
        let f = |kind, body: &dyn Fn(&mut Enc)| frame(request_id, kind, body);
        match self {
            Request::Hello {
                versions,
                suites,
                header_modes,
            } => f(1, &|e| {
                e.map(3).uint(1).array(versions.len());
                for v in versions {
                    e.uint(*v);
                }
                for (k, list) in [(2, suites), (3, header_modes)] {
                    e.uint(k).array(list.len());
                    for s in list {
                        e.text(s);
                    }
                }
            }),
            Request::OpenRepo { topic, epoch, auth } => f(2, &|e| {
                e.map(2 + usize::from(auth.is_some()));
                e.uint(1).bytes(topic.as_bytes());
                e.uint(2).uint(epoch.0);
                if let Some(a) = auth {
                    e.uint(3);
                    a.write(e);
                }
            }),
            Request::PinRepo { topic, pinned } => f(3, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2).uint((*pinned).into());
            }),
            Request::RepoPinStatus { topic } => f(4, &|e| {
                e.map(1).uint(1).bytes(topic.as_bytes());
            }),
            Request::TopicSub { topic, after } => f(5, &|e| topic_after(e, topic, after)),
            Request::TopicUnsub { topic } => f(6, &|e| {
                e.map(1).uint(1).bytes(topic.as_bytes());
            }),
            Request::TopicSyncReq { topic, after } => f(7, &|e| topic_after(e, topic, after)),
            Request::BlocksExist { topic, ids } => f(8, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2).ids(ids.iter().map(BlockId::as_bytes));
            }),
            Request::BlocksGet { topic, ids } => f(BLOCKS_GET, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2).ids(ids.iter().map(BlockId::as_bytes));
            }),
            Request::BlocksPut { topic, blocks } => f(10, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2);
                write_blocks(e, blocks);
            }),
            Request::CommitGet { topic, commits } => f(COMMIT_GET, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2).ids(commits.iter().map(CommitId::as_bytes));
            }),
            Request::PublishEvent(p) => f(12, &|e| p.write(e)),
            Request::EpochAdvance(a) => f(13, &|e| a.write(e)),
        }
    }

    /// Decode a frame into its request id and request.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<(u64, Self)> {
        unframe(bytes, limits, |kind, r| {
            if kind == 12 {
                return PublishEvent::read(r).map(Request::PublishEvent);
            }
            if kind == 13 {
                return EpochAdvance::read(r).map(Request::EpochAdvance);
            }
            let mut f = Fields::new(r)?;
            let req = match kind {
                1 => Request::Hello {
                    versions: f.req(1, |r| array(r, Reader::uint))?,
                    suites: f.req(2, texts)?,
                    header_modes: f.req(3, texts)?,
                },
                2 => Request::OpenRepo {
                    topic: f.req(1, topic)?,
                    epoch: Epoch(f.req(2, Reader::uint)?),
                    auth: f.opt(3, OpenAuth::read)?,
                },
                3 => Request::PinRepo {
                    topic: f.req(1, topic)?,
                    pinned: f.req(2, boolean)?,
                },
                4 => Request::RepoPinStatus {
                    topic: f.req(1, topic)?,
                },
                5 => Request::TopicSub {
                    topic: f.req(1, topic)?,
                    after: f.opt(2, Cursor::read)?,
                },
                6 => Request::TopicUnsub {
                    topic: f.req(1, topic)?,
                },
                7 => Request::TopicSyncReq {
                    topic: f.req(1, topic)?,
                    after: f.opt(2, Cursor::read)?,
                },
                8 => Request::BlocksExist {
                    topic: f.req(1, topic)?,
                    ids: f.req(2, block_ids)?,
                },
                BLOCKS_GET => Request::BlocksGet {
                    topic: f.req(1, topic)?,
                    ids: f.req(2, block_ids)?,
                },
                10 => Request::BlocksPut {
                    topic: f.req(1, topic)?,
                    blocks: f.req(2, |r| read_blocks(r, limits))?,
                },
                COMMIT_GET => Request::CommitGet {
                    topic: f.req(1, topic)?,
                    commits: f.req(2, commit_ids)?,
                },
                _ => return Err(Error::Schema("unknown request kind")),
            };
            f.end()?;
            Ok(req)
        })
    }
}

fn topic_after(e: &mut Enc, topic: &TopicId, after: &Option<Cursor>) {
    e.map(1 + usize::from(after.is_some()));
    e.uint(1).bytes(topic.as_bytes());
    if let Some(c) = after {
        e.uint(2);
        c.write(e);
    }
}

fn write_blocks(e: &mut Enc, blocks: &[OpaqueBlock]) {
    e.array(blocks.len());
    for b in blocks {
        e.bytes(&b.bytes);
    }
}

fn read_blocks(r: &mut Reader<'_>, limits: Limits) -> Result<Vec<OpaqueBlock>> {
    array(r, |r| OpaqueBlock::from_bytes(r.bytes()?, limits))
}

impl Response {
    /// Encode as a frame answering `request_id`, or `0` for an unrequested one.
    pub fn encode(&self, request_id: u64) -> Vec<u8> {
        let f = |kind, body: &dyn Fn(&mut Enc)| frame(request_id, kind, body);
        match self {
            Response::HelloAck(a) => f(128, &|e| {
                e.map(7).uint(1).uint(PROTOCOL_V0);
                e.uint(2).text(SUITE_V0);
                e.uint(3).text(HEADER_MODE_OPAQUE);
                e.uint(4);
                a.limits.write(e);
                e.uint(5).bytes(a.challenge.as_bytes());
                e.uint(6).uint(a.unpinned_ttl_secs);
                e.uint(7).uint(a.max_topic_bytes);
            }),
            Response::Ok => f(129, &|e| {
                e.map(0);
            }),
            Response::PinStatus {
                pinned,
                blocks,
                bytes,
            } => f(130, &|e| {
                e.map(3).uint(1).uint((*pinned).into());
                e.uint(2).uint(*blocks);
                e.uint(3).uint(*bytes);
            }),
            Response::SyncResp {
                events,
                block_ids,
                cursor,
                more,
                retired_by,
            } => f(131, &|e| {
                e.map(4 + usize::from(retired_by.is_some()));
                e.uint(1).array(events.len());
                for p in events {
                    p.write(e);
                }
                e.uint(2).ids(block_ids.iter().map(BlockId::as_bytes));
                e.uint(3);
                cursor.write(e);
                e.uint(4).uint((*more).into());
                if let Some(c) = retired_by {
                    e.uint(5).bytes(c.as_bytes());
                }
            }),
            Response::Exist { present } => f(132, &|e| {
                let mut bits = vec![0u8; present.len().div_ceil(8)];
                for (i, _) in present.iter().enumerate().filter(|(_, p)| **p) {
                    bits[i / 8] |= 1 << (i % 8);
                }
                e.map(2).uint(1).uint(present.len() as u64);
                e.uint(2).bytes(&bits);
            }),
            Response::Blocks {
                found,
                missing,
                deferred,
            } => f(133, &|e| {
                e.map(3).uint(1);
                write_blocks(e, found);
                e.uint(2).ids(missing.iter().map(BlockId::as_bytes));
                e.uint(3).ids(deferred.iter().map(BlockId::as_bytes));
            }),
            Response::Commits {
                found,
                missing,
                deferred,
            } => f(134, &|e| {
                e.map(3).uint(1);
                write_blocks(e, found);
                e.uint(2).ids(missing.iter().map(CommitId::as_bytes));
                e.uint(3).ids(deferred.iter().map(CommitId::as_bytes));
            }),
            Response::Stored { stored, duplicate } => f(135, &|e| {
                e.map(2).uint(1).uint(*stored);
                e.uint(2).uint(*duplicate);
            }),
            Response::Published { commit, cursor } => f(136, &|e| {
                e.map(2).uint(1).bytes(commit.as_bytes());
                e.uint(2);
                cursor.write(e);
            }),
            Response::Event {
                announcement,
                cursor,
            } => f(EVENT, &|e| {
                e.map(2).uint(1);
                announcement.write(e);
                e.uint(2);
                cursor.write(e);
            }),
            Response::TopicRetired {
                topic,
                transition_commit,
            } => f(TOPIC_RETIRED, &|e| {
                e.map(2).uint(1).bytes(topic.as_bytes());
                e.uint(2).bytes(transition_commit.as_bytes());
            }),
            Response::Error(code) => f(255, &|e| {
                e.map(1).uint(1).uint(*code as u64);
            }),
        }
    }

    /// Decode a frame into the request id it answers and the response.
    pub fn decode(bytes: &[u8], limits: Limits) -> Result<(u64, Self)> {
        unframe(bytes, limits, |kind, r| {
            let mut f = Fields::new(r)?;
            let resp = match kind {
                128 => {
                    f.req(1, version)?;
                    f.req(2, |r| check_suite(r.text()?))?;
                    f.req(3, |r| match r.text()? {
                        HEADER_MODE_OPAQUE => Ok(()),
                        _ => Err(Error::Schema("unknown header mode")),
                    })?;
                    Response::HelloAck(HelloAck {
                        limits: f.req(4, WireLimits::read)?,
                        challenge: Challenge(f.req(5, Reader::bytes_fixed)?),
                        unpinned_ttl_secs: f.req(6, Reader::uint)?,
                        max_topic_bytes: f.req(7, Reader::uint)?,
                    })
                }
                129 => Response::Ok,
                130 => Response::PinStatus {
                    pinned: f.req(1, boolean)?,
                    blocks: f.req(2, Reader::uint)?,
                    bytes: f.req(3, Reader::uint)?,
                },
                131 => Response::SyncResp {
                    events: f.req(1, |r| array(r, PublishEvent::read))?,
                    block_ids: f.req(2, block_ids)?,
                    cursor: f.req(3, Cursor::read)?,
                    more: f.req(4, boolean)?,
                    retired_by: f.opt(5, |r| r.bytes_fixed().map(CommitId))?,
                },
                132 => {
                    let n = f.req(1, Reader::uint)?;
                    let bits = f.req(2, Reader::bytes)?;
                    if n > limits.max_array_len as u64 {
                        return Err(Error::LimitExceeded("bit vector too long"));
                    }
                    if n.div_ceil(8) != bits.len() as u64 {
                        return Err(Error::Malformed("bit vector length"));
                    }
                    let flag = |i: usize| bits[i / 8] >> (i % 8) & 1 == 1;
                    let n = n as usize;
                    if (n..bits.len() * 8).any(flag) {
                        return Err(Error::NonCanonical("unused bits are set"));
                    }
                    Response::Exist {
                        present: (0..n).map(flag).collect(),
                    }
                }
                133 => Response::Blocks {
                    found: f.req(1, |r| read_blocks(r, limits))?,
                    missing: f.req(2, block_ids)?,
                    deferred: f.req(3, block_ids)?,
                },
                134 => Response::Commits {
                    found: f.req(1, |r| read_blocks(r, limits))?,
                    missing: f.req(2, commit_ids)?,
                    deferred: f.req(3, commit_ids)?,
                },
                135 => Response::Stored {
                    stored: f.req(1, Reader::uint)?,
                    duplicate: f.req(2, Reader::uint)?,
                },
                136 => Response::Published {
                    commit: CommitId(f.req(1, Reader::bytes_fixed)?),
                    cursor: f.req(2, Cursor::read)?,
                },
                EVENT => Response::Event {
                    announcement: f.req(1, PublishEvent::read)?,
                    cursor: f.req(2, Cursor::read)?,
                },
                TOPIC_RETIRED => Response::TopicRetired {
                    topic: f.req(1, topic)?,
                    transition_commit: CommitId(f.req(2, Reader::bytes_fixed)?),
                },
                255 => {
                    let code = f.req(1, Reader::uint)?;
                    let known = ERROR_CODES.into_iter().find(|c| *c as u64 == code);
                    Response::Error(known.ok_or(Error::Schema("unknown error code"))?)
                }
                _ => return Err(Error::Schema("unknown response kind")),
            };
            f.end()?;
            Ok(resp)
        })
    }
}
