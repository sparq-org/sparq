#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod emit;
pub mod error;
pub mod lower;
pub mod schema;

pub use error::Error;
pub use lower::Options;
pub use schema::Schema;

use sparq_core::Graph;

/// Writes a Rust module with a type for each node shape of a shapes graph.
///
/// The text depends on the statements of the graph only, not on their order.
pub fn generate(shapes: &Graph, options: Options) -> Result<String, Error> {
    Ok(emit::module(&lower::schema(shapes, options)?))
}
