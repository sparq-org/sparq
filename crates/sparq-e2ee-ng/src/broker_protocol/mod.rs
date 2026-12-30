//! **Client/broker protocol** (design record §8.4): the versioned messages an
//! E2EE-NG client exchanges with an opaque broker, a sans-IO client session, and
//! the transport it runs over.
//!
//! * [`Request`] / [`Response`] — the messages, encoded with the crate's
//!   fail-closed deterministic CBOR ([`crate::cbor`]);
//! * [`AdmissionGrant`], [`OpenAuth`], [`PublishEvent`], [`EpochAdvance`] — the
//!   signed statements a broker checks;
//! * [`BrokerClient`] — negotiates, numbers requests, and checks every answer of
//!   the untrusted broker against the request it belongs to;
//! * [`BrokerTransport`], [`StreamTransport`], [`FrameBuffer`] — one framed
//!   connection, over any byte stream or an in-memory broker;
//! * [`Bundle`], [`Retirement`] — what a relay keeps on a server that only stores files.
//!
//! ## What the broker learns
//!
//! No message has a field for a read secret, a private key, a [`crate::ids::RepoId`]
//! or [`crate::ids::BranchId`], RDF, or query text. [`crate::capability::PublicGrant`]
//! and [`crate::epoch::EpochTransition`] name the repository, so neither is ever
//! sent: [`AdmissionGrant`] and [`EpochAdvance`] are separately signed statements
//! over the topic-scoped subset. A broker still sees topics, public keys, opaque
//! ids, ciphertext, sizes, timing, and which connection does what. It can also
//! tell which topics belong to one repository: every grant carries the
//! repository's admin key, which is the same for all branches and epochs, a reused
//! publisher key does the same, and an [`EpochAdvance`] names two topics (§5).
//! Hiding those is not a goal of this protocol.
//!
//! A topic id is itself the permission to read a topic's ciphertext: any
//! connection that names a known topic can fetch from it. Uploading, publishing
//! and pinning need an admission grant and proof of the key it names.
//!
//! ## Frames
//!
//! Every message is one canonical CBOR map
//! `{1: version, 2: request_id, 3: kind, 4: body}`. Responses echo the request
//! id; id `0` marks a message the broker sends on its own (an [`Response::Event`],
//! a [`Response::TopicRetired`], or an error for a frame whose id could not be
//! read). On a byte stream each frame follows a 4-byte big-endian length.
//!
//! Research-grade and externally unaudited (`sq-qhy4`), like the rest of the
//! crate.

mod auth;
mod client;
mod message;
mod stored;
mod transport;
mod wire;

pub use auth::{AdmissionGrant, EpochAdvance, OpenAuth, PublishEvent};
pub use client::{BrokerClient, Incoming};
pub use message::{
    peek_asks_for_blocks, peek_request_id, Cursor, ErrorCode, HelloAck, OpaqueBlock, Request,
    Response, WireLimits, HEADER_MODE_OPAQUE, MAX_HANDSHAKE_BYTES, PROTOCOL_V0,
};
pub use stored::{Bundle, Retirement};
pub use transport::{BrokerTransport, FrameBuffer, StreamTransport};
