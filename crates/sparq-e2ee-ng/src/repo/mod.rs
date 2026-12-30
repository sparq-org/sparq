//! The **commit DAG of one branch** (design §4.1, §6): admission, quarantine,
//! epoch transitions, deterministic replay, and snapshots.
//!
//! [`Repo`] decides which commits count and in which order they are replayed.
//! The payloads are opaque bytes; [`Materialized`] replays them into anything
//! that implements [`Apply`]. There is no networking: the caller moves
//! [`SealedCommit`]s or single blocks (see [`Inbox`]), admits the commits in any
//! order, and fetches what [`Repo::missing`] names.
//!
//! ## Which commits count
//!
//! The answer is a function of the *set* of admitted commits, never of their
//! arrival order. These are the main rules. The complete list is in
//! `site/specs/e2ee-sparql.typ`: `BR-5`, `BR-6`, `ED-1` to `ED-8`, and Annex A with every
//! limit.
//!
//! * A commit is signed by a publisher of its epoch. Its parents are in the same
//!   epoch, and its clock is one more than the largest clock among them. Only
//!   epoch 0 has commits without parents.
//! * An **epoch transition** is a commit too. It is sealed for the new epoch,
//!   signed by the admin as its author, and carries the [`EpochTransition`]
//!   record. Its parents are commits of the old epoch, and they close it: an
//!   old-epoch commit counts exactly if the transition descends from it.
//!   Everything in the new epoch descends from the transition.
//! * So a commit that arrives, or is written, too late for its epoch does not
//!   count, even where it was accepted before the transition arrived
//!   ([`Report::superseded`]). This is also what makes a removed publisher's old
//!   key useless for new history.
//! * Of several valid transitions out of one epoch the one with the smallest
//!   [`ContentId`] counts; see [`Repo::conflicting_transitions`]. Only transitions
//!   that descend from the same earlier transition compete, oldest first: what
//!   lies below a losing one never competes, even if its epoch number is the
//!   same. Commits below a losing transition are superseded like late ones.
//! * Whether a commit is valid depends on it, its ancestors and the format's
//!   `MAX_*` constants, never on a local limit.
//! * A commit is read under the secret whose digest the admin signed for its epoch:
//!   in the transition its epoch starts with or, for epoch 0, in the grants. A copy
//!   that opened under another secret is rejected, for its own id only.
//! * A delta commit names at most one operation object, a transition exactly one. A
//!   delta commit whose operation object is the signed one but cannot be read counts,
//!   with its descendants, and changes nothing. Otherwise one publisher could cut off
//!   what others built on top.
//!
//! Replay goes by clock, then by [`ContentId`]. That order respects causality,
//! and re-sealing a commit does not change it.
//!
//! ## Snapshots
//!
//! A [`Snapshot`] holds the state at a frontier and what is needed to judge later
//! commits: the covered commits of its epoch, and the transition that closed each
//! earlier epoch. After [`Repo::prune`] or [`Repo::restore`], commits of those epochs
//! are not judged any more ([`Status::BeforeBase`]). A transition out of one is still
//! compared with the one that closed it. If it wins, what was pruned does not
//! count, and [`Repo::rebuild_required`] says so.
//!
//! ## What it does not do
//!
//! These properties are designed and tested, not proven, and unaudited
//! (`sq-qhy4`). The rules hold a branch together among publishers that follow
//! the protocol. They do not judge what a publisher writes: see [`Apply`]. A
//! relay can withhold commits; a replica can tell only when a known commit names
//! one it lacks. A replica's own history says what is current *at its frontier*
//! ([`FrontierLabel`]), never what is globally latest. Whoever holds the admin
//! key can replace any epoch; no ordering rule helps against its compromise.
//!
//! ## Writing
//!
//! [`Repo::draft`] refuses once a later epoch is known, so that nothing more is
//! written under a read secret that a removed member holds. Tell the repo about
//! grants with [`Repo::note_grant`]. Before the first write under a read secret
//! that someone else supplied, call [`Repo::confirm_read_secret`].
//!
//! Nothing is written again automatically. An author whose commit is reported in
//! [`Report::superseded`] can issue its change again in the current epoch. Ask
//! the user first if there are [`Repo::conflicting_transitions`], or if the commit
//! had already counted here: either can mean that the admin key was stolen.
//!
//! ## Example
//!
//! ```
//! use sparq_e2ee_ng::ids::{BranchId, Epoch, RepoId, Secret32, TopicId};
//! use sparq_e2ee_ng::keyschedule::read_secret_digest;
//! use sparq_e2ee_ng::repo::{BranchTrust, EpochAuthority, Repo, RepoLimits, Status};
//! use sparq_e2ee_ng::sign::SecretSigningKey;
//!
//! let (admin, publisher) = (SecretSigningKey::generate(), SecretSigningKey::generate());
//! let trust = BranchTrust {
//!     repo: RepoId::random(),
//!     branch: BranchId::random(),
//!     admin: admin.public(),
//! };
//! // Usually `EpochAuthority::from_grants`.
//! let k_read = Secret32::random();
//! let first = EpochAuthority {
//!     epoch: Epoch::ZERO,
//!     topic: TopicId::random(),
//!     publishers: [publisher.public().to_bytes()].into(),
//!     read_secret_digest: read_secret_digest(&k_read, &trust.repo, &trust.branch, Epoch::ZERO),
//! };
//! let mut alice = Repo::new(trust, first.clone(), RepoLimits::default())?;
//! let mut bob = Repo::new(trust, first, RepoLimits::default())?;
//!
//! let draft = alice.draft(vec![b"payload".to_vec()])?;
//! let sealed = draft.seal(&k_read, &publisher)?;
//! for repo in [&mut alice, &mut bob] {
//!     let opened = sealed.open(&k_read, &draft.scope)?;
//!     assert_eq!(repo.admit(opened).status, Status::Accepted);
//! }
//! assert_eq!(alice.label(), bob.label());
//! # Ok::<(), sparq_e2ee_ng::Error>(())
//! ```
//!
//! [`EpochTransition`]: crate::epoch::EpochTransition
//! [`ContentId`]: crate::ids::ContentId

mod commit;
mod dag;
mod fetch;
mod read;
mod replay;
mod snapshot;
mod trust;

pub use commit::{
    CommitDraft, CommitHeader, CommitScope, OpenedCommit, Rejection, SealedCommit, DELTA_KIND,
    EPOCH_TRANSITION_KIND, MAX_OBJECT_BLOCKS, MAX_OBJECT_SIZE, MAX_OPERATIONS, MAX_OPERATION_LEN,
    MAX_PARENTS, MAX_PUBLISHERS, MAX_RECORD_LEN,
};
pub use dag::{ReplayCommit, Repo, RepoLimits, Report, Status};
pub use fetch::{Inbox, Missing};
pub use replay::{Apply, Materialized, Skipped};
pub use snapshot::{FrontierLabel, Snapshot};
pub use trust::{BranchTrust, EpochAuthority};
