//! Convergence evidence for the replicated dataset, in three parts:
//!
//! * [`model`] — the proposal's state, join and mutators written as plain set
//!   comprehensions. It shares no code with the crate and is deliberately slow;
//! * [`checker`] — every interleaving of a few small scripts, on the model;
//! * [`differential`] — generated schedules (reordering, duplication, batches,
//!   snapshots, compaction, replay, restarts, epoch changes) run on the model
//!   and on real [`sparq_crdt::Replica`]s side by side.
//!
//! A pass is exhaustive only within the checker's bounds and sampled beyond
//! them. It is not a proof of convergence.

mod checker;
mod differential;
mod model;
