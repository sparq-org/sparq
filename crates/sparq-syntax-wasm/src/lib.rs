//! Reading RDF text for JavaScript libraries that keep their own terms and their own store.
//!
//! [`turtle_for_rdflib`] reads a Turtle document as rdflib.js does and returns a [`Table`]: every
//! term once, and the statements as numbers into it. A call into WebAssembly for each statement
//! would cost more than reading it, so the whole result crosses in a few arrays.
#![forbid(unsafe_code)]

mod rdflib;
mod table;

pub use rdflib::turtle;
pub use table::Table;

use wasm_bindgen::prelude::*;

/// Read the Turtle (or N-Triples) document `text`, whose address is `document`, as rdflib.js does.
///
/// An error means that the document isn't strict Turtle 1.1. It may still be Notation3, or one of
/// the looser forms that rdflib.js reads, so the caller asks rdflib.js's own parser then, which
/// also words the error.
#[wasm_bindgen(js_name = turtleForRdflib)]
pub fn turtle_for_rdflib(text: &str, document: &str) -> Result<Table, String> {
    turtle(text, document)
}
