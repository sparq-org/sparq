#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod context;
mod corpus;
mod justify;
mod retrieve;

pub use context::{CitationCheck, Context, Evidence, Fact, Group};
pub use corpus::{Closure, Corpus, Rules};
pub use retrieve::{rough_tokens, Config, Seed};
