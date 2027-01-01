//! The raw rdf-shuttle-generated parser modules — checked-in artifacts,
//! regenerated only by `scripts/regen-shuttle-parsers.sh` (provenance pins in
//! [`crate::provenance`]).
//!
//! Each module is one self-contained, dependency-free, `forbid(unsafe_code)`
//! streaming parser with its own term model (`Term` / `Triple` /
//! `SyntaxError` / `PushParser`). One-shot `parse` calls back as triples are emitted.
//! Both push parsers buffer the entire document. `pending` counts all buffered bytes.
//! Parsing and callbacks start in `end`. Either interface can emit triples before
//! reporting a later error. Use [`crate::parse`] for validated language tags and
//! `oxrdf` triples.
//!
//! Each module also carries the derived printer (`write_triples`), which
//! [`crate::write()`] wraps.

/// Strict SHACL Compact Syntax 1.2 (`--profile rdf12`): the W3C CG surface
/// plus the RDF 1.2 layer. The four shaclc-js extensions are ABSENT from this
/// parser's tables, so it provably rejects them (the enforcement-leak fix).
pub mod shaclc12;

/// Extended SHACL Compact Syntax 1.2 (`--profile rdf12,ext`): everything in
/// [`shaclc12`] plus the four shaclc-js extensions (turtle-style node-shape
/// annotation lists, `% … %` property-shape escapes, trailing arbitrary
/// Turtle statements, the `a` keyword).
pub mod shaclc12ext;
