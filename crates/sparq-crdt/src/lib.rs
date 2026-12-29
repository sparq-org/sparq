//! SPARQL-CRDT replication for sparq: the add-wins replicated RDF dataset
//! state and its join, the bounded canonical delta envelope, causal summaries,
//! the durable journal and snapshots, a crash-recovering [`Replica`] tying them
//! together, peer-exchange primitives, and optionally SPARQL Update at the
//! origin. The normative text is the proposal
//! draft `site/specs/sparql-crdt.typ`; the design background is
//! `research/sparql-crdt-gpt56-2026-07.md`.
//!
//! # What this crate is (and is not)
//!
//! * [`DatasetState`] — the replicated value: live dots per quad plus the
//!   causal context, with the exact `CRDT-JOIN-1` [`DatasetState::join`], a
//!   delta-sized [`DatasetState::apply`], and [`DatasetState::prepare`] for
//!   compiling local edits against one observed state;
//! * [`Replica`] — a [`DatasetState`] with its [`Journal`] and [`Snapshot`] in
//!   one locked directory: open/recover, receive, commit, checkpoint, and
//!   moving to a later membership epoch;
//! * `OriginEvaluator` (feature `origin-update`) — a [`Replica`] that evaluates
//!   SPARQL Update requests once, commits each as one envelope, and keeps the
//!   visible dataset as a queryable `sparq_core::Graph`;
//! * `QueryView` (feature `origin-update`) — that queryable dataset and the
//!   evaluation on their own, for a caller that keeps its own [`DatasetState`]
//!   and envelopes and seals edits with [`LocalDelta::seal`];
//! * [`SkolemBase`] / [`SkolemId`] — the IRIs that stand in for blank nodes
//!   (`CRDT-BNODE-1/2`);
//! * [`ReplicaId`] / [`DatasetId`] / [`Dot`] — the identifier contract
//!   (research §4.1);
//! * [`CausalSummary`] — the compact `clock` (version vector) + `cloud`
//!   (sparse dots) causal-context representation, used both for **data** dots
//!   and for **envelope-identity** journal frontiers;
//! * [`DeltaEnvelope`] — the bounded canonical envelope with its strict codec:
//!   decode **rejects** non-canonical bytes, oversized input, wrong-dataset,
//!   wrong-epoch, unknown versions, blank-node quads, and duplicate dots
//!   rather than normalising them;
//! * [`Journal`] — an append-only, checksummed, crash-recovering envelope log
//!   that serves missing intervals to peers and supports compaction beneath a
//!   snapshot;
//! * [`Snapshot`] — dataset id, dot store, causal context, journal frontier,
//!   and causal-stability frontier under one content hash, with atomic
//!   write/read helpers;
//! * [`SyncHello`], [`missing_intervals`], [`StabilityTracker`] — the peer
//!   handshake and reconciliation primitives of research §6.2 and the
//!   membership-epoch / causal-stability frontier rule of research §4.3.
//!
//! The crate claims no conformance class from the proposal draft.
//! `tests/fixtures` holds conformance cases written from that draft.
//! `tests/convergence` checks an executable model of the proposal
//! exhaustively within small bounds, and this crate against that model on
//! generated schedules. That is evidence for convergence, not a proof of it.
//! Peers are assumed honest (`CRDT-SEC-1`); authenticating and authorising
//! envelopes is the caller's job, before they reach this crate.
//!
//! # Canonical form
//!
//! Every wire document (envelope, journal header, snapshot payload, sync
//! hello) is a canonical JSON text in the RFC 8785 (JCS) subset this crate
//! emits: object keys sorted, no insignificant whitespace, all scalars encoded
//! as strings (counters as shortest-form decimal, replica identifiers as
//! unpadded base64url), arrays sorted and duplicate-free as the proposal
//! (`CRDT-WIRE-2/3`) requires. Decoding parses strictly, re-encodes, and
//! **byte-compares** against the input, so exactly one byte representation of
//! an identity is ever accepted (`CRDT-UPD-RETRY-1`).
//!
//! # Dependencies
//!
//! Only existing, attested workspace dependencies are used: `oxrdf` + `oxttl`
//! for quad validation, `serde_json` as the strict JSON reader, `sha2` for
//! checksums/content hashes. By default no store and no query engine is linked;
//! `origin-update` adds `sparq-core` and `sparq-engine`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::fmt;

pub mod codec;
pub mod envelope;
pub mod id;
pub mod journal;
mod load;
#[cfg(feature = "origin-update")]
pub mod origin;
pub mod quad;
pub mod replica;
pub mod skolem;
pub mod state;
pub mod summary;
pub mod sync;

pub use envelope::{
    Admission, DATA_RESERVE_DIVISOR, DeltaEnvelope, DottedAdd, Limits, MAX_SEQUENCE_GAP,
    ObservedRemove, envelope_hash,
};
pub use id::{DatasetId, Dot, EnvelopeId, ReplicaId};
pub use journal::{
    AppendOutcome, Journal, Snapshot, read_snapshot_file, write_snapshot_file,
};
#[cfg(feature = "origin-update")]
pub use origin::{EvaluationContext, OriginEvaluator, QueryView, UpdateError};
pub use quad::CanonicalQuad;
pub use replica::Replica;
pub use skolem::{SkolemBase, SkolemId};
pub use state::{DatasetState, LocalDelta};
pub use summary::CausalSummary;
pub use sync::{
    Membership, SequenceInterval, StabilityTracker, SyncHello, missing_intervals,
};

/// Unified error type for every fallible operation in this crate.
///
/// Decode-side variants are deliberately specific so admission code can
/// distinguish "reject and drop" causes ([`CrdtError::WrongDataset`],
/// [`CrdtError::WrongEpoch`], [`CrdtError::Oversized`],
/// [`CrdtError::NonCanonical`], …) from "try again later"
/// ([`CrdtError::AtCapacity`]) and local durability faults ([`CrdtError::Io`],
/// [`CrdtError::CorruptJournal`]).
#[derive(Debug)]
#[non_exhaustive]
pub enum CrdtError {
    /// An input exceeded a configured [`Limits`] bound; nothing was allocated
    /// or applied.
    Oversized {
        /// Which bound was exceeded (e.g. `"envelope bytes"`).
        what: &'static str,
        /// Observed size.
        len: usize,
        /// Configured maximum.
        max: usize,
    },
    /// The change is valid, but applying it now would take this replica or
    /// journal past a size it must keep to. Nothing was changed. This is a "not
    /// now", not a verdict on the data: keep it and offer it again once there is
    /// room. What makes room:
    ///
    /// * **The missing envelopes**, for everything to do with gaps. If they
    ///   cannot be had, because they are of an earlier epoch or of a replica not
    ///   yet known here, join a [`Snapshot`] of a peer that has them: it closes
    ///   the gaps at once. After an epoch change this can be the only way, even
    ///   if the origin has [reissued](Replica::reissue) its envelopes.
    /// * **Removals**, for visible quads and live dots.
    /// * **Higher [`Limits`]**, for everything except [`MAX_SEQUENCE_GAP`]. Raise
    ///   them on every replica: one that raises them alone may build envelopes
    ///   its peers reject for good as [`CrdtError::Oversized`]. This is the only
    ///   way past a full causal clock, which never shrinks.
    ///
    /// The envelopes of one faulty or hostile origin cannot fill the frontier or
    /// the causal context, so they cannot keep new replicas out. If it skips
    /// sequences, it blocks only its own envelopes. What needs an operator:
    ///
    /// * **Forged removals**, of dots nobody has minted, use up the room for
    ///   envelopes that arrive before those they depend on. If the origin fills
    ///   one replica more than another, the first may refuse an envelope of that
    ///   origin which the second accepts. It then refuses ordinary envelopes of
    ///   the second that build on it, and those after them, and neither may be
    ///   able to join the other's snapshot. Waiting does not help. Evict the
    ///   origin, raise [`Limits::max_envelope_bytes`] on every replica, or
    ///   [`Limits::max_clock_entries`] if the removals name unknown replicas,
    ///   and join snapshots.
    /// * **Several origins together**, each skipping sequences up to its bound,
    ///   can fill the frontier. Replicas already known go on, but no new one can
    ///   join, and evicting the origins does not free the room. After evicting
    ///   them, raise [`Limits::max_hello_bytes`], and
    ///   [`Limits::max_cloud_dots`] if it is that which is full, on every
    ///   replica.
    /// * **A forged snapshot** can do the same alone, since it can name any
    ///   number of origins. Join only snapshots of peers trusted that far.
    AtCapacity {
        /// What would grow too large (e.g. `"causal cloud dots"`).
        what: &'static str,
        /// The size it would reach.
        len: usize,
        /// The largest size allowed.
        max: usize,
    },
    /// The document names a dataset other than the one this receiver admits.
    WrongDataset {
        /// Dataset identifier the receiver admits.
        expected: String,
        /// Dataset identifier found in the document.
        found: String,
    },
    /// The document names a membership epoch other than the current one.
    WrongEpoch {
        /// Membership epoch the receiver admits.
        expected: u64,
        /// Epoch found in the document.
        found: u64,
    },
    /// The `format` field names a version this implementation does not
    /// support. Unknown versions fail closed (research §6.1).
    UnsupportedFormat {
        /// The `format` value found.
        found: String,
    },
    /// The bytes are not the canonical encoding of their content (key order,
    /// whitespace, sorting, duplicates, escaping, non-shortest counters, …).
    /// Exactly one byte form per identity is accepted; nothing is normalised.
    NonCanonical {
        /// Human-readable reason.
        reason: String,
    },
    /// A structurally or semantically invalid field value.
    Invalid {
        /// Which field or construct is invalid.
        what: &'static str,
        /// Human-readable reason.
        reason: String,
    },
    /// A dot occurred more than once where uniqueness is required
    /// (`CRDT-WIRE-4`: within an envelope's adds or its removes, or already
    /// live under another quad at the receiver).
    DuplicateDot {
        /// Base64url form of the offending dot's replica identifier.
        replica: String,
        /// The offending dot's counter.
        counter: u64,
    },
    /// An envelope identity was seen before with **different** canonical
    /// bytes; `CRDT-UPD-RETRY-1` requires rejection.
    ConflictingEnvelope {
        /// Base64url form of the origin replica identifier.
        origin: String,
        /// The origin journal sequence.
        sequence: u64,
    },
    /// Received data names a dot or envelope of **this** replica that its own
    /// durable history does not contain. There are two possible causes:
    ///
    /// * this replica's history was lost or cloned; or
    /// * some origin forged a removal of a dot this replica has not minted, and
    ///   the sender accepted it. The sender may be honest: such a dot stays in
    ///   its causal context, and so in all it sends from then on.
    ///
    /// The remedy is the same. The counter lineage must not be resumed, because
    /// the group would suppress the dots it already knows: continue under a new
    /// [`ReplicaId`] (`CRDT-DOT-1`). In the second case, also find the origin.
    UncertainLineage {
        /// Base64url form of this replica's identifier.
        replica: String,
        /// The unaccounted-for counter or sequence.
        counter: u64,
    },
    /// The journal contains a corrupt record that is not a torn tail (torn
    /// tails are silently truncated during recovery; mid-file corruption is
    /// not recoverable and fails closed).
    CorruptJournal {
        /// Byte offset of the corrupt record.
        offset: u64,
        /// Human-readable reason.
        reason: String,
    },
    /// An underlying I/O failure.
    Io(std::io::Error),
}

impl CrdtError {
    /// Turns a limit broken by this replica's own accumulated data, not by one
    /// input, into the "not now" it is.
    pub(crate) fn or_at_capacity(self) -> Self {
        match self {
            CrdtError::Oversized { what, len, max } => CrdtError::AtCapacity { what, len, max },
            other => other,
        }
    }
}

impl fmt::Display for CrdtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CrdtError::Oversized { what, len, max } => {
                write!(f, "oversized {what}: {len} bytes/items exceeds limit {max}")
            }
            CrdtError::AtCapacity { what, len, max } => write!(
                f,
                "no capacity for this now: {what} would reach {len}, over the limit {max}"
            ),
            CrdtError::WrongDataset { expected, found } => {
                write!(f, "wrong dataset: expected <{expected}>, found <{found}>")
            }
            CrdtError::WrongEpoch { expected, found } => {
                write!(f, "wrong membership epoch: expected {expected}, found {found}")
            }
            CrdtError::UnsupportedFormat { found } => {
                write!(f, "unsupported format version: {found:?}")
            }
            CrdtError::NonCanonical { reason } => {
                write!(f, "non-canonical encoding rejected: {reason}")
            }
            CrdtError::Invalid { what, reason } => write!(f, "invalid {what}: {reason}"),
            CrdtError::DuplicateDot { replica, counter } => {
                write!(f, "duplicate dot ({replica}, {counter})")
            }
            CrdtError::ConflictingEnvelope { origin, sequence } => write!(
                f,
                "conflicting envelope: identity ({origin}, {sequence}) already \
                 recorded with different canonical bytes"
            ),
            CrdtError::UncertainLineage { replica, counter } => write!(
                f,
                "uncertain lineage: received ({replica}, {counter}), which this replica \
                 has no durable record of: its history was lost or cloned, or a peer \
                 accepted a forged removal; allocate a new replica identifier"
            ),
            CrdtError::CorruptJournal { offset, reason } => {
                write!(f, "corrupt journal record at offset {offset}: {reason}")
            }
            CrdtError::Io(e) => write!(f, "i/o error: {e}"),
        }
    }
}

impl std::error::Error for CrdtError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CrdtError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for CrdtError {
    fn from(e: std::io::Error) -> Self {
        CrdtError::Io(e)
    }
}

/// Runs the README's example.
#[cfg(all(doctest, feature = "origin-update"))]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_is_specific_per_variant() {
        let cases: Vec<(CrdtError, &str)> = vec![
            (
                CrdtError::Oversized { what: "envelope bytes", len: 9, max: 3 },
                "oversized envelope bytes",
            ),
            (
                CrdtError::WrongDataset {
                    expected: "https://a/".into(),
                    found: "https://b/".into(),
                },
                "wrong dataset",
            ),
            (CrdtError::AtCapacity { what: "x", len: 9, max: 3 }, "no capacity"),
            (CrdtError::WrongEpoch { expected: 1, found: 2 }, "wrong membership epoch"),
            (
                CrdtError::UnsupportedFormat { found: "sparq-crdt-delta/9".into() },
                "unsupported format",
            ),
            (CrdtError::NonCanonical { reason: "x".into() }, "non-canonical"),
            (CrdtError::Invalid { what: "quad", reason: "x".into() }, "invalid quad"),
            (CrdtError::DuplicateDot { replica: "cGVlcg".into(), counter: 3 }, "duplicate dot"),
            (
                CrdtError::ConflictingEnvelope { origin: "cGVlcg".into(), sequence: 4 },
                "conflicting envelope",
            ),
            (
                CrdtError::UncertainLineage { replica: "cGVlcg".into(), counter: 4 },
                "uncertain lineage",
            ),
            (CrdtError::CorruptJournal { offset: 12, reason: "x".into() }, "corrupt journal"),
            (
                CrdtError::Io(std::io::Error::other("boom")),
                "i/o error",
            ),
        ];
        for (err, needle) in cases {
            let shown = format!("{err}");
            assert!(shown.contains(needle), "{shown:?} should contain {needle:?}");
        }
    }

    #[test]
    fn error_source_is_the_io_cause_only_for_io() {
        use std::error::Error as _;
        let io = CrdtError::Io(std::io::Error::other("boom"));
        assert!(io.source().is_some());
        let other = CrdtError::WrongEpoch { expected: 0, found: 1 };
        assert!(other.source().is_none());
    }
}
