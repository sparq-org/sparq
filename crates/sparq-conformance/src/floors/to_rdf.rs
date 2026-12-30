//! W3C JSON-LD toRdf ratchet at json-ld-api 8654ac2.
/// Native JSON-LD 1.1 RDF conversion, with exact negative error codes and syntax tests.
/// Every entry must also load into a Graph just as the processor converts it without options.
/// Legacy 1.0-only entries run in the processor's 1.0 mode; two generalized-RDF legacy cases
/// are unexecuted. All 1.1 entries, including direction requirements, run.
/// RATCHET: may only rise.
pub const FLOOR: usize = 460;
