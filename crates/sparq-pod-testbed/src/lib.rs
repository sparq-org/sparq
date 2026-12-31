//! Generated private Solid pods in one process, for tests of queries over many pods.
//!
//! [`World::generate`] makes people with profiles, address books, notes and events, and says
//! who may read which document. [`Testbed::start`] runs one real server for each pod. The
//! correct answer to each [`Question`] is that of its query over [`World::view`], the merged
//! documents that the reader may read.
//!
//! The design is in `research/search-across-solid-pods.md`, sections 3 and 9.

#![forbid(unsafe_code)]

mod testbed;
mod world;

pub use testbed::{Exchange, Fault, Testbed};
pub use world::{name, person, Document, Pod, Question, Readers, World};
