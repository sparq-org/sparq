//! Raw UTF-8 corpus, shared with the conformance differential.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sparq_jsonld::to_rdf::{to_rdf, to_rdf_with_limits, ToRdfLimits};
use sparq_jsonld::{Json, JsonLdOptions, NoopLoader, RdfDirection};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(doc) = Json::parse(text) else { return };
    let mut options = JsonLdOptions::default();
    let _ = to_rdf(&doc, &options, &NoopLoader);
    options.produce_generalized_rdf = true;
    options.rdf_direction = if data.len().is_multiple_of(2) {
        RdfDirection::CompoundLiteral
    } else {
        RdfDirection::I18nDatatype
    };
    let limits = ToRdfLimits {
        max_depth: 24,
        max_context_work: 2048,
        max_bytes: 1 << 16,
        max_quads: 128,
        max_memory: 1 << 22,
    };
    if let Ok(quads) = to_rdf_with_limits(&doc, &options, &NoopLoader, limits) {
        assert!(quads.len() <= limits.max_quads);
        assert_eq!(to_rdf(&doc, &options, &NoopLoader).unwrap(), quads);
    }
});
